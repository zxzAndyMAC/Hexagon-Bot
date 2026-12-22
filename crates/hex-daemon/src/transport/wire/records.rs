//! Typed projections in the existing WAL single writer. Keep protocol sessions
//! disjoint from private P1 attempt IDs (which authorize process operations).
use super::*;
use rusqlite::{OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
pub(super) fn json<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|_| Error::Invalid)
}
pub(super) fn decode<T: DeserializeOwned>(s: String) -> Result<T> {
    serde_json::from_str(&s).map_err(|_| Error::Invalid)
}
pub(super) fn fresh() -> String {
    uuid::Uuid::now_v7().to_string()
}
pub(super) fn valid(v: bool) -> Result<()> {
    if v { Ok(()) } else { Err(Error::Invalid) }
}
pub(super) fn require(v: bool) -> Result<()> {
    if v { Ok(()) } else { Err(Error::Stale) }
}
pub(super) fn clean(text: &str) -> Result<()> {
    crate::memory::validate(&text.replace(['\n', '\t', '\r'], " "))
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))
}
pub(super) fn clean_identifier_token(s: &str, max_len: usize) -> Result<()> {
    hex_core::SecretRedactor::new()
        .inspect_workspace_source(s)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    valid(
        !s.is_empty()
            && s.len() <= max_len
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')),
    )
}
pub(super) fn clean_model_id(s: &str) -> Result<()> {
    hex_core::SecretRedactor::new()
        .inspect_workspace_source(s)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    valid(s.len() <= 128 && crate::platform::probe::valid_model_id(s))
}
pub(super) fn clean_catalog_text(s: &str, max_len: usize, allow_multiline: bool) -> Result<()> {
    valid(!s.trim().is_empty())?;
    clean_optional_catalog_text(s, max_len, allow_multiline)
}
pub(super) fn clean_optional_catalog_text(
    s: &str,
    max_len: usize,
    allow_multiline: bool,
) -> Result<()> {
    if s.is_empty() {
        return Ok(());
    }
    hex_core::SecretRedactor::new()
        .inspect_workspace_source(s)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    valid(
        s.len() <= max_len
            && !s.chars().any(|c| {
                matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}')
                    || (c.is_control() && !(allow_multiline && matches!(c, '\n' | '\r' | '\t')))
            }),
    )
}
pub(super) trait Record: Serialize + DeserializeOwned {
    type Key: std::fmt::Display;
    const NAME: &'static str;
    fn id(&self) -> &Self::Key;
    fn save(&self, db: &Connection) -> Result<()> {
        db.execute(
            "INSERT INTO wire_records VALUES(?,?,?)
             ON CONFLICT(kind,id) DO UPDATE SET body=excluded.body",
            params![Self::NAME, self.id().to_string(), json(self)?],
        )?;
        Ok(())
    }
    fn find(db: &Connection, id: &Self::Key) -> Result<Option<Self>> {
        db.query_row(
            "SELECT body FROM wire_records WHERE kind=? AND id=?",
            [Self::NAME, &id.to_string()],
            |r| r.get(0),
        )
        .optional()?
        .map(decode)
        .transpose()
    }
    fn get(db: &Connection, id: &Self::Key) -> Result<Self> {
        Self::find(db, id)?.ok_or(Error::Rpc(ErrorCode::NotFound))
    }
    fn all(db: &Connection) -> Result<Vec<Self>> {
        let mut stmt = db.prepare("SELECT body FROM wire_records WHERE kind=? ORDER BY rowid")?;
        stmt.query_map([Self::NAME], |r| r.get(0))?
            .map(|r| decode(r?))
            .collect()
    }
    fn remove(db: &Connection, id: &Self::Key) -> Result<()> {
        if db.execute(
            "DELETE FROM wire_records WHERE kind=? AND id=?",
            [Self::NAME, &id.to_string()],
        )? == 0
        {
            return Err(Error::Rpc(ErrorCode::NotFound));
        }
        Ok(())
    }
}
macro_rules! record {
    ($ty:ty,$key:ty,$field:ident) => {
        impl Record for $ty {
            type Key = $key;
            const NAME: &'static str = stringify!($ty);
            fn id(&self) -> &Self::Key {
                &self.$field
            }
        }
    };
}
pub(super) use record;
record!(Bot, BotId, bot_id);
record!(Group, GroupId, group_id);
record!(FallbackChain, FallbackChainId, chain_id);
record!(SessionSummary, SessionId, session_id);
