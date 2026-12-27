//! P1-6A (`INV-P1BC-11`) offline `hex-agent` tests:
//! - OpenCode real ACP kernel (`opencode acp --cwd <root> --print-logs`, zero TCP port,
//!   4-tier `SessionPermissionMode`, approval callback routing, `auth_required` -> `opencode acp --login`,
//!   `TurnCancel` PGID reap).
//! - Devin versioned symlink verification (`uid == euid`, `mode & 0o022 == 0`, SHA-256,
//!   symlink escape rejection) + honest `UnsupportedUpstream` + Cloud `wss://` rejection.

use super::*;
use crate::live::native::{
    devin_acp::{
        self, DEVIN_CLOUD_ACP_URL, DEVIN_UNSUPPORTED_REASON, DevinLocalReadiness,
        DevinVerificationError,
    },
    opencode_acp::{self, OPENCODE_LOGIN_HINT},
};
use c::{SessionPermissionMode as Permission, ToolRiskClass as Risk};
use nix::sys::signal::killpg;
use nix::unistd::Pid;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    process::{Child, Command, Stdio},
    sync::{Mutex, atomic::AtomicUsize},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReviewOutcome {
    Approve,
    Deny,
}

struct OpenCodeBroker {
    _home: tempfile::TempDir,
    host: Mutex<Host>,
    spec: Mutex<Option<OpenSpec>>,
    binding: NativeBinding,
    guard: SecretRedactor,
    review_outcome: ReviewOutcome,
    acquired: AtomicBool,
    launched: AtomicUsize,
    active: AtomicBool,
    reviews: AtomicUsize,
    used: Mutex<std::collections::HashSet<c::ContentDigest>>,
    args: Mutex<Vec<String>>,
    last_exit: Mutex<Option<GroupExit>>,
}

impl NativeHost for OpenCodeBroker {
    fn binding(&self) -> Result<NativeBinding> {
        Ok(self.binding.clone())
    }

    fn redactor(&self) -> &SecretRedactor {
        &self.guard
    }

    fn register(&self, _: &NativeBinding, _: &TurnCancel) -> Result<()> {
        if self.acquired.swap(true, Ordering::AcqRel) {
            return Err(Denied);
        }
        Ok(())
    }

    fn launch(&self, binding: &NativeBinding, mut cmd: Command) -> Result<Child> {
        assert!(self.acquired.load(Ordering::Acquire));
        assert_eq!(cmd.get_current_dir(), Some(binding.root.as_path()));
        *self.args.lock().map_err(|_| Denied)? = cmd
            .get_args()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        self.launched.fetch_add(1, Ordering::Release);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        cmd.spawn().map_err(|_| Unavailable)
    }

    fn open_acp(&self, backend: AcpBackend) -> Result<(Session, Outbound)> {
        let spec = self.spec.lock().map_err(|_| Denied)?.take().ok_or(Denied)?;
        let mut port = self.host.lock().map_err(|_| Denied)?;
        let session = backend.open(spec, &mut *port)?;
        Ok((session, port.queue.pop_front().ok_or(Denied)?))
    }

    fn resume(&self, binding: &NativeBinding, id: &str) -> Result<()> {
        (id == "oc-session-1" && binding == &self.binding)
            .then_some(())
            .ok_or(Denied)
    }

    fn begin_turn(&self, binding: &NativeBinding, _: u64, _: c::ContentDigest) -> Result<()> {
        if self.binding()? != *binding || self.active.swap(true, Ordering::AcqRel) {
            return Err(Denied);
        }
        Ok(())
    }

    fn quiesce(&self, binding: &NativeBinding, _: u64) -> Result<()> {
        if self.binding()? != *binding || !self.active.swap(false, Ordering::AcqRel) {
            return Err(Stale);
        }
        Ok(())
    }

    fn classify(&self, _: &Value) -> Result<(Risk, bool)> {
        Ok((Risk::WorkspaceWrite, false))
    }

    async fn review(&self, call: &NativeCall, _: &Value) -> Result<Option<NativeReceipt>> {
        self.reviews.fetch_add(1, Ordering::AcqRel);
        if self.review_outcome == ReviewOutcome::Deny {
            return Ok(None);
        }
        Ok(Some(NativeReceipt {
            call: call.clone(),
            expires: call.binding.expires,
            authority: NativeAuthority::Human,
        }))
    }

