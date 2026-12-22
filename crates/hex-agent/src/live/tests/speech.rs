//! Loopback mock HTTP & security tests for Stage 1C (`speech_http` + `tts_http`).

use crate::live::{
    TurnCancel,
    sauc_ws::ws_accept_key,
    speech_http::{
        CloudSttProvider, DOUBAO_ASR_FLASH_MAX_DURATION_MS, DoubaoAsrResourceId, HttpSttSession,
        MAX_STT_TRANSCRIPT_BYTES, MAX_VOICE_AUDIO_BYTES, SpeechAuth, SpeechDiagnosticCode as Code,
        SpeechSecret, SttRequestConfig, SttSession, reject_iam_env_mixup, transcribe_wav,
    },
    tts_http::{
        DEFAULT_SEED_TTS_30_VOICE_ID, DoubaoTtsResourceId, DoubaoTtsSessionPool, DoubaoTtsStream,
        MAX_TTS_CHUNK_BYTES, MAX_TTS_LINE_BYTES, MAX_TTS_PCM_BYTES, TTS_SAMPLE_RATE_HZ,
        TtsPcmChunk, TtsRequestConfig, TtsStream, TtsStreamMode,
    },
};
use hex_core::{SecretRedactor, UuidV7, encode_pcm16_mono_wav};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    str::FromStr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

type Check = std::result::Result<(), Box<dyn std::error::Error>>;

fn test_b64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for c in input.chunks(3) {
        let (b1, b2) = (c.get(1).copied(), c.get(2).copied());
        let n = (u32::from(c[0]) << 16)
            | (u32::from(b1.unwrap_or(0)) << 8)
            | u32::from(b2.unwrap_or(0));
        let ch = |s: u32| char::from(T[((n >> s) & 0x3F) as usize]);
        out.extend([
            ch(18),
            ch(12),
            b1.map_or('=', |_| ch(6)),
            b2.map_or('=', |_| ch(0)),
        ]);
    }
    out
}

async fn read_http_req(stream: &mut TcpStream) -> std::io::Result<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end = loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "eof before headers",
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 64 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "oversized headers",
            ));
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let cl = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    let mut body = buf[head_end..].to_vec();
    while body.len() < cl {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(cl);
    Ok((head, body))
}

async fn write_chunk(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    stream
        .write_all(format!("{:x}\r\n", data.len()).as_bytes())
        .await?;
    stream.write_all(data).await?;
    stream.write_all(b"\r\n").await?;
    stream.flush().await
}

fn spawn_tts_collect(
    cfg: TtsRequestConfig,
    auth: SpeechAuth,
    red: SecretRedactor,
    cancel: TurnCancel,
) -> tokio::sync::oneshot::Receiver<Result<Vec<TtsPcmChunk>, crate::live::speech_http::SpeechError>>
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let out = (|| {
            let mut stream = DoubaoTtsStream::open(cfg, auth, red, &cancel)?;
            let mut chunks = Vec::new();
            while let Some(c) = stream.next_chunk(&cancel)? {
                chunks.push(c);
            }
            assert!(stream.next_chunk(&cancel)?.is_none());
            Ok(chunks)
        })();
        let _ = tx.send(out);
    });
    rx
}

#[tokio::test]
async fn doubao_tts_chunked_and_sse_streaming_and_params() -> Check {
    // 1. Chunked NDJSON with split JSON frame, odd-byte carry across frames, and > 24 KiB PCM
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr: SocketAddr = listener.local_addr()?;
    let part_a: Vec<u8> = (0u8..5).collect(); // odd length (5 bytes)
    let part_b: Vec<u8> = (0..(MAX_TTS_CHUNK_BYTES + 1001))
        .map(|i| (i % 251) as u8)
        .collect();
    let mut expected_pcm = Vec::with_capacity(part_a.len() + part_b.len());
    expected_pcm.extend_from_slice(&part_a);
    expected_pcm.extend_from_slice(&part_b);
    let f1 = format!("{{\"code\":0,\"data\":\"{}\"}}\n", test_b64(&part_a));
    let f2 = format!(
        "{{\"code\":0,\"data\":\"{}\"}}\n{{\"code\":20000000}}\n",
        test_b64(&part_b)
    );
    let srv = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await?;
        let (head, body) = read_http_req(&mut peer).await?;
        peer.write_all(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: application/json\r\n\r\n",
        )
        .await?;
        // Split f1 right in the middle of the JSON object across two HTTP chunks
        let mid = f1.len() / 2;
        write_chunk(&mut peer, &f1.as_bytes()[..mid]).await?;
        write_chunk(&mut peer, &f1.as_bytes()[mid..]).await?;
        write_chunk(&mut peer, f2.as_bytes()).await?;
        peer.write_all(b"0\r\n\r\n").await?;
        Ok::<_, std::io::Error>((head, body))
    });
    let mut cfg = TtsRequestConfig::new(
        DoubaoTtsResourceId::SeedTts20,
        "zh_female_vv_uranus_bigtts",
        "你好，欢迎进入语音面试。",
    );
    cfg.speech_rate = 15;
    cfg.loudness_rate = -10;
    cfg.emotion_scale_tenths = 99; // clamped to 15 => 1.5
    cfg.context_texts = vec!["语气\"温和\"\n简洁".into(), "控制语速".into()];
    cfg = cfg.with_loopback_endpoint(addr)?;
    let auth = SpeechAuth::ApiKey(SpeechSecret::new("synthetic-tts-key-01".into())?);
    let chunks =
        spawn_tts_collect(cfg, auth, SecretRedactor::new(), TurnCancel::default()).await??;
    let (head, body) = srv.await??;
    let lo_head = head.to_ascii_lowercase();
    assert!(head.starts_with("POST /api/v3/tts/unidirectional HTTP/1.1"));
    assert!(lo_head.contains("x-api-key: synthetic-tts-key-01"));
    assert!(lo_head.contains("x-api-resource-id: seed-tts-2.0"));
    let req_id = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("x-api-request-id")
                .then(|| v.trim().to_owned())
        })
        .ok_or("missing x-api-request-id")?;
    assert!(UuidV7::from_str(&req_id).is_ok());
    let req_json: Value = serde_json::from_slice(&body)?;
    assert_eq!(req_json["req_params"]["audio_params"]["format"], "pcm");
    assert_eq!(
        req_json["req_params"]["audio_params"]["sample_rate"],
        TTS_SAMPLE_RATE_HZ
    );
    assert_eq!(req_json["req_params"]["audio_params"]["speech_rate"], 15);
    assert_eq!(req_json["req_params"]["audio_params"]["loudness_rate"], -10);
    assert_eq!(req_json["req_params"]["audio_params"]["emotion_scale"], 1.5);
    assert_eq!(
        req_json["req_params"]["audio_params"]["enable_subtitle"],
        json!(false)
    );
    let additions_str = req_json["req_params"]["additions"]
        .as_str()
        .ok_or("missing additions")?;
    let additions: Value = serde_json::from_str(additions_str)?;
    assert_eq!(
        additions["context_texts"],
        json!(["语气\"温和\"\n简洁", "控制语速"])
    );
    assert!(chunks.len() >= 2);
    let mut got_pcm = Vec::new();
    for (idx, c) in chunks.iter().enumerate() {
        assert_eq!(c.sample_rate, TTS_SAMPLE_RATE_HZ);
        assert_eq!(c.seq, idx as u64);
        assert!(c.pcm_le16.len() <= MAX_TTS_CHUNK_BYTES);
        assert!(c.pcm_le16.len().is_multiple_of(2));
        assert_eq!(c.is_final, idx + 1 == chunks.len());
        got_pcm.extend_from_slice(&c.pcm_le16);
    }
    assert_eq!(got_pcm, expected_pcm);

    // 2. SSE mode + calm_mode + dual-key AppAccessKey headers
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let sse_pcm = vec![0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66];
    let sse_payload = format!(
        ": keepalive\nevent: message\ndata: {{\"code\":0,\"data\":\"{}\"}}\n\ndata: [DONE]\n\n",
        test_b64(&sse_pcm),
    );
    let srv = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await?;
        let (head, body) = read_http_req(&mut peer).await?;
        peer.write_all(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/event-stream\r\n\r\n",
        )
        .await?;
        write_chunk(&mut peer, sse_payload.as_bytes()).await?;
        peer.write_all(b"0\r\n\r\n").await?;
        Ok::<_, std::io::Error>((head, body))
    });
    let mut cfg = TtsRequestConfig::new(DoubaoTtsResourceId::SeedTts20, "spk-20", "冷静测试");
    cfg.mode = TtsStreamMode::Sse;
    cfg.emotion_scale_tenths = 15;
    cfg.context_texts = vec!["should-be-cleared-in-calm-mode".into()];
    cfg.calm_mode = true;
    cfg = cfg.with_loopback_endpoint(addr)?;
    let auth = SpeechAuth::AppAccessKey {
        app_key: SpeechSecret::new("app-id-123".into())?,
        access_key: SpeechSecret::new("access-tok-456".into())?,
    };
    let chunks =
        spawn_tts_collect(cfg, auth, SecretRedactor::new(), TurnCancel::default()).await??;
    let (head, body) = srv.await??;
    let lo_head = head.to_ascii_lowercase();
    assert!(head.starts_with("POST /api/v3/tts/unidirectional/sse HTTP/1.1"));
    assert!(lo_head.contains("accept: text/event-stream"));
    assert!(lo_head.contains("x-api-app-id: app-id-123"));
    assert!(lo_head.contains("x-api-access-key: access-tok-456"));
    assert!(lo_head.contains("x-api-resource-id: seed-tts-2.0"));
    let req_json: Value = serde_json::from_slice(&body)?;
    assert_eq!(req_json["req_params"]["audio_params"]["emotion_scale"], 1.0);
    let add_s = req_json["req_params"]["additions"]
        .as_str()
        .ok_or("missing additions")?;
    assert_eq!(
        serde_json::from_str::<Value>(add_s)?["context_texts"],
        json!([])
    );
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].pcm_le16, sse_pcm);
    Ok(())
}

