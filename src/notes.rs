//! Per-project scratch notes under the git graph: a small plain-text (markdown) editor with list continuation.
//!
//! Notes live in the scuttle state dir (`notes/<project>-<hash>.md`), never in the user's repo. They are read once
//! when the project changes and written about a second after the last edit (and on exit): no IO in between.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::text::{CCursor, CCursorRange};
use egui::{Color32, Key, RichText, Ui};
use egui_commonmark::{CommonMarkCache, CommonMarkScrollOptions, CommonMarkViewer};

/// Height of the header row: all the space the notes take while collapsed.
pub const HEADER_H: f32 = 24.0;
/// Header plus the 64 points a scroll area insists on: any smaller and the text pushes the section around.
const MIN_OPEN_H: f32 = 96.0;
/// Notes text size; Ctrl +/-/0 change it while the notes have the keyboard (or the mouse, in the preview).
const FONT: f32 = 13.0;
const SAVE_DELAY: Duration = Duration::from_millis(1000);

/// Widget id of the editor. While it has keyboard focus the terminal leaves the keyboard alone.
pub fn edit_id() -> egui::Id {
    egui::Id::new("notes-edit")
}

fn grip_id() -> egui::Id {
    egui::Id::new("notes-resize")
}

pub struct Notes {
    /// The project directory as last given, so an unchanged project costs one string compare per frame.
    project: String,
    /// Normalised project path the notes belong to; empty until a project is known.
    key: String,
    /// Last path component of the project, for the header.
    name: String,
    path: Option<PathBuf>,
    /// `path` for display (hover text).
    path_text: String,
    text: String,
    /// Unsaved edits to the text / panel settings, and when they happened.
    text_dirty: Option<Instant>,
    prefs_dirty: Option<Instant>,
    error: Option<String>,
    pub open: bool,
    height: f32,
    grip: crate::files::Grip,
    /// Where the section was drawn last (test automation).
    pub rect: egui::Rect,
    preview: bool,
    font: f32,
    /// Rendered-markdown cache, only while the preview is shown.
    cache: Option<CommonMarkCache>,
}

fn dir() -> PathBuf {
    crate::proto::base_dir().join("notes")
}

fn prefs_path() -> PathBuf {
    dir().join("panel.json")
}

/// On Windows the case-insensitive, separator-agnostic form of a path, so `C:\Repo` and `c:/repo/` share notes.
fn normalize(p: &str) -> String {
    if cfg!(windows) { p.replace('\\', "/").trim_end_matches('/').to_lowercase() } else { p.trim_end_matches('/').to_string() }
}

/// `<readable last component>-<16 hex digit FNV-1a hash of the normalised path>.md`
pub fn file_name(key: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let base: String = key
        .rsplit('/')
        .next()
        .unwrap_or("")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' })
        .take(40)
        .collect();
    format!("{}-{h:016x}.md", if base.is_empty() { "root" } else { &base })
}

