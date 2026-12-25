//! Self-update. Checks the latest GitHub release rarely (at start, then every 6 hours) by running Windows' own
//! `curl.exe` on a short-lived thread, so the app carries no HTTP/TLS stack and costs nothing between checks.
//!
//! What can be offered (the decisions are the pure functions below, unit-tested without network):
//! - From GitHub (`check_github`, two API calls): `releases/latest`, which GitHub never resolves to a draft or a
//!   pre-release (also checked here), whose tag is a plain `vX.Y.Z` newer than this window and than what is
//!   installed, with `Scuttle-Setup.exe` and its `.sha256` attached; and only once
//!   `compare/refs/heads/master...refs/tags/<tag>` confirms the tag's commit is on master (master contains it).
//!   Any failure (offline, rate limit, 404, unexpected JSON) means nothing is offered; the next try is 6 h later.
//!   Installing downloads the installer and refuses to run it unless it matches the published SHA-256.
//! - From disk (`check_local`, every 30 s): a newer `version.json` in the install folder means someone already
//!   installed a newer build (another window updated, or a developer ran an installer built on any branch, e.g.
//!   `sit`). Nothing is downloaded or run for it: the button only offers to restart this window into the
//!   scuttle.exe that is already there, and only when clicked.
//!
//! Applying an update runs the release's installer with `/S /update`: it swaps the files in place (renaming
//! ones in use) and never stops the session daemon. The window then restarts into the new version and
//! re-attaches, so shells and Claude sessions keep running. Only when the new version speaks a different
//! daemon protocol (`restart`) do sessions end: the layout is saved to disk and Claude chats are resumed
//! with `claude --resume` in a fresh daemon.
//!
//! On Linux nothing is installed from here: the button opens the release's page, and `tools/linux/install.sh`
//! (in the download) puts the new version in place. Everything about deciding what to offer is the same.
//!
//! Testing: a file `<state dir>/update-test` makes an update show as available. Its first line may name a
//! local installer to use instead of downloading; a line `restart` forces the restart path.

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::platform;

const REPO: &str = "Lebowzz/scuttle";
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
/// Local checks (test marker, version already installed on disk) are a file read or two.
const LOCAL_EVERY: Duration = Duration::from_secs(30);
/// The download a release must carry to be offered, along with its `.sha256`.
const ASSET: &str = if cfg!(windows) { "Scuttle-Setup.exe" } else { "scuttle-linux-x86_64.tar.gz" };

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// A release's installer, and the URL of its published `<installer>.sha256` it must match.
    Url { installer: String, checksum: String },
    /// A local installer named by the test marker (run as is).
    File(PathBuf),
    /// Already on disk (installed by another window or by hand): only the window needs to restart.
    Installed,
    /// The page to download it from by hand.
    #[cfg_attr(windows, allow(dead_code))]
    Page(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub source: Source,
    /// The new version can't talk to the running daemon: sessions restart (Claude chats are resumed).
    pub restart: bool,
}

#[derive(Clone)]
pub enum Status {
    UpToDate,
    Available(Release),
    Installing(Release),
    /// Installed; the window should restart into it.
    Installed(Release),
    Failed(Release, String),
}

pub struct Updater {
    status: Arc<Mutex<Status>>,
    busy: Arc<Mutex<bool>>,
    last_check: Option<Instant>,
    last_local: Option<Instant>,
    started: Instant,
    pub enabled: bool,
    /// Test instance: never asks GitHub (see `tick`).
    dev: bool,
}

