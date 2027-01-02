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
fn project(h: &TempDir) -> Test<PathBuf> {
    let dir = h.path().join("work");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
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
        Self::configured(home, debug, false, None)
    }
    fn configured(home: &Path, debug: bool, staged: bool, search: Option<&Path>) -> Test<Self> {
        Self::in_directory(home, home, debug, staged, search)
    }
    fn in_directory(
        home: &Path,
        cwd: &Path,
        debug: bool,
        staged: bool,
        search: Option<&Path>,
    ) -> Test<Self> {
        let root = home.join(".hexagon/v2/run");
        std::fs::create_dir_all(root.parent().ok_or("root")?)?;
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hex-daemon"));
        cmd.arg(&root).env_clear();
        if staged {
            // Inert Apple signed fixture. Publish only under this temporary
            // HOME. Never run it or access a real release or installation.
            let file = home.join("staged-fixture");
            std::fs::copy("/usr/bin/true", &file)?;
            std::fs::create_dir_all(home.join(".local/bin"))?;
            let digest = hex_core::sha256(&std::fs::read(&file)?).to_hex();
            cmd.arg(file).arg("0.0.1").arg(digest);
        }
        if let Some(path) = search {
            cmd.env("PATH", path);
        }
        let mut child = cmd
            .current_dir(cwd)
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
                Err(e) if start.elapsed() > Duration::from_secs(15) => return Err(e.into()),
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        };
        sock.set_read_timeout(Some(Duration::from_secs(10)))?;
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
        default_workspace_id: None,
        capability_overrides: None,
        look_around: None,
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
            is_instant: false,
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
    let (logical, _) = repo(h.path())?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let a = c.bind(&h.path().join("repo"))?;
    assert_eq!(a.scope_id(), logical.scope_id());
    let b = c.bind(&project(&h)?)?;
    let id = c.direct()?;
    assert!(
        matches!(c.query(Q::ListSessions{search:Some("demo".into()),limit:Some(1),include_archived:false})?,R::SessionList{sessions} if sessions[0].session_id==id)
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
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    assert_eq!(
        c.call(note(a.clone(), None, "Rule one"))?,
        Err(ErrorCode::UnboundWorkspaceMemoryDenied)
    );
    let repo = c.bind(&h.path().join("repo"))?;
    let other = c.bind(&project(&h)?)?;
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: repo.clone(),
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
    // Switching a single session no longer revokes a host-wide binding.
    c.unbind(&repo)?;
    assert!(
        c.call(C::DeleteMemory {
            memory_id: memory_id.clone()
        })?
        .is_err()
    );
    let tree = c.bind(&h.path().join("tree"))?;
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
        retire_queued_item_id: None,
        session_id: id.clone(),
        text: text.into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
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
    let w = c.bind(&project(&h)?)?;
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
        include_archived: false,
    })?;
    let events = p.turn("trace", 1)?;
    let trace = events
        .iter()
        .find_map(|e| match e {
            StreamDeltaEvent::Switchover { trace, .. } => Some(trace),
            _ => None,
        })
        .ok_or("switch")?;
    assert_eq!(trace.synced_through_seq, Some(2.into()));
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
        if v["component"] == "switchover" {
            assert_eq!(
                v["backend_id"],
                trace.to_backend_id.as_ref().ok_or("target")?.as_str()
            );
            assert_eq!(v["attempt_epoch"], trace.to_attempt_epoch.get());
            assert_eq!(v["turn_id"], trace.turn_id.as_str());
            assert_eq!(v["bot_id"], trace.bot_id.as_str());
            assert_eq!(v["session_id"], id.as_str());
            assert_eq!(v["seq"], 3);
        }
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
    p.sub(
        "valid-idle",
        StreamTopic::CuaStatus {
            session_id: Some(session_id.clone()),
        },
        None,
    )?;
    p.epoch()?;
    // A non-existent session, unlike a valid idle one, is terminal.
    p.sub(
        "idle",
        StreamTopic::CuaStatus {
            session_id: Some(next_id().into()),
        },
        None,
    )?;
    assert!(
        matches!(p.read()?,ServerFrame::Error{subscription_id:Some(s),error,..} if s.as_str()=="idle"&&error.code==ErrorCode::NotFound)
    );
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
    let d = Daemon::configured(h.path(), false, true, None)?;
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
    assert_eq!(
        c.call(C::BindWorkspace {
            session_id: id.clone(),
            workspace
        })?,
        Err(ErrorCode::Unauthorized)
    );
    let workspace = c.bind(&label)?;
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
    use std::os::unix::fs::{OpenOptionsExt, symlink};
    let h = home()?;
    let d = Daemon::launch(h.path(), true)?;
    let mut p = d.client()?;
    p.logs()?;
    let root = h.path().join(".hexagon/v2/logs");
    let cap = 50 * 1024 * 1024;
    p.cmd(C::SetDebugLogging { enabled: false })?;
    for i in 0..7 {
        let selected = h.path().join(format!("partition-{i}"));
        std::fs::create_dir(&selected)?;
        let scope = p.bind(&selected)?;
        let dir = root
            .join("workspaces")
            .join(scope.scope_id().ok_or("bound")?.as_str());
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
    p.cmd(C::SetDebugLogging { enabled: true })?;
    assert_eq!(p.logs()?.total_bytes.get(), cap);
    assert_eq!(p.logs()?.max_bytes.get(), 50_000_000);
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
    assert!(status.total_bytes.get() <= 50_000_000);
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
    let ServerFrame::QueryResult { request_id, result } = p.read()? else {
        return Err("expected fitted memory list".into());
    };
    assert_eq!(request_id.as_str(), "large");
    assert!(serde_json::to_vec(&result)?.len() <= 65536 - 1024);
    let R::MemoryList { entries } = result else {
        return Err("memories".into());
    };
    assert_eq!(entries.len(), 8);
    assert!(entries.iter().all(|e| e.content == "test ".repeat(1500)));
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
    assert!(!driver.permitted(&run)?);
    assert!(driver.admit(&run)?);
    assert!(
        matches!(c.global()?.active_runs.as_slice(),[s] if s.state==CuaRunState::PausedForDecision)
    );
    assert!(!driver.permitted(&run)?);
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
    assert!(
        matches!(watch.event("one",3)?,StreamPayload::CuaUpdated{snapshot} if snapshot.state==CuaRunState::RunningBackground)
    );
    c.cmd(control(CuaControlAction::Terminate))?;
    assert!(
        matches!(watch.event("one",4)?,StreamPayload::CuaUpdated{snapshot} if snapshot.state==CuaRunState::PausedForDecision)
    );
    assert!(!driver.permitted(&run)?);
    driver.cleanup(&run, ProcessCleanupStatus::Confirmed)?;
    assert!(
        matches!(watch.event("one",5)?,StreamPayload::CuaUpdated{snapshot} if snapshot.cua_run_id==run && snapshot.state==CuaRunState::Aborted)
    );
    watch.epoch()?;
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
    let locked = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/telemetry.sqlite"))?;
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

#[test]
fn interrupted_handoff_never_reports_a_watermark() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), true)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let target = c.chains()?.remove(0).slots.remove(1);
    let bot_id = c.bots()?.remove(0).bot_id;
    let turn_id = c.chat(&id, "interrupt transfer")?.remove(0);
    let A::TurnBackendSwitched {
        new_attempt_epoch: Some(epoch),
        ..
    } = c.cmd(C::SwitchTurnBackend {
        session_id: id.clone(),
        bot_id,
        turn_id: Some(turn_id.clone()),
        target_backend_id: target.backend_id.clone(),
        target_model_id: target.model_id.clone(),
        policy: MidTurnSwitchPolicy::AbortAndHandoff,
    })?
    else {
        return Err("switch".into());
    };
    let snapshot = c.load(&id)?;
    assert_eq!(snapshot.active_turns[0].backend_id, target.backend_id);
    assert_eq!(snapshot.active_turns[0].model_id, target.model_id);
    assert_eq!(snapshot.active_turns[0].attempt_epoch, epoch);
    assert_eq!(snapshot.active_turns[0].state, TurnState::Switching);
    assert_eq!(snapshot.entries.len(), 1);
    drop(d);
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    assert!(c.load(&id)?.active_turns.is_empty());
    c.sub("reopen", timeline(&id), None)?;
    let events = c.turn("reopen", 1)?;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamDeltaEvent::Switchover { .. }))
    );
    assert!(
        matches!(events.last(),Some(StreamDeltaEvent::TurnCancelled{turn_id:id,attempt_epoch,..}) if id==&turn_id&&epoch==*attempt_epoch)
    );
    d.stop()
}

