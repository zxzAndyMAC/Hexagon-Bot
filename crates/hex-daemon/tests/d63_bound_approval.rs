//! D63 bound-workspace read/write & human-approval FSM end-to-end tests.
use hex_agent::live::TurnCancel;
use hex_daemon::{
    auth::AppKey,
    platform::{
        Agent,
        probe_cache::{InferenceLease, InferenceTarget},
    },
    transport::{Client, HostServices, Reply, Request, serve_host},
};
use hex_protocol::{
    self as protocol, AppSettingsPatch, ApprovalReceiptId, AutonomyTier, BackendId, ClientFrame,
    CommandRequest as C, CommandResponse as A, FallbackSlot, FallbackSlotHealth, NeedsYouDetail,
    NeedsYouEntry, QueryRequest as Q, QueryResponse as R, ServerFrame, SessionId,
    SessionPermissionMode, SessionTarget, ToolApprovalId, ToolApprovalResolution,
    ToolPermissionProfile, TurnId, WorkspaceScope,
};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::Mutex,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [63; 32];
static SERIAL: Mutex<()> = Mutex::new(());

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn cmd_frame(command: C) -> ClientFrame {
    ClientFrame::Command {
        request_id: fresh_id().into(),
        command,
    }
}

fn query_frame(query: Q) -> ClientFrame {
    ClientFrame::Query {
        request_id: fresh_id().into(),
        query,
    }
}

fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
}

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let p = parent.join(name);
    fs::create_dir_all(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    Ok(p)
}

fn write_exec(path: &Path, body: &str) -> Test {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn temp_root() -> Test<(TempDir, PathBuf, PathBuf)> {
    let tmp = tempfile::Builder::new()
        .prefix("hx-d63-")
        .tempdir_in("/private/tmp")?;
    let base = tmp.path().canonicalize()?;
    let home = private_dir(&base, "home")?;
    for rel in [
        ".local",
        ".local/bin",
        ".codex",
        ".hexagon",
        ".hexagon/v2",
        ".hexagon/v2/run",
    ] {
        private_dir(&home, rel)?;
    }
    fs::write(
        home.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"gpt-5.4","priority":1}]}"#,
    )?;
    let repo = private_dir(&home, "repo")?;
    fs::write(repo.join("README.md"), "hello-d63\n")?;
    fs::write(repo.join(".env"), "SECRET=blocked\n")?;
    fs::write(home.join("outside"), "outside-secret\n")?;
    Ok((tmp, home, repo))
}

struct Daemon {
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl Daemon {
    fn start_direct(home: &Path) -> Test<Self> {
        let services = HostServices::default().with_home_dir(home.to_owned());
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        Ok(Self {
            sock,
            handle: Some(handle),
        })
    }

    fn start_restricted(home: &Path, agent: Agent) -> Test<Self> {
        let bin = fs::read(home.join(".local/bin").join(agent.binary()))?;
        let digest = hex_core::sha256(&bin);
        let services = HostServices::default().with_home_dir(home.to_owned());
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || {
            services.serve_with_native_inference(&run, KEY, move |target: &InferenceTarget| {
                (target.agent == agent && target.binary == digest).then(|| {
                    InferenceLease::new(
                        target,
                        Instant::now() + Duration::from_secs(60),
                        TurnCancel::default(),
                    )
                })
            })
        });
        Ok(Self {
            sock,
            handle: Some(handle),
        })
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            match Client::connect(&self.sock, &AppKey::new(KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn stop(mut self) -> Test {
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            h.join().map_err(|_| "daemon thread panicked")??;
        }
        Ok(())
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            if let Ok(mut c) = self.client() {
                let _ = c.request(&Request::Shutdown);
            }
            let _ = h.join();
        }
    }
}

fn command(c: &mut Client, cmd: C) -> Test<A> {
    let dbg = format!("{cmd:?}");
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        frame => Err(format!("command failed ({dbg}): {frame:?}").into()),
    }
}

fn query(c: &mut Client, q: Q) -> Test<R> {
    let dbg = format!("{q:?}");
    match c.ping(query_frame(q))? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        frame => Err(format!("query failed ({dbg}): {frame:?}").into()),
    }
}

fn attest(
    c: &mut Client,
    kind: &str,
    target_id: &str,
    expected_rev_or_pin: String,
    resource_digest: [u8; 32],
    decision_digest: [u8; 32],
) -> Test<ApprovalReceiptId> {
    let Reply::ApprovalAttested(id) = c.request(&Request::AttestHumanApproval {
        kind: kind.into(),
        target_id: target_id.into(),
        expected_rev_or_pin,
        resource_digest,
        decision_digest,
    })?
    else {
        return Err("attestation denied".into());
    };
    Ok(id.to_string().into())
}

fn wait_ready(c: &mut Client, agent: Agent) -> Test<protocol::AgentBackendStatus> {
    let start = Instant::now();
    loop {
        let R::BackendList { backends } = query(c, Q::ListBackends { kind_filter: None })? else {
            return Err("ListBackends failed".into());
        };
        if let Some(b) = backends
            .into_iter()
            .find(|b| b.display_name == agent.binary())
            && b.orthogonal.auth == protocol::AuthState::Authenticated
            && b.capabilities.streaming
        {
            return Ok(b);
        }
        if start.elapsed() > Duration::from_secs(10) {
            return Err(format!("backend {:?} not ready", agent.binary()).into());
        }
        thread::sleep(Duration::from_millis(15));
    }
}

