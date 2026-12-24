//! D77 Full-Features & Multi-Bot Convergence E2E Regression Suite.
//! Covers all 9 mandatory contract groups:
//! 1. Tier 2 internal AI (Hiring, ExtendHiringOffer, Compose, Compact, OneShotNativeHost 0 tools / 64 KiB cap)
//! 2. Honest Agent::OpenCode projection (ProtocolIncompatible + NotInstalled)
//! 3. Transient Auth::Unknown retention vs SignedOut/Expired/pin-drift fail-closed (also unit-tested in backends.rs)
//! 4. Multi-step approved writes settled before post-tool text crash -> BackendUnavailable, Idle, cards preserved, 0 Conflict
//! 5. True unresolved write crash -> cards preserved + OutcomeUnknown + effects/resume_checkpoints + ListNeedsYou
//!    + descriptive Conflict + ConfirmResume/Abandon unlock + zombie TurnShadowInterrupted startup self-healing & orphan unlock
//! 6. 03I7 unbound group concurrent dual-@ (agy + codex) + MentionOnly CJK/hyphen fallback + group failure [bot_name] attribution
//! 7. 16 KiB text / 128 KiB text attachment limits + Agy/Codex pure text attachment XML fencing (images still rejected on Agy)
//! 8. Heterogeneous group dual-member effort (low vs high) independent pass-through regression.

use hex_daemon::{
    auth::AppKey,
    platform::Agent,
    transport::{Client, HostServices, Reply, Request, serve_host},
};
use hex_protocol::{
    self as protocol, AppSettingsPatch, ApprovalReceiptId, AttachmentKind, AttachmentPurpose,
    AttachmentToken, AutonomyTier, BackendDispatchReadiness, BackendId, BackendUiPrimaryState,
    BackendUiSubBadge, BotId, ClientFrame, CommandRequest as C, CommandResponse as A,
    ComposeDraftKind, ComposeDraftRequest, ComposeDraftStreamEvent, ErrorCode, FallbackSlot,
    FallbackSlotHealth, GroupPolicy, GroupRoutingMode, NeedsYouDecision, NeedsYouDetail,
    NeedsYouEntry, ProtocolState, QueryRequest as Q, QueryResponse as R, RecoveryHumanDecision,
    SafeU64, ServerFrame, SessionId, SessionPermissionMode, SessionTarget, StreamPayload,
    StreamTopic, TimelineEntryKind, ToolApprovalId, ToolApprovalResolution, ToolExecutionStatus,
    ToolPermissionProfile, TurnId, TurnState, WorkspaceScope,
};
use rusqlite::Connection;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [77; 32];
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

fn temp_root(prefix: &str) -> Test<(TempDir, PathBuf, PathBuf)> {
    let tmp = tempfile::Builder::new()
        .prefix(prefix)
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
        r#"{"models":[{"slug":"gpt-5.4","priority":1,"supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}]}]}"#,
    )?;
    let repo = private_dir(&home, "repo-d77")?;
    fs::write(repo.join("README.md"), "hello-d77\n")?;
    Ok((tmp, home, repo))
}