#[tokio::test]
async fn doubao_tts_immediate_cancel_on_turn_cancel_method_and_drop() -> Check {
    let first_frame = format!(
        "{{\"event\":\"ready\"}}\n{{\"event\":\"audio\",\"audio\":\"{}\"}}\n",
        test_b64(&[1, 2, 3, 4])
    );
    for mode in 0..3 {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let frame = first_frame.clone();
        let (eof_tx, eof_rx) = tokio::sync::oneshot::channel();
        let srv = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await?;
            let _ = read_http_req(&mut peer).await?;
            peer.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n",
            )
            .await?;
            write_chunk(&mut peer, frame.as_bytes()).await?;
            // Stall forever until client closes socket
            let mut probe = [0u8; 16];
            let closed = tokio::time::timeout(Duration::from_secs(3), peer.read(&mut probe)).await;
            let _ = eof_tx.send(matches!(closed, Ok(Ok(0)) | Ok(Err(_))));
            Ok::<_, std::io::Error>(())
        });
        let cfg = TtsRequestConfig::new(
            DoubaoTtsResourceId::SeedTts30,
            DEFAULT_SEED_TTS_30_VOICE_ID,
            "stall",
        )
        .with_loopback_endpoint(addr)?;
        let auth = SpeechAuth::ApiKey(SpeechSecret::new("k-cancel".into())?);
        let cancel = TurnCancel::default();
        let cancel_bg = cancel.clone();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        if mode == 0 {
            tokio::spawn(async move {
                let _ = ready_rx.await;
                tokio::time::sleep(Duration::from_millis(30)).await;
                cancel_bg.cancel();
            });
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let res = (|| -> std::result::Result<(), String> {
                let mut s = DoubaoTtsStream::open(cfg, auth, SecretRedactor::new(), &cancel)
                    .map_err(|e| format!("{e:?}"))?;
                let c0 = s.next_chunk(&cancel).map_err(|e| format!("{e:?}"))?;
                if c0.is_none() {
                    return Err("expected chunk 0".into());
                }
                let _ = ready_tx.send(());
                match mode {
                    0 => {
                        let e = s.next_chunk(&cancel).err().ok_or("expected cancel err")?;
                        if e.code != Code::Cancelled {
                            return Err(format!("wrong code: {e:?}"));
                        }
                    }
                    1 => {
                        s.cancel();
                        let e = s.next_chunk(&cancel).err().ok_or("expected cancel err")?;
                        if e.code != Code::Cancelled {
                            return Err(format!("wrong code: {e:?}"));
                        }
                    }
                    _ => drop(s),
                }
                Ok(())
            })();
            let _ = tx.send(res);
        });
        let worker_res = tokio::time::timeout(Duration::from_secs(3), rx).await??;
        assert!(
            worker_res.is_ok(),
            "cancel mode {mode} failed: {worker_res:?}"
        );
        assert!(
            eof_rx.await?,
            "server did not observe prompt close in mode {mode}"
        );
        srv.await??;
    }
    Ok(())
}

#[tokio::test]
async fn doubao_tts_mismatch_bounds_and_redactor_fail_closed() -> Check {
    assert_eq!(
        DoubaoTtsResourceId::parse("seed-tts-3.0"),
        Some(DoubaoTtsResourceId::SeedTts30)
    );
    assert_eq!(
        DoubaoTtsResourceId::parse("seed-tts-2.0"),
        Some(DoubaoTtsResourceId::SeedTts20)
    );
    assert_eq!(
        DoubaoTtsResourceId::parse("seed-tts-1.0"),
        Some(DoubaoTtsResourceId::SeedTts10)
    );
    assert_eq!(
        DoubaoTtsResourceId::parse("seed-icl-2.0"),
        Some(DoubaoTtsResourceId::SeedIcl20)
    );
    assert_eq!(DoubaoTtsResourceId::parse("unknown-tts"), None);

    // SecretRedactor blocks secret in text & context_texts before any network I/O
    let mut red = SecretRedactor::new();
    red.register_canary("CANARY-VOICE-99");
    let auth = SpeechAuth::ApiKey(SpeechSecret::new("my-active-tts-secret".into())?);
    for (txt, ctx) in [
        ("token sk-1234567890abcdefghijklmnop", vec![]),
        ("contains CANARY-VOICE-99 inside", vec![]),
        ("leaks my-active-tts-secret here", vec![]),
        ("clean text", vec!["ctx with CANARY-VOICE-99".to_owned()]),
    ] {
        let mut cfg = TtsRequestConfig::new(DoubaoTtsResourceId::SeedTts30, "spk", txt);
        cfg.context_texts = ctx;
        let err = spawn_tts_collect(cfg, auth.clone(), red.clone(), TurnCancel::default())
            .await?
            .err()
            .ok_or("expected SecretRejected")?;
        assert_eq!(err.code, Code::SecretRejected);
    }

    // Rate validation
    let mut bad_rate = TtsRequestConfig::new(DoubaoTtsResourceId::SeedTts30, "spk", "ok");
    bad_rate.speech_rate = 101;
    let err = spawn_tts_collect(
        bad_rate,
        auth.clone(),
        SecretRedactor::new(),
        TurnCancel::default(),
    )
    .await?
    .err()
    .ok_or("expected invalid rate")?;
    assert_eq!(err.code, Code::InvalidResponse);

    // 3.0 vs 2.0 mismatch on HTTP 403 AND inside streaming NDJSON frame
    let mismatch_body = b"{\"code\":45000000,\"message\":\"resource ID is mismatched speaker\"}";
    let cases: [(String, Vec<u8>, Code); 5] = [
        (
            format!(
                "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\n\r\n",
                mismatch_body.len()
            ),
            mismatch_body.to_vec(),
            Code::ResourceSpeakerMismatch,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n".into(),
            b"{\"code\":45000000,\"message\":\"resource ID is mismatched with speaker\"}\n"
                .to_vec(),
            Code::ResourceSpeakerMismatch,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n".into(),
            format!(
                "{{\"code\":0,\"data\":\"{}\"}}\n{{\"code\":20000000}}\n",
                test_b64(&[1, 2, 3])
            )
            .into_bytes(),
            Code::InvalidResponse,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n".into(),
            vec![b'a'; MAX_TTS_LINE_BYTES + 16],
            Code::PayloadTooLarge,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n".into(),
            {
                let chunk_b64 = test_b64(&vec![0u8; 300_000]);
                let line = format!("{{\"code\":0,\"data\":\"{chunk_b64}\"}}\n");
                let reps = (MAX_TTS_PCM_BYTES / 300_000) + 2;
                line.repeat(reps).into_bytes()
            },
            Code::AudioTooLong,
        ),
    ];
    for (resp_hdr, resp_body, want_code) in cases {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await?;
            let _ = read_http_req(&mut peer).await?;
            let _ = peer.write_all(resp_hdr.as_bytes()).await;
            let _ = peer.write_all(&resp_body).await;
            Ok::<_, std::io::Error>(())
        });
        let cfg = TtsRequestConfig::new(DoubaoTtsResourceId::SeedTts20, "spk", "hello")
            .with_loopback_endpoint(addr)?;
        let err = spawn_tts_collect(
            cfg,
            auth.clone(),
            SecretRedactor::new(),
            TurnCancel::default(),
        )
        .await?
        .err()
        .ok_or("expected error")?;
        assert_eq!(err.code, want_code);
        if want_code == Code::ResourceSpeakerMismatch {
            assert!(err.message.contains("seed-tts-2.0"));
        }
        srv.await??;
    }
    Ok(())
}

