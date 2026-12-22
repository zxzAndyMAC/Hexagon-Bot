#![forbid(unsafe_code)]
//! TTS request preparation & official Seed-TTS 3.0 HTTP JSONL codec (`voice.cn-beijing.volces.com`).
//! Reuses `tts_http`'s Keep-Alive pool and bounded Base64 decoder with zero new dependencies.

use super::speech_http::{
    SpeechAuth, SpeechDiagnosticCode as Code, SpeechError, SpeechResult, ensure, err,
};
use super::tts_http::{
    DoubaoTtsResourceId, MAX_TTS_CONTEXT_ITEM_BYTES, MAX_TTS_CONTEXT_TEXTS, MAX_TTS_PCM_BYTES,
    MAX_TTS_TEXT_BYTES, TTS_SAMPLE_RATE_HZ, TtsRequestConfig, TtsStreamMode, TtsWire,
    base64_decode,
};
use hex_core::SecretRedactor;
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use reqwest::{RequestBuilder, Url};
use serde_json::{Value, json};
use std::collections::VecDeque;

pub const DEFAULT_SEED_TTS_30_VOICE_ID: &str = "multi_female_vv_v3_uranus_bigtts";
const SEED_TTS_30_BASE_URL: &str = "https://voice.cn-beijing.volces.com";