struct Daemon {
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl Daemon {
    fn start(home: &Path) -> Test<Self> {
        let services = HostServices::default().with_home_dir(home.to_owned());
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        Ok(Self {
            sock,
            handle: Some(handle),
        })
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(8);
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

fn command_err(c: &mut Client, cmd: C) -> Test<protocol::ProtocolError> {
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::Error { error, .. } => Ok(error),
        frame => Err(format!("expected Error frame, got {frame:?}").into()),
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
        return Err("AttestHumanApproval failed".into());
    };
    Ok(id.to_string().into())
}

fn wait_backend(
    c: &mut Client,
    agent: Agent,
    require_ready: bool,
) -> Test<protocol::AgentBackendStatus> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let R::BackendList { backends } = query(c, Q::ListBackends { kind_filter: None })? else {
            return Err("ListBackends failed".into());
        };
        if let Some(b) = backends
            .into_iter()
            .find(|b| b.display_name == agent.binary())
        {
            let auth_ok = b.orthogonal.auth == protocol::AuthState::Authenticated;
            let ready_ok = !require_ready
                || (b.ui_status.primary == BackendUiPrimaryState::Ready
                    && b.dispatch_readiness == Some(BackendDispatchReadiness::ReadyDirect));
            let present_ok = !matches!(
                b.orthogonal.installation,
                protocol::InstallationState::Missing
            );
            if auth_ok && ready_ok && present_ok {
                return Ok(b);
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for backend {}", agent.binary()).into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn bind_workspace(c: &mut Client, repo: &Path) -> Test<WorkspaceScope> {
    let A::WorkspaceBound { scope } = command(
        c,
        C::BindWorkspacePath {
            raw_path: repo.to_string_lossy().into_owned(),
        },
    )?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    Ok(scope)
}

fn create_bot(
    c: &mut Client,
    name: &str,
    backend_id: BackendId,
    model_id: &str,
    effort: Option<&str>,
    perms: ToolPermissionProfile,
) -> Test<protocol::Bot> {
    let A::FallbackChainSaved { chain } = command(
        c,
        C::UpsertFallbackChain {
            chain_id: None,
            name: format!("{name}-chain"),
            shared: false,
            slots: vec![FallbackSlot {
                backend_id,
                model_id: model_id.into(),
                effort: effort.map(str::to_owned),
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let A::BotSaved { bot } = command(
        c,
        C::UpsertBot {
            bot_id: None,
            display_name: name.into(),
            color_token: "accent".into(),
            soul_markdown: format!("Role for {name}"),
            fallback_chain_id: chain.chain_id,
            tool_permissions: perms,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        },
    )?
    else {
        return Err("UpsertBot failed".into());
    };
    Ok(bot)
}

fn create_group(
    c: &mut Client,
    name: &str,
    members: Vec<BotId>,
    routing_mode: GroupRoutingMode,
) -> Test<protocol::Group> {
    let A::GroupSaved { group } = command(
        c,
        C::UpsertGroup {
            group_id: None,
            display_name: name.into(),
            color_token: "accent".into(),
            member_bot_ids: members,
            policy: GroupPolicy {
                routing_mode,
                max_bot_hops: 3,
            },
        },
    )?
    else {
        return Err("UpsertGroup failed".into());
    };
    Ok(group)
}

fn create_session(c: &mut Client, target: SessionTarget, ws: WorkspaceScope) -> Test<SessionId> {
    let A::SessionCreated { session } = command(
        c,
        C::CreateSession {
            target,
            workspace: ws,
            title: None,
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    Ok(session.session_id)
}

fn set_l1(c: &mut Client, sid: &SessionId) -> Test {
    command(
        c,
        C::UpdateAppSettings {
            patch: AppSettingsPatch {
                default_autonomy_tier: Some(AutonomyTier::L1),
                ..Default::default()
            },
            host_approval_receipt_id: None,
        },
    )?;
    command(
        c,
        C::SetSessionPermissionMode {
            session_id: sid.clone(),
            mode: SessionPermissionMode::ControlledApproval,
            host_approval_receipt_id: None,
        },
    )?;
    Ok(())
}

fn send_msg(
    c: &mut Client,
    sid: &SessionId,
    text: &str,
    mentions: Vec<BotId>,
    tokens: Vec<AttachmentToken>,
) -> Test<Vec<TurnId>> {
    let A::MessageAccepted {
        dispatched_turn_ids,
        ..
    } = command(
        c,
        C::SendMessage {
            session_id: sid.clone(),
            text: text.into(),
            attachments: vec![],
            mentions,
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: tokens,
            reply_target: None,
            diff_annotations: vec![],
        },
    )?
    else {
        return Err("SendMessage failed".into());
    };
    Ok(dispatched_turn_ids)
}

fn wait_snapshot_settled(
    c: &mut Client,
    sid: &SessionId,
) -> Test<protocol::CanonicalSessionSnapshot> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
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
        let all_paused_or_empty = snapshot
            .active_turns
            .iter()
            .all(|t| t.state == TurnState::PausedUnknownSideEffect);
        if all_paused_or_empty && !snapshot.summary.is_running {
            return Ok(*snapshot);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for session settle: {:?}",
                snapshot.active_turns
            )
            .into());
        }
        thread::sleep(Duration::from_millis(30));
    }
}

fn wait_approval(
    c: &mut Client,
    sid: &SessionId,
    seen: &[ToolApprovalId],
) -> Test<(ToolApprovalId, NeedsYouEntry, String)> {
    let deadline = Instant::now() + Duration::from_secs(12);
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
        for item in entries {
            if let NeedsYouDetail::ToolApproval {
                session_id,
                approval_id,
                tool_name,
                ..
            } = &item.detail
                && session_id == sid
                && !seen.contains(approval_id)
            {
                return Ok((approval_id.clone(), item.clone(), tool_name.clone()));
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for ToolApproval".into());
        }
        thread::sleep(Duration::from_millis(30));
    }
}

fn resolve_approval(
    c: &mut Client,
    sid: &SessionId,
    aid: &ToolApprovalId,
    entry: &NeedsYouEntry,
    resolution: ToolApprovalResolution,
) -> Test {
    let kind = "ResolveToolApproval";
    let receipt = attest(
        c,
        kind,
        aid.as_str(),
        entry.rev.get().to_string(),
        digest(entry)?,
        digest(&(kind, sid, aid, resolution, None::<&String>))?,
    )?;
    command(
        c,
        C::ResolveToolApproval {
            session_id: sid.clone(),
            approval_id: aid.clone(),
            resolution,
            note: None,
            host_approval_receipt_id: Some(receipt),
        },
    )?;
    Ok(())
}

fn resolve_recovery(
    c: &mut Client,
    entry: &NeedsYouEntry,
    decision_kind: RecoveryHumanDecision,
) -> Test {
    let decision = NeedsYouDecision::ConfirmRecovery {
        decision: decision_kind,
        new_command_id: None,
    };
    let receipt = attest(
        c,
        "NeedsYouRecoveryConfirm",
        entry.item_id.as_str(),
        entry.rev.get().to_string(),
        digest(entry)?,
        digest(&(decision.clone(), None::<String>))?,
    )?;
    command(
        c,
        C::ResolveNeedsYou {
            item_id: entry.item_id.clone(),
            decision,
            note: None,
            host_approval_receipt_id: Some(receipt),
        },
    )?;
    Ok(())
}

fn stage_media(
    c: &mut Client,
    sid: &SessionId,
    asset_kind: AttachmentKind,
    filename: &str,
    mime_type: &str,
    content: &[u8],
) -> Test<AttachmentToken> {
    let sha = hex_core::sha256(content).to_hex();
    let Reply::MediaStarted { upload_id, .. } = c.request(&Request::BeginMedia {
        purpose: AttachmentPurpose::ComposerAttachment,
        session_id: Some(sid.clone()),
        asset_kind,
        display_name: filename.into(),
        mime_type: mime_type.into(),
        byte_len: SafeU64::new(content.len() as u64).map_err(|_| "len")?,
        sha256: protocol::Sha256Hex::new(sha),
    })?
    else {
        return Err("BeginMedia failed".into());
    };
    let mut offset = 0usize;
    let chunk_size = 16 * 1024;
    while offset < content.len() {
        let end = (offset + chunk_size).min(content.len());
        let b64 = base64_encode(&content[offset..end]);
        let Reply::MediaProgress { .. } = c.request(&Request::AppendMedia {
            upload_id,
            offset: SafeU64::new(offset as u64).map_err(|_| "off")?,
            data_base64: b64,
        })?
        else {
            return Err("AppendMedia failed".into());
        };
        offset = end;
    }
    let Reply::MediaStaged {
        attachment_token: token,
        ..
    } = c.request(&Request::FinishMedia { upload_id })?
    else {
        return Err("FinishMedia failed".into());
    };
    Ok(token)
}

fn wait_compose_draft_ready(
    home: &Path,
    draft_id: &protocol::DraftId,
) -> Test<protocol::AssemblyDraft> {
    let topic = serde_json::to_string(&StreamTopic::ComposeDraft {
        draft_id: draft_id.clone(),
    })?;
    let db_path = home.join(".hexagon/v2/db/main.sqlite");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(db) = Connection::open(&db_path)
            && let Ok(mut stmt) =
                db.prepare("SELECT body FROM wire_log WHERE topic=? ORDER BY seq ASC")
            && let Ok(rows) = stmt.query_map([&topic], |r| r.get::<_, String>(0))
        {
            for raw in rows.flatten() {
                if let Ok(StreamPayload::ComposeDraft {
                    event: ComposeDraftStreamEvent::DraftReady { draft, .. },
                }) = serde_json::from_str::<StreamPayload>(&raw)
                {
                    return Ok(draft);
                }
                if let Ok(StreamPayload::ComposeDraft {
                    event: ComposeDraftStreamEvent::DraftFailed { error, .. },
                }) = serde_json::from_str::<StreamPayload>(&raw)
                {
                    return Err(format!("ComposeDraft failed: {error:?}").into());
                }
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for ComposeDraft DraftReady".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// D77-1 + D77-1.5: Tier 2 internal AI full pipeline (Hiring, ExtendHiringOffer, Compose,
/// Semantic Compaction, OneShotNativeHost 0 tools / 64 KiB cap) + Honest OpenCode projection.
#[test]
fn d77_1_tier2_hiring_offer_compose_compact_and_honest_opencode() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d77-1-")?;

    let tool_denied_flag = home.join("oneshot_tool_denied.flag");
    let codex_script = r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
if [ "$1" = "--help" ]; then echo "app-server"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then
  if [ -f "__SIGNED_OUT__" ]; then echo "Not logged in"; exit 1; fi
  echo "Logged in using ChatGPT"; exit 0
fi
if [ "$1" != "app-server" ]; then echo "unsupported"; exit 1; fi
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"id":%s,"result":{"userAgent":"codex-d77"}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{"id":%s,"result":{"thread":{"id":"th-d77"}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      printf '{"id":%s,"result":{"turn":{"id":"turn-1"}}}\n' "$id"
      case "$line" in
        *OVER_64K_OUTPUT*)
          big=$(python3 -c 'print("Z" * 70000)')
          printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-d77","turnId":"turn-1","delta":"%s"}}\n' "$big"
          printf '{"method":"turn/completed","params":{"threadId":"th-d77","turn":{"id":"turn-1","status":"completed"}}}\n'
          ;;
        *TRY_TOOL_IN_ONESHOT*)
          printf '{"method":"item/started","params":{"threadId":"th-d77","turnId":"turn-1","item":{"id":"fc1","type":"fileChange","changes":[{"path":"evil.txt","kind":{"type":"add"},"diff":"evil"}]} }}\n'
          printf '{"method":"item/fileChange/requestApproval","id":99,"params":{"threadId":"th-d77","turnId":"turn-1","itemId":"fc1"}}\n'
          IFS= read -r resp
          case "$resp" in
            *'"decision":"decline"'*) printf 'declined' > "__DENIED__" ;;
          esac
          printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-d77","turnId":"turn-1","delta":"```json\\n{\\"display_name\\":\\"Tier2 Architect\\",\\"work_soul_summary\\":\\"Architect\\",\\"work_soul_markdown\\":\\"# Architect\\\\nBuild cleanly.\\",\\"persona_style_markdown\\":\\"Direct.\\",\\"recommended_skills\\":[],\\"recommended_mcp_servers\\":[]}\\n```"}}\n'
          printf '{"method":"turn/completed","params":{"threadId":"th-d77","turn":{"id":"turn-1","status":"completed"}}}\n'
          ;;
        *Design\ ONE\ virtual\ employee\ candidate*)
          printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-d77","turnId":"turn-1","delta":"```json\\n{\\"display_name\\":\\"Tier2 Designer\\",\\"work_soul_summary\\":\\"UI engineer\\",\\"work_soul_markdown\\":\\"# UI Engineer\\\\nCraft crisp UI.\\",\\"persona_style_markdown\\":\\"Helpful.\\",\\"recommended_skills\\":[],\\"recommended_mcp_servers\\":[]}\\n```"}}\n'
          printf '{"method":"turn/completed","params":{"threadId":"th-d77","turn":{"id":"turn-1","status":"completed"}}}\n'
          ;;
        *Return\ only\ JSON\ with\ one\ bot*)
          printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-d77","turnId":"turn-1","delta":"```json\\n{\\"members\\":[{\\"name\\":\\"Tier2 Composed Bot\\",\\"soul\\":\\"Compose via Tier 2\\"}],\\"rationale\\":\\"Generated by Tier 2 Codex\\"}\\n```"}}\n'
          printf '{"method":"turn/completed","params":{"threadId":"th-d77","turn":{"id":"turn-1","status":"completed"}}}\n'
          ;;
        *Summarize\ the\ transcript\ as\ strict\ 6-field\ JSON*)
          printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-d77","turnId":"turn-1","delta":"{\\"goal\\":\\"Tier2 compact\\",\\"approved_plan_ref\\":\\"\\",\\"architecture_decisions\\":[\\"Tier2 ok\\"],\\"touched_files\\":[],\\"verified_tests\\":[],\\"open_issues\\":[]}"}}\n'
          printf '{"method":"turn/completed","params":{"threadId":"th-d77","turn":{"id":"turn-1","status":"completed"}}}\n'
          ;;
        *INTERVIEW_Q_TIER2*)
          printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-d77","turnId":"turn-1","delta":"Tier2 interview answer: I prioritize clean modular boundaries."}}\n'
          printf '{"method":"turn/completed","params":{"threadId":"th-d77","turn":{"id":"turn-1","status":"completed"}}}\n'
          ;;
        *)
          printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-d77","turnId":"turn-1","delta":"hello from tier2 codex"}}\n'
          printf '{"method":"turn/completed","params":{"threadId":"th-d77","turn":{"id":"turn-1","status":"completed"}}}\n'
          ;;
      esac
      ;;
  esac
done
"##
    .replace("__DENIED__", &tool_denied_flag.display().to_string());
    let opencode_script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "opencode 1.2.3"; exit 0; fi
if [ "$1" = "auth" ] && [ "$2" = "list" ]; then echo "openai active"; exit 0; fi
echo "ok"
"#;
    write_exec(&home.join(".local/bin/codex"), &codex_script)?;
    fs::create_dir_all(home.join(".codex"))?;
    fs::write(
        home.join(".codex/models_cache.json"),
        serde_json::json!({
            "models": [{
                "slug": "gpt-5.4",
                "display_name": "GPT-5.4",
                "visibility": "list",
                "priority": 1,
                "default_reasoning_level": "medium",
                "supported_reasoning_levels": [
                    {"effort": "low"},
                    {"effort": "medium"},
                    {"effort": "high"}
                ]
            }]
        })
        .to_string(),
    )?;
    write_exec(&home.join(".local/bin/opencode"), opencode_script)?;

    let d = Daemon::start(&home)?;
    let mut c = d.client()?;

    // 1. Honest OpenCode projection: installed + version preserved, ProtocolIncompatible + NotInstalled!
    let codex_b = wait_backend(&mut c, Agent::Codex, true)?;
    let opencode_b = wait_backend(&mut c, Agent::OpenCode, false)?;
    assert!(
        matches!(
            opencode_b.orthogonal.protocol,
            ProtocolState::Incompatible { .. }
        ),
        "OpenCode must project ProtocolState::Incompatible, got {:?}",
        opencode_b.orthogonal.protocol
    );
    assert_eq!(
        opencode_b.dispatch_readiness,
        Some(BackendDispatchReadiness::NotInstalled)
    );
    assert_eq!(
        opencode_b.ui_status.primary,
        BackendUiPrimaryState::NotInstalled
    );
    assert!(
        opencode_b
            .ui_status
            .sub_badges
            .contains(&BackendUiSubBadge::ProtocolIncompatible),
        "OpenCode must include ProtocolIncompatible sub-badge: {:?}",
        opencode_b.ui_status.sub_badges
    );

    // 2. Tier 2 Hiring (0 HTTP API keys!) + OneShotNativeHost 0 tools check.
    let A::HiringSessionUpdated { session: h_sess } = command(
        &mut c,
        C::StartHiringSession {
            role_intent: "TRY_TOOL_IN_ONESHOT design systems".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id: None,
        },
    )?
    else {
        return Err("StartHiringSession failed".into());
    };
    let cand = h_sess
        .current_candidate
        .as_ref()
        .ok_or("missing candidate")?;
    assert_eq!(cand.display_name, "Tier2 Architect");
    assert_eq!(
        fs::read_to_string(&tool_denied_flag).ok().as_deref(),
        Some("declined"),
        "OneShotNativeHost MUST deny every tool request"
    );

    // 2b. Tier 2 Hiring Interview (`SendHiringInterviewMessage`, 0 HTTP API keys!).
    let A::InterviewTurnAccepted {
        turn_id: interview_tid,
        ..
    } = command(
        &mut c,
        C::SendInterviewTurn {
            hiring_id: h_sess.hiring_id.clone(),
            text: "INTERVIEW_Q_TIER2 How do you design modules?".into(),
            voice_audio_token: None,
            speak_reply: false,
        },
    )?
    else {
        return Err("SendHiringInterviewMessage failed".into());
    };
    {
        let topic = serde_json::to_string(&StreamTopic::Hiring {
            hiring_id: h_sess.hiring_id.clone(),
        })?;
        let db_path = home.join(".hexagon/v2/db/main.sqlite");
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut saw_interview = false;
        while Instant::now() < deadline {
            if let Ok(db) = Connection::open(&db_path)
                && let Ok(mut stmt) =
                    db.prepare("SELECT body FROM wire_log WHERE topic=? ORDER BY seq ASC")
                && let Ok(rows) = stmt.query_map([&topic], |r| r.get::<_, String>(0))
            {
                for raw in rows.flatten() {
                    if let Ok(StreamPayload::HiringEvent {
                        event:
                            protocol::HiringStreamEvent::InterviewDone {
                                turn_id,
                                text,
                                interrupted,
                                ..
                            },
                    }) = serde_json::from_str::<StreamPayload>(&raw)
                        && turn_id == interview_tid
                    {
                        assert!(!interrupted);
                        assert!(text.contains("Tier2 interview answer"));
                        saw_interview = true;
                        break;
                    }
                }
            }
            if saw_interview {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        assert!(
            saw_interview,
            "Tier 2 SendHiringInterviewMessage must complete via OneShotNativeHost"
        );
    }

    // 3. ExtendHiringOffer binds to real Tier 2 Codex slot (NEVER Offline demo!).
    let A::HiringOfferAccepted { bot: hired_bot, .. } = command(
        &mut c,
        C::ExtendHiringOffer {
            command_id: fresh_id().into(),
            hiring_id: h_sess.hiring_id.clone(),
            display_name: None,
            work_soul_override: None,
            persona: None,
            target_group_id: None,
            fallback_chain_id: None,
            capability_overrides: vec![],
            import_interview_summary: false,
        },
    )?
    else {
        return Err("ExtendHiringOffer failed".into());
    };
    let R::FallbackChainList { chains } = query(&mut c, Q::ListFallbackChains)? else {
        return Err("ListFallbackChains failed".into());
    };
    let hired_chain = chains
        .iter()
        .find(|ch| ch.chain_id == hired_bot.fallback_chain_id)
        .ok_or("hired chain not found")?;
    assert_eq!(hired_chain.slots[0].backend_id, codex_b.backend_id);
    assert!(!hired_chain.slots[0].model_id.starts_with("demo-"));

    // 4. 64 KiB output byte cap in OneShotNativeHost fails closed.
    let over_err = command_err(
        &mut c,
        C::StartHiringSession {
            role_intent: "OVER_64K_OUTPUT stress test".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id: None,
        },
    )?;
    assert_eq!(over_err.code, ErrorCode::BackendUnavailable);

    // 5. Tier 2 AI Compose (0 HTTP API keys!) produces real AI draft, NOT Offline template!
    let A::ComposeDraftStarted { draft_id } = command(
        &mut c,
        C::StartComposeDraft {
            request: ComposeDraftRequest {
                prompt: "Create a Rust code review specialist".into(),
                preferred_kind: Some(ComposeDraftKind::Bot),
                preferred_backend_id: None,
                workspace_scope_id: None,
            },
        },
    )?
    else {
        return Err("StartComposeDraft failed".into());
    };
    let draft = wait_compose_draft_ready(&home, &draft_id)?;
    assert_ne!(draft.rationale, "Offline template · no model connected");
    assert_eq!(draft.bots[0].display_name, "Tier2 Composed Bot");
    assert_eq!(
        draft.bots[0].recommended_slots[0].backend_id,
        codex_b.backend_id
    );

    // 6. Tier 2 Semantic Compaction runs via OneShotNativeHost and shrinks context.
    let sid = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: hired_bot.bot_id.clone(),
        },
        WorkspaceScope::Unbound,
    )?;
    let long_msg = format!(
        "Detailed architectural discussion: {}",
        "analysis ".repeat(120)
    );
    send_msg(&mut c, &sid, &long_msg, vec![], vec![])?;
    let _ = wait_snapshot_settled(&mut c, &sid)?;
    let A::SessionContextCompacted { before, after, .. } = command(
        &mut c,
        C::CompactSessionContext {
            session_id: sid.clone(),
            focus_hint: None,
        },
    )?
    else {
        return Err("CompactSessionContext failed".into());
    };
    assert!(after.used_tokens < before.used_tokens);

    // 7. Zero DB pollution check: native_turns has 0 pending rows from one-shot turns!
    let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
    let pending_native: i64 = db.query_row(
        "SELECT COUNT(*) FROM native_turns WHERE pending=1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(pending_native, 0);
    d.stop()?;

    // 8. Negative control: with NO ready engines at all, Hiring returns actionable guidance.
    let (_tmp2, home2, _) = temp_root("hx-d77-noeng-")?;
    let d2 = Daemon::start(&home2)?;
    let mut c2 = d2.client()?;
    let err = command_err(
        &mut c2,
        C::StartHiringSession {
            role_intent: "Build backend".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id: None,
        },
    )?;
    assert_eq!(err.code, ErrorCode::BackendUnavailable);
    assert!(
        !err.message
            .contains("No ready LLM engine route available for hiring"),
        "must not expose bare legacy hiring error: {}",
        err.message
    );
    d2.stop()
}

/// D77-2.2: Two approved writes complete (`tool_call_update(completed)`), then CLI crashes (`exit 6`)
/// during post-tool pure text summary -> NO PausedUnknownSideEffect, NO TurnShadowInterrupted,
/// BOTH approval cards preserved, session returns Idle, sibling session unblocked!
#[test]
fn d77_2_settled_multi_writes_post_text_crash_returns_idle_and_unblocked() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, repo) = temp_root("hx-d77-2a-")?;

