#![forbid(unsafe_code)]

//! Versioned wire protocol shared between `hex-daemon` and `hex-desktop`.

use serde::{Deserialize, Serialize};
use specta::Type;

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecutionHostId {
    LocalHost,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    Ping { seq: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    Pong {
        seq: u32,
        protocol_version: u32,
        host: ExecutionHostId,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    ProtocolVersionMismatch,
    Unauthorized,
    InvalidFrame,
    Unsupported,
    Internal,
}

/// Returns the Specta type collection for `@hexagon/protocol-ts` export.
#[must_use]
pub fn protocol_types() -> specta::Types {
    specta::Types::default()
        .register::<ExecutionHostId>()
        .register::<ClientFrame>()
        .register::<ServerFrame>()
        .register::<ErrorCode>()
}

/// Renders TypeScript bindings for all protocol wire types.
pub fn export_typescript() -> Result<String, specta_typescript::Error> {
    let types = protocol_types();
    specta_typescript::Typescript::default().export(&types, specta_serde::Format)
}

#[cfg(test)]
mod tests {
    use super::export_typescript;

    #[test]
    fn typescript_export_contains_wire_types() -> Result<(), specta_typescript::Error> {
        let ts = export_typescript()?;
        assert!(ts.contains("ExecutionHostId"));
        assert!(ts.contains("ClientFrame"));
        assert!(ts.contains("ServerFrame"));
        assert!(ts.contains("ErrorCode"));
        Ok(())
    }
}
