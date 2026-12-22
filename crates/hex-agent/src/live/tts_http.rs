//! Bounded HTTP Chunked / SSE streaming TTS transport (Doubao Seed-TTS 2.0 / 3.0).
//! Reuses `live/network.rs` TLS/proxy/SSRF guards with HTTP/1.1 Keep-Alive session pooling.

use super::speech_http::{
    SpeechAuth, SpeechDiagnosticCode as Code, SpeechError, SpeechResult, ensure, err,
    loopback_url_for_test, next_request_uuid_v7, up_err,
};
pub use super::tts_v3_codec::DEFAULT_SEED_TTS_30_VOICE_ID;
use super::tts_v3_codec::{apply_v3_headers, classify_v3_error, feed_v3_line, prepare_tts_req};
use super::{TurnCancel, network};
use hex_core::SecretRedactor;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderName, HeaderValue};
use reqwest::{Client, RequestBuilder, Response};
use serde_json::Value;
use std::{collections::VecDeque, net::SocketAddr, str::from_utf8, sync::Arc, time::Duration};
use tokio::runtime::{Builder, Handle, Runtime};

pub const TTS_SAMPLE_RATE_HZ: u32 = 24_000;
pub const MAX_TTS_CHUNK_BYTES: usize = 24 * 1024;
pub const MAX_TTS_PCM_BYTES: usize = 24_000 * 2 * 60;
pub const MAX_TTS_LINE_BYTES: usize = 512 * 1024;
pub const MAX_TTS_TEXT_BYTES: usize = 2048;
pub const MAX_TTS_CONTEXT_TEXTS: usize = 2;
pub const MAX_TTS_CONTEXT_ITEM_BYTES: usize = 160;
pub const TTS_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DoubaoTtsResourceId {
    #[default]
    SeedTts30,
    SeedTts20,
    SeedTts10,
    SeedIcl20,
}
impl DoubaoTtsResourceId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SeedTts30 => "seed-tts-3.0",
            Self::SeedTts20 => "seed-tts-2.0",
            Self::SeedTts10 => "seed-tts-1.0",
            Self::SeedIcl20 => "seed-icl-2.0",
        }
    }
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "seed-tts-3.0" => Some(Self::SeedTts30),
            "seed-tts-2.0" => Some(Self::SeedTts20),
            "seed-tts-1.0" => Some(Self::SeedTts10),
            "seed-icl-2.0" => Some(Self::SeedIcl20),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TtsStreamMode {
    #[default]
    Chunked,
    Sse,
}
impl TtsStreamMode {
    pub const fn endpoint_url(self) -> &'static str {
        match self {
            Self::Chunked => "https://openspeech.bytedance.com/api/v3/tts/unidirectional",
            Self::Sse => "https://openspeech.bytedance.com/api/v3/tts/unidirectional/sse",
        }
    }
}
#[derive(Clone, Debug, Default)]
pub struct TtsRequestConfig {
    pub resource_id: DoubaoTtsResourceId,
    pub speaker_id: String,
    pub text: String,
    pub mode: TtsStreamMode,
    pub speech_rate: i16,
    pub loudness_rate: i16,
    pub emotion_scale_tenths: u8,
    pub context_texts: Vec<String>,
    pub calm_mode: bool,
    loopback_origin: Option<String>,
}
impl TtsRequestConfig {
    pub fn new(res: DoubaoTtsResourceId, spk: impl Into<String>, text: impl Into<String>) -> Self {
        let mut c = Self::default();
        (c.resource_id, c.speaker_id, c.text, c.emotion_scale_tenths) =
            (res, spk.into(), text.into(), 10);
        c
    }
    pub fn with_loopback_endpoint(mut self, addr: SocketAddr) -> SpeechResult<Self> {
        self.loopback_origin = Some(loopback_url_for_test(addr, "")?);
        Ok(self)
    }
    pub(super) fn loopback_origin_str(&self) -> Option<&str> {
        self.loopback_origin.as_deref()
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TtsPcmChunk {
    pub pcm_le16: Vec<u8>,
    pub sample_rate: u32,
    pub seq: u64,
    pub is_final: bool,
}
pub trait TtsStream: Send {
    fn next_chunk(&mut self, cancel: &TurnCancel) -> SpeechResult<Option<TtsPcmChunk>>;
    fn cancel(&mut self);
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum TtsWire {
    #[default]
    V2Chunked,
    V2Sse,
    V3Jsonl,
}
#[derive(Default)]
struct TtsState {
    resp: Option<Response>,
    wire: TtsWire,
    line: Vec<u8>,
    pcm: VecDeque<u8>,
    total: usize,
    seq: u64,
    eof: bool,
}
fn drop_rt(rt: Option<Arc<Runtime>>) {
    if let Some(rt) = rt.and_then(|r| Arc::try_unwrap(r).ok()) {
        rt.shutdown_timeout(Duration::from_millis(50));
    }
}
/// Exclusive non-Tokio pool reusing one `current_thread` Runtime and HTTP/1.1 Keep-Alive Client.
pub struct DoubaoTtsSessionPool {
    client: Option<(String, Client)>,
    rt: Option<Arc<Runtime>>,
}
impl DoubaoTtsSessionPool {
    pub fn new() -> SpeechResult<Self> {
        ensure!(Handle::try_current().is_err() => Code::UpstreamUnavailable; "blocking in Tokio");
        let mut b = Builder::new_current_thread();
        let rt = Some(Arc::new(b.enable_all().build().map_err(up_err)?));
        Ok(Self { client: None, rt })
    }
    pub fn open_pooled(
        &mut self,
        cfg: TtsRequestConfig,
        auth: SpeechAuth,
        red: SecretRedactor,
        cancel: &TurnCancel,
    ) -> SpeechResult<DoubaoTtsStream> {
        ensure!(!cancel.is_cancelled() => Code::Cancelled; "TTS cancelled");
        ensure!(Handle::try_current().is_err() => Code::UpstreamUnavailable; "blocking in Tokio");
        let (url, body, wire) = prepare_tts_req(&cfg, &auth, &red)?;
        let is_v3 = wire == TtsWire::V3Jsonl;
        let org = url.origin().ascii_serialization();
        let rt = self.rt.as_ref().ok_or_else(|| up_err(()))?;
        let c0 = self.client.as_ref();
        let c0 = c0.and_then(|(o, c)| (*o == org).then(|| c.clone()));
        let (cli, st_val) = rt.block_on(async {
            tokio::select! {
                biased;
                () = cancel.cancelled() => Err(err(Code::Cancelled, "TTS cancelled")),
                r = tokio::time::timeout(TTS_REQUEST_TIMEOUT, async {
                    const IDLE: Duration = Duration::from_secs(60);
                    let cli = if let Some(c) = c0 { c } else {
                        let b = network::configured(&url).await.map_err(up_err)?;
                        b.pool_max_idle_per_host(2).pool_idle_timeout(IDLE).build().map_err(up_err)?
                    };
                    let id = next_request_uuid_v7();
                    let req = if is_v3 {
                        apply_v3_headers(cli.post(url), &auth, &id)?
                    } else {
                        let hdr = ("x-api-app-id", cfg.resource_id.as_str(), id.as_str(), None);
                        let post = cli.post(url).header(CONTENT_TYPE, "application/json");
                        let req = apply_volc_headers(post, &auth, hdr)?;
                        if wire == TtsWire::V2Sse { req.header(ACCEPT, "text/event-stream") } else { req }
                    };
                    let mut r = req.body(body).send().await.map_err(up_err)?;
                    let (st, code) = (r.status().as_u16(), api_status(&r));
                    if !(200..300).contains(&st) {
                        let eb = read_cap(&mut r, 16_384, None).await.unwrap_or_default();
                        let txt = String::from_utf8_lossy(&eb);
                        return Err(if is_v3 {
                            classify_v3_error(Some(st), code.as_deref(), &txt)
                        } else {
                            classify_volc_error(Some(st), code.as_deref(), &txt)
                        });
                    }
                    Ok((cli, TtsState { resp: Some(r), wire, ..Default::default() }))
                }) => r.map_err(up_err)?,
            }
        })?;
        self.client = Some((org, cli));
        let (state, rt, off) = (Some(st_val), Some(Arc::clone(rt)), false);
        Ok(DoubaoTtsStream { state, rt, off })
    }
}
impl Drop for DoubaoTtsSessionPool {
    fn drop(&mut self) {
        self.client = None;
        drop_rt(self.rt.take());
    }
}
pub struct DoubaoTtsStream {
    state: Option<TtsState>,
    rt: Option<Arc<Runtime>>,
    off: bool,
}
impl DoubaoTtsStream {
    pub fn open(
        cfg: TtsRequestConfig,
        auth: SpeechAuth,
        red: SecretRedactor,
        cancel: &TurnCancel,
    ) -> SpeechResult<Self> {
        DoubaoTtsSessionPool::new()?.open_pooled(cfg, auth, red, cancel)
    }
}
impl TtsStream for DoubaoTtsStream {
    fn next_chunk(&mut self, cancel: &TurnCancel) -> SpeechResult<Option<TtsPcmChunk>> {
        if self.off || cancel.is_cancelled() {
            self.cancel();
            return Err(err(Code::Cancelled, "TTS stream cancelled"));
        }
        let (Some(rt), Some(st)) = (&self.rt, &mut self.state) else {
            return Ok(None);
        };
        let res = rt.block_on(next_pcm(st, cancel));
        if matches!(res, Ok(None) | Err(_)) {
            self.state = None;
            drop_rt(self.rt.take());
        }
        res
    }
    fn cancel(&mut self) {
        self.off = true;
        self.state = None;
        drop_rt(self.rt.take());
    }
}
impl Drop for DoubaoTtsStream {
    fn drop(&mut self) {
        self.cancel();
    }
}
async fn next_pcm(s: &mut TtsState, cancel: &TurnCancel) -> SpeechResult<Option<TtsPcmChunk>> {
    loop {
        ensure!(!s.eof || s.pcm.len().is_multiple_of(2) => Code::InvalidResponse; "odd PCM");
        let n = s.pcm.len().min(MAX_TTS_CHUNK_BYTES) & !1;
        if n > 0 {
            let (pcm_le16, seq) = (s.pcm.drain(..n).collect(), s.seq);
            s.seq = s.seq.saturating_add(1);
            return Ok(Some(TtsPcmChunk {
                pcm_le16,
                sample_rate: TTS_SAMPLE_RATE_HZ,
                seq,
                is_final: s.eof && s.pcm.is_empty(),
            }));
        }
        let Some(resp) = s.resp.as_mut().filter(|_| !s.eof) else {
            return Ok(None);
        };
        let chunk = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(err(Code::Cancelled, "TTS stream cancelled")),
            r = tokio::time::timeout(TTS_REQUEST_TIMEOUT, resp.chunk()) => {
                r.map_err(up_err)?.map_err(up_err)?
            }
        };
        let Some(bytes) = chunk else {
            let _ = feed_tts_line(s)?;
            (s.eof, s.resp) = (true, None);
            continue;
        };
        for &b in &bytes {
            if b != b'\n' {
                ensure!(s.line.len() < MAX_TTS_LINE_BYTES => Code::PayloadTooLarge; "line > 512K");
                s.line.push(b);
            } else if feed_tts_line(s)? {
                break;
            }
        }
        if let Some(mut r) = s.eof.then(|| s.resp.take()).flatten() {
            let d = async {
                let mut n = 4096usize;
                while n > 0 {
                    match r.chunk().await {
                        Ok(Some(b)) => n = n.saturating_sub(b.len()),
                        _ => break,
                    }
                }
            };
            let t = tokio::time::timeout(Duration::from_millis(100), d);
            tokio::select! { biased; () = cancel.cancelled() => {}, _ = t => {} }
        }
    }
}
fn feed_tts_line(s: &mut TtsState) -> SpeechResult<bool> {
    let raw = std::mem::take(&mut s.line);
    let t = from_utf8(&raw).map_err(|_| err(Code::InvalidResponse, "UTF-8"))?;
    if s.wire == TtsWire::V3Jsonl {
        return feed_v3_line(t.trim(), (&mut s.pcm, &mut s.total, &mut s.eof));
    }
    let sse = s.wire == TtsWire::V2Sse;
    let t = match (sse, t.trim().strip_prefix("data:")) {
        (false, _) => t.trim(),
        (true, Some(r)) => r.trim(),
        (true, None) => return Ok(false),
    };
    if t.is_empty() || (sse && t == "[DONE]") {
        s.eof |= sse && t == "[DONE]";
        return Ok(s.eof);
    }
    let v: Value = serde_json::from_str(t).map_err(|_| err(Code::InvalidResponse, "TTS JSON"))?;
    let code = v["code"].as_i64().unwrap_or(0);
    if code == 20_000_000 {
        s.eof = true;
    } else if code != 0 {
        let m = v["message"].as_str().unwrap_or("");
        return Err(classify_volc_error(None, Some(&code.to_string()), m));
    } else if let Some(b64) = v["data"].as_str().filter(|d| !d.is_empty()) {
        let pcm = base64_decode(b64, MAX_TTS_PCM_BYTES.saturating_sub(s.total))?;
        s.total = s.total.saturating_add(pcm.len());
        s.pcm.extend(pcm);
    }
    Ok(s.eof)
}
pub(super) fn api_status(r: &Response) -> Option<String> {
    let h = r.headers().get("x-api-status-code")?;
    h.to_str().ok().map(str::to_owned)
}
pub(super) async fn read_cap(r: &mut Response, n: usize, st: Option<u16>) -> SpeechResult<Vec<u8>> {
    let big = |s| SpeechError::new(Code::PayloadTooLarge, Some(s), "response too large");
    if let Some(s) = st.filter(|_| r.content_length().is_some_and(|l| l > n as u64)) {
        return Err(big(s));
    }
    let mut buf = Vec::new();
    while let Some(c) = r.chunk().await.map_err(up_err)? {
        let take = c.len().min(n.saturating_sub(buf.len()));
        buf.extend_from_slice(&c[..take]);
        if take < c.len() {
            return st.map_or(Ok(buf), |s| Err(big(s)));
        }
    }
    Ok(buf)
}
pub(super) fn apply_volc_headers(
    req: RequestBuilder,
    auth: &SpeechAuth,
    (app_hdr, res_id, req_id, seq): (&'static str, &str, &str, Option<i32>),
) -> SpeechResult<RequestBuilder> {
    let sec = |s| {
        let mut v = HeaderValue::from_str(s).map_err(|_| err(Code::Unauthorized, "bad hdr"))?;
        v.set_sensitive(true);
        Ok(v)
    };
    let [k0, k1] = auth.parts();
    let mut req = match auth {
        SpeechAuth::ApiKey(_) => req.header("x-api-key", sec(k0)?),
        SpeechAuth::AppAccessKey { .. } => req
            .header(HeaderName::from_static(app_hdr), sec(k0)?)
            .header("x-api-access-key", sec(k1)?),
        SpeechAuth::Bearer(_) => return Err(err(Code::Unauthorized, "needs X-Api-Key")),
    }
    .header("x-api-resource-id", res_id)
    .header("x-api-request-id", req_id);
    if let Some(s) = seq {
        req = req.header("x-api-sequence", s.to_string());
    }
    Ok(req)
}
pub(super) fn classify_volc_error(st: Option<u16>, code: Option<&str>, body: &str) -> SpeechError {
    const MM: &str = "resource not granted or speaker mismatch; check seed-tts-2.0, seed-icl-2.0, or volc.seedasr.sauc.duration";
    let lo = body.to_ascii_lowercase();
    let any = |ks: &[&str]| ks.iter().any(|k| lo.contains(k));
    let m1 = code == Some("45000030") || any(&["45000030", "requested resource not granted"]);
    let m2 = lo.contains("resource id is mismatched")
        || (lo.contains("resource") && any(&["mismatch", "not match"]))
        || (lo.contains("speaker") && lo.contains("mismatch"));
    let dur = lo.contains("duration") && lo.contains("exceed");
    let long = st == Some(413) || any(&["too long", "audio_too_long"]) || dur;
    let a1 = matches!(st, Some(401 | 403)) || matches!(code, Some("45000010" | "45000011"));
    let auth = a1 || any(&["unauthorized", "invalid api key", "access denied", "auth"]);
    let r1 = st == Some(429) || code == Some("55000031");
    let rate = r1 || any(&["rate limit", "too many", "quota"]);
    let down = st.is_some_and(|s| s >= 500) || code.is_some_and(|s| s.starts_with("55"));
    let (c, m) = match (m1 || m2, long, auth, rate, down) {
        (true, ..) => (Code::ResourceSpeakerMismatch, MM),
        (_, true, ..) => (Code::AudioTooLong, "audio exceeds upstream limit"),
        (_, _, true, ..) => (Code::Unauthorized, "speech upstream rejected credentials"),
        (_, _, _, true, _) => (Code::RateLimited, "speech upstream rate limit exceeded"),
        (_, _, _, _, true) => (Code::UpstreamUnavailable, "speech upstream unavailable"),
        _ => (Code::InvalidResponse, "speech upstream rejected request"),
    };
    SpeechError::new(c, st, m)
}
pub(super) fn base64_decode(input: &str, max: usize) -> SpeechResult<Vec<u8>> {
    const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let s = input.trim();
    ensure!(s.len().is_multiple_of(4) => Code::InvalidResponse; "bad base64 length");
    let pad = usize::from(s.ends_with('=')) + usize::from(s.ends_with("=="));
    let want = (s.len() / 4) * 3 - pad;
    ensure!(want <= max => Code::AudioTooLong; "TTS audio exceeds 60s limit");
    let (mut out, mut bits, mut n) = (Vec::with_capacity(want), 0u32, 0u8);
    for b in s.bytes().take(s.len() - pad) {
        let p = B64.iter().position(|&x| x == b);
        let v = p.ok_or_else(|| err(Code::InvalidResponse, "b64"))?;
        (bits, n) = ((bits << 6) | (v as u32), n + 6);
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    ensure!((bits & ((1u32 << n) - 1)) == 0 && out.len() == want => Code::InvalidResponse; "pad");
    Ok(out)
}
