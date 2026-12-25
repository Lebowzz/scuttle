//! Application state: tabs, panes, Claude sessions, shortcuts and the agents panel.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Color32, CornerRadius, FontId, Key, Modifiers, Rect, RichText, Sense, Ui, pos2, vec2};
use serde_json::Value;

use crate::agents::{doc_key, Agent, AgentState, Session, model_label};
use crate::events::{trunc, Action};
use crate::gitview;
use crate::sidebar::Sections;
use crate::sysstats;
use crate::claude::{self, ClaudeState, Detected};
use crate::docview::{self, Doc, DocAction};
use crate::files::{self, Files, FilesAction};
use crate::client::Client;
use crate::integration::Integration;
use crate::keys::{self, Action as KeyAction, Chord, Keys};
use crate::layout::{self, Dir, Node, PaneId};
use crate::mascot::{self, state_color, state_label};
use crate::notes::{self, Notes};
use crate::platform::{self, icon};
use crate::terminal::Pane;
use crate::update;
use crate::view;

#[derive(Clone, Copy)]
struct HeldPointer {
    window: egui::ViewportId,
    /// In that window, and on the whole desktop where windows know their place.
    pos: egui::Pos2,
    global: Option<egui::Pos2>,
    down: bool,
}

struct Tab {
    name: String,
    /// A name the user gave the tab; without one the tab is named after the folder its focused pane is in.
    title: Option<String>,
    root: Node,
    focused: PaneId,
    /// When set, only this pane is shown, filling the tab.
    zoom: Option<PaneId>,
    /// 0: the tab is in the main window. Otherwise the id of its own OS window (a tab moved out of the main
    /// window lives there alone; the main tab bar leaves it out).
    win: u64,
    /// That window's outer position and inner size [x, y, w, h], saved with the layout so it comes back in place.
    win_rect: Option<[f32; 4]>,
    /// The folder view's folder while it is locked for this tab.
    files_root: Option<String>,
}

impl Tab {
    fn new(name: String, root: Node, focused: PaneId) -> Self {
        Tab { name, title: None, root, focused, zoom: None, win: 0, win_rect: None, files_root: None }
    }
}

/// Where the pane menu (or its shortcut) moves a pane.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
/// Rearranging panes inside their tab (pane menu, or dragging a pane by its name tag / with Ctrl+Alt).
enum PaneOp {
    Close,
    Swap(PaneId),
    Flip,
    Place(PaneId, layout::Side),
}

/// Where a dragged pane lands.
#[derive(Clone, Copy)]
enum DropTo {
    /// Beside another pane (`None`: swap with it).
    Pane(PaneId, Option<layout::Side>),
    /// Into a tab, beside its focused pane.
    Tab(usize),
    NewTab,
}

enum PaneMove {
    NewTab,
    NewWindow,
    /// Into the tab with this index, beside its focused pane.
    ToTab(usize),
}

/// What one pane contributes to the status strip under its tab.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Seg {
    /// A terminal with no Claude in it.
    Shell,
    Claude(AgentState),
    Doc,
}

/// A read-only live window following one subagent.
struct Feed {
    parent: PaneId,
    agent_id: String,
    done_at: Option<Instant>,
}

/// The documents a chat produced, opened from the 📄 chip on its pane or on its agents-panel card.
/// Display strings (and the one existence check per file) are built when it opens, not per frame.
struct DocPicker {
    pane: PaneId,
    /// The chip that opened it: the popup hangs below it, and clicking it again closes it.
    chip: Rect,
    /// Opened from the agents-panel card (else from the pane's chip).
    on_card: bool,
    rows: Vec<PickRow>,
    /// Opened this frame: the click that opened it must not also close it.
    fresh: bool,
}

struct PickRow {
    path: std::path::PathBuf,
    name: String,
    /// "proj\docs · 3m ago · by Explore"
    info: String,
    full: String,
    unseen: bool,
    exists: bool,
}

struct Notice {
    /// Needs the user: removed automatically once its pane stops waiting.
    attention: bool,
    at: Instant,
    pane: PaneId,
    text: String,
    /// "Claude wrote a document": one per pane, replaced by the next.
    doc: bool,
}

/// The least height, in the agents panel, of the agent cards, of the handle below them (with its spacing) and of the
/// git graph (its header and two commits).
const AGENTS_MIN_H: f32 = 60.0;
const SPLIT_H: f32 = 13.0;
const GIT_MIN_H: f32 = 76.0;

pub struct App {
    ctx: egui::Context,
    tabs: Vec<Tab>,
    active: usize,
    panes: HashMap<PaneId, Pane>,
    details: HashMap<PaneId, Detected>,
    sessions: HashMap<PaneId, Session>,
    feeds: HashMap<PaneId, Feed>,
    /// Markdown / HTML viewers (`scut open`, or files dropped on the window); in a tab or in their own window.
    /// Shared with the detached windows, which egui draws in their own (deferred) callbacks.
    docs: HashMap<PaneId, Arc<Mutex<Doc>>>,
    /// Toolbar actions from detached windows, applied by the main window.
    doc_outbox: Arc<Mutex<Vec<(PaneId, DocAction)>>>,
    next_doc: u64,
    icon: Arc<egui::IconData>,
    /// Last side pane (feed or `scut ctl run`) opened next to a given pane, so new ones stack.
    side_anchor: HashMap<PaneId, PaneId>,
    notices: VecDeque<Notice>,
    integ: Integration,
    client: Option<Arc<Client>>,
    next_feed: u64,
    last_ws: String,
    last_ws_at: Instant,
    quit_armed: Option<Instant>,
    git: gitview::Watcher,
    /// Per-project notes under the git graph.
    notes: Notes,
    /// Folder tree of the project, above the notes.
    files: Files,
    /// The project the folder view follows (focused pane's repo root or folder), and a folder browsed to from it
    /// (up a level / show from here): (that project, the folder).
    files_project: String,
    files_nav: Option<(String, String)>,
    sys: sysstats::Sampler,
    /// Last reported working directory of each shell (written by the shell prompt hook).
    pane_cwd: HashMap<PaneId, String>,
    /// The tab whose name is being edited, and the text so far.
    renaming: Option<(usize, String)>,
    /// Window size/place and the agents panel width, saved for the next window.
    win: crate::winstate::WinState,
    side_default: f32,
    show_overview: bool,
    /// Which parts of the agents panel are shown (a saved preference).
    sections: Sections,
    /// Repository root for the notes and files while the git section (and its watcher) is off: (directory, root).
    notes_root: (String, String),
    auto_feed: bool,
    /// Share of the agents panel (above the notes) given to the agent cards; the git graph gets the rest.
    /// Dragged with the handle between them, saved with the workspace.
    git_split: f32,
    /// Where the handle between them was drawn last (test automation).
    split_rect: Rect,
    show_help: bool,
    /// Keyboard shortcuts (defaults + keys.json, re-read when it changes).
    keys: Keys,
    /// Shortcut presses found this frame (kept to reuse its allocation).
    key_hits: Vec<(Chord, KeyAction)>,
    last_title: String,
    last_waiting: usize,
    pending_close: Vec<PaneId>,
    /// Shells that were killed from outside: when to replace them, and what their pane was (see `pane_meta`).
    killed: HashMap<PaneId, (Instant, Value)>,
    /// Claude sessions that ended without the user quitting them (id, directory), perhaps along with their shell.
    cut_off: HashMap<PaneId, (Instant, String, String)>,
    doc_picker: Option<DocPicker>,
    /// A docs chip clicked this frame (pane, chip rect, on the agents-panel card).
    chip_click: Option<(PaneId, Rect, bool)>,
    /// Test automation (SCUTTLE_DEV=1): lets `scut ctl send|key|dump|tab|claude_tab|close` drive the UI.
    dev: bool,
    /// Dev-mode synthetic pointer events (`scut ctl mouse`), fed to egui one batch per frame.
    dev_input: VecDeque<Vec<egui::Event>>,
    last_detect: Instant,
    last_poll: Instant,
    last_model_scan: Instant,
    error: Option<String>,
    updater: update::Updater,
    /// Ask before an update that restarts sessions while Claude is busy.
    update_prompt: bool,
    /// Apply the pending update as soon as every Claude session is idle.
    update_when_idle: bool,
    update_relaunching: bool,
    /// Saved layout to rebuild in a fresh daemon (after an update that restarted sessions).
    restore_from: Option<Value>,
    /// Id for the next tab moved into its own window.
    next_win: u64,
    /// Where each open tab window was first placed: its builder must not change while it is open (egui would
    /// move the window back), so the live geometry goes to `Tab::win_rect` instead.
    win_spawn: HashMap<u64, Option<[f32; 4]>>,
    /// The window whose keys are being handled (0: the main window): shortcuts act on its tab.
    key_win: u64,
    /// A pane menu choice made this frame, applied after drawing.
    pane_move: Option<(PaneId, PaneMove)>,
    pane_op: Option<(PaneId, PaneOp)>,
    /// The pane being dragged to a new place (in its tab, another tab or another window), and where it would
    /// land if let go now (found afresh every frame by whichever window the cursor is over).
    pane_drag: Option<PaneId>,
    /// The mouse as egui last reported it with a button down, for systems that can't be asked for it.
    held_ptr: std::cell::Cell<Option<HeldPointer>>,
    drop_to: Option<DropTo>,
    /// Tab windows to return to the main window (their "Back" button or close box), applied after drawing.
    win_back: Vec<u64>,
    /// Dev mode: the window `scut ctl` input goes to (0: main), its pending synthetic events, frames drawn per window.
    dev_win: u64,
    dev_win_input: VecDeque<Vec<egui::Event>>,
    dev_frames: HashMap<u64, u64>,
}

/// Ids of subagent feed windows (not backed by a shell) live far above daemon pane ids.
const FEED_BASE: u64 = 1 << 48;
/// Ids of document viewers, above the feeds.
const DOC_BASE: u64 = 1 << 49;


