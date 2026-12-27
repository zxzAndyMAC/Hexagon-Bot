use super::shadow_precompact::ShadowSession;
use crate::{Error, Result};
use hex_core::{
    AccountCandidate, AccountHealth, AccountSwitchDecision as Decision, BillingScope,
    ConsumedHumanApproval, ContentDigest, EpochAccount, ExecutionHostId, PoolId, Revision,
    SecretRefUri,
};
use rusqlite::{Connection, TransactionBehavior, params};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub fn register(
    db: &Connection,
    id: &str,
    provider: &str,
    label: &str,
    uri: &str,
    priority: i64,
    now: u64,
) -> Result<()> {
    if SecretRefUri::parse(uri).is_none()
        || [id, provider].iter().any(|s| {
            s.is_empty()
                || s.len() > 128
                || !s
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        })
        || hex_core::SecretRedactor::new().inspect(label).is_err()
    {
        return Err(Error::Denied);
    }
    db.execute("INSERT INTO account_profiles(account_id,provider,display_label,secret_ref,cli_home_rel,priority,updated_at_ms) VALUES (?,?,?,?,?,?,?)",
        params![id,provider,label,uri,hex_core::sha256(id.as_bytes()).to_hex(),priority,super::sql_int(now)?])?;
    Ok(())
}

pub enum Cli {
    Codex,
    Claude,
}
pub fn configure_cli(
    db: &Connection,
    id: &str,
    private_home: &Path,
    cli: Cli,
    cmd: &mut Command,
) -> Result<PathBuf> {
    let rel: String = db.query_row(
        "SELECT cli_home_rel FROM account_profiles WHERE account_id=? AND enabled=1",
        [id],
        |r| r.get(0),
    )?;
    if rel != hex_core::sha256(id.as_bytes()).to_hex() {
        return Err(Error::Denied);
    }
    crate::scm::open_dir_nofollow(private_home)?;
    crate::upgrade::private(private_home)?;
    let path = private_home.join(rel);
    crate::upgrade::private(&path)?;
    cmd.env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env(
            match cli {
                Cli::Codex => "CODEX_HOME",
                Cli::Claude => "CLAUDE_CONFIG_DIR",
            },
            &path,
        );
    Ok(path)
}

