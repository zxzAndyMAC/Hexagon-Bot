use super::*;
use crate::live::github_http::{GitHubHttpTransport, GitHubQuotas};
use NativeProtocol::*;
use c::{
    SessionPermissionMode as Permission, ToolRiskClass as Risk,
    scm_worktree::{AccountScope, RequestPriority::BackgroundPoll},
};
use std::{
    fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    process::{Child, Command},
    sync::{Mutex, atomic::AtomicUsize},
};
use tokio::sync::mpsc;

const ENGINES: [NativeProtocol; 4] = [CodexAppServer, ClaudeStream, GeminiAcp, AgyAcp];
const MODES: [Permission; 4] = [
    Permission::ReadOnlyPlan,
    Permission::ControlledApproval,
    Permission::WorkspaceAuto,
    Permission::FullAutonomy,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Response {
    Human,
    Deny,
    Expired,
    Changed,
    Auto,
    Downgrade,
    Wait,
    MissingBridge,
}

struct Broker {
    _home: tempfile::TempDir,
    host: Mutex<Host>,
    spec: Mutex<Option<OpenSpec>>,
    binding: NativeBinding,
    guard: SecretRedactor,
    classify_risk: Risk,
    response: Response,
    acquired: AtomicBool,
    revoked: AtomicBool,
    launched: AtomicUsize,
    active: AtomicBool,
    reviews: AtomicUsize,
    used: Mutex<std::collections::HashSet<c::ContentDigest>>,
    waiting: Notify,
    unresolved: AtomicBool,
    driver_error: Mutex<Option<AgentError>>,
    args: Mutex<Vec<String>>,
}

impl NativeHost for Broker {
    fn on_driver_error(&self, error: AgentError) {
        *self.driver_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(error);
    }
    fn binding(&self) -> Result<NativeBinding> {
        let mut binding = self.binding.clone();
        if self.revoked.load(Ordering::Acquire) {
            binding.generation += 1;
            binding.requested = Permission::ReadOnlyPlan;
        }
        Ok(binding)
    }

    fn redactor(&self) -> &SecretRedactor {
        &self.guard
    }

    fn register(&self, _: &NativeBinding, _: &TurnCancel) -> Result<()> {
        if self.response == Response::MissingBridge || self.acquired.swap(true, Ordering::AcqRel) {
            return Err(Denied);
        }
        Ok(())
    }

    fn launch(&self, binding: &NativeBinding, mut cmd: Command) -> Result<Child> {
        assert!(self.acquired.load(Ordering::Acquire));
        assert_eq!(cmd.get_current_dir(), Some(binding.root.as_path()));
        assert!(cmd.get_envs().all(|(name, _)| matches!(
            name.to_str(),
            Some("HOME" | "TMPDIR" | "PATH" | "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC")
        )));
        let home = self._home.path().canonicalize().map_err(|_| Denied)?;
        assert!(
            cmd.get_envs()
                .any(|(k, v)| k == "HOME" && v == Some(home.as_os_str()))
        );
        *self.args.lock().map_err(|_| Denied)? = cmd
            .get_args()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        #[cfg(target_os = "macos")]
        {
            use std::{os::unix::process::CommandExt, process::Stdio};
            let mut policy = format!(
                "(version 1)(allow default)(deny network*)(deny file-write*)(allow file-write* (literal \"{}/pid\"))",
                binding.private_home.display()
            );
            if binding.mode() != Permission::ReadOnlyPlan {
                policy.push_str(&format!(
                    "(allow file-write* (literal \"{}/approved\"))",
                    binding.root.display()
                ));
            }
            // These fixtures are shell scripts. Invoke their exact interpreter inside
            // the sandbox so macOS startup of a new executable cannot eat the review TTL.
            let script = fs::read(cmd.get_program()).map_err(|_| Denied)?;
            assert!(script.starts_with(b"#!/bin/sh\n"));
            assert_eq!(c::sha256(&script), binding.binary);
            let mut confined = Command::new("/usr/bin/sandbox-exec");
            confined
                .arg("-p")
                .arg(policy)
                .arg("/bin/sh")
                .arg(cmd.get_program())
                .args(cmd.get_args())
                .env_clear()
                .envs(cmd.get_envs().filter_map(|(k, v)| v.map(|x| (k, x))))
                .current_dir(&binding.root)
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            cmd = confined;
        }
        self.launched.fetch_add(1, Ordering::Release);
        cmd.spawn().map_err(|_| Unavailable)
    }

    fn open_acp(&self, backend: AcpBackend) -> Result<(Session, Outbound)> {
        let spec = self.spec.lock().map_err(|_| Denied)?.take().ok_or(Denied)?;
        let mut port = self.host.lock().map_err(|_| Denied)?;
        let session = backend.open(spec, &mut *port)?;
        Ok((session, port.queue.pop_front().ok_or(Denied)?))
    }

    fn resume(&self, binding: &NativeBinding, id: &str) -> Result<()> {
        (id == "bound1" && binding == &self.binding)
            .then_some(())
            .ok_or(Denied)
    }

    fn begin_turn(&self, binding: &NativeBinding, _: u64, prompt: c::ContentDigest) -> Result<()> {
        if self.binding()? != *binding
            || prompt != c::sha256(b"go")
            || self.active.swap(true, Ordering::AcqRel)
        {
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
        Ok((self.classify_risk, false))
    }

    async fn review(&self, call: &NativeCall, _: &Value) -> Result<Option<NativeReceipt>> {
        self.reviews.fetch_add(1, Ordering::AcqRel);
        let mut receipt = NativeReceipt {
            call: call.clone(),
            expires: call.binding.expires,
            authority: NativeAuthority::Human,
        };
        match self.response {
            Response::Deny => return Ok(None),
            Response::Expired => receipt.expires = Instant::now(),
            Response::Changed => receipt.call.digest = c::sha256(b"other"),
            Response::Auto => receipt.authority = NativeAuthority::Policy,
            Response::Downgrade => self.revoked.store(true, Ordering::Release),
            Response::Wait => {
                self.waiting.notify_one();
                std::future::pending::<()>().await;
            }
            _ => {}
        }
        Ok(Some(receipt))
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

    fn finish(&self, _: &NativeBinding, exit: Option<GroupExit>, unresolved: bool) {
        self.active.store(false, Ordering::Release);
        self.unresolved.store(unresolved, Ordering::Release);
        if exit.is_some_and(|e| e.leader_reaped && e.group == Cleanup::Confirmed) {
            self.acquired.store(false, Ordering::Release);
        }
    }
}

fn fixture(
    protocol: NativeProtocol,
    requested: Permission,
    response: Response,
    script: &str,
) -> std::result::Result<(Installation, Broker), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().canonicalize()?;
    let bin = home.join(".local/bin");
    let private_home = home.join("private");
    fs::create_dir_all(&bin)?;
    fs::create_dir(&private_home)?;
    for path in [&home, &home.join(".local"), &bin, &private_home] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    fs::write(private_home.join("sentinel"), "untouched")?;
    let engine = match protocol {
        CodexAppServer | LegacyCodex => "codex",
        GeminiAcp => "gemini",
        ClaudeStream => "claude",
        AgyAcp => "agy",
        OpenCodeAcp => "opencode",
    };
    let path = bin.join(engine);
    let program = format!("#!/bin/sh\nset -eu\n{script}\n");
    fs::write(&path, &program)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    let binary = c::sha256(program.as_bytes());
    let installation =
        Installation::from_verified_path_with_home(engine, home, path, binary, None)?;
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
    fs::write(root.join("source.rs"), "sourceOK\n")?;
    let meta = root.metadata()?;
    let binding = NativeBinding {
        linked_roots: vec![],
        account_home_override: None,
        session: spec.fence.token.session_id,
        subject: spec.fence.token.bot_id,
        root,
        identity: (meta.dev(), meta.ino()),
        generation: 1,
        protocol,
        private_home,
        binary,
        requested,
        ancestor: Permission::FullAutonomy,
        organization: Permission::FullAutonomy,
        capability: Permission::FullAutonomy,
        workspace_bound: true,
        ade: None,
        expires: Instant::now() + Duration::from_secs(10),
    };
    let mut guard = SecretRedactor::new();
    guard.register_canary("fixture-marker");
    Ok((
        installation,
        Broker {
            _home: dir,
            host: Mutex::new(host),
            spec: Mutex::new(Some(spec)),
            binding,
            guard,
            classify_risk: Risk::WorkspaceWrite,
            response,
            acquired: AtomicBool::new(false),
            revoked: AtomicBool::new(false),
            active: AtomicBool::new(false),
            launched: AtomicUsize::new(0),
            reviews: AtomicUsize::new(0),
            used: Mutex::default(),
            waiting: Notify::new(),
            unresolved: AtomicBool::new(false),
            driver_error: Mutex::new(None),
            args: Mutex::default(),
        },
    ))
}

// Read real source and change a real file only after a positive protocol response.
const START: &str = r#"
read -r src < source.rs
test "$src" = sourceOK
recv() { IFS= read -r row || exit 0; case "$row" in *"$1"*) ;; *) exit 71 ;; esac; }
emit() { printf '%s\n' "$1"; }
effect() {
    IFS= read -r answer || exit 72
    case "$answer" in
        *'"decision":"accept"'*|*'"behavior":"allow"'*|*'"optionId":"once"'*) echo ok >> approved ;;
        *'"decision":"decline"'*|*'"behavior":"deny"'*|*'"outcome":"cancelled"'*) ;;
        *) exit 73 ;;
    esac
}
i=1
"#;

