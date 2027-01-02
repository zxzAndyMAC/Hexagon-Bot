use super::*;
use rusqlite::OptionalExtension;
pub(super) struct TurnFailureDiagnostic {
    pub code: ErrorCode,
    pub message: &'static str,
    pub recovery_action: ErrorRecoveryAction,
    pub details: Option<String>,
}
impl TurnFailureDiagnostic {
    pub(super) fn native_shield(
        state: &core::HexignoreState,
        engine: &str,
        session: &SessionId,
    ) -> Result<()> {
        use hex_core::HexignoreState as Shield;
        let (reason, action) = match state {
            Shield::Absent | Shield::Active { rule_count: 0 } => return Ok(()),
            Shield::Active { .. } => (
                "active",
                ErrorRecoveryAction::SwitchBackend {
                    session_id: session.clone(),
                },
            ),
            Shield::Error { .. } => ("error", ErrorRecoveryAction::None),
        };
        let mut error = ProtocolError::new(
            ErrorCode::PolicyHardRefusal,
            "The native sandbox cannot enforce this workspace's .hexignore policy.",
        )
        .with_details(format!("native_hexignore_{reason}:{engine}"));
        error.recovery_action = action;
        Err(crate::Error::Protocol(Box::new(error)))
    }

    pub(super) fn new(
        code: ErrorCode,
        engine: &str,
        backend: &BackendId,
        model: &str,
        session: &SessionId,
    ) -> Self {
        use ErrorCode as E;
        use ErrorRecoveryAction as Action;
        let (code, message, recovery_action, details) = match code {
            E::BackendBlocked => (
                E::PolicyHardRefusal,
                "This native engine cannot run with the current local login or permissions.",
                Action::OpenPermissionsSettings,
                Some(format!("native_blocked:{engine}")),
            ),
            E::AuthExpired => (
                code,
                "Sign in to the engine again to continue.",
                Action::Reauthenticate {
                    backend_id: backend.clone(),
                },
                Some(format!("cli_unauthenticated:{engine}")),
            ),
            E::UnboundWorkspaceMemoryDenied => (
                E::PolicyHardRefusal,
                "Bind a workspace to use this operation.",
                Action::BindWorkspace,
                Some(format!("workspace_required:{engine}")),
            ),
            E::BackendUnavailable => (
                code,
                "The engine is temporarily unavailable. Try again or switch engines.",
                Action::SwitchBackend {
                    session_id: session.clone(),
                },
                Some(format!("backend_transient:{engine}:{model}")),
            ),
            E::QuotaExhausted => (
                code,
                "This engine has no remaining quota.",
                Action::None,
                None,
            ),
            E::StaleAttemptEpoch => (
                code,
                "This turn attempt is no longer current. Check its results before retrying.",
                Action::None,
                Some("StaleAttemptEpoch".into()),
            ),
            E::PolicyHardRefusal => (
                code,
                "The current permissions do not allow this operation.",
                Action::None,
                None,
            ),
            _ => (code, "The turn could not be completed.", Action::None, None),
        };
        Self {
            code,
            message,
            recovery_action,
            details,
        }
    }
}
pub(in crate::transport::wire) use context::routing::members_for as route;
pub(in crate::transport::wire) fn workspace(w: &WorkspaceScope) -> Result<core::WorkspaceScope> {
    let id = |h: &Sha256Hex| parse(h.as_str()).map(core::WorkspaceScopeId::from_digest);
    Ok(match w {
        WorkspaceScope::Unbound => core::WorkspaceScope::Unbound,
        WorkspaceScope::GitRepo {
            common_dir_hash, ..
        } => core::WorkspaceScope::GitRepo {
            scope_id: id(common_dir_hash)?,
            display_name: "Repository".into(),
        },
        WorkspaceScope::Directory { dir_hash, .. } => core::WorkspaceScope::Directory {
            scope_id: id(dir_hash)?,
            display_name: "Directory".into(),
        },
    })
}
pub(in crate::transport::wire) fn context(
    db: &Connection,
    s: &SessionSummary,
    bot: &Bot,
) -> Result<core::CapsuleIdentityHeader> {
    let mut selected = vec![];
    for m in MemoryEntry::all(db)?
        .into_iter()
        .filter(|m| m.tombstoned_at_ms.is_none())
    {
        let rank = match &m.scope {
            MemoryScope::Workspace { scope_id } if s.workspace.scope_id() == Some(scope_id) => 0,
            MemoryScope::GroupConvention { group_id } if matches!(&s.target,SessionTarget::GroupChat{group_id:id} if id==group_id) => {
                1
            }
            MemoryScope::BotExperience { bot_id } if bot_id == &bot.bot_id => 2,
            MemoryScope::UserPreference => 3,
            _ => continue,
        };
        if clean(&m.content).is_err() {
            continue;
        }
        selected.push((rank, !m.pinned, m.content))
    }
    selected.sort_by_key(|m| (m.0, m.1));
    Ok(core::CapsuleIdentityHeader {
        bot_id: parse(bot.bot_id.as_str())?,
        soul_rev: core::SoulRev::new(bot.soul.soul_rev.get()),
        soul_markdown: bot.soul.markdown.clone(),
        memory_snippets: selected.into_iter().take(16).map(|m| m.2).collect(),
    })
}
pub(in crate::transport::wire) fn instruction(
    db: &Connection,
    s: &SessionSummary,
    bot: &Bot,
    route: Option<(&BackendId, &str)>,
) -> Result<&'static str> {
    if matches!(s.workspace, WorkspaceScope::Unbound) {
        return Ok("");
    }
    Ok(permission_instruction(
        approval::tier(approval::turn_mode(db, &s.session_id, bot, route)?),
        &bot.tool_permissions,
    ))
}

