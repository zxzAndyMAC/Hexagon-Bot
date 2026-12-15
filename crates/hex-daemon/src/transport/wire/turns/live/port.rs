use super::*;

pub(super) struct StagedImages {
    dir: tempfile::TempDir,
    digests: Vec<core::ContentDigest>,
}

impl Host {
    // Called by the synchronous worker before entering the agent's async runtime.
    pub(super) fn stage_images(&mut self) -> Result<()> {
        use std::{
            fs::{OpenOptions, Permissions},
            io::Write,
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
        };
        let mut images = self
            .lane
            .resources
            .items
            .iter()
            .filter_map(|item| match item {
                agent::Attachment::Image { bytes, .. } => Some(bytes),
                _ => None,
            })
            .peekable();
        if images.peek().is_none() {
            return Ok(());
        }
        require(!self.token.is_cancelled())?;
        let dir = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let mut digests = Vec::new();
        for bytes in images {
            let chunks = bytes.chunks(MAX_MEDIA_CHUNK_BYTES as usize);
            let mut hash = core::Sha256::new();
            for part in chunks.clone() {
                require(!self.token.is_cancelled())?;
                hash.update(part);
            }
            let digest = hash.finalize();
            if !digests.contains(&digest) {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .custom_flags(nix::libc::O_NOFOLLOW)
                    .mode(0o400)
                    .open(dir.path().join(format!("{digest}.png")))?;
                for part in chunks {
                    require(!self.token.is_cancelled())?;
                    file.write_all(part)?;
                }
            }
            digests.push(digest);
        }
        self.images = Some(StagedImages { dir, digests });
        Ok(())
    }
}

