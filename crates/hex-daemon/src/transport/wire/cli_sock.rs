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
    fs::{self, Permissions},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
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
}

impl Drop for CliEndpoint {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Safely removes any owned stale `cli.sock` (never following symlinks) and binds `0600`.
pub(in crate::transport) fn bind(root: &Path) -> Result<CliEndpoint> {
    let path = root.join("cli.sock");
    if let Ok(m) = path.symlink_metadata() {
        if !m.file_type().is_socket() || m.uid() != geteuid().as_raw() {
            return Err(Error::Denied);
        }
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, Permissions::from_mode(0o600))?;
    Ok(CliEndpoint { listener, path })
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
            Q::GetQuotaWindows { backend_id } => {
                let (windows, observed_at_ms) = w3_runtime::quota(self, &backend_id)?;
                Ok(R::QuotaWindows {
                    backend_id,
                    windows,
                    observed_at_ms,
                })
            }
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
