//! Bounded HTTP & WS SAUC STT transport (Doubao ASR V3 SAUC/Flash + OpenAI-compatible STT).
//! Reuses `live/network.rs` TLS/proxy/SSRF guards with zero new crate dependencies.

use super::sauc_ws::transcribe_pcm_sauc;
use super::tts_http::{api_status, apply_volc_headers, classify_volc_error, read_cap};
use super::{TurnCancel, network, on_worker};
use hex_core::{
    SecretRedactor, UuidV7, VOICE_MAX_PAYLOAD_BYTES, VOICE_MAX_PCM_DATA_BYTES,
    VOICE_MAX_TRANSCRIPT_BYTES, encode_pcm16_mono_wav, sanitize_hotwords, validate_language_hint,
    validate_wav_16k_mono_pcm,
};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use reqwest::{RequestBuilder, Url};
use serde_json::{Value, json};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, UNIX_EPOCH};
use std::{fmt, io::Write};
use zeroize::Zeroizing;

pub const MAX_VOICE_AUDIO_BYTES: usize = VOICE_MAX_PAYLOAD_BYTES;
pub const MAX_STT_RESPONSE_BYTES: usize = 256 * 1024;
pub const MAX_STT_TRANSCRIPT_BYTES: usize = VOICE_MAX_TRANSCRIPT_BYTES;
pub const DOUBAO_ASR_FLASH_MAX_DURATION_MS: u64 = 60_000;
pub const STT_REQUEST_TIMEOUT: Duration = Duration::from_secs(25);
pub type SpeechResult<T> = std::result::Result<T, SpeechError>;
const IAM_MSG: &str = "OpenSpeech V3 requires VOLC_SPEECH_API_KEY (X-Api-Key), never IAM AK/SK";
const CD: &str = "Content-Disposition: form-data; name=";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpeechDiagnosticCode {
    ResourceSpeakerMismatch,
    InvalidIamCredentials,
    AudioTooLong,
    PayloadTooLarge,
    SecretRejected,
    Unauthorized,
    RateLimited,
    Cancelled,
    UpstreamUnavailable,
    InvalidResponse,
}
use SpeechDiagnosticCode as Code;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeechError {
    pub code: SpeechDiagnosticCode,
    pub status: Option<u16>,
    pub message: String,
}
impl SpeechError {
    pub fn new(code: Code, status: Option<u16>, msg: impl Into<String>) -> Self {
        let message = msg.into();
        Self {
            code,
            status,
            message,
        }
    }
}
impl fmt::Display for SpeechError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}
impl std::error::Error for SpeechError {}
pub(super) fn err(code: Code, msg: &'static str) -> SpeechError {
    SpeechError::new(code, None, msg)
}
pub(super) fn up_err<E>(_: E) -> SpeechError {
    err(Code::UpstreamUnavailable, "speech upstream failed")
}
macro_rules! ensure {
    ($c:expr => $k:expr; $m:expr) => {
        if !$c {
            return Err(err($k, $m));
        }
    };
}
pub(super) use ensure;

