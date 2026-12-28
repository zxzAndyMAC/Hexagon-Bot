//! Opt-in, real child in a disposable HOME. Exercises the desktop transport
//! independently of CUA availability. Never publish this peer to a WebView.
mod d20;
mod scope;
use super::*;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

struct Source(Arc<Peer>);
impl streams::Source for Source {
    async fn peer(&self) -> Result<Arc<Peer>> {
        Ok(self.0.clone())
    }
}

struct Sample {
    host: Host,
    peer: Arc<Peer>,
    streams: streams::Streams,
}

fn request_id() -> RequestId {
    uuid::Uuid::now_v7().to_string().into()
}

impl Sample {
    async fn start(home: &std::path::Path) -> Test<Self> {
        let binary = PathBuf::from(std::env::var("HEX_TEST_DAEMON")?);
        let host = Host::new(home.canonicalize()?, binary);
        let peer = host
            .sample()
            .await
            .map_err(|e| format!("auth/Ping: {e:?}"))?;
        assert!(host.current().is_err());
        Ok(Self {
            host,
            peer,
            streams: Default::default(),
        })
    }
    async fn stop(self) -> Test {
        self.streams.close().await;
        self.host
            .stop()
            .await
            .map_err(|e| format!("Shutdown: {e:?}"))?;
        assert!(!self.peer.run.join("daemon.sock").exists());
        Ok(())
    }
    async fn query(&self, query: QueryRequest) -> Test<QueryResponse> {
        let frame = ClientFrame::Query {
            request_id: request_id(),
            query,
        };
        let ServerFrame::QueryResult { result, .. } = Lane::Query
            .call(&self.peer, &frame)
            .await
            .map_err(|e| format!("RPC error: {:?}", e.code))?
        else {
            return Err("query mismatch".into());
        };
        Ok(result)
    }
    async fn command(&self, command: CommandRequest) -> Test<CommandResponse> {
        let frame = ClientFrame::Command {
            request_id: request_id(),
            command,
        };
        let ServerFrame::CommandAck { result, .. } =
            Lane::Command
                .call(&self.peer, &frame)
                .await
                .map_err(|e| format!("RPC error: {:?}", e.code))?
        else {
            return Err("command mismatch".into());
        };
        Ok(result)
    }
    async fn listen(
        &self,
        topic: StreamTopic,
        since: Option<SafeU64>,
    ) -> Test<(SubscriptionId, UnboundedReceiver<ServerFrame>)> {
        let (tx, rx) = unbounded_channel();
        let id = self
            .streams
            .subscribe(
                Arc::new(Source(self.peer.clone())),
                Arc::new(move |f| tx.send(f.clone()).map_err(|_| unavailable())),
                Some(topic),
                since,
                Some(uuid::Uuid::now_v7().to_string().into()),
            )
            .await
            .map_err(|e| format!("subscribe: {e:?}"))?;
        Ok((id, rx))
    }
    async fn load(&self, id: &SessionId) -> Test<CanonicalSessionSnapshot> {
        let QueryResponse::SessionLoaded { snapshot } = self
            .query(QueryRequest::LoadSession {
                session_id: id.clone(),
                since_seq: None,
                limit: None,
            })
            .await?
        else {
            return Err("load".into());
        };
        Ok(*snapshot)
    }
    async fn bots(&self) -> Test<Vec<Bot>> {
        let QueryResponse::BotList { bots } = self.query(QueryRequest::ListBots).await? else {
            return Err("bots".into());
        };
        Ok(bots)
    }
    async fn chat(&self, id: &SessionId, text: &str) -> Test<TurnId> {
        let CommandResponse::MessageAccepted {
            dispatched_turn_ids,
            ..
        } = self
            .command(CommandRequest::SendMessage {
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
            })
            .await?
        else {
            return Err("message".into());
        };
        assert_eq!(dispatched_turn_ids.len(), 1);
        Ok(dispatched_turn_ids[0].clone())
    }
}

async fn next(rx: &mut UnboundedReceiver<ServerFrame>) -> Test<ServerFrame> {
    timeout(wire::LIMIT, rx.recv())
        .await?
        .ok_or_else(|| "stream closed".into())
}

async fn turn(
    rx: &mut UnboundedReceiver<ServerFrame>,
    id: &SubscriptionId,
    turn: &TurnId,
    start: u64,
) -> Test<Vec<StreamDeltaEvent>> {
    let mut events = Vec::new();
    loop {
        let frame = next(rx).await?;
        let ServerFrame::StreamEvent {
            subscription_id,
            seq,
            payload: StreamPayload::SessionDelta { delta },
            ..
        } = frame
        else {
            return Err(format!("timeline: {frame:?}").into());
        };
        assert_eq!(&subscription_id, id);
        assert_eq!(seq.get(), start + events.len() as u64);
        if events.is_empty() {
            assert!(matches!(&delta,StreamDeltaEvent::TurnStarted{turn_id,..} if turn_id==turn));
        }
        let done = matches!(&delta,StreamDeltaEvent::TurnCompleted{turn_id,live_tok_per_sec,..} if turn_id==turn && *live_tok_per_sec>0.);
        events.push(delta);
        if done {
            return Ok(events);
        }
    }
}