fn permission_instruction(session: AutonomyTier, profile: &ToolPermissionProfile) -> &'static str {
    let tier = match profile {
        ToolPermissionProfile::ReadOnly
        | ToolPermissionProfile::Custom {
            allow_write: false, ..
        } => AutonomyTier::L0,
        _ => session,
    };
    if matches!(
        profile,
        ToolPermissionProfile::Custom {
            allow_shell: false,
            ..
        }
    ) {
        match tier {
            AutonomyTier::L1 => {
                return "Hexagon ControlledApproval (L1). Shell execution is disabled. Request approval through the edit tool before writing. Use native apply_patch for .hexagon/skills/<name>/SKILL.md.";
            }
            AutonomyTier::L2 => {
                return "Hexagon WorkspaceAuto (L2). Shell execution is disabled. Safe workspace edits are automatic. Destructive or external actions require approval. Use native apply_patch for one-time approval of .hexagon/skills/<name>/SKILL.md.";
            }
            _ => {}
        }
    }
    match tier {
        AutonomyTier::L0 => {
            "Hexagon ReadOnlyPlan (L0). Only read-only inspection and planning are allowed. Use ask_question for structured user choices."
        }
        AutonomyTier::L1 => {
            "Hexagon ControlledApproval (L1). Read-only workspace inspection (reading files, searching, listing directories, git status/diff) is permitted within the bound workspace. \
             Request approval before writing files, running mutating commands, or triggering external effects. \
             For workspace file edits or mutating commands, invoke the edit or shell tool directly so the host's native approval gate intercepts and requests human approval — do not ask for permission via an async question tool first. For .hexagon/skills/<name>/SKILL.md use native apply_patch only."
        }
        AutonomyTier::L2 => {
            "Hexagon WorkspaceAuto (L2). Safe workspace edits and commands are automatically allowed. Destructive or external actions require human approval. \
             For .hexagon/skills/<name>/SKILL.md invoke native apply_patch directly for one-time host approval. Never use shell, request_permissions or a verbal request for this edit."
        }
        AutonomyTier::L3 => {
            "Hexagon FullAutonomy (L3). Only host-authorized writes and commands are permitted. \
             External effects, destructive actions, pushes, and setup hooks \
             require human approval."
        }
    }
}

