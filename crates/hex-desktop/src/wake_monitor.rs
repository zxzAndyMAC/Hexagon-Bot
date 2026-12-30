//! macOS sleep/wake observer and 150ms wake-racing reconnect coordinator (P1-6A).
//!
//! Bridges `NSWorkspaceWillSleepNotification` / `NSWorkspaceDidWakeNotification` (observed
//! in `native.m` with atomic `wake_epoch`) to:
//! 1. `Host::reconnect_loop` (`Arc<tokio::sync::Notify>`) so backoff sleep wakes immediately
//!    and enters a `150ms` concurrent probe-vs-redial race window.
//! 2. Trusted main WebView event `hex://system-wake` carrying `{ wake_epoch }`.

use hex_protocol::{ErrorCode, ProtocolError, SecretLeaseZeroizeReason};
use std::future::Future;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tokio::sync::Notify;

/// Tauri event emitted to the trusted main window whenever macOS wakes from sleep.
pub use crate::events::SYSTEM_WAKE as SYSTEM_WAKE_EVENT;

/// Concurrent probe-old vs dial-fresh race window after system wake (`150ms`).
pub const WAKE_RACE_WINDOW: Duration = Duration::from_millis(150);

/// Polling cadence for syncing atomic `HexagonNative.wakeEpoch` into the Tokio runtime.
pub(crate) const NATIVE_POLL_INTERVAL: Duration = Duration::from_millis(500);
const ZEROIZE_INTERVAL: Duration = Duration::from_millis(25);

const REASON_NONE: u8 = 0;
const REASON_SLEEP: u8 = 1;
const REASON_SCREEN_LOCKED: u8 = 2;

const fn encode_zeroize_reason(reason: SecretLeaseZeroizeReason) -> u8 {
    match reason {
        SecretLeaseZeroizeReason::Sleep => REASON_SLEEP,
        SecretLeaseZeroizeReason::ScreenLocked => REASON_SCREEN_LOCKED,
    }
}

const fn decode_zeroize_reason(code: u8) -> Option<SecretLeaseZeroizeReason> {
    match code {
        REASON_SLEEP => Some(SecretLeaseZeroizeReason::Sleep),
        REASON_SCREEN_LOCKED => Some(SecretLeaseZeroizeReason::ScreenLocked),
        _ => None,
    }
}

/// Payload emitted on [`SYSTEM_WAKE_EVENT`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SystemWakeEvent {
    pub wake_epoch: u64,
}

/// Shared atomic sleep/wake & lock-screen zeroize state owned by [`crate::host::Host`].
#[derive(Debug)]
pub struct WakeMonitor {
    epoch: AtomicU64,
    sleeping: AtomicBool,
    notify: Arc<Notify>,
    zeroize_epoch: AtomicU64,
    zeroize_reason: AtomicU8,
    zeroize_notify: Arc<Notify>,
}

impl Default for WakeMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl WakeMonitor {
    #[must_use]
    pub fn new() -> Self {
        Self {
            epoch: AtomicU64::new(0),
            sleeping: AtomicBool::new(false),
            notify: Arc::new(Notify::new()),
            zeroize_epoch: AtomicU64::new(0),
            zeroize_reason: AtomicU8::new(REASON_NONE),
            zeroize_notify: Arc::new(Notify::new()),
        }
    }