#[test]
fn next_choice_is_invalidated_on_edit_but_survives_reordering() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let bot_id = c.bots()?.remove(0).bot_id;
    let chain = c.chains()?.remove(0);
    let [a, b] = [chain.slots[0].clone(), chain.slots[1].clone()];
    let edit = |slots| C::UpsertFallbackChain {
        chain_id: Some(chain.chain_id.clone()),
        name: chain.name.clone(),
        shared: true,
        slots,
    };
    let choose = || C::SwitchTurnBackend {
        session_id: id.clone(),
        turn_id: None,
        bot_id: bot_id.clone(),
        policy: MidTurnSwitchPolicy::NextTurnOnly,
        target_backend_id: b.backend_id.clone(),
        target_model_id: b.model_id.clone(),
    };
    c.cmd(choose())?;
    c.cmd(edit(vec![a.clone()]))?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    p.sub("choice", timeline(&id), None)?;
    let mut seq = 1;
    let mut send = |c: &mut Peer, expected: &FallbackSlot| -> Test {
        c.chat(&id, "test")?;
        let events = p.turn("choice", seq)?;
        seq += events.len() as u64;
        assert!(
            matches!(events.first(),Some(StreamDeltaEvent::TurnStarted{backend_id,model_id,..}) if backend_id==&expected.backend_id && model_id==&expected.model_id)
        );
        Ok(())
    };
    send(&mut c, &a)?;
    send(&mut c, &a)?;
    c.cmd(edit(vec![b.clone(), a.clone()]))?;
    c.cmd(choose())?;
    c.cmd(edit(vec![a.clone(), b.clone()]))?;
    send(&mut c, &b)?;
    send(&mut c, &a)?;
    c.cmd(choose())?;
    c.cmd(edit(vec![a.clone()]))?;
    c.cmd(edit(vec![a.clone(), b.clone()]))?;
    send(&mut c, &a)?;
    d.stop()
}
#[test]
fn live_card_drains_on_cancel_completion_and_restart() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let mut stream = d.client()?;
    let id = c.direct()?;
    let get = |p: &mut Peer, seq| -> Test<f64> {
        let StreamPayload::UsageMicroCard { tick } = p.event("tick", seq)? else {
            return Err("tick".into());
        };
        Ok(tick.live_tok_per_sec)
    };
    p.sub("tick", StreamTopic::UsageMicroCard, None)?;
    assert_eq!(get(&mut p, 1)?, 0.);
    stream.sub("turn", timeline(&id), None)?;
    c.chat(&id, "finish")?;
    assert!(get(&mut p, 2)? > 0.);
    stream.turn("turn", 1)?;
    let mut observer = d.client()?;
    observer.sub("tick", StreamTopic::UsageMicroCard, None)?;
    assert_eq!(get(&mut observer, 1)?, 0.);
    assert_eq!(get(&mut p, 3)?, 0.);
    p.epoch()?;
    let turn_id = c.chat(&id, "cancel")?.remove(0);
    assert!(get(&mut p, 4)? > 0.);
    c.cmd(C::CancelTurn {
        session_id: id.clone(),
        turn_id,
    })?;
    assert_eq!(get(&mut p, 5)?, 0.);
    p.epoch()?;
    c.chat(&id, "crash")?;
    assert!(get(&mut p, 6)? > 0.);
    drop(d);
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    c.sub("tick", StreamTopic::UsageMicroCard, None)?;
    assert_eq!(get(&mut c, 1)?, 0.);
    let R::UsageReport { report } = c.query(Q::GetUsageReport {
        window: UsageWindow::OneHour,
        dimension: UsageAttributionDimension::SessionWorkspace,
    })?
    else {
        return Err("report".into());
    };
    assert_eq!(report.kpi.total_input_tokens.get(), 3);
    assert_eq!(report.kpi.live_tok_per_sec, 0.);
    assert!(report.attribution[0].avg_tok_per_sec > 0.);
    d.stop()
}
#[test]
fn unchanged_active_set_still_requires_new_shortcut_round() -> Test {
    use hex_daemon::transport::{CuaSupervisor, serve_with_cua};
    let h = home()?;
    let root = h.path().join("run");
    let path = root.join("daemon.sock");
    let driver = CuaSupervisor::default();
    let svc = driver.clone();
    let server = std::thread::spawn(move || serve_with_cua(&root, [42; 32], svc));
    let mut c = Peer::connect(&path)?;
    let mut p = Peer::connect(&path)?;
    let a = c.direct()?;
    let b = c.direct()?;
    let target = CuaTarget::MacOsApp {
        bundle_id: "local.test".into(),
        app_name: "Test".into(),
        window_id: 1.into(),
    };
    let run = driver.prepare(a.clone(), target.clone())?;
    let id = next_id();
    p.sub(&id, StreamTopic::CuaGlobalStatus, None)?;
    let (seq, s) = p.global_event(&id)?;
    assert!(p.ack(&id, seq, s.instance_epoch, true)?);
    assert!(driver.admit(&run)?);
    assert!(!driver.permitted(&run)?);
    c.cmd(C::ControlCuaRun {
        cua_run_id: run.clone(),
        action: CuaControlAction::Resume,
    })?;
    let (seq, s) = p.global_event(&id)?;
    assert_eq!(s.active_runs[0].state, CuaRunState::RunningBackground);
    assert!(!driver.permitted(&run)?);
    assert!(p.ack(&id, seq, s.instance_epoch, true)?);
    assert!(driver.permitted(&run)?);
    p.epoch()?;
    // Hold the subscription reader inside a fragmented frame while the
    // other authenticated peer creates and withdraws a reservation.
    let ping = serde_json::to_vec(&ClientFrame::Ping { seq: 77 })?;
    p.0.write_all(&(ping.len() as u32).to_be_bytes())?;
    p.0.write_all(&ping[..ping.len() - 1])?;
    std::thread::sleep(Duration::from_millis(40));
    let other = driver.prepare(b.clone(), target)?;
    assert!(!driver.permitted(&run)?);
    let stop = c.stop_cua(Some(b))?;
    assert_eq!(
        (
            stop.outcome,
            stop.state,
            stop.cleanup,
            stop.affected_run_count
        ),
        (
            CuaStopOutcome::Stopped,
            CuaRunState::Aborted,
            ProcessCleanupStatus::Confirmed,
            1
        )
    );
    assert!(stop.reason.is_some() && !driver.permitted(&other)?);
    assert_eq!(s, c.global()?);
    p.0.write_all(&ping[ping.len() - 1..])?;
    assert!(matches!(p.read()?, ServerFrame::Pong { seq: 77, .. }));
    let (next, s2) = p.global_event(&id)?;
    assert_eq!(s, s2);
    assert!(next > seq);
    assert!(!p.ack(&id, seq, s.instance_epoch, true)?);
    assert!(!driver.permitted(&run)?);
    assert!(p.ack(&id, next, s.instance_epoch, true)?);
    assert!(driver.permitted(&run)?);
    p.epoch()?;
    drop(p);
    let until = Instant::now() + Duration::from_secs(1);
    while driver.permitted(&run)? && Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(!driver.permitted(&run)?);
    let ack = c.stop_cua(Some(a))?;
    assert_eq!(
        (ack.outcome, ack.state, ack.cleanup, ack.affected_run_count),
        (
            CuaStopOutcome::Draining,
            CuaRunState::PausedForDecision,
            ProcessCleanupStatus::Partial,
            1
        )
    );
    assert!(ack.reason.is_some() && !driver.permitted(&run)?);
    driver.cleanup(&run, ProcessCleanupStatus::Unknown)?;
    let ack = c.stop_cua(None)?;
    assert_eq!(
        (ack.outcome, ack.state, ack.cleanup, ack.affected_run_count),
        (
            CuaStopOutcome::Quarantined,
            CuaRunState::PausedForDecision,
            ProcessCleanupStatus::Unknown,
            1
        )
    );
    assert!(ack.reason.is_some() && !driver.permitted(&run)?);
    driver.cleanup(&run, ProcessCleanupStatus::Confirmed)?;
    let ack = c.stop_cua(None)?;
    assert_eq!(
        (ack.outcome, ack.state, ack.cleanup, ack.affected_run_count),
        (
            CuaStopOutcome::Rejected,
            CuaRunState::Idle,
            ProcessCleanupStatus::Unknown,
            0
        )
    );
    assert!(ack.reason.is_some() && !driver.permitted(&run)?);
    c.send(&"Shutdown")?;
    assert_eq!(c.read::<String>()?, "Ok");
    server.join().map_err(|_| "server")??;
    Ok(())
}

