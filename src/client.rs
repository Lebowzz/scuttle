//! Window-side connection to the session daemon.
//!
//! `Client::connect` finds a running daemon (or starts one), authenticates, and then runs a reader thread that
//! feeds the daemon's byte streams into one local emulator per pane, and a writer thread so the UI never blocks
//! on the socket.

use std::collections::HashMap;
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::Processor;
use serde_json::{json, Value};

use crate::platform::{self, exe_name};
use crate::proto;
use crate::terminal::{new_term, Listener};

#[derive(Clone)]
pub struct PaneHandle {
    pub term: Arc<Mutex<Term<Listener>>>,
    pub title: Arc<Mutex<String>>,
    pub exited: Arc<AtomicBool>,
}

struct PaneRx {
    h: PaneHandle,
    processor: Processor,
}

pub struct Welcome {
    pub run_dir: PathBuf,
    pub ct_available: bool,
    pub workspace: Option<Value>,
    /// Pane ids that are alive in the daemon.
    pub panes: Vec<u64>,
}

pub struct Client {
    tx: Sender<Vec<u8>>,
    stream: TcpStream,
    pub lost: Arc<AtomicBool>,
    panes: Arc<Mutex<HashMap<u64, PaneRx>>>,
    created: Mutex<Receiver<(u64, u64)>>,
    next_req: AtomicU64,
    pub welcome: Welcome,
}

fn addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

fn make_rx(ctx: &egui::Context, cols: usize, rows: usize) -> PaneRx {
    let title = Arc::new(Mutex::new(String::new()));
    let listener = Listener { writer: None, title: title.clone(), ctx: Some(ctx.clone()) };
    PaneRx {
        h: PaneHandle {
            term: Arc::new(Mutex::new(new_term(cols.max(2), rows.max(1), listener))),
            title,
            exited: Arc::new(AtomicBool::new(false)),
        },
        processor: Processor::new(),
    }
}

fn copy_if_changed(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    let same = match (std::fs::metadata(src), std::fs::metadata(dst)) {
        (Ok(a), Ok(b)) => a.len() == b.len() && a.modified().ok() == b.modified().ok(),
        _ => false,
    };
    if same {
        return Ok(());
    }
    platform::copy_exe(src, dst)
}

/// Start the daemon from a private copy of our executables, so rebuilding or updating scuttle never fails
/// because the (long-lived) daemon has the .exe locked.
fn spawn_daemon() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let src_dir = exe.parent().ok_or("no exe dir")?.to_path_buf();
    let dev = std::env::var_os("SCUTTLE_DEV").is_some();
    // Test runs use the binary in place (a debug build is hundreds of MB; the test harness stops the daemon
    // before rebuilding). Normal runs stage a copy so rebuilds never hit a locked file.
    let dst = if dev {
        exe.clone()
    } else {
        let bin = proto::base_dir().join("bin");
        proto::create_base_dir().and_then(|_| std::fs::create_dir_all(&bin)).map_err(|e| e.to_string())?;
        let dst = bin.join(exe_name("scuttle"));
        copy_if_changed(&exe, &dst).map_err(|e| format!("could not stage daemon binary: {e}"))?;
        let ct = src_dir.join(exe_name("scut"));
        if ct.is_file() {
            let _ = copy_if_changed(&ct, &bin.join(exe_name("scut")));
        }
        dst
    };
    platform::spawn_detached(|| {
        let mut c = std::process::Command::new(&dst);
        c.arg("--daemon");
        if std::env::var_os("SCUTTLE_DEV").is_some() {
            c.arg("--dev");
        }
        c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        c
    })
    .map_err(|e| format!("could not start daemon: {e}"))
}

fn live_daemon() -> Option<(u16, String)> {
    let (port, token) = proto::read_daemon_info()?;
    TcpStream::connect_timeout(&addr(port), Duration::from_millis(500)).ok()?;
    Some((port, token))
}

fn ensure_daemon() -> Result<(u16, String), String> {
    if let Some(d) = live_daemon() {
        return Ok(d);
    }
    spawn_daemon()?;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(d) = live_daemon() {
            return Ok(d);
        }
    }
    Err("the session daemon did not start".into())
}

/// Ask the running daemon (if any) to close every session and exit.
pub fn shutdown_daemon() -> bool {
    let Some((port, token)) = live_daemon() else { return false };
    let Ok(mut s) = TcpStream::connect_timeout(&addr(port), Duration::from_millis(500)) else { return false };
    let hello = proto::json_frame(proto::C_HELLO, &json!({ "token": token, "ver": proto::VERSION, "quiet": true }));
    let _ = proto::write_all(&mut s, &hello);
    let _ = proto::write_all(&mut s, &proto::frame(proto::C_SHUTDOWN, &[]));
    std::thread::sleep(Duration::from_millis(300));
    true
}

