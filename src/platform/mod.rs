//! Everything that differs between operating systems, behind one set of functions: `windows.rs` and `unix.rs`
//! (Linux) implement the same names. Shell syntax and start-up scripts are in `shell_windows.rs` / `shell_unix.rs`.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
#[path = "shell_windows.rs"]
pub mod shell;
#[cfg(unix)]
#[path = "shell_unix.rs"]
pub mod shell;

/// `scut` -> `scut.exe` on Windows.
pub fn exe_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The `claude` subcommands that reject --settings / --append-system-prompt-file.
pub const CLAUDE_SUBCOMMANDS: &[&str] = &[
    "accept-program", "agents", "attach", "auth", "auto-mode", "doctor", "gateway", "import", "install", "logs", "mcp", "plugin", "plugins", "purge", "respawn", "rm", "setup-token", "stop", "kill", "ultrareview", "update", "upgrade",
];

/// Icons that no font on a usual Linux desktop has, with stand-ins from the fonts egui bundles.
pub mod icon {
    const fn pick(windows: &'static str, other: &'static str) -> &'static str {
        if cfg!(windows) { windows } else { other }
    }
    pub const BRANCH: &str = pick("⎇", "\u{e625}");
    pub const INFO: &str = pick("ⓘ", "ℹ");
    pub const CHECK: &str = pick("✓", "✔");
    pub const CLOSE: &str = pick("✕", "✖");
    pub const MOVE: &str = pick("✥", "⬌");
    pub const ZOOMED: &str = pick("⤢", "⛶");
    pub const WINDOW: &str = pick("⧉", "🗗");
}
