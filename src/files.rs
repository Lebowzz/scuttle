//! Folder view in the agents panel: the focused project's tree, read lazily.
//!
//! A folder is read only when it is expanded (one `read_dir`, which on Windows also yields each entry's type and
//! attributes without extra calls). While the section is open, expanded folders are re-read only when their
//! modification time changes, checked every couple of seconds (one stat per expanded folder). Collapsed, hidden or
//! with the panel closed it does no IO at all. Rows are virtualised: only the visible ones are drawn.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use egui::{Color32, RichText, Sense, Ui};

/// Height of the header row: all the space the section takes while collapsed.
pub const HEADER_H: f32 = 24.0;
const MIN_OPEN_H: f32 = 80.0;
const CHECK_EVERY: Duration = Duration::from_secs(2);
/// Entries listed per folder at most (the rest are counted).
const MAX_ENTRIES: usize = 5000;
const ROW_H: f32 = 19.0;
const INDENT: f32 = 12.0;

/// Folders that are rarely interesting: shown dimmed (they still open).
const DIM_DIRS: &[&str] = &[
    ".git", ".hg", ".svn", "target", "node_modules", "__pycache__", ".venv", "venv", ".vs", ".idea", ".vscode", ".next", ".nuxt", "dist", "build", "obj", "out", ".cache", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".gradle", ".terraform", "coverage", ".tox", "bower_components",
];

struct Entry {
    name: Box<str>,
    dir: bool,
    dim: bool,
}

struct Listing {
    path: PathBuf,
    entries: Vec<Entry>,
    /// Entries not listed (past `MAX_ENTRIES`).
    more: usize,
    mtime: Option<SystemTime>,
    error: Option<String>,
}

#[derive(Clone, Copy)]
struct Row {
    /// Index into `listings`.
    dir: u32,
    /// Index into that listing's entries; `u32::MAX` for its "… more" / error line.
    entry: u32,
    depth: u16,
}

/// What the user asked for in the folder view.
pub enum FilesAction {
    None,
    Open(PathBuf),
    Cd(PathBuf),
    Explorer(PathBuf),
    CopyPath(String),
    /// Show the tree from this folder (up a level, or "show from here").
    SetRoot(PathBuf),
    /// Keep the tree where it is: for the active tab, everywhere, or not at all.
    Lock(LockScope),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LockScope {
    Off,
    Tab,
    All,
}

pub struct Files {
    /// The root as last given (compared every frame), and as a Windows path.
    given: String,
    root: PathBuf,
    name: String,
    /// Expanded folders with their contents; `[0]` is the root once read.
    listings: Vec<Listing>,
    rows: Vec<Row>,
    rows_dirty: bool,
    last_check: Instant,
    pub open: bool,
    height: f32,
    grip: Grip,
    /// The height changed without a drag of our own edge (the notes took room): still to be saved.
    unsaved: bool,
    /// Where the section was drawn last (test automation).
    pub rect: egui::Rect,
    /// The file last opened from here, highlighted.
    selected: Option<PathBuf>,
    /// The folder kept for every tab and split ("lock everywhere"), saved with the section's settings.
    pub global: Option<String>,
    /// How the shown tree is locked, for the header (the app decides it every frame).
    pub lock_shown: LockScope,
    /// Test automation: the visible rows' names and screen rects, last frame.
    pub dev_rows: Option<Vec<(String, egui::Rect)>>,
}

fn prefs_path() -> PathBuf {
    crate::proto::base_dir().join("files.json")
}

/// Natural, case-insensitive order: "file2" before "file10", "a" before "B".
pub fn cmp_names(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let num = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        s.push(c);
                        it.next();
                    }
                    s
                };
                let (p, q) = (num(&mut x), num(&mut y));
                let (pt, qt) = (p.trim_start_matches('0'), q.trim_start_matches('0'));
                let o = pt.len().cmp(&qt.len()).then_with(|| pt.cmp(qt));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// Folders first, then by name.