const CODEX: &str = r#"
test "$1" = app-server
recv initialize
emit '{"id":1,"result":{"userAgent":"test"}}'
recv initialized
recv THREAD
case "$row" in *'"approvalsReviewer":"user"'*) ;; *) exit 79 ;; esac
emit '{"id":2,"result":{"approvalsReviewer":"user","approvalPolicy":"POLICY","thread":{"id":"bound1"},"sandbox":SANDBOX_ECHO}}'
while :; do
    recv turn/start
    case "$row" in *'"approvalsReviewer":"user"'*) ;; *) exit 79 ;; esac
    case "$row" in *'POLICY'*) ;; *) exit 74 ;; esac
    case "$row" in *'SANDBOX'*) ;; *) exit 75 ;; esac
    case "$row" in *workspaceWrite*) case "$row" in *'"writableRoots":[]'*) ;; *) exit 76 ;; esac ;; esac
    emit '{"id":'"$((i*2+1))"',"result":{"turn":{"id":"t"}}}'
    if [ "$i" = 1 ]; then
        recv turn/steer
        case "$row" in *'"expectedTurnId":"t"'*) ;; *) exit 77 ;; esac
        emit '{"id":4,"result":{"turnId":"t"}}'
    fi
    emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"t","item":{"id":"file","type":"fileChange","changes":[{"path":"approved","diff":"+ok"}]}}}'
    emit '{"method":"item/fileChange/requestApproval","id":"req'"$i"'","params":{"threadId":"bound1","turnId":"t","itemId":"file"}}'
    effect
    emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","delta":"sourceOK 0123456789abcdef0123"}}'
    emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","delta":"\u001b[31m456789abcdef01234567 done"}}'
    emit '{"method":"turn/completed","params":{"threadId":"bound1","turn":{"id":"t","status":"completed"}}}'
    i=$((i+1))
done
"#;

const CLAUDE: &str = r#"
while :; do
    recv '"type":"user"'
    emit '{"type":"system","subtype":"init","session_id":"bound1"}'
    emit '{"type":"control_request","request_id":"req'"$i"'","request":{"subtype":"can_use_tool","tool_name":"Edit","input":{"file_path":"approved"}}}'
    effect
    emit '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"sourceOK 0123456789abcdef0123"}}}'
    emit '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"\u001b[0m456789abcdef01234567 done"}}}'
    emit '{"type":"result","subtype":"success","is_error":false,"session_id":"bound1","result":"unused"}'
    i=$((i+1))
done
"#;

const ACP: &str = r#"
recv initialize
emit '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
recv THREAD
case "$row" in *'"cwd":"'"$PWD"'"'*) ;; *) exit 78 ;; esac
emit '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"bound1","modes":{"currentModeId":"CURRENT"}}}'
while :; do
    recv session/prompt
    emit '{"jsonrpc":"2.0","id":"req'"$i"'","method":"session/request_permission","params":{"sessionId":"bound1","toolCall":{"kind":"edit","toolCallId":"update'"$i"'","rawInput":{"file":"approved"}},"options":[{"kind":"allow_always","optionId":"never"},{"kind":"allow_once","optionId":"once"}]}}'
    effect
    emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"bound1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"sourceOK 0123456789abcdef0123"}}}}'
    emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"bound1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"\u001b[0m456789abcdef01234567 done"}}}}'
    emit '{"jsonrpc":"2.0","id":'"$((i+2))"',"result":{"stopReason":"end_turn"}}'
    i=$((i+1))
done
"#;

fn script(protocol: NativeProtocol, mode: Permission, resume: bool) -> String {
    let body = match protocol {
        CodexAppServer => CODEX
            .replace(
                "THREAD",
                if resume {
                    "thread/resume"
                } else {
                    "thread/start"
                },
            )
            .replace("POLICY", match mode {
                Permission::ReadOnlyPlan => "on-request",
                Permission::FullAutonomy => "never",
                _ => "untrusted",
            })
            .replace("SANDBOX_ECHO",if mode==Permission::ReadOnlyPlan {r#"{"type":"readOnly","networkAccess":false}"#}else{r#"{"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true}"#})
            .replace(
                "SANDBOX",
                if mode == Permission::ReadOnlyPlan {
                    "readOnly"
                } else {
                    "workspaceWrite"
                },
            ),
        ClaudeStream => CLAUDE.into(),
        GeminiAcp | AgyAcp | OpenCodeAcp => ACP.replace("CURRENT", if mode==Permission::ReadOnlyPlan && protocol==OpenCodeAcp {"plan"}else{"default"}).replace(
            "THREAD",
            if resume {
                "session/load"
            } else {
                "session/new"
            },
        ),
        LegacyCodex => String::new(),
    };
    let probe = if cfg!(target_os = "macos") {
        r#"
if (echo changed > source.rs); then exit 91; fi
if (echo changed > "$HOME/sentinel"); then exit 92; fi
"#
    } else {
        ""
    };
    format!("{START}\n{probe}\n{body}")
}

fn turn(steer: bool) -> Result<(NativeTurn, NativeResult)> {
    let (request, sender, reply) = NativeTurn::prepare("go".into());
    if steer {
        sender
            .try_send(SteerPayload {
                steer_id: "s".into(),
                text: "change".into(),
            })
            .map_err(|_| Denied)?;
    }
    Ok((request, reply))
}

fn unchanged(broker: &Broker) -> Check {
    let b = &broker.binding;
    assert_eq!(fs::read(b.root.join("source.rs"))?, b"sourceOK\n");
    assert_eq!(fs::read(b.private_home.join("sentinel"))?, b"untouched");
    assert_eq!(b.root.read_dir()?.count(), 1);
    assert!(broker.used.lock().map_err(|_| Denied)?.is_empty());
    Ok(())
}

async fn exchange(
    installation: Installation,
    host: &Broker,
    resume: Option<&str>,
    count: usize,
) -> Result<Vec<NativeReply>> {
    let cancel = TurnCancel::default();
    let (tx, rx) = native_mailbox();
    let mut replies = Vec::new();
    for i in 0..count {
        let (request, done) = turn(host.binding.protocol == CodexAppServer && i == 0)?;
        tx.try_send(request).map_err(|_| Denied)?;
        replies.push(done);
    }
    drop(tx);
    let result = installation.serve(host, resume, rx, cancel.clone()).await;
    if host.launched.load(Ordering::Acquire) != 0 {
        assert!(!host.acquired.load(Ordering::Acquire));
        assert!(!host.active.load(Ordering::Acquire));
        clean(&cancel).map_err(|_| Unavailable)?;
    }
    result?;
    replies
        .into_iter()
        .map(|mut r| r.try_recv().map_err(|_| Stale))
        .collect()
}

#[test]
fn ceilings_narrow_without_escalating_on_switch_or_fallback() -> Check {
    let (_, mut broker) = fixture(ClaudeStream, MODES[3], Response::Human, "")?;
    let b = &mut broker.binding;
    for engine in ENGINES.into_iter().chain([LegacyCodex]) {
        b.protocol = engine;
        for requested in MODES {
            b.requested = requested;
            for ancestor in MODES {
                b.ancestor = ancestor;
                for organization in MODES {
                    b.organization = organization;
                    for cap in MODES {
                        b.capability = cap;
                        let effective = if engine == LegacyCodex {
                            MODES[0]
                        } else {
                            requested.min(ancestor).min(organization).min(cap)
                        };
                        assert_eq!(b.mode(), effective);
                    }
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn four_engines_four_modes_keep_one_process_for_two_turns() -> Check {
    for engine in ENGINES {
        for mode in MODES {
            let resume = mode == Permission::ControlledApproval;
            let response = if mode == Permission::WorkspaceAuto {
                Response::Auto
            } else {
                Response::Human
            };
            let (installation, host) =
                fixture(engine, mode, response, &script(engine, mode, resume))?;
            let replies = exchange(installation, &host, resume.then_some("bound1"), 2).await?;
            assert_eq!(host.launched.load(Ordering::Acquire), 1);
            assert!(!host.unresolved.load(Ordering::Acquire));
            assert_eq!(replies.len(), 2);
            for reply in &replies {
                assert_eq!(reply.native_id, "bound1");
                assert_eq!(reply.text, "sourceOK [REDACTED] done");
            }
            if engine == CodexAppServer {
                assert_eq!(
                    replies[0].steering,
                    vec![("s".into(), SteerDisposition::Injected)]
                );
            }
            let args = host.args.lock().map_err(|_| Denied)?;
            if engine == CodexAppServer {
                for key in [
                    "exclude_tmpdir_env_var=true",
                    "exclude_slash_tmp=true",
                    "network_access=false",
                ] {
                    let flag = format!("sandbox_workspace_write.{key}");
                    assert_eq!(
                        args.windows(2).any(|w| w[0] == "--config" && w[1] == flag),
                        mode > MODES[0]
                    );
                }
            }
            if engine == ClaudeStream {
                assert!(
                    args.iter()
                        .all(|v| !v.is_empty() && v != "--no-session-persistence")
                );
                assert!(args.iter().any(|v| v == "--strict-mcp-config"));
                assert_eq!(args.windows(2).any(|w| w == ["--resume", "bound1"]), resume);
                assert_eq!(args.iter().any(|v| v == "Read,Grep,Glob"), mode == MODES[0]);
            }
            if engine == GeminiAcp {
                assert!(args.iter().any(|v| v == "--acp"));
            }
            if mode == MODES[0] {
                assert_eq!(host.reviews.load(Ordering::Acquire), 0);
                unchanged(&host)?;
            } else {
                assert_eq!(host.reviews.load(Ordering::Acquire), 2);
                assert_eq!(host.used.lock().map_err(|_| Denied)?.len(), 2);
                assert_eq!(fs::read(host.binding.root.join("approved"))?, b"ok\nok\n");
                assert_eq!(
                    fs::read(host.binding.private_home.join("sentinel"))?,
                    b"untouched"
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn stale_resume_missing_bridge_refusal_and_late_approval_have_no_effect() -> Check {
    for engine in ENGINES {
        // Exercise both the native L1 callback and a higher-mode action,
        // so expired, changed and revoked decisions still exercise receipt consumption.
        let mode = if engine == CodexAppServer {
            Permission::WorkspaceAuto
        } else {
            Permission::ControlledApproval
        };
        let program = script(engine, mode, false);
        for decision in [
            Response::Deny,
            Response::Expired,
            Response::Changed,
            Response::Auto,
            Response::Downgrade,
            Response::MissingBridge,
        ] {
            let invalid_receipt = matches!(
                decision,
                Response::Expired | Response::Changed | Response::Auto
            );
            let check_rejected = |host: &Broker| -> Check {
                assert!(host.unresolved.load(Ordering::Acquire));
                assert_eq!(*host.driver_error.lock().map_err(|_| Denied)?, Some(Stale));
                unchanged(host)
            };
            if engine == CodexAppServer {
                let controlled = Permission::ControlledApproval;
                let (installation, host) = fixture(
                    engine,
                    controlled,
                    decision,
                    &script(engine, controlled, false),
                )?;
                let result = exchange(installation, &host, None, 1).await;
                if decision == Response::MissingBridge {
                    assert_eq!(result.err(), Some(Denied));
                    assert_eq!(host.launched.load(Ordering::Acquire), 0);
                    assert_eq!(host.reviews.load(Ordering::Acquire), 0);
                } else {
                    if invalid_receipt {
                        assert_eq!(result.err(), Some(AgentError::UnknownWrite));
                        check_rejected(&host)?;
                    } else if decision == Response::Downgrade {
                        assert_eq!(result.err(), Some(AgentError::UnknownWrite));
                    } else {
                        assert_eq!(result?.len(), 1);
                    }
                    assert_eq!(host.reviews.load(Ordering::Acquire), 1);
                }
                unchanged(&host)?;
            }
            let (installation, mut host) = fixture(engine, mode, decision, &program)?;
            if engine == CodexAppServer {
                host.classify_risk = Risk::ExternalSideEffect;
            }
            let r = exchange(installation, &host, None, 1).await;
            match decision {
                Response::MissingBridge => {
                    assert_eq!(r.err(), Some(Denied));
                    assert_eq!(host.launched.load(Ordering::Acquire), 0);
                }
                Response::Downgrade => {
                    assert_eq!(r.err(), Some(AgentError::UnknownWrite));
                    assert!(host.unresolved.load(Ordering::Acquire));
                }
                _ if invalid_receipt => {
                    assert_eq!(r.err(), Some(AgentError::UnknownWrite));
                    check_rejected(&host)?;
                }
                _ => assert_eq!(r?.len(), 1),
            }
            unchanged(&host)?;
        }
        let (installation, host) = fixture(engine, mode, Response::Human, &program)?;
        assert_eq!(
            exchange(installation, &host, Some("foreign"), 1)
                .await
                .err(),
            Some(Denied)
        );
        assert_eq!(host.launched.load(Ordering::Acquire), 0);
        unchanged(&host)?;
    }
    Ok(())
}

#[tokio::test]
async fn cancellation_during_review_and_exited_leader_reap_descendants() -> Check {
    for exit in [false, true] {
        let child = "sleep 30 &\necho $! > \"$TMPDIR/pid\"\n";
        let program = if exit {
            format!("{child}read -r row\nexit 1")
        } else {
            format!("{child}{START}{CLAUDE}")
        };
        let (installation, host) = fixture(ClaudeStream, MODES[1], Response::Wait, &program)?;
        let cancel = TurnCancel::default();
        let (tx, rx) = mpsc::channel(1);
        let (request, mut reply) = turn(false)?;
        tx.try_send(request).map_err(|_| Denied)?;
        let stop = async {
            if !exit {
                tokio::time::timeout(Duration::from_secs(3), host.waiting.notified()).await?;
                cancel.cancel();
                cancel.cancel();
            }
            Ok::<_, tokio::time::error::Elapsed>(())
        };
        let (run, stopped) =
            tokio::join!(installation.serve(&host, None, rx, cancel.clone()), stop);
        stopped?;
        assert_eq!(run, Err(AgentError::UnknownWrite));
        assert!(reply.try_recv().is_err());
        assert!(host.unresolved.load(Ordering::Acquire));
        clean(&cancel)?;
        let pid = fs::read_to_string(host.binding.private_home.join("pid"))?;
        let id = nix::unistd::Pid::from_raw(pid.trim().parse()?);
        assert_eq!(
            nix::sys::signal::kill(id, None),
            Err(nix::errno::Errno::ESRCH)
        );
        unchanged(&host)?;
    }
    Ok(())
}

const PATH: &str = "/repos/a/b/pulls?page=1";

fn github(
    account: &str,
    addr: std::net::SocketAddr,
) -> Result<(GitHubHttpTransport, Arc<GitHubQuotas>, AccountScope)> {
    let scope = AccountScope::new("api.github.com", account).map_err(|_| Denied)?;
    let quotas = Arc::new(GitHubQuotas::default());
    let mut client = GitHubHttpTransport::bind(
        scope.clone(),
        None,
        Zeroizing::new("synthetic-only".into()),
        quotas.clone(),
    )?;
    client.loopback(addr)?;
    Ok((client, quotas, scope))
}

async fn github_server(
    listener: &TcpListener,
    status: u16,
    headers: &str,
    body: &str,
) -> io::Result<String> {
    let (mut sock, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept()).await??;
    let mut bytes = Vec::new();
    let mut buf = [0; 2048];
    while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = sock.read(&mut buf).await?;
        if n == 0 || bytes.len() > 8192 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let req = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
    assert!(req.contains("authorization: bearer synthetic-only\r\n"));
    sock.write_all(format!(
        "HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
        body.len()
    ).as_bytes()).await?;
    Ok(req)
}

#[test]
fn domain_registration_uses_canonical_https_only() -> Check {
    for (host, enterprise, ok) in [
        ("github.com", None, true),
        ("api.github.com", None, true),
        ("github.com.evil.test", None, false),
        ("ghe.test", Some("ghe.test"), true),
        ("ghe.test", Some("other.test"), false),
        ("127.0.0.1", Some("127.0.0.1"), false),
        ("ghe.test@other.test", Some("ghe.test@other.test"), false),
        ("local.test:9443", Some("local.test:9443"), false),
    ] {
        let scope = AccountScope::new(host, "acct")?;
        let q = Arc::new(GitHubQuotas::default());
        let r = GitHubHttpTransport::bind(
            scope,
            enterprise,
            Zeroizing::new("synthetic-only".into()),
            q,
        );
        assert_eq!(r.is_ok(), ok);
    }
    Ok(())
}

#[tokio::test]
async fn authenticated_304_restores_reservation_and_preserves_secondary_backoff() -> Check {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (gh, quotas, account) = github("a", listener.local_addr()?)?;
    let (other, _, _) = github("b", listener.local_addr()?)?;
    let headers = "ETag: \"v1\"\r\nX-RateLimit-Limit: 100\r\nX-RateLimit-Remaining: 11\r\nX-RateLimit-Reset: 9999999999\r\n";
    let (reply, request) = tokio::join!(
        gh.send(PATH, None, None, BackgroundPoll),
        github_server(&listener, 200, headers, "[]")
    );
    assert!(!request?.contains("if-none-match"));
    let tag = reply?.etag.ok_or(Denied)?;
    for (client, path) in [(&other, PATH), (&gh, "/repos/a/b/pulls?page=2")] {
        assert_eq!(
            client
                .send(path, None, Some(&tag), BackgroundPoll)
                .await
                .err(),
            Some(Denied)
        );
    }
    let (reply, request) = tokio::join!(
        gh.send(PATH, None, Some(&tag), BackgroundPoll),
        github_server(&listener, 304, "ETag: \"v1\"\r\nRetry-After: 120\r\n", "")
    );
    assert!(request?.contains("if-none-match: \"v1\""));
    let response = reply?;
    assert_eq!(response.status, 304);
    assert!(response.etag.is_none() && response.body.is_empty() && !response.next_page);
    assert_eq!(
        quotas
            .core
            .lock()
            .await
            .gate
            .snapshot(&account)
            .ok_or(Denied)?
            .remaining,
        11
    );
    assert_eq!(
        gh.send(PATH, None, Some(&tag), BackgroundPoll).await.err(),
        Some(AgentError::Budget)
    );
    let (reply, request) = tokio::join!(
        other.send(PATH, None, None, BackgroundPoll),
        github_server(&listener, 200, "", "[]")
    );
    assert_eq!(reply?.body, b"[]");
    assert!(!request?.contains("if-none-match"));
    let (reply, request) = tokio::join!(
        gh.send("/graphql", Some("{}".into()), None, BackgroundPoll),
        github_server(&listener, 200, "", "{}")
    );
    assert_eq!(reply?.body, b"{}");
    assert!(request?.starts_with("post /graphql "));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn concurrent_pollers_leave_the_interactive_reserve_intact() -> Check {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (gh, quotas, account) = github("a", listener.local_addr()?)?;
    quotas.core.lock().await.gate.record_server_quota(
        account.clone(),
        100,
        11,
        LogicalTime::new(9_999_999_999),
        LogicalTime::new(1),
    );
    let (a, b, req) = tokio::join!(
        gh.send(PATH, None, None, BackgroundPoll),
        gh.send(PATH, None, None, BackgroundPoll),
        github_server(&listener, 200, "", "[]")
    );
    req?;
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(
        gh.send(PATH, None, None, BackgroundPoll).await.err(),
        Some(AgentError::Budget)
    );
    assert_eq!(
        quotas
            .core
            .lock()
            .await
            .gate
            .snapshot(&account)
            .ok_or(Denied)?
            .remaining,
        10
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn rate_limit_redirect_and_echo_fail_closed_without_followup_traffic() -> Check {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let destination = TcpListener::bind("127.0.0.1:0").await?;
    for (status, headers) in [
        (403, "X-RateLimit-Reset: 9999999999\r\n".to_owned()),
        (429, "Retry-After: 120\r\n".to_owned()),
        (
            302,
            format!("Location: http://{}/other\r\n", destination.local_addr()?),
        ),
        (200, String::new()),
    ] {
        let (client, _, _) = github("acct", listener.local_addr()?)?;
        for path in [
            "//evil.test/path",
            "/repos/../x",
            "/repos/%2e%2e/secret",
            "https://other.test",
        ] {
            assert_eq!(
                client.send(path, None, None, BackgroundPoll).await.err(),
                Some(Denied)
            );
        }
        let (result, req) = tokio::join!(
            client.send(PATH, None, None, BackgroundPoll),
            github_server(&listener, status, &headers, "synthetic-only")
        );
        req?;
        if matches!(status, 403 | 429) {
            let reply = result?;
            assert_eq!(reply.status, status);
            assert!(reply.body.is_empty());
            assert_eq!(
                client.send(PATH, None, None, BackgroundPoll).await.err(),
                Some(AgentError::Budget)
            );
        } else {
            let error = result.err().ok_or(Denied)?;
            assert_eq!(error, Denied);
            assert!(!format!("{error:?}{error}").contains("synthetic-only"));
        }
    }
    for socket in [&listener, &destination] {
        assert!(
            tokio::time::timeout(Duration::from_millis(50), socket.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn no_spawn_after_root_replacement_or_prelaunch_cancel() -> Check {
    for pre_cancel in [false, true] {
        let (installation, host) = fixture(ClaudeStream, MODES[2], Response::Human, CLAUDE)?;
        let cancel = TurnCancel::default();
        let root = &host.binding.root;
        let moved = host.binding.private_home.join("old-root");
        if pre_cancel {
            cancel.cancel();
        } else {
            fs::rename(root, &moved)?;
            fs::create_dir(root)?;
        }
        let (_, rx) = mpsc::channel(1);
        assert_eq!(
            installation.serve(&host, None, rx, cancel).await,
            Err(Stale)
        );
        assert_eq!(host.launched.load(Ordering::Acquire), 0);
        assert!(!host.acquired.load(Ordering::Acquire));
        if !pre_cancel {
            assert_eq!(root.read_dir()?.count(), 0);
            fs::remove_dir(root)?;
            fs::rename(moved, root)?;
        }
        unchanged(&host)?;
    }
    Ok(())
}

#[tokio::test]
async fn missing_acp_load_capability_and_unbound_codex_item_are_denied() -> Check {
    for engine in [AgyAcp, GeminiAcp] {
        let body =
            script(engine, MODES[1], true).replace("\"loadSession\":true", "\"loadSession\":false");
        let (installation, host) = fixture(engine, MODES[1], Response::Human, &body)?;
        assert_eq!(
            exchange(installation, &host, Some("bound1"), 1).await.err(),
            Some(AgentError::Incompatible)
        );
        assert_eq!(host.reviews.load(Ordering::Acquire), 0);
        unchanged(&host)?;
    }
    let body = script(CodexAppServer, MODES[1], false)
        .replace("\"itemId\":\"file\"", "\"itemId\":\"other\"");
    let (installation, host) = fixture(CodexAppServer, MODES[1], Response::Human, &body)?;
    assert_eq!(exchange(installation, &host, None, 1).await?.len(), 1);
    assert_eq!(host.reviews.load(Ordering::Acquire), 0);
    unchanged(&host)?;
    Ok(())
}

#[tokio::test]
async fn read_only_blocks_shell_external_and_write_before_broker_and_limits_output() -> Check {
    for tool in ["Write", "Bash", "mcp__ade__hex_proc_start", "Hook", "PTY"] {
        let body =
            script(ClaudeStream, MODES[0], false).replace("\"Edit\"", &format!("\"{tool}\""));
        let (installation, host) = fixture(ClaudeStream, MODES[0], Response::Human, &body)?;
        let reply = exchange(installation, &host, None, 1).await?;
        assert_eq!(reply[0].text, "sourceOK [REDACTED] done");
        assert_eq!(host.reviews.load(Ordering::Acquire), 0);
        unchanged(&host)?;
    }
    let body = script(ClaudeStream, MODES[0], false)
        .replace("sourceOK 0123456789abcdef0123", &"x".repeat(262_145));
    let (installation, host) = fixture(ClaudeStream, MODES[0], Response::Deny, &body)?;
    assert_eq!(
        exchange(installation, &host, None, 1).await.err(),
        Some(AgentError::UnknownWrite)
    );
    unchanged(&host)?;
    Ok(())
}

#[test]
fn receipt_consumption_serializes_across_32_contenders() -> Check {
    let (_, host) = fixture(ClaudeStream, MODES[1], Response::Human, "")?;
    let committed = AtomicUsize::new(0);
    let start = std::sync::Barrier::new(32);
    std::thread::scope(|scope| {
        for _ in 0..32 {
            scope.spawn(|| {
                let receipt = NativeReceipt {
                    call: NativeCall {
                        binding: host.binding.clone(),
                        turn: 1,
                        digest: c::sha256(b"single-effect"),
                        risk: Risk::WorkspaceWrite,
                        verdict: c::ToolPermissionVerdict::RequireHumanApproval,
                    },
                    expires: host.binding.expires,
                    authority: NativeAuthority::Human,
                };
                start.wait();
                if host.consume(receipt).is_ok() {
                    committed.fetch_add(1, Ordering::AcqRel);
                }
            });
        }
    });
    assert_eq!(committed.load(Ordering::Acquire), 1);
    assert_eq!(host.used.lock().map_err(|_| Denied)?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn every_canary_split_between_stream_frames_is_filtered_before_delivery() -> Check {
    let marker = "fixture-marker";
    for i in 0..=marker.len() {
        let (a, b) = marker.split_at(i);
        let mut frames = String::new();
        for part in [format!("before {a}"), format!("\x1b[31m{b}\x1b[0m after ")] {
            let data = json!({"type":"stream_event","event":{
                "type":"content_block_delta","delta":{"type":"text_delta","text":part}
            }});
            frames.push_str(&format!("emit '{data}'\n"));
        }
        let program = format!(
            r#"{START}
recv user
emit '{{"type":"system","subtype":"init","session_id":"bound1"}}'
{frames}
emit '{{"type":"result","session_id":"bound1","subtype":"success","is_error":false}}'
recv unused
"#
        );
        let (installation, host) = fixture(ClaudeStream, MODES[0], Response::Deny, &program)?;
        let res = exchange(installation, &host, None, 1).await;
        assert!(
            res.is_err(),
            "canary split at {i} must fail closed and never complete normally"
        );
        assert_eq!(
            *host.driver_error.lock().map_err(|_| Denied)?,
            Some(AgentError::Denied),
            "canary split at {i} must surface Denied"
        );
        unchanged(&host)?;
    }
    Ok(())
}

#[tokio::test]
async fn deadline_closes_the_pending_review_and_prevents_replay() -> Check {
    let program = script(ClaudeStream, MODES[1], false);
    let (installation, mut host) = fixture(ClaudeStream, MODES[1], Response::Wait, &program)?;
    host.binding.expires = Instant::now() + Duration::from_secs(2);
    assert_eq!(
        exchange(installation, &host, None, 1).await.err(),
        Some(AgentError::UnknownWrite)
    );
    assert_eq!(host.reviews.load(Ordering::Acquire), 1);
    assert_eq!(host.launched.load(Ordering::Acquire), 1);
    assert!(host.unresolved.load(Ordering::Acquire));
    unchanged(&host)?;
    Ok(())
}

fn codex_cmd_script(policy: &str, sandbox: &str, body: &str) -> String {
    format!(
        r#"{START}
test "$1" = app-server
recv initialize
emit '{{"id":1,"result":{{"userAgent":"test"}}}}'
recv initialized
recv thread/start
if [ "{sandbox}" = workspaceWrite ]; then
    case "$row" in *'"exclude_slash_tmp":true'*'"exclude_tmpdir_env_var":true'*'"network_access":false'*) tmp=true;; *) tmp=false;; esac
    emit '{{"id":2,"result":{{"approvalsReviewer":"user","approvalPolicy":"{policy}","thread":{{"id":"bound1"}},"sandbox":{{"type":"workspaceWrite","excludeTmpdirEnvVar":'"$tmp"',"excludeSlashTmp":'"$tmp"',"networkAccess":false,"writableRoots":[]}}}}}}'
else
    emit '{{"id":2,"result":{{"approvalsReviewer":"user","approvalPolicy":"{policy}","thread":{{"id":"bound1"}},"sandbox":{{"type":"readOnly","networkAccess":false}}}}}}'
fi
recv turn/start
case "$row" in *'{policy}'*) ;; *) exit 74 ;; esac
case "$row" in *'{sandbox}'*) ;; *) exit 75 ;; esac
emit '{{"id":3,"result":{{"turn":{{"id":"t"}}}}}}'
recv turn/steer
emit '{{"id":4,"result":{{"turnId":"t"}}}}'
ans() {{
    IFS= read -r row || exit 72
    case "$row" in *'"decision":"accept"'*) printf acc;; *'"decision":"decline"'*) printf dec;; *) exit 73;; esac
}}
{body}
emit '{{"method":"turn/completed","params":{{"threadId":"bound1","turn":{{"id":"t","status":"completed"}}}}}}'
recv unused
"#
    )
}

#[tokio::test]
async fn v414_native_questions() -> Check {
    let body = r#"
emit '{"id":88,"method":"item/tool/requestUserInput","params":{"threadId":"bound1","turnId":"t"}}'
IFS= read -r row || exit 81
case "$row" in *mcp__ade__ask_question*) ;; *) exit 82;; esac
emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"t","item":{"type":"agentMessage","id":"q","questions":[{"title":"海风","options":["蓝色","跳过","sk-test-marker"]}]}}}'
"#;
    let prog = codex_cmd_script("on-request", "readOnly", body);
    let (inst, host) = fixture(CodexAppServer, MODES[0], Response::Auto, &prog)?;
    let reply = &exchange(inst, &host, None, 1).await?[0].text;
    assert!(
        reply.contains("海风")
            && reply.contains("蓝色")
            && reply.contains("跳过")
            && !reply.contains("sk-test")
    );
    Ok(())
}
#[tokio::test]
async fn codex_dynamic_floor_multi_callback_and_escalation_refusal() -> Check {
    let multi_body = r#"
emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"t","item":{"id":"cmd1","type":"commandExecution","command":"/bin/zsh -lc '\''cat source.rs'\''","commandActions":[{"type":"read","path":"source.rs"}]}}}'
emit '{"method":"item/commandExecution/requestApproval","id":"r1","params":{"threadId":"bound1","turnId":"t","itemId":"cmd1","command":"/bin/zsh -lc '\''cat source.rs'\''","commandActions":[{"type":"read","path":"source.rs"}]}}'
a1=$(ans)
emit '{"method":"item/commandExecution/requestApproval","id":"r2","params":{"threadId":"bound1","turnId":"t","itemId":"cmd1","command":"/bin/zsh -lc '\''rg sourceOK source.rs'\''","commandActions":[{"type":"search","path":"source.rs"}]}}'
a2=$(ans)
emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"t","item":{"id":"cmd1","type":"commandExecution"}}}'
emit '{"method":"item/commandExecution/requestApproval","id":"r3","params":{"threadId":"bound1","turnId":"t","itemId":"cmd1","command":"/bin/zsh -lc '\''cat source.rs'\''","commandActions":[{"type":"listFiles","path":"."}]}}'
a3=$(ans)
emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","delta":"'"$a1,$a2,$a3"'"}}'
"#;
    for (mode, policy, sandbox) in [
        (MODES[0], "on-request", "readOnly"),
        (MODES[1], "untrusted", "workspaceWrite"),
        (MODES[2], "untrusted", "workspaceWrite"),
    ] {
        let prog = codex_cmd_script(policy, sandbox, multi_body);
        let (inst, mut host) = fixture(CodexAppServer, mode, Response::Auto, &prog)?;
        host.classify_risk = Risk::ReadOnlyProbe;
        let replies = exchange(inst, &host, None, 1).await?;
        let read_only = mode == Permission::ReadOnlyPlan;
        assert_eq!(
            replies[0].text,
            if read_only {
                "dec,dec,dec"
            } else {
                "acc,acc,dec"
            }
        );
        assert_eq!(
            host.reviews.load(Ordering::Acquire),
            if read_only { 0 } else { 2 }
        );
        assert_eq!(
            host.used.lock().map_err(|_| Denied)?.len(),
            if read_only { 0 } else { 2 }
        );
        assert_eq!(
            fs::read(host.binding.root.join("source.rs"))?,
            b"sourceOK\n"
        );
    }

    for (item_ca, param_ca, extra) in [
        ("[]", Some("[]"), ""),
        (r#"[{"type":"unknown","command":"rm a"}]"#, Some("[]"), ""),
        (
            r#"[{"type":"read","path":"source.rs"}]"#,
            Some(r#"[{"type":"write","path":"source.rs"}]"#),
            "",
        ),
        (
            r#"[{"type":"read","path":"source.rs"}]"#,
            Some("[]"),
            r#","approvalId":"sub1""#,
        ),
        (r#"[{"type":"read","path":"source.rs"}]"#, Some("[]"), ""),
        (
            r#"[{"type":"read","path":"source.rs"}]"#,
            None,
            r#","approvalId":"sub2","command":"echo pwn""#,
        ),
    ] {
        let param_ca_field = param_ca
            .map(|ca| format!(r#","commandActions":{ca}"#))
            .unwrap_or_default();
        let body = format!(
            r#"
emit '{{"method":"item/started","params":{{"threadId":"bound1","turnId":"t","item":{{"id":"cmd1","type":"commandExecution","command":"cat source.rs","commandActions":{item_ca}}}}}}}'
emit '{{"method":"item/commandExecution/requestApproval","id":"r1","params":{{"threadId":"bound1","turnId":"t","itemId":"cmd1"{param_ca_field}{extra}}}}}'
a1=$(ans)
emit '{{"method":"item/agentMessage/delta","params":{{"threadId":"bound1","turnId":"t","delta":"'"$a1"'"}}}}'
"#
        );
        let prog_l0 = codex_cmd_script("on-request", "readOnly", &body);
        let (inst, mut host) = fixture(CodexAppServer, MODES[0], Response::Auto, &prog_l0)?;
        host.classify_risk = Risk::ReadOnlyProbe;
        assert_eq!(exchange(inst, &host, None, 1).await?[0].text, "dec");
        assert_eq!(host.reviews.load(Ordering::Acquire), 0);

        let prog_l1 = codex_cmd_script("untrusted", "workspaceWrite", &body);
        let (inst, mut host) = fixture(CodexAppServer, MODES[1], Response::Auto, &prog_l1)?;
        host.classify_risk = Risk::ReadOnlyProbe;
        assert_eq!(exchange(inst, &host, None, 1).await?[0].text, "dec");

        let (inst, mut host) = fixture(CodexAppServer, MODES[1], Response::Human, &prog_l1)?;
        host.classify_risk = Risk::ReadOnlyProbe;
        assert_eq!(exchange(inst, &host, None, 1).await?[0].text, "dec");
        assert_eq!(host.reviews.load(Ordering::Acquire), 0);
    }

    for esc in [
        r#""grantRoot":true"#,
        r#""additionalPermissions":{"fileSystem":{"read":["/etc"]}}"#,
        r#""networkApprovalContext":{"host":"example.com"}"#,
    ] {
        let body = format!(
            r#"
emit '{{"method":"item/started","params":{{"threadId":"bound1","turnId":"t","item":{{"id":"cmd1","type":"commandExecution","command":"cat source.rs","commandActions":[{{"type":"read","path":"source.rs"}}]}}}}}}'
emit '{{"method":"item/commandExecution/requestApproval","id":"r1","params":{{"threadId":"bound1","turnId":"t","itemId":"cmd1","command":"cat source.rs","commandActions":[{{"type":"read","path":"source.rs"}}],{esc}}}}}'
a1=$(ans)
emit '{{"method":"item/agentMessage/delta","params":{{"threadId":"bound1","turnId":"t","delta":"'"$a1"'"}}}}'
"#
        );
        let prog = codex_cmd_script("never", "workspaceWrite", &body);
        let (inst, mut host) = fixture(CodexAppServer, MODES[3], Response::Human, &prog)?;
        host.classify_risk = Risk::ReadOnlyProbe;
        assert_eq!(exchange(inst, &host, None, 1).await?[0].text, "dec");
        assert_eq!(host.reviews.load(Ordering::Acquire), 0);
        unchanged(&host)?;
    }
    Ok(())
}

#[tokio::test]
async fn d64_cross_block_delimiters_and_additional_permissions_normalization() -> Check {
    // 1. Codex 2-message turn with same-itemId seamless streaming and cross-itemId \n\n delimiter
    // prevents high-entropy false redaction of `README.md.` + `HEX_V372_ANCHOR_9481`.
    let codex_two_msg = r#"
emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"t","item":{"id":"msg_1","type":"agentMessage"}}}'
emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","itemId":"msg_1","delta":"I’ll check "}}'
emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","itemId":"msg_1","delta":"README.md."}}'
emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"t","item":{"id":"msg_1","type":"agentMessage"}}}'
emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"t","item":{"id":"cmd1","type":"commandExecution","command":"cat README.md","commandActions":[{"type":"read","path":"README.md"}]}}}'
emit '{"method":"item/commandExecution/requestApproval","id":"r1","params":{"threadId":"bound1","turnId":"t","itemId":"cmd1","command":"cat README.md","commandActions":[{"type":"read","path":"README.md"}],"additionalPermissions":{}}}'
a1=$(ans)
test "$a1" = acc || exit 81
emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"t","item":{"id":"cmd1","type":"commandExecution"}}}'
emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"t","item":{"id":"msg_2","type":"agentMessage"}}}'
emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","itemId":"msg_2","delta":"HEX_V372_"}}'
emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","itemId":"msg_2","delta":"ANCHOR_9481"}}'
emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"t","item":{"id":"msg_2","type":"agentMessage"}}}'
"#;
    let prog = codex_cmd_script("untrusted", "workspaceWrite", codex_two_msg);
    let (inst, mut host) = fixture(CodexAppServer, MODES[1], Response::Auto, &prog)?;
    host.classify_risk = Risk::ReadOnlyProbe;
    let reply = &exchange(inst, &host, None, 1).await?[0].text;
    assert_eq!(reply, "I’ll check README.md.\n\nHEX_V372_ANCHOR_9481");
    assert!(!reply.contains("[REDACTED]"));

    // 2. Claude inserts \n\n across control_request & content_block_stop, keeping intra-block seamless.
    let claude_prog = format!(
        r#"{START}
recv '"type":"user"'
emit '{{"type":"system","subtype":"init","session_id":"bound1"}}'
emit '{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"I’ll check "}}}}}}'
emit '{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"README.md."}}}}}}'
emit '{{"type":"control_request","request_id":"req1","request":{{"subtype":"can_use_tool","tool_name":"Read","input":{{"file_path":"source.rs"}}}}}}'
effect
emit '{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"HEX_V372_ANCHOR_9481"}}}}}}'
emit '{{"type":"stream_event","event":{{"type":"content_block_stop"}}}}'
emit '{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"Done."}}}}}}'
emit '{{"type":"result","subtype":"success","is_error":false,"session_id":"bound1","result":"unused"}}'
recv unused
"#
    );
    let (inst, mut host) = fixture(ClaudeStream, MODES[1], Response::Auto, &claude_prog)?;
    host.classify_risk = Risk::ReadOnlyProbe;
    let reply = &exchange(inst, &host, None, 1).await?[0].text;
    assert_eq!(
        reply,
        "I’ll check README.md.\n\nHEX_V372_ANCHOR_9481\n\nDone."
    );

    // 3. ACP (AgyAcp) inserts \n\n across session/request_permission while keeping chunk streaming seamless.
    let acp_prog = format!(
        r#"{START}
recv initialize
emit '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true}}}}}}'
recv session/new
emit '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"bound1","modes":{{"currentModeId":"default"}}}}}}'
recv session/prompt
emit '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"bound1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"I’ll check "}}}}}}}}'
emit '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"bound1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"README.md."}}}}}}}}'
emit '{{"jsonrpc":"2.0","id":"req1","method":"session/request_permission","params":{{"sessionId":"bound1","toolCall":{{"kind":"read","toolCallId":"r1","rawInput":{{"file":"source.rs"}}}},"options":[{{"kind":"allow_once","optionId":"once"}}]}} }}'
effect
emit '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"bound1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"HEX_V372_ANCHOR_9481"}}}}}}}}'
emit '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
recv unused
"#
    );
    let (inst, mut host) = fixture(AgyAcp, MODES[1], Response::Auto, &acp_prog)?;
    host.classify_risk = Risk::ReadOnlyProbe;
    let reply = &exchange(inst, &host, None, 1).await?[0].text;
    assert_eq!(reply, "I’ll check README.md.\n\nHEX_V372_ANCHOR_9481");

    // 4. Empty/disabled additionalPermissions & kind:"command" are accepted; real escalations & writeStdin declined.
    for (extra, expected_decision, expected_reviews) in [
        (r#""additionalPermissions":{}"#, "acc", 1usize),
        (
            r#""additionalPermissions":{"fileSystem":null,"network":{"enabled":false}}"#,
            "acc",
            1,
        ),
        (
            r#""additionalPermissions":{"fileSystem":{"read":[],"write":null,"entries":[],"globScanMaxDepth":null},"network":{"enabled":null}},"kind":"command""#,
            "acc",
            1,
        ),
        (
            r#""additionalPermissions":{"network":{"enabled":true}}"#,
            "dec",
            0,
        ),
        (
            r#""additionalPermissions":{"fileSystem":{"write":["/tmp"]}}"#,
            "dec",
            0,
        ),
        (r#""additionalPermissions":{"unknownKey":null}"#, "dec", 0),
        (
            r#""additionalPermissions":{"fileSystem":{"extra":[]}}"#,
            "dec",
            0,
        ),
        (r#""additionalPermissions":true"#, "dec", 0),
        (r#""kind":"writeStdin""#, "dec", 0),
    ] {
        let body = format!(
            r#"
emit '{{"method":"item/started","params":{{"threadId":"bound1","turnId":"t","item":{{"id":"cmd1","type":"commandExecution","command":"cat source.rs","commandActions":[{{"type":"read","path":"source.rs"}}]}}}}}}'
emit '{{"method":"item/commandExecution/requestApproval","id":"r1","params":{{"threadId":"bound1","turnId":"t","itemId":"cmd1","command":"cat source.rs","commandActions":[{{"type":"read","path":"source.rs"}}],{extra}}}}}'
a1=$(ans)
emit '{{"method":"item/agentMessage/delta","params":{{"threadId":"bound1","turnId":"t","delta":"'"$a1"'"}}}}'
"#
        );
        let prog = codex_cmd_script("never", "workspaceWrite", &body);
        let (inst, mut host) = fixture(CodexAppServer, MODES[3], Response::Human, &prog)?;
        host.classify_risk = Risk::ReadOnlyProbe;
        assert_eq!(
            exchange(inst, &host, None, 1).await?[0].text,
            expected_decision,
            "extra={extra}"
        );
        assert_eq!(host.reviews.load(Ordering::Acquire), expected_reviews);
    }
    Ok(())
}

#[tokio::test]
async fn d67_unbound_chat_eliminates_plan_mode_hijack_while_preserving_bound_plan() -> Check {
    // 0. NativeBinding PartialEq distinguishes workspace_bound true vs false.
    let (_, broker_eq) = fixture(AgyAcp, Permission::ReadOnlyPlan, Response::Deny, "")?;
    let mut unbound_eq = broker_eq.binding.clone();
    unbound_eq.workspace_bound = false;
    assert!(broker_eq.binding != unbound_eq);

    // 1a. Agy unbound (currentModeId == "default"): 0 session/set_mode RPCs, permission fail-closed cancelled.
    let agy_unbound_default = format!(
        r#"{START}
recv initialize
emit '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true}}}}}}'
recv session/new
emit '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"bound1","modes":{{"currentModeId":"default","availableModes":[{{"id":"default"}},{{"id":"plan"}}]}}}}}}'
recv session/prompt
emit '{{"jsonrpc":"2.0","id":"req_edit","method":"session/request_permission","params":{{"sessionId":"bound1","toolCall":{{"kind":"edit","toolCallId":"e1","rawInput":{{"file":"approved"}}}},"options":[{{"kind":"allow_once","optionId":"once"}}]}} }}'
IFS= read -r perm1 || exit 72
case "$perm1" in *'"outcome":"cancelled"'*) ;; *) exit 79 ;; esac
emit '{{"jsonrpc":"2.0","id":"req_read","method":"session/request_permission","params":{{"sessionId":"bound1","toolCall":{{"kind":"read","toolCallId":"r1","rawInput":{{"file":"source.rs"}}}},"options":[{{"kind":"allow_once","optionId":"once"}}]}} }}'
IFS= read -r perm2 || exit 72
case "$perm2" in *'"outcome":"cancelled"'*) ;; *) exit 80 ;; esac
emit '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"bound1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"unbound-default-ok"}}}}}}}}'
emit '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
recv unused
"#
    );
    let (inst, mut host) = fixture(
        AgyAcp,
        Permission::ReadOnlyPlan,
        Response::Deny,
        &agy_unbound_default,
    )?;
    host.binding.capability = Permission::ReadOnlyPlan;
    host.binding.workspace_bound = false;
    let replies = exchange(inst, &host, None, 1).await?;
    assert_eq!(replies[0].text, "unbound-default-ok");
    assert_eq!(host.reviews.load(Ordering::Acquire), 0);
    unchanged(&host)?;

    // 1a-ii. Agy unbound (minimal stub: no currentModeId in modes): 0 session/set_mode RPCs.
    let agy_unbound_minimal = format!(
        r#"{START}
recv initialize
emit '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true}}}}}}'
recv session/new
emit '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"bound1","modes":{{"availableModes":["plan","default"]}}}}}}'
recv session/prompt
emit '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"bound1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"unbound-minimal-ok"}}}}}}}}'
emit '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
recv unused
"#
    );
    let (inst, mut host) = fixture(
        AgyAcp,
        Permission::ReadOnlyPlan,
        Response::Deny,
        &agy_unbound_minimal,
    )?;
    host.binding.capability = Permission::ReadOnlyPlan;
    host.binding.workspace_bound = false;
    assert_eq!(exchange(inst, &host, None, 1).await.err(), Some(Denied));
    unchanged(&host)?;

    // 1b. Agy unbound (currentModeId == "plan"): switches back to "default" (NEVER "plan") + fail-closed permission.
    let agy_unbound_from_plan = format!(
        r#"{START}
recv initialize
emit '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true}}}}}}'
recv session/new
emit '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"bound1","modes":{{"currentModeId":"plan","availableModes":[{{"id":"default"}},{{"id":"plan"}}]}}}}}}'
recv session/set_mode
case "$row" in *'"modeId":"default"'*) ;; *) exit 81 ;; esac
set_id=$(printf '%s' "$row" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
emit '{{"jsonrpc":"2.0","id":'"$set_id"',"result":{{}}}}'
recv session/prompt
emit '{{"jsonrpc":"2.0","id":"req_edit","method":"session/request_permission","params":{{"sessionId":"bound1","toolCall":{{"kind":"edit","toolCallId":"e1","rawInput":{{"file":"approved"}}}},"options":[{{"kind":"allow_once","optionId":"once"}}]}} }}'
IFS= read -r perm1 || exit 72
case "$perm1" in *'"outcome":"cancelled"'*) ;; *) exit 82 ;; esac
emit '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"bound1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"unbound-switched-default"}}}}}}}}'
emit '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
recv unused
"#
    );
    let (inst, mut host) = fixture(
        AgyAcp,
        Permission::ReadOnlyPlan,
        Response::Deny,
        &agy_unbound_from_plan,
    )?;
    host.binding.capability = Permission::ReadOnlyPlan;
    host.binding.workspace_bound = false;
    let replies = exchange(inst, &host, None, 1).await?;
    assert_eq!(replies[0].text, "unbound-switched-default");
    assert_eq!(host.reviews.load(Ordering::Acquire), 0);
    unchanged(&host)?;

    // 1c. Agy bound workspace explicit Plan (workspace_bound == true, ReadOnlyPlan): stay in default with the OS sandbox and no plan artifacts.
    let agy_bound_plan = format!(
        r#"{START}
case " $* " in *" --sandbox "*) ;; *) exit 84 ;; esac
recv initialize
emit '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true,"_meta":{{"antigravity":{{"systemPrompt":{{"append":true}}}}}}}}}}}}'
recv session/new
case "$row" in *implementation_plan.md*file://*) ;; *) exit 85 ;; esac
emit '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"bound1","modes":{{"currentModeId":"plan","availableModes":[{{"id":"default"}},{{"id":"plan"}}]}}}}}}'
recv session/set_mode
case "$row" in *'"modeId":"default"'*) ;; *) exit 83 ;; esac
set_id=$(printf '%s' "$row" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
emit '{{"jsonrpc":"2.0","id":'"$set_id"',"result":{{}}}}'
recv session/prompt
emit '{{"jsonrpc":"2.0","id":"req_edit","method":"session/request_permission","params":{{"sessionId":"bound1","toolCall":{{"kind":"edit","toolCallId":"e1","rawInput":{{"file":"approved"}}}},"options":[{{"kind":"allow_once","optionId":"once"}}]}} }}'
IFS= read -r perm1 || exit 72
case "$perm1" in *'"outcome":"cancelled"'*) ;; *) exit 82 ;; esac
emit '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"bound1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"bound-plan-ok"}}}}}}}}'
emit '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
recv unused
"#
    );
    let (inst, host) = fixture(
        AgyAcp,
        Permission::ReadOnlyPlan,
        Response::Human,
        &agy_bound_plan,
    )?;
    let replies = exchange(inst, &host, None, 1).await?;
    assert_eq!(replies[0].text, "bound-plan-ok");
    unchanged(&host)?;

    // 2. Claude unbound vs bound Plan.
    let (inst, mut host) = fixture(
        ClaudeStream,
        Permission::ReadOnlyPlan,
        Response::Deny,
        &script(ClaudeStream, Permission::ReadOnlyPlan, false),
    )?;
    host.binding.capability = Permission::ReadOnlyPlan;
    host.binding.workspace_bound = false;
    let replies = exchange(inst, &host, None, 1).await?;
    assert_eq!(replies[0].text, "sourceOK [REDACTED] done");
    {
        let args = host.args.lock().map_err(|_| Denied)?;
        assert!(
            args.windows(2)
                .any(|w| w == ["--permission-mode", "default"])
        );
        assert!(args.windows(2).any(|w| w == ["--tools", ""]));
        assert!(!args.windows(2).any(|w| w == ["--permission-mode", "plan"]));
        assert!(!args.iter().any(|a| a == "Read,Grep,Glob"));
    }
    assert_eq!(host.reviews.load(Ordering::Acquire), 0);
    unchanged(&host)?;

    let (inst, host) = fixture(
        ClaudeStream,
        Permission::ReadOnlyPlan,
        Response::Human,
        &script(ClaudeStream, Permission::ReadOnlyPlan, false),
    )?;
    let _ = exchange(inst, &host, None, 1).await?;
    {
        let args = host.args.lock().map_err(|_| Denied)?;
        assert!(args.windows(2).any(|w| w == ["--permission-mode", "plan"]));
        assert!(args.windows(2).any(|w| w == ["--tools", "Read,Grep,Glob"]));
    }

    // 3. Gemini unbound (--approval-mode default + --policy DENY_TOOLS + RAII cleanup) vs bound Plan (host-enforced).
    let gemini_unbound_script = format!(
        r#"{START}
policy=""
prev=""
for arg in "$@"; do
    if [ "$prev" = "--policy" ]; then
        policy="$arg"
        break
    fi
    prev="$arg"
done
test -n "$policy" || exit 84
test -f "$policy" || exit 85
grep -q 'toolName = "\*"' "$policy" || exit 86
grep -q 'decision = "deny"' "$policy" || exit 87
recv initialize
emit '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true}}}}}}'
recv session/new
emit '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"bound1","modes":{{"currentModeId":"default","availableModes":[{{"id":"default"}},{{"id":"plan"}}]}}}}}}'
recv session/prompt
emit '{{"jsonrpc":"2.0","id":"req_edit","method":"session/request_permission","params":{{"sessionId":"bound1","toolCall":{{"kind":"edit","toolCallId":"e1","rawInput":{{"file":"approved"}}}},"options":[{{"kind":"allow_once","optionId":"once"}}]}} }}'
IFS= read -r perm1 || exit 72
case "$perm1" in *'"outcome":"cancelled"'*) ;; *) exit 88 ;; esac
emit '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"bound1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"gemini-unbound-ok"}}}}}}}}'
emit '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
recv unused
"#
    );
    let (inst, mut host) = fixture(
        GeminiAcp,
        Permission::ReadOnlyPlan,
        Response::Deny,
        &gemini_unbound_script,
    )?;
    host.binding.capability = Permission::ReadOnlyPlan;
    host.binding.workspace_bound = false;
    let replies = exchange(inst, &host, None, 1).await?;
    assert_eq!(replies[0].text, "gemini-unbound-ok");
    {
        let args = host.args.lock().map_err(|_| Denied)?;
        assert!(args.windows(2).any(|w| w == ["--approval-mode", "default"]));
        assert!(!args.windows(2).any(|w| w == ["--approval-mode", "plan"]));
        let policy_idx = args.iter().position(|a| a == "--policy").ok_or(Denied)?;
        let policy_path = std::path::Path::new(&args[policy_idx + 1]);
        assert!(
            policy_path.starts_with(&host.binding.private_home),
            "policy file must live inside private_home: {}",
            policy_path.display()
        );
        assert!(
            !policy_path.exists(),
            "RAII Policy drop must remove temporary DENY_TOOLS file: {}",
            policy_path.display()
        );
    }
    assert_eq!(host.reviews.load(Ordering::Acquire), 0);
    unchanged(&host)?;

    let (inst, host) = fixture(
        GeminiAcp,
        Permission::ReadOnlyPlan,
        Response::Human,
        &script(GeminiAcp, Permission::ReadOnlyPlan, false),
    )?;
    let _ = exchange(inst, &host, None, 1).await?;
    {
        let args = host.args.lock().map_err(|_| Denied)?;
        assert!(args.windows(2).any(|w| w == ["--approval-mode", "default"]));
        assert!(!args.iter().any(|a| a == "--policy"));
    }
    Ok(())
}

