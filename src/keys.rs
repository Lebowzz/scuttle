//! Keyboard shortcuts: browser-style defaults (Ctrl+T, Ctrl+W, Ctrl+1…9), changed in `<state dir>/keys.json`.
//!
//! The file maps keys to actions, e.g. `{"ctrl+t": "send", "ctrl+shift+t": "new_tab"}`. Entries override the
//! defaults one by one; keys not listed keep theirs. `"send"` (or `null`) gives the key to the program in the
//! focused pane, encoded as the terminal normally would (a Ctrl+Shift+<key> chord arrives as Ctrl+<key>). Keys
//! starting with `//` are comments. The file is read at startup and, while the window has focus, re-read when its
//! modified time changes (one stat every two seconds; never parsed per frame).

use egui::{Key, Modifiers};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Chord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    NewTab,
    NewClaudeTab,
    SplitSideBySide,
    SplitStacked,
    SplitClaude,
    Close,
    TogglePanel,
    ToggleFeeds,
    JumpAttention,
    Zoom,
    QuitAll,
    NextTab,
    PrevTab,
    /// Go to tab n (1-based).
    Tab(u8),
    LastTab,
    NextPane,
    PrevPane,
    /// Move the focused pane out of its tab into a new tab (its shell keeps running).
    PaneToTab,
    /// Move the focused pane (the whole tab when it is alone) into a new window; in such a window, a lone pane
    /// goes back to the main window.
    PaneToWindow,
    /// Give the key to the program in the focused pane.
    Send,
}

/// Action names (as written in keys.json) with their help text, in the order the help window lists them.
/// `tab_1` … `tab_9` are parsed separately.
const ACTIONS: &[(&str, Action, &str)] = &[
    ("new_tab", Action::NewTab, "New tab"),
    ("new_claude_tab", Action::NewClaudeTab, "New tab running Claude"),
    ("split_side_by_side", Action::SplitSideBySide, "Split side by side"),
    ("split_stacked", Action::SplitStacked, "Split stacked"),
    ("split_claude", Action::SplitClaude, "Split running Claude"),
    ("close", Action::Close, "Close pane / feed (the tab with its last pane)"),
    ("next_tab", Action::NextTab, "Next tab"),
    ("prev_tab", Action::PrevTab, "Previous tab"),
    ("last_tab", Action::LastTab, "Last tab"),
    ("next_pane", Action::NextPane, "Next pane"),
    ("prev_pane", Action::PrevPane, "Previous pane"),
    ("pane_to_tab", Action::PaneToTab, "Move the pane to a new tab"),
    ("pane_to_window", Action::PaneToWindow, "Move the pane (or lone tab) to a new window / back"),
    ("toggle_panel", Action::TogglePanel, "Toggle agents panel"),
    ("toggle_feeds", Action::ToggleFeeds, "Toggle automatic subagent feeds"),
    ("jump_attention", Action::JumpAttention, "Jump to the agent that needs you"),
    ("zoom", Action::Zoom, "Zoom the focused pane (toggle)"),
    ("quit_all", Action::QuitAll, "Quit and end ALL sessions (press twice)"),
    ("send", Action::Send, "Give the key to the program (Ctrl+Shift+X arrives as Ctrl+X)"),
];

