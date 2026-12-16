//! Accounting has its own queue, locks and checkpoint budget. Late usage
//! deliberately needs no join to the current attempt in the conversation DB.
use crate::ids::{AttemptId, RequestId};
use crate::{Result, store::actor::Actor};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::path::Path;
use uuid::Uuid;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Domain {
    Local = 0,
    Account = 1,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Source {
    Exact = 0,
    ObservedLocal = 1,
    Estimated = 2,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Usage {
    pub attempt_id: AttemptId,
    pub request_id: RequestId,
    pub domain: Domain,
    pub sample: u64,
    pub input: u64,
    pub output: u64,
    pub source: Source,
}

/// Local ledger observation. This table has neither a provider billing
/// scope nor a validity window, so it cannot reconstruct either one.
pub struct StoredQuota {
    pub account: Uuid,
    pub remaining_units: u32,
    pub source: Source,
    pub authoritative: bool,
}

#[derive(Clone)]
pub struct Telemetry(std::sync::Arc<subscription::Database>);
impl Telemetry {
    pub fn open(root: &Path) -> Result<Self> {
        Self::open_database(&crate::upgrade::database_dir(root)?)
    }
    pub(crate) fn open_database(root: &Path) -> Result<Self> {
        let path = root.join("telemetry.sqlite");
        subscription::open(&path, || {
            Actor::open(
                &path,
                *b"HXTL",
                None,
                "
            CREATE TABLE usage_records(
            id BLOB PRIMARY KEY NOT NULL,attempt_id BLOB NOT NULL,request_id BLOB NOT NULL,
            accounting_domain INTEGER NOT NULL,event_seq_or_sample_id INTEGER NOT NULL,
            input_tokens INTEGER NOT NULL,output_tokens INTEGER NOT NULL,source INTEGER NOT NULL,
            UNIQUE(attempt_id,request_id,accounting_domain,event_seq_or_sample_id));
            CREATE TABLE quota_snapshots(id BLOB PRIMARY KEY NOT NULL,account BLOB NOT NULL,
            remaining INTEGER NOT NULL,source INTEGER NOT NULL);
            CREATE INDEX by_account ON quota_snapshots(account);",
            )
        })
    }
    pub(crate) fn actor(&self) -> &Actor {
        &self.0.actor
    }
    pub fn record(&self, u: Usage) -> Result<bool> {
        self.actor().write(move |db| {
            Ok(db.execute(
                "INSERT INTO usage_records VALUES(?,?,?,?,?,?,?,?) ON
                 CONFLICT(attempt_id,request_id,accounting_domain,event_seq_or_sample_id) DO
                 NOTHING",
                params![
                    Uuid::now_v7(),
                    u.attempt_id,
                    u.request_id,
                    u.domain as i32,
                    amount(u.sample)?,
                    amount(u.input)?,
                    amount(u.output)?,
                    u.source as i32
                ],
            )? == 1)
        })
    }
    pub fn output(&self, attempt: AttemptId, d: Domain) -> Result<i64> {
        self.actor().call(move |db| {
            Ok(db.query_row(
                "SELECT coalesce(sum(output_tokens),0) FROM usage_records WHERE attempt_id=?
                 AND accounting_domain=?",
                params![attempt, d as i32],
                |r| r.get(0),
            )?)
        })
    }
    pub fn quota(&self, account: Uuid, remaining: u32, source: Source) -> Result<()> {
        self.actor().write(move |db| {
            db.execute(
                "INSERT INTO quota_snapshots VALUES(?,?,?,?)",
                params![Uuid::now_v7(), account, remaining, source as i32],
            )?;
            Ok(())
        })
    }
    pub fn latest(&self, account: Uuid) -> Result<StoredQuota> {
        self.actor().call(move |db| {
            Ok(db.query_row(
                "SELECT remaining,source FROM quota_snapshots WHERE account=? ORDER BY
                 rowid DESC LIMIT 1",
                [account],
                |r| {
                    let source = match r.get::<_, i64>(1)? {
                        0 => Source::Exact,
                        1 => Source::ObservedLocal,
                        2 => Source::Estimated,
                        other => return Err(rusqlite::Error::IntegralValueOutOfRange(1, other)),
                    };
                    Ok(StoredQuota {
                        account,
                        remaining_units: r.get(0)?,
                        source,
                        authoritative: matches!(source, Source::Exact),
                    })
                },
            )?)
        })
    }
}
fn amount(v: u64) -> Result<i64> {
    i64::try_from(v).map_err(|_| crate::Error::Invalid)
}
pub mod collectors;
mod subscription;
pub use subscription::Subscription;
