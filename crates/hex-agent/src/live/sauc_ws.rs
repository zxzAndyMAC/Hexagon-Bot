#![forbid(unsafe_code)]
//! Zero-dependency RFC 6455 client & Volcengine SAUC v1 uncompressed (`comp=0`) WS ASR transport.
//! Reuses `live/network.rs` TLS/proxy/SSRF guards via `reqwest::Response::upgrade()`.

use super::speech_http::{
    SpeechAuth, SpeechDiagnosticCode as Code, SpeechError, SpeechResult, base64_encode, ensure,
    err, up_err,
};
use super::tts_http::{api_status, apply_volc_headers, classify_volc_error, read_cap};
use super::{TurnCancel, network};
use hex_core::{validate_language_hint, validate_wav_16k_mono_pcm};
use reqwest::{Response, Url, header::HeaderValue};
use serde_json::{Value, json};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::time::{Duration, Instant, sleep_until};

pub const MAX_SAUC_FRAME_BYTES: usize = 1024 * 1024;
const SAUC_PCM_CHUNK_BYTES: usize = 6_400;
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

enum WsMsg {
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Close,
}
/// Computes RFC 6455 `Sec-WebSocket-Accept` using pure safe FIPS 180-4 SHA-1.
pub fn ws_accept_key(sec_ws_key: &str) -> String {
    base64_encode(&sha1(&[sec_ws_key.as_bytes(), WS_GUID.as_bytes()].concat()))
}
fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}
fn hdr<'a>(r: &'a Response, k: &str) -> Option<&'a str> {
    r.headers().get(k)?.to_str().ok()
}
fn rand_u64() -> u64 {
    static CTR: AtomicU64 = AtomicU64::new(1);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(CTR.fetch_add(1, Ordering::Relaxed));
    h.finish()
}
fn sha1(msg: &[u8]) -> [u8; 20] {
    let mut h = [
        0x6745_2301u32,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut buf = [msg, &[0x80]].concat();
    buf.resize((buf.len() + 8).next_multiple_of(64) - 8, 0);
    buf.extend_from_slice(&((msg.len() as u64).wrapping_mul(8)).to_be_bytes());
    for blk in buf.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (dst, &c) in w[..16].iter_mut().zip(blk.as_chunks::<4>().0) {
            *dst = u32::from_be_bytes(c);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                1 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                2 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f);
            let t = t.wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            (a, b, c, d, e) = (t, a, b.rotate_left(30), c, d);
        }
        for (hi, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *hi = hi.wrapping_add(v);
        }
    }
    let mut out = [0u8; 20];
    for (d, w) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *d = w.to_be_bytes();
    }
    out
}
fn sauc_frame(mtype_flags: u8, ser_comp: u8, payload: &[u8]) -> SpeechResult<Vec<u8>> {
    ensure!(payload.len() <= MAX_SAUC_FRAME_BYTES - 8 => Code::PayloadTooLarge; "SAUC > 1 MiB");
    let hdr = [0x11, mtype_flags, ser_comp, 0x00];
    Ok([&hdr[..], &(payload.len() as u32).to_be_bytes(), payload].concat())
}
fn build_init_frame(language: Option<&str>, words: &[String]) -> SpeechResult<Vec<u8>> {
    let enc = |_| err(Code::InvalidResponse, "SAUC JSON encode failed");
    let mut audio = json!({"format":"pcm","codec":"raw","rate":16000,"bits":16,"channel":1});
    if let Some(raw) = language {
        let v = validate_language_hint(raw).map_err(|_| err(Code::InvalidResponse, "bad lang"))?;
        if v.eq_ignore_ascii_case("zh") || v.eq_ignore_ascii_case("zh-CN") {
            audio["language"] = Value::String("zh-CN".to_owned());
        }
    }
    let mut req = json!({"model_name":"bigmodel","show_utterances":true,"result_type":"full"});
    if !words.is_empty() {
        let hw: Vec<_> = words.iter().map(|w| json!({"word": w})).collect();
        req["corpus"] =
            json!({"context": serde_json::to_string(&json!({"hotwords": hw})).map_err(enc)?});
    }
    let body = serde_json::to_vec(&json!({"audio": audio, "request": req})).map_err(enc)?;
    sauc_frame(0x10, 0x10, &body)
}
fn decode_sauc_frame(raw: &[u8], last_seq: &mut i64) -> SpeechResult<Option<String>> {
    let bad = |m| err(Code::InvalidResponse, m);
    let ok = (8..=MAX_SAUC_FRAME_BYTES).contains(&raw.len()) && raw[0] == 0x11 && raw[3] == 0x00;
    ensure!(ok => Code::InvalidResponse; "bad SAUC header");
    let (mtype, flags) = (raw[1] >> 4, raw[1] & 0x0f);
    if mtype == 0x0f {
        ensure!(raw.len() >= 12 => Code::InvalidResponse; "short SAUC error");
        let (code, mlen) = (be32(&raw[4..]), be32(&raw[8..]) as usize);
        let end = 12usize.saturating_add(mlen);
        let msg = raw.get(12..end).filter(|_| mlen <= 16_384);
        let txt = String::from_utf8_lossy(msg.ok_or_else(|| bad("err len"))?);
        return Err(classify_volc_error(None, Some(&code.to_string()), &txt));
    }
    let (ser, comp, term) = (raw[2] >> 4, raw[2] & 0x0f, (flags & 2) != 0);
    ensure!(mtype == 9 && flags <= 3 && comp == 0 && ser == 1 => Code::InvalidResponse; "SAUC");
    let mut off = 4usize;
    if (flags & 1) != 0 {
        ensure!(raw.len() >= 12 => Code::InvalidResponse; "short SAUC seq");
        let s = i64::from(be32(&raw[4..]) as i32);
        let seq = if term && s < 0 { -s } else { s };
        ensure!(seq > *last_seq => Code::InvalidResponse; "out-of-order SAUC seq");
        (*last_seq, off) = (seq, 8);
    }
    ensure!(be32(&raw[off..]) as usize == raw.len() - off - 4 => Code::InvalidResponse; "len");
    let payload = &raw[off + 4..];
    if payload.is_empty() && !term {
        return Ok(None);
    }
    let v: Value = serde_json::from_slice(payload).map_err(|_| bad("bad SAUC JSON"))?;
    let has_info = v.get("audio_info").is_some_and(Value::is_object);
    let res = match &v["result"] {
        Value::Null if !term => return Ok(None),
        Value::Null if has_info => return Ok(Some(String::new())),
        Value::Array(a) if a.is_empty() => return Ok(term.then(String::new)),
        Value::Array(a) if a.len() == 1 && a[0].is_object() => &a[0],
        Value::Object(_) => &v["result"],
        _ => return Err(bad("bad SAUC result")),
    };
    if !term {
        return Ok(None);
    }
    match (res.get("text"), res.get("utterances")) {
        (Some(Value::String(t)), _) => Ok(Some(t.clone())),
        (_, Some(Value::Array(u))) => {
            Ok(Some(u.iter().filter_map(|x| x["text"].as_str()).collect()))
        }
        (None, None) => Ok(Some(String::new())),
        _ => Err(bad("no text")),
    }
}
async fn write_ws<W: AsyncWrite + Unpin>(wr: &mut W, op: u8, payload: &[u8]) -> SpeechResult<()> {
    ensure!(payload.len() <= MAX_SAUC_FRAME_BYTES => Code::PayloadTooLarge; "WS frame > 1 MiB");
    let (mask, n) = (rand_u64().to_ne_bytes(), payload.len());
    let mut f = Vec::with_capacity(14 + n);
    f.push(0x80 | (op & 0x0f));
    match n {
        0..=125 => f.push(0x80 | (n as u8)),
        126..=65_535 => f.extend_from_slice(&[0xfe, (n >> 8) as u8, n as u8]),
        _ => f.extend_from_slice(&[&[0xff][..], &(n as u64).to_be_bytes()].concat()),
    }
    f.extend_from_slice(&mask[..4]);
    f.extend(payload.iter().enumerate().map(|(i, &b)| b ^ mask[i & 3]));
    wr.write_all(&f).await.map_err(up_err)?;
    wr.flush().await.map_err(up_err)
}
async fn read_ws<R: AsyncRead + Unpin>(rd: &mut R, f: &mut Option<Vec<u8>>) -> SpeechResult<WsMsg> {
    loop {
        let mut h = [0u8; 2];
        rd.read_exact(&mut h).await.map_err(up_err)?;
        let (fin, op, len7) = ((h[0] & 0x80) != 0, h[0] & 0x0f, h[1] & 0x7f);
        ensure!(h[0] & 0x70 == 0 && h[1] & 0x80 == 0 => Code::InvalidResponse; "bad WS flags");
        let len = match len7 {
            0..=125 => usize::from(len7),
            126 => usize::from(rd.read_u16().await.map_err(up_err)?),
            _ => usize::try_from(rd.read_u64().await.map_err(up_err)?).unwrap_or(usize::MAX),
        };
        ensure!(len <= MAX_SAUC_FRAME_BYTES => Code::PayloadTooLarge; "WS frame > 1 MiB");
        ensure!(op < 0x8 || (fin && len <= 125) => Code::InvalidResponse; "bad WS control");
        let mut data = vec![0u8; len];
        rd.read_exact(&mut data).await.map_err(up_err)?;
        match op {
            0x9 => return Ok(WsMsg::Ping(data)),
            0xA => continue,
            0x8 => return Ok(WsMsg::Close),
            0x2 if f.is_none() && fin => return Ok(WsMsg::Binary(data)),
            0x2 if f.is_none() => *f = Some(data),
            0x0 => {
                let buf = f
                    .as_mut()
                    .ok_or_else(|| err(Code::InvalidResponse, "stray"))?;
                let tot = buf.len().saturating_add(data.len());
                ensure!(tot <= MAX_SAUC_FRAME_BYTES => Code::PayloadTooLarge; "WS > 1 MiB");
                buf.extend_from_slice(&data);
                if fin {
                    return Ok(WsMsg::Binary(f.take().unwrap_or_default()));
                }
            }
            _ => return Err(err(Code::InvalidResponse, "unsupported WS opcode")),
        }
    }
}
async fn ctrl<W: AsyncWrite + Unpin>(wr: &mut W, cmd: Option<Vec<u8>>) -> SpeechResult<bool> {
    if let Some(p) = cmd {
        write_ws(wr, 0xA, &p).await.map(|()| false)
    } else {
        let _ = write_ws(wr, 0x8, &[]).await;
        Ok(true)
    }
}
pub(super) async fn transcribe_pcm_sauc(
    (raw, res_id, req_id, language, words): (&str, &str, &str, Option<&str>, &[String]),
    auth: &SpeechAuth,
    wav: &[u8],
    cancel: &TurnCancel,
    timeout: Duration,
) -> SpeechResult<String> {
    let w = validate_wav_16k_mono_pcm(wav).map_err(|_| err(Code::InvalidResponse, "bad WAV"))?;
    let pcm = &wav[w.data_offset..w.data_offset + w.data_len];
    let norm = raw.strip_prefix("wss://").map(|r| format!("https://{r}"));
    let norm = norm.or_else(|| raw.strip_prefix("ws://").map(|r| format!("http://{r}")));
    let u = norm.as_deref().unwrap_or(raw);
    let url = Url::parse(u).map_err(|_| err(Code::InvalidResponse, "bad SAUC URL"))?;
    let init = build_init_frame(language, words)?;
    let ws_key = base64_encode(&[rand_u64().to_ne_bytes(), rand_u64().to_ne_bytes()].concat());
    let (expect_ac, deadline) = (ws_accept_key(&ws_key), Instant::now() + timeout);
    let session = async {
        let cli = network::http_client(&url).await.map_err(up_err)?;
        let h = ("x-api-app-key", res_id, req_id, Some(-1));
        let req = apply_volc_headers(cli.get(url), auth, h)?
            .header("x-api-connect-id", req_id)
            .header("connection", "Upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", &ws_key);
        let mut r = req.send().await.map_err(up_err)?;
        let st = r.status().as_u16();
        if st != 101 {
            let (code, hm) = (
                api_status(&r),
                hdr(&r, "x-api-message").unwrap_or("").to_owned(),
            );
            let eb = read_cap(&mut r, 16_384, None).await.unwrap_or_default();
            let diag = format!("{hm} {}", String::from_utf8_lossy(&eb));
            return Err(classify_volc_error(Some(st), code.as_deref(), &diag));
        }
        let has_upg = |v: &HeaderValue| {
            let is_upg = |t: &str| t.trim().eq_ignore_ascii_case("upgrade");
            v.to_str().is_ok_and(|s| s.split(',').any(is_upg))
        };
        let ok = hdr(&r, "upgrade").is_some_and(|v| v.trim().eq_ignore_ascii_case("websocket"))
            && r.headers().get_all("connection").iter().any(has_upg)
            && hdr(&r, "sec-websocket-accept") == Some(expect_ac.as_str());
        ensure!(ok => Code::InvalidResponse; "bad WebSocket handshake");
        let (mut rd, mut wr) = tokio::io::split(r.upgrade().await.map_err(up_err)?);
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<Option<Vec<u8>>>(8);
        let writer = async move {
            write_ws(&mut wr, 0x2, &init).await?;
            for chunk in pcm.chunks(SAUC_PCM_CHUNK_BYTES) {
                while let Ok(c) = cmd_rx.try_recv() {
                    if ctrl(&mut wr, c).await? {
                        return Ok(true);
                    }
                }
                write_ws(&mut wr, 0x2, &sauc_frame(0x20, 0x00, chunk)?).await?;
            }
            write_ws(&mut wr, 0x2, &sauc_frame(0x22, 0x00, &[])?).await?;
            while let Some(c) = cmd_rx.recv().await {
                if ctrl(&mut wr, c).await? {
                    return Ok(true);
                }
            }
            Ok::<bool, SpeechError>(false)
        };
        let reader = async move {
            let (mut frag, mut last_seq) = (None, 0i64);
            loop {
                match read_ws(&mut rd, &mut frag).await? {
                    WsMsg::Ping(p) => drop(cmd_tx.send(Some(p)).await),
                    WsMsg::Close => {
                        let _ = cmd_tx.send(None).await;
                        cmd_tx.closed().await;
                        return Err(err(Code::UpstreamUnavailable, "SAUC closed"));
                    }
                    WsMsg::Binary(raw) => {
                        if let Some(txt) = decode_sauc_frame(&raw, &mut last_seq)? {
                            return Ok(txt);
                        }
                    }
                }
            }
        };
        let (mut writer, mut reader) = (std::pin::pin!(writer), std::pin::pin!(reader));
        let mut w_done = false;
        loop {
            tokio::select! {
                r = &mut reader => return r,
                w = &mut writer, if !w_done => {
                    w_done = true;
                    if matches!(w, Ok(true)) {
                        return Err(err(Code::UpstreamUnavailable, "SAUC closed"));
                    }
                }
            }
        }
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(err(Code::Cancelled, "STT cancelled")),
        () = sleep_until(deadline) => Err(err(Code::UpstreamUnavailable, "STT timed out")),
        res = session => res,
    }
}
