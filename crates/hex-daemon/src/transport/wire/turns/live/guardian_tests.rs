use super::guardian::*;
use super::*;
use hex_core::GuardianPermissionMode;
use std::sync::atomic::{AtomicUsize, Ordering};

struct MockGuardian {
    calls: AtomicUsize,
    delay: Duration,
    response: std::sync::Mutex<Result<String>>,
    last_request: std::sync::Mutex<Option<GuardianRequest>>,
}

impl MockGuardian {
    fn ok(body: &str, delay: Duration) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            delay,
            response: std::sync::Mutex::new(Ok(body.to_owned())),
            last_request: std::sync::Mutex::new(None),
        }
    }
    fn err(err: Error) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            delay: Duration::ZERO,
            response: std::sync::Mutex::new(Err(err)),
            last_request: std::sync::Mutex::new(None),
        }
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn last_request(&self) -> Option<GuardianRequest> {
        self.last_request
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl GuardianClient for MockGuardian {
    fn classify(
        &self,
        req: &GuardianRequest,
        _timeout: Duration,
        parent_cancel: &TurnCancel,
    ) -> Result<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.last_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(req.clone());
        if !self.delay.is_zero() {
            let deadline = Instant::now() + self.delay;
            while Instant::now() < deadline {
                if parent_cancel.is_cancelled() {
                    return Err(Error::Stale);
                }
                let rem = deadline.saturating_duration_since(Instant::now());
                std::thread::sleep(rem.min(Duration::from_millis(10)));
            }
        }
        match &*self.response.lock().unwrap_or_else(|e| e.into_inner()) {
            Ok(s) => Ok(s.clone()),
            Err(Error::Timeout) => Err(Error::Timeout),
            Err(Error::Exhausted) => Err(Error::Exhausted),
            Err(_) => Err(Error::Stopped),
        }
    }
}

fn open_test_store() -> Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    store.db.write(init)?;
    Ok((dir, store))
}

#[test]
fn layer1_and_layer2_absorb_safe_and_high_risk_with_zero_llm_calls() -> Result<()> {
    let (_d, store) = open_test_store()?;
    let mock = MockGuardian::ok(
        r#"{"verdict":"allow_low_risk","read_only_pipeline":true,"risk_note":"unused"}"#,
        Duration::ZERO,
    );
    let sid = SessionId::new(fresh());
    let tid = TurnId::new(fresh());
    let cancel = TurnCancel::default();

    // Layer 1: safe read/test commands -> 0 LLM, AllowLowRisk + DeterministicRule.
    for cmd in ["git status", "cargo test --workspace", "npm test"] {
        let out = review_with_client(
            &store,
            &mock,
            &GuardianInput {
                session_id: &sid,
                turn_id: &tid,
                tool_call_id: "c-safe",
                mode: GuardianPermissionMode::ControlledApproval,
                tool_name: "run_shell",
                command_or_target: cmd,
                workspace_bound_ok: true,
                requires_host_receipt: false,
                secret: b"",
                parent_cancel: &cancel,
            },
            Duration::from_millis(GUARDIAN_TIMEOUT_MS),
        );
        assert!(out.allow_without_approval);
        assert!(!out.deny_hard);
        assert_eq!(out.annotation.verdict, GuardianVerdictKind::AllowLowRisk);
        assert_eq!(
            out.annotation.source,
            GuardianReviewSource::DeterministicRule
        );
    }

    // Layer 2: high-risk / out-of-workspace / requires_host_receipt -> 0 LLM, HardEscalate.
    for (cmd, ws_ok, host_rcpt) in [
        ("rm -rf ./tmp", true, false),
        ("sudo ls", true, false),
        ("cat .env", true, false),
        ("rg foo | head -n 5", false, false),
        ("rg foo | head -n 5", true, true),
    ] {
        let out = review_with_client(
            &store,
            &mock,
            &GuardianInput {
                session_id: &sid,
                turn_id: &tid,
                tool_call_id: "c-risk",
                mode: GuardianPermissionMode::WorkspaceAuto,
                tool_name: "run_shell",
                command_or_target: cmd,
                workspace_bound_ok: ws_ok,
                requires_host_receipt: host_rcpt,
                secret: b"",
                parent_cancel: &cancel,
            },
            Duration::from_millis(GUARDIAN_TIMEOUT_MS),
        );
        assert!(!out.allow_without_approval);
        assert_eq!(
            out.annotation.verdict,
            GuardianVerdictKind::EscalateNeedsYou
        );
        assert_eq!(
            out.annotation.source,
            GuardianReviewSource::DeterministicRule
        );
    }

    // Layer 2: L0 ReadOnlyPlan -> 0 LLM, HardDeny.
    let l0 = review_with_client(
        &store,
        &mock,
        &GuardianInput {
            session_id: &sid,
            turn_id: &tid,
            tool_call_id: "c-l0",
            mode: GuardianPermissionMode::ReadOnlyPlan,
            tool_name: "run_shell",
            command_or_target: "git status",
            workspace_bound_ok: true,
            requires_host_receipt: false,
            secret: b"",
            parent_cancel: &cancel,
        },
        Duration::from_millis(GUARDIAN_TIMEOUT_MS),
    );
    assert!(l0.deny_hard);
    assert!(!l0.allow_without_approval);
    assert_eq!(l0.annotation.verdict, GuardianVerdictKind::DenyPolicy);
    assert_eq!(
        l0.annotation.source,
        GuardianReviewSource::DeterministicRule
    );
    assert_eq!(mock.calls(), 0, "Layer 1 and Layer 2 must make 0 LLM calls");
    Ok(())
}