/// The default bindings, in the order the generated keys.json lists them.
pub const DEFAULTS: &[(&str, &str)] = &[
    ("ctrl+t", "new_tab"),
    ("ctrl+w", "close"),
    ("ctrl+1", "tab_1"),
    ("ctrl+2", "tab_2"),
    ("ctrl+3", "tab_3"),
    ("ctrl+4", "tab_4"),
    ("ctrl+5", "tab_5"),
    ("ctrl+6", "tab_6"),
    ("ctrl+7", "tab_7"),
    ("ctrl+8", "tab_8"),
    ("ctrl+9", "last_tab"),
    ("ctrl+tab", "next_tab"),
    ("ctrl+shift+tab", "prev_tab"),
    ("ctrl+pagedown", "next_tab"),
    ("ctrl+pageup", "prev_tab"),
    ("ctrl+shift+n", "new_claude_tab"),
    ("ctrl+shift+d", "split_side_by_side"),
    ("ctrl+shift+e", "split_stacked"),
    ("ctrl+shift+a", "split_claude"),
    ("ctrl+shift+o", "toggle_panel"),
    ("ctrl+shift+f", "toggle_feeds"),
    ("ctrl+shift+j", "jump_attention"),
    ("ctrl+shift+z", "zoom"),
    ("ctrl+shift+q", "quit_all"),
    ("ctrl+shift+b", "pane_to_tab"),
    ("ctrl+shift+m", "pane_to_window"),
    ("alt+right", "next_pane"),
    ("alt+down", "next_pane"),
    ("alt+left", "prev_pane"),
    ("alt+up", "prev_pane"),
    ("ctrl+shift+t", "send"),
    ("ctrl+shift+w", "send"),
    ("ctrl+shift+1", "send"),
    ("ctrl+shift+2", "send"),
    ("ctrl+shift+3", "send"),
    ("ctrl+shift+4", "send"),
    ("ctrl+shift+5", "send"),
    ("ctrl+shift+6", "send"),
    ("ctrl+shift+7", "send"),
    ("ctrl+shift+8", "send"),
    ("ctrl+shift+9", "send"),
];

const KEY_NAMES: &[(&str, Key)] = &[
    ("tab", Key::Tab),
    ("pageup", Key::PageUp),
    ("pgup", Key::PageUp),
    ("pagedown", Key::PageDown),
    ("pgdn", Key::PageDown),
    ("left", Key::ArrowLeft),
    ("right", Key::ArrowRight),
    ("up", Key::ArrowUp),
    ("down", Key::ArrowDown),
    ("home", Key::Home),
    ("end", Key::End),
    ("insert", Key::Insert),
    ("delete", Key::Delete),
    ("enter", Key::Enter),
    ("space", Key::Space),
    ("backspace", Key::Backspace),
    ("esc", Key::Escape),
    ("escape", Key::Escape),
    ("plus", Key::Plus),
    ("minus", Key::Minus),
    ("equals", Key::Equals),
];

fn digit(k: Key) -> Option<u8> {
    let n = k.name();
    let c = n.chars().next().filter(|c| n.len() == 1 && c.is_ascii_digit())?;
    Some(c as u8 - b'0')
}

fn is_fkey(k: Key) -> bool {
    let n = k.name();
    n.len() >= 2 && n.starts_with('F') && n[1..].chars().all(|c| c.is_ascii_digit())
}

/// "ctrl+shift+t" → Chord. Case-insensitive; modifiers ctrl, shift, alt; key a–z, 0–9, f1–f12 or a name above.
pub fn parse_chord(s: &str) -> Option<Chord> {
    let mut c = Chord { ctrl: false, shift: false, alt: false, key: Key::A };
    let mut key = None;
    for part in s.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        match part.as_str() {
            "ctrl" | "control" => c.ctrl = true,
            "shift" => c.shift = true,
            "alt" => c.alt = true,
            _ if key.is_some() => return None,
            p => {
                let k = if p.len() == 1 && p.chars().all(|ch| ch.is_ascii_alphanumeric()) {
                    Key::from_name(p)
                } else if p.starts_with('f') && p.len() <= 3 && p[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) {
                    Key::from_name(&p.to_ascii_uppercase())
                } else {
                    KEY_NAMES.iter().find(|(n, _)| *n == p).map(|(_, k)| *k)
                };
                key = Some(k?);
            }
        }
    }
    c.key = key?;
    Some(c)
}

fn key_label(k: Key) -> &'static str {
    match k {
        Key::PageUp => "PgUp",
        Key::PageDown => "PgDn",
        Key::ArrowLeft => "Left",
        Key::ArrowRight => "Right",
        Key::ArrowUp => "Up",
        Key::ArrowDown => "Down",
        Key::Escape => "Esc",
        k => k.name(),
    }
}

fn mods_label(c: &Chord) -> String {
    let mut s = String::new();
    for (on, name) in [(c.ctrl, "Ctrl+"), (c.shift, "Shift+"), (c.alt, "Alt+")] {
        if on {
            s.push_str(name);
        }
    }
    s
}

