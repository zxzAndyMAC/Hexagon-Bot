//! Local synthetic driver. The only tool counts the supplied text, with no
//! filesystem, environment, credential, process or network access.
use super::*;
use ring::rand::SecureRandom;
fn counts(text: &str) -> String {
    let words = text.split_whitespace().count();
    let chars = text.chars().count();
    let suffix = |n| if n == 1 { "" } else { "s" };
    format!(
        "{words} word{} · {chars} character{}",
        suffix(words),
        suffix(chars)
    )
}
#[test]
fn empty_counts_are_plural() {
    // The public SendMessage gate rejects a blank request.
    assert_eq!(counts(""), "0 words · 0 characters");
}
struct Seal([u8; 32]);
impl core::Entropy for Seal {
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        dest.copy_from_slice(&self.0)
    }
}
impl Lane {
    pub(super) fn advance(&mut self, db: &Connection) -> Result<()> {
        let active = Active::get(db, &self.active.turn_id)?;
        require(
            active.session_id == self.active.session_id && active.summary == self.active.summary,
        )?;
        if self.pending.is_some() {
            return self.resume(db);
        }
        if self.text.trim() == "/demo unknown" {
            return self.uncertain(db);
        }
        if self.receipt.is_none() {
            if !self.step_allowed(db)? {
                return self.failed(db, ErrorCode::QuotaExhausted);
            }
            self.analyze(db)?;
            self.meter.generation_started(self.clock());
            self.due = Instant::now()
                + if self.fault {
                    Duration::from_millis(180)
                } else {
                    TICK
                };
            return Ok(());
        }
        if self.fault {
            self.account(db, &active, SafeU64::ZERO, SafeU64::ZERO)?;
            return self.quota(db);
        }
        if self.text.trim() == "/demo estimate" && self.quota_exhausted(false) {
            return self.failed(db, ErrorCode::QuotaExhausted);
        }
        let receipt = self.receipt.clone().ok_or(Error::Invalid)?;
        let epoch = self.state.epoch();
        let t = &active.summary;
        if self.sent.is_none() {
            let text = if self.text.trim() == "/demo code" {
                "```rust\nfn main() {\n    println!(\"Hello, Hexagon!\");\n}\n```".to_owned()
            } else {
                format!(
                    "Offline demo · {} · {} memory entries",
                    receipt.summary,
                    self.identity.memory_snippets.len()
                )
            };
            let effects = self.step(Input::TextDelta { epoch, text });
            let [Effect::EmitVisibleText { text, .. }] = effects.as_slice() else {
                return Err(Error::Stale);
            };
            self.sent = Some(text.clone());
            let clock = self.clock();
            self.meter
                .record_visible_output(text.split_whitespace().count() as u64, clock);
            self.meter.stop(clock);
            let ttft_ms = self.meter.ttft_ms().map(safe).transpose()?;
            active.emit(db, |seq| StreamDeltaEvent::TextDelta {
                session_id: active.session_id.clone(),
                turn_id: t.turn_id.clone(),
                bot_id: t.bot_id.clone(),
                attempt_epoch: t.attempt_epoch,
                seq,
                delta: text.clone(),
                ttft_ms,
            })?;
            let live_tok_per_sec = self.meter.live_tok_per_sec(clock).ok_or(Error::Invalid)?;
            usage::publish(
                db,
                &active.turn_id,
                UsageMicroCardTick {
                    live_tok_per_sec,
                    primary_backend_id: Some(t.backend_id.clone()),
                    primary_backend_name: Some(t.model_id.clone()),
                    primary_remaining_percent: None,
                    measurement_source: MeasurementSource::Estimated,
                    timestamp_ms: now()?,
                },
            )?;
            self.account(
                db,
                &active,
                safe(text.split_whitespace().count() as u64)?,
                safe(self.meter.active_generation_ms_at(clock))?,
            )?;
            // Keep the original 400 ms interaction window for cancellation
            // and handoff, outside generation time and after useful output.
            self.due = (self.start + Duration::from_millis(400))
                .max(Instant::now() + Duration::from_millis(120));
            return Ok(());
        }
        let text = self.sent.clone().ok_or(Error::Invalid)?;
        let clock = self.clock();
        let tokens = text.split_whitespace().count() as u64;

        let live_tok_per_sec = self.meter.live_tok_per_sec(clock).ok_or(Error::Invalid)?;
        let active_generation_ms = safe(self.meter.active_generation_ms_at(clock))?;
        let output_tokens = safe(tokens)?;
        self.step(Input::Completed { epoch });
        require(self.state.is_terminal())?;
        let mut s = active.finish(db)?;
        let committed_seq = sessions::append(
            db,
            &mut s,
            TimelineEntryKind::AssistantMessage {
                interrupted: false,
                full_text_bytes: None,
                full_text_sha256: None,
                bot_id: t.bot_id.clone(),
                turn_id: t.turn_id.clone(),
                attempt_epoch: t.attempt_epoch,
                backend_id: t.backend_id.clone(),
                model_id: t.model_id.clone(),
                text: text.clone(),
                reasoning_summary: None,
                tool_receipts: vec![receipt],
                routing_rationale: self.rationale.clone(),
            },
        )?;
        context::completed(db, &s, t)?;
        active.emit(db, |seq| StreamDeltaEvent::TurnCompleted {
            session_id: active.session_id.clone(),
            turn_id: t.turn_id.clone(),
            bot_id: t.bot_id.clone(),
            attempt_epoch: t.attempt_epoch,
            seq,
            committed_seq,
            active_generation_ms,
            output_tokens,
            live_tok_per_sec,
        })
    }
    // Controlled driver fault only. No platform action or actual write.
    fn uncertain(&mut self, db: &Connection) -> Result<()> {
        let effects = self.step(Input::DriverFailed {
            epoch: self.state.epoch(),
            signal: core::FailureSignal {
                adapter_version: 1,
                origin: core::SignalOrigin::ControlChannel,
                provider: core::ProviderFamily::Platform,
                correlated_to_active_request: true,
                code: core::ProviderErrorCode::UnknownSideEffectInFlight,
                retry_after_ms: None,
                server_forbids_retry: true,
                has_conflicting_evidence: false,
                has_unknown_write_in_flight: true,
                display_locale_hint: None,
            },
            has_emitted_output: false,
        });
        require(matches!(
            effects.as_slice(),
            [Effect::RequestReadOnlyReconcile]
        ))?;
        self.active.pause_unknown(db)
    }
    fn account(
        &self,
        db: &Connection,
        active: &Active,
        output_tokens: SafeU64,
        active_generation_ms: SafeU64,
    ) -> Result<()> {
        let s = SessionSummary::get(db, &active.session_id)?;
        let t = &active.summary;
        let at = now()?;
        usage::Sample {
            point: None,
            attempt: self.attempt.clone(),
            session: s.session_id.clone(),
            workspace: s.workspace.scope_id().cloned(),
            bot: t.bot_id.clone(),
            group: match &s.target {
                SessionTarget::GroupChat { group_id } => Some(group_id.clone()),
                _ => None,
            },
            backend: t.backend_id.clone(),
            model: t.model_id.clone(),
            at,
            input: safe(self.text.split_whitespace().count() as u64)?,
            output: output_tokens,
            speed_output: Some(output_tokens),
            active: active_generation_ms,
            ttft: safe(self.meter.ttft_ms().unwrap_or(0))?,
        }
        .save(db)?;
        Ok(())
    }
    fn analyze(&mut self, db: &Connection) -> Result<()> {
        let epoch = self.state.epoch();
        let bot = self.state.bot_id();
        let key = core::ActionKey {
            owner: core::ActionOwner::Bot(bot),
            workspace: handoff::workspace(
                &SessionSummary::get(db, &self.active.session_id)?.workspace,
            )?,
            logical_task: self.active.turn_id.to_string(),
            action_slot: "count".into(),
            ordinal: 1,
        };
        let fingerprint = core::ActionFingerprint {
            tool: "count".into(),
            target: "message".into(),
            args_digest: core::sha256(self.text.as_bytes()),
        };
        let effects = self.step(Input::ToolIntent {
            epoch,
            key: key.clone(),
            fingerprint: fingerprint.clone(),
        });
        require(matches!(
            effects.as_slice(),
            [Effect::AcceptToolIntent { .. }]
        ))?;
        let mut seal = Seal([0; 32]);
        ring::rand::SystemRandom::new()
            .fill(&mut seal.0)
            .map_err(|_| Error::Denied)?;
        let (issuer, verifier) = core::AuthorityPair::bootstrap(&mut seal);
        let now = self.clock();
        let fence = core::FencingToken {
            session_id: self.state.session_id(),
            bot_id: bot,
            turn_id: self.state.turn_id(),
            epoch,
        };
        let permit = issuer
            .issue(
                bot,
                key.clone(),
                fingerprint,
                Some(fence),
                now,
                now.saturating_add(1000),
            )
            .map_err(|_| Error::Denied)?;
        let consumed = verifier
            .verify_and_consume(
                permit,
                &core::AuthVerifyContext {
                    now: self.clock(),
                    expected_subject: bot,
                    expected_scope: &key,
                    expected_fencing: Some(&fence),
                    min_revocation_epoch: 1,
                },
            )
            .map_err(|_| Error::Denied)?;
        self.state
            .approve_action(&key, &consumed)
            .map_err(|_| Error::Denied)?;
        let action_id = parse::<core::ActionId>(&fresh())?;
        self.state
            .begin_action_dispatch(&key, action_id)
            .map_err(|_| Error::Denied)?;
        // Format once, before hashing: replay, receipt and visible text agree.
        let summary = counts(&self.text);
        let digest = core::sha256(summary.as_bytes());
        let effects = self.step(Input::EffectReceiptArrived {
            epoch,
            key,
            receipt: core::EffectReceipt {
                action_id,
                result_summary: summary.clone(),
                result_digest: digest,
            },
        });
        require(matches!(
            effects.as_slice(),
            [Effect::ReconcileEffectReceipt { .. }]
        ))?;
        let receipt = ToolReceiptSummary {
            call_id: action_id.to_string(),
            tool_name: "count".into(),
            tier: ToolExecutionTier::ReadChip,
            status: ToolExecutionStatus::Committed,
            summary,
            digest: Some(Sha256Hex::new(digest.to_hex())),
            affected_target: None,
            payload: Some(ToolReceiptPayload::Explore {
                op: "count".into(),
                path: None,
                pattern: None,
                match_count: None,
                excerpt: Some(counts(&self.text)),
            }),
        };
        self.receipt = Some(receipt.clone());
        let t = &self.active.summary;
        self.active.emit(db, |seq| StreamDeltaEvent::ToolEvent {
            session_id: self.active.session_id.clone(),
            turn_id: t.turn_id.clone(),
            bot_id: t.bot_id.clone(),
            attempt_epoch: t.attempt_epoch,
            seq,
            receipt,
        })
    }
}
impl Active {
    pub(super) fn pause_unknown(&mut self, db: &Connection) -> Result<()> {
        self.summary.state = TurnState::PausedUnknownSideEffect;
        self.save(db)?;
        let t = &self.summary;
        let mut s = SessionSummary::get(db, &self.session_id)?;
        let code = ErrorCode::UnknownSideEffectInFlight;
        sessions::append(
            db,
            &mut s,
            TimelineEntryKind::SystemNotice {
                code: Some(code),
                message: if self.online {
                    "Unverified native action".into()
                } else {
                    "Offline demo · simulated unresolved effect".into()
                },
                severity: NoticeSeverity::Alert,
            },
        )?;
        self.emit(db, |seq| StreamDeltaEvent::TurnFailed {
            session_id: s.session_id.clone(),
            turn_id: t.turn_id.clone(),
            bot_id: t.bot_id.clone(),
            attempt_epoch: t.attempt_epoch,
            seq,
            failure: SwitchoverFailureKind::UnknownSideEffectInFlight,
            error: ProtocolError::new(code, "Read-only reconciliation required")
                .with_recovery_action(ErrorRecoveryAction::InspectUnknownSideEffect {
                    session_id: s.session_id,
                    turn_id: t.turn_id.clone(),
                }),
            per_slot_reasons: vec![],
        })
    }
}
