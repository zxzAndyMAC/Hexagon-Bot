//! ```compile_fail,E0308
//! fn wrong(bot: hex_daemon::ids::BotId, pin: hex_daemon::platform::Pin) {
//!     let _ = hex_daemon::transport::Request::Bind(bot, pin);
//! }
//! ```
//!
//! Validated at both SQL and wire ingress. No implicit conversions between
//! roles, even though each serializes as an untagged UUID string.
//!
//! ```compile_fail,E0308
//! fn reversed(store: &hex_daemon::store::Store, f: hex_daemon::store::Fence) {
//!     let _ = store.begin(f.bot, f.session);
//! }
//! ```
//! ```compile_fail,E0308
//! fn bill(mut usage: hex_daemon::telemetry_store::Usage) {
//!     usage.attempt_id = usage.request_id;
//! }
//! ```
use crate::Error;
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::{Deserialize, Serialize};
use uuid::{Uuid, Variant};

macro_rules! roles {
    ($($name:ident),*) => {$(
        #[derive(Debug, Clone, Copy, Eq, PartialEq, Hash, Serialize, Deserialize)]
        #[serde(try_from = "Uuid", into = "Uuid")]
        pub struct $name(Uuid);

        impl $name {
            pub fn fresh() -> Self {
                Self(Uuid::now_v7())
            }
        }

        impl TryFrom<Uuid> for $name {
            type Error = Error;
            fn try_from(id: Uuid) -> Result<Self, Error> {
                if id.get_version_num() != 7 || id.get_variant() != Variant::RFC4122 {
                    return Err(Error::Invalid);
                }
                Ok(Self(id))
            }
        }

        impl From<$name> for Uuid {
            fn from(id: $name) -> Uuid {
                id.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }

        impl ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                self.0.to_sql()
            }
        }

        impl FromSql for $name {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                Uuid::column_result(value)?
                    .try_into()
                    .map_err(|_| FromSqlError::InvalidType)
            }
        }
    )*};
}
roles!(
    SessionId, BotId, TurnId, AttemptId, BackendId, RequestId, GroupId, ActionId
);