impl Notes {
    pub fn new() -> Self {
        let prefs = std::fs::read_to_string(prefs_path()).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).unwrap_or_default();
        Self {
            project: String::new(),
            key: String::new(),
            name: String::new(),
            path: None,
            path_text: String::new(),
            text: String::new(),
            text_dirty: None,
            prefs_dirty: None,
            error: None,
            open: prefs["open"].as_bool().unwrap_or(true),
            height: prefs["height"].as_f64().map_or(130.0, |h| h as f32).clamp(MIN_OPEN_H, 600.0),
            grip: Default::default(),
            rect: egui::Rect::NOTHING,
            preview: prefs["preview"].as_bool().unwrap_or(false),
            font: prefs["font"].as_f64().map_or(FONT, |f| f as f32).clamp(8.0, 32.0),
            cache: None,
        }
    }

    /// Switch to the notes of `project` (a directory), saving the current ones first. Cheap when unchanged.
    pub fn set_project(&mut self, project: &str) {
        if project == self.project {
            return;
        }
        self.project = project.to_string();
        let key = normalize(project);
        if key == self.key || key.is_empty() {
            return;
        }
        self.flush();
        self.name = project.replace('\\', "/").trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
        let path = dir().join(file_name(&key));
        self.text = std::fs::read_to_string(&path).unwrap_or_default();
        self.path_text = path.display().to_string();
        self.path = Some(path);
        self.key = key;
        self.error = None;
        if self.cache.is_some() {
            self.cache = Some(CommonMarkCache::default());
        }
    }

    /// Write whatever is unsaved, now.
    pub fn flush(&mut self) {
        if self.text_dirty.take().is_some() {
            self.save_text();
        }
        if self.prefs_dirty.take().is_some() {
            let v = serde_json::json!({ "open": self.open, "height": self.height, "preview": self.preview, "font": self.font });
            let _ = std::fs::create_dir_all(dir());
            let _ = std::fs::write(prefs_path(), v.to_string());
        }
    }

    /// Save a second after the last change. Returns how long until the next save is due, if one is pending.
    pub fn tick(&mut self) -> Option<Duration> {
        let due = [self.text_dirty, self.prefs_dirty].into_iter().flatten().min()?;
        let left = SAVE_DELAY.saturating_sub(due.elapsed());
        if left.is_zero() {
            self.flush();
            return None;
        }
        Some(left)
    }

    fn save_text(&mut self) {
        let Some(path) = &self.path else { return };
        let res = if self.text.trim().is_empty() {
            // No notes, no file.
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            // Write a temp file and rename it over the old one, so a crash mid-write never loses the notes.
            let tmp = path.with_extension("md.tmp");
            std::fs::create_dir_all(dir()).and_then(|_| std::fs::write(&tmp, &self.text)).and_then(|_| std::fs::rename(&tmp, path))
        };
        self.error = res.err().map(|e| format!("couldn't save {}: {e}", path.display()));
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_ref()
    }

    /// Whether the top edge is being dragged. Call before `show`.
    pub fn dragging(&mut self, ui: &Ui) -> bool {
        self.grip.dragging(ui, grip_id())
    }

    /// The notes as a panel along the bottom of `ui`, at most `max_h` tall (`fill`: exactly that, when nothing else
    /// in the panel wants the room).
    pub fn show(&mut self, ui: &mut Ui, max_h: f32, fill: bool) {
        let frame = egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 3, bottom: 2 });
        // In a window too low for the editor, the header alone.
        if !self.open || ui.available_height() < MIN_OPEN_H + crate::files::HEADER_H {
            self.rect = egui::Panel::bottom("notes-closed").resizable(false).exact_size(HEADER_H).frame(frame).show(ui, |ui| self.header(ui)).response.rect;
            return;
        }
        // Our own resize handle rather than egui's resizable panel: the preferred height stays ours, and a small
        // window only clamps what is shown (the preference is back when there is room again).
        let max_h = max_h.max(MIN_OPEN_H);
        let grip_id = grip_id();
        if !fill {
            if let Some(h) = self.grip.height(ui, grip_id, MIN_OPEN_H, max_h) {
                self.height = h;
            }
        }
        let h = if fill { max_h } else { self.height.clamp(MIN_OPEN_H, max_h) };
        let r = egui::Panel::bottom("notes-open").resizable(false).exact_size(h).frame(frame).show(ui, |ui| {
            self.header(ui);
            if self.open {
                self.body(ui);
            }
        });
        self.rect = r.response.rect;
        if fill {
            return;
        }
        let top = r.response.rect.top();
        let grip = egui::Rect::from_x_y_ranges(r.response.rect.x_range(), top - 3.0..=top + 3.0);
        let g = ui.interact(grip, grip_id, egui::Sense::drag());
        if g.hovered() || g.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            ui.painter().hline(grip.x_range(), top, egui::Stroke::new(2.0, Color32::from_rgb(110, 130, 200)));
        }
        if g.drag_stopped() {
            self.prefs_dirty = Some(Instant::now());
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let r = ui
                .add(egui::Label::new(RichText::new(if self.open { "⏷ Notes" } else { "⏵ Notes" }).strong().size(13.0).color(Color32::from_gray(200))).sense(egui::Sense::click()))
                .on_hover_text(if self.open { "Collapse the notes" } else { "Show the notes for this project" });
            if r.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if r.clicked() {
                self.open = !self.open;
                self.prefs_dirty = Some(Instant::now());
                if !self.open {
                    ui.memory_mut(|m| m.surrender_focus(edit_id()));
                }
            }
            if let Some(e) = &self.error {
                ui.label(RichText::new("⚠").color(Color32::LIGHT_RED)).on_hover_text(e);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.open && !self.key.is_empty() {
                    let (icon, tip) = if self.preview { ("✏", "Edit the notes") } else { ("👁", "Show the notes as formatted markdown") };
                    if ui.small_button(icon).on_hover_text(tip).clicked() {
                        self.preview = !self.preview;
                        self.prefs_dirty = Some(Instant::now());
                    }
                }
                let hint = self.path_text.as_str();
                if !self.open {
                    // A taste of what's in there while collapsed.
                    let first = self.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
                    if !first.is_empty() {
                        ui.add(egui::Label::new(RichText::new(first).weak().size(11.5)).truncate()).on_hover_text(hint);
                        return;
                    }
                }
                ui.add(egui::Label::new(RichText::new(&self.name).weak().size(11.5)).truncate()).on_hover_text(hint);
            });
        });
    }

    /// Ctrl +/-/0 meant for the notes: taken here, before egui would zoom the whole window with them.
    fn zoom_keys(&mut self, ui: &mut Ui) {
        use egui::gui_zoom::kb_shortcuts as k;
        let f = ui.ctx().input_mut(|i| {
            if i.consume_shortcut(&k::ZOOM_RESET) {
                Some(FONT)
            } else if i.consume_shortcut(&k::ZOOM_IN) || i.consume_shortcut(&k::ZOOM_IN_SECONDARY) {
                Some(self.font + 1.0)
            } else if i.consume_shortcut(&k::ZOOM_OUT) {
                Some(self.font - 1.0)
            } else {
                None
            }
        });
        if let Some(f) = f {
            self.set_font(f);
        }
    }

    fn set_font(&mut self, f: f32) {
        let f = f.clamp(8.0, 32.0);
        if f != self.font {
            self.font = f;
            self.prefs_dirty = Some(Instant::now());
            if self.cache.is_some() {
                self.cache = Some(CommonMarkCache::default()); // row heights changed
            }
        }
    }

    fn body(&mut self, ui: &mut Ui) {
        if self.key.is_empty() {
            ui.label(RichText::new("…").weak());
            return;
        }
        let area = ui.available_rect_before_wrap();
        let hovered = ui.rect_contains_pointer(area);
        let mine = if self.preview { hovered } else { ui.memory(|m| m.has_focus(edit_id())) };
        if mine {
            self.zoom_keys(ui);
        }
        // Ctrl + wheel over the notes sizes the notes (elsewhere it zooms the window).
        if hovered {
            let n = crate::view::take_ctrl_wheel(ui.ctx());
            if n != 0 {
                self.set_font(self.font + n as f32);
            }
        }
        if self.preview {
            // Every text style scaled with the notes size (unchanged at the default).
            let scale = self.font / FONT;
            for f in ui.style_mut().text_styles.values_mut() {
                f.size *= scale;
            }
            let cache = self.cache.get_or_insert_with(CommonMarkCache::default);
            if self.text.trim().is_empty() {
                ui.label(RichText::new("No notes yet. ✏ to write some.").weak().size(12.0));
            } else {
                let scroll = CommonMarkScrollOptions::default().viewport_cache(true);
                CommonMarkViewer::new().show_scrollable(egui::Id::new("notes-preview"), ui, cache, &scroll, &self.text);
            }
            return;
        }
        self.cache = None;
        let id = edit_id();
        if ui.memory(|m| m.has_focus(id)) && self.handle_keys(ui) {
            self.text_dirty = Some(Instant::now());
        }
        let area = ui.available_rect_before_wrap();
        let avail = area.size();
        let out = egui::ScrollArea::vertical().id_salt("notes-scroll").auto_shrink([false, false]).show(ui, |ui| {
            egui::TextEdit::multiline(&mut self.text)
                .id(id)
                .lock_focus(true) // Tab indents instead of moving focus
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(6, 4)))
                .font(egui::FontId::proportional(self.font))
                .desired_width(f32::INFINITY)
                .min_size(egui::vec2(avail.x - 12.0, avail.y - 2.0))
                .hint_text("Notes for this project.\n- a line starting with - or 1. continues the list on Enter\n- Tab / Shift+Tab indent, Esc returns to the terminal")
                .show(ui)
        });
        let resp = out.inner.response;
        if resp.changed() {
            self.text_dirty = Some(Instant::now());
        }
        // Subtle backdrop so the editable area is visible; a brighter edge while typing.
        let edge = if resp.has_focus() { Color32::from_rgb(110, 130, 200) } else { Color32::from_gray(48) };
        ui.painter().rect_stroke(area, 4.0, egui::Stroke::new(1.0, edge), egui::StrokeKind::Inside);
    }

    /// List continuation on Enter and indenting on Tab / Shift+Tab, applied before the editor sees the keys
    /// (which are then taken out of the input). True if the text changed.
    fn handle_keys(&mut self, ui: &mut Ui) -> bool {
        let id = edit_id();
        let (enters, tabs, untabs) = ui.ctx().input_mut(|i| (take_key(i, Key::Enter, false), take_key(i, Key::Tab, false), take_key(i, Key::Tab, true)));
        if enters + tabs + untabs == 0 {
            return false;
        }
        let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), id) else { return false };
        let n = self.text.chars().count();
        let (mut a, mut b) = state.cursor.char_range().map(|r| {
            let [s, e] = r.sorted_cursors();
            (s.index.0.min(n), e.index.0.min(n))
        }).unwrap_or((n, n));
        for _ in 0..enters {
            a = on_enter(&mut self.text, a, b);
            b = a;
        }
        for _ in 0..tabs {
            (a, b) = indent(&mut self.text, a, b, false);
        }
        for _ in 0..untabs {
            (a, b) = indent(&mut self.text, a, b, true);
        }
        state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(a), CCursor::new(b))));
        state.store(ui.ctx(), id);
        true
    }
}