#[test]
fn export_checks_valid_raw_line_before_uuid_normalization() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), true)?;
    let mut c = d.client()?;
    c.direct()?;
    let file = h.path().join(".hexagon/v2/logs/global/current.jsonl");
    let lines = std::fs::read_to_string(&file)?;
    let mut line: serde_json::Value = serde_json::from_str(lines.lines().next().ok_or("log")?)?;
    let redactor = hex_core::SecretRedactor::new();
    line["session_id"] = "01234567-89ab-7cde-8FAB-CDEF01234569".into();
    assert_eq!(redactor.inspect(&format!("{line}\n")), Ok(()));
    // Valid UUIDv8 has the same shape but does not qualify for the v7 exemption.
    line["session_id"] = "01234567-89ab-8cde-8FAB-CDEF01234569".into();
    let raw = format!("{line}\n");
    assert_eq!(
        redactor.inspect(&raw),
        Err(hex_core::SecretFinding::HighEntropyToken)
    );
    let id: uuid::Uuid = serde_json::from_value(line["session_id"].clone())?;
    line["session_id"] = serde_json::to_value(id)?;
    assert_eq!(line["session_id"], "01234567-89ab-8cde-8fab-cdef01234569");
    assert_eq!(redactor.inspect(&format!("{line}\n")), Ok(()));
    std::fs::write(&file, raw)?;
    assert_eq!(
        c.call(C::ExportDebugBundle {
            workspace_scope_id: None
        })?,
        Err(ErrorCode::SecretRedactionBlocked)
    );
    assert_eq!(
        std::fs::read_dir(h.path().join(".hexagon/v2/exports"))?.count(),
        0
    );
    d.stop()
}
impl Peer {
    fn backend(&mut self, name: &str) -> Test<BackendId> {
        let R::BackendList { backends } = self.query(Q::ListBackends { kind_filter: None })? else {
            return Err("list".into());
        };
        Ok(backends
            .into_iter()
            .find(|b| b.display_name == name)
            .ok_or("backend")?
            .backend_id)
    }
}
#[test]
fn no_release_no_install_plan() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let backend_id = c.backend("codex")?;
    assert_eq!(
        c.call(C::GuideBackend {
            backend_id,
            action: GuideAction::RequestInstallPlan
        })?,
        Err(ErrorCode::BackendUnavailable)
    );
    d.stop()
}
#[test]
fn verified_staging_survives_command_reconnect_and_is_one_shot() -> Test {
    let h = home()?;
    let d = Daemon::configured(h.path(), false, true, None)?;
    let mut c = d.client()?;
    let id = c.backend("codex")?;
    let request = C::GuideBackend {
        backend_id: id.clone(),
        action: GuideAction::RequestInstallPlan,
    };
    let A::BackendGuideResult {
        result: GuideResult::InstallPlanReady { plan },
    } = c.cmd(request.clone())?
    else {
        return Err("plan".into());
    };
    assert_eq!(plan.expected_version.as_deref(), Some("0.0.1"));
    assert_eq!(plan.backend_id, id);
    drop(c);
    let confirm = C::GuideBackend {
        backend_id: id,
        action: GuideAction::ConfirmInstall {
            plan_id: plan.plan_id.clone(),
        },
    };
    let result = d.client()?.cmd(confirm.clone())?;
    assert!(
        matches!(result,A::BackendGuideResult{result:GuideResult::InstallStarted{backend_id,run_ref_id}} if backend_id==plan.backend_id&&run_ref_id==plan.plan_id)
    );
    assert_eq!(
        std::fs::read(h.path().join(".local/bin/codex"))?,
        std::fs::read(h.path().join("staged-fixture"))?
    );
    assert!(d.client()?.call(confirm)?.is_err());
    assert!(d.client()?.call(request)?.is_err());
    d.stop()
}
#[test]
fn explicit_probe_uses_host_path_and_owned_pty_only() -> Test {
    use hex_daemon::{
        platform::Agent,
        transport::{Reply, Request},
    };
    let h = home()?;
    common::compile_agent(h.path(), "codex")?;
    let bin = h.path().join(".local/bin/codex");
    let path = h.path().join("host-search");
    std::fs::create_dir(&path)?;
    std::fs::copy(&bin, path.join("devin"))?;
    let d = Daemon::configured(h.path(), false, false, Some(&path))?;
    let mut c = d.client()?;
    for include in [false, true, false] {
        let A::BackendsProbed { backends, .. } = c.cmd(C::ProbeAllBackends {
            include_login_shell_path: include,
        })?
        else {
            return Err("probe".into());
        };
        let devin = backends
            .iter()
            .find(|b| b.display_name == "devin")
            .ok_or("devin")?;
        assert_eq!(
            matches!(
                devin.orthogonal.installation,
                InstallationState::Available { .. }
            ),
            include
        );
    }
    let backend_id = c.backend("codex")?;
    let login = C::GuideBackend {
        backend_id: backend_id.clone(),
        action: GuideAction::StartPtyLogin,
    };
    assert!(d.client()?.call(login.clone())?.is_err());
    let id = uuid::Uuid::parse_str(backend_id.as_str())?.try_into()?;
    c.send(&Request::Inspect(Agent::Codex, id, false))?;
    let Reply::Candidates(_, pins) = c.read()? else {
        return Err("candidate".into());
    };
    c.send(&Request::Bind(id, pins[0]))?;
    assert!(matches!(c.read()?, Reply::Ok));
    assert!(
        matches!(c.cmd(login.clone())?,A::BackendGuideResult{result:GuideResult::PtyLoginOpened{backend_id:b,pty_session_id}} if b==backend_id&&!pty_session_id.is_empty())
    );
    assert!(c.call(login)?.is_err());
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        c.send(&Request::ReadGuide)?;
        match c.read()? {
            Reply::Pending if Instant::now() < until => continue,
            Reply::Ok => break,
            _ => return Err("PTY not ready".into()),
        }
    }
    let mut len = [0; 4];
    c.0.read_exact(&mut len)?;
    let size = u32::from_be_bytes(len) as usize;
    assert!(size <= 4096);
    let mut buf = vec![0; size];
    c.0.read_exact(&mut buf)?;
    assert!(buf.starts_with(b"fixture-tty"));
    c.send(&Request::CloseGuide)?;
    assert!(matches!(c.read()?, Reply::Ok));
    d.stop()
}
#[test]
fn enrollment_reference_requires_live_owner_and_matching_backend() -> Test {
    use hex_daemon::{
        platform::{Agent, SecretStore},
        transport::{Reply, Request, Transport, serve_with_store},
    };
    struct Synthetic;
    impl SecretStore for Synthetic {
        fn put(&self, _: uuid::Uuid, b: &[u8]) -> hex_daemon::Result<()> {
            assert_eq!(b, b"fixture-only");
            Ok(())
        }
        fn read(&self, _: uuid::Uuid) -> hex_daemon::Result<zeroize::Zeroizing<Vec<u8>>> {
            Err(hex_daemon::Error::Denied)
        }
        fn remove(&self, _: uuid::Uuid) -> hex_daemon::Result<()> {
            Ok(())
        }
    }
    let h = home()?;
    common::compile_agent(h.path(), "agy")?;
    let root = h.path().join(".hexagon/v2/run");
    std::fs::create_dir_all(root.parent().ok_or("root")?)?;
    let path = root.join("daemon.sock");
    let server = std::thread::spawn(move || serve_with_store(&root, [42; 32], None, Synthetic));
    let mut c = Peer::connect(&path)?;
    let backend_id = c.backend("agy")?;
    let id = uuid::Uuid::parse_str(backend_id.as_str())?.try_into()?;
    c.send(&Request::Inspect(Agent::Agy, id, false))?;
    let Reply::Candidates(_, pins) = c.read()? else {
        return Err("candidate".into());
    };
    c.send(&Request::Bind(id, *pins.first().ok_or("pin")?))?;
    assert!(matches!(c.read()?, Reply::Ok));
    c.send(&Request::SaveSecret(id))?;
    c.0.transmit(b"fixture-only")?;
    assert!(matches!(c.read()?, Reply::Ok));
    c.send(&Request::Enrollment(id))?;
    let Reply::Enrollment(handle, fingerprint) = c.read()? else {
        return Err("enrollment".into());
    };
    let bind = C::BindBackendCredential {
        backend_id: backend_id.clone(),
        credential_handle_id: handle.to_string().into(),
        redacted_fingerprint: fingerprint,
    };
    let mut other = Peer::connect(&path)?;
    assert!(other.call(bind.clone())?.is_err());
    let mut wrong = bind.clone();
    if let C::BindBackendCredential {
        redacted_fingerprint,
        ..
    } = &mut wrong
    {
        *redacted_fingerprint = "wrong".into();
    }
    assert!(c.call(wrong)?.is_err());
    assert!(
        matches!(c.cmd(bind.clone())?,A::BackendCredentialBound{backend_id:b,credential_handle_id:h} if b==backend_id&&h.as_str()==handle.to_string())
    );
    let list = |peer: &mut Peer| -> Test<Option<CredentialHandleId>> {
        let R::BackendList { backends } = peer.query(Q::ListBackends { kind_filter: None })? else {
            return Err("list".into());
        };
        Ok(backends
            .into_iter()
            .find(|x| x.backend_id == backend_id)
            .ok_or("backend")?
            .credential_handle_id)
    };
    assert!(list(&mut other)?.is_none());
    assert_eq!(list(&mut c)?, Some(handle.to_string().into()));
    c.send(&Request::DeleteSecret(id))?;
    assert!(matches!(c.read()?, Reply::Ok));
    assert!(list(&mut c)?.is_none());
    assert!(c.call(bind)?.is_err());
    c.send(&"Shutdown")?;
    assert_eq!(c.read::<String>()?, "Ok");
    server.join().map_err(|_| "server")??;
    Ok(())
}

