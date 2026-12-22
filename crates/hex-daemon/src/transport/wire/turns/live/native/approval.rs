//! Effective permission policy, native tool review and single-use commit.
use super::*;
use crate::transport::wire::turns::approval as ledger;
use agent::live::{NativeAuthority, NativeCall, NativeReceipt};
use hex_core::{
    SessionPermissionMode as Mode, ToolPermissionVerdict as Verdict, ToolRiskClass as Risk,
};
use serde_json::Value;

fn mode(v: SessionPermissionMode) -> Mode {
    match v {
        SessionPermissionMode::ReadOnlyPlan => Mode::ReadOnlyPlan,
        SessionPermissionMode::ControlledApproval => Mode::ControlledApproval,
        SessionPermissionMode::WorkspaceAuto => Mode::WorkspaceAuto,
        SessionPermissionMode::FullAutonomy => Mode::FullAutonomy,
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Policy {
    pub(super) requested: Mode,
    pub(super) ancestor: Mode,
    pub(super) organization: Mode,
    pub(super) capability: Mode,
    tier: AutonomyTier,
}

impl Policy {
    pub(super) fn effective(&self) -> Mode {
        self.requested
            .resolve_effective(
                self.organization.to_autonomy_level(),
                Some(self.ancestor.to_autonomy_level()),
            )
            .min(self.capability)
    }
}

impl NativePlan {
    pub(in crate::transport::wire::turns::live) fn check(
        &self,
        db: &Connection,
        lane: &Lane,
    ) -> Result<()> {
        require(self.rights == policy(db, lane)?)?;
        if let Some(channel) = &self.channel {
            return require(channel.current());
        }
        // A stateless read cannot restart a native session or repeat a dispatched turn.
        require(
            self.rights.effective() == Mode::ReadOnlyPlan
                && !lane.has_tool()
                && lane.pending.is_none(),
        )?;
        require(db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM native_turns WHERE session=?
                 AND (pending=1 OR (subject=? AND backend=? AND native_id IS NOT NULL)))
             AND NOT EXISTS(SELECT 1 FROM live_grants WHERE turn=? AND request<>?)
             AND NOT EXISTS(SELECT 1 FROM resume_checkpoints c WHERE c.turn=?
                 AND NOT EXISTS(SELECT 1 FROM live_starts s JOIN live_grants g ON g.run=s.run
                    WHERE g.request=? AND s.command=c.command AND c.attempts=0))",
            rusqlite::params![
                lane.active.session_id.as_str(),
                lane.active.summary.bot_id.as_str(),
                self.route.id.as_str(),
                lane.active.turn_id.as_str(),
                self.request,
                parse::<Uuid>(lane.active.turn_id.as_str())?,
                self.request,
            ],
            |r| r.get::<_, bool>(0),
        )?)
    }
}

pub(super) fn policy(db: &Connection, lane: &Lane) -> Result<Policy> {
    lane.check(db)?;
    let session = SessionSummary::get(db, &lane.active.session_id)?;
    require(!session.archived)?;
    let bot = Bot::get(db, &lane.active.summary.bot_id)?;
    let mut parent = session.parent_session_id.clone();
    let mut ancestor = Mode::FullAutonomy;
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = parent {
        require(seen.len() < 64 && seen.insert(id.clone()))?;
        let s = SessionSummary::get(db, &id)?;
        require(!s.archived)?;
        ancestor = ancestor.min(mode(s.permission_mode));
        parent = s.parent_session_id;
    }
    let slot = lane
        .state
        .chain()
        .slot(lane.state.active_slot_index().ok_or(Error::Stale)?)
        .ok_or(Error::Stale)?;
    let chain = FallbackChain::get(db, &bot.fallback_chain_id)?;
    require(
        chain
            .slots
            .iter()
            .filter(|s| {
                s.backend_id == lane.active.summary.backend_id
                    && s.model_id == lane.active.summary.model_id
                    && s.health == FallbackSlotHealth::Ready
            })
            .all(|s| s.permission_profile == slot.permission_profile),
    )?;
    let capability = match bot.tool_permissions {
        ToolPermissionProfile::StandardWorkspace
        | ToolPermissionProfile::Custom {
            allow_write: true, ..
        } => match slot.permission_profile.as_deref() {
            None | Some("full_autonomy") => Mode::FullAutonomy,
            Some("workspace_auto") => Mode::WorkspaceAuto,
            Some("controlled_approval") => Mode::ControlledApproval,
            _ => Mode::ReadOnlyPlan,
        },
        _ => Mode::ReadOnlyPlan,
    };
    Ok(Policy {
        requested: mode(session.permission_mode),
        ancestor,
        capability,
        organization: Mode::from_autonomy_level(ledger::level(
            settings::load(db)?.default_autonomy_tier,
        )),
        tier: ledger::effective(db, &session)?,
    })
}