fn fmt_dur(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);
        if std::env::var_os("SCUTTLE_DEV").is_some() {
            cc.egui_ctx.add_plugin(docview::DevClipboard);
            if let Some(gl) = &cc.gl {
                use eframe::glow::HasContext;
                // SAFETY: querying strings from the current GL context.
                let info = unsafe { format!("{} | {} | {}", gl.get_parameter_string(eframe::glow::RENDERER), gl.get_parameter_string(eframe::glow::VENDOR), gl.get_parameter_string(eframe::glow::VERSION)) };
                let _ = std::fs::write(std::env::temp_dir().join("ct-gl.txt"), info);
            }
        }
        // An update that changes the daemon protocol left the layout on disk: end the old daemon (its sessions
        // can't be attached by this version) and rebuild everything in a fresh one.
        let mut restore_from = None;
        if std::fs::remove_file(update::resume_marker()).is_ok() {
            restore_from = std::fs::read_to_string(update::saved_workspace()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
            for _ in 0..50 {
                if !crate::client::shutdown_daemon() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let (client, integ, err) = match Client::connect(&cc.egui_ctx) {
            Ok(c) => {
                let mut i = Integration::attach(c.welcome.run_dir.clone());
                // The daemon may predate this window (updates keep it running): give it our prompt and scut.
                i.refresh_assets();
                (Some(c), i, None)
            }
            Err(e) => (None, Integration::attach(std::path::PathBuf::new()), Some(e)),
        };
        let (keys, key_issues) = Keys::load(&crate::proto::base_dir());
        let geo = crate::winstate::load();
        let mut app = Self {
            ctx: cc.egui_ctx.clone(),
            tabs: Vec::new(),
            active: 0,
            panes: HashMap::new(),
            details: HashMap::new(),
            sessions: HashMap::new(),
            feeds: HashMap::new(),
            docs: HashMap::new(),
            doc_outbox: Arc::new(Mutex::new(Vec::new())),
            next_doc: 0,
            icon: Arc::new(crate::window_icon()),
            side_anchor: HashMap::new(),
            notices: VecDeque::new(),
            integ,
            client,
            next_feed: 0,
            last_ws: String::new(),
            last_ws_at: Instant::now(),
            quit_armed: None,
            git: gitview::Watcher::start(cc.egui_ctx.clone()),
            notes: Notes::new(),
            files: {
                let mut f = Files::new();
                if std::env::var_os("SCUTTLE_DEV").is_some() {
                    f.dev_rows = Some(Vec::new());
                }
                f
            },
            files_project: String::new(),
            files_nav: None,
            sys: sysstats::Sampler::new(),
            pane_cwd: HashMap::new(),
            renaming: None,
            win: crate::winstate::WinState::new(geo),
            side_default: geo.side.unwrap_or(540.0),
            show_overview: true,
            sections: Sections::load(),
            notes_root: (String::new(), String::new()),
            auto_feed: true,
            git_split: 0.52,
            split_rect: Rect::NOTHING,
            show_help: false,
            keys,
            key_hits: Vec::new(),
            last_title: String::new(),
            last_waiting: 0,
            pending_close: Vec::new(),
            killed: HashMap::new(),
            cut_off: HashMap::new(),
            doc_picker: None,
            chip_click: None,
            dev: std::env::var_os("SCUTTLE_DEV").is_some(),
            dev_input: VecDeque::new(),
            last_detect: Instant::now(),
            last_poll: Instant::now(),
            last_model_scan: Instant::now(),
            error: None,
            updater: update::Updater::new(true),
            update_prompt: false,
            update_when_idle: false,
            update_relaunching: false,
            restore_from,
            next_win: 1,
            win_spawn: HashMap::new(),
            key_win: 0,
            pane_move: None,
            pane_op: None,
            pane_drag: None,
            held_ptr: Default::default(),
            drop_to: None,
            win_back: Vec::new(),
            dev_win: 0,
            dev_win_input: VecDeque::new(),
            dev_frames: HashMap::new(),
        };
        if let Some(e) = &err {
            let _ = std::fs::create_dir_all(crate::proto::base_dir());
            let _ = std::fs::write(crate::proto::base_dir().join("client-error.log"), e);
        }
        app.error = err;
        app.attach_existing();
        app.key_notices(key_issues);
        app
    }

    /// Ask the daemon for a shell pane. `cmd` is a shell command run after init (shell stays open after it).
    fn spawn_pane(&mut self, cmd: Option<&str>, claude: bool, label: Option<String>) -> Option<PaneId> {
        let client = self.client.clone()?;
        match client.spawn(cmd, claude, label.as_deref(), 100, 30) {
            Ok((id, h)) => {
                let label = label.unwrap_or_else(|| if claude { "claude".into() } else { "shell".into() });
                self.panes.insert(id, Pane::new(id, h, client, claude, label));
                Some(id)
            }
            Err(e) => {
                self.error = Some(format!("failed to spawn shell: {e}"));
                None
            }
        }
    }

    /// Forget a pane and tell the daemon to kill its shell (unless it already exited).
    fn remove_pane(&mut self, id: PaneId) {
        if let Some(p) = self.panes.remove(&id) {
            if !p.has_exited() {
                p.kill();
            }
        }
    }

    /// Rebuild the window from what the daemon kept alive: panes, saved layout, and agent state.
    fn attach_existing(&mut self) {
        let Some(client) = self.client.clone() else { return };
        let ws = client.welcome.workspace.clone().unwrap_or(Value::Null);
        for &id in &client.welcome.panes {
            if let Some(h) = client.handle(id) {
                let meta = &ws["panes"][id.to_string()];
                let claude = meta["claude"].as_bool().unwrap_or(false);
                let label = meta["label"].as_str().map(String::from).unwrap_or_else(|| "shell".into());
                let mut p = Pane::new(id, h, client.clone(), claude, label);
                p.one_off = meta["one_off"].as_bool().unwrap_or(false);
                self.panes.insert(id, p);
            }
        }
        // A daemon without shells (first start after a reboot or crash, or they were all killed while no window was
        // open) gets the last layout kept on disk; closing the last tab on purpose removed that file.
        let saved = self.restore_from.take().or_else(|| if client.welcome.panes.is_empty() { read_layout() } else { None });
        match saved.filter(|_| client.welcome.panes.is_empty()) {
            Some(saved) => {
                let ws = self.respawn_from(&saved);
                self.restore_layout(&ws);
            }
            None => self.restore_layout(&ws),
        }
        // Hook events written while we were away rebuild the agent overview (without re-raising banners).
        let (events, _) = self.integ.poll();
        for (pane, p) in events {
            self.handle_event(pane, &p, true);
        }
        // Documents from before the window (re)started stay listed, but nothing is "new" about them now.
        for s in self.sessions.values_mut() {
            s.mark_docs_seen();
        }
        let done: Vec<PaneId> = self
            .feeds
            .iter()
            .filter(|(_, f)| {
                self.sessions.get(&f.parent).and_then(|s| s.subs.iter().find(|a| a.id == f.agent_id)).map_or(false, |a| a.state == AgentState::Done)
            })
            .map(|(i, _)| *i)
            .collect();
        for i in done {
            if let Some(f) = self.feeds.get_mut(&i) {
                f.done_at = Some(Instant::now());
            }
        }
        if self.tabs.is_empty() {
            self.new_tab(false);
        }
    }

    /// Recreate the panes of a saved layout in a fresh daemon: shells start in their last directory and
    /// Claude panes resume their conversation. Returns the layout rewritten for the new pane ids.
    fn respawn_from(&mut self, saved: &Value) -> Value {
        let mut ids: HashMap<PaneId, PaneId> = HashMap::new();
        let mut meta_out = serde_json::Map::new();
        for t in saved["tabs"].as_array().into_iter().flatten() {
            let Ok(root) = serde_json::from_value::<Node>(t["root"].clone()) else { continue };
            let mut leaves = Vec::new();
            root.leaves(&mut leaves);
            for old in leaves {
                let meta = &saved["panes"][old.to_string()];
                if meta.is_null() || ids.contains_key(&old) {
                    continue; // feeds and documents are not shells
                }
                let label = meta["label"].as_str().map(String::from);
                let (cmd, claude) = respawn_cmd(meta);
                if let Some(new) = self.spawn_pane(cmd.as_deref(), claude, label) {
                    ids.insert(old, new);
                    meta_out.insert(new.to_string(), meta.clone());
                }
            }
        }
        let map = |id: PaneId| ids.get(&id).copied().unwrap_or(u64::MAX);
        let tabs: Vec<Value> = saved["tabs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| {
                let mut root = serde_json::from_value::<Node>(t["root"].clone()).ok()?;
                root.map_ids(&map);
                Some(serde_json::json!({ "name": t["name"], "title": t["title"], "files_root": t["files_root"], "root": root, "focused": t["focused"].as_u64().map(map), "zoom": t["zoom"].as_u64().map(map), "win": t["win"], "win_rect": t["win_rect"] }))
            })
            .collect();
        let detached: Vec<Value> = saved["docs"].as_array().into_iter().flatten().filter(|d| d["detached"].as_bool() == Some(true)).cloned().collect();
        serde_json::json!({
            "tabs": tabs, "active": saved["active"], "panes": meta_out, "auto_feed": saved["auto_feed"],
            "feeds": [], "anchors": [], "docs": detached, "next_feed": saved["next_feed"], "next_doc": saved["next_doc"],
        })
    }

    /// Put new shells in the place of ones that were killed from outside, Claude conversations resumed.
    fn revive_killed(&mut self) {
        let mut due: Vec<PaneId> = self.killed.iter().filter(|(_, (at, _))| *at <= Instant::now()).map(|(id, _)| *id).collect();
        due.sort();
        let (mut n, mut first) = (0, None);
        for old in due {
            let Some((_, meta)) = self.killed.remove(&old) else { continue };
            let (cmd, claude) = respawn_cmd(&meta);
            let Some(new) = self.spawn_pane(cmd.as_deref(), claude, meta["label"].as_str().map(String::from)) else {
                self.killed.insert(old, (Instant::now() + Duration::from_secs(30), meta));
                break; // spawning can take seconds to fail: the others wait for the next frame
            };
            let map = |id: PaneId| if id == old { new } else { id };
            for t in &mut self.tabs {
                t.root.map_ids(&map);
                t.focused = map(t.focused);
                t.zoom = t.zoom.map(map);
            }
            self.side_anchor = self.side_anchor.drain().map(|(k, v)| (map(k), map(v))).collect();
            if let Some(cwd) = self.pane_cwd.remove(&old) {
                self.pane_cwd.insert(new, cwd);
            }
            self.close_pane(old); // no longer in any tab: only forgets it and its feeds
            n += 1;
            first.get_or_insert(new);
        }
        if let Some(pane) = first {
            let s = if n == 1 { "" } else { "s" };
            let text = if cfg!(windows) {
                format!("Windows closed {n} shell{s} (a PowerShell update does this). Reopened, with Claude conversations resumed.")
            } else {
                format!("{n} shell{s} ended unexpectedly. Reopened, with Claude conversations resumed.")
            };
            self.notices.push_back(Notice { attention: false, at: Instant::now(), pane, text, doc: false });
        }
    }

    /// What it takes to bring a pane back in a new shell.
    fn pane_meta(&self, id: PaneId, p: &Pane) -> Value {
        if let Some((_, meta)) = self.killed.get(&id) {
            return meta.clone();
        }
        let sess = self.sessions.get(&id);
        serde_json::json!({
            "label": p.label,
            "claude": p.launched_claude,
            "one_off": p.one_off,
            "cwd": self.pane_cwd.get(&id),
            "claude_session": sess.map(|s| &s.session_id).filter(|s| !s.is_empty()),
            "claude_cwd": sess.map(|s| &s.cwd).filter(|s| !s.is_empty()),
        })
    }

    fn restore_layout(&mut self, ws: &Value) {
        self.auto_feed = ws["auto_feed"].as_bool().unwrap_or(true);
        self.git_split = ws["git_split"].as_f64().map_or(0.52, |v| (v as f32).clamp(0.02, 0.98));
        self.next_feed = ws["next_feed"].as_u64().unwrap_or(0);
        let mut feed_meta: HashMap<PaneId, (PaneId, String)> = HashMap::new();
        for f in ws["feeds"].as_array().into_iter().flatten() {
            if let (Some(id), Some(parent), Some(agent)) = (f["id"].as_u64(), f["parent"].as_u64(), f["agent_id"].as_str()) {
                if self.panes.contains_key(&parent) {
                    feed_meta.insert(id, (parent, agent.to_string()));
                }
            }
        }
        self.next_doc = ws["next_doc"].as_u64().unwrap_or(0);
        let mut doc_meta: HashMap<PaneId, String> = HashMap::new();
        for d in ws["docs"].as_array().into_iter().flatten() {
            if let (Some(id), Some(path)) = (d["id"].as_u64(), d["path"].as_str()) {
                if d["detached"].as_bool().unwrap_or(false) {
                    self.docs.insert(id, shared(Doc::open(path.into(), true)));
                } else {
                    doc_meta.insert(id, path.to_string());
                }
            }
        }
        for t in ws["tabs"].as_array().into_iter().flatten() {
            let Ok(root) = serde_json::from_value::<Node>(t["root"].clone()) else { continue };
            let mut leaves = Vec::new();
            root.leaves(&mut leaves);
            let mut root = Some(root);
            for id in leaves {
                // shells that exited while we were away are gone from the daemon; drop them from the layout
                if !(self.panes.contains_key(&id) || feed_meta.contains_key(&id) || doc_meta.contains_key(&id)) {
                    root = root.and_then(|r| r.remove(id));
                }
            }
            let Some(root) = root else { continue };
            let mut lv = Vec::new();
            root.leaves(&mut lv);
            if !lv.iter().any(|i| self.panes.contains_key(i)) {
                continue;
            }
            let focused = t["focused"].as_u64().filter(|f| lv.contains(f)).unwrap_or(lv[0]);
            let zoom = t["zoom"].as_u64().filter(|z| lv.contains(z));
            for id in &lv {
                if let Some((parent, agent_id)) = feed_meta.get(id) {
                    self.feeds.insert(*id, Feed { parent: *parent, agent_id: agent_id.clone(), done_at: None });
                }
                if let Some(path) = doc_meta.get(id) {
                    self.docs.insert(*id, shared(Doc::open(path.into(), false)));
                }
            }
            let name = t["name"].as_str().unwrap_or("shell").to_string();
            let title = t["title"].as_str().map(String::from);
            // Layouts from before tab windows have no "win": the tab is in the main window.
            let (win, win_rect) = saved_window(t);
            self.next_win = self.next_win.max(win + 1);
            let files_root = t["files_root"].as_str().map(String::from);
            self.tabs.push(Tab { name, title, root, focused, zoom, win, win_rect, files_root });
        }
        self.active = (ws["active"].as_u64().unwrap_or(0) as usize).min(self.tabs.len().saturating_sub(1));
        self.fix_active();
        for pair in ws["anchors"].as_array().into_iter().flatten() {
            if let (Some(k), Some(v)) = (pair[0].as_u64(), pair[1].as_u64()) {
                if self.tab_of(k).is_some() && self.tab_of(v).is_some() {
                    self.side_anchor.insert(k, v);
                }
            }
        }
        // Shells the saved layout does not know about (e.g. the window crashed before saving) still get a tab.
        let mut placed = Vec::new();
        for t in &self.tabs {
            t.root.leaves(&mut placed);
        }
        let mut stray: Vec<PaneId> = self.panes.keys().copied().filter(|id| !placed.contains(id)).collect();
        stray.sort();
        for id in stray {
            self.tabs.push(Tab::new("recovered".into(), Node::Leaf(id), id));
        }
    }

    fn workspace_json(&self) -> Value {
        let panes: serde_json::Map<String, Value> = self
            .panes
            .iter()
            .map(|(id, p)| (id.to_string(), self.pane_meta(*id, p)))
            .collect();
        serde_json::json!({
            "tabs": self.tabs.iter().map(|t| {
                let mut v = serde_json::json!({ "name": t.name, "title": t.title, "root": t.root, "focused": t.focused, "zoom": t.zoom });
                if let Some(f) = &t.files_root {
                    v["files_root"] = f.as_str().into();
                }
                if t.win != 0 {
                    v["win"] = t.win.into();
                    v["win_rect"] = serde_json::json!(t.win_rect);
                }
                v
            }).collect::<Vec<_>>(),
            "active": self.active,
            "panes": panes,
            "feeds": self.feeds.iter().map(|(id, f)| serde_json::json!({ "id": id, "parent": f.parent, "agent_id": f.agent_id })).collect::<Vec<_>>(),
            "anchors": self.side_anchor.iter().map(|(k, v)| serde_json::json!([k, v])).collect::<Vec<_>>(),
            "auto_feed": self.auto_feed,
            "git_split": (self.git_split * 100.0).round() / 100.0,
            "next_feed": self.next_feed,
            "docs": self.docs.iter().map(|(id, d)| { let d = d.lock().unwrap(); serde_json::json!({ "id": id, "path": d.path, "detached": d.detached }) }).collect::<Vec<_>>(),
            "next_doc": self.next_doc,
        })
    }

    /// Tell the daemon about the current layout (only when it changed), so a later window can restore it, and
    /// keep a copy on disk so the first window after a reboot can rebuild it in a fresh daemon.
    fn save_workspace(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let Some(client) = &self.client else { return };
        let v = self.workspace_json();
        let s = v.to_string();
        if s != self.last_ws {
            client.save_workspace(&v);
            let tmp = layout_path().with_extension("tmp");
            if std::fs::write(&tmp, &s).is_ok() {
                let _ = std::fs::rename(&tmp, layout_path());
            }
            self.last_ws = s;
        }
    }

    fn new_tab(&mut self, claude: bool) {
        if let Some(id) = self.spawn_pane(claude.then_some("claude"), claude, None) {
            let name = if claude { "claude".to_string() } else { format!("shell {}", self.tabs.len() + 1) };
            self.tabs.push(Tab::new(name, Node::Leaf(id), id));
            self.active = self.tabs.len() - 1;
        }
    }

    fn tab_of(&self, pane: PaneId) -> Option<usize> {
        self.tabs.iter().position(|t| t.root.contains(pane))
    }

    fn split_pane(&mut self, target: PaneId, dir: Dir, ratio: f32, cmd: Option<&str>, claude: bool, label: Option<String>) -> Option<PaneId> {
        let ti = self.tab_of(target)?;
        let id = self.spawn_pane(cmd, claude, label)?;
        if let Some(p) = self.panes.get_mut(&id) {
            p.one_off = cmd.is_some() && !claude;
        }
        self.tabs[ti].root.split(target, id, dir, ratio);
        Some(id)
    }

    fn split_focused(&mut self, dir: Dir, claude: bool) {
        let ti = self.cur_tab();
        let Some(tab) = self.tabs.get(ti) else { return };
        let target = tab.focused;
        if let Some(id) = self.split_pane(target, dir, 0.5, claude.then_some("claude"), claude, None) {
            self.tabs[ti].focused = id;
        }
    }

    /// The tab keyboard actions apply to: the one in the window whose keys are being handled.
    fn cur_tab(&self) -> usize {
        if self.key_win == 0 { self.active } else { self.win_tab(self.key_win).unwrap_or(self.active) }
    }

    /// The tab shown in window `win` (not the main window).
    fn win_tab(&self, win: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.win == win && win != 0)
    }

    fn tab_wins(&self) -> Vec<u64> {
        self.tabs.iter().map(|t| t.win).collect()
    }

    /// Keep `active` on a tab of the main window (tabs in their own windows are not in its tab bar).
    fn fix_active(&mut self) {
        if let Some(i) = nearest_main(&self.tab_wins(), self.active) {
            self.active = i;
        }
    }

    /// Bring a tab into view: switch to it in the main window, or raise its own window.
    fn show_tab(&mut self, ti: usize) {
        match self.tabs.get(ti).map(|t| t.win) {
            Some(0) => self.active = ti,
            Some(w) if !self.dev => self.ctx.send_viewport_cmd_to(term_viewport(w), egui::ViewportCommand::Focus),
            _ => {}
        }
    }

    /// Subagent feeds of `id` in its tab: they move with it.
    fn followers(&self, id: PaneId, ti: usize) -> Vec<PaneId> {
        let mut v: Vec<PaneId> = self.feeds.iter().filter(|(f, x)| x.parent == id && self.tabs[ti].root.contains(**f)).map(|(f, _)| *f).collect();
        v.sort();
        v
    }

    /// Rearrange pane `id` inside its tab.
    fn arrange(&mut self, id: PaneId, op: PaneOp) {
        let Some(ti) = self.tab_of(id) else { return };
        let root = &mut self.tabs[ti].root;
        match op {
            PaneOp::Close => return self.close_pane(id),
            PaneOp::Swap(b) => root.swap(id, b),
            PaneOp::Flip => {
                root.flip(id);
            }
            PaneOp::Place(target, side) => *root = std::mem::replace(root, Node::Leaf(id)).place(id, target, side),
        }
        self.tabs[ti].focused = id;
    }

    /// Move pane `id` (with its subagent feeds) out of its tab, keeping its shell running: into a new tab, a new
    /// window, or beside the focused pane of another tab. A lone pane moving to a new window takes its tab along.
    fn move_pane(&mut self, id: PaneId, to: PaneMove) {
        let Some(ti) = self.tab_of(id) else { return };
        let fol = self.followers(id, ti);
        let mut leaves = Vec::new();
        self.tabs[ti].root.leaves(&mut leaves);
        let alone = leaves.len() == 1 + fol.len();
        match to {
            PaneMove::NewTab if alone => return,
            PaneMove::NewWindow if alone => return self.tab_to_window(ti),
            PaneMove::ToTab(d) if d == ti || d >= self.tabs.len() => return,
            _ => {}
        }
        let root = std::mem::replace(&mut self.tabs[ti].root, Node::Leaf(id));
        let (rest, moved) = root.take_out(id, &fol);
        let mut dst = match to {
            PaneMove::ToTab(d) => Some(d),
            _ => None,
        };
        match rest {
            Some(rest) => {
                let tab = &mut self.tabs[ti];
                let mut lv = Vec::new();
                rest.leaves(&mut lv);
                if !lv.contains(&tab.focused) {
                    tab.focused = lv[0];
                }
                tab.zoom = tab.zoom.filter(|z| lv.contains(z));
                tab.root = rest;
            }
            None => {
                // Only reachable when moving into another tab: the emptied tab goes away.
                self.tabs.remove(ti);
                if ti < self.active {
                    self.active -= 1;
                }
                dst = dst.map(|d| if d > ti { d - 1 } else { d });
            }
        }
        // A side anchor that stays behind (a `scut ctl run` pane) no longer applies.
        if self.side_anchor.get(&id).is_some_and(|a| !fol.contains(a)) {
            self.side_anchor.remove(&id);
        }
        let name = self.panes.get(&id).map(|p| p.label.clone()).unwrap_or_else(|| "shell".into());
        match (to, dst) {
            (PaneMove::NewTab, _) => {
                let at = (ti + 1).min(self.tabs.len());
                self.tabs.insert(at, Tab::new(name, moved, id));
                // From the main window the new tab comes forward; from a tab window it waits in the main tab bar.
                if self.tabs[ti].win == 0 {
                    self.active = at;
                } else if at <= self.active {
                    self.active += 1;
                }
            }
            (PaneMove::NewWindow, _) => {
                let mut t = Tab::new(name, moved, id);
                t.win = self.next_win;
                self.next_win += 1;
                self.tabs.push(t);
            }
            (PaneMove::ToTab(_), Some(d)) => {
                let tab = &mut self.tabs[d];
                let root = std::mem::replace(&mut tab.root, Node::Leaf(id));
                tab.root = root.attach(tab.focused, moved, Dir::Horizontal, 0.5);
                tab.focused = id;
                tab.zoom = None;
                self.show_tab(d);
            }
            _ => {}
        }
        self.fix_active();
    }

    /// Move a whole tab into its own window.
    fn tab_to_window(&mut self, ti: usize) {
        let Some(t) = self.tabs.get_mut(ti).filter(|t| t.win == 0) else { return };
        t.win = self.next_win;
        self.next_win += 1;
        self.renaming = None;
        self.fix_active();
    }

    /// Put a tab window's tab back into the main window's tab bar (its window closes).
    fn win_to_main(&mut self, win: u64) {
        if let Some(ti) = self.win_tab(win) {
            self.tabs[ti].win = 0;
            self.active = ti;
        }
    }

    /// Open a side pane next to `parent`, stacking under the previous side pane if any.
    fn open_side(&mut self, parent: PaneId, cmd: &str, label: Option<String>) {
        let Some(ti) = self.tab_of(parent) else { return };
        let anchor = self.side_anchor.get(&parent).copied().filter(|a| self.tabs[ti].root.contains(*a));
        let Some(id) = self.spawn_pane(Some(cmd), false, label) else { return };
        if let Some(p) = self.panes.get_mut(&id) {
            p.one_off = true;
        }
        let root = &mut self.tabs[ti].root;
        let placed = match anchor {
            Some(a) => root.stack_push(a, id),
            None => root.split_stack(parent, id, 0.62),
        };
        if placed {
            self.side_anchor.insert(parent, id);
        } else {
            self.remove_pane(id);
        }
    }

    fn close_pane(&mut self, id: PaneId) {
        self.remove_pane(id);
        self.killed.remove(&id);
        self.cut_off.remove(&id);
        self.details.remove(&id);
        self.feeds.remove(&id);
        self.docs.remove(&id);
        if self.doc_picker.as_ref().is_some_and(|p| p.pane == id) {
            self.doc_picker = None;
        }
        let session_pane = self.sessions.remove(&id).map(|_| id);
        if let Some(p) = session_pane {
            let orphans: Vec<PaneId> = self.feeds.iter().filter(|(_, f)| f.parent == p).map(|(i, _)| *i).collect();
            for o in orphans {
                self.close_pane(o);
            }
        }
        self.unplace(id);
    }

    /// Take a pane out of its tab's layout (closing the tab if it was the last one there).
    fn unplace(&mut self, id: PaneId) {
        let Some(ti) = self.tab_of(id) else { return };
        let tab = self.tabs.remove(ti);
        match tab.root.remove(id) {
            Some(root) => {
                let mut leaves = Vec::new();
                root.leaves(&mut leaves);
                let focused = if leaves.contains(&tab.focused) { tab.focused } else { leaves[0] };
                self.tabs.insert(ti, Tab { root, focused, zoom: tab.zoom.filter(|z| *z != id), ..tab });
            }
            None => {
                if ti < self.active {
                    self.active -= 1;
                }
            }
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        self.fix_active();
    }

    /// Open a link Ctrl+clicked in pane `pane`: web and mailto links in the default browser / mail app, .md and
    /// .html files in our viewer, other existing files in their default app. Other schemes are refused.
    /// In dev mode nothing external is launched: the open is logged to `<SCUTTLE_HOME>/dev-open.log` instead.
    fn open_link(&mut self, pane: PaneId, link: &str) {
        let dev = self.dev;
        let dev_log = move |what: &str| {
            if dev {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::proto::base_dir().join("dev-open.log")) {
                    let _ = writeln!(f, "{what}");
                }
            }
        };
        let notice = |text: String| Notice { attention: false, at: Instant::now(), pane, text: trunc(&text, 160), doc: false };
        match crate::links::classify(link, self.pane_cwd.get(&pane).map(String::as_str)) {
            crate::links::Target::Web(url) => {
                if dev {
                    dev_log(&format!("web {url}"));
                } else {
                    self.ctx.open_url(egui::OpenUrl::new_tab(url));
                }
            }
            crate::links::Target::File(path) => {
                if docview::is_doc(&path) && path.is_file() {
                    dev_log(&format!("doc {}", path.display()));
                    self.open_doc(pane, path);
                } else if path.exists() {
                    if dev {
                        dev_log(&format!("file {}", path.display()));
                    } else {
                        platform::open_external(&path);
                    }
                } else {
                    dev_log(&format!("missing {}", path.display()));
                    self.notices.push_back(notice(format!("can't open {}: no such file", path.display())));
                }
            }
            crate::links::Target::Refused => {
                dev_log(&format!("refused {link}"));
                self.notices.push_back(notice(format!("not opening {link}: only web, mailto and file links open")));
            }
        }
    }

    /// Show a file (markdown / HTML rendered, others as code) beside `near` (or bring it forward if it is already open).
    fn open_doc(&mut self, near: PaneId, path: std::path::PathBuf) {
        self.doc_opened(&path);
        if let Some((id, detached)) = self.find_doc(&path) {
            if detached {
                if !self.dev {
                    self.ctx.send_viewport_cmd_to(doc_viewport(id), egui::ViewportCommand::Focus);
                }
            } else if let Some(ti) = self.tab_of(id) {
                self.show_tab(ti);
            }
            return;
        }
        let id = DOC_BASE + self.next_doc;
        self.next_doc += 1;
        self.docs.insert(id, shared(Doc::open(path, false)));
        self.place_doc(id, near);
    }

    /// Show a document in its own window straight away (detaching it if it is already open in a pane).
    fn pop_out_doc(&mut self, path: std::path::PathBuf) {
        self.doc_opened(&path);
        match self.find_doc(&path) {
            Some((id, false)) => self.doc_action(id, DocAction::Detach),
            Some((id, true)) => {
                if !self.dev {
                    self.ctx.send_viewport_cmd_to(doc_viewport(id), egui::ViewportCommand::Focus);
                }
            }
            None => {
                let id = DOC_BASE + self.next_doc;
                self.next_doc += 1;
                self.docs.insert(id, shared(Doc::open(path, true)));
            }
        }
    }

    /// The viewer showing `path`, if any: (id, detached).
    fn find_doc(&self, path: &std::path::Path) -> Option<(PaneId, bool)> {
        let key = doc_key(path);
        self.docs.iter().find_map(|(i, d)| {
            let d = d.lock().unwrap();
            (doc_key(&d.path) == key).then_some((*i, d.detached))
        })
    }

    /// The user looked at this file: it is no longer "new" in any chat's document list.
    fn doc_opened(&mut self, path: &std::path::Path) {
        for s in self.sessions.values_mut() {
            s.mark_doc_seen(path);
        }
        self.drop_stale_doc_notices();
    }

    /// A "Claude wrote …" notice goes away once everything it pointed at has been opened.
    fn drop_stale_doc_notices(&mut self) {
        let sessions = &self.sessions;
        self.notices.retain(|n| !n.doc || sessions.get(&n.pane).is_some_and(|s| s.docs_unseen() > 0));
    }

    /// Open or close the document picker of `pane`'s chat, hanging under `chip`.
    fn toggle_picker(&mut self, pane: PaneId, chip: Rect, on_card: bool) {
        if self.doc_picker.as_ref().is_some_and(|p| p.pane == pane) {
            self.doc_picker = None;
            return;
        }
        let Some(s) = self.sessions.get(&pane) else { return };
        self.doc_picker = Some(DocPicker { pane, chip, on_card, rows: picker_rows(s), fresh: true });
    }

    fn doc_picker_ui(&mut self, ctx: &egui::Context) {
        let Some(pk) = self.doc_picker.as_mut() else { return };
        if !self.sessions.get(&pk.pane).is_some_and(|s| !s.docs.is_empty()) {
            self.doc_picker = None;
            return;
        }
        let accent = Color32::from_rgb(120, 165, 245);
        let any_unseen = pk.rows.iter().any(|r| r.unseen);
        let (mut pick, mut close, mut mark_all) = (None, false, false);
        let area = egui::Area::new(egui::Id::new("docpicker"))
            .order(egui::Order::Foreground)
            .fixed_pos(pk.chip.right_bottom() + vec2(0.0, 4.0))
            .pivot(egui::Align2::RIGHT_TOP)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(400.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("📄 Documents from this chat").strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button(icon::CLOSE).clicked() {
                                close = true;
                            }
                            if any_unseen && ui.small_button("mark all seen").clicked() {
                                mark_all = true;
                            }
                        });
                    });
                    ui.separator();
                    // An Area offers last frame's size; ask for room for every row (up to a limit), else it stays clipped.
                    let want = (pk.rows.len() as f32 * 44.0).min(380.0);
                    egui::ScrollArea::vertical().max_height(380.0).min_scrolled_height(want).show(ui, |ui| {
                        for (i, row) in pk.rows.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.set_width(270.0);
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        if row.unseen {
                                            ui.label(RichText::new("●").size(10.0).color(accent)).on_hover_text("new: not opened yet");
                                        }
                                        let col = if row.exists { Color32::from_gray(232) } else { Color32::from_gray(105) };
                                        let name = RichText::new(&row.name).size(13.0).color(col);
                                        let name = if row.exists { name.strong() } else { name.strikethrough() };
                                        ui.add(egui::Label::new(name).truncate()).on_hover_ui(|ui| {
                                            ui.label(&row.full);
                                        });
                                    });
                                    ui.add(egui::Label::new(RichText::new(&row.info).size(11.0).color(Color32::from_gray(130))).truncate());
                                });
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if row.exists {
                                        if ui.small_button(icon::WINDOW).on_hover_text("Pop out into its own window").clicked() {
                                            pick = Some((i, true));
                                        }
                                        if ui.small_button("open").on_hover_text("Open beside this pane").clicked() {
                                            pick = Some((i, false));
                                        }
                                    } else {
                                        ui.label(RichText::new("missing").italics().size(11.0).color(Color32::from_gray(105)));
                                    }
                                });
                            });
                        }
                    });
                });
            });
        // Click anywhere else to dismiss (the chip itself toggles).
        if !pk.fresh && ctx.input(|i| i.pointer.any_pressed()) {
            if let Some(pos) = ctx.input(|i| i.pointer.press_origin()) {
                if !area.response.rect.contains(pos) && !pk.chip.contains(pos) {
                    close = true;
                }
            }
        }
        pk.fresh = false;
        let pane = pk.pane;
        let picked = pick.map(|(i, pop)| (pk.rows[i].path.clone(), pop));
        if mark_all {
            for r in &mut pk.rows {
                r.unseen = false;
            }
            if let Some(s) = self.sessions.get_mut(&pane) {
                s.mark_docs_seen();
            }
            self.drop_stale_doc_notices();
        }
        if let Some((path, pop)) = picked {
            self.doc_picker = None;
            if pop {
                self.pop_out_doc(path);
            } else {
                self.open_doc(pane, path);
            }
        } else if close {
            self.doc_picker = None;
        }
    }

    /// Put a doc into the layout to the right of `near` (or of the active tab's focused pane).
    /// Focus stays where it was, so a doc opened by Claude doesn't take the keyboard away from you.
    fn place_doc(&mut self, id: PaneId, near: PaneId) {
        let (ti, target) = match self.tab_of(near) {
            Some(ti) => (ti, near),
            None => match self.tabs.get(self.active) {
                Some(t) => (self.active, t.focused),
                None => {
                    self.tabs.push(Tab::new("docs".into(), Node::Leaf(id), id));
                    self.active = self.tabs.len() - 1;
                    return;
                }
            },
        };
        let mut leaves = Vec::new();
        self.tabs[ti].root.leaves(&mut leaves);
        // A doc already showing in this tab: stack the new one under it instead of narrowing the shell again.
        let docked = leaves.iter().copied().filter(|l| *l != id && self.docs.contains_key(l)).max();
        let tab = &mut self.tabs[ti];
        let placed = match docked {
            Some(d) => tab.root.split(d, id, Dir::Vertical, 0.5),
            None => tab.root.split(target, id, Dir::Horizontal, 0.5),
        };
        // Panes inside a feed row / side stack can't be split on their own: put the doc beside the whole tab.
        if !placed {
            let old = std::mem::replace(&mut tab.root, Node::Leaf(id));
            tab.root = Node::Split { dir: Dir::Horizontal, ratio: 0.55, a: Box::new(old), b: Box::new(Node::Leaf(id)) };
        }
        tab.zoom = None;
        self.show_tab(ti);
    }

    fn doc_action(&mut self, id: PaneId, action: DocAction) {
        match action {
            DocAction::None => {}
            DocAction::Close => self.close_pane(id),
            DocAction::Detach => {
                self.unplace(id);
                if let Some(d) = self.docs.get(&id) {
                    d.lock().unwrap().detached = true;
                }
            }
            DocAction::Dock => {
                if let Some(d) = self.docs.get(&id) {
                    d.lock().unwrap().detached = false;
                    let near = self.tabs.get(self.active).map(|t| t.focused).unwrap_or(0);
                    self.place_doc(id, near);
                }
            }
        }
    }

    /// Detached docs, each in its own native window. Deferred viewports: a window repaints only for its own
    /// input or when its file changes, not every time the main window does.
    fn doc_windows(&mut self, ctx: &egui::Context) {
        let pending = std::mem::take(&mut *self.doc_outbox.lock().unwrap());
        for (id, a) in pending {
            self.doc_action(id, a);
        }
        for id in self.detached_docs() {
            let Some(doc) = self.docs.get(&id).cloned() else { continue };
            let title = format!("{} · scuttle", doc.lock().unwrap().title());
            let mut vb = egui::ViewportBuilder::default().with_title(title).with_icon(self.icon.clone()).with_inner_size([820.0, 900.0]);
            if self.dev {
                vb = vb.with_active(false).with_position([-3000.0, 100.0]).with_taskbar(false);
            }
            let outbox = self.doc_outbox.clone();
            ctx.show_viewport_deferred(doc_viewport(id), vb, move |ui, _| {
                let action = if ui.input(|i| i.viewport().close_requested()) {
                    DocAction::Close
                } else {
                    let mut a = DocAction::None;
                    egui::CentralPanel::default().frame(egui::Frame::new().fill(view::BG)).show(ui, |ui| a = doc.lock().unwrap().show(ui, id, true));
                    a
                };
                if action != DocAction::None {
                    outbox.lock().unwrap().push((id, action));
                    ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                }
            });
        }
    }

    fn detached_docs(&self) -> Vec<PaneId> {
        let mut ids: Vec<PaneId> = self.docs.iter().filter(|(_, d)| d.lock().unwrap().detached).map(|(i, _)| *i).collect();
        ids.sort();
        ids
    }

    fn focus_pane(&mut self, id: PaneId) {
        if let Some(ti) = self.tab_of(id) {
            self.tabs[ti].focused = id;
            self.show_tab(ti);
        }
    }

    fn cycle_focus(&mut self, delta: i32) {
        let ti = self.cur_tab();
        let Some(tab) = self.tabs.get_mut(ti) else { return };
        let mut leaves = Vec::new();
        tab.root.leaves(&mut leaves);
        let i = leaves.iter().position(|&l| l == tab.focused).unwrap_or(0) as i32;
        tab.focused = leaves[(i + delta).rem_euclid(leaves.len() as i32) as usize];
    }

    /// Combined state for a PTY pane: hook data if present, otherwise screen heuristics.
    fn pane_state(&self, id: PaneId) -> Option<AgentState> {
        if let Some(s) = self.sessions.get(&id) {
            if s.main.state == AgentState::Waiting || s.subs.iter().any(|a| a.state == AgentState::Waiting) {
                return Some(AgentState::Waiting);
            }
            if s.main.state == AgentState::Working || s.active_subs() > 0 {
                return Some(AgentState::Working);
            }
            return Some(AgentState::Idle);
        }
        match self.panes.get(&id)?.claude {
            ClaudeState::None => None,
            ClaudeState::Idle => Some(AgentState::Idle),
            ClaudeState::Working => Some(AgentState::Working),
            ClaudeState::Waiting => Some(AgentState::Waiting),
        }
    }

    /// A pane's segment in its tab's status strip; None for subagent feeds.
    fn strip_seg(&self, id: PaneId) -> Option<Seg> {
        if self.docs.contains_key(&id) {
            return Some(Seg::Doc);
        }
        if self.feeds.contains_key(&id) {
            return None;
        }
        Some(self.pane_state(id).map_or(Seg::Shell, Seg::Claude))
    }

    /// Hover text of a tab's strip: one line per pane, in layout order. Built only while hovered.
    fn strip_tooltip(&self, ui: &mut Ui, leaves: &[PaneId], zoom: Option<PaneId>) {
        let mut feeds = 0;
        for &id in leaves {
            let Some(seg) = self.strip_seg(id) else {
                feeds += 1;
                continue;
            };
            let name = if let Some(d) = self.docs.get(&id) {
                d.lock().unwrap().title()
            } else if let Some(s) = self.sessions.get(&id) {
                Self::session_title(s)
            } else if let Some(p) = self.panes.get(&id) {
                shell_name(&p.title(), &p.label)
            } else {
                continue;
            };
            let what = match seg {
                Seg::Shell => "shell",
                Seg::Doc => "document",
                Seg::Claude(s) => state_label(s),
            };
            ui.horizontal(|ui| {
                let (sw, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                ui.painter().rect_filled(sw, 2.0, seg_color(seg));
                ui.label(name);
                let tail = if zoom == Some(id) { format!("{what} · zoomed") } else { what.to_string() };
                ui.label(RichText::new(tail).weak());
            });
        }
        if feeds > 0 {
            ui.label(RichText::new(format!("+ {feeds} subagent feed{}", if feeds == 1 { "" } else { "s" })).weak());
        }
    }

    fn jump_attention(&mut self) {
        let mut waiting: Vec<PaneId> =
            self.panes.keys().copied().filter(|id| self.pane_state(*id) == Some(AgentState::Waiting)).collect();
        waiting.sort();
        let cur = self.tabs.get(self.active).map(|t| t.focused);
        let next = waiting.iter().find(|&&id| Some(id) > cur).or(waiting.first()).copied();
        if let Some(id) = next {
            self.focus_pane(id);
        }
    }

    /// Problems found in keys.json, shown as notices.
    fn key_notices(&mut self, issues: Vec<String>) {
        let pane = self.tabs.get(self.active).map(|t| t.focused).unwrap_or(0);
        for text in issues {
            self.notices.push_back(Notice { attention: false, at: Instant::now(), pane, text: trunc(&text, 200), doc: false });
        }
        while self.notices.len() > 20 {
            self.notices.pop_front();
        }
    }

    /// Run the shortcuts pressed this frame (bindings from `keys`), before the terminal sees the keys.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        // keys.json: a stat every couple of seconds while focused (dev windows are never focused), no parsing.
        // (Tab windows only run the bindings: the main window does the watching.)
        if self.key_win == 0 {
            let focused = self.dev || ctx.input(|i| i.focused);
            if let Some(mut issues) = self.keys.poll(focused) {
                if issues.is_empty() {
                    issues.push(format!("Shortcuts reloaded from {}", self.keys.path().display()));
                }
                self.key_notices(issues);
            }
        }
        // While the notes editor has the keyboard, keys meant for the program stay with the editor.
        let notes_focus = ctx.memory(|m| m.has_focus(notes::edit_id()) || m.has_focus(rename_id()));
        let mut hits = std::mem::take(&mut self.key_hits);
        hits.clear();
        let bindings = &self.keys.bindings;
        ctx.input_mut(|i| {
            if !i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })) {
                return;
            }
            let mut alt_send = false;
            i.events.retain(|e| {
                let egui::Event::Key { key, physical_key, pressed: true, modifiers, .. } = e else { return true };
                match keys::lookup(bindings, *key, *physical_key, *modifiers) {
                    Some((_, KeyAction::Send)) if notes_focus => true,
                    Some(hit) => {
                        alt_send |= hit.1 == KeyAction::Send && hit.0.alt && !hit.0.ctrl;
                        hits.push(hit);
                        false
                    }
                    None => true,
                }
            });
            if alt_send {
                // Alt+<char> also arrives as text: it was sent with the key already.
                i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
            }
        });
        for &(chord, action) in &hits {
            self.run_key_action(ctx, chord, action);
        }
        self.key_hits = hits;
    }

    fn run_key_action(&mut self, ctx: &egui::Context, chord: Chord, action: KeyAction) {
        // Tab switching is about the main window's tab bar; in a tab window it does nothing.
        let main = if self.key_win == 0 { main_tabs(&self.tab_wins()) } else { Vec::new() };
        let n = main.len();
        let pos = main.iter().position(|&i| i == self.active).unwrap_or(0);
        let cur = self.cur_tab();
        match action {
            KeyAction::NewTab => self.new_tab(false),
            KeyAction::NewClaudeTab => self.new_tab(true),
            KeyAction::SplitSideBySide => self.split_focused(Dir::Horizontal, false),
            KeyAction::SplitStacked => self.split_focused(Dir::Vertical, false),
            KeyAction::SplitClaude => self.split_focused(Dir::Horizontal, true),
            KeyAction::Close => {
                if let Some(t) = self.tabs.get(cur) {
                    let f = t.focused;
                    self.close_pane(f);
                }
            }
            KeyAction::QuitAll => {
                if self.quit_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(4)) {
                    if let Some(c) = &self.client {
                        c.shutdown_daemon();
                    }
                    forget_layout();
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
                } else {
                    self.quit_armed = Some(Instant::now());
                    let pane = self.tabs.get(self.active).map(|t| t.focused).unwrap_or(0);
                    let text = format!("Press {} again to close ALL sessions and quit. (Just closing the window keeps them running.)", keys::chord_label(&chord));
                    self.notices.push_back(Notice { attention: false, at: Instant::now(), pane, text, doc: false });
                }
            }
            KeyAction::TogglePanel => self.show_overview = !self.show_overview,
            KeyAction::ToggleFeeds => self.auto_feed = !self.auto_feed,
            KeyAction::JumpAttention => self.jump_attention(),
            KeyAction::Zoom => {
                if let Some(t) = self.tabs.get_mut(cur) {
                    t.zoom = if t.zoom.is_some() { None } else { Some(t.focused) };
                }
            }
            KeyAction::PaneToTab => {
                if let Some(f) = self.tabs.get(cur).map(|t| t.focused) {
                    self.move_pane(f, PaneMove::NewTab);
                }
            }
            KeyAction::PaneToWindow => {
                let Some(t) = self.tabs.get(cur) else { return };
                let mut lv = Vec::new();
                t.root.leaves(&mut lv);
                let (f, win) = (t.focused, t.win);
                // A tab window holding just this pane (and its feeds): the shortcut toggles it back.
                if win != 0 && lv.len() == 1 + self.followers(f, cur).len() {
                    self.win_to_main(win);
                } else {
                    self.move_pane(f, PaneMove::NewWindow);
                }
            }
            KeyAction::NextTab if n > 0 => self.active = main[(pos + 1) % n],
            KeyAction::PrevTab if n > 0 => self.active = main[(pos + n - 1) % n],
            // Like a browser: a tab number past the last tab does nothing.
            KeyAction::Tab(k) if (k as usize) <= n => self.active = main[k as usize - 1],
            KeyAction::LastTab if n > 0 => self.active = main[n - 1],
            KeyAction::NextPane => self.cycle_focus(1),
            KeyAction::PrevPane => self.cycle_focus(-1),
            KeyAction::Send => {
                let target = self.tabs.get(cur).map(|t| t.focused);
                if let Some(p) = target.and_then(|id| self.panes.get(&id)) {
                    let m = Modifiers { ctrl: chord.ctrl, shift: chord.shift, alt: chord.alt, command: chord.ctrl, mac_cmd: false };
                    if let Some(b) = view::pane_key_bytes(p, chord.key, m) {
                        p.write(&b);
                    }
                }
            }
            _ => {}
        }
    }

    /// "Edit shortcuts": create keys.json with the defaults if needed and open it in its default app (in dev
    /// mode only logged to dev-open.log).
    fn edit_keys(&mut self) {
        let path = self.keys.path().to_path_buf();
        if let Err(e) = self.keys.ensure_file() {
            self.key_notices(vec![format!("can't create {}: {e}", path.display())]);
            return;
        }
        if self.dev {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::proto::base_dir().join("dev-open.log")) {
                let _ = writeln!(f, "keys {}", path.display());
            }
        } else {
            platform::open_external(&path);
        }
    }

    fn update_claude_state(&mut self) {
        for (id, pane) in self.panes.iter_mut() {
            let d = claude::detect(&pane.title(), &pane.visible_lines(), pane.launched_claude);
            let new = d.state.unwrap_or(ClaudeState::None);
            if new != pane.claude {
                pane.claude = new;
                pane.state_since = Instant::now();
            }
            if let Some(sess) = self.sessions.get_mut(id) {
                sess.reconcile(d.state);
            }
            self.details.insert(*id, d);
        }
    }

    // ───────────────────────── hook events ─────────────────────────

    /// `replay`: the event is history being replayed after attaching, so rebuild state but raise no banners.
    fn handle_event(&mut self, pane: PaneId, p: &Value, replay: bool) {
        if !self.panes.contains_key(&pane) {
            return;
        }
        let ev = p["hook_event_name"].as_str().unwrap_or("");
        let sid = p["session_id"].as_str().unwrap_or("");
        let cwd = p["cwd"].as_str().unwrap_or("");
        if ev == "SessionEnd" {
            if p["reason"].as_str() == Some("other") && !replay {
                self.cut_off.insert(pane, (Instant::now(), sid.into(), cwd.into()));
            }
            self.sessions.remove(&pane);
            let feeds: Vec<PaneId> = self.feeds.iter().filter(|(_, f)| f.parent == pane).map(|(i, _)| *i).collect();
            for f in feeds {
                self.close_pane(f);
            }
            return;
        }
        let reset = self.sessions.get(&pane).map_or(false, |s| ev == "SessionStart" && s.session_id != sid);
        if reset {
            self.sessions.remove(&pane);
        }
        let sess = self.sessions.entry(pane).or_insert_with(|| Session::new(sid, cwd));

        let actions = crate::events::apply(sess, p);

        for a in actions.into_iter().filter(|_| !replay) {
            let is_attention = matches!(a, Action::Attention(_));
            match a {
                Action::OpenFeed(aid) => self.open_feed(pane, aid),
                Action::FeedDone(aid) => {
                    for f in self.feeds.values_mut().filter(|f| f.parent == pane && f.agent_id == aid) {
                        f.done_at = Some(Instant::now());
                    }
                }
                Action::DocWritten { path, new } => {
                    if self.find_doc(&path).is_some() {
                        // Already on screen (viewers reload on change): nothing new to point at.
                        if let Some(s) = self.sessions.get_mut(&pane) {
                            s.mark_doc_seen(&path);
                        }
                    } else if new {
                        // One quiet notice per chat, updated as more documents arrive.
                        let sess = self.sessions.get(&pane);
                        let who = sess.and_then(|s| s.docs.first()).and_then(|d| d.by.clone()).unwrap_or_else(|| "Claude".into());
                        let unseen = sess.map_or(1, |s| s.docs_unseen());
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let text = if unseen <= 1 {
                            format!("{who} wrote {name}  ·  open it from 📄 on the pane")
                        } else {
                            format!("{unseen} new documents in this chat, latest {name}  ·  pick one from 📄 on the pane")
                        };
                        self.notices.retain(|n| !(n.doc && n.pane == pane));
                        self.notices.push_back(Notice { attention: false, at: Instant::now(), pane, text: trunc(&text, 120), doc: true });
                        while self.notices.len() > 20 {
                            self.notices.pop_front();
                        }
                    }
                    if let (Some(pk), Some(s)) = (self.doc_picker.as_mut().filter(|p| p.pane == pane), self.sessions.get(&pane)) {
                        pk.rows = picker_rows(s);
                    }
                }
                Action::Notify(t) | Action::Attention(t) => {
                    let attention = is_attention;
                    self.notices.push_back(Notice { attention, at: Instant::now(), pane, text: trunc(&t, 120), doc: false });
                    while self.notices.len() > 20 {
                        self.notices.pop_front();
                    }
                }
            }
        }
    }

    fn open_feed(&mut self, parent: PaneId, agent_id: String) {
        if !self.auto_feed || self.feeds.values().any(|f| f.parent == parent && f.agent_id == agent_id) {
            return;
        }
        if self.feeds.values().filter(|f| f.parent == parent && f.done_at.is_none()).count() >= 5 {
            return;
        }
        let Some(ti) = self.tab_of(parent) else { return };
        let anchor = self.side_anchor.get(&parent).copied().filter(|a| self.tabs[ti].root.contains(*a));
        let id = FEED_BASE + self.next_feed;
        self.next_feed += 1;
        let root = &mut self.tabs[ti].root;
        let placed = match anchor {
            Some(a) => root.stack_push(a, id),
            None => root.split_row(parent, id, 0.58),
        };
        if placed {
            self.feeds.insert(id, Feed { parent, agent_id, done_at: None });
            self.side_anchor.insert(parent, id);
        }
    }

    fn handle_ctl(&mut self, pane: PaneId, v: &Value) {
        let cmd = v["cmd"].as_str().unwrap_or("");
        let args: Vec<String> = v["args"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        let parent = if self.panes.contains_key(&pane) { pane } else { self.tabs.get(self.active).map(|t| t.focused).unwrap_or(0) };
        match cmd {
            "split" => {
                let (dir, rest) = match args.first().map(|s| s.as_str()) {
                    Some("v") => (Dir::Vertical, &args[1..]),
                    Some("h") => (Dir::Horizontal, &args[1..]),
                    _ => (Dir::Horizontal, &args[..]),
                };
                let c = rest.join(" ");
                self.split_pane(parent, dir, 0.5, (!c.is_empty()).then_some(c.as_str()), false, None);
            }
            "run" => {
                let mut label = None;
                let mut rest: &[String] = &args;
                if rest.len() >= 2 && rest[0] == "--name" {
                    label = Some(rest[1].clone());
                    rest = &rest[2..];
                }
                let c = rest.join(" ");
                if !c.is_empty() {
                    self.open_side(parent, &c, label);
                }
            }
            "notify" => {
                self.notices.push_back(Notice { attention: false, at: Instant::now(), pane: parent, text: trunc(&args.join(" "), 160), doc: false });
            }
            "title" => {
                if let Some(p) = self.panes.get_mut(&parent) {
                    p.label = args.join(" ");
                }
            }
            "focus" => self.focus_pane(parent),
            "open" => {
                for a in &args {
                    let mut path = std::path::PathBuf::from(a);
                    if path.is_relative() {
                        if let Some(cwd) = self.pane_cwd.get(&parent) {
                            path = std::path::Path::new(cwd).join(path);
                        }
                    }
                    if path.is_file() {
                        self.open_doc(parent, path);
                    } else {
                        self.notices.push_back(Notice { attention: false, at: Instant::now(), pane: parent, text: trunc(&format!("can't open {a}: no such file"), 160), doc: false });
                    }
                }
            }
            "doc" | "scroll" | "zoom" | "shot" | "send" | "key" | "dump" | "modes" | "mouse" | "chord" | "update" | "edit_keys" | "tab" | "claude_tab" | "close" | "split_h" | "split_v" | "type" | "press" | "paste" | "notes" | "move_pane" | "move_tab" | "win" | "back" | "state" | "files" | "panel" | "drop" if self.dev => {
                // Commands act in the window picked with `win` (the main window by default).
                self.key_win = self.dev_win;
                self.dev_cmd(parent, cmd, &args);
                self.key_win = 0;
            }
            _ => {}
        }
    }

    fn dev_cmd(&mut self, pane: PaneId, cmd: &str, args: &[String]) {
        let target = self.tabs.get(self.cur_tab()).map(|t| t.focused).unwrap_or(pane);
        match cmd {
            "send" => {
                if let Some(p) = self.panes.get(&target) {
                    p.write(args.join(" ").replace("\\r", "\r").as_bytes());
                }
            }
            "key" => {
                if let Some(p) = self.panes.get(&target) {
                    let b: &[u8] = match args.first().map(|s| s.as_str()) {
                        Some("enter") => b"\r",
                        Some("esc") => b"\x1b",
                        Some("ctrl-c") => b"\x03",
                        Some("tab") => b"\t",
                        Some("up") => b"\x1b[A",
                        Some("down") => b"\x1b[B",
                        _ => b"",
                    };
                    p.write(b);
                }
            }
            "dump" => {
                if let (Some(p), Some(file)) = (self.panes.get(&target), args.first()) {
                    let _ = std::fs::write(file, p.visible_lines().join("\n"));
                }
            }
            "modes" => {
                if let (Some(p), Some(file)) = (self.panes.get(&target), args.first()) {
                    let t = p.term.lock().unwrap();
                    let _ = std::fs::write(file, format!("{:?} offset={} tab={}/{}", t.mode(), t.grid().display_offset(), self.active, self.tabs.len()));
                }
            }
            "shot" => {
                if let Some(path) = args.first().cloned() {
                    // `shot FILE doc`: the first detached document window instead of the main window.
                    let docs = self.detached_docs();
                    let vp = match (args.get(1).map(String::as_str), docs.first()) {
                        (Some("doc"), Some(&id)) => doc_viewport(id),
                        _ => egui::ViewportId::ROOT,
                    };
                    self.ctx.send_viewport_cmd_to(vp, egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                        let [w, h] = img.size();
                        let _ = image::save_buffer(&path, img.as_raw(), w as u32, h as u32, image::ColorType::Rgba8);
                    })));
                }
            }
            "scroll" => {
                if let (Some(p), Some(n)) = (self.panes.get(&target), args.first().and_then(|s| s.parse::<i32>().ok())) {
                    p.term.lock().unwrap().scroll_display(alacritty_terminal::grid::Scroll::Delta(n));
                }
            }
            "zoom" => {
                let cur = self.cur_tab();
                if let Some(t) = self.tabs.get_mut(cur) {
                    t.zoom = if t.zoom.is_some() { None } else { Some(t.focused) };
                }
            }
            // mouse <move|down|up|rdown|rup|mdown|mup|wheelup|wheeldown>[,...] <x> <y> [ctrl+shift+alt]: synthetic pointer
            // input in points (window inactive and off-screen in dev mode, so real mouse messages are cancelled by
            // Windows' leave tracking). The modifiers stay held until the next `mouse` command.
            "mouse" => {
                let (Some(action), Some(x), Some(y)) = (args.first(), args.get(1).and_then(|v| v.parse::<f32>().ok()), args.get(2).and_then(|v| v.parse::<f32>().ok())) else { return };
                let pos = egui::pos2(x, y);
                let mut modifiers = Modifiers::NONE;
                for m in args.get(3).map(String::as_str).unwrap_or("").split('+') {
                    match m {
                        "ctrl" => modifiers = modifiers | Modifiers::CTRL | Modifiers::COMMAND,
                        "shift" => modifiers = modifiers | Modifiers::SHIFT,
                        "alt" => modifiers = modifiers | Modifiers::ALT,
                        _ => {}
                    }
                }
                let button = |button, pressed| egui::Event::PointerButton { pos, button, pressed, modifiers };
                // Comma-separated actions play on consecutive frames (e.g. down,up,down,up = double click).
                for (n, action) in action.split(',').enumerate() {
                    let mut batch = vec![egui::Event::PointerMoved(pos)];
                    if n == 0 {
                        batch.insert(0, egui::Event::ModifiersChanged(modifiers));
                    }
                    match action {
                        "down" => batch.push(button(egui::PointerButton::Primary, true)),
                        "up" => batch.push(button(egui::PointerButton::Primary, false)),
                        "rdown" => batch.push(button(egui::PointerButton::Secondary, true)),
                        "rup" => batch.push(button(egui::PointerButton::Secondary, false)),
                        "mdown" => batch.push(button(egui::PointerButton::Middle, true)),
                        "mup" => batch.push(button(egui::PointerButton::Middle, false)),
                        "wheelup" | "wheeldown" => batch.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Line,
                            delta: egui::vec2(0.0, if action == "wheelup" { 1.0 } else { -1.0 }),
                            phase: egui::TouchPhase::Move,
                            source: egui::MouseWheelSource::Wheel,
                            modifiers,
                        }),
                        _ => {}
                    }
                    self.dev_push(batch);
                }
                self.ctx.request_repaint();
            }
            // chord <keys>: a synthetic key press through egui, for shortcut tests. Keys as in keys.json, with + or -
            // between them (ctrl-tab, ctrl-shift-t, ctrl+1, alt+left); ctrl-c is turned into egui's Copy event.
            "chord" => {
                let Some(spec) = args.first().map(|s| s.to_ascii_lowercase().replace('-', "+")) else { return };
                if spec == "ctrl+c" {
                    // What egui turns Ctrl+C into.
                    self.dev_push(vec![egui::Event::Copy]);
                    self.ctx.request_repaint();
                    return;
                }
                let Some(c) = keys::parse_chord(&spec) else { return };
                let modifiers = Modifiers { ctrl: c.ctrl, shift: c.shift, alt: c.alt, command: c.ctrl, mac_cmd: false };
                // Like egui-winit on a US layout, Ctrl+Shift+1 reports the logical key "!" (physical 1).
                let logical = match c.key {
                    Key::Num1 if c.shift => Key::Exclamationmark,
                    k => k,
                };
                let key = |pressed| egui::Event::Key { key: logical, physical_key: Some(c.key), pressed, repeat: false, modifiers };
                self.dev_push(vec![egui::Event::ModifiersChanged(modifiers), key(true)]);
                self.dev_push(vec![key(false), egui::Event::ModifiersChanged(Modifiers::NONE)]);
                self.ctx.request_repaint();
            }
            "edit_keys" => self.edit_keys(),
            // type TEXT / paste TEXT / press KEY: synthetic keyboard input through egui, to whichever widget has focus
            // (the terminal pane or the notes editor). KEY: enter, tab, shift-tab, esc, backspace, left, right, up, down, home, end.
            "type" | "paste" => {
                let text = args.join(" ");
                self.dev_push(vec![if cmd == "type" { egui::Event::Text(text) } else { egui::Event::Paste(text) }]);
                self.ctx.request_repaint();
            }
            "press" => {
                let (key, modifiers) = match args.first().map(String::as_str) {
                    Some("enter") => (Key::Enter, Modifiers::NONE),
                    Some("tab") => (Key::Tab, Modifiers::NONE),
                    Some("shift-tab") => (Key::Tab, Modifiers::SHIFT),
                    Some("esc") => (Key::Escape, Modifiers::NONE),
                    Some("backspace") => (Key::Backspace, Modifiers::NONE),
                    Some("left") => (Key::ArrowLeft, Modifiers::NONE),
                    Some("right") => (Key::ArrowRight, Modifiers::NONE),
                    Some("up") => (Key::ArrowUp, Modifiers::NONE),
                    Some("down") => (Key::ArrowDown, Modifiers::NONE),
                    Some("home") => (Key::Home, Modifiers::NONE),
                    Some("end") => (Key::End, Modifiers::NONE),
                    _ => return,
                };
                let ev = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
                self.dev_push(vec![ev(true)]);
                self.dev_push(vec![ev(false)]);
                self.ctx.request_repaint();
            }
            // notes FILE: the notes' file path, whether the editor has focus, and the text.
            "notes" => {
                if let Some(file) = args.first() {
                    let focus = self.ctx.memory(|m| m.has_focus(notes::edit_id()));
                    let path = self.notes.path().map(|p| p.display().to_string()).unwrap_or_default();
                    let _ = std::fs::write(file, format!("path={path}\nfocus={focus}\n---\n{}", self.notes.text()));
                }
            }
            // files FILE: the folder view's visible rows (name x y w h, in points) and its root.
            "files" => {
                if let Some(file) = args.first() {
                    let rows = self.files.dev_rows.as_deref().unwrap_or_default();
                    let mut s = String::new();
                    for (name, r) in rows {
                        s.push_str(&format!("{name}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\n", r.left(), r.top(), r.width(), r.height()));
                    }
                    let _ = std::fs::write(file, s);
                }
            }
            // panel FILE: top and bottom of the panel's sections, and the handle above the git graph, as JSON.
            "panel" => {
                if let Some(file) = args.first() {
                    let y = |r: Rect| [r.top(), r.bottom()];
                    let v = serde_json::json!({ "files": y(self.files.rect), "notes": y(self.notes.rect), "split": y(self.split_rect), "x": self.files.rect.left(), "git_split": self.git_split });
                    let _ = std::fs::write(file, v.to_string());
                }
            }
            // doc <detach|dock|close>: act on the first document viewer (detached windows can't get synthetic clicks).
            "doc" => {
                let mut ids: Vec<PaneId> = self.docs.keys().copied().collect();
                ids.sort();
                let action = match args.first().map(String::as_str) {
                    Some("detach") => DocAction::Detach,
                    Some("dock") => DocAction::Dock,
                    Some("close") => DocAction::Close,
                    _ => DocAction::None,
                };
                if let Some(&id) = ids.first() {
                    self.doc_action(id, action);
                }
            }
            "update" => self.request_update(),
            "tab" => self.new_tab(false),
            "claude_tab" => self.new_tab(true),
            "close" => self.close_pane(target),
            "split_h" => self.split_focused(Dir::Horizontal, false),
            "split_v" => self.split_focused(Dir::Vertical, false),
            // move_pane <tab|window|N>: the focused pane to a new tab, a new window, or into tab N (0-based).
            // drop SRC TARGET <left|right|top|bottom|swap|tab|newtab>: what letting go of a dragged pane does (the
            // cursor tracking across windows can't be driven off-screen).
            "drop" => {
                let (Some(src), Some(t)) = (args.first().and_then(|v| v.parse().ok()), args.get(1).and_then(|v| v.parse::<u64>().ok())) else { return };
                let d = match args.get(2).map(String::as_str) {
                    Some("left") => DropTo::Pane(t, Some(layout::Side::Left)),
                    Some("right") => DropTo::Pane(t, Some(layout::Side::Right)),
                    Some("top") => DropTo::Pane(t, Some(layout::Side::Top)),
                    Some("bottom") => DropTo::Pane(t, Some(layout::Side::Bottom)),
                    Some("swap") => DropTo::Pane(t, None),
                    Some("tab") => DropTo::Tab(t as usize),
                    _ => DropTo::NewTab,
                };
                self.drop_pane(src, d);
            }
            "move_pane" => {
                let to = match args.first().map(String::as_str) {
                    Some("tab") => PaneMove::NewTab,
                    Some("window") => PaneMove::NewWindow,
                    Some(n) => match n.parse() {
                        Ok(i) => PaneMove::ToTab(i),
                        Err(_) => return,
                    },
                    None => return,
                };
                self.move_pane(target, to);
            }
            // move_tab: the current tab into its own window.
            "move_tab" => self.tab_to_window(self.cur_tab()),
            // win <main|last|ID>: later commands act in that window.
            "win" => {
                self.dev_win = match args.first().map(String::as_str) {
                    Some("last") => self.tabs.iter().map(|t| t.win).max().unwrap_or(0),
                    Some(n) => n.parse().unwrap_or(0),
                    None => 0,
                };
            }
            // back: the window picked with `win` returns to the main window (its Back button / close box).
            "back" => {
                self.win_back.push(self.dev_win);
                self.dev_win = 0;
                self.ctx.request_repaint();
            }
            // state FILE: tabs, windows and frames drawn per window, as JSON.
            "state" => {
                if let Some(file) = args.first() {
                    let tabs: Vec<Value> = self
                        .tabs
                        .iter()
                        .map(|t| {
                            let mut lv = Vec::new();
                            t.root.leaves(&mut lv);
                            serde_json::json!({ "label": self.tab_label(t), "win": t.win, "win_rect": t.win_rect, "panes": lv, "focused": t.focused })
                        })
                        .collect();
                    let frames: serde_json::Map<String, Value> = self.dev_frames.iter().map(|(w, n)| (w.to_string(), (*n).into())).collect();
                    let v = serde_json::json!({ "active": self.active, "tabs": tabs, "frames": frames, "dev_win": self.dev_win });
                    let _ = std::fs::write(file, v.to_string());
                }
            }
            _ => {}
        }
    }

    /// Queue synthetic input for the window picked with `scut ctl win`.
    fn dev_push(&mut self, batch: Vec<egui::Event>) {
        if self.dev_win == 0 {
            self.dev_input.push_back(batch);
        } else {
            self.dev_win_input.push_back(batch);
        }
    }

    // ───────────────────────── UI ─────────────────────────

    fn session_title(sess: &Session) -> String {
        let name = sess.cwd.replace('\\', "/");
        let base = name.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
        if base.is_empty() { "Claude".to_string() } else { format!("Claude · {base}") }
    }

    /// (working, needs-you, idle) agent counts across all sessions.
    fn counts(&self) -> (usize, usize, usize, usize) {
        let (mut w, mut n, mut i, mut done) = (0, 0, 0, 0);
        let mut tally = |s: AgentState| match s {
            AgentState::Working => w += 1,
            AgentState::Waiting => n += 1,
            AgentState::Idle => i += 1,
            AgentState::Done => done += 1,
        };
        for id in self.panes.keys() {
            if let Some(s) = self.sessions.get(id) {
                tally(s.main.state);
                for a in &s.subs {
                    tally(a.state);
                }
            } else if let Some(s) = self.pane_state(*id) {
                tally(s);
            }
        }
        (w, n, i, done)
    }

    /// What a tab is called: the user's name for it, else the folder its focused pane works in, else its kind.
    fn tab_label(&self, tab: &Tab) -> String {
        if let Some(t) = &tab.title {
            return t.clone();
        }
        let f = tab.focused;
        let dir = self.sessions.get(&f).map(|s| s.cwd.as_str()).filter(|c| !c.is_empty()).or(self.pane_cwd.get(&f).map(String::as_str));
        match dir.and_then(|d| d.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next()).filter(|n| !n.is_empty() && !n.ends_with(':')) {
            Some(n) => n.to_string(),
            None => tab.name.clone(),
        }
    }

    fn tab_bar(&mut self, ui: &mut Ui) {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let mut switch = None;
            let mut close_tab = None;
            let mut rename: Option<(usize, Option<String>)> = None; // (tab, new title or None to reset)
            let mut start_rename = None;
            let mut to_window = None;
            let mut tab_rects = Vec::new();
            let mut leaves = Vec::new();
            let mut segs = Vec::new();
            for (i, tab) in self.tabs.iter().enumerate() {
                if tab.win != 0 {
                    continue; // shown in its own window
                }
                if let Some((_, text)) = self.renaming.as_mut().filter(|(r, _)| *r == i) {
                    let ed = ui.add(egui::TextEdit::singleline(text).id(rename_id()).desired_width(140.0).hint_text("tab name"));
                    if !ed.has_focus() && !ed.lost_focus() {
                        ed.request_focus(); // first frame
                    } else if ed.lost_focus() {
                        let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
                        let t = text.trim();
                        rename = Some((i, if cancel { tab.title.clone() } else { (!t.is_empty()).then(|| trunc(t, 40)) }));
                    }
                    continue;
                }
                leaves.clear();
                tab.root.leaves(&mut leaves);
                tab_segments(&leaves, |id| self.strip_seg(id), &mut segs);
                let strip = strip_visible(&segs);
                let zoom = tab.zoom.filter(|z| leaves.contains(z));
                let mut label = RichText::new(format!("{}{}{}", self.tab_label(tab), if zoom.is_some() { " " } else { "" }, if zoom.is_some() { icon::ZOOMED } else { "" }));
                // The strip shows every pane's state; the name itself only lights up when one needs you.
                if needs_you(&segs) {
                    label = label.color(state_color(AgentState::Waiting));
                }
                let min_w = if strip { segs.len() as f32 * (SEG_MIN + SEG_GAP) + 4.0 } else { 0.0 };
                let mut r = ui.add(egui::Button::selectable(i == self.active, label).min_size(vec2(min_w, 0.0)));
                tab_rects.push((i, r.rect));
                if strip {
                    // Drawn in the gap under the label, so the tab bar keeps its height.
                    let bar = Rect::from_min_size(pos2(r.rect.left() + 2.0, r.rect.bottom() + 2.0), vec2(r.rect.width() - 4.0, 3.0));
                    paint_strip(ui.painter(), bar, &segs, zoom);
                    r = r.union(ui.interact(bar.expand(1.0), egui::Id::new(("tabstrip", i)), Sense::hover()));
                    r = r.on_hover_ui(|ui| self.strip_tooltip(ui, &leaves, zoom));
                }
                if r.clicked() {
                    switch = Some(i);
                }
                if r.middle_clicked() {
                    close_tab = Some(i);
                }
                if r.double_clicked() {
                    start_rename = Some(i);
                }
                r.context_menu(|ui| {
                    if ui.button("Rename tab").clicked() {
                        start_rename = Some(i);
                    }
                    if tab.title.is_some() && ui.button("Name after folder").clicked() {
                        rename = Some((i, None));
                    }
                    ui.separator();
                    if ui.button(format!("{} Move to new window", icon::WINDOW)).on_hover_text("The tab gets its own window; its sessions keep running.").clicked() {
                        to_window = Some(i);
                    }
                });
                if i == self.active && self.tabs.len() > 1 {
                    if ui.small_button("×").on_hover_text("Close tab (middle-click also works)").clicked() {
                        close_tab = Some(i);
                    }
                }
            }
            if let Some(i) = switch {
                self.active = i;
            }
            if let Some((i, title)) = rename {
                self.renaming = None;
                if let Some(t) = self.tabs.get_mut(i) {
                    t.title = title;
                }
            }
            if let Some(i) = start_rename {
                let current = self.tabs.get(i).map(|t| self.tab_label(t)).unwrap_or_default();
                self.renaming = Some((i, current));
            }
            if let Some(i) = to_window {
                self.tab_to_window(i);
            }
            if let Some(i) = close_tab {
                self.renaming = None;
                let mut ids = Vec::new();
                self.tabs[i].root.leaves(&mut ids);
                for id in ids {
                    self.close_pane(id);
                }
            }
            if ui.small_button("+").on_hover_ui(|ui| key_hint(ui, &self.keys, "New tab", KeyAction::NewTab)).clicked() {
                self.new_tab(false);
            }
            self.tab_bar_drop(ui, &tab_rects);
            self.windows_button(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("?").on_hover_text("Keyboard shortcuts").clicked() {
                    self.show_help = !self.show_help;
                }
                let (w, n, _, _) = self.counts();
                let label = if n > 0 { format!("Agents  ({n} need you)") } else if w > 0 { format!("Agents  ({w} working)") } else { "Agents".to_string() };
                let mut rt = RichText::new(label);
                if n > 0 {
                    rt = rt.color(state_color(AgentState::Waiting));
                }
                self.sections.button(ui);
                let r = ui.selectable_label(self.show_overview, rt).on_hover_ui(|ui| {
                    key_hint(ui, &self.keys, "Toggle agents panel", KeyAction::TogglePanel);
                    ui.label("Right-click or ⋯: choose what it shows");
                });
                if r.clicked() {
                    self.show_overview = !self.show_overview;
                }
                self.sections.context_menu(&r);
                self.update_button(ui);
            });
        });
        ui.add_space(2.0);
    }

    /// Small button left of "Agents", only while an update is available / being installed.
    fn update_button(&mut self, ui: &mut Ui) {
        let accent = Color32::from_rgb(120, 190, 140);
        match self.updater.status() {
            update::Status::Available(r) => {
                let installed = matches!(r.source, update::Source::Installed);
                let (text, tip) = if self.update_when_idle {
                    ("↑ Update when idle".to_string(), "Updates as soon as no Claude session is busy. Click to cancel.".to_string())
                } else if installed && !r.restart {
                    ("↻ Restart to update".to_string(), format!("Scuttle {} is already installed. Restart the window to use it; every session keeps running.", r.version))
                } else if installed {
                    ("↻ Restart to update".to_string(), format!("Scuttle {} is already installed. Restarting the window restarts the sessions; Claude conversations are resumed.", r.version))
                } else if cfg!(not(windows)) {
                    ("↑ New version".to_string(), format!("Scuttle {} is available. Click to open its download page.", r.version))
                } else if r.restart {
                    ("↑ Update".to_string(), format!("Scuttle {} is available. Updating restarts the sessions; Claude conversations are resumed.", r.version))
                } else {
                    ("↑ Update".to_string(), format!("Scuttle {} is available. Updating keeps every session running.", r.version))
                };
                if ui.small_button(RichText::new(text).color(accent)).on_hover_text(tip).clicked() {
                    if self.update_when_idle {
                        self.update_when_idle = false;
                    } else {
                        self.request_update();
                    }
                }
            }
            update::Status::Installing(_) | update::Status::Installed(_) => {
                ui.label(RichText::new("Updating…").color(accent).size(12.0));
                ui.add(egui::Spinner::new().size(12.0));
            }
            update::Status::Failed(_, e) => {
                if ui.small_button(RichText::new("↑ Update failed").color(state_color(AgentState::Waiting))).on_hover_text(format!("{e}\nClick to try again.")).clicked() {
                    self.updater.apply();
                }
            }
            update::Status::UpToDate => {}
        }
    }

    fn claude_busy(&self) -> bool {
        let busy = |a: &Agent| matches!(a.state, AgentState::Working | AgentState::Waiting);
        self.sessions.iter().filter(|(id, _)| self.panes.contains_key(id)).any(|(_, s)| busy(&s.main) || s.subs.iter().any(busy))
    }

    fn request_update(&mut self) {
        let update::Status::Available(r) = self.updater.status() else { return };
        #[cfg(not(windows))]
        if let update::Source::Page(url) = &r.source {
            platform::open_external(std::path::Path::new(url));
            return;
        }
        if r.restart && self.claude_busy() {
            self.update_prompt = true;
        } else {
            self.updater.apply();
        }
    }

    fn update_window(&mut self, ctx: &egui::Context) {
        if self.update_prompt {
            egui::Window::new("Update Scuttle").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_max_width(360.0);
                ui.label("This update restarts the terminal sessions. Your tabs come back and every Claude conversation is resumed, but Claude is busy right now and its current step would be interrupted.");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Update when idle").clicked() {
                        self.update_when_idle = true;
                        self.update_prompt = false;
                    }
                    if ui.button("Update now").clicked() {
                        self.updater.apply();
                        self.update_prompt = false;
                    }
                    if ui.button("Cancel").clicked() {
                        self.update_prompt = false;
                    }
                });
            });
        }
        self.updater.tick();
        if self.update_when_idle && !self.claude_busy() {
            self.update_when_idle = false;
            self.updater.apply();
        }
        match self.updater.status() {
            update::Status::Installing(_) => ctx.request_repaint_after(Duration::from_millis(300)),
            update::Status::Installed(r) if !self.update_relaunching => {
                self.update_relaunching = true;
                if r.version == "test" {
                    update::clear_test_marker(); // a test update happens once
                }
                self.save_workspace();
                if r.restart {
                    let _ = std::fs::write(update::saved_workspace(), self.workspace_json().to_string());
                    let _ = std::fs::write(update::resume_marker(), "");
                }
                match update::relaunch() {
                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(e) => {
                        let _ = std::fs::remove_file(update::resume_marker());
                        self.error = Some(format!("Updated, but could not restart Scuttle: {e}. Close and reopen the window."));
                    }
                }
            }
            _ => {}
        }
    }

    fn help_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_help;
        let mut edit = false;
        egui::Window::new("Keyboard shortcuts").open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            // Scrolls when the window is too short for the whole list.
            let max_h = (ctx.content_rect().height() - 190.0).max(160.0);
            egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| egui::Grid::new("help").num_columns(2).spacing([24.0, 6.0]).show(ui, |ui| {
                // The configurable shortcuts, as currently bound (rows rebuilt only when keys.json changes).
                for (k, d) in &self.keys.help {
                    ui.label(RichText::new(k).monospace().strong());
                    ui.label(d);
                    ui.end_row();
                }
                for (k, d) in [
                    ("⋯ / right-click the panel", "Show or hide its parts (counts, stats, agents, git, files, notes)"),
                    ("Ctrl+C / Ctrl+V", "Copy selection (else interrupt) / paste"),
                    ("Select / right-click", "Selecting copies; right-click pastes"),
                    ("Ctrl+click", "Open a link or file (hold Ctrl to see links)"),
                    ("Shift+drag / Shift+right-click", "Select / paste in apps that take the mouse (Claude Code)"),
                    ("scut open FILE", "View a file: .md / .html rendered, code and text highlighted (or drop it on the window)"),
                    ("📄 on a Claude pane", "Pick a .md / .html file Claude wrote in that chat"),
                    ("Click a pane's name tag", "Pane menu: close it, swap it, side by side ⇄ stacked, move it to a tab or window"),
                    ("Drag a name tag / Ctrl+Alt+drag", "Move a pane: drop on a side of another pane, or its middle to swap"),
                    ("Right-click a tab", "Rename it, or move it to its own window"),
                    ("Ctrl + / −", "Zoom"),
                ] {
                    ui.label(RichText::new(k).monospace().strong());
                    ui.label(d);
                    ui.end_row();
                }
            }));
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Edit shortcuts").on_hover_text("Opens keys.json (created with the defaults if needed). Saved changes apply within a few seconds.").clicked() {
                    edit = true;
                }
                ui.label(RichText::new("keys.json in Scuttle's data folder").weak());
            });
            ui.separator();
            ui.label(RichText::new(format!("Auto-feeds are {}.", if self.auto_feed { "on" } else { "off" })).weak());
            ui.label(RichText::new("Closing this window keeps your sessions running; open scuttle again to reattach.").weak());
        });
        self.show_help = open;
        if edit {
            self.edit_keys();
        }
    }

    fn state_chip(ui: &mut Ui, text: &str, color: Color32) {
        let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(11.5), color);
        let (rect, _) = ui.allocate_exact_size(galley.size() + vec2(12.0, 4.0), Sense::hover());
        ui.painter().rect_filled(rect, CornerRadius::same(8), color.gamma_multiply(0.18));
        ui.painter().galley(rect.min + vec2(6.0, 2.0), galley, color);
    }

    #[allow(clippy::too_many_arguments)]
    fn agent_card(ui: &mut Ui, t: f64, agent: &Agent, state: AgentState, status: &str, title: &str, is_main: bool, wide: f32) -> egui::Response {
        let fill = if is_main { Color32::from_rgb(31, 34, 43) } else { Color32::from_rgb(26, 28, 35) };
        let msize = if is_main { 60.0 } else { 46.0 };
        let r = egui::Frame::new()
            .fill(fill)
            .corner_radius(CornerRadius::same(10))
            .stroke(egui::Stroke::new(1.0, state_color(state).gamma_multiply(if state == AgentState::Done { 0.25 } else { 0.5 })))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(wide - 18.0);
                ui.horizontal_top(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(msize + 16.0, msize + 8.0), Sense::hover());
                    mascot::draw(&ui.painter_at(rect.expand(6.0)), rect.center() + vec2(0.0, 5.0), msize, state, t, is_main);
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(title).strong().size(14.0));
                            Self::state_chip(ui, status, state_color(state));
                        });
                        if !agent.brief.is_empty() {
                            ui.add(egui::Label::new(RichText::new(&agent.brief).size(13.0).color(Color32::from_gray(215))).wrap());
                        }
                        match (state, &agent.tool) {
                            (AgentState::Done, _) => {
                                if let Some(m) = &agent.last_message {
                                    ui.add(egui::Label::new(RichText::new(m).size(12.0).color(Color32::from_gray(140))).wrap());
                                }
                            }
                            (_, Some(tool)) => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("▶ {tool}  {}", agent.tool_detail.clone().unwrap_or_default()))
                                            .monospace()
                                            .size(12.0)
                                            .color(state_color(state)),
                                    )
                                    .truncate(),
                                );
                            }
                            _ => {}
                        }
                        let mut meta = fmt_dur(agent.since.elapsed());
                        if agent.tool_count > 0 {
                            meta.push_str(&format!("  ·  {} tool call{}", agent.tool_count, if agent.tool_count == 1 { "" } else { "s" }));
                        }
                        if let Some(m) = &agent.model {
                            meta.push_str(&format!("  ·  {}", model_label(m)));
                        }
                        ui.label(RichText::new(meta).weak().size(11.5));
                    });
                });
            });
        r.response
    }

    fn stat(ui: &mut Ui, n: usize, label: &str, color: Color32) {
        ui.vertical(|ui| {
            ui.label(RichText::new(n.to_string()).size(22.0).strong().color(if n > 0 { color } else { Color32::from_gray(90) }));
            ui.label(RichText::new(label).size(11.5).weak());
        });
        ui.add_space(10.0);
    }

    fn agents_panel(&mut self, ui: &mut Ui) {
        let t = ui.input(|i| i.time);
        let width = ui.available_width();
        let sec = self.sections;
        // Keep the panel's width when what is left in it is narrow (e.g. everything hidden).
        ui.set_min_width(ui.available_width());
        ui.add_space(4.0);
        if sec.counters {
            let (working, waiting, idle, _) = self.counts();
            ui.horizontal(|ui| {
                Self::stat(ui, working, "working", state_color(AgentState::Working));
                Self::stat(ui, waiting, "need you", state_color(AgentState::Waiting));
                Self::stat(ui, idle, "idle", state_color(AgentState::Idle));
            });
        }
        if sec.none() {
            ui.label(RichText::new("Everything in this panel is hidden.").weak().size(12.5));
            ui.horizontal(|ui| {
                ui.label(RichText::new("Bring parts back:").weak().size(12.0));
                self.sections.button(ui);
            });
        }

        // Banner for anything that needs the user.
        let mut jump = None;
        let attention: Vec<PaneId> = {
            let mut v: Vec<PaneId> = self.panes.keys().copied().filter(|id| self.pane_state(*id) == Some(AgentState::Waiting)).collect();
            v.sort();
            v
        };
        for &id in &attention {
            let what = self
                .notices
                .iter()
                .rev()
                .find(|n| n.pane == id)
                .map(|n| n.text.clone())
                .unwrap_or_else(|| "waiting for your input".into());
            let r = egui::Frame::new()
                .fill(state_color(AgentState::Waiting).gamma_multiply(0.14))
                .stroke(egui::Stroke::new(1.0, state_color(AgentState::Waiting).gamma_multiply(0.6)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(width - 18.0);
                    ui.label(RichText::new(format!("⚠ {what}")).color(state_color(AgentState::Waiting)).size(12.5));
                    ui.label(RichText::new("Click to go there  ·  Ctrl+Shift+J").weak().size(11.0));
                })
                .response
                .interact(Sense::click());
            if r.clicked() {
                jump = Some(id);
            }
            if r.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.add_space(4.0);
        }
        // Plain notifications (e.g. `scut ctl notify`) that aren't already shown as a needs-you banner.
        let mut dismiss = None;
        for (i, n) in self.notices.iter().enumerate().rev() {
            if n.at.elapsed() > Duration::from_secs(120) || attention.contains(&n.pane) {
                continue;
            }
            let blue = Color32::from_rgb(120, 165, 245);
            let r = egui::Frame::new()
                .fill(blue.gamma_multiply(0.12))
                .stroke(egui::Stroke::new(1.0, blue.gamma_multiply(0.45)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(width - 18.0);
                    ui.label(RichText::new(format!("🔔 {}", n.text)).color(Color32::from_gray(225)).size(12.5));
                    ui.label(RichText::new(format!("{} ago  ·  click to dismiss and go there", fmt_dur(n.at.elapsed()))).weak().size(11.0));
                })
                .response
                .interact(Sense::click());
            if r.clicked() {
                dismiss = Some((i, n.pane));
            }
            if r.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.add_space(4.0);
        }
        if let Some((i, pane)) = dismiss {
            self.notices.remove(i);
            jump = Some(pane);
        }
        while self.notices.front().map_or(false, |n| n.at.elapsed() > Duration::from_secs(120)) {
            self.notices.pop_front();
        }
        let finished: usize = if sec.agents { self.sessions.values().map(|s| s.subs.iter().filter(|a| a.state == AgentState::Done).count()).sum() } else { 0 };
        if finished > 0 {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{finished} finished")).weak().size(11.5));
                if ui.small_button("clear finished").clicked() {
                    for s in self.sessions.values_mut() {
                        s.subs.retain(|a| a.state != AgentState::Done);
                    }
                }
            });
        }
        if sec.counters || finished > 0 || !self.notices.is_empty() {
            ui.separator();
        }

        if sec.stats {
            self.sys_strip(ui);
            ui.add_space(4.0);
        }
        // Git, notes and files need the project directory; with all of them hidden nothing asks for it.
        let dir = if sec.git || sec.notes || sec.files { self.project_dir() } else { String::new() };
        if sec.git {
            self.git.update();
            self.git.set_dir(&dir);
        }
        if sec.notes || sec.files {
            // Notes and files follow the repository root (else the directory), once git has answered for this
            // directory. Without the git section its watcher is off: look for the root ourselves, only when the
            // directory changes.
            if !sec.git && self.notes_root.0 != dir {
                self.notes_root = (dir.clone(), gitview::repo_root(&dir).unwrap_or_else(|| dir.clone()));
            }
            let root = if sec.git { (self.git.state.dir == dir).then(|| self.git.state.root.as_deref().unwrap_or(&dir)) } else { Some(self.notes_root.1.as_str()) };
            if let Some(root) = root {
                if sec.notes {
                    self.notes.set_project(root);
                }
                self.files_project = root.to_string();
            }
            if sec.files {
                // A lock (everywhere, else this tab's) wins; else a folder browsed to (up / show from here) while
                // the same project is focused; else the project.
                let tab_lock = self.tabs.get(self.active).and_then(|t| t.files_root.clone());
                let (shown, lock) = match (&self.files.global, tab_lock) {
                    (Some(g), _) => (Some(g.clone()), files::LockScope::All),
                    (None, Some(t)) => (Some(t), files::LockScope::Tab),
                    (None, None) => {
                        let nav = self.files_nav.as_ref().filter(|(from, _)| root == Some(from.as_str())).map(|(_, to)| to.clone());
                        (nav.or_else(|| root.map(String::from)), files::LockScope::Off)
                    }
                };
                self.files.lock_shown = lock;
                if let Some(s) = shown {
                    self.files.set_root(&s);
                }
            }
        }
        if !sec.files {
            self.files.release();
        }
        let git_on = sec.git && self.git.state.root.is_some();
        // The least the agent cards and the git graph keep above the files and notes.
        let above = match (sec.agents, git_on) {
            (true, true) => AGENTS_MIN_H + SPLIT_H + GIT_MIN_H,
            (true, false) => AGENTS_MIN_H,
            (false, true) => GIT_MIN_H,
            (false, false) => 24.0,
        };
        if sec.notes {
            // Along the bottom, at most half of the room. Alone, the notes take the whole panel. When the window is
            // too low for everything the notes give way to the files, unless their edge is being dragged up.
            let fill = !sec.agents && !sec.git && !sec.files;
            let avail = ui.available_height();
            let dragging = self.notes.dragging(ui);
            let (want, min) = if sec.files { self.files.wanted() } else { (0.0, 0.0) };
            let max_notes = if fill { avail } else { (avail - above - if dragging { min } else { want }).min(avail * 0.5) };
            self.notes.show(ui, max_notes, fill);
            if dragging {
                self.files.make_room(ui.available_height() - above);
            } else {
                self.files.save_if_changed();
            }
        }
        if sec.files {
            // Above the notes; without the agent cards and the git graph it takes the rest of the panel.
            let fill = !sec.agents && !sec.git;
            let max_files = ui.available_height() - if fill { 0.0 } else { above };
            let cd = self.cd_target().map(|_| ());
            let action = self.files.show(ui, max_files, fill, cd);
            self.files_action(action);
        }
        if sec.files || sec.notes {
            // Whatever is above never paints over the sections below, nor takes the pointer from their top edge.
            let mut clip = ui.clip_rect();
            clip.max.y = clip.max.y.min(ui.available_rect_before_wrap().bottom() - 3.0);
            ui.set_clip_rect(clip);
        }
        if !sec.agents && self.doc_picker.as_ref().is_some_and(|p| p.on_card) {
            self.doc_picker = None; // its chip went away with the cards
        }
        let mut chip_click = None;
        let mut card_chip = None;
        if sec.agents {
            let avail = ui.available_height();
            // The agent cards get `git_split` of the height, but each side keeps a usable minimum.
            let max_top = (avail - SPLIT_H - GIT_MIN_H).max(AGENTS_MIN_H).min(avail).max(0.0);
            let top_h = if git_on { (avail * self.git_split).clamp(AGENTS_MIN_H.min(max_top), max_top) } else { avail };
            let top_y = ui.cursor().top();
            self.agent_cards(ui, t, width, top_h, &mut jump, &mut chip_click, &mut card_chip);
            if git_on {
                // Drag handle between the agent cards and the git graph (one hit-test per frame, nothing more).
                let (handle, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 7.0), Sense::drag());
                let active = resp.hovered() || resp.dragged();
                if active {
                    ui.set_cursor_icon(egui::CursorIcon::ResizeVertical);
                }
                if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.dragged() && avail > 0.0 && resp.drag_delta().y != 0.0) {
                    // From the pointer's place, not by adding up movements: past a limit the edge waits for it.
                    let above_line = handle.center().y - top_y - top_h;
                    self.git_split = ((p.y - top_y - above_line) / avail).clamp(0.02, 0.98);
                }
                self.split_rect = handle;
                let y = handle.center().y;
                let col = if active { Color32::from_rgb(110, 130, 200) } else { Color32::from_gray(50) };
                ui.painter().line_segment([pos2(handle.left(), y), pos2(handle.right(), y)], egui::Stroke::new(if active { 2.0 } else { 1.0 }, col));
                resp.on_hover_text("Drag to give the git graph more or less room");
            }
        }
        if git_on {
            // Without the agent cards the graph simply takes the room.
            self.git_panel(ui);
        } else if sec.git && !sec.agents && !self.git.state.dir.is_empty() && self.git.state.dir == dir {
            ui.label(RichText::new(format!("{}  not a git repository", icon::BRANCH)).weak().size(12.0));
        }
        if let Some(id) = jump {
            self.focus_pane(id);
        }
        if chip_click.is_some() {
            self.chip_click = chip_click;
        }
        if let (Some(r), Some(pk)) = (card_chip, self.doc_picker.as_mut()) {
            pk.chip = r; // follow the card when the panel scrolls
        }
    }

    /// Claude session cards (subagents in a row under their orchestrator), or the empty-state critter.
    #[allow(clippy::too_many_arguments)]
    fn agent_cards(&self, ui: &mut Ui, t: f64, width: f32, top_h: f32, jump: &mut Option<PaneId>, chip_click: &mut Option<(PaneId, Rect, bool)>, card_chip: &mut Option<Rect>) {
        egui::ScrollArea::vertical().id_salt("agents").min_scrolled_height(0.0).max_height(top_h).auto_shrink([false, false]).show(ui, |ui| {
            let mut any = false;
            for tab in &self.tabs {
                let mut leaves = Vec::new();
                tab.root.leaves(&mut leaves);
                for id in leaves {
                    let Some(pane) = self.panes.get(&id) else { continue };
                    let Some(state) = self.pane_state(id) else { continue };
                    any = true;
                    let resp = if let Some(s) = self.sessions.get(&id) {
                        let mut main = s.main.clone();
                        if main.brief.is_empty() {
                            main.brief = trunc(&s.cwd, 60);
                        }
                        let active = s.active_subs();
                        let (mstate, status) = match (s.main.state, active) {
                            (AgentState::Idle, n) if n > 0 => (AgentState::Idle, format!("waiting on {n} agent{}", if n == 1 { "" } else { "s" })),
                            (st, _) => (st, state_label(st).to_string()),
                        };
                        let r = Self::agent_card(ui, t, &main, mstate, &status, &Self::session_title(s), true, width);
                        if !s.subs.is_empty() {
                            // Hierarchy, left to right: subagents sit in a row under their orchestrator.
                            let sub_w = 178.0;
                            let line = egui::Stroke::new(1.5, Color32::from_gray(70));
                            let top_y = ui.cursor().top();
                            let stem_x = r.rect.left() + 8.0 + sub_w / 2.0;
                            ui.painter().line_segment([pos2(stem_x, r.rect.bottom()), pos2(stem_x, top_y + 8.0)], line);
                            egui::ScrollArea::horizontal().id_salt(("subs", id)).auto_shrink([false, true]).show(ui, |ui| {
                                ui.add_space(14.0);
                                let mut cards: Vec<Rect> = Vec::new();
                                ui.horizontal_top(|ui| {
                                    ui.add_space(8.0);
                                    for sub in &s.subs {
                                        let card = Self::mini_card(ui, t, sub, sub.state, state_label(sub.state), &sub.kind, sub_w);
                                        cards.push(card.rect);
                                        let c = card.interact(Sense::click());
                                        if c.clicked() {
                                            *jump = Some(self.feeds.iter().find(|(_, f)| f.parent == id && f.agent_id == sub.id).map(|(i, _)| *i).unwrap_or(id));
                                        }
                                        if c.hovered() {
                                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        ui.add_space(6.0);
                                    }
                                });
                                if let (Some(a), Some(b)) = (cards.first(), cards.last()) {
                                    let y = top_y + 8.0;
                                    ui.painter().line_segment([pos2(a.center().x, y), pos2(b.center().x, y)], line);
                                    for c in &cards {
                                        ui.painter().line_segment([pos2(c.center().x, y), pos2(c.center().x, c.top())], line);
                                    }
                                }
                            });
                        }
                        r
                    } else {
                        // No hook data: heuristic-only card.
                        let d = self.details.get(&id);
                        let mut a = Agent::new("main", "orchestrator", "");
                        a.since = pane.state_since;
                        a.tool = d.and_then(|d| d.activity.clone());
                        let title = format!("Claude · {}", if pane.title().is_empty() { pane.label.clone() } else { trunc(&pane.title(), 24) });
                        Self::agent_card(ui, t, &a, state, state_label(state), &title, true, width)
                    };
                    let rc = resp.interact(Sense::click());
                    if rc.clicked() {
                        *jump = Some(id);
                    }
                    if rc.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    // The chat's documents, on the session card (drawn last so it takes its own clicks).
                    if let Some(s) = self.sessions.get(&id).filter(|s| !s.docs.is_empty()) {
                        let c = doc_chip(ui, resp.rect.right_bottom() - vec2(9.0, 8.0), egui::Align2::RIGHT_BOTTOM, s.docs.len(), s.docs_unseen(), true, id);
                        if c.clicked() {
                            *chip_click = Some((id, c.rect, true));
                        }
                        if self.doc_picker.as_ref().is_some_and(|p| p.pane == id && p.on_card) {
                            *card_chip = Some(c.rect);
                        }
                    }
                    ui.add_space(10.0);
                }
            }
            if !any {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(90.0, 90.0), Sense::hover());
                    mascot::draw(&ui.painter_at(rect.expand(10.0)), rect.center(), 70.0, AgentState::Idle, t, false);
                    ui.add_space(6.0);
                    ui.label(RichText::new("No Claude sessions yet").strong().size(14.0));
                    ui.label(RichText::new("Press Ctrl+Shift+N, or run `claude` in any pane.\nIt is wired up automatically.").weak().size(12.5));
                });
            }
        });
    }

    /// Slim system monitor above the Claude cards: CPU (with a 60 s graph), RAM, our own footprint, free disk.
    fn sys_strip(&self, ui: &mut Ui) {
        let s = &self.sys;
        let gb = |b: u64| b as f32 / (1u64 << 30) as f32;
        let mb = |b: u64| b as f32 / (1u64 << 20) as f32;
        let level = |pct: f32| {
            if pct > 85.0 { Color32::from_rgb(235, 110, 110) } else if pct > 65.0 { Color32::from_rgb(245, 175, 65) } else { Color32::from_rgb(120, 190, 140) }
        };
        egui::Frame::new()
            .fill(Color32::from_rgb(24, 26, 32))
            .corner_radius(CornerRadius::same(8))
            .stroke(egui::Stroke::new(1.0, Color32::from_gray(44)))
            .inner_margin(egui::Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    // CPU with a sparkline
                    ui.label(RichText::new("CPU").size(10.5).weak());
                    ui.label(RichText::new(format!("{:>3.0}%", s.cpu)).monospace().size(12.5).strong().color(level(s.cpu)));
                    let (rect, _) = ui.allocate_exact_size(vec2(54.0, 16.0), Sense::hover());
                    let p = ui.painter_at(rect);
                    p.rect_filled(rect, 3.0, Color32::from_gray(30));
                    let n = s.cpu_hist.len();
                    if n > 1 {
                        let pts: Vec<egui::Pos2> = s.cpu_hist.iter().enumerate().map(|(i, v)| {
                            pos2(rect.left() + rect.width() * i as f32 / 59.0, rect.bottom() - 1.0 - (rect.height() - 2.0) * v / 100.0)
                        }).collect();
                        p.add(egui::Shape::line(pts, egui::Stroke::new(1.3, level(s.cpu))));
                    }
                    ui.separator();
                    // RAM with a bar
                    let ram_pct = if s.ram_total > 0 { s.ram_used as f32 / s.ram_total as f32 * 100.0 } else { 0.0 };
                    ui.label(RichText::new("RAM").size(10.5).weak());
                    ui.label(RichText::new(format!("{:.1}/{:.0} GB", gb(s.ram_used), gb(s.ram_total))).monospace().size(12.0).color(level(ram_pct)));
                    let (rect, _) = ui.allocate_exact_size(vec2(44.0, 6.0), Sense::hover());
                    ui.painter().rect_filled(rect, 3.0, Color32::from_gray(34));
                    ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(rect.width() * (ram_pct / 100.0).clamp(0.0, 1.0), rect.height())), 3.0, level(ram_pct));
                    ui.separator();
                    // our own footprint
                    let r = ui.label(RichText::new(format!("app {:.0} MB", mb(s.window_bytes + s.daemon_bytes))).size(12.0).color(Color32::from_gray(190)));
                    r.on_hover_text(format!("scuttle memory: window {:.0} MB + session daemon {:.0} MB (private bytes)", mb(s.window_bytes), mb(s.daemon_bytes)));
                    if s.disk_total > 0 {
                        ui.separator();
                        let free_pct = s.disk_free as f32 / s.disk_total as f32 * 100.0;
                        ui.label(RichText::new(format!("{:.0} GB free", gb(s.disk_free))).size(12.0).color(if free_pct < 10.0 { Color32::from_rgb(235, 110, 110) } else { Color32::from_gray(150) })).on_hover_text("free space on the system drive");
                    }
                });
            });
    }

    /// Directory of the project the user is working in: the focused pane's Claude session (its cwd), else the
    /// shell's current directory as reported by its prompt, else the directory we were started in.
    fn project_dir(&self) -> String {
        let focused = self.tabs.get(self.active).map(|t| t.focused);
        let non_empty = |s: &String| !s.is_empty();
        focused
            .and_then(|f| self.sessions.get(&f).map(|s| s.cwd.clone()).filter(non_empty))
            .or_else(|| focused.and_then(|f| self.pane_cwd.get(&f).cloned()))
            .or_else(|| std::env::current_dir().ok().map(|p| p.to_string_lossy().to_string()))
            .unwrap_or_default()
    }

    /// The focused pane, if "cd here" can go to it: a plain shell prompt (true for cmd). Else why not.
    fn cd_target(&self) -> Result<(PaneId, bool), &'static str> {
        let id = self.tabs.get(self.active).map(|t| t.focused).ok_or("No pane is focused")?;
        let p = self.panes.get(&id).ok_or("The focused pane isn't a shell")?;
        if p.claude != ClaudeState::None {
            return Err("The focused pane is running Claude");
        }
        platform::shell::at_prompt(&self.integ.dir, id, &shell_name(&p.title(), "")).map(|cmd| (id, cmd)).ok_or("The focused pane is running a program")
    }

    fn files_action(&mut self, action: FilesAction) {
        let dev_log = |what: String| {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::proto::base_dir().join("dev-open.log")) {
                let _ = writeln!(f, "{what}");
            }
        };
        match action {
            FilesAction::None => {}
            FilesAction::Open(p) => {
                let near = self.tabs.get(self.active).map(|t| t.focused).unwrap_or(0);
                self.open_doc(near, p);
            }
            FilesAction::Cd(p) => {
                if let Some((pane, cmd)) = self.cd_target().ok().and_then(|(id, cmd)| self.panes.get(&id).map(|p| (p, cmd))) {
                    pane.write(platform::shell::cd_line(&p, cmd).as_bytes());
                }
            }
            FilesAction::Explorer(p) if self.dev => dev_log(format!("explorer {}", p.display())),
            FilesAction::Explorer(p) => platform::reveal(&p),
            // Test runs never touch the user's clipboard.
            FilesAction::CopyPath(s) if self.dev => {
                let _ = std::fs::write(crate::proto::base_dir().join("dev-copied.txt"), s);
            }
            FilesAction::CopyPath(s) => self.ctx.copy_text(s),
            // Browsing moves the lock along when there is one, else it lasts while this project is followed.
            FilesAction::SetRoot(p) => {
                let p = p.display().to_string();
                if self.files.global.is_some() {
                    self.files.global = Some(p);
                    self.files.save_prefs();
                } else if let Some(t) = self.tabs.get_mut(self.active).filter(|t| t.files_root.is_some()) {
                    t.files_root = Some(p);
                } else {
                    self.files_nav = Some((self.files_project.clone(), p));
                }
            }
            FilesAction::Lock(scope) => {
                let here = self.files.root().to_string();
                if self.files.global.take().is_some() {
                    self.files.save_prefs();
                }
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.files_root = (scope == files::LockScope::Tab).then(|| here.clone());
                }
                match scope {
                    files::LockScope::All => {
                        self.files.global = Some(here);
                        self.files.save_prefs();
                    }
                    files::LockScope::Tab => {}
                    files::LockScope::Off => self.files_nav = None,
                }
            }
        }
    }

    /// Compact vertical card used for subagents laid out in a row.
    fn mini_card(ui: &mut Ui, t: f64, agent: &Agent, state: AgentState, status: &str, title: &str, w: f32) -> egui::Response {
        egui::Frame::new()
            .fill(Color32::from_rgb(26, 28, 35))
            .corner_radius(CornerRadius::same(10))
            .stroke(egui::Stroke::new(1.0, state_color(state).gamma_multiply(if state == AgentState::Done { 0.25 } else { 0.5 })))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(w - 18.0);
                ui.set_min_height(128.0);
                ui.vertical(|ui| {
                ui.vertical_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(56.0, 46.0), Sense::hover());
                    mascot::draw(&ui.painter_at(rect.expand(6.0)), rect.center(), 45.0, state, t, false);
                    ui.label(RichText::new(title).strong().size(13.0));
                    Self::state_chip(ui, status, state_color(state));
                });
                ui.add_space(2.0);
                if !agent.brief.is_empty() {
                    ui.add(egui::Label::new(RichText::new(&agent.brief).size(12.5).color(Color32::from_gray(215))).wrap());
                }
                match (state, &agent.tool) {
                    (AgentState::Done, _) => {
                        if let Some(m) = &agent.last_message {
                            ui.add(egui::Label::new(RichText::new(trunc(m, 80)).size(11.5).color(Color32::from_gray(140))).wrap());
                        }
                    }
                    (_, Some(tool)) => {
                        ui.add(egui::Label::new(RichText::new(format!("▶ {tool}  {}", agent.tool_detail.clone().unwrap_or_default())).monospace().size(11.5).color(state_color(state))).truncate());
                    }
                    _ => {}
                }
                let mut meta = fmt_dur(agent.since.elapsed());
                if agent.tool_count > 0 {
                    meta.push_str(&format!(" · {} call{}", agent.tool_count, if agent.tool_count == 1 { "" } else { "s" }));
                }
                if let Some(m) = &agent.model {
                    meta.push_str(&format!(" · {}", model_label(m)));
                }
                ui.label(RichText::new(meta).weak().size(11.0));
                });
            })
            .response
    }

    /// Lane palette shared by the branch overview and the graph.
    fn lane_color(c: u8) -> Color32 {
        const PALETTE: [Color32; 8] = [
            Color32::from_rgb(120, 165, 245),
            Color32::from_rgb(120, 200, 140),
            Color32::from_rgb(245, 175, 65),
            Color32::from_rgb(200, 130, 230),
            Color32::from_rgb(90, 200, 210),
            Color32::from_rgb(235, 110, 110),
            Color32::from_rgb(240, 140, 190),
            Color32::from_rgb(185, 210, 95),
        ];
        match c {
            gitview::ANON => Color32::from_gray(125),
            gitview::DETACHED => Color32::from_rgb(225, 228, 235),
            c => PALETTE[c as usize % PALETTE.len()],
        }
    }

    /// The lower half of the panel: branch overview and the graph of the project's git history.
    fn git_panel(&self, ui: &mut Ui) {
        let st = &*self.git.state;
        let repo = st.root.as_deref().and_then(|r| r.rsplit(['/', '\\']).next()).unwrap_or("");
        let cur_color = if st.detached { gitview::DETACHED } else { st.branches.first().filter(|b| b.current).map_or(gitview::ANON, |b| b.color) };
        ui.horizontal(|ui| {
            ui.label(RichText::new(icon::BRANCH).size(15.0).color(Color32::from_gray(170)));
            if st.detached {
                ui.label(RichText::new(format!("detached at {}", st.head)).strong().size(13.5).color(Self::lane_color(cur_color)));
            } else {
                ui.label(RichText::new(&st.branch).strong().size(13.5).color(Self::lane_color(cur_color)));
            }
            if st.dirty > 0 {
                Self::state_chip(ui, &format!("{} uncommitted", st.dirty), state_color(AgentState::Waiting));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(repo).weak().size(12.0));
                if !st.branches_label.is_empty() {
                    ui.label(RichText::new(&st.branches_label).weak().size(11.0));
                }
            });
        });
        if st.commits.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new("No commits yet").weak());
            return;
        }
        let hovered = Self::git_branches(ui, st);
        ui.add_space(3.0);
        Self::git_graph(ui, st, hovered);
    }

    /// Compact branch list: lane color, name, commits ahead/behind the current branch, upstream state, age.
    /// The current branch (or detached HEAD) comes first, highlighted. Returns the color of the hovered branch.
    fn git_branches(ui: &mut Ui, st: &gitview::GitState) -> Option<u8> {
        const BH: f32 = 19.0;
        let rows = st.branches.len() + st.detached as usize;
        if rows == 0 {
            return None;
        }
        let cur_name = if st.detached { "HEAD" } else { st.branch.as_str() };
        let mut hovered = None;
        let font = FontId::proportional(11.5);
        let dark = Color32::from_rgb(22, 23, 26);
        // At most three names (the current branch first), fewer when low; the rest scroll, so the graph keeps two rows.
        let shown = ((ui.available_height() - 50.0) / BH).floor().clamp(0.0, 3.0);
        if shown == 0.0 {
            return None;
        }
        egui::ScrollArea::vertical().id_salt("git_branches").min_scrolled_height(0.0).max_height(BH * shown).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in 0..rows {
                let b = if st.detached { i.checked_sub(1).map(|i| &st.branches[i]) } else { Some(&st.branches[i]) };
                let (color, current) = b.map_or((gitview::DETACHED, true), |b| (b.color, b.current));
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), BH), Sense::hover());
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let col = Self::lane_color(color);
                let p = ui.painter_at(rect);
                let mid = rect.center().y;
                if current {
                    p.rect_filled(rect.shrink2(vec2(0.0, 1.0)), 4.0, col.gamma_multiply(0.15));
                } else if resp.hovered() {
                    p.rect_filled(rect.shrink2(vec2(0.0, 1.0)), 4.0, Color32::from_gray(36));
                }
                p.rect_filled(Rect::from_min_size(pos2(rect.left() + 3.0, rect.top() + 4.0), vec2(3.0, BH - 8.0)), 1.5, col);
                // fixed columns from the right: age, upstream, relation to HEAD; the name gets the rest
                let age_x = rect.right() - 6.0;
                let up_x = age_x - 34.0;
                let rel_x = up_x - 46.0;
                let name_x = rel_x - 62.0;
                if let Some(b) = b {
                    p.text(pos2(age_x, mid), egui::Align2::RIGHT_CENTER, &b.age, font.clone(), Color32::from_gray(115));
                    let up_col = if b.up_gone {
                        Color32::from_rgb(235, 110, 110).gamma_multiply(0.8)
                    } else if b.up_ahead == 0 && b.up_behind == 0 {
                        Color32::from_rgb(120, 190, 140).gamma_multiply(0.8)
                    } else {
                        Color32::from_rgb(245, 175, 65)
                    };
                    p.text(pos2(up_x, mid), egui::Align2::RIGHT_CENTER, &b.up_label, font.clone(), up_col);
                }
                if current {
                    let g = p.layout_no_wrap("HEAD".to_string(), FontId::proportional(10.5), dark);
                    let chip = Rect::from_min_size(pos2(rel_x - g.size().x - 10.0, mid - 7.5), vec2(g.size().x + 10.0, 15.0));
                    p.rect_filled(chip, 4.0, col);
                    p.galley(pos2(chip.left() + 5.0, mid - g.size().y / 2.0), g, dark);
                } else if let Some(b) = b {
                    let r = p.text(pos2(rel_x, mid), egui::Align2::RIGHT_CENTER, &b.behind_label, font.clone(), Color32::from_gray(120));
                    p.text(pos2(r.left() - 4.0, mid), egui::Align2::RIGHT_CENTER, &b.ahead_label, font.clone(), col);
                }
                let np = ui.painter_at(Rect::from_min_max(rect.min, pos2(name_x, rect.max.y)));
                let name_col = if current { col } else { Color32::from_gray(205) };
                match b {
                    Some(b) => np.text(pos2(rect.left() + 12.0, mid), egui::Align2::LEFT_CENTER, &b.name, FontId::proportional(12.5), name_col),
                    None => np.text(pos2(rect.left() + 12.0, mid), egui::Align2::LEFT_CENTER, format!("detached at {}", st.head), FontId::proportional(12.5), name_col),
                };
                if resp.hovered() {
                    hovered = Some(color);
                    let Some(b) = b else {
                        resp.on_hover_text(format!("HEAD is detached at {}: not on any branch.\nCommits made here belong to no branch until you create one.", st.head));
                        continue;
                    };
                    let mut s = format!("{}  {}\n{}\nlast commit {} ago", b.name, b.tip, b.subject, b.age);
                    match b.vs_head {
                        _ if b.current => s.push_str("\n\nthe checked-out branch (HEAD)"),
                        Some((0, 0)) => s.push_str(&format!("\n\nsame commit as {cur_name}")),
                        Some((0, n)) => s.push_str(&format!("\n\nfully merged into {cur_name} ({cur_name} is {n} ahead)")),
                        Some((a, n)) => s.push_str(&format!("\n\n+{a}: commits not in {cur_name}\n−{n}: {cur_name} commits it does not have")),
                        None => {}
                    }
                    if b.upstream.is_empty() {
                        s.push_str("\nno upstream (local only)");
                    } else if b.up_gone {
                        s.push_str(&format!("\nupstream {} is gone", b.upstream));
                    } else if b.up_ahead == 0 && b.up_behind == 0 {
                        s.push_str(&format!("\nin sync with {}", b.upstream));
                    } else {
                        s.push_str(&format!("\n{} to push, {} to pull ({})", b.up_ahead, b.up_behind, b.upstream));
                    }
                    resp.on_hover_text(s);
                }
            }
        });
        hovered
    }

    /// Lane graph: the current branch's line thick and bright, history outside HEAD dimmed, merges as rings,
    /// fork points where lanes converge, branch labels in their lane's color. `hovered` highlights one branch.
    fn git_graph(ui: &mut Ui, st: &gitview::GitState, hovered: Option<u8>) {
        use gitview::{ChipKind, Seg};
        const RH: f32 = 22.0;
        let width = ui.available_width();
        let max_vis = (((width * 0.35 - 12.0) / 5.0) as usize).max(2);
        let lanes = st.lanes.clamp(1, max_vis);
        let lane_w = ((width * 0.3) / lanes as f32).clamp(5.0, 12.0);
        let gw = 8.0 + lanes as f32 * lane_w + 4.0;
        let bg = ui.visuals().panel_fill;
        let dark = Color32::from_rgb(22, 23, 26);
        let eff = |s: Seg| match hovered {
            Some(h) => if s.color == h { 2 } else { 0 },
            None => s.emph,
        };
        let stroke = |s: Seg| {
            let col = Self::lane_color(s.color);
            match eff(s) {
                2 => egui::Stroke::new(2.6, col),
                1 => egui::Stroke::new(1.5, col.gamma_multiply(0.8)),
                _ => egui::Stroke::new(1.2, col.gamma_multiply(0.4)),
            }
        };
        egui::ScrollArea::vertical().id_salt("git").min_scrolled_height(0.0).auto_shrink([false, false]).show_rows(ui, RH, st.commits.len(), |ui, range| {
            for i in range {
                let (c, row) = (&st.commits[i], &st.rows[i]);
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), RH), Sense::hover());
                let p = ui.painter_at(rect);
                let x = |lane: u8| rect.left() + 8.0 + (lane as usize).min(lanes - 1) as f32 * lane_w;
                let (top, mid, bot) = (rect.top(), rect.center().y, rect.bottom());
                let nx = x(row.node.min(255) as u8);
                // dim lines first, so the emphasized ones stay on top
                for level in 0..3 {
                    for &s in row.pass.iter().filter(|s| eff(**s) == level) {
                        p.line_segment([pos2(x(s.lane), top), pos2(x(s.lane), bot)], stroke(s));
                    }
                    if let Some(s) = row.top.filter(|s| eff(*s) == level) {
                        p.line_segment([pos2(nx, top), pos2(nx, mid)], stroke(s));
                    }
                    // a lane from another branch ending here: it forked from this commit
                    for &s in row.joins.iter().filter(|s| eff(**s) == level) {
                        let (a, b) = (pos2(x(s.lane), top), pos2(nx, mid));
                        p.add(egui::epaint::QuadraticBezierShape::from_points_stroke([a, pos2(a.x, b.y), b], false, Color32::TRANSPARENT, stroke(s)));
                    }
                    // first parent straight down; a merged-in parent curves out to its own lane
                    for &s in row.parents.iter().filter(|s| eff(**s) == level) {
                        let (a, b) = (pos2(nx, mid), pos2(x(s.lane), bot));
                        if (a.x - b.x).abs() < 0.5 {
                            p.line_segment([a, b], stroke(s));
                        } else {
                            p.add(egui::epaint::QuadraticBezierShape::from_points_stroke([a, pos2(b.x, a.y), b], false, Color32::TRANSPARENT, stroke(s)));
                        }
                    }
                }
                let node = Seg { lane: 0, color: row.color, emph: row.emph };
                let ne = eff(node);
                let ncol = if ne == 0 { Self::lane_color(row.color).gamma_multiply(0.45) } else { Self::lane_color(row.color) };
                let center = pos2(nx, mid);
                let r = if ne == 2 { 4.6 } else { 3.8 };
                if row.is_merge() {
                    p.circle_filled(center, r + 0.8, bg);
                    p.circle_stroke(center, r + 0.2, egui::Stroke::new(2.0, ncol));
                } else {
                    p.circle_filled(center, r, ncol);
                }
                let is_head = !st.head.is_empty() && c.hash.starts_with(&st.head);
                if is_head {
                    p.circle_stroke(center, r + 2.8, egui::Stroke::new(1.4, Color32::WHITE));
                }

                // right-aligned age + author, then ref chips and subject in the space left over
                let right = p.text(pos2(rect.right() - 6.0, mid), egui::Align2::RIGHT_CENTER, &c.meta, FontId::proportional(11.0), Color32::from_gray(110));
                let text_p = ui.painter_at(Rect::from_min_max(rect.min, pos2(right.left() - 8.0, rect.max.y)));
                let in_head = c.reach > 0;
                let hash = text_p.text(pos2(rect.left() + gw, mid), egui::Align2::LEFT_CENTER, &c.hash[..c.hash.len().min(7)], FontId::monospace(11.0), Color32::from_gray(if in_head { 105 } else { 80 }));
                let mut cx = hash.right() + 8.0;
                for ch in &c.chips {
                    let col = Self::lane_color(ch.color);
                    let (text, fill, edge, tcol) = match ch.kind {
                        ChipKind::Head | ChipKind::Detached => (ch.text.clone(), col, col, dark),
                        ChipKind::Local => (ch.text.clone(), col.gamma_multiply(0.18), col.gamma_multiply(0.6), col),
                        ChipKind::Remote => (ch.text.clone(), Color32::TRANSPARENT, col.gamma_multiply(0.35), col.gamma_multiply(0.75)),
                        ChipKind::Tag => {
                            let amber = Color32::from_rgb(240, 200, 80);
                            (ch.text.clone(), amber.gamma_multiply(0.14), amber.gamma_multiply(0.45), amber)
                        }
                        ChipKind::More => (ch.text.clone(), Color32::from_gray(40), Color32::from_gray(70), Color32::from_gray(170)),
                    };
                    let g = text_p.layout_no_wrap(text, FontId::proportional(11.0), tcol);
                    let chip = Rect::from_min_size(pos2(cx, mid - 8.0), vec2(g.size().x + 10.0, 16.0));
                    text_p.rect_filled(chip, 4.0, fill);
                    text_p.rect_stroke(chip, 4.0, egui::Stroke::new(1.0, edge), egui::StrokeKind::Inside);
                    text_p.galley(pos2(cx + 5.0, mid - g.size().y / 2.0), g, tcol);
                    cx = chip.right() + 5.0;
                }
                text_p.text(pos2(cx, mid), egui::Align2::LEFT_CENTER, &c.subject, FontId::proportional(12.5), Color32::from_gray(if in_head { 214 } else { 140 }));
                if resp.hovered() {
                    let short = |h: &str| h[..h.len().min(7)].to_string();
                    let mut s = format!("{}\n{} · {}", c.hash, c.author, c.age);
                    if c.parents.len() > 1 {
                        // name the merged-in side by the branch that owns it, when there is one
                        let named = |h: &String| {
                            let owner = st.commits.iter().find(|p| p.hash == *h).map(|p| p.owner);
                            match owner.and_then(|o| st.branch_by_color(o)) {
                                Some(b) => format!("{} ({})", b.name, short(h)),
                                None => short(h),
                            }
                        };
                        let others: Vec<String> = c.parents[1..].iter().map(named).collect();
                        s.push_str(&format!("\nmerge: brings {} into {}", others.join(", "), named(&c.parents[0])));
                    }
                    if row.is_fork() {
                        s.push_str(&format!("\nfork point: {} lines meet here", row.joins.len() + 1));
                    }
                    match c.owner {
                        gitview::DETACHED => s.push_str("\non the detached HEAD"),
                        o => {
                            if let Some(b) = st.branch_by_color(o) {
                                s.push_str(&format!("\nbranch: {}", b.name));
                            }
                        }
                    }
                    if !in_head {
                        s.push_str(&format!("\nnot in {}", if st.detached { "HEAD" } else { st.branch.as_str() }));
                    }
                    if !c.refs.is_empty() {
                        s.push_str(&format!("\nrefs: {}", c.refs.join(", ")));
                    }
                    s.push_str(&format!("\n\n{}", c.subject));
                    resp.on_hover_text(s);
                }
            }
        });
    }

    /// Draws a subagent feed window. Returns true if its close button was clicked.
    fn draw_feed(ui: &mut Ui, rect: Rect, feed: &Feed, sess: Option<&Session>, focused: bool, t: f64) -> bool {
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, Color32::from_rgb(0x1a, 0x1c, 0x24));
        let agent = sess.and_then(|s| s.subs.iter().find(|a| a.id == feed.agent_id));
        let Some(a) = agent else {
            p.text(rect.center(), egui::Align2::CENTER_CENTER, "agent gone", FontId::proportional(13.0), Color32::from_gray(120));
            return false;
        };
        let col = state_color(a.state);
        let border = if focused { Color32::from_rgb(110, 130, 200) } else { col.gamma_multiply(0.4) };
        p.rect_stroke(rect, 0.0, egui::Stroke::new(1.0, border), egui::StrokeKind::Inside);

        mascot::draw(&p, rect.left_top() + vec2(30.0, 34.0), 42.0, a.state, t, false);
        let tx = rect.left() + 58.0;
        let w = (rect.width() - 58.0 - 12.0).max(40.0);
        let title = p.layout_no_wrap(a.kind.clone(), FontId::proportional(14.0), Color32::from_gray(235));
        p.galley(pos2(tx, rect.top() + 7.0), title, Color32::WHITE);
        let mut status = format!("{} · {}", state_label(a.state), fmt_dur(a.started.elapsed()));
        if let Some(m) = &a.model {
            status.push_str(&format!(" · {}", model_label(m)));
        }
        p.text(pos2(tx, rect.top() + 33.0), egui::Align2::LEFT_CENTER, status, FontId::proportional(12.0), col);
        let brief = if a.brief.is_empty() { "(no description)".to_string() } else { a.brief.clone() };
        let g = p.layout(brief, FontId::proportional(13.0), Color32::from_gray(205), w);
        let gh = g.size().y;
        p.galley(pos2(tx, rect.top() + 46.0), g, Color32::WHITE);
        let sep_y = rect.top() + (46.0 + gh + 8.0).max(74.0);
        p.line_segment([pos2(rect.left() + 8.0, sep_y), pos2(rect.right() - 8.0, sep_y)], egui::Stroke::new(1.0, Color32::from_gray(48)));

        // Close button.
        let cb = Rect::from_center_size(pos2(rect.right() - 14.0, rect.top() + 14.0), vec2(20.0, 20.0));
        let cr = ui.interact(cb, egui::Id::new(("feedclose", feed.agent_id.clone(), feed.parent)), Sense::click());
        let cc = if cr.hovered() { Color32::WHITE } else { Color32::from_gray(120) };
        p.text(cb.center(), egui::Align2::CENTER_CENTER, icon::CLOSE, FontId::proportional(12.0), cc);

        // Log: oldest at the top, newest at the bottom; drop the oldest lines if they don't fit.
        let font = FontId::monospace(12.5);
        let avail = rect.bottom() - 8.0 - (sep_y + 8.0);
        let mut galleys = Vec::new();
        let mut used = 0.0;
        for line in a.log.iter().rev() {
            let lc = if line.starts_with('✔') {
                Color32::from_rgb(120, 190, 140)
            } else if line.starts_with('⚠') {
                state_color(AgentState::Waiting)
            } else {
                Color32::from_gray(190)
            };
            let g = p.layout(line.clone(), font.clone(), lc, rect.width() - 20.0);
            if used + g.size().y > avail && !galleys.is_empty() {
                break;
            }
            used += g.size().y + 3.0;
            galleys.push((g, lc));
        }
        let mut y = sep_y + 8.0;
        for (g, lc) in galleys.into_iter().rev() {
            let h = g.size().y;
            p.galley(pos2(rect.left() + 10.0, y), g, lc);
            y += h + 3.0;
        }
        cr.clicked()
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if let Some(batch) = self.dev_input.pop_front() {
            raw_input.events.extend(batch);
            ctx.request_repaint();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_workspace();
        self.notes.flush();
        self.win.flush();
        self.integ.cleanup();
        // Don't drop the panes here: closing a Windows pseudo-console can block forever while nobody
        // drains its output. The OS tears the shells down with the process. A watchdog guarantees
        // we never hang on close.
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            std::process::exit(0);
        });
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.shortcuts(ctx);

        // Hidden panel sections cost nothing: no sampling, no transcript scans for the cards' model labels.
        if self.show_overview {
            if self.sections.stats {
                self.sys.tick();
            }
            if (self.sections.agents || !self.feeds.is_empty()) && self.last_model_scan.elapsed() > Duration::from_secs(3) {
                self.last_model_scan = Instant::now();
                for s in self.sessions.values_mut() {
                    s.refresh_models();
                }
            }
        }
        let lost = self.client.as_ref().map_or(false, |c| c.is_lost());
        if lost && self.error.is_none() {
            self.error = Some("Lost the connection to the session daemon: panes are frozen. Close this window and start scuttle again.".into());
        }
        // Reap panes whose process exited.
        let dead: Vec<PaneId> = if lost { Vec::new() } else { self.panes.iter().filter(|(_, p)| p.has_exited()).map(|(id, _)| *id).collect() };
        for id in dead {
            if self.killed.contains_key(&id) {
                continue;
            }
            let p = &self.panes[&id];
            // Its Claude may have reported its end just before the shell's was noticed.
            let cut = self.cut_off.get(&id).filter(|(at, ..)| at.elapsed() < Duration::from_secs(5));
            if !p.was_killed(self.sessions.contains_key(&id)) && cut.is_none() {
                self.close_pane(id);
                continue;
            }
            let mut meta = self.pane_meta(id, p);
            if let Some((_, sid, cwd)) = cut.filter(|_| meta["claude_session"].is_null()) {
                meta["claude_session"] = sid.as_str().into();
                meta["claude_cwd"] = cwd.as_str().into();
            }
            self.killed.insert(id, (Instant::now() + p.revive_delay(), meta));
        }
        if !lost && !self.killed.is_empty() {
            self.revive_killed();
        }
        // Auto-close finished subagent feeds after a while.
        let stale: Vec<PaneId> = self
            .feeds
            .iter()
            .filter(|(_, f)| f.done_at.map_or(false, |d| d.elapsed() > Duration::from_secs(45)))
            .map(|(i, _)| *i)
            .collect();
        for id in stale {
            self.close_pane(id);
        }
        // Feeds whose agent has vanished from the session have nothing left to show.
        let orphaned: Vec<PaneId> = self
            .feeds
            .iter()
            .filter(|(_, f)| !self.sessions.get(&f.parent).map_or(false, |s| s.subs.iter().any(|a| a.id == f.agent_id)))
            .map(|(i, _)| *i)
            .collect();
        for id in orphaned {
            self.close_pane(id);
        }
        // Detached doc windows sleep until their file changes (checked about once a second, a single stat).
        for (id, d) in &self.docs {
            let mut d = d.lock().unwrap();
            if d.detached && d.refresh() {
                ctx.request_repaint_of(doc_viewport(*id));
            }
        }
        // Files dropped on the window open in a viewer (markdown / HTML rendered, anything else as text).
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        for path in dropped.into_iter().filter(|p| p.is_file()) {
            let near = self.tabs.get(self.active).map(|t| t.focused).unwrap_or(0);
            self.open_doc(near, path);
        }
        // A tab left with nothing but viewers (its shells exited) goes away with them.
        let doc_only: Vec<PaneId> = self
            .tabs
            .iter()
            .flat_map(|t| {
                let mut v = Vec::new();
                t.root.leaves(&mut v);
                if v.iter().all(|i| self.docs.contains_key(i)) { v } else { Vec::new() }
            })
            .collect();
        for id in doc_only {
            self.close_pane(id);
        }
        if self.tabs.is_empty() && self.client.is_some() && !lost {
            forget_layout(); // the last tab was closed on purpose: start fresh next time
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // Attention notices vanish once their agent stops waiting (approved, rejected, answered…).
        let waiting: Vec<PaneId> = self.panes.keys().copied().filter(|id| self.pane_state(*id) == Some(AgentState::Waiting)).collect();
        self.notices.retain(|n| !n.attention || waiting.contains(&n.pane));

        if self.last_poll.elapsed() > Duration::from_millis(80) {
            self.last_poll = Instant::now();
            let (events, ctl) = self.integ.poll();
            for (pane, p) in events {
                self.handle_event(pane, &p, false);
            }
            for (pane, v) in ctl {
                self.handle_ctl(pane, &v);
            }
        }
        if self.last_ws_at.elapsed() > Duration::from_millis(400) {
            self.last_ws_at = Instant::now();
            self.save_workspace();
            for id in self.panes.keys() {
                if let Ok(s) = std::fs::read_to_string(self.integ.dir.join("cwd").join(format!("{id}.txt"))) {
                    let s = s.trim().to_string();
                    if !s.is_empty() && self.pane_cwd.get(id) != Some(&s) {
                        self.pane_cwd.insert(*id, s);
                    }
                }
            }
        }
        if self.last_detect.elapsed() > Duration::from_millis(300) {
            self.update_claude_state();
            self.last_detect = Instant::now();
        }
        // Window title mirrors agent state, so the taskbar tells you what is going on.
        let (w, n, _, _) = self.counts();
        let title = if n > 0 { format!("⚠ {n} need you · scuttle") } else if w > 0 { format!("● {w} working · scuttle") } else { "scuttle".to_string() };
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
        if n > self.last_waiting && !ctx.input(|i| i.focused) {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
        self.last_waiting = n;

        // Notes are saved a second after the last edit: make sure a frame comes then.
        if let Some(left) = self.notes.tick() {
            ctx.request_repaint_after(left);
        }
        let animating = (self.show_overview && self.sections.agents && !self.sessions.is_empty()) || !self.feeds.is_empty() || self.panes.values().any(|p| p.claude != ClaudeState::None);
        ctx.request_repaint_after(Duration::from_millis(if animating { 33 } else { 150 }));
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.track_pointer(ui);
        self.fix_active();
        self.drop_to = None;
        egui::Panel::top("tabs").show(ui, |ui| self.tab_bar(ui));
        // The git watcher only runs git while its section is on screen.
        self.git.visible.store(self.show_overview && self.sections.git, std::sync::atomic::Ordering::Relaxed);
        let mut side = None;
        if self.show_overview {
            let r = egui::Panel::right("agents").default_size(self.side_default).min_size(300.0).resizable(true).show(ui, |ui| self.agents_panel(ui));
            side = Some(r.response.rect.width());
            // Right-click anywhere in the panel: choose its sections.
            self.sections.context_menu(&r.response);
        }
        self.win.track(ui.ctx(), side);

        let t = ui.input(|i| i.time);
        let agent_states: HashMap<PaneId, AgentState> = self.panes.keys().filter_map(|id| self.pane_state(*id).map(|s| (*id, s))).collect();
        let frame = egui::Frame::new().fill(view::BG);
        let mut open_links = Vec::new();
        let main_tab = Some(self.active).filter(|&i| self.tabs.get(i).is_some_and(|t| t.win == 0));
        let docs_out = egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            if let Some(e) = &self.error {
                ui.colored_label(Color32::LIGHT_RED, e);
            }
            match main_tab {
                Some(ti) => self.tab_ui(ui, ti, &agent_states, t, &mut open_links),
                None => {
                    if !self.tabs.is_empty() {
                        ui.add_space(60.0);
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new("Every tab is in its own window.").color(Color32::from_gray(160)));
                            ui.add_space(6.0);
                            if ui.button("New tab").clicked() {
                                self.new_tab(false);
                            }
                        });
                    }
                    Vec::new()
                }
            }
        });
        for (id, a) in docs_out.inner {
            self.doc_action(id, a);
        }
        let ctx = ui.ctx().clone();
        // A docs chip clicked in the main window: its picker opens here.
        if let Some((pane, chip, on_card)) = self.chip_click.take() {
            self.toggle_picker(pane, chip, on_card);
        }
        if self.picker_win() == 0 {
            self.doc_picker_ui(&ctx);
        }
        self.term_windows(&ctx, &agent_states, t, &mut open_links);
        self.after_frame(open_links);
        self.doc_windows(&ctx);
        self.help_window(&ctx);
        self.update_window(&ctx);
        ctrl_wheel_zoom(&ctx);
    }
}

