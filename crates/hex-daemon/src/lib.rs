#![forbid(unsafe_code)]

//! Hexagon daemon orchestration shell.

pub mod assets;
pub mod auth;
pub mod hiring;
pub mod hooks;
pub mod p2;
pub mod scm;
pub mod search;
pub mod upgrade;
pub mod voice;

pub mod memory;

pub mod platform;

pub mod store;

pub mod transport;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("protocol rejection")]
    Rpc(hex_protocol::ErrorCode),
    // Only fixed, host-authored diagnostics may cross the wire.
    #[error("{1}")]
    Public(hex_protocol::ErrorCode, &'static str),
    #[error("structured protocol rejection")]
    Protocol(Box<hex_protocol::ProtocolError>),
    #[error("storage error")]
    Database(#[from] rusqlite::Error),
    #[error("I/O error")]
    Io(#[from] std::io::Error),
    #[error("I/O deadline expired")]
    Timeout,
    #[error("stream closed")]
    Eof,
    #[error("writer stopped")]
    Stopped,
    #[error("invalid request")]
    Invalid,
    #[error("stale attempt")]
    Stale,
    #[error("chain exhausted")]
    Exhausted,
    #[error("authorization denied")]
    Denied,
    #[error("keychain unavailable")]
    KeychainUnavailable,
    #[error("unresolved write")]
    OutcomeUnknown,
    #[error("cross-volume rename blocked")]
    CrossVolumeRenameBlocked,
}
pub type Result<T> = std::result::Result<T, Error>;
pub mod ids;
pub mod mcp;
pub mod pty;
pub mod skills;
pub mod spool;
pub mod telemetry_store;