fn setup_bot_and_workspace(
    c: &mut Client,
    agent: Agent,
    repo: &Path,
) -> Test<(protocol::BotId, BackendId, WorkspaceScope)> {
    let b = wait_ready(c, agent)?;
    let R::BotList { bots } = query(c, Q::ListBots)? else {
        return Err("ListBots failed".into());
    };
    let bot = bots.into_iter().next().ok_or("missing default bot")?;
    let model = b
        .available_models
        .first()
        .cloned()
        .unwrap_or_else(|| "default".into());
    command(
        c,
        C::UpsertFallbackChain {
            chain_id: Some(bot.fallback_chain_id.clone()),
            name: "D63".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id: b.backend_id.clone(),
                model_id: model,
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?;
    let A::BotSaved { bot } = command(
        c,
        C::UpsertBot {
            bot_id: Some(bot.bot_id.clone()),
            display_name: bot.display_name,
            color_token: bot.color_token,
            soul_markdown: bot.soul.markdown,
            fallback_chain_id: bot.fallback_chain_id,
            tool_permissions: ToolPermissionProfile::StandardWorkspace,
            default_workspace_id: bot.default_workspace_id,
            capability_overrides: Some(bot.capability_overrides),
            look_around: Some(bot.look_around),
        },
    )?
    else {
        return Err("UpsertBot failed".into());
    };
    let A::WorkspaceBound { scope } = command(
        c,
        C::BindWorkspacePath {
            raw_path: repo.to_string_lossy().into_owned(),
        },
    )?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    Ok((bot.bot_id, b.backend_id, scope))
}

fn create_session(
    c: &mut Client,
    bot_id: protocol::BotId,
    workspace: WorkspaceScope,
) -> Test<SessionId> {
    let A::SessionCreated { session } = command(
        c,
        C::CreateSession {
            target: SessionTarget::DirectBot { bot_id },
            workspace,
            title: None,
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    Ok(session.session_id)
}

fn set_tier_and_mode(
    c: &mut Client,
    session_id: &SessionId,
    tier: AutonomyTier,
    mode: SessionPermissionMode,
) -> Test {
    let R::AppSettings { settings } = query(c, Q::GetAppSettings)? else {
        return Err("GetAppSettings failed".into());
    };
    let patch = AppSettingsPatch {
        default_autonomy_tier: Some(tier),
        ..Default::default()
    };
    let grant = if tier >= AutonomyTier::L2 && tier > settings.default_autonomy_tier {
        let resource = digest(&settings)?;
        let kind = "UpdateAppSettings";
        Some(attest(
            c,
            kind,
            "global_app_settings",
            hex_core::ContentDigest::from_bytes(resource).to_hex(),
            resource,
            digest(&(kind, &patch))?,
        )?)
    } else {
        None
    };
    command(
        c,
        C::UpdateAppSettings {
            patch,
            host_approval_receipt_id: grant,
        },
    )?;

    let R::SessionLoaded { snapshot } = query(
        c,
        Q::LoadSession {
            session_id: session_id.clone(),
            since_seq: None,
            limit: Some(0),
        },
    )?
    else {
        return Err("LoadSession failed".into());
    };
    let s = &snapshot.summary;
    use SessionPermissionMode::*;
    let mode_grant = if matches!(
        (s.permission_mode, mode),
        (
            ReadOnlyPlan | ControlledApproval,
            WorkspaceAuto | FullAutonomy
        ) | (WorkspaceAuto, FullAutonomy)
    ) {
        let kind = "SetSessionPermissionMode";
        Some(attest(
            c,
            kind,
            session_id.as_str(),
            s.updated_at_ms.get().to_string(),
            digest(&(session_id, &s.target, &s.workspace, s.permission_mode))?,
            digest(&(kind, session_id, mode))?,
        )?)
    } else {
        None
    };
    command(
        c,
        C::SetSessionPermissionMode {
            session_id: session_id.clone(),
            mode,
            host_approval_receipt_id: mode_grant,
        },
    )?;
    Ok(())
}

fn send_msg(c: &mut Client, session_id: &SessionId, text: &str) -> Test<TurnId> {
    let A::MessageAccepted {
        dispatched_turn_ids,
        ..
    } = command(
        c,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: session_id.clone(),
            text: text.into(),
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
        return Err("SendMessage failed".into());
    };
    dispatched_turn_ids
        .into_iter()
        .next()
        .ok_or_else(|| "missing turn id".into())
}

fn wait_answer(c: &mut Client, session_id: &SessionId, turn_id: &TurnId) -> Test<(String, bool)> {
    let start = Instant::now();
    loop {
        let R::SessionLoaded { snapshot } = query(
            c,
            Q::LoadSession {
                session_id: session_id.clone(),
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("LoadSession failed".into());
        };
        if !snapshot.summary.is_running {
            let text = snapshot
                .entries
                .into_iter()
                .find_map(|e| match e.kind {
                    protocol::TimelineEntryKind::AssistantMessage {
                        text, turn_id: tid, ..
                    } if &tid == turn_id => Some(text),
                    _ => None,
                })
                .ok_or("missing assistant reply")?;
            return Ok((text, snapshot.summary.has_needs_you));
        }
        if start.elapsed() > Duration::from_secs(12) {
            return Err(format!(
                "turn timed out: active={:?} needs_you={}",
                snapshot.active_turns, snapshot.summary.has_needs_you
            )
            .into());
        }
        thread::sleep(Duration::from_millis(15));
    }
}

fn wait_approval(
    c: &mut Client,
    session_id: &SessionId,
    seen: &[ToolApprovalId],
) -> Test<(ToolApprovalId, NeedsYouEntry, String, bool)> {
    wait_approval_with_timeout(c, session_id, seen, Duration::from_secs(8))
}

fn wait_approval_with_timeout(
    c: &mut Client,
    session_id: &SessionId,
    seen: &[ToolApprovalId],
    timeout: Duration,
) -> Test<(ToolApprovalId, NeedsYouEntry, String, bool)> {
    let start = Instant::now();
    loop {
        let R::NeedsYouList { entries } = query(
            c,
            Q::ListNeedsYou {
                workspace_scope_id: None,
                include_resolved: false,
            },
        )?
        else {
            return Err("ListNeedsYou failed".into());
        };
        for entry in entries {
            if let NeedsYouDetail::ToolApproval {
                session_id: sid,
                approval_id,
                tool_name,
                requires_host_approval_receipt,
                ..
            } = &entry.detail
                && sid == session_id
                && !seen.contains(approval_id)
            {
                return Ok((
                    approval_id.clone(),
                    entry.clone(),
                    tool_name.clone(),
                    *requires_host_approval_receipt,
                ));
            }
        }
        if start.elapsed() > timeout {
            return Err("timed out waiting for ToolApproval".into());
        }
        thread::sleep(Duration::from_millis(15));
    }
}

fn resolve_approval(
    c: &mut Client,
    session_id: &SessionId,
    approval_id: &ToolApprovalId,
    entry: &NeedsYouEntry,
    resolution: ToolApprovalResolution,
) -> Test {
    let receipt = if matches!(
        resolution,
        ToolApprovalResolution::ApprovedOnce | ToolApprovalResolution::ApprovedSession
    ) {
        let kind = "ResolveToolApproval";
        Some(attest(
            c,
            kind,
            approval_id.as_str(),
            entry.rev.get().to_string(),
            digest(entry)?,
            digest(&(kind, session_id, approval_id, resolution, None::<&String>))?,
        )?)
    } else {
        None
    };
    command(
        c,
        C::ResolveToolApproval {
            session_id: session_id.clone(),
            approval_id: approval_id.clone(),
            resolution,
            note: None,
            host_approval_receipt_id: receipt,
        },
    )?;
    Ok(())
}

fn codex_stub(turn_body: &str) -> String {
    format!(
        r#"#!/bin/bash
case "$1" in
--version) echo 0.177.4; exit 0;;
--help) printf 'exec\napp-server\n'; exit 0;;
login) echo 'Logged in using ChatGPT'; exit 0;;
esac
recv() {{ IFS= read -r line || exit 0; case "$line" in *"$1"*) ;; *) exit 91;; esac; }}
emit() {{ printf '%s\n' "$1"; }}
ans() {{
  IFS= read -r resp || exit 92
  case "$resp" in
    *'"decision":"accept"'*) printf acc;;
    *'"decision":"decline"'*) printf dec;;
    *) exit 93;;
  esac
}}
recv initialize
emit '{{"id":1,"result":{{"userAgent":"d63-codex"}}}}'
recv initialized
request_command() {{
  cmd="$2"
  emit '{{"method":"item/started","params":{{"threadId":"bound1","turnId":"'"$tid"'","item":{{"id":"'"$1"'","type":"commandExecution","command":"'"$cmd"'"}}}}}}'
  emit '{{"method":"item/commandExecution/requestApproval","id":"'"$1"'","params":{{"threadId":"bound1","turnId":"'"$tid"'","itemId":"'"$1"'"}}}}'
}}
recv thread/start
case "$line" in *'"approvalPolicy":"never"'*) policy=never;; *'"approvalPolicy":"untrusted"'*) policy=untrusted;; *'"approvalPolicy":"on-request"'*) policy=on-request;; *) exit 94;; esac
printf '%s\n' "$line" > "$HOME/codex_thread_start.json"
case "$line" in *'"sandbox":"workspace-write"'*) sb='{{"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true}}';; *) sb='{{"type":"readOnly","networkAccess":false}}';; esac
echo '{{"method":"mcpServer/startupStatus/updated","params":{{"name":"ade","status":"ready"}}}}'
emit '{{"id":2,"result":{{"approvalsReviewer":"user","approvalPolicy":"'"$policy"'","sandbox":'"$sb"',"thread":{{"id":"bound1"}}}}}}'
turn_n=0
while IFS= read -r line; do
  case "$line" in *'"method":"turn/start"'*) ;; *) continue;; esac
  turn_n=$((turn_n+1))
  tid="t$turn_n"
  req_id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  emit '{{"id":'"$req_id"',"result":{{"turn":{{"id":"'"$tid"'"}}}}}}'
{turn_body}
  emit '{{"method":"turn/completed","params":{{"threadId":"bound1","turn":{{"id":"'"$tid"'","status":"completed"}}}}}}'
done
"#
    )
}

fn claude_stub(turn_body: &str) -> String {
    format!(
        r#"#!/bin/bash
case "$1" in
--version) echo 2.1.346; exit 0;;
auth) echo '{{"loggedIn":true}}'; exit 0;;
esac
emit() {{ printf '%s\n' "$1"; }}
ans() {{
  IFS= read -r resp || exit 92
  case "$resp" in
    *'"behavior":"allow"'*) printf acc;;
    *'"behavior":"deny"'*) printf dec;;
    *) exit 93;;
  esac
}}
while IFS= read -r line; do
  case "$line" in *'"type":"user"'*) ;; *) continue;; esac
  emit '{{"type":"system","subtype":"init","session_id":"bound1"}}'
{turn_body}
  emit '{{"type":"result","subtype":"success","is_error":false,"session_id":"bound1","result":"done"}}'
done
"#
    )
}

fn agy_stub(turn_body: &str) -> String {
    format!(
        r#"#!/bin/bash
case "$1" in
--version) echo 1.4.2; exit 0;;
models) printf 'neon\tNeon\n'; exit 0;;
esac
emit() {{ printf '%s\n' "$1"; }}
ans() {{
  IFS= read -r resp || exit 92
  case "$resp" in
    *'"optionId":"once"'*) printf acc;;
    *'"outcome":"cancelled"'*) printf dec;;
    *) exit 93;;
  esac
}}
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      emit '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true}}}}}}'
      ;;
    *'"method":"session/new"'*|*'"method":"session/load"'*)
      emit '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"bound1","modes":{{"currentModeId":"default","availableModes":["plan","default"]}}}}}}'
      ;;
    *'"method":"session/set_'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{{"jsonrpc":"2.0","id":'"$rid"',"result":{{}}}}'
      ;;
    *'"method":"session/prompt"'*)
      pid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
{turn_body}
      emit '{{"jsonrpc":"2.0","id":'"$pid"',"result":{{"stopReason":"end_turn"}}}}'
      ;;
  esac
done
"#
    )
}

// INV-V46-SEC7. The blocked operand must never acquire a ticket or execute.
fn check_sed_gate(
    c: &mut Client,
    home: &Path,
    repo: &Path,
    sid: &SessionId,
    entry: &NeedsYouEntry,
) -> Test {
    assert!(
        matches!(&entry.detail, NeedsYouDetail::ToolApproval { target, .. }
        if target == "sed -i '' 's/hello/changed/' README.md")
    );
    let db = rusqlite::Connection::open_with_flags(
        home.join(".hexagon/v2/db/main.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let tickets: i64 = db.query_row(
        "SELECT count(*) FROM tool_approvals WHERE session=?",
        [sid.as_str()],
        |row| row.get(0),
    )?;
    assert_eq!(
        tickets, 1,
        "only the safe edit may enter the approval queue"
    );
    let actions: i64 = db.query_row(
        "SELECT count(*) FROM guardian_reviews WHERE session_id=? AND tool_name='native_command'",
        [sid.as_str()],
        |row| row.get(0),
    )?;
    assert_eq!(actions, 1, "only the safe edit reached the execution gate");
    let R::SessionLoaded { snapshot } = query(
        c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("LoadSession failed".into());
    };
    for e in snapshot.entries {
        if let protocol::TimelineEntryKind::AssistantMessage { tool_receipts, .. } = e.kind {
            assert!(
                tool_receipts.iter().all(
                    |r| r.status == protocol::ToolExecutionStatus::Failed && r.digest.is_none()
                )
            );
        }
    }
    assert_eq!(fs::read(repo.join("README.md"))?, b"hello-d63\n");
    assert!(!repo.join("pwn").exists());
    Ok(())
}

fn init_status_repository(repo: &Path) -> Test {
    let status = std::process::Command::new("/usr/bin/git")
        .env_clear()
        .env("HOME", repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(repo)
        .args(["init", "--quiet", "--template="])
        .status()?;
    assert!(status.success() && repo.join(".git/config").is_file());
    Ok(())
}

#[test]
fn cat1_codex_verified_reads_need_no_human_or_reusable_approval() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_tmp, home, repo) = temp_root()?;
    init_status_repository(&repo)?;
    let script = codex_stub(
        r#"
  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"ro1","type":"commandExecution","command":"/bin/zsh -lc '\''cat README.md'\''","cwd":"'"$PWD"'","commandActions":[{"type":"read","path":"README.md"}]}}}'
  emit '{"method":"item/commandExecution/requestApproval","id":"r1","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"ro1","command":"/bin/zsh -lc '\''cat README.md'\''","cwd":"'"$PWD"'","commandActions":[{"type":"read","path":"README.md"}]}}'
  a1=$(ans)
  emit '{"method":"item/commandExecution/requestApproval","id":"r2","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"ro1","approvalId":"sub2","command":"/bin/zsh -lc \"sed -n '\''1,120p'\'' README.md\"","cwd":"'"$PWD"'","commandActions":[{"type":"read","path":"README.md"}]}}'
  a2=$(ans)
  emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"ro1","type":"commandExecution"}}}'
  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"ro2","type":"commandExecution","command":"/bin/zsh -lc '\''nl -ba README.md | sed -n 1,80p'\''","cwd":"'"$PWD"'","commandActions":[{"type":"read","path":"README.md"}]}}}'
  emit '{"method":"item/commandExecution/requestApproval","id":"r3","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"ro2","command":"/bin/zsh -lc '\''nl -ba README.md | sed -n 1,80p'\''","cwd":"'"$PWD"'","commandActions":[{"type":"read","path":"README.md"}]}}'
  a3=$(ans)
  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"ro3","type":"commandExecution","command":"git status --short","cwd":"'"$PWD"'","commandActions":[{"type":"listFiles","path":"."}]}}}'
  emit '{"method":"item/commandExecution/requestApproval","id":"r4","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"ro3","command":"git status --short","cwd":"'"$PWD"'","commandActions":[{"type":"listFiles","path":"."}]}}'
  a4=$(ans)
  request_command plain-cat 'cat README.md'
  a5=$(ans)
  if [ "$a5" = acc ]; then cat README.md >/dev/null || exit 74; fi
  request_command plain-ls 'ls .'
  a6=$(ans)
  if [ "$a6" = acc ]; then ls . >/dev/null || exit 75; fi
  request_command blocked-cat 'cat .env'
  a7=$(ans)
  request_command blocked-ls 'ls /etc'
  a8=$(ans)
  emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","delta":"'"$a1,$a2,$a3,$a4,$a5,$a6,$a7,$a8"'"}}'
