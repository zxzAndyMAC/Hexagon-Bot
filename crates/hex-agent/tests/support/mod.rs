use core::{
    AttemptEpoch, BotId, PlatformHandlePair, SecretHandle, SeededEntropy, SessionId, TurnId, UuidV7,
};
use hex_agent::*;
use hex_core as core;
use serde_json::{Value, json};
use std::collections::HashMap;
pub fn epoch(n: u64) -> AttemptEpoch {
    (0..n).fold(AttemptEpoch::initial(), |e, _| e.next().unwrap_or(e))
}
// Keep vector labels stable across attempts, with a separate sequence per ID type.
pub fn fixture_uuid(sequence: u16, label: &str) -> UuidV7 {
    let mut tail = [0; 8];
    tail.copy_from_slice(&hex_core::sha256(label.as_bytes()).as_bytes()[..8]);
    UuidV7::from_parts(1, sequence, tail)
}
pub fn session_id(room: &str) -> SessionId {
    SessionId::from_uuid(fixture_uuid(1, room))
}
pub fn bot_id(bot: &str) -> BotId {
    BotId::from_uuid(fixture_uuid(2, bot))
}
pub fn request(n: u64) -> core::RequestId {
    core::RequestId::from_uuid(fixture_uuid(5, &n.to_string()))
}
pub fn backend(slot: usize) -> core::BackendId {
    core::BackendId::from_uuid(fixture_uuid(6, &slot.to_string()))
}
pub fn capsule(f: core::FencingToken) -> core::HandoffCapsuleInput {
    core::HandoffCapsuleInput {
        capsule_id: core::CapsuleId::from_uuid(fixture_uuid(8, "cap")),
        session_id: f.session_id,
        group_id: None,
        bot_id: f.bot_id,
        turn_id: f.turn_id,
        source_epoch: f.epoch,
        high_watermark: core::Seq::ZERO,
        policy_revision: core::Revision::initial(),
        goal: "verify".into(),
        constraints: vec![],
        reply_slot: "m".into(),
        workspace_snapshot: core::WorkspaceSnapshot {
            scope: core::WorkspaceScope::Unbound,
            git_branch: None,
            git_head: None,
            dirty_files: vec![],
        },
        decisions: vec![],
        completed_tool_receipts: vec![],
        pending_effects: vec![],
        timeline_digest: "summary".into(),
        identity_header: core::CapsuleIdentityHeader {
            bot_id: f.bot_id,
            soul_rev: core::SoulRev::initial(),
            soul_markdown: "review".into(),
            memory_snippets: vec![],
        },
        payload_bytes: vec![],
    }
}
pub fn spec(bot: &str, n: u64) -> OpenSpec {
    let issuer = PlatformHandlePair::bootstrap(&mut SeededEntropy::from_seed(1)).0;
    let token = core::FencingToken::new(
        session_id("room"),
        bot_id(bot),
        TurnId::from_uuid(fixture_uuid(3, bot)),
        epoch(n),
    );
    let host = core::ExecutionHostId::local_host();
    let slot = n as usize;
    let mut b = AgentBackend::new(
        backend(slot),
        host.clone(),
        "fixture",
        core::BackendTransport::DirectLlm,
        core::CapabilityMask::all(),
        Mode::HostMediated,
        4096,
    );
    b.installation = core::InstallationAxis::Available;
    b.auth = Auth::NotRequired;
    b.session_ready = Ready::Ready;
    OpenSpec {
        run: issuer.mint_run_ref(fixture_uuid(7, &format!("{bot}{n}")), host),
        credential_ref: None,
        backend: b,
        deadline_ms: 100000,
        prompt: HandoffCapsule::build(capsule(token)),
        fence: TurnDispatch {
            token,
            backend_id: backend(slot),
            slot,
            attempt: core::AttemptId::from_uuid(fixture_uuid(4, &format!("{bot}{n}"))),
            request: request(n + 1),
            membership_revision: core::MemberVersion::initial(),
        },
    }
}
pub fn acp_spec(bot: &str, n: u64) -> OpenSpec {
    let mut s = spec(bot, n);
    s.backend.transport = core::BackendTransport::Acp;
    s.backend.protocol = core::ProtocolAxis::Acp;
    s.backend.execution_mode = Mode::Opaque;
    s.deadline_ms = 1000;
    s
}
pub fn cli_spec(bot: &str, n: u64) -> OpenSpec {
    let mut s = acp_spec(bot, n);
    s.backend.transport = core::BackendTransport::Cli;
    s.backend.protocol = core::ProtocolAxis::Cli;
    s
}
pub fn api_spec(bot: &str, n: u64) -> OpenSpec {
    let mut s = spec(bot, n);
    s.credential_ref = Some(
        PlatformHandlePair::bootstrap(&mut SeededEntropy::from_seed(1))
            .0
            .mint_secret_handle("reference"),
    );
    s.backend.auth = Auth::Authenticated;
    s
}
pub fn state(bot: &str, n: u64, pools: &[&str]) -> core::SwitchoverState {
    let f = spec(bot, n).fence.token;
    let slots = pools
        .iter()
        .enumerate()
        .map(|(i, p)| core::FallbackSlot {
            backend_id: backend(i),
            model_id: "fixture".into(),
            pool_id: core::PoolId::new(*p),
            effort: None,
            permission_profile: None,
            context_window_tokens: 4096,
            allowed_data_egress: core::DataEgressScope::Unrestricted,
            capabilities: core::CapabilityMask::all(),
        })
        .collect();
    core::SwitchoverState::new(
        f.session_id,
        f.bot_id,
        f.turn_id,
        f.epoch,
        core::FallbackChain::new(
            core::FallbackChainId::from_uuid(fixture_uuid(10, bot)),
            core::Revision::initial(),
            slots,
            Default::default(),
        ),
        Mode::HostMediated,
    )
}
pub fn attribution(f: &TurnDispatch, pool: &str) -> Attribution {
    Attribution {
        record_id: core::UsageRecordId::from_uuid(fixture_uuid(11, &f.request.to_string())),
        account: Some(core::BillingScope {
            host_id: core::ExecutionHostId::local_host(),
            provider: "fixture".into(),
            account_key: "account".into(),
            pool_id: core::PoolId::new(pool),
        }),
        workspace: None,
        domain: "generation".into(),
        billing: core::BillingMode::UnknownPricing,
    }
}
#[derive(Default)]
pub struct Host {
    pub starts: Vec<TurnDispatch>,
    pub epochs: HashMap<String, u64>,
    pub stopped: bool,
    pub sent: Vec<Outbound>,
    pub events: Vec<Payload>,
    pub late: usize,
    pub writes: u64,
    pub decisions: u64,
    pub effects: Vec<core::DomainEffect>,
    pub now: u64,
    pub redactor: core::SecretRedactor,
    pub usage: core::UsageLedger,
    pub unknown: bool,
    pub charged: HashMap<TurnDispatch, u64>,
}
impl ResourcePort for Host {
    fn read(&mut self, _: &TurnDispatch, _: ScopedRead) -> Result<String> {
        Err(AgentError::Denied)
    }
}
impl AgentHostPort for Host {
    fn now(&self) -> core::LogicalTime {
        core::LogicalTime::new(self.now)
    }
    fn verifier(&self) -> &core::PlatformHandleVerifier {
        static V: std::sync::OnceLock<core::PlatformHandleVerifier> = std::sync::OnceLock::new();
        V.get_or_init(|| PlatformHandlePair::bootstrap(&mut SeededEntropy::from_seed(1)).1)
    }
    fn redactor(&self) -> &core::SecretRedactor {
        &self.redactor
    }
    fn claim_start(&mut self, spec: &OpenSpec) -> Result<()> {
        let f = &spec.fence;
        if !self.current(f) {
            return Err(AgentError::Denied);
        }
        let prior = self
            .starts
            .iter()
            .filter(|s| {
                s.token.session_id == f.token.session_id
                    && s.token.bot_id == f.token.bot_id
                    && s.token.turn_id == f.token.turn_id
                    && s.slot == f.slot
            })
            .collect::<Vec<_>>();
        if prior.len() >= 3
            || prior.iter().any(|s| {
                s.attempt != f.attempt || s.token.epoch != f.token.epoch || s.request == f.request
            })
        {
            return Err(AgentError::Conflict);
        }
        self.starts.push(f.clone());
        Ok(())
    }
    fn workspace(&self, _: &RunRef) -> Result<String> {
        Ok("/fixture".into())
    }
    fn current(&self, f: &TurnDispatch) -> bool {
        !self.stopped
            && self
                .epochs
                .iter()
                .all(|(bot, n)| bot_id(bot) != f.token.bot_id || *n == f.token.epoch.get())
    }
    fn send(
        &mut self,
        _: &RunRef,
        f: &TurnDispatch,
        _: Option<&SecretHandle>,
        io: Outbound,
    ) -> Result<()> {
        if !self.current(f) && !matches!(io, Outbound::Cancel) {
            return Err(AgentError::Stale);
        }
        self.sent.push(io);
        Ok(())
    }
    fn emit(&mut self, event: Event) -> Result<()> {
        if event.origin == Origin::Reconcile {
            self.late += 1;
        } else if !self.current(&event.fence) {
            return Err(AgentError::Stale);
        }
        if let Payload::Usage {
            counts: core::TokenCounts {
                output: Some(n), ..
            },
            ..
        } = event.payload
        {
            self.charged.insert(event.fence, n);
        }
        self.events.push(event.payload);
        Ok(())
    }
}
impl RuntimeHost for Host {
    fn timestamp(&self) -> core::TimestampMs {
        core::TimestampMs::new(self.now)
    }
    fn commit(
        &mut self,
        _: &core::SwitchoverState,
        effects: &[core::DomainEffect],
        event: Option<&Event>,
    ) -> Result<()> {
        for e in effects {
            if let core::DomainEffect::RecordUsage { delta, .. } = e {
                self.usage.ingest(*delta.clone());
            }
            self.effects.push(e.clone());
        }
        if let Some(e) = event {
            self.events.push(e.payload.clone());
        }
        Ok(())
    }
}
impl ToolPort for Host {
    fn decide(
        &mut self,
        f: &TurnDispatch,
        a: &ActionIntent,
    ) -> Result<(core::ActionId, ToolPermit)> {
        if !self.current(f) {
            return Err(AgentError::Denied);
        }
        self.decisions += 1;
        let (issuer, verifier) =
            core::AuthorityPair::bootstrap(&mut SeededEntropy::from_seed(self.decisions));
        let p = issuer
            .issue(
                f.token.bot_id,
                a.key.clone(),
                a.fingerprint.clone(),
                Some(f.token),
                self.now(),
                self.now().saturating_add(100),
            )
            .map_err(|_| AgentError::Denied)?;
        let ctx = core::AuthVerifyContext {
            now: self.now(),
            expected_subject: f.token.bot_id,
            expected_scope: &a.key,
            expected_fencing: Some(&f.token),
            min_revocation_epoch: 1,
        };
        let verified = verifier
            .verify_and_consume(p, &ctx)
            .map_err(|_| AgentError::Denied)?;
        Ok((action_id(self.decisions), verified))
    }
    fn execute(
        &mut self,
        f: &TurnDispatch,
        _: ActionIntent,
        id: core::ActionId,
        _: ToolPermit,
    ) -> Result<EffectReceipt> {
        if !self.current(f) {
            return Err(AgentError::Stale);
        }
        self.writes += 1;
        if self.unknown {
            return Err(AgentError::Unavailable);
        }
        Ok(receipt(id))
    }
}
pub fn action_id(n: u64) -> core::ActionId {
    core::ActionId::from_uuid(fixture_uuid(12, &n.to_string()))
}
pub fn receipt(action_id: core::ActionId) -> EffectReceipt {
    EffectReceipt {
        action_id,
        result_summary: "done".into(),
        result_digest: core::sha256(b"done"),
    }
}
impl Host {
    pub fn visible(&self) -> String {
        let mut items = Vec::<(String, String)>::new();
        for e in &self.events {
            if let Payload::Delta(k, s) | Payload::Snapshot(k, s) = e {
                let i = items.iter().position(|(id, _)| id == k).unwrap_or_else(|| {
                    items.push((k.clone(), String::new()));
                    items.len() - 1
                });
                if matches!(e, Payload::Snapshot(..)) {
                    items[i].1.clear()
                }
                items[i].1 += s;
            }
        }
        items.into_iter().map(|(_, s)| s).collect()
    }
    pub fn terminals(&self) -> usize {
        self.events
            .iter()
            .filter(|p| matches!(p, Payload::Terminal(_)))
            .count()
    }
    pub fn actions(&self) -> usize {
        self.events
            .iter()
            .filter(|p| matches!(p, Payload::Intent { .. }))
            .count()
            + self.writes as usize
    }
}
pub fn line(s: &mut Session, h: &mut Host, v: Value) -> Result<()> {
    s.feed(h, format!("{v}\n").as_bytes())
}
pub fn sse(s: &mut Session, h: &mut Host, v: Value) -> Result<()> {
    s.feed(h, format!("data: {v}\n\n").as_bytes())
}
pub fn api(api: Api) -> DirectLlmBackend {
    DirectLlmBackend {
        api,
        model: "fixture".into(),
        max_tokens: 128,
        tools: ["check", "write"]
            .into_iter()
            .map(|name| ToolDefinition {
                name: name.to_string(),
                schema: json!({"type":"object"}),
            })
            .collect(),
    }
}
pub fn action(id: u64, target: &str) -> ActionIntent {
    let args = json!({"target":target});
    ActionIntent {
        key: core::ActionKey {
            owner: core::ActionOwner::SharedTask("shared".into()),
            workspace: core::WorkspaceScope::Unbound,
            logical_task: "task".into(),
            action_slot: id.to_string(),
            ordinal: 0,
        },
        fingerprint: core::ActionFingerprint {
            tool: "issue".into(),
            target: target.into(),
            args_digest: core::sha256(args.to_string().as_bytes()),
        },
        args,
    }
}
pub fn start(
    h: &mut Host,
    bot: &str,
    driver: &dyn AgentDriver,
) -> Result<(TurnRuntime, TurnDispatch, Session)> {
    let mut lane = TurnRuntime::new(state(bot, 0, &["p1", "p2"]));
    lane.control(h, core::DecisionInput::Start)?;
    let s = spec(bot, 0);
    let f = s.fence.clone();
    let session = lane.open(h, driver, s, attribution(&f, "p1"))?;
    Ok((lane, f, session))
}

pub fn with_receipt(mut s: OpenSpec, key: &hex_core::ActionKey, r: &EffectReceipt) -> OpenSpec {
    let mut input = capsule(s.fence.token);
    input.source_epoch = hex_core::ExecutionEpoch::initial();
    input
        .completed_tool_receipts
        .push(hex_core::CapsuleToolReceipt {
            action_slot: key.action_slot.clone(),
            tool_name: "issue".into(),
            summary: r.result_summary.clone(),
            result_digest: r.result_digest,
        });
    s.prompt = HandoffCapsule::build(input);
    s
}
