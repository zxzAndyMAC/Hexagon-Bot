use super::*;
use hex_protocol::{ErrorCode, ProtocolError, SessionId, ToolApprovalId, TurnId};

#[derive(Serialize, Deserialize)]
#[serde(try_from = "String")]
pub(in crate::transport) struct Hash12(String);
impl TryFrom<String> for Hash12 {
    type Error = &'static str;
    fn try_from(s: String) -> std::result::Result<Self, Self::Error> {
        if s.len() == 12
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            Ok(Self(s))
        } else {
            Err("digest")
        }
    }
}
pub(in crate::transport) fn sid_hash(id: &str) -> Hash12 {
    Hash12(hex_core::sha256(id.as_bytes()).to_hex()[..12].to_owned())
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(in crate::transport) enum Tag {
    Native,
    NativeWrite,
    NativeCommand,
    NativeRead,
    RunShell,
    ApplyPatch,
    AllowAuto,
    AllowScoped,
    EscalateL2,
    Deny,
    ActionSegment,
    WalkCheck,
    CommandActionsMismatch,
    CommandPolicy,
    ProtectedPath,
    RoLinkedWrite,
    ReadOnly,
    CodexNoEscalation,
    NpxL2,
    SessionGrant,
    Guardian,
    Policy,
    Hook,
    Requested,
    Approved,
    Declined,
    Timeout,
    Resumed,
    DaemonInstanceChanged,
    LagBudgetExceeded,
    CursorOutsideHistory,
    Drag,
    Click,
    Scroll,
    KeyPress,
    InsertText,
    Ok,
    ResolvedLive,
    Conflict,
    Denied,
    OutcomeUnknown,
    Invalid,
    Started,
    WaitWriteLock,
    LockAcquired,
    PausedHuman,
    ResumedHuman,
    Steered,
    Completed,
    Failed,
    Cancelled,
    StashDirtyProtectedFile,
    #[serde(rename = "CommandPolicyDenied")]
    CommandPolicyDenied,
    Git,
    Node,
    Npx,
    Cat,
    Rg,
    Ls,
}

fn sanitize_detail(raw: &str) -> Option<Tag> {
    let mut s = hex_core::strip_host_home_prefixes(raw);
    s.retain(|c| !c.is_control());
    while let Some(i) = s.find("/Volumes/") {
        let rest = &s[i + 9..];
        let len = rest.find('/').unwrap_or(rest.len());
        s.replace_range(i..i + 9 + len, "<vol>");
    }
    s.truncate(s.floor_char_boundary(96));
    hex_core::SecretRedactor::new()
        .inspect_bytes(s.as_bytes())
        .ok()?;
    if raw != s {
        return None;
    }
    match s.as_str() {
        "stash_dirty_protected_file" => Some(Tag::StashDirtyProtectedFile),
        "CommandPolicyDenied" => Some(Tag::CommandPolicyDenied),
        _ => None,
    }
}

fn operation<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if (1..=80).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        Ok(s)
    } else {
        Err(serde::de::Error::custom("invalid operation"))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::transport) enum TopicKind {
    SessionTimeline,
    ComposeDraft,
    BackendStatus,
    UsageMicroCard,
    CuaStatus,
    CuaGlobalStatus,
    BrowserStatus,
    PtyOutput,
    ServiceEvents,
    ModelSelection,
    QuotaWindows,
    KeepAwake,
    BackendUpdate,
    GroupTasks,
    AppUpdate,
    SttModelDownload,
    ActiveRuns,
    Hiring,
    WorkspaceDiagnostics,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::transport) enum DebugEvent {
    RpcError {
        #[serde(deserialize_with = "operation")]
        command: String,
        error_code: ErrorCode,
        static_details: Option<Tag>,
        sid: Option<Hash12>,
    },
    PolicyDecision {
        tool_kind: Tag,
        decision: Tag,
        rule_reason: Tag,
        preview_symbolic: Option<Tag>,
        sid: Hash12,
        turn_id: Uuid,
    },
    ApprovalLifecycle {
        approval_id: Uuid,
        state: Tag,
        delegated_specialist: bool,
        wait_ms: u64,
        sid: Hash12,
        turn_id: Uuid,
    },
    StreamResync {
        topic_kind: TopicKind,
        subscription_id: Hash12,
        cursor: SafeU64,
        head: SafeU64,
        reason: Tag,
    },
    BrowserInput {
        action_kind: Tag,
        req_seq: SafeU64,
        latest_seq: Option<SafeU64>,
        result: Tag,
        points: Option<usize>,
    },
    TurnState {
        sid: Hash12,
        turn_id: Uuid,
        phase: Tag,
        terminal_reason: Option<ErrorCode>,
        wait_ms: Option<u64>,
    },
}