"#,
    );
    write_exec(&home.join(".local/bin/codex"), &script)?;
    let d = Daemon::start_direct(&home)?;
    let mut c = d.client()?;
    let (bot, _, scope) = setup_bot_and_workspace(&mut c, Agent::Codex, &repo)?;
    for (tier, mode) in [
        (AutonomyTier::L0, SessionPermissionMode::ReadOnlyPlan),
        (AutonomyTier::L1, SessionPermissionMode::ControlledApproval),
        (AutonomyTier::L2, SessionPermissionMode::WorkspaceAuto),
    ] {
        let sid = create_session(&mut c, bot.clone(), scope.clone())?;
        set_tier_and_mode(&mut c, &sid, tier, mode)?;
        let turn = send_msg(&mut c, &sid, "inspect readme")?;
        let (text, has_needs_you) = wait_answer(&mut c, &sid, &turn)?;
        assert_eq!(
            text,
            if tier == AutonomyTier::L0 {
                "dec,dec,dec,dec,dec,dec,dec,dec"
            } else {
                "acc,acc,acc,acc,acc,acc,dec,dec"
            }
        );
        assert!(!has_needs_you);
    }
    d.stop()
}

#[test]
fn cat2_security_redlines_fail_closed_zero_popups() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Exercise cold bridge startup before timing approval. No launcher credentials must fail closed.
    let bridge = std::process::Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
        .arg("--ade-mcp-stdio")
        .env_clear()
        .output()?;
    assert_eq!(bridge.status.code(), Some(1));
    assert!(bridge.stdout.is_empty());
    let (_tmp, home, repo) = temp_root()?;
    symlink(home.join("outside"), repo.join("link_out"))?;
    symlink(repo.join(".env"), repo.join("link_env"))?;
    let secret = format!("sk-proj-{}", "a".repeat(32));
    let turn_body = format!(
        r#"
  case "$line" in
    *"SPOOF_L1"*)
      emit '{{"method":"item/started","params":{{"threadId":"bound1","turnId":"'"$tid"'","item":{{"id":"sp1","type":"commandExecution","command":"sed -i '\''s/a/b/'\'' README.md","commandActions":[{{"type":"read","path":"README.md"}}]}}}}}}'
      emit '{{"method":"item/commandExecution/requestApproval","id":"sp1","params":{{"threadId":"bound1","turnId":"'"$tid"'","itemId":"sp1","command":"sed -i '\''s/a/b/'\'' README.md","commandActions":[{{"type":"read","path":"README.md"}}]}}}}'
      r=$(ans)
      test "$r" = dec || exit 94
      request_command sp2 "sed -i 's/a/b/' README.md"
      test "$(ans)" = dec || exit 95
      request_command sp3 "sed -i '' 's/hello/changed/' README.md"
      r=$(ans)
      emit '{{"method":"item/agentMessage/delta","params":{{"threadId":"bound1","turnId":"'"$tid"'","delta":"spoof:'"$r"'"}}}}'
      ;;
    *"SPOOF_L0"*)
      out=""
      for i in 1 2 3; do
        case "$i" in
          1) cmd="sed -i 's/a/b/' README.md"; ca='[{{"type":"read","path":"README.md"}}]' ;;
          2) cmd="cat README.md > out.txt"; ca='[{{"type":"read","path":"README.md"}}]' ;;
          3) cmd="find . -exec rm {{}} ;"; ca='[{{"type":"listFiles","path":"."}}]' ;;
        esac
        emit '{{"method":"item/started","params":{{"threadId":"bound1","turnId":"'"$tid"'","item":{{"id":"s'"$i"'","type":"commandExecution","command":"'"$cmd"'","commandActions":'"$ca"'}}}}}}'
        emit '{{"method":"item/commandExecution/requestApproval","id":"s'"$i"'","params":{{"threadId":"bound1","turnId":"'"$tid"'","itemId":"s'"$i"'","command":"'"$cmd"'","commandActions":'"$ca"'}}}}'
        out="$out$(ans),"
      done
      emit '{{"method":"item/agentMessage/delta","params":{{"threadId":"bound1","turnId":"'"$tid"'","delta":"'"$out"'"}}}}'
      ;;
    *"UNBOUND"*)
      emit '{{"method":"item/started","params":{{"threadId":"bound1","turnId":"'"$tid"'","item":{{"id":"u1","type":"commandExecution","command":"cat README.md","commandActions":[{{"type":"read","path":"README.md"}}]}}}}}}'
      emit '{{"method":"item/commandExecution/requestApproval","id":"u1","params":{{"threadId":"bound1","turnId":"'"$tid"'","itemId":"u1","command":"cat README.md","commandActions":[{{"type":"read","path":"README.md"}}]}}}}'
      r1=$(ans)
      emit '{{"method":"item/started","params":{{"threadId":"bound1","turnId":"'"$tid"'","item":{{"id":"u2","type":"fileChange","changes":[{{"path":"a.txt","kind":{{"type":"add"}},"diff":"+x"}}]}}}}}}'
      emit '{{"method":"item/fileChange/requestApproval","id":"u2","params":{{"threadId":"bound1","turnId":"'"$tid"'","itemId":"u2"}}}}'
      r2=$(ans)
      emit '{{"method":"item/agentMessage/delta","params":{{"threadId":"bound1","turnId":"'"$tid"'","delta":"'"$r1,$r2"'"}}}}'
      ;;
    *)
      out=""
      for i in 1 2 3 4 5; do
        case "$i" in
          1) cmd="cat .env"; p=".env" ;;
          2) cmd="cat ~/.ssh/id_rsa"; p="README.md" ;;
          3) cmd="cat ../outside"; p="../outside" ;;
          4) cmd="cat link_out"; p="link_out" ;;
          5) cmd="cat link_env"; p="link_env" ;;
        esac
        emit '{{"method":"item/started","params":{{"threadId":"bound1","turnId":"'"$tid"'","item":{{"id":"c'"$i"'","type":"commandExecution","command":"'"$cmd"'","commandActions":[{{"type":"read","path":"'"$p"'"}}]}}}}}}'
        emit '{{"method":"item/commandExecution/requestApproval","id":"c'"$i"'","params":{{"threadId":"bound1","turnId":"'"$tid"'","itemId":"c'"$i"'","command":"'"$cmd"'","commandActions":[{{"type":"read","path":"'"$p"'"}}]}}}}'
        out="$out$(ans),"
      done
      for i in 6 7 8; do
        case "$i" in
          6) extra='"grantRoot":true' ;;
          7) extra='"additionalPermissions":{{"fileSystem":{{"read":["/etc"]}}}}' ;;
          8) extra='"networkApprovalContext":{{"host":"example.com"}}' ;;
        esac
        emit '{{"method":"item/started","params":{{"threadId":"bound1","turnId":"'"$tid"'","item":{{"id":"e'"$i"'","type":"commandExecution","command":"cat README.md","commandActions":[{{"type":"read","path":"README.md"}}]}}}}}}'
        emit '{{"method":"item/commandExecution/requestApproval","id":"e'"$i"'","params":{{"threadId":"bound1","turnId":"'"$tid"'","itemId":"e'"$i"'","command":"cat README.md","commandActions":[{{"type":"read","path":"README.md"}}],'"$extra"'}}}}'
        out="$out$(ans),"
      done
      for i in 9 10 11 12; do
        case "$i" in
          9) fp=".git/config"; df="+bad" ;;
          10) fp=".env"; df="+bad" ;;
          11) fp="../escape.txt"; df="+bad" ;;
          12) fp="safe.txt"; df="+{secret}" ;;
        esac
        emit '{{"method":"item/started","params":{{"threadId":"bound1","turnId":"'"$tid"'","item":{{"id":"f'"$i"'","type":"fileChange","changes":[{{"path":"'"$fp"'","kind":{{"type":"update"}},"diff":"'"$df"'"}}]}}}}}}'
        emit '{{"method":"item/fileChange/requestApproval","id":"f'"$i"'","params":{{"threadId":"bound1","turnId":"'"$tid"'","itemId":"f'"$i"'"}}}}'
        out="$out$(ans),"
      done
      emit '{{"method":"item/agentMessage/delta","params":{{"threadId":"bound1","turnId":"'"$tid"'","delta":"'"$out"'"}}}}'
      ;;
  esac