impl App {
    /// Changes asked for while drawing (by the main window or a tab window), applied once nothing is borrowed.
    fn after_frame(&mut self, open_links: Vec<(PaneId, String)>) {
        for (id, link) in open_links {
            self.open_link(id, &link);
        }
        for id in std::mem::take(&mut self.pending_close) {
            self.close_pane(id);
        }
        if let Some((id, to)) = self.pane_move.take() {
            self.move_pane(id, to);
        }
        if let Some((id, op)) = self.pane_op.take() {
            self.arrange(id, op);
        }
        if let Some(src) = self.pane_drag {
            if self.tab_of(src).is_none() {
                self.pane_drag = None;
            } else if self.drag_released() {
                self.pane_drag = None;
                if let Some(d) = self.drop_to.take() {
                    self.drop_pane(src, d);
                }
            } else {
                self.ctx.request_repaint(); // keep every window following the cursor
            }
        }
        for w in std::mem::take(&mut self.win_back) {
            self.win_to_main(w);
            self.ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }

    /// The window the document picker belongs to (that of the pane whose chip opened it; 0: main).
    fn picker_win(&self) -> u64 {
        match &self.doc_picker {
            // Opened from the agents panel's card: that is in the main window.
            Some(pk) if !pk.on_card => self.tab_of(pk.pane).map_or(0, |ti| self.tabs[ti].win),
            _ => 0,
        }
    }

    /// Draw tab `ti`'s panes into `ui` (the main window's central panel, or a tab window). Returns the document
    /// viewers' toolbar actions; links to open, panes to close and pane-menu choices are collected for later.
    fn tab_ui(&mut self, ui: &mut Ui, ti: usize, agent_states: &HashMap<PaneId, AgentState>, t: f64, open_links: &mut Vec<(PaneId, String)>) -> Vec<(PaneId, DocAction)> {
        let mut tags = Vec::new();
        let (doc_actions, all) = {
            let n_tabs = self.tabs.len();
            let Some(tab) = self.tabs.get_mut(ti) else { return Vec::new() };
            let rect = ui.available_rect_before_wrap();
            let mut rects = Vec::new();
            match tab.zoom.filter(|z| tab.root.contains(*z)) {
                Some(z) => rects.push((z, rect)),
                None => {
                    tab.zoom = None;
                    layout::layout(ui, &mut tab.root, rect, 1, &mut rects);
                }
            }
            let (cw, ch) = view::cell_size(ui);

            let multi = rects.len() > 1;
            // Ctrl+Alt + drag anywhere in a pane moves it (as does dragging its name tag).
            // With one pane the tab bar or another window can still take it.
            let movable = multi || n_tabs > 1;
            // Ctrl+Alt is read from Windows itself there: on keyboards with AltGr, winit reports Ctrl+Alt as AltGr and
            // drops the Ctrl. Test windows (synthetic input) use egui's modifiers.
            let ctrl_alt = platform::ctrl_alt_down().filter(|_| !self.dev).unwrap_or_else(|| ui.input(|i| i.modifiers.ctrl && i.modifiers.alt));
            let ca_press = movable && ctrl_alt && ui.input(|i| i.pointer.primary_pressed());
            let press_at = ui.input(|i| i.pointer.press_origin());
            if ca_press && self.pane_drag.is_none() {
                self.pane_drag = rects.iter().find(|(_, r)| press_at.is_some_and(|p| r.contains(p))).map(|(i, _)| *i);
            }
            // Holding Ctrl+Alt marks every pane as movable (like Tabby), so you see the keys were taken.
            let ca_held = movable && ctrl_alt && ui.input(|i| i.focused || self.dev);
            let all = if self.pane_drag.is_some() || ca_held { rects.clone() } else { Vec::new() };
            let waiting_panes: Vec<PaneId> = rects.iter().map(|(i, _)| *i).filter(|i| self.sessions.contains_key(i) || self.panes.contains_key(i)).filter(|i| agent_states.get(i) == Some(&AgentState::Waiting)).collect();
            let mut new_focus = None;
            // While the notes editor has the keyboard, the terminal neither takes focus back nor reads keys.
            let mut notes_focus = ui.memory(|m| m.has_focus(notes::edit_id()) || m.has_focus(rename_id()));
            let mut close_feeds = Vec::new();
            let mut doc_actions = Vec::new();
            for (id, r) in rects {
                let focused = id == tab.focused;
                if let Some(doc) = self.docs.get(&id) {
                    if ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| r.contains(p))) {
                        new_focus = Some(id);
                    }
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(("docpane", id)));
                    child.set_clip_rect(r);
                    doc_actions.push((id, doc.lock().unwrap().show(&mut child, id, focused)));
                    continue;
                }
                let resp = ui.interact(r, egui::Id::new(("pane", id)), Sense::click_and_drag());
                if resp.clicked() || resp.secondary_clicked() || resp.drag_started() {
                    new_focus = Some(id);
                    notes_focus = false;
                }
                if let Some(feed) = self.feeds.get(&id) {
                    if Self::draw_feed(ui, r, feed, self.sessions.get(&feed.parent), focused, t) {
                        close_feeds.push(id);
                    }
                    continue;
                }
                let Some(pane) = self.panes.get_mut(&id) else { continue };
                let cols = ((r.width() - 8.0) / cw).floor() as usize;
                let rows = ((r.height() - 4.0) / ch).floor() as usize;
                pane.resize(cols, rows);
                // A hollow cursor while the notes have the keyboard shows where typing goes.
                let (corner, tag) = view::paint(ui, pane, r, focused && !notes_focus, multi, waiting_panes.contains(&id));
                // The name tag opens the pane menu (left or right click; a right click on the pane itself pastes).
                if let Some(tag) = tag {
                    let tr = ui.interact(tag, egui::Id::new(("panetag", id)), Sense::click_and_drag());
                    if tr.drag_started() {
                        self.pane_drag = Some(id);
                    }
                    if tr.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        ui.painter().rect_stroke(tag, 6.0, egui::Stroke::new(1.0, Color32::from_gray(190)), egui::StrokeKind::Inside);
                    }
                    if tr.clicked() || tr.secondary_clicked() {
                        new_focus = Some(id);
                    }
                    tags.push((id, tr));
                }
                if let Some(s) = self.sessions.get(&id).filter(|s| !s.docs.is_empty()) {
                    let c = doc_chip(ui, pos2(corner - 6.0, r.top() + 4.0), egui::Align2::RIGHT_TOP, s.docs.len(), s.docs_unseen(), false, id);
                    if c.clicked() {
                        self.chip_click = Some((id, c.rect, false));
                    }
                    if let Some(pk) = self.doc_picker.as_mut().filter(|p| p.pane == id && !p.on_card) {
                        pk.chip = c.rect; // follow the pane when the layout changes
                    }
                }
                if self.pane_drag.is_none() && !ca_press {
                    if let Some(link) = view::handle_mouse(ui, pane, r, &resp) {
                        open_links.push((id, link));
                    }
                }
                if focused && !notes_focus {
                    ui.memory_mut(|m| m.request_focus(egui::Id::new(("pane", id))));
                    view::handle_keyboard(ui, pane);
                }
            }
            if let Some(id) = new_focus {
                tab.focused = id;
            }
            for id in close_feeds {
                self.feeds.remove(&id);
                self.pending_close.push(id);
            }
            (doc_actions, all)
        };
        for (id, tr) in tags {
            self.pane_menu(id, tr);
        }
        self.pane_drop(ui, &all);
        if self.pane_drag.is_none() && !all.is_empty() {
            move_hints(ui, &all);
            if ui.rect_contains_pointer(ui.max_rect()) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
            // Keys held without other input bring no new frame: look again shortly to notice the release.
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        doc_actions
    }

    /// While a pane is dragged, the main tab bar takes it too: on a tab it joins that tab, anywhere else on the
    /// bar it gets a new tab of its own.
    fn tab_bar_drop(&mut self, ui: &mut Ui, tab_rects: &[(usize, Rect)]) {
        let Some(src) = self.pane_drag else { return };
        let home = self.tab_of(src);
        let accent = Color32::from_rgb(110, 130, 200);
        let pill = ui.add(egui::Label::new(RichText::new("+ new tab").color(Color32::from_rgb(160, 175, 230))).selectable(false)).rect.expand2(vec2(6.0, 2.0));
        ui.painter().rect_stroke(pill, 6.0, egui::Stroke::new(1.0, accent), egui::StrokeKind::Inside);
        let Some(p) = self.drag_cursor(ui).filter(|p| ui.max_rect().contains(*p)) else { return };
        let to = match tab_rects.iter().find(|(_, r)| r.contains(p)) {
            Some((i, _)) if Some(*i) == home => None,
            Some((i, r)) => Some((DropTo::Tab(*i), *r)),
            // Already alone in a main-window tab: a new tab would change nothing.
            None if home.is_some_and(|ti| self.tabs[ti].win == 0 && self.tabs[ti].root.contains(src) && matches!(self.tabs[ti].root, Node::Leaf(_))) => None,
            None => Some((DropTo::NewTab, pill)),
        };
        if let Some((d, r)) = to {
            ui.painter().rect_filled(r, 6.0, accent.gamma_multiply(0.35));
            ui.painter().rect_stroke(r, 6.0, egui::Stroke::new(2.0, accent), egui::StrokeKind::Inside);
            self.drop_to = Some(d);
        }
    }

    /// While a pane is dragged: outline it, and show where it would land among this window's panes (middle of a
    /// pane: swap; near an edge: that side). The drop itself happens in `after_frame`, once the button is up.
    fn pane_drop(&mut self, ui: &mut Ui, rects: &[(PaneId, Rect)]) {
        let Some(src) = self.pane_drag else { return };
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.pane_drag = None;
            return;
        }
        let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("pane-drop")));
        if let Some(r) = rects.iter().find(|(i, _)| *i == src).map(|(_, r)| *r) {
            painter.rect_stroke(r.shrink(1.0), 4.0, egui::Stroke::new(2.0, Color32::from_gray(140)), egui::StrokeKind::Inside);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        let Some(p) = self.drag_cursor(ui) else { return };
        // Over another window than the one the pane comes from: frame that whole window, so it's clear which
        // one will take it.
        if !rects.iter().any(|(i, _)| *i == src) {
            let accent = Color32::from_rgb(110, 130, 200);
            painter.rect_stroke(ui.ctx().content_rect().shrink(1.0), 0.0, egui::Stroke::new(3.0, accent), egui::StrokeKind::Inside);
        }
        let Some((t, r)) = rects.iter().find(|(i, r)| *i != src && r.contains(p)).map(|(i, r)| (*i, *r)) else { return };
        let x = (p.x - r.left()) / r.width();
        let y = (p.y - r.top()) / r.height();
        let side = if (0.3..0.7).contains(&x) && (0.3..0.7).contains(&y) {
            None
        } else {
            [(x, layout::Side::Left), (1.0 - x, layout::Side::Right), (y, layout::Side::Top), (1.0 - y, layout::Side::Bottom)]
                .into_iter()
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, s)| s)
        };
        let area = match side {
            Some(layout::Side::Left) => Rect::from_min_max(r.min, pos2(r.center().x, r.max.y)),
            Some(layout::Side::Right) => Rect::from_min_max(pos2(r.center().x, r.min.y), r.max),
            Some(layout::Side::Top) => Rect::from_min_max(r.min, pos2(r.max.x, r.center().y)),
            Some(layout::Side::Bottom) => Rect::from_min_max(pos2(r.min.x, r.center().y), r.max),
            None => r.shrink(r.size().min_elem() * 0.25),
        };
        let accent = Color32::from_rgb(110, 130, 200);
        painter.rect_filled(area, 6.0, accent.gamma_multiply(0.25));
        painter.rect_stroke(area, 6.0, egui::Stroke::new(2.0, accent), egui::StrokeKind::Inside);
        painter.text(area.center(), egui::Align2::CENTER_CENTER, if side.is_none() { "swap" } else { "move here" }, egui::FontId::proportional(14.0), Color32::WHITE);
        self.drop_to = Some(DropTo::Pane(t, side));
    }

    /// Where the cursor is in this window's coordinates while a pane is dragged. The drag may have started in
    /// another window (which holds the mouse), so this asks Windows for the cursor rather than egui; elsewhere
    /// it goes by what the window holding the mouse saw (`track_pointer`). Test windows
    /// use egui's (synthetic) pointer and so stay within one window.
    fn drag_cursor(&self, ui: &Ui) -> Option<egui::Pos2> {
        if self.dev {
            return ui.input(|i| i.pointer.hover_pos());
        }
        let inner = ui.input(|i| i.viewport().inner_rect);
        let (p, inner) = match (platform::cursor(), self.held_ptr.get()) {
            (Some((px, py)), _) => {
                let ppp = ui.ctx().pixels_per_point();
                (pos2(px as f32 / ppp, py as f32 / ppp) - inner?.min.to_vec2(), inner?)
            }
            (None, Some(h)) if h.window == ui.ctx().viewport_id() => (h.pos, ui.ctx().content_rect()),
            // Wayland doesn't say where windows are: there a drag stays within its window.
            (None, Some(h)) => (h.global? - inner?.min.to_vec2(), inner?),
            (None, None) => return None,
        };
        (p.x >= 0.0 && p.y >= 0.0 && p.x < inner.width() && p.y < inner.height()).then_some(p)
    }

    /// The left button went up (anywhere: the drag can end over another window).
    fn drag_released(&self) -> bool {
        if self.dev {
            return self.ctx.input(|i| !i.pointer.any_down());
        }
        match platform::left_button_down() {
            Some(down) => !down,
            None => self.held_ptr.get().is_none_or(|h| !h.down),
        }
    }

    /// Note the mouse if this window holds it (a window keeps getting its movements while a button is down, also
    /// outside its edges). Called by every window that takes panes, before anything is drawn.
    fn track_pointer(&self, ui: &Ui) {
        let window = ui.ctx().viewport_id();
        let (down, pos, inner) = ui.input(|i| (i.pointer.any_down(), i.pointer.latest_pos(), i.viewport().inner_rect));
        if down {
            if let Some(pos) = pos {
                self.held_ptr.set(Some(HeldPointer { window, pos, global: inner.map(|r| r.min + pos.to_vec2()), down }));
            }
        } else if let Some(h) = self.held_ptr.get().filter(|h| h.down && h.window == window) {
            self.held_ptr.set(Some(HeldPointer { down, ..h })); // the place it was let go at still counts
        }
    }

    /// Let a dragged pane go where `drop_to` said.
    fn drop_pane(&mut self, src: PaneId, d: DropTo) {
        match d {
            DropTo::NewTab => self.move_pane(src, PaneMove::NewTab),
            DropTo::Tab(i) => self.move_pane(src, PaneMove::ToTab(i)),
            DropTo::Pane(t, side) => {
                let (Some(a), Some(b)) = (self.tab_of(src), self.tab_of(t)) else { return };
                match side {
                    _ if a == b => self.arrange(src, side.map_or(PaneOp::Swap(t), |s| PaneOp::Place(t, s))),
                    // Across tabs (or windows): each takes the other's place.
                    None => {
                        for ti in [a, b] {
                            let tab = &mut self.tabs[ti];
                            tab.root.swap(src, t);
                            tab.focused = if tab.focused == src { t } else if tab.focused == t { src } else { tab.focused };
                            tab.zoom = None;
                        }
                    }
                    Some(s) => {
                        self.move_pane(src, PaneMove::ToTab(b));
                        if self.tab_of(src) == self.tab_of(t) {
                            self.arrange(src, PaneOp::Place(t, s));
                        }
                    }
                }
            }
        }
    }

    /// The pane menu, under a pane's name tag: move the pane to a new tab, a new window, or another tab.
    fn pane_menu(&mut self, id: PaneId, tag: egui::Response) {
        let toggle = (tag.clicked() || tag.secondary_clicked()).then_some(egui::SetOpenCommand::Toggle);
        let tag = tag.on_hover_text("Pane menu: move, swap, turn or close this pane. Drag the tag to move it.");
        let mut choice = None;
        let mut op = None;
        egui::Popup::menu(&tag).open_memory(toggle).show(|ui| {
            ui.set_min_width(220.0);
            let key = |a| self.keys.label(a).unwrap_or_default();
            if ui.add(egui::Button::new("Move to new tab").shortcut_text(key(KeyAction::PaneToTab))).on_hover_text("Its own tab; the session keeps running").clicked() {
                choice = Some(PaneMove::NewTab);
            }
            if ui.add(egui::Button::new(format!("{} Move to new window", icon::WINDOW)).shortcut_text(key(KeyAction::PaneToWindow))).on_hover_text("Its own window; the session keeps running").clicked() {
                choice = Some(PaneMove::NewWindow);
            }
            let here = self.tab_of(id);
            if self.tabs.len() > 1 {
                ui.menu_button("Move to tab", |ui| {
                    for (i, t) in self.tabs.iter().enumerate().filter(|(i, _)| Some(*i) != here) {
                        let label = if t.win != 0 { format!("{} (own window)", self.tab_label(t)) } else { self.tab_label(t) };
                        if ui.button(label).clicked() {
                            choice = Some(PaneMove::ToTab(i));
                        }
                    }
                });
            }
            ui.separator();
            if ui.add(egui::Button::new("Side by side ⇄ stacked")).on_hover_text("Turn the split this pane is in around").clicked() {
                op = Some(PaneOp::Flip);
            }
            let mut others = Vec::new();
            if let Some(t) = self.tab_of(id).and_then(|ti| self.tabs.get(ti)) {
                t.root.leaves(&mut others);
            }
            others.retain(|o| *o != id && self.panes.contains_key(o));
            if !others.is_empty() {
                ui.menu_button("Swap with", |ui| {
                    for (n, o) in others.iter().enumerate() {
                        let label = self.panes.get(o).map(|p| p.label.clone()).unwrap_or_default();
                        if ui.button(format!("{} · {label}", n + 1)).clicked() {
                            op = Some(PaneOp::Swap(*o));
                        }
                    }
                });
            }
            ui.label(RichText::new("Or drag the tag (or Ctrl+Alt+drag the pane)").weak().size(11.0));
            ui.separator();
            if ui.add(egui::Button::new("Close pane").shortcut_text(key(KeyAction::Close))).on_hover_text("Ends this pane's session; the rest of the tab stays").clicked() {
                op = Some(PaneOp::Close);
            }
        });
        if let Some(c) = choice {
            self.pane_move = Some((id, c));
        }
        if let Some(o) = op {
            self.pane_op = Some((id, o));
        }
    }

    /// "⧉ N" next to the new-tab button while some tabs have their own window: bring one forward or back.
    fn windows_button(&mut self, ui: &mut Ui) {
        let n = self.tabs.iter().filter(|t| t.win != 0).count();
        if n == 0 {
            return;
        }
        let (mut show, mut back) = (None, None);
        ui.menu_button(format!("{} {n}", icon::WINDOW), |ui| {
            for (i, t) in self.tabs.iter().enumerate().filter(|(_, t)| t.win != 0) {
                ui.horizontal(|ui| {
                    if ui.button(self.tab_label(t)).on_hover_text("Bring its window forward").clicked() {
                        show = Some(i);
                    }
                    if ui.small_button("⇱").on_hover_text("Back to the main window").clicked() {
                        back = Some(t.win);
                    }
                });
            }
        })
        .response
        .on_hover_text("Tabs in their own windows");
        if let Some(i) = show {
            self.show_tab(i);
        }
        if let Some(w) = back {
            self.win_to_main(w);
        }
    }

    /// Tabs moved into their own windows. Immediate viewports: drawn inside the main window's frame with the
    /// same App state (panes, sessions, input handling), so they cost nothing extra while idle and need no
    /// shared copies of the terminals; the price is that both windows repaint together.
    fn term_windows(&mut self, ctx: &egui::Context, agent_states: &HashMap<PaneId, AgentState>, t: f64, open_links: &mut Vec<(PaneId, String)>) {
        let wins: Vec<u64> = self.tabs.iter().map(|t| t.win).filter(|w| *w != 0).collect();
        if wins.is_empty() && self.win_spawn.is_empty() {
            return;
        }
        self.win_spawn.retain(|w, _| wins.contains(w));
        for w in wins {
            let Some(ti) = self.win_tab(w) else { continue };
            if !self.win_spawn.contains_key(&w) {
                // Where it was last time, unless that spot is off every monitor now.
                let r = self.tabs[ti].win_rect.filter(|r| platform::on_screen([r[0], r[1]]));
                self.win_spawn.insert(w, r);
            }
            let spawn = self.win_spawn[&w];
            let size = spawn.map_or([900.0, 600.0], |r| [r[2].max(300.0), r[3].max(200.0)]);
            let title = format!("{} · scuttle", self.tab_label(&self.tabs[ti]));
            let mut vb = egui::ViewportBuilder::default().with_title(title).with_icon(self.icon.clone()).with_inner_size(size).with_min_inner_size([300.0, 200.0]);
            if self.dev {
                vb = vb.with_active(false).with_position([-3000.0, 140.0]).with_taskbar(false);
            } else if let Some(r) = spawn {
                vb = vb.with_position([r[0], r[1]]);
            }
            let out = ctx.show_viewport_immediate(term_viewport(w), vb, |ui, _| self.term_window_ui(ui, w, agent_states, t, open_links));
            for (id, a) in out {
                self.doc_action(id, a);
            }
        }
    }

    fn term_window_ui(&mut self, ui: &mut Ui, w: u64, agent_states: &HashMap<PaneId, AgentState>, t: f64, open_links: &mut Vec<(PaneId, String)>) -> Vec<(PaneId, DocAction)> {
        let ctx = ui.ctx().clone();
        if self.dev {
            *self.dev_frames.entry(w).or_default() += 1;
            if self.dev_win == w {
                if let Some(batch) = self.dev_win_input.pop_front() {
                    ctx.input_mut(|i| i.events.extend(batch));
                    ctx.request_repaint();
                }
            }
        }
        self.track_pointer(ui);
        // Closing the window never ends its sessions: the tab goes back to the main window.
        if ui.input(|i| i.viewport().close_requested()) {
            self.win_back.push(w);
        }
        let (outer, inner, minimized) = ui.input(|i| {
            let v = i.viewport();
            (v.outer_rect, v.inner_rect, v.minimized.unwrap_or(false))
        });
        if let (Some(ti), Some(o), Some(i), false) = (self.win_tab(w), outer, inner, minimized) {
            let r = [o.min.x.round(), o.min.y.round(), i.width().round(), i.height().round()];
            if self.tabs[ti].win_rect != Some(r) {
                self.tabs[ti].win_rect = Some(r);
            }
        }
        // Shortcuts pressed in this window act on its tab.
        self.key_win = w;
        self.shortcuts(&ctx);
        self.key_win = 0;
        let Some(ti) = self.win_tab(w) else { return Vec::new() };
        let label = self.tab_label(&self.tabs[ti]);
        let mut back = false;
        let top = egui::Panel::top(("wintop", w)).show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("⇱ Back to main window").on_hover_text("Put this tab back in the main window (closing this window does too)").clicked() {
                        back = true;
                    }
                });
            });
            ui.add_space(2.0);
        });
        if back {
            self.win_back.push(w);
        }
        // A pane dragged from elsewhere onto this window's title bar joins its tab.
        if self.pane_drag.is_some_and(|s| self.tab_of(s) != Some(ti)) {
            let bar = top.response.rect;
            if self.drag_cursor(ui).is_some_and(|p| bar.contains(p)) {
                let accent = Color32::from_rgb(110, 130, 200);
                ui.painter().rect_filled(bar.shrink(2.0), 6.0, accent.gamma_multiply(0.35));
                ui.painter().rect_stroke(bar.shrink(2.0), 6.0, egui::Stroke::new(2.0, accent), egui::StrokeKind::Inside);
                self.drop_to = Some(DropTo::Tab(ti));
            }
        }
        let out = egui::CentralPanel::default().frame(egui::Frame::new().fill(view::BG)).show(ui, |ui| self.tab_ui(ui, ti, agent_states, t, open_links)).inner;
        // A docs chip clicked in this window: its picker opens here.
        if let Some((pane, chip, on_card)) = self.chip_click.take() {
            self.toggle_picker(pane, chip, on_card);
        }
        if self.doc_picker.is_some() && self.picker_win() == w {
            self.doc_picker_ui(&ctx);
        }
        ctrl_wheel_zoom(&ctx);
        out
    }
}

