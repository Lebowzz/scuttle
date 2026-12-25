//! Embeds assets/icon.ico into the executables (taskbar / Explorer icon) using MinGW's `windres`.
//! If windres is unavailable the build still succeeds, just without the embedded icon.
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/icon.rc");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("icon_res.o");
    let ok = Command::new("windres")
        .current_dir("assets")
        .args(["-i", "icon.rc", "-O", "coff", "-o"])
        .arg(&out)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        println!("cargo:rustc-link-arg-bins={}", out.display());
    } else {
        println!("cargo:warning=windres not found: building without an embedded icon");
    }
}
