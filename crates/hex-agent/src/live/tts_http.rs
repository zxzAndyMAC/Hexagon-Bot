//! Bounded HTTP Chunked / SSE streaming TTS transport (Doubao Seed-TTS 3.0 / 2.0).
//! Reuses `live/network.rs` TLS/proxy/SSRF guards with zero new crate dependencies.

use super::speech_http::{
    SpeechAuth, SpeechDiagnosticCode as Code, SpeechError, SpeechResult, ensure, err,
    next_request_uuid_v7, up_err,
};
use super::{TurnCancel, network};
use hex_core::SecretRedactor;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderName, HeaderValue};
use reqwest::{RequestBuilder, Response, Url};
use serde_json::{Value, json};
use std::{collections::VecDeque, str::from_utf8, time::Duration};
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
    const ALL: [(Self, &'static str); 4] = [
        (Self::SeedTts30, "seed-tts-3.0"),
        (Self::SeedTts20, "seed-tts-2.0"),
        (Self::SeedTts10, "seed-tts-1.0"),
        (Self::SeedIcl20, "seed-icl-2.0"),
    ];
    pub const fn as_str(self) -> &'static str {
        Self::ALL[self as usize].1
    }
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|x| x.1 == raw.trim())
            .map(|x| x.0)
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
    #[cfg(test)]
    loopback_url: Option<String>,
}
impl TtsRequestConfig {
    pub fn new(res: DoubaoTtsResourceId, spk: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            resource_id: res,
            speaker_id: spk.into(),
            text: text.into(),
            emotion_scale_tenths: 10,
            ..Self::default()
        }
    }
    #[cfg(test)]
    pub fn with_loopback_for_test(mut self, addr: std::net::SocketAddr) -> SpeechResult<Self> {
        let p = self
            .mode
            .endpoint_url()
            .split_once(".com")
            .map_or("", |x| x.1);
        self.loopback_url = Some(super::speech_http::loopback_url_for_test(addr, p)?);
        Ok(self)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TtsPcmChunk {
    pub pcm_le16: Vec<u8>,
    pub sample_rate: u32,
    pub seq: u64,
    pub is_final: bool,
}
/// Phase 2 WS-ready TTS stream seam (HTTP Chunked/SSE now, WS Bidirection in W35B).
pub trait TtsStream: Send {
    fn next_chunk(&mut self, cancel: &TurnCancel) -> SpeechResult<Option<TtsPcmChunk>>;
    fn cancel(&mut self);
}
fn build_body(c: &TtsRequestConfig, a: &SpeechAuth, r: &SecretRedactor) -> SpeechResult<Vec<u8>> {
    let clean = |s: &str| r.inspect(s).is_ok() && !a.contains_secret_in(s);
    ensure!(!c.text.trim().is_empty() => Code::InvalidResponse; "TTS text is empty");
    ensure!(c.text.len() <= MAX_TTS_TEXT_BYTES => Code::PayloadTooLarge; "TTS text > 2048B");
    ensure!(clean(&c.text) => Code::SecretRejected; "TTS text rejected by redactor");
    let s = &c.speaker_id;
    let ok = !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic());
    ensure!(ok && !a.contains_secret_in(s) => Code::InvalidResponse; "invalid speaker_id");
    let rates = (-50..=100).contains(&c.speech_rate) && (-50..=100).contains(&c.loudness_rate);
    ensure!(rates => Code::InvalidResponse; "speech_rate/loudness_rate must be -50..=100");
    let t = usize::from(c.emotion_scale_tenths.clamp(10, 15) - 10);
    let scale = [1.0_f64, 1.1, 1.2, 1.3, 1.4, 1.5][if c.calm_mode { 0 } else { t }];
    let mut ctx: Vec<&str> = Vec::new();
    if !c.calm_mode {
        ensure!(c.context_texts.len() <= MAX_TTS_CONTEXT_TEXTS => Code::PayloadTooLarge; "ctx > 2");
        for item in &c.context_texts {
            ensure!(item.len() <= MAX_TTS_CONTEXT_ITEM_BYTES => Code::PayloadTooLarge; "ctx > 160B");
            ensure!(clean(item) => Code::SecretRejected; "TTS context_texts rejected by redactor");
            ctx.push(item.as_str());
        }
    }
    let enc = |_| err(Code::InvalidResponse, "TTS JSON encode failed");
    let additions = serde_json::to_string(&json!({"context_texts": ctx})).map_err(enc)?;
    serde_json::to_vec(&json!({
        "user": {"uid": "hexagon-local"},
        "req_params": {"text": c.text, "speaker": c.speaker_id, "additions": additions,
            "audio_params": {"format": "pcm", "sample_rate": TTS_SAMPLE_RATE_HZ,
                "speech_rate": c.speech_rate, "loudness_rate": c.loudness_rate,
                "emotion_scale": scale, "enable_subtitle": false}},
    }))
    .map_err(enc)
}
#[derive(Default)]
struct TtsState {
    resp: Option<Response>,
    sse: bool,
    line: Vec<u8>,
    pcm: VecDeque<u8>,
    total: usize,
    seq: u64,
    eof: bool,
}
pub struct DoubaoTtsStream {
    rt: Option<Runtime>,
    state: Option<TtsState>,
    cancelled: bool,
}
impl DoubaoTtsStream {
    pub fn open(
        cfg: TtsRequestConfig,
        auth: SpeechAuth,
        red: SecretRedactor,
        cancel: &TurnCancel,
    ) -> SpeechResult<Self> {
        ensure!(!cancel.is_cancelled() => Code::Cancelled; "TTS cancelled");
        ensure!(Handle::try_current().is_err() => Code::UpstreamUnavailable; "blocking TTS in Tokio");
        let raw = cfg.mode.endpoint_url();
        #[cfg(test)]
        let raw = cfg.loopback_url.as_deref().unwrap_or(raw);
        let url = Url::parse(raw).map_err(|_| err(Code::InvalidResponse, "bad URL"))?;
        let body = build_body(&cfg, &auth, &red)?;
        let mut b = Builder::new_current_thread();
        let rt = b.enable_all().build().map_err(up_err)?;
        let state = Some(rt.block_on(async {
            tokio::select! {
                biased;
                () = cancel.cancelled() => Err(err(Code::Cancelled, "TTS cancelled")),
                () = tokio::time::sleep(TTS_REQUEST_TIMEOUT) => Err(err(Code::UpstreamUnavailable, "TTS timed out")),
                res = async {
                    let cli = network::http_client(&url).await.map_err(up_err)?;
                    let id = next_request_uuid_v7();
                    let hdr = ("x-api-app-id", cfg.resource_id.as_str(), id.as_str(), None);
                    let (mut req, sse) = (apply_volc_headers(cli.post(url), &auth, hdr)?, cfg.mode == TtsStreamMode::Sse);
                    if sse { req = req.header(ACCEPT, "text/event-stream"); }
                    let mut r = req.body(body).send().await.map_err(up_err)?;
                    let (st, code) = (r.status().as_u16(), api_status(&r));
                    if !(200..300).contains(&st) {
                        let eb = read_bounded(&mut r, 16384, None).await.unwrap_or_default();
                        return Err(classify_volc_error(Some(st), code.as_deref(), &String::from_utf8_lossy(&eb)));
                    }
                    Ok(TtsState { resp: Some(r), sse, ..Default::default() })
                } => res,
            }
        })?);
        Ok(Self {
            rt: Some(rt),
            state,
            cancelled: false,
        })
    }
    fn close(&mut self) {
        self.state = None;
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(Duration::from_millis(50));
        }
    }
}
impl TtsStream for DoubaoTtsStream {
    fn next_chunk(&mut self, cancel: &TurnCancel) -> SpeechResult<Option<TtsPcmChunk>> {
        if self.cancelled || cancel.is_cancelled() {
            self.cancel();
            return Err(err(Code::Cancelled, "TTS stream cancelled"));
        }
        let (Some(rt), Some(state)) = (&self.rt, &mut self.state) else {
            return Ok(None);
        };
        let res = rt.block_on(next_pcm(state, cancel));
        if matches!(res, Ok(None) | Err(_)) {
            self.close();
        }
        res
    }
    fn cancel(&mut self) {
        self.cancelled = true;
        self.close();
    }
}
impl Drop for DoubaoTtsStream {
    fn drop(&mut self) {
        self.cancel();
    }
}
async fn next_pcm(s: &mut TtsState, cancel: &TurnCancel) -> SpeechResult<Option<TtsPcmChunk>> {
    loop {
        ensure!(!s.eof || s.pcm.len().is_multiple_of(2) => Code::InvalidResponse; "odd PCM at EOF");
        let n = s.pcm.len().min(MAX_TTS_CHUNK_BYTES) & !1;
        if n > 0 {
            let pcm_le16 = s.pcm.drain(..n).collect();
            let (seq, is_final) = (s.seq, s.eof && s.pcm.is_empty());
            s.seq = s.seq.saturating_add(1);
            return Ok(Some(TtsPcmChunk {
                pcm_le16,
                sample_rate: TTS_SAMPLE_RATE_HZ,
                seq,
                is_final,
            }));
        }
        let Some(resp) = s.resp.as_mut().filter(|_| !s.eof) else {
            return Ok(None);
        };
        let chunk = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(err(Code::Cancelled, "TTS stream cancelled")),
            () = tokio::time::sleep(TTS_REQUEST_TIMEOUT) => return Err(err(Code::UpstreamUnavailable, "TTS timed out")),
            c = resp.chunk() => c.map_err(|_| err(Code::UpstreamUnavailable, "TTS read"))?,
        };
        let Some(bytes) = chunk else {
            feed_tts_line(s)?;
            (s.eof, s.resp) = (true, None);
            continue;
        };
        for &b in &bytes {
            if b == b'\n' {
                feed_tts_line(s)?;
            } else {
                ensure!(s.line.len() < MAX_TTS_LINE_BYTES => Code::PayloadTooLarge; "TTS line > 512K");
                s.line.push(b);
            }
            if s.eof {
                break;
            }
        }
    }
}
fn feed_tts_line(s: &mut TtsState) -> SpeechResult<()> {
    let raw = std::mem::take(&mut s.line);
    let mut t = from_utf8(&raw)
        .map_err(|_| err(Code::InvalidResponse, "UTF-8"))?
        .trim();
    if s.sse {
        let Some(r) = t.strip_prefix("data:") else {
            return Ok(());
        };
        t = r.trim();
    }
    if t.is_empty() || (s.sse && t == "[DONE]") {
        if s.sse && t == "[DONE]" {
            (s.eof, s.resp) = (true, None);
        }
        return Ok(());
    }
    let v: Value =
        serde_json::from_str(t).map_err(|_| err(Code::InvalidResponse, "bad TTS JSON"))?;
    match v["code"].as_i64().unwrap_or(0) {
        20_000_000 => (s.eof, s.resp) = (true, None),
        0 => {
            if let Some(b64) = v["data"].as_str().filter(|d| !d.is_empty()) {
                let pcm = base64_decode(b64, MAX_TTS_PCM_BYTES.saturating_sub(s.total))?;
                s.total = s.total.saturating_add(pcm.len());
                s.pcm.extend(pcm);
            }
        }
        c => {
            let m = v["message"].as_str().unwrap_or("");
            return Err(classify_volc_error(None, Some(&c.to_string()), m));
        }
    }
    Ok(())
}
pub(super) fn api_status(r: &Response) -> Option<String> {
    let h = r.headers().get("x-api-status-code")?;
    h.to_str().ok().map(str::to_owned)
}
pub(super) async fn read_bounded(
    r: &mut Response,
    max: usize,
    strict: Option<u16>,
) -> SpeechResult<Vec<u8>> {
    let big = |s| SpeechError::new(Code::PayloadTooLarge, Some(s), "response too large");
    let over = r.content_length().is_some_and(|n| n > max as u64);
    if let Some(s) = strict.filter(|_| over) {
        return Err(big(s));
    }
    let mut buf = Vec::new();
    while let Some(c) = r.chunk().await.map_err(up_err)? {
        let take = c.len().min(max.saturating_sub(buf.len()));
        if let Some(s) = strict.filter(|_| take < c.len()) {
            return Err(big(s));
        }
        buf.extend_from_slice(&c[..take]);
        if take < c.len() {
            break;
        }
    }
    Ok(buf)
}
pub(super) fn apply_volc_headers(
    mut req: RequestBuilder,
    auth: &SpeechAuth,
    (app_hdr, res_id, req_id, seq): (&'static str, &str, &str, Option<i32>),
) -> SpeechResult<RequestBuilder> {
    let sec = |s| -> SpeechResult<HeaderValue> {
        HeaderValue::from_str(s)
            .map(|mut v| (v.set_sensitive(true), v).1)
            .map_err(|_| err(Code::Unauthorized, "bad header"))
    };
    let [k0, k1] = auth.parts();
    match auth {
        SpeechAuth::ApiKey(_) => req = req.header("x-api-key", sec(k0)?),
        SpeechAuth::AppAccessKey { .. } => {
            req = req.header(HeaderName::from_static(app_hdr), sec(k0)?);
            req = req.header("x-api-access-key", sec(k1)?);
        }
        SpeechAuth::Bearer(_) => return Err(err(Code::Unauthorized, "OpenSpeech needs X-Api-Key")),
    }
    req = req
        .header(CONTENT_TYPE, "application/json")
        .header("x-api-resource-id", res_id)
        .header("x-api-request-id", req_id);
    if let Some(s) = seq {
        req = req.header("x-api-sequence", s.to_string());
    }
    Ok(req)
}
pub(super) fn classify_volc_error(st: Option<u16>, code: Option<&str>, body: &str) -> SpeechError {
    const MM_MSG: &str = "TTS resource/speaker mismatch; verify speaker or try seed-tts-2.0";
    let lo = body.to_ascii_lowercase();
    let has = |k: &str| lo.contains(k);
    let any = |ks: &[&str]| ks.iter().any(|k| has(k));
    let (c, m) = if has("resource id is mismatched")
        || (has("resource") && any(&["mismatch", "not match"]))
        || (has("speaker") && has("mismatch"))
    {
        (Code::ResourceSpeakerMismatch, MM_MSG)
    } else if st == Some(413)
        || any(&["too long", "audio_too_long"])
        || (has("duration") && has("exceed"))
    {
        (Code::AudioTooLong, "audio exceeds upstream limit")
    } else if matches!(st, Some(401 | 403))
        || matches!(code, Some("45000010" | "45000011"))
        || any(&["unauthorized", "invalid api key", "access denied", "auth"])
    {
        (Code::Unauthorized, "speech upstream rejected credentials")
    } else if st == Some(429)
        || matches!(code, Some("45000030" | "55000031"))
        || any(&["rate limit", "too many requests", "quota"])
    {
        (Code::RateLimited, "speech upstream rate limit exceeded")
    } else if st.is_some_and(|s| s >= 500) || code.is_some_and(|s| s.starts_with("55")) {
        (Code::UpstreamUnavailable, "speech upstream unavailable")
    } else {
        (Code::InvalidResponse, "speech upstream rejected request")
    };
    SpeechError::new(c, st, m)
}
fn base64_decode(input: &str, max: usize) -> SpeechResult<Vec<u8>> {
    const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let s = input.trim();
    ensure!(s.len().is_multiple_of(4) => Code::InvalidResponse; "bad base64 length");
    let pad = usize::from(s.ends_with('=')) + usize::from(s.ends_with("=="));
    let want = (s.len() / 4) * 3 - pad;
    ensure!(want <= max => Code::AudioTooLong; "TTS audio exceeds 60s limit");
    let (mut out, mut bits, mut n) = (Vec::with_capacity(want), 0u32, 0u8);
    let bad = || err(Code::InvalidResponse, "bad base64 char");
    for b in s.bytes().take(s.len() - pad) {
        let v = B64.iter().position(|&x| x == b).ok_or_else(bad)? as u32;
        (bits, n) = ((bits << 6) | v, n + 6);
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    ensure!((bits & ((1u32 << n) - 1)) == 0 && out.len() == want => Code::InvalidResponse; "pad");
    Ok(out)
}
