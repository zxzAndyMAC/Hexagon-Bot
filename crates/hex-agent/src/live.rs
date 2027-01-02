//! Single-request transport. Run on a dedicated synchronous worker or a Tokio runtime.
//! Host callbacks are synchronous, bounded transactions. They never perform transport I/O.
use super::*;
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
/// Wake primitive shared with hosts that don't own an async runtime.
pub type SteerNotify = Notify;
use zeroize::Zeroizing;
pub(crate) mod acp_steer;
mod composer;
mod discovery;
pub mod github_http;
mod image_gen;
pub mod mcp_http;
pub mod mcp_oauth;
mod network;
pub use image_gen::ImageGenBinding;
mod probe;
pub mod sauc_ws;
pub mod speech_http;
mod tool_loop;
mod transfer;
pub mod tts_http;
mod tts_v3_codec;
use crate::attachments::Media;
pub use composer::*;
pub use discovery::*;
use network::http_client;
pub use probe::*;
pub use tool_loop::{
    SteerDisposition, SteerPayload, ToolCallExecution, ToolCallIntent, ToolExecutionOutcome,
};
pub use transfer::*;
#[cfg(unix)]
mod native;
#[cfg(unix)]
pub use native::{Installation, session::*};
#[cfg(all(unix, test))]
mod tests;
use AgentError::{Denied, Stale, Unavailable};

#[derive(Clone, Default)]
pub struct TurnCancel(Arc<CancelState>);
#[derive(Default)]
struct CancelState {
    started: AtomicBool,
    stopped: AtomicBool,
    lease_gate: std::sync::Mutex<()>,
    output_revoked: std::sync::Mutex<bool>,
    wake: Notify,
    exit: OnceLock<GroupExit>,
}
impl TurnCancel {
    /// Revocation is permanent for this request, independent of user cancellation.
    pub fn revoke_output(&self) {
        if let Ok(mut revoked) = self.0.output_revoked.lock() {
            *revoked = true;
        }
    }

    pub fn output_revoked(&self) -> bool {
        self.0
            .output_revoked
            .lock()
            .map_or(true, |revoked| *revoked)
    }

    /// Acquire on the writer, after dequeue, and hold through commit. A queued
    /// publication cannot outlive a revocation that wins this lock.
    pub fn publish_if_current<T>(&self, publish: impl FnOnce() -> T) -> Option<T> {
        let revoked = self.0.output_revoked.lock().ok()?;
        (!*revoked).then(publish)
    }

