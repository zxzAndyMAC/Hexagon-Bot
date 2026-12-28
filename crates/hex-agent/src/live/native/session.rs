//! A registered, isolated process is the unit of persistence. The daemon owns
//! CheckedRoot, OS confinement, the approval ledger and the transcript watermark.
use super::{
    process::{Channel, alive},
    *,
};
use hex_core::{
    BotId, ContentDigest, SessionId, SessionPermissionMode as Mode,
    ToolPermissionVerdict as Verdict, ToolRiskClass as Risk, sha256,
};
use std::{collections::HashSet, process::Child, time::Instant};
use tokio::sync::mpsc;

pub(super) mod binding;
pub use binding::{LinkedNativeRoot, NativeBinding, NativeProtocol};

#[derive(Clone, PartialEq, Eq)]
pub struct NativeCall {
    pub binding: NativeBinding,
    pub turn: u64,
    pub digest: ContentDigest,
    pub risk: Risk,
    pub verdict: Verdict,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NativeAuthority {
    Human,
    Scoped,
    Policy,
}

pub struct NativeReceipt {
    pub call: NativeCall,
    pub expires: Instant,
    pub authority: NativeAuthority,
}

/// Bounded host callbacks (except review). Host enforces per-call OS boundaries.
pub trait NativeHost: Sync {
    fn binding(&self) -> Result<NativeBinding>;
    fn direct_revocation(&self) -> Option<&TurnCancel> {
        None
    }
    fn redactor(&self) -> &SecretRedactor;
    fn register(&self, binding: &NativeBinding, cancel: &TurnCancel) -> Result<()>;
    fn launch(&self, binding: &NativeBinding, command: Command) -> Result<Child>;
    fn open_acp(&self, _backend: AcpBackend) -> Result<(Session, Outbound)> {
        Err(Denied)
    }
    fn resume(&self, binding: &NativeBinding, native_id: &str) -> Result<()>;
    fn begin_turn(&self, binding: &NativeBinding, turn: u64, prompt: ContentDigest) -> Result<()>;
    fn on_delta(&self, _delta: &str) -> Result<()> {
        Ok(())
    }
    fn quiesce(&self, binding: &NativeBinding, turn: u64) -> Result<()>;
    fn classify(&self, request: &Value) -> Result<(Risk, bool)>;
    fn review(
        &self,
        call: &NativeCall,
        request: &Value,
    ) -> impl Future<Output = Result<Option<NativeReceipt>>> + Send;
    fn consume(&self, receipt: NativeReceipt) -> Result<()>;
    fn finish(&self, binding: &NativeBinding, exit: Option<GroupExit>, unresolved: bool);
    fn on_tool_observed(&self) {}
    fn revoke_output(&self) {}
    fn ade_not_ready(&self, _: AgentError) {}
    fn set_unresolved_direct_effects(&self, _unresolved: bool) {}
    fn on_direct_effect_settled(&self, _effect_key: &str) {}
    /// A correlated terminal tool result. Permission and turn completion are not results.
    fn on_tool_result(&self, _key: &str, _failed: bool) -> Result<()> {
        Ok(())
    }
}

pub use super::process::{
    NativeMailbox, NativeReply, NativeResult, NativeSteer, NativeTurn, native_mailbox,
};
pub use super::{devin_acp, opencode_acp};

struct Lease<'a, H: NativeHost> {
    host: &'a H,
    binding: NativeBinding,
    cancel: TurnCancel,
    unresolved: bool,
    _root: File,
    _policy: Option<gemini::Policy>,
}

impl<H: NativeHost> Drop for Lease<'_, H> {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.host
            .finish(&self.binding, self.cancel.group_exit(), self.unresolved);
    }
}

pub(super) struct Run<'a, H: NativeHost> {
    pub pipe: Channel,
    lease: Lease<'a, H>,
    pub(super) seen: HashSet<String>,
    pub(super) tool_observed: bool,
    pub(super) in_flight_direct_effects: HashSet<String>,
    pub(super) approved_until: Option<Instant>,
    pub(super) turn: u64,
    pub(super) prompt_payload: Option<Box<crate::prompt_projector::NativePromptPayload>>,
    pub id: String,
    pub sequence: u64,
    pub text: Zeroizing<String>,
    pub(super) stream: super::stream::StreamSanitizer,
    pub steering: Vec<(String, SteerDisposition)>,
}

