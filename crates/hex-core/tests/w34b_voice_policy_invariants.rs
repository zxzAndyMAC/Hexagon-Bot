//! W34B-CORE-VOICE unit, adversarial, boundary, and 256-case fixed-seed property-based
//! invariant tests for `crates/hex-core/src/voice_policy.rs`.

use std::collections::HashSet;

use hex_core::{
    PolishAttempt, PolishFallbackReason, PrivacyBlockReason, PrivacyDecision, PrivacyShield,
    SecretRedactor, SttEngineKind, VOICE_BITS_PER_SAMPLE, VOICE_BYTES_PER_SECOND, VOICE_CHANNELS,
    VOICE_MAX_DURATION_MS, VOICE_MAX_HOTWORD_BYTES, VOICE_MAX_HOTWORDS, VOICE_MAX_PAYLOAD_BYTES,
    VOICE_MAX_PCM_DATA_BYTES, VOICE_MAX_TRANSCRIPT_BYTES, VOICE_POLISH_TIMEOUT_MS,
    VOICE_SAMPLE_RATE_HZ, VOICE_STT_IDLE_TTL_SECS, VoicePolicyError, VoiceTrackKind,
    encode_pcm16_mono_wav, estimate_pcm_duration_ms, is_fallback_allowed, is_valid_sha256_hex,
    merge_hotword_sources, pinned_local_model, pinned_local_models, resolve_polish_outcome,
    sanitize_hotwords, strip_host_home_prefixes, validate_language_hint, validate_track_engine,
    validate_wav_16k_mono_pcm, verify_model_sha256,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed, TestRunner};

type Check = Result<(), Box<dyn std::error::Error>>;

fn fixed_config(offset: u64) -> Config {
    Config {
        cases: 256,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(342_100u64.wrapping_add(offset)),
        failure_persistence: None,
        ..Config::default()
    }
}

fn build_wav(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (id, payload) in chunks {
        body.extend_from_slice(*id);
        body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        body.extend_from_slice(payload);
        if !payload.len().is_multiple_of(2) {
            body.push(0);
        }
    }
    let riff_size = (4 + body.len()) as u32;
    let mut out = Vec::with_capacity(12 + body.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(&body);
    out
}

fn canonical_fmt(
    audio_format: u16,
    channels: u16,
    sample_rate: u32,
    byte_rate: u32,
    block_align: u16,
    bits_per_sample: u16,
) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..2].copy_from_slice(&audio_format.to_le_bytes());
    out[2..4].copy_from_slice(&channels.to_le_bytes());
    out[4..8].copy_from_slice(&sample_rate.to_le_bytes());
    out[8..12].copy_from_slice(&byte_rate.to_le_bytes());
    out[12..14].copy_from_slice(&block_align.to_le_bytes());
    out[14..16].copy_from_slice(&bits_per_sample.to_le_bytes());
    out
}

fn valid_fmt() -> [u8; 16] {
    canonical_fmt(1, 1, 16_000, 32_000, 2, 16)
}

