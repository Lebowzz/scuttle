//! Data model for Claude sessions and their subagents, fed by hook events.

use std::collections::VecDeque;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AgentState {
    Idle,
    Working,
    /// Blocked on the user (permission prompt etc.).
    Waiting,
    /// Subagent finished.
    Done,
}

#[derive(Clone)]
pub struct Agent {
    /// Hook agent id; "main" for the orchestrator.
    pub id: String,
    pub kind: String,
    /// Short human description ("Explore the auth module").
    pub brief: String,
    pub state: AgentState,
    pub tool: Option<String>,
    pub tool_detail: Option<String>,
    pub tool_count: u32,
    pub since: Instant,
    pub started: Instant,
    pub log: VecDeque<String>,
    pub last_message: Option<String>,
    /// Model id the agent runs on ("claude-opus-5-5"), from SessionStart or its transcript.
    pub model: Option<String>,
    /// How far into its transcript we have looked for the model (only new bytes are read after that).
    pub model_scan: u64,
}

impl Agent {
    pub fn new(id: &str, kind: &str, brief: &str) -> Self {
        Self {
            id: id.into(),
            kind: kind.into(),
            brief: brief.into(),
            state: AgentState::Idle,
            tool: None,
            tool_detail: None,
            tool_count: 0,
            since: Instant::now(),
            started: Instant::now(),
            log: VecDeque::new(),
            last_message: None,
            model: None,
            model_scan: 0,
        }
    }

    pub fn set_state(&mut self, s: AgentState) {
        if self.state != s {
            self.state = s;
            self.since = Instant::now();
        }
    }

    pub fn push_log(&mut self, line: String) {
        self.log.push_back(line);
        while self.log.len() > 200 {
            self.log.pop_front();
        }
    }
}

pub struct Session {
    pub session_id: String,
    pub main: Agent,
    pub subs: Vec<Agent>,
    /// Briefs queued from Task/Agent tool calls, waiting to be matched to a SubagentStart.
    pub pending_briefs: VecDeque<(String, String)>,
    pub cwd: String,
    /// Main transcript (`~/.claude/projects/<proj>/<session>.jsonl`); subagents' live beside it.
    pub transcript: String,
    /// Consecutive screen checks that disagreed with a Waiting state / a Working state.
    pub waiting_mismatch: u8,
    pub working_mismatch: u8,
    /// Markdown / HTML files written or edited in this chat (by Claude or a subagent), most recent first.
    pub docs: Vec<ChatDoc>,
}

/// A document Claude produced in a chat, offered in the pane's doc picker.
#[derive(Clone, Debug)]
pub struct ChatDoc {
    pub path: std::path::PathBuf,
    /// Case- and separator-insensitive form of the path, for dedupe.
    key: String,
    /// Subagent type that wrote it last (None: the main conversation).
    pub by: Option<String>,
    /// Written or changed since the user last opened it.
    pub unseen: bool,
}

/// Most documents remembered per chat.
pub const DOCS_CAP: usize = 20;

pub fn doc_key(path: &std::path::Path) -> String {
    let p = path.to_string_lossy();
    // Windows ignores case and takes either separator.
    if cfg!(windows) { p.replace('/', "\\").to_lowercase() } else { p.into_owned() }
}

impl Session {
    pub fn new(session_id: &str, cwd: &str) -> Self {
        Self {
            session_id: session_id.into(),
            main: Agent::new("main", "orchestrator", ""),
            subs: Vec::new(),
            pending_briefs: VecDeque::new(),
            cwd: cwd.into(),
            transcript: String::new(),
            waiting_mismatch: 0,
            working_mismatch: 0,
            docs: Vec::new(),
        }
    }

    /// Remember a document written in this chat: it moves to the top (deduped by path) and counts as unseen.
    /// Returns true if it was not in the list yet.
    pub fn note_doc(&mut self, path: std::path::PathBuf, by: Option<String>) -> bool {
        let key = doc_key(&path);
        let old = self.docs.iter().position(|d| d.key == key);
        if let Some(i) = old {
            self.docs.remove(i);
        }
        self.docs.insert(0, ChatDoc { path, key, by, unseen: true });
        self.docs.truncate(DOCS_CAP);
        old.is_none()
    }

    pub fn docs_unseen(&self) -> usize {
        self.docs.iter().filter(|d| d.unseen).count()
    }

    /// The user opened this file (from the picker or any other way).
    pub fn mark_doc_seen(&mut self, path: &std::path::Path) {
        let key = doc_key(path);
        for d in self.docs.iter_mut().filter(|d| d.key == key) {
            d.unseen = false;
        }
    }

    pub fn mark_docs_seen(&mut self) {
        for d in &mut self.docs {
            d.unseen = false;
        }
    }

