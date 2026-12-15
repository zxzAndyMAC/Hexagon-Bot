//! Headless plan mode alone can auto-approve exit_plan_mode and start execution.
use super::*;
use std::{
    hash::{BuildHasher, RandomState},
    io::Write,
};

const DENY_TOOLS: &[u8] = b"[[rule]]\ntoolName = \"*\"\ndecision = \"deny\"\npriority = 999\n";

/// Keep the additional policy outside the empty workspace until group cleanup.
pub(super) struct Policy(PathBuf);

impl Policy {
    pub(super) fn attach(cmd: &mut Command) -> Result<Self> {
        let root = std::env::temp_dir();
        let mode = root.metadata().map_err(|_| Denied)?.mode();
        // --policy splits on commas. Shared directories must protect the entry.
        if !root.is_absolute()
            || root.to_str().ok_or(Denied)?.contains(',')
            || (mode & 0o022 != 0 && mode & 0o1000 == 0)
        {
            return Err(Denied);
        }
        let nonce = RandomState::new().hash_one(std::process::id());
        let path = root.join(format!("hex-gemini-{nonce:016x}.toml"));
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o400)
            .open(&path)
            .map_err(|_| Denied)?;
        let policy = Self(path);
        file.write_all(DENY_TOOLS).map_err(|_| Denied)?;
        if file.metadata().map_err(|_| Denied)?.mode() & 0o777 != 0o400 {
            return Err(Denied);
        }
        cmd.arg("--policy").arg(&policy.0);
        Ok(policy)
    }
}

impl Drop for Policy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
