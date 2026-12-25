//! Linux: /proc, libc and the desktop's own helper programs. (macOS shares most of this but is not supported yet.)

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const FILE_MANAGER: &str = "file manager";

/// Only Windows opens a console for a console program.
pub fn hide_console(c: &mut Command) -> &mut Command {
    c
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute())
}

/// Where per-user state goes (the default of `proto::base_dir`): `$XDG_STATE_HOME/scuttle`.
pub fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home().map(|h| h.join(".local/state")))
        .map(|d| d.join("scuttle"))
        // No home at all: a name other users don't share (they could not read it, but could be in the way).
        // SAFETY: plain query.
        .unwrap_or_else(|| std::env::temp_dir().join(format!("scuttle-{}", unsafe { libc::getuid() })))
}

/// Create the state dir, closed to other users: it holds the daemon's token and what Claude was asked. An existing
/// default one is closed too; a folder the user chose (`SCUTTLE_HOME`) keeps its permissions.
pub fn create_state_dir(dir: &Path, default: bool) -> std::io::Result<()> {
    if !dir.is_dir() {
        if let Some(p) = dir.parent() {
            std::fs::create_dir_all(p)?;
        }
        return std::fs::DirBuilder::new().mode(0o700).recursive(true).create(dir);
    }
    if default && std::fs::metadata(dir)?.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Write a file only the user may read.
pub fn write_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path); // an existing file would keep its permissions
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(content)
}

/// Replace `dst` with a copy of the program `src`. A running program can't be written to, but its name can be given
/// to another file.
pub fn copy_exe(src: &Path, dst: &Path) -> std::io::Result<()> {
    let tmp = dst.with_extension("new");
    std::fs::copy(src, &tmp)?;
    std::fs::rename(&tmp, dst)
}

/// Start `make()` in a session of its own, so that it outlives this process and the terminal it was started from.
pub fn spawn_detached(make: impl Fn() -> Command) -> std::io::Result<()> {
    let mut c = make();
    // SAFETY: setsid is async-signal-safe and touches no memory of ours.
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    reap(c.spawn()?);
    Ok(())
}

/// Collect a child's exit status when it ends, so it doesn't stay behind as a zombie.
fn reap(mut child: std::process::Child) {
    std::thread::spawn(move || child.wait());
}

/// Hang up on what runs in a terminal, as closing any terminal does. The shell alone is not enough: while a command
/// runs, it notices the signal only once that ends.
pub fn hang_up(tty: &dyn portable_pty::MasterPty) {
    if let Some(group) = tty.process_group_leader().filter(|g| *g > 1) {
        // SAFETY: only sends a signal, to a group in the session of a shell we started.
        unsafe { libc::kill(-group, libc::SIGHUP) };
    }
}

/// Hand a file to its default app (the browser for HTML).
pub fn open_external(path: &Path) {
    let mut c = Command::new("xdg-open");
    c.arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Ok(child) = c.spawn() {
        reap(child);
    }
}

/// Show a folder, or a file selected in its folder, in the file manager.
pub fn reveal(path: &Path) {
    if path.is_dir() {
        return open_external(path);
    }
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        // The interface file managers share for "select this file"; without one that has it, open the folder.
        let shown = Command::new("dbus-send")
            .args(["--session", "--print-reply", "--reply-timeout=5000", "--dest=org.freedesktop.FileManager1", "/org/freedesktop/FileManager1", "org.freedesktop.FileManager1.ShowItems"])
            .arg(format!("array:string:{}", file_url(&path)))
            .arg("string:")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !shown {
            if let Some(dir) = path.parent() {
                open_external(dir);
            }
        }
    });
}