impl Logs {
    pub(in crate::transport) fn event(&self, build: impl FnOnce() -> Option<DebugEvent>) {
        if !self.enabled() {
            return;
        }
        let Some(event) = build() else { return };
        let Ok(mut last) = self.event_time.lock() else {
            return;
        };
        let Ok(now) = super::super::wire::now() else {
            return;
        };
        *last = now.get().max(*last + 1);
        let Ok(ts_ms) = SafeU64::new(*last) else {
            return;
        };
        let row = Line {
            event: Some(event),
            ts_ms,
            component: Component::Event,
            level: Level::Debug,
            session_id: None,
            turn_id: None,
            attempt_epoch: None,
            bot_id: None,
            backend_id: None,
            seq: None,
            elapsed_us: SafeU64::ZERO,
            phase: None,
            failure: None,
            marks_us: None,
        };
        let _ = self.write(row, Source::Wire(None));
    }
    pub(in crate::transport) fn rpc(
        &self,
        command: String,
        sid: Option<Hash12>,
        error: &ProtocolError,
    ) {
        self.event(|| {
            Some(DebugEvent::RpcError {
                command,
                sid,
                error_code: error.code,
                static_details: if error.code == ErrorCode::Internal {
                    None
                } else {
                    sanitize_detail(error.details.as_deref().unwrap_or(&error.message))
                },
            })
        });
    }
    pub(in crate::transport) fn turn(
        &self,
        s: &SessionId,
        t: &TurnId,
        phase: Tag,
        terminal_reason: Option<ErrorCode>,
        wait_ms: Option<u64>,
    ) {
        self.event(|| {
            Some(DebugEvent::TurnState {
                sid: sid_hash(s.as_str()),
                turn_id: t.as_str().parse().ok()?,
                phase,
                terminal_reason,
                wait_ms,
            })
        })
    }
    pub(in crate::transport) fn policy(
        &self,
        s: &SessionId,
        t: &TurnId,
        tool_kind: Tag,
        decision: Tag,
        rule_reason: Tag,
        preview: Option<&str>,
    ) {
        self.event(|| {
            let preview_symbolic = if rule_reason == Tag::ProtectedPath {
                None
            } else {
                match preview.and_then(|s| s.split_ascii_whitespace().next()) {
                    Some("git") => Some(Tag::Git),
                    Some("node") => Some(Tag::Node),
                    Some("npx") => Some(Tag::Npx),
                    Some("cat") => Some(Tag::Cat),
                    Some("rg") => Some(Tag::Rg),
                    Some("ls") => Some(Tag::Ls),
                    _ => None,
                }
            };
            Some(DebugEvent::PolicyDecision {
                tool_kind,
                decision,
                rule_reason,
                preview_symbolic,
                sid: sid_hash(s.as_str()),
                turn_id: t.as_str().parse().ok()?,
            })
        })
    }
    pub(in crate::transport) fn approval(
        &self,
        s: &SessionId,
        t: &TurnId,
        id: &ToolApprovalId,
        state: Tag,
        delegated_specialist: bool,
        wait_ms: u64,
    ) {
        self.event(|| {
            Some(DebugEvent::ApprovalLifecycle {
                sid: sid_hash(s.as_str()),
                turn_id: t.as_str().parse().ok()?,
                approval_id: id.as_str().parse().ok()?,
                state,
                delegated_specialist,
                wait_ms,
            })
        })
    }
}