pub(super) enum Operation {
    Read,
    Write {
        path: String,
        text: String,
        before: Option<String>,
    },
}

impl Operation {
    pub(super) fn risk(&self) -> Risk {
        match self {
            Self::Read => Risk::ReadOnlyProbe,
            Self::Write {
                before: Some(_), ..
            } => Risk::DestructiveMutation,
            Self::Write { .. } => Risk::WorkspaceWrite,
        }
    }

    pub(super) fn parse(request: &Value, root: &w3_work::files::Root) -> Result<Self> {
        let (input, tool) = if let Some(name) = request["tool_name"].as_str() {
            (&request["input"], name)
        } else if request["item"]["type"] == "fileChange" {
            let changes = request["item"]["changes"].as_array().ok_or(Error::Denied)?;
            require(changes.len() == 1 && changes[0]["kind"]["type"] == "add")?;
            (&changes[0], "Add")
        } else {
            let call = &request["toolCall"];
            let name = match call["kind"].as_str() {
                Some("edit") => "Write",
                Some("read" | "search") => "Read",
                _ => return Err(Error::Denied),
            };
            (&call["rawInput"], name)
        };
        let raw = input["file_path"]
            .as_str()
            .or_else(|| input["path"].as_str())
            .ok_or(Error::Denied)?;
        let target = Path::new(raw);
        let path = if target.is_absolute() {
            target
                .strip_prefix(root.path())
                .map_err(|_| Error::Denied)?
                .to_str()
                .ok_or(Error::Denied)?
        } else {
            raw
        };
        require(
            !path.is_empty()
                && path.len() <= 240
                && !path.chars().any(char::is_control)
                && !path.split('/').any(|s| s.is_empty() || s.starts_with('.')),
        )?;
        tools::check_ancestors_and_file(&root.shield()?, path, false).map_err(|_| Error::Denied)?;
        if matches!(tool, "Read" | "Grep" | "Glob") {
            return Ok(Self::Read);
        }
        let existing = match root.text(path) {
            Ok(old) => Some(old),
            Err(Error::Rpc(ErrorCode::NotFound)) => None,
            Err(err) => return Err(err),
        };
        let text = match tool {
            "Add" if existing.is_none() => input["diff"].as_str().ok_or(Error::Denied)?.to_owned(),
            "Write" => input["content"].as_str().ok_or(Error::Denied)?.to_owned(),
            "Edit" => {
                let old = existing.as_deref().ok_or(Error::Denied)?;
                let from = input["old_string"].as_str().ok_or(Error::Denied)?;
                let to = input["new_string"].as_str().ok_or(Error::Denied)?;
                require(!from.is_empty() && old.matches(from).count() == 1)?;
                old.replacen(from, to, 1)
            }
            _ => return Err(Error::Denied),
        };
        require(text.len() <= 48 * 1024)?;
        Ok(Self::Write {
            path: path.into(),
            text,
            before: existing.as_deref().map(w3_work::files::sha),
        })
    }
}

fn inspect_write(
    redactor: &core::SecretRedactor,
    path: &str,
    text: &str,
    before: Option<&str>,
) -> Result<()> {
    if before.is_some_and(|h| {
        h.len() != 64 || !h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }) {
        return Err(Error::Denied);
    }
    redactor.inspect(path).map_err(|_| Error::Denied)?;
    redactor.inspect(text).map_err(|_| Error::Denied)
}

