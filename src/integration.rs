//! Glue that makes Claude Code aware of scuttle and feeds its hook events back to us.
//!
//! The daemon creates a per-run directory (under the scuttle home) containing:
//!   settings.json  – hooks (passed to `claude --settings`), each forwards its payload to `scut hook`
//!   prompt.md      – appended system prompt telling Claude how it can use the terminal
//!   init.ps1       – defines a `claude` function in our PowerShell panes that adds the flags above
//!   events/<pane>.jsonl, ctl.jsonl – written by `scut`; the window tails them (and replays events on attach)

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

pub struct Integration {
    pub dir: PathBuf,
    pub ct_available: bool,
    offsets: HashMap<PathBuf, u64>,
    /// The daemon owns (and deletes) the directory; a window only reads it.
    owner: bool,
    /// `refresh_assets` could not replace scut.exe (in use): try once more at this time.
    retry_at: Option<Instant>,
}

const HOOK_EVENTS: [&str; 12] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "SubagentStart",
    "SubagentStop",
    "Notification",
    "Stop",
    "SessionEnd",
    "Interrupt",
    "PermissionDenied",
];

const PROMPT: &str = r#"# You are running inside scuttle

You are in a terminal ("scuttle") built for Claude Code. The user sees a live overview of you and every
subagent you spawn: an animated card per agent with a one-line brief, current tool and status.

How to work well here:
- When you call the Agent (Task) tool, always give a short, specific `description` (under ~8 words). It is shown
  verbatim as that subagent's brief on its card, and each subagent also gets its own live feed window beside this pane.
- Prefer launching independent subagents in parallel for independent work; the user can watch them all at once.
- The `scut` command is on your PATH inside this terminal. Via Bash you can:
    scut ctl run --name <label> <command...>   open a side pane running a long-lived command (dev server, tests --watch, log tail)
    scut ctl split [h|v] [command...]          open another pane next to this one
    scut ctl notify "<message>"                raise a notification in the user's overview (use when you finish long work or need a decision)
    scut ctl title "<text>"                    rename this pane
    scut open <file>                           show a file in a pane beside you (the user can pop it out): markdown / HTML
                                               rendered, code and text files (.rs .py .ts .json .log …) with line numbers and highlighting
  Prefer `scut ctl run` over backgrounding processes inside Bash when the user would want to watch the output.
  To show the user a document or a source file, use `scut open`, not a pager such as `less` (there is none on Windows).
- Keep the chat output concise; the overview already shows what each agent is doing.
"#;

/// Hooks file passed to `claude --settings`: every event is forwarded to `scut hook`.
fn settings_json(ct: &Path) -> String {
    let hook_cmd = format!("\"{}\" hook", ct.to_string_lossy().replace('\\', "/"));
    let mut hooks = serde_json::Map::new();
    for ev in HOOK_EVENTS {
        hooks.insert(
            ev.to_string(),
            serde_json::json!([{ "hooks": [{ "type": "command", "command": hook_cmd, "async": true, "timeout": 10 }] }]),
        );
    }
    serde_json::to_string_pretty(&serde_json::json!({ "hooks": hooks })).unwrap()
}

