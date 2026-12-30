//! Read-only peer-UID authenticated `cli.sock` listener (`0600`) for built-in `hex` CLI.
//!
//! Security boundary:
//! - Enforces `getpeereid == (geteuid, getegid)` on every connection (zero `unsafe`).
//! - NEVER exposes or accepts `daemon.sock`'s 256-bit RAM application key.
//! - Strictly allowlists ONLY 9 read-only queries (`Ping`, `ProtocolInfo`, `ListSessions`,
//!   `GetUpgradeStatus`, `ListRecoveryCheckpoints`, `GetQuotaWindows`, `GetUsageReport`,
//!   `GetStorageSummary`, `QueryAuditLog`) and fail-closed rejects everything else with
//!   `ErrorCode::Unauthorized`.

use std::{
    fs,
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    time::Duration,
};

use hex_protocol::{
    ClientFrame, ErrorCode, ExecutionHostId, PROTOCOL_VERSION, ProtocolError, ProtocolVersionInfo,
    QueryRequest as Q, QueryResponse as R, RequestId, ServerFrame, SubscriptionId,
};
use nix::unistd::{getegid, geteuid, getpeereid};

use super::*;

pub(in crate::transport) const MAX_CLI_CONNECTIONS: usize = 8;
const CLI_IO_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_REQUESTS_PER_CONN: usize = 32;

pub(in crate::transport) struct CliEndpoint {
    pub(in crate::transport) listener: UnixListener,
    path: PathBuf,
    identity: (u64, u64),
}

fn owned_socket(path: &Path, identity: (u64, u64)) -> bool {
    path.symlink_metadata().is_ok_and(|m| {
        m.file_type().is_socket() && m.uid() == geteuid().as_raw() && (m.dev(), m.ino()) == identity
    })
}

