#![windows_subsystem = "windows"]

mod agents;
mod app;
mod claude;
mod client;
mod codeview;
mod daemon;
mod docview;
mod events;
mod files;
mod gitview;
mod html2md;
mod glyphs;
mod integration;
mod keys;
mod layout;
mod links;
mod mascot;
mod notes;
mod platform;
mod proto;
mod snapshot;
mod sidebar;
mod sysstats;
mod terminal;
mod update;
mod view;
mod winstate;

fn main() -> eframe::Result {
    let dev = std::env::var_os("SCUTTLE_DEV").is_some();
    // Test runs get their own daemon + state directory so they can never touch the user's real sessions.
    if dev && std::env::var_os("SCUTTLE_HOME").is_none() {
        // SAFETY: single-threaded at this point.
        unsafe { std::env::set_var("SCUTTLE_HOME", std::env::temp_dir().join(format!("ct-dev-home-{}", std::process::id()))) };
    }
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--daemon") {
        let bin_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default();
        daemon::run(bin_dir);
        return Ok(());
    }
    // Restarted by an update: let the previous window save and exit before we attach.
    if let Some(pid) = args.iter().position(|a| a == "--after").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()) {
        platform::wait_for_pid(pid);
    }
    if args.iter().any(|a| a == "--kill-daemon") {
        client::shutdown_daemon();
        return Ok(());
    }
    let _ = proto::create_base_dir();
    // Test automation (SCUTTLE_DEV): never steal focus or appear on screen.
    let mut vp = egui::ViewportBuilder::default()
        .with_title("scuttle")
        .with_app_id("scuttle") // Linux: ties the window to scuttle.desktop
        .with_icon(window_icon())
        .with_inner_size([1280.0, 800.0]);
    // Open as the last window closed: its size, and (not for test windows) its place and maximized state.
    let geo = winstate::load();
    if let Some(s) = geo.size {
        vp = vp.with_inner_size(s);
    }
    if dev {
        vp = vp.with_active(false).with_position([-3000.0, 100.0]).with_taskbar(false);
    } else {
        if let Some(p) = geo.pos {
            vp = vp.with_position(p);
        }
        vp = vp.with_maximized(geo.maximized);
    }
    // We pace frames ourselves (request_repaint_after); vsync would make the GL swap busy-wait on some drivers.
    let mut options = eframe::NativeOptions { viewport: vp, ..Default::default() };
    options.glow_options.vsync = false;
    eframe::run_native("scuttle", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}

/// The critter icon (also embedded in the .exe by build.rs for the taskbar / pinned shortcut).
pub(crate) fn window_icon() -> egui::IconData {
    match image::load_from_memory(include_bytes!("../assets/icon.png")) {
        Ok(img) => {
            let rgba = img.to_rgba8();
            egui::IconData { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() }
        }
        Err(_) => egui::IconData::default(),
    }
}