    /// Only lease cancellation and output revocation fence publication. User stop
    /// never takes an output lock. Several members may share the same lease.
    pub fn publication_guards<'a>(
        outputs: &mut Vec<&'a Self>,
        leases: &mut Vec<&'a Self>,
    ) -> Option<impl Sized + use<'a>> {
        for tokens in [&mut *outputs, &mut *leases] {
            tokens.sort_unstable_by_key(|t| Arc::as_ptr(&t.0));
            tokens.dedup_by_key(|t| Arc::as_ptr(&t.0));
        }
        let mut guards = Vec::new();
        for &t in outputs.iter() {
            let guard = t.0.output_revoked.lock().ok()?;
            if *guard {
                return None;
            }
            guards.push(guard);
        }
        let mut channels = Vec::new();
        for &t in leases.iter() {
            channels.push(t.0.lease_gate.lock().ok()?);
            if t.is_cancelled() {
                return None;
            }
        }
        Some((guards, channels))
    }

    /// One token per request. Callable from another thread during connect, read or write.
    pub fn cancel(&self) {
        let _lease = self.0.lease_gate.lock().unwrap_or_else(|e| e.into_inner());
        self.0.stopped.store(true, Ordering::Release);
        self.0.wake.notify_waiters();
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.stopped.load(Ordering::Acquire)
    }
    pub fn group_exit(&self) -> Option<GroupExit> {
        self.0.exit.get().copied()
    }
    fn claim(&self) -> bool {
        !self.0.started.swap(true, Ordering::AcqRel)
    }

    fn run_once<T>(
        &self,
        timeout: Duration,
        request: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let run = async {
            if !self.claim() {
                return Err(Denied);
            }
            tokio::select! {
                biased;
                ()=self.cancelled()=>Err(Stale),
                ()=tokio::time::sleep(timeout)=>Err(AgentError::Timeout),
                result=request=>result,
            }
        };
        let value = on_worker(run, AgentError::Incompatible, Unavailable)?;
        if self.is_cancelled() {
            Err(Stale)
        } else {
            Ok(value)
        }
    }

    pub async fn cancelled(&self) {
        let notified = self.0.wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !self.is_cancelled() {
            notified.await;
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cleanup {
    Confirmed,
    Partial,
    Unknown,
}
#[derive(Clone, Copy, Debug)]
pub struct GroupExit {
    pub leader_reaped: bool,
    pub code: Option<i32>,
    pub signal: Option<i32>,
    /// Only the private group. Detached descendants and shared services are out of scope.
    pub group: Cleanup,
}
/// No Debug, Display or Serialize. The host pairs the credential with its authorized
/// provider endpoint in the same transaction as the final run/fence check.
/// ```compile_fail,E0277
/// fn log<T:std::fmt::Debug>() {}
/// log::<hex_agent::live::HttpBinding>();
/// ```
/// ```compile_fail,E0277
/// fn persist<T: serde::Serialize>() {}
/// persist::<hex_agent::live::HttpBinding>();
/// ```
/// ```compile_fail,E0277
/// fn display<T: std::fmt::Display>() {}
/// display::<hex_agent::live::HttpBinding>();
/// ```
pub struct HttpBinding {
    on_response: Option<Box<AccountResponse>>,
    url: reqwest::Url,
    api: Api,
    // Only local_no_key may bind an empty key.
    key: Zeroizing<String>,
    requested: Option<Effort>,
    confirmed: Option<ConfirmedEffort>,
}
type AccountResponse =
    dyn FnMut(u16, &[(String, String)]) -> Result<Option<Zeroizing<String>>> + Send;
impl HttpBinding {
    /// The host may replace only the credential, never the vetted endpoint.
    pub fn with_account_router(
        mut self,
        handler: impl FnMut(u16, &[(String, String)]) -> Result<Option<Zeroizing<String>>>
        + Send
        + 'static,
    ) -> Self {
        self.on_response = Some(Box::new(handler));
        self
    }
    pub fn https(api: Api, endpoint: &str, credential: String) -> Result<Self> {
        let key = Zeroizing::new(credential);
        let (url, local) = provider_loopback::parse(endpoint)?;
        // The pre-existing stalled TLS fixture must never authorize a real loopback key.
        let tls_fixture =
            cfg!(test) && local && key.as_str() == "fixture-only-canary" && url.path() == "/";
        if url.scheme() != "https"
            || (local && !tls_fixture)
            || (!tls_fixture && provider_url::preview(api, endpoint)?.inference != endpoint)
            || key.is_empty()
            || !key.bytes().all(|c| c.is_ascii_graphic())
        {
            return Err(Denied);
        }
        Ok(Self {
            url,
            api,
            key,
            requested: None,
            confirmed: None,
            on_response: None,
        })
    }
    /// Attach the choice and host-verified capability to this single authorized request.
    pub fn with_effort(
        mut self,
        requested: Option<Effort>,
        confirmed: Option<ConfirmedEffort>,
    ) -> Self {
        self.requested = requested;
        self.confirmed = confirmed;
        self
    }
    /// Bind the host-approved, complete local inference URL without a credential.
    pub fn local_no_key(api: Api, endpoint: &str) -> Result<Self> {
        let (url, local) = provider_loopback::parse(endpoint)?;
        if !local || provider_url::preview(api, endpoint)?.inference != endpoint {
            return Err(Denied);
        }
        Ok(Self {
            url,
            api,
            key: Zeroizing::default(),
            requested: None,
            confirmed: None,
            on_response: None,
        })
    }
    /// Test fixture only. Sends a fixed synthetic credential to the root path.
    pub fn loopback(api: Api, addr: std::net::SocketAddr) -> Result<Self> {
        if !addr.ip().is_loopback() || addr.port() == 0 {
            return Err(Denied);
        }
        Ok(Self {
            url: reqwest::Url::parse(&format!("http://{addr}/")).map_err(|_| Denied)?,
            api,
            key: Zeroizing::new("fixture-only-canary".into()),
            requested: None,
            confirmed: None,
            on_response: None,
        })
    }
}
pub enum Transport {
    Http(HttpBinding),
    #[cfg(unix)]
    Native(Installation),
}
pub trait LiveHost: RuntimeHost {
    /// Atomically validate the reservation, endpoint, installed profile, workspace,
    /// account and live policy before granting a one-shot transport.
    fn bind(&mut self, spec: &OpenSpec) -> Result<Transport>;
    /// AgentHostPort::send queues only. Dequeue once for this exact binding,
    /// rechecking the fence at submission. Never retry an ambiguous send.
    fn take(&mut self, run: &RunRef, fence: &TurnDispatch) -> Result<Option<Outbound>>;
    /// Maximum tool/steer continuation rounds permitted in one turn (default 32, clamped 1..=200).
    fn max_tool_steps(&self) -> u16 {
        32
    }
    /// Mint a fresh `RequestId` for each subsequent LLM HTTP round inside a multi-tool turn
    /// so `UsageLedger` records every round without `(attempt_id, request_id, domain)` conflict.
    fn next_tool_round_request(&mut self, _fence: &TurnDispatch) -> Result<RequestId> {
        Err(AgentError::Incompatible)
    }
    /// Execute one host-mediated tool call (with AutonomyPolicy / PrivacyShield / approval wait).
    fn execute_tool(
        &mut self,
        _fence: &TurnDispatch,
        _call: ToolCallIntent,
    ) -> Result<ToolCallExecution> {
        Err(AgentError::Incompatible)
    }
    /// Optional async-awaitable tool/approval seam; defaults to synchronous [`Self::execute_tool`].
    fn begin_tool_execution(
        &mut self,
        fence: &TurnDispatch,
        call: ToolCallIntent,
    ) -> Result<ToolExecutionOutcome> {
        self.execute_tool(fence, call)
            .map(ToolExecutionOutcome::Ready)
    }
    /// Non-blocking tool-boundary or ACP check for a pending live steer (`h2A` queue).
    fn poll_steer(&mut self, _fence: &TurnDispatch) -> Result<Option<SteerPayload>> {
        Ok(None)
    }
    /// Confirm that a polled steer was serialized into the next round request.
    fn confirm_steer_injected(&mut self, _fence: &TurnDispatch, _steer_id: &str) -> Result<()> {
        Ok(())
    }
    /// Optional wake handle signaled when a live steer enters the host's `SteerMailbox`.
    fn steer_notify(&self) -> Option<Arc<Notify>> {
        None
    }
    /// Optional hook reporting the runtime-negotiated steering capability (e.g. ACP `initialize`).
    fn report_steer_capability(
        &mut self,
        _fence: &TurnDispatch,
        _capability: SteerCapability,
    ) -> Result<()> {
        Ok(())
    }
    /// Authoritative disposition callback for a live steer attempt (`Injected` / `QueuedAfterActive` / `Unknown`).
    fn resolve_steer(
        &mut self,
        fence: &TurnDispatch,
        steer_id: &str,
        disposition: SteerDisposition,
    ) -> Result<()> {
        if disposition == SteerDisposition::Injected {
            self.confirm_steer_injected(fence, steer_id)?;
        }
        Ok(())
    }
    /// Configurable ACP `_session/steering` grace window in milliseconds (default: `ACP_STEER_GRACE_MS` = 1,500ms).
    fn acp_steer_grace_ms(&self) -> u64 {
        ACP_STEER_GRACE_MS
    }
    /// Passively reports allowlisted HTTP rate-limit headers observed on a DirectLlm response.
    fn observe_rate_limit_headers(&mut self, _fence: &TurnDispatch, _headers: &[(String, String)]) {
    }
}
#[derive(Default)]
pub struct Observation {
    /// HTTP submission attempted (delivery can be uncertain until status).
    pub submitted: bool,
    pub effort: Option<EffortAudit>,
    pub status: Option<u16>,
    /// Native prompt bytes accepted by the pipe.
    pub prompted: bool,
    /// Passively captured allowlisted HTTP rate-limit headers from the latest DirectLlm response.
    pub rate_limit_headers: Vec<(String, String)>,
    /// Explicitly set only when `stream.echo_guard` or `prompt_rounds` redaction rejects a payload.
    pub redaction_blocked: bool,
}

/// Extracts strictly allowlisted, bounded rate-limit headers from a `reqwest::header::HeaderMap`.
#[must_use]
pub fn extract_rate_limit_headers(headers: &reqwest::header::HeaderMap) -> Vec<(String, String)> {
    filter_rate_limit_headers(
        headers
            .iter()
            .filter_map(|(k, v)| v.to_str().ok().map(|s| (k.as_str(), s))),
    )
}
pub struct LiveTurn<'a, H: LiveHost> {
    lane: &'a mut TurnRuntime,
    host: &'a mut H,
    session: Session,
    cancel: TurnCancel,
    settled: bool,
}
impl TurnRuntime {
    fn current_slot(&self, dispatch: &TurnDispatch) -> Result<&hex_core::FallbackSlot> {
        self.state().chain().slot(dispatch.slot).ok_or(Denied)
    }
    pub fn open_live<'a, H: LiveHost>(
        &'a mut self,
        host: &'a mut H,
        driver: &dyn AgentDriver,
        spec: OpenSpec,
        attribution: Attribution,
        cancel: TurnCancel,
    ) -> Result<LiveTurn<'a, H>> {
        if cancel.is_cancelled() || !cancel.claim() {
            return Err(Stale);
        }
        let mut session = self.open(host, driver, spec, attribution)?;
        session.cancel = Some(cancel.clone());
        Ok(LiveTurn {
            lane: self,
            host,
            session,
            cancel,
            settled: false,
        })
    }
}
impl<H: LiveHost> Drop for LiveTurn<'_, H> {
    fn drop(&mut self) {
        if !self.settled && self.session.terminal().is_none() {
            self.cancel.cancel();
            let _ = self
                .lane
                .control(self.host, hex_core::DecisionInput::Cancel);
        }
    }
}
fn on_worker<T, E>(
    future: impl Future<Output = std::result::Result<T, E>>,
    nested: E,
    unavailable: E,
) -> std::result::Result<T, E> {
    if tokio::runtime::Handle::try_current().is_ok() {
        return Err(nested);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| unavailable)?;
    let result = runtime.block_on(future);
    // A system DNS lookup already running in Tokio's blocking pool cannot
    // be interrupted. Never let runtime destruction wait indefinitely.
    runtime.shutdown_timeout(Duration::from_millis(100));
    result
}