/// `file://` URL of a path; everything but the plainest characters is escaped (dbus-send splits arrays at commas).
fn file_url(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.') {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

/// Wait (at most 15 s) for a process to exit.
pub fn wait_for_pid(pid: u32) {
    let end = Instant::now() + Duration::from_secs(15);
    // SAFETY: signal 0 only asks whether the process exists.
    while pid > 0 && Instant::now() < end && unsafe { libc::kill(pid as i32, 0) } == 0 {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Window managers keep new windows on a monitor; only a corner left of or above every one is refused.
pub fn on_screen(p: [f32; 2]) -> bool {
    p[0] >= -8.0 && p[1] >= -8.0
}

/// Programs can't ask for these without a connection to the display server (and never on Wayland): egui's events
/// are used instead.
pub fn cursor() -> Option<(i32, i32)> {
    None
}
pub fn ctrl_alt_down() -> Option<bool> {
    None
}
pub fn left_button_down() -> Option<bool> {
    None
}

/// Characters Claude Code draws that egui's bundled fonts lack: ✢ ✶ ✻ ✽ ☒ ✗ ⬢.
const SYMBOLS: [&str; 7] = ["2722", "2736", "273b", "273d", "2612", "2717", "2b22"];

/// Add the desktop's own monospace and interface fonts, then fonts that have the symbols above. Without fontconfig
/// egui's bundled fonts remain.
pub fn load_fonts(fonts: &mut egui::FontDefinitions) {
    let run = |cmd: &str, args: &[&str]| {
        let out = Command::new(cmd).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let mut loaded: Vec<String> = Vec::new();
    let mut load = |fonts: &mut egui::FontDefinitions, file: &str, index: u32| -> Option<String> {
        let name = format!("{file}#{index}");
        if !loaded.contains(&name) {
            let mut data = egui::FontData::from_owned(std::fs::read(file).ok()?);
            data.index = index;
            fonts.font_data.insert(name.clone(), std::sync::Arc::new(data));
            loaded.push(name.clone());
        }
        Some(name)
    };
    for (query, family) in [("monospace", egui::FontFamily::Monospace), ("sans-serif", egui::FontFamily::Proportional)] {
        let Some(out) = run("fc-match", &["-f", "%{file}\t%{index}\t%{spacing}", query]) else { continue };
        let f: Vec<&str> = out.split('\t').collect();
        let [file, index, spacing] = f[..] else { continue };
        // With no monospaced font installed fontconfig answers with another: a grid needs a real one.
        if family == egui::FontFamily::Monospace && spacing.parse::<i32>().unwrap_or(0) < 90 {
            continue;
        }
        if let Some(name) = load(fonts, file, index.parse().unwrap_or(0)) {
            fonts.families.entry(family).or_default().insert(0, name);
        }
    }
    let mut picked: Vec<String> = Vec::new();
    for c in SYMBOLS {
        // Colour (emoji) fonts are bitmaps egui can't draw.
        let Some(out) = run("fc-list", &[&format!(":charset={c}:color=false"), "-f", "%{file}\t%{index}\n"]) else { return };
        // (Nor can it read Type 1 fonts.)
        let have: Vec<&str> = out.lines().filter(|l| [".ttf\t", ".otf\t", ".ttc\t"].iter().any(|e| l.contains(e))).collect();
        if have.iter().any(|l| picked.iter().any(|p| p == l)) {
            continue;
        }
        let best = ["Symbols2", "DejaVuSans.ttf", "Symbols"].iter().find_map(|n| have.iter().find(|l| l.contains(n))).or(have.iter().min());
        if let Some(l) = best {
            picked.push(l.to_string());
        }
    }
    for l in &picked {
        let Some((file, index)) = l.split_once('\t') else { continue };
        let Some(name) = load(fonts, file, index.parse().unwrap_or(0)) else { continue };
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            let list = fonts.families.entry(family).or_default();
            if !list.contains(&name) {
                list.push(name.clone());
            }
        }
    }
}

/// (idle, total) CPU time since boot, in any unit.
pub fn cpu_times() -> Option<(u64, u64)> {
    parse_cpu(&std::fs::read_to_string("/proc/stat").ok()?)
}

fn parse_cpu(stat: &str) -> Option<(u64, u64)> {
    // user nice system idle iowait irq softirq steal (guest time after these is already part of user)
    let v: Vec<u64> = stat.lines().next()?.strip_prefix("cpu ")?.split_whitespace().take(8).filter_map(|n| n.parse().ok()).collect();
    (v.len() >= 4).then(|| (v[3] + v.get(4).unwrap_or(&0), v.iter().sum()))
}

/// The value of a `Key:   123 kB` line, in bytes.
fn kb_field(text: &str, key: &str) -> Option<u64> {
    let rest = text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?;
    Some(rest.split_whitespace().next()?.parse::<u64>().ok()? * 1024)
}

/// (used, total) physical memory in bytes.
pub fn ram() -> Option<(u64, u64)> {
    let t = std::fs::read_to_string("/proc/meminfo").ok()?;
    let total = kb_field(&t, "MemTotal")?;
    Some((total.saturating_sub(kb_field(&t, "MemAvailable")?), total))
}

/// Private memory of a process in bytes; 0 if it can't be read.
pub fn private_bytes(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status")).ok().and_then(|t| Some(kb_field(&t, "RssAnon")? + kb_field(&t, "VmSwap").unwrap_or(0))).unwrap_or(0)
}

/// (free, total) bytes of the file system the user's home is on.
pub fn disk() -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let dir = home().unwrap_or_else(|| PathBuf::from("/"));
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: `path` is NUL-terminated and `s` is a writable statvfs.
    unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &mut s) == 0).then(|| (s.f_bavail as u64 * s.f_frsize as u64, s.f_blocks as u64 * s.f_frsize as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_files_parse() {
        assert_eq!(parse_cpu("cpu  10 1 5 100 7 0 2 0 3 0\ncpu0 1 1 1 1\n"), Some((107, 125)));
        assert_eq!(parse_cpu("garbage"), None);
        assert_eq!(kb_field("MemTotal:       100 kB\nMemTotalX: 5 kB\n", "MemTotal"), Some(102_400));
        assert_eq!(kb_field("A: 1 kB", "B"), None);
        assert!(cpu_times().is_some() && ram().is_some() && disk().is_some());
        assert!(private_bytes(std::process::id()) > 0);
    }

    #[test]
    fn urls_escape_what_dbus_and_browsers_split_on() {
        assert_eq!(file_url(Path::new("/a b/ü,c.md")), "file:///a%20b/%C3%BC%2Cc.md");
    }

    #[test]
    fn state_is_closed_to_other_users() {
        let d = std::env::temp_dir().join(format!("scuttle-private-{}", std::process::id()));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        create_state_dir(&d, true).unwrap();
        assert_eq!(mode(&d), 0o700);
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        create_state_dir(&d, false).unwrap();
        assert_eq!(mode(&d), 0o755, "a folder the user chose is left as it is");
        create_state_dir(&d, true).unwrap();
        assert_eq!(mode(&d), 0o700);
        let f = d.join("daemon.json");
        std::fs::write(&f, "old").unwrap();
        write_private(&f, b"new").unwrap();
        assert_eq!((mode(&f), std::fs::read(&f).unwrap()), (0o600, b"new".to_vec()));
        let _ = std::fs::remove_dir_all(&d);
    }
}