/// Take unmodified (or shift-only) presses of `key` out of this frame's input; returns how many there were.
fn take_key(i: &mut egui::InputState, key: Key, shift: bool) -> usize {
    let mut n = 0;
    i.events.retain(|e| match e {
        egui::Event::Key { key: k, pressed: true, modifiers: m, .. } if *k == key && m.shift == shift && !m.ctrl && !m.alt && !m.command => {
            n += 1;
            false
        }
        _ => true,
    });
    n
}

fn byte_of(s: &str, ci: usize) -> usize {
    s.char_indices().nth(ci).map_or(s.len(), |(b, _)| b)
}

fn char_of(s: &str, bi: usize) -> usize {
    s[..bi].chars().count()
}

fn line_start(s: &str, bi: usize) -> usize {
    s[..bi].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(s: &str, bi: usize) -> usize {
    s[bi..].find('\n').map_or(s.len(), |i| bi + i)
}

/// A list item's leading indent and marker: `(indent end, marker end)` as byte offsets into `line`.
/// Markers: `- `, `* `, `+ `, `1. `, `1) `, each optionally followed by a task box `[ ] ` / `[x] `.
fn list_item(line: &str) -> Option<(usize, usize)> {
    let ind = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[ind..];
    let mut m = if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        2
    } else {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if (1..=9).contains(&digits) && (rest[digits..].starts_with(". ") || rest[digits..].starts_with(") ")) { digits + 2 } else { return None }
    };
    let after = &rest[m..];
    if after.starts_with("[ ] ") || after.starts_with("[x] ") || after.starts_with("[X] ") {
        m += 4;
    }
    Some((ind, ind + m))
}