#[tokio::test]
async fn doubao_asr_flash_session_headers_hotwords_and_errors() -> Check {
    // IAM AK/SK mix-up guard
    assert_eq!(
        SpeechSecret::new("AKLTfakeiamkey123".into())
            .err()
            .map(|e| e.code),
        Some(Code::InvalidIamCredentials)
    );
    assert_eq!(
        SpeechSecret::new("AKTPfakeiamkey123".into())
            .err()
            .map(|e| e.code),
        Some(Code::InvalidIamCredentials)
    );
    assert_eq!(
        reject_iam_env_mixup(None, Some("AKLT123"), Some("secret"))
            .err()
            .map(|e| e.code),
        Some(Code::InvalidIamCredentials)
    );
    assert!(reject_iam_env_mixup(Some("valid-speech-key"), None, None).is_ok());

    // HttpSttSession bounds: odd alignment, 10 MiB overflow, cancel
    let cfg = SttRequestConfig::new(CloudSttProvider::DoubaoAsr(DoubaoAsrResourceId::AucTurbo));
    let auth = SpeechAuth::ApiKey(SpeechSecret::new("asr-key-01".into())?);
    let mut sess = HttpSttSession::new(cfg.clone(), auth.clone(), SecretRedactor::new());
    assert_eq!(
        sess.push_pcm_16k_mono(&[1, 2, 3]).err().map(|e| e.code),
        Some(Code::InvalidResponse)
    );
    assert_eq!(
        sess.push_pcm_16k_mono(&vec![0u8; MAX_VOICE_AUDIO_BYTES])
            .err()
            .map(|e| e.code),
        Some(Code::PayloadTooLarge)
    );
    sess.cancel();
    assert_eq!(
        sess.push_pcm_16k_mono(&[0, 0]).err().map(|e| e.code),
        Some(Code::Cancelled)
    );

    // > 60s WAV rejected locally for Doubao ASR Flash
    let over_60s_wav = encode_pcm16_mono_wav(&vec![0u8; 32_000 * 61])?;
    assert_eq!(DOUBAO_ASR_FLASH_MAX_DURATION_MS, 60_000);
    let err = transcribe_wav(
        &cfg,
        &auth,
        &over_60s_wav,
        &TurnCancel::default(),
        &SecretRedactor::new(),
    )
    .await
    .err()
    .ok_or("expected AudioTooLong")?;
    assert_eq!(err.code, Code::AudioTooLong);

    // Full HttpSttSession loopback round-trip + hotwords + redaction + 16 KiB UTF-8 truncation
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let long_utf8 = format!(
        "prefix asr-key-01 CANARY-ASR-77 {}",
        "中".repeat((MAX_STT_TRANSCRIPT_BYTES / 3) + 50)
    );
    let resp_json = serde_json::to_vec(&json!({"result": {"text": long_utf8}}))?;
    let srv = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await?;
        let (head, body) = read_http_req(&mut peer).await?;
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nX-Api-Status-Code: 20000000\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            resp_json.len()
        );
        peer.write_all(hdr.as_bytes()).await?;
        peer.write_all(&resp_json).await?;
        Ok::<_, std::io::Error>((head, body))
    });
    let mut cfg = SttRequestConfig::new(CloudSttProvider::DoubaoAsr(DoubaoAsrResourceId::AucTurbo))
        .with_loopback_for_test(addr)?;
    cfg.hotwords = vec![
        "Hexagon".into(),
        "\"Quoted\"".into(),
        "CANARY-ASR-77".into(),
        "asr-key-01".into(),
        "bad\nctrl".into(),
    ];
    let pcm = [0x10u8, 0x20].repeat(1600); // 100ms @ 16kHz LE16
    let expected_b64 = test_b64(&encode_pcm16_mono_wav(&pcm)?);
    let mut red = SecretRedactor::new();
    red.register_canary("CANARY-ASR-77");
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut s: Box<dyn SttSession> = Box::new(HttpSttSession::new(cfg, auth, red));
        let res = s
            .push_pcm_16k_mono(&pcm)
            .and_then(|()| s.finish(&TurnCancel::default()));
        let _ = tx.send(res);
    });
    let tr = rx.await??;
    let (head, body) = srv.await??;
    let lo_head = head.to_ascii_lowercase();
    assert!(head.starts_with("POST /api/v3/auc/bigmodel/recognize/flash HTTP/1.1"));
    assert!(lo_head.contains("x-api-key: asr-key-01"));
    assert!(lo_head.contains("x-api-resource-id: volc.bigasr.auc_turbo"));
    assert!(lo_head.contains("x-api-sequence: -1"));
    assert!(UuidV7::from_str(&tr.request_id).is_ok());
    let req_v: Value = serde_json::from_slice(&body)?;
    assert_eq!(req_v["audio"]["data"], expected_b64);
    let ctx_s = req_v["request"]["context"]
        .as_str()
        .ok_or("missing context")?;
    let ctx_v: Value = serde_json::from_str(ctx_s)?;
    let words: Vec<&str> = ctx_v["hotwords"]
        .as_array()
        .ok_or("missing hotwords")?
        .iter()
        .filter_map(|w| w["word"].as_str())
        .collect();
    assert!(words.contains(&"Hexagon"));
    assert!(words.contains(&"\"Quoted\""));
    assert!(
        !words
            .iter()
            .any(|w| w.contains("CANARY") || w.contains("asr-key-01") || w.contains('\n'))
    );
    assert!(tr.truncated);
    assert!(tr.text.len() <= MAX_STT_TRANSCRIPT_BYTES);
    assert!(!tr.text.contains("asr-key-01"));
    assert!(!tr.text.contains("CANARY-ASR-77"));
    assert_eq!(tr.duration_ms, Some(100));

    // Dual-key enterprise headers + silence 20000003 + HTTP 401/429/503 mapping
    for (status, api_code, body_s, want) in [
        ("200 OK", Some("20000003"), "{}", None),
        (
            "401 Unauthorized",
            None,
            "{\"message\":\"unauthorized\"}",
            Some(Code::Unauthorized),
        ),
        (
            "429 Too Many Requests",
            None,
            "{\"message\":\"rate limit\"}",
            Some(Code::RateLimited),
        ),
        (
            "503 Service Unavailable",
            None,
            "{\"message\":\"busy\"}",
            Some(Code::UpstreamUnavailable),
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await?;
            let (head, _) = read_http_req(&mut peer).await?;
            let code_hdr =
                api_code.map_or(String::new(), |c| format!("X-Api-Status-Code: {c}\r\n"));
            let resp = format!(
                "HTTP/1.1 {status}\r\n{code_hdr}Content-Length: {}\r\n\r\n{body_s}",
                body_s.len()
            );
            peer.write_all(resp.as_bytes()).await?;
            Ok::<_, std::io::Error>(head)
        });
        let cfg = SttRequestConfig::new(CloudSttProvider::DoubaoAsr(DoubaoAsrResourceId::AucTurbo))
            .with_loopback_for_test(addr)?;
        let dual = SpeechAuth::AppAccessKey {
            app_key: SpeechSecret::new("ent-app-99".into())?,
            access_key: SpeechSecret::new("ent-acc-88".into())?,
        };
        let wav = encode_pcm16_mono_wav(&[0u8; 640])?;
        let res = transcribe_wav(
            &cfg,
            &dual,
            &wav,
            &TurnCancel::default(),
            &SecretRedactor::new(),
        )
        .await;
        let head = srv.await??.to_ascii_lowercase();
        assert!(head.contains("x-api-app-key: ent-app-99"));
        assert!(head.contains("x-api-access-key: ent-acc-88"));
        match want {
            None => assert_eq!(res?.text, ""),
            Some(c) => assert_eq!(res.err().map(|e| e.code), Some(c)),
        }
    }
    Ok(())
}