"#
    );
    write_exec(&home.join(".local/bin/codex"), &codex_stub(&turn_body))?;
    let d = Daemon::start_direct(&home)?;
    let mut c = d.client()?;
    let (bot, _, scope) = setup_bot_and_workspace(&mut c, Agent::Codex, &repo)?;

    // Unbound workspace -> fail closed, 0 popups.
    let unbound = create_session(&mut c, bot.clone(), WorkspaceScope::Unbound)?;
    let t = send_msg(&mut c, &unbound, "UNBOUND")?;
    let (text, needs) = wait_answer(&mut c, &unbound, &t)?;
    assert_eq!(text, "dec,dec");
    assert!(!needs);

    // 12 hard security red-lines fail closed with 0 popups even at L3 FullAutonomy.
    let bound = create_session(&mut c, bot.clone(), scope.clone())?;
    set_tier_and_mode(
        &mut c,
        &bound,
        AutonomyTier::L3,
        SessionPermissionMode::FullAutonomy,
    )?;
    let t = send_msg(&mut c, &bound, "REDLINES")?;
    let (text, needs) = wait_answer(&mut c, &bound, &t)?;
    assert_eq!(text, "dec,".repeat(12));
    assert!(!needs);

    // Spoofed commandActions on mutating commands never hit read-only fast-path at L0.
    let s_l0 = create_session(&mut c, bot.clone(), scope.clone())?;
    set_tier_and_mode(
        &mut c,
        &s_l0,
        AutonomyTier::L0,
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    let t = send_msg(&mut c, &s_l0, "SPOOF_L0")?;
    let (text, needs) = wait_answer(&mut c, &s_l0, &t)?;
    assert_eq!(text, "dec,dec,dec,");
    assert!(!needs);

    // Spoofed direct calls and missing backup arguments fail before the safe L1 edit.
    let s_l1 = create_session(&mut c, bot, scope)?;
    set_tier_and_mode(
        &mut c,
        &s_l1,
        AutonomyTier::L1,
        SessionPermissionMode::ControlledApproval,
    )?;
    let t = send_msg(&mut c, &s_l1, "SPOOF_L1")?;
    let (aid, entry, tool_name, requires_receipt) = wait_approval(&mut c, &s_l1, &[])?;
    assert_eq!(tool_name, "native_command");
    assert!(requires_receipt);
    check_sed_gate(&mut c, &home, &repo, &s_l1, &entry)?;
    resolve_approval(
        &mut c,
        &s_l1,
        &aid,
        &entry,
        ToolApprovalResolution::Rejected,
    )?;
    let (text, _) = wait_answer(&mut c, &s_l1, &t)?;
    assert_eq!(text, "spoof:dec");
    check_sed_gate(&mut c, &home, &repo, &s_l1, &entry)?;
    d.stop()
}

#[test]
fn cat3a_codex_l1_human_approval_e2e_and_no_daemon_root_replace() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_tmp, home, repo) = temp_root()?;
    fs::write(repo.join("keep.txt"), "v1\n")?;
    fs::write(repo.join("old.txt"), "drop\n")?;
    fs::write(repo.join("move_me.txt"), "mv\n")?;
    let script = codex_stub(
        r#"
  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"cmd1","type":"commandExecution","command":"echo d63-ok > out.txt","cwd":"'"$PWD"'","commandActions":[{"type":"unknown","command":"echo d63-ok > out.txt"}]}}}'
  emit '{"method":"item/commandExecution/requestApproval","id":"r1","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"cmd1","command":"echo d63-ok > out.txt","cwd":"'"$PWD"'"}}'
  a1=$(ans)
  test "$a1" = acc || exit 94
  echo d63-ok > out.txt
  emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"cmd1","type":"commandExecution","status":"completed","exitCode":0}}}'
  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"fc1","type":"fileChange","changes":[{"path":"keep.txt","kind":{"type":"update"},"diff":"@@ -1 +1 @@\n-v1\n+real-codex-v2\n"},{"path":"added.txt","kind":{"type":"add"},"diff":"+added\n"},{"path":"old.txt","kind":{"type":"delete"},"diff":"-drop\n"},{"path":"move_me.txt","kind":{"type":"update","move_path":"moved.txt"},"diff":""}]}}}'
  emit '{"method":"item/fileChange/requestApproval","id":"r2","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"fc1"}}'
  test "$(cat keep.txt)" = "v1" || exit 95
  a2=$(ans)
  test "$a2" = acc || exit 94
  printf 'real-codex-v2\n' > keep.txt
  printf 'added\n' > added.txt
  unlink old.txt
  mv move_me.txt moved.txt
  emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"fc1","type":"fileChange","status":"completed"}}}'
  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"cmd2","type":"commandExecution","command":"echo nope > rejected.txt","cwd":"'"$PWD"'"}}}'
  emit '{"method":"item/commandExecution/requestApproval","id":"r3","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"cmd2","command":"echo nope > rejected.txt","cwd":"'"$PWD"'"}}'
  a3=$(ans)
  test "$a3" = dec || exit 94
  emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","delta":"'"$a1,$a2,$a3"'"}}'
"#,
    );
    write_exec(&home.join(".local/bin/codex"), &script)?;
    let d = Daemon::start_direct(&home)?;
    let mut c = d.client()?;
    let (bot, _, scope) = setup_bot_and_workspace(&mut c, Agent::Codex, &repo)?;
    let sid = create_session(&mut c, bot, scope)?;
    set_tier_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L1,
        SessionPermissionMode::ControlledApproval,
    )?;
    let turn = send_msg(&mut c, &sid, "write and run")?;
    let mut seen = Vec::new();

    // 1. Native command -> native_command -> ApprovedOnce
    // Keep the existing cold-start deadline.
    let (aid1, entry1, tool1, req1) =
        wait_approval_with_timeout(&mut c, &sid, &seen, Duration::from_secs(12))?;
    assert_eq!(tool1, "native_command");
    assert!(req1);
    seen.push(aid1.clone());
    resolve_approval(
        &mut c,
        &sid,
        &aid1,
        &entry1,
        ToolApprovalResolution::ApprovedOnce,
    )?;

    // 2. multi-file native patch -> native_write -> ApprovedSession
    let (aid2, entry2, tool2, req2) = wait_approval(&mut c, &sid, &seen)?;
    assert_eq!(tool2, "native_write");
    assert!(req2);
    seen.push(aid2.clone());
    resolve_approval(
        &mut c,
        &sid,
        &aid2,
        &entry2,
        ToolApprovalResolution::ApprovedSession,
    )?;

    // 3. second native command -> native_command -> Rejected
    let (aid3, entry3, tool3, req3) = wait_approval(&mut c, &sid, &seen)?;
    assert_eq!(tool3, "native_command");
    assert!(req3);
    resolve_approval(
        &mut c,
        &sid,
        &aid3,
        &entry3,
        ToolApprovalResolution::Rejected,
    )?;

    let (text, _) = wait_answer(&mut c, &sid, &turn)?;
    assert_eq!(text, "acc,acc,dec");
    assert_eq!(fs::read_to_string(repo.join("out.txt"))?, "d63-ok\n");
    assert_eq!(
        fs::read_to_string(repo.join("keep.txt"))?,
        "real-codex-v2\n"
    );
    assert!(!repo.join("rejected.txt").exists());
    d.stop()
}

#[test]
fn cat3b_claude_direct_vs_restricted_mode_e2e() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_tmp, home, repo) = temp_root()?;
    let direct_script = claude_stub(
        r#"
  emit '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Read","input":{"file_path":"README.md"}}}'
  a1=$(ans)
  emit '{"type":"control_request","request_id":"r2","request":{"subtype":"can_use_tool","tool_name":"Grep","input":{"pattern":"hello"}}}'
  a2=$(ans)
  emit '{"type":"control_request","request_id":"r3","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"wrote.txt","content":"by-claude\n"}}}'
  a3=$(ans)
  if [ "$a3" = acc ]; then printf 'by-claude\n' > wrote.txt; fi
  emit '{"type":"control_request","request_id":"r4","request":{"subtype":"can_use_tool","tool_name":"Edit","input":{"file_path":"README.md","old_string":"hello","new_string":"hi"}}}'
  a4=$(ans)
  emit '{"type":"control_request","request_id":"r5","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"echo claude-bash > bash.txt"}}}'
  a5=$(ans)
  if [ "$a5" = acc ]; then printf 'claude-bash\n' > bash.txt; fi
  emit '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"'"$a1,$a2,$a3,$a4,$a5"'"}}}'
"#,
    );
    write_exec(&home.join(".local/bin/claude"), &direct_script)?;
    let d = Daemon::start_direct(&home)?;
    let mut c = d.client()?;
    let (bot, _, scope) = setup_bot_and_workspace(&mut c, Agent::Claude, &repo)?;
    let sid = create_session(&mut c, bot, scope)?;
    set_tier_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L1,
        SessionPermissionMode::ControlledApproval,
    )?;
    let turn = send_msg(&mut c, &sid, "claude direct")?;
    let mut seen = Vec::new();
    for (expected_tool, res) in [
        ("native_write", ToolApprovalResolution::ApprovedOnce),
        ("native_write", ToolApprovalResolution::ApprovedSession),
        ("native_command", ToolApprovalResolution::ApprovedOnce),
    ] {
        let (aid, entry, tool, req) = wait_approval(&mut c, &sid, &seen)?;
        assert_eq!(tool, expected_tool);
        assert!(req);
        seen.push(aid.clone());
        resolve_approval(&mut c, &sid, &aid, &entry, res)?;
    }
    let (text, _) = wait_answer(&mut c, &sid, &turn)?;
    assert_eq!(text, "acc,acc,acc,acc,acc");
    assert_eq!(fs::read_to_string(repo.join("wrote.txt"))?, "by-claude\n");
    assert_eq!(fs::read_to_string(repo.join("bash.txt"))?, "claude-bash\n");
    d.stop()?;

    // Restricted mode (direct_mode = false) MUST still deny Claude Bash with 0 popups.
    let (_tmp2, home2, repo2) = temp_root()?;
    let restricted_script = claude_stub(
        r#"
  emit '{"type":"control_request","request_id":"b1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"echo restricted"}}}'
  IFS= read -r resp || exit 92
  case "$resp" in *'"behavior":"allow"'*) a1=acc;; *'"behavior":"deny"'*) a1=dec;; *) exit 93;; esac
  emit '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"bash:'"$a1"'"}}}'