    /// Update which model each agent is on from its transcript. Reads only what was appended since the
    /// last look (the first look reads at most the last 4 MB). A `/model` switch shows on the next reply.
    pub fn refresh_models(&mut self) {
        if self.transcript.is_empty() {
            return;
        }
        scan_model(&mut self.main, std::path::Path::new(&self.transcript));
        let dir = self.transcript.trim_end_matches(".jsonl").to_string();
        for a in self.subs.iter_mut().filter(|a| a.state != AgentState::Done || a.model.is_none()) {
            let path = std::path::Path::new(&dir).join("subagents").join(format!("agent-{}.jsonl", a.id));
            scan_model(a, &path);
        }
    }

    pub fn active_subs(&self) -> usize {
        self.subs.iter().filter(|s| s.state != AgentState::Done).count()
    }

    pub fn sub_mut(&mut self, id: &str) -> Option<&mut Agent> {
        self.subs.iter_mut().find(|s| s.id == id)
    }

    /// Cross-check hook-derived state against the screen heuristic (`screen`), which Claude Code
    /// has no hook for in some cases (e.g. rejecting a permission prompt with Esc, or interrupting).
    /// Call every ~300ms. Returns true if something was corrected.
    pub fn reconcile(&mut self, screen: Option<crate::claude::ClaudeState>) -> bool {
        use crate::claude::ClaudeState as C;
        let Some(screen) = screen else { return false };
        let mut changed = false;

        let any_waiting = self.main.state == AgentState::Waiting || self.subs.iter().any(|a| a.state == AgentState::Waiting);
        if any_waiting && screen != C::Waiting {
            self.waiting_mismatch = self.waiting_mismatch.saturating_add(1);
        } else {
            self.waiting_mismatch = 0;
        }
        if self.waiting_mismatch >= 3 {
            let next = if screen == C::Working { AgentState::Working } else { AgentState::Idle };
            if self.main.state == AgentState::Waiting {
                self.main.set_state(next);
                self.main.tool = None;
                self.main.tool_detail = None;
            }
            for a in self.subs.iter_mut().filter(|a| a.state == AgentState::Waiting) {
                a.set_state(AgentState::Working);
            }
            self.waiting_mismatch = 0;
            changed = true;
        }

        // Hooks say the orchestrator is working, but the screen has shown an idle prompt for a while
        // (e.g. interrupted with Esc) and no subagents are running.
        if self.main.state == AgentState::Working && self.active_subs() == 0 && screen == C::Idle {
            self.working_mismatch = self.working_mismatch.saturating_add(1);
        } else {
            self.working_mismatch = 0;
        }
        if self.working_mismatch >= 13 {
            self.main.set_state(AgentState::Idle);
            self.main.tool = None;
            self.main.tool_detail = None;
            self.working_mismatch = 0;
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::ClaudeState as C;

    #[test]
    fn stale_waiting_clears_after_prompt_disappears() {
        let mut s = Session::new("s", "C:\\p");
        s.main.set_state(AgentState::Waiting);
        // Prompt still on screen: stays waiting.
        for _ in 0..10 {
            assert!(!s.reconcile(Some(C::Waiting)));
        }
        assert_eq!(s.main.state, AgentState::Waiting);
        // Prompt gone (user pressed Esc): clears after a few checks, not instantly.
        assert!(!s.reconcile(Some(C::Idle)));
        assert!(!s.reconcile(Some(C::Idle)));
        assert!(s.reconcile(Some(C::Idle)));
        assert_eq!(s.main.state, AgentState::Idle);
    }

    #[test]
    fn waiting_resumes_work_if_screen_shows_activity() {
        let mut s = Session::new("s", "C:\\p");
        s.main.set_state(AgentState::Waiting);
        for _ in 0..3 {
            s.reconcile(Some(C::Working));
        }
        assert_eq!(s.main.state, AgentState::Working);
    }

    #[test]
    fn interrupted_work_goes_idle_but_busy_subagents_keep_it_working() {
        let mut s = Session::new("s", "C:\\p");
        s.main.set_state(AgentState::Working);
        for _ in 0..12 {
            s.reconcile(Some(C::Idle));
        }
        assert_eq!(s.main.state, AgentState::Working, "needs a sustained mismatch");
        s.reconcile(Some(C::Idle));
        assert_eq!(s.main.state, AgentState::Idle);

        let mut s = Session::new("s", "C:\\p");
        s.main.set_state(AgentState::Working);
        s.subs.push(Agent::new("a", "Explore", "x"));
        s.subs[0].set_state(AgentState::Working);
        for _ in 0..40 {
            s.reconcile(Some(C::Idle));
        }
        assert_eq!(s.main.state, AgentState::Working);
    }

    #[test]
    fn no_screen_info_changes_nothing() {
        let mut s = Session::new("s", "C:\\p");
        s.main.set_state(AgentState::Waiting);
        for _ in 0..20 {
            assert!(!s.reconcile(None));
        }
        assert_eq!(s.main.state, AgentState::Waiting);
    }
}

fn scan_model(a: &mut Agent, path: &std::path::Path) {
    let Ok(len) = std::fs::metadata(path).map(|m| m.len()) else { return };
    if len < a.model_scan {
        a.model_scan = 0; // file was replaced
    }
    if len == a.model_scan {
        return;
    }
    // Start a little before where we stopped, in case a key straddled the old end.
    let from = a.model_scan.saturating_sub(64).max(len.saturating_sub(4 * 1024 * 1024));
    if let Some(m) = last_model(path, from) {
        a.model = Some(m);
    }
    a.model_scan = len;
}

/// The last `"model":"claude-..."` in a transcript from byte `from` on (assistant messages carry it).
fn last_model(path: &std::path::Path, from: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let key = "\"model\":\"";
    let mut end = text.len();
    while let Some(i) = text[..end].rfind(key) {
        let rest = &text[i + key.len()..];
        let m = &rest[..rest.find('"')?];
        if m.starts_with("claude-") {
            return Some(m.to_string());
        }
        end = i; // skip "<synthetic>" and anything else that isn't a real model
    }
    None
}

/// "claude-opus-5-5" -> "Opus 5.5", "claude-sonnet-4-5-20250929" -> "Sonnet 4.5". Unknown shapes pass through.
pub fn model_label(id: &str) -> String {
    let Some(rest) = id.strip_prefix("claude-") else { return id.to_string() };
    let mut parts = rest.split('-').filter(|p| !(p.len() == 8 && p.chars().all(|c| c.is_ascii_digit())));
    let Some(family) = parts.next() else { return id.to_string() };
    let version: Vec<&str> = parts.collect();
    if family.is_empty() || version.iter().any(|v| !v.chars().all(|c| c.is_ascii_digit())) {
        return id.to_string();
    }
    let mut name = family[..1].to_uppercase() + &family[1..];
    if !version.is_empty() {
        name.push(' ');
        name.push_str(&version.join("."));
    }
    name
}

#[cfg(test)]
mod model_tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(model_label("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_label("claude-sonnet-4-5-20250929"), "Sonnet 4.5");
        assert_eq!(model_label("claude-fable-5-2"), "Fable 5.2");
        assert_eq!(model_label("claude-haiku-5-5"), "Haiku 5.5");
        assert_eq!(model_label("gpt-x"), "gpt-x");
    }

    #[test]
    fn reads_last_real_model_from_transcript() {
        let dir = std::env::temp_dir().join(format!("scuttle-model-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("s1").join("subagents")).unwrap();
        let main = dir.join("s1.jsonl");
        std::fs::write(&main, "{\"message\":{\"model\":\"claude-opus-5-5\"}}\n{\"message\":{\"model\":\"claude-sonnet-5-5\"}}\n{\"message\":{\"model\":\"<synthetic>\"}}\n").unwrap();
        std::fs::write(dir.join("s1").join("subagents").join("agent-a1.jsonl"), "{\"message\":{\"model\":\"claude-haiku-5-5\"}}\n").unwrap();
        let mut s = Session::new("s", "");
        s.transcript = main.to_string_lossy().into_owned();
        s.subs.push(Agent::new("a1", "Explore", ""));
        s.refresh_models();
        assert_eq!(s.main.model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(s.subs[0].model.as_deref(), Some("claude-haiku-5-5"));
        // Lots of model-less records after the last reply (the case that a fixed tail window missed),
        // then a reply on another model: only the new bytes are read, and the switch is picked up.
        let filler = "{\"type\":\"api-request-blob\",\"x\":\"".to_string() + &"z".repeat(200_000) + "\"}\n";
        let mut f = std::fs::OpenOptions::new().append(true).open(&main).unwrap();
        std::io::Write::write_all(&mut f, filler.as_bytes()).unwrap();
        s.refresh_models();
        assert_eq!(s.main.model.as_deref(), Some("claude-sonnet-5-5"));
        std::io::Write::write_all(&mut f, b"{\"message\":{\"model\":\"claude-opus-5-5\"}}\n").unwrap();
        s.refresh_models();
        assert_eq!(s.main.model.as_deref(), Some("claude-opus-5-5"));
        let mut fresh = Session::new("s2", "");
        fresh.transcript = main.to_string_lossy().into_owned();
        std::io::Write::write_all(&mut f, filler.as_bytes()).unwrap();
        fresh.refresh_models();
        assert_eq!(fresh.main.model.as_deref(), Some("claude-opus-5-5"), "first look reaches past large records");
        drop(f);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