fn sort_entries(v: &mut [Entry]) {
    v.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| cmp_names(&a.name, &b.name)));
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn read_listing(path: &Path) -> Listing {
    let mtime = mtime(path);
    let mut l = Listing { path: path.to_path_buf(), entries: Vec::new(), more: 0, mtime, error: None };
    match std::fs::read_dir(path) {
        Ok(rd) => {
            for e in rd.flatten() {
                if l.entries.len() >= MAX_ENTRIES {
                    l.more += 1;
                    continue;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                // On Windows the entry's metadata comes with the directory read: no extra IO.
                let (mut dir, mut hidden) = (false, false);
                if let Ok(m) = e.metadata() {
                    dir = m.is_dir();
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::MetadataExt;
                        hidden = m.file_attributes() & 0x2 != 0; // FILE_ATTRIBUTE_HIDDEN
                    }
                    if m.file_type().is_symlink() {
                        dir = e.path().is_dir();
                    }
                }
                let dim = hidden || (dir && DIM_DIRS.contains(&name.as_str()));
                l.entries.push(Entry { name: name.into_boxed_str(), dir, dim });
            }
            sort_entries(&mut l.entries);
        }
        Err(e) => l.error = Some(e.to_string()),
    }
    l
}

/// The drag of a bottom section's top edge.
#[derive(Default)]
pub struct Grip {
    /// Where on the handle the drag began.
    grab: f32,
    /// The pointer moved since then: a mere click must not replace the preferred height with a squeezed one.
    moved: bool,
}

impl Grip {
    /// Whether the edge `id` is being dragged (true on the release frame too). Call before the section is laid out;
    /// calling it again in the same frame changes nothing.
    pub fn dragging(&mut self, ui: &Ui, id: egui::Id) -> bool {
        let Some(r) = ui.ctx().read_response(id).filter(|r| r.dragged() || r.drag_stopped()) else {
            self.moved = false;
            return false;
        };
        if r.drag_started() {
            self.grab = ui.input(|i| i.pointer.press_origin()).map_or(0.0, |p| p.y - r.rect.center().y);
        }
        self.moved |= ui.input(|i| i.pointer.delta().y != 0.0);
        self.moved
    }

    /// The section's height while dragged (None: it isn't). Measured from the pointer to the section's fixed bottom
    /// edge, not by adding up movements: past a limit the edge waits for the pointer to come back.
    pub fn height(&mut self, ui: &Ui, id: egui::Id, min: f32, max: f32) -> Option<f32> {
        if !self.dragging(ui, id) {
            return None;
        }
        let y = ui.ctx().read_response(id)?.interact_pointer_pos()?.y;
        Some(height_at(ui.available_rect_before_wrap().bottom(), y, self.grab, min, max))
    }
}

fn height_at(bottom: f32, pointer: f32, grab: f32, min: f32, max: f32) -> f32 {
    (bottom - (pointer - grab)).clamp(min, max)
}

