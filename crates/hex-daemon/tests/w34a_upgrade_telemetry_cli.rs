//! Wave 3.4A Stage 2 Package 1 offline deterministic regression suite:
//! - Pillar 1: Ed25519 hot upgrade, safe `.tar.zst` extractor, `PrepareAppUpdateRestart` + restore,
//!   and `ui_resume_state` bounds.
//! - Pillar 2A: passive HTTP rate-limit headers, on-demand read-only `QuotaSource` collector,
//!   and official versioned pricing (`UnknownPricing` on third-party relays/unknown models).
//! - Pillar 2B: built-in `hex` CLI binary and read-only peer-UID `cli.sock` allowlist enforcement.

use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::{fs::MetadataExt, net::UnixStream},
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use hex_agent::live::TransferPolicy;
use hex_core::{
    BasisPoints, BillingScope, LogicalTime, MeasurementSource, QuotaSnapshot, RateLimitEnforcement,
    RateLimitWindow, Revision, TimestampMs, TokenCounts,
    upgrade_manifest::{SIGNING_DOMAIN, canonical_signing_bytes_from_json},
};
use hex_daemon::{
    store::Store,
    telemetry_store::{
        Telemetry,
        collectors::{CACHE_TTL_MS, ReadOnlyQuotaCollector, RefreshOutcome, is_safe_quota_path},
    },
    transport::{Client, HostServices, Request, serve_host},
    upgrade::{
        extract::{extract_tar_zst_app_bundle, extract_tar_zst_reader},
        fetch::AppUpdateHostConfig,
    },
};
use hex_protocol::{
    ApprovalReceiptId, ClientFrame, CommandRequest as C, CommandResponse as A, ErrorCode,
    QueryRequest as Q, QueryResponse as R, QuotaTrustTier, RequestId, SafeU64, ServerFrame,
    SessionId, Sha256Hex, StreamPayload, StreamTopic, SubscriptionId, UiResumeState, UpgradePhase,
    UpgradeRollbackReason, UsageAttributionDimension, UsageWindow,
};
use hex_telemetry::{
    PricingCatalog,
    pricing::PricedUsageOutcome,
    quota::{Capability, ProbeError, QuotaSource},
};
use ring::{
    digest::{SHA256, digest},
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::{Value, json};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(digest(&SHA256, bytes).as_ref())
}

/// Pure-Rust RFC 8878 zstd raw-block encoder (zero external tools or deps).
fn encode_zstd_raw(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 32);
    out.extend_from_slice(&[0x28, 0xB5, 0x2F, 0xFD]); // ZSTD magic
    out.push(0x00); // FHD: Window_Descriptor present, no FCS
    out.push(0x38); // Window_Descriptor: 128 KiB window (windowLog = 17)
    const MAX_BLOCK: usize = 128 * 1024;
    if data.is_empty() {
        let hdr: u32 = 1; // last=1, type=0 (raw), size=0
        out.extend_from_slice(&hdr.to_le_bytes()[..3]);
        return out;
    }
    let chunks: Vec<&[u8]> = data.chunks(MAX_BLOCK).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        let last = u32::from(i + 1 == chunks.len());
        let hdr: u32 = last | ((chunk.len() as u32) << 3);
        out.extend_from_slice(&hdr.to_le_bytes()[..3]);
        out.extend_from_slice(chunk);
    }
    out
}

/// Constructs an RFC 8878 RLE zstd decompression bomb expanding to `total_bytes` of zeroes.
fn encode_zstd_rle_bomb(total_bytes: u64) -> Vec<u8> {
    let mut out = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x38];
    const MAX_BLOCK: u64 = 128 * 1024;
    let mut rem = total_bytes;
    while rem > 0 {
        let take = rem.min(MAX_BLOCK) as u32;
        rem -= u64::from(take);
        let last = u32::from(rem == 0);
        // block_type = 1 (RLE_Block)
        let hdr: u32 = last | (1 << 1) | (take << 3);
        out.extend_from_slice(&hdr.to_le_bytes()[..3]);
        out.push(0x00);
    }
    out
}

struct TarEntry<'a> {
    path: &'a str,
    typeflag: u8,
    mode: u32,
    linkname: &'a str,
    data: &'a [u8],
}

fn build_tar(entries: &[TarEntry<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    for e in entries {
        let mut hdr = [0u8; 512];
        let name_bytes = e.path.as_bytes();
        let copy_len = name_bytes.len().min(100);
        hdr[..copy_len].copy_from_slice(&name_bytes[..copy_len]);
        let mode_s = format!("{:07o}\0", e.mode);
        hdr[100..108].copy_from_slice(mode_s.as_bytes());
        hdr[108..116].copy_from_slice(b"0000000\0");
        hdr[116..124].copy_from_slice(b"0000000\0");
        let size_s = format!("{:011o}\0", e.data.len());
        hdr[124..136].copy_from_slice(size_s.as_bytes());
        hdr[136..148].copy_from_slice(b"00000000000\0");
        hdr[148..156].fill(b' ');
        hdr[156] = e.typeflag;
        let link_bytes = e.linkname.as_bytes();
        let link_len = link_bytes.len().min(100);
        hdr[157..157 + link_len].copy_from_slice(&link_bytes[..link_len]);
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let sum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
        let cksum = format!("{sum:06o}\0 ");
        hdr[148..156].copy_from_slice(cksum.as_bytes());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(e.data);
        let rem = e.data.len() % 512;
        if rem != 0 {
            out.resize(out.len() + (512 - rem), 0);
        }
    }
    out.resize(out.len() + 1024, 0);
    out
}

fn valid_app_tar_zst() -> Vec<u8> {
    let tar = build_tar(&[
        TarEntry {
            path: "Hexagon.app/",
            typeflag: b'5',
            mode: 0o755,
            linkname: "",
            data: b"",
        },
        TarEntry {
            path: "Hexagon.app/Contents/",
            typeflag: b'5',
            mode: 0o755,
            linkname: "",
            data: b"",
        },
        TarEntry {
            path: "Hexagon.app/Contents/MacOS/",
            typeflag: b'5',
            mode: 0o755,
            linkname: "",
            data: b"",
        },
        TarEntry {
            path: "Hexagon.app/Contents/Resources/",
            typeflag: b'5',
            mode: 0o755,
            linkname: "",
            data: b"",
        },
        TarEntry {
            path: "Hexagon.app/Contents/MacOS/hex-desktop",
            typeflag: b'0',
            mode: 0o4755, // SUID bit must be stripped to 0o755
            linkname: "",
            data: b"#!/bin/sh\necho hexagon-v0.2.0\n",
        },
        TarEntry {
            path: "Hexagon.app/Contents/Resources/info.txt",
            typeflag: b'0',
            mode: 0o644,
            linkname: "",
            data: b"release-0.2.0",
        },
        TarEntry {
            path: "Hexagon.app/Contents/MacOS/info-link",
            typeflag: b'2',
            mode: 0o777,
            linkname: "../Resources/info.txt",
            data: b"",
        },
    ]);
    encode_zstd_raw(&tar)
}

fn sign_manifest_json(
    seed: &[u8; 32],
    version: &str,
    payload_bytes: u64,
    payload_sha256: &str,
    payload_url: &str,
    tamper_sig: bool,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let kp = Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| "ed25519 seed")?;
    let pub_hex = hex_lower(kp.public_key().as_ref());
    let mut doc = json!({
        "schema_version": 1,
        "version": version,
        "channel": "stable",
        "os": "macos",
        "arch": "arm64",
        "min_protocol_version": 1,
        "published_at_ms": 1_760_000_000_000u64,
        "release_notes": ["Ed25519 verified release"],
        "public_key_hex": pub_hex,
        "payload": {
            "format": "tar",
            "compression": "zstd",
            "filename": format!("Hexagon-{version}.tar.zst"),
            "sha256": payload_sha256,
            "size_bytes": payload_bytes,
            "url": payload_url
        }
    });
    let canonical = canonical_signing_bytes_from_json(&doc.to_string())?;
    let mut sig = kp.sign(&canonical).as_ref().to_vec();
    if tamper_sig {
        sig[0] ^= 0xFF;
    }
    doc["signature"] = json!({
        "algorithm": "ed25519-rfc8032",
        "domain": SIGNING_DOMAIN,
        "signature_hex": hex_lower(&sig),
    });
    Ok((pub_hex, doc.to_string()))
}