/// Ctrl+Alt held: every pane gets an outline and a "drag to move" label (drawn only while the keys are down).
fn move_hints(ui: &Ui, rects: &[(PaneId, Rect)]) {
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("pane-move-hint")));
    let accent = Color32::from_rgb(110, 130, 200);
    for (_, r) in rects {
        let r = r.shrink(2.0);
        painter.rect_filled(r, 6.0, accent.gamma_multiply(0.10));
        painter.rect_stroke(r, 6.0, egui::Stroke::new(2.0, accent), egui::StrokeKind::Inside);
        let font = egui::FontId::proportional(14.0);
        let galley = painter.layout_no_wrap(format!("{}  drag to move", icon::MOVE), font, Color32::WHITE);
        let pill = Rect::from_center_size(r.center(), galley.size() + vec2(24.0, 12.0));
        painter.rect_filled(pill, 12.0, Color32::from_rgba_unmultiplied(30, 34, 48, 230));
        painter.rect_stroke(pill, 12.0, egui::Stroke::new(1.0, accent), egui::StrokeKind::Inside);
        painter.galley(pill.center() - galley.size() / 2.0, galley, Color32::WHITE);
    }
}

/// Ctrl + wheel anywhere but over the notes (they take theirs first): zoom a step per notch, like Ctrl + / Ctrl -.
fn ctrl_wheel_zoom(ctx: &egui::Context) {
    let n = view::take_ctrl_wheel(ctx);
    for _ in 0..n.abs() {
        if n > 0 { egui::gui_zoom::zoom_in(ctx) } else { egui::gui_zoom::zoom_out(ctx) }
    }
}