pub fn chord_label(c: &Chord) -> String {
    mods_label(c) + key_label(c.key)
}

/// Labels for several chords, runs of digits with the same modifiers shortened: "Ctrl+1…8".
pub fn chords_label(chords: &[Chord]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chords.len() {
        let c = chords[i];
        let mut j = i;
        if let Some(d) = digit(c.key) {
            // Extend while the next chord is the next digit with the same modifiers.
            while j + 1 < chords.len() {
                let n = chords[j + 1];
                let same = n.ctrl == c.ctrl && n.shift == c.shift && n.alt == c.alt;
                if same && digit(n.key) == Some(d + (j + 1 - i) as u8) {
                    j += 1;
                } else {
                    break;
                }
            }
        }
        if j - i >= 2 {
            parts.push(format!("{}{}…{}", mods_label(&c), key_label(c.key), key_label(chords[j].key)));
        } else {
            parts.extend(chords[i..=j].iter().map(chord_label));
        }
        i = j + 1;
    }
    parts.join(" / ")
}

pub fn parse_action(s: &str) -> Option<Action> {
    if let Some(n) = s.strip_prefix("tab_").and_then(|n| n.parse::<u8>().ok()).filter(|n| (1..=9).contains(n)) {
        return Some(Action::Tab(n));
    }
    ACTIONS.iter().find(|(name, _, _)| *name == s).map(|(_, a, _)| *a)
}

/// Why a chord can't be bound, if it can't.
fn unbindable(c: &Chord) -> Option<&'static str> {
    if c.ctrl && !c.shift && !c.alt && matches!(c.key, Key::C | Key::V | Key::X) {
        return Some("is copy / paste");
    }
    if !c.ctrl && !c.alt && !is_fkey(c.key) {
        return Some("needs Ctrl or Alt (only F1–F12 work alone)");
    }
    None
}

pub type Bindings = Vec<(Chord, Action)>;

pub fn defaults() -> Bindings {
    DEFAULTS.iter().filter_map(|(k, a)| Some((parse_chord(k)?, parse_action(a)?))).collect()
}

/// The bindings for a keys.json text (None: no file): the defaults with the file's entries applied, plus a
/// message for every entry that was ignored.
pub fn parse_config(text: Option<&str>) -> (Bindings, Vec<String>) {
    let mut b = defaults();
    let mut issues = Vec::new();
    let Some(text) = text else { return (b, issues) };
    let map = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Object(m)) => m,
        Ok(_) => {
            issues.push("keys.json must be one { \"keys\": \"action\" } object: using the default shortcuts".to_string());
            return (b, issues);
        }
        Err(e) => {
            issues.push(format!("keys.json is not valid JSON ({e}): using the default shortcuts"));
            return (b, issues);
        }
    };
    for (k, v) in &map {
        if k.starts_with("//") || k.starts_with('_') {
            continue;
        }
        let Some(chord) = parse_chord(k) else {
            issues.push(format!("keys.json: \"{k}\" is not a key I know (e.g. \"ctrl+shift+t\", \"alt+left\", \"f5\"): ignored"));
            continue;
        };
        if let Some(why) = unbindable(&chord) {
            issues.push(format!("keys.json: {} {why}: ignored", chord_label(&chord)));
            continue;
        }
        let action = match v {
            serde_json::Value::Null => Action::Send,
            serde_json::Value::String(s) => match parse_action(s.trim()) {
                Some(a) => a,
                None => {
                    issues.push(format!("keys.json: unknown action \"{s}\" for {}: ignored", chord_label(&chord)));
                    continue;
                }
            },
            _ => {
                issues.push(format!("keys.json: the action for {} must be a name in quotes or null: ignored", chord_label(&chord)));
                continue;
            }
        };
        // In place when it overrides a default, so the help keeps its order.
        match b.iter_mut().find(|(c, _)| *c == chord) {
            Some(slot) => slot.1 = action,
            None => b.push((chord, action)),
        }
    }
    (b, issues)
}