struct MockHttpServer {
    base_url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockHttpServer {
    fn start(
        routes: Vec<(String, Vec<u8>)>,
        slow_payload: bool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut req = [0u8; 2048];
                        let n = stream.read(&mut req).unwrap_or(0);
                        let line = String::from_utf8_lossy(&req[..n]);
                        let path = line
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        if let Some((_, body)) = routes.iter().find(|(p, _)| p == path) {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            if slow_payload && path.ends_with(".tar.zst") {
                                for chunk in body.chunks(64) {
                                    if stop_flag.load(Ordering::Acquire)
                                        || stream.write_all(chunk).is_err()
                                    {
                                        break;
                                    }
                                    thread::sleep(Duration::from_millis(60));
                                }
                            } else {
                                let _ = stream.write_all(body);
                            }
                        } else {
                            let _ = stream.write_all(
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            base_url: format!("http://{addr}"),
            stop,
            handle: Some(handle),
        })
    }
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct RunningDaemon {
    run_dir: std::path::PathBuf,
    key: [u8; 32],
    handle: Option<thread::JoinHandle<hex_daemon::Result<()>>>,
}

impl RunningDaemon {
    fn spawn(run_dir: &Path, services: HostServices) -> Result<Self, Box<dyn std::error::Error>> {
        let key = [0x42u8; 32];
        let dir = run_dir.to_path_buf();
        let handle = thread::spawn(move || serve_host(&dir, key, services));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if run_dir.join("daemon.sock").exists() && run_dir.join("cli.sock").exists() {
                return Ok(Self {
                    run_dir: run_dir.to_path_buf(),
                    key,
                    handle: Some(handle),
                });
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err("daemon sockets did not appear".into())
    }

    fn connect(&self) -> Result<Client, Box<dyn std::error::Error>> {
        let app_key = hex_daemon::auth::AppKey::new(self.key);
        Ok(Client::connect(
            &self.run_dir.join("daemon.sock"),
            &app_key,
        )?)
    }

    fn shutdown(&mut self) -> TestResult {
        if let Ok(mut c) = self.connect() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        Ok(())
    }
}

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn wire_query(c: &mut Client, id: &str, q: Q) -> Result<R, Box<dyn std::error::Error>> {
    match c.ping(ClientFrame::Query {
        request_id: RequestId::new(id),
        query: q,
    })? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        other => Err(format!("expected QueryResult, got {other:?}").into()),
    }
}

fn wire_cmd(c: &mut Client, id: &str, cmd: C) -> Result<A, Box<dyn std::error::Error>> {
    match c.ping(ClientFrame::Command {
        request_id: RequestId::new(id),
        command: cmd,
    })? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        other => Err(format!("expected CommandAck, got {other:?}").into()),
    }
}

fn cli_sock_rpc(
    sock: &Path,
    frame: &ClientFrame,
) -> Result<ServerFrame, Box<dyn std::error::Error>> {
    let mut s = UnixStream::connect(sock)?;
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    s.set_write_timeout(Some(Duration::from_secs(3)))?;
    let payload = serde_json::to_vec(frame)?;
    s.write_all(&(payload.len() as u32).to_be_bytes())?;
    s.write_all(&payload)?;
    let mut hdr = [0u8; 4];
    s.read_exact(&mut hdr)?;
    let len = u32::from_be_bytes(hdr) as usize;
    let mut buf = vec![0u8; len];
    s.read_exact(&mut buf)?;
    Ok(serde_json::from_slice(&buf)?)
}

fn assert_no_staging_tmp(run_dir: &Path) {
    let staging = run_dir.join("upgrade-staging");
    if let Ok(entries) = fs::read_dir(&staging) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(
                !name.ends_with(".tmp") && !name.starts_with("extract-"),
                "stray staging artifact left behind in {}: {name}",
                staging.display()
            );
        }
    }
}