fn composer_daemon(h: &Path) -> Test<(Daemon, Peer)> {
    composer_ready(h, Some(serde_json::json!({"type":"ready","version":1})))
}
fn composer_ready(h: &Path, ready: Option<serde_json::Value>) -> Test<(Daemon, Peer)> {
    composer_pair(h, ready, UnixStream::pair()?)
}
fn composer_pair(
    h: &Path,
    ready: Option<serde_json::Value>,
    (host, child): (UnixStream, UnixStream),
) -> Test<(Daemon, Peer)> {
    use std::os::fd::OwnedFd;
    let root = h.join(".hexagon/v2/run");
    std::fs::create_dir_all(root.parent().ok_or("root")?)?;
    host.set_read_timeout(Some(Duration::from_secs(4)))?;
    let child = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
        .arg(&root)
        .arg("--local-composer-v1")
        .current_dir(h)
        .env_clear()
        .env("HOME", h)
        .stdin(Stdio::from(OwnedFd::from(child)))
        .spawn()?;
    let mut host = Peer(host);
    host.0.write_all(&[42; 32])?;
    if let Some(frame) = ready {
        host.send(&frame)?;
    }
    Ok((Daemon(child, root.join("daemon.sock")), host))
}
fn compose_request(prompt: &str) -> C {
    C::StartComposeDraft {
        request: ComposeDraftRequest {
            prompt: prompt.into(),
            preferred_kind: Some(ComposeDraftKind::Bot),
            workspace_scope_id: None,
            preferred_backend_id: None,
        },
    }
}
#[test]
fn local_generator_streams_before_ready_and_replays_confirm_once() -> Test {
    let h = home()?;
    let (d, mut adapter) = composer_daemon(h.path())?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let baseline = c.bots()?.len();
    for (index, prompt) in ["plan my trip", "organize books"].into_iter().enumerate() {
        let A::ComposeDraftStarted { draft_id } = c.cmd(compose_request(prompt))? else {
            return Err("start".into());
        };
        let request: serde_json::Value = adapter.read()?;
        assert_eq!(request["prompt"], prompt);
        assert_eq!(request["draft_id"], draft_id.as_str());
        let topic = StreamTopic::ComposeDraft {
            draft_id: draft_id.clone(),
        };
        p.sub("gen", topic.clone(), None)?;
        p.epoch()?;
        let label = prompt.split_whitespace().last().ok_or("prompt")?;
        let part = |kind: &str, soul: &str| serde_json::json!({"type":kind,"draft_id":draft_id,"members":[{"name":label,"soul":soul}],"rationale":"Controlled test generator"});
        let input = part("delta", "work");
        adapter.send(&input)?;
        let first = p.event("gen", 1)?;
        assert!(serde_json::to_vec(&first)?.len() < 64 * 1024);
        let StreamPayload::ComposeDraft {
            event: ComposeDraftStreamEvent::DraftDelta { mut partial, .. },
        } = first.clone()
        else {
            return Err("partial".into());
        };
        assert_eq!(partial.bots[0].display_name, label);
        assert_eq!(partial.bots[0].soul_markdown, "work");
        assert!(!partial.complete);
        partial.complete = true;
        let confirm = |edited_draft| C::ConfirmComposeDraft {
            request: ConfirmDraftRequest {
                draft_id: draft_id.clone(),
                edited_draft,
                start_session: false,
            },
        };
        assert!(c.call(confirm(partial))?.is_err());
        assert_eq!(c.bots()?.len(), baseline + index);
        adapter.send(&part("ready", prompt))?;
        let end = p.event("gen", 2)?;
        let StreamPayload::ComposeDraft {
            event: ComposeDraftStreamEvent::DraftReady { draft, .. },
        } = end.clone()
        else {
            return Err("ready".into());
        };
        assert_eq!(draft.bots[0].soul_markdown, prompt);
        assert_eq!(
            draft.bots[0].tool_permissions,
            ToolPermissionProfile::ReadOnly
        );
        assert_eq!(c.bots()?.len(), baseline + index);
        p.unsub("gen")?;
        p.sub("replay", topic, None)?;
        assert_eq!(p.event("replay", 1)?, first);
        assert_eq!(p.event("replay", 2)?, end);
        p.unsub("replay")?;
        let saved = c.cmd(confirm(draft.clone()))?;
        assert_eq!(c.cmd(confirm(draft))?, saved);
        assert_eq!(c.bots()?.len(), baseline + index + 1);
    }
    d.stop()
}
#[test]
fn generator_cancel_failure_invalid_output_and_interruption_are_terminal() -> Test {
    let h = home()?;
    let (d, mut adapter) = composer_daemon(h.path())?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    for (what, expected) in [
        ("cancelled", ErrorCode::UserCancelled),
        ("failed", ErrorCode::BackendUnavailable),
        ("ready", ErrorCode::SecretRedactionBlocked),
    ] {
        let A::ComposeDraftStarted { draft_id } = c.cmd(compose_request("organize notes"))? else {
            return Err("start".into());
        };
        let _: serde_json::Value = adapter.read()?;
        let topic = StreamTopic::ComposeDraft {
            draft_id: draft_id.clone(),
        };
        p.sub("errors", topic.clone(), None)?;
        let mut reply = serde_json::json!({"type":what,"draft_id":draft_id});
        if what == "ready" {
            reply["members"] =
                serde_json::json!([{"name":"helper","soul":"sk-test-marker-0123456789"}]);
            reply["rationale"] = "test".into();
        }
        adapter.send(&reply)?;
        let out = p.event("errors", 1)?;
        assert!(
            matches!(&out,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftFailed{error,..}} if error.code==expected)
        );
        assert!(!serde_json::to_string(&out)?.contains("test-marker"));
        p.unsub("errors")?;
        p.sub("resub", topic, None)?;
        assert_eq!(p.event("resub", 1)?, out);
        p.unsub("resub")?;
    }
    let A::ComposeDraftStarted { draft_id } = c.cmd(compose_request("incomplete"))? else {
        return Err("start".into());
    };
    let _: serde_json::Value = adapter.read()?;
    let topic = StreamTopic::ComposeDraft {
        draft_id: draft_id.clone(),
    };
    p.sub("partial", topic.clone(), None)?;
    adapter.send(&serde_json::json!({"type":"delta","draft_id":draft_id,"members":[{"name":"helper","soul":"take notes"}],"rationale":"test"}))?;
    let first = p.event("partial", 1)?;
    drop(d);
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    c.sub("again", topic, None)?;
    assert_eq!(c.event("again", 1)?, first);
    assert!(
        matches!(c.event("again",2)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftFailed{error,..}} if error.code==ErrorCode::BackendUnavailable)
    );
    assert_eq!(c.bots()?.len(), 1);
    d.stop()
}
#[test]
fn manual_import_receipt_is_required_for_trace_and_attribution() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), true)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = c.direct()?;
    let target = c.chains()?.remove(0).slots.remove(1);
    let bot_id = c.bots()?.remove(0).bot_id;
    let switch = |turn_id| C::SwitchTurnBackend {
        session_id: id.clone(),
        bot_id: bot_id.clone(),
        turn_id: Some(turn_id),
        target_backend_id: target.backend_id.clone(),
        target_model_id: target.model_id.clone(),
        policy: MidTurnSwitchPolicy::AbortAndHandoff,
    };
    p.sub("watch", timeline(&id), None)?;
    let turn = c.chat(&id, "manual")?.remove(0);
    c.cmd(switch(turn.clone()))?;
    let events = p.turn("watch", 1)?;
    let trace = events
        .iter()
        .find_map(|e| match e {
            StreamDeltaEvent::Switchover { trace, .. } => Some(trace),
            _ => None,
        })
        .ok_or("trace")?;
    assert_eq!(trace.reason, SwitchoverReason::ManualSwitch);
    assert_eq!(trace.synced_through_seq, Some(1.into()));
    assert!(trace.handoff_used);
    assert_eq!(trace.to_backend_id.as_ref(), Some(&target.backend_id));
    assert_eq!(trace.to_model_id.as_ref(), Some(&target.model_id));
    assert_eq!(trace.turn_id, turn);
    let R::UsageReport { report } = c.query(Q::GetUsageReport {
        window: UsageWindow::OneHour,
        dimension: UsageAttributionDimension::BackendModel,
    })?
    else {
        return Err("report".into());
    };
    assert_eq!(report.attribution.len(), 1);
    assert_eq!(
        report.attribution[0].backend_id.as_ref(),
        Some(&target.backend_id)
    );
    assert_eq!(
        report.attribution[0].model_id.as_ref(),
        Some(&target.model_id)
    );
    // An injected commit error exercises the rollback boundary. Only the
    // public timeline, canonical snapshot and exported log are assertions.
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    db.execute_batch("CREATE TRIGGER reject_import BEFORE INSERT ON wire_imports_v1 BEGIN SELECT RAISE(ABORT,'test import'); END;")?;
    let other = c.chat(&id, "fail")?.remove(0);
    c.cmd(switch(other.clone()))?;
    let second = p.turn("watch", events.len() as u64 + 1)?;
    assert!(
        matches!(second.last(),Some(StreamDeltaEvent::TurnFailed{turn_id,..}) if turn_id==&other)
    );
    assert!(
        !second
            .iter()
            .any(|e| matches!(e, StreamDeltaEvent::Switchover { .. }))
    );
    let snap = c.load(&id)?;
    assert_eq!(
        snap.entries
            .iter()
            .filter(|e| matches!(e.kind, TimelineEntryKind::SwitchoverNotice { .. }))
            .count(),
        1
    );
    assert!(snap.active_turns.is_empty());
    let A::DebugBundleExported { archive_path, .. } = c.cmd(C::ExportDebugBundle {
        workspace_scope_id: None,
    })?
    else {
        return Err("export".into());
    };
    let lines = std::fs::read_to_string(archive_path)?;
    let traces = lines
        .lines()
        .filter(|l| l.contains("switchover"))
        .collect::<Vec<_>>();
    assert_eq!(traces.len(), 1);
    let row: serde_json::Value = serde_json::from_str(traces[0])?;
    assert_eq!(row["turn_id"], turn.as_str());
    assert_eq!(row["bot_id"], bot_id.as_str());
    assert_eq!(row["backend_id"], target.backend_id.as_str());
    assert_eq!(row["attempt_epoch"], trace.to_attempt_epoch.get());
    assert_eq!(row["seq"], 2);
    drop(db);
    d.stop()
}

