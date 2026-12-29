//! Typed projections in the existing WAL single writer. Keep protocol sessions
//! disjoint from private P1 attempt IDs (which authorize process operations).
use super::*;
use rusqlite::{OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
pub(super) fn json<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|_| Error::Invalid)
}

// QueryResult / StreamEvent and up to 128 six-byte ID escapes fit in the reserve.
pub(super) const FRAME_PAYLOAD_BUDGET: usize = MAX_FRAME - 1024;

#[derive(Clone, Copy)]
pub(super) struct FrameBudget(usize);

impl FrameBudget {
    pub(super) fn for_list(empty: &impl Serialize) -> Result<Self> {
        Self::for_shell(empty, FRAME_PAYLOAD_BUDGET)
    }

    // Encode the actual response with the variable arrays empty, brackets included.
    pub(super) fn for_shell(shell: &impl Serialize, limit: usize) -> Result<Self> {
        limit
            .min(FRAME_PAYLOAD_BUDGET)
            .checked_sub(json(shell)?.len())
            .map(Self)
            .ok_or(Error::Rpc(ErrorCode::QuotaExhausted))
    }

    pub(super) fn try_push<T: Serialize>(&mut self, item: &T, comma: bool) -> Result<bool> {
        let bytes = json(item)?.len() + usize::from(comma);
        if bytes > self.0 {
            return Ok(false);
        }
        self.0 -= bytes;
        Ok(true)
    }

    pub(super) fn take_vec<T: Serialize>(mut self, rows: Vec<T>) -> Result<Vec<T>> {
        let mut kept = Vec::new();
        for row in rows {
            if self.try_push(&row, !kept.is_empty())? {
                kept.push(row);
            }
        }
        Ok(kept)
    }
}

