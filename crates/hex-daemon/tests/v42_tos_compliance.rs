#![forbid(unsafe_code)]
//! Frozen source invariants plus black-box checks. Real turns, leases and signed callbacks
//! are exercised in v41_daemon_sec_cure, ade_p0_native_probe, p2_wire_e2e and d84.
use hex_agent::live::NativeProtocol;
use hex_core::{
    AccountCandidate, AccountHealth, AccountSwitchDecision, BotId, DeterministicIdGen,
    EpochAccount, SessionId, ShadowAnchor, sha256,
};
use hex_daemon::{
    platform::{Agent, Auth, probe::inspect_gemini_auth},
    pty::{Terminal, build_cli_pty_env, cli_lease::build_native_cli_spec},
};
use hex_protocol::{AppSettings, NativeExecutionMode, PtyDimensions};
use std::{fs, path::Path, process::Command, time::Duration};
type Test = Result<(), Box<dyn std::error::Error>>;
const LAUNCH: &str = include_str!("../src/platform/direct_launch.rs");
const NATIVE: &str = include_str!("../src/transport/wire/turns/live/native.rs");
const HOST: &str = include_str!("../src/transport/wire/turns/live/native/host.rs");
const PROBE: &str = include_str!("../src/platform/probe.rs");
const BACKENDS: &str = include_str!("../src/transport/wire/backends.rs");

