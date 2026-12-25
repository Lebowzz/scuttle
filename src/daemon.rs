//! The session daemon: owns every shell (ConPTY on Windows), one terminal emulator per pane, the Claude-integration
//! directory, and the saved window layout. Windows attach and detach freely; the sessions keep running.
//!
//! Trust model: it listens on 127.0.0.1 only and every connection must present a 256-bit random token that is
//! stored in `daemon.json` in the user's private state folder. Anyone who can read that file already
//! has the user's privileges. Only one window is attached at a time; a new one replaces the old.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::io::Read;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::Processor;
use portable_pty::{native_pty_system, Child, MasterPty, PtySize};
use serde_json::{json, Value};

use crate::integration::Integration;
use crate::platform::{self, shell};
use crate::proto;
use crate::snapshot::snapshot;
use crate::terminal::{new_term, Listener, PtyWriter, Size};

struct Conn {
    w: Mutex<TcpStream>,
    closer: TcpStream,
}

impl Conn {
    fn send(&self, frame: &[u8]) -> bool {
        let mut s = self.w.lock().unwrap();
        proto::write_all(&mut *s, frame).is_ok()
    }
    fn close(&self) {
        let _ = self.closer.shutdown(Shutdown::Both);
    }
}

struct Core {
    term: Term<Listener>,
    processor: Processor,
    sink: Option<Arc<Conn>>,
    exited: bool,
}

struct DPane {
    id: u64,
    core: Mutex<Core>,
    title: Arc<Mutex<String>>,
    writer: PtyWriter,
    master: Mutex<Box<dyn MasterPty + Send>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
}

struct Shared {
    panes: Mutex<HashMap<u64, Arc<DPane>>>,
    next_id: AtomicU64,
    workspace: Mutex<Option<Value>>,
    conn: Mutex<Option<Arc<Conn>>>,
    integ: Integration,
    token: String,
    idle_since: Mutex<Instant>,
}

impl DPane {
    /// Send the current screen to `conn` and start streaming live output to it.
    /// Holding `core` across both steps guarantees no output is lost or duplicated.
    fn attach(&self, conn: &Arc<Conn>) {
        let mut c = self.core.lock().unwrap();
        let title = self.title.lock().unwrap().clone();
        let snap = snapshot(&c.term, &title);
        if !conn.send(&proto::pane_frame(proto::D_REPLAY, self.id, &snap)) {
            return;
        }
        if c.exited {
            conn.send(&proto::json_frame(proto::D_EXIT, &json!({ "pane": self.id })));
        } else {
            c.sink = Some(conn.clone());
        }
    }

    fn detach(&self, conn: &Arc<Conn>) {
        let mut c = self.core.lock().unwrap();
        if c.sink.as_ref().is_some_and(|s| Arc::ptr_eq(s, conn)) {
            c.sink = None;
        }
    }

    fn finish(&self, shared: &Shared) {
        {
            let mut c = self.core.lock().unwrap();
            if c.exited {
                return;
            }
            c.exited = true;
            if let Some(s) = c.sink.take() {
                s.send(&proto::json_frame(proto::D_EXIT, &json!({ "pane": self.id })));
            }
        }
        shared.panes.lock().unwrap().remove(&self.id);
    }
}