/// Does the key event (`key`, its `physical` key, `m`) press this chord? Modifiers must match exactly (so
/// AltGr = Ctrl+Alt never triggers a Ctrl chord). Digits also match by physical key: Shift turns the logical
/// key of Ctrl+Shift+1 into "!" (and digits need Shift on some layouts).
pub fn chord_matches(c: &Chord, key: Key, physical: Option<Key>, m: Modifiers) -> bool {
    c.ctrl == m.ctrl && c.shift == m.shift && c.alt == m.alt && (c.key == key || (digit(c.key).is_some() && physical == Some(c.key)))
}

pub fn lookup(b: &[(Chord, Action)], key: Key, physical: Option<Key>, m: Modifiers) -> Option<(Chord, Action)> {
    b.iter().find(|(c, _)| chord_matches(c, key, physical, m)).copied()
}

/// keys.json as first written: every default, with comments naming the keys and actions.
pub fn default_file() -> String {
    let actions: Vec<String> = ACTIONS
        .iter()
        .map(|(n, _, _)| n.to_string())
        .chain(["tab_1 … tab_9".to_string()])
        .collect();
    let comments = [
        ("// about", "Scuttle keyboard shortcuts. Save this file and the change applies within a few seconds (no restart). Keys you delete from here keep their default; delete the whole file for all defaults.".to_string()),
        ("// keys", "ctrl, shift, alt joined with + to a letter, a digit, f1-f12, tab, pageup, pagedown, left, right, up, down, home, end, insert, delete, enter, space, backspace or esc. A key needs Ctrl or Alt (F-keys work alone); ctrl+c / ctrl+v / ctrl+x stay copy / paste.".to_string()),
        ("// send", "\"send\" (or null) gives the key to the program in the pane instead (Claude Code, the shell...). A Ctrl+Shift key set to send arrives as the plain Ctrl key: ctrl+shift+t sends Ctrl+T.".to_string()),
        ("// actions", actions.join(", ")),
    ];
    let mut s = String::from("{\n");
    let mut lines: Vec<String> = comments.iter().map(|(k, v)| format!("  \"{k}\": {}", serde_json::to_string(v).unwrap_or_default())).collect();
    lines.extend(DEFAULTS.iter().map(|(k, a)| format!("  \"{k}\": \"{a}\"")));
    s.push_str(&lines.join(",\n"));
    s.push_str("\n}\n");
    s
}

/// The help window's rows for these bindings: (keys, what they do), in a fixed order.
pub fn help_rows(b: &[(Chord, Action)]) -> Vec<(String, String)> {
    let chords_for = |a: Action| -> Vec<Chord> { b.iter().filter(|(_, x)| *x == a).map(|(c, _)| *c).collect() };
    let mut rows = Vec::new();
    for (_, a, desc) in ACTIONS {
        if *a == Action::LastTab {
            // Tab numbers just before "last tab": one row when they are a plain run (Ctrl+1…8).
            let tabs: Vec<(u8, Vec<Chord>)> = (1..=9).map(|n| (n, chords_for(Action::Tab(n)))).filter(|(_, c)| !c.is_empty()).collect();
            let run: Vec<Chord> = tabs.iter().filter(|(n, c)| c.len() == 1 && digit(c[0].key) == Some(*n)).map(|(_, c)| c[0]).collect();
            let label = chords_label(&run);
            if tabs.len() >= 3 && run.len() == tabs.len() && !label.contains(" / ") {
                let (first, last) = (tabs[0].0, tabs[tabs.len() - 1].0);
                rows.push((label, format!("Go to tab {first}…{last}")));
            } else {
                rows.extend(tabs.into_iter().map(|(n, c)| (chords_label(&c), format!("Go to tab {n}"))));
            }
        }
        let c = chords_for(*a);
        if !c.is_empty() {
            rows.push((chords_label(&c), desc.to_string()));
        }
    }
    rows
}

/// The live bindings and the keys.json watch.
pub struct Keys {
    pub bindings: Bindings,
    /// Help-window rows, rebuilt only when the bindings change.
    pub help: Vec<(String, String)>,
    path: PathBuf,
    mtime: Option<SystemTime>,
    last_check: Instant,
    was_focused: bool,
}

