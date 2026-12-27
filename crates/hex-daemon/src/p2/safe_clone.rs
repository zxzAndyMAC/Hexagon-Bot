use crate::{
    Error, Result,
    auth::{AuthGate, Session, workspace},
};
use hex_core::SafeCloneUrlPolicy;
use hex_protocol::WorkspaceScope;
use rusqlite::Connection;
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
};

pub struct SafeClone {
    cancel: Option<hex_agent::live::TurnCancel>,
    url: String,
    shallow: bool,
    destination: PathBuf,
    parent_id: String,
}
impl SafeClone {
    /// The parent must be the exact directory picked by the authenticated local user.
    pub fn prepare(
        gate: &AuthGate,
        session: &Session,
        parent: &Path,
        leaf: &str,
        url: &str,
    ) -> Result<Self> {
        if !SafeCloneUrlPolicy::allows(url) || !workspace::safe_leaf(leaf) || leaf.starts_with('-')
        {
            return Err(Error::Denied);
        }
        super::directory(parent)?;
        let picked = gate.select(session, parent.to_str().ok_or(Error::Invalid)?)?;
        let destination = picked.path.join(leaf);
        if !workspace::allowed(&destination)?
            || destination.symlink_metadata().is_ok()
                && (super::directory(&destination).is_err()
                    || fs::read_dir(&destination)?.next().is_some())
        {
            return Err(Error::Denied);
        }
        Ok(Self {
            cancel: None,
            url: url.into(),
            shallow: false,
            destination,
            parent_id: workspace::fingerprint(parent)?,
        })
    }

    pub(crate) fn cancellable(mut self, cancel: hex_agent::live::TurnCancel) -> Self {
        self.cancel = Some(cancel);
        self
    }
    pub(crate) fn shallow(mut self, shallow: bool) -> Self {
        self.shallow = shallow;
        self
    }
    fn command(&self) -> Command {
        let mut cmd = Command::new("/usr/bin/git");
        cmd.env_clear()
            .current_dir("/")
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "https:ssh")
            .env(
                "GIT_SSH_COMMAND",
                "/usr/bin/ssh -F /dev/null -o BatchMode=yes -o StrictHostKeyChecking=yes",
            )
            .args([
                "-c",
                "protocol.ext.allow=never",
                "-c",
                "protocol.fd.allow=never",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "credential.helper=",
                "-c",
                "http.followRedirects=false",
                "clone",
                "--progress",
            ])
            .args(self.shallow.then_some("--depth=1"))
            .arg("--")
            .arg(&self.url)
            .arg(&self.destination);
        cmd
    }

    pub fn execute(
        self,
        db: &mut Connection,
        gate: &AuthGate,
        session: &Session,
        mut progress: impl FnMut(u8),
    ) -> Result<WorkspaceScope> {
        let path = &self.destination;
        let parent = path.parent().ok_or(Error::Invalid)?;
        gate.select(session, parent.to_str().ok_or(Error::Invalid)?)?;
        if workspace::fingerprint(parent)? != self.parent_id {
            return Err(Error::Stale);
        }
        match fs::DirBuilder::new().mode(0o700).create(path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            other => other?,
        }
        let fd = super::directory(path)?;
        let id = workspace::directory_fingerprint(path, &fd.metadata()?)?;
        if fs::read_dir(path)?.next().is_some() {
            return Err(Error::Denied);
        }
        // Emit only numeric progress. No remote-controlled text crosses the boundary.
        let mut digits = None::<u16>;
        super::run_cancellable(self.command(), true, 600, self.cancel.as_ref(), |chunk| {
            for &b in chunk {
                if b.is_ascii_digit() {
                    digits = Some(
                        digits
                            .unwrap_or_default()
                            .saturating_mul(10)
                            .saturating_add(u16::from(b - b'0')),
                    )
                } else {
                    if b == b'%'
                        && let Some(v @ 0..=100) = digits
                    {
                        progress(v as u8)
                    }
                    digits = None;
                }
            }
            Ok(())
        })?;
        let picked = gate.select(session, path.to_str().ok_or(Error::Invalid)?)?;
        if picked.path != *path || workspace::fingerprint(path)? != id {
            return Err(Error::Stale);
        }
        let tx = db.transaction()?;
        let scope = picked.register(&tx)?;
        tx.commit()?;
        Ok(scope)
    }
}