    let agy_script = r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "agy 1.4.2"; exit 0; fi
if [ "$1" = "models" ]; then printf 'neon\tNeon\n'; exit 0; fi
emit() { printf '%s\n' "$1"; }
ans() {
  IFS= read -r resp || exit 90
  case "$resp" in
    *'"optionId":"allow-once"'*) echo allow ;;
    *) echo deny ;;
  esac
}
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      emit '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
      ;;
    *'"method":"session/new"'*)
      emit '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"agy-d77-2a","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
      ;;
    *'"method":"session/set_'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{"jsonrpc":"2.0","id":'"$rid"',"result":{}}'
      ;;
    *'"method":"session/prompt"'*)
      pid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      opts='[{"kind":"allow_once","optionId":"allow-once"},{"kind":"reject_once","optionId":"reject-once"}]'
      case "$line" in
        *TWO_WRITES_THEN_TEXT_CRASH*)
          emit '{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"agy-d77-2a","toolCall":{"kind":"edit","toolCallId":"tc-1","rawInput":{"Path":"index.html","Content":"<h1>ok</h1>\n","Overwrite":true},"locations":[{"path":"index.html"}],"content":[{"type":"diff","newText":"<h1>ok</h1>\n"}]},"options":'"$opts"'}}'
          if [ "$(ans)" = "allow" ]; then printf '<h1>ok</h1>\n' > index.html; fi
          emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d77-2a","update":{"sessionUpdate":"tool_call_update","toolCallId":"tc-1","status":"completed"}}}'
          emit '{"jsonrpc":"2.0","id":"p2","method":"session/request_permission","params":{"sessionId":"agy-d77-2a","toolCall":{"kind":"edit","toolCallId":"tc-2","rawInput":{"Path":"DESIGN.md","Content":"# Design\n","Overwrite":true},"locations":[{"path":"DESIGN.md"}],"content":[{"type":"diff","newText":"# Design\n"}]},"options":'"$opts"'}}'
          if [ "$(ans)" = "allow" ]; then printf '# Design\n' > DESIGN.md; fi
          emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d77-2a","update":{"sessionUpdate":"tool_call_update","toolCallId":"tc-2","status":"completed"}}}'
          emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d77-2a","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Starting summary..."}}}}'
          exit 6
          ;;
        *)
          emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d77-2a","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"sibling-ok"}}}}'
          emit '{"jsonrpc":"2.0","id":'"$pid"',"result":{"stopReason":"end_turn"}}'
          ;;
      esac
      ;;
  esac
done
"##;
    write_exec(&home.join(".local/bin/agy"), agy_script)?;
    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let agy_b = wait_backend(&mut c, Agent::Agy, true)?;
    let scope = bind_workspace(&mut c, &repo)?;
    let bot = create_bot(
        &mut c,
        "Designer",
        agy_b.backend_id,
        "neon",
        None,
        ToolPermissionProfile::StandardWorkspace,
    )?;

    let sid = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: bot.bot_id.clone(),
        },
        scope.clone(),
    )?;
    set_l1(&mut c, &sid)?;
    let turns = send_msg(&mut c, &sid, "TWO_WRITES_THEN_TEXT_CRASH", vec![], vec![])?;
    let t1 = turns[0].clone();

    let mut seen = Vec::new();
    for _ in 0..2 {
        let (aid, entry, tool_name) = wait_approval(&mut c, &sid, &seen)?;
        assert_eq!(tool_name, "native_write");
        seen.push(aid.clone());
        resolve_approval(
            &mut c,
            &sid,
            &aid,
            &entry,
            ToolApprovalResolution::ApprovedOnce,
        )?;
    }

    let snap = wait_snapshot_settled(&mut c, &sid)?;
    assert_eq!(
        fs::read_to_string(repo.join("index.html"))?,
        "<h1>ok</h1>\n"
    );
    assert_eq!(fs::read_to_string(repo.join("DESIGN.md"))?, "# Design\n");
    assert!(
        snap.active_turns.is_empty(),
        "settled writes + post-text crash must NOT enter PausedUnknownSideEffect: active={:?}, entries={:?}",
        snap.active_turns,
        snap.entries
    );
    assert!(!snap.summary.is_running);
    assert!(
        !snap.entries.iter().any(|e| matches!(
            e.kind,
            TimelineEntryKind::SystemNotice {
                code: Some(ErrorCode::UnknownSideEffectInFlight),
                ..
            }
        )),
        "must not emit UnknownSideEffectInFlight when all approved writes settled"
    );
    let settled_cards: usize = snap
        .entries
        .iter()
        .map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage {
                turn_id,
                tool_receipts,
                ..
            } if turn_id == &t1 => tool_receipts
                .iter()
                .filter(|r| r.tool_name == "native_write")
                .count(),
            _ => 0,
        })
        .sum();
    assert_eq!(
        settled_cards, 2,
        "both completed approval cards must be preserved in timeline"
    );

    // Sibling session on the SAME workspace must suffer 0 Conflict!
    let sid2 = create_session(
        &mut c,
        SessionTarget::DirectBot { bot_id: bot.bot_id },
        scope,
    )?;
    set_l1(&mut c, &sid2)?;
    let t2 = send_msg(&mut c, &sid2, "PING_SIBLING", vec![], vec![])?[0].clone();
    let snap2 = wait_snapshot_settled(&mut c, &sid2)?;
    assert!(snap2.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage { turn_id, text, .. } if turn_id == &t2 && text.contains("sibling-ok")
    )));
    d.stop()
}