#[tokio::test]
async fn openai_compatible_cloud_stt_multipart_and_redaction() -> Check {
    assert!(
        CloudSttProvider::Groq
            .endpoint_url()
            .starts_with("https://api.groq.com/")
    );
    assert!(
        CloudSttProvider::Bailian
            .endpoint_url()
            .starts_with("https://dashscope.aliyuncs.com/")
    );
    assert!(
        CloudSttProvider::OpenAi
            .endpoint_url()
            .starts_with("https://api.openai.com/")
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await?;
        let (head, body) = read_http_req(&mut peer).await?;
        let resp = b"{\"text\":\"hello bearer-secret-777 world\"}";
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            resp.len()
        );
        peer.write_all(hdr.as_bytes()).await?;
        peer.write_all(resp).await?;
        Ok::<_, std::io::Error>((head, body))
    });
    let mut cfg = SttRequestConfig::new(CloudSttProvider::Groq).with_loopback_for_test(addr)?;
    cfg.language = Some("zh".into());
    cfg.hotwords = vec!["Hexagon".into()];
    let auth = SpeechAuth::Bearer(SpeechSecret::new("bearer-secret-777".into())?);
    let wav = encode_pcm16_mono_wav(&[0x01, 0x02, 0x03, 0x04])?;
    let tr = transcribe_wav(
        &cfg,
        &auth,
        &wav,
        &TurnCancel::default(),
        &SecretRedactor::new(),
    )
    .await?;
    let (head, body) = srv.await??;
    let lo_head = head.to_ascii_lowercase();
    assert!(head.starts_with("POST /openai/v1/audio/transcriptions HTTP/1.1"));
    assert!(lo_head.contains("authorization: bearer bearer-secret-777"));
    assert!(lo_head.contains("content-type: multipart/form-data; boundary=hex-speech-"));
    let body_s = String::from_utf8_lossy(&body);
    assert!(body_s.contains("name=\"model\"\r\n\r\nwhisper-large-v3-turbo"));
    assert!(body_s.contains("name=\"language\"\r\n\r\nzh"));
    assert!(body_s.contains("name=\"prompt\"\r\n\r\nHexagon"));
    assert!(body_s.contains("filename=\"audio.wav\""));
    assert!(body.windows(wav.len()).any(|w| w == wav.as_slice()));
    assert!(!tr.text.contains("bearer-secret-777"));
    assert!(tr.text.contains("[REDACTED]"));
    Ok(())
}

#[tokio::test]
async fn zero_credential_leakage_in_debug_and_errors() -> Check {
    let s1 = SpeechSecret::new("ultra-secret-key-alpha".into())?;
    let s2 = SpeechSecret::new("ultra-secret-key-beta".into())?;
    let variants = [
        SpeechAuth::ApiKey(s1.clone()),
        SpeechAuth::AppAccessKey {
            app_key: s1.clone(),
            access_key: s2,
        },
        SpeechAuth::Bearer(s1.clone()),
    ];
    let s_dbg = format!("{s1:?}");
    assert!(s_dbg.contains("[REDACTED]") && !s_dbg.contains("ultra-secret-key-alpha"));
    for auth in &variants {
        let dbg = format!("{auth:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("ultra-secret-key-alpha"));
        assert!(!dbg.contains("ultra-secret-key-beta"));
    }
    // Upstream echoing secret in error body never leaks into SpeechError Display or Debug
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await?;
        let _ = read_http_req(&mut peer).await?;
        let body = b"{\"message\":\"bad key ultra-secret-key-alpha rejected\"}";
        let hdr = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        peer.write_all(hdr.as_bytes()).await?;
        peer.write_all(body).await?;
        Ok::<_, std::io::Error>(())
    });
    let cfg = SttRequestConfig::new(CloudSttProvider::DoubaoAsr(DoubaoAsrResourceId::AucTurbo))
        .with_loopback_for_test(addr)?;
    let wav = encode_pcm16_mono_wav(&[0u8; 640])?;
    let err = transcribe_wav(
        &cfg,
        &variants[0],
        &wav,
        &TurnCancel::default(),
        &SecretRedactor::new(),
    )
    .await
    .err()
    .ok_or("expected 401 error")?;
    srv.await??;
    assert_eq!(err.code, Code::Unauthorized);
    assert!(!format!("{err:?}").contains("ultra-secret-key-alpha"));
    assert!(!format!("{err}").contains("ultra-secret-key-alpha"));
    Ok(())
}

#[test]
#[ignore]
fn live_volc_speech_smoke_from_env() -> Check {
    let mut vars = std::collections::BTreeMap::<String, String>::new();
    if let Ok(path) = std::env::var("HEX_SPEECH_SMOKE_ENV_FILE") {
        let raw = std::fs::read_to_string(path)?;
        for line in raw.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let v = v.trim().trim_matches('"').trim_matches('\'');
                vars.insert(k.trim().to_owned(), v.to_owned());
            }
        }
    }
    let get = |k: &str| {
        std::env::var(k)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| vars.get(k).cloned())
    };
    let api_key = get("VOLC_SPEECH_API_KEY");
    reject_iam_env_mixup(
        api_key.as_deref(),
        get("VOLC_ACCESS_KEY_ID").as_deref(),
        get("VOLC_SECRET_ACCESS_KEY").as_deref(),
    )?;
    let auth = match (
        api_key,
        get("VOLC_SPEECH_APP_ID"),
        get("VOLC_SPEECH_ACCESS_KEY"),
    ) {
        (Some(k), _, _) => SpeechAuth::ApiKey(SpeechSecret::new(k)?),
        (None, Some(a), Some(b)) => SpeechAuth::AppAccessKey {
            app_key: SpeechSecret::new(a)?,
            access_key: SpeechSecret::new(b)?,
        },
        _ => {
            return Err(
                "set VOLC_SPEECH_API_KEY or VOLC_SPEECH_APP_ID+VOLC_SPEECH_ACCESS_KEY".into(),
            );
        }
    };
    let spk_v3 =
        get("VOLC_TEST_SPEAKER_ID").unwrap_or_else(|| DEFAULT_SEED_TTS_30_VOICE_ID.to_owned());
    let cancel = TurnCancel::default();
    if matches!(auth, SpeechAuth::ApiKey(_)) {
        let cfg3 = TtsRequestConfig::new(DoubaoTtsResourceId::SeedTts30, spk_v3, "语音测试");
        let mut s3 = DoubaoTtsStream::open(cfg3, auth.clone(), SecretRedactor::new(), &cancel)?;
        let mut n3 = 0usize;
        while let Some(c) = s3.next_chunk(&cancel)? {
            assert_eq!(c.sample_rate, TTS_SAMPLE_RATE_HZ);
            assert!(c.pcm_le16.len().is_multiple_of(2));
            n3 += c.pcm_le16.len();
        }
        assert!(n3 > 0);
    }
    let spk_v2 =
        get("VOLC_TEST_SPEAKER_ID_V2").unwrap_or_else(|| "zh_female_vv_uranus_bigtts".to_owned());
    let cfg2 = TtsRequestConfig::new(DoubaoTtsResourceId::SeedTts20, spk_v2, "语音测试");
    let mut s2 = DoubaoTtsStream::open(cfg2, auth.clone(), SecretRedactor::new(), &cancel)?;
    let mut n2 = 0usize;
    while let Some(c) = s2.next_chunk(&cancel)? {
        assert_eq!(c.sample_rate, TTS_SAMPLE_RATE_HZ);
        assert!(c.pcm_le16.len().is_multiple_of(2));
        n2 += c.pcm_le16.len();
    }
    assert!(n2 > 0);
    let asr_res = get("VOLC_SPEECH_ASR_RESOURCE_ID")
        .as_deref()
        .and_then(DoubaoAsrResourceId::parse)
        .unwrap_or(DoubaoAsrResourceId::SaucDuration);
    let asr_cfg = SttRequestConfig::new(CloudSttProvider::DoubaoAsr(asr_res));
    let mut sess = Box::new(HttpSttSession::new(asr_cfg, auth, SecretRedactor::new()));
    sess.push_pcm_16k_mono(&[0u8; 3200])?;
    let tr = sess.finish(&cancel)?;
    assert!(UuidV7::from_str(&tr.request_id).is_ok());
    Ok(())
}

