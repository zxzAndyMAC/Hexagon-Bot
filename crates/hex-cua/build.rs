use std::{env, path::PathBuf, process::Command};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=native");
    if env::var("CARGO_CFG_TARGET_OS")? != "macos" {
        return Ok(());
    }
    let dir = PathBuf::from(env::var("OUT_DIR")?);
    let arch = env::var("CARGO_CFG_TARGET_ARCH")?;
    let arch = if arch == "aarch64" { "arm64" } else { &arch };
    let cache = env::var_os("SWIFT_MODULECACHE_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("modules"));
    let status = Command::new("/usr/bin/xcrun")
        .args([
            "swiftc",
            "-swift-version",
            "5",
            "-target",
            &format!("{arch}-apple-macosx13.0"),
            "-module-cache-path",
        ])
        .arg(cache)
        .args([
            "-warnings-as-errors",
            "native/main.swift",
            "native/Host.swift",
            "-o",
        ])
        .arg(dir.join("hex-cua-ax"))
        .status()?;
    if !status.success() {
        return Err("failed to build macOS AX adapter".into());
    }
    Ok(())
}