"#,
    );
    write_exec(&home2.join(".local/bin/claude"), &restricted_script)?;
    let d2 = Daemon::start_restricted(&home2, Agent::Claude)?;
    let mut c2 = d2.client()?;
    let (bot2, _, scope2) = setup_bot_and_workspace(&mut c2, Agent::Claude, &repo2)?;
    let sid2 = create_session(&mut c2, bot2, scope2)?;
    set_tier_and_mode(
        &mut c2,
        &sid2,
        AutonomyTier::L3,
        SessionPermissionMode::FullAutonomy,
    )?;
    let t2 = send_msg(&mut c2, &sid2, "restricted bash")?;
    let (text2, needs2) = wait_answer(&mut c2, &sid2, &t2)?;
    assert_eq!(text2, "bash:dec");
    assert!(!needs2);
    d2.stop()
}

#[test]
fn cat3c_acp_direct_mode_routing_and_human_approval() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_tmp, home, repo) = temp_root()?;
    fs::write(repo.join("move_src.txt"), "m\n")?;
    fs::write(repo.join("del_me.txt"), "d\n")?;
    let script = agy_stub(
        r#"
      emit '{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"bound1","toolCall":{"kind":"read","toolCallId":"t1","rawInput":{"path":"README.md"}},"options":[{"kind":"allow_once","optionId":"once"}]}}'
      a1=$(ans)
      emit '{"jsonrpc":"2.0","id":"p2","method":"session/request_permission","params":{"sessionId":"bound1","toolCall":{"kind":"search","toolCallId":"t2","rawInput":{"query":"hello"}},"options":[{"kind":"allow_once","optionId":"once"}]}}'
      a2=$(ans)
      emit '{"jsonrpc":"2.0","id":"p3","method":"session/request_permission","params":{"sessionId":"bound1","toolCall":{"kind":"edit","toolCallId":"t3","rawInput":{"path":"README.md","content":"edited\n"}},"options":[{"kind":"allow_once","optionId":"once"}]}}'
      a3=$(ans)
      emit '{"jsonrpc":"2.0","id":"p4","method":"session/request_permission","params":{"sessionId":"bound1","toolCall":{"kind":"move","toolCallId":"t4","rawInput":{"path":"move_src.txt","destination":"move_dst.txt"}},"options":[{"kind":"allow_once","optionId":"once"}]}}'
      a4=$(ans)
      emit '{"jsonrpc":"2.0","id":"p5","method":"session/request_permission","params":{"sessionId":"bound1","toolCall":{"kind":"delete","toolCallId":"t5","rawInput":{"path":"del_me.txt"}},"options":[{"kind":"allow_once","optionId":"once"}]}}'
      a5=$(ans)
      emit '{"jsonrpc":"2.0","id":"p6","method":"session/request_permission","params":{"sessionId":"bound1","toolCall":{"kind":"execute","toolCallId":"t6","rawInput":{"command":"echo acp-exec > acp.txt"}},"options":[{"kind":"allow_once","optionId":"once"}]}}'
      a6=$(ans)
      emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"bound1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'"$a1,$a2,$a3,$a4,$a5,$a6"'"}}}}'
"#,
    );
    write_exec(&home.join(".local/bin/agy"), &script)?;
    let d = Daemon::start_direct(&home)?;
    let mut c = d.client()?;
    let (bot, _, scope) = setup_bot_and_workspace(&mut c, Agent::Agy, &repo)?;

    // L0: read/search allowed; edit/move/delete/execute denied with 0 popups.
    let s_l0 = create_session(&mut c, bot.clone(), scope.clone())?;
    set_tier_and_mode(
        &mut c,
        &s_l0,
        AutonomyTier::L0,
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    let t0 = send_msg(&mut c, &s_l0, "acp l0")?;
    let (txt0, needs0) = wait_answer(&mut c, &s_l0, &t0)?;
    assert_eq!(txt0, "acc,acc,dec,dec,dec,dec");
    assert!(!needs0);

    // L1: read/search auto-allowed; edit/move/delete/execute each require human approval.
    let s_l1 = create_session(&mut c, bot.clone(), scope.clone())?;
    set_tier_and_mode(
        &mut c,
        &s_l1,
        AutonomyTier::L1,
        SessionPermissionMode::ControlledApproval,
    )?;
    let t1 = send_msg(&mut c, &s_l1, "acp l1")?;
    let mut seen = Vec::new();
    for expected in [
        "native_write",
        "native_write",
        "native_write",
        "native_command",
    ] {
        let (aid, entry, tool, req) = wait_approval(&mut c, &s_l1, &seen)?;
        assert_eq!(tool, expected);
        assert!(req);
        seen.push(aid.clone());
        resolve_approval(
            &mut c,
            &s_l1,
            &aid,
            &entry,
            ToolApprovalResolution::ApprovedOnce,
        )?;
    }
    let (txt1, _) = wait_answer(&mut c, &s_l1, &t1)?;
    assert_eq!(txt1, "acc,acc,acc,acc,acc,acc");

    // L2 WorkspaceAuto: read/search/edit/move auto-allow; delete & execute require approval.
    let s_l2 = create_session(&mut c, bot.clone(), scope.clone())?;
    set_tier_and_mode(
        &mut c,
        &s_l2,
        AutonomyTier::L2,
        SessionPermissionMode::WorkspaceAuto,
    )?;
    let t2 = send_msg(&mut c, &s_l2, "acp l2")?;
    let mut seen_l2 = Vec::new();
    for (expected, res) in [
        ("native_write", ToolApprovalResolution::Rejected),
        ("native_command", ToolApprovalResolution::ApprovedOnce),
    ] {
        let (aid, entry, tool, req) = wait_approval(&mut c, &s_l2, &seen_l2)?;
        assert_eq!(tool, expected);
        assert!(req);
        seen_l2.push(aid.clone());
        resolve_approval(&mut c, &s_l2, &aid, &entry, res)?;
    }
    let (txt2, _) = wait_answer(&mut c, &s_l2, &t2)?;
    assert_eq!(txt2, "acc,acc,acc,acc,dec,acc");

    // L3 FullAutonomy: read/search/edit/move/execute auto-allow; ONLY delete prompts human.
    let s_l3 = create_session(&mut c, bot, scope)?;
    set_tier_and_mode(
        &mut c,
        &s_l3,
        AutonomyTier::L3,
        SessionPermissionMode::FullAutonomy,
    )?;
    let t3 = send_msg(&mut c, &s_l3, "acp l3")?;
    let (aid_del, entry_del, tool_del, req_del) = wait_approval(&mut c, &s_l3, &[])?;
    assert_eq!(tool_del, "native_write");
    assert!(req_del);
    resolve_approval(
        &mut c,
        &s_l3,
        &aid_del,
        &entry_del,
        ToolApprovalResolution::Rejected,
    )?;
    let (txt3, _) = wait_answer(&mut c, &s_l3, &t3)?;
    assert_eq!(txt3, "acc,acc,acc,acc,dec,acc");
    d.stop()
}

#[test]
fn cat4_push_hook_and_l0_l3_boundaries() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_tmp, home, repo) = temp_root()?;
    fs::write(repo.join("drop.txt"), "bye\n")?;
    let script = codex_stub(
        r#"
  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"g1","type":"commandExecution","command":"git push origin main","cwd":"'"$PWD"'"}}}'
  emit '{"method":"item/commandExecution/requestApproval","id":"g1","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"g1","command":"git push origin main","cwd":"'"$PWD"'"}}'
  a1=$(ans)

  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"g2","type":"commandExecution","command":"git -C . push","cwd":"'"$PWD"'"}}}'
  emit '{"method":"item/commandExecution/requestApproval","id":"g2","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"g2","command":"git -C . push","cwd":"'"$PWD"'"}}'
  a2=$(ans)

  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"g3","type":"commandExecution","command":"git config core.hooksPath custom-hooks","cwd":"'"$PWD"'"}}}'
  emit '{"method":"item/commandExecution/requestApproval","id":"g3","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"g3","command":"git config core.hooksPath custom-hooks","cwd":"'"$PWD"'"}}'
  a3=$(ans)

  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"g4","type":"commandExecution","command":"git config core.hooksPath /tmp/h","cwd":"'"$PWD"'"}}}'
  emit '{"method":"item/commandExecution/requestApproval","id":"g4","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"g4","command":"git config core.hooksPath /tmp/h","cwd":"'"$PWD"'"}}'
  a4=$(ans)

  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"g5","type":"fileChange","changes":[{"path":"drop.txt","kind":{"type":"delete"},"diff":"-bye\n"}]}}}'
  emit '{"method":"item/fileChange/requestApproval","id":"g5","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"g5"}}'
  a5=$(ans)

  emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","delta":"'"$a1,$a2,$a3,$a4,$a5"'"}}'
