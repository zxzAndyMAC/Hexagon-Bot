//! Filesystem work only. Dispatch stays on the live turn with its borrowed host.
use super::*;
use std::sync::LazyLock;
use tokio::{
    runtime::{Builder, Runtime},
    sync::{Semaphore, SemaphorePermit},
};

// The caller's runtime may shut down while a policy is still in transit.
// Only the lazy blocking pool runs here, with no async driver or resident worker.
static POOL: LazyLock<std::io::Result<Runtime>> = LazyLock::new(|| {
    Builder::new_current_thread()
        .max_blocking_threads(4)
        .build()
});
const LIMIT: usize = 16;
static SLOTS: Semaphore = Semaphore::const_new(LIMIT);

pub(super) struct Prepared {
    pub(super) command: Command,
    cleanup: Option<Cleanup>,
}

struct Cleanup {
    pool: &'static Runtime,
    cwd: String,
    policy: Option<gemini::Policy>,
    // Return capacity only after the policy has been removed.
    _slot: SemaphorePermit<'static>,
}

pub(super) async fn command(
    installation: Installation,
    cwd: String,
    draft: bool,
    cli: Option<CliVersion>,
) -> Result<Prepared> {
    let slot = SLOTS.try_acquire().map_err(|_| Unavailable)?;
    let pool = POOL.as_ref().map_err(|_| Unavailable)?;
    pool.spawn_blocking(move || {
        let restricted = draft || matches!(cli, Some(ClaudeStreamV1 | GeminiStreamV1));
        if restricted {
            check_workspace(Path::new(&cwd))?;
        }
        let home = std::env::home_dir().ok_or(Denied)?;
        let (command, policy) = installation.command(
            &home,
            Path::new(&cwd),
            cli,
            SessionPermissionMode::ReadOnlyPlan,
        )?;
        #[cfg(test)]
        if let Some(pause) = installation.before_ready {
            pause();
        }
        let cleanup = restricted.then_some(Cleanup {
            pool,
            cwd,
            policy,
            _slot: slot,
        });
        Ok(Prepared { command, cleanup })
    })
    .await
    .map_err(|_| Unavailable)?
}

impl Prepared {
    pub(super) async fn finish(mut self) -> Result<()> {
        let Some(cleanup) = self.cleanup.take() else {
            return Ok(());
        };
        cleanup
            .pool
            .spawn_blocking(move || {
                let result = check_workspace(Path::new(&cleanup.cwd));
                drop(cleanup);
                result
            })
            .await
            .map_err(|_| Unavailable)?
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        // Includes a completed JoinHandle dropped before its output was polled.
        if let Some(cleanup) = self.cleanup.take()
            && cleanup.policy.is_some()
        {
            cleanup.pool.spawn_blocking(move || drop(cleanup));
        }
    }
}

#[cfg(test)]
pub(in crate::live) async fn reserve_all() -> Result<SemaphorePermit<'static>> {
    tokio::time::timeout(Duration::from_secs(3), SLOTS.acquire_many(LIMIT as u32))
        .await
        .map_err(|_| AgentError::Timeout)?
        .map_err(|_| Unavailable)
}

// Match the restricted probe's workspace contract. The host still owns
// isolation of the CLI itself, including access outside this directory.
fn check_workspace(path: &Path) -> Result<()> {
    if !path.is_absolute() {
        return Err(Denied);
    }
    let metadata = path.symlink_metadata().map_err(|_| Denied)?;
    if !metadata.is_dir()
        || metadata.mode() & 0o222 != 0
        || path.read_dir().map_err(|_| Denied)?.next().is_some()
    {
        return Err(Denied);
    }
    Ok(())
}