/// A tooltip line naming an action and its current key ("New tab (Ctrl+T)"); built only while hovered.
fn key_hint(ui: &mut Ui, keys: &Keys, what: &str, a: KeyAction) {
    ui.label(match keys.label(a) {
        Some(k) => format!("{what} ({k})"),
        None => what.to_string(),
    });
}

/// The strip segments of a tab, in layout order. `seg` returns None for panes left out of the strip
/// (subagent feeds: their state is already part of the parent pane's). Reuses `out` so no frame allocates.
fn tab_segments(leaves: &[PaneId], seg: impl Fn(PaneId) -> Option<Seg>, out: &mut Vec<(PaneId, Seg)>) {
    out.clear();
    out.extend(leaves.iter().filter_map(|&id| seg(id).map(|s| (id, s))));
}

/// A tab holding one plain shell (or one document) gets no strip: there is nothing to tell.
fn strip_visible(segs: &[(PaneId, Seg)]) -> bool {
    segs.len() > 1 || matches!(segs.first(), Some((_, Seg::Claude(_))))
}

fn needs_you(segs: &[(PaneId, Seg)]) -> bool {
    segs.iter().any(|(_, s)| *s == Seg::Claude(AgentState::Waiting))
}

/// A short name for a shell pane: its console title, or just the program when the title is the exe's path.
fn shell_name(title: &str, label: &str) -> String {
    let t = title.trim();
    if t.is_empty() {
        return label.to_string();
    }
    if t.contains(":\\") && !t.contains(' ') || t.to_ascii_lowercase().ends_with(".exe") {
        let file = t.rsplit(['\\', '/']).next().unwrap_or(t);
        return file.strip_suffix(".exe").or_else(|| file.strip_suffix(".EXE")).unwrap_or(file).to_string();
    }
    trunc(t, 32)
}