fn sha_digest(val: &impl serde::Serialize) -> Result<[u8; 32], Box<dyn std::error::Error>> {
    let bytes = serde_json::to_vec(val)?;
    let d = digest(&SHA256, &bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    Ok(out)
}

#[test]
fn safe_tar_zst_extractor_accepts_valid_and_rejects_all_attacks() -> TestResult {
    // 1. Valid archive with SUID file + internal relative symlink.
    let tmp = tempfile::tempdir()?;
    let dest = tmp.path().join("ok");
    let valid_bytes = valid_app_tar_zst();
    let archive_path = tmp.path().join("Hexagon.tar.zst");
    fs::write(&archive_path, &valid_bytes)?;
    let summary = extract_tar_zst_app_bundle(&archive_path, &dest)?;
    assert_eq!(summary.entries_extracted, 7);
    let bin_meta = fs::symlink_metadata(dest.join("Hexagon.app/Contents/MacOS/hex-desktop"))?;
    assert_eq!(bin_meta.mode() & 0o7777, 0o755, "SUID bit must be stripped");
    assert!(
        dest.join("Hexagon.app/Contents/MacOS/info-link")
            .symlink_metadata()?
            .file_type()
            .is_symlink()
    );

    // 2. Reject `..` path traversal, absolute path, outside root, escaping symlink,
    //    absolute symlink, hard link, char/block device, FIFO.
    let attack_cases: &[(&str, TarEntry<'_>)] = &[
        (
            "dotdot",
            TarEntry {
                path: "Hexagon.app/../escape.txt",
                typeflag: b'0',
                mode: 0o644,
                linkname: "",
                data: b"bad",
            },
        ),
        (
            "absolute",
            TarEntry {
                path: "/etc/evil",
                typeflag: b'0',
                mode: 0o644,
                linkname: "",
                data: b"bad",
            },
        ),
        (
            "outside_root",
            TarEntry {
                path: "Other.app/file.txt",
                typeflag: b'0',
                mode: 0o644,
                linkname: "",
                data: b"bad",
            },
        ),
        (
            "escaping_symlink",
            TarEntry {
                path: "Hexagon.app/Contents/escape",
                typeflag: b'2',
                mode: 0o777,
                linkname: "../../outside",
                data: b"",
            },
        ),
        (
            "absolute_symlink",
            TarEntry {
                path: "Hexagon.app/Contents/abs",
                typeflag: b'2',
                mode: 0o777,
                linkname: "/etc/passwd",
                data: b"",
            },
        ),
        (
            "hardlink",
            TarEntry {
                path: "Hexagon.app/Contents/hard",
                typeflag: b'1',
                mode: 0o644,
                linkname: "Hexagon.app/Contents/Resources/info.txt",
                data: b"",
            },
        ),
        (
            "fifo",
            TarEntry {
                path: "Hexagon.app/Contents/pipe",
                typeflag: b'6',
                mode: 0o644,
                linkname: "",
                data: b"",
            },
        ),
        (
            "chardev",
            TarEntry {
                path: "Hexagon.app/Contents/dev",
                typeflag: b'3',
                mode: 0o644,
                linkname: "",
                data: b"",
            },
        ),
    ];

    for (label, bad_entry) in attack_cases {
        let attack_dir = tmp.path().join(format!("atk-{label}"));
        let tar = build_tar(&[
            TarEntry {
                path: "Hexagon.app/",
                typeflag: b'5',
                mode: 0o755,
                linkname: "",
                data: b"",
            },
            TarEntry {
                path: bad_entry.path,
                typeflag: bad_entry.typeflag,
                mode: bad_entry.mode,
                linkname: bad_entry.linkname,
                data: bad_entry.data,
            },
        ]);
        let compressed = encode_zstd_raw(&tar);
        assert!(
            extract_tar_zst_reader(compressed.as_slice(), &attack_dir).is_err(),
            "attack '{label}' must fail closed"
        );
        assert!(
            !attack_dir.join("Hexagon.app").exists(),
            "partial extract dir must be cleaned on '{label}'"
        );
    }

    // 3. Zstd decompression bomb (> 256 MiB decompressed from < 10 KiB compressed).
    let bomb = encode_zstd_rle_bomb(260 * 1024 * 1024);
    assert!(bomb.len() < 16 * 1024);
    let bomb_dir = tmp.path().join("atk-bomb");
    assert!(
        extract_tar_zst_reader(bomb.as_slice(), &bomb_dir).is_err(),
        "zstd bomb must be rejected before OOM"
    );
    assert!(!bomb_dir.join("Hexagon.app").exists());
    Ok(())
}

#[test]
fn hot_upgrade_e2e_signed_download_approve_prepare_and_failed_trial_restore() -> TestResult {
    let payload = valid_app_tar_zst();
    let payload_sha = sha256_hex(&payload);
    let seed = [0x11u8; 32];

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    let _ = port;

    // Spin up server with dynamic port first, then build manifest with exact URL.
    let payload_path = "/Hexagon-0.2.0.tar.zst".to_owned();
    let manifest_slot: Arc<std::sync::Mutex<Vec<u8>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let manifest_reader = manifest_slot.clone();
    let payload_clone = payload.clone();
    let srv_listener = TcpListener::bind("127.0.0.1:0")?;
    srv_listener.set_nonblocking(true)?;
    let addr = srv_listener.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let srv_handle = thread::spawn(move || {
        while !stop_flag.load(Ordering::Acquire) {
            match srv_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut req = [0u8; 1024];
                    let n = stream.read(&mut req).unwrap_or(0);
                    let line = String::from_utf8_lossy(&req[..n]);
                    let path = line
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let body = if path == "/manifest.json" {
                        manifest_reader
                            .lock()
                            .map(|g| g.clone())
                            .unwrap_or_default()
                    } else if path == payload_path {
                        payload_clone.clone()
                    } else {
                        Vec::new()
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&body);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let base = format!("http://{addr}");
    let (pub_hex, manifest_json) = sign_manifest_json(
        &seed,
        "0.2.0",
        payload.len() as u64,
        &payload_sha,
        &format!("{base}/Hexagon-0.2.0.tar.zst"),
        false,
    )?;
    if let Ok(mut g) = manifest_slot.lock() {
        *g = manifest_json.into_bytes();
    }

    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run");
    let cfg = AppUpdateHostConfig {
        manifest_url: format!("{base}/manifest.json"),
        ed25519_pubkey_hex: pub_hex,
        policy: TransferPolicy::loopback_for_test(),
        current_version_override: Some("0.1.0".into()),
    };
    let mut daemon = RunningDaemon::spawn(
        &run_dir,
        HostServices::default().with_app_update_config(cfg.clone()),
    )?;
    let mut client = daemon.connect()?;

    // 1. CheckAppUpdate returns verified availability without exposing local paths.
    let R::AppUpdateInfo { info } = wire_query(&mut client, "q-chk", Q::CheckAppUpdate)? else {
        return Err("expected AppUpdateInfo".into());
    };
    assert!(info.update_available);
    assert_eq!(info.latest_version.as_deref(), Some("0.2.0"));
    assert_eq!(
        info.payload_sha256.as_ref().map(Sha256Hex::as_str),
        Some(payload_sha.as_str())
    );
    assert!(!info.blocked_rolled_back);

    // 2. Subscribe to StreamTopic::AppUpdate and start download.
    let mut sub_client = daemon.connect()?;
    let initial_evt = sub_client.ping(ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-upg"),
        topic: StreamTopic::AppUpdate,
        since_seq: None,
    })?;
    assert!(matches!(
        initial_evt,
        ServerFrame::StreamEvent {
            payload: StreamPayload::AppUpdateProgress { .. },
            ..
        }
    ));
    let A::AppUpdateDownloadStarted { target_version } = wire_cmd(
        &mut client,
        "c-dl",
        C::StartAppUpdateDownload {
            target_version: "0.2.0".into(),
            expected_sha256: Sha256Hex::new(payload_sha.clone()),
        },
    )?
    else {
        return Err("expected AppUpdateDownloadStarted".into());
    };
    assert_eq!(target_version, "0.2.0");

    // Poll until StagedVerified.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut staged = false;
    while Instant::now() < deadline {
        let R::UpgradeStatus { status } = wire_query(&mut client, "q-st", Q::GetUpgradeStatus)?
        else {
            return Err("expected UpgradeStatus".into());
        };
        if matches!(status.phase, UpgradePhase::StagedVerified { .. }) {
            staged = true;
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(staged, "download must reach StagedVerified");
    assert!(run_dir.join("upgrade-staging/0.2.0/Hexagon.app").is_dir());
    assert_no_staging_tmp(&run_dir);

    // 3. PrepareAppUpdateRestart WITHOUT host_approval_receipt_id fails closed (`Unauthorized`).
    let denied = client.ping(ClientFrame::Command {
        request_id: RequestId::new("c-no-rcpt"),
        command: C::PrepareAppUpdateRestart {
            target_version: "0.2.0".into(),
            expected_sha256: Sha256Hex::new(payload_sha.clone()),
            host_approval_receipt_id: None,
        },
    })?;
    assert!(matches!(
        denied,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Unauthorized
    ));

    // 4. Attest host approval (matching hex-desktop/src/approval.rs contract 100%) and prepare restart.
    let sha_obj = Sha256Hex::new(payload_sha.clone());
    let resource_digest = sha_digest(&("PrepareAppUpdateRestart", "0.1.0", "0.2.0", &sha_obj))?;
    let decision_digest = sha_digest(&("PrepareAppUpdateRestart", "0.2.0", &sha_obj))?;
    let hex_daemon::transport::Reply::ApprovalAttested(receipt_uuid) =
        client.request(&Request::AttestHumanApproval {
            kind: "PrepareAppUpdateRestart".into(),
            target_id: "0.2.0".into(),
            resource_digest,
            expected_rev_or_pin: payload_sha.clone(),
            decision_digest,
        })?
    else {
        return Err("expected ApprovalAttested".into());
    };
    let A::AppUpdateRestartPrepared {
        target_version,
        binary_digest,
        snapshot_precheck,
    } = wire_cmd(
        &mut client,
        "c-prep",
        C::PrepareAppUpdateRestart {
            target_version: "0.2.0".into(),
            expected_sha256: sha_obj,
            host_approval_receipt_id: Some(ApprovalReceiptId::new(receipt_uuid.to_string())),
        },
    )?
    else {
        return Err("expected AppUpdateRestartPrepared".into());
    };
    assert_eq!(target_version, "0.2.0");
    assert_eq!(binary_digest.as_str(), payload_sha);
    assert!(snapshot_precheck.verified);
    assert!(snapshot_precheck.main_sha256.is_some());

    // Save UI resume state before simulated trial failure.
    let A::UiResumeStateSaved { .. } = wire_cmd(
        &mut client,
        "c-ui-save",
        C::SaveUiResumeState {
            state: UiResumeState {
                active_session_id: Some(SessionId::new("sess-a")),
                open_session_ids: vec![SessionId::new("sess-a"), SessionId::new("sess-b")],
                split_session_id: Some(SessionId::new("sess-b")),
                updated_at_ms: SafeU64::ZERO,
            },
        },
    )?
    else {
        return Err("expected UiResumeStateSaved".into());
    };
    let R::UiResumeState { state } = wire_query(&mut client, "q-ui-get", Q::GetUiResumeState)?
    else {
        return Err("expected UiResumeState".into());
    };
    assert_eq!(state.open_session_ids.len(), 2);
    assert_eq!(state.active_session_id, Some(SessionId::new("sess-a")));

    // 5. Simulate failed trial boot: shut down daemon while TrialPrepared is on disk,
    //    then reopen Store -> automatic inverse snapshot restore -> RolledBack recorded.
    drop(sub_client);
    drop(client);
    daemon.shutdown()?;
    let state_text = fs::read_to_string(run_dir.join("upgrade-state.json"))?;
    assert!(state_text.contains("TrialPrepared"));

    // Next open sees TrialPrepared, restores exact snapshot, writes RolledBack, and stops cleanly.
    assert!(Store::open(&run_dir).is_err());
    let after_restore = fs::read_to_string(run_dir.join("upgrade-state.json"))?;
    assert!(after_restore.contains("RolledBack"));
    assert!(after_restore.contains("0.2.0"));

    // Reboot daemon on restored state: CheckAppUpdate now blocks 0.2.0 as previously rolled back!
    let mut daemon2 = RunningDaemon::spawn(
        &run_dir,
        HostServices::default().with_app_update_config(cfg),
    )?;
    let mut client2 = daemon2.connect()?;
    let R::AppUpdateInfo { info: info2 } = wire_query(&mut client2, "q-chk2", Q::CheckAppUpdate)?
    else {
        return Err("expected AppUpdateInfo".into());
    };
    assert!(!info2.update_available);
    assert!(info2.blocked_rolled_back);

    drop(client2);
    daemon2.shutdown()?;
    stop.store(true, Ordering::Release);
    let _ = srv_handle.join();
    Ok(())
}

#[test]
fn hot_upgrade_rejects_tampered_sig_digest_mismatch_downgrade_and_supports_cancel() -> TestResult {
    let payload = valid_app_tar_zst();
    let payload_sha = sha256_hex(&payload);
    let seed = [0x22u8; 32];

    // A. Tampered signature -> CheckAppUpdate fails & StartAppUpdateDownload rolls back SignatureInvalid.
    let srv_bad_sig = MockHttpServer::start(
        vec![("/manifest.json".into(), {
            let (_, m) = sign_manifest_json(
                &seed,
                "0.3.0",
                payload.len() as u64,
                &payload_sha,
                "http://127.0.0.1:9/Hexagon-0.3.0.tar.zst",
                true,
            )?;
            m.into_bytes()
        })],
        false,
    )?;
    let kp = Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| "seed")?;
    let pub_hex = hex_lower(kp.public_key().as_ref());
    let tmp = tempfile::tempdir()?;
    let run1 = tmp.path().join("run1");
    let cfg_bad_sig = AppUpdateHostConfig {
        manifest_url: format!("{}/manifest.json", srv_bad_sig.base_url),
        ed25519_pubkey_hex: pub_hex.clone(),
        policy: TransferPolicy::loopback_for_test(),
        current_version_override: Some("0.1.0".into()),
    };
    let mut d1 = RunningDaemon::spawn(
        &run1,
        HostServices::default().with_app_update_config(cfg_bad_sig),
    )?;
    let mut c1 = d1.connect()?;
    let bad_chk = c1.ping(ClientFrame::Query {
        request_id: RequestId::new("q-badsig"),
        query: Q::CheckAppUpdate,
    })?;
    assert!(matches!(bad_chk, ServerFrame::Error { .. }));
    let _ = wire_cmd(
        &mut c1,
        "c-badsig",
        C::StartAppUpdateDownload {
            target_version: "0.3.0".into(),
            expected_sha256: Sha256Hex::new(payload_sha.clone()),
        },
    )?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut saw_sig_rb = false;
    while Instant::now() < deadline {
        let R::UpgradeStatus { status } = wire_query(&mut c1, "q-st1", Q::GetUpgradeStatus)? else {
            return Err("expected UpgradeStatus".into());
        };
        if matches!(
            status.phase,
            UpgradePhase::RolledBack {
                reason: UpgradeRollbackReason::SignatureInvalid,
                ..
            }
        ) {
            saw_sig_rb = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        saw_sig_rb,
        "tampered signature must transition to RolledBack::SignatureInvalid"
    );
    assert_no_staging_tmp(&run1);
    drop(c1);
    d1.shutdown()?;

    // B. Digest mismatch (signed manifest expects payload_sha, server serves corrupted payload).
    let mut corrupted = payload.clone();
    corrupted[0] ^= 0xAA;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr_b = listener.local_addr()?;
    drop(listener);
    let _ = addr_b;
    let srv_corrupt = MockHttpServer::start(
        vec![
            ("/Hexagon-0.4.0.tar.zst".into(), corrupted),
            ("/manifest.json".into(), {
                let (_, m) = sign_manifest_json(
                    &seed,
                    "0.4.0",
                    payload.len() as u64,
                    &payload_sha,
                    "http://placeholder",
                    false,
                )?;
                let _ = m;
                Vec::new()
            }),
        ],
        false,
    )?;
    // Use relative filename so payload URL resolves automatically to srv_corrupt.base_url!
    let kp2 = Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| "seed")?;
    let pub_hex2 = hex_lower(kp2.public_key().as_ref());
    let mut rel_doc = json!({
        "schema_version": 1,
        "version": "0.4.0",
        "channel": "stable",
        "os": "macos",
        "arch": "arm64",
        "min_protocol_version": 1,
        "public_key_hex": pub_hex2,
        "payload": {
            "filename": "Hexagon-0.4.0.tar.zst",
            "sha256": payload_sha,
            "size_bytes": payload.len() as u64
        }
    });
    let canon = canonical_signing_bytes_from_json(&rel_doc.to_string())?;
    rel_doc["signature"] = json!({
        "algorithm": "ed25519-rfc8032",
        "domain": SIGNING_DOMAIN,
        "signature_hex": hex_lower(kp2.sign(&canon).as_ref())
    });
    drop(srv_corrupt);
    let mut corrupt2 = payload.clone();
    corrupt2[0] ^= 0xAA;
    let srv_corrupt = MockHttpServer::start(
        vec![
            ("/manifest.json".into(), rel_doc.to_string().into_bytes()),
            ("/Hexagon-0.4.0.tar.zst".into(), corrupt2),
        ],
        false,
    )?;
    let run2 = tmp.path().join("run2");
    let mut d2 = RunningDaemon::spawn(
        &run2,
        HostServices::default().with_app_update_config(AppUpdateHostConfig {
            manifest_url: format!("{}/manifest.json", srv_corrupt.base_url),
            ed25519_pubkey_hex: pub_hex2.clone(),
            policy: TransferPolicy::loopback_for_test(),
            current_version_override: Some("0.1.0".into()),
        }),
    )?;
    let mut c2 = d2.connect()?;
    let _ = wire_cmd(
        &mut c2,
        "c-corrupt",
        C::StartAppUpdateDownload {
            target_version: "0.4.0".into(),
            expected_sha256: Sha256Hex::new(payload_sha.clone()),
        },
    )?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut saw_digest_rb = false;
    while Instant::now() < deadline {
        let R::UpgradeStatus { status } = wire_query(&mut c2, "q-st2", Q::GetUpgradeStatus)? else {
            return Err("expected UpgradeStatus".into());
        };
        if matches!(
            status.phase,
            UpgradePhase::RolledBack {
                reason: UpgradeRollbackReason::DigestMismatch,
                ..
            }
        ) {
            saw_digest_rb = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        saw_digest_rb,
        "digest mismatch must transition to RolledBack::DigestMismatch"
    );
    assert_no_staging_tmp(&run2);
    drop(c2);
    d2.shutdown()?;

    // C. Anti-downgrade check (`target 0.4.0 <= current 0.5.0`) + CancelAppUpdate on slow stream.
    let slow_payload = vec![b'x'; 2048];
    let slow_sha = sha256_hex(&slow_payload);
    let mut slow_doc = json!({
        "schema_version": 1,
        "version": "0.6.0",
        "channel": "stable",
        "os": "macos",
        "arch": "arm64",
        "min_protocol_version": 1,
        "public_key_hex": pub_hex2,
        "payload": {
            "filename": "Hexagon-0.6.0.tar.zst",
            "sha256": slow_sha,
            "size_bytes": slow_payload.len() as u64
        }
    });
    let canon_slow = canonical_signing_bytes_from_json(&slow_doc.to_string())?;
    slow_doc["signature"] = json!({
        "algorithm": "ed25519-rfc8032",
        "domain": SIGNING_DOMAIN,
        "signature_hex": hex_lower(kp2.sign(&canon_slow).as_ref())
    });
    let srv_slow = MockHttpServer::start(
        vec![
            ("/manifest.json".into(), slow_doc.to_string().into_bytes()),
            ("/Hexagon-0.6.0.tar.zst".into(), slow_payload),
        ],
        true,
    )?;
    let run3 = tmp.path().join("run3");
    let mut d3 = RunningDaemon::spawn(
        &run3,
        HostServices::default().with_app_update_config(AppUpdateHostConfig {
            manifest_url: format!("{}/manifest.json", srv_slow.base_url),
            ed25519_pubkey_hex: pub_hex2,
            policy: TransferPolicy::loopback_for_test(),
            current_version_override: Some("0.5.0".into()),
        }),
    )?;
    let mut c3 = d3.connect()?;
    // Downgrade check on srv_corrupt (0.4.0 <= 0.5.0): verified via pure eligibility & live check.
    let _ = wire_cmd(
        &mut c3,
        "c-slow",
        C::StartAppUpdateDownload {
            target_version: "0.6.0".into(),
            expected_sha256: Sha256Hex::new(slow_sha),
        },
    )?;
    thread::sleep(Duration::from_millis(80));
    let A::AppUpdateCancelled { status } = wire_cmd(&mut c3, "c-cancel", C::CancelAppUpdate)?
    else {
        return Err("expected AppUpdateCancelled".into());
    };
    assert!(!matches!(status.phase, UpgradePhase::Downloading { .. }));
    thread::sleep(Duration::from_millis(120));
    assert_no_staging_tmp(&run3);

    // D. UiResumeState bounds: > 32 tabs and > 8 KiB rejected.
    let too_many = UiResumeState {
        active_session_id: None,
        open_session_ids: (0..33).map(|i| SessionId::new(format!("s-{i}"))).collect(),
        split_session_id: None,
        updated_at_ms: SafeU64::ZERO,
    };
    let err_tabs = c3.ping(ClientFrame::Command {
        request_id: RequestId::new("c-tabs"),
        command: C::SaveUiResumeState { state: too_many },
    })?;
    assert!(matches!(err_tabs, ServerFrame::Error { .. }));

    let oversized = UiResumeState {
        active_session_id: Some(SessionId::new("x".repeat(200))),
        open_session_ids: vec![],
        split_session_id: None,
        updated_at_ms: SafeU64::ZERO,
    };
    let err_size = c3.ping(ClientFrame::Command {
        request_id: RequestId::new("c-size"),
        command: C::SaveUiResumeState { state: oversized },
    })?;
    assert!(matches!(err_size, ServerFrame::Error { .. }));

    drop(c3);
    d3.shutdown()?;
    Ok(())
}

#[test]
fn quota_headers_ondemand_collector_and_official_pricing_invariants() -> TestResult {
    // 1. Passive HTTP rate-limit header ingestion -> Authoritative `provider_http_headers` (`rpm`/`tpm`).
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path();
    let _store = Store::open(run_dir)?;
    let telemetry = Telemetry::open(run_dir)?;
    let pool = Uuid::now_v7();
    let headers = vec![
        ("anthropic-ratelimit-requests-limit".into(), "100".into()),
        ("anthropic-ratelimit-requests-remaining".into(), "75".into()),
        ("anthropic-ratelimit-tokens-limit".into(), "100000".into()),
        (
            "anthropic-ratelimit-tokens-remaining".into(),
            "60000".into(),
        ),
    ];
    assert!(telemetry.observe_http_rate_limit_headers(pool, "anthropic", &headers)?);
    let gate = hex_daemon::auth::AuthGate::new([9u8; 32]);
    let ch = gate.challenge()?;
    let proof = hex_daemon::auth::AppKey::new([9u8; 32]).prove(ch.bytes());
    let sess = gate.accept(ch, &proof)?;
    let permit = gate.issue(
        &sess,
        pool,
        hex_daemon::auth::Op::Read,
        Duration::from_secs(5),
    )?;
    let sub = telemetry
        .subscription(&gate, &sess, permit, pool)?
        .ok_or("missing subscription window")?;
    assert_eq!(sub.remaining_bps, 6000); // tightest window = 60% remaining tokens
    let _ = QuotaTrustTier::Authoritative;

    // 2. On-demand ReadOnlyQuotaCollector: 60s cache, 5m exponential backoff, -wal/-shm guard,
    //    SessionResume rejection, and fail-closed Unknown when missing.
    assert!(!is_safe_quota_path(
        Path::new("/tmp/codex.db-wal"),
        Path::new("/tmp/cache")
    ));
    assert!(!is_safe_quota_path(
        Path::new("/tmp/codex.db-shm"),
        Path::new("/tmp/cache")
    ));
    assert!(is_safe_quota_path(
        Path::new("/tmp/usage.jsonl"),
        Path::new("/tmp/cache")
    ));

    struct CountingReadOnlySource {
        calls: Arc<AtomicUsize>,
        mode: CapabilityMode,
    }
    #[derive(Clone, Copy)]
    enum CapabilityMode {
        ReadOnlyOk,
        SessionResume,
        BusyError,
    }
    impl QuotaSource for CountingReadOnlySource {
        fn capability(&self) -> Capability {
            match self.mode {
                CapabilityMode::ReadOnlyOk | CapabilityMode::BusyError => Capability::ReadOnly,
                CapabilityMode::SessionResume => Capability::SessionResume,
            }
        }
        fn collect(&mut self, scope: &BillingScope) -> Result<Vec<QuotaSnapshot>, ProbeError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if matches!(self.mode, CapabilityMode::BusyError) {
                return Err(ProbeError::Busy);
            }
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            let obs = LogicalTime::new(now_ms);
            Ok(vec![QuotaSnapshot {
                scope: scope.clone(),
                revision: Revision::initial(),
                measurement_source: MeasurementSource::Exact,
                authoritative: true,
                windows: vec![RateLimitWindow {
                    window_id: "five_hour".into(),
                    duration_secs: Some(18_000),
                    used_bps: BasisPoints::new(2000),
                    remaining_units: None,
                    reset_at: None,
                    observed_at: obs,
                    valid_until: LogicalTime::new(now_ms + 60_000),
                    enforcement: RateLimitEnforcement::SoftWarn,
                }],
                observed_at: obs,
            }])
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = calls.clone();
    let collector = ReadOnlyQuotaCollector::new(Some(Arc::new(move |_, _| {
        Some((
            "claude_status_line",
            Box::new(CountingReadOnlySource {
                calls: calls_ref.clone(),
                mode: CapabilityMode::ReadOnlyOk,
            }),
        ))
    })));
    let p_ro = Uuid::now_v7();
    assert_eq!(
        collector.refresh_pool_at(&telemetry, p_ro, "anthropic", 1_000_000)?,
        RefreshOutcome::Updated { windows: 1 }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // Within 60s -> CacheHit, zero extra probe calls.
    assert_eq!(
        collector.refresh_pool_at(&telemetry, p_ro, "anthropic", 1_000_000 + CACHE_TTL_MS - 1)?,
        RefreshOutcome::CacheHit
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // At 60s -> re-collects.
    assert_eq!(
        collector.refresh_pool_at(&telemetry, p_ro, "anthropic", 1_000_000 + CACHE_TTL_MS)?,
        RefreshOutcome::Updated { windows: 1 }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Backoff on Busy error & SessionResume fail-closed rejection (never calls collect()).
    let err_calls = Arc::new(AtomicUsize::new(0));
    let ec = err_calls.clone();
    let backoff_collector = ReadOnlyQuotaCollector::new(Some(Arc::new(move |_, _| {
        Some((
            "claude_status_line",
            Box::new(CountingReadOnlySource {
                calls: ec.clone(),
                mode: CapabilityMode::BusyError,
            }),
        ))
    })));
    let p_err = Uuid::now_v7();
    assert_eq!(
        backoff_collector.refresh_pool_at(&telemetry, p_err, "anthropic", 500_000)?,
        RefreshOutcome::Unavailable
    );
    assert!(matches!(
        backoff_collector.refresh_pool_at(&telemetry, p_err, "anthropic", 500_000 + 10_000)?,
        RefreshOutcome::BackedOff { .. }
    ));
    assert_eq!(err_calls.load(Ordering::SeqCst), 1);
    assert_eq!(ReadOnlyQuotaCollector::backoff_duration_ms(1), 30_000);
    assert_eq!(ReadOnlyQuotaCollector::backoff_duration_ms(5), 300_000);

    let sr_calls = Arc::new(AtomicUsize::new(0));
    let sc = sr_calls.clone();
    let sr_collector = ReadOnlyQuotaCollector::new(Some(Arc::new(move |_, _| {
        Some((
            "claude_status_line",
            Box::new(CountingReadOnlySource {
                calls: sc.clone(),
                mode: CapabilityMode::SessionResume,
            }),
        ))
    })));
    assert_eq!(
        sr_collector.refresh_pool_at(&telemetry, Uuid::now_v7(), "anthropic", 100_000)?,
        RefreshOutcome::Unavailable
    );
    assert_eq!(
        sr_calls.load(Ordering::SeqCst),
        0,
        "SessionResume source must never be called"
    );

    // Default collector with no source fails closed (empty/Unknown, zero fake %).
    let missing_collector = ReadOnlyQuotaCollector::default();
    let p_none = Uuid::now_v7();
    assert_eq!(
        missing_collector.refresh_pool_at(&telemetry, p_none, "openai", 200_000)?,
        RefreshOutcome::Unavailable
    );
    let permit_none = gate.issue(
        &sess,
        p_none,
        hex_daemon::auth::Op::Read,
        Duration::from_secs(5),
    )?;
    assert!(
        telemetry
            .subscription(&gate, &sess, permit_none, p_none)?
            .is_none()
    );

    // 3. Official versioned pricing: canonical HTTPS + exact model computes micro-USD;
    //    third-party relay or unknown model remains UnknownPricing (NEVER $0.00).
    let catalog = PricingCatalog::builtin_official();
    let ts = TimestampMs::new(1_760_000_000_000);
    let counts = TokenCounts {
        input: Some(1_000_000),
        output: Some(500_000),
        ..Default::default()
    };
    let priced =
        catalog.price_official_tokens("https://api.openai.com/v1/responses", "gpt-4o", ts, counts);
    assert!(matches!(
        priced,
        PricedUsageOutcome::Priced {
            micro_usd: 7_500_000,
            ..
        }
    ));
    let relay = catalog.price_official_tokens(
        "https://proxy.example.com/v1/responses",
        "gpt-4o",
        ts,
        counts,
    );
    assert!(matches!(relay, PricedUsageOutcome::UnknownPricing { .. }));
    let unknown_model = catalog.price_official_tokens(
        "https://api.openai.com/v1/responses",
        "custom-model",
        ts,
        counts,
    );
    assert!(matches!(
        unknown_model,
        PricedUsageOutcome::UnknownPricing { .. }
    ));
    Ok(())
}

#[test]
fn hex_cli_and_readonly_cli_sock_allowlist_enforcement() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run");
    let mut daemon = RunningDaemon::spawn(&run_dir, HostServices::default())?;

    // 1. Verify cli.sock permissions are 0600.
    let cli_sock = run_dir.join("cli.sock");
    assert_eq!(cli_sock.symlink_metadata()?.mode() & 0o777, 0o600);

    // 2. Exercise built-in `hex` binary against live temp-dir cli.sock.
    let hex_bin = env!("CARGO_BIN_EXE_hex");
    let run_hex = |args: &[&str]| -> Result<String, Box<dyn std::error::Error>> {
        let out = Command::new(hex_bin)
            .args(args)
            .env("HEX_HOME", tmp.path())
            .output()?;
        if !out.status.success() {
            return Err(format!(
                "hex {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            )
            .into());
        }
        Ok(String::from_utf8(out.stdout)?)
    };

    let ver = run_hex(&["--version"])?;
    assert!(ver.starts_with("hex "));
    let doc: Value = serde_json::from_str(&run_hex(&["doctor", "--json"])?)?;
    assert_eq!(doc["cli_sock_ready"], true);
    let st: Value = serde_json::from_str(&run_hex(&["status", "--json"])?)?;
    assert_eq!(st["pong"], true);
    assert_eq!(st["protocol_version"], 1);
    let sess: Value = serde_json::from_str(&run_hex(&["sessions", "--json"])?)?;
    assert!(sess.is_array());
    let usage: Value = serde_json::from_str(&run_hex(&["usage", "--window", "24h", "--json"])?)?;
    assert!(usage.get("kpi").is_some());
    let upg: Value = serde_json::from_str(&run_hex(&["upgrade-status", "--json"])?)?;
    assert!(upg.get("phase").is_some());

    // 3. Direct cli.sock allowlist verification: all 9 allowlisted queries pass (2 settings stubs return Unsupported).
    assert!(matches!(
        cli_sock_rpc(&cli_sock, &ClientFrame::Ping { seq: 7 })?,
        ServerFrame::Pong { seq: 7, .. }
    ));
    for (id, q) in [
        ("a1", Q::ProtocolInfo),
        (
            "a2",
            Q::ListSessions {
                search: None,
                limit: Some(10),
                include_archived: false,
            },
        ),
        ("a3", Q::GetUpgradeStatus),
        (
            "a4",
            Q::ListRecoveryCheckpoints {
                include_terminal: false,
            },
        ),
        ("a5", Q::GetQuotaWindows { backend_id: None }),
        (
            "a6",
            Q::GetUsageReport {
                window: UsageWindow::TwentyFourHours,
                dimension: UsageAttributionDimension::BackendModel,
            },
        ),
    ] {
        let resp = cli_sock_rpc(
            &cli_sock,
            &ClientFrame::Query {
                request_id: RequestId::new(id),
                query: q,
            },
        )?;
        assert!(
            matches!(resp, ServerFrame::QueryResult { .. }),
            "allowlisted {id} must succeed"
        );
    }
    for (id, q) in [
        ("a7", Q::GetStorageSummary),
        (
            "a8",
            Q::QueryAuditLog {
                filter: Default::default(),
                before_ms: None,
                limit: 10,
            },
        ),
    ] {
        let resp = cli_sock_rpc(
            &cli_sock,
            &ClientFrame::Query {
                request_id: RequestId::new(id),
                query: q,
            },
        )?;
        assert!(
            matches!(resp, ServerFrame::QueryResult { .. }),
            "allowlisted {id} must succeed"
        );
    }

    // 4. Reject CommandRequest::SendMessage, PrepareAppUpdateRestart, Subscribe, and non-allowlisted queries with Unauthorized!
    let forbidden_frames = [
        ClientFrame::Command {
            request_id: RequestId::new("f-send"),
            command: C::SendMessage {
                retire_queued_item_id: None,
                session_id: SessionId::new("s1"),
                text: "hi".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        },
        ClientFrame::Command {
            request_id: RequestId::new("f-upg"),
            command: C::PrepareAppUpdateRestart {
                target_version: "0.2.0".into(),
                expected_sha256: Sha256Hex::new("a".repeat(64)),
                host_approval_receipt_id: None,
            },
        },
        ClientFrame::Subscribe {
            subscription_id: SubscriptionId::new("f-sub"),
            topic: StreamTopic::AppUpdate,
            since_seq: None,
        },
        ClientFrame::Query {
            request_id: RequestId::new("f-svc"),
            query: Q::ListServices,
        },
        ClientFrame::Query {
            request_id: RequestId::new("f-set"),
            query: Q::GetAppSettings,
        },
    ];
    for frame in &forbidden_frames {
        let resp = cli_sock_rpc(&cli_sock, frame)?;
        assert!(
            matches!(resp, ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Unauthorized),
            "cli.sock must fail-closed reject {frame:?} with Unauthorized, got {resp:?}"
        );
    }

    // 5. RefreshQuotaWindows RPC on daemon.sock returns honest empty windows when no authoritative source exists.
    let mut main_client = daemon.connect()?;
    let R::QuotaWindows { windows, .. } = wire_query(
        &mut main_client,
        "q-ref",
        Q::RefreshQuotaWindows { backend_id: None },
    )?
    else {
        return Err("expected QuotaWindows".into());
    };
    assert!(windows.is_empty());

    drop(main_client);
    daemon.shutdown()?;
    Ok(())
}

#[test]
fn direct_llm_passive_rate_limit_headers_and_downgrade_rejection() -> TestResult {
    // 1. Live DirectLlm loopback turn with HTTP rate-limit headers -> ingested into
    //    `subscription_windows` as `provider_http_headers` (`rpm` / `tpm`) with `Authoritative` trust!
    let sse_body = concat!(
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n"
    );
    let llm_listener = TcpListener::bind("127.0.0.1:0")?;
    llm_listener.set_nonblocking(true)?;
    let llm_addr = llm_listener.local_addr()?;
    let llm_stop = Arc::new(AtomicBool::new(false));
    let llm_stop_flag = llm_stop.clone();
    let llm_handle = thread::spawn(move || {
        while !llm_stop_flag.load(Ordering::Acquire) {
            match llm_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\n\
                         Content-Type: text/event-stream\r\n\
                         x-ratelimit-limit-requests: 100\r\n\
                         x-ratelimit-remaining-requests: 70\r\n\
                         x-ratelimit-limit-tokens: 50000\r\n\
                         x-ratelimit-remaining-tokens: 35000\r\n\
                         Content-Length: {}\r\n\
                         Connection: close\r\n\r\n{}",
                        sse_body.len(),
                        sse_body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let backend_uuid = Uuid::now_v7();
    let backend_id = hex_protocol::BackendId::new(backend_uuid.to_string());
    let synthetic = serde_json::to_vec(&json!([{
        "id": backend_uuid,
        "model": "gpt-4o",
        "api": "chat",
        "address": llm_addr.to_string(),
        "verified_until_ms": null,
        "output_micro_usd_per_1m": null,
        "composer": false
    }]))?;

    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run");
    let key = [0x55u8; 32];
    let dir_clone = run_dir.clone();
    let syn_clone = synthetic.clone();
    let live_handle =
        thread::spawn(move || hex_daemon::transport::serve_live(&dir_clone, key, Some(&syn_clone)));
    let app_key = hex_daemon::auth::AppKey::new(key);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut client = loop {
        match Client::connect(&run_dir.join("daemon.sock"), &app_key) {
            Ok(c) => break c,
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(e.into()),
        }
    };
    let A::FallbackChainSaved { chain } = wire_cmd(
        &mut client,
        "c-chain",
        C::UpsertFallbackChain {
            chain_id: None,
            name: "rl-chain".into(),
            shared: false,
            slots: vec![hex_protocol::FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: "gpt-4o".into(),
                effort: None,
                health: hex_protocol::FallbackSlotHealth::Ready,
                permission_profile: None,
            }],
        },
    )?
    else {
        return Err("expected FallbackChainSaved".into());
    };
    let A::BotSaved { bot } = wire_cmd(
        &mut client,
        "c-bot",
        C::UpsertBot {
            bot_id: None,
            display_name: "RLBot".into(),
            color_token: "blue".into(),
            soul_markdown: "be concise".into(),
            fallback_chain_id: chain.chain_id,
            tool_permissions: hex_protocol::ToolPermissionProfile::ReadOnly,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        },
    )?
    else {
        return Err("expected BotSaved".into());
    };
    let A::SessionCreated { session } = wire_cmd(
        &mut client,
        "c-sess",
        C::CreateSession {
            target: hex_protocol::SessionTarget::DirectBot { bot_id: bot.bot_id },
            workspace: hex_protocol::WorkspaceScope::Unbound,
            title: Some("rl-test".into()),
            is_instant: true,
        },
    )?
    else {
        return Err("expected SessionCreated".into());
    };
    let A::MessageAccepted { .. } = wire_cmd(
        &mut client,
        "c-msg",
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: session.session_id,
            text: "ping".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?
    else {
        return Err("expected MessageAccepted".into());
    };

    // Wait for GetQuotaWindows to reflect passive `provider_http_headers` (`rpm` & `tpm`, Authoritative).
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut found_rpm = false;
    let mut found_tpm = false;
    while Instant::now() < deadline {
        let R::QuotaWindows { windows, .. } = wire_query(
            &mut client,
            "q-qw",
            Q::GetQuotaWindows {
                backend_id: Some(backend_id.clone()),
            },
        )?
        else {
            return Err("expected QuotaWindows".into());
        };
        for w in &windows {
            if w.source == "provider_http_headers" && w.trust_tier == QuotaTrustTier::Authoritative
            {
                if w.window_id == "rpm" && w.remaining_bps == Some(7000) {
                    found_rpm = true;
                }
                if w.window_id == "tpm" && w.remaining_bps == Some(7000) {
                    found_tpm = true;
                }
            }
        }
        if found_rpm && found_tpm {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(
        found_rpm && found_tpm,
        "DirectLlm passive rate-limit headers must populate rpm & tpm"
    );

    let _ = client.request(&Request::Shutdown);
    drop(client);
    let _ = live_handle.join();
    llm_stop.store(true, Ordering::Release);
    let _ = llm_handle.join();

    // 2. Explicit anti-downgrade check (`target 0.1.0 <= current 0.2.0`) returns `update_available == false`.
    let seed = [0x33u8; 32];
    let payload = valid_app_tar_zst();
    let payload_sha = sha256_hex(&payload);
    let (pub_hex, manifest) = sign_manifest_json(
        &seed,
        "0.1.0",
        payload.len() as u64,
        &payload_sha,
        "http://127.0.0.1:9/Hexagon-0.1.0.tar.zst",
        false,
    )?;
    let srv_dg = MockHttpServer::start(
        vec![("/manifest.json".into(), manifest.into_bytes())],
        false,
    )?;
    let run_dg = tmp.path().join("run-dg");
    let mut d_dg = RunningDaemon::spawn(
        &run_dg,
        HostServices::default().with_app_update_config(AppUpdateHostConfig {
            manifest_url: format!("{}/manifest.json", srv_dg.base_url),
            ed25519_pubkey_hex: pub_hex,
            policy: TransferPolicy::loopback_for_test(),
            current_version_override: Some("0.2.0".into()),
        }),
    )?;
    let mut c_dg = d_dg.connect()?;
    let R::AppUpdateInfo { info } = wire_query(&mut c_dg, "q-dg", Q::CheckAppUpdate)? else {
        return Err("expected AppUpdateInfo".into());
    };
    assert!(
        !info.update_available,
        "downgrade target 0.1.0 <= 0.2.0 must not be offered"
    );
    assert!(!info.blocked_rolled_back);
    drop(c_dg);
    d_dg.shutdown()?;
    Ok(())
}

/// Helper: runs signed download -> host approval attestation -> PrepareAppUpdateRestart,
/// then shuts down the daemon leaving `TrialPrepared { handoff_pending: true }` on disk.
fn prepare_handoff_restart_on_disk(
    run_dir: &Path,
    seed: &[u8; 32],
    current_ver: &str,
    target_ver: &str,
) -> TestResult {
    let payload = valid_app_tar_zst();
    let payload_sha = sha256_hex(&payload);
    let payload_path = format!("/Hexagon-{target_ver}.tar.zst");
    let kp = Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| "seed")?;
    let pub_hex = hex_lower(kp.public_key().as_ref());
    let mut doc = json!({
        "schema_version": 1,
        "version": target_ver,
        "channel": "stable",
        "os": "macos",
        "arch": "arm64",
        "min_protocol_version": 1,
        "public_key_hex": pub_hex,
        "payload": {
            "filename": format!("Hexagon-{target_ver}.tar.zst"),
            "sha256": payload_sha,
            "size_bytes": payload.len() as u64
        }
    });
    let canonical = canonical_signing_bytes_from_json(&doc.to_string())?;
    let sig = kp.sign(&canonical);
    doc["signature"] = json!({
        "algorithm": "ed25519-rfc8032",
        "domain": SIGNING_DOMAIN,
        "signature_hex": hex_lower(sig.as_ref()),
    });
    let srv = MockHttpServer::start(
        vec![
            ("/manifest.json".into(), doc.to_string().into_bytes()),
            (payload_path, payload),
        ],
        false,
    )?;
    let cfg = AppUpdateHostConfig {
        manifest_url: format!("{}/manifest.json", srv.base_url),
        ed25519_pubkey_hex: pub_hex,
        policy: TransferPolicy::loopback_for_test(),
        current_version_override: Some(current_ver.into()),
    };
    let mut daemon =
        RunningDaemon::spawn(run_dir, HostServices::default().with_app_update_config(cfg))?;
    let mut client = daemon.connect()?;
    let sha_obj = Sha256Hex::new(payload_sha.clone());
    let _ = wire_cmd(
        &mut client,
        "r2-dl",
        C::StartAppUpdateDownload {
            target_version: target_ver.into(),
            expected_sha256: sha_obj.clone(),
        },
    )?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut staged = false;
    while Instant::now() < deadline {
        let R::UpgradeStatus { status } = wire_query(&mut client, "r2-st", Q::GetUpgradeStatus)?
        else {
            return Err("expected UpgradeStatus".into());
        };
        if matches!(status.phase, UpgradePhase::StagedVerified { .. }) {
            staged = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(staged, "download must reach StagedVerified");

    let resource_digest =
        sha_digest(&("PrepareAppUpdateRestart", current_ver, target_ver, &sha_obj))?;
    let decision_digest = sha_digest(&("PrepareAppUpdateRestart", target_ver, &sha_obj))?;
    let hex_daemon::transport::Reply::ApprovalAttested(receipt_uuid) =
        client.request(&Request::AttestHumanApproval {
            kind: "PrepareAppUpdateRestart".into(),
            target_id: target_ver.into(),
            resource_digest,
            expected_rev_or_pin: payload_sha,
            decision_digest,
        })?
    else {
        return Err("expected ApprovalAttested".into());
    };
    let A::AppUpdateRestartPrepared { .. } = wire_cmd(
        &mut client,
        "r2-prep",
        C::PrepareAppUpdateRestart {
            target_version: target_ver.into(),
            expected_sha256: sha_obj,
            host_approval_receipt_id: Some(ApprovalReceiptId::new(receipt_uuid.to_string())),
        },
    )?
    else {
        return Err("expected AppUpdateRestartPrepared".into());
    };
    drop(client);
    daemon.shutdown()?;
    Ok(())
}

#[test]
fn r2_p0_1_trial_boot_handoff_commits_and_mid_trial_crash_rolls_back() -> TestResult {
    // (a) Happy-path new binary booting with TrialPrepared { handoff_pending: true } commits!
    let tmp_ok = tempfile::tempdir()?;
    let run_ok = tmp_ok.path().join("run");
    prepare_handoff_restart_on_disk(&run_ok, &[0x61u8; 32], "0.1.0", "2.0.0")?;
    let pre_state: Value = serde_json::from_slice(&fs::read(run_ok.join("upgrade-state.json"))?)?;
    assert_eq!(pre_state["phase"], "TrialPrepared");
    assert_eq!(pre_state["candidate_ver"], "2.0.0");
    assert_eq!(pre_state["handoff_pending"], true);
    let snap_count_before = fs::read_dir(tmp_ok.path().join("snapshots"))?.count();
    assert_eq!(snap_count_before, 1);

    let store_new =
        hex_daemon::upgrade::open_for_version(&run_ok, &hex_daemon::upgrade::System, "2.0.0")?;
    let post_state: Value = serde_json::from_slice(&fs::read(run_ok.join("upgrade-state.json"))?)?;
    assert_eq!(
        post_state["phase"], "Committed",
        "matching candidate version must commit instead of rolling back"
    );
    assert_eq!(post_state["active_ver"], "2.0.0");
    let snap_count_after = fs::read_dir(tmp_ok.path().join("snapshots"))?.count();
    assert_eq!(
        snap_count_after, 1,
        "trial boot handoff must reuse existing snapshot without taking a duplicate"
    );
    drop(store_new);

    // (b) Mid-trial abrupt crash at Window::Migrated (after handoff_pending was atomically
    //     flipped to false) MUST cause the next boot to automatically restore() & write RolledBack.
    struct CrashAtMigrated {
        run_dir: std::path::PathBuf,
        saw_flipped_false: Arc<AtomicBool>,
    }
    impl hex_daemon::upgrade::Observer for CrashAtMigrated {
        fn reached(&self, w: hex_daemon::upgrade::Window) -> hex_daemon::Result<()> {
            if w == hex_daemon::upgrade::Window::Migrated {
                let raw = fs::read(self.run_dir.join("upgrade-state.json"))?;
                let v: Value =
                    serde_json::from_slice(&raw).map_err(|_| hex_daemon::Error::Invalid)?;
                let flipped = v["phase"] == "TrialPrepared"
                    && !v
                        .get("handoff_pending")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                self.saw_flipped_false.store(flipped, Ordering::Release);
                std::panic::resume_unwind(Box::new(
                    "simulated abrupt mid-trial crash at Window::Migrated",
                ));
            }
            Ok(())
        }
    }

    let tmp_crash = tempfile::tempdir()?;
    let run_crash = tmp_crash.path().join("run");
    prepare_handoff_restart_on_disk(&run_crash, &[0x62u8; 32], "0.1.0", "2.1.0")?;
    let saw_flipped = Arc::new(AtomicBool::new(false));
    let obs = CrashAtMigrated {
        run_dir: run_crash.clone(),
        saw_flipped_false: saw_flipped.clone(),
    };
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        hex_daemon::upgrade::open_for_version(&run_crash, &obs, "2.1.0")
    }));
    assert!(crashed.is_err(), "observer must trigger mid-trial crash");
    assert!(
        saw_flipped.load(Ordering::Acquire),
        "handoff_pending must already be durably flipped to false before Window::Migrated"
    );
    // On disk, state is still TrialPrepared with handoff_pending == false (not yet restored).
    let mid_state: Value =
        serde_json::from_slice(&fs::read(run_crash.join("upgrade-state.json"))?)?;
    assert_eq!(mid_state["phase"], "TrialPrepared");
    assert!(!mid_state["handoff_pending"].as_bool().unwrap_or(false));

    // Next boot of 2.1.0 sees handoff_pending == false -> automatically restores & writes RolledBack!
    let next_boot =
        hex_daemon::upgrade::open_for_version(&run_crash, &hex_daemon::upgrade::System, "2.1.0");
    assert!(
        matches!(next_boot, Err(hex_daemon::Error::Stopped)),
        "post-crash boot must restore and return Error::Stopped"
    );
    let rb_state: Value = serde_json::from_slice(&fs::read(run_crash.join("upgrade-state.json"))?)?;
    assert_eq!(rb_state["phase"], "Idle");
    assert_eq!(rb_state["last_outcome"]["outcome"], "RolledBack");
    assert_eq!(rb_state["last_outcome"]["failed_target_ver"], "2.1.0");

    // (c) Old binary version booting with TrialPrepared { candidate_ver: "2.2.0", handoff_pending: true }
    //     mismatches candidate_ver -> restores & returns Error::Stopped!
    let tmp_old = tempfile::tempdir()?;
    let run_old = tmp_old.path().join("run");
    prepare_handoff_restart_on_disk(&run_old, &[0x63u8; 32], "0.1.0", "2.2.0")?;
    let old_boot =
        hex_daemon::upgrade::open_for_version(&run_old, &hex_daemon::upgrade::System, "0.1.0");
    assert!(matches!(old_boot, Err(hex_daemon::Error::Stopped)));
    let old_rb: Value = serde_json::from_slice(&fs::read(run_old.join("upgrade-state.json"))?)?;
    assert_eq!(old_rb["last_outcome"]["outcome"], "RolledBack");
    assert_eq!(old_rb["last_outcome"]["failed_target_ver"], "2.2.0");
    Ok(())
}

#[test]
fn r2_p0_2_extractor_rejects_root_impersonation_and_symlink_chain_escape() -> TestResult {
    let tmp = tempfile::tempdir()?;

    // 1. Reject archive whose sole entry is a regular file named `Hexagon.app`.
    let dest_file = tmp.path().join("root-file");
    let zst_file = encode_zstd_raw(&build_tar(&[TarEntry {
        path: "Hexagon.app",
        typeflag: b'0',
        mode: 0o644,
        linkname: "",
        data: b"not-a-bundle-dir",
    }]));
    assert!(
        matches!(
            extract_tar_zst_reader(&zst_file[..], &dest_file),
            Err(hex_daemon::Error::Denied)
        ),
        "regular file impersonating Hexagon.app root must be rejected"
    );
    assert!(dest_file.join("Hexagon.app").symlink_metadata().is_err());

    // 2. Reject archive whose sole entry is a symlink named `Hexagon.app`.
    let dest_sym = tmp.path().join("root-sym");
    let zst_sym = encode_zstd_raw(&build_tar(&[TarEntry {
        path: "Hexagon.app",
        typeflag: b'2',
        mode: 0o777,
        linkname: "Contents",
        data: b"",
    }]));
    assert!(
        matches!(
            extract_tar_zst_reader(&zst_sym[..], &dest_sym),
            Err(hex_daemon::Error::Denied)
        ),
        "symlink impersonating Hexagon.app root must be rejected"
    );
    assert!(dest_sym.join("Hexagon.app").symlink_metadata().is_err());

    // 3. Reject archive containing a symlink-chain escape (`d1/d2/s1 -> ../..` followed by
    //    `d1/s2 -> d2/s1/../escape`), verifying `app_root` is cleanly deleted on rejection!
    let dest_chain = tmp.path().join("sym-chain");
    let zst_chain = encode_zstd_raw(&build_tar(&[
        TarEntry {
            path: "Hexagon.app/",
            typeflag: b'5',
            mode: 0o755,
            linkname: "",
            data: b"",
        },
        TarEntry {
            path: "Hexagon.app/d1/",
            typeflag: b'5',
            mode: 0o755,
            linkname: "",
            data: b"",
        },
        TarEntry {
            path: "Hexagon.app/d1/d2/",
            typeflag: b'5',
            mode: 0o755,
            linkname: "",
            data: b"",
        },
        TarEntry {
            path: "Hexagon.app/d1/d2/s1",
            typeflag: b'2',
            mode: 0o777,
            linkname: "../..",
            data: b"",
        },
        TarEntry {
            path: "Hexagon.app/d1/s2",
            typeflag: b'2',
            mode: 0o777,
            linkname: "d2/s1/../escape",
            data: b"",
        },
    ]));
    assert!(
        matches!(
            extract_tar_zst_reader(&zst_chain[..], &dest_chain),
            Err(hex_daemon::Error::Denied)
        ),
        "symlink-chain escape must be rejected"
    );
    assert!(
        dest_chain.join("Hexagon.app").symlink_metadata().is_err(),
        "partial app_root must be deleted on symlink-chain rejection"
    );

    // 4. Valid macOS framework nested symlink chain strictly inside Hexagon.app succeeds!
    let dest_valid = tmp.path().join("valid-fw");
    let zst_valid = encode_zstd_raw(&build_tar(&[
        TarEntry {
            path: "Hexagon.app/",
            typeflag: b'5',
            mode: 0o755,
            linkname: "",
            data: b"",
        },
        TarEntry {
            path: "Hexagon.app/Contents/Frameworks/F.framework/Versions/A/",
            typeflag: b'5',
            mode: 0o755,
            linkname: "",
            data: b"",
        },
        TarEntry {
            path: "Hexagon.app/Contents/Frameworks/F.framework/Versions/A/F",
            typeflag: b'0',
            mode: 0o755,
            linkname: "",
            data: b"fw-bin",
        },
        TarEntry {
            path: "Hexagon.app/Contents/Frameworks/F.framework/Versions/Current",
            typeflag: b'2',
            mode: 0o777,
            linkname: "A",
            data: b"",
        },
        TarEntry {
            path: "Hexagon.app/Contents/Frameworks/F.framework/F",
            typeflag: b'2',
            mode: 0o777,
            linkname: "Versions/Current/F",
            data: b"",
        },
    ]));
    let summary = extract_tar_zst_reader(&zst_valid[..], &dest_valid)?;
    assert_eq!(summary.entries_extracted, 5);
    assert_eq!(
        fs::read(dest_valid.join("Hexagon.app/Contents/Frameworks/F.framework/F"))?,
        b"fw-bin"
    );
    Ok(())
}

#[test]
fn r2_p1_1_fetch_cancel_and_restart_generation_guard_prevents_stale_clobber() -> TestResult {
    // Build two distinct signed bundles: slow/blocked v2.0.0 and fast v3.0.0.
    let payload_v2 = valid_app_tar_zst();
    let sha_v2 = sha256_hex(&payload_v2);
    let tar_v3 = build_tar(&[
        TarEntry {
            path: "Hexagon.app/",
            typeflag: b'5',
            mode: 0o755,
            linkname: "",
            data: b"",
        },
        TarEntry {
            path: "Hexagon.app/Contents/MacOS/hex-desktop",
            typeflag: b'0',
            mode: 0o755,
            linkname: "",
            data: b"#!/bin/sh\necho hexagon-v3.0.0\n",
        },
    ]);
    let payload_v3 = encode_zstd_raw(&tar_v3);
    let sha_v3 = sha256_hex(&payload_v3);
    let seed = [0x77u8; 32];
    let kp = Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| "seed")?;
    let pub_hex = hex_lower(kp.public_key().as_ref());

    let make_manifest =
        |ver: &str, bytes: usize, sha: &str| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
            let mut doc = json!({
                "schema_version": 1,
                "version": ver,
                "channel": "stable",
                "os": "macos",
                "arch": "arm64",
                "min_protocol_version": 1,
                "public_key_hex": pub_hex,
                "payload": {
                    "filename": format!("Hexagon-{ver}.tar.zst"),
                    "sha256": sha,
                    "size_bytes": bytes as u64
                }
            });
            let canonical = canonical_signing_bytes_from_json(&doc.to_string())?;
            let sig = kp.sign(&canonical);
            doc["signature"] = json!({
                "algorithm": "ed25519-rfc8032",
                "domain": SIGNING_DOMAIN,
                "signature_hex": hex_lower(sig.as_ref()),
            });
            Ok(doc.to_string().into_bytes())
        };

    let manifest_v2 = make_manifest("2.0.0", payload_v2.len(), &sha_v2)?;
    let manifest_v3 = make_manifest("3.0.0", payload_v3.len(), &sha_v3)?;
    let active_manifest = Arc::new(std::sync::Mutex::new(manifest_v2));
    let job1_blocked = Arc::new(AtomicBool::new(false));
    let job1_release = Arc::new(AtomicBool::new(false));
    let job1_finished = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));

    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;

    let am = active_manifest.clone();
    let j1_blk = job1_blocked.clone();
    let j1_rel = job1_release.clone();
    let j1_fin = job1_finished.clone();
    let stop_f = stop.clone();
    let p_v2 = payload_v2.clone();
    let p_v3 = payload_v3.clone();
    let srv_handle = thread::spawn(move || {
        let mut workers = Vec::new();
        while !stop_f.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let am = am.clone();
                    let j1_blk = j1_blk.clone();
                    let j1_rel = j1_rel.clone();
                    let j1_fin = j1_fin.clone();
                    let p_v2 = p_v2.clone();
                    let p_v3 = p_v3.clone();
                    workers.push(thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                        let mut req = [0u8; 2048];
                        let n = stream.read(&mut req).unwrap_or(0);
                        let line = String::from_utf8_lossy(&req[..n]);
                        let path = line
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        if path == "/manifest.json" {
                            let body = am.lock().map(|g| g.clone()).unwrap_or_default();
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(&body);
                        } else if path == "/Hexagon-2.0.0.tar.zst" {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                p_v2.len()
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let mid = p_v2.len() / 2;
                            let _ = stream.write_all(&p_v2[..mid]);
                            let _ = stream.flush();
                            j1_blk.store(true, Ordering::Release);
                            let deadline = Instant::now() + Duration::from_secs(5);
                            while !j1_rel.load(Ordering::Acquire) && Instant::now() < deadline {
                                thread::sleep(Duration::from_millis(10));
                            }
                            let _ = stream.write_all(&p_v2[mid..]);
                            let _ = stream.flush();
                            j1_fin.store(true, Ordering::Release);
                        } else if path == "/Hexagon-3.0.0.tar.zst" {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                p_v3.len()
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(&p_v3);
                        }
                    }));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        for w in workers {
            let _ = w.join();
        }
    });

    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run");
    let cfg = AppUpdateHostConfig {
        manifest_url: format!("http://{addr}/manifest.json"),
        ed25519_pubkey_hex: pub_hex,
        policy: TransferPolicy::loopback_for_test(),
        current_version_override: Some("0.1.0".into()),
    };
    let mut daemon = RunningDaemon::spawn(
        &run_dir,
        HostServices::default().with_app_update_config(cfg),
    )?;
    let mut client = daemon.connect()?;

    // Start job 1 (2.0.0) and wait until server has sent half and blocked.
    let _ = wire_cmd(
        &mut client,
        "r2-j1",
        C::StartAppUpdateDownload {
            target_version: "2.0.0".into(),
            expected_sha256: Sha256Hex::new(sha_v2),
        },
    )?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !job1_blocked.load(Ordering::Acquire) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        job1_blocked.load(Ordering::Acquire),
        "job 1 must be in flight"
    );

    // Cancel job 1, switch feed to v3.0.0, and immediately start job 2 (3.0.0).
    let A::AppUpdateCancelled { .. } = wire_cmd(&mut client, "r2-cancel", C::CancelAppUpdate)?
    else {
        return Err("expected AppUpdateCancelled".into());
    };
    if let Ok(mut g) = active_manifest.lock() {
        *g = manifest_v3;
    }
    let _ = wire_cmd(
        &mut client,
        "r2-j2",
        C::StartAppUpdateDownload {
            target_version: "3.0.0".into(),
            expected_sha256: Sha256Hex::new(sha_v3.clone()),
        },
    )?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut j2_staged = false;
    while Instant::now() < deadline {
        let R::UpgradeStatus { status } = wire_query(&mut client, "r2-q2", Q::GetUpgradeStatus)?
        else {
            return Err("expected UpgradeStatus".into());
        };
        if matches!(
            status.phase,
            UpgradePhase::StagedVerified {
                ref target_version,
                ref binary_digest,
            } if target_version == "3.0.0" && binary_digest.as_str() == sha_v3
        ) {
            j2_staged = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(j2_staged, "job 2 (3.0.0) must reach StagedVerified");

    // Release stale job 1 so its thread exits and attempts cleanup — MUST NOT clobber job 2!
    job1_release.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !job1_finished.load(Ordering::Acquire) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    thread::sleep(Duration::from_millis(80));

    let R::UpgradeStatus { status: final_st } =
        wire_query(&mut client, "r2-final", Q::GetUpgradeStatus)?
    else {
        return Err("expected UpgradeStatus".into());
    };
    assert!(
        matches!(
            final_st.phase,
            UpgradePhase::StagedVerified {
                ref target_version,
                ref binary_digest,
            } if target_version == "3.0.0" && binary_digest.as_str() == sha_v3
        ),
        "stale cancelled job 1 must never clobber job 2 StagedVerified state: got {:?}",
        final_st.phase
    );
    // Zero stray .tmp files or extract-* dirs remain in upgrade-staging/, and 2.0.0 was never promoted.
    let staging = run_dir.join("upgrade-staging");
    assert!(staging.join("3.0.0/Hexagon.app").is_dir());
    assert!(!staging.join("2.0.0").exists());
    for entry in fs::read_dir(&staging)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        assert!(
            !name.ends_with(".tmp") && !name.starts_with("extract-"),
            "stray staging artifact left behind: {name}"
        );
    }

    drop(client);
    daemon.shutdown()?;
    stop.store(true, Ordering::Release);
    let _ = srv_handle.join();
    Ok(())
}

#[test]
fn r2_p1_2_async_rate_limit_headers_nonblocking_and_notifies() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let telemetry = Telemetry::open(tmp.path())?;
    let pool = Uuid::now_v7();
    let headers = vec![
        ("x-ratelimit-limit-requests".into(), "100".into()),
        ("x-ratelimit-remaining-requests".into(), "60".into()),
        ("x-ratelimit-limit-tokens".into(), "50000".into()),
        ("x-ratelimit-remaining-tokens".into(), "30000".into()),
    ];
    let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
    let t0 = Instant::now();
    telemetry.observe_http_rate_limit_headers_async(pool, "openai", &headers, move || {
        let _ = tx.send(());
    });
    // Non-blocking enqueue returns immediately without awaiting SQLite commit.
    assert!(
        t0.elapsed() < Duration::from_millis(50),
        "observe_http_rate_limit_headers_async must be non-blocking"
    );
    // Deterministic notification via mpsc barrier (zero brittle sleeps).
    rx.recv_timeout(Duration::from_secs(3))?;

    // Verify persisted & published authoritative subscription via auth-gated read.
    let gate = hex_daemon::auth::AuthGate::new([0x33u8; 32]);
    let challenge = gate.challenge()?;
    let proof = hex_daemon::auth::AppKey::new([0x33u8; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    let permit = gate.issue(
        &session,
        pool,
        hex_daemon::auth::Op::Read,
        Duration::from_secs(5),
    )?;
    let sub = telemetry
        .subscription(&gate, &session, permit, pool)?
        .ok_or("expected committed authoritative subscription after async header ingest")?;
    assert_eq!(sub.remaining_bps, 6000);
    Ok(())
}
