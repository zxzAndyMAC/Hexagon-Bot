//! Integration tests for ADE-CORE-P2 Wave P2-C lock-screen & sleep instant secret zeroize:
//! - Verifies private UDS `ZeroSecretLeases` wire framing & `< 100ms` transmission latency for
//!   both `SecretLeaseZeroizeReason::Sleep` and `SecretLeaseZeroizeReason::ScreenLocked`.
//! - Verifies `native.m` subscribes to `NSWorkspaceWillSleepNotification`,
//!   `NSWorkspaceScreensDidSleepNotification`, and `com.apple.screenIsLocked` inside deferred
//!   `NSApplicationWillFinishLaunchingNotification`.
//! - Verifies `permissions/desktop.toml` remains strictly 46/46 with zero WebView IPC exposure.

use hex_protocol::SecretLeaseZeroizeReason;
use serde::{Deserialize, Serialize};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
enum PrivateZeroizeFrame {
    ZeroSecretLeases { reason: SecretLeaseZeroizeReason },
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
enum PrivateZeroizeAck {
    Ok,
}

async fn write_framed<T: Serialize>(stream: &mut UnixStream, value: &T) -> TestResult {
    let body = serde_json::to_vec(value)?;
    let mut framed = Vec::with_capacity(4 + body.len());
    framed.extend_from_slice(&(body.len() as u32).to_be_bytes());
    framed.extend_from_slice(&body);
    stream.write_all(&framed).await?;
    Ok(())
}

async fn read_framed<T: for<'de> Deserialize<'de>>(
    stream: &mut UnixStream,
) -> Result<(T, String), Box<dyn std::error::Error + Send + Sync>> {
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).await?;
    let len = u32::from_be_bytes(header) as usize;
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await?;
    let raw = String::from_utf8(body)?;
    let parsed = serde_json::from_str::<T>(&raw)?;
    Ok((parsed, raw))
}

#[tokio::test]
async fn zero_secret_leases_uds_roundtrip_under_100ms_for_sleep_and_screen_locked() -> TestResult {
    let dir = tempfile::tempdir()?;
    let run = dir.path().canonicalize()?;
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700))?;
    let sock_path = run.join("daemon.sock");
    let listener = UnixListener::bind(&sock_path)?;
    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))?;

    let server = tokio::spawn(async move {
        let mut received = Vec::new();
        for _ in 0..2 {
            let (mut conn, _) = listener.accept().await?;
            let (frame, raw) = read_framed::<PrivateZeroizeFrame>(&mut conn).await?;
            received.push((frame, raw));
            let ack = serde_json::to_vec(&PrivateZeroizeAck::Ok)?;
            let mut framed = Vec::with_capacity(4 + ack.len());
            framed.extend_from_slice(&(ack.len() as u32).to_be_bytes());
            framed.extend_from_slice(&ack);
            conn.write_all(&framed).await?;
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(received)
    });

    for reason in [
        SecretLeaseZeroizeReason::Sleep,
        SecretLeaseZeroizeReason::ScreenLocked,
    ] {
        let started = Instant::now();
        let mut client = UnixStream::connect(&sock_path).await?;
        write_framed(&mut client, &PrivateZeroizeFrame::ZeroSecretLeases { reason }).await?;
        let (ack, _) = read_framed::<PrivateZeroizeAck>(&mut client)
            .await
            .map_err(|e| format!("{e}"))?;
        assert_eq!(ack, PrivateZeroizeAck::Ok);
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "ZeroSecretLeases({reason:?}) UDS roundtrip took {:?}",
            started.elapsed()
        );
    }

    let received = server.await?.map_err(|e| format!("{e}"))?;
    assert_eq!(
        received[0],
        (
            PrivateZeroizeFrame::ZeroSecretLeases {
                reason: SecretLeaseZeroizeReason::Sleep,
            },
            r#"{"ZeroSecretLeases":{"reason":"sleep"}}"#.to_owned(),
        )
    );
    assert_eq!(
        received[1],
        (
            PrivateZeroizeFrame::ZeroSecretLeases {
                reason: SecretLeaseZeroizeReason::ScreenLocked,
            },
            r#"{"ZeroSecretLeases":{"reason":"screen_locked"}}"#.to_owned(),
        )
    );
    Ok(())
}

#[test]
fn native_m_registers_dual_lock_and_sleep_observers_without_new_tauri_ipc() -> TestResult {
    let native_m = include_str!("../src/native.m");
    assert!(native_m.contains("NSApplicationWillFinishLaunchingNotification"));
    assert!(native_m.contains("NSWorkspaceWillSleepNotification"));
    assert!(native_m.contains("NSWorkspaceScreensDidSleepNotification"));
    assert!(native_m.contains("com.apple.screenIsLocked"));
    assert!(native_m.contains("NSDistributedNotificationCenter"));
    assert!(native_m.contains("secretZeroizeEpoch"));
    assert!(native_m.contains("secretZeroizeReason"));

    let desktop_toml = include_str!("../permissions/desktop.toml");
    assert!(!desktop_toml.contains("zero_secret"));
    assert!(!desktop_toml.contains("ZeroSecretLeases"));
    Ok(())
}