pub(super) fn identifier(v: &Value) -> Result<&str> {
    let id = acp_identifier(v)?;
    (!id.contains(':'))
        .then_some(id)
        .ok_or(AgentError::InvalidFrame)
}

pub(super) fn acp_identifier(v: &Value) -> Result<&str> {
    let s = v.as_str().ok_or(AgentError::InvalidFrame)?;
    let valid = |b: u8| b.is_ascii_alphanumeric() || b"_-.:".contains(&b);
    if s.is_empty() || s.len() > 256 || s.starts_with(['-', '.']) || !s.bytes().all(valid) {
        return Err(AgentError::InvalidFrame);
    }
    Ok(s)
}

impl<'a, H: NativeHost> Run<'a, H> {
    pub(super) fn failed_signal<T>(&mut self, signal: &hex_core::FailureSignal) -> Result<T> {
        use hex_core::FailureKind::*;
        let err = match hex_core::classify_failure(signal).kind {
            BackendUnavailable | TransientError => Unavailable,
            RateLimited | QuotaExhausted => AgentError::Budget,
            ContextOverflow => AgentError::TooLarge,
            _ => AgentError::Denied,
        };
        self.transport_failure(err)
    }

    // A terminal reply can settle the transport, never an outstanding tool.
    pub(super) fn transport_failure<T>(&mut self, error: AgentError) -> Result<T> {
        if !self.tool_observed && self.in_flight_direct_effects.is_empty() {
            // A short final token can still be buffered by the stream redactor.
            if error == Unavailable && !self.text.is_empty() {
                self.finish_stream()?;
            }
            self.host().quiesce(self.binding(), self.turn)?;
            self.lease.unresolved = false;
        }
        Err(error)
    }