impl Updater {
    pub fn new(enabled: bool) -> Self {
        Self { status: Arc::new(Mutex::new(Status::UpToDate)), busy: Arc::new(Mutex::new(false)), last_check: None, last_local: None, started: Instant::now(), enabled, dev: std::env::var_os("SCUTTLE_DEV").is_some() }
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    /// Call every frame; starts a background check when one is due (cheap otherwise).
    pub fn tick(&mut self) {
        if !self.enabled || self.started.elapsed() < Duration::from_secs(5) {
            return;
        }
        if !matches!(self.status(), Status::UpToDate | Status::Available(_)) || *self.busy.lock().unwrap() {
            return;
        }
        if self.last_local.is_none_or(|t| t.elapsed() >= LOCAL_EVERY) {
            self.last_local = Some(Instant::now());
            if let Some(r) = check_local() {
                *self.status.lock().unwrap() = Status::Available(r);
                return;
            }
        }
        // Test instances (SCUTTLE_DEV) never ask GitHub: dozens of short-lived test windows would use up the
        // unauthenticated API allowance (60 requests an hour per network) that real windows rely on. The
        // `update-test` marker above still exercises the update flow locally.
        if self.dev || self.last_check.is_some_and(|t| t.elapsed() < CHECK_EVERY) {
            return;
        }
        self.last_check = Some(Instant::now());
        let (status, busy) = (self.status.clone(), self.busy.clone());
        *busy.lock().unwrap() = true;
        std::thread::spawn(move || {
            if let Some(r) = check_github() {
                let mut st = status.lock().unwrap();
                if matches!(*st, Status::UpToDate) {
                    *st = Status::Available(r);
                }
            }
            *busy.lock().unwrap() = false;
        });
    }

    /// Download (if needed) and run the installer in the background.
    pub fn apply(&mut self) {
        let release = match self.status() {
            Status::Available(r) | Status::Failed(r, _) => r,
            _ => return,
        };
        *self.status.lock().unwrap() = Status::Installing(release.clone());
        let status = self.status.clone();
        std::thread::spawn(move || {
            let result = install(&release);
            *status.lock().unwrap() = match result {
                Ok(()) => Status::Installed(release),
                Err(e) => Status::Failed(release, e),
            };
        });
    }
}

fn test_marker() -> PathBuf {
    crate::proto::base_dir().join("update-test")
}

pub fn clear_test_marker() {
    let _ = std::fs::remove_file(test_marker());
}

/// Marker the old window leaves for the new one: restart the daemon and restore from the saved layout.
pub fn resume_marker() -> PathBuf {
    crate::proto::base_dir().join("resume-pending")
}

/// Layout + what ran in each pane, written before a restarting update.
pub fn saved_workspace() -> PathBuf {
    crate::proto::base_dir().join("workspace.json")
}

fn curl(args: &[&str]) -> Option<Vec<u8>> {
    let out = platform::hide_console(&mut Command::new(platform::exe_name("curl")))
        .args(["-fsSL", "--max-time", "120", "-H", "User-Agent: scuttle-updater"])
        .args(args)
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

/// What the installer last put on disk (`version.json` next to scuttle.exe): (version, daemon protocol).
fn installed_version() -> Option<(String, u64)> {
    let exe = installed_exe()?;
    let v: Value = serde_json::from_str(&std::fs::read_to_string(exe.with_file_name("version.json")).ok()?).ok()?;
    Some((v["version"].as_str()?.to_string(), v["proto"].as_u64()?))
}

/// No network: the test marker, or a newer version that is already installed but not running yet.
fn check_local() -> Option<Release> {
    // Testing hook (README): a file the user creates in the state dir. Without a local installer it uses the
    // latest release's assets as published (still checksum-verified), without the master check.
    if let Ok(t) = std::fs::read_to_string(test_marker()) {
        let first = t.lines().next().unwrap_or("").trim();
        let file = PathBuf::from(first);
        let latest = format!("https://github.com/{REPO}/releases/latest/download/{ASSET}");
        let source = if !first.is_empty() && file.is_file() { Source::File(file) } else { Source::Url { checksum: format!("{latest}.sha256"), installer: latest } };
        return Some(Release { version: "test".into(), source, restart: t.lines().any(|l| l.trim() == "restart") });
    }
    local_offer(installed_version(), env!("CARGO_PKG_VERSION"))
}

/// A build newer than this window is already installed (whatever branch it was built from: the user, or another
/// window, put it there). Offer only to restart into it: `Source::Installed` downloads and runs nothing.
fn local_offer(installed: Option<(String, u64)>, running: &str) -> Option<Release> {
    let (version, proto) = installed?;
    newer(&version, running).then(|| Release { version, source: Source::Installed, restart: proto != crate::proto::VERSION as u64 })
}

fn check_github() -> Option<Release> {
    let api = |path: &str| curl(&["-H", "Accept: application/vnd.github+json", &format!("https://api.github.com/repos/{REPO}/{path}")]).and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let installed = installed_version().map(|v| v.0).unwrap_or_default();
    let c = candidate(&api("releases/latest")?, env!("CARGO_PKG_VERSION"), &installed)?;
    if !on_master(&api(&compare_path(&c.tag))?) {
        return None;
    }
    let update = c.update_json.as_deref().and_then(|u| curl(&[u])).and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    Some(Release { restart: needs_restart(update.as_ref(), &c.version), version: c.version, source: source(c.tag, c.installer, c.checksum) })
}

fn source(tag: String, installer: String, checksum: String) -> Source {
    if cfg!(windows) { Source::Url { installer, checksum } } else { Source::Page(format!("https://github.com/{REPO}/releases/tag/{tag}")) }
}

/// A release from `releases/latest` worth offering, pending the master check.
#[derive(Debug, PartialEq)]
struct Candidate {
    tag: String,
    version: String,
    installer: String,
    checksum: String,
    update_json: Option<String>,
}

/// `vX.Y.Z` (numbers and dots only, as tools/release.ps1 tags) -> `X.Y.Z`. Anything else is not a release.
fn release_version(tag: &str) -> Option<&str> {
    let v = tag.strip_prefix('v')?;
    v.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())).then_some(v)
}