/// Dot-sourced by every shell pane. Its first line puts `bin_dir` (scut.exe) on PATH; `bin_dir_from_init` reads it back.
fn init_script(dir: &Path, bin_dir: &Path) -> String {
    format!(
        r#"$env:PATH = '{ct_dir};' + $env:PATH
function claude {{
  $real = (Get-Command claude -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
  if (-not $real) {{ Write-Error 'claude executable not found on PATH'; return }}
  $subs = 'accept-program','agents','attach','auth','auto-mode','doctor','gateway','import','install','logs','mcp','plugin','plugins','purge','respawn','rm','setup-token','stop','kill','ultrareview','update','upgrade'
  if ($args.Count -gt 0 -and $subs -contains $args[0]) {{ & $real @args; return }}
  & $real --settings '{settings}' --append-system-prompt-file '{prompt}' @args
}}
# Report the working directory at every prompt, so the overview can show the git tree of wherever you are.
if (-not $global:__ct_prompt) {{
  $global:__ct_prompt = $function:prompt
  function global:prompt {{
    try {{ if ((Get-Location).Provider.Name -eq 'FileSystem') {{ [IO.File]::WriteAllText('{cwd}\' + $env:SCUTTLE_PANE + '.txt', (Get-Location).ProviderPath) }} }} catch {{}}
    if ($global:__ct_prompt) {{ & $global:__ct_prompt }} else {{ 'PS ' + (Get-Location) + '> ' }}
  }}
}}
"#,
        ct_dir = bin_dir.to_string_lossy(),
        settings = dir.join("settings.json").display(),
        prompt = dir.join("prompt.md").display(),
        cwd = dir.join("cwd").display(),
    )
}

/// The daemon's bin dir as recorded in its init.ps1 (same format since v0.1.0, so this also works for daemons that
/// predate this code and never told the window where they run from).
fn bin_dir_from_init(script: &str) -> Option<PathBuf> {
    let rest = script.lines().next()?.strip_prefix("$env:PATH = '")?;
    let dir = &rest[..rest.find(";'")?];
    (!dir.is_empty()).then(|| PathBuf::from(dir))
}

/// Write `content` unless the file already holds exactly that; returns whether it wrote. Replaces via a temp file
/// and rename so a shell starting at the same moment never sources a half-written script.
fn write_if_changed(path: &Path, content: &[u8]) -> std::io::Result<bool> {
    if fs::read(path).is_ok_and(|old| old == content) {
        return Ok(false);
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, content)?;
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        fs::write(path, content)?;
    }
    Ok(true)
}

fn same_content(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) else { return false };
    // Sizes first; otherwise compare bytes (once per attach, and scut.exe is small).
    ma.len() == mb.len() && matches!((fs::read(a), fs::read(b)), (Ok(x), Ok(y)) if x == y)
}

/// Replace `dst` with `src` if they differ. A running exe (a hook firing right now) can't be overwritten but can be
/// renamed: move it aside to `<name>.old-<n>` (removed by `sweep_aside` once no longer in use) and copy again.
fn update_file(src: &Path, dst: &Path) -> std::io::Result<bool> {
    if same_content(src, dst) {
        return Ok(false);
    }
    if fs::copy(src, dst).is_ok() {
        return Ok(true);
    }
    let name = dst.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let aside = (0..100)
        .map(|n| dst.with_file_name(format!("{name}.old-{n}")))
        .find(|p| !p.exists())
        .ok_or_else(|| std::io::Error::other("too many old copies"))?;
    fs::rename(dst, &aside)?;
    match fs::copy(src, dst) {
        Ok(_) => Ok(true),
        Err(e) => {
            let _ = fs::rename(&aside, dst);
            Err(e)
        }
    }
}

/// Delete `<name>.old-<n>` files left by `update_file` (those still running stay until next time).
fn sweep_aside(dst: &Path) {
    let (Some(dir), Some(name)) = (dst.parent(), dst.file_name()) else { return };
    let prefix = format!("{}.old-", name.to_string_lossy());
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = fs::remove_file(e.path());
        }
    }
}

fn own_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// Bring a daemon's run dir and scut.exe up to this window's version. `src_dir` holds this window's own scut.exe.
/// Returns false if scut.exe needs another try.
fn refresh(dir: &Path, src_dir: Option<&Path>) -> bool {
    let _ = write_if_changed(&dir.join("prompt.md"), PROMPT.as_bytes());
    let Some(bin_dir) = fs::read_to_string(dir.join("init.ps1")).ok().as_deref().and_then(bin_dir_from_init) else { return true };
    let ct = bin_dir.join("scut.exe");
    let _ = write_if_changed(&dir.join("settings.json"), settings_json(&ct).as_bytes());
    let _ = write_if_changed(&dir.join("init.ps1"), init_script(dir, &bin_dir).as_bytes());
    let Some(src) = src_dir.map(|d| d.join("scut.exe")).filter(|s| s.is_file()) else { return true };
    // Dev runs start the daemon from the build dir itself; never copy a file onto itself.
    let same_path = matches!((fs::canonicalize(&src), fs::canonicalize(&ct)), (Ok(a), Ok(b)) if a == b);
    if same_path || !ct.is_file() {
        return true;
    }
    sweep_aside(&ct);
    update_file(&src, &ct).is_ok()
}

impl Integration {
    /// `bin_dir` holds `scut.exe`.
    pub fn setup(bin_dir: PathBuf) -> Self {
        let root = crate::proto::base_dir().join("run");
        // Sweep run directories left behind by crashed or killed instances (older than a day).
        if let Ok(rd) = fs::read_dir(&root) {
            for e in rd.flatten() {
                let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map_or(false, |d| d.as_secs() > 86_400);
                if old {
                    let _ = fs::remove_dir_all(e.path());
                }
            }
        }
        let dir = root.join(std::process::id().to_string());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(dir.join("events"));
        let _ = fs::create_dir_all(dir.join("cwd"));

        let ct = bin_dir.join("scut.exe");
        let ct_available = ct.is_file();
        let _ = fs::write(dir.join("settings.json"), settings_json(&ct));
        let _ = fs::write(dir.join("prompt.md"), PROMPT);
        let _ = fs::write(dir.join("init.ps1"), init_script(&dir, &bin_dir));

        Self { dir, ct_available, offsets: HashMap::new(), owner: true, retry_at: None }
    }

    /// Attach to a daemon-owned directory. Hook events are replayed from the start (to rebuild agent state);
    /// old `scut ctl` commands are skipped so that past splits are not re-executed.
    pub fn attach(dir: PathBuf) -> Self {
        let mut offsets = HashMap::new();
        let ctl = dir.join("ctl.jsonl");
        if let Ok(m) = fs::metadata(&ctl) {
            offsets.insert(ctl, m.len());
        }
        Self { dir, ct_available: true, offsets, owner: false, retry_at: None }
    }

    /// The in-place updater replaces the window but keeps the daemon (and its sessions) running, so a daemon can be
    /// older than the window attaching to it. Bring its files up to this version: prompt.md, settings.json and
    /// init.ps1 in the run dir, and scut.exe in its bin dir (never its own running scuttle.exe). Shells already running
    /// keep what they sourced, but they read prompt.md / settings.json afresh at every `claude` launch, and new shells
    /// get the new init.ps1. Once at attach; if scut.exe is busy, once more a little later from `poll`.
    pub fn refresh_assets(&mut self) {
        if self.owner || self.dir.as_os_str().is_empty() || !self.dir.is_dir() {
            return;
        }
        if !refresh(&self.dir, own_dir().as_deref()) {
            self.retry_at = Some(Instant::now() + Duration::from_secs(15));
        }
    }

    pub fn env_for(&self, pane: u64) -> Vec<(String, String)> {
        vec![
            ("SCUTTLE".into(), "1".into()),
            ("SCUTTLE_PANE".into(), pane.to_string()),
            ("SCUTTLE_DIR".into(), self.dir.to_string_lossy().to_string()),
        ]
    }

    pub fn init_stmt(&self) -> String {
        format!(". '{}'", self.dir.join("init.ps1").display())
    }

    fn read_new_lines(&mut self, path: &Path) -> Vec<String> {
        let Ok(mut f) = fs::File::open(path) else { return vec![] };
        let off = self.offsets.entry(path.to_path_buf()).or_insert(0);
        if f.seek(SeekFrom::Start(*off)).is_err() {
            return vec![];
        }
        let mut buf = Vec::new();
        let _ = f.read_to_end(&mut buf);
        let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else { return vec![] };
        *off += last_nl as u64 + 1;
        String::from_utf8_lossy(&buf[..last_nl])
            .lines()
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty())
            .collect()
    }

    /// Returns (hook events, control commands) as (pane id, json).
    pub fn poll(&mut self) -> (Vec<(u64, Value)>, Vec<(u64, Value)>) {
        if self.retry_at.is_some_and(|t| Instant::now() >= t) {
            self.retry_at = None;
            refresh(&self.dir, own_dir().as_deref());
        }
        let mut events = Vec::new();
        if let Ok(rd) = fs::read_dir(self.dir.join("events")) {
            let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            files.sort();
            for f in files {
                for line in self.read_new_lines(&f) {
                    if let Ok(v) = serde_json::from_str::<Value>(&line) {
                        let pane = v["pane"].as_u64().unwrap_or(0);
                        events.push((pane, v["p"].clone()));
                    }
                }
            }
        }
        let mut ctl = Vec::new();
        for line in self.read_new_lines(&self.dir.join("ctl.jsonl")) {
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                ctl.push((v["pane"].as_u64().unwrap_or(0), v));
            }
        }
        (events, ctl)
    }
}

