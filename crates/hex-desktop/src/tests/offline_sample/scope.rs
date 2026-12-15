//! Opt-in W1W-SCOPE sidecar. Never use a real account, model or workspace.
use super::*;
use crate::composer::{Member, Proposal, Provider};

async fn start(provider: Option<Provider>, home: &std::path::Path) -> Test<Sample> {
    let mut host = Host::new(
        home.canonicalize()?,
        PathBuf::from(std::env::var("HEX_TEST_DAEMON")?),
    );
    host.provider = provider;
    let peer = host
        .peer()
        .await
        .map_err(|e| format!("bootstrap: {:?}", e.code))?;
    Ok(Sample {
        host,
        peer,
        streams: Default::default(),
    })
}

async fn draft(s: &Sample, prompt: &str) -> Test<(DraftId, UnboundedReceiver<ServerFrame>)> {
    let CommandResponse::ComposeDraftStarted { draft_id } = s
        .command(CommandRequest::StartComposeDraft {
            request: ComposeDraftRequest {
                prompt: prompt.into(),
                preferred_kind: Some(ComposeDraftKind::Bot),
                workspace_scope_id: None,
                preferred_backend_id: None,
            },
        })
        .await?
    else {
        return Err("start".into());
    };
    let (_, rx) = s
        .listen(
            StreamTopic::ComposeDraft {
                draft_id: draft_id.clone(),
            },
            None,
        )
        .await?;
    Ok((draft_id, rx))
}

async fn event(rx: &mut UnboundedReceiver<ServerFrame>) -> Test<ComposeDraftStreamEvent> {
    let ServerFrame::StreamEvent {
        payload: StreamPayload::ComposeDraft { event },
        ..
    } = next(rx).await?
    else {
        return Err("compose stream".into());
    };
    Ok(event)
}
async fn ready(rx: &mut UnboundedReceiver<ServerFrame>) -> Test<AssemblyDraft> {
    loop {
        match event(rx).await? {
            ComposeDraftStreamEvent::DraftDelta { .. } => (),
            ComposeDraftStreamEvent::DraftReady { draft, .. } => return Ok(draft),
            ComposeDraftStreamEvent::DraftFailed { error, .. } => {
                return Err(format!("failed: {:?}", error.code).into());
            }
        }
    }
}