    fn consume(&self, receipt: NativeReceipt) -> Result<()> {
        if receipt.call.binding != self.binding()?
            || receipt.expires <= Instant::now()
            || !self
                .used
                .lock()
                .map_err(|_| Denied)?
                .insert(receipt.call.digest)
        {
            return Err(Denied);
        }
        Ok(())
    }

    fn finish(&self, _: &NativeBinding, exit: Option<GroupExit>, _: bool) {
        self.active.store(false, Ordering::Release);
        if let Ok(mut slot) = self.last_exit.lock() {
            *slot = exit;
        }
        if exit.is_some_and(|e| e.leader_reaped && e.group == Cleanup::Confirmed) {
            self.acquired.store(false, Ordering::Release);
        }
    }
}

fn oc_fixture(
    mode: Permission,
    review_outcome: ReviewOutcome,
    script: &str,
) -> std::result::Result<(Installation, OpenCodeBroker), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().canonicalize()?;
    let bin = home.join(".local/bin");
    let private_home = home.join("private");
    fs::create_dir_all(&bin)?;
    fs::create_dir_all(&private_home)?;
    for p in [&home, &home.join(".local"), &bin, &private_home] {
        fs::set_permissions(p, fs::Permissions::from_mode(0o700))?;
    }
    let path = bin.join("opencode");
    let program = format!("#!/bin/sh\nset -eu\n{script}\n");
    fs::write(&path, &program)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    let binary = c::sha256(program.as_bytes());
    let installation =
        Installation::from_verified_path_with_home("opencode", home, path, binary, None)?;
    let Case { mut host, spec, .. } = setup(
        Transport::Native(installation),
        AcpBackend {
            initialize_id: 1,
            load_session: None,
        },
        true,
        false,
    )?;
    let Some(Transport::Native(installation)) = host.transport.take() else {
        return Err(Denied.into());
    };
    let root = host.dir.path().canonicalize()?;
    let meta = root.metadata()?;
    let binding = NativeBinding {
        linked_roots: vec![],
        account_home_override: None,
        session: spec.fence.token.session_id,
        subject: spec.fence.token.bot_id,
        root,
        identity: (meta.dev(), meta.ino()),
        generation: 1,
        protocol: NativeProtocol::OpenCodeAcp,
        private_home,
        binary,
        requested: mode,
        ancestor: Permission::FullAutonomy,
        organization: Permission::FullAutonomy,
        capability: Permission::FullAutonomy,
        workspace_bound: true,
        ade: None,
        expires: Instant::now() + Duration::from_secs(10),
    };
    let mut guard = SecretRedactor::new();
    guard.register_canary("oc-secret-canary-999");
    Ok((
        installation,
        OpenCodeBroker {
            _home: dir,
            host: Mutex::new(host),
            spec: Mutex::new(Some(spec)),
            binding,
            guard,
            review_outcome,
            acquired: AtomicBool::new(false),
            launched: AtomicUsize::new(0),
            active: AtomicBool::new(false),
            reviews: AtomicUsize::new(0),
            used: Mutex::default(),
            args: Mutex::default(),
            last_exit: Mutex::new(None),
        },
    ))
}

const OC_SCRIPT: &str = r#"
test "$1" = "acp"
test "$2" = "--cwd"
test "$3" = "$PWD"
test "$4" = "--print-logs"
IFS= read -r init_line || exit 61
case "$init_line" in *'"auth":{"terminal":true}'*) ;; *) exit 62 ;; esac
case "$init_line" in *'"fs"'*|*'"terminal":true}'*"fs"*) exit 63 ;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
IFS= read -r open_line || exit 64
case "$open_line" in *'"method":"session/new"'*) ;; *) exit 65 ;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"oc-session-1","modes":{"currentModeId":"plan","availableModes":[{"id":"plan"},{"id":"default"},{"id":"accept-edits"},{"id":"auto"}]}}}'
while IFS= read -r line; do
    case "$line" in
        *'"method":"session/set_mode"'*)
            req_id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
            printf '%s\n' "$line" >> set_modes.log
            printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$req_id"
            ;;
        *'"method":"session/prompt"'*)
            req_id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
            printf '%s\n' '{"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":{"sessionId":"oc-session-1","toolCall":{"kind":"edit","toolCallId":"tc-1","rawInput":{"file":"written.txt"}},"options":[{"kind":"allow_once","optionId":"allow1"},{"kind":"reject_once","optionId":"deny1"}]}}'
            IFS= read -r perm_reply || exit 66
            case "$perm_reply" in
                *'"optionId":"allow1"'*)
                    printf 'approved\n' > written.txt
                    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"oc-session-1","update":{"sessionUpdate":"tool_call_update","toolCallId":"tc-1","status":"completed"}}}'
                    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"oc-session-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"opencode-ok"}}}}'
                    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$req_id"
                    ;;
                *'"optionId":"deny1"'*|*'"outcome":"cancelled"'*)
                    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"refusal"}}\n' "$req_id"
                    ;;
                *) exit 67 ;;
            esac
            ;;
    esac