    #[must_use]
    pub fn current_epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn current_zeroize_epoch(&self) -> u64 {
        self.zeroize_epoch.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn last_zeroize_reason(&self) -> Option<SecretLeaseZeroizeReason> {
        decode_zeroize_reason(self.zeroize_reason.load(Ordering::Acquire))
    }

    #[must_use]
    pub fn zeroize_notify_handle(&self) -> Arc<Notify> {
        Arc::clone(&self.zeroize_notify)
    }

    #[cfg(test)]
    #[must_use]
    pub fn is_sleeping(&self) -> bool {
        self.sleeping.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn notify_handle(&self) -> Arc<Notify> {
        Arc::clone(&self.notify)
    }

    #[cfg(test)]
    pub fn mark_will_sleep(&self) {
        self.sleeping.store(true, Ordering::Release);
    }

    /// Atomically increments `wake_epoch`, clears `sleeping`, and wakes all waiters.
    #[cfg(test)]
    pub fn record_wake(&self) -> u64 {
        self.sleeping.store(false, Ordering::Release);
        let next = self.epoch.fetch_add(1, Ordering::AcqRel).saturating_add(1);
        self.notify.notify_waiters();
        next
    }

    /// Atomically records a lock-screen or sleep zeroize trigger and wakes zeroize dispatchers.
    #[cfg(test)]
    pub fn record_zeroize_event(&self, reason: SecretLeaseZeroizeReason) -> u64 {
        self.zeroize_reason
            .store(encode_zeroize_reason(reason), Ordering::Release);
        let next = self
            .zeroize_epoch
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        self.zeroize_notify.notify_waiters();
        next
    }

    /// Monotonically advances `zeroize_epoch` from native `HexagonNative.secretZeroizeEpoch`.
    /// Returns `Some((new_epoch, reason))` when a strictly newer lock/sleep event was observed.
    pub fn sync_native_zeroize(
        &self,
        native_epoch: u64,
        reason: Option<SecretLeaseZeroizeReason>,
    ) -> Option<(u64, SecretLeaseZeroizeReason)> {
        let mut current = self.zeroize_epoch.load(Ordering::Acquire);
        loop {
            if native_epoch <= current {
                return None;
            }
            match self.zeroize_epoch.compare_exchange_weak(
                current,
                native_epoch,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    let effective = reason.unwrap_or(SecretLeaseZeroizeReason::ScreenLocked);
                    self.zeroize_reason
                        .store(encode_zeroize_reason(effective), Ordering::Release);
                    self.zeroize_notify.notify_waiters();
                    return Some((native_epoch, effective));
                }
                Err(observed) => current = observed,
            }
        }
    }

    /// Monotonically advances `wake_epoch` from native `HexagonNative.wakeEpoch`.
    /// Returns `Some(new_epoch)` if a strictly newer wake epoch was observed.
    pub fn sync_native_state(&self, native_epoch: u64, native_sleeping: bool) -> Option<u64> {
        self.sleeping.store(native_sleeping, Ordering::Release);
        let mut current = self.epoch.load(Ordering::Acquire);
        loop {
            if native_epoch <= current {
                return None;
            }
            match self.epoch.compare_exchange_weak(
                current,
                native_epoch,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.sleeping.store(false, Ordering::Release);
                    self.notify.notify_waiters();
                    return Some(native_epoch);
                }
                Err(observed) => current = observed,
            }
        }
    }
}

/// Outcome of a bounded `150ms` wake-racing reconnect window.
#[derive(Debug, PartialEq, Eq)]
pub enum WakeRaceOutcome<T> {
    /// Existing UDS connection answered liveness probe within `window`; kept without churn.
    KeptExisting,
    /// Existing connection failed or exceeded `window`; replaced atomically with a fresh socket.
    Replaced(T),
    /// Both the existing probe and fresh dial failed; caller enters normal backoff.
    BothFailed,
}