async fn read_ws_client_frame(stream: &mut TcpStream) -> std::io::Result<(bool, u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    stream.read_exact(&mut h).await?;
    let fin = (h[0] & 0x80) != 0;
    let op = h[0] & 0x0f;
    let masked = (h[1] & 0x80) != 0;
    if !masked {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "client frame must be masked",
        ));
    }
    let len = match h[1] & 0x7f {
        n @ 0..=125 => usize::from(n),
        126 => usize::from(stream.read_u16().await?),
        _ => stream.read_u64().await? as usize,
    };
    let mut mask = [0u8; 4];
    stream.read_exact(&mut mask).await?;
    let mut data = vec![0u8; len];
    stream.read_exact(&mut data).await?;
    for (i, b) in data.iter_mut().enumerate() {
        *b ^= mask[i & 3];
    }
    Ok((fin, op, data))
}

async fn write_ws_server_frame(
    stream: &mut TcpStream,
    fin: bool,
    op: u8,
    masked: bool,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut out = Vec::with_capacity(14 + payload.len());
    out.push(if fin { 0x80 } else { 0x00 } | (op & 0x0f));
    let mb = if masked { 0x80u8 } else { 0x00 };
    match payload.len() {
        n if n < 126 => out.push(mb | (n as u8)),
        n if n <= 65_535 => {
            out.push(mb | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(mb | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    if masked {
        out.extend_from_slice(&[1, 2, 3, 4]);
    }
    out.extend_from_slice(payload);
    stream.write_all(&out).await?;
    stream.flush().await
}

fn build_sauc_server_frame(
    mtype_flags: u8,
    ser_comp: u8,
    seq: Option<i32>,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = vec![0x11, mtype_flags, ser_comp, 0x00];
    if let Some(s) = seq {
        out.extend_from_slice(&s.to_be_bytes());
    }
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

#[tokio::test]
async fn w35_defaults_and_45000030_resource_not_granted_classification() -> Check {
    assert_eq!(
        DoubaoTtsResourceId::default(),
        DoubaoTtsResourceId::SeedTts30
    );
    assert_eq!(
        DEFAULT_SEED_TTS_30_VOICE_ID,
        "multi_female_vv_v3_uranus_bigtts"
    );
    assert_eq!(
        DoubaoAsrResourceId::default(),
        DoubaoAsrResourceId::SaucDuration
    );
    assert_eq!(
        DoubaoAsrResourceId::parse("volc.seedasr.sauc.duration"),
        Some(DoubaoAsrResourceId::SaucDuration)
    );
    assert_eq!(
        DoubaoAsrResourceId::parse("volc.bigasr.auc_turbo"),
        Some(DoubaoAsrResourceId::AucTurbo)
    );
    assert_eq!(DoubaoAsrResourceId::parse("volc.unknown"), None);

    let auth = SpeechAuth::ApiKey(SpeechSecret::new("k-45000030-test".into())?);
    let cases: [(&str, &str, Code); 4] = [
        (
            "HTTP/1.1 403 Forbidden\r\nX-Api-Status-Code: 45000030\r\n",
            "{\"code\":45000030,\"message\":\"requested resource not granted\"}",
            Code::ResourceSpeakerMismatch,
        ),
        (
            "HTTP/1.1 403 Forbidden\r\n",
            "{\"message\":\"Requested Resource Not Granted for account\"}",
            Code::ResourceSpeakerMismatch,
        ),
        (
            "HTTP/1.1 403 Forbidden\r\nX-Api-Status-Code: 45000010\r\n",
            "{\"code\":45000010,\"message\":\"invalid api key\"}",
            Code::Unauthorized,
        ),
        (
            "HTTP/1.1 401 Unauthorized\r\n",
            "{\"message\":\"unauthorized\"}",
            Code::Unauthorized,
        ),
    ];
    for (status_hdr, body, want) in cases {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let body_owned = body.to_owned();
        let hdr_owned = status_hdr.to_owned();
        let srv = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await?;
            let _ = read_http_req(&mut peer).await?;
            let resp = format!(
                "{hdr_owned}Content-Length: {}\r\n\r\n{body_owned}",
                body_owned.len()
            );
            peer.write_all(resp.as_bytes()).await?;
            Ok::<_, std::io::Error>(())
        });
        let cfg = TtsRequestConfig::new(DoubaoTtsResourceId::SeedTts20, "spk", "hi")
            .with_loopback_endpoint(addr)?;
        let err = spawn_tts_collect(
            cfg,
            auth.clone(),
            SecretRedactor::new(),
            TurnCancel::default(),
        )
        .await?
        .err()
        .ok_or("expected error")?;
        assert_eq!(err.code, want);
        if want == Code::ResourceSpeakerMismatch {
            assert!(err.message.contains("seed-tts-2.0"));
            assert!(err.message.contains("volc.seedasr.sauc.duration"));
        }
        srv.await??;
    }
    Ok(())
}

#[tokio::test]
async fn seed_tts_30_official_jsonl_keepalive_security_and_errors() -> Check {
    // 1. Official Seed-TTS 3.0 HTTP JSONL + Keep-Alive pool reuse (peer_accept_count == 1)
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let accept_count = Arc::new(AtomicUsize::new(0));
    let req_count = Arc::new(AtomicUsize::new(0));
    let acc_c = Arc::clone(&accept_count);
    let req_c = Arc::clone(&req_count);
    let pcm1 = vec![0x12u8, 0x34, 0x56, 0x78];
    let pcm2 = vec![0x9Au8, 0xBC, 0xDE, 0xF0];
    let (p1_s, p2_s) = (pcm1.clone(), pcm2.clone());
    let srv = tokio::spawn(async move {
        let mut seen = Vec::new();
        loop {
            let Ok((mut peer, _)) = listener.accept().await else {
                break;
            };
            acc_c.fetch_add(1, Ordering::AcqRel);
            loop {
                let Ok((head, body)) = read_http_req(&mut peer).await else {
                    break;
                };
                let n = req_c.fetch_add(1, Ordering::AcqRel) + 1;
                seen.push((head, body));
                let payload = if n == 1 { &p1_s } else { &p2_s };
                let lines = format!(
                    "{{\"event\":\"ready\",\"session_id\":\"s-{n}\"}}\n\
                     {{\"event\":\"audio\",\"audio\":\"{}\"}}\n\
                     {{\"event\":\"alignment\",\"chars\":[\"你\"]}}\n\
                     {{\"event\":\"final\",\"is_final\":true,\"reason\":\"TTS_STREAM_FINAL_REASON_CLOSED\"}}\n",
                    test_b64(payload),
                );
                peer.write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n",
                )
                .await?;
                write_chunk(&mut peer, lines.as_bytes()).await?;
                peer.write_all(b"0\r\n\r\n").await?;
                peer.flush().await?;
                if n >= 2 {
                    let mut drain = [0u8; 64];
                    let _ = tokio::time::timeout(Duration::from_millis(500), peer.read(&mut drain))
                        .await;
                    return Ok::<_, std::io::Error>(seen);
                }
            }
        }
        Ok(seen)
    });

    let auth = SpeechAuth::ApiKey(SpeechSecret::new("v3-official-secret-key".into())?);
    let auth_t = auth.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let res = (|| -> Result<(Vec<u8>, Vec<u8>), String> {
            let mut pool = DoubaoTtsSessionPool::new().map_err(|e| format!("{e:?}"))?;
            let cancel = TurnCancel::default();
            let red = SecretRedactor::new();
            let mut out = Vec::new();
            for (idx, text) in ["第一句测试。", "第二句冷静测试。"].into_iter().enumerate()
            {
                let mut cfg = TtsRequestConfig::new(
                    DoubaoTtsResourceId::SeedTts30,
                    DEFAULT_SEED_TTS_30_VOICE_ID,
                    text,
                );
                cfg.speech_rate = 15;
                cfg.loudness_rate = -10;
                cfg.context_texts = vec!["温和清晰".into()];
                cfg.calm_mode = idx == 1;
                let cfg = cfg
                    .with_loopback_endpoint(addr)
                    .map_err(|e| format!("{e:?}"))?;
                let mut stream = pool
                    .open_pooled(cfg, auth_t.clone(), red.clone(), &cancel)
                    .map_err(|e| format!("{e:?}"))?;
                let mut bytes = Vec::new();
                while let Some(c) = stream.next_chunk(&cancel).map_err(|e| format!("{e:?}"))? {
                    assert_eq!(c.sample_rate, TTS_SAMPLE_RATE_HZ);
                    bytes.extend_from_slice(&c.pcm_le16);
                }
                drop(stream);
                out.push(bytes);
            }
            Ok((out[0].clone(), out[1].clone()))
        })();
        let _ = tx.send(res);
    });
    let (got1, got2) = tokio::time::timeout(Duration::from_secs(5), rx)
        .await??
        .map_err(std::io::Error::other)?;
    let seen = tokio::time::timeout(Duration::from_secs(5), srv).await???;
    assert_eq!(got1, pcm1);
    assert_eq!(got2, pcm2);
    assert_eq!(req_count.load(Ordering::Acquire), 2);
    assert_eq!(accept_count.load(Ordering::Acquire), 1);
    assert_eq!(seen.len(), 2);

    for (idx, (head, body)) in seen.iter().enumerate() {
        let lo = head.to_ascii_lowercase();
        assert!(head.starts_with(&format!(
            "POST /api/v3/text-to-speech/{DEFAULT_SEED_TTS_30_VOICE_ID}/streaming HTTP/1.1"
        )));
        assert!(lo.contains("x-api-key: v3-official-secret-key"));
        assert!(!lo.contains("x-api-resource-id"));
        let req_id = head
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("x-request-id")
                    .then(|| v.trim().to_owned())
            })
            .ok_or("missing x-request-id")?;
        assert!(UuidV7::from_str(&req_id).is_ok());
        let v: Value = serde_json::from_slice(body)?;
        assert_eq!(v["model_id"], "doubao-seed-tts-3.0");
        assert_eq!(v["language_code"], "auto");
        assert_eq!(
            v["output_format"],
            json!({"format": "pcm", "sample_rate": 24000})
        );
        assert_eq!(v["voice_settings"]["pitch"], 0);
        assert_eq!(v["voice_settings"]["fidelity_boost"], false);
        if idx == 0 {
            assert_eq!(v["voice_settings"]["speed"], 1.15);
            assert_eq!(v["voice_settings"]["volume"], 0.9);
            assert_eq!(v["voice_settings"]["instructions"], json!(["温和清晰"]));
        } else {
            assert_eq!(v["voice_settings"]["speed"], 1.0);
            assert_eq!(v["voice_settings"]["volume"], 1.0);
            assert_eq!(v["voice_settings"]["instructions"], json!([]));
        }
    }

    // 2. voice_id path traversal & AppAccessKey fail-closed with 0 HTTP requests sent
    let guard_listener = TcpListener::bind("127.0.0.1:0").await?;
    let guard_addr = guard_listener.local_addr()?;
    for bad_voice in ["", "../evil", "a/b", "foo?bar", "x#y", "a%2fb", "has space"] {
        let cfg = TtsRequestConfig::new(DoubaoTtsResourceId::SeedTts30, bad_voice, "hi")
            .with_loopback_endpoint(guard_addr)?;
        let err = spawn_tts_collect(
            cfg,
            auth.clone(),
            SecretRedactor::new(),
            TurnCancel::default(),
        )
        .await?
        .err()
        .ok_or("expected voice_id rejection")?;
        assert_eq!(err.code, Code::ResourceSpeakerMismatch);
    }
    let mut red_spk = SecretRedactor::new();
    red_spk.register_canary("CANARY-VOICE-99");
    for secret_spk in ["CANARY-VOICE-99", "sk-1234567890abcdefghijklmnop"] {
        let cfg = TtsRequestConfig::new(DoubaoTtsResourceId::SeedTts30, secret_spk, "hi")
            .with_loopback_endpoint(guard_addr)?;
        let err = spawn_tts_collect(cfg, auth.clone(), red_spk.clone(), TurnCancel::default())
            .await?
            .err()
            .ok_or("expected SecretRejected for redacted speaker_id")?;
        assert_eq!(err.code, Code::SecretRejected);
    }
    let dual = SpeechAuth::AppAccessKey {
        app_key: SpeechSecret::new("legacy-app-id".into())?,
        access_key: SpeechSecret::new("legacy-access-key".into())?,
    };
    let cfg = TtsRequestConfig::new(
        DoubaoTtsResourceId::SeedTts30,
        DEFAULT_SEED_TTS_30_VOICE_ID,
        "hi",
    )
    .with_loopback_endpoint(guard_addr)?;
    let err = spawn_tts_collect(cfg, dual, SecretRedactor::new(), TurnCancel::default())
        .await?
        .err()
        .ok_or("expected Unauthorized for AppAccessKey on SeedTts30")?;
    assert_eq!(err.code, Code::Unauthorized);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), guard_listener.accept())
            .await
            .is_err(),
        "0 HTTP requests may be sent for rejected voice_id or AppAccessKey"
    );

    // 3. Seed-TTS 3.0 HTTP 400/401/403/404/429 and mid-stream JSONL error mapping
    let err_cases: [(&str, &str, Code); 8] = [
        (
            "HTTP/1.1 400 Bad Request\r\n",
            "{\"error\":{\"type\":\"invalid_request_error\",\"code\":\"invalid_voice_id\",\"message\":\"bad voice\"}}",
            Code::ResourceSpeakerMismatch,
        ),
        (
            "HTTP/1.1 400 Bad Request\r\n",
            "{\"error\":{\"type\":\"invalid_request_error\",\"code\":\"unsupported_model\",\"message\":\"bad model\"}}",
            Code::ResourceSpeakerMismatch,
        ),
        (
            "HTTP/1.1 401 Unauthorized\r\n",
            "{\"error\":{\"type\":\"authentication_error\",\"message\":\"bad key v3-official-secret-key\"}}",
            Code::Unauthorized,
        ),
        (
            "HTTP/1.1 403 Forbidden\r\n",
            "{\"error\":{\"type\":\"authorization_error\",\"message\":\"key denied\"}}",
            Code::Unauthorized,
        ),
        (
            "HTTP/1.1 403 Forbidden\r\n",
            "{\"error\":{\"type\":\"authorization_error\",\"code\":\"voice_access_denied\",\"message\":\"no access\"}}",
            Code::ResourceSpeakerMismatch,
        ),
        (
            "HTTP/1.1 404 Not Found\r\n",
            "{\"error\":{\"type\":\"not_found\",\"code\":\"voice_not_found\",\"message\":\"unknown voice\"}}",
            Code::ResourceSpeakerMismatch,
        ),
        (
            "HTTP/1.1 429 Too Many Requests\r\n",
            "{\"error\":{\"type\":\"rate_limit\",\"message\":\"slow down\"}}",
            Code::RateLimited,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\n",
            "{\"event\":\"ready\"}\n{\"event\":\"error\",\"error\":{\"type\":\"voice_access_denied\",\"message\":\"v3-official-secret-key\"}}\n",
            Code::ResourceSpeakerMismatch,
        ),
    ];
    for (hdr, body, want) in err_cases {
        let l = TcpListener::bind("127.0.0.1:0").await?;
        let a = l.local_addr()?;
        let (h_s, b_s) = (hdr.to_owned(), body.to_owned());
        let s = tokio::spawn(async move {
            let (mut peer, _) = l.accept().await?;
            let _ = read_http_req(&mut peer).await?;
            let resp = format!("{h_s}Content-Length: {}\r\n\r\n{b_s}", b_s.len());
            peer.write_all(resp.as_bytes()).await?;
            Ok::<_, std::io::Error>(())
        });
        let cfg = TtsRequestConfig::new(
            DoubaoTtsResourceId::SeedTts30,
            DEFAULT_SEED_TTS_30_VOICE_ID,
            "hi",
        )
        .with_loopback_endpoint(a)?;
        let err = spawn_tts_collect(
            cfg,
            auth.clone(),
            SecretRedactor::new(),
            TurnCancel::default(),
        )
        .await?
        .err()
        .ok_or("expected v3 error")?;
        assert_eq!(err.code, want);
        assert!(!err.message.contains("v3-official-secret-key"));
        s.await??;
    }
    Ok(())
}