#[test]
fn inv_tos_01_direct_only_and_legacy_decode() -> Test {
    assert_eq!(
        AppSettings::default().native_execution_mode,
        NativeExecutionMode::Tier2LocalLoginDirect
    );
    assert_eq!(
        serde_json::from_str::<NativeExecutionMode>(r#""tier1_zero_net_relay""#)?,
        NativeExecutionMode::Tier1ZeroNetRelay
    );
    for src in [
        LAUNCH,
        NATIVE,
        HOST,
        include_str!("../src/platform/discovery.rs"),
        include_str!("../../hex-agent/src/live/native/session.rs"),
    ] {
        for retired in [
            concat!("sandbox", "-exec"),
            ".confined(",
            "fn confined(",
            "fn pin(&self, staging",
            r#"env("HOME", private)"#,
        ] {
            assert!(!src.contains(retired));
        }
    }
    assert!(HOST.contains(".direct_local_login("));
    Ok(())
}

#[test]
fn inv_tos_02_background_sources_have_no_native_fallback() {
    let utility = include_str!("../src/transport/wire/turns/live/utility.rs");
    for src in [
        utility,
        LAUNCH,
        include_str!("../src/transport/wire/turns/providers.rs"),
        include_str!("../src/transport/wire/compose/online.rs"),
        include_str!("../src/transport/wire/context/compact.rs"),
        include_str!("../src/transport/wire/context/speculative.rs"),
        include_str!("../src/transport/wire/context/epoch_intent.rs"),
        include_str!("../src/transport/wire/hiring.rs"),
        include_str!("../src/transport/wire/voice.rs"),
    ] {
        for name in [
            concat!("PreferHttp", "AllowTier2Native"),
            concat!("run_one_", "shot_native"),
            concat!("direct_ephemeral", "_lease"),
            concat!("OneShot", "NativeHost"),
        ] {
            assert!(!src.contains(name));
        }
    }
    assert!(utility.contains("route.native().is_some()"));
    let hiring = include_str!("../src/transport/wire/hiring.rs");
    assert!(hiring.contains("InternalRoutePolicy::HttpOnly"));
    assert!(hiring.contains("interview::local_candidate"));
}

#[test]
fn inv_tos_03_no_implicit_transfer_at_cooldown_boundaries() {
    let mut ids = DeterministicIdGen::new(42, 3);
    let epoch = EpochAccount {
        session_id: SessionId::generate(&mut ids),
        bot_id: BotId::generate(&mut ids),
        epoch_no: 1,
        provider: "fixture",
        account_id: "a",
        anchor: ShadowAnchor {
            source_through_seq: 1,
            workspace_generation: 1,
            approved_plan_fp: sha256(b"plan"),
        },
    };
    let other = AccountCandidate {
        account_id: "b",
        provider: "fixture",
        enabled: true,
        health: AccountHealth::Healthy,
        priority: 1,
    };
    for delay in [0, 1, 14999, 15000, 15001, u64::MAX] {
        assert_eq!(
            epoch.on_response(
                "a",
                429,
                Some(delay),
                17,
                std::slice::from_ref(&other),
                Some(epoch.anchor)
            ),
            (
                AccountSwitchDecision::StaySticky,
                Some(AccountHealth::CooldownUntil {
                    until_ms: delay.saturating_add(17)
                })
            )
        );
    }
    assert_eq!(
        epoch.preview_switch("b", 40, 2_000_000),
        AccountSwitchDecision::RequireUserConfirm {
            est_cache_rebuild_tokens: 40,
            est_cost_microusd: 80
        }
    );
}

#[test]
fn inv_tos_04_only_controlled_environment() {
    for key in [
        "OPENAI_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "AWS_PROFILE",
        "GOOGLE_CLOUD_PROJECT",
        "AZURE_OPENAI_",
        "NODE_EXTRA_CA_CERTS",
        "HTTP_PROXY",
        "https_proxy",
        "no_proxy",
    ] {
        assert!(LAUNCH.contains(key));
    }
    for key in ["NODE_OPTIONS", "CLAUDE_CODE_OAUTH_TOKEN"] {
        assert!(LAUNCH.contains(&format!(r#"env_remove("{key}")"#)));
    }
    assert!(LAUNCH.contains("char::is_control"));
}

#[test]
fn inv_tos_05_codex_explicit_sandbox_and_no_escalation() {
    let driver = include_str!("../../hex-agent/src/live/native/codex_app_server.rs");
    let binding = include_str!("../../hex-agent/src/live/native/session/binding.rs");
    assert!(driver.contains("binding.codex_instructions(&mut params, sys)"));
    assert!(binding.contains("developerInstructions") && binding.contains(".hexagon/**"));
    let src = [
        driver,
        binding,
        include_str!("../../hex-agent/src/live/native/engine_policy.rs"),
    ]
    .join("\n");
    assert!(src.contains("self.mode() > Mode::ReadOnlyPlan"));
    assert!(src.contains("Mode::FullAutonomy") && src.contains("\"untrusted\""));
    assert!(!src.contains("acceptForSession") && !src.contains("acceptWithExecpolicyAmendment"));
    for property in [
        "on-request",
        "never",
        "workspace-write",
        "read-only",
        "approvalsReviewer",
        "unbounded_connection_retries",
        "grantRoot",
        "networkApprovalContext",
        "additionalPermissions",
    ] {
        assert!(src.contains(property), "{property}");
    }
}

#[test]
fn inv_tos_06_bounded_snapshot_brackets_native_driver() -> Test {
    let guard = include_str!("../src/transport/wire/turns/live/native/metadata_guard.rs");
    assert!(guard.lines().count() <= 200);
    for feature in [
        "MAX_FILES: usize = 256",
        "MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024",
        "O_NOFOLLOW",
        "AT_SYMLINK_NOFOLLOW",
        "NativeMetadataReview",
        "NoticeSeverity::Alert",
        "registry::trusted",
        "invalidate_external",
        "Incomplete",
    ] {
        assert!(guard.contains(feature), "{feature}");
    }
    let (before, after) = NATIVE.split_once("bridge.serve(").ok_or("driver")?;
    assert!(before.contains("metadata_guard::Snapshot::capture("));
    assert!(after.contains(".reconcile("));
    Ok(())
}

#[test]
fn inv_tos_07_gemini_paid_auth_isolated_from_personal_login() -> Test {
    if let Some(expected) = std::env::var_os("HEX_TEST_AUTH_RESULT") {
        let home = std::env::var_os("HOME").ok_or("fixture home")?;
        assert_eq!(
            inspect_gemini_auth(Path::new(&home), 0),
            if expected == "yes" {
                Auth::Authenticated
            } else {
                Auth::SignedOut
            }
        );
        return Ok(());
    }
    for src in [
        include_str!("../../hex-agent/src/live/native.rs"),
        include_str!("../../hex-agent/src/live/native/gemini.rs"),
    ] {
        assert!(!src.contains(concat!("--disable", "-telemetry")));
    }
    assert_eq!(
        NativeProtocol::GeminiAcp.directory_flag(),
        "--include-directories"
    );
    for p in [NativeProtocol::ClaudeStream, NativeProtocol::AgyAcp] {
        assert_eq!(p.directory_flag(), "--add-dir");
    }
    assert!(!PROBE.contains(concat!("oauth_creds", ".json")));
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join(".gemini");
    fs::create_dir(&dir)?;
    fs::write(
        dir.join("settings.json"),
        r#"{"security":{"auth":{"selectedType":"oauth-personal"}}}"#,
    )?;
    for (key, value, project, result) in [
        ("GEMINI_API_KEY", "synthetic", "", "yes"),
        ("GOOGLE_API_KEY", "synthetic", "", "yes"),
        ("GOOGLE_API_KEY", "invalid\n", "", "no"),
        ("GOOGLE_GENAI_USE_VERTEXAI", "true", "", "no"),
        ("GOOGLE_GENAI_USE_VERTEXAI", "true", "project", "yes"),
        ("GOOGLE_GENAI_USE_VERTEXAI", "false", "project", "no"),
    ] {
        let out = Command::new(std::env::current_exe()?)
            .env_clear()
            .env("HOME", temp.path())
            .env(key, value)
            .env("GOOGLE_CLOUD_PROJECT", project)
            .env("HEX_TEST_AUTH_RESULT", result)
            .args([
                "--exact",
                "inv_tos_07_gemini_paid_auth_isolated_from_personal_login",
            ])
            .output()?;
        assert!(out.status.success(), "{key}");
    }
    Ok(())
}

#[test]
fn inv_tos_08_events_only_and_devin_denied() -> Test {
    for src in [BACKENDS, PROBE] {
        assert!(!src.contains(concat!("TimerPre", "Refresh")));
    }
    let t = tempfile::tempdir()?;
    assert!(matches!(
        build_native_cli_spec(
            Agent::Devin,
            Path::new("/usr/bin/true"),
            None,
            t.path(),
            t.path()
        ),
        Err(hex_daemon::Error::Public(
            hex_protocol::ErrorCode::Unsupported,
            _
        ))
    ));
    Ok(())
}

#[test]
fn inv_tos_09_manifest_minimum_and_verified_unbound_control() -> Test {
    let temp = tempfile::tempdir()?;
    for lang in [true, false] {
        let mut requested = vec![
            "CARGO_HOME".into(),
            "GOPATH".into(),
            "RUSTUP_HOME".into(),
            "NVM_DIR".into(),
        ];
        if lang {
            requested.push("LANG".into());
        }
        let vars = build_cli_pty_env(temp.path(), &requested)?;
        assert!(vars.keys().all(|k| matches!(
            k.as_str(),
            "PATH" | "HOME" | "ZDOTDIR" | "TERM" | "TMPDIR"
        ) || (lang && k == "LANG")));
        assert_eq!(vars.get("HOME").map(Path::new), Some(temp.path()));
    }
    let classify = HOST
        .split_once("fn classify(")
        .ok_or("classify")?
        .1
        .split_once("async fn review(")
        .ok_or("review")?
        .0;
    assert!(classify.contains("self.classify_for_review(request, &mut None)"));
    assert!(classify.contains("self.operation(request).map_err"));
    assert!(classify.contains("_ => Denied"));
    let operation = include_str!("../src/transport/wire/turns/live/native/approval.rs")
        .split_once("fn operation(")
        .ok_or("operation")?
        .1
        .split_once("fn check_hook(")
        .ok_or("hook")?
        .0;
    let (binding, unbound) = operation
        .split_once("let Some(root) = &self.root else {")
        .ok_or("root")?;
    assert!(binding.contains("if mcp || self.root.is_none()"));
    assert!(binding.contains("require(self.binding.ade.as_ref().is_some_and"));
    assert!(binding.contains("is_verified_session_control_launcher(p, h)"));
    let fallback = unbound.split_once("};").ok_or("fallback")?.0;
    assert!(fallback.contains(
        "return approval_parse::parse_unbound_session_control_mcp(request, &self.redactor)?"
    ));
    assert!(fallback.contains(".ok_or(Error::Denied)"));
    Ok(())
}

#[test]
fn inv_tos_10_settlement_only_for_committed_receipts() {
    let approval = include_str!("../src/transport/wire/turns/live/native/approval.rs");
    assert_eq!(
        approval
            .matches("receipt.status == ToolExecutionStatus::Committed")
            .count(),
        2
    );
    assert!(!approval.contains(r#"digest = Some("settled""#));
    assert!(
        include_str!("../src/transport/wire/turns/live/mod.rs")
            .contains("r.status == ToolExecutionStatus::Failed")
    );
}

#[test]
fn inv_tos_11_stop_only_owned_descendants_even_if_they_ignore_hangup() -> Test {
    use nix::{
        errno::Errno,
        sys::signal::{kill, killpg},
        unistd::{Pid, getpgrp},
    };
    let tmp = tempfile::tempdir()?;
    let mut term = Terminal::managed_exec(
        Path::new("/usr/bin/perl"),
        &[
            "-e".into(),
            r#"
        $SIG{HUP}=$SIG{TERM}="IGNORE";
        $|=1;
        my $child=fork();
        die unless defined $child;
        if (!$child) { sleep 10; exit 0 }
        print "$$ $child ",getpgrp(0),"\n";
        waitpid($child,0);"#
                .into(),
        ],
        tmp.path(),
        None,
        PtyDimensions { cols: 80, rows: 24 },
        &[],
        "fixture".into(),
    )?;
    let mut bytes = vec![];
    while !bytes.contains(&b'\n') {
        bytes.extend(
            term.next_frame(Duration::from_secs(3))?
                .ok_or("ready")?
                .text,
        );
    }
    let ids = std::str::from_utf8(&bytes)?
        .split_whitespace()
        .map(str::parse::<i32>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(ids.len(), 3);
    assert!(ids.iter().all(|&id| id > 1));
    assert_ne!(Pid::from_raw(ids[2]), getpgrp());
    let mut neighbor = Command::new("/bin/sleep").arg("10").env_clear().spawn()?;
    let result = term.stop();
    let alive = neighbor.try_wait()?.is_none();
    if alive {
        neighbor.kill()?;
    }
    neighbor.wait()?;
    assert!(alive);
    result?;
    for &pid in &ids[..2] {
        assert_eq!(kill(Pid::from_raw(pid), None), Err(Errno::ESRCH));
    }
    assert_eq!(killpg(Pid::from_raw(ids[2]), None), Err(Errno::ESRCH));
    term.stop()?;
    Ok(())
}