fn v3_key(auth: &SpeechAuth) -> SpeechResult<&str> {
    if matches!(auth, SpeechAuth::ApiKey(_)) {
        return Ok(auth.parts()[0]);
    }
    Err(err(Code::Unauthorized, "Seed-TTS 3.0 requires X-Api-Key"))
}
fn build_v3_url(origin: Option<&str>, vid: &str) -> SpeechResult<Url> {
    let ok = !vid.is_empty() && vid.len() <= 128;
    let ok = ok
        && vid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    ensure!(ok => Code::ResourceSpeakerMismatch; "invalid Seed-TTS 3.0 voice_id");
    let base = origin.unwrap_or(SEED_TTS_30_BASE_URL).trim_end_matches('/');
    let url = Url::parse(&format!("{base}/api/v3/text-to-speech/{vid}/streaming"))
        .map_err(|_| err(Code::InvalidResponse, "bad Seed-TTS 3.0 URL"))?;
    let segs: Vec<&str> = url
        .path_segments()
        .map(Iterator::collect)
        .unwrap_or_default();
    ensure!(segs.as_slice() == ["api", "v3", "text-to-speech", vid, "streaming"] => Code::ResourceSpeakerMismatch; "bad voice path");
    Ok(url)
}
pub(super) fn prepare_tts_req(
    c: &TtsRequestConfig,
    a: &SpeechAuth,
    r: &SecretRedactor,
) -> SpeechResult<(Url, Vec<u8>, TtsWire)> {
    let s = &c.speaker_id;
    let clean = |v: &str| r.inspect(v).is_ok() && !a.contains_secret_in(v);
    let v3_url = if c.resource_id == DoubaoTtsResourceId::SeedTts30 {
        v3_key(a)?;
        ensure!(clean(s) => Code::SecretRejected; "TTS speaker rejected");
        Some(build_v3_url(c.loopback_origin_str(), s)?)
    } else {
        None
    };
    ensure!(c.text.len() <= MAX_TTS_TEXT_BYTES => Code::PayloadTooLarge; "TTS text > 2048B");
    ensure!(clean(&c.text) => Code::SecretRejected; "TTS text rejected");
    ensure!(clean(s) => Code::SecretRejected; "TTS speaker rejected");
    let s_ok = !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic());
    let r_ok = (-50..=100).contains(&c.speech_rate) && (-50..=100).contains(&c.loudness_rate);
    ensure!(!c.text.trim().is_empty() && s_ok && r_ok => Code::InvalidResponse; "bad TTS parameters");
    let mut ctx = Vec::new();
    for item in c.context_texts.iter().filter(|_| !c.calm_mode) {
        let fit = ctx.len() < MAX_TTS_CONTEXT_TEXTS && item.len() <= MAX_TTS_CONTEXT_ITEM_BYTES;
        ensure!(fit => Code::PayloadTooLarge; "TTS context_texts limit");
        ensure!(clean(item) => Code::SecretRejected; "TTS context_texts rejected");
        ctx.push(item.as_str());
    }
    let enc = |_| err(Code::InvalidResponse, "TTS JSON encode failed");
    if let Some(url) = v3_url {
        let sc = |rt: i16| (1.0 + f64::from(rt) / 100.0).clamp(0.5, 2.0);
        let (sp, vol) = if c.calm_mode {
            (1.0, 1.0)
        } else {
            (sc(c.speech_rate), sc(c.loudness_rate))
        };
        let pay = json!({"text": c.text, "model_id": "doubao-seed-tts-3.0",
            "language_code": "auto",
            "output_format": {"format": "pcm", "sample_rate": TTS_SAMPLE_RATE_HZ},
            "voice_settings": {"speed": sp, "volume": vol, "pitch": 0,
                "fidelity_boost": false, "instructions": ctx}});
        return Ok((
            url,
            serde_json::to_vec(&pay).map_err(enc)?,
            TtsWire::V3Jsonl,
        ));
    }
    let ep = c.mode.endpoint_url();
    let raw = match c.loopback_origin_str() {
        Some(o) => format!("{o}{}", ep.split_once(".com").map_or("", |x| x.1)),
        None => ep.to_owned(),
    };
    let url = Url::parse(&raw).map_err(|_| err(Code::InvalidResponse, "bad URL"))?;
    let idx = usize::from(!c.calm_mode) * usize::from(c.emotion_scale_tenths.clamp(10, 15) - 10);
    let sc = [1.0_f64, 1.1, 1.2, 1.3, 1.4, 1.5][idx];
    let add = serde_json::to_string(&json!({"context_texts": ctx})).map_err(enc)?;
    let ap = json!({"format":"pcm","sample_rate":TTS_SAMPLE_RATE_HZ,"speech_rate":c.speech_rate,
        "loudness_rate":c.loudness_rate,"emotion_scale":sc,"enable_subtitle":false});
    let rp = json!({"text": c.text, "speaker": s, "additions": add, "audio_params": ap});
    let pay = json!({"user": {"uid": "hexagon-local"}, "req_params": rp});
    let body = serde_json::to_vec(&pay).map_err(enc)?;
    let w = [TtsWire::V2Chunked, TtsWire::V2Sse][usize::from(c.mode == TtsStreamMode::Sse)];
    Ok((url, body, w))
}
pub(super) fn apply_v3_headers(
    r: RequestBuilder,
    a: &SpeechAuth,
    id: &str,
) -> SpeechResult<RequestBuilder> {
    let mut v = HeaderValue::from_str(v3_key(a)?).map_err(|_| err(Code::Unauthorized, "key"))?;
    v.set_sensitive(true);
    let r = r
        .header("x-api-key", v)
        .header(CONTENT_TYPE, "application/json");
    Ok(r.header("x-request-id", id))
}
pub(super) fn classify_v3_error(st: Option<u16>, ec: Option<&str>, b: &str) -> SpeechError {
    const MM: &str = "Seed-TTS 3.0 voice or model not found/granted; check *_v3_uranus_bigtts or switch to seed-tts-2.0";
    let lo = format!("{} {b}", ec.unwrap_or("")).to_ascii_lowercase();
    let any = |ks: &[&str]| ks.iter().any(|k| lo.contains(k));
    let m1 = any(&[
        "voice_access_denied",
        "model_access_denied",
        "invalid_voice_id",
        "unsupported_model",
        "not_found",
    ]);
    let m2 = any(&["45000030", "requested resource not granted"]);
    let mm = st == Some(404) || m1 || m2 || lo.contains("resource id is mismatched");
    let a1 = st == Some(401) || (st == Some(403) && !mm);
    let a2 = any(&["authentication_error", "authorization_error"]);
    let auth = a1 || a2 || any(&["unauthorized", "invalid_api_key"]);
    let rate = st == Some(429) || any(&["rate_limit", "too many", "quota"]);
    let down = st.is_some_and(|s| s >= 500) || any(&["internal_error", "service_unavailable"]);
    let (code, msg) = match (mm, auth, rate, down) {
        (true, ..) => (Code::ResourceSpeakerMismatch, MM),
        (_, true, ..) => (Code::Unauthorized, "Seed-TTS 3.0 rejected credentials"),
        (_, _, true, _) => (Code::RateLimited, "Seed-TTS 3.0 rate limit exceeded"),
        (_, _, _, true) => (Code::UpstreamUnavailable, "Seed-TTS 3.0 unavailable"),
        _ => (Code::InvalidResponse, "Seed-TTS 3.0 rejected request"),
    };
    SpeechError::new(code, st, msg)
}
pub(super) fn feed_v3_line(
    t: &str,
    out: (&mut VecDeque<u8>, &mut usize, &mut bool),
) -> SpeechResult<bool> {
    let (pcm, total, eof) = out;
    if t.is_empty() {
        return Ok(false);
    }
    let v: Value = serde_json::from_str(t).map_err(|_| err(Code::InvalidResponse, "bad JSON"))?;
    match v["event"].as_str() {
        Some("ready" | "alignment") => Ok(false),
        Some("audio") => {
            let b64 = v["audio"].as_str();
            let b64 = b64.ok_or_else(|| err(Code::InvalidResponse, "missing audio"))?;
            if !b64.is_empty() {
                let bytes = base64_decode(b64, MAX_TTS_PCM_BYTES.saturating_sub(*total))?;
                *total = total.saturating_add(bytes.len());
                pcm.extend(bytes);
            }
            Ok(false)
        }
        Some("final") => {
            *eof = true;
            Ok(true)
        }
        Some("error") => {
            let e = v.get("error").filter(|x| x.is_object()).unwrap_or(&v);
            let et = e["type"].as_str().unwrap_or("");
            let ec = e["code"].as_str().map(str::to_owned);
            let ec = ec.or_else(|| e["code"].as_i64().map(|n| n.to_string()));
            let diag = format!("{et} {}", e["message"].as_str().unwrap_or(""));
            Err(classify_v3_error(None, ec.as_deref(), &diag))
        }
        _ => Err(err(Code::InvalidResponse, "unexpected Seed-TTS 3.0 event")),
    }
}