done
"#;

#[tokio::test]
async fn opencode_acp_zero_port_four_modes_and_approval_routing() -> Check {
    let cases = [
        (
            Permission::ReadOnlyPlan,
            ReviewOutcome::Approve,
            "default",
            false,
        ),
        (
            Permission::ControlledApproval,
            ReviewOutcome::Deny,
            "default",
            false,
        ),
        (
            Permission::ControlledApproval,
            ReviewOutcome::Approve,
            "default",
            true,
        ),
        (
            Permission::WorkspaceAuto,
            ReviewOutcome::Approve,
            "default",
            true,
        ),
        (
            Permission::FullAutonomy,
            ReviewOutcome::Approve,
            "default",
            true,
        ),
    ];
    for (mode, outcome, expected_mode_id, expect_write) in cases {
        assert_eq!(
            opencode_acp::mode_id_for_permission(mode, true),
            expected_mode_id
        );
        let (installation, broker) = oc_fixture(mode, outcome, OC_SCRIPT)?;
        let cancel = TurnCancel::default();
        let (tx, rx) = native_mailbox();
        let (req, _steer, mut reply_rx) = NativeTurn::prepare("run opencode".into());
        tx.try_send(req).map_err(|_| Denied)?;
        drop(tx);
        installation
            .serve(&broker, None, rx, cancel.clone())
            .await?;
        clean(&cancel)?;

        let args = broker.args.lock().map_err(|_| Denied)?;
        assert_eq!(
            args.as_slice(),
            [
                "acp".to_owned(),
                "--cwd".to_owned(),
                broker.binding.root.display().to_string(),
                "--print-logs".to_owned(),
            ]
        );
        assert!(
            args.iter()
                .all(|a| !a.contains("port") && !a.contains("127.0.0.1"))
        );

        let reply = reply_rx.try_recv().map_err(|_| Stale)?;
        assert_eq!(reply.native_id, "oc-session-1");
        assert_eq!(
            broker.binding.root.join("written.txt").exists(),
            expect_write
        );
        if mode == Permission::ReadOnlyPlan {
            assert_eq!(broker.reviews.load(Ordering::Acquire), 0);
            let log = fs::read_to_string(broker.binding.root.join("set_modes.log"))?;
            assert!(log.contains("\"modeId\":\"default\""));
        } else if mode == Permission::ControlledApproval && outcome == ReviewOutcome::Deny {
            assert_eq!(broker.reviews.load(Ordering::Acquire), 1);
            assert!(reply.text.contains("rejected"));
        } else {
            assert_eq!(reply.text, "opencode-ok");
            assert_eq!(broker.reviews.load(Ordering::Acquire), 1);
        }
        {
            let log = fs::read_to_string(broker.binding.root.join("set_modes.log"))?;
            assert!(log.contains(&format!("\"modeId\":\"{expected_mode_id}\"")));
        }
    }
    Ok(())
}

