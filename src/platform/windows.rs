//! Windows, straight from Win32 (no extra crates).

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const FILE_MANAGER: &str = "Explorer";

/// Keep a console program from flashing a window.
pub fn hide_console(c: &mut Command) -> &mut Command {
    c.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
}

/// Where per-user state goes (the default of `proto::base_dir`).
pub fn state_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("scuttle")).unwrap_or_else(|| std::env::temp_dir().join("scuttle"))
}

/// Create the state dir. The user's profile is private already.
pub fn create_state_dir(dir: &Path, _default: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// Write a file only the user may read (the profile folder sees to that).
pub fn write_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, content)
}

/// Replace `dst` with a copy of the program `src`.
pub fn copy_exe(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::copy(src, dst).map(|_| ())
}

/// Start `make()` so that it outlives this process and any terminal this process was started from.
pub fn spawn_detached(make: impl Fn() -> Command) -> std::io::Result<()> {
    // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP (| CREATE_BREAKAWAY_FROM_JOB)
    let build = |breakaway: bool| {
        let mut c = make();
        c.creation_flags(0x0000_0008 | 0x0000_0200 | if breakaway { 0x0100_0000 } else { 0 });
        c
    };
    // Prefer leaving any job object we are in (so the daemon outlives a terminal that kills its job on close);
    // if the job forbids that, start it normally.
    build(true).spawn().or_else(|_| build(false).spawn()).map(|_| ())
}

/// Closing a ConPTY's shell takes along what runs in it.
pub fn hang_up(_tty: &dyn portable_pty::MasterPty) {}

/// Hand a file to its default app (the browser for HTML). Explorer is a GUI app: no console flash.
pub fn open_external(path: &Path) {
    let _ = Command::new("explorer").arg(path).spawn();
}

/// Show a folder, or a file selected in its folder, in the file manager.
pub fn reveal(path: &Path) {
    let mut c = Command::new("explorer");
    if path.is_dir() {
        c.arg(path);
    } else {
        c.raw_arg(format!("/select,\"{}\"", path.display()));
    }
    let _ = c.spawn();
}

/// Wait (at most 15 s) for a process to exit.
pub fn wait_for_pid(pid: u32) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn WaitForSingleObject(h: isize, ms: u32) -> u32;
    }
    // SAFETY: plain handle open / wait / close on a pid we were given.
    unsafe {
        let h = OpenProcess(0x0010_0000, 0, pid); // SYNCHRONIZE
        if h != 0 {
            WaitForSingleObject(h, 15_000);
            CloseHandle(h);
        }
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetAsyncKeyState(vk: i32) -> i16;
}

/// A saved corner on a monitor that is no longer there would open the window out of sight.
pub fn on_screen(p: [f32; 2]) -> bool {
    // SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN: the box around all monitors.
    // SAFETY: plain query, no pointers.
    let [x, y, w, h] = [76, 77, 78, 79].map(|i| unsafe { GetSystemMetrics(i) } as f32);
    w > 0.0 && p[0] >= x - 8.0 && p[1] >= y - 8.0 && p[0] < x + w - 100.0 && p[1] < y + h - 50.0
}

/// The mouse cursor on screen, in physical pixels.
pub fn cursor() -> Option<(i32, i32)> {
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetCursorPos(p: *mut Point) -> i32;
    }
    let mut p = Point { x: 0, y: 0 };
    // SAFETY: writes one POINT we own.
    (unsafe { GetCursorPos(&mut p) } != 0).then_some((p.x, p.y))
}

