//! Bounded HTTP STT transport (Doubao ASR V3 Flash + OpenAI-compatible cloud STT).
//! Reuses `live/network.rs` TLS/proxy/SSRF guards with zero new crate dependencies.

use super::tts_http::{api_status, apply_volc_headers, classify_volc_error, read_bounded};
use super::{TurnCancel, network, on_worker};
use hex_core::{
    SecretRedactor, UuidV7, VOICE_MAX_PAYLOAD_BYTES, VOICE_MAX_PCM_DATA_BYTES,
    VOICE_MAX_TRANSCRIPT_BYTES, encode_pcm16_mono_wav, sanitize_hotwords, validate_language_hint,
    validate_wav_16k_mono_pcm,
};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use reqwest::{RequestBuilder, Url};
use serde_json::{Value, json};
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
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
        Self {
            code,
            status,
            message: msg.into(),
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
    ($cond:expr => $code:expr; $msg:expr) => {
        if !$cond {
            return Err(err($code, $msg));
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
        ensure!(!key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| b.is_ascii_graphic()) => Code::Unauthorized; "bad credential");
        Ok(Self(key))
    }
}
impl fmt::Debug for SpeechSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SpeechSecret([REDACTED])")
    }
}
/// Speech auth credential. Redacted `Debug`; never implements `Display` or `Serialize`.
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
            Self::ApiKey(k) | Self::Bearer(k) => [k.0.as_str(), ""],
            Self::AppAccessKey {
                app_key: a,
                access_key: b,
            } => [a.0.as_str(), b.0.as_str()],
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
    ensure!(!(k.is_some_and(is_iam_ak) || (!has(k) && (has(a) || has(s)))) => Code::InvalidIamCredentials; IAM_MSG);
    Ok(())
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DoubaoAsrResourceId {
    #[default]
    AucTurbo,
}
impl DoubaoAsrResourceId {
    pub const fn as_str(self) -> &'static str {
        "volc.bigasr.auc_turbo"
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
        match self {
            Self::DoubaoAsr(_) => {
                "https://openspeech.bytedance.com/api/v3/auc/bigmodel/recognize/flash"
            }
            Self::Groq => "https://api.groq.com/openai/v1/audio/transcriptions",
            Self::Bailian => {
                "https://dashscope.aliyuncs.com/compatible-mode/v1/audio/transcriptions"
            }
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
        let p = self
            .provider
            .endpoint_url()
            .split_once(".com")
            .map_or("", |x| x.1);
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
/// Phase 2 WS-ready STT session seam (HTTP Flash now, WS SAUC in W35B).
pub trait SttSession: Send {
    fn push_pcm_16k_mono(&mut self, pcm_le16: &[u8]) -> SpeechResult<()>;
    fn finish(self: Box<Self>, cancel: &TurnCancel) -> SpeechResult<SttTranscript>;
    fn cancel(&mut self);
}
pub struct HttpSttSession {
    cfg: SttRequestConfig,
    auth: SpeechAuth,
    red: SecretRedactor,
    pcm: Vec<u8>,
    cancelled: bool,
}
impl HttpSttSession {
    pub fn new(cfg: SttRequestConfig, auth: SpeechAuth, red: SecretRedactor) -> Self {
        Self {
            cfg,
            auth,
            red,
            pcm: Vec::new(),
            cancelled: false,
        }
    }
}
impl SttSession for HttpSttSession {
    fn push_pcm_16k_mono(&mut self, pcm_le16: &[u8]) -> SpeechResult<()> {
        ensure!(!self.cancelled => Code::Cancelled; "STT session cancelled");
        ensure!(pcm_le16.len().is_multiple_of(2) => Code::InvalidResponse; "PCM must be 2B aligned");
        let n = self.pcm.len().saturating_add(pcm_le16.len());
        ensure!(n <= VOICE_MAX_PCM_DATA_BYTES && n + 44 <= MAX_VOICE_AUDIO_BYTES => Code::PayloadTooLarge; "audio > 10 MiB");
        self.pcm.extend_from_slice(pcm_le16);
        Ok(())
    }
    fn finish(self: Box<Self>, cancel: &TurnCancel) -> SpeechResult<SttTranscript> {
        ensure!(!self.cancelled && !cancel.is_cancelled() => Code::Cancelled; "STT cancelled");
        let wav =
            encode_pcm16_mono_wav(&self.pcm).map_err(|_| err(Code::InvalidResponse, "bad PCM"))?;
        let b = err(Code::UpstreamUnavailable, "STT worker unavailable");
        on_worker(
            transcribe_wav(&self.cfg, &self.auth, &wav, cancel, &self.red),
            b.clone(),
            b,
        )
    }
    fn cancel(&mut self) {
        self.cancelled = true;
        self.pcm.clear();
    }
}
pub async fn transcribe_wav(
    cfg: &SttRequestConfig,
    auth: &SpeechAuth,
    wav_bytes: &[u8],
    cancel: &TurnCancel,
    red: &SecretRedactor,
) -> SpeechResult<SttTranscript> {
    ensure!(!cancel.is_cancelled() => Code::Cancelled; "STT cancelled");
    ensure!(wav_bytes.len() <= MAX_VOICE_AUDIO_BYTES => Code::PayloadTooLarge; "WAV > 10 MiB");
    let wav = validate_wav_16k_mono_pcm(wav_bytes)
        .map_err(|_| err(Code::InvalidResponse, "invalid 16kHz 16-bit LE mono WAV"))?;
    let db = matches!(cfg.provider, CloudSttProvider::DoubaoAsr(_));
    ensure!(!db || wav.duration_ms <= DOUBAO_ASR_FLASH_MAX_DURATION_MS => Code::AudioTooLong; "Doubao ASR Flash max 60s");
    let raw = cfg.provider.endpoint_url();
    #[cfg(test)]
    let raw = cfg.loopback_url.as_deref().unwrap_or(raw);
    let url = Url::parse(raw).map_err(|_| err(Code::InvalidResponse, "bad URL"))?;
    let request_id = next_request_uuid_v7();
    let mut words = sanitize_hotwords(cfg.hotwords.iter().map(String::as_str), None);
    words.retain(|w| red.inspect(w).is_ok() && !auth.contains_secret_in(w));
    let cli = network::http_client(&url).await.map_err(up_err)?;
    let req = build_stt_req(cli.post(url), cfg, auth, (&request_id, wav_bytes, &words))?;
    let (st, code, body) = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(err(Code::Cancelled, "STT cancelled")),
        () = tokio::time::sleep(STT_REQUEST_TIMEOUT) => return Err(err(Code::UpstreamUnavailable, "STT timed out")),
        res = async {
            let mut r = req.send().await.map_err(up_err)?;
            let (st, c) = (r.status().as_u16(), api_status(&r));
            Ok((st, c, read_bounded(&mut r, MAX_STT_RESPONSE_BYTES, Some(st)).await?))
        } => res?,
    };
    let mut raw = parse_stt(db, st, code.as_deref(), &body)?;
    for s in auth.parts().into_iter().filter(|s| !s.is_empty()) {
        raw = raw.replace(s, "[REDACTED]");
    }
    let clean = red.redact_for_diagnostic(&raw);
    let end = clean.floor_char_boundary(clean.len().min(MAX_STT_TRANSCRIPT_BYTES));
    Ok(SttTranscript {
        text: clean[..end].to_owned(),
        duration_ms: Some(wav.duration_ms),
        request_id,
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
        let body = serde_json::to_vec(&json!({
            "user": {"uid": "hexagon-local"}, "request": r,
            "audio": {"format": "wav", "codec": "raw", "data": base64_encode(wav)},
        }))
        .map_err(enc)?;
        let req = apply_volc_headers(rb, auth, ("x-api-app-key", res.as_str(), id, Some(-1)))?;
        return Ok(req.body(body));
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
    let mut add = |k, v| {
        let _ = write!(body, "--{bnd}\r\n{CD}\"{k}\"\r\n\r\n{v}\r\n");
    };
    add("model", model);
    add("response_format", "json");
    if let Some(l) = cfg.language.as_deref() {
        let v = validate_language_hint(l).map_err(|_| err(Code::InvalidResponse, "bad lang"))?;
        if v != "auto" {
            add("language", v);
        }
    }
    if !words.is_empty() {
        add("prompt", &words.join(", "));
    }
    let _ = write!(body, "--{bnd}\r\n{CD}\"file\"; filename=\"audio.wav\"\r\n");
    let _ = write!(body, "Content-Type: audio/wav\r\n\r\n");
    body.extend_from_slice(wav);
    let _ = write!(body, "\r\n--{bnd}--\r\n");
    let bearer = Zeroizing::new(format!("Bearer {}", tok.0.as_str()));
    let mut av = HeaderValue::from_str(&bearer).map_err(|_| err(Code::Unauthorized, "bad auth"))?;
    av.set_sensitive(true);
    let rb = rb.header(AUTHORIZATION, av);
    Ok(rb
        .header(CONTENT_TYPE, format!("multipart/form-data; boundary={bnd}"))
        .body(body))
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
        let msg = v["message"].as_str().unwrap_or(&txt);
        return Err(classify_volc_error(Some(st), Some(&c.to_string()), msg));
    }
    if db && code == Some("20000003") {
        return Ok(String::new());
    }
    let t = v[if db { "result" } else { "" }]["text"]
        .as_str()
        .or_else(|| v["text"].as_str());
    t.map(str::to_owned).ok_or_else(|| bad("no text"))
}
fn base64_encode(input: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for c in input.chunks(3) {
        let g = |i| u32::from(c.get(i).copied().unwrap_or(0));
        let n = (g(0) << 16) | (g(1) << 8) | g(2);
        let b = |s: u32| T[((n >> s) & 63) as usize] as char;
        out.push(b(18));
        out.push(b(12));
        out.push(if c.len() > 1 { b(6) } else { '=' });
        out.push(if c.len() > 2 { b(0) } else { '=' });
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
#[cfg(test)]
pub(super) fn loopback_url_for_test(addr: std::net::SocketAddr, p: &str) -> SpeechResult<String> {
    ensure!(addr.ip().is_loopback() && addr.port() != 0 => Code::Unauthorized; "non-loopback addr");
    let raw = format!("http://{addr}{p}");
    Url::parse(&raw).map_err(|_| err(Code::InvalidResponse, "bad URL"))?;
    Ok(raw)
}