#[tokio::test]
async fn doubao_tts_session_pool_reuses_http1_keepalive_socket() -> Check {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let accept_count = Arc::new(AtomicUsize::new(0));
    let req_count = Arc::new(AtomicUsize::new(0));
    let acc_c = Arc::clone(&accept_count);
    let req_c = Arc::clone(&req_count);
    let pcm1 = vec![0x10u8, 0x20, 0x30, 0x40];
    let pcm2 = vec![0x50u8, 0x60, 0x70, 0x80];
    let (p1_s, p2_s) = (pcm1.clone(), pcm2.clone());
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut peer, _)) = listener.accept().await else {
                break;
            };
            acc_c.fetch_add(1, Ordering::AcqRel);
            loop {
                if read_http_req(&mut peer).await.is_err() {
                    break;
                }
                let n = req_c.fetch_add(1, Ordering::AcqRel) + 1;
                let payload = if n == 1 { &p1_s } else { &p2_s };
                let f1 = format!("{{\"code\":0,\"data\":\"{}\"}}\n", test_b64(payload));
                peer.write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\nContent-Type: application/json\r\n\r\n",
                )
                .await?;
                write_chunk(&mut peer, f1.as_bytes()).await?;
                write_chunk(&mut peer, b"{\"code\":20000000}\n").await?;
                peer.write_all(b"0\r\n\r\n").await?;
                peer.flush().await?;
                if n >= 2 {
                    let mut drain = [0u8; 64];
                    let _ = tokio::time::timeout(Duration::from_millis(500), peer.read(&mut drain))
                        .await;
                    return Ok::<_, std::io::Error>(());
                }
            }
        }
        Ok(())
    });

    let auth = SpeechAuth::ApiKey(SpeechSecret::new("pool-keepalive-key".into())?);
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let res = (|| -> Result<(Vec<u8>, Vec<u8>), String> {
            let mut pool = DoubaoTtsSessionPool::new().map_err(|e| format!("{e:?}"))?;
            let cancel = TurnCancel::default();
            let red = SecretRedactor::new();
            let mut out = Vec::new();
            for text in ["First sentence.", "Second sentence."] {
                let cfg = TtsRequestConfig::new(DoubaoTtsResourceId::SeedTts20, "spk_pool", text)
                    .with_loopback_endpoint(addr)
                    .map_err(|e| format!("{e:?}"))?;
                let mut stream = pool
                    .open_pooled(cfg, auth.clone(), red.clone(), &cancel)
                    .map_err(|e| format!("{e:?}"))?;
                let mut bytes = Vec::new();
                while let Some(c) = stream.next_chunk(&cancel).map_err(|e| format!("{e:?}"))? {
                    bytes.extend_from_slice(&c.pcm_le16);
                }
                drop(stream);
                out.push(bytes);
            }
            if out.len() != 2 {
                return Err("expected 2 sentences".into());
            }
            Ok((out[0].clone(), out[1].clone()))
        })();
        let _ = tx.send(res);
    });
    let (got1, got2) = tokio::time::timeout(Duration::from_secs(5), rx)
        .await??
        .map_err(std::io::Error::other)?;
    tokio::time::timeout(Duration::from_secs(5), srv).await???;
    assert_eq!(got1, pcm1);
    assert_eq!(got2, pcm2);
    assert_eq!(req_count.load(Ordering::Acquire), 2);
    assert_eq!(accept_count.load(Ordering::Acquire), 1);
    Ok(())
}