impl agent::ResourcePort for Host {
    fn attachments(
        &mut self,
        f: &agent::TurnDispatch,
        model: &str,
    ) -> agent::Result<agent::AuthorizedAttachments> {
        use agent::Attachment;
        let t = &self.lane.active.summary;
        if self.bound.as_ref() != Some(f)
            || !self.current(f)
            || model != t.model_id
            || self.dispatched
        {
            return Err(Denied);
        }
        let mut out = agent::AuthorizedAttachments::default();
        let resources = &self.lane.resources;
        resources
            .check(&self.rt.providers, &t.backend_id)
            .map_err(|_| agent::AgentError::UnsupportedAttachment)?;
        let mut staged = self.images.as_ref().into_iter().flat_map(|images| {
            images
                .digests
                .iter()
                .map(move |digest| (images.dir.path(), *digest))
        });
        for item in &resources.items {
            out.items.push(match item {
                Attachment::Image { mime, bytes } => {
                    out.vision_model = Some(model.into());
                    if self.cwd.is_some() {
                        let (dir, digest) = staged.next().ok_or(Denied)?;
                        Attachment::StagedImage {
                            directory: dir.into(),
                            digest,
                            mime: mime.clone(),
                            byte_len: bytes.len(),
                        }
                    } else {
                        Attachment::Image {
                            mime: mime.clone(),
                            bytes: bytes.clone(),
                        }
                    }
                }
                Attachment::Text(s) => Attachment::Text(s.clone()),
                Attachment::Folder { entries, truncated } => Attachment::Folder {
                    entries: entries.clone(),
                    truncated: *truncated,
                },
                Attachment::StagedImage { .. } => return Err(Denied),
            });
        }
        Ok(out)
    }
    fn read(&mut self, _: &agent::TurnDispatch, _: agent::ScopedRead) -> agent::Result<String> {
        Err(Denied)
    }
}
impl AgentHostPort for Host {
    fn verifier(&self) -> &core::PlatformHandleVerifier {
        &self.verifier
    }
    fn redactor(&self) -> &core::SecretRedactor {
        &self.redactor
    }
    fn now(&self) -> LogicalTime {
        self.lane.clock()
    }
    fn workspace(&self, r: &agent::RunRef) -> agent::Result<String> {
        if self.run != r.run_id() || self.token.is_cancelled() {
            return Err(Denied);
        }
        self.cwd
            .as_ref()
            .ok_or(Denied)?
            .path()
            .map(String::from)
            .map_err(|_| Denied)
    }
    fn current(&self, f: &agent::TurnDispatch) -> bool {
        let backend = &self.lane.active.summary.backend_id;
        !self.token.is_cancelled()
            && self.bound.as_ref().is_none_or(|x| x == f)
            && f.token.epoch == self.lane.state.epoch()
            && f.token.turn_id == self.lane.state.turn_id()
            && (!self.dispatched
                || (self.lease.as_ref().is_none_or(admission::Lease::admit)
                    && self.rt.providers.observe(LoopbackStage::Admitted).is_ok()
                    && !self.token.is_cancelled()
                    && self.rt.providers.valid_now(backend).is_ok()
                    && self
                        .lane
                        .resources
                        .check(&self.rt.providers, backend)
                        .is_ok()))
    }
    fn claim_start(&mut self, s: &agent::OpenSpec) -> agent::Result<()> {
        if self.bound.is_some()
            || s.run.run_id() != self.run
            || !self.current(&s.fence)
            || self.request_id != s.fence.request
            || s.fence.attempt.to_string() != self.lane.attempt
        {
            return Err(Denied);
        }
        let lane = self.lane.clone();
        let run = self.run.to_string();
        let grant = self.grant().map_err(|_| Denied)?;
        let providers = self.rt.providers.clone();
        let cancel = self.token.clone();
        self.lease = self
            .rt
            .store
            .db
            .write(move |db| {
                grant.advance(db, &lane, "reserved", "claimed")?;
                let lease = providers.register(db, &lane, grant.request.clone(), cancel)?;
                if lane.draft.is_some() || lane.utility.is_some() {
                    return Ok(lease);
                }
                require(
                    db.execute(
                        "UPDATE live_starts SET claimed=1 WHERE run=? AND attempt=? AND claimed=0",
                        [&run, &lane.attempt],
                    )? == 1,
                )?;
                require(
                    db.execute(
                        "UPDATE resume_checkpoints SET state='completed' WHERE state='queued'
                AND command=(SELECT command FROM live_starts WHERE run=?)",
                        [run],
                    )? == 1,
                )?;
                Ok(lease)
            })
            .map_err(|_| Denied)?;
        self.bound = Some(s.fence.clone());
        Ok(())
    }
    fn send(
        &mut self,
        r: &agent::RunRef,
        f: &agent::TurnDispatch,
        c: Option<&core::SecretHandle>,
        io: agent::Outbound,
    ) -> agent::Result<()> {
        if self.bound.as_ref() != Some(f)
            || r.run_id() != self.run
            || c.is_some() != matches!(io, agent::Outbound::Http(_))
            || !self.current(f)
            || self.queue.len() >= 8
        {
            return Err(Denied);
        }
        self.queue.push_back(io);
        Ok(())
    }
    fn emit(&mut self, _: agent::Event) -> agent::Result<()> {
        Err(Denied)
    }
}
impl LiveHost for Host {
    fn bind(&mut self, s: &agent::OpenSpec) -> agent::Result<Transport> {
        if self.bound.as_ref() != Some(&s.fence)
            || s.run.run_id() != self.run
            || !self.current(&s.fence)
        {
            return Err(Denied);
        }
        let lane = self.lane.clone();
        let grant = self.grant().map_err(|_| Denied)?;
        self.rt
            .store
            .db
            .write(move |db| grant.advance(db, &lane, "claimed", "claimed"))
            .map_err(|_| Denied)?;
        let route = self
            .rt
            .providers
            .route(&self.lane.active.summary.backend_id)
            .ok_or(Denied)?;
        let quota = self
            .rt
            .ledger
            .fresh_subscription(route.pool.parse().map_err(|_| Denied)?)
            .map_err(|_| Denied)?;
        if quota.is_some_and(|v| v.hard_skip) {
            return Err(Denied);
        }
        self.rt
            .providers
            .bind(
                &self.lane.active.summary.backend_id,
                &mut self.secret,
                self.lane.effort(s.fence.slot),
            )
            .map_err(|err| match err {
                Error::Rpc(ErrorCode::BackendUnavailable) => agent::AgentError::Unavailable,
                _ => Denied,
            })
    }
    fn take(
        &mut self,
        r: &agent::RunRef,
        f: &agent::TurnDispatch,
    ) -> agent::Result<Option<agent::Outbound>> {
        if self.bound.as_ref() != Some(f) || r.run_id() != self.run || !self.current(f) {
            return Err(Denied);
        }
        if !self.queue.is_empty() {
            let route = self
                .rt
                .providers
                .route(&self.lane.active.summary.backend_id)
                .ok_or(Denied)?;
            route.readiness().map_err(|_| Denied)?;
            let lane = self.lane.clone();
            let grant = self.grant().map_err(|_| Denied)?;
            let cancel = self.token.clone();
            self.rt
                .providers
                .observe(LoopbackStage::Claimed)
                .map_err(|_| Denied)?;
            let phase = if self.dispatched {
                "dispatched"
            } else {
                "claimed"
            };
            let ledger = self.rt.ledger.clone();
            let pool = route.pool.parse().map_err(|_| Denied)?;
            // Reject drift before charging and on each ACP follow-up. The agent
            // checks workspace once more immediately before spawning.
            if let Some(cwd) = &self.cwd {
                cwd.recheck().map_err(|_| Denied)?;
            }
            let providers = self.rt.providers.clone();
            // This is the last host call before submission. No network work
            // occurs on the SQLite writer, and no grant survives a lost CAS.
            let outcome = self
                .rt
                .store
                .db
                .write(move |db| {
                    require(!cancel.is_cancelled())?;
                    // Recompute expiry after any wait for the main writer.
                    // This reads only memory and never calls the telemetry actor.
                    let quota = ledger.fresh_subscription(pool)?;
                    require(!quota.as_ref().is_some_and(|v| v.hard_skip))?;
                    if phase == "dispatched" {
                        grant.advance(db, &lane, phase, "dispatched")?;
                        require(!cancel.is_cancelled())?;
                        return Ok(Ok(None));
                    }
                    let t = &lane.active.summary;
                    let (cost, price) = route.charge(
                        &providers,
                        route.native().is_some() && quota.is_some(),
                        context::input_budget(db, &t.backend_id, &t.model_id)?,
                        context::reserve(db, &t.backend_id, &t.model_id)?,
                    )?;
                    let visible = lane.utility.is_none() && lane.draft.is_none();
                    match spend::reserve(db, &grant.request, cost) {
                        Err(Error::Rpc(ErrorCode::QuotaExhausted)) => {
                            if visible {
                                spend::halt(
                                    db,
                                    &lane.active,
                                    "The spend limit or an unknown price stopped this request.",
                                )?;
                            }
                            return Ok(Err(()));
                        }
                        Err(e) => return Err(e),
                        Ok(true) if visible => {
                            spend::notice(db, &lane.active, "Approaching the daily spend limit.")?
                        }
                        _ => {}
                    }
                    grant.advance(db, &lane, phase, "dispatched")?;
                    require(!cancel.is_cancelled())?;
                    Ok(Ok(price))
                })
                .map_err(|_| Denied)?;
            self.rt.changes.notify();
            let price = outcome.map_err(|()| {
                self.lane.halted = true;
                Denied
            })?;
            if !self.dispatched {
                self.price = price;
            }
            // Admission belongs to the transport after dequeue, so cancellation can still fence queued work.
            let current = self.current(f);
            self.dispatched = true;
            if !current {
                return Err(Denied);
            }
            if self.cwd.is_none() {
                self.control
                    .steer()
                    .set_phase(core::TurnSteerPhase::StreamingOrToolLoop);
            }
            self.rt
                .providers
                .observe(LoopbackStage::Dequeued)
                .map_err(|_| Denied)?;
        }
        Ok(self.queue.pop_front())
    }
    fn max_tool_steps(&self) -> u16 {
        self.rt
            .store
            .db
            .call(|db| Ok(settings::load(db)?.spend_guardrails.max_tool_steps_per_turn))
            .unwrap_or(32)
            .clamp(1, 200)
    }
    fn next_tool_round_request(
        &mut self,
        f: &agent::TurnDispatch,
    ) -> agent::Result<core::RequestId> {
        if self.bound.as_ref() != Some(f) || !self.current(f) || self.cwd.is_some() {
            return Err(Denied);
        }
        let route = self
            .rt
            .providers
            .route(&self.lane.active.summary.backend_id)
            .ok_or(Denied)?;
        route.readiness().map_err(|_| Denied)?;
        let prev_grant = self.grant().map_err(|_| Denied)?;
        let prev_actual = self.actual;
        let prev_request = self.request_id;
        let prev_run = self.run;
        let next_request = core::RequestId::from_uuid(uid());
        let next_run = uid();
        self.request_id = next_request;
        self.run = next_run;
        let next_grant = match self.grant() {
            Ok(g) => g,
            Err(_) => {
                self.request_id = prev_request;
                self.run = prev_run;
                return Err(Denied);
            }
        };
        let lane = self.lane.clone();
        let cancel = self.token.clone();
        let providers = self.rt.providers.clone();
        let ledger = self.rt.ledger.clone();
        let pool = route.pool.parse().map_err(|_| Denied)?;
        let db_res = self.rt.store.db.write(move |db| {
            require(!cancel.is_cancelled())?;
            let quota = ledger.fresh_subscription(pool)?;
            require(!quota.as_ref().is_some_and(|v| v.hard_skip))?;
            // Settle previous round's grant & spend cleanly.
            prev_grant.advance(db, &lane, "dispatched", "completed")?;
            spend::settle(db, &prev_grant.request, prev_actual)?;
            // Reserve next round's distinct live_grants row & spend entry.
            let t = &lane.active.summary;
            let (cost, price) = route.charge(
                &providers,
                false,
                context::input_budget(db, &t.backend_id, &t.model_id)?,
                context::reserve(db, &t.backend_id, &t.model_id)?,
            )?;
            let visible = lane.utility.is_none() && lane.draft.is_none();
            match spend::reserve(db, &next_grant.request, cost) {
                Err(Error::Rpc(ErrorCode::QuotaExhausted)) => {
                    if visible {
                        spend::halt(
                            db,
                            &lane.active,
                            "The spend limit or an unknown price stopped this request.",
                        )?;
                    }
                    return Ok(Err(()));
                }
                Err(e) => return Err(e),
                Ok(true) if visible => {
                    spend::notice(db, &lane.active, "Approaching the daily spend limit.")?
                }
                _ => {}
            }
            next_grant.reserve(db, &lane)?;
            next_grant.advance(db, &lane, "reserved", "dispatched")?;
            require(!cancel.is_cancelled())?;
            Ok(Ok(price))
        });
        let outcome = match db_res {
            Ok(o) => o,
            Err(_) => {
                self.request_id = prev_request;
                self.run = prev_run;
                return Err(Denied);
            }
        };
        self.rt.changes.notify();
        let price = match outcome {
            Ok(p) => p,
            Err(()) => {
                self.request_id = prev_request;
                self.run = prev_run;
                self.lane.halted = true;
                return Err(Denied);
            }
        };
        self.price = price;
        self.actual = None;
        self.round_index = self.round_index.saturating_add(1);
        self.bound = Some(agent::TurnDispatch {
            request: next_request,
            ..f.clone()
        });
        Ok(next_request)
    }
    fn execute_tool(
        &mut self,
        f: &agent::TurnDispatch,
        call: agent::live::ToolCallIntent,
    ) -> agent::Result<agent::live::ToolCallExecution> {
        if self.bound.as_ref() != Some(f) || !self.current(f) {
            return Err(Denied);
        }
        if !tools::is_coding_tool(&call.name) {
            // Preserve legacy single-round behavior for `ask_user`, `request_approval`, and `count`.
            return Err(agent::AgentError::Incompatible);
        }
        if self.lane.draft.is_some() || self.lane.utility.is_some() {
            return Err(Denied);
        }
        let Some(work_root) = self.work_root.as_ref() else {
            return Err(Denied);
        };
        let mut lane = self.lane.clone();
        let allowed = self
            .rt
            .store
            .db
            .write(move |db| {
                let ok = lane.step_allowed(db)?;
                Ok((ok, lane))
            })
            .map_err(|_| Denied)?;
        self.lane = allowed.1;
        if !allowed.0 {
            self.token.cancel();
            return Err(Denied);
        }
        let ctx = tools::ToolExecCtx {
            rt: &self.rt,
            active: &self.lane.active,
            root: work_root,
            secret: &self.secret,
            cancel: &self.token,
            shadow: &self.shadow,
            diagnostics: &self.services.diagnostics,
        };
        tools::dispatch_coding_tool(ctx, &self.services.approvals, call).map_err(|e| match e {
            Error::Stale => agent::AgentError::Stale,
            _ => Denied,
        })
    }
    fn poll_steer(
        &mut self,
        f: &agent::TurnDispatch,
    ) -> agent::Result<Option<agent::live::SteerPayload>> {
        if self.bound.as_ref() != Some(f)
            || !self.current(f)
            || self.control.manual_pending()
            || self.lane.active.summary.state == TurnState::PausedUnknownSideEffect
        {
            return Ok(None);
        }
        Ok(self.control.steer().pop_next())
    }
    fn confirm_steer_injected(
        &mut self,
        f: &agent::TurnDispatch,
        steer_id: &str,
    ) -> agent::Result<()> {
        self.resolve_steer(f, steer_id, agent::live::SteerDisposition::Injected)
    }
    fn report_steer_capability(
        &mut self,
        f: &agent::TurnDispatch,
        capability: core::SteerCapability,
    ) -> agent::Result<()> {
        if self.bound.as_ref() != Some(f) {
            return Err(Denied);
        }
        let steer = self.control.steer();
        steer.set_capability(capability);
        steer.set_phase(core::TurnSteerPhase::StreamingOrToolLoop);
        self.services
            .acp_capabilities
            .record(&self.lane.active.summary.backend_id, capability);
        self.rt.changes.notify();
        Ok(())
    }
    fn resolve_steer(
        &mut self,
        f: &agent::TurnDispatch,
        steer_id: &str,
        disposition: agent::live::SteerDisposition,
    ) -> agent::Result<()> {
        if self.bound.as_ref() != Some(f) && !self.token.is_cancelled() {
            return Ok(());
        }
        let wire_disp = steer::to_wire_disposition(disposition);
        let preview = self
            .control
            .steer()
            .settle(steer_id, wire_disp)
            .map(|p| steer::format_steer_preview(&p, &self.secret))
            .unwrap_or_default();
        steer::emit_steer_event(
            &self.rt.store,
            &self.rt.changes,
            &self.lane.active.session_id,
            &self.lane.active.turn_id,
            wire_disp,
            preview,
        );
        Ok(())
    }
}
impl agent::RuntimeHost for Host {
    fn accepts_rich_tools(&self) -> bool {
        true
    }
    fn timestamp(&self) -> core::TimestampMs {
        core::TimestampMs::new(now().map_or(0, |n| n.get()))
    }
    fn commit(
        &mut self,
        state: &core::SwitchoverState,
        effects: &[Effect],
        event: Option<&agent::Event>,
    ) -> agent::Result<()> {
        self.project(state, effects, event).map_err(|_| Denied)
    }
}