/// How often the file's modified time is checked while the window has focus.
const CHECK_EVERY: Duration = Duration::from_secs(2);

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl Keys {
    /// Read `<dir>/keys.json` (defaults if it is missing). Returns the problems found in it.
    pub fn load(dir: &Path) -> (Self, Vec<String>) {
        let path = dir.join("keys.json");
        let mut k = Keys { bindings: Vec::new(), help: Vec::new(), path, mtime: None, last_check: Instant::now(), was_focused: false };
        let issues = k.reload();
        (k, issues)
    }

    fn reload(&mut self) -> Vec<String> {
        self.mtime = mtime(&self.path);
        let text = std::fs::read_to_string(&self.path).ok();
        let (b, issues) = parse_config(text.as_deref());
        self.help = help_rows(&b);
        self.bindings = b;
        issues
    }

    /// Call every frame: cheap (no IO) except one stat every couple of seconds while `focused`, and on focus
    /// gain. Returns `Some(problems)` when the file changed and was re-read.
    pub fn poll(&mut self, focused: bool) -> Option<Vec<String>> {
        let gained = focused && !self.was_focused;
        self.was_focused = focused;
        if !focused || (!gained && self.last_check.elapsed() < CHECK_EVERY) {
            return None;
        }
        self.last_check = Instant::now();
        if mtime(&self.path) == self.mtime {
            return None;
        }
        Some(self.reload())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Create keys.json with the defaults if it doesn't exist yet (the bindings stay as they are: they are
    /// the defaults already, so no "reloaded" notice follows).
    pub fn ensure_file(&mut self) -> std::io::Result<()> {
        if self.path.exists() {
            return Ok(());
        }
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&self.path, default_file())?;
        self.mtime = mtime(&self.path);
        Ok(())
    }

    /// The first key bound to `a`, for hints like "press Ctrl+Shift+Q again".
    pub fn label(&self, a: Action) -> Option<String> {
        self.bindings.iter().find(|(_, x)| *x == a).map(|(c, _)| chord_label(c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    const CTRL_SHIFT: Modifiers = Modifiers { ctrl: true, shift: true, command: true, ..Modifiers::NONE };

    fn act(b: &[(Chord, Action)], chord: &str) -> Option<Action> {
        let c = parse_chord(chord).unwrap();
        b.iter().find(|(x, _)| *x == c).map(|(_, a)| *a)
    }

    #[test]
    fn chords_parse() {
        assert_eq!(parse_chord("Ctrl+Shift+T"), Some(Chord { ctrl: true, shift: true, alt: false, key: Key::T }));
        assert_eq!(parse_chord("ctrl + 1").map(|c| c.key), Some(Key::Num1));
        assert_eq!(parse_chord("alt+left").map(|c| (c.alt, c.key)), Some((true, Key::ArrowLeft)));
        assert_eq!(parse_chord("f12").map(|c| c.key), Some(Key::F12));
        assert_eq!(parse_chord("ctrl+pgdn").map(|c| c.key), Some(Key::PageDown));
        assert_eq!(parse_chord("ctrl+f13"), None);
        assert_eq!(parse_chord("ctrl+t+w"), None);
        assert_eq!(parse_chord("ctrl+shift"), None);
        assert_eq!(parse_chord("hyper+t"), None);
        assert_eq!(chord_label(&parse_chord("ctrl+shift+pageup").unwrap()), "Ctrl+Shift+PgUp");
    }

    #[test]
    fn defaults_are_browser_style() {
        let (b, issues) = parse_config(None);
        assert!(issues.is_empty());
        assert_eq!(b.len(), DEFAULTS.len(), "every default parses");
        assert_eq!(act(&b, "ctrl+t"), Some(Action::NewTab));
        assert_eq!(act(&b, "ctrl+w"), Some(Action::Close));
        assert_eq!(act(&b, "ctrl+1"), Some(Action::Tab(1)));
        assert_eq!(act(&b, "ctrl+8"), Some(Action::Tab(8)));
        assert_eq!(act(&b, "ctrl+9"), Some(Action::LastTab));
        assert_eq!(act(&b, "ctrl+shift+t"), Some(Action::Send));
        assert_eq!(act(&b, "ctrl+shift+w"), Some(Action::Send));
        assert_eq!(act(&b, "ctrl+shift+5"), Some(Action::Send));
        assert_eq!(act(&b, "ctrl+shift+n"), Some(Action::NewClaudeTab));
        assert_eq!(act(&b, "ctrl+shift+tab"), Some(Action::PrevTab));
        assert_eq!(act(&b, "ctrl+shift+b"), Some(Action::PaneToTab));
        assert_eq!(act(&b, "ctrl+shift+m"), Some(Action::PaneToWindow));
    }

    #[test]
    fn the_generated_file_is_the_defaults() {
        let text = default_file();
        let (b, issues) = parse_config(Some(&text));
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(b, defaults());
        assert!(text.contains("\"// actions\"") && text.contains("new_claude_tab") && text.contains("tab_1 … tab_9"));
    }

    #[test]
    fn overrides_send_and_invalid_entries() {
        let (b, issues) = parse_config(Some(
            r#"{
                "// note": "ignored",
                "ctrl+t": "send",
                "ctrl+w": null,
                "ctrl+shift+t": "new_tab",
                "alt+n": " new_claude_tab ",
                "f5": "tab_3",
                "ctrl+3": "bogus_action",
                "ctrl+banana": "new_tab",
                "ctrl+c": "close",
                "shift+q": "quit_all",
                "ctrl+shift+x": 5
            }"#,
        ));
        assert_eq!(act(&b, "ctrl+t"), Some(Action::Send));
        assert_eq!(act(&b, "ctrl+w"), Some(Action::Send));
        assert_eq!(act(&b, "ctrl+shift+t"), Some(Action::NewTab));
        assert_eq!(act(&b, "alt+n"), Some(Action::NewClaudeTab));
        assert_eq!(act(&b, "f5"), Some(Action::Tab(3)));
        // Untouched defaults stay; invalid entries change nothing.
        assert_eq!(act(&b, "ctrl+3"), Some(Action::Tab(3)));
        assert_eq!(act(&b, "ctrl+shift+n"), Some(Action::NewClaudeTab));
        assert_eq!(act(&b, "ctrl+c"), None);
        assert_eq!(act(&b, "shift+q"), None);
        assert_eq!(act(&b, "ctrl+shift+x"), None);
        assert_eq!(issues.len(), 5, "{issues:?}");
        assert!(issues.iter().any(|i| i.contains("bogus_action")));
        assert!(issues.iter().any(|i| i.contains("ctrl+banana")));
        assert!(issues.iter().any(|i| i.contains("Ctrl+C is copy")));
    }

    #[test]
    fn a_broken_file_means_defaults() {
        let (b, issues) = parse_config(Some("{ \"ctrl+t\": \"send\", "));
        assert_eq!(b, defaults());
        assert!(issues[0].contains("not valid JSON"));
        let (b, issues) = parse_config(Some("[1, 2]"));
        assert_eq!(b, defaults());
        assert_eq!(issues.len(), 1);
        // Empty object: nothing to change.
        assert_eq!(parse_config(Some("{}")), (defaults(), vec![]));
    }

    #[test]
    fn key_events_find_their_action() {
        let b = defaults();
        assert_eq!(lookup(&b, Key::T, Some(Key::T), CTRL).map(|x| x.1), Some(Action::NewTab));
        assert_eq!(lookup(&b, Key::T, Some(Key::T), CTRL_SHIFT).map(|x| x.1), Some(Action::Send));
        assert_eq!(lookup(&b, Key::Num2, Some(Key::Num2), CTRL).map(|x| x.1), Some(Action::Tab(2)));
        // Ctrl+Shift+1: Shift turns the logical key into "!"; the physical key still says 1.
        let hit = lookup(&b, Key::Exclamationmark, Some(Key::Num1), CTRL_SHIFT).unwrap();
        assert_eq!((hit.0.key, hit.1), (Key::Num1, Action::Send));
        // Ctrl+Tab and Ctrl+Shift+Tab are told apart (exact modifiers, whatever the table order).
        assert_eq!(lookup(&b, Key::Tab, None, CTRL).map(|x| x.1), Some(Action::NextTab));
        assert_eq!(lookup(&b, Key::Tab, None, CTRL_SHIFT).map(|x| x.1), Some(Action::PrevTab));
        // AltGr (Ctrl+Alt) + 7 types a character on many layouts: not a tab switch.
        assert_eq!(lookup(&b, Key::Num7, Some(Key::Num7), Modifiers { alt: true, ..CTRL }), None);
        // Plain typing is never taken.
        assert_eq!(lookup(&b, Key::T, Some(Key::T), Modifiers::NONE), None);
        assert_eq!(lookup(&b, Key::ArrowLeft, None, Modifiers::ALT).map(|x| x.1), Some(Action::PrevPane));
    }

    #[test]
    fn help_rows_follow_the_bindings() {
        let rows = help_rows(&defaults());
        let find = |d: &str| rows.iter().find(|(_, x)| x.starts_with(d)).map(|(k, _)| k.clone());
        assert_eq!(find("New tab").as_deref(), Some("Ctrl+T"));
        assert_eq!(find("Go to tab").as_deref(), Some("Ctrl+1…8"));
        assert_eq!(find("Last tab").as_deref(), Some("Ctrl+9"));
        assert_eq!(find("Next tab").as_deref(), Some("Ctrl+Tab / Ctrl+PgDn"));
        assert_eq!(find("Give the key").as_deref(), Some("Ctrl+Shift+T / Ctrl+Shift+W / Ctrl+Shift+1…9"));
        let (b, _) = parse_config(Some(r#"{"ctrl+t": "send", "ctrl+shift+t": "new_tab", "ctrl+2": "send"}"#));
        let rows = help_rows(&b);
        let find = |d: &str| rows.iter().find(|(_, x)| x.starts_with(d)).map(|(k, _)| k.clone());
        assert_eq!(find("New tab").as_deref(), Some("Ctrl+Shift+T"));
        assert_eq!(find("Give the key").as_deref(), Some("Ctrl+T / Ctrl+2 / Ctrl+Shift+W / Ctrl+Shift+1…9"));
        // Tab 2 unbound: the tab rows are listed one by one.
        assert!(rows.iter().any(|(k, d)| k == "Ctrl+1" && d == "Go to tab 1"));
        assert!(!rows.iter().any(|(_, d)| d == "Go to tab 2"));
    }

    #[test]
    fn the_file_is_watched_cheaply() {
        let dir = std::env::temp_dir().join(format!("scuttle-keys-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mut k, issues) = Keys::load(&dir);
        assert!(issues.is_empty());
        assert_eq!(k.bindings, defaults());
        // Creating the file with the defaults is not a change.
        k.ensure_file().unwrap();
        k.last_check = Instant::now() - CHECK_EVERY;
        assert_eq!(k.poll(true), None);
        assert_eq!(parse_config(Some(&std::fs::read_to_string(k.path()).unwrap())).0, defaults());
        // Unfocused: never looks.
        k.poll(false);
        // Linux stamps files in steps of a few milliseconds: two writes within one look like the same version.
        std::thread::sleep(Duration::from_millis(50));
        std::fs::write(k.path(), r#"{"ctrl+t": "send"}"#).unwrap();
        assert_eq!(k.poll(false), None);
        // Focus gained: looks at once and re-reads.
        assert_eq!(k.poll(true), Some(vec![]));
        assert_eq!(act(&k.bindings, "ctrl+t"), Some(Action::Send));
        assert_eq!(k.help.iter().find(|(_, d)| d == "New tab"), None);
        // Still focused, within the interval: no IO, nothing new.
        std::fs::write(k.path(), r#"{"ctrl+t": "nope"}"#).unwrap();
        assert_eq!(k.poll(true), None);
        // Deleted: back to defaults on the next check.
        std::fs::remove_file(k.path()).unwrap();
        k.last_check = Instant::now() - CHECK_EVERY;
        assert_eq!(k.poll(true), Some(vec![]));
        assert_eq!(k.bindings, defaults());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