    pub fn host(&self) -> &'a H {
        self.lease.host
    }
    pub fn binding(&self) -> &NativeBinding {
        &self.lease.binding
    }
    pub(super) fn binding_ok(&self) -> Result<()> {
        self.binding().current(self.lease.host, &self.lease.cancel)
    }
    pub fn check(&self) -> Result<()> {
        self.binding_ok()?;
        alive(self.pipe.leader()).then_some(()).ok_or(Stale)
    }
    pub fn guard(&self) -> &SecretRedactor {
        self.lease.host.redactor()
    }

    pub(super) async fn permit_with_risk(
        &mut self,
        id: &Value,
        request: &Value,
        floor: Risk,
    ) -> Result<Option<Risk>> {
        self.check()?;
        if self.seen.len() >= 2048
            || !(id.is_u64() || identifier(id).is_ok())
            || !self.seen.insert(id.to_string())
        {
            return Err(Stale);
        }
        let mode = self.binding().mode();
        if mode == Mode::ReadOnlyPlan && floor != Risk::ReadOnlyProbe {
            return Ok(None);
        }
        let host = self.host();
        let Ok((classified, hook)) = host.classify(request) else {
            return Ok(None);
        };
        let risk = floor.max(classified);
        // A native Codex approval can lift its OS sandbox. Only the ADE host may execute L1 mutations.
        if (mode == Mode::ReadOnlyPlan
            || (mode == Mode::ControlledApproval
                && self.binding().protocol == NativeProtocol::CodexAppServer))
            && (hook || risk != Risk::ReadOnlyProbe)
        {
            return Ok(None);
        }
        let mut verdict = mode.evaluate_tool_risk(risk, hook);
        if (mode == Mode::ControlledApproval && risk != Risk::ReadOnlyProbe)
            || (mode != Mode::ReadOnlyPlan && risk == Risk::ExternalSideEffect)
        {
            verdict = Verdict::RequireHumanApproval;
        }
        let call = NativeCall {
            binding: self.binding().clone(),
            turn: self.turn,
            digest: sha256(&serde_json::to_vec(&(id, &self.id, request)).map_err(|_| Denied)?),
            risk,
            verdict,
        };
        let Some(receipt) = host.review(&call, request).await? else {
            return Ok(None);
        };
        self.check()?;
        if receipt.call != call
            || receipt.expires <= Instant::now()
            || receipt.expires > self.binding().expires
            || verdict == Verdict::DenyReadOnlyPlan
            || verdict == Verdict::RequireHumanApproval
                && receipt.authority != NativeAuthority::Human
            || verdict == Verdict::RequireScopedApproval
                && receipt.authority == NativeAuthority::Policy
        {
            return Ok(None);
        }
        self.approved_until = Some(receipt.expires);
        host.consume(receipt)?;
        self.check()?;
        if self.binding().protocol == NativeProtocol::ClaudeStream && risk != Risk::ReadOnlyProbe {
            self.in_flight_direct_effects
                .insert(format!("claude:{}:{id}", self.turn));
        }
        Ok(Some(risk))
    }

    async fn drive(
        &mut self,
        acp_model: Option<&str>,
        resume: Option<&str>,
        mut turns: mpsc::Receiver<NativeTurn>,
    ) -> Result<()> {
        use NativeProtocol::*;
        let (protocol, mut acp, mut oc) = (self.binding().protocol, None, None);
        match protocol {
            CodexAppServer => self.codex_open(resume).await?,
            GeminiAcp | AgyAcp => acp = Some(self.acp_open(resume, acp_model).await?),
            OpenCodeAcp => oc = Some(self.opencode_open(resume, acp_model).await?),
            ClaudeStream | LegacyCodex => {}
        }
        while let Some(mut turn) = turns.recv().await {
            self.check()?;
            let prompt_ok = self.prompt_payload.as_ref().map_or_else(
                || clean_conversation_text(&turn.prompt, self.guard()),
                |p| p.validate_turn_prompt(&turn.prompt, self.guard()),
            );
            if turn.done.is_closed() || turn.prompt.len() > FRAME || !prompt_ok {
                return Err(Denied);
            }
            turn.check_images(match protocol {
                GeminiAcp | AgyAcp => acp.as_ref().is_some_and(|s| s.image),
                OpenCodeAcp => oc.as_ref().is_some_and(|s| s.image),
                CodexAppServer | ClaudeStream => true,
                LegacyCodex => false,
            })?;
            self.turn = self.turn.checked_add(1).ok_or(Stale)?;
            let digest = self.prompt_payload.as_ref().map_or_else(
                || sha256(turn.prompt.as_bytes()),
                |p| p.turn_digest_for(&turn.prompt),
            );
            self.host().begin_turn(self.binding(), self.turn, digest)?;
            self.lease.unresolved = true;
            self.tool_observed = false;
            match protocol {
                CodexAppServer => self.codex_turn(&mut turn).await?,
                ClaudeStream => self.claude_turn(&turn).await?,
                GeminiAcp | AgyAcp => {
                    self.acp_turn(&mut turn, acp.as_mut().ok_or(Denied)?)
                        .await?
                }
                OpenCodeAcp => {
                    self.opencode_turn(&mut turn, oc.as_mut().ok_or(Denied)?)
                        .await?
                }
                LegacyCodex => self.exec_turn(&turn.prompt).await?,
            }
            self.host().quiesce(self.binding(), self.turn)?;
            if protocol != LegacyCodex && !alive(self.pipe.leader()) {
                return Err(Stale);
            }
            self.binding_ok()?;
            self.guard().inspect(&self.id).map_err(|_| Denied)?;
            let text = self.finish_stream()?;
            turn.done
                .send(NativeReply {
                    native_id: self.id.clone(),
                    text,
                    steering: std::mem::take(&mut self.steering),
                })
                .map_err(|_| Stale)?;
            self.lease.unresolved = false;
            self.in_flight_direct_effects.clear();
            if protocol == LegacyCodex {
                break;
            }
        }
        Ok(())
    }
}

