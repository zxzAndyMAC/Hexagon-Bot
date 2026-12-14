//! Independent desktop-shaped client. Only Shutdown uses the legacy control frame.
use hex_protocol::*;
use ring::hmac;
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
fn home() -> Test<TempDir> {
    Ok(tempfile::tempdir_in("/tmp")?)
}
struct Daemon(Child, PathBuf);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Daemon {
    fn launch(home: &Path, debug: bool) -> Test<Self> {
        let root = home.join(".hexagon/v2/run");
        std::fs::create_dir_all(root.parent().ok_or("root")?)?;
        let mut child = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
            .arg(&root)
            .current_dir(home)
            .env_clear()
            .env("HOME", home)
            .env("HEX_DEBUG", if debug { "1" } else { "0" })
            .stdin(Stdio::piped())
            .spawn()?;
        child.stdin.take().ok_or("stdin")?.write_all(&[42; 32])?;
        Ok(Self(child, root.join("daemon.sock")))
    }
    fn client(&self) -> Test<Peer> {
        Peer::connect(&self.1)
    }
    fn stop(mut self) -> Test {
        let mut c = self.client()?;
        c.send(&"Shutdown")?;
        assert_eq!(c.read::<String>()?, "Ok");
        assert!(self.0.wait()?.success());
        Ok(())
    }
}
struct Peer(UnixStream);
impl Peer {
    fn connect(path: &Path) -> Test<Self> {
        let start = Instant::now();
        let mut sock = loop {
            match UnixStream::connect(path) {
                Ok(s) => break s,
                Err(e) if start.elapsed() > Duration::from_secs(5) => return Err(e.into()),
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        };
        sock.set_read_timeout(Some(Duration::from_secs(4)))?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[42; 32]);
        let mut nonce = [0; 32];
        sock.read_exact(&mut nonce)?;
        let challenge = [13; 32];
        sock.write_all(hmac::sign(&key, &nonce).as_ref())?;
        sock.write_all(&challenge)?;
        let mut tag = [0; 32];
        sock.read_exact(&mut tag)?;
        hmac::verify(
            &key,
            &[b"ready".as_slice(), &challenge, &nonce].concat(),
            &tag,
        )
        .map_err(|_| "server proof")?;
        Ok(Self(sock))
    }
    fn send(&mut self, v: &impl serde::Serialize) -> Test {
        let b = serde_json::to_vec(v)?;
        self.0.write_all(&(b.len() as u32).to_be_bytes())?;
        self.0.write_all(&b)?;
        Ok(())
    }
    fn read<T: serde::de::DeserializeOwned>(&mut self) -> Test<T> {
        let mut size = [0; 4];
        self.0.read_exact(&mut size)?;
        let n = u32::from_be_bytes(size);
        assert!((1..=65536).contains(&n));
        let mut b = vec![0; n as usize];
        self.0.read_exact(&mut b)?;
        Ok(serde_json::from_slice(&b)?)
    }
    fn query(&mut self, query: QueryRequest) -> Test<QueryResponse> {
        let request_id = RequestId::from(uuid::Uuid::now_v7().to_string());
        self.send(&ClientFrame::Query {
            request_id: request_id.clone(),
            query,
        })?;
        match self.read()? {
            ServerFrame::QueryResult {
                request_id: id,
                result,
            } if id == request_id => Ok(result),
            other => Err(format!("unexpected {other:?}").into()),
        }
    }
    fn epoch(&mut self) -> Test<SafeU64> {
        let QueryResponse::ProtocolInfo { info, host } = self.query(QueryRequest::ProtocolInfo)?
        else {
            return Err("version".into());
        };
        assert!(host.is_local());
        let epoch = info.daemon_instance_epoch;
        assert!(epoch > SafeU64::ZERO);
        self.send(&ClientFrame::Ping { seq: 9 })?;
        assert_eq!(
            self.read::<ServerFrame>()?,
            ServerFrame::Pong {
                seq: 9,
                protocol_version: PROTOCOL_VERSION,
                host,
                daemon_instance_epoch: epoch
            }
        );
        Ok(epoch)
    }
}
#[test]
fn authenticated_instance_survives_reconnect_and_advances_after_restart() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let a = d.client()?.epoch()?;
    assert_eq!(d.client()?.epoch()?, a);
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    assert!(d.client()?.epoch()? > a);
    d.stop()
}
use hex_protocol::{
    CommandRequest as C, CommandResponse as A, QueryRequest as Q, QueryResponse as R,
};
impl Peer {
    fn call(&mut self, command: C) -> Test<Result<A, ErrorCode>> {
        let request_id = RequestId::from(uuid::Uuid::now_v7().to_string());
        self.send(&ClientFrame::Command {
            request_id: request_id.clone(),
            command,
        })?;
        match self.read()? {
            ServerFrame::CommandAck {
                request_id: id,
                result,
            } if id == request_id => Ok(Ok(result)),
            ServerFrame::Error {
                request_id: Some(id),
                subscription_id: None,
                error,
            } if id == request_id => Ok(Err(error.code)),
            o => Err(format!("bad ack {o:?}").into()),
        }
    }
    fn cmd(&mut self, c: C) -> Test<A> {
        self.call(c)?.map_err(|e| format!("{e:?}").into())
    }
    fn bots(&mut self) -> Test<Vec<Bot>> {
        let R::BotList { bots } = self.query(Q::ListBots)? else {
            return Err("bots".into());
        };
        Ok(bots)
    }
    fn chains(&mut self) -> Test<Vec<FallbackChain>> {
        let R::FallbackChainList { chains } = self.query(Q::ListFallbackChains)? else {
            return Err("chains".into());
        };
        Ok(chains)
    }
}
#[test]
fn editable_roster_and_order_survive_reopen() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut slots = c.chains()?.remove(0).slots;
    assert!(slots.len() >= 2);
    slots.reverse();
    let make = |chain_id, slots| C::UpsertFallbackChain {
        chain_id,
        name: "Lab".into(),
        shared: true,
        slots,
    };
    let A::FallbackChainSaved { chain } = c.cmd(make(None, slots.clone()))? else {
        return Err("save".into());
    };
    let id = chain.chain_id;
    slots.reverse();
    c.cmd(make(Some(id.clone()), slots.clone()))?;
    let A::BotSaved { bot } = c.cmd(C::UpsertBot {
        bot_id: None,
        display_name: "Lab".into(),
        color_token: "accent".into(),
        soul_markdown: "Check  math".into(),
        fallback_chain_id: id.clone(),
        tool_permissions: ToolPermissionProfile::ReadOnly,
    })?
    else {
        return Err("bot".into());
    };
    let bot_id = bot.bot_id.clone();
    let edit = C::UpdateBotSoul {
        bot_id: bot_id.clone(),
        expected_soul_rev: bot.soul.soul_rev,
        markdown: "  Review  math ".into(),
    };
    c.cmd(edit.clone())?;
    assert_eq!(c.call(edit)?, Err(ErrorCode::Conflict));
    assert!(
        matches!(c.cmd(C::PolishBotSoul{bot_id:bot_id.clone(),mode:SoulPolishMode::Condense})?,A::BotSoulPolished{result} if result.proposed_markdown=="Review math")
    );
    let member = c.bots()?.remove(0).bot_id;
    let group = |members| C::UpsertGroup {
        group_id: None,
        display_name: "Lab".into(),
        color_token: "accent".into(),
        member_bot_ids: members,
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::MentionOnly,
            max_bot_hops: 3,
        },
    };
    assert!(
        c.call(group(vec![member.clone(), member.clone()]))?
            .is_err()
    );
    let A::GroupSaved { group } = c.cmd(group(vec![member, bot_id.clone()]))? else {
        return Err("group".into());
    };
    assert_eq!(
        c.call(C::DeleteBot {
            bot_id: bot_id.clone()
        })?,
        Err(ErrorCode::Conflict)
    );
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    assert!(
        c.chains()?
            .iter()
            .any(|x| x.chain_id == id && x.slots == slots)
    );
    assert!(
        matches!(c.query(Q::GetBot{bot_id:bot_id.clone()})?,R::BotDetail{bot} if bot.soul.soul_rev.get()==2)
    );
    assert!(matches!(c.query(Q::ListGroups)?,R::GroupList{groups} if groups.contains(&group)));
    let group_id = group.group_id.clone();
    assert_eq!(
        c.query(Q::GetGroup {
            group_id: group_id.clone()
        })?,
        R::GroupDetail { group }
    );
    c.cmd(C::DeleteGroup { group_id })?;
    c.cmd(C::DeleteBot { bot_id })?;
    c.cmd(C::DeleteFallbackChain { chain_id: id })?;
    d.stop()
}
impl Peer {
    fn create(&mut self, target: SessionTarget) -> Test<SessionId> {
        let A::SessionCreated { session } = self.cmd(C::CreateSession {
            target,
            workspace: WorkspaceScope::Unbound,
            title: Some("Demo".into()),
        })?
        else {
            return Err("session".into());
        };
        Ok(session.session_id)
    }
    fn direct(&mut self) -> Test<SessionId> {
        let bot_id = self.bots()?.remove(0).bot_id;
        self.create(SessionTarget::DirectBot { bot_id })
    }
    fn load(&mut self, id: &SessionId) -> Test<CanonicalSessionSnapshot> {
        let R::SessionLoaded { snapshot } = self.query(Q::LoadSession {
            session_id: id.clone(),
            since_seq: None,
            limit: None,
        })?
        else {
            return Err("snapshot".into());
        };
        Ok(*snapshot)
    }
}
fn resolved(path: &Path) -> Test<WorkspaceScope> {
    let w = hex_daemon::memory::WorkspaceScope::resolve(Some(path))?;
    let id = w.id().ok_or("scope")?;
    let hash = Sha256Hex::new(&id[4..]);
    let scope_id = WorkspaceScopeId::new(id);
    let display_name = "../../definitely-not-authority".into();
    Ok(
        if matches!(w, hex_daemon::memory::WorkspaceScope::GitRepo(_)) {
            WorkspaceScope::GitRepo {
                scope_id,
                common_dir_hash: hash,
                display_name,
                branch: None,
                dirty_count: 0,
            }
        } else {
            WorkspaceScope::Directory {
                scope_id,
                dir_hash: hash,
                display_name,
            }
        },
    )
}
fn repo(h: &Path) -> Test<(WorkspaceScope, WorkspaceScope)> {
    let repo = h.join("repo");
    std::fs::create_dir(&repo)?;
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=Demo",
            "-c",
            "user.email=demo@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "one",
        ],
        vec!["worktree", "add", "--detach", "-q", "../tree"],
    ] {
        assert!(
            Command::new("/usr/bin/git")
                .current_dir(&repo)
                .env_clear()
                .env("HOME", h)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(args)
                .status()?
                .success()
        );
    }
    let a = resolved(&repo)?;
    let b = resolved(&h.join("tree"))?;
    assert_eq!(a.scope_id(), b.scope_id());
    Ok((a, b))
}
#[test]
fn logical_workspace_history_uses_common_dir_without_directory_authority() -> Test {
    let h = home()?;
    let (a, _) = repo(h.path())?;
    let b = resolved(h.path())?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    assert!(
        matches!(c.query(Q::ListSessions{search:Some("demo".into()),limit:Some(1)})?,R::SessionList{sessions} if sessions[0].session_id==id)
    );
    let mut bad = a.clone();
    if let WorkspaceScope::GitRepo {
        common_dir_hash, ..
    } = &mut bad
    {
        *common_dir_hash = Sha256Hex::new("0".repeat(64));
    }
    assert!(
        c.call(C::BindWorkspace {
            session_id: id.clone(),
            workspace: bad
        })?
        .is_err()
    );
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: a.clone(),
    })?;
    assert_eq!(c.load(&id)?.summary.workspace, a);
    c.cmd(C::SwitchWorkspace {
        session_id: id.clone(),
        workspace: b.clone(),
    })?;
    c.cmd(C::DetachWorkspace {
        session_id: id.clone(),
    })?;
    let R::SessionLoaded { snapshot } = c.query(Q::LoadSession {
        session_id: id.clone(),
        since_seq: Some(1.into()),
        limit: Some(1),
    })?
    else {
        return Err("page".into());
    };
    assert!(snapshot.truncated);
    assert_eq!(snapshot.entries[0].seq.get(), 2);
    assert!(
        matches!(&snapshot.entries[0].kind,TimelineEntryKind::WorkspaceChanged{previous,current} if *previous==a&&*current==b)
    );
    assert_eq!(snapshot.head_seq.get(), 3);
    assert!(snapshot.summary.workspace.is_unbound());
    d.stop()
}
impl Peer {
    fn memories(&mut self, scope: MemoryScope, all: bool) -> Test<Vec<MemoryEntry>> {
        let R::MemoryList { entries } = self.query(Q::QueryMemories {
            scope: Some(scope),
            search: Some("rule".into()),
            include_tombstoned: all,
        })?
        else {
            return Err("memory".into());
        };
        Ok(entries)
    }
}
fn partition(w: &WorkspaceScope) -> Test<MemoryScope> {
    Ok(MemoryScope::Workspace {
        scope_id: w.scope_id().ok_or("unbound")?.clone(),
    })
}
fn note(scope: MemoryScope, memory_id: Option<MemoryId>, s: &str) -> C {
    C::UpsertMemory {
        memory_id,
        scope,
        kind: MemoryKind::Convention,
        content: s.into(),
        pinned: false,
    }
}
#[test]
fn shared_worktree_memory_tombstone_and_redaction() -> Test {
    let h = home()?;
    let (repo, tree) = repo(h.path())?;
    let a = partition(&repo)?;
    let b = partition(&tree)?;
    let other = resolved(h.path())?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    assert_eq!(
        c.call(note(a.clone(), None, "Rule one"))?,
        Err(ErrorCode::UnboundWorkspaceMemoryDenied)
    );
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: repo,
    })?;
    let A::MemorySaved { entry } = c.cmd(note(a.clone(), None, "Rule one"))? else {
        return Err("memory".into());
    };
    let memory_id = entry.memory_id;
    c.cmd(note(a.clone(), Some(memory_id.clone()), "Rule two"))?;
    assert!(
        c.call(note(
            MemoryScope::UserPreference,
            Some(memory_id.clone()),
            "Rule moved"
        ))?
        .is_err()
    );
    c.cmd(note(MemoryScope::UserPreference, None, "Global rule"))?;
    c.cmd(C::SetMemoryPinned {
        memory_id: memory_id.clone(),
        pinned: true,
    })?;
    assert!(c.memories(b.clone(), false)?[0].pinned);
    c.cmd(C::SwitchWorkspace {
        session_id: id.clone(),
        workspace: other.clone(),
    })?;
    assert!(c.memories(partition(&other)?, true)?.is_empty());
    assert!(
        c.call(C::DeleteMemory {
            memory_id: memory_id.clone()
        })?
        .is_err()
    );
    c.cmd(C::SwitchWorkspace {
        session_id: id,
        workspace: tree,
    })?;
    let del = C::DeleteMemory {
        memory_id: memory_id.clone(),
    };
    let undo = C::UndoDeleteMemory {
        memory_id: memory_id.clone(),
    };
    c.cmd(del.clone())?;
    assert!(c.memories(a.clone(), false)?.is_empty());
    let tomb = c.memories(a.clone(), true)?.remove(0);
    assert_eq!(
        tomb.undo_deadline_ms.ok_or("until")?.get() - tomb.tombstoned_at_ms.ok_or("at")?.get(),
        5000
    );
    assert!(
        c.call(note(a.clone(), Some(memory_id), "Rule zombie"))?
            .is_err()
    );
    c.cmd(undo.clone())?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    assert_eq!(c.memories(b, false)?[0].content, "Rule two");
    c.cmd(del)?;
    std::thread::sleep(Duration::from_millis(5010));
    assert!(c.call(undo)?.is_err());
    assert!(c.memories(a, true)?.is_empty());
    assert_eq!(c.memories(MemoryScope::UserPreference, false)?.len(), 1);
    d.stop()
}
#[test]
fn generated_secrets_never_save() -> Test {
    use proptest::{prelude::*, test_runner::*};
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let c = std::cell::RefCell::new(d.client()?);
    let mut runner = TestRunner::new(Config {
        cases: 40,
        rng_seed: RngSeed::Fixed(291718),
        failure_persistence: None,
        ..Config::default()
    });
    runner.run(
        &(
            "(sk-|g h p _|OAuth |Keychain |Bearer |api_key |xoxb-)",
            "[a-zA-Z0-9]{4,40}",
        ),
        |(p, t)| {
            let reply = c
                .borrow_mut()
                .call(note(
                    MemoryScope::UserPreference,
                    None,
                    &format!("Rule {p}{t}"),
                ))
                .map_err(|_| TestCaseError::fail("wire"))?;
            prop_assert_eq!(reply, Err(ErrorCode::SecretRedactionBlocked));
            Ok(())
        },
    )?;
    assert!(
        c.borrow_mut()
            .memories(MemoryScope::UserPreference, true)?
            .is_empty()
    );
    d.stop()
}
impl Peer {
    fn sub(&mut self, id: &str, topic: StreamTopic, cursor: Option<SafeU64>) -> Test {
        self.send(&ClientFrame::Subscribe {
            subscription_id: id.into(),
            topic,
            since_seq: cursor,
        })
    }
    fn unsub(&mut self, id: &str) -> Test {
        self.send(&ClientFrame::Unsubscribe {
            subscription_id: id.into(),
        })
    }
    fn event(&mut self, id: &str, n: u64) -> Test<StreamPayload> {
        match self.read()? {
            ServerFrame::StreamEvent {
                subscription_id,
                daemon_instance_epoch,
                seq,
                payload,
            } if subscription_id.as_str() == id
                && seq.get() == n
                && daemon_instance_epoch.get() > 0 =>
            {
                Ok(payload)
            }
            o => Err(format!("event {o:?}").into()),
        }
    }
    fn draft(&mut self, kind: ComposeDraftKind) -> Test<AssemblyDraft> {
        let A::ComposeDraftStarted { draft_id } = self.cmd(C::StartComposeDraft {
            request: ComposeDraftRequest {
                prompt: "Review test coverage".into(),
                preferred_kind: Some(kind),
                workspace_scope_id: None,
                preferred_backend_id: None,
            },
        })?
        else {
            return Err("draft".into());
        };
        let topic = StreamTopic::ComposeDraft {
            draft_id: draft_id.clone(),
        };
        self.sub("draft", topic.clone(), None)?;
        assert!(
            matches!(self.event("draft",1)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftDelta{partial,seq,..}} if !partial.complete&&seq.get()==1)
        );
        let StreamPayload::ComposeDraft {
            event: ComposeDraftStreamEvent::DraftReady { draft, seq, .. },
        } = self.event("draft", 2)?
        else {
            return Err("ready".into());
        };
        assert_eq!(seq.get(), 2);
        assert!(
            draft.complete && draft.rationale.contains("Offline") && draft.draft_id == draft_id
        );
        self.unsub("draft")?;
        self.sub("again", topic.clone(), Some(1.into()))?;
        assert!(matches!(
            self.event("again", 2)?,
            StreamPayload::ComposeDraft { .. }
        ));
        self.unsub("again")?;
        self.sub("stale", topic, Some(3.into()))?;
        assert!(
            matches!(self.read()?,ServerFrame::ResyncRequired{subscription_id,current_head_seq,..} if subscription_id.as_str()=="stale"&&current_head_seq.get()==2)
        );
        Ok(draft)
    }
}
#[test]
fn draft_replay_edit_and_idempotent_confirmation() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut draft = c.draft(ComposeDraftKind::Group)?;
    draft.bots[0].display_name = "Edited".into();
    draft.rationale = "ignored-oauth-marker".into();
    let confirm = C::ConfirmComposeDraft {
        request: ConfirmDraftRequest {
            draft_id: draft.draft_id.clone(),
            edited_draft: draft,
            start_session: true,
        },
    };
    let result = c.cmd(confirm.clone())?;
    assert!(
        matches!(&result,A::ComposeDraftConfirmed{created_bots,created_group:Some(_),started_session:Some(_)} if created_bots.len()==2&&created_bots[0].display_name=="Edited")
    );
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    for f in std::fs::read_dir(h.path().join(".hexagon/v2/run"))? {
        let file = f?.path();
        if file.is_file() {
            assert!(
                !std::fs::read(file)?
                    .windows(20)
                    .any(|s| s == b"ignored-oauth-marker")
            );
        }
    }
    assert_eq!(c.cmd(confirm)?, result);
    assert_eq!(c.bots()?.len(), 3);
    let draft = c.draft(ComposeDraftKind::Bot)?;
    assert!(
        matches!(c.cmd(C::ConfirmComposeDraft{request:ConfirmDraftRequest{draft_id:draft.draft_id.clone(),edited_draft:draft,start_session:false}})?,A::ComposeDraftConfirmed{created_bots,created_group:None,started_session:None} if created_bots.len()==1)
    );
    d.stop()
}
fn timeline(id: &SessionId) -> StreamTopic {
    StreamTopic::SessionTimeline {
        session_id: id.clone(),
    }
}
fn send_text(id: &SessionId, text: &str) -> C {
    C::SendMessage {
        session_id: id.clone(),
        text: text.into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
    }
}
impl Peer {
    fn chat(&mut self, id: &SessionId, text: &str) -> Test<Vec<TurnId>> {
        let A::MessageAccepted {
            dispatched_turn_ids,
            ..
        } = self.cmd(send_text(id, text))?
        else {
            return Err("chat".into());
        };
        Ok(dispatched_turn_ids)
    }
    fn turn(&mut self, sub: &str, start: u64) -> Test<Vec<StreamDeltaEvent>> {
        let mut events = vec![];
        for n in start..start + 30 {
            let StreamPayload::SessionDelta { delta } = self.event(sub, n)? else {
                return Err("topic".into());
            };
            assert_eq!(serde_json::to_value(&delta)?["seq"], n);
            let done = matches!(
                delta,
                StreamDeltaEvent::TurnCompleted { .. }
                    | StreamDeltaEvent::TurnFailed { .. }
                    | StreamDeltaEvent::TurnCancelled { .. }
            );
            events.push(delta);
            if done {
                return Ok(events);
            }
        }
        Err("no terminal".into())
    }
}
#[test]
fn load_subscribe_replay_live_resync_and_restart() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = c.direct()?;
    let other = c.direct()?;
    assert_eq!(p.load(&id)?.head_seq.get(), 0);
    p.sub("live", timeline(&id), None)?;
    p.epoch()?;
    c.chat(&other, "elsewhere")?;
    let turns = c.chat(&id, "check these words")?;
    let events = p.turn("live", 1)?;
    assert!(
        matches!(&events[0],StreamDeltaEvent::TurnStarted{session_id,turn_id,..} if session_id==&id&&turn_id==&turns[0])
    );
    assert!(events.iter().any(|e|matches!(e,StreamDeltaEvent::ToolEvent{receipt,..} if receipt.status==ToolExecutionStatus::Committed)));
    assert!(events.iter().any(|e|matches!(e,StreamDeltaEvent::TextDelta{delta,..} if delta.contains("Offline")&&delta.contains('3'))));
    assert!(
        matches!(events.last(),Some(StreamDeltaEvent::TurnCompleted{live_tok_per_sec,..}) if *live_tok_per_sec>0.0)
    );
    let snap = c.load(&id)?;
    assert!(!snap.summary.is_running);
    assert_eq!(snap.entries.len(), 2);
    let n = events.len() as u64;
    assert_ne!(n, snap.head_seq.get());
    p.unsub("live")?;
    p.sub("replay", timeline(&id), None)?;
    assert_eq!(events, p.turn("replay", 1)?);
    p.unsub("replay")?;
    p.sub("bad", timeline(&id), Some(SafeU64::MAX))?;
    let ServerFrame::ResyncRequired {
        current_head_seq, ..
    } = p.read()?
    else {
        return Err("head".into());
    };
    assert_eq!(current_head_seq.get(), n);
    assert_eq!(c.load(&id)?, snap);
    p.sub("resume", timeline(&id), Some(current_head_seq))?;
    c.chat(&id, "second")?;
    let next = p.turn("resume", n + 1)?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    assert_eq!(p.load(&id)?.entries.len(), 4);
    p.sub("restart", timeline(&id), None)?;
    assert_eq!(events, p.turn("restart", 1)?);
    assert_eq!(next, p.turn("restart", n + 1)?);
    d.stop()
}
#[test]
fn quota_drains_once_reuses_tool_and_isolates_group() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let draft = c.draft(ComposeDraftKind::Group)?;
    let A::ComposeDraftConfirmed {
        started_session: Some(s),
        ..
    } = c.cmd(C::ConfirmComposeDraft {
        request: ConfirmDraftRequest {
            draft_id: draft.draft_id.clone(),
            edited_draft: draft,
            start_session: true,
        },
    })?
    else {
        return Err("group".into());
    };
    let id = s.session_id;
    let mut p = d.client()?;
    p.sub("both", timeline(&id), None)?;
    let ids = c.chat(&id, "/demo 429")?;
    assert_eq!(ids.len(), 2);
    let mut events = p.turn("both", 1)?;
    events.extend(p.turn("both", events.len() as u64 + 1)?);
    let traces: Vec<_> = events
        .iter()
        .filter_map(|e| {
            if let StreamDeltaEvent::Switchover { trace, .. } = e {
                Some(trace)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(traces.len(), 1);
    let trace = traces[0];
    assert_eq!(trace.turn_id, ids[0]);
    assert_eq!(trace.reason, SwitchoverReason::QuotaExhausted);
    assert!(
        trace.handoff_used && trace.to_attempt_epoch.get() == trace.from_attempt_epoch.get() + 1
    );
    for (i, id) in ids.iter().enumerate() {
        let receipts: Vec<_> = events
            .iter()
            .filter_map(|e| {
                if let StreamDeltaEvent::ToolEvent {
                    receipt, turn_id, ..
                } = e
                    && turn_id == id
                {
                    Some(receipt)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(receipts.len(), 1);
        assert!(events.iter().any(|e|matches!(e,StreamDeltaEvent::TurnCompleted{turn_id,attempt_epoch,..} if turn_id==id&&*attempt_epoch==if i==0{trace.to_attempt_epoch}else{trace.from_attempt_epoch})));
    }
    let snap = c.load(&id)?;
    assert_eq!(snap.entries.len(), 4);
    assert!(!snap.summary.is_running);
    d.stop()
}
#[test]
fn manual_switch_cancel_and_next_turn_are_fenced() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let other = c.direct()?;
    let slot = c.chains()?.remove(0).slots.remove(1);
    let bot_id = c.bots()?.remove(0).bot_id;
    let turn_id = c.chat(&id, "test")?.remove(0);
    let switch = |turn_id, policy| C::SwitchTurnBackend {
        session_id: id.clone(),
        turn_id,
        bot_id: bot_id.clone(),
        target_backend_id: slot.backend_id.clone(),
        target_model_id: slot.model_id.clone(),
        policy,
    };
    let cmd = switch(Some(turn_id.clone()), MidTurnSwitchPolicy::AbortAndHandoff);
    assert!(matches!(
        c.cmd(cmd.clone())?,
        A::TurnBackendSwitched {
            new_attempt_epoch: Some(_),
            ..
        }
    ));
    assert!(c.call(cmd)?.is_err());
    assert!(
        c.call(C::CancelTurn {
            session_id: other,
            turn_id: turn_id.clone()
        })?
        .is_err()
    );
    let cancel = C::CancelTurn {
        session_id: id.clone(),
        turn_id,
    };
    c.cmd(cancel.clone())?;
    assert!(c.call(cancel)?.is_err());
    assert!(c.load(&id)?.active_turns.is_empty());
    c.cmd(switch(None, MidTurnSwitchPolicy::NextTurnOnly))?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let mut c = d.client()?;
    p.sub("a", timeline(&id), None)?;
    let events = p.turn("a", 1)?;
    assert!(matches!(
        events.last(),
        Some(StreamDeltaEvent::TurnCancelled { .. })
    ));
    let n = events.len() as u64 + 1;
    c.chat(&id, "next")?;
    assert!(
        matches!(p.turn("a",n)?.first(),Some(StreamDeltaEvent::TurnStarted{backend_id,..}) if *backend_id==slot.backend_id)
    );
    d.stop()
}
impl Peer {
    fn logs(&mut self) -> Test<DebugLogStatus> {
        let R::DebugLogStatus { status } = self.query(Q::DebugLogStatus)? else {
            return Err("status".into());
        };
        Ok(status)
    }
}
#[test]
fn scoped_diagnostics_hot_switch_export_and_free() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    assert!(!c.logs()?.enabled);
    let id = c.direct()?;
    let w = resolved(h.path())?;
    let scope = w.scope_id().cloned();
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: w,
    })?;
    p.sub("trace", timeline(&id), None)?;
    c.chat(&id, "/demo 429")?;
    c.cmd(C::SetDebugLogging { enabled: true })?;
    c.query(Q::ListSessions {
        search: Some("OAuth sk-DO-NOT-LOG".into()),
        limit: None,
    })?;
    p.turn("trace", 1)?;
    c.cmd(C::SetDebugLogging { enabled: false })?;
    let before = c.logs()?;
    assert!(!before.enabled && before.global_bytes.get() > 0 && before.workspaces.len() == 1);
    let A::DebugBundleExported {
        archive_path,
        bytes,
        redacted,
    } = c.cmd(C::ExportDebugBundle {
        workspace_scope_id: scope.clone(),
    })?
    else {
        return Err("export".into());
    };
    let lines = std::fs::read_to_string(&archive_path)?;
    assert!(redacted && archive_path.ends_with(".jsonl") && bytes.get() == lines.len() as u64);
    assert!(lines.contains("switchover") && lines.contains(id.as_str()));
    for line in lines.lines() {
        let v: serde_json::Value = serde_json::from_str(line)?;
        for key in [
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
            assert!(v.get(key).is_some())
        }
    }
    let logs = h.path().join(".hexagon/v2/logs");
    let global = logs.join("global/current.jsonl");
    assert!(!std::fs::read_to_string(&global)?.contains("DO-NOT-LOG"));
    let A::DebugLogsCleared { freed_bytes } = c.cmd(C::ClearDebugLogs {
        workspace_scope_id: scope,
    })?
    else {
        return Err("clear".into());
    };
    assert_eq!(freed_bytes, before.workspaces[0].bytes);
    assert_eq!(c.logs()?.total_bytes, before.global_bytes);
    use std::io::Write as _;
    std::fs::OpenOptions::new()
        .append(true)
        .open(&global)?
        .write_all(b"{\"raw\":\"Keychain sk-NO\"}\n")?;
    assert!(
        c.call(C::ExportDebugBundle {
            workspace_scope_id: None
        })?
        .is_err()
    );
    assert!(
        c.call(C::ClearDebugLogs {
            workspace_scope_id: Some("../global".into())
        })?
        .is_err()
    );
    c.cmd(C::ClearDebugLogs {
        workspace_scope_id: None,
    })?;
    assert_eq!(c.logs()?.total_bytes.get(), 0);
    assert!(Path::new(&archive_path).exists());
    d.stop()?;
    let d = Daemon::launch(h.path(), true)?;
    assert!(d.client()?.logs()?.enabled);
    d.stop()
}
fn next_id() -> String {
    uuid::Uuid::now_v7().to_string()
}
impl Peer {
    fn global(&mut self) -> Test<CuaGlobalSnapshot> {
        let R::CuaGlobalSnapshot { snapshot } = self.query(Q::CuaGlobalSnapshot)? else {
            return Err("global".into());
        };
        Ok(snapshot)
    }
    fn global_event(&mut self, id: &str) -> Test<(SafeU64, CuaGlobalSnapshot)> {
        let ServerFrame::StreamEvent {
            subscription_id,
            daemon_instance_epoch,
            seq,
            payload: StreamPayload::CuaGlobalStatus { snapshot },
        } = self.read()?
        else {
            return Err("status".into());
        };
        assert_eq!(id, subscription_id.as_str());
        assert_eq!(daemon_instance_epoch, snapshot.instance_epoch);
        assert_eq!(
            snapshot.active_run_count as usize,
            snapshot.active_runs.len()
        );
        Ok((seq, snapshot))
    }
    fn ack(
        &mut self,
        id: &str,
        seq: SafeU64,
        instance_epoch: SafeU64,
        registered: bool,
    ) -> Test<bool> {
        let key = format!("{id}:{seq}");
        self.send(&ClientFrame::Command {
            request_id: key.clone().into(),
            command: C::AckCuaShortcutReady {
                request_id: key.clone(),
                instance_epoch,
                registered,
            },
        })?;
        match self.read()? {
            ServerFrame::CommandAck { request_id, result } if request_id.as_str() == key => {
                assert_eq!(
                    result,
                    A::CuaShortcutAcked {
                        instance_epoch,
                        request_id: key,
                        registered
                    }
                );
                Ok(true)
            }
            ServerFrame::Error {
                request_id: Some(id),
                ..
            } if id.as_str() == key => Ok(false),
            _ => Err("invalid ack".into()),
        }
    }
    fn stop_cua(&mut self, id: Option<SessionId>) -> Test<CuaEmergencyStopAck> {
        let A::CuaEmergencyStopped { ack } = self.cmd(C::EmergencyStopCua {
            session_id: id.clone(),
        })?
        else {
            return Err("stop".into());
        };
        assert_eq!(ack.session_id, id);
        assert_eq!(
            ack.scope,
            if id.is_some() {
                CuaStopScope::SessionOnly
            } else {
                CuaStopScope::LocalCuaAndBrowserWriteLeases
            }
        );
        Ok(ack)
    }
}
#[test]
fn idle_global_snapshot_and_stop_never_claim_success() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let epoch = p.epoch()?;
    let g = p.global()?;
    assert_eq!(g.instance_epoch, epoch);
    assert_eq!(g.active_run_count, 0);
    let id = next_id();
    p.sub(&id, StreamTopic::CuaGlobalStatus, None)?;
    let (seq, first) = p.global_event(&id)?;
    assert_eq!(first, g);
    assert!(!p.ack(&id, seq, epoch, true)?);
    let ack = p.stop_cua(None)?;
    assert_eq!(ack.outcome, CuaStopOutcome::Rejected);
    assert_eq!(ack.affected_run_count, 0);
    assert!(ack.reason.is_some());
    let session_id = p.direct()?;
    assert_eq!(
        p.query(Q::GetCuaRun { session_id })?,
        R::CuaRun { run: None }
    );
    std::thread::sleep(Duration::from_millis(100));
    p.epoch()?;
    d.stop()
}
#[test]
fn shortcut_rounds_host_disconnect_expiry_and_scoped_cleanup() -> Test {
    use hex_daemon::transport::{CuaSupervisor, serve_with_cua};
    let h = home()?;
    let root = h.path().join("run");
    let path = root.join("daemon.sock");
    let driver = CuaSupervisor::default();
    let svc = driver.clone();
    let server = std::thread::spawn(move || serve_with_cua(&root, [42; 32], svc));
    let mut c = Peer::connect(&path)?;
    let mut p = Peer::connect(&path)?;
    let first = c.direct()?;
    let second = c.direct()?;
    let epoch = p.epoch()?;
    assert!(p.global()?.active_runs.is_empty());
    let prepare = |id: &SessionId| {
        driver.prepare(
            id.clone(),
            CuaTarget::MacOsApp {
                bundle_id: "test.local".into(),
                app_name: "Fixture".into(),
                window_id: 1.into(),
            },
        )
    };
    let a = prepare(&first)?;
    assert!(!driver.admit(&a)?);
    let id = next_id();
    p.sub(&id, StreamTopic::CuaGlobalStatus, None)?;
    let (seq, s) = p.global_event(&id)?;
    assert_eq!(s.active_run_count, 1);
    assert!(!c.ack(&id, seq, epoch, true)?);
    assert!(!p.ack(&id, seq, SafeU64::ZERO, true)?);
    assert!(p.ack(&id, seq, epoch, false)?);
    assert!(!p.ack(&id, seq, epoch, true)?);
    assert!(!driver.admit(&a)?);
    assert_eq!(
        c.stop_cua(Some(first.clone()))?.outcome,
        CuaStopOutcome::Stopped
    );
    assert!(p.global_event(&id)?.1.active_runs.is_empty());
    let b = prepare(&second)?;
    let (seq2, _) = p.global_event(&id)?;
    assert!(seq2 > seq);
    assert!(!p.ack(&id, seq, epoch, true)?);
    assert!(p.ack(&id, seq2, epoch, true)?);
    assert!(p.ack(&id, seq2, epoch, true)?);
    p.unsub(&id)?;
    p.epoch()?;
    assert!(!driver.admit(&b)?);
    p.sub(&id, StreamTopic::CuaGlobalStatus, None)?;
    assert_eq!(p.global_event(&id)?.0, seq2);
    assert!(!p.ack(&id, seq2, epoch, true)?);
    p.unsub(&id)?;
    let id = next_id();
    p.sub(&id, StreamTopic::CuaGlobalStatus, None)?;
    let (n, _) = p.global_event(&id)?;
    assert!(p.ack(&id, n, epoch, true)?);
    drop(p);
    std::thread::sleep(Duration::from_millis(80));
    assert!(!driver.admit(&b)?);
    let mut p = Peer::connect(&path)?;
    let id = next_id();
    p.sub(&id, StreamTopic::CuaGlobalStatus, None)?;
    let (n, _) = p.global_event(&id)?;
    std::thread::sleep(Duration::from_millis(2100));
    assert!(!p.ack(&id, n, epoch, true)?);
    let another = prepare(&first)?;
    let (n, s) = p.global_event(&id)?;
    assert_eq!(s.active_run_count, 2);
    assert!(p.ack(&id, n, epoch, true)?);
    assert!(driver.admit(&b)?);
    assert!(!driver.admit(&b)?);
    let ack = c.stop_cua(Some(second.clone()))?;
    assert_eq!(ack.outcome, CuaStopOutcome::Draining);
    assert_eq!(ack.affected_run_count, 1);
    assert!(!driver.admit(&another)?);
    driver.cleanup(&b, ProcessCleanupStatus::Unknown)?;
    let ack = c.stop_cua(None)?;
    assert_eq!(ack.outcome, CuaStopOutcome::Quarantined);
    assert_eq!(ack.affected_run_count, 2);
    assert!(ack.reason.is_some());
    driver.cleanup(&b, ProcessCleanupStatus::Confirmed)?;
    assert_eq!(c.global()?.active_run_count, 0);
    c.send(&"Shutdown")?;
    assert_eq!(c.read::<String>()?, "Ok");
    server.join().map_err(|_| "server")??;
    Ok(())
}
#[test]
fn usage_tick_report_export_and_reopen_exclude_wait() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = c.direct()?;
    p.sub("usage", StreamTopic::UsageMicroCard, None)?;
    let StreamPayload::UsageMicroCard { tick } = p.event("usage", 1)? else {
        return Err("tick".into());
    };
    assert_eq!(tick.live_tok_per_sec, 0.0);
    p.epoch()?;
    let mut t = d.client()?;
    t.sub("events", timeline(&id), None)?;
    c.chat(&id, "count these words")?;
    let StreamPayload::UsageMicroCard { tick } = p.event("usage", 2)? else {
        return Err("updated".into());
    };
    assert!(tick.live_tok_per_sec > 0.0 && tick.primary_remaining_percent.is_none());
    let events = t.turn("events", 1)?;
    let Some(StreamDeltaEvent::TurnCompleted {
        active_generation_ms,
        output_tokens,
        live_tok_per_sec,
        ..
    }) = events.last()
    else {
        return Err("completed".into());
    };
    let speed = output_tokens.get() as f64 * 1000. / active_generation_ms.get() as f64;
    assert!((live_tok_per_sec - speed).abs() < 1e-6);
    let window = UsageWindow::OneHour;
    for dimension in [
        UsageAttributionDimension::BotOrGroup,
        UsageAttributionDimension::BackendModel,
        UsageAttributionDimension::SessionWorkspace,
    ] {
        let R::UsageReport { report } = c.query(Q::GetUsageReport { window, dimension })? else {
            return Err("report".into());
        };
        assert_eq!(report.kpi.total_active_generation_ms, *active_generation_ms);
        assert_eq!(report.kpi.total_output_tokens, *output_tokens);
        assert_eq!(report.kpi.total_input_tokens.get(), 3);
        assert_eq!(report.kpi.primary_quota, None);
        assert_eq!(report.series.len(), 1);
        assert_eq!(report.attribution.len(), 1);
        assert_eq!(report.attribution[0].dimension, dimension);
        assert!((report.attribution[0].avg_tok_per_sec - speed).abs() < 1e-6);
        assert!(report.kpi.avg_ttft_ms.get() > active_generation_ms.get());
    }
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    for format in [UsageExportFormat::Csv, UsageExportFormat::Json] {
        let R::UsageExport { export } = c.query(Q::ExportUsageReport {
            window: UsageWindow::ThirtyDays,
            format,
        })?
        else {
            return Err("export".into());
        };
        assert_eq!(export.row_count, 1);
        assert!(export.content.contains("active_generation_ms"));
        assert!(!export.content.contains("count these words"));
    }
    d.stop()
}
mod common;
#[test]
fn backend_snapshots_probe_pin_and_deny_untrusted_actions() -> Test {
    use std::os::unix::fs::PermissionsExt;
    let h = home()?;
    common::compile_agent(h.path(), "agy")?;
    let dir = h.path().join(".local/bin");
    let bad = dir.join("opencode");
    std::fs::write(&bad, b"invalid")?;
    std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o700))?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    p.sub("backends", StreamTopic::BackendStatus, Some(SafeU64::MAX))?;
    let R::BackendList { backends } = c.query(Q::ListBackends { kind_filter: None })? else {
        return Err("backends".into());
    };
    assert!(backends.len() >= 2);
    let mut seq = 0;
    for _ in &backends {
        seq += 1;
        assert!(matches!(
            p.event("backends", seq)?,
            StreamPayload::BackendUpdated { .. }
        ));
    }
    p.epoch()?;
    let A::BackendsProbed { backends, .. } = c.cmd(C::ProbeAllBackends {
        include_login_shell_path: false,
    })?
    else {
        return Err("probe".into());
    };
    let agy = backends
        .iter()
        .find(|b| b.display_name == "agy")
        .ok_or("agy")?;
    assert!(matches!(
        agy.orthogonal.installation,
        InstallationState::Available { .. }
    ));
    assert_eq!(agy.orthogonal.auth, AuthState::Unknown);
    assert_eq!(agy.orthogonal.protocol, ProtocolState::Unknown);
    assert!(backends.iter().any(|b| b.display_name == "opencode"
        && matches!(b.orthogonal.installation, InstallationState::Blocked { .. })));
    assert!(matches!(
        p.event("backends", seq + 1)?,
        StreamPayload::BackendUpdated { .. }
    ));
    let guide = |action| C::GuideBackend {
        backend_id: agy.backend_id.clone(),
        action,
    };
    assert!(
        c.call(guide(GuideAction::PinBinaryPath {
            binary_path: "/bin/sh".into()
        }))?
        .is_err()
    );
    assert!(matches!(
        c.cmd(guide(GuideAction::PinBinaryPath {
            binary_path: dir.join("agy").canonicalize()?.display().to_string()
        }))?,
        A::BackendGuideResult {
            result: GuideResult::BinaryPathPinned { .. }
        }
    ));
    assert!(
        c.call(C::BindBackendCredential {
            backend_id: agy.backend_id.clone(),
            credential_handle_id: next_id().into(),
            redacted_fingerprint: "fake".into()
        })?
        .is_err()
    );
    // Even a matching hash, a path-looking label and a pinned signed
    // executable convey no native directory or launch authority.
    let label = h.path().join("selected");
    std::fs::create_dir(&label)?;
    let mut workspace = resolved(&label)?;
    if let WorkspaceScope::Directory { display_name, .. } = &mut workspace {
        *display_name = label.display().to_string();
    } else {
        return Err("directory".into());
    }
    for dir in [label.as_path(), h.path()] {
        std::fs::write(dir.join("starts"), b"")?;
    }
    let id = c.direct()?;
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace,
    })?;
    let prior = c.load(&id)?;
    let mut message = send_text(&id, "count");
    if let C::SendMessage {
        override_backend_id,
        ..
    } = &mut message
    {
        *override_backend_id = Some(agy.backend_id.clone());
    }
    assert_eq!(c.call(message)?, Err(ErrorCode::BackendUnavailable));
    assert_eq!(c.load(&id)?, prior);
    assert!(std::fs::read(label.join("starts"))?.is_empty());
    assert!(std::fs::read(h.path().join("starts"))?.is_empty());
    assert!(matches!(
        c.cmd(guide(GuideAction::OpenKeychainPrompt {
            service_label: "fixture".into()
        }))?,
        A::BackendGuideResult {
            result: GuideResult::KeychainEnrollmentRequired { .. }
        }
    ));
    for login in [GuideAction::StartPtyLogin, GuideAction::StartOAuthLogin] {
        assert_eq!(c.call(guide(login))?, Err(ErrorCode::Unsupported));
    }
    let codex = backends
        .iter()
        .find(|b| b.display_name == "codex")
        .ok_or("codex")?;
    let plan = c.cmd(C::GuideBackend {
        backend_id: codex.backend_id.clone(),
        action: GuideAction::RequestInstallPlan,
    })?;
    assert!(
        matches!(plan,A::BackendGuideResult{result:GuideResult::InstallPlanReady{plan}} if plan.requires_user_confirmation&&plan.official_source_url.starts_with("https://github.com/openai/codex"))
    );
    assert!(
        c.call(C::GuideBackend {
            backend_id: codex.backend_id.clone(),
            action: GuideAction::ConfirmInstall { plan_id: next_id() }
        })?
        .is_err()
    );
    d.stop()
}
#[test]
fn concurrent_rotation_reopen_caps_all_partitions_and_refuses_links() -> Test {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, symlink};
    let h = home()?;
    let d = Daemon::launch(h.path(), true)?;
    let mut p = d.client()?;
    p.logs()?;
    let root = h.path().join(".hexagon/v2/logs");
    let cap = 50 * 1024 * 1024;
    for i in 0..7 {
        let dir = root.join("workspaces").join(format!("git-{i:064x}"));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let f = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(dir.join("current.jsonl"))?;
        f.set_len(if i == 0 {
            2 * 1024 * 1024
        } else {
            8 * 1024 * 1024
        })?;
    }
    assert_eq!(p.logs()?.total_bytes.get(), cap);
    let mut jobs = vec![];
    for _ in 0..6 {
        let mut c = d.client()?;
        jobs.push(std::thread::spawn(move || {
            (0..10).all(|_| c.query(Q::ListBots).is_ok())
        }));
    }
    for j in jobs {
        assert_eq!(j.join().ok(), Some(true));
    }
    let status = p.logs()?;
    assert!(
        status.total_bytes.get() <= cap
            && status.global_bytes.get() > 0
            && status.workspaces.len() <= 6
    );
    let global = root.join("global/current.jsonl");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&global)?
        .set_len(8 * 1024 * 1024)?;
    p.query(Q::ListBots)?;
    assert!(global.metadata()?.len() < 1024);
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    assert!(c.logs()?.total_bytes.get() <= cap);
    let unrelated = root.join("global/notes.txt");
    std::fs::write(&unrelated, "keep")?;
    let stolen = h.path().join("outside");
    std::fs::write(&stolen, "private")?;
    std::fs::remove_file(&global)?;
    symlink(&stolen, &global)?;
    for cmd in [
        C::ExportDebugBundle {
            workspace_scope_id: None,
        },
        C::ClearDebugLogs {
            workspace_scope_id: None,
        },
    ] {
        assert!(c.call(cmd)?.is_err());
    }
    std::fs::remove_file(&global)?;
    std::fs::hard_link(&stolen, &global)?;
    assert!(
        c.call(C::ClearDebugLogs {
            workspace_scope_id: None
        })?
        .is_err()
    );
    std::fs::remove_file(&global)?;
    symlink(
        h.path(),
        root.join("workspaces").join(format!("dir-{:064x}", 44)),
    )?;
    assert!(
        c.call(C::ClearDebugLogs {
            workspace_scope_id: None
        })?
        .is_err()
    );
    assert_eq!(std::fs::read_to_string(&stolen)?, "private");
    assert_eq!(std::fs::read_to_string(&unrelated)?, "keep");
    d.stop()
}
#[test]
fn malformed_and_oversize_replies_are_correlated_without_losing_ping() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    p.send(&serde_json::json!({"type":"query","request_id":"malformed","query":{"op":"load_session","session_id":"absent","since_seq":9007199254740992_u64,"limit":null}}))?;
    assert!(
        matches!(p.read()?,ServerFrame::Error{request_id:Some(id),error,..} if id.as_str()=="malformed"&&error.code==ErrorCode::InvalidFrame)
    );
    for _ in 0..10 {
        p.cmd(note(
            MemoryScope::UserPreference,
            None,
            &"test ".repeat(1500),
        ))?;
    }
    p.send(&ClientFrame::Query {
        request_id: "large".into(),
        query: Q::QueryMemories {
            scope: None,
            search: None,
            include_tombstoned: false,
        },
    })?;
    assert!(
        matches!(p.read()?,ServerFrame::Error{request_id:Some(id),error,..} if id.as_str()=="large"&&error.code==ErrorCode::InvalidFrame)
    );
    p.epoch()?;
    p.0.write_all(&65537u32.to_be_bytes())?;
    assert!(p.0.read_exact(&mut [0]).is_err());
    d.stop()
}
#[test]
fn control_requires_live_admission_and_termination_freezes() -> Test {
    use hex_daemon::transport::{CuaSupervisor, serve_with_cua};
    let h = home()?;
    let root = h.path().join("run");
    let path = root.join("daemon.sock");
    let driver = CuaSupervisor::default();
    let svc = driver.clone();
    let server = std::thread::spawn(move || serve_with_cua(&root, [42; 32], svc));
    let mut c = Peer::connect(&path)?;
    let mut p = Peer::connect(&path)?;
    let session = c.direct()?;
    let id = next_id();
    let run = driver.prepare(
        session.clone(),
        CuaTarget::MacOsApp {
            bundle_id: "test".into(),
            app_name: "Fixture".into(),
            window_id: 1.into(),
        },
    )?;
    let control = |action| C::ControlCuaRun {
        cua_run_id: run.clone(),
        action,
    };
    let loaded = c.load(&session)?;
    assert_eq!(
        c.query(Q::GetCuaRun {
            session_id: session.clone()
        })?,
        R::CuaRun {
            run: loaded.active_cua.clone()
        }
    );
    assert_eq!(loaded.active_cua, c.global()?.active_runs.first().cloned());
    assert_eq!(
        loaded.summary.active_cua_state,
        Some(CuaRunState::PausedForDecision)
    );
    assert!(c.call(control(CuaControlAction::Resume))?.is_err());
    p.sub(&id, StreamTopic::CuaGlobalStatus, None)?;
    let (n, s) = p.global_event(&id)?;
    assert!(p.ack(&id, n, s.instance_epoch, true)?);
    assert!(driver.admit(&run)?);
    let mut watch = Peer::connect(&path)?;
    watch.sub(
        "one",
        StreamTopic::CuaStatus {
            session_id: Some(session.clone()),
        },
        None,
    )?;
    assert!(
        matches!(watch.event("one",1)?,StreamPayload::CuaUpdated{snapshot} if snapshot.session_id==session)
    );
    assert!(
        matches!(c.cmd(control(CuaControlAction::TakeOver))?,A::CuaControlAck{snapshot} if snapshot.state==CuaRunState::HumanTakeover)
    );
    assert!(!driver.permitted(&run)?);
    assert!(
        matches!(watch.event("one",2)?,StreamPayload::CuaUpdated{snapshot} if snapshot.state==CuaRunState::HumanTakeover)
    );
    let (n, s) = p.global_event(&id)?;
    assert!(p.ack(&id, n, s.instance_epoch, true)?);
    c.cmd(control(CuaControlAction::HandBackToAgent))?;
    assert!(!driver.permitted(&run)?);
    let (n, s) = p.global_event(&id)?;
    assert!(p.ack(&id, n, s.instance_epoch, true)?);
    assert!(driver.permitted(&run)?);
    c.cmd(control(CuaControlAction::Terminate))?;
    assert!(!driver.permitted(&run)?);
    driver.cleanup(&run, ProcessCleanupStatus::Confirmed)?;
    c.send(&"Shutdown")?;
    assert_eq!(c.read::<String>()?, "Ok");
    server.join().map_err(|_| "server")??;
    Ok(())
}
#[test]
fn uncertain_fixture_never_replays_or_switches_after_restart() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = c.direct()?;
    p.sub("run", timeline(&id), None)?;
    let turn = c.chat(&id, "/demo unknown")?.remove(0);
    let events = p.turn("run", 1)?;
    assert!(matches!(
        events.last(),
        Some(StreamDeltaEvent::TurnFailed {
            failure: SwitchoverFailureKind::UnknownSideEffectInFlight,
            ..
        })
    ));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamDeltaEvent::Switchover { .. }))
    );
    let snap = c.load(&id)?;
    assert_eq!(
        snap.active_turns[0].state,
        TurnState::PausedUnknownSideEffect
    );
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    assert_eq!(c.load(&id)?, snap);
    assert_eq!(
        c.call(send_text(&id, "replay"))?,
        Err(ErrorCode::UnknownSideEffectInFlight)
    );
    let slot = c.chains()?.remove(0).slots.remove(1);
    assert!(
        c.call(C::SwitchTurnBackend {
            session_id: id.clone(),
            turn_id: Some(turn),
            bot_id: snap.active_turns[0].bot_id.clone(),
            target_backend_id: slot.backend_id,
            target_model_id: slot.model_id,
            policy: MidTurnSwitchPolicy::AbortAndHandoff
        })?
        .is_err()
    );
    d.stop()
}
#[test]
fn live_speed_precedes_completion_and_estimated_quota_never_switches() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let mut t = d.client()?;
    let id = c.direct()?;
    p.sub("speed", StreamTopic::UsageMicroCard, None)?;
    p.event("speed", 1)?;
    t.sub("watch", timeline(&id), None)?;
    c.chat(&id, "/demo estimate")?;
    let StreamPayload::UsageMicroCard { tick } = p.event("speed", 2)? else {
        return Err("tick".into());
    };
    assert!(tick.live_tok_per_sec > 0.);
    assert!(c.load(&id)?.summary.is_running);
    let events = t.turn("watch", 1)?;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamDeltaEvent::Switchover { .. }))
    );
    assert!(matches!(
        events.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    c.chat(&id, "/demo 429")?;
    let switched = t.turn("watch", events.len() as u64 + 1)?;
    assert_eq!(
        switched
            .iter()
            .filter(|e| matches!(e, StreamDeltaEvent::Switchover { .. }))
            .count(),
        1
    );
    let R::UsageReport { report } = c.query(Q::GetUsageReport {
        window: UsageWindow::OneHour,
        dimension: UsageAttributionDimension::BackendModel,
    })?
    else {
        return Err("report".into());
    };
    assert_eq!(report.attribution.len(), 2);
    assert_eq!(report.kpi.total_input_tokens.get(), 6);
    assert!(report.kpi.primary_quota.is_none());
    d.stop()
}

#[test]
fn old_subscription_identity_resyncs_but_fresh_id_replays_durable_log() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let old = next_id();
    p.sub(&old, timeline(&id), None)?;
    c.chat(&id, "first")?;
    let events = p.turn(&old, 1)?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    p.sub(&old, timeline(&id), Some(1.into()))?;
    assert!(
        matches!(p.read()?,ServerFrame::ResyncRequired{subscription_id,current_head_seq,..} if subscription_id.as_str()==old&&current_head_seq.get()==events.len() as u64)
    );
    let fresh = next_id();
    p.sub(&fresh, timeline(&id), Some(1.into()))?;
    assert_eq!(p.turn(&fresh, 2)?, events[1..]);
    d.stop()
}
#[test]
fn seeded_cross_connection_cursor_cancel_interleavings_and_slow_reader() -> Test {
    use proptest::{prelude::*, test_runner::*};
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let topic = timeline(&id);
    let mut stopped = d.client()?;
    stopped.sub("drop", topic.clone(), None)?;
    stopped.unsub("drop")?;
    stopped.epoch()?;
    let mut history = d.client()?;
    history.sub("source", topic.clone(), None)?;
    let mut expected = vec![];
    for _ in 0..3 {
        c.chat(&id, "/demo 429")?;
        expected.extend(history.turn("source", expected.len() as u64 + 1)?);
    }
    stopped.epoch()?;
    let mut lag = d.client()?;
    for i in 0..30 {
        lag.sub(&format!("slow{i}"), topic.clone(), None)?;
    }
    let peer = std::cell::RefCell::new(d.client()?);
    let mut runner = TestRunner::new(Config {
        cases: 32,
        rng_seed: RngSeed::Fixed(0x00d2_0429),
        failure_persistence: None,
        ..Config::default()
    });
    runner.run(&(0..=expected.len(), any::<bool>()), |(start, extra)| {
        let verify = || -> Test {
            let mut p = peer.borrow_mut();
            let sub = next_id();
            p.sub(&sub, topic.clone(), Some(SafeU64::new(start as u64)?))?;
            if extra {
                let mut side = d.client()?;
                side.epoch()?;
            }
            for (i, delta) in expected.iter().enumerate().skip(start) {
                let event = p.event(&sub, i as u64 + 1)?;
                if event
                    != (StreamPayload::SessionDelta {
                        delta: delta.clone(),
                    })
                {
                    return Err("gap or duplicate".into());
                }
            }
            p.unsub(&sub)?;
            p.epoch()?;
            Ok(())
        };
        verify().map_err(|e| TestCaseError::fail(e.to_string()))
    })?;
    drop(lag);
    d.stop()
}
#[test]
fn ledger_lock_does_not_hold_turn_scheduler_or_drop_usage() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = c.direct()?;
    let locked = rusqlite::Connection::open(h.path().join(".hexagon/v2/run/telemetry.sqlite"))?;
    locked.execute_batch("BEGIN IMMEDIATE")?;
    p.sub("live", timeline(&id), None)?;
    c.chat(&id, "meter")?;
    let before = Instant::now();
    let completed = p.turn("live", 1)?;
    assert!(before.elapsed() < Duration::from_secs(2));
    assert!(matches!(
        completed.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    locked.execute_batch("ROLLBACK")?;
    let R::UsageReport { report } = c.query(Q::GetUsageReport {
        window: UsageWindow::OneHour,
        dimension: UsageAttributionDimension::BackendModel,
    })?
    else {
        return Err("report".into());
    };
    assert_eq!(report.kpi.total_input_tokens.get(), 1);
    d.stop()
}
#[test]
fn persisted_toggle_restart_and_mid_turn_recovery() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    c.cmd(C::SetDebugLogging { enabled: true })?;
    let id = c.direct()?;
    c.chat(&id, "interrupt")?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    assert!(p.logs()?.enabled);
    let snap = p.load(&id)?;
    assert!(!snap.summary.is_running && snap.active_turns.is_empty());
    p.sub("recovered", timeline(&id), None)?;
    assert!(matches!(
        p.turn("recovered", 1)?.last(),
        Some(StreamDeltaEvent::TurnCancelled { .. })
    ));
    d.stop()
}