fn spawn_pane(shared: &Arc<Shared>, conn: &Arc<Conn>, req: &Value) -> Result<(), String> {
    let cols = req["cols"].as_u64().unwrap_or(100).clamp(2, 1000) as usize;
    let rows = req["rows"].as_u64().unwrap_or(30).clamp(1, 1000) as usize;
    let cmd_text = req["cmd"].as_str();

    let id = shared.next_id.fetch_add(1, Ordering::Relaxed);
    let pair = native_pty_system()
        .openpty(PtySize { rows: rows as u16, cols: cols as u16, pixel_width: 0, pixel_height: 0 })
        .map_err(|e| e.to_string())?;

    let mut cmd = shell::command(shared.integ.ct_available.then_some(shared.integ.dir.as_path()), cmd_text);
    for (k, v) in shared.integ.env_for(id) {
        cmd.env(k, v);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    if let Some(dir) = req["cwd"].as_str().map(PathBuf::from).filter(|p| p.is_dir()) {
        cmd.cwd(dir);
    }
    let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer: PtyWriter = Arc::new(Mutex::new(pair.master.take_writer().map_err(|e| e.to_string())?));
    let title = Arc::new(Mutex::new(String::new()));
    let listener = Listener { writer: Some(writer.clone()), title: title.clone(), ctx: None };
    let pane = Arc::new(DPane {
        id,
        core: Mutex::new(Core { term: new_term(cols, rows, listener), processor: Processor::new(), sink: None, exited: false }),
        title,
        writer,
        master: Mutex::new(pair.master),
        child: Mutex::new(child),
    });
    shared.panes.lock().unwrap().insert(id, pane.clone());

    conn.send(&proto::json_frame(
        proto::D_CREATED,
        &json!({ "req": req["req"], "pane": id, "cols": cols, "rows": rows }),
    ));
    pane.attach(conn);

    // Reader: PTY -> emulator -> attached window.
    {
        let pane = pane.clone();
        let shared = shared.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 65536];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut c = pane.core.lock().unwrap();
                        let Core { term, processor, sink, .. } = &mut *c;
                        processor.advance(term, &buf[..n]);
                        if let Some(s) = sink {
                            if !s.send(&proto::pane_frame(proto::D_OUTPUT, id, &buf[..n])) {
                                *sink = None;
                            }
                        }
                    }
                }
            }
            pane.finish(&shared);
        });
    }
    // Watcher: ConPTY does not always close its output when the shell exits, so also poll the process.
    {
        let pane = pane.clone();
        let shared = shared.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(400));
            if pane.core.lock().unwrap().exited {
                let _ = pane.child.lock().unwrap().try_wait(); // Unix: collect its exit status
                break;
            }
            let done = pane.child.lock().unwrap().try_wait().map(|s| s.is_some()).unwrap_or(false);
            if done {
                std::thread::sleep(Duration::from_millis(300)); // let the reader drain the last output
                pane.finish(&shared);
                break;
            }
        });
    }
    Ok(())
}

/// Append a line to `daemon.log` (the daemon has no console, so this is the only way to see what it did).
fn log(msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(proto::base_dir().join("daemon.log")) {
        let _ = writeln!(f, "[{}] {msg}", std::process::id());
    }
}

fn random_token() -> String {
    // RandomState is seeded from the OS CSPRNG; four independently seeded hashers give 256 bits.
    let mut s = String::new();
    for i in 0..4u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i);
        s.push_str(&format!("{:016x}", h.finish()));
    }
    s
}

fn shutdown(shared: &Shared) -> ! {
    log("shutting down");
    let panes = shared.panes.lock().unwrap();
    for p in panes.values() {
        platform::hang_up(&**p.master.lock().unwrap());
    }
    for p in panes.values() {
        let _ = p.child.lock().unwrap().kill();
    }
    let _ = std::fs::remove_file(proto::daemon_json());
    shared.integ.cleanup();
    // Exit without dropping panes: closing a Windows pseudo-console can block.
    std::process::exit(0);
}