pub(super) struct Approved {
    call: NativeCall,
    authority: NativeAuthority,
    expires: Instant,
    operation: Operation,
}

impl NativeRun {
    pub(super) async fn review_operation(
        &self,
        call: &NativeCall,
        request: &Value,
    ) -> Result<Option<NativeReceipt>> {
        let root = self.root.as_ref().ok_or(Error::Denied)?;
        self.current()?;
        require(
            self.active.load(Ordering::Acquire) && call.binding == self.binding && call.turn == 1,
        )?;
        let operation = Operation::parse(request, root)?;
        require(call.risk == operation.risk())?;
        let mut authority = NativeAuthority::Policy;
        let expires = self
            .binding
            .expires
            .min(Instant::now() + Duration::from_secs(60));
        if let Operation::Write { path, text, before } = &operation {
            let effective = self.binding.mode();
            require(effective != Mode::ReadOnlyPlan)?;
            let human = call.verdict != Verdict::AutoAllow || effective == Mode::ControlledApproval;
            inspect_write(&self.redactor, path, text, before.as_deref())?;
            let call_id = call.digest.to_hex();
            let target = format!(
                "{path} {} → {} [{call_id}/{}]",
                before.as_deref().unwrap_or("new"),
                w3_work::files::sha(text),
                self.binding.generation
            );
            let input = guardian::GuardianInput {
                session_id: &self.lane.active.session_id,
                turn_id: &self.lane.active.turn_id,
                tool_call_id: &call_id,
                mode: guardian::to_guardian_mode(match effective {
                    Mode::ReadOnlyPlan => SessionPermissionMode::ReadOnlyPlan,
                    Mode::ControlledApproval => SessionPermissionMode::ControlledApproval,
                    Mode::WorkspaceAuto => SessionPermissionMode::WorkspaceAuto,
                    Mode::FullAutonomy => SessionPermissionMode::FullAutonomy,
                }),
                tool_name: "native_write",
                command_or_target: &target,
                workspace_bound_ok: true,
                requires_host_receipt: human,
                secret: &[],
                parent_cancel: &self.parent,
            };
            let decision = if human {
                GuardianVerdictKind::EscalateNeedsYou
            } else {
                GuardianVerdictKind::AllowLowRisk
            };
            let annotation = guardian::record_deterministic(
                &self.rt.store,
                &input,
                decision,
                "Native workspace edit",
            );
            if human {
                let (id, rx) = self.approvals.register(
                    &self.rt,
                    tools::approval_broker::ApprovalRequestSpec {
                        active: &self.lane.active,
                        scope_id: Some(&root.scope),
                        generation: Some(&root.generation),
                        call_id: &call_id,
                        tool_name: "native_write",
                        target: &target,
                        tier: self.policy.tier,
                        requires_host_approval_receipt: true,
                        high_severity: true,
                        guardian: Some(annotation),
                        mcp_min_autonomy: None,
                    },
                )?;
                let response = std::future::poll_fn(move |cx| {
                    use std::task::Poll;
                    if Instant::now() >= expires
                        || self.parent.is_cancelled()
                        || !self.channel.current()
                    {
                        return Poll::Ready(None);
                    }
                    match rx.try_recv() {
                        Ok(value) => Poll::Ready(Some(value)),
                        Err(mpsc::TryRecvError::Disconnected) => Poll::Ready(None),
                        Err(mpsc::TryRecvError::Empty) => {
                            let Ok(mut wake) = self.wake.lock() else {
                                return Poll::Ready(None);
                            };
                            *wake = Some(cx.waker().clone());
                            Poll::Pending
                        }
                    }
                })
                .await;
                self.approvals.remove(&id);
                if response != Some(ToolApprovalResolution::ApprovedOnce) {
                    return Ok(None);
                }
                authority = NativeAuthority::Human;
            }
        }
        self.current()?;
        let mut pending = self.pending.lock().map_err(|_| Error::Stopped)?;
        require(pending.is_none() && Instant::now() < expires)?;
        *pending = Some(Approved {
            call: call.clone(),
            authority,
            expires,
            operation,
        });
        Ok(Some(NativeReceipt {
            call: call.clone(),
            authority,
            expires,
        }))
    }