fn seg_color(s: Seg) -> Color32 {
    match s {
        Seg::Shell => Color32::from_gray(105),
        Seg::Doc => Color32::from_rgb(70, 76, 92),
        Seg::Claude(st) => state_color(st),
    }
}

const SEG_GAP: f32 = 2.0;
const SEG_MIN: f32 = 6.0;

/// Whole-pixel [left, right) of segment `k` of `n` in a strip spanning `left..left + width`.
fn seg_span(left: f32, width: f32, n: usize, k: usize) -> (f32, f32) {
    let w = (width - SEG_GAP * (n as f32 - 1.0)) / n as f32;
    let x = left + k as f32 * (w + SEG_GAP);
    (x.round(), (x + w).round())
}

/// One coloured segment per pane; in a zoomed tab the panes that are hidden are dimmed.
fn paint_strip(p: &egui::Painter, bar: Rect, segs: &[(PaneId, Seg)], zoom: Option<PaneId>) {
    for (k, (id, s)) in segs.iter().enumerate() {
        let (x0, x1) = seg_span(bar.left(), bar.width(), segs.len(), k);
        let mut c = seg_color(*s);
        if zoom.is_some_and(|z| z != *id) {
            c = c.gamma_multiply(0.35);
        }
        p.rect_filled(Rect::from_x_y_ranges(x0..=x1, bar.y_range()), 1.0, c);
    }
}