#[tokio::test]
async fn doubao_sauc_ws_rfc6455_handshake_frames_and_errors() -> Check {
    assert_eq!(
        ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );

    // 1. Happy path: 101 handshake, masked init/6400B PCM/0x22 final, Ping->Pong, fragmented JSON
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let pcm_in: Vec<u8> = (0..14_000usize).map(|i| (i % 251) as u8).collect();
    let wav_in = encode_pcm16_mono_wav(&pcm_in)?;
    let expected_pcm = pcm_in.clone();
    let srv = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await?;
        let (head, _) = read_http_req(&mut peer).await?;
        let lo = head.to_ascii_lowercase();
        assert!(head.starts_with("GET /api/v3/sauc/bigmodel_nostream HTTP/1.1"));
        assert!(lo.contains("x-api-key: sauc-key-01"));
        assert!(lo.contains("x-api-resource-id: volc.seedasr.sauc.duration"));
        assert!(lo.contains("x-api-sequence: -1"));
        assert!(lo.contains("upgrade: websocket"));
        assert!(lo.contains("sec-websocket-version: 13"));
        let key = head
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("sec-websocket-key")
                    .then(|| v.trim().to_owned())
            })
            .ok_or_else(|| std::io::Error::other("missing sec-websocket-key"))?;
        let accept = ws_accept_key(&key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        peer.write_all(resp.as_bytes()).await?;
        peer.flush().await?;

        // Read Init frame
        let (fin, op, init_raw) = read_ws_client_frame(&mut peer).await?;
        assert!(fin && op == 0x2);
        assert_eq!(&init_raw[..4], &[0x11, 0x10, 0x10, 0x00]);
        let ilen =
            u32::from_be_bytes([init_raw[4], init_raw[5], init_raw[6], init_raw[7]]) as usize;
        let init_v: Value =
            serde_json::from_slice(&init_raw[8..8 + ilen]).map_err(std::io::Error::other)?;
        assert_eq!(init_v["audio"]["format"], "pcm");
        assert_eq!(init_v["audio"]["rate"], 16000);
        assert_eq!(init_v["audio"]["language"], "zh-CN");
        assert_eq!(init_v["request"]["model_name"], "bigmodel");
        let ctx_s = init_v["request"]["corpus"]["context"]
            .as_str()
            .ok_or_else(|| std::io::Error::other("missing corpus.context"))?;
        assert!(ctx_s.contains("Hexagon"));
        assert!(!ctx_s.contains("CANARY-SAUC-1"));
        assert!(!ctx_s.contains("sauc-key-01"));

        // Send Ping + non-final empty ACK while client uploads audio
        write_ws_server_frame(&mut peer, true, 0x9, false, b"ping-1").await?;
        let ack = build_sauc_server_frame(0x91, 0x10, Some(1), &[]);
        write_ws_server_frame(&mut peer, true, 0x2, false, &ack).await?;

        let mut got_pcm = Vec::new();
        let mut saw_pong = false;
        let mut chunk_sizes = Vec::new();
        loop {
            let (fin, op, payload) = read_ws_client_frame(&mut peer).await?;
            assert!(fin);
            if op == 0xA {
                assert_eq!(payload, b"ping-1");
                saw_pong = true;
                continue;
            }
            assert_eq!(op, 0x2);
            assert_eq!(payload[0], 0x11);
            let plen =
                u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]) as usize;
            let body = &payload[8..8 + plen];
            if payload[1] == 0x20 {
                chunk_sizes.push(body.len());
                got_pcm.extend_from_slice(body);
            } else if payload[1] == 0x22 {
                assert!(body.is_empty());
                break;
            }
        }
        assert_eq!(chunk_sizes, vec![6400, 6400, 1200]);
        assert_eq!(got_pcm, expected_pcm);
        if !saw_pong {
            let (_, op, p) = read_ws_client_frame(&mut peer).await?;
            assert_eq!(op, 0xA);
            assert_eq!(p, b"ping-1");
        }

        // Send fragmented terminal mtype=9 flags=3 (seq=-2) with 1-element array `result`
        let final_json = br#"{"result":[{"text":"hello sauc-key-01 CANARY-SAUC-1 world"}]}"#;
        let final_frame = build_sauc_server_frame(0x93, 0x10, Some(-2), final_json);
        let split = final_frame.len() / 2;
        write_ws_server_frame(&mut peer, false, 0x2, false, &final_frame[..split]).await?;
        write_ws_server_frame(&mut peer, true, 0x0, false, &final_frame[split..]).await?;
        let mut drain = [0u8; 64];
        let _ = tokio::time::timeout(Duration::from_millis(500), peer.read(&mut drain)).await;
        Ok::<_, std::io::Error>(())
    });

    let mut cfg =
        SttRequestConfig::new(CloudSttProvider::DoubaoAsr(DoubaoAsrResourceId::default()))
            .with_loopback_for_test(addr)?;
    cfg.language = Some("zh".into());
    cfg.hotwords = vec![
        "Hexagon".into(),
        "CANARY-SAUC-1".into(),
        "sauc-key-01".into(),
    ];
    let auth = SpeechAuth::ApiKey(SpeechSecret::new("sauc-key-01".into())?);
    let mut red = SecretRedactor::new();
    red.register_canary("CANARY-SAUC-1");
    let tr = transcribe_wav(&cfg, &auth, &wav_in, &TurnCancel::default(), &red).await?;
    srv.await??;
    assert!(tr.text.contains("hello"));
    assert!(!tr.text.contains("sauc-key-01"));
    assert!(!tr.text.contains("CANARY-SAUC-1"));
    assert!(UuidV7::from_str(&tr.request_id).is_ok());

    // 2. Bad Sec-WebSocket-Accept rejected
    let small_wav = encode_pcm16_mono_wav(&[0u8; 640])?;
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await?;
            let _ = read_http_req(&mut peer).await?;
            peer.write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: wrong-accept-key\r\n\r\n",
            )
            .await?;
            Ok::<_, std::io::Error>(())
        });
        let cfg = SttRequestConfig::new(CloudSttProvider::DoubaoAsr(
            DoubaoAsrResourceId::SaucDuration,
        ))
        .with_loopback_for_test(addr)?;
        let err = transcribe_wav(&cfg, &auth, &small_wav, &TurnCancel::default(), &red)
            .await
            .err()
            .ok_or("expected bad accept error")?;
        assert_eq!(err.code, Code::InvalidResponse);
        srv.await??;
    }

    // 3. HTTP 403 + 45000030 handshake rejection -> ResourceSpeakerMismatch
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await?;
            let _ = read_http_req(&mut peer).await?;
            let body = b"{\"message\":\"requested resource not granted\"}";
            let hdr = format!(
                "HTTP/1.1 403 Forbidden\r\nX-Api-Status-Code: 45000030\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            peer.write_all(hdr.as_bytes()).await?;
            peer.write_all(body).await?;
            Ok::<_, std::io::Error>(())
        });
        let cfg = SttRequestConfig::new(CloudSttProvider::DoubaoAsr(
            DoubaoAsrResourceId::SaucDuration,
        ))
        .with_loopback_for_test(addr)?;
        let err = transcribe_wav(&cfg, &auth, &small_wav, &TurnCancel::default(), &red)
            .await
            .err()
            .ok_or("expected 45000030 error")?;
        assert_eq!(err.code, Code::ResourceSpeakerMismatch);
        srv.await??;
    }

    // 4. Server mtype=15 error (45000030), comp=1 gzip error, and server MASK=1 rejection
    for case in 0..3 {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await?;
            let (head, _) = read_http_req(&mut peer).await?;
            let key = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("sec-websocket-key")
                        .then(|| v.trim().to_owned())
                })
                .ok_or_else(|| std::io::Error::other("missing key"))?;
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                ws_accept_key(&key)
            );
            peer.write_all(resp.as_bytes()).await?;
            let _ = read_ws_client_frame(&mut peer).await?;
            match case {
                0 => {
                    let msg = b"requested resource not granted";
                    let mut raw = vec![0x11, 0xF0, 0x00, 0x00];
                    raw.extend_from_slice(&45_000_030u32.to_be_bytes());
                    raw.extend_from_slice(&(msg.len() as u32).to_be_bytes());
                    raw.extend_from_slice(msg);
                    write_ws_server_frame(&mut peer, true, 0x2, false, &raw).await?;
                }
                1 => {
                    let raw = build_sauc_server_frame(0x92, 0x11, None, b"gzip-bytes");
                    write_ws_server_frame(&mut peer, true, 0x2, false, &raw).await?;
                }
                _ => {
                    write_ws_server_frame(&mut peer, true, 0x2, true, b"masked").await?;
                }
            }
            let mut drain = [0u8; 256];
            let _ = tokio::time::timeout(Duration::from_millis(500), async {
                while matches!(peer.read(&mut drain).await, Ok(n) if n > 0) {}
            })
            .await;
            Ok::<_, std::io::Error>(())
        });
        let cfg = SttRequestConfig::new(CloudSttProvider::DoubaoAsr(
            DoubaoAsrResourceId::SaucDuration,
        ))
        .with_loopback_for_test(addr)?;
        let err = transcribe_wav(&cfg, &auth, &small_wav, &TurnCancel::default(), &red)
            .await
            .err()
            .ok_or("expected SAUC error")?;
        let want = if case == 0 {
            Code::ResourceSpeakerMismatch
        } else {
            Code::InvalidResponse
        };
        assert_eq!(err.code, want);
        srv.await??;
    }

    // 5. Mid-flight TurnCancel aborts cleanly
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await?;
            let (head, _) = read_http_req(&mut peer).await?;
            let key = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("sec-websocket-key")
                        .then(|| v.trim().to_owned())
                })
                .ok_or_else(|| std::io::Error::other("missing key"))?;
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                ws_accept_key(&key)
            );
            peer.write_all(resp.as_bytes()).await?;
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                let mut buf = [0u8; 256];
                while matches!(peer.read(&mut buf).await, Ok(n) if n > 0) {}
            })
            .await;
            Ok::<_, std::io::Error>(())
        });
        let cfg = SttRequestConfig::new(CloudSttProvider::DoubaoAsr(
            DoubaoAsrResourceId::SaucDuration,
        ))
        .with_loopback_for_test(addr)?;
        let cancel = TurnCancel::default();
        let cancel_bg = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            cancel_bg.cancel();
        });
        let err = tokio::time::timeout(
            Duration::from_secs(2),
            transcribe_wav(&cfg, &auth, &small_wav, &cancel, &red),
        )
        .await?
        .err()
        .ok_or("expected Cancelled")?;
        assert_eq!(err.code, Code::Cancelled);
        srv.await??;
    }
    Ok(())
}