impl Integration {
    pub fn cleanup(&self) {
        if self.owner {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

impl Drop for Integration {
    fn drop(&mut self) {
        self.cleanup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("scuttle-integ-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn write_if_changed_only_writes_differences() {
        let d = tmp("write");
        let f = d.join("prompt.md");
        assert!(write_if_changed(&f, b"one").unwrap());
        assert!(!write_if_changed(&f, b"one").unwrap());
        assert!(write_if_changed(&f, b"two").unwrap());
        assert_eq!(fs::read(&f).unwrap(), b"two");
        assert!(!d.join("prompt.tmp").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn bin_dir_round_trips_through_init_script() {
        let bin = PathBuf::from(r"C:\Users\x\AppData\Local\scuttle\bin");
        let script = init_script(Path::new(r"C:\run\42"), &bin);
        assert_eq!(bin_dir_from_init(&script), Some(bin));
        assert_eq!(bin_dir_from_init("Write-Host hi"), None);
        assert_eq!(bin_dir_from_init(""), None);
    }

    #[test]
    fn refresh_updates_stale_daemon_files() {
        let d = tmp("refresh");
        let (run, bin, src) = (d.join("run"), d.join("bin"), d.join("src"));
        for p in [&run, &bin, &src] {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(run.join("prompt.md"), "old prompt").unwrap();
        fs::write(run.join("init.ps1"), init_script(&run, &bin)).unwrap();
        fs::write(run.join("settings.json"), "{}").unwrap();
        fs::write(bin.join("scut.exe"), "old scut").unwrap();
        fs::write(bin.join("scut.exe.old-0"), "left over").unwrap();
        fs::write(bin.join("scuttle.exe"), "running daemon").unwrap();
        fs::write(src.join("scut.exe"), "new scut").unwrap();
        fs::write(src.join("scuttle.exe"), "new window").unwrap();

        assert!(refresh(&run, Some(&src)));
        assert_eq!(fs::read_to_string(run.join("prompt.md")).unwrap(), PROMPT);
        assert!(fs::read_to_string(run.join("prompt.md")).unwrap().contains("scut open"));
        assert_eq!(fs::read_to_string(run.join("settings.json")).unwrap(), settings_json(&bin.join("scut.exe")));
        assert_eq!(fs::read_to_string(bin.join("scut.exe")).unwrap(), "new scut");
        assert_eq!(fs::read_to_string(bin.join("scuttle.exe")).unwrap(), "running daemon");
        assert!(!bin.join("scut.exe.old-0").exists());
        // Up to date: nothing to do, still fine.
        assert!(refresh(&run, Some(&src)));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn update_file_moves_a_busy_target_aside() {
        let d = tmp("busy");
        let (src, dst) = (d.join("new.exe"), d.join("scut.exe"));
        fs::write(&src, "new").unwrap();
        fs::write(&dst, "old").unwrap();
        // An open handle without delete sharing blocks overwriting; a running exe blocks it the same way but still
        // allows renaming, so emulate that with FILE_SHARE_READ | FILE_SHARE_DELETE.
        use std::os::windows::fs::OpenOptionsExt;
        let busy = fs::OpenOptions::new().read(true).share_mode(0x1 | 0x4).open(&dst).unwrap();
        assert!(update_file(&src, &dst).unwrap());
        drop(busy);
        assert_eq!(fs::read_to_string(&dst).unwrap(), "new");
        assert_eq!(fs::read_to_string(d.join("scut.exe.old-0")).unwrap(), "old");
        sweep_aside(&dst);
        assert!(!d.join("scut.exe.old-0").exists());
        let _ = fs::remove_dir_all(&d);
    }
}