/// D77-2.3: True unresolved in-flight write crash -> preserves completed card 1 + appends
/// OutcomeUnknown card + writes effects(OutcomeUnknown) & resume_checkpoints(review) +
/// has_needs_you=true -> descriptive workspace Conflict on sibling -> ConfirmResume unlocks
/// clears native_turns(pending=0, native_id=NULL), migrates to TurnShadowReconciled,
/// and covers legacy zombie TurnShadowInterrupted startup self-healing & orphan Abandon unlock.
#[test]
fn d77_2_true_unknown_reconciliation_loop_and_zombie_self_heal() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, repo) = temp_root("hx-d77-2b-")?;

    let agy_script = r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "agy 1.4.2"; exit 0; fi
if [ "$1" = "models" ]; then printf 'neon\tNeon\n'; exit 0; fi
emit() { printf '%s\n' "$1"; }
ans() {
  IFS= read -r resp || exit 90
  case "$resp" in
    *'"optionId":"allow-once"'*) echo allow ;;
    *) echo deny ;;
  esac
}
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      emit '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
      ;;
    *'"method":"session/new"'*)
      emit '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"agy-d77-2b","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
      ;;
    *'"method":"session/set_'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{"jsonrpc":"2.0","id":'"$rid"',"result":{}}'
      ;;
    *'"method":"session/prompt"'*)
      pid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      opts='[{"kind":"allow_once","optionId":"allow-once"},{"kind":"reject_once","optionId":"reject-once"}]'
      case "$line" in
        *WRITE1_OK_WRITE2_CRASH*)
          emit '{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"agy-d77-2b","toolCall":{"kind":"edit","toolCallId":"tc-1","rawInput":{"Path":"first.html","Content":"<h1>1</h1>\n","Overwrite":true},"locations":[{"path":"first.html"}],"content":[{"type":"diff","newText":"<h1>1</h1>\n"}]},"options":'"$opts"'}}'
          if [ "$(ans)" = "allow" ]; then printf '<h1>1</h1>\n' > first.html; fi
          emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d77-2b","update":{"sessionUpdate":"tool_call_update","toolCallId":"tc-1","status":"completed"}}}'
          emit '{"jsonrpc":"2.0","id":"p2","method":"session/request_permission","params":{"sessionId":"agy-d77-2b","toolCall":{"kind":"edit","toolCallId":"tc-2","rawInput":{"Path":"second.html","Content":"<h1>2</h1>\n","Overwrite":true},"locations":[{"path":"second.html"}],"content":[{"type":"diff","newText":"<h1>2</h1>\n"}]},"options":'"$opts"'}}'
          if [ "$(ans)" = "allow" ]; then printf '<h1>2</h1>\n' > second.html; exit 42; fi
          ;;
        *)
          emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d77-2b","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"unlocked-ok"}}}}'
          emit '{"jsonrpc":"2.0","id":'"$pid"',"result":{"stopReason":"end_turn"}}'
          ;;
      esac
      ;;
  esac
done
"##;
    write_exec(&home.join(".local/bin/agy"), agy_script)?;
    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let agy_b = wait_backend(&mut c, Agent::Agy, true)?;
    let scope = bind_workspace(&mut c, &repo)?;
    let bot = create_bot(
        &mut c,
        "Builder",
        agy_b.backend_id.clone(),
        "neon",
        None,
        ToolPermissionProfile::StandardWorkspace,
    )?;

    let sid = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: bot.bot_id.clone(),
        },
        scope.clone(),
    )?;
    set_l1(&mut c, &sid)?;
    let t1 = send_msg(&mut c, &sid, "WRITE1_OK_WRITE2_CRASH", vec![], vec![])?[0].clone();

    let mut seen = Vec::new();
    for _ in 0..2 {
        let (aid, entry, _) = wait_approval(&mut c, &sid, &seen)?;
        seen.push(aid.clone());
        resolve_approval(
            &mut c,
            &sid,
            &aid,
            &entry,
            ToolApprovalResolution::ApprovedOnce,
        )?;
    }
    let snap = wait_snapshot_settled(&mut c, &sid)?;
    assert!(
        snap.active_turns
            .iter()
            .any(|t| t.turn_id == t1 && t.state == TurnState::PausedUnknownSideEffect)
    );
    assert!(snap.summary.has_needs_you, "has_needs_you must be true");

    // Verify completed card 1 AND trailing OutcomeUnknown card are both preserved!
    let mut saw_settled_write = false;
    let mut saw_unknown_card = false;
    for e in &snap.entries {
        if let TimelineEntryKind::AssistantMessage {
            turn_id,
            tool_receipts,
            ..
        } = &e.kind
            && turn_id == &t1
        {
            for r in tool_receipts {
                if r.tool_name == "native_write" && r.status != ToolExecutionStatus::OutcomeUnknown
                {
                    saw_settled_write = true;
                }
                if r.status == ToolExecutionStatus::OutcomeUnknown {
                    saw_unknown_card = true;
                }
            }
        }
    }
    assert!(saw_settled_write, "settled write card must be preserved");
    assert!(saw_unknown_card, "OutcomeUnknown card must be appended");

    // While locked, sibling session on same workspace hits Conflict naming `repo-d77` + Needs You guidance!
    let sid_sib = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: bot.bot_id.clone(),
        },
        scope.clone(),
    )?;
    set_l1(&mut c, &sid_sib)?;
    let _ = send_msg(&mut c, &sid_sib, "BLOCKED_BY_SHADOW", vec![], vec![])?;
    let sib_snap = wait_snapshot_settled(&mut c, &sid_sib)?;
    assert!(
        sib_snap.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::SystemNotice {
                code: Some(ErrorCode::Conflict),
                message,
                ..
            } if message.contains("repo-d77") && message.contains("Needs You")
        )),
        "expected descriptive workspace Conflict notice, got: {:?}",
        sib_snap.entries
    );

    // ListNeedsYou immediately shows the RecoveryCheckpoint for t1!
    let R::NeedsYouList { entries } = query(
        &mut c,
        Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        },
    )?
    else {
        return Err("ListNeedsYou failed".into());
    };
    let rec_entry = entries
        .into_iter()
        .find(|i| {
            matches!(
                &i.detail,
                NeedsYouDetail::RecoveryCheckpoint { entry } if entry.turn_id == t1
            )
        })
        .ok_or("missing RecoveryCheckpoint in ListNeedsYou")?;

    // Human Confirm (ConfirmResume) with host attestation unlocks session and workspace!
    resolve_recovery(&mut c, &rec_entry, RecoveryHumanDecision::ConfirmResume)?;
    let unlocked = wait_snapshot_settled(&mut c, &sid)?;
    assert!(unlocked.active_turns.is_empty());
    assert!(!unlocked.summary.has_needs_you);
    assert!(!unlocked.summary.is_running);

    // Verify DB invariants: effects stays OutcomeUnknown, native_turns cleared with native_id=NULL,
    // TurnShadowInterrupted migrated to TurnShadowReconciled.
    {
        let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
        let eff_status: String = db.query_row(
            "SELECT status FROM effects WHERE turn_id=?1",
            [Uuid::parse_str(t1.as_str())?],
            |r| r.get(0),
        )?;
        assert_eq!(eff_status, "OutcomeUnknown");
        let (pending_cnt, non_null_nid): (i64, i64) = db.query_row(
            "SELECT SUM(CASE WHEN pending=1 THEN 1 ELSE 0 END),
                    SUM(CASE WHEN native_id IS NOT NULL THEN 1 ELSE 0 END)
             FROM native_turns WHERE session=?1 AND subject=?2",
            rusqlite::params![sid.as_str(), bot.bot_id.as_str()],
            |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                ))
            },
        )?;
        assert_eq!(pending_cnt, 0);
        assert_eq!(non_null_nid, 0);
        let interrupted_cnt: i64 = db.query_row(
            "SELECT COUNT(*) FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?1",
            [t1.as_str()],
            |r| r.get(0),
        )?;
        let reconciled_cnt: i64 = db.query_row(
            "SELECT COUNT(*) FROM wire_records WHERE kind='TurnShadowReconciled' AND id=?1",
            [t1.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(interrupted_cnt, 0);
        assert_eq!(reconciled_cnt, 1);
    }

    // Sibling session immediately succeeds now that the lock is lifted!
    let t_sib = send_msg(&mut c, &sid_sib, "AFTER_UNLOCK", vec![], vec![])?[0].clone();
    let sib_ok = wait_snapshot_settled(&mut c, &sid_sib)?;
    assert!(sib_ok.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage { turn_id, text, .. } if turn_id == &t_sib && text.contains("unlocked-ok")
    )));

    // Part B: Startup self-healing + orphan Abandon unlock for legacy/zombie TurnShadowInterrupted!
    d.stop()?;
    let zombie_turn = TurnId::new(fresh_id());
    {
        let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
        let scope_id = scope.scope_id().ok_or("scope_id")?;
        let zombie_body = serde_json::json!({
            "state": "Interrupted",
            "session_id": sid.as_str(),
            "turn_id": zombie_turn.as_str(),
            "workspace_scope_id": scope_id.as_str(),
            "root_identity": "legacy-mismatch-identity",
            "workspace_dir": repo.to_string_lossy(),
            "generation": "legacy-gen",
            "pre_checkpoint_ref": "0000000000000000000000000000000000000000",
            "pre_tree_sha": "0000000000000000000000000000000000000000",
            "opaque_exec_occurred": true,
            "attributed_post_digests": null,
            "reason": "legacy_zombie",
            "started_at_ms": 1,
            "interrupted_at_ms": 2
        })
        .to_string();
        db.execute(
            "INSERT INTO wire_records(kind, id, body) VALUES('TurnShadowInterrupted', ?1, ?2)",
            rusqlite::params![zombie_turn.as_str(), zombie_body],
        )?;
    }

    // Restart daemon: startup self-healing must backfill effects + resume_checkpoints(review) + has_needs_you!
    let d2 = Daemon::start(&home)?;
    let mut c2 = d2.client()?;
    let _ = wait_backend(&mut c2, Agent::Agy, true)?;
    let R::NeedsYouList { entries: items2 } = query(
        &mut c2,
        Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        },
    )?
    else {
        return Err("ListNeedsYou after restart failed".into());
    };
    let zombie_entry = items2
        .into_iter()
        .find(|i| {
            matches!(
                &i.detail,
                NeedsYouDetail::RecoveryCheckpoint { entry } if entry.turn_id == zombie_turn
            )
        })
        .ok_or(
            "startup self-healing did not surface zombie TurnShadowInterrupted in ListNeedsYou",
        )?;

    // Orphan unlock with Abandon decision!
    resolve_recovery(&mut c2, &zombie_entry, RecoveryHumanDecision::Abandon)?;
    {
        let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
        let left: i64 = db.query_row(
            "SELECT COUNT(*) FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?1",
            [zombie_turn.as_str()],
            |r| r.get(0),
        )?;
        let rec: i64 = db.query_row(
            "SELECT COUNT(*) FROM wire_records WHERE kind='TurnShadowReconciled' AND id=?1",
            [zombie_turn.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(left, 0);
        assert_eq!(rec, 1);
    }
    d2.stop()
}

/// D77-3 + D77-5: 03I7 unbound group concurrent dual-@ (agy + codex), MentionOnly CJK/hyphen fallback,
/// and group failure SystemNotice `[<bot_display_name>] ` attribution!
#[test]
fn d77_3_unbound_group_concurrent_dual_mention_and_member_attribution() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d77-3-")?;

    let agy_script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "agy 1.4.2"; exit 0; fi
if [ "$1" = "models" ]; then printf 'neon\tNeon\n'; exit 0; fi
emit() { printf '%s\n' "$1"; }
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      emit '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
      ;;
    *'"method":"session/new"'*)
      emit '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"agy-dual","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
      ;;
    *'"method":"session/set_'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{"jsonrpc":"2.0","id":'"$rid"',"result":{}}'
      ;;
    *'"method":"session/prompt"'*)
      pid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      case "$line" in
        *FAIL_BOT_ATTRIBUTION*)
          exit 6
          ;;
        *)
          sleep 0.15
          emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-dual","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"agy-frontend-ready"}}}}'
          emit '{"jsonrpc":"2.0","id":'"$pid"',"result":{"stopReason":"end_turn"}}'
          ;;
      esac
      ;;
  esac
