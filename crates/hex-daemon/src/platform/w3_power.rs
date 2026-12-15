//! The daemon forbids unsafe FFI. -i requests only PreventUserIdleSystemSleep;
//! -w also ends the assertion if the daemon dies before Drop can reap it.
use std::process::{Child, Command, Stdio};

pub(crate) struct Assertion(Child);
impl Assertion {
    pub(crate) fn acquire() -> std::io::Result<Self> {
        if !cfg!(target_os = "macos") {
            return Err(std::io::ErrorKind::Unsupported.into());
        }
        Command::new("/usr/bin/caffeinate")
            .env_clear()
            .arg("-i")
            .arg("-w")
            .arg(std::process::id().to_string())
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(Self)
    }
    pub(crate) fn live(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}
impl Drop for Assertion {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
