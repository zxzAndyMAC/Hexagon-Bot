//! Exercise both parser-only profiles with a fenced in-memory transport.
use hex_agent::*;
use hex_core as domain;
use serde_json::json;

struct Capture {
    verifier: domain::PlatformHandleVerifier,
    redactor: domain::SecretRedactor,
    fence: TurnDispatch,
    version: CliVersion,
    started: bool,
    events: Vec<Payload>,
}
impl ResourcePort for Capture {
    fn read(&mut self, _: &TurnDispatch, _: ScopedRead) -> Result<String> {
        Err(AgentError::Denied)
    }
}
impl AgentHostPort for Capture {
    fn verifier(&self) -> &domain::PlatformHandleVerifier {
        &self.verifier
    }
    fn redactor(&self) -> &domain::SecretRedactor {
        &self.redactor
    }
    fn now(&self) -> domain::LogicalTime {
        domain::LogicalTime::new(0)
    }
    fn current(&self, f: &TurnDispatch) -> bool {
        *f == self.fence
    }
    fn workspace(&self, _: &RunRef) -> Result<String> {
        Ok("/fixture".into())
    }
    fn claim_start(&mut self, s: &OpenSpec) -> Result<()> {
        if !self.current(&s.fence) || self.started {
            return Err(AgentError::Denied);
        }
        self.started = true;
        Ok(())
    }
    fn send(
        &mut self,
        _: &RunRef,
        f: &TurnDispatch,
        secret: Option<&domain::SecretHandle>,
        io: Outbound,
    ) -> Result<()> {
        if self.started
            && self.current(f)
            && secret.is_none()
            && matches!(io,Outbound::Cli{profile,..} if profile==self.version)
        {
            Ok(())
        } else {
            Err(AgentError::Denied)
        }
    }
    fn emit(&mut self, e: Event) -> Result<()> {
        if !self.current(&e.fence) {
            return Err(AgentError::Stale);
        }
        self.events.push(e.payload);
        Ok(())
    }
}
fn open(version: CliVersion) -> Result<(Session, Capture)> {
    use domain::{
        BackendTransport, CapabilityMask, ExecutionHostId, PlatformHandlePair, SeededEntropy,
        UuidV7,
    };
    let (issuer, verifier) = PlatformHandlePair::bootstrap(&mut SeededEntropy::from_seed(277));
    let id = |seq| UuidV7::from_parts(1, seq, [0; 8]);
    let token = domain::FencingToken::new(
        domain::SessionId::from_uuid(id(1)),
        domain::BotId::from_uuid(id(2)),
        domain::TurnId::from_uuid(id(3)),
        domain::AttemptEpoch::initial(),
    );
    let fence = TurnDispatch {
        token,
        backend_id: domain::BackendId::from_uuid(id(4)),
        slot: 0,
        attempt: domain::AttemptId::from_uuid(id(5)),
        request: domain::RequestId::from_uuid(id(6)),
        membership_revision: domain::MemberVersion::initial(),
    };
    let host = ExecutionHostId::local_host();
    let mut backend = AgentBackend::new(
        fence.backend_id,
        host.clone(),
        "fixture",
        BackendTransport::Cli,
        CapabilityMask::STREAMING,
        Mode::Opaque,
        4096,
    );
    backend.installation = domain::InstallationAxis::Available;
    backend.auth = Auth::NotRequired;
    backend.session_ready = Ready::Ready;
    backend.protocol = domain::ProtocolAxis::Cli;
    let prompt = HandoffCapsule::build(domain::HandoffCapsuleInput {
        capsule_id: domain::CapsuleId::from_uuid(id(7)),
        session_id: token.session_id,
        group_id: None,
        bot_id: token.bot_id,
        turn_id: token.turn_id,
        source_epoch: token.epoch,
        high_watermark: domain::Seq::ZERO,
        policy_revision: domain::Revision::initial(),
        goal: "review".into(),
        constraints: vec![],
        reply_slot: "main".into(),
        workspace_snapshot: domain::WorkspaceSnapshot {
            scope: domain::WorkspaceScope::Unbound,
            git_branch: None,
            git_head: None,
            dirty_files: vec![],
        },
        decisions: vec![],
        completed_tool_receipts: vec![],
        pending_effects: vec![],
        timeline_digest: "history".into(),
        identity_header: domain::CapsuleIdentityHeader {
            bot_id: token.bot_id,
            soul_rev: domain::SoulRev::initial(),
            soul_markdown: "review".into(),
            memory_snippets: vec![],
        },
        payload_bytes: vec![],
    });
    let spec = OpenSpec {
        run: issuer.mint_run_ref(id(8), host),
        credential_ref: None,
        backend,
        deadline_ms: 1000,
        prompt,
        fence: fence.clone(),
    };
    let mut capture = Capture {
        verifier,
        redactor: domain::SecretRedactor::new(),
        fence,
        version,
        started: false,
        events: vec![],
    };
    Ok((CliBackend(version).open(spec, &mut capture)?, capture))
}

#[test]
fn claude_and_gemini_parse_but_never_authorize_tool_effects() -> super::Test {
    let input = json!({"command":"echo demo"});
    for (version, frames) in [
        (
            CliVersion::ClaudeStreamV1,
            [
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"abc","name":"Bash","input":input}]}}),
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"abc","is_error":false}]},"tool_use_result":{"exit_code":0,"stdout":"ok"}}),
                json!({"type":"result","subtype":"success","is_error":false,"result":"done"}),
            ],
        ),
        (
            CliVersion::GeminiStreamV1,
            [
                json!({"type":"tool_use","tool_id":"abc","tool_name":"run_shell_command","parameters":input}),
                json!({"type":"tool_result","tool_id":"abc","status":"success","exit_code":0,"output":"ok"}),
                json!({"type":"result","status":"success"}),
            ],
        ),
    ] {
        let (mut session, mut host) = open(version)?;
        for frame in frames {
            session.feed(&mut host, format!("{frame}\n").as_bytes())?;
        }
        let phases = host
            .events
            .iter()
            .filter_map(|event| match event {
                Payload::ToolRichEvent(e)
                    if e.original_call == "abc" && matches!(e.detail, ToolDetail::Bash { .. }) =>
                {
                    Some(e.phase)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(phases, [ToolPhase::Started, ToolPhase::Completed]);
        assert!(matches!(
            host.events.last(),
            Some(Payload::Terminal(Stop::Completed))
        ));
        assert!(
            !host
                .events
                .iter()
                .any(|p| matches!(p, Payload::ReceiptConfirmed(..) | Payload::Intent { .. }))
        );
    }
    Ok(())
}