/// The "📄 N" chip that opens a chat's document picker; highlighted while some of them were never opened.
fn doc_chip(ui: &Ui, at: egui::Pos2, align: egui::Align2, n: usize, unseen: usize, long: bool, pane: PaneId) -> egui::Response {
    let accent = Color32::from_rgb(120, 165, 245);
    let text = match (long, unseen) {
        (false, 0) => format!("📄 {n}"),
        (false, u) => format!("📄 {n} · {u} new"),
        (true, 0) => format!("📄 {n} doc{}", if n == 1 { "" } else { "s" }),
        (true, u) => format!("📄 {n} doc{} · {u} new", if n == 1 { "" } else { "s" }),
    };
    let fg = if unseen > 0 { Color32::WHITE } else { Color32::from_gray(200) };
    let g = ui.painter().layout_no_wrap(text, FontId::proportional(11.0), fg);
    let rect = align.anchor_size(at, g.size() + vec2(12.0, 4.0));
    let resp = ui.interact(rect, egui::Id::new(("docchip", pane, long)), Sense::click());
    let fill = match (unseen > 0, resp.hovered()) {
        (true, false) => accent.gamma_multiply(0.75),
        (true, true) => accent,
        (false, false) => Color32::from_rgba_unmultiplied(50, 52, 60, 200),
        (false, true) => Color32::from_rgba_unmultiplied(75, 80, 95, 230),
    };
    ui.painter().rect_filled(rect, 6.0, fill);
    ui.painter().galley(rect.min + vec2(6.0, 2.0), g, fg);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_ui(|ui| {
        ui.label(format!("{n} document{} Claude wrote or edited in this chat{}. Click to pick one to open.", if n == 1 { "" } else { "s" }, if unseen > 0 { format!(" ({unseen} not opened yet)") } else { String::new() }));
    })
}