#[test]
fn simultaneous_rates_remove_only_the_cancelled_lane() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let ids = [c.direct()?, c.direct()?];
    let mut watchers = [d.client()?, d.client()?];
    let mut turns = vec![];
    for (peer, id) in watchers.iter_mut().zip(&ids) {
        peer.sub("live", timeline(id), None)?;
        turns.push(c.chat(id, "count")?.remove(0));
    }
    for peer in &mut watchers {
        peer.event("live", 1)?;
        peer.event("live", 2)?;
        assert!(matches!(
            peer.event("live", 3)?,
            StreamPayload::SessionDelta {
                delta: StreamDeltaEvent::TextDelta { .. }
            }
        ));
    }
    let mut live = d.client()?;
    live.sub("meter", StreamTopic::UsageMicroCard, None)?;
    let tick = |s: &mut Peer, seq| -> Test<f64> {
        let StreamPayload::UsageMicroCard { tick } = s.event("meter", seq)? else {
            return Err("rate".into());
        };
        Ok(tick.live_tok_per_sec)
    };
    let both = tick(&mut live, 1)?;
    c.cmd(C::CancelTurn {
        session_id: ids[0].clone(),
        turn_id: turns[0].clone(),
    })?;
    let one = tick(&mut live, 2)?;
    assert!(one > 0. && one < both);
    assert_eq!(tick(&mut live, 3)?, 0.);
    live.epoch()?;
    d.stop()
}

#[test]
fn shortcut_proof_cannot_cross_process_epoch_even_if_seq_repeats() -> Test {
    use hex_daemon::transport::{CuaSupervisor, serve_with_cua};
    let h = home()?;
    let id = next_id();
    let mut old = None;
    for _ in 0..2 {
        let root = h.path().join("run");
        let path = root.join("daemon.sock");
        let driver = CuaSupervisor::default();
        let svc = driver.clone();
        let server = std::thread::spawn(move || serve_with_cua(&root, [42; 32], svc));
        let mut c = Peer::connect(&path)?;
        let mut p = Peer::connect(&path)?;
        let session = c.direct()?;
        let run = driver.prepare(
            session.clone(),
            CuaTarget::MacOsApp {
                bundle_id: "test.local".into(),
                app_name: "fake".into(),
                window_id: 1.into(),
            },
        )?;
        p.sub(&id, StreamTopic::CuaGlobalStatus, None)?;
        let (seq, s) = p.global_event(&id)?;
        if let Some((n, epoch)) = old {
            assert_eq!(n, seq);
            assert!(s.instance_epoch > epoch);
            assert!(!p.ack(&id, n, epoch, true)?);
            assert!(!driver.admit(&run)?);
        }
        assert!(p.ack(&id, seq, s.instance_epoch, true)?);
        old = Some((seq, s.instance_epoch));
        let mut watch = Peer::connect(&path)?;
        watch.sub(
            "run",
            StreamTopic::CuaStatus {
                session_id: Some(session.clone()),
            },
            None,
        )?;
        watch.event("run", 1)?;
        assert_eq!(c.stop_cua(Some(session))?.outcome, CuaStopOutcome::Stopped);
        assert!(
            matches!(watch.event("run",2)?,StreamPayload::CuaUpdated{snapshot} if snapshot.state==CuaRunState::Aborted && snapshot.cua_run_id==run)
        );
        assert!(!driver.permitted(&run)?);
        c.send(&"Shutdown")?;
        assert_eq!(c.read::<String>()?, "Ok");
        server.join().map_err(|_| "shutdown")??;
    }
    Ok(())
}

#[test]
fn model_group_cannot_assign_permissions_or_auto_activate() -> Test {
    let h = home()?;
    let (d, mut adapter) = composer_daemon(h.path())?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    for injected in [false, true] {
        let A::ComposeDraftStarted { draft_id } = c.cmd(C::StartComposeDraft {
            request: ComposeDraftRequest {
                prompt: "make a logistics group".into(),
                preferred_kind: Some(ComposeDraftKind::Group),
                preferred_backend_id: None,
                workspace_scope_id: None,
            },
        })?
        else {
            return Err("start".into());
        };
        let req: serde_json::Value = adapter.read()?;
        assert_eq!(req["draft_id"], draft_id.as_str());
        let topic = StreamTopic::ComposeDraft {
            draft_id: draft_id.clone(),
        };
        p.sub("group", topic, None)?;
        let mut ready = serde_json::json!({"type":"ready","draft_id":draft_id,
            "title":"Logistics","members":[{"name":"Planner","soul":"Make plans"},{"name":"Reviewer","soul":"Check routes"}],"rationale":"Controlled adapter"});
        if injected {
            ready["members"][0]["tool_permissions"] = "write".into();
        }
        adapter.send(&ready)?;
        let event = p.event("group", 1)?;
        assert_eq!(c.bots()?.len(), 1);
        assert!(matches!(c.query(Q::ListGroups)?,R::GroupList{groups} if groups.is_empty()));
        if injected {
            assert!(matches!(
                event,
                StreamPayload::ComposeDraft {
                    event: ComposeDraftStreamEvent::DraftFailed { .. }
                }
            ));
        } else {
            let StreamPayload::ComposeDraft {
                event: ComposeDraftStreamEvent::DraftReady { draft, .. },
            } = event
            else {
                return Err("ready".into());
            };
            assert_eq!(draft.bots.len(), 2);
            assert_eq!(draft.group.ok_or("group")?.member_temp_ids.len(), 2);
            assert!(
                draft
                    .bots
                    .iter()
                    .all(|b| b.tool_permissions == ToolPermissionProfile::ReadOnly)
            );
        }
        p.unsub("group")?;
    }
    d.stop()
}
#[test]
fn plan_expires_and_cannot_cross_boot_or_staging_change() -> Test {
    let h = home()?;
    let request = |id: BackendId| C::GuideBackend {
        backend_id: id,
        action: GuideAction::RequestInstallPlan,
    };
    let get = |d: &Daemon| -> Test<C> {
        let mut c = d.client()?;
        let id = c.backend("codex")?;
        let A::BackendGuideResult {
            result: GuideResult::InstallPlanReady { plan },
        } = c.cmd(request(id.clone()))?
        else {
            return Err("plan".into());
        };
        Ok(C::GuideBackend {
            backend_id: id,
            action: GuideAction::ConfirmInstall {
                plan_id: plan.plan_id,
            },
        })
    };
    let d = Daemon::configured(h.path(), false, true, None)?;
    let old = get(&d)?;
    d.stop()?;
    let d = Daemon::configured(h.path(), false, true, None)?;
    assert!(d.client()?.call(old)?.is_err());
    let expiring = get(&d)?;
    std::thread::sleep(Duration::from_millis(30050));
    assert!(d.client()?.call(expiring)?.is_err());
    let changed = get(&d)?;
    std::fs::write(h.path().join("staged-fixture"), b"modified")?;
    assert!(d.client()?.call(changed)?.is_err());
    assert!(!h.path().join(".local/bin/codex").exists());
    d.stop()
}

