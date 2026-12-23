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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NativeProtocol {
    CodexAppServer,
    ClaudeStream,
    GeminiAcp,
    AgyAcp,
    /// Positive installation evidence for an older build only. No runtime retry.
    LegacyCodex,
}

#[derive(Clone, PartialEq, Eq)]
pub struct NativeBinding {
    pub subject: BotId,
    pub session: SessionId,
    pub generation: u64,
    pub root: PathBuf,
    pub identity: (u64, u64),
    pub private_home: PathBuf,
    pub protocol: NativeProtocol,
    pub binary: ContentDigest,
    pub requested: Mode,
    pub ancestor: Mode,
    pub organization: Mode,
    pub capability: Mode,
    pub workspace_bound: bool,
    pub expires: Instant,
    /// Host-pinned local ADE stdio launcher. Never accept model-supplied config.
    pub ade: Option<(PathBuf, ContentDigest)>,
}

impl NativeBinding {
    pub fn mode(&self) -> Mode {
        let mode = self
            .requested
            .resolve_effective(
                self.organization.to_autonomy_level(),
                Some(self.ancestor.to_autonomy_level()),
            )
            .min(self.capability);
        if self.protocol == NativeProtocol::LegacyCodex {
            Mode::ReadOnlyPlan
        } else {
            mode
        }
    }

    fn current(&self, host: &impl NativeHost, cancel: &TurnCancel) -> Result<()> {
        if cancel.is_cancelled()
            || Instant::now() >= self.expires
            || self.generation == 0
            || host.binding()? != *self
            || self.root.canonicalize().map_err(|_| Stale)? != self.root
        {
            return Err(Stale);
        }
        let meta = self.root.symlink_metadata().map_err(|_| Stale)?;
        if !meta.is_dir() || (meta.dev(), meta.ino()) != self.identity {
            return Err(Stale);
        }
        Ok(())
    }
}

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

/// All methods except review must be bounded. No default grant. The host
/// authenticates the human principal and enforces per-call effects at the OS
/// boundary even for native tools which never request protocol approval.
pub trait NativeHost: Sync {
    /// Recheck CheckedRoot, all ancestor ceilings, capabilities and generation.
    fn binding(&self) -> Result<NativeBinding>;
    fn direct_revocation(&self) -> Option<&TurnCancel> {
        None
    }
    fn redactor(&self) -> &SecretRedactor;
    /// Exclusive registration before launch. Reject quarantined generations.
    fn register(&self, binding: &NativeBinding, cancel: &TurnCancel) -> Result<()>;
    /// Atomically confirm the registered binding at exec. Supply a confined,
    /// non-detachable process group, private HOME, pinned program/config and
    /// no ambient sockets or inherited auth. Refuse if mediation is unavailable.
    fn launch(&self, binding: &NativeBinding, command: Command) -> Result<Child>;
    /// Use AcpBackend::open with a verified OpenSpec and dequeue its initialize frame.
    fn open_acp(&self, _backend: AcpBackend) -> Result<(Session, Outbound)> {
        Err(Denied)
    }
    /// Verify native ID, transcript watermark, engine and original grant.
    fn resume(&self, binding: &NativeBinding, native_id: &str) -> Result<()>;
    /// Claim the next authorized host turn and open its effect fence only after Pre.
    fn begin_turn(&self, binding: &NativeBinding, turn: u64, prompt: ContentDigest) -> Result<()>;
    fn on_delta(&self, _delta: &str) -> Result<()> {
        Ok(())
    }
    /// Revoke write access and confirm quiescence before exposing success.
    fn quiesce(&self, binding: &NativeBinding, turn: u64) -> Result<()>;
    /// Deterministic tool/path checks may raise risk or deny, never lower it.
    fn classify(&self, request: &Value) -> Result<(Risk, bool)>;
    fn review(
        &self,
        call: &NativeCall,
        request: &Value,
    ) -> impl Future<Output = Result<Option<NativeReceipt>>> + Send;
    /// Single-use CAS against current generation, approval and effect ledger.
    fn consume(&self, receipt: NativeReceipt) -> Result<()>;
    /// Revoke first, cancel pending approvals and quarantine unless confirmed.
    /// An unresolved operation requires reconciliation before any replay.
    fn finish(&self, binding: &NativeBinding, exit: Option<GroupExit>, unresolved: bool);
}

pub use super::process::{
    NativeMailbox, NativeReply, NativeResult, NativeSteer, NativeTurn, native_mailbox,
};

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
    seen: HashSet<String>,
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
    v.as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 256
                && !s.starts_with(['-', '.'])
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        })
        .ok_or(AgentError::InvalidFrame)
}