/// Picker rows for a chat's documents. One `metadata` call per file: whether it still exists and how old it is.
fn picker_rows(sess: &Session) -> Vec<PickRow> {
    sess.docs
        .iter()
        .map(|d| {
            let meta = std::fs::metadata(&d.path).ok().filter(|m| m.is_file());
            let mut info = short_folder(&d.path, &sess.cwd);
            match &meta {
                Some(m) => {
                    if let Some(age) = m.modified().ok().and_then(|t| t.elapsed().ok()) {
                        info.push_str(&format!("  ·  {}", fmt_ago(age)));
                    }
                }
                None => info.push_str("  ·  no longer there"),
            }
            if let Some(b) = &d.by {
                info.push_str(&format!("  ·  by {b}"));
            }
            PickRow {
                name: d.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| d.path.display().to_string()),
                full: d.path.display().to_string(),
                path: d.path.clone(),
                info,
                unseen: d.unseen,
                exists: meta.is_some(),
            }
        })
        .collect()
}

fn fmt_ago(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", s / 60),
        3600..=86_399 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86_400),
    }
}

/// The folder of `path`, short: relative to the chat's project folder when inside it ("proj\docs"),
/// else its last two parts ("…\Desktop\notes").
fn short_folder(path: &std::path::Path, cwd: &str) -> String {
    const SEP: char = std::path::MAIN_SEPARATOR;
    let Some(dir) = path.parent() else { return String::new() };
    // Windows takes either separator and ignores case.
    let native = |s: &str| if cfg!(windows) { s.replace('/', "\\") } else { s.to_string() };
    let same = |a: &str, b: &str| if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b };
    let d = native(&dir.to_string_lossy());
    let c = native(cwd);
    let c = c.trim_end_matches(SEP);
    let base = |p: &str| p.rsplit(SEP).next().unwrap_or("").to_string();
    if !c.is_empty() {
        if let Some(head) = d.get(..c.len()).filter(|h| same(h, c)) {
            let rest = &d[head.len()..];
            if rest.is_empty() {
                return base(c);
            }
            if let Some(rest) = rest.strip_prefix(SEP) {
                return format!("{}{SEP}{rest}", base(c));
            }
        }
    }
    let parts: Vec<&str> = d.split(SEP).filter(|p| !p.is_empty()).collect();
    if parts.len() <= 2 { d.clone() } else { format!("…{SEP}{}", parts[parts.len() - 2..].join(std::path::MAIN_SEPARATOR_STR)) }
}

fn shared(d: Doc) -> Arc<Mutex<Doc>> {
    Arc::new(Mutex::new(d))
}

fn doc_viewport(id: PaneId) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("doc", id))
}

/// The native window of tab window `win`.
fn term_viewport(win: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("tabwin", win))
}

/// Indices of the tabs in the main window (`wins[i]` is tab i's window, 0 = main), in tab-bar order.
fn main_tabs(wins: &[u64]) -> Vec<usize> {
    wins.iter().enumerate().filter(|(_, w)| **w == 0).map(|(i, _)| i).collect()
}

/// The main-window tab to show when `active` may point at a tab in its own window (or past the end): `active`
/// itself if it can stay, else the nearest main tab before it, else after it. None: no tab is in the main window.
fn nearest_main(wins: &[u64], active: usize) -> Option<usize> {
    let a = active.min(wins.len().checked_sub(1)?);
    (0..=a).rev().chain(a + 1..wins.len()).find(|&i| wins[i] == 0)
}

/// A saved tab's window: (window id, its [x, y, w, h]). Layouts from before tab windows have neither: (0, None).
fn saved_window(t: &Value) -> (u64, Option<[f32; 4]>) {
    let win = t["win"].as_u64().unwrap_or(0);
    let r = &t["win_rect"];
    let rect = (0..4).map(|i| r[i].as_f64().map(|v| v as f32)).collect::<Option<Vec<f32>>>().map(|v| [v[0], v[1], v[2], v[3]]);
    (win, rect.filter(|_| win != 0))
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    platform::load_fonts(&mut fonts);
    ctx.set_fonts(fonts);
}

/// The tab-name editor in the tab bar (while it has focus, keys go to it, not to the terminal).
fn rename_id() -> egui::Id {
    egui::Id::new("tab-rename")
}

/// The last layout, rewritten whenever it changes (a few hundred bytes; nothing is written while idle).
fn layout_path() -> std::path::PathBuf {
    crate::proto::base_dir().join("layout.json")
}

/// The shell command (and whether it is Claude) that brings back a pane saved by `pane_meta`.
fn respawn_cmd(meta: &Value) -> (Option<String>, bool) {
    let dir = meta["claude_cwd"].as_str().or(meta["cwd"].as_str()).map(platform::shell::cd);
    match meta["claude_session"].as_str() {
        Some(sid) => (Some(format!("{}claude --resume {sid}", dir.map(|d| d + "; ").unwrap_or_default())), true),
        None => (dir, false),
    }
}

fn read_layout() -> Option<Value> {
    std::fs::read_to_string(layout_path()).ok().and_then(|t| serde_json::from_str(&t).ok())
}

fn forget_layout() {
    let _ = std::fs::remove_file(layout_path());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_stays_on_a_main_window_tab() {
        // Tabs 1 and 2 are in their own windows.
        let wins = [0, 3, 4, 0];
        assert_eq!(main_tabs(&wins), vec![0, 3]);
        assert_eq!(nearest_main(&wins, 0), Some(0));
        assert_eq!(nearest_main(&wins, 3), Some(3));
        assert_eq!(nearest_main(&wins, 2), Some(0), "the nearest one before it");
        assert_eq!(nearest_main(&[5, 0, 0], 0), Some(1), "else after it");
        assert_eq!(nearest_main(&wins, 9), Some(3), "past the end");
        assert_eq!(nearest_main(&[1, 2], 0), None, "every tab has its own window");
        assert_eq!(nearest_main(&[], 0), None);
    }

    #[test]
    fn saved_tab_windows_load_and_old_layouts_still_do() {
        let old: Value = serde_json::json!({ "name": "shell", "root": { "Leaf": 3 }, "focused": 3 });
        assert_eq!(saved_window(&old), (0, None));
        let new: Value = serde_json::json!({ "root": { "Leaf": 3 }, "win": 2, "win_rect": [10.0, 20.0, 900.0, 600.0] });
        assert_eq!(saved_window(&new), (2, Some([10.0, 20.0, 900.0, 600.0])));
        // A window that never reported its place yet; a broken rect is dropped, the window kept.
        assert_eq!(saved_window(&serde_json::json!({ "win": 4, "win_rect": null })), (4, None));
        assert_eq!(saved_window(&serde_json::json!({ "win": 4, "win_rect": [1, 2] })), (4, None));
        // A tab of the main window ignores a stray rect.
        assert_eq!(saved_window(&serde_json::json!({ "win_rect": [1, 2, 3, 4] })), (0, None));
    }

    #[test]
    fn panes_come_back_where_they_were() {
        let m = serde_json::json!({ "cwd": "C:\\it's", "claude_session": null, "claude_cwd": null });
        assert_eq!(respawn_cmd(&m), (Some(platform::shell::cd("C:\\it's")), false));
        let m = serde_json::json!({ "cwd": "C:\\a", "claude_session": "abc", "claude_cwd": "C:\\b" });
        assert_eq!(respawn_cmd(&m), (Some(format!("{}; claude --resume abc", platform::shell::cd("C:\\b"))), true));
        assert_eq!(respawn_cmd(&Value::Null), (None, false));
    }

    #[test]
    #[cfg(unix)]
    fn folders_are_shown_short() {
        let p = std::path::Path::new;
        assert_eq!(short_folder(p("/work/proj/docs/plan.md"), "/work/proj"), "proj/docs");
        assert_eq!(short_folder(p("/work/proj/plan.md"), "/work/proj/"), "proj");
        assert_eq!(short_folder(p("/work/projector/x.md"), "/work/proj"), "/work/projector");
        assert_eq!(short_folder(p("/home/me/Desktop/notes/a.md"), ""), "…/Desktop/notes");
        assert_eq!(short_folder(p("/WORK/proj/plan.md"), "/work/proj"), "/WORK/proj");
        assert_eq!(short_folder(p("/a/b.md"), ""), "/a");
    }

    #[test]
    #[cfg(windows)]
    fn folders_are_shown_short() {
        let p = std::path::Path::new;
        assert_eq!(short_folder(p("C:\\work\\proj\\docs\\plan.md"), "C:\\work\\proj"), "proj\\docs");
        assert_eq!(short_folder(p("C:\\work\\proj\\plan.md"), "c:\\WORK\\proj\\"), "proj");
        assert_eq!(short_folder(p("C:\\work\\projector\\x.md"), "C:\\work\\proj"), "…\\work\\projector");
        assert_eq!(short_folder(p("C:\\Users\\me\\Desktop\\notes\\a.md"), ""), "…\\Desktop\\notes");
        assert_eq!(short_folder(p("C:\\a\\b.md"), ""), "C:\\a");
    }

    #[test]
    fn strip_has_one_segment_per_pane_in_layout_order() {
        // [1 | [2 over 3]] with a feed (100) in a side stack and a document (200) under pane 1.
        let mut root = Node::Leaf(1);
        root.split(1, 2, Dir::Horizontal, 0.5);
        root.split(2, 3, Dir::Vertical, 0.5);
        root.split_stack(3, 100, 0.7);
        root.split_row(1, 200, 0.7);
        let mut leaves = Vec::new();
        root.leaves(&mut leaves);
        let kind = |id: PaneId| match id {
            1 => Some(Seg::Claude(AgentState::Working)),
            2 => Some(Seg::Claude(AgentState::Waiting)),
            3 => Some(Seg::Shell),
            100 => None,
            _ => Some(Seg::Doc),
        };
        let mut segs = vec![(9, Seg::Shell)]; // leftovers from the previous tab are cleared
        tab_segments(&leaves, kind, &mut segs);
        assert_eq!(
            segs,
            [(1, Seg::Claude(AgentState::Working)), (200, Seg::Doc), (2, Seg::Claude(AgentState::Waiting)), (3, Seg::Shell)]
        );
        assert!(strip_visible(&segs));
        assert!(needs_you(&segs));
        assert_eq!(seg_color(segs[0].1), state_color(AgentState::Working));
        assert_eq!(seg_color(segs[2].1), state_color(AgentState::Waiting));
        assert_ne!(seg_color(Seg::Shell), seg_color(Seg::Doc));
    }

    #[test]
    fn lone_shell_gets_no_strip() {
        assert!(!strip_visible(&[(1, Seg::Shell)]));
        assert!(!strip_visible(&[(1, Seg::Doc)]));
        assert!(!strip_visible(&[]));
        assert!(strip_visible(&[(1, Seg::Claude(AgentState::Idle))]));
        assert!(strip_visible(&[(1, Seg::Shell), (2, Seg::Shell)]));
        assert!(!needs_you(&[(1, Seg::Claude(AgentState::Working)), (2, Seg::Shell)]));
    }

    #[test]
    fn shell_names_drop_the_exe_path() {
        assert_eq!(shell_name("C:\\Program Files\\WindowsApps\\Microsoft.PowerShell_7.5\\pwsh.exe", "shell"), "pwsh");
        assert_eq!(shell_name("C:\\WINDOWS\\system32\\cmd.exe", "shell"), "cmd");
        assert_eq!(shell_name("C:\\work\\proj", "shell"), "proj");
        assert_eq!(shell_name("vim notes.txt", "shell"), "vim notes.txt");
        assert_eq!(shell_name("  ", "shell"), "shell");
    }

    #[test]
    fn strip_segments_tile_the_bar_with_gaps() {
        for n in 1..=6 {
            let (left, width) = (10.3, 57.0);
            let spans: Vec<_> = (0..n).map(|k| seg_span(left, width, n, k)).collect();
            assert_eq!(spans[0].0, left.round());
            assert_eq!(spans[n - 1].1, (left + width).round());
            for w in spans.windows(2) {
                assert!(w[0].1 < w[1].0, "segments overlap: {spans:?}");
            }
            assert!(spans.iter().all(|(a, b)| b > a));
        }
    }

    #[test]
    fn ages_are_rounded_for_humans() {
        assert_eq!(fmt_ago(Duration::from_secs(5)), "just now");
        assert_eq!(fmt_ago(Duration::from_secs(185)), "3m ago");
        assert_eq!(fmt_ago(Duration::from_secs(7300)), "2h ago");
        assert_eq!(fmt_ago(Duration::from_secs(200_000)), "2d ago");
    }
}