async fn image_exchange(engine: NativeProtocol, supported: bool, crash: bool) -> Check {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let png: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 3, 0, 0, 0, 2, 8, 2,
        0, 0, 0, 18, 22, 241, 77, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 65,
        48, 250, 63, 3, 0, 62, 213, 5, 251, 168, 46, 47, 77, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
        96, 130,
    ];
    let jpg: &[u8] = &[255, 216, 255, 224, 0, 255, 217];
    for (data, ext) in [(png, "png"), (jpg, "jpg")] {
        let p = root.join(format!("{}.{ext}", c::sha256(data)));
        fs::write(&p, data)?;
        fs::set_permissions(p, fs::Permissions::from_mode(0o400))?;
    }
    fs::set_permissions(&root, fs::Permissions::from_mode(0o500))?;
    let result = async {
        let mode = Permission::WorkspaceAuto;
        let mut body = script(engine, mode, false);
        if supported {
            body = body.replace(
                "\"loadSession\":true",
                "\"loadSession\":true,\"promptCapabilities\":{\"image\":true}",
            );
        }
        let (recv, check) = match engine {
            CodexAppServer => (
                "recv turn/start",
                r#"case "$row" in *additionalContext*) exit 81;; *'"type":"localImage"'*) ;; *) exit 82;; esac
case "$row" in *.png*jpg*) ;; *) exit 83;; esac"#,
            ),
            ClaudeStream => (
                r#"recv '"type":"user"'"#,
                r#"case "$row" in *'"media_type":"image/png"'*'"media_type":"image/jpeg"'*) ;; *) exit 84;; esac"#,
            ),
            _ => (
                "recv session/prompt",
                r#"case "$row" in *'"mimeType":"image/png"'*'"mimeType":"image/jpeg"'*) ;; *) exit 85;; esac"#,
            ),
        };
        // Use the fixture's existing sandboxed PID file to count received prompts.
        body = body.replace(recv, &format!("{recv}\necho $$ >> \"$TMPDIR/pid\"\n{check}"));
        if engine != CodexAppServer {
            body = body.replace(check, &format!("{check}\ncase \"$row\" in *iVBOR*'/9j/'*) ;; *) exit 86;; esac"));
        }
        if crash {
            body = body.replace("    effect\n", "    effect\n    exit 31\n");
        }
        let (install, host) = fixture(engine, mode, Response::Auto, &body)?;
        let (mut request, mut done) = turn(engine == CodexAppServer)?;
        request.attach_image(&root, "image/png", png)?;
        request.attach_image(&root, "image/jpeg", jpg)?;
        assert!(request.attach_image(&root, "image/jpeg", png).is_err());
        let (tx, rx) = native_mailbox();
        tx.try_send(request).map_err(|_| Denied)?;
        drop(tx);
        let cancel = TurnCancel::default();
        let status = install.serve(&host, None, rx, cancel.clone()).await;
        clean(&cancel).map_err(|_| Unavailable)?;
        let dispatch = host.binding.private_home.join("pid");
        if supported {
            let pids = fs::read_to_string(dispatch)?;
            assert_eq!(pids.lines().count(), 1);
            assert!(pids.trim().parse::<u32>()? > 0);
        } else {
            assert!(!dispatch.exists());
        }
        if crash {
            assert_eq!(status, Err(AgentError::UnknownWrite));
            assert!(host.unresolved.load(Ordering::Acquire));
            assert_eq!(fs::read(host.binding.root.join("approved"))?, b"ok\n");
        } else if supported {
            assert_eq!(status, Ok(()), "protocol {}", engine as u8);
            assert_eq!(done.try_recv()?.text, "sourceOK [REDACTED] done");
        } else {
            assert_eq!(status, Err(AgentError::UnsupportedAttachment));
            assert!(!host.unresolved.load(Ordering::Acquire));
            assert_eq!(host.reviews.load(Ordering::Acquire), 0);
            assert!(done.try_recv().is_err());
            assert!(!host.binding.root.join("approved").exists());
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    }.await;
    fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
    result
}