/// Zeroized speech secret with redacted `Debug`; never implements `Display` or `Serialize`.
/// ```compile_fail,E0277
/// use hex_agent::live::speech_http::{SpeechAuth, SpeechSecret};
/// fn f(s: &SpeechSecret, a: &SpeechAuth) { let _ = (format!("{s}"), format!("{a}")); }
/// ```
/// ```compile_fail,E0277
/// use hex_agent::live::speech_http::{SpeechAuth, SpeechSecret};
/// fn f(s: &SpeechSecret, a: &SpeechAuth) { let _ = serde_json::to_string(&(s, a)); }
/// ```
#[derive(Clone)]
pub struct SpeechSecret(Zeroizing<String>);
impl SpeechSecret {
    pub fn new(raw: String) -> SpeechResult<Self> {
        let key = Zeroizing::new(raw);
        ensure!(!is_iam_ak(&key) => Code::InvalidIamCredentials; IAM_MSG);
        let ok = !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| b.is_ascii_graphic());
        ensure!(ok => Code::Unauthorized; "bad credential");
        Ok(Self(key))
    }
}
impl fmt::Debug for SpeechSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SpeechSecret([REDACTED])")
    }
}
#[derive(Clone)]
pub enum SpeechAuth {
    ApiKey(SpeechSecret),
    AppAccessKey {
        app_key: SpeechSecret,
        access_key: SpeechSecret,
    },
    Bearer(SpeechSecret),
}
impl SpeechAuth {
    pub(super) fn parts(&self) -> [&str; 2] {
        match self {
            Self::ApiKey(k) | Self::Bearer(k) => [&k.0, ""],
            Self::AppAccessKey {
                app_key: a,
                access_key: b,
            } => [&a.0, &b.0],
        }
    }
    pub(super) fn contains_secret_in(&self, t: &str) -> bool {
        self.parts().iter().any(|s| !s.is_empty() && t.contains(s))
    }
}
impl fmt::Debug for SpeechAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SpeechAuth([REDACTED])")
    }
}
fn is_iam_ak(raw: &str) -> bool {
    raw.trim().starts_with("AKLT") || raw.trim().starts_with("AKTP")
}
pub fn reject_iam_env_mixup(k: Option<&str>, a: Option<&str>, s: Option<&str>) -> SpeechResult<()> {
    let has = |v: Option<&str>| v.is_some_and(|x| !x.trim().is_empty());
    let bad = k.is_some_and(is_iam_ak) || (!has(k) && (has(a) || has(s)));
    ensure!(!bad => Code::InvalidIamCredentials; IAM_MSG);
    Ok(())
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DoubaoAsrResourceId {
    #[default]
    SaucDuration,
    AucTurbo,
}
impl DoubaoAsrResourceId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SaucDuration => "volc.seedasr.sauc.duration",
            Self::AucTurbo => "volc.bigasr.auc_turbo",
        }
    }
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "volc.seedasr.sauc.duration" => Some(Self::SaucDuration),
            "volc.bigasr.auc_turbo" => Some(Self::AucTurbo),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CloudSttProvider {
    DoubaoAsr(DoubaoAsrResourceId),
    Groq,
    Bailian,
    OpenAi,
}
impl CloudSttProvider {
    pub const fn endpoint_url(self) -> &'static str {
        const SAUC: &str = "https://openspeech.bytedance.com/api/v3/sauc/bigmodel_nostream";
        const AUC: &str = "https://openspeech.bytedance.com/api/v3/auc/bigmodel/recognize/flash";
        const BL: &str = "https://dashscope.aliyuncs.com/compatible-mode/v1/audio/transcriptions";
        match self {
            Self::DoubaoAsr(DoubaoAsrResourceId::SaucDuration) => SAUC,
            Self::DoubaoAsr(DoubaoAsrResourceId::AucTurbo) => AUC,
            Self::Groq => "https://api.groq.com/openai/v1/audio/transcriptions",
            Self::Bailian => BL,
            Self::OpenAi => "https://api.openai.com/v1/audio/transcriptions",
        }
    }
    pub const fn default_model(self) -> &'static str {
        match self {
            Self::DoubaoAsr(_) => "bigmodel",
            Self::Groq => "whisper-large-v3-turbo",
            Self::Bailian => "qwen-audio-asr",
            Self::OpenAi => "gpt-4o-mini-transcribe",
        }
    }
}
#[derive(Clone, Debug)]
pub struct SttRequestConfig {
    pub provider: CloudSttProvider,
    pub model: Option<String>,
    pub language: Option<String>,
    pub hotwords: Vec<String>,
    #[cfg(test)]
    loopback_url: Option<String>,
}
impl SttRequestConfig {
    pub fn new(provider: CloudSttProvider) -> Self {
        Self {
            provider,
            model: None,
            language: None,
            hotwords: Vec::new(),
            #[cfg(test)]
            loopback_url: None,
        }
    }
    #[cfg(test)]
    pub fn with_loopback_for_test(mut self, addr: std::net::SocketAddr) -> SpeechResult<Self> {
        let u = self.provider.endpoint_url();
        let p = u.split_once(".com").map_or("", |x| x.1);
        self.loopback_url = Some(loopback_url_for_test(addr, p)?);
        Ok(self)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SttTranscript {
    pub text: String,
    pub duration_ms: Option<u64>,
    pub request_id: String,
    pub truncated: bool,
}
pub trait SttSession: Send {
    fn push_pcm_16k_mono(&mut self, pcm_le16: &[u8]) -> SpeechResult<()>;
    fn finish(self: Box<Self>, cancel: &TurnCancel) -> SpeechResult<SttTranscript>;
    fn cancel(&mut self);
}
pub struct HttpSttSession {
    opts: (SttRequestConfig, SpeechAuth, SecretRedactor),
    pcm: Vec<u8>,
    off: bool,
}
impl HttpSttSession {
    pub fn new(c: SttRequestConfig, a: SpeechAuth, r: SecretRedactor) -> Self {
        let (opts, pcm, off) = ((c, a, r), Vec::new(), false);
        Self { opts, pcm, off }
    }
}
impl SttSession for HttpSttSession {
    fn push_pcm_16k_mono(&mut self, pcm_le16: &[u8]) -> SpeechResult<()> {
        ensure!(!self.off => Code::Cancelled; "STT session cancelled");
        ensure!(pcm_le16.len().is_multiple_of(2) => Code::InvalidResponse; "PCM not 2B aligned");
        let n = self.pcm.len().saturating_add(pcm_le16.len());
        ensure!(n <= VOICE_MAX_PCM_DATA_BYTES && n + 44 <= MAX_VOICE_AUDIO_BYTES => Code::PayloadTooLarge; "10 MiB");
        self.pcm.extend_from_slice(pcm_le16);
        Ok(())
    }
    fn finish(self: Box<Self>, cancel: &TurnCancel) -> SpeechResult<SttTranscript> {
        ensure!(!self.off && !cancel.is_cancelled() => Code::Cancelled; "STT cancelled");
        let w = encode_pcm16_mono_wav(&self.pcm).map_err(|_| err(Code::InvalidResponse, "PCM"))?;
        let b = err(Code::UpstreamUnavailable, "STT worker unavailable");
        let (c, a, r) = &self.opts;
        on_worker(transcribe_wav(c, a, &w, cancel, r), b.clone(), b)
    }
    fn cancel(&mut self) {
        self.off = true;
        self.pcm.clear();
    }
}
pub async fn transcribe_wav(
    cfg: &SttRequestConfig,
    auth: &SpeechAuth,
    wav: &[u8],
    cancel: &TurnCancel,
    red: &SecretRedactor,
) -> SpeechResult<SttTranscript> {
    ensure!(!cancel.is_cancelled() => Code::Cancelled; "STT cancelled");
    ensure!(wav.len() <= MAX_VOICE_AUDIO_BYTES => Code::PayloadTooLarge; "WAV > 10 MiB");
    let info = validate_wav_16k_mono_pcm(wav).map_err(|_| err(Code::InvalidResponse, "WAV"))?;
    let flash = cfg.provider == CloudSttProvider::DoubaoAsr(DoubaoAsrResourceId::AucTurbo);
    let sauc = cfg.provider == CloudSttProvider::DoubaoAsr(DoubaoAsrResourceId::SaucDuration);
    ensure!(!flash || info.duration_ms <= DOUBAO_ASR_FLASH_MAX_DURATION_MS => Code::AudioTooLong; "60s");
    let raw_url = cfg.provider.endpoint_url();
    #[cfg(test)]
    let raw_url = cfg.loopback_url.as_deref().unwrap_or(raw_url);
    let id = next_request_uuid_v7();
    let mut ws = sanitize_hotwords(cfg.hotwords.iter().map(String::as_str), None);
    ws.retain(|w| red.inspect(w).is_ok() && !auth.contains_secret_in(w));
    let mut raw = if sauc {
        let rid = DoubaoAsrResourceId::SaucDuration.as_str();
        let m = (raw_url, rid, id.as_str(), cfg.language.as_deref(), &ws[..]);
        transcribe_pcm_sauc(m, auth, wav, cancel, STT_REQUEST_TIMEOUT).await?
    } else {
        let url = Url::parse(raw_url).map_err(|_| err(Code::InvalidResponse, "bad URL"))?;
        let cli = network::http_client(&url).await.map_err(up_err)?;
        let req = build_stt_req(cli.post(url), cfg, auth, (&id, wav, &ws))?;
        let (st, code, body) = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(err(Code::Cancelled, "STT cancelled")),
            res = tokio::time::timeout(STT_REQUEST_TIMEOUT, async {
                let mut r = req.send().await.map_err(up_err)?;
                let (st, c) = (r.status().as_u16(), api_status(&r));
                Ok((st, c, read_cap(&mut r, MAX_STT_RESPONSE_BYTES, Some(st)).await?))
            }) => res.map_err(|_| err(Code::UpstreamUnavailable, "STT timed out"))??,
        };
        parse_stt(flash, st, code.as_deref(), &body)?
    };
    for s in auth.parts().into_iter().filter(|s| !s.is_empty()) {
        raw = raw.replace(s, "[REDACTED]");
    }
    let clean = red.redact_for_diagnostic(&raw);
    let end = clean.floor_char_boundary(clean.len().min(MAX_STT_TRANSCRIPT_BYTES));
    Ok(SttTranscript {
        text: clean[..end].to_owned(),
        duration_ms: Some(info.duration_ms),
        request_id: id,
        truncated: end < clean.len(),
    })
}
fn build_stt_req(
    rb: RequestBuilder,
    cfg: &SttRequestConfig,
    auth: &SpeechAuth,
    (id, wav, words): (&str, &[u8], &[String]),
) -> SpeechResult<RequestBuilder> {
    let enc = |_| err(Code::InvalidResponse, "STT encode failed");
    if let CloudSttProvider::DoubaoAsr(res) = cfg.provider {
        let mut r = json!({"model_name": "bigmodel", "enable_itn": true, "enable_punc": true});
        if !words.is_empty() {
            let hw: Vec<_> = words.iter().map(|w| json!({"word": w})).collect();
            let ctx = serde_json::to_string(&json!({"hotwords": hw})).map_err(enc)?;
            r["context"] = Value::String(ctx);
        }
        let aud = json!({"format": "wav", "codec": "raw", "data": base64_encode(wav)});
        let pay = json!({"user": {"uid": "hexagon-local"}, "request": r, "audio": aud});
        let body = serde_json::to_vec(&pay).map_err(enc)?;
        let h = ("x-api-app-key", res.as_str(), id, Some(-1));
        let rb = rb.header(CONTENT_TYPE, "application/json");
        return Ok(apply_volc_headers(rb, auth, h)?.body(body));
    }
    let tok = match auth {
        SpeechAuth::Bearer(k) | SpeechAuth::ApiKey(k) => k,
        SpeechAuth::AppAccessKey { .. } => return Err(err(Code::Unauthorized, "STT needs key")),
    };
    let model = cfg.model.as_deref().unwrap_or(cfg.provider.default_model());
    let ok = !model.is_empty() && model.len() <= 128 && model.bytes().all(|b| b.is_ascii_graphic());
    ensure!(ok => Code::InvalidResponse; "invalid STT model identifier");
    let bnd = format!("hex-speech-{id}");
    let mut body = Vec::with_capacity(wav.len() + 512);
    let mut p = |k: &str, v: &str| drop(write!(body, "--{bnd}\r\n{CD}\"{k}\"\r\n\r\n{v}\r\n"));
    p("model", model);
    p("response_format", "json");
    if let Some(l) = cfg.language.as_deref() {
        let v = validate_language_hint(l).map_err(|_| err(Code::InvalidResponse, "bad lang"))?;
        if v != "auto" {
            p("language", v);
        }
    }
    if !words.is_empty() {
        p("prompt", &words.join(", "));
    }
    let _ = write!(
        body,
        "--{bnd}\r\n{CD}\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
    );
    body.extend_from_slice(wav);
    let _ = write!(body, "\r\n--{bnd}--\r\n");
    let bearer = Zeroizing::new(format!("Bearer {}", tok.0.as_str()));
    let mut av = HeaderValue::from_str(&bearer).map_err(|_| err(Code::Unauthorized, "bad auth"))?;
    av.set_sensitive(true);
    let ct = format!("multipart/form-data; boundary={bnd}");
    let rb = rb.header(AUTHORIZATION, av).header(CONTENT_TYPE, ct);
    Ok(rb.body(body))
}
fn parse_stt(db: bool, st: u16, code: Option<&str>, b: &[u8]) -> SpeechResult<String> {
    let txt = String::from_utf8_lossy(b);
    let bad = |m| SpeechError::new(Code::InvalidResponse, Some(st), m);
    if !(200..300).contains(&st) || (db && !matches!(code, None | Some("20000000" | "20000003"))) {
        return Err(classify_volc_error(Some(st), code, &txt));
    }
    let v: Value = serde_json::from_slice(b).map_err(|_| bad("bad JSON"))?;
    let c = v["code"].as_i64().unwrap_or(0);
    if db && !matches!(c, 0 | 20_000_000 | 20_000_003) {
        let m = v["message"].as_str().unwrap_or(&txt);
        return Err(classify_volc_error(Some(st), Some(&c.to_string()), m));
    }
    if db && code == Some("20000003") {
        return Ok(String::new());
    }
    let res = if db { &v["result"] } else { &v };
    let t = res["text"].as_str().or_else(|| v["text"].as_str());
    t.map(str::to_owned).ok_or_else(|| bad("txt"))
}
#[doc(hidden)]
pub fn base64_encode(input: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for c in input.chunks(3) {
        let g = |i| u32::from(c.get(i).copied().unwrap_or(0));
        let n = (g(0) << 16) | (g(1) << 8) | g(2);
        let b = |s: u32| T[((n >> s) & 63) as usize] as char;
        let c2 = if c.len() > 1 { b(6) } else { '=' };
        let c3 = if c.len() > 2 { b(0) } else { '=' };
        out.extend([b(18), b(12), c2, c3]);
    }
    out
}
pub(super) fn next_request_uuid_v7() -> String {
    static SEQ: AtomicU16 = AtomicU16::new(0);
    let ms = UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis() as u64);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) & 0x0FFF;
    let mut h = RandomState::new().build_hasher();
    h.write_u64(ms);
    h.write_u16(seq);
    UuidV7::from_parts(ms, seq, h.finish().to_be_bytes()).to_string()
}
pub(super) fn loopback_url_for_test(addr: std::net::SocketAddr, p: &str) -> SpeechResult<String> {
    ensure!(addr.ip().is_loopback() && addr.port() != 0 => Code::Unauthorized; "non-loopback");
    let raw = format!("http://{addr}{p}");
    Url::parse(&raw).map_err(|_| err(Code::InvalidResponse, "bad URL"))?;
    Ok(raw)
}