impl Files {
    pub fn new() -> Self {
        let prefs = std::fs::read_to_string(prefs_path()).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).unwrap_or_default();
        Self {
            given: String::new(),
            root: PathBuf::new(),
            name: String::new(),
            listings: Vec::new(),
            rows: Vec::new(),
            rows_dirty: false,
            last_check: Instant::now(),
            open: prefs["open"].as_bool().unwrap_or(true),
            height: prefs["height"].as_f64().map_or(200.0, |h| h as f32).clamp(MIN_OPEN_H, 900.0),
            grip: Grip::default(),
            unsaved: false,
            rect: egui::Rect::NOTHING,
            selected: None,
            global: prefs["lock"].as_str().map(String::from),
            lock_shown: LockScope::Off,
            dev_rows: None,
        }
    }

    pub fn save_prefs(&self) {
        let _ = std::fs::create_dir_all(crate::proto::base_dir());
        let _ = std::fs::write(prefs_path(), serde_json::json!({ "open": self.open, "height": self.height, "lock": self.global }).to_string());
    }

    /// The height the section would like, and the least it can do with.
    pub fn wanted(&self) -> (f32, f32) {
        if self.open { (self.height, MIN_OPEN_H) } else { (HEADER_H, HEADER_H) }
    }

    /// The notes below were dragged over our room: settle for `h`.
    pub fn make_room(&mut self, h: f32) {
        let h = h.max(MIN_OPEN_H);
        if self.open && self.height > h {
            self.height = h;
            self.unsaved = true;
        }
    }

    pub fn save_if_changed(&mut self) {
        if std::mem::take(&mut self.unsaved) {
            self.save_prefs();
        }
    }

    /// The folder the tree shows now.
    pub fn root(&self) -> &str {
        &self.given
    }

    /// Show the tree of `root` (a directory). Cheap when unchanged; nothing is read until the tree is drawn.
    pub fn set_root(&mut self, root: &str) {
        if root.is_empty() || self.given == root {
            return;
        }
        self.given = root.to_string();
        // git reports the root with forward slashes.
        self.root = PathBuf::from(root.replace('/', "\\"));
        self.name = root.replace('\\', "/").trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
        self.release();
    }

    /// Forget every listing (the section was hidden): memory back, re-read when shown again.
    pub fn release(&mut self) {
        if !self.listings.is_empty() || !self.rows.is_empty() {
            self.listings = Vec::new();
            self.rows = Vec::new();
        }
    }

    fn index_of(&self, p: &Path) -> Option<usize> {
        self.listings.iter().position(|l| l.path == p)
    }

    fn toggle(&mut self, p: PathBuf) {
        if self.index_of(&p).is_some() {
            // Collapse: drop it and everything expanded inside it.
            self.listings.retain(|l| !l.path.starts_with(&p));
        } else {
            self.listings.push(read_listing(&p));
        }
        self.rows_dirty = true;
    }

    fn collapse_all(&mut self) {
        self.listings.truncate(1);
        self.rows_dirty = true;
    }

    /// Re-read the expanded folders whose modification time changed; drop the ones that are gone.
    fn check(&mut self) {
        self.last_check = Instant::now();
        let root = self.root.clone();
        let mut changed = false;
        self.listings.retain_mut(|l| {
            let m = mtime(&l.path);
            if m.is_none() && l.path != root {
                changed = true;
                return false;
            }
            if m != l.mtime {
                *l = read_listing(&l.path);
                changed = true;
            }
            true
        });
        self.rows_dirty |= changed;
    }

    fn rebuild(&mut self) {
        self.rows_dirty = false;
        self.rows.clear();
        if !self.listings.is_empty() {
            let mut rows = std::mem::take(&mut self.rows);
            self.push_rows(0, 0, &mut rows);
            self.rows = rows;
        }
    }

    fn push_rows(&self, li: usize, depth: u16, rows: &mut Vec<Row>) {
        let l = &self.listings[li];
        for (ei, e) in l.entries.iter().enumerate() {
            rows.push(Row { dir: li as u32, entry: ei as u32, depth });
            if e.dir {
                if let Some(ci) = self.index_of(&l.path.join(&*e.name)) {
                    self.push_rows(ci, depth + 1, rows);
                }
            }
        }
        if l.more > 0 || l.error.is_some() || l.entries.is_empty() {
            rows.push(Row { dir: li as u32, entry: u32::MAX, depth });
        }
    }

    /// The section along the bottom of `ui` (above the notes), at most `max_h` tall (`fill`: exactly that).
    /// `cd`: whether "cd here" can go to the focused pane (Err: why not).
    pub fn show(&mut self, ui: &mut Ui, max_h: f32, fill: bool, cd: Result<(), &str>) -> FilesAction {
        let frame = egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 3, bottom: 2 });
        let mut action = FilesAction::None;
        // In a window too low for a tree, the header alone.
        if !self.open || ui.available_height() < MIN_OPEN_H {
            self.rect = egui::Panel::bottom("files-closed").resizable(false).exact_size(HEADER_H).frame(frame).show(ui, |ui| self.header(ui, &mut action, cd)).response.rect;
            if let Some(d) = self.dev_rows.as_mut() {
                d.clear();
            }
            return action;
        }
        let max_h = max_h.max(MIN_OPEN_H);
        let grip_id = egui::Id::new("files-resize");
        if !fill {
            if let Some(h) = self.grip.height(ui, grip_id, MIN_OPEN_H, max_h) {
                self.height = h;
            }
        }
        let h = if fill { max_h } else { self.height.clamp(MIN_OPEN_H, max_h) };
        let r = egui::Panel::bottom("files-open").resizable(false).exact_size(h).frame(frame).show(ui, |ui| {
            self.header(ui, &mut action, cd);
            if self.open {
                self.body(ui, &mut action, cd);
            }
        });
        self.rect = r.response.rect;
        if !fill {
            let top = r.response.rect.top();
            let grip = egui::Rect::from_x_y_ranges(r.response.rect.x_range(), top - 3.0..=top + 3.0);
            let g = ui.interact(grip, grip_id, Sense::drag());
            if g.hovered() || g.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                ui.painter().hline(grip.x_range(), top, egui::Stroke::new(2.0, Color32::from_rgb(110, 130, 200)));
            }
            if g.drag_stopped() {
                self.save_prefs();
            }
        }
        if let FilesAction::Open(p) = &action {
            self.selected = Some(p.clone());
        }
        action
    }

    fn header(&mut self, ui: &mut Ui, action: &mut FilesAction, cd: Result<(), &str>) {
        ui.horizontal(|ui| {
            let r = ui
                .add(egui::Label::new(RichText::new(if self.open { "⏷ Files" } else { "⏵ Files" }).strong().size(13.0).color(Color32::from_gray(200))).sense(Sense::click()))
                .on_hover_text(if self.open { "Collapse the folder view" } else { "Show the project's files" });
            if r.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if r.clicked() {
                self.open = !self.open;
                self.save_prefs();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.open && !self.root.as_os_str().is_empty() {
                    if ui.small_button("⊟").on_hover_text("Collapse all folders").clicked() {
                        self.collapse_all();
                    }
                    if ui.small_button("⟳").on_hover_text("Read the folders again").clicked() {
                        for l in &mut self.listings {
                            l.mtime = None;
                        }
                        self.check();
                    }
                }
                if !self.root.as_os_str().is_empty() {
                    let (icon, tip) = match self.lock_shown {
                        LockScope::Off => ("🔓", "Lock this folder view: keep it when you switch splits or tabs"),
                        LockScope::Tab => ("🔒", "Locked for this tab (its splits all show this folder). Click to change"),
                        LockScope::All => ("🔒", "Locked everywhere: every tab and split shows this folder. Click to change"),
                    };
                    let mut b = RichText::new(icon).size(12.0);
                    if self.lock_shown != LockScope::Off {
                        b = b.color(Color32::from_rgb(140, 160, 230));
                    }
                    ui.menu_button(b, |ui| {
                        if ui.radio(self.lock_shown == LockScope::Tab, "Lock for this tab").on_hover_text("This tab's splits all show this folder; other tabs follow their own").clicked() {
                            *action = FilesAction::Lock(LockScope::Tab);
                            ui.close();
                        }
                        if ui.radio(self.lock_shown == LockScope::All, "Lock everywhere").on_hover_text("Every tab and split shows this folder").clicked() {
                            *action = FilesAction::Lock(LockScope::All);
                            ui.close();
                        }
                        if ui.radio(self.lock_shown == LockScope::Off, "Follow the focused pane").on_hover_text("Show the project of whatever pane has focus").clicked() {
                            *action = FilesAction::Lock(LockScope::Off);
                            ui.close();
                        }
                    })
                    .response
                    .on_hover_text(tip);
                }
                if let Some(up) = self.root.parent().filter(|_| !self.root.as_os_str().is_empty()) {
                    if ui.small_button("⬆").on_hover_text(format!("Up one folder: {}", up.display())).clicked() {
                        *action = FilesAction::SetRoot(up.to_path_buf());
                    }
                }
                // Last: a long name takes all the room that is left.
                let n = ui.add(egui::Label::new(RichText::new(&self.name).weak().size(11.5)).truncate().sense(Sense::click()));
                let root = self.root.clone();
                let n = n.on_hover_text(root.display().to_string());
                folder_menu(&n, &root, action, cd);
            });
        });
    }

    fn body(&mut self, ui: &mut Ui, action: &mut FilesAction, cd: Result<(), &str>) {
        if self.root.as_os_str().is_empty() {
            ui.label(RichText::new("…").weak());
            return;
        }
        if self.listings.is_empty() {
            self.listings.push(read_listing(&self.root));
            self.last_check = Instant::now();
            self.rows_dirty = true;
        } else if self.last_check.elapsed() >= CHECK_EVERY {
            self.check();
        }
        if self.rows_dirty {
            self.rebuild();
        }
        let mut toggle = None;
        let mut dev = self.dev_rows.take();
        if let Some(d) = dev.as_mut() {
            d.clear();
        }
        let font = egui::FontId::proportional(12.5);
        let sel = self.selected.as_deref();
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().id_salt("files-scroll").min_scrolled_height(0.0).auto_shrink([false, false]).show_rows(ui, ROW_H, self.rows.len(), |ui, range| {
            for row in &self.rows[range] {
                let l = &self.listings[row.dir as usize];
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_H), Sense::click());
                let x = rect.left() + 4.0 + row.depth as f32 * INDENT;
                let y = rect.center().y;
                let p = ui.painter();
                if row.entry == u32::MAX {
                    let text = match (&l.error, l.more) {
                        (Some(e), _) => format!("can't read: {e}"),
                        (None, 0) => "(empty)".to_string(),
                        (None, n) => format!("… {n} more not listed"),
                    };
                    p.text(egui::pos2(x + 14.0, y), egui::Align2::LEFT_CENTER, text, font.clone(), Color32::from_gray(105));
                    continue;
                }
                let e = &l.entries[row.entry as usize];
                let path = || l.path.join(&*e.name);
                let selected = !e.dir && sel.is_some_and(|s| s.parent() == Some(&l.path) && s.file_name().is_some_and(|n| n.to_string_lossy() == *e.name));
                if selected {
                    p.rect_filled(rect, 3.0, Color32::from_rgb(40, 50, 78));
                } else if resp.hovered() {
                    p.rect_filled(rect, 3.0, Color32::from_gray(38));
                }
                let col = match (e.dim, e.dir) {
                    (true, _) => Color32::from_gray(110),
                    (false, true) => Color32::from_rgb(200, 210, 235),
                    (false, false) => Color32::from_gray(200),
                };
                if e.dir {
                    let open = self.listings.iter().any(|o| o.path.parent() == Some(&l.path) && o.path.file_name().is_some_and(|n| n.to_string_lossy() == *e.name));
                    p.text(egui::pos2(x, y), egui::Align2::LEFT_CENTER, if open { "⏷" } else { "⏵" }, egui::FontId::proportional(10.0), Color32::from_gray(140));
                }
                p.text(egui::pos2(x + 14.0, y), egui::Align2::LEFT_CENTER, &*e.name, font.clone(), col);
                if let Some(d) = dev.as_mut().filter(|_| ui.clip_rect().contains(rect.center())) {
                    d.push((e.name.to_string(), rect));
                }
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    if e.dir {
                        toggle = Some(path());
                    } else {
                        *action = FilesAction::Open(path());
                    }
                }
                if e.dir {
                    folder_menu(&resp, &path(), action, cd);
                } else {
                    resp.context_menu(|ui| {
                        if ui.button("Open").clicked() {
                            *action = FilesAction::Open(path());
                        }
                        if ui.button("Show in Explorer").clicked() {
                            *action = FilesAction::Explorer(path());
                        }
                        if ui.button("Copy path").clicked() {
                            *action = FilesAction::CopyPath(path().display().to_string());
                        }
                    });
                }
            }
        });
        self.dev_rows = dev;
        if let Some(p) = toggle {
            self.toggle(p);
        }
    }
}