impl Client {
    pub fn connect(ctx: &egui::Context) -> Result<Arc<Client>, String> {
        let (port, token) = ensure_daemon()?;
        let mut stream = TcpStream::connect_timeout(&addr(port), Duration::from_secs(2)).map_err(|e| e.to_string())?;
        let _ = stream.set_nodelay(true);
        proto::write_all(&mut stream, &proto::json_frame(proto::C_HELLO, &json!({ "token": token, "ver": proto::VERSION })))
            .map_err(|e| e.to_string())?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let (kind, body) = proto::read_frame(&mut stream).map_err(|e| format!("daemon handshake failed: {e}"))?;
        stream.set_read_timeout(None).ok();
        if kind != proto::D_WELCOME {
            return Err("unexpected reply from daemon".into());
        }
        let w: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        let ver = w["ver"].as_u64().unwrap_or(0) as u32;
        if ver != proto::VERSION {
            return Err(format!(
                "A scuttle session daemon of a different version (v{ver}, this window is v{}) is running. \
                 Quit it with `scuttle --kill-daemon` (this closes its sessions) and start again.",
                proto::VERSION
            ));
        }

        let panes: Arc<Mutex<HashMap<u64, PaneRx>>> = Arc::new(Mutex::new(HashMap::new()));
        let mut ids = Vec::new();
        for p in w["panes"].as_array().cloned().unwrap_or_default() {
            let id = p["id"].as_u64().unwrap_or(0);
            let rx = make_rx(ctx, p["cols"].as_u64().unwrap_or(100) as usize, p["rows"].as_u64().unwrap_or(30) as usize);
            panes.lock().unwrap().insert(id, rx);
            ids.push(id);
        }
        let welcome = Welcome {
            run_dir: PathBuf::from(w["run_dir"].as_str().unwrap_or("")),
            ct_available: w["ct_available"].as_bool().unwrap_or(false),
            workspace: w.get("workspace").filter(|v| !v.is_null()).cloned(),
            panes: ids,
        };

        let lost = Arc::new(AtomicBool::new(false));
        let (ctx_tx, ctx_rx) = mpsc::channel::<(u64, u64)>();
        let (tx, wrx) = mpsc::channel::<Vec<u8>>();

        // Reader: daemon -> local emulators.
        {
            let mut rd = stream.try_clone().map_err(|e| e.to_string())?;
            let panes = panes.clone();
            let lost = lost.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                loop {
                    let Ok((kind, body)) = proto::read_frame(&mut rd) else { break };
                    match kind {
                        proto::D_OUTPUT | proto::D_REPLAY => {
                            let Some((id, bytes)) = proto::split_pane_payload(&body) else { continue };
                            let mut map = panes.lock().unwrap();
                            if let Some(rx) = map.get_mut(&id) {
                                let mut t = rx.h.term.lock().unwrap();
                                rx.processor.advance(&mut *t, bytes);
                                drop(t);
                                ctx.request_repaint();
                            }
                        }
                        proto::D_CREATED => {
                            let Ok(v) = serde_json::from_slice::<Value>(&body) else { continue };
                            let id = v["pane"].as_u64().unwrap_or(0);
                            let rx = make_rx(&ctx, v["cols"].as_u64().unwrap_or(100) as usize, v["rows"].as_u64().unwrap_or(30) as usize);
                            panes.lock().unwrap().insert(id, rx);
                            let _ = ctx_tx.send((v["req"].as_u64().unwrap_or(0), id));
                        }
                        proto::D_EXIT => {
                            if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                                if let Some(rx) = panes.lock().unwrap().get(&v["pane"].as_u64().unwrap_or(0)) {
                                    rx.h.exited.store(true, Ordering::Relaxed);
                                }
                                ctx.request_repaint();
                            }
                        }
                        _ => {}
                    }
                }
                lost.store(true, Ordering::Relaxed);
                ctx.request_repaint();
            });
        }
        // Writer: UI -> daemon.
        {
            let mut wr = stream.try_clone().map_err(|e| e.to_string())?;
            let lost = lost.clone();
            std::thread::spawn(move || {
                while let Ok(f) = wrx.recv() {
                    if proto::write_all(&mut wr, &f).is_err() {
                        lost.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            });
        }

        Ok(Arc::new(Client { tx, stream, lost, panes, created: Mutex::new(ctx_rx), next_req: AtomicU64::new(1), welcome }))
    }

    pub fn send(&self, frame: Vec<u8>) {
        let _ = self.tx.send(frame);
    }

    pub fn handle(&self, id: u64) -> Option<PaneHandle> {
        self.panes.lock().unwrap().get(&id).map(|r| r.h.clone())
    }

    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }

    /// Create a shell in the daemon and wait (briefly) for it.
    pub fn spawn(&self, cmd: Option<&str>, claude: bool, label: Option<&str>, cols: usize, rows: usize) -> Result<(u64, PaneHandle), String> {
        let req = self.next_req.fetch_add(1, Ordering::Relaxed);
        let cwd = std::env::current_dir().ok().map(|p| p.to_string_lossy().to_string());
        self.send(proto::json_frame(
            proto::C_SPAWN,
            &json!({ "req": req, "cmd": cmd, "claude": claude, "label": label, "cols": cols, "rows": rows, "cwd": cwd }),
        ));
        let rx = self.created.lock().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(left) {
                Ok((r, id)) if r == req => return self.handle(id).map(|h| (id, h)).ok_or_else(|| "the daemon could not start the shell".to_string()),
                Ok(_) => continue,
                Err(_) => return Err("the daemon did not create the pane in time".into()),
            }
        }
    }

    pub fn save_workspace(&self, v: &Value) {
        self.send(proto::json_frame(proto::C_WORKSPACE, v));
    }

    /// Dev/test only: stop the daemon together with this window.
    pub fn shutdown_daemon(&self) {
        self.send(proto::frame(proto::C_SHUTDOWN, &[]));
        std::thread::sleep(Duration::from_millis(150));
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}