fn serve(shared: Arc<Shared>, stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let Ok(mut reader) = stream.try_clone() else { return };
    let Ok(closer) = stream.try_clone() else { return };
    let _ = reader.set_read_timeout(Some(Duration::from_secs(5)));
    let Ok((kind, body)) = proto::read_frame(&mut reader) else { return };
    let hello: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if kind != proto::C_HELLO || hello["token"].as_str() != Some(shared.token.as_str()) {
        return;
    }
    let _ = reader.set_read_timeout(None);
    let conn = Arc::new(Conn { w: Mutex::new(stream), closer });

    if hello["quiet"].as_bool() == Some(true) {
        // Control connection (e.g. --kill-daemon): never replaces the attached window.
        while let Ok((k, _)) = proto::read_frame(&mut reader) {
            if k == proto::C_SHUTDOWN {
                shutdown(&shared);
            }
        }
        return;
    }

    // A new window replaces the previous one.
    if let Some(old) = shared.conn.lock().unwrap().replace(conn.clone()) {
        old.close();
    }
    let panes: Vec<Arc<DPane>> = {
        let map = shared.panes.lock().unwrap();
        let mut v: Vec<_> = map.values().cloned().collect();
        v.sort_by_key(|p| p.id);
        v
    };
    let listing: Vec<Value> = panes
        .iter()
        .map(|p| {
            let c = p.core.lock().unwrap();
            json!({ "id": p.id, "cols": c.term.columns(), "rows": c.term.screen_lines() })
        })
        .collect();
    let welcome = json!({
        "ver": proto::VERSION,
        "run_dir": shared.integ.dir.to_string_lossy(),
        "ct_available": shared.integ.ct_available,
        "workspace": *shared.workspace.lock().unwrap(),
        "panes": listing,
    });
    if !conn.send(&proto::json_frame(proto::D_WELCOME, &welcome)) {
        return;
    }
    for p in &panes {
        p.attach(&conn);
    }

    while let Ok((kind, body)) = proto::read_frame(&mut reader) {
        match kind {
            proto::C_INPUT => {
                if let Some((id, bytes)) = proto::split_pane_payload(&body) {
                    let pane = shared.panes.lock().unwrap().get(&id).cloned();
                    if let Some(p) = pane {
                        use std::io::Write;
                        let mut w = p.writer.lock().unwrap();
                        let _ = w.write_all(bytes);
                        let _ = w.flush();
                    }
                }
            }
            proto::C_RESIZE => {
                let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let pane = shared.panes.lock().unwrap().get(&v["pane"].as_u64().unwrap_or(0)).cloned();
                if let Some(p) = pane {
                    let cols = v["cols"].as_u64().unwrap_or(0).clamp(2, 1000) as usize;
                    let rows = v["rows"].as_u64().unwrap_or(0).clamp(1, 1000) as usize;
                    let _ = p.master.lock().unwrap().resize(PtySize { rows: rows as u16, cols: cols as u16, pixel_width: 0, pixel_height: 0 });
                    p.core.lock().unwrap().term.resize(Size { cols, rows });
                }
            }
            proto::C_KILL => {
                let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let pane = shared.panes.lock().unwrap().get(&v["pane"].as_u64().unwrap_or(0)).cloned();
                if let Some(p) = pane {
                    platform::hang_up(&**p.master.lock().unwrap());
                    let _ = p.child.lock().unwrap().kill();
                    // the watcher notices the exit and removes the pane
                }
            }
            proto::C_WORKSPACE => {
                if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                    *shared.workspace.lock().unwrap() = Some(v);
                }
            }
            proto::C_SPAWN => {
                let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                if let Err(e) = spawn_pane(&shared, &conn, &v) {
                    conn.send(&proto::json_frame(proto::D_CREATED, &json!({ "req": v["req"], "pane": 0, "error": e })));
                }
            }
            proto::C_SHUTDOWN => shutdown(&shared),
            _ => {}
        }
    }

    // Window went away: keep everything running.
    {
        let mut cur = shared.conn.lock().unwrap();
        if cur.as_ref().is_some_and(|c| Arc::ptr_eq(c, &conn)) {
            *cur = None;
            *shared.idle_since.lock().unwrap() = Instant::now();
        }
    }
    let panes: Vec<Arc<DPane>> = shared.panes.lock().unwrap().values().cloned().collect();
    for p in panes {
        p.detach(&conn);
    }
}

/// Entry point for `scuttle --daemon [--dev]`.
pub fn run(bin_dir: PathBuf) {
    let _ = proto::create_base_dir();
    std::panic::set_hook(Box::new(|info| log(&format!("PANIC: {info}"))));
    log(&format!("starting from {}", bin_dir.display()));
    // Single instance.
    if proto::read_daemon_info().is_some_and(|(port, _)| {
        TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(500)).is_ok()
    }) {
        return;
    }
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(e) => return log(&format!("bind failed: {e}")),
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);

    let integ = Integration::setup(bin_dir);
    let token = random_token();
    let shared = Arc::new(Shared {
        panes: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(1),
        workspace: Mutex::new(None),
        conn: Mutex::new(None),
        integ,
        token: token.clone(),
        idle_since: Mutex::new(Instant::now()),
    });

    let info = json!({ "port": port, "token": token, "pid": std::process::id() });
    let tmp = proto::daemon_json().with_extension("tmp");
    if platform::write_private(&tmp, info.to_string().as_bytes()).and_then(|_| std::fs::rename(&tmp, proto::daemon_json())).is_err() {
        shared.integ.cleanup();
        return;
    }

    log(&format!("listening on port {port}"));

    // Supervisor: quit once nothing is left to keep alive.
    {
        let shared = shared.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(500));
            let idle = shared.conn.lock().unwrap().is_none() && shared.panes.lock().unwrap().is_empty();
            let grace = if shared.workspace.lock().unwrap().is_some() { 3 } else { 60 };
            if idle && shared.idle_since.lock().unwrap().elapsed() > Duration::from_secs(grace) {
                shutdown(&shared);
            }
        });
    }

    for stream in listener.incoming().flatten() {
        let shared = shared.clone();
        std::thread::spawn(move || serve(shared, stream));
    }
}
