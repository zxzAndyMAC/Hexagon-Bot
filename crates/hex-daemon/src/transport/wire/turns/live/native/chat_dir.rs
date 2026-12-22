//! An unbound conversation never gains a workspace root.
#![forbid(unsafe_code)]
use super::{private_dir, secure_temp_dir::*};
use std::io::{ErrorKind, Result};
pub(super) struct ChatSandboxDir(SecureTempDir);
impl ChatSandboxDir {
    pub(super) fn new() -> Result<Self> {
        let (parent, path) = open_verified_tmp_root()?;
        let mut dir =
            SecureTempDir::mkdir_unique_in(parent, &path, "CHAT", MAX_COLLISION_RETRIES, |_| {
                Ok(format_dir_name("hx-chat-", random_bytes()?))
            })?
            .ok_or(ErrorKind::AlreadyExists)?;
        dir.pin()?;
        dir.open()?;
        Ok(Self(dir))
    }
    pub(super) fn path(&self) -> Result<&str> {
        self.0.verify_root()?;
        self.0.verify()?;
        self.0.path().to_str().ok_or(ErrorKind::InvalidData.into())
    }
    fn cleanup(&mut self) -> Result<()> {
        self.path()?;
        private_dir::clear(self.0.dir_fd()?, None)?;
        self.0.remove_dir()
    }
}
impl Drop for ChatSandboxDir {
    fn drop(&mut self) {
        if let Err(e) = self.cleanup() {
            report_stderr("CHAT", "cleanup", format_args!("{:?}", e.kind()));
        }
    }
}
#[test]
fn pinned_chat_cleanup() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = ChatSandboxDir::new()?;
    let path = dir.0.path().to_owned();
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(ErrorKind::InvalidData)?;
    assert_eq!(name.len(), 40);
    assert!(name.starts_with("hx-chat-") && name[8..].bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(path.metadata()?.permissions().mode() & 0o7777, 0o700);
    std::fs::create_dir(path.join("nested"))?;
    std::fs::write(path.join("nested/file"), "fixture")?;
    drop(dir);
    assert!(!path.exists());
    Ok(())
}