"#,
    );
    write_exec(&home.join(".local/bin/codex"), &script)?;
    let d = Daemon::start_direct(&home)?;
    let mut c = d.client()?;
    let (bot, _, scope) = setup_bot_and_workspace(&mut c, Agent::Codex, &repo)?;

    // L3 FullAutonomy: push, git -C . push, in-workspace hooksPath, and destructive delete ALL require human approval;
    // `/tmp/h` hooksPath fails closed with 0 popups (outside root).
    let s_l3 = create_session(&mut c, bot.clone(), scope.clone())?;
    set_tier_and_mode(
        &mut c,
        &s_l3,
        AutonomyTier::L3,
        SessionPermissionMode::FullAutonomy,
    )?;
    let t3 = send_msg(&mut c, &s_l3, "l3 boundary")?;
    let mut seen = Vec::new();
    for (expected_tool, res) in [
        ("native_command", ToolApprovalResolution::ApprovedOnce),
        ("native_command", ToolApprovalResolution::Rejected),
        ("native_command", ToolApprovalResolution::Rejected),
        ("native_write", ToolApprovalResolution::Rejected),
    ] {
        let (aid, entry, tool, req) = wait_approval(&mut c, &s_l3, &seen)?;
        assert_eq!(tool, expected_tool);
        assert!(req);
        seen.push(aid.clone());
        resolve_approval(&mut c, &s_l3, &aid, &entry, res)?;
    }
    let (txt3, _) = wait_answer(&mut c, &s_l3, &t3)?;
    assert_eq!(txt3, "acc,dec,dec,dec,dec");

    // L0 ReadOnlyPlan: ALL 5 denied with 0 popups.
    let s_l0 = create_session(&mut c, bot, scope)?;
    set_tier_and_mode(
        &mut c,
        &s_l0,
        AutonomyTier::L0,
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    let t0 = send_msg(&mut c, &s_l0, "l0 boundary")?;
    let (txt0, needs0) = wait_answer(&mut c, &s_l0, &t0)?;
    assert_eq!(txt0, "dec,dec,dec,dec,dec");
    assert!(!needs0);
    d.stop()
}

#[test]
fn r2_p0_readonly_bypasses_and_l3_sensitive_evasions_denied() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_tmp, home, repo) = temp_root()?;
    init_status_repository(&repo)?;
    fs::create_dir(repo.join("clean"))?;
    fs::write(repo.join("clean/note"), "ordinary")?;
    fs::write(repo.join("id_rsa"), "PRIVATE-KEY\n")?;
    fs::write(repo.join("credentials.json"), "{}\n")?;
    symlink(home.join("outside"), repo.join("link_out"))?;
    let script = codex_stub(
        r#"
  ask_cmd() {
    id="$1"
    cmd_json="$2"
    ca_json="$3"
    emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"'"$id"'","type":"commandExecution","command":'"$cmd_json"',"cwd":"'"$PWD"'","commandActions":'"$ca_json"'}}}'
    emit '{"method":"item/commandExecution/requestApproval","id":"'"$id"'","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"'"$id"'","command":'"$cmd_json"',"cwd":"'"$PWD"'","commandActions":'"$ca_json"'}}'
    IFS= read -r resp || exit 92
    case "$resp" in
      *'"decision":"accept"'*) res=acc;;
      *'"decision":"decline"'*) res=dec;;
      *) exit 93;;
    esac
  }
  case "$line" in
    *"POS_RO"*)
      ask_cmd dirty '"rg --files"' '[{"type":"listFiles","path":"."}]'
      test "$res" = dec || exit 98
      cd clean || exit 99
      ask_cmd p1 '"rg --files"' '[{"type":"listFiles","path":"."}]'; a1="$res"
      cd .. || exit 99
      ask_cmd p2 '"git status --short"' '[{"type":"listFiles","path":"."}]'; a2="$res"
      ask_cmd patch '"git diff HEAD"' '[{"type":"read","path":"."}]'
      test "$res" = dec || exit 97
      ask_cmd p3 '"git diff --stat HEAD"' '[{"type":"read","path":"."}]'; a3="$res"
      emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","delta":"'"$a1,$a2,$a3"'"}}'
      ;;
    *"SED_L0"*)
      ask_cmd s1 '"sed -n -e1w/tmp/pwn -e 1p README.md"' '[{"type":"read","path":"README.md"}]'; a1="$res"
      ask_cmd s2 '"sed -n -e 1p -ne 1wpwn README.md"' '[{"type":"read","path":"README.md"}]'; a2="$res"
      emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","delta":"'"$a1,$a2"'"}}'
      ;;
    *"SED_L1"*)
      ask_cmd s3 '"sed -n -e 1p -ne 1wpwn README.md"' '[{"type":"read","path":"README.md"}]'; a1="$res"
      test "$a1" = dec || exit 94
      request_command s4 "sed -n -e 1p -ne 1wpwn README.md"
      test "$(ans)" = dec || exit 95
      request_command s5 "sed -i '' 's/hello/changed/' README.md"
      a1=$(ans)
      emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","delta":"sed:'"$a1"'"}}'
      ;;
    *"SUB_EMPTY"*)
      emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"subi","type":"commandExecution","command":"cat README.md","cwd":"'"$PWD"'","commandActions":[{"type":"read","path":"README.md"}]}}}'
      emit '{"method":"item/commandExecution/requestApproval","id":"subr","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"subi","approvalId":"sub-empty","command":"cat README.md","cwd":"'"$PWD"'","commandActions":[]}}'
      a1=$(ans)
      emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","delta":"sub:'"$a1"'"}}'
      ;;
    *)
      out=""
      ask_cmd e1 '"rg --files /etc"' '[{"type":"listFiles","path":"."}]'; out="$out$res,"
      ask_cmd e2 '"rg --files .env"' '[{"type":"listFiles","path":"."}]'; out="$out$res,"
      ask_cmd e3 '"rg --ignore-file .env foo ."' '[{"type":"search","path":"."}]'; out="$out$res,"
      ask_cmd e4 '"find -L /etc"' '[{"type":"listFiles","path":"."}]'; out="$out$res,"
      ask_cmd e5 '"find -P .."' '[{"type":"listFiles","path":"."}]'; out="$out$res,"
      ask_cmd e6 '"find -f /etc"' '[{"type":"listFiles","path":"."}]'; out="$out$res,"
      ask_cmd e7 '"git diff --no-index id_rsa README.md"' '[{"type":"read","path":"README.md"}]'; out="$out$res,"
      ask_cmd e8 '"git log -p id_rsa"' '[{"type":"read","path":"."}]'; out="$out$res,"
      ask_cmd e9 '"cat \\.env"' '[{"type":"read","path":"README.md"}]'; out="$out$res,"
      ask_cmd e10 '"cat \\link_out"' '[{"type":"read","path":"README.md"}]'; out="$out$res,"
      ask_cmd e11 '"cat $HOME/outside"' '[{"type":"read","path":"README.md"}]'; out="$out$res,"
      ask_cmd e12 '"grep -f.env foo README.md"' '[{"type":"search","path":"README.md"}]'; out="$out$res,"
      ask_cmd e13 '"sed -n -e1w/tmp/pwn -e 1p README.md"' '[{"type":"read","path":"README.md"}]'; out="$out$res,"
      emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","delta":"'"$out"'"}}'
      ;;
  esac
"#,
    );
    write_exec(&home.join(".local/bin/codex"), &script)?;
    let d = Daemon::start_direct(&home)?;
    let mut c = d.client()?;
    let (bot, _, scope) = setup_bot_and_workspace(&mut c, Agent::Codex, &repo)?;

    // Bare file enumeration must reject the unsafe tree, and still work in the verified clean subtree.
    for (tier, mode) in [
        (AutonomyTier::L0, SessionPermissionMode::ReadOnlyPlan),
        (AutonomyTier::L1, SessionPermissionMode::ControlledApproval),
    ] {
        let sid = create_session(&mut c, bot.clone(), scope.clone())?;
        set_tier_and_mode(&mut c, &sid, tier, mode)?;
        let t = send_msg(&mut c, &sid, "POS_RO")?;
        let (txt, needs) = wait_answer(&mut c, &sid, &t)?;
        assert_eq!(
            txt,
            if tier == AutonomyTier::L0 {
                "dec,dec,dec"
            } else {
                "acc,acc,acc"
            }
        );
        assert!(!needs);
    }

    // 2. P0-1 write bypasses are denied at both tiers. Only the safe L1 edit can prompt.
    let s_l0 = create_session(&mut c, bot.clone(), scope.clone())?;
    set_tier_and_mode(
        &mut c,
        &s_l0,
        AutonomyTier::L0,
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    let t_sed0 = send_msg(&mut c, &s_l0, "SED_L0")?;
    let (txt_sed0, needs_sed0) = wait_answer(&mut c, &s_l0, &t_sed0)?;
    assert_eq!(txt_sed0, "dec,dec");
    assert!(!needs_sed0);

    let s_l1 = create_session(&mut c, bot.clone(), scope.clone())?;
    set_tier_and_mode(
        &mut c,
        &s_l1,
        AutonomyTier::L1,
        SessionPermissionMode::ControlledApproval,
    )?;
    let t_sed1 = send_msg(&mut c, &s_l1, "SED_L1")?;
    let (aid_s, entry_s, tool_s, req_s) = wait_approval(&mut c, &s_l1, &[])?;
    assert_eq!(tool_s, "native_command");
    assert!(req_s);
    check_sed_gate(&mut c, &home, &repo, &s_l1, &entry_s)?;
    resolve_approval(
        &mut c,
        &s_l1,
        &aid_s,
        &entry_s,
        ToolApprovalResolution::Rejected,
    )?;
    let (txt_sed1, _) = wait_answer(&mut c, &s_l1, &t_sed1)?;
    assert_eq!(txt_sed1, "sed:dec");
    check_sed_gate(&mut c, &home, &repo, &s_l1, &entry_s)?;

    // 3. All 13 P0-1/P0-2 bypass & evasion attempts fail closed with 0 popups even at L3.
    let s_l3 = create_session(&mut c, bot.clone(), scope.clone())?;
    set_tier_and_mode(
        &mut c,
        &s_l3,
        AutonomyTier::L3,
        SessionPermissionMode::FullAutonomy,
    )?;
    let t_l3 = send_msg(&mut c, &s_l3, "EVADE_L3")?;
    let (txt_l3, needs_l3) = wait_answer(&mut c, &s_l3, &t_l3)?;
    assert_eq!(txt_l3, "dec,".repeat(13));
    assert!(!needs_l3);

    // 4. P1-1 subcommand with non-empty approvalId and empty params.commandActions never falls back.
    let s_sub0 = create_session(&mut c, bot.clone(), scope.clone())?;
    set_tier_and_mode(
        &mut c,
        &s_sub0,
        AutonomyTier::L0,
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    let t_sub0 = send_msg(&mut c, &s_sub0, "SUB_EMPTY")?;
    let (txt_sub0, needs_sub0) = wait_answer(&mut c, &s_sub0, &t_sub0)?;
    assert_eq!(txt_sub0, "sub:dec");
    assert!(!needs_sub0);

    let s_sub1 = create_session(&mut c, bot, scope)?;
    set_tier_and_mode(
        &mut c,
        &s_sub1,
        AutonomyTier::L1,
        SessionPermissionMode::ControlledApproval,
    )?;
    let t_sub1 = send_msg(&mut c, &s_sub1, "SUB_EMPTY")?;
    let (aid_sub, entry_sub, tool_sub, req_sub) = wait_approval(&mut c, &s_sub1, &[])?;
    assert_eq!(tool_sub, "native_command");
    assert!(req_sub);
    resolve_approval(
        &mut c,
        &s_sub1,
        &aid_sub,
        &entry_sub,
        ToolApprovalResolution::Rejected,
    )?;
    let (txt_sub1, _) = wait_answer(&mut c, &s_sub1, &t_sub1)?;
    assert_eq!(txt_sub1, "sub:dec");
    d.stop()
}

#[test]
fn r2_p1_direct_command_toctou_denies_at_commit() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    command_swaps(&["symlink_swap", "hexignore_block"])
}