pub(super) fn fit_frame_vec<T: Serialize, S: Serialize>(
    rows: Vec<T>,
    wrap: impl Fn(Vec<T>) -> S,
) -> Result<S> {
    let budget = FrameBudget::for_list(&wrap(vec![]))?;
    Ok(wrap(budget.take_vec(rows)?))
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
fn has_disallowed_display_char(s: &str) -> bool {
    s.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{feff}'
            )
    })
}
fn ascii_shannon_entropy(s: &str) -> f64 {
    let mut counts = [0usize; 128];
    for b in s.bytes() {
        counts[b as usize] += 1;
    }
    let len = s.len() as f64;
    counts
        .into_iter()
        .filter(|&n| n > 0)
        .map(|n| {
            let p = n as f64 / len;
            -p * p.log2()
        })
        .sum()
}
fn has_ascii_opaque_secret(s: &str) -> bool {
    for seg in s.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '+' | '/' | '='))
    {
        if seg.len() >= 32 {
            return true;
        }
        if seg.len() >= 16 {
            let has_digit = seg.bytes().any(|b| b.is_ascii_digit());
            if seg.bytes().all(|b| b.is_ascii_hexdigit()) && has_digit {
                return true;
            }
            let has_upper = seg.bytes().any(|b| b.is_ascii_uppercase());
            let has_lower = seg.bytes().any(|b| b.is_ascii_lowercase());
            let has_b64_sym = seg.bytes().any(|b| matches!(b, b'+' | b'/' | b'='));
            if ((has_upper && has_lower && has_digit)
                || ((has_upper || has_lower || has_digit) && has_b64_sym))
                && ascii_shannon_entropy(seg) >= 3.5
            {
                return true;
            }
        }
    }
    for word in s.split(|c: char| !c.is_ascii_alphanumeric() && c != '-') {
        if !word.contains('-') {
            continue;
        }
        let mixed_segs = word
            .split('-')
            .filter(|seg| {
                seg.bytes().any(|b| b.is_ascii_uppercase())
                    && seg.bytes().any(|b| b.is_ascii_lowercase())
                    && seg.bytes().any(|b| b.is_ascii_digit())
            })
            .count();
        if mixed_segs >= 2 {
            return true;
        }
        let compact_len = word.bytes().filter(|&b| b != b'-').count();
        if compact_len >= 16
            && word
                .bytes()
                .filter(|&b| b != b'-')
                .all(|b| b.is_ascii_hexdigit())
            && word.bytes().any(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    false
}
pub(super) fn clean_display_label(s: &str, max_len: usize) -> Result<()> {
    let blocked = || Error::Rpc(ErrorCode::SecretRedactionBlocked);
    if s.trim().is_empty() || s.len() > max_len || has_disallowed_display_char(s) {
        return Err(blocked());
    }
    hex_core::SecretRedactor::new()
        .inspect(s)
        .map_err(|_| blocked())?;
    if has_ascii_opaque_secret(s) {
        return Err(blocked());
    }
    Ok(())
}
pub(super) fn clean_service_name(s: &str, max_len: usize) -> Result<()> {
    let blocked = || Error::Rpc(ErrorCode::SecretRedactionBlocked);
    clean_display_label(s, max_len)?;
    let lower = s.to_ascii_lowercase();
    if lower.contains(['/', '\\'])
        || [
            "raw_path",
            "api_key",
            "api-key",
            "file:",
            "%2f",
            "%5c",
            "%25",
            "://",
            "data:",
            "authorization:",
            "bearer ",
            "token=",
            "password=",
            "secret=",
            "-----begin ",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
            .any(|word| {
                ["sk-", "ghp_", "github_pat_", "xoxb-", "xoxp-"]
                    .iter()
                    .any(|p| word.starts_with(p))
            })
    {
        return Err(blocked());
    }
    Ok(())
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

#[cfg(test)]
mod d82_name_guard_tests {
    use super::*;

    #[test]
    fn positive_display_and_service_names_pass() {
        let service_positives = [
            "Bailian Token Plan",
            "OpenAI Token Proxy",
            "API Key Manager",
            "OAuth Gateway",
            "OpenAI-Compatible-V2",
            "Bailian-Token-Plan-2026",
            "DeepSeek-V4.1-Flash",
            "阿里云百炼大模型服务平台",
            "阿里云百炼 Token 套餐",
            "Auth Token Reviewer",
        ];
        for name in service_positives {
            assert!(
                clean_service_name(name, 128).is_ok(),
                "clean_service_name must accept {name:?}"
            );
            assert!(
                clean_display_label(name, 128).is_ok(),
                "clean_display_label must accept {name:?}"
            );
        }
        assert!(clean_display_label("FlowForge-三引擎实战群-V16", 128).is_ok());
        assert!(clean_service_name("FlowForge-三引擎实战群-V16", 128).is_ok());
    }

    #[test]
    fn negative_secrets_and_control_chars_fail_closed() {
        let shared_negatives = [
            "sk-proj-0123456789abcdef",
            "ghp_0123456789abcdef0123",
            "AKIAIOSFODNN7EXAMPLE",
            "Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.abcd",
            "token=mysecretvalue123",
            "token: supersecret99",
            "api_key=abc12345",
            "password=hunter2",
            "-----BEGIN PRIVATE KEY-----",
            "A9k7g2Zt5Q1hM3xP",
            "deadbeefcafebabe1234",
            "aB9k-7G2z-T5q1-H8mN",
            "550e8400-e29b-41d4-a716-446655440000",
            "bad\u{202e}name",
        ];
        for bad in shared_negatives {
            assert!(
                matches!(
                    clean_display_label(bad, 128),
                    Err(Error::Rpc(ErrorCode::SecretRedactionBlocked))
                ),
                "clean_display_label must reject {bad:?}"
            );
            assert!(
                matches!(
                    clean_service_name(bad, 128),
                    Err(Error::Rpc(ErrorCode::SecretRedactionBlocked))
                ),
                "clean_service_name must reject {bad:?}"
            );
        }
        assert!(matches!(
            clean_service_name("foo/bar", 128),
            Err(Error::Rpc(ErrorCode::SecretRedactionBlocked))
        ));
    }
}