/// The marker the next item of `line`'s list starts with (numbers count up, task boxes come back unticked).
fn next_marker(line: &str, ind: usize, end: usize) -> String {
    let marker = &line[ind..end];
    let digits = marker.bytes().take_while(u8::is_ascii_digit).count();
    let mut next = if digits > 0 {
        let n: u64 = marker[..digits].parse().unwrap_or(0);
        format!("{}{}", n + 1, &marker[digits..digits + 2])
    } else {
        marker[..2].to_string()
    };
    if marker.len() > next.len() && marker.ends_with("] ") {
        next.push_str("[ ] ");
    }
    format!("{}{next}", &line[..ind])
}

/// Enter with the selection `a..b` (char indices): continue a list item, or end the list on an empty one
/// (outdent first if it is nested). Returns the new cursor.
pub fn on_enter(text: &mut String, a: usize, b: usize) -> usize {
    let (a, b) = (byte_of(text, a), byte_of(text, b));
    text.replace_range(a..b, "");
    let (ls, le) = (line_start(text, a), line_end(text, a));
    let line = &text[ls..le];
    let insert = match list_item(line) {
        Some((ind, end)) if a >= ls + end && line[end..].trim().is_empty() => {
            if ind > 0 {
                // Empty nested item: step out one level instead.
                let n = line[..ind].len().min(2);
                text.replace_range(ls..ls + n, "");
                return char_of(text, a - n);
            }
            text.replace_range(ls..le, "");
            return char_of(text, ls);
        }
        Some((ind, end)) if a >= ls + end => format!("\n{}", next_marker(line, ind, end)),
        _ => "\n".to_string(),
    };
    text.insert_str(a, &insert);
    char_of(text, a + insert.len())
}