impl<H: LiveHost> LiveTurn<'_, H> {
    fn check(&mut self) -> Result<()> {
        if self.cancel.is_cancelled() || !self.lane.port(self.host).current(self.session.dispatch())
        {
            return Err(Stale);
        }
        self.session.spec.verify(self.host)?;
        // A bounded host check can itself race a stop tombstone.
        if self.cancel.is_cancelled() {
            return Err(Stale);
        }
        Ok(())
    }
    fn take(&mut self) -> Result<Option<Outbound>> {
        self.check()?;
        self.host
            .take(&self.session.spec.run, self.session.dispatch())
    }
    fn feed(&mut self, data: &[u8]) -> Result<()> {
        self.check()?;
        self.session.feed(&mut self.lane.port(self.host), data)
    }
    fn eof(&mut self) -> Result<()> {
        self.check()?;
        self.session.eof(&mut self.lane.port(self.host))
    }
    /// Drive this turn on the caller's dedicated synchronous worker. The host
    /// and lane stay on this thread. Inside Tokio use [Self::run] instead.
    pub fn run_blocking(self, observed: &mut Observation) -> Result<Stop> {
        *observed = Observation::default();
        on_worker(self.run(observed), AgentError::Incompatible, Unavailable)
    }

    pub async fn run(mut self, observed: &mut Observation) -> Result<Stop> {
        *observed = Observation::default();
        let cancel = self.cancel.clone();
        let ms = self
            .session
            .spec
            .deadline_ms
            .saturating_sub(self.host.now().as_u64());
        let timeout = Duration::from_millis(ms);
        let start = tokio::time::Instant::now();
        let (sender, mut activity) = tokio::sync::watch::channel(start);
        let streaming =
            matches!(self.session.protocol, Protocol::Api(_)) && self.lane.draft.is_none();
        if streaming {
            self.session.activity = Some(sender);
        }
        let watchdog = async move {
            if !streaming {
                return tokio::time::sleep(timeout).await;
            }
            let hard = start + Duration::from_secs(1800);
            let mut until = (start + timeout).min(hard);
            while matches!(
                tokio::time::timeout_at(until, activity.changed()).await,
                Ok(Ok(()))
            ) {
                let progress = *activity.borrow_and_update();
                if progress >= until {
                    break;
                }
                until = until.max((progress + Duration::from_secs(300)).min(hard));
            }
        };
        let result = tokio::select! {
            biased;
            ()=cancel.cancelled()=>Err(Stale),
            ()=watchdog=>Err(AgentError::Timeout),
            result=self.transfer(observed)=>result,
        };
        let fence = self.session.dispatch().clone();
        for (steer_id, disposition) in self.session.take_acp_steer_dispositions() {
            let _ = self.host.resolve_steer(&fence, &steer_id, disposition);
        }
        if let Some((steer_id, disposition)) = self.session.expire_acp_steer_unknown() {
            let _ = self.host.resolve_steer(&fence, &steer_id, disposition);
        }
        if self.session.terminal().is_none() {
            let stop = if cancel.is_cancelled() {
                Stop::Cancelled
            } else {
                Stop::Interrupted
            };
            self.session.abort(&mut self.lane.port(self.host), stop)?;
        } else if result.is_err() && self.lane.port(self.host).current(self.session.dispatch()) {
            // A rejected payload (e.g. a native Composer tool observation)
            // can close the parser before the reducer sees a terminal.
            self.lane
                .control(self.host, hex_core::DecisionInput::Cancel)?;
        }
        self.settled = true;
        // A native protocol terminal may already have committed before a
        // cancellation or deadline interrupted the bounded pipe drain.
        if (cancel.is_cancelled()
            || (result == Err(AgentError::Timeout) && self.lane.draft.is_none()))
            && let Some(stop) = self.session.terminal().filter(|s| **s != Stop::Interrupted)
        {
            return Ok(stop.clone());
        }
        if cancel.is_cancelled() {
            return Ok(Stop::Cancelled);
        }
        result?;
        self.session.terminal().cloned().ok_or(Unavailable)
    }
    async fn transfer(&mut self, observed: &mut Observation) -> Result<()> {
        self.check()?;
        let binding = self.host.bind(&self.session.spec)?;
        if let Some(draft) = &mut self.lane.draft {
            draft.bind(&binding)?;
        }
        let slot = self.lane.current_slot(self.session.dispatch())?;
        let media = Media::resolve(
            self.host,
            &self.session.spec,
            slot,
            &self.session.protocol,
            self.lane.draft.is_some(),
        )?;
        let first = self.take()?.ok_or(Denied)?;
        match (binding, first, &self.session.protocol) {
            (Transport::Http(binding), Outbound::Http(req), Protocol::Api(api))
                if api.api == binding.api =>
            {
                self.http(binding, req, media, observed).await
            }
            #[cfg(unix)]
            (Transport::Native(profile), first, Protocol::Acp(_) | Protocol::Cli(_)) => {
                self.native(profile, first, media, observed).await
            }
            _ => Err(Denied),
        }
    }
}