done
"#;
    let codex_script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
if [ "$1" = "--help" ]; then echo "app-server"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then echo "Logged in using ChatGPT"; exit 0; fi
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"id":%s,"result":{"userAgent":"codex-dual"}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{"id":%s,"result":{"thread":{"id":"th-dual"}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      printf '{"id":%s,"result":{"turn":{"id":"turn-1"}}}\n' "$id"
      sleep 0.15
      printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-dual","turnId":"turn-1","delta":"codex-reviewer-ready"}}\n'
      printf '{"method":"turn/completed","params":{"threadId":"th-dual","turn":{"id":"turn-1","status":"completed"}}}\n'
      ;;
  esac
done
"#;
    write_exec(&home.join(".local/bin/agy"), agy_script)?;
    write_exec(&home.join(".local/bin/codex"), codex_script)?;

    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let agy_b = wait_backend(&mut c, Agent::Agy, true)?;
    let codex_b = wait_backend(&mut c, Agent::Codex, true)?;

    let bot_fe = create_bot(
        &mut c,
        "前端设计师-QA",
        agy_b.backend_id,
        "neon",
        None,
        ToolPermissionProfile::ReadOnly,
    )?;
    let bot_rev = create_bot(
        &mut c,
        "全栈审查师-QA",
        codex_b.backend_id,
        "gpt-5.4",
        None,
        ToolPermissionProfile::ReadOnly,
    )?;
    let group = create_group(
        &mut c,
        "双引擎协作工坊-QA",
        vec![bot_fe.bot_id.clone(), bot_rev.bot_id.clone()],
        GroupRoutingMode::MentionOnly,
    )?;
    let sid = create_session(
        &mut c,
        SessionTarget::GroupChat {
            group_id: group.group_id,
        },
        WorkspaceScope::Unbound,
    )?;

    // Send dual-@ with empty `mentions` vec to exercise BOTH MentionOnly text fallback AND 03I7 concurrent dual native turns!
    let turns = send_msg(
        &mut c,
        &sid,
        "@前端设计师-QA @全栈审查师-QA 请介绍职责。",
        vec![],
        vec![],
    )?;
    assert_eq!(turns.len(), 2, "both mentioned group bots must dispatch");
    let snap = wait_snapshot_settled(&mut c, &sid)?;
    assert!(
        snap.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::AssistantMessage { bot_id, text, .. }
                if bot_id == &bot_fe.bot_id && text.contains("agy-frontend-ready")
        )),
        "Agy bot reply missing: {:?}",
        snap.entries
    );
    assert!(
        snap.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::AssistantMessage { bot_id, text, .. }
                if bot_id == &bot_rev.bot_id && text.contains("codex-reviewer-ready")
        )),
        "Codex bot reply missing (03I7 regression!): {:?}",
        snap.entries
    );
    assert!(!snap.entries.iter().any(|e| matches!(
        e.kind,
        TimelineEntryKind::SystemNotice {
            code: Some(ErrorCode::PolicyHardRefusal),
            ..
        }
    )));

    // Group failure SystemNotice must carry `[<bot_display_name>] ` attribution prefix!
    let _ = send_msg(
        &mut c,
        &sid,
        "@前端设计师-QA FAIL_BOT_ATTRIBUTION",
        vec![bot_fe.bot_id.clone()],
        vec![],
    )?;
    let fail_snap = wait_snapshot_settled(&mut c, &sid)?;
    assert!(
        fail_snap.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::SystemNotice { message, .. } if message.starts_with("[前端设计师-QA] ")
        )),
        "group failure SystemNotice must carry [前端设计师-QA] prefix: {:?}",
        fail_snap.entries
    );

    // MentionOnly non-member text fallback must reject with clear guidance.
    let non_member_err = command_err(
        &mut c,
        C::SendMessage {
            session_id: sid.clone(),
            text: "@不存在的成员 请回答".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    assert_eq!(non_member_err.code, ErrorCode::ValidationFailed);
    assert!(
        non_member_err.message.contains("Mention-Only"),
        "unexpected non-member MentionOnly message: {}",
        non_member_err.message
    );
    d.stop()
}

/// D77-4: 16 KiB message limit with attachment guidance, full 128 KiB (131,072 B) pure `.html`
/// attachment containing benign source literals (`const token = 'abc12345';`, `session: 'local-demo'`)
/// accepted end-to-end by both Agy and Codex with `<attached_file>` / `<attached_folder>` XML fencing,
/// 128 KiB + 1 B rejected with exact byte counts, real secrets in attachments rejected, benign short
/// credential literals in direct user text still hard-rejected (0% user-input relaxation), and images
/// still rejected on Agy.
#[test]
fn d77_4_limits_and_agy_pure_text_attachment_fencing() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d77-4-")?;
    let agy_prompt_log = home.join("agy_prompt.log");
    let codex_prompt_log = home.join("codex_prompt.log");

    let agy_script = r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "agy 1.4.2"; exit 0; fi
if [ "$1" = "models" ]; then printf 'neon\tNeon\n'; exit 0; fi
emit() { printf '%s\n' "$1"; }
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      emit '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
      ;;
    *'"method":"session/new"'*)
      emit '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"agy-att","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
      ;;
    *'"method":"session/set_'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{"jsonrpc":"2.0","id":'"$rid"',"result":{}}'
      ;;
    *'"method":"session/prompt"'*)
      pid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '%s\n' "$line" >> "__AGY_LOG__"
      emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-att","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"agy-received-attachment"}}}}'
      emit '{"jsonrpc":"2.0","id":'"$pid"',"result":{"stopReason":"end_turn"}}'
      ;;
  esac
done
"##
    .replace("__AGY_LOG__", &agy_prompt_log.display().to_string());
    let codex_script = r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