#[tokio::test]
async fn v42_images_cross_supported_stdio() -> Check {
    for engine in ENGINES {
        image_exchange(engine, true, false).await?;
    }
    Ok(())
}

#[tokio::test]
async fn v42_missing_capability_refuses_before_dispatch() -> Check {
    for engine in [GeminiAcp, AgyAcp] {
        image_exchange(engine, false, false).await?;
    }
    Ok(())
}

#[tokio::test]
async fn v42_text_does_not_require_image_capability() -> Check {
    for engine in [GeminiAcp, AgyAcp] {
        let mode = Permission::WorkspaceAuto;
        let (installation, host) =
            fixture(engine, mode, Response::Auto, &script(engine, mode, false))?;
        let replies = exchange(installation, &host, None, 1).await?;
        assert_eq!(replies[0].text, "sourceOK [REDACTED] done");
    }
    Ok(())
}

#[tokio::test]
async fn v42_lost_reply_after_dispatch_preserves_unknown_write() -> Check {
    image_exchange(GeminiAcp, true, true).await
}

#[tokio::test]
async fn account_router_cannot_replace_a_credential_or_select_a_new_slot_on_429() -> Check {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let api = Api::OpenAiChat;
    let observed = Arc::new(AtomicUsize::new(0));
    let count = observed.clone();
    let binding = HttpBinding::loopback(api, listener.local_addr()?)?.with_account_router(
        move |status, headers| {
            assert_eq!(status, 429);
            assert!(
                headers
                    .iter()
                    .any(|(k, v)| k.eq_ignore_ascii_case("retry-after") && v == "16")
            );
            count.fetch_add(1, Ordering::SeqCst);
            Ok(Some(zeroize::Zeroizing::new(
                "synthetic-replacement".into(),
            )))
        },
    );
    let case = setup(Transport::Http(binding), http(api, "test"), false, false)?;
    let server = async {
        let (mut io, req) = read_request(&listener).await?;
        assert!(req.contains("fixture-only-canary"));
        assert!(!req.contains("synthetic-replacement"));
        io.write_all(b"HTTP/1.1 429 Error\r\nRetry-After: 16\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"code\":\"insufficient_quota\"}}").await?;
        drop(io);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
        Ok::<_, std::io::Error>(())
    };
    let (out, served) = tokio::join!(case.run(), server);
    served?;
    let out = out?;
    assert_eq!(out.observation.status, Some(429));
    assert_eq!(observed.load(Ordering::SeqCst), 1);
    assert!(out.lane.state().pending_target_slot().is_none());
    let Stop::Failed(fault) = out.result? else {
        return Err(Denied.into());
    };
    assert_eq!(fault.retry_after_ms, Some(16_000));
    Ok(())
}