impl Drop for CliEndpoint {
    fn drop(&mut self) {
        if owned_socket(&self.path, self.identity) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// The caller holds daemon.lock in the verified, owner-only run directory.
pub(in crate::transport) fn bind(root: &Path) -> Result<CliEndpoint> {
    let path = root.join("cli.sock");
    if let Ok(m) = path.symlink_metadata() {
        if !m.file_type().is_socket() || m.uid() != geteuid().as_raw() {
            return Err(Error::Denied);
        }
        // Only a refused connection under the same name and inode is stale.
        use nix::sys::socket::{AddressFamily, SockFlag, SockType, UnixAddr, connect, socket};
        use std::os::fd::AsRawFd;
        let addr = UnixAddr::new(&path).map_err(std::io::Error::from)?;
        let probe = UnixStream::from(
            socket(
                AddressFamily::Unix,
                SockType::Stream,
                SockFlag::empty(),
                None,
            )
            .map_err(std::io::Error::from)?,
        );
        probe.set_nonblocking(true)?;
        if connect(probe.as_raw_fd(), &addr) != Err(nix::errno::Errno::ECONNREFUSED)
            || !owned_socket(&path, (m.dev(), m.ino()))
        {
            return Err(Error::Denied);
        }
        fs::remove_file(&path)?;
    }
    publish(root, path)
}

fn publish(root: &Path, path: PathBuf) -> Result<CliEndpoint> {
    use nix::sys::stat::{FchmodatFlags, Mode, fchmodat};
    // Match cli.sock's eight-byte budget even at the sun_path limit.
    let name = format!(".{:07x}", uuid::Uuid::now_v7().as_u128() & 0xfff_ffff);
    let tmp = root.join(name);
    let listener = UnixListener::bind(&tmp)?;
    let m = tmp.symlink_metadata()?;
    let mut endpoint = CliEndpoint {
        listener,
        path: tmp,
        identity: (m.dev(), m.ino()),
    };
    fchmodat(
        nix::fcntl::AT_FDCWD,
        &endpoint.path,
        Mode::S_IRUSR | Mode::S_IWUSR,
        FchmodatFlags::NoFollowSymlink,
    )
    .map_err(std::io::Error::from)?;
    if !owned_socket(&endpoint.path, endpoint.identity)
        || endpoint.path.symlink_metadata()?.mode() & 0o7777 != 0o600
    {
        return Err(Error::Denied);
    }
    let mut temp = tempfile::TempPath::try_from_path(&endpoint.path)?;
    temp.disable_cleanup(true); // Only the inode-checked endpoint may unlink on failure.
    temp.persist_noclobber(&path).map_err(|err| err.error)?;
    endpoint.path = path;
    Ok(endpoint)
}

fn verify_peer(socket: &UnixStream) -> Result<()> {
    let (uid, gid) = getpeereid(socket).map_err(|_| Error::Denied)?;
    if uid != geteuid() || gid != getegid() {
        return Err(Error::Denied);
    }
    socket.set_read_timeout(Some(CLI_IO_TIMEOUT))?;
    socket.set_write_timeout(Some(CLI_IO_TIMEOUT))?;
    Ok(())
}

fn denied_frame(
    request_id: Option<RequestId>,
    subscription_id: Option<SubscriptionId>,
) -> ServerFrame {
    ServerFrame::Error {
        request_id,
        subscription_id,
        error: ProtocolError::new(
            ErrorCode::Unauthorized,
            "cli.sock read-only allowlist denied",
        ),
    }
}

fn is_allowlisted_query(q: &Q) -> bool {
    matches!(
        q,
        Q::ProtocolInfo
            | Q::ListSessions { .. }
            | Q::GetUpgradeStatus
            | Q::ListRecoveryCheckpoints { .. }
            | Q::GetQuotaWindows { .. }
            | Q::GetUsageReport { .. }
            | Q::GetStorageSummary
            | Q::QueryAuditLog { .. }
    )
}

impl Kernel {
    /// Serves one peer-UID verified `cli.sock` connection (bounded requests, read-only).
    pub(in crate::transport) fn handle_cli_connection(
        &self,
        socket: &mut UnixStream,
    ) -> Result<()> {
        verify_peer(socket)?;
        for _ in 0..MAX_REQUESTS_PER_CONN {
            let bytes = match socket.receive() {
                Ok(b) => b,
                Err(Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::UnexpectedEof
                            | std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    break;
                }
                Err(_) => break,
            };
            let reply = match serde_json::from_slice::<ClientFrame>(&bytes) {
                Ok(ClientFrame::Ping { seq }) => ServerFrame::Pong {
                    seq,
                    protocol_version: PROTOCOL_VERSION,
                    host: ExecutionHostId::local(),
                    daemon_instance_epoch: self.epoch,
                },
                Ok(ClientFrame::Query { request_id, query }) => {
                    if !(1..=128).contains(&request_id.as_str().len()) {
                        failure(None, None, ErrorCode::InvalidFrame)
                    } else if !is_allowlisted_query(&query) {
                        denied_frame(Some(request_id), None)
                    } else {
                        answer(request_id, self.cli_readonly_query(query), |id, result| {
                            ServerFrame::QueryResult {
                                request_id: id,
                                result,
                            }
                        })
                    }
                }
                Ok(ClientFrame::Command { request_id, .. }) => denied_frame(Some(request_id), None),
                Ok(
                    ClientFrame::Subscribe {
                        subscription_id, ..
                    }
                    | ClientFrame::Unsubscribe { subscription_id },
                ) => denied_frame(None, Some(subscription_id)),
                Err(_) => denied_frame(None, None),
            };
            let encoded = serde_json::to_vec(&reply).map_err(|_| Error::Invalid)?;
            if encoded.len() > MAX_FRAME {
                let id = match reply {
                    ServerFrame::QueryResult { request_id, .. } => Some(request_id),
                    _ => None,
                };
                super::super::send(socket, &failure(id, None, ErrorCode::InvalidFrame))?;
            } else {
                socket.transmit(&encoded)?;
            }
        }
        Ok(())
    }

    fn cli_readonly_query(&self, q: Q) -> Result<R> {
        match q {
            Q::ProtocolInfo => Ok(R::ProtocolInfo {
                info: ProtocolVersionInfo::for_instance(self.epoch),
                host: ExecutionHostId::local(),
            }),
            Q::ListSessions { .. } => {
                let mut result = self.store.db.call(move |db| notes::query(db, q))?;
                let runs = self.cua.global(self.epoch)?.1.active_runs;
                if let R::SessionList { sessions } = &mut result {
                    for sess in sessions {
                        sess.active_cua_state = runs
                            .iter()
                            .find(|r| r.session_id == sess.session_id)
                            .map(|r| r.state);
                    }
                }
                Ok(result)
            }
            Q::GetUpgradeStatus => Ok(R::UpgradeStatus {
                status: self.app_update_status()?,
            }),
            Q::ListRecoveryCheckpoints { include_terminal } => self
                .store
                .db
                .call(move |db| recovery::list(db, include_terminal)),
            Q::GetQuotaWindows { backend_id } => w3_runtime::quota(self, backend_id),
            Q::GetUsageReport { window, dimension } => Ok(R::UsageReport {
                report: Box::new(self.usage(window, dimension)?),
            }),
            Q::GetStorageSummary => self.storage_summary(),
            Q::QueryAuditLog {
                filter,
                before_ms,
                limit,
            } => self.query_audit_log(filter, before_ms, limit),
            _ => Err(Error::Denied),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_socket_first_visibility_is_private_and_connectable() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let path = root.join("cli.sock");
        for _ in 0..24 {
            let endpoint = std::thread::scope(|s| -> Result<_> {
                let worker = s.spawn(|| bind(root));
                while !worker.is_finished() {
                    if let Ok(meta) = path.symlink_metadata() {
                        assert_eq!(meta.mode() & 0o7777, 0o600);
                        break;
                    }
                    std::thread::yield_now();
                }
                worker.join().map_err(|_| Error::Stopped)?
            })?;
            assert_eq!(path.symlink_metadata()?.mode() & 0o7777, 0o600);
            let _client = UnixStream::connect(&path)?;
            verify_peer(&endpoint.listener.accept()?.0)?;
            assert!(bind(root).is_err());
            assert_eq!(fs::read_dir(root)?.count(), 1);
            drop(endpoint);
            assert!(!path.try_exists()?);
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cli_socket_respects_existing_sun_path_budget() -> Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = tempfile::tempdir()?;
        let root = dir
            .path()
            .join("x".repeat(103 - dir.path().as_os_str().len() - 10));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let endpoint = bind(&root)?;
        assert_eq!(endpoint.path.as_os_str().len(), 103);
        let _client = UnixStream::connect(&endpoint.path)?;
        verify_peer(&endpoint.listener.accept()?.0)
    }

    #[test]
    fn cli_socket_publication_never_clobbers_another_owner() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let path = root.join("cli.sock");
        let first = bind(root)?;
        let inode = path.symlink_metadata()?.ino();
        assert!(publish(root, path.clone()).is_err());
        assert_eq!(path.symlink_metadata()?.ino(), inode);
        assert_eq!(fs::read_dir(root)?.count(), 1);
        fs::remove_file(&path)?;
        fs::write(&path, b"keep")?;
        drop(first);
        assert!(bind(root).is_err());
        assert!(publish(root, path.clone()).is_err());
        assert_eq!(fs::read(&path)?, b"keep");
        assert_eq!(fs::read_dir(root)?.count(), 1);
        fs::remove_file(&path)?;
        std::os::unix::fs::symlink("missing", &path)?;
        assert!(bind(root).is_err());
        assert!(path.is_symlink());
        fs::remove_file(&path)?;
        drop(UnixListener::bind(&path)?);
        drop(bind(root)?);
        assert_eq!(fs::read_dir(root)?.count(), 0);
        Ok(())
    }
}