    pub(super) fn commit_operation(&self, receipt: NativeReceipt) -> Result<()> {
        let root = self.root.as_ref().ok_or(Error::Denied)?;
        let approved = self
            .pending
            .lock()
            .map_err(|_| Error::Stopped)?
            .take()
            .ok_or(Error::Denied)?;
        require(
            receipt.call == approved.call
                && receipt.expires == approved.expires
                && receipt.authority == approved.authority
                && Instant::now() < approved.expires
                && self.active.load(Ordering::Acquire),
        )?;
        self.current()?;
        if let Operation::Write { path, text, before } = approved.operation {
            let installation = self.installation.clone();
            installation.verify_content()?;
            let claim = self.checkpoint.clone();
            let root = root.clone();
            let expected = self.policy.clone();
            let lane = self.lane.clone();
            let token = self.parent.clone();
            let channel = self.channel.clone();
            let route = self.route.clone();
            let _guard = self
                .rt
                .store
                .scm
                .admission
                .try_read()
                .map_err(|_| Error::Denied)?;
            self.rt.store.db.write(move |db| {
                claim.check(db)?;
                root.check(db)?;
                require(policy(db, &lane)? == expected)?;
                tools::check_ancestors_and_file(&root.shield()?, &path, false)
                    .map_err(|_| Error::Denied)?;
                let mut old = before.map(|sha| root.lock(&path, &sha)).transpose()?;
                if let Some(lock) = old.as_mut() {
                    root.prepare(&path, &text, lock)?;
                }
                route.readiness()?;
                require(
                    channel.current()
                        && !token.is_cancelled()
                        && installation.current_identity()
                        && Instant::now() < approved.expires,
                )?;
                root.replace(&path, &text, old.as_mut())
            })?;
        }
        self.negotiated(true).map_err(|_| Error::Stale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_write_checks_inputs_before_formatting_host_digests() -> Result<()> {
        let guard = core::SecretRedactor::new();
        let secret = "X9kLm2PqR7vW4nZ8yT1cB6dFaB9xK2mN";
        assert!(guard.inspect(secret).is_err());
        for (path, text) in [(secret, "ok"), ("note", secret)] {
            assert!(matches!(
                inspect_write(&guard, path, text, None),
                Err(Error::Denied)
            ));
        }
        for bad in [
            String::new(),
            "a".repeat(63),
            "a".repeat(65),
            "A".repeat(64),
            "g".repeat(64),
            "é".repeat(32),
        ] {
            assert!(matches!(
                inspect_write(&guard, "note", "ok", Some(&bad)),
                Err(Error::Denied)
            ));
        }
        let tmp = tempfile::tempdir_in("/tmp")?;
        let dir = tmp.path().canonicalize()?;
        let scope = crate::memory::WorkspaceScope::resolve(Some(&dir))?
            .id()
            .ok_or(Error::Invalid)?;
        let root = w3_work::files::Root::from_verified(
            SessionId::new(fresh()),
            scope.into(),
            "gen-1".into(),
            crate::auth::workspace::fingerprint(&dir)?,
            dir,
        )?;
        let old = (0..128)
            .map(|i| format!("ordinary line {i}"))
            .find(|s| guard.inspect(&w3_work::files::sha(s)).is_err())
            .ok_or(Error::Invalid)?;
        inspect_write(&guard, "note", &old, None)?;
        root.replace("note", &old, None)?;
        let request = serde_json::json!({
            "tool_name":"Write", "input":{"file_path":"note", "content":"revised"}
        });
        let Operation::Write { path, text, before } = Operation::parse(&request, &root)? else {
            return Err(Error::Invalid);
        };
        let digest = before.ok_or(Error::Invalid)?;
        assert_eq!(digest, core::sha256(old.as_bytes()).to_hex());
        inspect_write(&guard, &path, &text, Some(&digest))?;
        let mut lock = root.lock(&path, &digest)?;
        root.prepare(&path, &text, &mut lock)?;
        root.replace(&path, &text, Some(&mut lock))?;
        assert_eq!(root.text(&path)?, "revised");
        Ok(())
    }
}