fn authenticate(
    request: reqwest::RequestBuilder,
    api: Api,
    key: &str,
    google: bool,
) -> Result<reqwest::RequestBuilder> {
    use reqwest::header::{AUTHORIZATION, HeaderName, HeaderValue};
    let (name, mut auth) = if google {
        (
            HeaderName::from_static("x-goog-api-key"),
            HeaderValue::from_str(key).map_err(|_| Denied)?,
        )
    } else if api == Api::AnthropicMessages {
        (
            HeaderName::from_static("x-api-key"),
            HeaderValue::from_str(key).map_err(|_| Denied)?,
        )
    } else {
        let bearer = Zeroizing::new(format!("Bearer {key}"));
        (
            AUTHORIZATION,
            HeaderValue::from_str(&bearer).map_err(|_| Denied)?,
        )
    };
    auth.set_sensitive(true);
    Ok(request.header(name, auth))
}

async fn post(b: &HttpBinding, req: &HttpRequest, limit: usize) -> Result<reqwest::RequestBuilder> {
    let body = serde_json::to_vec(&req.body).map_err(|_| Denied)?;
    if body.len() > limit {
        return Err(AgentError::TooLarge);
    }
    let mut request = http_client(&b.url).await?.post(b.url.clone());
    for &(name, value) in &req.headers {
        request = request.header(name, value);
    }
    if !b.key.is_empty() {
        request = authenticate(request, b.api, &b.key, false)?;
    }
    Ok(request.body(body))
}