#[test]
fn layer3_grey_zone_respects_l1_l2_rules_and_fail_closed_fallbacks() -> Result<()> {
    let (_d, store) = open_test_store()?;
    let sid = SessionId::new(fresh());
    let tid = TurnId::new(fresh());
    let cancel = TurnCancel::default();
    let grey = "rg TODO src | head -n 10";

    // L1 read-only AllowLowRisk -> auto allow.
    let allow_ro = MockGuardian::ok(
        r#"{"verdict":"allow_low_risk","read_only_pipeline":true,"risk_note":"read-only grep"}"#,
        Duration::ZERO,
    );
    let out = review_with_client(
        &store,
        &allow_ro,
        &GuardianInput {
            session_id: &sid,
            turn_id: &tid,
            tool_call_id: "g-ro",
            mode: GuardianPermissionMode::ControlledApproval,
            tool_name: "run_shell",
            command_or_target: grey,
            workspace_bound_ok: true,
            requires_host_receipt: false,
            secret: b"",
            parent_cancel: &cancel,
        },
        Duration::from_millis(GUARDIAN_TIMEOUT_MS),
    );
    assert_eq!(allow_ro.calls(), 1);
    assert!(out.allow_without_approval);
    assert_eq!(
        out.annotation.source,
        GuardianReviewSource::PrewarmedGuardian
    );
    assert_eq!(out.annotation.verdict, GuardianVerdictKind::AllowLowRisk);

    // L1 write-side-effect AllowLowRisk -> upgraded to EscalateNeedsYou; L2 -> allowed.
    let allow_rw = MockGuardian::ok(
        r#"{"verdict":"allow_low_risk","read_only_pipeline":false,"risk_note":"writes dist/"}"#,
        Duration::ZERO,
    );
    let out_l1 = review_with_client(
        &store,
        &allow_rw,
        &GuardianInput {
            session_id: &sid,
            turn_id: &tid,
            tool_call_id: "g-rw-l1",
            mode: GuardianPermissionMode::ControlledApproval,
            tool_name: "run_shell",
            command_or_target: grey,
            workspace_bound_ok: true,
            requires_host_receipt: false,
            secret: b"",
            parent_cancel: &cancel,
        },
        Duration::from_millis(GUARDIAN_TIMEOUT_MS),
    );
    assert!(!out_l1.allow_without_approval);
    assert_eq!(
        out_l1.annotation.verdict,
        GuardianVerdictKind::EscalateNeedsYou
    );
    assert_eq!(
        out_l1.annotation.source,
        GuardianReviewSource::PrewarmedGuardian
    );

    let out_l2 = review_with_client(
        &store,
        &allow_rw,
        &GuardianInput {
            session_id: &sid,
            turn_id: &tid,
            tool_call_id: "g-rw-l2",
            mode: GuardianPermissionMode::WorkspaceAuto,
            tool_name: "run_shell",
            command_or_target: grey,
            workspace_bound_ok: true,
            requires_host_receipt: false,
            secret: b"",
            parent_cancel: &cancel,
        },
        Duration::from_millis(GUARDIAN_TIMEOUT_MS),
    );
    assert!(out_l2.allow_without_approval);
    assert_eq!(out_l2.annotation.verdict, GuardianVerdictKind::AllowLowRisk);

    // DenyPolicy from Guardian -> intercepted (not auto-allowed).
    let deny = MockGuardian::ok(
        r#"{"verdict":"deny_policy","read_only_pipeline":false,"risk_note":"policy blocked"}"#,
        Duration::ZERO,
    );
    let out_deny = review_with_client(
        &store,
        &deny,
        &GuardianInput {
            session_id: &sid,
            turn_id: &tid,
            tool_call_id: "g-deny",
            mode: GuardianPermissionMode::WorkspaceAuto,
            tool_name: "run_shell",
            command_or_target: grey,
            workspace_bound_ok: true,
            requires_host_receipt: false,
            secret: b"",
            parent_cancel: &cancel,
        },
        Duration::from_millis(GUARDIAN_TIMEOUT_MS),
    );
    assert!(!out_deny.allow_without_approval);
    assert_eq!(out_deny.annotation.verdict, GuardianVerdictKind::DenyPolicy);
    assert_eq!(
        out_deny.annotation.source,
        GuardianReviewSource::PrewarmedGuardian
    );

    // Timeout (>400ms), missing route (Err::Exhausted), malformed JSON, unknown field -> FailClosedFallback.
    let slow = MockGuardian::ok(
        r#"{"verdict":"allow_low_risk","read_only_pipeline":true,"risk_note":"late"}"#,
        Duration::from_millis(415),
    );
    let no_route = MockGuardian::err(Error::Exhausted);
    let corrupt = MockGuardian::ok("{broken json", Duration::ZERO);
    let extra_field = MockGuardian::ok(
        r#"{"verdict":"allow_low_risk","read_only_pipeline":true,"risk_note":"x","extra":1}"#,
        Duration::ZERO,
    );
    for (id, client) in [
        ("fb-timeout", &slow as &dyn GuardianClient),
        ("fb-noroute", &no_route),
        ("fb-corrupt", &corrupt),
        ("fb-extra", &extra_field),
    ] {
        let fb = review_with_client(
            &store,
            client,
            &GuardianInput {
                session_id: &sid,
                turn_id: &tid,
                tool_call_id: id,
                mode: GuardianPermissionMode::ControlledApproval,
                tool_name: "run_shell",
                command_or_target: grey,
                workspace_bound_ok: true,
                requires_host_receipt: false,
                secret: b"",
                parent_cancel: &cancel,
            },
            Duration::from_millis(GUARDIAN_TIMEOUT_MS),
        );
        assert!(!fb.allow_without_approval, "{id} must fail closed");
        assert_eq!(fb.annotation.verdict, GuardianVerdictKind::EscalateNeedsYou);
        assert_eq!(
            fb.annotation.source,
            GuardianReviewSource::FailClosedFallback
        );
    }
    Ok(())
}

