use std::{
    env,
    io::{self, Write},
    path::PathBuf,
    process::Command,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    writeln!(
        io::stdout(),
        "cargo:rustc-check-cfg=cfg(hex_native_fixture)"
    )?;
    if env::var("CARGO_CFG_TARGET_OS")? == "macos" {
        writeln!(io::stdout(), "cargo:rerun-if-changed=src/drag.m")?;
        let arch = match env::var("CARGO_CFG_TARGET_ARCH")?.as_str() {
            "aarch64" => "arm64",
            "x86_64" => "x86_64",
            _ => return Err(io::Error::other("Unsupported macOS architecture").into()),
        };
        let object = PathBuf::from(env::var("OUT_DIR")?).join("drag.o");
        let status = Command::new("/usr/bin/clang")
            .args([
                "-arch",
                arch,
                "-fobjc-arc",
                "-Wall",
                "-Werror",
                "-c",
                "src/drag.m",
                "-o",
            ])
            .arg(&object)
            .status()?;
        if !status.success() {
            return Err(io::Error::other("AppKit drop adapter compilation failed").into());
        }
        writeln!(
            io::stdout(),
            "cargo:rustc-link-arg-bin=hex-desktop={}",
            object.display()
        )?;
    }
    tauri_build::build();
    Ok(())
}