/// Whether Ctrl and Alt are both held (the physical keys, whatever the keyboard layout makes of them); None: ask egui.
pub fn ctrl_alt_down() -> Option<bool> {
    // SAFETY: plain queries. VK_CONTROL, VK_MENU; the high bit means "down now".
    let down = |vk| (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0;
    Some(down(0x11) && down(0x12))
}

/// Whether the primary mouse button is held, wherever the cursor is; None: ask egui.
pub fn left_button_down() -> Option<bool> {
    // SAFETY: plain queries. GetAsyncKeyState reads physical buttons: with them swapped (SM_SWAPBUTTON) the
    // primary one is VK_RBUTTON. The high bit means "down now".
    let vk = if unsafe { GetSystemMetrics(23) } != 0 { 0x02 } else { 0x01 };
    Some((unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0)
}

/// Add native fonts: Segoe UI for the UI, Consolas for terminal text, Segoe UI Symbol as a glyph fallback
/// (egui's bundled fonts lack many symbols).
pub fn load_fonts(fonts: &mut egui::FontDefinitions) {
    let load = |fonts: &mut egui::FontDefinitions, name: &str, file: &str| -> bool {
        match std::fs::read(format!("C:/Windows/Fonts/{file}")) {
            Ok(bytes) => {
                fonts.font_data.insert(name.to_string(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
                true
            }
            Err(_) => false,
        }
    };
    let ui_font = load(fonts, "segoeui", "segoeui.ttf");
    let mono = load(fonts, "consolas", "consola.ttf");
    let sym = load(fonts, "segoesym", "seguisym.ttf");
    let prop = fonts.families.entry(egui::FontFamily::Proportional).or_default();
    if ui_font {
        prop.insert(0, "segoeui".into());
    }
    if sym {
        prop.push("segoesym".into());
    }
    let monof = fonts.families.entry(egui::FontFamily::Monospace).or_default();
    if mono {
        monof.insert(0, "consolas".into());
    }
    if sym {
        monof.push("segoesym".into());
    }
}

// --- System monitor ---------------------------------------------------------------------------------------------

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct FileTime {
    lo: u32,
    hi: u32,
}
impl FileTime {
    fn v(self) -> u64 {
        ((self.hi as u64) << 32) | self.lo as u64
    }
}

#[repr(C)]
struct MemStatusEx {
    length: u32,
    load: u32,
    total_phys: u64,
    avail_phys: u64,
    total_page: u64,
    avail_page: u64,
    total_virt: u64,
    avail_virt: u64,
    avail_ext: u64,
}

#[repr(C)]
struct ProcMem {
    cb: u32,
    page_faults: u32,
    peak_ws: usize,
    ws: usize,
    q_peak_paged: usize,
    q_paged: usize,
    q_peak_nonpaged: usize,
    q_nonpaged: usize,
    pagefile: usize,
    peak_pagefile: usize,
}

unsafe extern "system" {
    fn GetSystemTimes(idle: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    fn GlobalMemoryStatusEx(b: *mut MemStatusEx) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn CloseHandle(h: isize) -> i32;
    fn K32GetProcessMemoryInfo(h: isize, p: *mut ProcMem, cb: u32) -> i32;
    fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
}

/// (idle, total) CPU time since boot, in any unit.
pub fn cpu_times() -> Option<(u64, u64)> {
    let (mut i, mut k, mut u) = (FileTime::default(), FileTime::default(), FileTime::default());
    // SAFETY: out-pointers are valid FileTime structs.
    let ok = unsafe { GetSystemTimes(&mut i, &mut k, &mut u) } != 0;
    // Kernel time already includes idle time.
    ok.then(|| (i.v(), k.v() + u.v()))
}

/// (used, total) physical memory in bytes.
pub fn ram() -> Option<(u64, u64)> {
    let mut m = MemStatusEx { length: std::mem::size_of::<MemStatusEx>() as u32, load: 0, total_phys: 0, avail_phys: 0, total_page: 0, avail_page: 0, total_virt: 0, avail_virt: 0, avail_ext: 0 };
    // SAFETY: `m` is correctly sized and `length` is set.
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then(|| (m.total_phys.saturating_sub(m.avail_phys), m.total_phys))
}

/// Private (committed) memory of a process in bytes; 0 if it can't be read.
pub fn private_bytes(pid: u32) -> u64 {
    let mut m = ProcMem { cb: std::mem::size_of::<ProcMem>() as u32, page_faults: 0, peak_ws: 0, ws: 0, q_peak_paged: 0, q_paged: 0, q_peak_nonpaged: 0, q_nonpaged: 0, pagefile: 0, peak_pagefile: 0 };
    // SAFETY: plain Win32 handle open/close; `m` is a correctly sized, writable PROCESS_MEMORY_COUNTERS.
    unsafe {
        let h = OpenProcess(0x1000, 0, pid); // PROCESS_QUERY_LIMITED_INFORMATION
        if h == 0 {
            return 0;
        }
        let ok = K32GetProcessMemoryInfo(h, &mut m, m.cb) != 0;
        CloseHandle(h);
        if ok { m.pagefile as u64 } else { 0 }
    }
}

/// (free, total) bytes of the system drive.
pub fn disk() -> Option<(u64, u64)> {
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let wide: Vec<u16> = format!("{drive}\\").encode_utf16().chain(Some(0)).collect();
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: `wide` is NUL-terminated; out-pointers are valid u64s.
    (unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) } != 0).then_some((avail, total))
}
