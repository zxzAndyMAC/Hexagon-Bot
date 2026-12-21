//! Loopback mock HTTP & security tests for Stage 1C (`speech_http` + `tts_http`).

use crate::live::{
    TurnCancel,
    speech_http::{
        CloudSttProvider, DOUBAO_ASR_FLASH_MAX_DURATION_MS, DoubaoAsrResourceId, HttpSttSession,
        MAX_STT_TRANSCRIPT_BYTES, MAX_VOICE_AUDIO_BYTES, SpeechAuth, SpeechDiagnosticCode as Code,
        SpeechSecret, SttRequestConfig, SttSession, reject_iam_env_mixup, transcribe_wav,
    },
    tts_http::{
        DoubaoTtsResourceId, DoubaoTtsStream, MAX_TTS_CHUNK_BYTES, MAX_TTS_LINE_BYTES,
        MAX_TTS_PCM_BYTES, TTS_SAMPLE_RATE_HZ, TtsPcmChunk, TtsRequestConfig, TtsStream,
        TtsStreamMode,
    },
};
use hex_core::{SecretRedactor, UuidV7, encode_pcm16_mono_wav};
use serde_json::{Value, json};
use std::{net::SocketAddr, str::FromStr, time::Duration};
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
        DoubaoTtsResourceId::SeedTts30,
        "zh_female_test_speaker",
        "你好，欢迎进入语音面试。",
    );
    cfg.speech_rate = 15;
    cfg.loudness_rate = -10;
    cfg.emotion_scale_tenths = 99; // clamped to 15 => 1.5
    cfg.context_texts = vec!["语气\"温和\"\n简洁".into(), "控制语速".into()];
    cfg = cfg.with_loopback_for_test(addr)?;
    let auth = SpeechAuth::ApiKey(SpeechSecret::new("synthetic-tts-key-01".into())?);
    let chunks =
        spawn_tts_collect(cfg, auth, SecretRedactor::new(), TurnCancel::default()).await??;
    let (head, body) = srv.await??;
    let lo_head = head.to_ascii_lowercase();
    assert!(head.starts_with("POST /api/v3/tts/unidirectional HTTP/1.1"));
    assert!(lo_head.contains("x-api-key: synthetic-tts-key-01"));
    assert!(lo_head.contains("x-api-resource-id: seed-tts-3.0"));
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
    cfg = cfg.with_loopback_for_test(addr)?;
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
    let first_frame = format!("{{\"code\":0,\"data\":\"{}\"}}\n", test_b64(&[1, 2, 3, 4]));
    for mode in 0..3 {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let frame = first_frame.clone();
        let (eof_tx, eof_rx) = tokio::sync::oneshot::channel();
        let srv = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await?;
            let _ = read_http_req(&mut peer).await?;
            peer.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: application/json\r\n\r\n",
            )
            .await?;
            write_chunk(&mut peer, frame.as_bytes()).await?;
            // Stall forever until client closes socket
            let mut probe = [0u8; 16];
            let closed = tokio::time::timeout(Duration::from_secs(3), peer.read(&mut probe)).await;
            let _ = eof_tx.send(matches!(closed, Ok(Ok(0)) | Ok(Err(_))));
            Ok::<_, std::io::Error>(())
        });
        let cfg = TtsRequestConfig::new(DoubaoTtsResourceId::SeedTts30, "spk", "stall")
            .with_loopback_for_test(addr)?;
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
        let cfg = TtsRequestConfig::new(DoubaoTtsResourceId::SeedTts30, "spk", "hello")
            .with_loopback_for_test(addr)?;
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
    let spk = get("VOLC_TEST_SPEAKER_ID").ok_or("set VOLC_TEST_SPEAKER_ID")?;
    let res_id = get("VOLC_SPEECH_TTS_RESOURCE_ID")
        .as_deref()
        .and_then(DoubaoTtsResourceId::parse)
        .unwrap_or(DoubaoTtsResourceId::SeedTts30);
    let cfg = TtsRequestConfig::new(res_id, spk, "语音测试");
    let cancel = TurnCancel::default();
    let mut stream = DoubaoTtsStream::open(cfg, auth.clone(), SecretRedactor::new(), &cancel)?;
    let mut total = 0usize;
    while let Some(c) = stream.next_chunk(&cancel)? {
        assert_eq!(c.sample_rate, TTS_SAMPLE_RATE_HZ);
        assert!(c.pcm_le16.len().is_multiple_of(2));
        total += c.pcm_le16.len();
    }
    assert!(total > 0);
    let asr_cfg = SttRequestConfig::new(CloudSttProvider::DoubaoAsr(DoubaoAsrResourceId::AucTurbo));
    let mut sess = Box::new(HttpSttSession::new(asr_cfg, auth, SecretRedactor::new()));
    sess.push_pcm_16k_mono(&[0u8; 3200])?;
    let tr = sess.finish(&cancel)?;
    assert!(UuidV7::from_str(&tr.request_id).is_ok());
    Ok(())
}
