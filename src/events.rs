//! Applies Claude Code hook events to a [`Session`]. Pure logic (no UI), so it can be unit-tested.

use serde_json::Value;

use crate::agents::{Agent, AgentState, Session};

pub fn trunc(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s
    }
}

pub fn tool_detail(name: &str, input: &Value) -> Option<String> {
    let get = |k: &str| input[k].as_str().map(|s| s.to_string());
    let v = match name {
        "Bash" | "PowerShell" => get("command"),
        "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => get("file_path").map(|p| {
            let p = p.replace('\\', "/");
            p.rsplit('/').next().unwrap_or(&p).to_string()
        }),
        "Grep" | "Glob" => get("pattern"),
        "WebFetch" => get("url"),
        "WebSearch" => get("query"),
        "Agent" | "Task" => get("description"),
        _ => None,
    };
    v.map(|s| trunc(&s, 70))
}

pub enum Action {
    OpenFeed(String),
    FeedDone(String),
    Notify(String),
    /// Needs the user right now; the notice disappears once the agent stops waiting.
    Attention(String),
    /// Claude wrote or edited a markdown / HTML file; `new` if this chat had not touched it before.
    DocWritten { path: std::path::PathBuf, new: bool },
}

/// The .md / .html file a successful Write / Edit / MultiEdit produced, from a PostToolUse payload.
/// Relative paths are resolved against the payload's (else the session's) working directory.
/// Claude's own notes (auto-memory and transcripts under `~/.claude/projects`) are not documents for the user.
fn is_claude_bookkeeping(path: &std::path::Path) -> bool {
    let parts: Vec<String> = path.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
    parts.windows(2).any(|w| w[0] == ".claude" && w[1] == "projects")
}

pub fn written_doc(p: &Value, session_cwd: &str) -> Option<std::path::PathBuf> {
    if p["hook_event_name"].as_str() != Some("PostToolUse") || !matches!(p["tool_name"].as_str(), Some("Write" | "Edit" | "MultiEdit")) {
        return None;
    }
    let r = &p["tool_response"];
    let failed = r["success"] == Value::Bool(false)
        || r["is_error"] == Value::Bool(true)
        || r["error"].as_str().is_some_and(|e| !e.is_empty())
        || r.as_str().is_some_and(|t| t.trim_start().starts_with("Error"));
    if failed {
        return None;
    }
    let raw = p["tool_input"]["file_path"].as_str().or(r["filePath"].as_str()).filter(|f| !f.trim().is_empty())?;
    let raw = if cfg!(windows) { raw.trim().replace('/', "\\") } else { raw.trim().to_string() };
    let mut path = std::path::PathBuf::from(raw);
    if !crate::docview::is_doc(&path) || is_claude_bookkeeping(&path) {
        return None;
    }
    if path.is_relative() {
        let cwd = p["cwd"].as_str().filter(|c| !c.is_empty()).unwrap_or(session_cwd);
        if cwd.is_empty() {
            return None;
        }
        path = std::path::Path::new(cwd).join(path);
    }
    Some(path)
}


