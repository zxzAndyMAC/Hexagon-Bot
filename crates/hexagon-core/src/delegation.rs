//! Test3/17 (spec 托管委托的附加合同, Q13–Q21, ADR 0086): project delegation.
//!
//! A separate project switch, never a new meaning of Broad. Only the owner's
//! shell entry turns it on or off; no model or tool has a write path. Every
//! managed decision carries `managed:<delegation_id>:<generation>` and is
//! re-verified against the current grant in the committing transaction, so a
//! decision prepared before off/on, a restart or a project switch cannot land.
//! Cost model: an unreadable grant reads as OFF — a false "off" costs one
//! owner decision; a false "on" spends an unreviewed effect.
use crate::db::Db;
use rusqlite::OptionalExtension;

#[derive(Debug, thiserror::Error)]
pub enum DelegationError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("trace: {0}")]
    Trace(#[from] crate::trace::TraceError),
}

/// The correction rounds one business decision may spend (spec: 三轮).
pub const MAX_ROUNDS: i64 = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct DelegationStatus {
    pub enabled: bool,
    /// Enabled but paused by the owner: no new decisions, cards with the owner.
    pub paused: bool,
    #[ts(type = "number")]
    pub generation: i64,
    pub delegation_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub delegation_id: String,
    pub generation: i64,
}

impl Grant {
    /// The actor recorded on every decision this grant makes.
    pub fn actor(&self) -> String {
        format!("managed:{}:{}", self.delegation_id, self.generation)
    }
}

pub fn status(db: &Db, project_id: &str) -> DelegationStatus {
    // Execution keeps fail-closed semantics. The I07 read surface must tell a
    // failed read apart from an owner who switched delegation off.
    read_status(db, project_id).unwrap_or_default()
}