/// Tab / Shift+Tab with the selection `a..b` (char indices): indent or outdent every line it touches by two spaces.
/// A plain Tab in the middle of ordinary text just inserts two spaces. Returns the new selection.
pub fn indent(text: &mut String, a: usize, b: usize, outdent: bool) -> (usize, usize) {
    let (mut a, mut b) = (byte_of(text, a), byte_of(text, b));
    let ls = line_start(text, a);
    if !outdent && a == b && a > ls && list_item(&text[ls..line_end(text, a)]).is_none() {
        text.insert_str(a, "  ");
        let c = char_of(text, a + 2);
        return (c, c);
    }
    let mut starts = vec![ls];
    let mut i = ls;
    while let Some(off) = text[i..].find('\n') {
        let s = i + off + 1;
        if s > b || (s == b && b > a) {
            break;
        }
        starts.push(s);
        i = s;
    }
    for &s in starts.iter().rev() {
        if outdent {
            let mut n = text[s..].bytes().take(2).take_while(|&c| c == b' ').count();
            if n == 0 && text[s..].starts_with('\t') {
                n = 1;
            }
            text.replace_range(s..s + n, "");
            for p in [&mut a, &mut b] {
                if *p > s {
                    *p -= n.min(*p - s);
                }
            }
        } else {
            text.insert_str(s, "  ");
            for p in [&mut a, &mut b] {
                if *p >= s {
                    *p += 2;
                }
            }
        }
    }
    (char_of(text, a), char_of(text, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enter(s: &str, at: usize) -> (String, usize) {
        let mut t = s.to_string();
        let c = on_enter(&mut t, at, at);
        (t, c)
    }

    #[test]
    fn enter_continues_bullets_and_numbers() {
        assert_eq!(enter("- one", 5), ("- one\n- ".to_string(), 8));
        assert_eq!(enter("  * two", 7), ("  * two\n  * ".to_string(), 12));
        assert_eq!(enter("9. nine", 7), ("9. nine\n10. ".to_string(), 12));
        assert_eq!(enter("1) a", 4).0, "1) a\n2) ");
        assert_eq!(enter("- [x] done", 10).0, "- [x] done\n- [ ] ");
        // plain text and Enter inside the marker just break the line
        assert_eq!(enter("plain", 5), ("plain\n".to_string(), 6));
        assert_eq!(enter("- one", 0), ("\n- one".to_string(), 1));
        // splitting an item in the middle carries the rest onto the new item
        assert_eq!(enter("- ab", 3), ("- a\n- b".to_string(), 6));
        // not a list: no space after the dash, or a long number
        assert_eq!(enter("-x", 2).0, "-x\n");
        assert_eq!(enter("2026. y", 7).0, "2026. y\n2027. ");
    }

    #[test]
    fn enter_on_an_empty_item_ends_or_outdents() {
        assert_eq!(enter("- a\n- ", 6), ("- a\n".to_string(), 4));
        assert_eq!(enter("- a\n  - ", 8), ("- a\n- ".to_string(), 6));
        assert_eq!(enter("1. ", 3), (String::new(), 0));
    }

    #[test]
    fn enter_replaces_the_selection() {
        let mut t = "- abcd".to_string();
        let c = on_enter(&mut t, 3, 5);
        assert_eq!((t.as_str(), c), ("- a\n- d", 6));
    }

    #[test]
    fn tab_indents_lines_and_inserts_spaces_in_text() {
        let mut t = "- a\n- b".to_string();
        assert_eq!(indent(&mut t, 7, 7, false), (9, 9));
        assert_eq!(t, "- a\n  - b");
        assert_eq!(indent(&mut t, 9, 9, true), (7, 7));
        assert_eq!(t, "- a\n- b");
        // a selection over both lines indents both
        assert_eq!(indent(&mut t, 0, 7, false), (2, 11));
        assert_eq!(t, "  - a\n  - b");
        assert_eq!(indent(&mut t, 2, 11, true), (0, 7));
        assert_eq!(t, "- a\n- b");
        // a selection ending at the start of a line leaves that line alone
        assert_eq!(indent(&mut t, 0, 4, false), (2, 6));
        assert_eq!(t, "  - a\n- b");
        // ordinary text: two spaces at the cursor; outdent never eats text
        let mut p = "ab".to_string();
        assert_eq!(indent(&mut p, 1, 1, false), (3, 3));
        assert_eq!(p, "a  b");
        let mut q = "x".to_string();
        assert_eq!(indent(&mut q, 1, 1, true), (1, 1));
        assert_eq!(q, "x");
    }

    #[test]
    fn unicode_is_counted_in_chars() {
        let (t, c) = enter("- é", 3);
        assert_eq!((t.as_str(), c), ("- é\n- ", 6));
    }

    #[test]
    #[cfg(unix)]
    fn file_names_are_stable_and_safe() {
        let a = file_name(&normalize("/home/me/My Repo/"));
        assert_eq!(a, file_name(&normalize("/home/me/My Repo")));
        assert!(a.starts_with("My_Repo-") && a.ends_with(".md"));
        assert_ne!(a, file_name(&normalize("/home/me/my repo")), "case tells folders apart");
        assert!(file_name(&normalize("/")).starts_with("root-"));
    }

    #[test]
    #[cfg(windows)]
    fn file_names_are_stable_and_safe() {
        let a = file_name(&normalize("C:\\Users\\me\\My Repo\\"));
        assert_eq!(a, file_name(&normalize("c:/users/me/my repo")));
        assert!(a.starts_with("my_repo-") && a.ends_with(".md"));
        assert_ne!(a, file_name(&normalize("C:/other/my repo")));
        assert!(file_name(&normalize("C:/")).starts_with("c_-"));
    }
}