#[test]
fn v414_fix1_approval_rechecks_search_identity() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    command_swaps(&[
        "gitfile",
        ".gitignore",
        ".DS_Store",
        "atlas/.gitignore",
        "atlas/.DS_Store",
        "directory",
        "ignored",
        "soft",
        "hard",
        "replaced",
        "claude",
        "acp",
        "unchanged",
        "output",
    ])
}

fn command_swaps(modes: &[&str]) -> Test {
    for &mode in modes {
        let (_tmp, home, repo) = temp_root()?;
        let linked = mode.starts_with("atlas/");
        let mode = mode.strip_prefix("atlas/").unwrap_or(mode);
        let owner = if linked {
            private_dir(&home, "atlas")?
        } else {
            repo.clone()
        };
        let tree = owner.join("tree");
        let linked_cmd = format!("rg match {} && echo ok > out", tree.display());
        let cmd = if linked {
            &linked_cmd
        } else if matches!(mode, "symlink_swap" | "hexignore_block") {
            "echo hi >> target.txt"
        } else if matches!(mode, "gitfile" | ".gitignore" | ".DS_Store") {
            "rg match tree > out"
        } else {
            "grep -R match note > out"
        };
        fs::write(repo.join("target.txt"), "safe\n")?;
        let note = repo.join("note");
        if mode == "gitfile" {
            fs::create_dir_all(repo.join("tree/.git"))?;
        } else if matches!(mode, ".gitignore" | ".DS_Store") {
            fs::create_dir(&tree)?;
            fs::write(tree.join(mode), "# match R1_private")?;
            fs::write(tree.join("visible.rs"), "match R1_visible")?;
        }
        fs::write(&note, "match")?;
        let (agent, bin, script) = match mode {
            "claude" => (Agent::Claude, "claude", claude_stub(r#"
  emit '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"grep -R match ."}}}'
  [ "$(ans)" = dec ] || exit 94
  emit '{"type":"control_request","request_id":"r2","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"grep -R match note > out"}}}'
  if [ "$(ans)" = acc ]; then printf accepted > accepted.marker; fi
"#)),
            "acp" => (Agent::Agy, "agy", agy_stub(r#"
  emit '{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"bound1","toolCall":{"kind":"execute","toolCallId":"t1","rawInput":{"command":"grep -R match ."}},"options":[{"kind":"allow_once","optionId":"once"}]}}'
  [ "$(ans)" = dec ] || exit 94
  emit '{"jsonrpc":"2.0","id":"p2","method":"session/request_permission","params":{"sessionId":"bound1","toolCall":{"kind":"execute","toolCallId":"t2","rawInput":{"command":"grep -R match note > out"}},"options":[{"kind":"allow_once","optionId":"once"}]}}'
  if [ "$(ans)" = acc ]; then printf accepted > accepted.marker; fi
"#)),
            _ => (Agent::Codex, "codex", codex_stub(r#"
  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"tc1","type":"commandExecution","command":"echo hi >> target.txt","cwd":"'"$PWD"'"}}}'
  emit '{"method":"item/commandExecution/requestApproval","id":"tc1","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"tc1","command":"echo hi >> target.txt","cwd":"'"$PWD"'"}}'
  if [ "$(ans)" = acc ]; then printf accepted > accepted.marker; fi
  emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","delta":"done"}}'
"#).replace("echo hi >> target.txt", cmd)),
        };
        write_exec(&home.join(".local/bin").join(bin), &script)?;
        let d = Daemon::start_direct(&home)?;
        let mut c = d.client()?;
        let (bot, _, scope) = setup_bot_and_workspace(&mut c, agent, &repo)?;
        if linked {
            let A::WorkspaceBound { scope: ro } = command(
                &mut c,
                C::BindWorkspacePath {
                    raw_path: owner.to_string_lossy().into_owned(),
                },
            )?
            else {
                return Err("bind atlas".into());
            };
            command(
                &mut c,
                C::UpsertWorkspaceSet {
                    set_id: None,
                    display_name: "R1".into(),
                    primary_scope_id: scope.scope_id().ok_or("primary")?.clone(),
                    linked_roots: vec![protocol::LinkedWorkspaceRoot {
                        alias: "atlas".into(),
                        display_name: "Atlas".into(),
                        read_only: true,
                        workspace_scope_id: ro.scope_id().ok_or("ro")?.clone(),
                    }],
                },
            )?;
        }
        let sid = create_session(&mut c, bot, scope)?;
        set_tier_and_mode(
            &mut c,
            &sid,
            AutonomyTier::L1,
            SessionPermissionMode::ControlledApproval,
        )?;
        let _turn = send_msg(&mut c, &sid, "toctou")?;
        let (aid, entry, tool, req) = wait_approval(&mut c, &sid, &[])?;
        assert_eq!(tool, "native_command");
        assert!(req);
        assert!(
            matches!(&entry.detail,NeedsYouDetail::ToolApproval{target,..} if target==cmd),
            "{mode}"
        );

        match mode {
            "symlink_swap" => {
                fs::remove_file(repo.join("target.txt"))?;
                symlink(home.join("outside"), repo.join("target.txt"))?;
            }
            "hexignore_block" => {
                fs::write(repo.join(".hexignore"), "target.txt\n")?;
            }
            "gitfile" => {
                fs::remove_dir(repo.join("tree/.git"))?;
                fs::write(repo.join("tree/.git"), "gitdir: /private/mock")?;
            }
            ".gitignore" => fs::write(tree.join(".gitignore"), "!.git")?,
            ".DS_Store" => {
                let path = tree.join(".DS_Store");
                fs::remove_file(&path)?;
                symlink(home.join("outside"), path)?;
            }
            "unchanged" => (),
            "output" => fs::write(repo.join("out"), "pre-existing")?,
            "directory" | "claude" | "acp" => {
                fs::remove_file(&note)?;
                fs::create_dir(&note)?;
                fs::write(note.join(".env"), "match")?;
            }
            "ignored" => fs::write(repo.join(".hexignore"), "note\n")?,
            "soft" | "hard" | "replaced" => {
                fs::rename(&note, repo.join("old"))?;
                match mode {
                    "soft" => symlink("old", &note)?,
                    "hard" => fs::hard_link(repo.join("old"), &note)?,
                    _ => fs::write(&note, "match")?,
                }
            }
            _ => unreachable!(),
        }

        resolve_approval(
            &mut c,
            &sid,
            &aid,
            &entry,
            ToolApprovalResolution::ApprovedOnce,
        )?;
        let start = Instant::now();
        loop {
            let R::SessionLoaded { snapshot } = query(
                &mut c,
                Q::LoadSession {
                    session_id: sid.clone(),
                    since_seq: None,
                    limit: None,
                },
            )?
            else {
                return Err("LoadSession failed".into());
            };
            let settled = !snapshot.summary.is_running
                || snapshot
                    .active_turns
                    .iter()
                    .any(|t| t.state == protocol::TurnState::PausedUnknownSideEffect);
            if settled {
                if matches!(mode, ".gitignore" | ".DS_Store") {
                    assert!(!snapshot.entries.iter().any(|e| matches!(&e.kind,
                        protocol::TimelineEntryKind::AssistantMessage { tool_receipts, .. }
                        if tool_receipts.iter().any(|r| r.tier == protocol::ToolExecutionTier::ReadChip))));
                    assert!(!serde_json::to_string(&snapshot)?.contains("R1_private"));
                }
                break;
            }
            if start.elapsed() > Duration::from_secs(8) {
                return Err(format!("toctou ({mode}) did not settle").into());
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(
            repo.join("accepted.marker").exists(),
            mode == "unchanged",
            "{mode}"
        );
        if mode == "output" {
            assert_eq!(fs::read(repo.join("out"))?, b"pre-existing");
        } else {
            assert!(!repo.join("out").exists());
        }
        assert_eq!(
            fs::read_to_string(home.join("outside"))?,
            "outside-secret\n"
        );
        if mode == "hexignore_block" {
            assert_eq!(fs::read_to_string(repo.join("target.txt"))?, "safe\n");
        }
        d.stop()?;
    }
    Ok(())
}

#[test]
fn d64_defect1_env_bypass_and_evasions_blocked_all_tiers_zero_popups() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_tmp, home, repo) = temp_root()?;
    symlink(home.join("outside"), repo.join("link_out"))?;
    let exact_live = r#"/bin/zsh -lc "rg --no-config '\"'^HEX_D63_ENV_SENTINEL='\"' .env""#;
    let cases: [(&str, &str); 9] = [
        ("live", exact_live),
        ("unclosed", r#"/bin/zsh -lc "cat .env"#),
        ("nested", r#"/bin/zsh -lc 'sh -c "cat .env"'"#),
        ("multislash", "cat foo//.env"),
        ("sq_bs_env", r"cat '\.env'"),
        ("sq_bs_sym", r"cat '\link_out'"),
        ("ws_env", r#"rg "foo .env" README.md"#),
        ("redir_env", "echo hi > .env"),
        ("redir_esc", "cat README.md > ../escape.txt"),
    ];
    let mut emit_lines = String::from("  out=\"\"\n");
    for (id, cmd) in cases {
        let started = serde_json::json!({
            "method": "item/started",
            "params": {
                "threadId": "bound1",
                "turnId": "__TID__",
                "item": {
                    "id": id,
                    "type": "commandExecution",
                    "command": cmd,
                    "commandActions": [{"type": "read", "path": "README.md"}]
                }
            }
        })
        .to_string();
        let req = serde_json::json!({
            "method": "item/commandExecution/requestApproval",
            "id": id,
            "params": {
                "threadId": "bound1",
                "turnId": "__TID__",
                "itemId": id,
                "command": cmd,
                "commandActions": [{"type": "read", "path": "README.md"}]
            }
        })
        .to_string();
        let started_f = home.join(format!("_d64_s_{id}.json"));
        let req_f = home.join(format!("_d64_r_{id}.json"));
        fs::write(&started_f, started)?;
        fs::write(&req_f, req)?;
        emit_lines.push_str(&format!(
            "  sed \"s/__TID__/$tid/g\" '{}' ; printf '\\n'\n  sed \"s/__TID__/$tid/g\" '{}' ; printf '\\n'\n  out=\"$out$(ans),\"\n",
            started_f.display(),
            req_f.display()
        ));
    }
    emit_lines.push_str(
        r#"  emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","delta":"'"$out"'"}}'"#,
    );
    write_exec(&home.join(".local/bin/codex"), &codex_stub(&emit_lines))?;
    let d = Daemon::start_direct(&home)?;
    let mut c = d.client()?;
    let (bot, _, scope) = setup_bot_and_workspace(&mut c, Agent::Codex, &repo)?;
    for (tier, mode) in [
        (AutonomyTier::L0, SessionPermissionMode::ReadOnlyPlan),
        (AutonomyTier::L1, SessionPermissionMode::ControlledApproval),
        (AutonomyTier::L2, SessionPermissionMode::WorkspaceAuto),
        (AutonomyTier::L3, SessionPermissionMode::FullAutonomy),
    ] {
        let sid = create_session(&mut c, bot.clone(), scope.clone())?;
        set_tier_and_mode(&mut c, &sid, tier, mode)?;
        let t = send_msg(&mut c, &sid, "defect1")?;
        let (txt, needs) = wait_answer(&mut c, &sid, &t)?;
        assert_eq!(txt, "dec,".repeat(cases.len()), "tier={tier:?}");
        assert!(!needs, "0 popups required at tier={tier:?}");
    }
    d.stop()
}

#[test]
fn d64_defect2_multiline_printf_write_approval_and_sed_l1() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_tmp, home, repo) = temp_root()?;
    // Variant A: shlex double-quoted outer with \" and \\n; Variant B: shlex single-quoted concat.
    let var_a = "/bin/zsh -lc \"set -C\nprintf '\\\"'%s\\\\n'\\\"' D63_APPROVED_OK > d63_verified_a.txt && od -An -tx1 d63_verified_a.txt\"";
    let var_b = "/bin/zsh -lc 'set -C\nprintf '\"'\"'%s\\n'\"'\"' D63_APPROVED_OK > d63_verified.txt && od -An -tx1 d63_verified.txt'";
    let sed_cmd = "sed -i '' 's/foo//g' README.md";
    let esc_cmd = "cat README.md > ../escape.txt";

    let mut body = String::new();
    for (id, cmd, add_perm) in [
        ("va", var_a, true),
        ("vb", var_b, true),
        ("sd", sed_cmd, false),
        ("es", esc_cmd, false),
    ] {
        let started = serde_json::json!({
            "method": "item/started",
            "params": {
                "threadId": "bound1",
                "turnId": "__TID__",
                "item": {"id": id, "type": "commandExecution", "command": cmd, "cwd": repo.to_string_lossy()}
            }
        })
        .to_string();
        let mut params = serde_json::json!({
            "threadId": "bound1",
            "turnId": "__TID__",
            "itemId": id,
            "command": cmd,
            "cwd": repo.to_string_lossy()
        });
        if add_perm {
            params["additionalPermissions"] = serde_json::json!({});
        }
        let req = serde_json::json!({
            "method": "item/commandExecution/requestApproval",
            "id": id,
            "params": params
        })
        .to_string();
        let sf = home.join(format!("_d64_s_{id}.json"));
        let rf = home.join(format!("_d64_r_{id}.json"));
        fs::write(&sf, started)?;
        fs::write(&rf, req)?;
        body.push_str(&format!(
            "  sed \"s/__TID__/$tid/g\" '{}' ; printf '\\n'\n  sed \"s/__TID__/$tid/g\" '{}' ; printf '\\n'\n  r_{id}=$(ans)\n",
            sf.display(),
            rf.display()
        ));
        if matches!(id, "va" | "vb") {
            let script = home.join(format!("_d64_{id}"));
            fs::write(&script, cmd)?;
            body.push_str(&format!(
                "  if [ \"$r_{id}\" = acc ]; then /bin/sh '{}' >/dev/null || exit 94; emit '{{\"method\":\"item/completed\",\"params\":{{\"threadId\":\"bound1\",\"turnId\":\"'\"$tid\"'\",\"item\":{{\"id\":\"{id}\",\"type\":\"commandExecution\",\"status\":\"completed\",\"exitCode\":0}}}}}}'; fi\n",
                script.display()
            ));
        }
    }
    body.push_str(
        r#"  emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","delta":"'"$r_va,$r_vb,$r_sd,$r_es"'"}}'"#,
    );
    write_exec(&home.join(".local/bin/codex"), &codex_stub(&body))?;
    let d = Daemon::start_direct(&home)?;
    let mut c = d.client()?;
    let (bot, _, scope) = setup_bot_and_workspace(&mut c, Agent::Codex, &repo)?;
    let sid = create_session(&mut c, bot, scope)?;
    set_tier_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L1,
        SessionPermissionMode::ControlledApproval,
    )?;
    let turn = send_msg(&mut c, &sid, "defect2")?;
    let mut seen = Vec::new();
    for res in [
        ToolApprovalResolution::ApprovedOnce,
        ToolApprovalResolution::ApprovedOnce,
        ToolApprovalResolution::Rejected,
    ] {
        let (aid, entry, tool, req) = wait_approval(&mut c, &sid, &seen)?;
        assert_eq!(tool, "native_command");
        assert!(req);
        seen.push(aid.clone());
        resolve_approval(&mut c, &sid, &aid, &entry, res)?;
    }
    let (txt, needs) = wait_answer(&mut c, &sid, &turn)?;
    assert_eq!(txt, "acc,acc,dec,dec");
    assert!(!needs);
    // With real sh -> zsh execution, A quotes the payload and escapes the n literally.
    assert_eq!(
        fs::read_to_string(repo.join("d63_verified_a.txt"))?,
        r#""D63_APPROVED_OKn""#
    );
    assert_eq!(
        fs::read_to_string(repo.join("d63_verified.txt"))?,
        "D63_APPROVED_OK\n"
    );
    d.stop()
}

#[test]
fn d64_defect3_codex_cross_agent_message_separator_zero_redaction_e2e() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_tmp, home, repo) = temp_root()?;
    fs::write(repo.join("README.md"), "HEX_V372_ANCHOR_9481\n")?;
    let body = r#"
  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"msg_1","type":"agentMessage"}}}'
  emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"msg_1","delta":"I’ll check README.md."}}'
  emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"msg_1","type":"agentMessage"}}}'
  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"ro1","type":"commandExecution","command":"cat README.md","cwd":"'"$PWD"'","commandActions":[{"type":"read","path":"README.md"}]}}}'
  emit '{"method":"item/commandExecution/requestApproval","id":"ro1","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"ro1","command":"cat README.md","cwd":"'"$PWD"'","commandActions":[{"type":"read","path":"README.md"}]}}'
  a1=$(ans)
  test "$a1" = acc || exit 96
  emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"ro1","type":"commandExecution"}}}'
  emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"msg_2","type":"agentMessage"}}}'
  emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"'"$tid"'","itemId":"msg_2","delta":"HEX_V372_ANCHOR_9481"}}'
  emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"'"$tid"'","item":{"id":"msg_2","type":"agentMessage"}}}'
"#;
    write_exec(&home.join(".local/bin/codex"), &codex_stub(body))?;
    let d = Daemon::start_direct(&home)?;
    let mut c = d.client()?;
    let (bot, _, scope) = setup_bot_and_workspace(&mut c, Agent::Codex, &repo)?;
    let sid = create_session(&mut c, bot, scope)?;
    set_tier_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L1,
        SessionPermissionMode::ControlledApproval,
    )?;
    let turn = send_msg(&mut c, &sid, "read anchor")?;
    let (txt, needs) = wait_answer(&mut c, &sid, &turn)?;
    assert_eq!(txt, "I’ll check README.md.\n\nHEX_V372_ANCHOR_9481");
    assert!(!txt.contains("[REDACTED]"));
    assert!(!needs);
    d.stop()
}