#[test]
fn grey_zone_request_sanitizes_secrets_and_host_home_while_preserving_raw_sha256() -> Result<()> {
    let (_d, store) = open_test_store()?;
    let sid = SessionId::new(fresh());
    let tid = TurnId::new(fresh());
    let cancel = TurnCancel::default();

    let canary = b"super-secret-canary-998877";
    let raw_cmd = "rg super-secret-canary-998877 /Users/alice/workspace/src && \
                   echo sk-proj-1234567890abcdefghijklmnop /home/bob/notes.txt | head -n 5";
    let expected_sha = core::sha256(raw_cmd.as_bytes()).to_hex();
    let mock = MockGuardian::ok(
        r#"{"verdict":"escalate_needs_you","read_only_pipeline":false,"risk_note":"leaked super-secret-canary-998877 in /Users/alice/repo\nsecond line"}"#,
        Duration::ZERO,
    );
    let out = review_with_client(
        &store,
        &mock,
        &GuardianInput {
            session_id: &sid,
            turn_id: &tid,
            tool_call_id: "c-sanitize",
            mode: GuardianPermissionMode::ControlledApproval,
            tool_name: "run_shell",
            command_or_target: raw_cmd,
            workspace_bound_ok: true,
            requires_host_receipt: false,
            secret: canary,
            parent_cancel: &cancel,
        },
        Duration::from_millis(GUARDIAN_TIMEOUT_MS),
    );
    assert_eq!(mock.calls(), 1);
    let sent = mock.last_request().ok_or(Error::Invalid)?;
    for field in [&sent.command_or_target, &sent.normalized_summary] {
        assert!(!field.contains("super-secret-canary-998877"));
        assert!(!field.contains("sk-proj-1234567890abcdefghijklmnop"));
        assert!(!field.contains("/Users/alice"));
        assert!(!field.contains("/home/bob"));
    }
    assert!(
        !out.annotation
            .risk_note
            .contains("super-secret-canary-998877")
    );
    assert!(!out.annotation.risk_note.contains("/Users/alice"));
    assert!(!out.annotation.risk_note.contains('\n'));
    assert!(out.annotation.risk_note.len() <= 512);

    let sid_s = sid.to_string();
    let (saved_sha, saved_note, saved_source): (String, String, String) = store.db.call(
        move |db| {
            Ok(db.query_row(
                "SELECT command_sha256, risk_note, source FROM guardian_reviews WHERE session_id=? AND tool_call_id='c-sanitize'",
                [sid_s],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?)
        },
    )?;
    assert_eq!(saved_sha, expected_sha);
    assert_eq!(saved_source, "prewarmed_guardian");
    assert!(!saved_note.contains("super-secret-canary-998877"));
    assert!(!saved_note.contains("/Users/alice"));

    // Static OnceLock rubric invariant: <= 700 B and identical static pointer across calls.
    let r1 = guardian_rubric();
    let r2 = guardian_rubric();
    assert!(r1.len() <= 700);
    assert!(std::ptr::eq(r1, r2));
    Ok(())
}

#[test]
fn pre_cancel_and_in_flight_cancel_short_circuit_and_persist_parent_cancelled() -> Result<()> {
    let (_d, store) = open_test_store()?;
    let sid = SessionId::new(fresh());
    let tid = TurnId::new(fresh());

    // 1. Pre-cancelled parent turn -> 0 outbound calls, FailClosedFallback, parent_cancelled = 1.
    let pre_cancel = TurnCancel::default();
    pre_cancel.cancel();
    let mock_pre = MockGuardian::ok(
        r#"{"verdict":"allow_low_risk","read_only_pipeline":true,"risk_note":"unused"}"#,
        Duration::ZERO,
    );
    let out_pre = review_with_client(
        &store,
        &mock_pre,
        &GuardianInput {
            session_id: &sid,
            turn_id: &tid,
            tool_call_id: "c-pre-cancel",
            mode: GuardianPermissionMode::ControlledApproval,
            tool_name: "run_shell",
            command_or_target: "rg foo | head -n 5",
            workspace_bound_ok: true,
            requires_host_receipt: false,
            secret: b"",
            parent_cancel: &pre_cancel,
        },
        Duration::from_millis(GUARDIAN_TIMEOUT_MS),
    );
    assert_eq!(mock_pre.calls(), 0, "pre-cancelled turn must make 0 calls");
    assert!(!out_pre.allow_without_approval);
    assert_eq!(
        out_pre.annotation.verdict,
        GuardianVerdictKind::EscalateNeedsYou
    );
    assert_eq!(
        out_pre.annotation.source,
        GuardianReviewSource::FailClosedFallback
    );

    // 2. In-flight parent cancel in guardian_http::wait_with_parent_cancel returns <= 100ms.
    let parent_http = TurnCancel::default();
    let guardian_http_cancel = TurnCancel::default();
    let (_tx_hold, rx_hold) = std::sync::mpsc::sync_channel::<Result<String>>(1);
    let trigger_http = parent_http.clone();
    let h_http = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        trigger_http.cancel();
    });
    let t_http = Instant::now();
    let wait_res = guardian_http::wait_with_parent_cancel(
        rx_hold,
        Duration::from_millis(GUARDIAN_TIMEOUT_MS),
        &parent_http,
        &guardian_http_cancel,
    );
    let _ = h_http.join();
    assert!(matches!(wait_res, Err(Error::Stale)));
    assert!(guardian_http_cancel.is_cancelled());
    assert!(
        t_http.elapsed() <= Duration::from_millis(100),
        "in-flight wait_with_parent_cancel took {:?}",
        t_http.elapsed()
    );

    // 3. In-flight parent cancel during review_with_client returns <= 100ms & commits parent_cancelled=1.
    let inflight_cancel = TurnCancel::default();
    let trigger = inflight_cancel.clone();
    let h = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        trigger.cancel();
    });
    let slow_mock = MockGuardian::ok(
        r#"{"verdict":"allow_low_risk","read_only_pipeline":true,"risk_note":"late"}"#,
        Duration::from_millis(400),
    );
    let t_review = Instant::now();
    let out_inflight = review_with_client(
        &store,
        &slow_mock,
        &GuardianInput {
            session_id: &sid,
            turn_id: &tid,
            tool_call_id: "c-inflight-cancel",
            mode: GuardianPermissionMode::ControlledApproval,
            tool_name: "run_shell",
            command_or_target: "rg foo | head -n 5",
            workspace_bound_ok: true,
            requires_host_receipt: false,
            secret: b"",
            parent_cancel: &inflight_cancel,
        },
        Duration::from_millis(GUARDIAN_TIMEOUT_MS),
    );
    let _ = h.join();
    assert!(
        t_review.elapsed() <= Duration::from_millis(100),
        "in-flight review_with_client took {:?}",
        t_review.elapsed()
    );
    assert!(!out_inflight.allow_without_approval);
    assert_eq!(
        out_inflight.annotation.verdict,
        GuardianVerdictKind::EscalateNeedsYou
    );
    assert_eq!(
        out_inflight.annotation.source,
        GuardianReviewSource::FailClosedFallback
    );

    let sid_s = sid.to_string();
    let rows: Vec<(String, i64, String)> = store.db.call(move |db| {
        let mut st = db.prepare(
            "SELECT tool_call_id, parent_cancelled, source FROM guardian_reviews \
             WHERE session_id=? ORDER BY created_at_ms ASC, rowid ASC",
        )?;
        let out = st
            .query_map([sid_s], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(out)
    })?;
    assert_eq!(
        rows,
        vec![
            (
                "c-pre-cancel".to_owned(),
                1,
                "fail_closed_fallback".to_owned()
            ),
            (
                "c-inflight-cancel".to_owned(),
                1,
                "fail_closed_fallback".to_owned()
            ),
        ]
    );
    Ok(())
}