fn pinned_host_candidate(dual: bool) -> Test {
    use hex_daemon::{
        platform::Agent,
        transport::{Reply, Request},
    };
    let h = home()?;
    common::compile_agent(h.path(), "codex")?;
    let host = h.path().join(".local/bin/host-search");
    std::fs::create_dir(&host)?;
    let local = h.path().join(".local/bin/agy");
    std::fs::copy(
        h.path().join(".local/bin/codex"),
        h.path().join(".local/bin/devin"),
    )?;
    let bin = host.join("agy");
    std::fs::copy(h.path().join(".local/bin/codex"), &bin)?;
    if dual {
        std::fs::copy("/usr/bin/true", &local)?;
    }
    let dir = project(&h)?;
    let d = Daemon::in_directory(h.path(), &dir, false, false, Some(&host))?;
    let mut c = d.client()?;
    c.bind(&dir)?;
    let devin = c.backend("devin")?;
    let blocked = uuid::Uuid::parse_str(devin.as_str())?.try_into()?;
    c.send(&Request::Inspect(Agent::Devin, blocked, false))?;
    let Reply::Candidates(_, pins) = c.read()? else {
        return Err("inspect Devin".into());
    };
    c.send(&Request::Bind(blocked, pins[0]))?;
    assert!(matches!(c.read()?, Reply::Ok));
    c.send(&Request::Login(blocked))?;
    assert!(matches!(c.read()?, Reply::Rejected));
    assert!(
        c.call(C::GuideBackend {
            backend_id: devin,
            action: GuideAction::StartPtyLogin
        })?
        .is_err()
    );
    c.send(&Request::Workspace {
        backends: vec![blocked],
    })?;
    let Reply::Started(fence) = c.read()? else {
        return Err("Devin fence".into());
    };
    c.send(&Request::Start(
        fence,
        hex_daemon::platform::Mode::LocalUser,
    ))?;
    assert!(matches!(c.read()?, Reply::Rejected));
    let pin = C::GuideBackend {
        backend_id: c.backend("agy")?,
        action: GuideAction::PinBinaryPath {
            binary_path: bin.canonicalize()?.display().to_string(),
        },
    };
    assert_eq!(c.call(pin.clone())?, Err(ErrorCode::Unauthorized));
    let A::BackendsProbed { backends, .. } = c.cmd(C::ProbeAllBackends {
        include_login_shell_path: true,
    })?
    else {
        return Err("probe".into());
    };
    let agy = backends
        .iter()
        .find(|b| b.display_name == "agy")
        .ok_or("agy")?;
    // A newly signed replacement between the probe and pin must not
    // inherit the identity of the original observation.
    std::fs::rename(&bin, host.join("original"))?;
    std::fs::copy("/usr/bin/true", &bin)?;
    assert_eq!(d.client()?.call(pin)?, Err(ErrorCode::Unauthorized));
    std::fs::rename(host.join("original"), &bin)?;
    let path = bin.canonicalize()?.display().to_string();
    if dual {
        assert!(
            matches!(&agy.orthogonal.installation,InstallationState::Ambiguous{candidate_paths,..} if candidate_paths.contains(&path) && candidate_paths.len()==2)
        );
    } else {
        assert!(
            matches!(&agy.orthogonal.installation,InstallationState::Available{resolved_path:Some(s),..} if s==&path)
        );
    }
    let guide = |action| C::GuideBackend {
        backend_id: agy.backend_id.clone(),
        action,
    };
    assert!(
        matches!(d.client()?.cmd(guide(GuideAction::PinBinaryPath{binary_path:path.clone()}))?,A::BackendGuideResult{result:GuideResult::BinaryPathPinned{resolved_path,..}} if resolved_path==path)
    );
    let read = |d: &Daemon| -> Test<InstallationState> {
        let R::BackendList { backends } =
            d.client()?.query(Q::ListBackends { kind_filter: None })?
        else {
            return Err("list".into());
        };
        Ok(backends
            .into_iter()
            .find(|b| b.backend_id == agy.backend_id)
            .ok_or("missing")?
            .orthogonal
            .installation)
    };
    let fixed = read(&d)?;
    assert!(
        matches!(&fixed, InstallationState::Available{resolved_path:Some(s),binary_fingerprint:Some(_),..} if s==&path),
        "after pin: {fixed:?}"
    );
    let mut p = d.client()?;
    p.sub("pins", StreamTopic::BackendStatus, None)?;
    let mut found = false;
    for seq in 1..=backends.len() {
        let StreamPayload::BackendUpdated { backend } = p.event("pins", seq as u64)? else {
            return Err("backend".into());
        };
        if backend.backend_id == agy.backend_id {
            assert_eq!(backend.orthogonal.installation, fixed);
            found = true;
        }
    }
    assert!(found);
    let id = uuid::Uuid::parse_str(agy.backend_id.as_str())?.try_into()?;
    let login = guide(GuideAction::StartPtyLogin);
    assert!(c.call(login.clone())?.is_err());
    c.send(&Request::Inspect(Agent::Agy, id, true))?;
    let Reply::Candidates(_, pins) = c.read()? else {
        return Err("inspect".into());
    };
    c.send(&Request::Bind(id, pins[0]))?;
    assert!(matches!(c.read()?, Reply::Ok));
    assert!(matches!(
        c.cmd(login.clone())?,
        A::BackendGuideResult {
            result: GuideResult::PtyLoginOpened { .. }
        }
    ));
    c.send(&Request::CloseGuide)?;
    assert!(matches!(c.read()?, Reply::Ok));
    d.stop()?;
    let d = Daemon::configured(h.path(), false, false, Some(&host))?;
    assert_eq!(read(&d)?, fixed);
    let A::BackendsProbed { backends, .. } = d.client()?.cmd(C::ProbeAllBackends {
        include_login_shell_path: false,
    })?
    else {
        return Err("recheck".into());
    };
    assert!(
        backends
            .iter()
            .any(|b| b.backend_id == agy.backend_id && b.orthogonal.installation == fixed)
    );
    let mut events = d.client()?;
    events.sub("check", StreamTopic::BackendStatus, None)?;
    for n in 1..=backends.len() {
        events.event("check", n as u64)?;
    }
    events.epoch()?;
    let mut c = d.client()?;
    c.send(&Request::Inspect(Agent::Agy, id, true))?;
    let Reply::Candidates(_, pins) = c.read()? else {
        return Err("inspect".into());
    };
    c.send(&Request::Bind(id, pins[0]))?;
    assert!(matches!(c.read()?, Reply::Ok));
    std::fs::rename(&bin, host.join("retired"))?;
    std::fs::copy("/usr/bin/true", &bin)?;
    let invalid = read(&d)?;
    assert!(!matches!(invalid, InstallationState::Available { .. }));
    assert!(
        matches!(events.event("check",backends.len() as u64+1)?,StreamPayload::BackendUpdated{backend} if backend.backend_id==agy.backend_id && backend.orthogonal.installation==invalid)
    );
    events.epoch()?;
    assert!(c.call(login)?.is_err());
    d.stop()
}
#[test]
fn pinned_host_only_survives_default_scan_until_replaced() -> Test {
    pinned_host_candidate(false)
}
#[test]
fn pinned_host_version_resolves_ambiguity_until_replaced() -> Test {
    pinned_host_candidate(true)
}

fn late_generator_frame(timeout: bool) -> Test {
    let h = home()?;
    let (d, mut adapter) = composer_daemon(h.path())?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let mut replies = Peer(adapter.0.try_clone()?);
    let mut start = |prompt: &str| -> Test<DraftId> {
        let A::ComposeDraftStarted { draft_id } = c.cmd(compose_request(prompt))? else {
            return Err("start".into());
        };
        let job: serde_json::Value = adapter.read()?;
        assert_eq!(job["draft_id"], draft_id.as_str());
        Ok(draft_id)
    };
    let a = start("first request")?;
    p.sub(
        "a",
        StreamTopic::ComposeDraft {
            draft_id: a.clone(),
        },
        None,
    )?;
    let answer = |id: &DraftId, stage: &str, soul: &str| serde_json::json!({"type":stage,"draft_id":id,"members":[{"name":"Helper","soul":soul}],"rationale":"test adapter"});
    if timeout {
        p.0.set_read_timeout(Some(Duration::from_secs(19)))?;
    } else {
        replies.send(&answer(&a, "delta", "sk-test-marker-0123456789"))?;
    }
    let failed = p.event("a", 1)?;
    let code = if timeout {
        ErrorCode::BackendUnavailable
    } else {
        ErrorCode::SecretRedactionBlocked
    };
    assert!(
        matches!(&failed,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftFailed{draft_id,error,..}} if *draft_id==a && error.code==code)
    );
    assert!(!serde_json::to_string(&failed)?.contains("test-marker"));
    p.0.set_read_timeout(Some(Duration::from_secs(4)))?;
    let b = start("second request")?;
    p.sub(
        "b",
        StreamTopic::ComposeDraft {
            draft_id: b.clone(),
        },
        None,
    )?;
    replies.send(&answer(&a, "delta", "sk-test-marker-0123456789"))?;
    replies.send(&answer(&a, "ready", "retired"))?;
    replies.send(&answer(&b, "delta", "in progress"))?;
    replies.send(&answer(&b, "ready", "second result"))?;
    let first = p.event("b", 1)?;
    assert!(
        matches!(&first,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftDelta{draft_id,partial,..}} if *draft_id==b && partial.bots[0].soul_markdown=="in progress"),
        "expected B delta"
    );
    assert!(
        matches!(p.event("b",2)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftReady{draft_id,draft,..}} if draft_id==b && draft.bots[0].soul_markdown=="second result")
    );
    p.epoch()?;
    d.stop()
}
#[test]
fn late_generator_after_bad_delta_does_not_poison_next_job() -> Test {
    late_generator_frame(false)
}
#[test]
fn late_generator_after_timeout_does_not_poison_next_job() -> Test {
    late_generator_frame(true)
}