/// Right-click menu of a folder (only built while open).
fn folder_menu(resp: &egui::Response, path: &Path, action: &mut FilesAction, cd: Result<(), &str>) {
    resp.context_menu(|ui| {
        let b = ui.add_enabled(cd.is_ok(), egui::Button::new("cd here"));
        let b = match cd {
            Ok(()) => b.on_hover_text("Change the focused shell's directory to this folder"),
            Err(why) => b.on_disabled_hover_text(why),
        };
        if b.clicked() {
            *action = FilesAction::Cd(path.to_path_buf());
        }
        if ui.button("Open in Explorer").clicked() {
            *action = FilesAction::Explorer(path.to_path_buf());
        }
        if ui.button("Copy path").clicked() {
            *action = FilesAction::CopyPath(path.display().to_string());
        }
        if ui.button("Show from here").on_hover_text("Make this folder the top of the tree").clicked() {
            *action = FilesAction::SetRoot(path.to_path_buf());
        }
    });
}

/// The command that makes a shell change to `dir`: PowerShell's, or cmd's.
pub fn cd_command(dir: &Path, cmd: bool) -> String {
    let d = dir.display().to_string();
    if cmd { format!("cd /d \"{d}\"\r") } else { format!("Set-Location -LiteralPath '{}'\r", d.replace('\'', "''")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragged_edge_stays_under_the_pointer() {
        let h = |y| height_at(500.0, y, 2.0, 80.0, 200.0);
        assert_eq!(h(402.0), 100.0);
        assert_eq!(h(50.0), 200.0);
        assert_eq!(h(202.0), 200.0, "still past the top limit on the way back");
        assert_eq!(h(490.0), 80.0);
        assert_eq!(h(402.0), 100.0, "same place, same height");
    }

    #[test]
    fn names_sort_naturally_and_folders_first() {
        let mut v: Vec<Entry> = [("b.rs", false), ("src", true), ("A.md", false), ("file10", false), ("file2", false), ("Docs", true), ("_x", false)]
            .into_iter()
            .map(|(n, d)| Entry { name: n.into(), dir: d, dim: false })
            .collect();
        sort_entries(&mut v);
        let names: Vec<&str> = v.iter().map(|e| &*e.name).collect();
        assert_eq!(names, ["Docs", "src", "_x", "A.md", "b.rs", "file2", "file10"]);
        use std::cmp::Ordering::*;
        assert_eq!(cmp_names("a01", "a1"), Less); // equal numbers: a stable tie-break
        assert_eq!(cmp_names("x9", "x10"), Less);
        assert_eq!(cmp_names("Abc", "abd"), Less);
    }

    #[test]
    fn lazy_tree_reads_only_expanded_folders() {
        let dir = std::env::temp_dir().join(format!("scuttle-files-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/inner")).unwrap();
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "x").unwrap();
        std::fs::write(dir.join("src/main.rs"), "x").unwrap();
        let mut f = Files::new();
        f.set_root(&dir.to_string_lossy());
        assert!(f.listings.is_empty()); // nothing read until shown
        f.listings.push(read_listing(&f.root));
        f.rebuild();
        let names = |f: &Files| f.rows.iter().map(|r| f.listings[r.dir as usize].entries.get(r.entry as usize).map_or(format!("{}-", " ".repeat(r.depth as usize)), |e| format!("{}{}{}", " ".repeat(r.depth as usize), e.name, if e.dim { "~" } else { "" }))).collect::<Vec<_>>();
        assert_eq!(names(&f), ["src", "target~", "Cargo.toml"]);
        f.toggle(dir.join("src"));
        f.rebuild();
        assert_eq!(names(&f), ["src", " inner", " main.rs", "target~", "Cargo.toml"]);
        f.toggle(dir.join("src").join("inner"));
        f.rebuild();
        assert_eq!(names(&f), ["src", " inner", "  -", " main.rs", "target~", "Cargo.toml"]);
        // A new file shows up once the folder's mtime moves; collapsing drops nested listings too.
        std::fs::write(dir.join("src/lib.rs"), "x").unwrap();
        for l in &mut f.listings {
            l.mtime = None;
        }
        f.check();
        f.rebuild();
        assert!(names(&f).contains(&" lib.rs".to_string()));
        f.toggle(dir.join("src"));
        assert_eq!(f.listings.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cd_commands_quote_paths() {
        assert_eq!(cd_command(Path::new("C:\\it's here"), false), "Set-Location -LiteralPath 'C:\\it''s here'\r");
        assert_eq!(cd_command(Path::new("C:\\a b"), true), "cd /d \"C:\\a b\"\r");
    }
}
