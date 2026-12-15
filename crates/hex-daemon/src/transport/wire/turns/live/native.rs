//! Native CLI/ACP driver dispatch and workspace confinement helpers.
use super::*;
use crate::platform::Agent;
use std::{
    fs::{File, OpenOptions, Permissions},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
};

pub(super) struct RestrictedDir {
    // Close the pinned directory handle before TempDir removes the directory.
    _handle: File,
    dir: tempfile::TempDir,
    path: String,
    identity: (u64, u64),
}

impl RestrictedDir {
    pub(super) fn new() -> Result<Self> {
        let dir = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let canonical = dir.path().canonicalize()?;
        std::fs::set_permissions(&canonical, Permissions::from_mode(0o500))?;
        let handle = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_DIRECTORY | nix::libc::O_CLOEXEC)
            .open(&canonical)?;
        let meta = handle.metadata()?;
        require(meta.is_dir() && meta.mode() & 0o222 == 0)?;
        let path = canonical.to_str().ok_or(Error::Denied)?.to_owned();
        Ok(Self {
            _handle: handle,
            dir,
            path,
            identity: (meta.dev(), meta.ino()),
        })
    }

    pub(super) fn path(&self) -> Result<&str> {
        let meta = std::fs::symlink_metadata(&self.path)?;
        require(
            meta.is_dir() && meta.mode() & 0o222 == 0 && (meta.dev(), meta.ino()) == self.identity,
        )?;
        Ok(&self.path)
    }
}

impl Drop for RestrictedDir {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(self.dir.path(), Permissions::from_mode(0o700));
    }
}

pub(super) enum NativeDirectory {
    Bound(input::CheckedRoot),
    Private(tempfile::TempDir),
    Restricted {
        dir: RestrictedDir,
        bound: Option<input::CheckedRoot>,
    },
}

impl NativeDirectory {
    pub(super) fn prepare(
        agent: Agent,
        root: Option<&input::Root>,
        store: &Store,
        session: &SessionId,
    ) -> Result<Self> {
        if matches!(agent, Agent::Claude | Agent::Gemini) {
            let bound = root.map(|r| r.prepare(store, session)).transpose()?;
            let dir = RestrictedDir::new()?;
            return Ok(Self::Restricted { dir, bound });
        }
        Ok(if let Some(root) = root {
            Self::Bound(root.prepare(store, session)?)
        } else {
            Self::Private(tempfile::tempdir()?)
        })
    }

    pub(super) fn path(&self) -> Result<&str> {
        match self {
            Self::Private(p) => p.path().to_str().ok_or(Error::Denied),
            Self::Bound(root) => root.path(),
            Self::Restricted { dir, bound } => {
                if let Some(root) = bound {
                    root.path()?;
                }
                dir.path()
            }
        }
    }

    pub(super) fn recheck(&self) -> Result<()> {
        match self {
            Self::Private(_) => Ok(()),
            Self::Bound(root) => root.path().map(|_| ()),
            Self::Restricted { dir, bound } => {
                if let Some(root) = bound {
                    root.path()?;
                }
                dir.path().map(|_| ())
            }
        }
    }
}

pub(super) fn driver_for(
    agent: Agent,
) -> Result<(Box<dyn agent::AgentDriver>, core::BackendTransport)> {
    Ok(match agent {
        Agent::Codex => (
            Box::new(agent::CliBackend(agent::CliVersion::CodexExecV1)),
            core::BackendTransport::Cli,
        ),
        Agent::Claude => (
            Box::new(agent::CliBackend(agent::CliVersion::ClaudeStreamV1)),
            core::BackendTransport::Cli,
        ),
        Agent::Gemini => (
            Box::new(agent::CliBackend(agent::CliVersion::GeminiStreamV1)),
            core::BackendTransport::Cli,
        ),
        Agent::Agy => (
            Box::new(agent::AcpBackend {
                initialize_id: 1,
                load_session: None,
            }),
            core::BackendTransport::Acp,
        ),
        _ => return Err(Error::Denied),
    })
}