impl<'a, H: NativeHost> Run<'a, H> {
    pub fn host(&self) -> &'a H {
        self.lease.host
    }

    pub fn binding(&self) -> &NativeBinding {
        &self.lease.binding
    }

    pub fn check(&self) -> Result<()> {
        self.binding()
            .current(self.lease.host, &self.lease.cancel)?;
        alive(self.pipe.leader()).then_some(()).ok_or(Stale)
    }

    pub fn guard(&self) -> &SecretRedactor {
        self.lease.host.redactor()
    }

    pub async fn permit(&mut self, id: &Value, request: &Value, floor: Risk) -> Result<bool> {
        self.check()?;
        if self.seen.len() >= 2048
            || !(id.is_u64() || identifier(id).is_ok())
            || !self.seen.insert(id.to_string())
        {
            return Err(Stale);
        }
        let mode = self.binding().mode();
        if mode == Mode::ReadOnlyPlan && floor != Risk::ReadOnlyProbe {
            return Ok(false);
        }
        let host = self.lease.host;
        let Ok((classified, hook)) = host.classify(request) else {
            return Ok(false);
        };
        let risk = floor.max(classified);
        if mode == Mode::ReadOnlyPlan && (hook || risk != Risk::ReadOnlyProbe) {
            return Ok(false);
        }
        let mut verdict = mode.evaluate_tool_risk(risk, hook);
        if mode == Mode::ControlledApproval && risk != Risk::ReadOnlyProbe {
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
            return Ok(false);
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
            return Ok(false);
        }
        self.approved_until = Some(receipt.expires);
        host.consume(receipt)?;
        self.check()?;
        Ok(true)
    }

    async fn drive(
        &mut self,
        acp_model: Option<&str>,
        resume: Option<&str>,
        mut turns: mpsc::Receiver<NativeTurn>,
    ) -> Result<()> {
        use NativeProtocol::*;
        let protocol = self.binding().protocol;
        let mut acp = None;
        match protocol {
            CodexAppServer => self.codex_open(resume).await?,
            GeminiAcp | AgyAcp => acp = Some(self.acp_open(resume, acp_model).await?),
            ClaudeStream | LegacyCodex => {}
        }
        while let Some(mut turn) = turns.recv().await {
            self.check()?;
            if turn.done.is_closed()
                || turn.prompt.len() > 65536
                || !clean_conversation_text(&turn.prompt, self.guard())
            {
                return Err(Denied);
            }
            self.turn = self.turn.checked_add(1).ok_or(Stale)?;
            let digest = self.prompt_payload.as_ref().map_or_else(
                || sha256(turn.prompt.as_bytes()),
                |p| p.turn_digest_for(&turn.prompt),
            );
            self.host().begin_turn(self.binding(), self.turn, digest)?;
            self.lease.unresolved = true;
            match protocol {
                CodexAppServer => self.codex_turn(&mut turn).await?,
                ClaudeStream => self.claude_turn(&turn.prompt).await?,
                GeminiAcp | AgyAcp => {
                    self.acp_turn(&mut turn, acp.as_mut().ok_or(Denied)?)
                        .await?
                }
                LegacyCodex => self.exec_turn(&turn.prompt).await?,
            }
            self.host().quiesce(self.binding(), self.turn)?;
            if protocol != LegacyCodex && !alive(self.pipe.leader()) {
                return Err(Stale);
            }
            self.binding()
                .current(self.lease.host, &self.lease.cancel)?;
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
            if protocol == LegacyCodex {
                break;
            }
        }
        Ok(())
    }
}

impl Installation {
    /// One task per session. Close the sender to drain, cancel to abort. Any
    /// error after dispatch closes the process, never retries the request.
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
        if binding.binary != spec.expected_sha256
            || self.selection.iter().any(|arg| arg == "--image")
        {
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
        cmd.env("HOME", private).env("TMPDIR", private);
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
            turn: 0,
            prompt_payload: self.prompt_payload,
            approved_until: None,
            id: resume.unwrap_or_default().to_owned(),
            sequence: 0,
            text: Zeroizing::default(),
            stream: super::stream::StreamSanitizer::default(),
            steering: Vec::new(),
        };
        let direct_revocation = async {
            match host.direct_revocation() {
                Some(token) => token.cancelled().await,
                None => std::future::pending().await,
            }
        };
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(Stale),
            () = direct_revocation => Err(Stale),
            () = tokio::time::sleep(Duration::from_secs(1800)) => Err(AgentError::Timeout),
            err = async {
                loop {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    if scope.current(host, &cancel).is_err() || !alive(pid) {
                        break Stale;
                    }
                }
            } => Err(err),
            result = run.drive(self.acp_model.as_deref(), resume, turns) => result,
        };
        let unresolved = run.lease.unresolved;
        drop(run);
        if unresolved
            || !cancel
                .group_exit()
                .is_some_and(|e| e.leader_reaped && e.group == Cleanup::Confirmed)
        {
            return Err(AgentError::UnknownWrite);
        }
        result
    }
}