#[cfg(test)]
#[test]
fn inv_v418_sec5_01_to_05_closed_event_roundtrip() -> Result<()> {
    use hex_protocol::CommandResponse;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let store = crate::store::Store::open(dir.path())?;
    let logs = Logs::new(dir.path(), false, store.clone())?;
    let sid = SessionId::new(Uuid::now_v7().to_string());
    let turn = TurnId::new(Uuid::now_v7().to_string());
    let aid = ToolApprovalId::new(Uuid::now_v7().to_string());
    let secret =
        "prompt /Users/private /Volumes/secret/a .git/config sk-12345678901234567890123456";
    let fire = || {
        logs.event(|| {
            Some(DebugEvent::RpcError {
                command: "load_session".into(),
                error_code: ErrorCode::NotFound,
                static_details: sanitize_detail(secret),
                sid: Some(sid_hash(sid.as_str())),
            })
        });
        logs.policy(
            &sid,
            &turn,
            Tag::Native,
            Tag::Deny,
            Tag::ProtectedPath,
            Some("git .git/config"),
        );
        logs.approval(&sid, &turn, &aid, Tag::Requested, true, 0);
        logs.event(|| {
            Some(DebugEvent::StreamResync {
                topic_kind: TopicKind::SessionTimeline,
                subscription_id: sid_hash(secret),
                cursor: 1.into(),
                head: 2.into(),
                reason: Tag::LagBudgetExceeded,
            })
        });
        logs.event(|| {
            Some(DebugEvent::BrowserInput {
                action_kind: Tag::InsertText,
                req_seq: 1.into(),
                latest_seq: Some(2.into()),
                result: Tag::Conflict,
                points: None,
            })
        });
        logs.turn(&sid, &turn, Tag::Started, None, None);
    };
    let path = dir.path().join("logs/global/current.jsonl");
    logs.event(|| unreachable!("disabled event construction"));
    fire();
    assert!(!path.exists());
    for n in 1..=2 {
        logs.toggle(&store, true)?;
        fire();
        logs.toggle(&store, false)?;
        let raw = std::fs::read_to_string(&path)?;
        fire();
        assert_eq!(raw, std::fs::read_to_string(&path)?);
        assert_eq!(raw.lines().count(), 6 * n);
        assert_eq!(
            std::fs::metadata(&path)?.permissions().mode() & 0o777,
            0o600
        );
        logs.reopen()?;
        let CommandResponse::DebugBundleExported { archive_path, .. } = logs.export(None)? else {
            return Err(Error::Invalid);
        };
        assert_eq!(raw, std::fs::read_to_string(archive_path)?);
        let mut last = 0;
        for line in raw.lines() {
            assert!(line.len() < 4096);
            let v: serde_json::Value = serde_json::from_str(line).map_err(|_| Error::Invalid)?;
            for k in [
                "ts_ms",
                "level",
                "component",
                "session_id",
                "turn_id",
                "attempt_epoch",
                "bot_id",
                "backend_id",
                "seq",
                "elapsed_us",
            ] {
                assert!(v.get(k).is_some());
            }
            let stamp = v["ts_ms"].as_u64().ok_or(Error::Invalid)?;
            assert!(stamp > last);
            last = stamp;
            let mut event = v["event"].clone();
            if let Some(hash) = event["sid"].as_str() {
                assert!(hash.len() == 12 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
            }
            if event["type"] == "policy_decision" {
                assert_eq!(
                    event.get("preview_symbolic"),
                    Some(&serde_json::Value::Null)
                );
            }
            event["text"] = secret.into();
            assert!(serde_json::from_value::<DebugEvent>(event).is_err());
        }
        for bad in [
            "prompt",
            "/Users/",
            "/Volumes/",
            "sk-",
            ".git/config",
            sid.as_str(),
        ] {
            assert!(!raw.contains(bad));
        }
    }
    assert!(sanitize_detail("CommandPolicyDenied").is_some());
    assert!(sanitize_detail("CommandPolicyDenied\n").is_none());
    Ok(())
}