#[tokio::test]
async fn sauc_ws_silent_terminal_frames_connect_id_and_multi_connection() -> Check {
    let auth = SpeechAuth::ApiKey(SpeechSecret::new("sauc-r2-key".into())?);
    let red = SecretRedactor::new();
    let wav = encode_pcm16_mono_wav(&[0u8; 3200])?;

    let cases: [(&str, bool); 8] = [
        ("{\"audio_info\":{\"duration\":200},\"result\":{}}", true),
        (
            "{\"audio_info\":{\"duration\":200},\"result\":{\"additions\":{\"log_id\":\"x\"}}}",
            true,
        ),
        ("{\"audio_info\":{\"duration\":200},\"result\":[]}", true),
        ("{\"audio_info\":{\"duration\":200}}", true),
        ("{}", false),
        ("{\"result\":123}", false),
        ("{\"result\":[1,2]}", false),
        ("{\"result\":{\"text\":123}}", false),
    ];

    for (payload, expect_ok) in cases {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let body_bytes = payload.as_bytes().to_vec();
        let srv = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await?;
            let (head, _) = read_http_req(&mut peer).await?;
            let get_hdr = |name: &str| {
                head.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
                })
            };
            let req_id = get_hdr("x-api-request-id")
                .ok_or_else(|| std::io::Error::other("missing x-api-request-id"))?;
            let conn_id = get_hdr("x-api-connect-id")
                .ok_or_else(|| std::io::Error::other("missing x-api-connect-id"))?;
            assert_eq!(conn_id, req_id);
            let key = get_hdr("sec-websocket-key")
                .ok_or_else(|| std::io::Error::other("missing sec-websocket-key"))?;
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: keep-alive\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                ws_accept_key(&key)
            );
            peer.write_all(resp.as_bytes()).await?;
            peer.flush().await?;
            let _ = read_ws_client_frame(&mut peer).await?;
            let frame = build_sauc_server_frame(0x93, 0x10, Some(-1), &body_bytes);
            write_ws_server_frame(&mut peer, true, 0x2, false, &frame).await?;
            let mut drain = [0u8; 256];
            let _ = tokio::time::timeout(Duration::from_millis(300), async {
                while matches!(peer.read(&mut drain).await, Ok(n) if n > 0) {}
            })
            .await;
            Ok::<_, std::io::Error>(())
        });
        let cfg = SttRequestConfig::new(CloudSttProvider::DoubaoAsr(
            DoubaoAsrResourceId::SaucDuration,
        ))
        .with_loopback_for_test(addr)?;
        let res = transcribe_wav(&cfg, &auth, &wav, &TurnCancel::default(), &red).await;
        if expect_ok {
            let tr = res?;
            assert_eq!(tr.text, "");
        } else {
            let err = res.err().ok_or("expected malformed terminal rejection")?;
            assert_eq!(err.code, Code::InvalidResponse);
        }
        srv.await??;
    }
    Ok(())
}