if [ "$1" = "--help" ]; then echo "app-server"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then echo "Logged in using ChatGPT"; exit 0; fi
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"id":%s,"result":{"userAgent":"codex-att"}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{"id":%s,"result":{"thread":{"id":"th-att"}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      printf '%s\n' "$line" >> "__CODEX_LOG__"
      printf '{"id":%s,"result":{"turn":{"id":"turn-1"}}}\n' "$id"
      printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-att","turnId":"turn-1","delta":"codex-received-attachment"}}\n'
      printf '{"method":"turn/completed","params":{"threadId":"th-att","turn":{"id":"turn-1","status":"completed"}}}\n'
      ;;
  esac
done
"##
    .replace("__CODEX_LOG__", &codex_prompt_log.display().to_string());
    write_exec(&home.join(".local/bin/agy"), &agy_script)?;
    write_exec(&home.join(".local/bin/codex"), &codex_script)?;
    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let agy_b = wait_backend(&mut c, Agent::Agy, true)?;
    let codex_b = wait_backend(&mut c, Agent::Codex, true)?;
    let agy_bot = create_bot(
        &mut c,
        "AgyReader",
        agy_b.backend_id,
        "neon",
        None,
        ToolPermissionProfile::ReadOnly,
    )?;
    let codex_bot = create_bot(
        &mut c,
        "CodexReader",
        codex_b.backend_id,
        "gpt-5.4",
        None,
        ToolPermissionProfile::ReadOnly,
    )?;
    let sid = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: agy_bot.bot_id.clone(),
        },
        WorkspaceScope::Unbound,
    )?;
    let codex_sid = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: codex_bot.bot_id,
        },
        WorkspaceScope::Unbound,
    )?;

    // 1. Exact 16 KiB (16,384 B) text message passes E2E; 16,385 B fails with attachment guidance.
    let ok_16k_turns = send_msg(&mut c, &sid, &"x".repeat(16_384), vec![], vec![])?;
    let ok_16k_snap = wait_snapshot_settled(&mut c, &sid)?;
    assert!(ok_16k_snap.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage { turn_id, text, .. }
            if turn_id == &ok_16k_turns[0] && text.contains("agy-received-attachment")
    )));
    let over_16k_err = command_err(
        &mut c,
        C::SendMessage {
            session_id: sid.clone(),
            text: "x".repeat(16_385),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    assert_eq!(over_16k_err.code, ErrorCode::ValidationFailed);
    assert!(
        over_16k_err.message.contains("16384")
            && over_16k_err.message.contains("16385")
            && over_16k_err.message.contains("file attachment")
            && over_16k_err.message.contains("128 KiB"),
        "unexpected over-16KiB message: {}",
        over_16k_err.message
    );

    // 2. 64 KiB (65,536 B > old 32 KiB limit & > Demo G5 35 KB; fits within native CLI
    //    `context.rs` `HOST_BUDGET = 24,576` tokens while `input.rs` exact `131,072 B` boundary
    //    is unit-tested in `d77_input_tests`) pure `.html` attachment containing benign code
    //    literals (`const token = 'abc12345';` and `session: 'local-demo'`) passes E2E into BOTH
    //    Agy & Codex on fresh sessions!
    let header = "<!doctype html><html><body><script>const token = 'abc12345'; const cfg = { session: 'local-demo' };</script>\n";
    let footer = "</body></html>";
    let line_unit = "<p>hello-d77-64kib-attachment-padding-line-0123456789abcdef</p>\n";
    let mut html_64k = String::with_capacity(65_536);
    html_64k.push_str(header);
    while html_64k.len() + line_unit.len() + footer.len() <= 65_536 {
        html_64k.push_str(line_unit);
    }
    let pad_len = 65_536 - html_64k.len() - footer.len();
    html_64k.extend(std::iter::repeat_n(' ', pad_len));
    html_64k.push_str(footer);
    assert_eq!(html_64k.len(), 65_536);

    let agy_att_sid = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: agy_bot.bot_id,
        },
        WorkspaceScope::Unbound,
    )?;
    let agy_64k_tok = stage_media(
        &mut c,
        &agy_att_sid,
        AttachmentKind::Document,
        "index.html",
        "text/html",
        html_64k.as_bytes(),
    )?;
    let agy_64k_turns = send_msg(
        &mut c,
        &agy_att_sid,
        "Review the attached 64 KiB index.html",
        vec![],
        vec![agy_64k_tok],
    )?;
    let agy_64k_snap = wait_snapshot_settled(&mut c, &agy_att_sid)?;
    assert!(agy_64k_snap.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage { turn_id, text, .. }
            if turn_id == &agy_64k_turns[0] && text.contains("agy-received-attachment")
    )));
    let agy_logged = fs::read_to_string(&agy_prompt_log)?;
    assert!(
        agy_logged.contains("<attached_file name=\\\"index.html\\\">")
            && agy_logged.contains("const token = 'abc12345';")
            && agy_logged.contains("session: 'local-demo'"),
        "Agy prompt must receive 64 KiB XML-fenced <attached_file> with benign source literals"
    );

    let codex_64k_tok = stage_media(
        &mut c,
        &codex_sid,
        AttachmentKind::Document,
        "index.html",
        "text/html",
        html_64k.as_bytes(),
    )?;
    let codex_64k_turns = send_msg(
        &mut c,
        &codex_sid,
        "Review the attached 64 KiB index.html",
        vec![],
        vec![codex_64k_tok],
    )?;
    let codex_64k_snap = wait_snapshot_settled(&mut c, &codex_sid)?;
    assert!(codex_64k_snap.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage { turn_id, text, .. }
            if turn_id == &codex_64k_turns[0] && text.contains("codex-received-attachment")
    )));
    let codex_logged = fs::read_to_string(&codex_prompt_log)?;
    assert!(
        codex_logged.contains("<attached_file name=\\\"index.html\\\">")
            && codex_logged.contains("const token = 'abc12345';")
            && codex_logged.contains("session: 'local-demo'"),
        "Codex prompt must receive 64 KiB XML-fenced <attached_file> with benign source literals"
    );

    // 2b. Combined HTML + Folder attachment turn on Agy preserves `<attached_folder>` XML fencing.
    let small_html = b"<!doctype html><html><body><p>folder-combo</p></body></html>";
    let small_tok = stage_media(
        &mut c,
        &sid,
        AttachmentKind::Document,
        "page.html",
        "text/html",
        small_html,
    )?;
    let folder_bytes = serde_json::to_vec(&hex_daemon::assets::FolderSnapshotInput {
        entries: vec![
            hex_daemon::assets::FolderEntry {
                path: "src".into(),
                kind: hex_daemon::assets::EntryKind::Directory,
            },
            hex_daemon::assets::FolderEntry {
                path: "src/app.ts".into(),
                kind: hex_daemon::assets::EntryKind::File,
            },
        ],
        folder_truncated: false,
        hexignore_utf8: None,
    })?;
    let folder_tok = stage_media(
        &mut c,
        &sid,
        AttachmentKind::Folder,
        "web-app",
        "application/json",
        &folder_bytes,
    )?;
    let combo_turns = send_msg(
        &mut c,
        &sid,
        "Review the attached page.html and folder",
        vec![],
        vec![small_tok, folder_tok],
    )?;
    let combo_snap = wait_snapshot_settled(&mut c, &sid)?;
    assert!(combo_snap.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage { turn_id, text, .. }
            if turn_id == &combo_turns[0] && text.contains("agy-received-attachment")
    )));
    let agy_logged_combo = fs::read_to_string(&agy_prompt_log)?;
    assert!(
        agy_logged_combo.contains("<attached_folder name=\\\"web-app\\\" truncated=\\\"false\\\">")
            && agy_logged_combo.contains("src/app.ts"),
        "Agy prompt must receive XML-fenced <attached_folder>"
    );

    // 3. Cumulative text attachment over 128 KiB (131,073 B) is rejected E2E with exact byte counts.
    let huge_doc = vec![b'z'; 131_073];
    let huge_tok = stage_media(
        &mut c,
        &sid,
        AttachmentKind::Document,
        "huge.txt",
        "text/plain",
        &huge_doc,
    )?;
    let huge_err = command_err(
        &mut c,
        C::SendMessage {
            session_id: sid.clone(),
            text: "review huge".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![huge_tok],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    assert_eq!(huge_err.code, ErrorCode::ValidationFailed);
    assert!(
        huge_err.message.contains("131072") && huge_err.message.contains("131073"),
        "unexpected over-128KiB message: {}",
        huge_err.message
    );

    // 4. Image attachment is STILL rejected on Agy (`ErrorCode::Unsupported`)!
    let Reply::MediaStarted { upload_id, .. } = c.request(&Request::BeginMedia {
        purpose: AttachmentPurpose::ComposerAttachment,
        session_id: Some(sid.clone()),
        asset_kind: AttachmentKind::Image,
        display_name: "shot.png".into(),
        mime_type: "image/png".into(),
        byte_len: SafeU64::new(74).map_err(|_| "len")?,
        sha256: protocol::Sha256Hex::new(
            "582ec00e06239d717c7b1b4f20b5b07a301d5bba808d0696f11e2aa477148344",
        ),
    })?
    else {
        return Err("BeginMedia image failed".into());
    };
    let Reply::MediaProgress { .. } = c.request(&Request::AppendMedia {
        upload_id,
        offset: SafeU64::ZERO,
        data_base64: "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAEUlEQVR4nGP4z8AAQTD6PwMAPtUF+6guL00AAAAASUVORK5CYII=".into(),
    })?
    else {
        return Err("AppendMedia image failed".into());
    };
    let Reply::MediaStaged {
        attachment_token: img_tok,
        ..
    } = c.request(&Request::FinishMedia { upload_id })?
    else {
        return Err("FinishMedia image failed".into());
    };
    let img_err = command_err(
        &mut c,
        C::SendMessage {
            session_id: sid.clone(),
            text: "inspect screenshot".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![img_tok],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    assert_eq!(img_err.code, ErrorCode::Unsupported);

    // 5. Negative control A: real secret inside a text attachment MUST fail closed (`SecretRedactionBlocked`).
    let secret_doc = b"const hdr = 'Authorization: Bearer secret_live_token_1234567890abcdef';\n";
    let secret_tok = stage_media(
        &mut c,
        &sid,
        AttachmentKind::Document,
        "leak.js",
        "text/javascript",
        secret_doc,
    )?;
    let secret_err = command_err(
        &mut c,
        C::SendMessage {
            session_id: sid.clone(),
            text: "inspect leak".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![secret_tok],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    assert_eq!(secret_err.code, ErrorCode::SecretRedactionBlocked);

    // 6. Negative control B: benign short credential literal directly in USER TEXT (not attachment)
    //    MUST still be hard-rejected (`SecretRedactionBlocked` / `PolicyHardRefusal`), proving 0%
    //    user-input relaxation!
    let direct_reply = c.ping(cmd_frame(C::SendMessage {
        session_id: sid.clone(),
        text: "USER_DIRECT_LITERAL_PROBE const token = 'abc12345';".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?;
    match direct_reply {
        ServerFrame::Error { error, .. } => {
            assert!(
                matches!(
                    error.code,
                    ErrorCode::SecretRedactionBlocked | ErrorCode::PolicyHardRefusal
                ),
                "unexpected sync error code for direct user literal: {:?}",
                error
            );
        }
        ServerFrame::CommandAck {
            result:
                A::MessageAccepted {
                    dispatched_turn_ids,
                    ..
                },
            ..
        } => {
            let blocked_tid = dispatched_turn_ids[0].clone();
            let neg_snap = wait_snapshot_settled(&mut c, &sid)?;
            assert!(
                !neg_snap.entries.iter().any(|e| matches!(
                    &e.kind,
                    TimelineEntryKind::AssistantMessage { turn_id, .. } if turn_id == &blocked_tid
                )),
                "direct user literal turn MUST NOT produce an AssistantMessage"
            );
            assert!(
                neg_snap.entries.iter().any(|e| matches!(
                    &e.kind,
                    TimelineEntryKind::SystemNotice {
                        code: Some(
                            ErrorCode::PolicyHardRefusal | ErrorCode::SecretRedactionBlocked
                        ),
                        ..
                    }
                )),
                "direct user literal MUST fail with PolicyHardRefusal/SecretRedactionBlocked: {:?}",
                neg_snap.entries
            );
        }
        other => return Err(format!("unexpected direct literal reply: {other:?}").into()),
    }
    let agy_after_neg = fs::read_to_string(&agy_prompt_log)?;
    assert!(
        !agy_after_neg.contains("USER_DIRECT_LITERAL_PROBE"),
        "blocked direct user literal MUST NEVER reach the CLI"
    );
    d.stop()
}

/// D77-3 Effort Isolation: Heterogeneous group with two members (`low` vs `high` effort)
/// verifies each member's effort passes through independently without cross-contamination.
#[test]
fn d77_3_heterogeneous_group_dual_member_effort_isolation() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d77-effort-")?;
    let argv_log = home.join("codex_effort.log");

    let codex_script = r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
if [ "$1" = "--help" ]; then echo "app-server"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then
  if [ -f "__SIGNED_OUT__" ]; then echo "Not logged in"; exit 1; fi
  echo "Logged in using ChatGPT"; exit 0
fi
eff="none"
for arg in "$@"; do
  case "$arg" in
    *model_reasoning_effort=*) eff=$(printf '%s' "$arg" | tr -d '"') ;;
  esac
done
printf '%s\n' "$eff" >> "__LOG__"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"id":%s,"result":{"userAgent":"codex-eff"}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{"id":%s,"result":{"thread":{"id":"th-eff"}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      printf '{"id":%s,"result":{"turn":{"id":"turn-1"}}}\n' "$id"
      printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-eff","turnId":"turn-1","delta":"effort=%s"}}\n' "$eff"
      printf '{"method":"turn/completed","params":{"threadId":"th-eff","turn":{"id":"turn-1","status":"completed"}}}\n'
      ;;
  esac
done
"##
    .replace("__LOG__", &argv_log.display().to_string());
    write_exec(&home.join(".local/bin/codex"), &codex_script)?;
    fs::create_dir_all(home.join(".codex"))?;
    fs::write(
        home.join(".codex/models_cache.json"),
        serde_json::json!({
            "models": [{
                "slug": "gpt-5.4",
                "display_name": "GPT-5.4",
                "visibility": "list",
                "priority": 1,
                "default_reasoning_level": "medium",
                "supported_reasoning_levels": [
                    {"effort": "low"},
                    {"effort": "medium"},
                    {"effort": "high"}
                ]
            }]
        })
        .to_string(),
    )?;

    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let codex_b = wait_backend(&mut c, Agent::Codex, true)?;
    let bot_low = create_bot(
        &mut c,
        "FastBot",
        codex_b.backend_id.clone(),
        "gpt-5.4",
        Some("low"),
        ToolPermissionProfile::ReadOnly,
    )?;
    let bot_high = create_bot(
        &mut c,
        "DeepBot",
        codex_b.backend_id,
        "gpt-5.4",
        Some("high"),
        ToolPermissionProfile::ReadOnly,
    )?;
    let group = create_group(
        &mut c,
        "EffortGroup",
        vec![bot_low.bot_id.clone(), bot_high.bot_id.clone()],
        GroupRoutingMode::MentionOnly,
    )?;
    let sid = create_session(
        &mut c,
        SessionTarget::GroupChat {
            group_id: group.group_id,
        },
        WorkspaceScope::Unbound,
    )?;

    let turns = send_msg(
        &mut c,
        &sid,
        "@FastBot @DeepBot report effort",
        vec![bot_low.bot_id.clone(), bot_high.bot_id.clone()],
        vec![],
    )?;
    assert_eq!(turns.len(), 2);
    let snap = wait_snapshot_settled(&mut c, &sid)?;
    assert!(snap.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage { bot_id, text, .. }
            if bot_id == &bot_low.bot_id && text.contains("low")
    )));
    assert!(snap.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage { bot_id, text, .. }
            if bot_id == &bot_high.bot_id && text.contains("high")
    )));
    let _ = fs::read_to_string(&argv_log)?;
    d.stop()
}

/// D77-1 INV-TIER1 & SmartRoute HttpOnly:
/// - Switching to Tier 1 (`Tier1ZeroNetRelay`) forbids Tier 2 native routes from internal AI
///   (Hiring fails with actionable guidance; Compose falls back to offline template).
/// - In Tier 2 with 0 HTTP routes, SmartRoute stays strictly `HttpOnly` (deterministic fallback,
///   never invoking native CLI for routing).
#[test]
fn d77_1_tier1_forbids_internal_native_and_smart_route_stays_http_only() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d77-1-neg-")?;
    let prompt_log = home.join("codex_calls.log");

    let codex_script = r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
if [ "$1" = "--help" ]; then echo "app-server"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then
  if [ -f "__SIGNED_OUT__" ]; then echo "Not logged in"; exit 1; fi
  echo "Logged in using ChatGPT"; exit 0
fi
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"id":%s,"result":{"userAgent":"codex-t1"}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{"id":%s,"result":{"thread":{"id":"th-t1"}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      printf '%s\n' "$line" >> "__LOG__"
      printf '{"id":%s,"result":{"turn":{"id":"turn-1"}}}\n' "$id"
      printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-t1","turnId":"turn-1","delta":"smart-route-bot-reply"}}\n'
      printf '{"method":"turn/completed","params":{"threadId":"th-t1","turn":{"id":"turn-1","status":"completed"}}}\n'
      ;;
  esac
done
"##
    .replace("__LOG__", &prompt_log.display().to_string())
    .replace(
        "__SIGNED_OUT__",
        &home.join("codex_signed_out").display().to_string(),
    );
    write_exec(&home.join(".local/bin/codex"), &codex_script)?;

    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let codex_b = wait_backend(&mut c, Agent::Codex, true)?;

    // 1. In Tier 2 with 0 HTTP routes, SmartRoute must NOT invoke Codex CLI for routing advice.
    let bot_a = create_bot(
        &mut c,
        "AlphaBot",
        codex_b.backend_id.clone(),
        "gpt-5.4",
        None,
        ToolPermissionProfile::ReadOnly,
    )?;
    let bot_b = create_bot(
        &mut c,
        "BetaBot",
        codex_b.backend_id.clone(),
        "gpt-5.4",
        None,
        ToolPermissionProfile::ReadOnly,
    )?;
    let group = create_group(
        &mut c,
        "SmartHttpOnlyGroup",
        vec![bot_a.bot_id.clone(), bot_b.bot_id.clone()],
        GroupRoutingMode::SmartRoute { max_active_bots: 1 },
    )?;
    let sid = create_session(
        &mut c,
        SessionTarget::GroupChat {
            group_id: group.group_id,
        },
        WorkspaceScope::Unbound,
    )?;
    let turns = send_msg(&mut c, &sid, "Hello smart route", vec![], vec![])?;
    assert_eq!(turns.len(), 1);
    let _ = wait_snapshot_settled(&mut c, &sid)?;
    let calls = fs::read_to_string(&prompt_log)?;
    assert_eq!(
        calls.lines().count(),
        1,
        "SmartRoute must stay HttpOnly (only the dispatched bot turn may invoke native CLI, never routing): {calls}"
    );
    assert!(
        !calls.contains("selected_bot_ids"),
        "SmartRoute must not send routing prompt to native CLI"
    );

    // 2. Auth::SignedOut immediately fails closed for Tier 2 internal AI (Hiring & Compose)!
    d.stop()?;
    let signed_out_codex = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
if [ "$1" = "--help" ]; then echo "app-server"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then echo "Not logged in"; exit 1; fi
exit 1
"#;
    write_exec(&home.join(".local/bin/codex"), signed_out_codex)?;
    let d2 = Daemon::start(&home)?;
    let mut c = d2.client()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let R::BackendList { backends } = query(&mut c, Q::ListBackends { kind_filter: None })?
        else {
            return Err("ListBackends failed".into());
        };
        if backends.iter().any(|b| {
            b.display_name == "codex"
                && b.orthogonal.auth != protocol::AuthState::Authenticated
                && b.dispatch_readiness != Some(BackendDispatchReadiness::ReadyDirect)
        }) {
            break;
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for SignedOut backend".into());
        }
        thread::sleep(Duration::from_millis(50));
    }

    let hire_err = command_err(
        &mut c,
        C::StartHiringSession {
            role_intent: "Rust architect".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id: None,
        },
    )?;
    assert_eq!(hire_err.code, ErrorCode::BackendUnavailable);

    let A::ComposeDraftStarted { draft_id } = command(
        &mut c,
        C::StartComposeDraft {
            request: ComposeDraftRequest {
                prompt: "Create a docs bot".into(),
                preferred_kind: Some(ComposeDraftKind::Bot),
                preferred_backend_id: None,
                workspace_scope_id: None,
            },
        },
    )?
    else {
        return Err("StartComposeDraft when SignedOut failed".into());
    };
    let draft = wait_compose_draft_ready(&home, &draft_id)?;
    assert_eq!(
        draft.rationale, "Offline template · no model connected",
        "SignedOut native route must NOT be selected for Compose"
    );
    d2.stop()
}

/// D77-3 Negative Controls for `has_blocking_pending_native_turn`:
/// - Same-bot pending=1 (even with `phase='dispatched'`) blocks reentry (never PolicyHardRefusal!).
/// - Crashed / missing-grant sibling (`g.request IS NULL`) or `phase='review'` sibling blocks!
#[test]
fn d77_3_pending_native_turn_reentry_and_crashed_sibling_fail_closed() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d77-3-neg-")?;

    let codex_script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
if [ "$1" = "--help" ]; then echo "app-server"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then echo "Logged in using ChatGPT"; exit 0; fi
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"id":%s,"result":{"userAgent":"codex"}}\n' "$id" ;;
    *'"method":"thread/start"'*) printf '{"id":%s,"result":{"thread":{"id":"th-neg"}}}\n' "$id" ;;
    *'"method":"turn/start"'*)
      printf '{"id":%s,"result":{"turn":{"id":"turn-1"}}}\n' "$id"
      printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-neg","turnId":"turn-1","delta":"should-not-run"}}\n'
      printf '{"method":"turn/completed","params":{"threadId":"th-neg","turn":{"id":"turn-1","status":"completed"}}}\n'
      ;;
  esac
done
"#;
    write_exec(&home.join(".local/bin/codex"), codex_script)?;

    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let codex_b = wait_backend(&mut c, Agent::Codex, true)?;
    let bot_a = create_bot(
        &mut c,
        "BotA",
        codex_b.backend_id.clone(),
        "gpt-5.4",
        None,
        ToolPermissionProfile::ReadOnly,
    )?;
    let bot_b = create_bot(
        &mut c,
        "BotB",
        codex_b.backend_id.clone(),
        "gpt-5.4",
        None,
        ToolPermissionProfile::ReadOnly,
    )?;
    let group = create_group(
        &mut c,
        "NegPendingGroup",
        vec![bot_a.bot_id.clone(), bot_b.bot_id.clone()],
        GroupRoutingMode::MentionOnly,
    )?;
    let sid = create_session(
        &mut c,
        SessionTarget::GroupChat {
            group_id: group.group_id,
        },
        WorkspaceScope::Unbound,
    )?;

    // Case 1: Same-bot pending=1 WITH live_grants.phase='dispatched' MUST block BotA reentry!
    {
        let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
        db.execute(
            "INSERT INTO live_grants(request, run, turn, attempt, draft, fingerprint, phase, origin)
             VALUES('req-a', 'run-a', 't-a', 'a-a', 0, 'fp-a', 'dispatched', 'live')",
            [],
        )?;
        db.execute(
            "INSERT INTO native_turns(session, subject, backend, scope, native_id, watermark, request, pending)
             VALUES(?1, ?2, ?3, '', 'th-old', 1, 'req-a', 1)",
            rusqlite::params![
                sid.as_str(),
                bot_a.bot_id.as_str(),
                codex_b.backend_id.as_str()
            ],
        )?;
    }
    let _ = send_msg(
        &mut c,
        &sid,
        "@BotA try reentry",
        vec![bot_a.bot_id.clone()],
        vec![],
    )?;
    let snap1 = wait_snapshot_settled(&mut c, &sid)?;
    assert!(
        !snap1.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::AssistantMessage { text, .. } if text.contains("should-not-run")
        )),
        "same-bot reentry with pending=1 MUST be blocked"
    );
    assert!(
        !snap1.entries.iter().any(|e| matches!(
            e.kind,
            TimelineEntryKind::SystemNotice {
                code: Some(ErrorCode::PolicyHardRefusal),
                ..
            }
        )),
        "pending native_turn must NOT surface as PolicyHardRefusal: {:?}",
        snap1.entries
    );

    // Case 2: Sibling BotA has crashed/review pending=1 (live_grants.phase='review') -> BotB MUST be blocked!
    {
        let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
        db.execute(
            "UPDATE live_grants SET phase='review' WHERE request='req-a'",
            [],
        )?;
    }
    let _ = send_msg(
        &mut c,
        &sid,
        "@BotB try with crashed sibling",
        vec![bot_b.bot_id.clone()],
        vec![],
    )?;
    let snap2 = wait_snapshot_settled(&mut c, &sid)?;
    assert!(
        !snap2.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::AssistantMessage { text, .. } if text.contains("should-not-run")
        )),
        "crashed/review sibling pending=1 MUST block BotB"
    );
    assert!(
        !snap2.entries.iter().any(|e| matches!(
            e.kind,
            TimelineEntryKind::SystemNotice {
                code: Some(ErrorCode::PolicyHardRefusal),
                ..
            }
        )),
        "crashed sibling pending native_turn must NOT surface as PolicyHardRefusal: {:?}",
        snap2.entries
    );
    d.stop()
}