fn is_bidi_override(ch: char) -> bool {
    matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

// ============================================================================
// Part 1: WAV 16 kHz / 16-bit LE Mono PCM Validation, Encoding & Fuzz Safety
// ============================================================================

#[test]
fn wav_constants_ancillary_chunks_and_smuggling_rejections() -> Check {
    assert_eq!(VOICE_SAMPLE_RATE_HZ, 16_000);
    assert_eq!(VOICE_CHANNELS, 1);
    assert_eq!(VOICE_BITS_PER_SAMPLE, 16);
    assert_eq!(VOICE_BYTES_PER_SECOND, 32_000);
    assert_eq!(VOICE_MAX_DURATION_MS, 300_000);
    assert_eq!(VOICE_MAX_PAYLOAD_BYTES, 10 * 1024 * 1024);
    assert_eq!(VOICE_MAX_PCM_DATA_BYTES, 9_600_000);
    assert_eq!(
        estimate_pcm_duration_ms(VOICE_MAX_PCM_DATA_BYTES),
        VOICE_MAX_DURATION_MS
    );
    assert_eq!(estimate_pcm_duration_ms(32_000), 1_000);
    assert_eq!(estimate_pcm_duration_ms(32), 1);

    // Canonical encode -> validate round-trip.
    let pcm = vec![0x34u8, 0x12, 0x78, 0x56, 0x00, 0x80];
    let wav = encode_pcm16_mono_wav(&pcm)?;
    assert_eq!(wav.len(), 44 + pcm.len());
    let validated = validate_wav_16k_mono_pcm(&wav)?;
    assert_eq!(validated.data_offset, 44);
    assert_eq!(validated.data_len, pcm.len());
    assert_eq!(validated.duration_ms, estimate_pcm_duration_ms(pcm.len()));
    assert_eq!(
        &wav[validated.data_offset..validated.data_offset + validated.data_len],
        &pcm[..]
    );

    // Benign ancillary chunks (JUNK with odd length + RIFF pad, FLLR, LIST, fact, PEAK) accepted.
    let fmt = valid_fmt();
    let mut fmt_18 = fmt.to_vec();
    fmt_18.extend_from_slice(&0u16.to_le_bytes());
    let wav_ancillary = build_wav(&[
        (b"JUNK", b"odd"),
        (b"FLLR", b"pad!"),
        (b"fmt ", &fmt_18),
        (b"LIST", b"INFOmeta"),
        (b"fact", &3u32.to_le_bytes()),
        (b"PEAK", &[0u8; 8]),
        (b"data", &pcm),
    ]);
    let v_anc = validate_wav_16k_mono_pcm(&wav_ancillary)?;
    assert_eq!(v_anc.data_len, pcm.len());
    assert_eq!(
        &wav_ancillary[v_anc.data_offset..v_anc.data_offset + v_anc.data_len],
        &pcm[..]
    );

    // Missing RIFF pad byte after odd-sized trailing JUNK chunk must fail closed.
    let mut bad_pad = build_wav(&[(b"fmt ", &fmt), (b"data", &pcm), (b"JUNK", b"abc")]);
    bad_pad.pop();
    let new_riff = (bad_pad.len() - 8) as u32;
    bad_pad[4..8].copy_from_slice(&new_riff.to_le_bytes());
    assert!(validate_wav_16k_mono_pcm(&bad_pad).is_err());

    // Truncated RIFF and trailing garbage rejected.
    let mut truncated = wav.clone();
    truncated.pop();
    assert!(validate_wav_16k_mono_pcm(&truncated).is_err());

    let mut trailing = wav.clone();
    trailing.extend_from_slice(&[0u8; 4]);
    assert!(validate_wav_16k_mono_pcm(&trailing).is_err());

    // Duplicate fmt / data smuggling rejected.
    let dup_fmt = build_wav(&[(b"fmt ", &fmt), (b"fmt ", &fmt), (b"data", &pcm)]);
    assert!(validate_wav_16k_mono_pcm(&dup_fmt).is_err());

    let dup_data = build_wav(&[(b"fmt ", &fmt), (b"data", &pcm), (b"data", &pcm)]);
    assert!(validate_wav_16k_mono_pcm(&dup_data).is_err());

    // Unknown chunk ID rejected fail-closed.
    let unknown_chunk = build_wav(&[(b"fmt ", &fmt), (b"EVIL", b"1234"), (b"data", &pcm)]);
    assert!(validate_wav_16k_mono_pcm(&unknown_chunk).is_err());

    // Missing fmt or missing data rejected.
    assert!(validate_wav_16k_mono_pcm(&build_wav(&[(b"data", &pcm)])).is_err());
    assert!(validate_wav_16k_mono_pcm(&build_wav(&[(b"fmt ", &fmt)])).is_err());

    // > 64 chunks rejected.
    let mut too_many_chunks: Vec<(&[u8; 4], &[u8])> = vec![(b"fmt ", &fmt)];
    for _ in 0..64 {
        too_many_chunks.push((b"JUNK", b"ab"));
    }
    too_many_chunks.push((b"data", &pcm));
    assert!(validate_wav_16k_mono_pcm(&build_wav(&too_many_chunks)).is_err());

    // Wrong sample rates, stereo, bit depths, non-PCM formats, short fmt rejected.
    let bad_fmts = [
        canonical_fmt(1, 1, 44_100, 88_200, 2, 16),
        canonical_fmt(1, 1, 48_000, 96_000, 2, 16),
        canonical_fmt(1, 2, 16_000, 64_000, 4, 16),
        canonical_fmt(1, 1, 16_000, 16_000, 1, 8),
        canonical_fmt(1, 1, 16_000, 48_000, 3, 24),
        canonical_fmt(1, 1, 16_000, 64_000, 4, 32),
        canonical_fmt(3, 1, 16_000, 32_000, 2, 16),
        canonical_fmt(6, 1, 16_000, 32_000, 2, 16),
    ];
    for bad_f in &bad_fmts {
        let wav = build_wav(&[(b"fmt ", bad_f), (b"data", &pcm)]);
        assert!(validate_wav_16k_mono_pcm(&wav).is_err());
    }
    let short_fmt = build_wav(&[(b"fmt ", &fmt[..14]), (b"data", &pcm)]);
    assert!(validate_wav_16k_mono_pcm(&short_fmt).is_err());

    // Empty / odd PCM rejected by both encoder and validator.
    assert!(encode_pcm16_mono_wav(&[]).is_err());
    assert!(encode_pcm16_mono_wav(&[1, 2, 3]).is_err());
    assert!(validate_wav_16k_mono_pcm(&build_wav(&[(b"fmt ", &fmt), (b"data", &[])])).is_err());
    assert!(
        validate_wav_16k_mono_pcm(&build_wav(&[(b"fmt ", &fmt), (b"data", &[1, 2, 3])])).is_err()
    );

    // Exact 5-minute PCM ceiling accepted; +2 bytes rejected; >10 MiB container rejected.
    let max_pcm = vec![0u8; VOICE_MAX_PCM_DATA_BYTES];
    let max_wav = encode_pcm16_mono_wav(&max_pcm)?;
    let max_v = validate_wav_16k_mono_pcm(&max_wav)?;
    assert_eq!(max_v.data_len, VOICE_MAX_PCM_DATA_BYTES);
    assert_eq!(max_v.duration_ms, VOICE_MAX_DURATION_MS);

    let over_pcm = vec![0u8; VOICE_MAX_PCM_DATA_BYTES + 2];
    assert!(encode_pcm16_mono_wav(&over_pcm).is_err());
    let over_pcm_wav = build_wav(&[(b"fmt ", &fmt), (b"data", &over_pcm)]);
    assert!(validate_wav_16k_mono_pcm(&over_pcm_wav).is_err());

    let over_payload = vec![0u8; VOICE_MAX_PAYLOAD_BYTES + 1];
    assert!(validate_wav_16k_mono_pcm(&over_payload).is_err());
    Ok(())
}

#[test]
fn proptest_wav_roundtrip_and_fuzz_never_panics() {
    let mut runner = TestRunner::new(fixed_config(1));
    let roundtrip_strat = prop::collection::vec(any::<u16>(), 1..=2048);
    let rt_res = runner.run(&roundtrip_strat, |samples| {
        let mut pcm = Vec::with_capacity(samples.len() * 2);
        for s in samples {
            pcm.extend_from_slice(&s.to_le_bytes());
        }
        let wav = encode_pcm16_mono_wav(&pcm)
            .map_err(|e| TestCaseError::fail(format!("encode failed: {e}")))?;
        let v = validate_wav_16k_mono_pcm(&wav)
            .map_err(|e| TestCaseError::fail(format!("validate failed: {e}")))?;
        prop_assert_eq!(v.data_offset, 44);
        prop_assert_eq!(v.data_len, pcm.len());
        prop_assert_eq!(v.duration_ms, estimate_pcm_duration_ms(pcm.len()));
        prop_assert_eq!(
            &wav[v.data_offset..v.data_offset + v.data_len],
            pcm.as_slice()
        );
        Ok(())
    });
    assert!(rt_res.is_ok(), "wav round-trip proptest failed: {rt_res:?}");

    let mut fuzz_runner = TestRunner::new(fixed_config(2));
    let fuzz_strat = prop::collection::vec(any::<u8>(), 0..=256);
    let fuzz_res = fuzz_runner.run(&fuzz_strat, |raw| {
        if let Ok(v) = validate_wav_16k_mono_pcm(&raw) {
            prop_assert!(v.data_offset >= 44);
            prop_assert!(v.data_len > 0);
            prop_assert!(v.data_len.is_multiple_of(2));
            prop_assert!(v.data_offset + v.data_len <= raw.len());
            prop_assert_eq!(v.duration_ms, estimate_pcm_duration_ms(v.data_len));
        }
        Ok(())
    });
    assert!(fuzz_res.is_ok(), "wav fuzz proptest failed: {fuzz_res:?}");
}

// ============================================================================
// Part 2: Hotword Sanitization, Secret/PrivacyShield Stripping & 50-Word Cap
// ============================================================================

#[test]
fn hotwords_strip_controls_bidi_secrets_paths_hexignore_dedupe_and_cap_50() -> Check {
    assert_eq!(VOICE_MAX_HOTWORDS, 50);
    assert_eq!(VOICE_MAX_HOTWORD_BYTES, 64);

    let shield = PrivacyShield::from_hexignore("internal_notes.md\nprivate/\n*.vault\n")?;
    let inputs = [
        "  Hexagon\t\r\n  Core  ",
        "hexagon core",
        "HEXAGON CORE",
        "中文\u{202E}热词\0测试",
        "tokio::spawn",
        "task-runner",
        "disk-cache",
        "   \r\n\t\0  ",
        ".env",
        ".env.local",
        "config/.env.production",
        ".e\0nv",
        "certs/server.pem",
        "tls.key",
        "id_rsa",
        "../.env",
        "internal_notes.md",
        "private",
        "private/secret.rs",
        "sub\\keys.vault",
        "sk-1234",
        "sk-proj-abcdef1234567890",
        "sk-\u{202E}abcdef1234567890",
        "ghp_1234567890abcdef",
        "gho_abcdef1234",
        "AIzaSyDummyKeyValue123456789",
        "AKIAIOSFODNN7EXAMPLE",
        "xoxb-1234-5678-abcdef",
        "Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3OCJ9.sig1234",
        "-----BEGIN RSA PRIVATE KEY-----",
        "/Users/alice/hexagon",
        "/home/bob/work",
        "C:\\Users\\alice\\project",
        "~/secret-notes",
    ];
    let out = sanitize_hotwords(inputs, Some(&shield));
    assert_eq!(
        out,
        vec![
            "Hexagon Core",
            "中文热词测试",
            "tokio::spawn",
            "task-runner",
            "disk-cache",
        ]
    );

    // Secret appearing AFTER byte 64 must still be rejected before truncation!
    let hidden_secret = format!("{} sk-proj-hidden1234567890", "a".repeat(66));
    assert!(sanitize_hotwords([hidden_secret.as_str()], None).is_empty());

    // Broken PrivacyShield fails closed and emits zero hotwords.
    let broken = PrivacyShield::fail_closed("corrupt .hexignore");
    assert!(sanitize_hotwords(["Hexagon", "Rust"], Some(&broken)).is_empty());

    // Multi-byte UTF-8 truncation strictly <= 64 bytes on valid char boundaries.
    let long_cjk = "语".repeat(30); // 90 UTF-8 bytes
    let trunc_out = sanitize_hotwords([long_cjk.as_str()], None);
    assert_eq!(trunc_out.len(), 1);
    assert!(trunc_out[0].len() <= VOICE_MAX_HOTWORD_BYTES);
    assert_eq!(trunc_out[0].len(), 63); // 21 * 3 bytes

    // Hard 50-item cap & merge_hotword_sources across custom + workspace + bot sources.
    let many: Vec<String> = (0..120).map(|i| format!("Term{i:03}")).collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    let merged = merge_hotword_sources(
        &[
            &["Hexagon", ".env", "sk-secret123456"],
            &refs[..60],
            &["hexagon", "ArchBot"],
        ],
        Some(&shield),
    );
    assert_eq!(merged.len(), VOICE_MAX_HOTWORDS);
    assert_eq!(merged[0], "Hexagon");
    assert_eq!(merged[1], "Term000");
    assert!(!merged.iter().any(|w| w == ".env" || w.contains("sk-")));
    Ok(())
}

#[test]
fn proptest_hotwords_invariants_bounds_dedupe_and_zero_leaks() {
    let mut runner = TestRunner::new(fixed_config(3));
    let item_strat = prop_oneof![
        "[a-zA-Z0-9 _.:-]{0,96}",
        "[中文日本語한국어🚀 \t\r\n\u{202E}\u{2066}]{0,40}",
        Just(".env".to_owned()),
        Just(".env.local".to_owned()),
        Just("certs/prod.pem".to_owned()),
        Just("vault/master.key".to_owned()),
        Just("id_rsa".to_owned()),
        Just("blocked_custom.secret".to_owned()),
        "[A-Za-z0-9]{10,20}".prop_map(|s| format!("sk-proj-{s}")),
        "[A-Za-z0-9]{10,20}".prop_map(|s| format!("ghp_{s}")),
        "[a-z]{3,8}".prop_map(|u| format!("/Users/{u}/repo")),
        "[a-z]{3,8}".prop_map(|u| format!("C:\\Users\\{u}\\repo")),
        "[a-z]{3,8}".prop_map(|u| format!("~/{u}")),
    ];
    let list_strat = prop::collection::vec(item_strat, 0..=80);
    let shield_res = PrivacyShield::from_hexignore("*.secret\nprivate_dir/\n");
    assert!(shield_res.is_ok());
    let Ok(shield) = shield_res else { return };
    let redactor = SecretRedactor::default();

    let res = runner.run(&list_strat, |items| {
        let out = sanitize_hotwords(items.iter().map(String::as_str), Some(&shield));
        prop_assert!(out.len() <= VOICE_MAX_HOTWORDS);
        let mut seen = HashSet::new();
        for term in &out {
            prop_assert!(!term.is_empty());
            prop_assert!(term.len() <= VOICE_MAX_HOTWORD_BYTES);
            prop_assert_eq!(term.as_str(), term.trim());
            prop_assert!(!term.chars().any(|c| c.is_control() || is_bidi_override(c)));
            prop_assert!(seen.insert(term.to_lowercase()));
            prop_assert!(redactor.inspect(term).is_ok());
            let stripped = strip_host_home_prefixes(term);
            prop_assert_eq!(&stripped, term);
            let lo = term.to_ascii_lowercase();
            prop_assert!(!lo.contains("/users/"));
            prop_assert!(!lo.contains("/home/"));
            prop_assert!(!lo.contains("~/"));
            prop_assert!(!lo.contains(":\\users\\"));
            prop_assert!(!lo.contains("-----begin"));
            for is_dir in [false, true] {
                if let PrivacyDecision::Blocked(reason) = shield.evaluate(term, is_dir) {
                    prop_assert_eq!(reason, PrivacyBlockReason::InvalidPath);
                }
            }
        }
        Ok(())
    });
    assert!(res.is_ok(), "hotwords proptest failed: {res:?}");
}

// ============================================================================
// Part 3: Track Isolation, Language Hint, Pinned SHA-256 & 3s Polish Fallback
// ============================================================================

#[test]
fn track_isolation_language_allowlist_and_pinned_models() -> Check {
    use SttEngineKind as E;
    use VoiceTrackKind as T;

    let locals = [
        E::SenseVoiceSmallLocal,
        E::WhisperLargeV3TurboLocal,
        E::AppleSpeechAnalyzer,
    ];
    let clouds = [E::GroqWhisperTurbo, E::BailianAsr, E::OpenAiTranscribe];

    for &engine in &locals {
        assert_eq!(engine.track(), T::Local);
        assert_eq!(validate_track_engine(T::Local, engine), Ok(()));
        assert!(is_fallback_allowed(T::Local, engine));
        assert_eq!(
            validate_track_engine(T::Cloud, engine),
            Err(VoicePolicyError::TrackMismatch)
        );
        assert!(!is_fallback_allowed(T::Cloud, engine));
    }
    for &engine in &clouds {
        assert_eq!(engine.track(), T::Cloud);
        assert_eq!(
            validate_track_engine(T::Local, engine),
            Err(VoicePolicyError::CloudFallbackForbidden)
        );
        assert!(!is_fallback_allowed(T::Local, engine));
        assert_eq!(validate_track_engine(T::Cloud, engine), Ok(()));
        assert!(is_fallback_allowed(T::Cloud, engine));
    }

    // Language hint canonicalization vs strict fail-closed rejection.
    let valid_cases = [
        ("auto", "auto"),
        (" AUTO ", "auto"),
        ("zh", "zh"),
        ("zh-cn", "zh-CN"),
        ("  ZH-CN  ", "zh-CN"),
        ("Zh-Tw", "zh-TW"),
        ("EN", "en"),
        ("ja", "ja"),
        ("es", "es"),
        ("fr", "fr"),
        ("pt", "pt"),
        ("de", "de"),
        ("ko", "ko"),
    ];
    for (raw, canonical) in valid_cases {
        assert_eq!(validate_language_hint(raw)?, canonical);
    }
    for bad in [
        "",
        "   ",
        "zh CN",
        "zh_CN",
        "en-US",
        "zh\n",
        "\tzh",
        "zh\0",
        "zh; rm -rf /",
        "auto\u{202E}",
    ] {
        assert_eq!(
            validate_language_hint(bad),
            Err(VoicePolicyError::InvalidLanguageHint)
        );
    }

    // Pinned local models manifest invariants.
    let models = pinned_local_models();
    assert_eq!(models.len(), 2);
    let mut ids = HashSet::new();
    let mut hashes = HashSet::new();
    for m in models {
        assert_eq!(m.engine.track(), T::Local);
        assert_eq!(m.idle_ttl_secs, VOICE_STT_IDLE_TTL_SECS);
        assert_eq!(m.idle_ttl_secs, 60);
        assert!(m.approx_bytes > 0);
        assert!(!m.model_id.is_empty());
        assert!(!m.display_name.is_empty());
        assert!(is_valid_sha256_hex(m.expected_sha256));
        assert!(verify_model_sha256(m.expected_sha256, m.expected_sha256).is_ok());
        assert!(ids.insert(m.model_id));
        assert!(hashes.insert(m.expected_sha256));
    }
    assert!(pinned_local_model(E::SenseVoiceSmallLocal).is_some());
    assert!(pinned_local_model(E::WhisperLargeV3TurboLocal).is_some());
    assert!(pinned_local_model(E::AppleSpeechAnalyzer).is_none());
    for &cloud in &clouds {
        assert!(pinned_local_model(cloud).is_none());
    }
    Ok(())
}

#[test]
fn proptest_sha256_verification_strict_lowercase_and_single_char_mutation() {
    let mut runner = TestRunner::new(fixed_config(4));
    let strat = ("[0-9a-f]{64}", 0usize..64, 1u8..16);
    let res = runner.run(&strat, |(digest, idx, delta)| {
        prop_assert!(is_valid_sha256_hex(&digest));
        prop_assert_eq!(verify_model_sha256(&digest, &digest), Ok(()));

        // 1-char mutation at arbitrary position must fail with Sha256Mismatch.
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut mutated = digest.as_bytes().to_vec();
        let cur = mutated[idx];
        let pos = HEX.iter().position(|&b| b == cur).unwrap_or(0);
        mutated[idx] = HEX[(pos + usize::from(delta)) % 16];
        let mutated_str = core::str::from_utf8(&mutated)
            .map_err(|e| TestCaseError::fail(format!("utf8 failed: {e}")))?;
        prop_assert!(is_valid_sha256_hex(mutated_str));
        prop_assert_eq!(
            verify_model_sha256(&digest, mutated_str),
            Err(VoicePolicyError::Sha256Mismatch)
        );

        // Uppercase hex rejected with InvalidSha256.
        let upper = digest.to_ascii_uppercase();
        if upper != digest {
            prop_assert!(!is_valid_sha256_hex(&upper));
            prop_assert_eq!(
                verify_model_sha256(&digest, &upper),
                Err(VoicePolicyError::InvalidSha256)
            );
            prop_assert_eq!(
                verify_model_sha256(&upper, &digest),
                Err(VoicePolicyError::InvalidSha256)
            );
        }

        // Wrong length rejected with InvalidSha256.
        let short = &digest[..63];
        let long = format!("{digest}0");
        prop_assert_eq!(
            verify_model_sha256(&digest, short),
            Err(VoicePolicyError::InvalidSha256)
        );
        prop_assert_eq!(
            verify_model_sha256(&digest, &long),
            Err(VoicePolicyError::InvalidSha256)
        );
        Ok(())
    });
    assert!(res.is_ok(), "sha256 proptest failed: {res:?}");
}

#[test]
fn polish_3s_timeout_boundary_and_proptest_invariants() {
    assert_eq!(VOICE_POLISH_TIMEOUT_MS, 3_000);
    assert_eq!(VOICE_MAX_TRANSCRIPT_BYTES, 16 * 1024);

    // Exact 3,000 ms succeeds; 3,001 ms falls back with TimedOut.
    let ok_3000 = resolve_polish_outcome(
        "raw text",
        true,
        PolishAttempt::Succeeded {
            text: "Polished text.".to_owned(),
            elapsed_ms: 3_000,
        },
    );
    assert!(ok_3000.used_polish);
    assert_eq!(ok_3000.polished_text.as_deref(), Some("Polished text."));
    assert_eq!(ok_3000.fallback_reason, None);
    assert_eq!(ok_3000.raw_text, "raw text");

    let timeout_3001 = resolve_polish_outcome(
        "raw text",
        true,
        PolishAttempt::Succeeded {
            text: "Too late.".to_owned(),
            elapsed_ms: 3_001,
        },
    );
    assert!(!timeout_3001.used_polish);
    assert_eq!(timeout_3001.polished_text, None);
    assert_eq!(
        timeout_3001.fallback_reason,
        Some(PolishFallbackReason::TimedOut)
    );
    assert_eq!(timeout_3001.raw_text, "raw text");

    // Disabled, Skipped, TimedOut, RouteUnavailable, Failed, Empty, Oversized, Secret.
    let disabled = resolve_polish_outcome(
        "raw",
        false,
        PolishAttempt::Succeeded {
            text: "polished".to_owned(),
            elapsed_ms: 100,
        },
    );
    assert_eq!(
        disabled.fallback_reason,
        Some(PolishFallbackReason::Disabled)
    );
    assert!(!disabled.used_polish);

    assert_eq!(
        resolve_polish_outcome("raw", true, PolishAttempt::Skipped).fallback_reason,
        Some(PolishFallbackReason::Disabled)
    );
    assert_eq!(
        resolve_polish_outcome("raw", true, PolishAttempt::TimedOut).fallback_reason,
        Some(PolishFallbackReason::TimedOut)
    );
    assert_eq!(
        resolve_polish_outcome("raw", true, PolishAttempt::RouteUnavailable).fallback_reason,
        Some(PolishFallbackReason::RouteUnavailable)
    );
    assert_eq!(
        resolve_polish_outcome("raw", true, PolishAttempt::Failed).fallback_reason,
        Some(PolishFallbackReason::Failed)
    );
    assert_eq!(
        resolve_polish_outcome(
            "raw",
            true,
            PolishAttempt::Succeeded {
                text: "   \n\t ".to_owned(),
                elapsed_ms: 100,
            },
        )
        .fallback_reason,
        Some(PolishFallbackReason::EmptyOutput)
    );
    let exact_max_polish = resolve_polish_outcome(
        "raw",
        true,
        PolishAttempt::Succeeded {
            text: "a".repeat(VOICE_MAX_TRANSCRIPT_BYTES),
            elapsed_ms: 100,
        },
    );
    assert!(exact_max_polish.used_polish);
    assert_eq!(exact_max_polish.fallback_reason, None);

    assert_eq!(
        resolve_polish_outcome(
            "raw",
            true,
            PolishAttempt::Succeeded {
                text: "a".repeat(VOICE_MAX_TRANSCRIPT_BYTES + 1),
                elapsed_ms: 100,
            },
        )
        .fallback_reason,
        Some(PolishFallbackReason::OutputTooLarge)
    );
    assert_eq!(
        resolve_polish_outcome(
            "raw",
            true,
            PolishAttempt::Succeeded {
                text: "use sk-proj-secretkey1234567890".to_owned(),
                elapsed_ms: 100,
            },
        )
        .fallback_reason,
        Some(PolishFallbackReason::RedactedSecret)
    );

    // Oversized multi-byte UTF-8 raw_text truncates cleanly at <= 16 KiB char boundary.
    let big_raw = "中".repeat(6_000); // 18,000 bytes
    let res_big = resolve_polish_outcome(&big_raw, false, PolishAttempt::Skipped);
    assert!(res_big.raw_text.len() <= VOICE_MAX_TRANSCRIPT_BYTES);
    assert_eq!(res_big.raw_text.len(), 16_383); // 5461 * 3 bytes

    // 256-case fixed-seed proptest on resolve_polish_outcome invariants.
    let mut runner = TestRunner::new(fixed_config(5));
    let strat = (
        "[a-zA-Z0-9 中文🚀]{0,80}",
        any::<bool>(),
        0u64..=6_000,
        prop_oneof![
            "[a-zA-Z0-9 ,.中文]{1,40}",
            Just("   ".to_owned()),
            Just("token sk-proj-0123456789abcdef".to_owned()),
        ],
    );
    let prop_res = runner.run(&strat, |(raw, enabled, elapsed_ms, polished)| {
        let out = resolve_polish_outcome(
            &raw,
            enabled,
            PolishAttempt::Succeeded {
                text: polished.clone(),
                elapsed_ms,
            },
        );
        prop_assert!(out.raw_text.len() <= VOICE_MAX_TRANSCRIPT_BYTES);
        prop_assert_eq!(out.used_polish, out.polished_text.is_some());
        prop_assert_eq!(out.used_polish, out.fallback_reason.is_none());
        if !enabled {
            prop_assert_eq!(out.fallback_reason, Some(PolishFallbackReason::Disabled));
        } else if elapsed_ms > VOICE_POLISH_TIMEOUT_MS {
            prop_assert_eq!(out.fallback_reason, Some(PolishFallbackReason::TimedOut));
        } else if polished.trim().is_empty() {
            prop_assert_eq!(out.fallback_reason, Some(PolishFallbackReason::EmptyOutput));
        } else if SecretRedactor::default().inspect(&polished).is_err() {
            prop_assert_eq!(
                out.fallback_reason,
                Some(PolishFallbackReason::RedactedSecret)
            );
        } else {
            prop_assert!(out.used_polish);
            prop_assert_eq!(out.polished_text, Some(polished));
        }
        Ok(())
    });
    assert!(prop_res.is_ok(), "polish proptest failed: {prop_res:?}");
}