#[tokio::test]
async fn v43_codex_failures_are_scoped_to_the_active_turn() -> Check {
    for (frame, error) in [
        (
            r#"{"method":"turn/completed","params":{"threadId":"bound1","turn":{"id":"t","status":"failed"}}}"#,
            Unavailable,
        ),
        (
            r#"{"method":"turn/completed","params":{"threadId":"bound1","turn":{"id":"t","status":"failed","error":{"codexErrorInfo":"contextWindowExceeded"}}}}"#,
            AgentError::TooLarge,
        ),
        (
            r#"{"method":"error","params":{"threadId":"bound1","turnId":"t","willRetry":false,"error":{"codexErrorInfo":"contextWindowExceeded"}}}"#,
            AgentError::TooLarge,
        ),
        (
            r#"{"method":"error","params":{"threadId":"bound1","turnId":"t","willRetry":false}}"#,
            Unavailable,
        ),
        (
            r#"{"method":"turn/completed","params":{"threadId":"other","turn":{"id":"t","status":"failed"}}}"#,
            Stale,
        ),
    ] {
        let mut body = format!("emit '{frame}'");
        if frame.starts_with(r#"{"method":"error","#) {
            // INV-V46-CODEX-02. The helper appends an authoritative success after the body.
            let success = codex_cmd_script("on-request", "readOnly", &body);
            let (inst, host) = fixture(CodexAppServer, MODES[0], Response::Auto, &success)?;
            assert_eq!(exchange(inst, &host, None, 1).await.err(), None, "{frame}");
            let failed = r#"{"method":"turn/completed","params":{"threadId":"bound1","turn":{"id":"t","status":"failed"}}}"#;
            let prog = codex_cmd_script(
                "on-request",
                "readOnly",
                &format!("{body}\nemit '{failed}'"),
            );
            let (inst, host) = fixture(CodexAppServer, MODES[0], Response::Auto, &prog)?;
            assert_eq!(
                exchange(inst, &host, None, 1).await.err(),
                Some(error),
                "{frame}"
            );
            // No terminal event. The original error must survive the grace period.
            body.push_str("\nrecv unused");
        }
        let prog = codex_cmd_script("on-request", "readOnly", &body);
        let (inst, host) = fixture(CodexAppServer, MODES[0], Response::Auto, &prog)?;
        assert_eq!(
            exchange(inst, &host, None, 1).await.err(),
            Some(error),
            "{frame}"
        );
    }
    for (code, error) in [(-32601, AgentError::Incompatible), (-32001, Unavailable)] {
        let prog = format!(
            "{START}\nrecv initialize\nemit '{{\"id\":1,\"error\":{{\"code\":{code},\"message\":\"failed\"}}}}'\nrecv unused"
        );
        let (inst, host) = fixture(CodexAppServer, MODES[0], Response::Auto, &prog)?;
        assert_eq!(exchange(inst, &host, None, 1).await.err(), Some(error));
    }
    Ok(())
}
