use super::*;
struct WaveId(core::UuidV7);
impl core::IdGen for WaveId {
    fn next_uuid_v7(&mut self) -> core::UuidV7 {
        self.0
    }
}
pub(in crate::transport::wire) fn route(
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
    fn capsule(&self) -> Result<core::HandoffCapsule> {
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
        let capsule = core::HandoffCapsule::build_sanitized_cross_engine(
            core::StructuredHandoffRequest {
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
                    constraints: vec!["Read only".into()],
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
                max_budget_tokens: Some(128000),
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
            },
            &core::SecretRedactor::new(),
        )
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
        core::verify_capsule(Some(&capsule), &core::SecretRedactor::new())
            .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
        Ok(capsule)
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
            history(db, self)?.1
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
        let sealed = transfer.capsule()?;
        let body = json(&transfer)?;
        let seal = core::sha256(body.as_bytes());
        db.execute(
            "INSERT INTO wire_handoff_v1 VALUES(?,?,?)",
            rusqlite::params![transfer.id, seal.to_hex(), body],
        )?;
        usage::stop(db, &t.turn_id)?;
        self.active.sent_effort = None;
        t.state = TurnState::Switching;
        t.attempt_epoch = trace.to_attempt_epoch;
        t.backend_id = trace.to_backend_id.clone().ok_or(Error::Invalid)?;
        t.model_id = target.model_id.clone();
        self.active.save(db)?;
        if reason == SwitchoverReason::ManualSwitch {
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
        let capsule = transfer.capsule()?;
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
pub(super) fn history(db: &Connection, lane: &Lane) -> Result<(u64, String)> {
    let a = &lane.active;
    visible_history(db, &a.session_id, &a.summary.bot_id)
}
pub(super) fn visible_history(
    db: &Connection,
    session: &SessionId,
    bot: &BotId,
) -> Result<(u64, String)> {
    let s = SessionSummary::get(db, session)?;
    let mut q = db.prepare("SELECT body FROM wire_timeline WHERE session=? ORDER BY seq DESC")?;
    let mut lines = vec![];
    let mut bytes = 0;
    let mut own = false;
    let through = w3_work::through(db, session)?;
    for row in q.query_map([session.as_str()], |r| r.get(0))? {
        let entry: TimelineEntry = decode(row?)?;
        let text = match entry.kind {
            TimelineEntryKind::AssistantMessage { bot_id, text, .. } if &bot_id == bot => {
                own = true;
                format!("assistant {text}")
            }
            TimelineEntryKind::UserMessage { text, mentions, .. }
                if own && (mentions.is_empty() || mentions.contains(bot)) =>
            {
                own = false;
                format!("user {text}")
            }
            TimelineEntryKind::WorkspaceChanged { .. } => break,
            _ => continue,
        };
        let text = if entry.seq.get() <= through {
            w3_work::summary(&text)
        } else {
            text
        };
        bytes += text.len() + 1;
        // Do not acknowledge a prefix when any visible exchange would be
        // missing. Reserve space for identity, goal and transport framing.
        if bytes > 96 * 1024 {
            return Err(Error::Exhausted);
        }
        lines.push(text);
    }
    lines.reverse();
    Ok((s.last_seq.get(), lines.join("\n")))
}