fn draft_topic(id: &DraftId) -> StreamTopic {
    StreamTopic::ComposeDraft {
        draft_id: id.clone(),
    }
}

// A cursor beyond the log returns its committed head without consuming a
// live event. Check the head separately so extra rows cannot hide behind Ping.
fn assert_draft_head(c: &mut Peer, draft: &DraftId, expected: u32) -> Test {
    let id = next_id();
    c.sub(&id, draft_topic(draft), Some(SafeU64::MAX))?;
    let ServerFrame::ResyncRequired {
        subscription_id,
        current_head_seq,
        ..
    } = c.read()?
    else {
        return Err("expected draft head".into());
    };
    assert_eq!(subscription_id.as_str(), id);
    assert_eq!(current_head_seq, SafeU64::from(expected));
    Ok(())
}

// Sequence numbers belong to one ComposeDraft log. Across logs the next
// frame must match a still-outstanding subscription and its exact draft.
fn draft_failures(p: &mut Peer, epoch: SafeU64, jobs: &[(&str, &DraftId)]) -> Test<Vec<String>> {
    let mut pending = jobs.to_vec();
    let mut order = Vec::new();
    while !pending.is_empty() {
        let ServerFrame::StreamEvent {
            subscription_id,
            daemon_instance_epoch,
            seq,
            payload:
                StreamPayload::ComposeDraft {
                    event:
                        ComposeDraftStreamEvent::DraftFailed {
                            draft_id,
                            seq: inner,
                            error,
                        },
                },
        } = p.read()?
        else {
            return Err("expected only DraftFailed".into());
        };
        let index = pending
            .iter()
            .position(|(id, _)| *id == subscription_id.as_str())
            .ok_or("duplicate or unknown draft subscription")?;
        let (label, expected) = pending.swap_remove(index);
        assert_eq!(daemon_instance_epoch, epoch);
        assert_eq!(&draft_id, expected);
        assert_eq!(seq, SafeU64::from(1));
        assert_eq!(inner, seq);
        assert_eq!(error.code, ErrorCode::BackendUnavailable);
        order.push(label.to_owned());
    }
    assert_eq!(p.epoch()?, epoch);
    Ok(order)
}

#[test]
fn generator_lost_framing_disables_adapter_for_queued_jobs() -> Test {
    use nix::sys::socket::{MsgFlags, recv};
    use std::os::fd::AsRawFd;
    let h = home()?;
    let (d, mut adapter) = composer_daemon(h.path())?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let start = |c: &mut Peer, label: &str| -> Test<DraftId> {
        let A::ComposeDraftStarted { draft_id } = c.cmd(compose_request(label))? else {
            return Err("start".into());
        };
        Ok(draft_id)
    };
    let current = start(&mut c, "current")?;
    p.sub("current", draft_topic(&current), None)?;
    // Hold the serial worker at its first response. Only submit B after
    // the real adapter has received A. A rejected enqueue would already
    // have committed DraftFailed by the time B's start ACK arrives.
    let job: serde_json::Value = adapter.read()?;
    assert_eq!(job["draft_id"], current.as_str());
    assert_eq!(job["prompt"], "current");
    let queued = start(&mut c, "queued")?;
    assert_ne!(current, queued);
    p.sub("queued", draft_topic(&queued), None)?;
    let epoch = p.epoch()?;
    assert_draft_head(&mut c, &current, 0)?;
    assert_draft_head(&mut c, &queued, 0)?;
    assert_eq!(
        recv(
            adapter.0.as_raw_fd(),
            &mut [0],
            MsgFlags::MSG_PEEK | MsgFlags::MSG_DONTWAIT
        ),
        Err(nix::errno::Errno::EAGAIN)
    );

    adapter.0.write_all(&65537u32.to_be_bytes())?;
    let jobs = [("current", &current), ("queued", &queued)];
    draft_failures(&mut p, epoch, &jobs)?;
    // No byte of B reached the adapter before shutdown.
    assert_eq!(adapter.0.read(&mut [0u8])?, 0);
    let later = start(&mut c, "after shutdown")?;
    assert_ne!(later, current);
    assert_ne!(later, queued);
    p.sub("later", draft_topic(&later), None)?;
    draft_failures(&mut p, epoch, &[("later", &later)])?;
    for draft in [&current, &queued, &later] {
        assert_draft_head(&mut c, draft, 1)?;
    }

    // With both logs committed, choose the first replay explicitly. Drive
    // both orders through the same reader used above for live delivery.
    for [first, second] in [jobs, [jobs[1], jobs[0]]] {
        let mut replay = d.client()?;
        replay.sub(first.0, draft_topic(first.1), None)?;
        // Observe the first frame on the socket without consuming it.
        // Do not assume the server polls two subscriptions in FIFO order.
        assert_eq!(recv(replay.0.as_raw_fd(), &mut [0], MsgFlags::MSG_PEEK)?, 1);
        replay.sub(second.0, draft_topic(second.1), None)?;
        assert_eq!(
            draft_failures(&mut replay, epoch, &jobs)?,
            [first.0, second.0]
        );
    }
    assert_eq!(p.epoch()?, epoch);
    assert_eq!(c.epoch()?, epoch);
    d.stop()
}

#[test]
fn idle_cua_subscriptions_follow_first_run_until_completed_or_aborted() -> Test {
    use hex_daemon::transport::{CuaSupervisor, serve_with_cua};
    let h = home()?;
    let root = h.path().join("run");
    let path = root.join("daemon.sock");
    let driver = CuaSupervisor::default();
    let svc = driver.clone();
    let server = std::thread::spawn(move || serve_with_cua(&root, [42; 32], svc));
    let mut c = Peer::connect(&path)?;
    let mut p = Peer::connect(&path)?;
    let mut watch = Peer::connect(&path)?;
    let mut all = Peer::connect(&path)?;
    let session = c.direct()?;
    let id = next_id();
    p.sub(&id, StreamTopic::CuaGlobalStatus, None)?;
    assert_eq!(p.global_event(&id)?.1.active_run_count, 0);
    for (peer, filter) in [(&mut watch, Some(session.clone())), (&mut all, None)] {
        peer.sub("run", StreamTopic::CuaStatus { session_id: filter }, None)?;
        peer.epoch()?;
    }
    let mut event_seq = 0;
    let mut check = |run: &CuaRunId, state: CuaRunState| -> Test {
        event_seq += 1;
        for peer in [&mut watch, &mut all] {
            assert!(
                matches!(peer.event("run",event_seq)?,StreamPayload::CuaUpdated{snapshot} if snapshot.session_id==session && snapshot.cua_run_id==*run && snapshot.state==state)
            );
        }
        Ok(())
    };
    for stop in [false, true] {
        let run = driver.prepare(
            session.clone(),
            CuaTarget::MacOsApp {
                bundle_id: "test".into(),
                app_name: "Fixture".into(),
                window_id: 1.into(),
            },
        )?;
        check(&run, CuaRunState::PausedForDecision)?;
        let (seq, s) = p.global_event(&id)?;
        assert!(p.ack(&id, seq, s.instance_epoch, true)?);
        assert!(driver.admit(&run)?);
        c.cmd(C::ControlCuaRun {
            cua_run_id: run.clone(),
            action: CuaControlAction::Resume,
        })?;
        let (seq, s) = p.global_event(&id)?;
        assert!(p.ack(&id, seq, s.instance_epoch, true)?);
        check(&run, CuaRunState::RunningBackground)?;
        assert!(driver.permitted(&run)?);
        if stop {
            let ack = c.stop_cua(Some(session.clone()))?;
            assert_eq!(ack.outcome, CuaStopOutcome::Draining);
            assert!(!driver.permitted(&run)?);
            check(&run, CuaRunState::PausedForDecision)?;
            let (seq, s) = p.global_event(&id)?;
            assert!(p.ack(&id, seq, s.instance_epoch, true)?);
            assert!(!driver.permitted(&run)?);
        }
        driver.cleanup(&run, ProcessCleanupStatus::Confirmed)?;
        assert!(!driver.permitted(&run)?);
        check(
            &run,
            if stop {
                CuaRunState::Aborted
            } else {
                CuaRunState::Completed
            },
        )?;
        assert_eq!(p.global_event(&id)?.1.active_run_count, 0);
        p.epoch()?;
    }
    watch.epoch()?;
    all.epoch()?;
    c.send(&"Shutdown")?;
    assert_eq!(c.read::<String>()?, "Ok");
    server.join().map_err(|_| "shutdown")??;
    Ok(())
}