/// Concurrently probes the existing connection and dials a fresh replacement within `window`.
///
/// - If `probe_old` returns `true` before `window` elapses, keeps the existing connection.
/// - If `probe_old` returns `false` OR `window` elapses first, awaits `dial_fresh` and returns
///   `Replaced(fresh)` so dead post-sleep sockets are replaced immediately without waiting on
///   a full TCP/UDS timeout.
pub async fn race_wake_reconnect<T, FProbe, FDial>(
    probe_old: FProbe,
    dial_fresh: FDial,
    window: Duration,
) -> WakeRaceOutcome<T>
where
    FProbe: Future<Output = bool>,
    FDial: Future<Output = Option<T>>,
{
    let probe_fut = probe_old;
    let dial_fut = dial_fresh;
    tokio::pin!(probe_fut);
    tokio::pin!(dial_fut);

    let timer = tokio::time::sleep(window);
    tokio::pin!(timer);

    let mut fresh_ready: Option<Option<T>> = None;

    loop {
        tokio::select! {
            biased;
            alive = &mut probe_fut => {
                if alive {
                    return WakeRaceOutcome::KeptExisting;
                }
                if let Some(fresh) = fresh_ready.take() {
                    return match fresh {
                        Some(conn) => WakeRaceOutcome::Replaced(conn),
                        None => WakeRaceOutcome::BothFailed,
                    };
                }
                break;
            }
            fresh = &mut dial_fut, if fresh_ready.is_none() => {
                fresh_ready = Some(fresh);
            }
            _ = &mut timer => {
                if let Some(fresh) = fresh_ready.take() {
                    return match fresh {
                        Some(conn) => WakeRaceOutcome::Replaced(conn),
                        None => WakeRaceOutcome::BothFailed,
                    };
                }
                break;
            }
        }
    }

    match dial_fut.await {
        Some(conn) => WakeRaceOutcome::Replaced(conn),
        None => WakeRaceOutcome::BothFailed,
    }
}

/// Emits `hex://system-wake` with `{ wake_epoch }` to the trusted main window's active document.
pub fn emit_system_wake(app: &AppHandle, wake_epoch: u64) {
    let Some(state) = app.try_state::<crate::Desktop>() else {
        return;
    };
    let page = state.page();
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let payload = SystemWakeEvent { wake_epoch };
    if let Ok(audience) = state.listeners.audience(page, SYSTEM_WAKE_EVENT) {
        let _ = state.listeners.emit(&window, page, &audience, &payload);
    }
}

#[derive(serde::Serialize)]
enum PrivateZeroizeRequest {
    ZeroSecretLeases { reason: SecretLeaseZeroizeReason },
}

#[derive(serde::Deserialize)]
enum PrivateZeroizeReply {
    Ok,
    Unsupported,
    Rejected,
}

/// Sends a private authenticated UDS `ZeroSecretLeases` frame directly to `hex-daemon`
/// (same channel as `DepositCredential` / `CompleteMcpOAuthCallback`, 0 WebView involvement).
pub async fn send_zero_secret_leases(
    peer: &crate::wire::Peer,
    reason: SecretLeaseZeroizeReason,
) -> crate::Result<()> {
    let _socket = peer.links.zeroize_socket().await?;
    let mut io = peer.connect().await?;
    let frame = PrivateZeroizeRequest::ZeroSecretLeases { reason };
    let encoded = crate::wire::encode(&frame)?;
    peer.send_bytes(&io, &encoded).await?;
    let raw = tokio::time::timeout(crate::wire::LIMIT, crate::wire::read(&mut io))
        .await
        .map_err(|_| crate::unavailable())??;
    match serde_json::from_slice::<PrivateZeroizeReply>(&raw).map_err(|_| crate::invalid())? {
        PrivateZeroizeReply::Ok => Ok(()),
        PrivateZeroizeReply::Unsupported => Err(ProtocolError::new(
            ErrorCode::Unsupported,
            "ZeroSecretLeases is not enabled on this daemon build",
        )),
        PrivateZeroizeReply::Rejected => Err(crate::denied()),
    }
}