async fn cancel(s: &Sample, id: DraftId, rx: &mut UnboundedReceiver<ServerFrame>) -> Test {
    assert_eq!(
        s.command(CommandRequest::CancelComposerDraft {
            draft_id: id.clone()
        })
        .await?,
        CommandResponse::ComposerDraftCancelled {
            draft_id: id.clone()
        }
    );
    assert!(
        matches!(event(rx).await?,ComposeDraftStreamEvent::DraftFailed{draft_id,error,..} if draft_id==id && error.code==ErrorCode::UserCancelled)
    );
    assert!(
        timeout(Duration::from_millis(100), rx.recv())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires W1W-SCOPE daemon"]
async fn default_template_cancel_before_confirmation() -> Test {
    let home = tempfile::tempdir()?;
    let s = start(None, home.path()).await?;
    let (id, mut rx) = draft(&s, "Offline example").await?;
    let result = ready(&mut rx).await?;
    assert_eq!(result.draft_id, id);
    assert!(result.complete);
    cancel(&s, id, &mut rx).await?;
    s.stop().await
}

#[tokio::test]
#[ignore = "requires W1W-SCOPE daemon"]
async fn duplex_cancel_and_next_generation() -> Test {
    let home = tempfile::tempdir()?;
    let (tx, mut cancelled) = unbounded_channel();
    struct Cancel(tokio::sync::mpsc::UnboundedSender<()>);
    impl Drop for Cancel {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let provider: Provider = Arc::new(move |job, out| {
        let tx = tx.clone();
        Box::pin(async move {
            assert_eq!(job.kind, ComposeDraftKind::Bot);
            let waiting = job.prompt == "wait";
            let _cancel = waiting.then(|| Cancel(tx));
            let proposal = |complete| Proposal {
                complete,
                members: vec![Member {
                    name: "Local fixture".into(),
                    soul: "Synthetic".into(),
                }],
                rationale: "test only".into(),
                title: None,
            };
            let _ = out.send(proposal(false)).await;
            if waiting {
                std::future::pending::<()>().await;
            }
            if job.prompt == "oversize" {
                let mut large = proposal(true);
                large.rationale = "x".repeat(65536);
                let _ = out.send(large).await;
            } else {
                let _ = out.send(proposal(true)).await;
            }
        })
    });
    let s = start(Some(provider), home.path()).await?;
    let count = s.bots().await?.len();
    let (id, mut rx) = draft(&s, "wait").await?;
    assert!(matches!(
        event(&mut rx).await?,
        ComposeDraftStreamEvent::DraftDelta { .. }
    ));
    cancel(&s, id, &mut rx).await?;
    assert_eq!(timeout(wire::LIMIT, cancelled.recv()).await?, Some(()));
    let (next_id, mut second) = draft(&s, "finish").await?;
    let result = ready(&mut second).await?;
    assert_eq!(result.draft_id, next_id);
    assert_eq!(result.bots[0].display_name, "Local fixture");
    cancel(&s, next_id, &mut second).await?;
    let (_, mut bad) = draft(&s, "oversize").await?;
    assert!(matches!(
        event(&mut bad).await?,
        ComposeDraftStreamEvent::DraftDelta { .. }
    ));
    assert!(
        matches!(event(&mut bad).await?,ComposeDraftStreamEvent::DraftFailed{error,..} if error.code==ErrorCode::BackendUnavailable)
    );
    let (_, mut fallback) = draft(&s, "template").await?;
    assert!(ready(&mut fallback).await?.complete);
    assert_eq!(s.bots().await?.len(), count);
    s.stop().await
}

#[tokio::test]
#[ignore = "requires W1W-SCOPE daemon"]
async fn managed_extended_probe_and_session_switch() -> Test {
    let home = tempfile::tempdir()?;
    let dir = home.path().join(".volta/bin");
    fs::create_dir_all(&dir)?;
    fs::copy("/usr/bin/true", dir.join("devin"))?;
    let s = start(None, home.path()).await?;
    let CommandResponse::BackendsProbed { backends, .. } = s
        .command(CommandRequest::ProbeAllBackends {
            include_login_shell_path: true,
        })
        .await?
    else {
        return Err("probe".into());
    };
    let devin = backends
        .iter()
        .find(|b| b.display_name == "devin")
        .ok_or("no devin")?;
    assert!(matches!(
        devin.orthogonal.installation,
        InstallationState::Available { .. } | InstallationState::Ambiguous { .. }
    ));
    assert_ne!(devin.orthogonal.auth, AuthState::Authenticated);
    let a = d20::fixture(&s, &home.path().canonicalize()?, "one").await?;
    let b = d20::fixture(&s, &home.path().canonicalize()?, "two").await?;
    let bot_id = s.bots().await?.first().ok_or("bot")?.bot_id.clone();
    let CommandResponse::SessionCreated { session } = s
        .command(CommandRequest::CreateSession {
            title: None,
            target: SessionTarget::DirectBot { bot_id },
            workspace: a,
            is_instant: false,
        })
        .await?
    else {
        return Err("session".into());
    };
    let session_id = session.session_id;
    assert!(
        matches!(s.command(CommandRequest::SwitchWorkspace{session_id:session_id.clone(),workspace:b.clone()}).await?,
        CommandResponse::WorkspaceUpdated{session_id:id,workspace,..} if session_id==id && workspace.scope_id()==b.scope_id())
    );
    s.stop().await
}

#[tokio::test]
#[ignore = "requires trusted W1W-SCOPE daemon and macOS signed true"]
async fn private_pty_signed_noop_only() -> Test {
    let home = tempfile::tempdir()?;
    let dir = home.path().canonicalize()?.join(".local/bin");
    fs::create_dir_all(&dir)?;
    let path = dir.join("devin");
    fs::copy("/usr/bin/true", &path)?;
    let s = start(None, home.path()).await?;
    let QueryResponse::BackendList { backends } = s
        .query(QueryRequest::ListBackends { kind_filter: None })
        .await?
    else {
        return Err("backends".into());
    };
    let devin = backends
        .into_iter()
        .find(|b| b.display_name == "devin")
        .ok_or("profile")?;
    let id = devin.backend_id;
    // Do not start anything unless the daemon projects precisely our signed
    // system noop. Never resolve ambiguity by choosing the first candidate.
    if matches!(
        devin.orthogonal.installation,
        InstallationState::Ambiguous { .. }
    ) {
        s.command(CommandRequest::GuideBackend {
            backend_id: id.clone(),
            action: GuideAction::PinBinaryPath {
                binary_path: path.to_str().ok_or("path")?.into(),
            },
        })
        .await?;
    }
    let QueryResponse::BackendList { backends } = s
        .query(QueryRequest::ListBackends { kind_filter: None })
        .await?
    else {
        return Err("recheck".into());
    };
    let b = backends
        .into_iter()
        .find(|b| b.backend_id == id)
        .ok_or("profile")?;
    assert!(
        matches!(b.orthogonal.installation,InstallationState::Available{resolved_path:Some(ref p),..} if Some(p.as_str())==path.to_str())
    );
    assert!(fs::read(path)? == fs::read("/usr/bin/true")?);
    struct Drain;
    impl onboard::Consumer for Drain {
        async fn consume(self, guide: &mut onboard::Guide<'_>) -> Result<()> {
            loop {
                if matches!(guide.read().await?, onboard::Read::Eof) {
                    return Ok(());
                }
            }
        }
    }
    for _ in 0..2 {
        timeout(
            Duration::from_secs(12),
            onboard::login(s.peer.clone(), id.clone(), Drain),
        )
        .await?
        .map_err(|e| format!("native noop guide: {:?}", e.code))?;
    }
    s.stop().await
}
