//! Deep session management operations: lossless fork, immutable branch edit-and-regenerate,
//! idempotent precision retry, permanent deletion (preserving spend & canonical ledgers),
//! and read-only chunked redacted Markdown export.
use super::*;

pub(super) mod delete;
pub(super) mod export;
pub(super) mod fork;
pub(super) mod retry;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_forks (
            command_id TEXT PRIMARY KEY NOT NULL,
            source_session_id TEXT NOT NULL,
            digest TEXT NOT NULL,
            response_json TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS session_turn_retries (
            command_id TEXT PRIMARY KEY NOT NULL,
            session_id TEXT NOT NULL,
            digest TEXT NOT NULL,
            response_json TEXT NOT NULL
        );",
    )?;
    db.prepare("SELECT command_id,source_session_id,digest,response_json FROM session_forks")?;
    db.prepare("SELECT command_id,session_id,digest,response_json FROM session_turn_retries")?;
    Ok(())
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    match q {
        Q::ReadTimelineEntryTextChunk {
            session_id,
            seq,
            offset,
            max_bytes,
        } => k
            .store
            .db
            .call(move |db| sessions::text_chunk(db, session_id, seq, offset, max_bytes)),
        Q::ExportSessionMarkdown {
            session_id,
            include_tool_summaries,
            offset,
            max_bytes,
        } => export::export_markdown(k, session_id, include_tool_summaries, offset, max_bytes),
        _ => Err(Error::Invalid),
    }
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    match c {
        C::ForkSession {
            command_id,
            source_session_id,
            up_to_seq,
            title,
        } => fork::fork_session(k, command_id, source_session_id, up_to_seq, title),
        C::EditAndRegenerate { .. } => fork::edit_and_regenerate(k, s, c),
        C::RetryLastTurn {
            command_id,
            session_id,
        } => retry::retry_last_turn(k, s, command_id, session_id),
        C::DeleteSession { session_id } => delete::delete_session(k, session_id),
        _ => Err(Error::Invalid),
    }
}
