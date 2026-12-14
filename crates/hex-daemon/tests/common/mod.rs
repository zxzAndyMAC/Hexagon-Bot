use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command, sync::OnceLock};

// Compile once per integration binary. Each case still starts a fresh signed
// Mach-O from an independent inode in its own HOME. No warm-up invocation.
static FIXTURE: OnceLock<std::io::Result<Vec<u8>>> = OnceLock::new();

fn build() -> std::io::Result<Vec<u8>> {
    let tmp = tempfile::tempdir()?;
    let output = tmp.path().join("fixture");
    if !Command::new("/usr/bin/nice")
        .args([
            "-n",
            "15",
            "rustc",
            "--edition=2024",
            // Each HOME still gets a cold, independently written executable.
            // Limit the fixture image size without relaxing runtime checks.
            "-Cstrip=symbols",
            "-Copt-level=s",
            "-Cdebug-assertions=yes",
            "-Coverflow-checks=yes",
            "tests/fixture/agent.rs",
            "-o",
        ])
        .arg(&output)
        .status()?
        .success()
    {
        return Err(std::io::Error::other("fixture build failed"));
    }
    fs::read(output)
}
pub fn compile_agent(home: &Path, name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin)?;
    let bytes = FIXTURE
        .get_or_init(build)
        .as_ref()
        .map_err(|e| std::io::Error::from(e.kind()))?;
    let dst = bin.join(name);
    fs::write(&dst, bytes)?;
    fs::set_permissions(&dst, fs::Permissions::from_mode(0o700))?;
    Ok(())
}
