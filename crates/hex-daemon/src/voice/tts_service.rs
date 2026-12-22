//! Dedicated non-Tokio blocking TTS worker (`DoubaoTtsSessionPool` thread invariant).
//! Raw 24kHz PCM chunks travel ONLY through `VoiceSynthHub` -> private UDS `SubscribeVoiceSynth`.

use super::speech_auth::{map_agent_diagnostic, map_tts_resource};
use super::{VoiceSynthHub, VoiceSynthSubscription};
use crate::{Error, Result};
use hex_agent::live::{
    TurnCancel,
    speech_http::{
        SpeechAuth, SpeechDiagnosticCode as AgentCode, SpeechError, SpeechSecret, base64_encode,
    },
    tts_http::{
        DEFAULT_SEED_TTS_30_VOICE_ID, DoubaoTtsSessionPool, DoubaoTtsStream, TTS_SAMPLE_RATE_HZ,
        TtsRequestConfig, TtsStream, TtsStreamMode,
    },
};
use hex_core::SecretRedactor;
use hex_protocol::{
    DoubaoTtsResourceId, MAX_VOICE_SYNTH_PCM_BYTES, SafeU64, SpeechDiagnosticCode as Diag,
    SpeechRouteProbeResult, SpeechRouteTestKind, TtsEngineId, TtsStreamState as S,
    VOICE_SYNTH_BITS_PER_SAMPLE, VOICE_SYNTH_CHANNELS, VoiceSynthChunk,
};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::result::Result as StdResult;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc, mpsc::RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type ActiveMap = Mutex<HashMap<String, (u64, TurnCancel)>>;
type StateCb = Arc<dyn Fn(S) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TtsWorkerMetrics {
    pub active_workers: usize,
    pub completed_workers: u64,
}
#[derive(Default)]
pub(crate) struct TtsService {
    next_seq: AtomicU64,
    closed: AtomicBool,
    active: ActiveMap,
    workers: Mutex<Vec<JoinHandle<()>>>,
    active_workers: AtomicUsize,
    completed_workers: AtomicU64,
}
impl Drop for TtsService {
    fn drop(&mut self) {
        self.shutdown();
    }
}
pub(crate) struct CloudTtsJob {
    pub session_id: String,
    pub utterance_seq: SafeU64,
    pub resource_id: DoubaoTtsResourceId,
    pub speaker_id: String,
    pub use_sse_fallback: bool,
    pub speech_rate: i16,
    pub loudness_rate: i16,
    pub emotion_scale_tenths: u8,
    pub context_texts: Vec<String>,
    pub calm_mode: bool,
    pub allow_local_fallback: bool,
    pub sentences: Vec<String>,
    pub fallback_text: String,
    pub auth: SpeechAuth,
}
struct WorkerGuard<'a>(&'a TtsService);
impl Drop for WorkerGuard<'_> {
    fn drop(&mut self) {
        self.0.active_workers.fetch_sub(1, Ordering::AcqRel);
        self.0.completed_workers.fetch_add(1, Ordering::AcqRel);
    }
}
fn extract_done(list: &mut Vec<JoinHandle<()>>) -> Vec<JoinHandle<()>> {
    list.extract_if(.., |h| h.is_finished()).collect()
}
fn clear_active(active: &ActiveMap, sid: &str, seq: u64) {
    if let Ok(mut m) = active.lock()
        && m.get(sid).is_some_and(|(s, _)| *s == seq)
    {
        m.remove(sid);
    }
}
impl TtsService {
    pub(crate) fn next_utterance_seq(&self) -> Result<SafeU64> {
        let n = self.next_seq.fetch_add(1, Ordering::AcqRel);
        SafeU64::new(n.saturating_add(1)).map_err(|_| Error::Invalid)
    }
    pub(crate) fn metrics(&self) -> TtsWorkerMetrics {
        self.reap_finished_workers();
        TtsWorkerMetrics {
            active_workers: self.active_workers.load(Ordering::Acquire),
            completed_workers: self.completed_workers.load(Ordering::Acquire),
        }
    }
    pub(crate) fn reap_finished_workers(&self) {
        let done = self.workers.lock().map(|mut g| extract_done(&mut g));
        for h in done.unwrap_or_default() {
            let _ = h.join();
        }
    }
    pub(crate) fn cancel(&self, sid: &str, seq: u64) -> bool {
        let Ok(mut map) = self.active.lock() else {
            return false;
        };
        let hit = map.get(sid).is_some_and(|(s, _)| seq == 0 || *s <= seq);
        hit && map.remove(sid).inspect(|(_, c)| c.cancel()).is_some()
    }
    pub(crate) fn cancel_session(&self, sid: &str) {
        let _ = self.cancel(sid, 0);
    }
    pub(crate) fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        if let Ok(mut m) = self.active.lock() {
            m.drain().for_each(|(_, (_, c))| c.cancel());
        }
        let p = self.workers.lock().map(|mut g| std::mem::take(&mut *g));
        let mut pending = p.unwrap_or_default();
        let dl = Instant::now() + Duration::from_millis(500);
        loop {
            for h in extract_done(&mut pending) {
                let _ = h.join();
            }
            if pending.is_empty() || Instant::now() >= dl {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
    pub(crate) fn spawn_cloud_synthesis(
        self: &Arc<Self>,
        hub: Arc<VoiceSynthHub>,
        job: CloudTtsJob,
        lb: Option<SocketAddr>,
        on_state: StateCb,
    ) -> Result<()> {
        self.reap_finished_workers();
        let (sid, seq) = (job.session_id.clone(), job.utterance_seq.get());
        let cancel = TurnCancel::default();
        let mut map = self.active.lock().map_err(|_| Error::Stopped)?;
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::Stopped);
        }
        if let Some((_, prev)) = map.insert(sid.clone(), (seq, cancel.clone())) {
            prev.cancel();
        }
        drop(map);
        self.active_workers.fetch_add(1, Ordering::AcqRel);
        let (svc, c_bg) = (Arc::clone(self), cancel.clone());
        let b = thread::Builder::new().name("hex-tts-worker".into());
        let h = match b.spawn(move || {
            let _guard = WorkerGuard(&svc);
            run_blocking_tts_job((&svc, &hub), job, lb, &c_bg, &on_state);
        }) {
            Ok(h) => h,
            Err(err) => {
                self.active_workers.fetch_sub(1, Ordering::AcqRel);
                clear_active(&self.active, &sid, seq);
                return Err(err.into());
            }
        };
        let mut guard = self.workers.lock().ok();
        if self.closed.load(Ordering::Acquire) {
            drop(guard);
            cancel.cancel();
            let _ = h.join();
        } else if let Some(list) = guard.as_mut() {
            list.push(h);
        }
        Ok(())
    }
}
fn make_wire(job: &CloudTtsJob, idx: u32, sr: u32, slice: Option<&[u8]>) -> VoiceSynthChunk {
    VoiceSynthChunk {
        session_id: job.session_id.clone(),
        utterance_seq: job.utterance_seq,
        chunk_index: idx,
        is_final: slice.is_none(),
        sample_rate_hz: sr,
        channels: VOICE_SYNTH_CHANNELS,
        bits_per_sample: VOICE_SYNTH_BITS_PER_SAMPLE,
        pcm_byte_len: slice.map_or(0, |s| s.len() as u32),
        pcm_base64: slice.map_or_else(String::new, base64_encode),
        diagnostic_code: slice.is_none().then_some(Diag::Ok),
    }
}
fn publish_if_active(
    (svc, hub): (&TtsService, &VoiceSynthHub),
    job: &CloudTtsJob,
    cancel: &TurnCancel,
    wire: VoiceSynthChunk,
) -> bool {
    // Hold `svc.active` across non-blocking `hub.publish` to serialize with `cancel`.
    let Ok(map) = svc.active.lock() else {
        return false;
    };
    let (sid, seq) = (&job.session_id, job.utterance_seq.get());
    let same = map.get(sid).is_some_and(|(s, _)| *s == seq);
    let live = !cancel.is_cancelled() && !svc.closed.load(Ordering::Acquire) && same;
    if live {
        let _ = hub.publish(wire);
    }
    drop(map);
    live
}
fn run_blocking_tts_job(
    rt: (&TtsService, &VoiceSynthHub),
    job: CloudTtsJob,
    lb: Option<SocketAddr>,
    cancel: &TurnCancel,
    on_state: &StateCb,
) {
    let seq = job.utterance_seq;
    on_state(S::Started {
        utterance_seq: seq,
        engine: TtsEngineId::DoubaoTts3,
    });
    let stopped = || cancel.is_cancelled() || rt.0.closed.load(Ordering::Acquire);
    on_state(match run_job_sentences(rt, &job, lb, cancel) {
        Ok(true) => S::Completed { utterance_seq: seq },
        Ok(false) => S::Interrupted { utterance_seq: seq },
        Err(_) if stopped() => S::Interrupted { utterance_seq: seq },
        Err(e) if job.allow_local_fallback => S::FallbackLocal {
            utterance_seq: seq,
            reason: format!("{:?}: {}", map_agent_diagnostic(e.code), e.message),
            fallback_text: (!job.fallback_text.is_empty()).then(|| job.fallback_text.clone()),
        },
        Err(e) => S::Error {
            utterance_seq: seq,
            code: map_agent_diagnostic(e.code),
            message: e.message,
        },
    });
    clear_active(&rt.0.active, &job.session_id, seq.get());
}
fn run_job_sentences(
    rt: (&TtsService, &VoiceSynthHub),
    job: &CloudTtsJob,
    lb: Option<SocketAddr>,
    cancel: &TurnCancel,
) -> StdResult<bool, SpeechError> {
    let stopped = || cancel.is_cancelled() || rt.0.closed.load(Ordering::Acquire);
    let mut pool = DoubaoTtsSessionPool::new()?;
    let (redactor, mut idx) = (SecretRedactor::new(), 0u32);
    for sentence in &job.sentences {
        if stopped() {
            return Ok(false);
        }
        let res = map_tts_resource(job.resource_id);
        let mut cfg = TtsRequestConfig::new(res, job.speaker_id.clone(), sentence.clone());
        cfg.mode = [TtsStreamMode::Chunked, TtsStreamMode::Sse][usize::from(job.use_sse_fallback)];
        (cfg.speech_rate, cfg.loudness_rate) = (job.speech_rate, job.loudness_rate);
        (cfg.emotion_scale_tenths, cfg.calm_mode) = (job.emotion_scale_tenths, job.calm_mode);
        cfg.context_texts = job.context_texts.clone();
        if let Some(a) = lb {
            cfg = cfg.with_loopback_endpoint(a)?;
        }
        let mut stream = pool.open_pooled(cfg, job.auth.clone(), redactor.clone(), cancel)?;
        loop {
            if stopped() {
                stream.cancel();
                return Ok(false);
            }
            let Some(pcm) = stream.next_chunk(cancel)? else {
                break;
            };
            let sr = pcm.sample_rate.clamp(8_000, 48_000);
            for slice in pcm.pcm_le16.chunks(MAX_VOICE_SYNTH_PCM_BYTES) {
                if !slice.is_empty() && slice.len().is_multiple_of(2) {
                    let w = make_wire(job, idx, sr, Some(slice));
                    if !publish_if_active(rt, job, cancel, w) {
                        stream.cancel();
                        return Ok(false);
                    }
                    idx = idx.saturating_add(1);
                }
            }
            if pcm.is_final {
                break;
            }
        }
    }
    let end = make_wire(job, idx, TTS_SAMPLE_RATE_HZ, None);
    Ok(publish_if_active(rt, job, cancel, end))
}
/// Probes paired `(tts_resource_id, speaker_id)` on a dedicated non-Tokio `std::thread`.
pub(crate) fn probe_tts_route(
    auth: SpeechAuth,
    res: DoubaoTtsResourceId,
    spk: String,
    sse: bool,
) -> Result<SpeechRouteProbeResult> {
    Ok(probe_tts_opts(auth, (res, spk, sse, None), Duration::from_secs(14))?.0)
}
fn probe_tts_opts(
    auth: SpeechAuth,
    (res_id, spk, use_sse, lb): (DoubaoTtsResourceId, String, bool, Option<SocketAddr>),
    timeout: Duration,
) -> Result<(SpeechRouteProbeResult, JoinHandle<()>)> {
    let (started, cancel) = (Instant::now(), TurnCancel::default());
    let ((tx, rx), c_bg) = (mpsc::sync_channel(1), cancel.clone());
    let b = thread::Builder::new().name("hex-tts-probe".into());
    let h = b.spawn(move || {
        let res = (|| -> StdResult<(), SpeechError> {
            let mut c = TtsRequestConfig::new(map_tts_resource(res_id), spk, "Hello");
            c.mode = [TtsStreamMode::Chunked, TtsStreamMode::Sse][usize::from(use_sse)];
            if let Some(a) = lb {
                c = c.with_loopback_endpoint(a)?;
            }
            let mut s = DoubaoTtsStream::open(c, auth, SecretRedactor::new(), &c_bg)?;
            let r = s.next_chunk(&c_bg);
            s.cancel();
            let e = || SpeechError::new(AgentCode::InvalidResponse, None, "probe empty audio");
            let _ = r?.filter(|ch| !ch.pcm_le16.is_empty()).ok_or_else(e)?;
            Ok(())
        })();
        let _ = tx.send(res);
    })?;
    let recv = rx.recv_timeout(timeout);
    let latency_ms = SafeU64::new(started.elapsed().as_millis() as u64).unwrap_or(SafeU64::ZERO);
    let (ok, diagnostic_code, msg) = match recv {
        Ok(Ok(())) => (true, Diag::Ok, "TTS route verified".into()),
        Ok(Err(e)) => (false, map_agent_diagnostic(e.code), e.message),
        Err(e) => {
            cancel.cancel();
            let i = usize::from(matches!(e, RecvTimeoutError::Timeout));
            let c = [Diag::UpstreamError, Diag::NetworkTimeout][i];
            let m = ["TTS probe aborted", "TTS probe timed out"][i];
            (false, c, m.into())
        }
    };
    let out = SpeechRouteProbeResult {
        kind: SpeechRouteTestKind::Tts,
        ok,
        diagnostic_code,
        latency_ms,
        summary: Some(msg),
    };
    Ok((out, h))
}
fn loopback_auth(addr: SocketAddr, key: &str) -> Result<SpeechAuth> {
    if !addr.ip().is_loopback() || addr.port() == 0 {
        return Err(Error::Denied);
    }
    let s = SpeechSecret::new(key.into()).map_err(|_| Error::Invalid)?;
    Ok(SpeechAuth::ApiKey(s))
}
#[doc(hidden)]
pub struct LoopbackTtsHarness {
    hub: Arc<VoiceSynthHub>,
    tts: Arc<TtsService>,
    sub: VoiceSynthSubscription,
}
impl LoopbackTtsHarness {
    pub fn new() -> Result<Self> {
        let hub = Arc::new(VoiceSynthHub::default());
        let (tts, sub) = (Arc::new(TtsService::default()), hub.subscribe()?);
        Ok(Self { hub, tts, sub })
    }
    pub fn recv_chunk(&self, d: Duration) -> StdResult<VoiceSynthChunk, RecvTimeoutError> {
        self.sub.recv_timeout(d)
    }
    pub fn spawn_loopback_job(
        &self,
        addr: SocketAddr,
        session_id: String,
        sentences: Vec<String>,
        on_state: StateCb,
    ) -> Result<SafeU64> {
        let auth = loopback_auth(addr, "loopback-test-key")?;
        let seq = self.tts.next_utterance_seq()?;
        let job = CloudTtsJob {
            session_id,
            utterance_seq: seq,
            resource_id: DoubaoTtsResourceId::SeedTts30,
            speaker_id: DEFAULT_SEED_TTS_30_VOICE_ID.into(),
            use_sse_fallback: false,
            speech_rate: 0,
            loudness_rate: 0,
            emotion_scale_tenths: 10,
            context_texts: Vec::new(),
            calm_mode: true,
            allow_local_fallback: false,
            sentences,
            fallback_text: String::new(),
            auth,
        };
        self.tts
            .spawn_cloud_synthesis(Arc::clone(&self.hub), job, Some(addr), on_state)?;
        Ok(seq)
    }
    pub fn cancel(&self, sid: &str, seq: u64) -> bool {
        self.tts.cancel(sid, seq)
    }
    pub fn metrics(&self) -> TtsWorkerMetrics {
        self.tts.metrics()
    }
    pub fn probe_loopback(
        addr: SocketAddr,
        res: DoubaoTtsResourceId,
        spk: String,
        t: Duration,
    ) -> Result<(SpeechRouteProbeResult, JoinHandle<()>)> {
        let a = loopback_auth(addr, "loopback-probe-key")?;
        probe_tts_opts(a, (res, spk, false, Some(addr)), t)
    }
    pub fn shutdown(&self) {
        self.tts.shutdown();
        self.hub.shutdown();
    }
}