/// Apply one hook payload to the session; returns UI side-effects for the caller.
pub fn apply(sess: &mut Session, p: &Value) -> Vec<Action> {
    let ev = p["hook_event_name"].as_str().unwrap_or("");
    let agent_id = p["agent_id"].as_str().map(|s| s.to_string());
    let agent_type = p["agent_type"].as_str().unwrap_or("agent").to_string();
    let mut actions: Vec<Action> = Vec::new();
    // Documents count for the chat whichever agent wrote them (even helper agents without a card).
    if let Some(path) = written_doc(p, &sess.cwd) {
        let by = agent_id.as_ref().map(|_| p["agent_type"].as_str().filter(|t| !t.is_empty()).unwrap_or("subagent").to_string());
        let new = sess.note_doc(path.clone(), by);
        actions.push(Action::DocWritten { path, new });
    }
    if let Some(tp) = p["transcript_path"].as_str().filter(|t| !t.is_empty()) {
        sess.transcript = tp.to_string();
    }
    if let Some(m) = p["model"].as_str().filter(|m| !m.is_empty()) {
        if agent_id.is_none() {
            sess.main.model = Some(m.to_string());
        }
    }

        // The agent this event is about (main thread unless it carries an agent_id).
        // Real sessions also emit events for internal helper agents (no agent_type, never started):
        // only a SubagentStart or a typed agent's tool event creates a subagent card.
        let mut created = false;
        if let Some(aid) = &agent_id {
            let typed = !p["agent_type"].as_str().unwrap_or("").is_empty();
            let creates = ev == "SubagentStart" || (typed && matches!(ev, "PreToolUse" | "PostToolUse" | "PermissionRequest"));
            if sess.sub_mut(aid).is_none() {
                if !creates {
                    return actions;
                }
                sess.subs.push(Agent::new(aid, &agent_type, ""));
                created = true;
            }
        }
        if created {
            actions.push(Action::OpenFeed(agent_id.clone().unwrap()));
        }

        match ev {
            "SessionStart" => sess.main.set_state(AgentState::Idle),
            "UserPromptSubmit" => {
                let prompt = p["prompt"].as_str().unwrap_or("");
                // Synthetic wake-ups (e.g. "<task-notification>…") aren't something the user typed.
                let synthetic = prompt.trim_start().starts_with('<');
                if !synthetic {
                    sess.main.brief = trunc(prompt, 90);
                    // A real new request: forget agents that finished during the previous one.
                    sess.subs.retain(|s| s.state != AgentState::Done);
                }
                sess.main.set_state(AgentState::Working);
                sess.main.tool = None;
                sess.main.last_message = None;
            }
            "PreToolUse" | "PermissionRequest" | "PostToolUse" => {
                let name = p["tool_name"].as_str().unwrap_or("").to_string();
                let detail = tool_detail(&name, &p["tool_input"]);
                if ev == "PreToolUse" && (name == "Agent" || name == "Task") {
                    let st = p["tool_input"]["subagent_type"].as_str().unwrap_or("general-purpose").to_string();
                    let desc = detail.clone().unwrap_or_else(|| trunc(p["tool_input"]["prompt"].as_str().unwrap_or(""), 70));
                    sess.pending_briefs.push_back((st, desc));
                }
                let target = match &agent_id {
                    Some(aid) => sess.sub_mut(aid).unwrap(),
                    None => &mut sess.main,
                };
                match ev {
                    "PreToolUse" => {
                        target.set_state(AgentState::Working);
                        target.tool_count += 1;
                        target.push_log(format!("▶ {name}  {}", detail.clone().unwrap_or_default()));
                        target.tool = Some(name);
                        target.tool_detail = detail;
                    }
                    "PermissionRequest" => {
                        target.set_state(AgentState::Waiting);
                        target.push_log(format!("⚠ needs approval: {name} {}", detail.clone().unwrap_or_default()));
                        target.tool = Some(name.clone());
                        target.tool_detail = detail.clone();
                        let who = if target.kind == "orchestrator" { "Claude".to_string() } else { target.kind.clone() };
                        actions.push(Action::Attention(format!("{who} wants to run {name} {}", detail.unwrap_or_default())));
                    }
                    _ => {
                        // Tool finished (or approved): back to work.
                        target.set_state(AgentState::Working);
                        target.tool = None;
                        target.tool_detail = None;
                    }
                }
            }
            "SubagentStart" => {
                let aid = agent_id.clone().unwrap_or_default();
                let st = agent_type.clone();
                let brief = match sess.pending_briefs.iter().position(|(t, _)| *t == st) {
                    Some(i) => sess.pending_briefs.remove(i).map(|b| b.1),
                    None => sess.pending_briefs.pop_front().map(|b| b.1),
                }
                .unwrap_or_default();
                if let Some(a) = sess.sub_mut(&aid) {
                    a.kind = st;
                    if a.brief.is_empty() {
                        a.brief = brief;
                    }
                    a.set_state(AgentState::Working);
                }
                if !created {
                    actions.push(Action::OpenFeed(aid));
                }
            }
            "SubagentStop" => {
                let aid = agent_id.clone().unwrap_or_default();
                let msg = p["last_assistant_message"].as_str().map(|m| trunc(m, 160));
                if let Some(a) = sess.sub_mut(&aid) {
                    a.set_state(AgentState::Done);
                    a.tool = None;
                    a.tool_detail = None;
                    a.push_log(format!("✔ {}", msg.clone().unwrap_or_else(|| "finished".into())));
                    a.last_message = msg;
                }
                actions.push(Action::FeedDone(aid));
            }
            "Notification" => {
                let nt = p["notification_type"].as_str().unwrap_or("");
                let msg = p["message"].as_str().unwrap_or("").to_string();
                match nt {
                    "idle_prompt" => sess.main.set_state(AgentState::Idle),
                    "permission_prompt" | "agent_needs_input" | "elicitation_dialog" => {
                        let target = match &agent_id {
                            Some(aid) => sess.sub_mut(aid).unwrap(),
                            None => &mut sess.main,
                        };
                        target.set_state(AgentState::Waiting);
                        actions.push(Action::Attention(msg));
                    }
                    _ => actions.push(Action::Notify(msg)),
                }
            }
            "Interrupt" => {
                sess.main.set_state(AgentState::Idle);
                sess.main.tool = None;
                sess.main.tool_detail = None;
            }
            "PermissionDenied" => {
                let target = match &agent_id {
                    Some(aid) => sess.sub_mut(aid).unwrap(),
                    None => &mut sess.main,
                };
                target.set_state(AgentState::Working);
                target.tool = None;
                target.tool_detail = None;
            }
            "Stop" => {
                sess.main.set_state(AgentState::Idle);
                sess.main.tool = None;
                sess.main.tool_detail = None;
                if let Some(m) = p["last_assistant_message"].as_str() {
                    sess.main.last_message = Some(trunc(m, 160));
                }
            }
            _ => {}
        }

    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The tests' Windows paths, as they would be on this system ("C:\\proj\\a.md" -> "/proj/a.md").
    fn native(p: &str) -> String {
        if cfg!(windows) { p.to_string() } else { p.replace('\\', "/").trim_start_matches("C:").trim_start_matches("D:").to_string() }
    }

    fn sess() -> Session {
        Session::new("s", &native("C:\\proj"))
    }

    fn ev(name: &str, extra: Value) -> Value {
        let mut v = json!({ "hook_event_name": name, "session_id": "s" });
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }
        v
    }

    fn launch_two(s: &mut Session) {
        apply(s, &ev("UserPromptSubmit", json!({"prompt": "do it"})));
        for d in ["count rust files", "count toml files"] {
            apply(s, &ev("PreToolUse", json!({"tool_name":"Agent","tool_input":{"subagent_type":"Explore","description":d}})));
        }
        apply(s, &ev("SubagentStart", json!({"agent_id":"a1","agent_type":"Explore"})));
        apply(s, &ev("SubagentStart", json!({"agent_id":"a2","agent_type":"Explore"})));
    }

    #[test]
    fn briefs_come_from_agent_tool_descriptions_in_order() {
        let mut s = sess();
        launch_two(&mut s);
        assert_eq!(s.subs.len(), 2);
        assert_eq!(s.subs[0].brief, "count rust files");
        assert_eq!(s.subs[1].brief, "count toml files");
        assert!(s.subs.iter().all(|a| a.state == AgentState::Working));
    }

    #[test]
    fn subagent_start_requests_a_feed() {
        let mut s = sess();
        let acts = apply(&mut s, &ev("SubagentStart", json!({"agent_id":"a1","agent_type":"Explore"})));
        assert!(matches!(acts.as_slice(), [Action::OpenFeed(id)] if id == "a1"));
    }

    #[test]
    fn untyped_internal_agent_events_are_ignored() {
        // Real sessions emit SubagentStop for helper agents that never started.
        let mut s = sess();
        launch_two(&mut s);
        let acts = apply(&mut s, &ev("SubagentStop", json!({"agent_id":"zzz"})));
        assert!(acts.is_empty());
        assert_eq!(s.subs.len(), 2);
        let acts = apply(&mut s, &ev("PreToolUse", json!({"agent_id":"zzz","tool_name":"Bash","tool_input":{}})));
        assert!(acts.is_empty());
        assert_eq!(s.subs.len(), 2);
    }

    #[test]
    fn tool_calls_are_attributed_to_the_right_agent() {
        let mut s = sess();
        launch_two(&mut s);
        apply(&mut s, &ev("PreToolUse", json!({"agent_id":"a2","agent_type":"Explore","tool_name":"Bash","tool_input":{"command":"ls -la"}})));
        assert_eq!(s.subs[1].tool_count, 1);
        assert_eq!(s.subs[1].tool_detail.as_deref(), Some("ls -la"));
        assert_eq!(s.subs[0].tool_count, 0);
        assert_eq!(s.main.tool_count, 2); // the two Agent calls
        apply(&mut s, &ev("PostToolUse", json!({"agent_id":"a2","agent_type":"Explore","tool_name":"Bash","tool_input":{}})));
        assert!(s.subs[1].tool.is_none());
    }

    #[test]
    fn main_stop_does_not_finish_background_agents() {
        let mut s = sess();
        launch_two(&mut s);
        apply(&mut s, &ev("Stop", json!({})));
        assert_eq!(s.main.state, AgentState::Idle);
        assert_eq!(s.active_subs(), 2);
        apply(&mut s, &ev("SubagentStop", json!({"agent_id":"a1","agent_type":"Explore","last_assistant_message":"10 files"})));
        assert_eq!(s.active_subs(), 1);
        assert_eq!(s.subs[0].state, AgentState::Done);
        assert_eq!(s.subs[0].last_message.as_deref(), Some("10 files"));
    }

    #[test]
    fn synthetic_wakeup_prompts_keep_finished_agents_but_real_prompts_clear_them() {
        let mut s = sess();
        launch_two(&mut s);
        apply(&mut s, &ev("SubagentStop", json!({"agent_id":"a1","agent_type":"Explore"})));
        apply(&mut s, &ev("UserPromptSubmit", json!({"prompt":"<task-notification>agent finished</task-notification>"})));
        assert_eq!(s.subs.len(), 2, "finished agents must survive synthetic wake-ups");
        assert_eq!(s.main.brief, "do it", "brief must not be replaced by synthetic text");
        apply(&mut s, &ev("UserPromptSubmit", json!({"prompt":"next question"})));
        assert_eq!(s.subs.len(), 1, "a real prompt forgets finished agents");
        assert_eq!(s.main.brief, "next question");
    }

    #[test]
    fn permission_request_waits_then_work_resumes() {
        let mut s = sess();
        launch_two(&mut s);
        let acts = apply(&mut s, &ev("PermissionRequest", json!({"agent_id":"a1","agent_type":"Explore","tool_name":"Bash","tool_input":{"command":"rm -rf x"}})));
        assert_eq!(s.subs[0].state, AgentState::Waiting);
        assert!(acts.iter().any(|a| matches!(a, Action::Attention(t) if t.contains("rm -rf x") && t.starts_with("Explore"))));
        apply(&mut s, &ev("PostToolUse", json!({"agent_id":"a1","agent_type":"Explore","tool_name":"Bash","tool_input":{}})));
        assert_eq!(s.subs[0].state, AgentState::Working);
    }

    #[test]
    fn notifications_set_idle_or_waiting() {
        let mut s = sess();
        apply(&mut s, &ev("UserPromptSubmit", json!({"prompt":"x"})));
        apply(&mut s, &ev("Notification", json!({"notification_type":"permission_prompt","message":"Claude needs your permission"})));
        assert_eq!(s.main.state, AgentState::Waiting);
        apply(&mut s, &ev("Notification", json!({"notification_type":"idle_prompt","message":"waiting"})));
        assert_eq!(s.main.state, AgentState::Idle);
    }

    #[test]
    fn tool_detail_shortens_paths_and_text() {
        assert_eq!(tool_detail("Read", &json!({"file_path":"C:\\a\\b\\c.rs"})).as_deref(), Some("c.rs"));
        let long = "x".repeat(200);
        let d = tool_detail("Bash", &json!({"command": long})).unwrap();
        assert!(d.chars().count() <= 71 && d.ends_with('…'));
        assert!(tool_detail("Unknown", &json!({})).is_none());
    }
    fn wrote(tool: &str, path: &str, extra: Value) -> Value {
        let mut v = ev("PostToolUse", json!({"tool_name": tool, "tool_input": {"file_path": native(path)}}));
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }
        v
    }

    fn doc_names(s: &Session) -> Vec<String> {
        s.docs.iter().map(|d| d.path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn docs_are_collected_from_successful_writes_and_edits_only() {
        let mut s = sess();
        apply(&mut s, &wrote("Write", "C:\\proj\\report.md", json!({})));
        apply(&mut s, &wrote("Edit", "C:\\proj\\page.HTML", json!({})));
        apply(&mut s, &wrote("MultiEdit", "C:\\proj\\notes.markdown", json!({})));
        // Not documents, not writing tools, or not finished.
        apply(&mut s, &wrote("Write", "C:\\proj\\main.rs", json!({})));
        apply(&mut s, &wrote("Read", "C:\\proj\\other.md", json!({})));
        apply(&mut s, &ev("PreToolUse", json!({"tool_name":"Write","tool_input":{"file_path":"C:\\proj\\pending.md"}})));
        // Failures reported in the payload.
        apply(&mut s, &wrote("Write", "C:\\proj\\f1.md", json!({"tool_response": {"success": false}})));
        apply(&mut s, &wrote("Edit", "C:\\proj\\f2.md", json!({"tool_response": {"error": "String to replace not found"}})));
        apply(&mut s, &wrote("Edit", "C:\\proj\\f3.md", json!({"tool_response": "Error: file has not been read yet"})));
        // Claude's auto-memory is bookkeeping, not a document (but a repo's .claude docs are fine).
        apply(&mut s, &wrote("Edit", "C:\\Users\\me\\.claude\\projects\\C--proj\\memory\\MEMORY.md", json!({})));
        assert_eq!(doc_names(&s), ["notes.markdown", "page.HTML", "report.md"]);
        assert_eq!(s.docs_unseen(), 3);
    }

    #[test]
    fn only_claudes_own_memory_is_left_out() {
        let p = |s: &str| std::path::PathBuf::from(native(s));
        assert!(is_claude_bookkeeping(&p("C:\\Users\\me\\.claude\\projects\\x\\memory\\notes.md")));
        assert!(!is_claude_bookkeeping(&p("C:\\Users\\me\\.claude\\plans\\plan.md")));
        assert!(!is_claude_bookkeeping(&p("C:\\proj\\.claude\\agents\\reviewer.md")));
        assert!(!is_claude_bookkeeping(&p("C:\\proj\\projects\\readme.md")));
    }

    #[test]
    fn docs_dedupe_by_path_and_an_edit_moves_to_the_top() {
        let mut s = sess();
        let acts = apply(&mut s, &wrote("Write", "C:\\proj\\a.md", json!({})));
        assert!(matches!(acts.as_slice(), [Action::DocWritten { new: true, .. }]));
        apply(&mut s, &wrote("Write", "C:\\proj\\b.md", json!({})));
        s.mark_docs_seen();
        // Same file, other spelling (case, slashes): one entry, back on top and unseen again.
        let acts = apply(&mut s, &wrote("Edit", if cfg!(windows) { "c:/PROJ/a.md" } else { "/proj/a.md" }, json!({})));
        assert!(matches!(acts.as_slice(), [Action::DocWritten { new: false, .. }]));
        assert_eq!(s.docs.len(), 2);
        assert_eq!(doc_names(&s), ["a.md", "b.md"]);
        assert!(s.docs[0].unseen && !s.docs[1].unseen);
    }

    #[test]
    fn docs_are_capped_most_recent_first() {
        let mut s = sess();
        for i in 0..(crate::agents::DOCS_CAP + 5) {
            apply(&mut s, &wrote("Write", &format!("C:\\proj\\d{i}.md"), json!({})));
        }
        assert_eq!(s.docs.len(), crate::agents::DOCS_CAP);
        assert_eq!(doc_names(&s)[0], format!("d{}.md", crate::agents::DOCS_CAP + 4));
        assert_eq!(doc_names(&s).last().unwrap(), "d5.md");
    }

    #[test]
    fn relative_doc_paths_resolve_against_the_working_directory() {
        let mut s = sess();
        apply(&mut s, &wrote("Write", "docs/plan.md", json!({})));
        apply(&mut s, &wrote("Write", "out.html", json!({"cwd": native("D:\\other")})));
        assert_eq!(s.docs[1].path, std::path::PathBuf::from(native("C:\\proj\\docs\\plan.md")));
        assert_eq!(s.docs[0].path, std::path::PathBuf::from(native("D:\\other\\out.html")));
    }

    #[test]
    fn docs_written_by_subagents_belong_to_the_chat_and_name_the_agent() {
        let mut s = sess();
        launch_two(&mut s);
        apply(&mut s, &wrote("Write", "C:\\proj\\findings.md", json!({"agent_id":"a1","agent_type":"Explore"})));
        // A helper agent without a card still produced a file in this chat.
        let acts = apply(&mut s, &wrote("Write", "C:\\proj\\helper.md", json!({"agent_id":"zzz"})));
        assert!(matches!(acts.as_slice(), [Action::DocWritten { new: true, .. }]));
        apply(&mut s, &wrote("Write", "C:\\proj\\summary.md", json!({})));
        assert_eq!(doc_names(&s), ["summary.md", "helper.md", "findings.md"]);
        assert_eq!(s.docs[2].by.as_deref(), Some("Explore"));
        assert_eq!(s.docs[1].by.as_deref(), Some("subagent"));
        assert_eq!(s.docs[0].by, None);
        assert_eq!(s.subs.len(), 2, "no card for the helper agent");
    }

    #[test]
    fn replayed_history_rebuilds_the_list_without_new_highlights() {
        // What the window does on attach: replay every past event, then mark the rebuilt list as seen.
        let history = [
            ev("SessionStart", json!({})),
            wrote("Write", "C:\\proj\\a.md", json!({})),
            wrote("Write", "C:\\proj\\b.html", json!({})),
            wrote("Edit", "C:\\proj\\a.md", json!({})),
        ];
        let mut s = sess();
        for p in &history {
            apply(&mut s, p);
        }
        s.mark_docs_seen();
        assert_eq!(doc_names(&s), ["a.md", "b.html"]);
        assert_eq!(s.docs_unseen(), 0);
        // Live events after the replay highlight again.
        apply(&mut s, &wrote("Edit", "C:\\proj\\b.html", json!({})));
        assert_eq!(s.docs_unseen(), 1);
        s.mark_doc_seen(std::path::Path::new(if cfg!(windows) { "C:/proj/B.html" } else { "/proj/b.html" }));
        assert_eq!(s.docs_unseen(), 0);
    }
}