#[tokio::test]
#[ignore = "requires a trusted W1W offline test daemon in HEX_TEST_DAEMON"]
async fn chat_replay_live_and_resync() -> Test {
    let home = tempfile::tempdir()?;
    let sample = Sample::start(home.path()).await?;
    let bot_id = sample
        .bots()
        .await?
        .first()
        .ok_or("no offline bot")?
        .bot_id
        .clone();
    let CommandResponse::SessionCreated { session } = sample
        .command(CommandRequest::CreateSession {
            target: SessionTarget::DirectBot { bot_id },
            workspace: WorkspaceScope::Unbound,
            title: None,
            is_instant: false,
        })
        .await?
    else {
        return Err("create".into());
    };
    let id = session.session_id;
    assert_eq!(sample.load(&id).await?.head_seq, SafeU64::ZERO);
    let topic = StreamTopic::SessionTimeline {
        session_id: id.clone(),
    };
    let (live, mut rx) = sample.listen(topic.clone(), None).await?;
    let first = sample.chat(&id, "desktop offline fixture").await?;
    let events = turn(&mut rx, &live, &first, 1).await?;
    assert!(events.iter().any(|e|matches!(e,StreamDeltaEvent::ToolEvent{receipt,..} if receipt.status==ToolExecutionStatus::Committed)));
    assert!(
        events.iter().any(
            |e| matches!(e,StreamDeltaEvent::TextDelta{delta,..} if delta.contains("Offline"))
        )
    );
    assert_eq!(sample.streams.unsubscribe(Some(live)).await, Ok(()));
    assert_eq!(sample.load(&id).await?.entries.len(), 2);
    let (replay, mut rx) = sample.listen(topic.clone(), None).await?;
    assert_eq!(turn(&mut rx, &replay, &first, 1).await?, events);
    let second = sample.chat(&id, "offline followup").await?;
    let more = turn(&mut rx, &replay, &second, events.len() as u64 + 1).await?;
    let (bad, mut gap) = sample.listen(topic.clone(), Some(SafeU64::MAX)).await?;
    let frame = next(&mut gap).await?;
    let ServerFrame::ResyncRequired {
        subscription_id,
        current_head_seq,
        ..
    } = frame
    else {
        return Err(format!("resync: {frame:?}").into());
    };
    assert_eq!(bad, subscription_id);
    assert_eq!(current_head_seq.get(), (events.len() + more.len()) as u64);
    let epoch = sample.peer.epoch;
    let info = sample.query(QueryRequest::ProtocolInfo).await?;
    let preview = sample.query(QueryRequest::CuaGlobalSnapshot).await;
    if let Ok(path) = std::env::var("HEX_WIRE_REPORT") {
        fs::write(
            path,
            format!(
                "pid={} {info:?} timeline={}+{} resync={current_head_seq} preview={preview:?}",
                sample.peer.pid,
                events.len(),
                more.len()
            ),
        )?;
    }
    sample.stop().await?;
    let restarted = Sample::start(home.path()).await?;
    assert_ne!(epoch, restarted.peer.epoch);
    assert_eq!(restarted.load(&id).await?.entries.len(), 4);
    let (fresh, mut rx) = restarted.listen(topic, None).await?;
    assert_eq!(turn(&mut rx, &fresh, &first, 1).await?, events);
    assert_eq!(
        turn(&mut rx, &fresh, &second, events.len() as u64 + 1).await?,
        more
    );
    restarted.stop().await
}

#[tokio::test]
#[ignore = "requires a trusted W1W offline test daemon in HEX_TEST_DAEMON"]
async fn group_draft_replay_edit_and_confirm_across_restart() -> Test {
    let home = tempfile::tempdir()?;
    let sample = Sample::start(home.path()).await?;
    let before = sample.bots().await?.len();
    let CommandResponse::ComposeDraftStarted { draft_id } = sample
        .command(CommandRequest::StartComposeDraft {
            request: ComposeDraftRequest {
                prompt: "Create an offline pair".into(),
                preferred_kind: Some(ComposeDraftKind::Group),
                workspace_scope_id: None,
                preferred_backend_id: None,
            },
        })
        .await?
    else {
        return Err("draft".into());
    };
    let (id, mut rx) = sample
        .listen(
            StreamTopic::ComposeDraft {
                draft_id: draft_id.clone(),
            },
            None,
        )
        .await?;
    let mut n = 0;
    let mut edited_draft = loop {
        let frame = next(&mut rx).await?;
        let ServerFrame::StreamEvent {
            subscription_id,
            seq,
            payload: StreamPayload::ComposeDraft { event },
            ..
        } = frame
        else {
            return Err(format!("draft: {frame:?}").into());
        };
        assert_eq!(subscription_id, id);
        n += 1;
        assert_eq!(seq.get(), n);
        match event {
            ComposeDraftStreamEvent::DraftReady { draft, .. } => break draft,
            ComposeDraftStreamEvent::DraftFailed { error, .. } => {
                return Err(format!("draft failed: {error:?}").into());
            }
            ComposeDraftStreamEvent::DraftDelta { .. } => {}
        }
    };
    assert!(n >= 2 && edited_draft.complete);
    assert!(sample.host.provider.is_none());
    assert_eq!(edited_draft.bots.len(), 2);
    edited_draft.bots[0].display_name = "Desktop edit".into();
    let confirm = CommandRequest::ConfirmComposeDraft {
        request: ConfirmDraftRequest {
            draft_id,
            edited_draft,
            start_session: true,
        },
    };
    let response = sample.command(confirm.clone()).await?;
    assert!(
        matches!(&response,CommandResponse::ComposeDraftConfirmed{created_bots,created_group:Some(_),started_session:Some(_)}
        if created_bots.len()==2 && created_bots[0].display_name=="Desktop edit")
    );
    sample.stop().await?;
    let restarted = Sample::start(home.path()).await?;
    // Explicit, already-confirmed idempotency check with a fresh request ID.
    assert_eq!(restarted.command(confirm).await?, response);
    assert_eq!(restarted.bots().await?.len(), before + 2);
    restarted.stop().await
}