/// The `releases/latest` response, if it names a published (not draft, not pre-release) `vX.Y.Z` release newer
/// than both the running window and the installed version, with an installer and its checksum attached.
fn candidate(latest: &Value, running: &str, installed: &str) -> Option<Candidate> {
    if latest["draft"].as_bool() != Some(false) || latest["prerelease"].as_bool() != Some(false) {
        return None;
    }
    let tag = latest["tag_name"].as_str()?;
    let version = release_version(tag)?;
    if !newer(version, running) || !newer(version, installed) {
        return None;
    }
    let assets = latest["assets"].as_array()?;
    let asset = |name: &str| assets.iter().find(|a| a["name"].as_str() == Some(name)).and_then(|a| a["browser_download_url"].as_str()).map(String::from);
    Some(Candidate { tag: tag.into(), version: version.into(), installer: asset(ASSET)?, checksum: asset(&format!("{ASSET}.sha256"))?, update_json: asset("update.json") })
}

/// Compares master (base) with the release tag (head). Fully qualified refs, so a branch named like the tag
/// (or a tag named `master`) can't stand in for the real one.
fn compare_path(tag: &str) -> String {
    format!("compare/refs/heads/master...refs/tags/{tag}")
}

/// The tag's commit is on master: master is at it (`identical`) or past it (`behind`), with nothing in the tag
/// that master lacks. `ahead` / `diverged` (a commit only on `sit` or a feature branch) or an error body is a no.
fn on_master(compare: &Value) -> bool {
    matches!(compare["status"].as_str(), Some("identical" | "behind")) && compare["ahead_by"].as_u64() == Some(0)
}

/// update.json (written by tools/release.ps1) says which daemon protocol the release speaks. If it is missing,
/// unreadable or for another version we can't tell, so take the safe path: restart sessions, resume Claude chats.
fn needs_restart(update: Option<&Value>, version: &str) -> bool {
    let proto = update.filter(|u| u["version"].as_str() == Some(version)).and_then(|u| u["proto"].as_u64());
    proto != Some(crate::proto::VERSION as u64)
}

#[cfg(windows)]
/// The hash in a `sha256sum`-style file (`<64 hex>  Scuttle-Setup.exe`), lowercased.
fn parse_checksum(text: &str) -> Option<String> {
    let h = text.split_whitespace().next()?;
    (h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).then(|| h.to_ascii_lowercase())
}

#[cfg(windows)]
/// SHA-256 as lowercase hex, by Windows' own CNG (no hashing crate).
fn sha256_hex(data: &[u8]) -> Option<String> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptHash(alg: usize, secret: *const u8, secret_len: u32, input: *const u8, input_len: u32, output: *mut u8, output_len: u32) -> i32;
    }
    const BCRYPT_SHA256_ALG_HANDLE: usize = 0x41;
    let mut out = [0u8; 32];
    let len = u32::try_from(data.len()).ok()?;
    // SAFETY: pseudo algorithm handle, no secret, input/output buffers valid for the lengths given.
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, data.as_ptr(), len, out.as_mut_ptr(), 32) };
    (status == 0).then(|| out.iter().map(|b| format!("{b:02x}")).collect())
}

