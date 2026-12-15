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
use zeroize::Zeroizing;
mod composer;
mod discovery;
mod image_gen;
mod network;
pub use image_gen::ImageGenBinding;
mod probe;
use crate::attachments::Media;
pub use composer::*;
pub use discovery::*;
use network::http_client;
pub use probe::*;
#[cfg(unix)]
mod native;
#[cfg(unix)]
pub use native::Installation;
#[cfg(all(unix, test))]
mod tests;
use AgentError::{Denied, Stale, Unavailable};

#[derive(Clone, Default)]
pub struct TurnCancel(Arc<CancelState>);
#[derive(Default)]
struct CancelState {
    started: AtomicBool,
    stopped: AtomicBool,
    wake: Notify,
    exit: OnceLock<GroupExit>,
}
impl TurnCancel {
    /// One token per request. Callable from another thread during connect, read or write.
    pub fn cancel(&self) {
        self.0.stopped.store(true, Ordering::Release);
        self.0.wake.notify_one();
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

    async fn cancelled(&self) {
        if !self.is_cancelled() {
            self.0.wake.notified().await;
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
    url: reqwest::Url,
    api: Api,
    // Only local_no_key may bind an empty key.
    key: Zeroizing<String>,
    requested: Option<Effort>,
    confirmed: Option<ConfirmedEffort>,
}
impl HttpBinding {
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
}
#[derive(Default)]
pub struct Observation {
    /// HTTP submission attempted (delivery can be uncertain until status).
    pub submitted: bool,
    pub effort: Option<EffortAudit>,
    pub status: Option<u16>,
    /// Native prompt bytes accepted by the pipe.
    pub prompted: bool,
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
        let result = tokio::select! {
            biased;
            ()=cancel.cancelled()=>Err(Stale),
            ()=tokio::time::sleep(timeout)=>Err(AgentError::Timeout),
            result=self.transfer(observed)=>result,
        };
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
            draft.bind(&binding);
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
            (
                Transport::Native(profile),
                first,
                Protocol::Acp(_) | Protocol::Cli(CliVersion::CodexExecV1),
            ) => self.native(profile, first, media, observed).await,
            _ => Err(Denied),
        }
    }
    async fn http(
        &mut self,
        b: HttpBinding,
        mut req: HttpRequest,
        media: Media,
        observed: &mut Observation,
    ) -> Result<()> {
        use reqwest::header::RETRY_AFTER;
        let slot = self.lane.current_slot(self.session.dispatch())?;
        if req.body["model"] != slot.model_id {
            return Err(Denied);
        }
        let audit = req.finalize(b.api, b.requested, b.confirmed.as_ref())?;
        let limit = media.encode(b.api, &mut req)?;
        let request = post(&b, req, limit).await?;
        if !b.key.is_empty()
            && let Protocol::Api(stream) = &mut self.session.protocol
        {
            stream.echo_guard = Some(b.key);
        }
        self.check()?;
        observed.effort = Some(audit);
        observed.submitted = true;
        let mut response = request.send().await.map_err(|_| Unavailable)?;
        let status = response.status().as_u16();
        observed.status = Some(status);
        let retry = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok()?.trim().parse().ok());
        self.session.headers(status, retry)?;
        if let Protocol::Api(stream) = &mut self.session.protocol {
            stream.retry_ms = response
                .headers()
                .get("retry-after-ms")
                .and_then(|v| v.to_str().ok()?.trim().parse().ok());
        }
        while let Some(chunk) = response.chunk().await.map_err(|_| Unavailable)? {
            self.feed(&chunk)?;
            if self.session.terminal().is_some() {
                if let Some(draft) = &mut self.lane.draft
                    && let Protocol::Api(stream) = &mut self.session.protocol
                {
                    draft.echo_guard = stream.echo_guard.take();
                }
                return Ok(());
            }
            tokio::task::yield_now().await;
        }
        self.eof()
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

async fn post(b: &HttpBinding, req: HttpRequest, limit: usize) -> Result<reqwest::RequestBuilder> {
    let body = serde_json::to_vec(&req.body).map_err(|_| Denied)?;
    drop(req.body);
    if body.len() > limit {
        return Err(AgentError::TooLarge);
    }
    let mut request = http_client(&b.url).await?.post(b.url.clone());
    for (name, value) in req.headers {
        request = request.header(name, value);
    }
    if !b.key.is_empty() {
        request = authenticate(request, b.api, &b.key, false)?;
    }
    Ok(request.body(body))
}