struct Profile {
    id: String,
    provider: String,
    priority: i64,
    health: AccountHealth,
}
impl Profile {
    fn candidate(&self) -> AccountCandidate<'_> {
        AccountCandidate {
            account_id: &self.id,
            provider: &self.provider,
            priority: self.priority,
            enabled: true,
            health: self.health,
        }
    }
}
fn profiles(db: &Connection) -> Result<Vec<Profile>> {
    let mut stmt=db.prepare("SELECT account_id,provider,priority,health_state,cooldown_until_ms FROM account_profiles WHERE enabled=1")?;
    Ok(stmt
        .query_map([], |r| {
            let health = match r.get::<_, String>(3)?.as_str() {
                "healthy" => AccountHealth::Healthy,
                "cooldown" => AccountHealth::CooldownUntil {
                    until_ms: r
                        .get::<_, i64>(4)?
                        .try_into()
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                },
                "soft_warn" => AccountHealth::SoftWarn { remaining_bps: 0 },
                _ => AccountHealth::Exhausted,
            };
            Ok(Profile {
                id: r.get(0)?,
                provider: r.get(1)?,
                priority: r.get(2)?,
                health,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    Sticky,
    Retry {
        account: String,
        use_shadow_draft: bool,
    },
    Exhausted,
}

pub struct AccountRouter {
    session: ShadowSession,
    epoch: u64,
    account: String,
    provider: String,
}
impl AccountRouter {
    /// Persist the initial choice exactly once, even across daemon restarts.
    pub fn bind(db: &mut Connection, epoch: EpochAccount<'_>) -> Result<Self> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let session = ShadowSession {
            session_id: epoch.session_id.to_string(),
            bot_id: epoch.bot_id.to_string(),
        };
        let mut router = Self {
            session,
            epoch: epoch.epoch_no,
            account: epoch.account_id.into(),
            provider: epoch.provider.into(),
        };
        tx.execute(
            "INSERT OR IGNORE INTO wire_records(kind,id,body)
             SELECT 'EpochAccount',?1,json_quote(account_id) FROM account_profiles
             WHERE account_id=?2 AND provider=?3 AND enabled=1",
            params![router.key(), router.account, router.provider],
        )?;
        (router.account, router.provider) = tx.query_row(
            "SELECT account_id,provider FROM account_profiles
             JOIN wire_records ON account_id=json_extract(body,'$')
             WHERE enabled=1 AND kind='EpochAccount' AND id=?",
            [router.key()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        router.check(&tx)?;
        tx.commit()?;
        Ok(router)
    }
    fn key(&self) -> String {
        format!(
            "{}/{}/{}",
            self.session.session_id, self.session.bot_id, self.epoch
        )
    }
    pub fn account(&self) -> &str {
        &self.account
    }

    fn check(&self, db: &Connection) -> Result<()> {
        let ok = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM wire_records WHERE kind='EpochAccount'
             AND id=? AND json_extract(body,'$')=?)
             AND coalesce((SELECT epoch_no FROM bot_context_epochs
             WHERE session_id=? AND bot_id=? AND status='active'),1)=?",
            params![
                self.key(),
                self.account,
                self.session.session_id,
                self.session.bot_id,
                super::sql_int(self.epoch)?
            ],
            |r| r.get::<_, bool>(0),
        )?;
        if !ok {
            return Err(Error::Stale);
        }
        Ok(())
    }
    fn current(&self, db: &Connection) -> Result<EpochAccount<'_>> {
        self.check(db)?;
        Ok(EpochAccount {
            session_id: self
                .session
                .session_id
                .parse()
                .map_err(|_| Error::Invalid)?,
            bot_id: self.session.bot_id.parse().map_err(|_| Error::Invalid)?,
            epoch_no: self.epoch,
            account_id: &self.account,
            provider: &self.provider,
            anchor: self.session.anchor(db)?,
        })
    }
    pub fn preview(
        &self,
        db: &Connection,
        target: &str,
        tokens: u64,
        rate: u64,
    ) -> Result<(Decision<'_>, ContentDigest)> {
        let e = self.current(db)?;
        let accounts = profiles(db)?;
        let candidate = accounts
            .iter()
            .find(|p| p.id == target)
            .ok_or(Error::Denied)?
            .candidate();
        Ok((
            e.preview_switch(target, tokens, rate),
            e.switch_action_digest(&candidate, tokens, rate)
                .ok_or(Error::Denied)?,
        ))
    }

    pub fn confirm(
        &mut self,
        db: &mut Connection,
        target: &str,
        tokens: u64,
        rate: u64,
        approval: ConsumedHumanApproval,
        now: u64,
    ) -> Result<()> {
        self.confirm_with_draft(db, target, tokens, rate, approval, now, false)
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn confirm_with_draft(
        &mut self,
        db: &mut Connection,
        target: &str,
        tokens: u64,
        rate: u64,
        approval: ConsumedHumanApproval,
        now: u64,
        use_draft: bool,
    ) -> Result<()> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let accounts = profiles(&tx)?;
        let candidate = accounts
            .iter()
            .find(|p| p.id == target)
            .ok_or(Error::Denied)?
            .candidate();
        let new = self
            .current(&tx)?
            .confirm_switch(&candidate, tokens, rate, approval)
            .ok_or(Error::Denied)?;
        let (epoch, provider) = (new.epoch_no, new.provider.to_owned());
        let id = if use_draft {
            self.session.promote(&tx, new.anchor, now)?
        } else {
            self.session
                .rotate(&tx, new.anchor.source_through_seq, None, now)?
        };
        let assigned: i64 = tx.query_row(
            "SELECT epoch_no FROM bot_context_epochs WHERE context_epoch_id=?",
            [id],
            |r| r.get(0),
        )?;
        if assigned != super::sql_int(epoch)? {
            return Err(Error::Stale);
        }
        tx.execute(
            "INSERT INTO wire_records VALUES('EpochAccount',?,json_quote(?))",
            params![
                format!(
                    "{}/{}/{}",
                    self.session.session_id, self.session.bot_id, epoch
                ),
                target
            ],
        )?;
        tx.execute(
            "DELETE FROM shadow_compaction_drafts WHERE session_id=? AND bot_id=?",
            params![self.session.session_id, self.session.bot_id],
        )?;
        tx.commit()?;
        self.epoch = epoch;
        self.provider = provider;
        self.account = target.into();
        Ok(())
    }

    pub fn response(
        &mut self,
        db: &mut Connection,
        responding: &str,
        status: u16,
        headers: &[(&str, &str)],
        now: u64,
        anchor: hex_core::ShadowAnchor,
    ) -> Result<Route> {
        if responding != self.account {
            return Ok(Route::Sticky);
        }
        let scope = BillingScope {
            host_id: ExecutionHostId::local_host(),
            provider: self.provider.clone(),
            account_key: self.account.clone(),
            pool_id: PoolId::new(self.provider.clone()),
        };
        let windows: Vec<_> = hex_telemetry::parse_rate_limit_headers_for_scope(
            &scope,
            headers,
            now,
            hex_telemetry::DEFAULT_HEADER_TTL_MS,
            Revision::initial(),
        )
        .into_iter()
        .flat_map(|(_, s)| s.windows)
        .collect();
        let delay = windows
            .iter()
            .find(|w| w.window_id == "retry_after")
            .and_then(|w| w.reset_at)
            .and_then(|t| t.as_u64().checked_sub(now));
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.check(&tx)?;
        let accounts = profiles(&tx)?;
        let candidates: Vec<_> = accounts.iter().map(Profile::candidate).collect();
        let matched = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM shadow_compaction_drafts WHERE session_id=? AND bot_id=?
             AND source_through_seq=? AND workspace_generation=? AND plan_fingerprint=?)",
            params![
                self.session.session_id,
                self.session.bot_id,
                super::sql_int(anchor.source_through_seq)?,
                super::sql_int(anchor.workspace_generation)?,
                anchor.approved_plan_fp.to_hex()
            ],
            |r| r.get::<_, bool>(0),
        )?;
        let e = EpochAccount {
            session_id: self
                .session
                .session_id
                .parse()
                .map_err(|_| Error::Invalid)?,
            bot_id: self.session.bot_id.parse().map_err(|_| Error::Invalid)?,
            epoch_no: self.epoch,
            account_id: &self.account,
            provider: &self.provider,
            anchor,
        };
        let (choice, health) = e.on_response(
            responding,
            status,
            delay,
            now,
            &candidates,
            matched.then_some(anchor),
        );
        if let Some(AccountHealth::CooldownUntil { until_ms }) = health {
            tx.execute(
                "UPDATE account_profiles SET health_state='cooldown',cooldown_until_ms=?,updated_at_ms=? WHERE account_id=?",
                params![super::sql_int(until_ms)?,super::sql_int(now)?,responding])?;
        } else if let Some(used) = windows
            .iter()
            .filter(|w| w.window_id != "retry_after")
            .filter_map(|w| w.used_bps)
            .max()
        {
            let state = match used.as_u16() {
                10000 => "exhausted",
                9000.. => "soft_warn",
                _ => "healthy",
            };
            tx.execute(
                "UPDATE account_profiles SET health_state=?,cooldown_until_ms=NULL,updated_at_ms=? WHERE account_id=?",
                params![state,super::sql_int(now)?,responding])?;
        }
        let result = match choice {
            Decision::FailoverNow {
                target_account_id,
                use_shadow_draft,
            } => {
                tx.execute(
                    "UPDATE wire_records SET body=json_quote(?) WHERE kind='EpochAccount' AND id=?",
                    params![target_account_id, self.key()],
                )?;
                Route::Retry {
                    account: target_account_id.into(),
                    use_shadow_draft,
                }
            }
            Decision::AllExhausted => Route::Exhausted,
            _ => Route::Sticky,
        };
        tx.commit()?;
        if let Route::Retry { account, .. } = &result {
            self.account.clone_from(account)
        }
        Ok(result)
    }
}