/// Is `a` a newer dotted version than `b`?
fn newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| s.split(['.', '-']).map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (a, b) = (parse(a), parse(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

#[cfg(not(windows))]
fn install(r: &Release) -> Result<(), String> {
    match r.source {
        Source::Installed => Ok(()),
        _ => Err("updates are installed by hand on this system".into()),
    }
}

#[cfg(windows)]
fn install(r: &Release) -> Result<(), String> {
    let setup = match &r.source {
        Source::Installed | Source::Page(_) => return Ok(()),
        Source::File(p) => p.clone(),
        Source::Url { installer, checksum } => {
            let expected = curl(&[checksum]).and_then(|b| parse_checksum(&String::from_utf8_lossy(&b))).ok_or("could not get the installer's published SHA-256")?;
            let dir = std::env::temp_dir().join("scuttle-update");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let dst = dir.join("Scuttle-Setup.exe");
            let _ = std::fs::remove_file(&dst);
            curl(&["-o", &dst.to_string_lossy(), installer]).ok_or("download failed")?;
            let data = std::fs::read(&dst).map_err(|e| e.to_string())?;
            if sha256_hex(&data).as_deref() != Some(expected.as_str()) {
                let _ = std::fs::remove_file(&dst);
                return Err("the downloaded installer does not match its published SHA-256; not installed".into());
            }
            dst
        }
    };
    let out = platform::hide_console(Command::new(&setup).args(["/S", "/update"])).output().map_err(|e| format!("could not run the installer: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("installer failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Where the installer puts scuttle (the window restarts into this one).
pub fn installed_exe() -> Option<PathBuf> {
    let dir = match std::env::var_os("SCUTTLE_INSTALL_DIR") {
        Some(d) => PathBuf::from(d),
        None if cfg!(windows) => PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Programs").join("Scuttle"),
        None => PathBuf::from(std::env::var_os("HOME")?).join(".local/lib/scuttle"),
    };
    Some(dir.join(platform::exe_name("scuttle"))).filter(|p| p.is_file())
}

/// Start the new window; it waits for this process to exit before attaching.
pub fn relaunch() -> Result<(), String> {
    let exe = installed_exe().or_else(|| std::env::current_exe().ok()).ok_or("no scuttle to start")?;
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_else(|| ".".into());
    platform::spawn_detached(|| {
        let mut c = Command::new(&exe);
        c.args(["--after", &std::process::id().to_string()]).current_dir(&home);
        c
    })
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DL: &str = "https://github.com/Lebowzz/scuttle/releases/download";

    /// Shaped like the real `releases/latest` response for v0.3.2 (trimmed to the fields read).
    fn latest(tag: &str) -> Value {
        let sum = format!("{ASSET}.sha256");
        let names = ["LICENSE", ASSET, &sum, "THIRD-PARTY-NOTICES.md", "update.json"];
        let assets: Vec<Value> = names.iter().map(|n| json!({"name": n, "browser_download_url": format!("{DL}/{tag}/{n}")})).collect();
        json!({"tag_name": tag, "draft": false, "prerelease": false, "target_commitish": "master", "assets": assets})
    }

    #[test]
    fn version_order() {
        assert!(newer("0.2.0", "0.1.0"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0", "0.9.9"));
        assert!(newer("0.3.2", "")); // nothing installed
        assert!(!newer("0.2.0", "0.2.0"));
        assert!(!newer("0.1.9", "0.2.0"));
    }

    #[test]
    fn release_tags_are_plain_versions() {
        assert_eq!(release_version("v0.3.2"), Some("0.3.2"));
        assert_eq!(release_version("v1.0"), Some("1.0"));
        for bad in ["0.3.2", "v0.4.0-rc1", "v0.4.0-sit.5", "v0..4", "v", "nightly", "v0.4.0 "] {
            assert_eq!(release_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn newer_release_is_a_candidate() {
        let c = candidate(&latest("v0.4.0"), "0.3.2", "0.3.2").unwrap();
        assert_eq!(c, Candidate {
            tag: "v0.4.0".into(),
            version: "0.4.0".into(),
            installer: format!("{DL}/v0.4.0/{ASSET}"),
            checksum: format!("{DL}/v0.4.0/{ASSET}.sha256"),
            update_json: Some(format!("{DL}/v0.4.0/update.json")),
        });
        assert_eq!(compare_path(&c.tag), "compare/refs/heads/master...refs/tags/v0.4.0");
    }

    #[test]
    fn same_or_older_release_is_not_offered() {
        assert_eq!(candidate(&latest("v0.3.2"), "0.3.2", "0.3.2"), None);
        assert_eq!(candidate(&latest("v0.3.1"), "0.3.2", ""), None);
        // Already installed (another window updated): check_local offers the restart instead.
        assert_eq!(candidate(&latest("v0.4.0"), "0.3.2", "0.4.0"), None);
    }

    #[test]
    fn drafts_prereleases_and_odd_tags_are_not_offered() {
        for (k, v) in [("draft", json!(true)), ("prerelease", json!(true)), ("prerelease", json!(null))] {
            let mut r = latest("v0.4.0");
            r[k] = v;
            assert_eq!(candidate(&r, "0.3.2", ""), None, "{k}");
        }
        assert_eq!(candidate(&latest("v0.4.0-sit.1"), "0.3.2", ""), None);
        assert_eq!(candidate(&latest("0.4.0"), "0.3.2", ""), None);
        // Error bodies (rate limit, 404) are not releases.
        assert_eq!(candidate(&json!({"message": "API rate limit exceeded for 1.2.3.4."}), "0.3.2", ""), None);
        assert_eq!(candidate(&json!({"message": "Not Found", "status": "404"}), "0.3.2", ""), None);
    }

    #[test]
    fn release_needs_installer_and_checksum() {
        for missing in [ASSET.to_string(), format!("{ASSET}.sha256")] {
            let mut r = latest("v0.4.0");
            r["assets"].as_array_mut().unwrap().retain(|a| a["name"] != missing.as_str());
            assert_eq!(candidate(&r, "0.3.2", ""), None, "{missing}");
        }
        let mut r = latest("v0.4.0");
        r["assets"].as_array_mut().unwrap().retain(|a| a["name"] != "update.json");
        assert_eq!(candidate(&r, "0.3.2", "").unwrap().update_json, None);
    }

    #[test]
    fn only_tags_on_master_pass() {
        // Real answers: master...v0.3.2 when master is at the tag, master...fix/html-js-preview once merged.
        assert!(on_master(&json!({"status": "identical", "ahead_by": 0, "behind_by": 0})));
        assert!(on_master(&json!({"status": "behind", "ahead_by": 0, "behind_by": 4})));
        // Tag on a commit master doesn't have (v0.3.1...v0.3.2 answers `ahead`; a sit/feature-only commit `diverged`).
        assert!(!on_master(&json!({"status": "ahead", "ahead_by": 5, "behind_by": 0})));
        assert!(!on_master(&json!({"status": "diverged", "ahead_by": 1, "behind_by": 3})));
        assert!(!on_master(&json!({"status": "behind"}))); // no ahead_by: don't guess
        assert!(!on_master(&json!({"message": "Not Found", "status": "404"})));
        assert!(!on_master(&json!({"message": "API rate limit exceeded for 1.2.3.4."})));
        assert!(!on_master(&Value::Null));
    }

    #[test]
    fn restart_unless_update_json_says_same_protocol() {
        let ours = crate::proto::VERSION as u64;
        assert!(!needs_restart(Some(&json!({"version": "0.4.0", "proto": ours})), "0.4.0"));
        assert!(needs_restart(Some(&json!({"version": "0.4.0", "proto": ours + 1})), "0.4.0"));
        assert!(needs_restart(Some(&json!({"version": "0.3.9", "proto": ours})), "0.4.0")); // not this release's
        assert!(needs_restart(Some(&json!({"version": "0.4.0"})), "0.4.0"));
        assert!(needs_restart(None, "0.4.0"));
    }

    #[test]
    fn installed_newer_build_only_offers_a_restart() {
        let ours = crate::proto::VERSION as u64;
        // E.g. a developer installed a build from `sit`: restart into it, nothing downloaded or run.
        assert_eq!(local_offer(Some(("0.4.0".into(), ours)), "0.3.2"), Some(Release { version: "0.4.0".into(), source: Source::Installed, restart: false }));
        assert_eq!(local_offer(Some(("0.4.0".into(), ours + 1)), "0.3.2").map(|r| r.restart), Some(true));
        assert_eq!(local_offer(Some(("0.3.2".into(), ours)), "0.3.2"), None);
        assert_eq!(local_offer(Some(("0.3.1".into(), ours)), "0.3.2"), None);
        assert_eq!(local_offer(None, "0.3.2"), None);
    }

    #[test]
    #[cfg(windows)]
    fn checksum_file() {
        // The published Scuttle-Setup.exe.sha256 of v0.3.2.
        let h = "c0642d4da07c5d09e3a14b93321260cc907b6c77ceed5bbb6c9642abf2ac3f6e".to_string();
        assert_eq!(parse_checksum(&format!("{h}  Scuttle-Setup.exe\r\n")), Some(h.clone()));
        assert_eq!(parse_checksum(&h.to_uppercase()), Some(h.clone()));
        assert_eq!(parse_checksum(&h[..63]), None);
        assert_eq!(parse_checksum(""), None);
        assert_eq!(parse_checksum("<!DOCTYPE html>"), None);
    }

    #[test]
    #[cfg(windows)]
    fn sha256_matches_known_vectors() {
        assert_eq!(sha256_hex(b"").as_deref(), Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"));
        assert_eq!(sha256_hex(b"abc").as_deref(), Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    }
}
