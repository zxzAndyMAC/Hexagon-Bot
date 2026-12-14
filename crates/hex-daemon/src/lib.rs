#![forbid(unsafe_code)]

//! Hexagon daemon orchestration shell.

pub mod auth {
    use hex_core::SecretHandle;

    #[must_use]
    pub fn has_handle(handle: &SecretHandle) -> bool {
        !handle.key_id().is_empty()
    }
}

pub mod codec {
    use hex_protocol::{
        ClientFrame, ErrorCode, ExecutionHostId, PROTOCOL_VERSION, ProtocolError, ServerFrame,
    };

    #[must_use]
    pub fn handle_frame(frame: ClientFrame) -> ServerFrame {
        match frame {
            ClientFrame::Ping { seq } => ServerFrame::Pong {
                seq,
                protocol_version: PROTOCOL_VERSION,
                host: ExecutionHostId::LocalHost,
            },
            _ => ServerFrame::Error {
                request_id: None,
                subscription_id: None,
                error: ProtocolError::new(ErrorCode::Unsupported, "stub codec handles ping only"),
            },
        }
    }
}

pub mod memory {
    use hex_core::SessionId;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct MemoryScope {
        pub session_id: SessionId,
    }
}

pub mod platform {
    use hex_agent::AgentError;
    use hex_browser::BrowserError;
    use hex_cua::CuaError;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum PlatformError {
        Agent(AgentError),
        Browser(BrowserError),
        Cua(CuaError),
    }
}

pub mod store {
    use hex_telemetry::QuotaSnapshot;

    #[must_use]
    pub fn is_authoritative(snapshot: &QuotaSnapshot) -> bool {
        snapshot.authoritative
    }
}

pub mod transport {
    use hex_protocol::PROTOCOL_VERSION;

    #[must_use]
    pub const fn protocol_version() -> u32 {
        PROTOCOL_VERSION
    }
}