/// Spawns the lightweight background observer synchronizing macOS `NSWorkspace` sleep/wake
/// and screen-lock notifications from `native.m` into `Host::wake`, emitting `hex://system-wake`,
/// and immediately dispatching private UDS `ZeroSecretLeases` frames to `hex-daemon`.
pub fn spawn_observer(app: AppHandle, host: Arc<crate::host::Host>) {
    let app = Arc::new(app);
    let _ = host.app.set(Arc::downgrade(&app));
    drop(tauri::async_runtime::spawn(async move {
        let mut closing = host.closing_receiver();
        let monitor = host.wake_monitor();
        let notify = monitor.zeroize_notify_handle();
        let mut dispatched = 0;
        let mut interval = tokio::time::interval(ZEROIZE_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let wakes = observe_wakes(&host, native_state, |epoch| emit_system_wake(&app, epoch));
        tokio::pin!(wakes);
        loop {
            tokio::select! {
                biased;
                _ = closing.wait_for(|c| *c) => break,
                () = &mut wakes => break,
                () = notify.notified() => {},
                _ = interval.tick() => {
                    let epoch = crate::native::secret_zeroize_epoch();
                    if epoch > dispatched {
                        let _ = monitor.sync_native_zeroize(epoch, crate::native::secret_zeroize_reason());
                    }
                }
            }
            let epoch = monitor.current_zeroize_epoch();
            if epoch > dispatched
                && let Some(reason) = monitor.last_zeroize_reason()
            {
                dispatched = epoch;
                let host = Arc::clone(&host);
                drop(tauri::async_runtime::spawn(async move {
                    let _ = host.dispatch_zero_secret_leases(reason).await;
                }));
            }
        }
    }));
}

pub(crate) fn native_state() -> (u64, bool) {
    (crate::native::wake_epoch(), crate::native::is_sleeping())
}
pub(crate) async fn observe_wakes(
    host: &crate::host::Host,
    mut poll: impl FnMut() -> (u64, bool),
    emit: impl Fn(u64),
) {
    let mut closing = host.closing_receiver();
    let mut interval = tokio::time::interval_at(
        tokio::time::Instant::now() + NATIVE_POLL_INTERVAL,
        NATIVE_POLL_INTERVAL,
    );
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            res = closing.wait_for(|c| *c) => {
                let _ = res;
                break;
            }
            _ = interval.tick() => {
                let (native_epoch,native_sleeping) = poll();
                if let Some(wake_epoch) = host
                    .wake_monitor()
                    .sync_native_state(native_epoch, native_sleeping)
                {
                    emit(wake_epoch);
                }
            }
        }
    }
}

#[cfg(test)]
mod p2c_zeroize_tests {
    use super::*;
    use crate::{bridge, rpc, streams, wire};
    use hex_protocol::*;
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    type Test = std::result::Result<(), Box<dyn std::error::Error>>;

    fn v7(n: u8) -> String {
        format!("0196b222-2222-7222-8222-2222222222{n:02x}")
    }