// The core capsule deliberately has no wire serialization. Persist its
// variable inputs under a versioned schema and seal the entire transfer,
// including the target identity, separately from the import receipt.
#[derive(Serialize, Deserialize)]
struct Transfer {
    id: String,
    trace: SwitchoverTraceEvent,
    source_attempt: String,
    through: SafeU64,
    #[serde(default)]
    history: String,
    group: Option<GroupId>,
    workspace: WorkspaceScope,
    goal: String,
    soul_rev: u64,
    soul: String,
    memory: Vec<String>,
    receipt: Option<ToolReceiptSummary>,
}
impl Transfer {
    fn capsule(&self, db: &Connection) -> Result<core::HandoffCapsule> {
        let t = &self.trace;
        let bot_id = parse(t.bot_id.as_str())?;
        let mut receipts = vec![];
        if let Some(r) = &self.receipt {
            receipts.push(core::CapsuleToolReceipt {
                action_slot: "count".into(),
                tool_name: r.tool_name.clone(),
                summary: r.summary.clone(),
                result_digest: core::sha256(r.summary.as_bytes()),
            });
        }
        context::seal(core::StructuredHandoffRequest {
            capsule_id: parse(&self.id)?,
            session_id: parse(t.session_id.as_str())?,
            group_id: self
                .group
                .as_ref()
                .map(|id| parse(id.as_str()))
                .transpose()?,
            bot_id,
            turn_id: parse(t.turn_id.as_str())?,
            source_epoch: core::ExecutionEpoch::new(t.from_attempt_epoch.get()),
            high_watermark: core::Seq::new(self.through.get()),
            policy_revision: core::Revision::initial(),
            summary: core::StructuredHandoffSummary {
                goal: self.goal.clone(),
                constraints: {
                    let instr = instruction(
                        db,
                        &SessionSummary::get(db, &t.session_id)?,
                        &Bot::get(db, &t.bot_id)?,
                        t.to_backend_id.as_ref().zip(t.to_model_id.as_deref()),
                    )?;
                    if instr.is_empty() {
                        vec![]
                    } else {
                        vec![instr.into()]
                    }
                },
                open_questions: vec![],
                change_summary: vec![],
            },
            reply_slot: "assistant".into(),
            workspace_snapshot: core::WorkspaceSnapshot {
                scope: workspace(&self.workspace)?,
                git_branch: None,
                git_head: None,
                dirty_files: vec![],
            },
            contains_unverified_reasoning: false,
            max_budget_tokens: Some(context::input_budget(
                db,
                t.to_backend_id.as_ref().ok_or(Error::Invalid)?,
                t.to_model_id.as_deref().ok_or(Error::Invalid)?,
            )?),
            completed_tool_receipts: receipts,
            pending_effects: vec![],
            timeline_digest: if self.history.is_empty() {
                format!("Through entry {}", self.through)
            } else {
                self.history.clone()
            },
            identity_header: core::CapsuleIdentityHeader {
                bot_id,
                soul_rev: core::SoulRev::new(self.soul_rev),
                soul_markdown: self.soul.clone(),
                memory_snippets: self.memory.clone(),
            },
            payload_bytes: vec![],
        })
    }
}
#[derive(Clone)]
pub(super) struct Pending {
    source_attempt: String,
    id: String,
    seal: core::ContentDigest,
}
impl Lane {
    // Synthetic quota observations belong to one demo lane. They never
    // enter the account ledger or interrupt another in-flight request.
    pub(super) fn quota_exhausted(&self, exact: bool) -> bool {
        let scope = core::BillingScope {
            host_id: core::ExecutionHostId::local_host(),
            provider: "offline".into(),
            account_key: self.active.turn_id.to_string(),
            pool_id: core::PoolId::new(self.active.summary.backend_id.as_str()),
        };
        let at = self.clock();
        let mut tracker = core::QuotaTracker::new();
        tracker.ingest_snapshot(core::QuotaSnapshot {
            scope: scope.clone(),
            revision: core::Revision::initial(),
            measurement_source: if exact {
                core::MeasurementSource::Exact
            } else {
                core::MeasurementSource::Estimated
            },
            authoritative: exact,
            observed_at: at,
            windows: vec![core::RateLimitWindow {
                window_id: "fixture".into(),
                duration_secs: None,
                used_bps: None,
                remaining_units: Some(0),
                reset_at: None,
                observed_at: at,
                valid_until: at.saturating_add(1000),
                enforcement: core::RateLimitEnforcement::HardStop,
            }],
        });
        tracker.evaluate(&scope, at).hard_skip
    }
    pub(super) fn quota(&mut self, db: &Connection) -> Result<()> {
        require(self.quota_exhausted(true))?;
        let epoch = self.state.epoch();
        let signal = core::FailureSignal {
            adapter_version: 1,
            origin: core::SignalOrigin::ControlChannel,
            provider: core::ProviderFamily::GenericApi,
            correlated_to_active_request: true,
            code: core::ProviderErrorCode::InsufficientQuota,
            retry_after_ms: None,
            server_forbids_retry: false,
            has_conflicting_evidence: false,
            has_unknown_write_in_flight: false,
            display_locale_hint: None,
        };
        let effects = self.step(Input::DriverFailed {
            epoch,
            signal,
            has_emitted_output: false,
        });
        self.fault = false;
        if self.state.run_state() != &core::RunState::Draining {
            return self.failed(db, ErrorCode::QuotaExhausted);
        }
        self.drain(db, effects, SwitchoverReason::QuotaExhausted)
    }
    pub(super) fn failed(&mut self, db: &Connection, code: ErrorCode) -> Result<()> {
        let t = &self.active.summary;
        let engine = db
            .query_row(
                "SELECT name FROM wire_drivers WHERE id=?",
                [t.backend_id.as_str()],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .filter(|s| matches!(s.as_str(), "agy" | "codex" | "claude" | "gemini"))
            .unwrap_or_else(|| "api".into());
        let TurnFailureDiagnostic {
            code,
            message,
            recovery_action,
            details,
        } = TurnFailureDiagnostic::new(
            code,
            &engine,
            &t.backend_id,
            &t.model_id,
            &self.active.session_id,
        );
        let mut error = ProtocolError::new(code, message);
        error.recovery_action = recovery_action;
        error.details = details.clone();
        let mut s = self.active.finish(db)?;
        sessions::append(
            db,
            &mut s,
            TimelineEntryKind::SystemNotice {
                code: Some(code),
                message: message.into(),
                severity: NoticeSeverity::Warning,
            },
        )?;
        self.active.emit(db, |seq| StreamDeltaEvent::TurnFailed {
            session_id: s.session_id.clone(),
            turn_id: t.turn_id.clone(),
            bot_id: t.bot_id.clone(),
            attempt_epoch: t.attempt_epoch,
            seq,
            failure: SwitchoverFailureKind::ChainExhausted,
            error,
            per_slot_reasons: vec![SlotFailureReason {
                backend_id: t.backend_id.clone(),
                model_id: t.model_id.clone(),
                code,
                detail: details.unwrap_or_else(|| message.into()),
            }],
        })?;
        if !self.online {
            self.step(Input::Cancel);
        }
        Ok(())
    }
    pub(super) fn drain(
        &mut self,
        db: &Connection,
        effects: Vec<Effect>,
        reason: SwitchoverReason,
    ) -> Result<()> {
        let [
            Effect::CancelAttempt { epoch: old },
            Effect::PersistStartIntent {
                slot_index, epoch, ..
            },
        ] = effects.as_slice()
        else {
            return Err(Error::Stale);
        };
        require(
            old.get() == self.active.summary.attempt_epoch.get() && *epoch == self.state.epoch(),
        )?;
        let s = SessionSummary::get(db, &self.active.session_id)?;
        let persisted = Active::get(db, &self.active.turn_id)?;
        require(persisted.summary == self.active.summary && persisted.session_id == s.session_id)?;
        let target = self.state.chain().slot(*slot_index).ok_or(Error::Invalid)?;
        let history = if self.online {
            context::history(db, &s, &self.active.summary.bot_id)?
        } else {
            String::new()
        };
        let t = &mut self.active.summary;
        let trace = SwitchoverTraceEvent {
            session_id: s.session_id.clone(),
            turn_id: t.turn_id.clone(),
            bot_id: t.bot_id.clone(),
            from_attempt_epoch: t.attempt_epoch,
            to_attempt_epoch: safe(epoch.get())?,
            from_backend_id: t.backend_id.clone(),
            from_model_id: t.model_id.clone(),
            to_backend_id: Some(BackendId::new(target.backend_id.to_string())),
            to_model_id: Some(target.model_id.clone()),
            reason,
            handoff_used: false,
            synced_through_seq: None,
            timestamp_ms: now()?,
            summary: if self.online {
                format!("{reason:?}")
            } else {
                format!("Offline demo · {reason:?}")
            },
        };
        let transfer = Transfer {
            id: fresh(),
            trace: trace.clone(),
            source_attempt: self.attempt.clone(),
            through: s.last_seq,
            history,
            group: match s.target {
                SessionTarget::GroupChat { group_id } => Some(group_id),
                _ => None,
            },
            workspace: s.workspace,
            goal: self.text.clone(),
            soul_rev: self.identity.soul_rev.get(),
            soul: self.identity.soul_markdown.clone(),
            memory: self.identity.memory_snippets.clone(),
            receipt: self.receipt.clone(),
        };
        let sealed = transfer.capsule(db)?;
        let body = json(&transfer)?;
        let seal = core::sha256(body.as_bytes());
        db.execute(
            "INSERT INTO wire_handoff_v1 VALUES(?,?,?)",
            rusqlite::params![transfer.id, seal.to_hex(), body],
        )?;
        usage::stop(db, &t.turn_id)?;
        self.sent = None;
        self.active.sent_effort = None;
        t.state = TurnState::Switching;
        t.attempt_epoch = trace.to_attempt_epoch;
        t.backend_id = trace.to_backend_id.clone().ok_or(Error::Invalid)?;
        t.model_id = target.model_id.clone();
        self.active.save(db)?;
        if reason == SwitchoverReason::ManualSwitch {
            if self
                .manual_effort
                .as_ref()
                .is_some_and(|(slot, _)| *slot == *slot_index)
            {
                let chain = FallbackChain::get(
                    db,
                    &Bot::get(db, &self.active.summary.bot_id)?.fallback_chain_id,
                )?;
                Choice {
                    id: format!("{}/{}", self.active.session_id, self.active.summary.bot_id),
                    backend: self.active.summary.backend_id.clone(),
                    model: self.active.summary.model_id.clone(),
                    effort: self.effort(*slot_index).map(str::to_owned),
                    rev: Some(chain.updated_at_ms),
                }
                .save(db)?;
            }
            let capsule = HandoffCapsule {
                from_backend_id: trace.from_backend_id,
                from_model_id: trace.from_model_id,
                to_backend_id: self.active.summary.backend_id.clone(),
                to_model_id: self.active.summary.model_id.clone(),
                to_effort: self.effort(*slot_index).map(str::to_owned),
                goal_summary: sealed.goal,
                modified_files: sealed.workspace_snapshot.dirty_files,
                verified_checks: sealed
                    .completed_tool_receipts
                    .into_iter()
                    .map(|r| r.summary)
                    .collect(),
                open_constraints: sealed.constraints,
                synced_through_seq: transfer.through,
                created_at_ms: now()?,
            };
            selection::publish(
                db,
                &self.active.session_id,
                &self.active.summary.bot_id,
                Some(Box::new(capsule)),
                MidTurnSwitchPolicy::AbortAndHandoff,
            )?;
        }
        self.pending = Some(Pending {
            source_attempt: self.attempt.clone(),
            id: transfer.id,
            seal,
        });
        // This is the offline adapter's asynchronous import step. Publication
        // of the new fence must finish before it may consume the transfer.
        self.due = Instant::now() + Duration::from_millis(180);
        Ok(())
    }
    pub(super) fn resume(&mut self, db: &Connection) -> Result<()> {
        let (pending, transfer, capsule) = self.load_transfer(db)?;
        // The offline adapter imports the verified goal, identity and exact
        // prior receipt. No outstanding process survives a driver tick.
        self.text = capsule.goal;
        self.identity = capsule.identity_header;
        self.receipt = transfer.receipt.clone();
        self.publish_transfer(db, &transfer)?;
        self.step(Input::CleanupConfirmed {
            partial_opaque_cleanup: false,
        });
        let effects = self.step(Input::Activate);
        self.active.summary.state = TurnState::Streaming;
        self.active.summary.started_at_ms = now()?;
        self.open(db, effects)?;
        self.record_import(db, pending, transfer.through)?;
        self.meter = core::SpeedMeter::new(self.clock());
        if self.receipt.is_some() {
            self.meter.generation_started(self.clock());
        }
        self.due = Instant::now() + Duration::from_millis(180);
        Ok(())
    }
}

impl Lane {
    fn load_transfer(
        &mut self,
        db: &Connection,
    ) -> Result<(Pending, Transfer, core::HandoffCapsule)> {
        let pending = self.pending.take().ok_or(Error::Stale)?;
        let body: String = db.query_row(
            "SELECT body FROM wire_handoff_v1 WHERE id=? AND seal=?",
            rusqlite::params![pending.id, pending.seal.to_hex()],
            |r| r.get(0),
        )?;
        require(core::sha256(body.as_bytes()) == pending.seal)?;
        let transfer: Transfer = decode(body)?;
        let capsule = transfer.capsule(db)?;
        let t = &self.active.summary;
        require(
            transfer.id == pending.id
                && transfer.source_attempt == pending.source_attempt
                && capsule.manifest.session_id == self.state.session_id()
                && capsule.manifest.source_epoch.next() == Some(self.state.epoch())
                && capsule.manifest.bot_id == self.state.bot_id()
                && capsule.manifest.turn_id == self.state.turn_id()
                && transfer.trace.to_backend_id.as_ref() == Some(&t.backend_id)
                && transfer.trace.to_model_id.as_ref() == Some(&t.model_id)
                && transfer.trace.to_attempt_epoch == t.attempt_epoch
                && t.state == TurnState::Switching,
        )?;
        Ok((pending, transfer, capsule))
    }
    fn publish_transfer(&self, db: &Connection, transfer: &Transfer) -> Result<()> {
        let mut trace = transfer.trace.clone();
        trace.synced_through_seq = Some(transfer.through);
        trace.handoff_used = true;
        trace.timestamp_ms = now()?;
        let mut s = SessionSummary::get(db, &self.active.session_id)?;
        sessions::append(
            db,
            &mut s,
            TimelineEntryKind::SwitchoverNotice {
                trace: trace.clone(),
            },
        )?;
        self.active
            .emit(db, |seq| StreamDeltaEvent::Switchover { seq, trace })?;
        Ok(())
    }
    fn record_import(&self, db: &Connection, pending: Pending, through: SafeU64) -> Result<()> {
        db.execute(
            "INSERT INTO wire_imports_v1 VALUES(?,?,?,?)",
            rusqlite::params![
                pending.id,
                pending.seal.to_hex(),
                self.attempt,
                through.get() as i64
            ],
        )?;
        Ok(())
    }
    pub(super) fn import_live(&mut self, db: &Connection) -> Result<core::HandoffCapsule> {
        let (pending, transfer, capsule) = self.load_transfer(db)?;
        hex_agent::render(&capsule, &core::SecretRedactor::new()).map_err(|_| Error::Denied)?;
        self.record_import(db, pending, transfer.through)?;
        live::journal::synced(db, self, transfer.through)?;
        self.publish_transfer(db, &transfer)?;
        self.active.summary.state = TurnState::Streaming;
        self.active.summary.started_at_ms = now()?;
        self.active.save(db)?;
        Ok(capsule)
    }
}

// Each HTTP request is stateless. Rebuild only this bot's committed exchanges,
// excluding raw reasoning, receipts and messages addressed to another member.
pub(super) fn visible_history(
    db: &Connection,
    session: &SessionId,
    bot: &BotId,
) -> Result<(u64, String)> {
    let s = SessionSummary::get(db, session)?;
    Ok((s.last_seq.get(), context::history(db, &s, bot)?))
}

#[test]
fn native_recovery_actions() {
    use ErrorCode as E;
    use ErrorRecoveryAction as A;
    let b = BackendId::new(fresh());
    let s = SessionId::new(fresh());
    for (code, expected, detail, action) in [
        (
            E::BackendBlocked,
            E::PolicyHardRefusal,
            "native_blocked:agy",
            A::OpenPermissionsSettings,
        ),
        (
            E::AuthExpired,
            E::AuthExpired,
            "cli_unauthenticated:agy",
            A::Reauthenticate {
                backend_id: b.clone(),
            },
        ),
        (
            E::UnboundWorkspaceMemoryDenied,
            E::PolicyHardRefusal,
            "workspace_required:agy",
            A::BindWorkspace,
        ),
        (
            E::BackendUnavailable,
            E::BackendUnavailable,
            "backend_transient:agy:neon",
            A::SwitchBackend {
                session_id: s.clone(),
            },
        ),
    ] {
        let d = TurnFailureDiagnostic::new(code, "agy", &b, "neon", &s);
        assert_eq!(d.code, expected);
        assert_eq!(d.details.as_deref(), Some(detail));
        assert_eq!(d.recovery_action, action);
        assert!(d.message.contains(' '));
    }
}

#[test]
fn v414_bot_tier_limits_prompt() {
    use AutonomyTier::*;
    for (mode, label) in [
        (L0, "ReadOnlyPlan (L0)"),
        (L1, "ControlledApproval (L1)"),
        (L2, "WorkspaceAuto (L2)"),
        (L3, "FullAutonomy (L3)"),
    ] {
        let writable = permission_instruction(mode, &ToolPermissionProfile::StandardWorkspace);
        assert!(writable.contains(label));
        if mode == L2 {
            assert!(
                writable.contains(".hexagon/skills/<name>/SKILL.md")
                    && writable.contains("apply_patch")
            );
        }
        let read = permission_instruction(mode, &ToolPermissionProfile::ReadOnly);
        assert!(
            read.contains("ReadOnlyPlan (L0)")
                && read.contains("ask_question")
                && !read.contains("writing files")
        );
    }
}
