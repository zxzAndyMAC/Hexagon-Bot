#![forbid(unsafe_code)]

//! Hexagon daemon orchestration shell.

pub mod auth;

pub mod codec {
    use hex_protocol::{
        ClientFrame, ErrorCode, ExecutionHostId, PROTOCOL_VERSION, ProtocolError, SafeU64,
        ServerFrame,
    };

    #[must_use]
    pub fn handle_frame(frame: ClientFrame) -> ServerFrame {
        match frame {
            ClientFrame::Ping { seq } => ServerFrame::Pong {
                seq,
                protocol_version: PROTOCOL_VERSION,
                host: ExecutionHostId::LocalHost,
                daemon_instance_epoch: SafeU64::ZERO,
            },
            _ => ServerFrame::Error {
                request_id: None,
                subscription_id: None,
                error: ProtocolError::new(ErrorCode::Unsupported, "stub codec handles ping only"),
            },
        }
    }
}

pub mod memory;

pub mod platform;

pub mod store;

pub mod transport;

#[derive(Debug, thiserror::Error)]
pub enum Error {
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
    #[error("unresolved write")]
    OutcomeUnknown,
}
pub type Result<T> = std::result::Result<T, Error>;
pub mod ids;
pub mod telemetry_store;
