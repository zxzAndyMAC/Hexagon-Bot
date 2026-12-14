use std::{path::Path, process::Command, sync::Mutex};
static FIXTURE_BUILD: Mutex<()> = Mutex::new(());

pub fn compile_agent(home: &Path, name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let bin = home.join(".local/bin");
    std::fs::create_dir_all(&bin)?;
    let _build = FIXTURE_BUILD.lock().map_err(|_| "compile lock")?;
    assert!(
        Command::new("/usr/bin/nice")
            .args([
                "-n",
                "15",
                "rustc",
                "--edition=2024",
                "tests/fixture/agent.rs",
                "-o"
            ])
            .arg(bin.join(name))
            .status()?
            .success()
    );
    Ok(())
}