#[test]
fn active_shortcut_expiry_reissues_challenge_without_renewing_old_permission() -> Test {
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
    let run = driver.prepare(
        session.clone(),
        CuaTarget::MacOsApp {
            bundle_id: "test".into(),
            app_name: "Fixture".into(),
            window_id: 1.into(),
        },
    )?;
    let id = next_id();
    p.sub(&id, StreamTopic::CuaGlobalStatus, None)?;
    let (seq, s) = p.global_event(&id)?;
    assert!(p.ack(&id, seq, s.instance_epoch, true)?);
    assert!(driver.admit(&run)?);
    c.cmd(C::ControlCuaRun {
        cua_run_id: run.clone(),
        action: CuaControlAction::Resume,
    })?;
    let (seq, s) = p.global_event(&id)?;
    assert!(p.ack(&id, seq, s.instance_epoch, true)?);
    assert!(driver.permitted(&run)?);
    std::thread::sleep(Duration::from_millis(1000));
    assert!(p.ack(&id, seq, s.instance_epoch, true)?);
    std::thread::sleep(Duration::from_millis(1100));
    assert!(!driver.permitted(&run)?);
    let (next, same) = p.global_event(&id)?;
    assert!(next > seq);
    assert_eq!(same, s);
    assert!(!p.ack(&id, seq, s.instance_epoch, true)?);
    assert!(!driver.permitted(&run)?);
    assert!(p.ack(&id, next, s.instance_epoch, true)?);
    assert!(driver.permitted(&run)?);
    // Advance just the expiry sweep through a second deadline, without
    // changing the process clock or granting a longer proof lifetime.
    let now = Instant::now();
    let remaining = driver.expire_shortcut(now)?.ok_or("lease")?;
    assert!(remaining <= Duration::from_secs(2));
    let end = now + remaining;
    assert_eq!(
        driver.expire_shortcut(end - Duration::from_nanos(1))?,
        Some(Duration::from_nanos(1))
    );
    assert!(driver.permitted(&run)?);
    assert_eq!(driver.expire_shortcut(end)?, None);
    assert!(!driver.permitted(&run)?);
    let (third, still_active) = p.global_event(&id)?;
    assert!(third > next);
    assert_eq!(still_active, s);
    assert!(!p.ack(&id, next, s.instance_epoch, true)?);
    assert!(p.ack(&id, third, s.instance_epoch, true)?);
    assert!(driver.permitted(&run)?);
    assert_eq!(c.stop_cua(Some(session))?.outcome, CuaStopOutcome::Draining);
    assert!(!driver.permitted(&run)?);
    let (n, paused) = p.global_event(&id)?;
    assert_eq!(paused.active_runs[0].state, CuaRunState::PausedForDecision);
    assert!(p.ack(&id, n, s.instance_epoch, true)?);
    assert!(!driver.permitted(&run)?);
    driver.cleanup(&run, ProcessCleanupStatus::Confirmed)?;
    assert_eq!(p.global_event(&id)?.1.active_run_count, 0);
    assert_eq!(driver.expire_shortcut(end + Duration::from_secs(60))?, None);
    p.epoch()?;
    c.send(&"Shutdown")?;
    assert_eq!(c.read::<String>()?, "Ok");
    server.join().map_err(|_| "shutdown")??;
    Ok(())
}

#[test]
fn offline_text_follows_committed_count_and_leaves_time_to_switch() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = c.direct()?;
    let slot = c.chains()?.remove(0).slots.remove(1);
    p.sub("early", timeline(&id), None)?;
    p.epoch()?;
    let start = Instant::now();
    let turn = c.chat(&id, "red blue")?.remove(0);
    let StreamPayload::SessionDelta {
        delta:
            StreamDeltaEvent::TurnStarted {
                bot_id,
                turn_id,
                attempt_epoch,
                ..
            },
    } = p.event("early", 1)?
    else {
        return Err("start".into());
    };
    assert_eq!(turn_id, turn);
    let StreamPayload::SessionDelta {
        delta: StreamDeltaEvent::ToolEvent { receipt, .. },
    } = p.event("early", 2)?
    else {
        return Err("receipt".into());
    };
    assert_eq!(receipt.status, ToolExecutionStatus::Committed);
    assert_eq!(receipt.summary, "2 words · 8 characters");
    let StreamPayload::SessionDelta {
        delta: StreamDeltaEvent::TextDelta { delta, .. },
    } = p.event("early", 3)?
    else {
        return Err("text".into());
    };
    let elapsed = start.elapsed();
    assert!(delta.contains(&receipt.summary));
    // Catch either old simulation delay even in debug builds. The strict
    // 10 ms P95 is measured separately on the release binary.
    assert!(
        elapsed < Duration::from_millis(100),
        "first text at {elapsed:?}"
    );
    std::thread::sleep(Duration::from_millis(160));
    c.cmd(C::SwitchTurnBackend {
        session_id: id.clone(),
        turn_id: Some(turn.clone()),
        bot_id,
        target_backend_id: slot.backend_id,
        target_model_id: slot.model_id,
        policy: MidTurnSwitchPolicy::AbortAndHandoff,
    })?;
    let rest = p.turn("early", 4)?;
    assert!(
        matches!(rest.first(), Some(StreamDeltaEvent::Switchover { trace, .. })
        if trace.turn_id == turn && trace.from_attempt_epoch == attempt_epoch)
    );
    assert!(
        !rest
            .iter()
            .any(|e| matches!(e, StreamDeltaEvent::ToolEvent { .. }))
    );
    assert!(
        matches!(rest.last(), Some(StreamDeltaEvent::TurnCompleted {attempt_epoch: next, ..})
        if *next > attempt_epoch)
    );
    d.stop()
}
#[path = "wire/bindings.rs"]
mod bindings;
#[path = "wire/cancel.rs"]
mod cancel;
#[path = "wire/demo.rs"]
mod demo;
#[path = "wire/live.rs"]
mod live;
#[path = "wire/native.rs"]
mod native;
#[path = "wire/w3_bots.rs"]
mod w3_bots;
#[path = "wire/w3_runtime.rs"]
mod w3_runtime;
#[path = "wire/w3_services.rs"]
mod w3_services;
#[path = "wire/w3_work.rs"]
mod w3_work;
#[path = "wire/wave.rs"]
mod wave;

#[path = "wire/p2_a.rs"]
mod p2_a;
#[path = "wire/p2_b.rs"]
mod p2_b;
#[path = "wire/p2_c.rs"]
mod p2_c;
#[path = "wire/p2_d.rs"]
mod p2_d;
#[path = "wire/w32b1_group_tasks.rs"]
mod w32b1_group_tasks;
#[path = "wire/w32b1_r2_regressions.rs"]
mod w32b1_r2_regressions;
#[path = "wire/w32b1_search_ops.rs"]
mod w32b1_search_ops;
#[path = "wire/w32b1_workspace_policy.rs"]
mod w32b1_workspace_policy;
#[path = "wire/w32b2_daemon.rs"]
mod w32b2_daemon;

#[test]
fn inv_v418_sec5_01_02_03_05_wire_hot_resync() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let path = h.path().join(".hexagon/v2/logs/global/current.jsonl");
    let probe = |c: &mut Peer| -> Test {
        let mut watch = d.client()?;
        watch.sub("secret_subscription", timeline(&id), Some(900.into()))?;
        assert!(matches!(
            watch.read::<ServerFrame>()?,
            ServerFrame::ResyncRequired { .. }
        ));
        assert!(
            c.query(Q::LoadSession {
                session_id: SessionId::new(uuid::Uuid::now_v7().to_string()),
                since_seq: None,
                limit: None
            })
            .is_err()
        );
        Ok(())
    };
    probe(&mut c)?;
    assert!(!path.exists());
    for n in 1..=2 {
        c.cmd(C::SetDebugLogging { enabled: true })?;
        probe(&mut c)?;
        c.cmd(C::SetDebugLogging { enabled: false })?;
        let lines = std::fs::read_to_string(&path)?;
        assert_eq!(lines.matches("\"stream_resync\"").count(), n);
        assert_eq!(lines.matches("\"rpc_error\"").count(), n);
        assert!(!lines.contains("secret_subscription"));
        probe(&mut c)?;
        assert_eq!(lines, std::fs::read_to_string(&path)?);
    }
    d.stop()
}
