use super::*;
struct WaveId(core::UuidV7);
impl core::IdGen for WaveId {
    fn next_uuid_v7(&mut self) -> core::UuidV7 {
        self.0
    }
}
pub(super) fn route(
    db: &Connection,
    target: &SessionTarget,
    mentions: &[BotId],
) -> Result<Vec<BotId>> {
    let group_id = match target {
        SessionTarget::DirectBot { bot_id } => {
            valid(mentions.iter().all(|m| m == bot_id))?;
            return Ok(vec![bot_id.clone()]);
        }
        SessionTarget::GroupChat { group_id } => group_id,
    };
    let group = Group::get(db, group_id)?;
    valid(mentions.iter().all(|m| group.member_bot_ids.contains(m)))?;
    let (routing_mode, max) = match group.policy.routing_mode {
        GroupRoutingMode::SmartRoute { max_active_bots } => {
            (core::RoutingMode::SmartRoute, max_active_bots as usize)
        }
        GroupRoutingMode::LeadBot { lead_bot_id } => {
            (core::RoutingMode::LeadBot(parse(lead_bot_id.as_str())?), 32)
        }
        GroupRoutingMode::MentionOnly => (core::RoutingMode::MentionOnly, 32),
    };
    let ids = |v: &[BotId]| {
        v.iter()
            .map(|id| parse::<core::BotId>(id.as_str()))
            .collect::<Result<Vec<_>>>()
    };
    let g = core::Group::new(
        parse(group_id.as_str())?,
        group.display_name,
        ids(&group.member_bot_ids)?,
        core::GroupPolicy {
            routing_mode,
            max_bot_hops: group.policy.max_bot_hops,
        },
    );
    let wave = core::UserWave::start(&g, &mut WaveId(parse(&fresh())?));
    let core::RouteDecision::Dispatch { recipients, .. } =
        wave.route_user_message(&g, &ids(mentions)?, g.members())
    else {
        return Err(Error::Invalid);
    };
    Ok(recipients
        .into_iter()
        .take(max)
        .map(|b| BotId::new(b.to_string()))
        .collect())
}
pub(super) fn workspace(w: &WorkspaceScope) -> Result<core::WorkspaceScope> {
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
pub(super) fn context(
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
        clean(&m.content)?;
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
impl Lane {
    fn capsule(&self, s: &SessionSummary) -> Result<core::HandoffCapsule> {
        let mut receipts = vec![];
        if let Some(r) = &self.receipt {
            receipts.push(core::CapsuleToolReceipt {
                action_slot: "count".into(),
                tool_name: r.tool_name.clone(),
                summary: r.summary.clone(),
                result_digest: core::sha256(r.summary.as_bytes()),
            });
        }
        let group_id = match &s.target {
            SessionTarget::GroupChat { group_id } => Some(parse(group_id.as_str())?),
            _ => None,
        };
        let capsule = core::HandoffCapsule::build(core::HandoffCapsuleInput {
            capsule_id: parse(&fresh())?,
            session_id: self.state.session_id(),
            group_id,
            bot_id: self.state.bot_id(),
            turn_id: self.state.turn_id(),
            source_epoch: core::ExecutionEpoch::new(self.active.summary.attempt_epoch.get()),
            high_watermark: core::Seq::new(s.last_seq.get()),
            policy_revision: core::Revision::initial(),
            goal: self.text.clone(),
            constraints: vec!["Read only".into()],
            reply_slot: "assistant".into(),
            workspace_snapshot: core::WorkspaceSnapshot {
                scope: workspace(&s.workspace)?,
                git_branch: None,
                git_head: None,
                dirty_files: vec![],
            },
            decisions: vec![],
            completed_tool_receipts: receipts,
            pending_effects: vec![],
            timeline_digest: format!("Through entry {}", s.last_seq),
            identity_header: self.identity.clone(),
            payload_bytes: vec![],
        });
        core::verify_capsule(Some(&capsule), &core::SecretRedactor::new())
            .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
        Ok(capsule)
    }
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
        let mut s = self.active.finish(db)?;
        sessions::append(
            db,
            &mut s,
            TimelineEntryKind::SystemNotice {
                code: Some(code),
                message: format!("{code:?}"),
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
            error: ProtocolError::new(code, format!("{code:?}")),
            per_slot_reasons: vec![SlotFailureReason {
                backend_id: t.backend_id.clone(),
                model_id: t.model_id.clone(),
                code,
                detail: format!("{code:?}"),
            }],
        })?;
        self.step(Input::Cancel);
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
        let mut s = SessionSummary::get(db, &self.active.session_id)?;
        let capsule = match self.capsule(&s) {
            Ok(c) => c,
            Err(e) if reason == SwitchoverReason::ManualSwitch => return Err(e),
            Err(e) => return self.failed(db, code(e)),
        };
        let target = self.state.chain().slot(*slot_index).ok_or(Error::Invalid)?;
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
            handoff_used: true,
            synced_through_seq: Some(s.last_seq),
            timestamp_ms: now()?,
            summary: format!("Offline demo · {reason:?}"),
        };
        t.state = TurnState::Switching;
        t.attempt_epoch = trace.to_attempt_epoch;
        self.active.save(db)?;
        sessions::append(
            db,
            &mut s,
            TimelineEntryKind::SwitchoverNotice {
                trace: trace.clone(),
            },
        )?;
        self.active
            .emit(db, |seq| StreamDeltaEvent::Switchover { seq, trace })?;
        self.pending = Some(capsule);
        self.due = Instant::now();
        Ok(())
    }
    pub(super) fn resume(&mut self, db: &Connection) -> Result<()> {
        // The scheduler is the only driver. There is no outstanding I/O or child
        // once the previous tick returns. Drain is already durable at this point.
        let capsule = self.pending.take().ok_or(Error::Stale)?;
        require(
            capsule.manifest.source_epoch.next() == Some(self.state.epoch())
                && capsule.manifest.bot_id == self.state.bot_id()
                && capsule.manifest.turn_id == self.state.turn_id(),
        )?;
        self.text = capsule.goal;
        if let Some(receipt) = &mut self.receipt {
            let fact = capsule
                .completed_tool_receipts
                .first()
                .ok_or(Error::Stale)?;
            require(fact.result_digest == core::sha256(receipt.summary.as_bytes()))?;
            receipt.summary = fact.summary.clone();
        }
        self.step(Input::CleanupConfirmed {
            partial_opaque_cleanup: false,
        });
        let effects = self.step(Input::Activate);
        self.active.summary.state = TurnState::Streaming;
        self.active.summary.started_at_ms = now()?;
        self.open(db, effects)?;
        self.meter = core::SpeedMeter::new(self.clock());
        if self.receipt.is_some() {
            self.meter.generation_started(self.clock());
        }
        self.due = Instant::now() + Duration::from_millis(180);
        Ok(())
    }
}