#[tokio::test]
async fn opencode_acp_auth_required_maps_to_login_hint_and_redacts() -> Check {
    let mut red = SecretRedactor::new();
    red.register_canary("oc-secret-canary-999");

    // 1. JSON-RPC error `data.code = auth_required` maps to `opencode acp --login` with redaction.
    let err_frame = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "error": {
            "code": -32001,
            "message": "auth_required: failed token oc-secret-canary-999",
            "data": { "code": "auth_required", "authMethods": [{"id": "terminal"}] }
        }
    });
    let ch = opencode_acp::inspect_auth_required(&err_frame, &red).ok_or("expected challenge")?;
    assert_eq!(ch.login_hint, OPENCODE_LOGIN_HINT);
    assert_eq!(ch.method_ids, vec!["terminal".to_owned()]);
    assert!(!ch.detail.contains("oc-secret-canary-999"));

    // 2. Result `authRequired: true` also maps cleanly.
    let res_frame = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": { "authRequired": true, "authMethods": [{"id": "oauth"}] }
    });
    let ch2 = opencode_acp::inspect_auth_required(&res_frame, &red).ok_or("expected challenge2")?;
    assert_eq!(ch2.login_hint, OPENCODE_LOGIN_HINT);
    assert_eq!(ch2.method_ids, vec!["oauth".to_owned()]);

    // 3. Live handshake receiving `auth_required` fails with `Unavailable` and cleans up PGID.
    let script = r#"
IFS= read -r _ || exit 61
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r _ || exit 62
printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32001,"message":"authentication required","data":{"code":"auth_required"}}}'
IFS= read -r _ || true
"#;
    let (installation, broker) = oc_fixture(
        Permission::ControlledApproval,
        ReviewOutcome::Approve,
        script,
    )?;
    let cancel = TurnCancel::default();
    let (tx, rx) = native_mailbox();
    let (req, _, _) = NativeTurn::prepare("hi".into());
    tx.try_send(req).map_err(|_| Denied)?;
    drop(tx);
    let err = match installation.serve(&broker, None, rx, cancel.clone()).await {
        Err(e) => e,
        Ok(()) => return Err("auth_required must fail closed".into()),
    };
    assert_eq!(err, Unavailable);
    clean(&cancel)?;
    Ok(())
}

#[tokio::test]
async fn opencode_acp_turn_cancel_reaps_process_group() -> Check {
    let script = r#"
printf '%s\n' "$$" > leader.pid
sleep 30 &
IFS= read -r _ || exit 0
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r _ || exit 0
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"oc-session-1"}}'
IFS= read -r _ || exit 0
printf '%s\n' 'ready' > prompt.seen
sleep 30
"#;
    let (installation, broker) = oc_fixture(
        Permission::ControlledApproval,
        ReviewOutcome::Approve,
        script,
    )?;
    let cancel = TurnCancel::default();
    let (tx, rx) = native_mailbox();
    let (req, _, _) = NativeTurn::prepare("hang".into());
    tx.try_send(req).map_err(|_| Denied)?;
    let root = broker.binding.root.clone();
    let cancel_bg = cancel.clone();
    let trigger = tokio::spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !root.join("prompt.seen").exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel_bg.cancel();
    });
    let res = installation.serve(&broker, None, rx, cancel.clone()).await;
    let _ = trigger.await;
    drop(tx);
    assert!(res.is_err());
    clean(&cancel)?;
    let exit = broker
        .last_exit
        .lock()
        .map_err(|_| Denied)?
        .ok_or("expected GroupExit")?;
    assert!(exit.leader_reaped);
    assert_eq!(exit.group, Cleanup::Confirmed);
    let pid_text = fs::read_to_string(broker.binding.root.join("leader.pid"))?;
    let pgid = Pid::from_raw(pid_text.trim().parse::<i32>()?);
    assert_eq!(killpg(pgid, None), Err(nix::errno::Errno::ESRCH));
    Ok(())
}