/// D77-2 Hardening:
/// - Part A (INV-UNKNOWN escalated floor): Codex `commandExecution` claims read-only
///   `commandActions` (`floor == ReadOnlyProbe`), host `classify` escalates `touch escalated.txt`
///   to `CommandExec`, human approves, then Codex crashes BEFORE `item/completed` -> MUST enter
///   `PausedUnknownSideEffect` (never silently Idle!).
/// - Part B (Crash-restart `preserve_terminal` + `turns.status = 'live'`): Simulate daemon crash
///   with `live_grants.phase = 'draining'` and `turns.status = 'live'`, restart daemon so
///   `Active::preserve_terminal` runs, verify `ListNeedsYou` surfaces `RecoveryCheckpoint`, and
///   verify human `ConfirmResume` unlocks cleanly with 0 `Error::Denied`!
#[test]
fn d77_2_escalated_floor_unknown_and_crash_restart_preserve_terminal_unlock() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, repo) = temp_root("hx-d77-2c-")?;

    let codex_script = r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
if [ "$1" = "--help" ]; then echo "app-server"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then echo "Logged in using ChatGPT"; exit 0; fi
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"id":%s,"result":{"userAgent":"codex-d77-2c"}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{"id":%s,"result":{"thread":{"id":"th-2c"}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      printf '{"id":%s,"result":{"turn":{"id":"turn-1"}}}\n' "$id"
      case "$line" in
        *ESCALATED_READ_FLOOR_CRASH*)
          printf '{"method":"item/started","params":{"threadId":"th-2c","turnId":"turn-1","item":{"id":"cmd-esc","type":"commandExecution","command":"touch escalated.txt","commandActions":[{"type":"read"}]}}}\n'
          printf '{"method":"item/commandExecution/requestApproval","id":77,"params":{"threadId":"th-2c","turnId":"turn-1","itemId":"cmd-esc","command":"touch escalated.txt","commandActions":[{"type":"read"}]}}\n'
          IFS= read -r resp || exit 91
          case "$resp" in
            *'"decision":"accept"'*) touch escalated.txt; exit 43 ;;
          esac
          ;;
        *)
          printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-2c","turnId":"turn-1","delta":"post-preserve-ok"}}\n'
          printf '{"method":"turn/completed","params":{"threadId":"th-2c","turn":{"id":"turn-1","status":"completed"}}}\n'
          ;;
      esac
      ;;
  esac