    #[tokio::test]
    async fn lock_and_sleep_zeroize_dispatches_authenticated_uds_within_100ms() -> Test {
        let dir = tempfile::tempdir()?;
        let run = dir.path().canonicalize()?;
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700))?;
        let sock_path = run.join("daemon.sock");
        let listener = UnixListener::bind(&sock_path)?;
        std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))?;

        let key = wire::random().map_err(|e| format!("{e:?}"))?;
        let key_srv = key.clone();
        let peer = Arc::new(wire::Peer::new(run, std::process::id(), key));

        let server = tokio::spawn(async move {
            let mut received = Vec::new();
            for _ in 0..2 {
                let (mut io, _) = listener.accept().await?;
                let nonce = [0x42u8; 32];
                io.write_all(&nonce).await?;
                let mut client_resp = [0u8; 64];
                io.read_exact(&mut client_resp).await?;
                let mut mac = Hmac::<Sha256>::new_from_slice(key_srv.as_ref())
                    .map_err(|_| std::io::Error::other("hmac"))?;
                mac.update(&nonce);
                mac.verify_slice(&client_resp[..32])
                    .map_err(|_| std::io::Error::other("bad client mac"))?;
                let mut srv_mac = Hmac::<Sha256>::new_from_slice(key_srv.as_ref())
                    .map_err(|_| std::io::Error::other("hmac"))?;
                srv_mac.update(b"ready");
                srv_mac.update(&client_resp[32..]);
                srv_mac.update(&nonce);
                io.write_all(&srv_mac.finalize().into_bytes()).await?;

                let mut len_buf = [0u8; 4];
                io.read_exact(&mut len_buf).await?;
                let len = u32::from_be_bytes(len_buf) as usize;
                let mut payload = vec![0u8; len];
                io.read_exact(&mut payload).await?;
                received.push(String::from_utf8(payload)?);

                let ok_reply = b"\"Ok\"";
                let mut framed = Vec::with_capacity(4 + ok_reply.len());
                framed.extend_from_slice(&(ok_reply.len() as u32).to_be_bytes());
                framed.extend_from_slice(ok_reply);
                io.write_all(&framed).await?;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(received)
        });

        let monitor = WakeMonitor::new();
        for (expected_epoch, reason) in [
            (1u64, SecretLeaseZeroizeReason::Sleep),
            (2u64, SecretLeaseZeroizeReason::ScreenLocked),
        ] {
            let started = Instant::now();
            let observed = monitor.record_zeroize_event(reason);
            assert_eq!(observed, expected_epoch);
            assert_eq!(monitor.last_zeroize_reason(), Some(reason));
            send_zero_secret_leases(&peer, reason)
                .await
                .map_err(|e| format!("{e:?}"))?;
            assert!(
                started.elapsed() < Duration::from_millis(100),
                "zeroize UDS dispatch exceeded 100ms for {reason:?}: {:?}",
                started.elapsed()
            );
        }

        // Duplicate/older native epoch is ignored monotonically.
        assert_eq!(
            monitor.sync_native_zeroize(2, Some(SecretLeaseZeroizeReason::Sleep)),
            None
        );
        assert_eq!(
            monitor.sync_native_zeroize(3, Some(SecretLeaseZeroizeReason::ScreenLocked)),
            Some((3, SecretLeaseZeroizeReason::ScreenLocked))
        );

        let frames = server.await?.map_err(|e| format!("{e}"))?;
        assert_eq!(frames[0], r#"{"ZeroSecretLeases":{"reason":"sleep"}}"#);
        assert_eq!(
            frames[1],
            r#"{"ZeroSecretLeases":{"reason":"screen_locked"}}"#
        );
        Ok(())
    }

    #[test]
    fn p2_desktop_validation_pairing_and_streams_enforced() -> Test {
        let sid = SessionId::new(v7(1));
        let bot = BotId::new(v7(2));
        let scope = WorkspaceScopeId::new("ws-p2-desktop");
        let clone_id = UuidV7::new(v7(3));
        let sha = Sha256Hex::new("d".repeat(64));

        // 1. Renderer cannot forge host_approval_receipt_id on SwitchSessionAccount.
        let forged_switch = CommandRequest::SwitchSessionAccount {
            session_id: sid.clone(),
            bot_id: bot.clone(),
            target_account_id: "acct-2".to_owned(),
            use_shadow_draft: false,
            host_approval_receipt_id: Some(ApprovalReceiptId::new(v7(9))),
        };
        assert!(bridge::renderer_command(&forged_switch).is_err());

        // 2. Safe Clone rejects ext::, file://, leading '-', and accepts https/ssh/git@.
        for bad_url in [
            "ext::sh -c id",
            "file:///etc/passwd",
            "fd::3",
            "-u/bin/sh",
            "http://example.com/org/repo.git",
        ] {
            let cmd = CommandRequest::CloneRepository {
                clone_id: clone_id.clone(),
                repository_url: bad_url.to_owned(),
                parent_workspace_scope_id: scope.clone(),
                target_dir_name: "repo".to_owned(),
                shallow: false,
            };
            assert!(
                bridge::renderer_command(&cmd).is_err(),
                "expected clone URL `{bad_url}` to be rejected"
            );
        }
        let good_clone = ClientFrame::Command {
            request_id: RequestId::new("req-clone"),
            command: CommandRequest::CloneRepository {
                clone_id: clone_id.clone(),
                repository_url: "https://github.com/org/repo.git".to_owned(),
                parent_workspace_scope_id: scope.clone(),
                target_dir_name: "repo".to_owned(),
                shallow: true,
            },
        };
        assert!(bridge::Lane::Command.validate(&good_clone).is_ok());
        assert!(bridge::execution(&good_clone));

        // 3. SaveSessionDraft pairs with SessionDraftConflict & SessionDraftUpdated stream delta.
        let save_cmd = CommandRequest::SaveSessionDraft {
            queued_messages: vec![],
            session_id: sid.clone(),
            text: "local".to_owned(),
            attachment_tokens: vec![],
            retained_attachment_ids: vec![],
            stashed_text: None,
            base_revision: Some(SafeU64::from_u32(1)),
            window_id: Some("win-a".to_owned()),
        };
        assert!(bridge::renderer_command(&save_cmd).is_ok());
        assert!(rpc::command(
            &save_cmd,
            &CommandResponse::SessionDraftConflict {
                conflict: DraftConflict {
                    server_queued_messages: vec![],
                    session_id: sid.clone(),
                    server_revision: SafeU64::from_u32(2),
                    server_text: "remote".to_owned(),
                    server_stashed_text: None,
                    server_writer_window_id: "win-b".to_owned(),
                    server_updated_at_ms: SafeU64::from_u32(100),
                },
            },
        ));
        let topic = StreamTopic::SessionTimeline {
            session_id: sid.clone(),
        };
        assert!(streams::matches_topic(
            &topic,
            &StreamPayload::SessionDelta {
                delta: StreamDeltaEvent::SessionDraftUpdated {
                    session_id: sid.clone(),
                    revision: SafeU64::from_u32(2),
                    writer_window_id: "win-b".to_owned(),
                    updated_at_ms: SafeU64::from_u32(100),
                    cleared: false,
                    seq: SafeU64::from_u32(1),
                },
            },
            SafeU64::from_u32(1),
        ));
        assert!(streams::matches_topic(
            &topic,
            &StreamPayload::SessionDelta {
                delta: StreamDeltaEvent::VerifyPulseUpdated {
                    session_id: sid.clone(),
                    envelope: Box::new(VerifyPulseEnvelope {
                        session_id: sid.clone(),
                        workspace_scope_id: Some(scope),
                        workspace_edit_gen: SafeU64::from_u32(1),
                        trust: ContentTrust::UntrustedWebContent,
                        cards: vec![],
                        circuit_breaker: VerifyPulseCircuitBreakerState::Armed,
                        rendered_l3_bytes: 0,
                        updated_at_ms: SafeU64::from_u32(100),
                    }),
                    seq: SafeU64::from_u32(2),
                },
            },
            SafeU64::from_u32(2),
        ));
        assert!(streams::matches_topic(
            &topic,
            &StreamPayload::SessionDelta {
                delta: StreamDeltaEvent::ShadowPrecompactReady {
                    session_id: sid.clone(),
                    status: Box::new(ShadowPrecompactStatus {
                        session_id: sid.clone(),
                        bot_id: bot,
                        profile: ProviderCacheProfile::Anthropic1h,
                        phase: ShadowPrecompactPhase::Ready,
                        trigger_at_ms: SafeU64::from_u32(3_240_000),
                        cache_expires_at_ms: SafeU64::from_u32(3_600_000),
                        source_through_seq: SafeU64::from_u32(10),
                        workspace_generation: SafeU64::from_u32(1),
                        capsule_sha256: Some(sha),
                        updated_at_ms: SafeU64::from_u32(100),
                    }),
                    seq: SafeU64::from_u32(3),
                },
            },
            SafeU64::from_u32(3),
        ));
        assert!(streams::matches_topic(
            &topic,
            &StreamPayload::SessionDelta {
                delta: StreamDeltaEvent::CloneProgress {
                    session_id: sid,
                    event: CloneProgressEvent {
                        clone_id,
                        stage: CloneProgressStage::ReceivingObjects,
                        percent: 50,
                        message: "Receiving objects".to_owned(),
                        workspace: None,
                        updated_at_ms: SafeU64::from_u32(100),
                    },
                    seq: SafeU64::from_u32(4),
                },
            },
            SafeU64::from_u32(4),
        ));
        Ok(())
    }
}