pub(crate) fn read_status(db: &Db, project_id: &str) -> Result<DelegationStatus, rusqlite::Error> {
    let row: Option<(String, i64, i64, i64)> = db
        .conn()
        .query_row(
            "SELECT delegation_id, generation, enabled, paused FROM project_delegations WHERE project_id=?1",
            [project_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    Ok(match row {
        Some((id, generation, 1, paused)) => DelegationStatus {
            enabled: true,
            paused: paused == 1,
            generation,
            delegation_id: Some(id),
        },
        Some((_, generation, _, _)) => DelegationStatus {
            enabled: false,
            paused: false,
            generation,
            delegation_id: None,
        },
        None => DelegationStatus::default(),
    })
}

impl DelegationStatus {
    pub(crate) fn active(&self) -> bool {
        self.enabled && !self.paused && self.delegation_id.is_some()
    }
}

/// The active grant, if delegation is on.
pub fn current(db: &Db, project_id: &str) -> Option<Grant> {
    let s = status(db, project_id);
    s.active().then_some(())?;
    Some(Grant {
        delegation_id: s.delegation_id?,
        generation: s.generation,
    })
}

/// Whether `actor` names the grant that is active right now.
pub fn actor_is_current(db: &Db, project_id: &str, actor: &str) -> bool {
    current(db, project_id).is_some_and(|grant| grant.actor() == actor)
}

fn set(
    db: &Db,
    project_id: &str,
    enabled: bool,
    paused: bool,
) -> Result<DelegationStatus, DelegationError> {
    let started = std::time::Instant::now();
    // The switch and its trace record land together: a grant without its
    // `delegation_changed` fact once could not be explained afterwards.
    let tx = db.conn().unchecked_transaction()?;
    let before = status(db, project_id);
    // Every change (on/off/pause/resume) moves the generation, so a decision
    // prepared before it can never commit. Turning on mints a fresh grant id;
    // pause/resume keep the grant the owner explained once.
    let id = match (&before.delegation_id, enabled && before.enabled) {
        (Some(id), true) => id.clone(),
        _ => format!("d{:x}{:x}", before.generation + 1, nanos()),
    };
    db.conn().execute(
        "INSERT INTO project_delegations(project_id, delegation_id, generation, enabled, paused)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(project_id) DO UPDATE SET delegation_id=excluded.delegation_id,
           generation=excluded.generation, enabled=excluded.enabled, paused=excluded.paused,
           changed_at=datetime('now')",
        rusqlite::params![
            project_id,
            id,
            before.generation + 1,
            enabled as i64,
            (enabled && paused) as i64
        ],
    )?;
    let after = status(db, project_id);
    // ui-redesign 16b (managed#running「14:20 · 你开启了托管 · 原模式「帮我批准」」): the row
    // names what changed and the approval mode the project keeps (delegation never
    // rewrites it), so the timeline does not have to guess from enabled/paused alone.
    let change = match (before.enabled, before.paused, after.enabled, after.paused) {
        (false, _, true, _) => "on",
        (true, _, false, _) => "off",
        (true, false, true, true) => "pause",
        (true, true, true, false) => "resume",
        _ => "unchanged",
    };
    let mode = crate::approval_mode::read(db, project_id)
        .ok()
        .map(|status| status.mode.as_str());
    db.append_event(
        project_id,
        crate::trace::EventKind::System,
        serde_json::json!({"kind":"delegation_changed","enabled":after.enabled,"paused":after.paused,
            "generation":after.generation,"delegation_id":after.delegation_id,"actor":"owner",
            "change":change,"approval_mode":mode}),
        None,
        None,
    )?;
    tx.commit()?;
    crate::diag::note(
        crate::diag::CLASS_JUDGE,
        false,
        Some(project_id),
        None,
        None,
        None,
        "delegation",
        match (after.enabled, after.paused) {
            (true, false) => "enabled",
            (true, true) => "paused",
            _ => "disabled",
        },
        started,
    );
    Ok(after)
}

/// Owner turns delegation on: a fresh grant and generation.
pub fn enable(db: &Db, project_id: &str) -> Result<DelegationStatus, DelegationError> {
    set(db, project_id, true, false)
}

/// Owner turns delegation off: the generation moves on, so any decision still
/// in flight under the old grant fails its commit check.
pub fn disable(db: &Db, project_id: &str) -> Result<DelegationStatus, DelegationError> {
    set(db, project_id, false, false)
}

/// Owner pauses or resumes an enabled delegation. Paused = no new decisions
/// and taken-over cards back with the owner; resuming keeps the grant id.
/// Pausing a disabled delegation is a no-op change that still records state.
pub fn set_paused(
    db: &Db,
    project_id: &str,
    paused: bool,
) -> Result<DelegationStatus, DelegationError> {
    let enabled = status(db, project_id).enabled;
    set(db, project_id, enabled, paused)
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Rounds already spent on one business decision. Cost model: an
/// unreadable budget reads as exhausted — a false "exhausted" ends one item
/// with its fixed fallback; a false "fresh" lets a decision loop past the
/// three-round contract. A missing row is a genuine zero.
pub fn rounds(db: &Db, project_id: &str, key: &str) -> i64 {
    use rusqlite::OptionalExtension;
    match db
        .conn()
        .query_row(
            "SELECT rounds FROM managed_budgets WHERE project_id=?1 AND decision_key=?2",
            rusqlite::params![project_id, key],
            |r| r.get(0),
        )
        .optional()
    {
        Ok(found) => found.unwrap_or(0),
        Err(_) => MAX_ROUNDS,
    }
}

/// Spend one round; returns the count after spending. Never decreases.
pub fn spend_round(db: &Db, project_id: &str, key: &str) -> Result<i64, rusqlite::Error> {
    db.conn().execute(
        "INSERT INTO managed_budgets(project_id, decision_key, rounds) VALUES (?1, ?2, 1)
         ON CONFLICT(project_id, decision_key) DO UPDATE SET rounds=rounds+1, updated_at=datetime('now')",
        rusqlite::params![project_id, key],
    )?;
    Ok(rounds(db, project_id, key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn db() -> Db {
        let db = Db::open_in_memory().unwrap();
        db.conn()
            .execute(
                "INSERT INTO projects (id, dir, name, mode) VALUES ('p1','/tmp/x','x','pack')",
                [],
            )
            .unwrap();
        db
    }

    #[test]
    fn off_by_default_and_every_change_moves_the_generation() {
        let db = db();
        assert!(current(&db, "p1").is_none());
        let on = enable(&db, "p1").unwrap();
        let grant = current(&db, "p1").unwrap();
        assert_eq!(grant.generation, on.generation);
        assert!(actor_is_current(&db, "p1", &grant.actor()));
        disable(&db, "p1").unwrap();
        assert!(
            !actor_is_current(&db, "p1", &grant.actor()),
            "a stale grant never commits"
        );
        let again = enable(&db, "p1").unwrap();
        assert!(again.generation > on.generation);
        assert!(
            !actor_is_current(&db, "p1", &grant.actor()),
            "off/on issues a new grant"
        );
    }

    #[test]
    fn the_change_fact_names_the_transition_and_the_kept_approval_mode() {
        let db = db();
        enable(&db, "p1").unwrap();
        set_paused(&db, "p1", true).unwrap();
        set_paused(&db, "p1", false).unwrap();
        disable(&db, "p1").unwrap();
        let mut stmt = db
            .conn()
            .prepare(
                "SELECT json_extract(payload,'$.change'), json_extract(payload,'$.approval_mode')
                 FROM events WHERE json_extract(payload,'$.kind')='delegation_changed' ORDER BY id",
            )
            .unwrap();
        let rows: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let changes: Vec<&str> = rows.iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(changes, ["on", "pause", "resume", "off"]);
        assert!(rows.iter().all(|(_, m)| !m.is_empty()));
    }

    #[test]
    fn corrupt_rows_read_as_off() {
        let db = db();
        enable(&db, "p1").unwrap();
        db.conn()
            .execute("PRAGMA ignore_check_constraints=ON", [])
            .unwrap();
        db.conn()
            .execute("UPDATE project_delegations SET enabled=7", [])
            .unwrap();
        assert!(current(&db, "p1").is_none());
    }

    proptest! {
        // Budgets only grow, whatever order of spends and off/on toggles.
        #[test]
        fn budgets_are_monotonic(ops in proptest::collection::vec(0u8..3, 1..20)) {
            let db = db();
            let mut last = 0;
            for op in ops {
                match op {
                    0 => { let now = spend_round(&db, "p1", "permission:a1").unwrap(); prop_assert!(now > last); last = now; }
                    1 => { enable(&db, "p1").unwrap(); }
                    _ => { disable(&db, "p1").unwrap(); }
                }
                prop_assert_eq!(rounds(&db, "p1", "permission:a1"), last);
            }
        }
    }
}