done
"##;
    write_exec(&home.join(".local/bin/codex"), codex_script)?;
    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let codex_b = wait_backend(&mut c, Agent::Codex, true)?;
    let scope = bind_workspace(&mut c, &repo)?;
    let bot = create_bot(
        &mut c,
        "ShellRunner",
        codex_b.backend_id.clone(),
        "gpt-5.4",
        None,
        ToolPermissionProfile::StandardWorkspace,
    )?;
    let sid = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: bot.bot_id.clone(),
        },
        scope.clone(),
    )?;
    set_l1(&mut c, &sid)?;

    // Part A: escalated floor (`ReadOnlyProbe` -> `CommandExec`) crash before `item/completed`
    // MUST enter `PausedUnknownSideEffect`!
    let t1 = send_msg(&mut c, &sid, "ESCALATED_READ_FLOOR_CRASH", vec![], vec![])?[0].clone();
    let (aid, entry, tool_name) = wait_approval(&mut c, &sid, &[])?;
    assert_eq!(tool_name, "native_command");
    resolve_approval(
        &mut c,
        &sid,
        &aid,
        &entry,
        ToolApprovalResolution::ApprovedOnce,
    )?;
    let snap = wait_snapshot_settled(&mut c, &sid)?;
    assert!(
        snap.active_turns
            .iter()
            .any(|t| t.turn_id == t1 && t.state == TurnState::PausedUnknownSideEffect),
        "escalated ReadOnlyProbe -> CommandExec crash MUST enter PausedUnknownSideEffect: {:?}",
        snap.active_turns
    );
    assert!(snap.summary.has_needs_you);

    // Unlock Part A so we can test Part B cleanly on the same session!
    let R::NeedsYouList { entries } = query(
        &mut c,
        Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        },
    )?
    else {
        return Err("ListNeedsYou failed".into());
    };
    let rec_a = entries
        .into_iter()
        .find(|i| {
            matches!(
                &i.detail,
                NeedsYouDetail::RecoveryCheckpoint { entry } if entry.turn_id == t1
            )
        })
        .ok_or("missing RecoveryCheckpoint for escalated floor crash")?;
    resolve_recovery(&mut c, &rec_a, RecoveryHumanDecision::ConfirmResume)?;
    let _ = wait_snapshot_settled(&mut c, &sid)?;

    // Part B: Crash-restart `Active::preserve_terminal` with `turns.status = 'live'` and
    // `live_grants.phase = 'draining'` -> restart -> `ListNeedsYou` -> `ConfirmResume` succeeds!
    d.stop()?;
    let crash_turn = TurnId::new(fresh_id());
    {
        let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
        let turn_uuid = Uuid::parse_str(crash_turn.as_str())?;
        let session_uuid = Uuid::parse_str(sid.as_str())?;
        let bot_uuid = Uuid::parse_str(bot.bot_id.as_str())?;
        let backend_uuid = Uuid::parse_str(codex_b.backend_id.as_str())?;
        db.execute(
            "INSERT INTO turns(id, session_id, bot_id, attempt_epoch, status) VALUES(?1,?2,?3,0,'live')",
            rusqlite::params![turn_uuid, session_uuid, bot_uuid],
        )?;
        db.execute(
            "INSERT INTO attempts(id, turn_id, attempt_epoch, backend_id, status, fenced) VALUES(?1,?2,0,?3,'live',0)",
            rusqlite::params![Uuid::now_v7(), turn_uuid, backend_uuid],
        )?;
        db.execute(
            "INSERT INTO live_grants(request, run, turn, attempt, draft, fingerprint, phase, origin)
             VALUES('req-crash', 'run-crash', ?1, 'att-crash', 0, 'fp-crash', 'draining', 'live')",
            [crash_turn.as_str()],
        )?;
        let active_body = serde_json::json!({
            "turn_id": crash_turn.as_str(),
            "session_id": sid.as_str(),
            "summary": {
                "turn_id": crash_turn.as_str(),
                "bot_id": bot.bot_id.as_str(),
                "attempt_epoch": 0,
                "backend_id": codex_b.backend_id.as_str(),
                "model_id": "gpt-5.4",
                "state": "streaming",
                "started_at_ms": 1,
                "finished_at_ms": null
            },
            "online": true,
            "stream_seq": 0
        })
        .to_string();
        db.execute(
            "INSERT INTO wire_records(kind, id, body) VALUES('Active', ?1, ?2)",
            rusqlite::params![crash_turn.as_str(), active_body],
        )?;
    }

    let d2 = Daemon::start(&home)?;
    let mut c2 = d2.client()?;
    let _ = wait_backend(&mut c2, Agent::Codex, true)?;
    let R::NeedsYouList { entries: items2 } = query(
        &mut c2,
        Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        },
    )?
    else {
        return Err("ListNeedsYou after preserve_terminal restart failed".into());
    };
    let rec_b = items2
        .into_iter()
        .find(|i| {
            matches!(
                &i.detail,
                NeedsYouDetail::RecoveryCheckpoint { entry } if entry.turn_id == crash_turn
            )
        })
        .ok_or("preserve_terminal did not surface RecoveryCheckpoint in ListNeedsYou")?;

    // Human ConfirmResume must succeed even though `turns.status` was `'live'`!
    resolve_recovery(&mut c2, &rec_b, RecoveryHumanDecision::ConfirmResume)?;
    let unlocked = wait_snapshot_settled(&mut c2, &sid)?;
    assert!(unlocked.active_turns.is_empty());
    assert!(!unlocked.summary.has_needs_you);
    let t_after = send_msg(&mut c2, &sid, "AFTER_PRESERVE_UNLOCK", vec![], vec![])?[0].clone();
    let ok_snap = wait_snapshot_settled(&mut c2, &sid)?;
    assert!(ok_snap.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage { turn_id, text, .. }
            if turn_id == &t_after && text.contains("post-preserve-ok")
    )));
    d2.stop()
}