impl Installation {
    /// One task per session; any error after dispatch closes the process without retry.
    pub async fn serve(
        self,
        host: &impl NativeHost,
        resume: Option<&str>,
        turns: mpsc::Receiver<NativeTurn>,
        cancel: TurnCancel,
    ) -> Result<()> {
        use NativeProtocol::*;
        let binding = host.binding()?;
        binding.current(host, &cancel)?;
        if !cancel.claim()
            || !matches!(
                (self.engine, binding.protocol),
                (Engine::Codex, CodexAppServer | LegacyCodex)
                    | (Engine::Gemini, GeminiAcp)
                    | (Engine::Agy, AgyAcp)
                    | (Engine::OpenCode, OpenCodeAcp)
                    | (Engine::Claude, ClaudeStream)
            )
        {
            return Err(Denied);
        }
        let spec = self.verified.as_ref().ok_or(Denied)?;
        let home = spec
            .home
            .clone()
            .or_else(std::env::home_dir)
            .ok_or(Denied)?;
        let home = home.as_path();
        if binding.binary != spec.expected_sha256 || self.selection.iter().any(|a| a == "--image") {
            return Err(Denied);
        }
        if let Some(id) = resume {
            identifier(&Value::from(id))?;
            host.redactor().inspect(id).map_err(|_| Denied)?;
            if binding.protocol == LegacyCodex {
                return Err(Denied);
            }
            host.resume(&binding, id)?;
        }
        let root = File::options()
            .read(true)
            .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
            .open(&binding.root)
            .map_err(|_| Denied)?;
        let meta = root.metadata().map_err(|_| Denied)?;
        let private = &binding.private_home;
        let dir = private.symlink_metadata().map_err(|_| Denied)?;
        if (meta.dev(), meta.ino()) != binding.identity
            || !dir.is_dir()
            || dir.mode() & 0o777 != 0o700
            || private.canonicalize().map_err(|_| Denied)? != *private
            || private.starts_with(&binding.root)
            || binding.root.starts_with(private)
            || private == home
        {
            return Err(Denied);
        }
        if let Some((path, digest)) = &binding.ade {
            trust::verify_path(home, path, *digest, None)?;
        }
        let (mut cmd, _policy) = self.persistent_command(home, &binding, resume)?;
        if binding.protocol == CodexAppServer && binding.mode() > Mode::ControlledApproval {
            super::codex_app_server::configure_workspace_write(&mut cmd);
        }
        cmd.env("HOME", home).env("TMPDIR", private);
        binding.account_env(&mut cmd)?;
        binding.current(host, &cancel)?;
        host.register(&binding, &cancel)?;
        let lease = Lease {
            host,
            binding,
            cancel: cancel.clone(),
            unresolved: false,
            _root: root,
            _policy,
        };
        lease.binding.current(host, &cancel)?;
        let child = host.launch(&lease.binding, cmd)?;
        let pipe = Channel::adopt(child, cancel.clone())?;
        let pid = pipe.leader();
        let scope = lease.binding.clone();
        let mut run = Run {
            pipe,
            lease,
            seen: HashSet::new(),
            tool_observed: false,
            in_flight_direct_effects: HashSet::new(),
            turn: 0,
            prompt_payload: self.prompt_payload,
            approved_until: None,
            id: resume.unwrap_or_default().to_owned(),
            sequence: 0,
            text: Zeroizing::default(),
            stream: super::stream::StreamSanitizer::default(),
            steering: Vec::new(),
        };
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(Stale),
            () = async { if let Some(t) = host.direct_revocation() { t.cancelled().await } else { std::future::pending().await } } => Err(Stale),
            () = tokio::time::sleep(Duration::from_secs(1800)) => Err(AgentError::Timeout),
            result = run.drive(self.acp_model.as_deref(), resume, turns) => result,
            err = async {
                loop {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    if scope.current(host, &cancel).is_err() || !alive(pid) {
                        break Stale;
                    }
                }
            } => Err(err),
        };
        if result.is_err() && !run.text.is_empty() {
            // Never replay an output that was still buffered by the streaming redactor.
            if matches!(result, Err(Denied)) || run.finish_stream().is_err() {
                host.revoke_output();
                run.tool_observed = true;
            }
        }
        if run.tool_observed {
            host.on_tool_observed();
        }
        let unresolved = run.lease.unresolved;
        host.set_unresolved_direct_effects(!run.in_flight_direct_effects.is_empty());
        drop(run);
        let ok = !unresolved
            && cancel
                .group_exit()
                .is_some_and(|e| e.leader_reaped && e.group == Cleanup::Confirmed);
        ok.then_some(result).ok_or(AgentError::UnknownWrite)?
    }
}