#[test]
fn devin_versioned_symlink_verification_and_honest_unsupported_upstream() -> Check {
    // 1. Cloud WebSocket URL MUST be strictly rejected from local Worktrees.
    assert_eq!(
        devin_acp::reject_cloud_endpoint(DEVIN_CLOUD_ACP_URL),
        Err(DevinVerificationError::CloudEndpointForbidden)
    );
    assert_eq!(
        devin_acp::reject_cloud_endpoint("https://api.devin.ai/acp"),
        Err(DevinVerificationError::CloudEndpointForbidden)
    );
    assert_eq!(devin_acp::deny_local_launch(), Denied);

    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    for rel in [
        "",
        ".local",
        ".local/bin",
        ".local/share",
        ".local/share/devin",
        ".local/share/devin/cli",
        ".local/share/devin/cli/_versions",
        ".local/share/devin/cli/_versions/0.5.0",
        ".local/share/devin/cli/_versions/0.5.0/bin",
    ] {
        let p = if rel.is_empty() {
            home.clone()
        } else {
            home.join(rel)
        };
        fs::create_dir_all(&p)?;
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    }

    // 2. Absent -> InstallRequired.
    assert_eq!(
        devin_acp::assess_local_readiness(&home, None),
        DevinLocalReadiness::InstallRequired
    );

    // 3. Valid versioned symlink -> verifies SHA-256 + version, STILL projects UnsupportedUpstream!
    let target = home.join(".local/share/devin/cli/_versions/0.5.0/bin/devin");
    let body = b"#!/bin/sh\necho devin 0.5.0\n";
    fs::write(&target, body)?;
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700))?;
    let expected = c::sha256(body);
    let link = home.join(".local/bin/devin");
    symlink(&target, &link)?;

    let verified = devin_acp::verify_versioned_symlink(&home, Some(expected))
        .map_err(|e| format!("expected valid symlink: {e:?}"))?;
    assert_eq!(verified.version, "0.5.0");
    assert_eq!(verified.sha256, expected);
    assert_eq!(
        devin_acp::assess_local_readiness(&home, Some(expected)),
        DevinLocalReadiness::UnsupportedUpstream {
            reason: DEVIN_UNSUPPORTED_REASON.to_owned(),
        }
    );

    // 4. SHA-256 mismatch fails closed.
    let wrong = c::sha256(b"tampered");
    assert_eq!(
        devin_acp::verify_versioned_symlink(&home, Some(wrong)),
        Err(DevinVerificationError::HashMismatch)
    );

    // 5. Group/world-writable parent directory fails closed.
    let ver_dir = home.join(".local/share/devin/cli/_versions/0.5.0/bin");
    fs::set_permissions(&ver_dir, fs::Permissions::from_mode(0o777))?;
    assert_eq!(
        devin_acp::verify_versioned_symlink(&home, None),
        Err(DevinVerificationError::UnsafeParentPermissions)
    );
    fs::set_permissions(&ver_dir, fs::Permissions::from_mode(0o700))?;

    // 6. Symlink escape outside `_versions/<ver>/bin/devin` fails closed.
    let outside = home.join("rogue-devin");
    fs::write(&outside, body)?;
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o700))?;
    fs::remove_file(&link)?;
    symlink(&outside, &link)?;
    assert_eq!(
        devin_acp::verify_versioned_symlink(&home, None),
        Err(DevinVerificationError::SymlinkEscape)
    );
    Ok(())
}

#[tokio::test]
async fn v42_opencode_image_requires_positive_initialize() -> Check {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let data: &[u8] = &[255, 216, 255, 224, 0, 255, 217];
    let file = root.join(format!("{}.jpg", c::sha256(data)));
    fs::write(&file, data)?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o400))?;
    let script=OC_SCRIPT.replace(r#""loadSession":true"#,r#""loadSession":true,"promptCapabilities":{"image":true}"#)
        .replace(r#"*'"method":"session/prompt"'*)"#,r#"*'"method":"session/prompt"'*)
            case "$line" in *'/9j/4AD/2Q=='*'"mimeType":"image/jpeg"'*|*'"mimeType":"image/jpeg"'*'/9j/4AD/2Q=='*) ;; *) exit 71;; esac"#);
    for (body, expected) in [(script.as_str(), true), (OC_SCRIPT, false)] {
        let (installation, broker) =
            oc_fixture(Permission::WorkspaceAuto, ReviewOutcome::Approve, body)?;
        let (tx, rx) = native_mailbox();
        let (mut req, _steer, mut done) = NativeTurn::prepare("inspect".into());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o500))?;
        req.attach_image(&root, "image/jpeg", data)?;
        let support = req.image_support();
        tx.try_send(req).map_err(|_| Denied)?;
        drop(tx);
        let cancel = TurnCancel::default();
        let result = installation.serve(&broker, None, rx, cancel.clone()).await;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        clean(&cancel)?;
        assert_eq!(support.get(), Some(&expected));
        if expected {
            result?;
            assert_eq!(done.try_recv()?.text, "opencode-ok");
        } else {
            assert_eq!(result, Err(AgentError::UnsupportedAttachment));
            assert_eq!(broker.reviews.load(Ordering::Acquire), 0);
        }
    }
    Ok(())
}
