//! Real daemon, isolated HOME, no UI or system shortcut registration.
use super::*;
use sha2::Digest;
use std::{io::Write, path::Path};

// Test-owned non-Git directories only. Echo checks demonstrate partition
// routing, not trusted directory selection or authorization.
fn fixture(root: &Path, name: &str) -> Test<WorkspaceScope> {
    let dir = root.join(name);
    fs::create_dir(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let canonical = dir.canonicalize()?;
    assert_eq!(canonical, dir);
    assert!(!canonical.ancestors().any(|p| p.join(".git").exists()));
    let mut hash = String::with_capacity(64);
    for byte in Sha256::digest(canonical.as_os_str().as_encoded_bytes()) {
        use std::fmt::Write;
        write!(&mut hash, "{byte:02x}")?;
    }
    Ok(WorkspaceScope::Directory {
        scope_id: format!("dir-{hash}").into(),
        dir_hash: hash.into(),
        display_name: name.into(),
    })
}
async fn logged_turn(s: &Sample, bot_id: &BotId, workspace: WorkspaceScope) -> Test<SessionId> {
    let CommandResponse::SessionCreated { session } = s
        .command(CommandRequest::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: workspace.clone(),
            title: None,
        })
        .await?
    else {
        return Err("session".into());
    };
    assert_eq!(session.workspace.scope_id(), workspace.scope_id());
    let sid = session.session_id;
    let (id, mut rx) = s
        .listen(
            StreamTopic::SessionTimeline {
                session_id: sid.clone(),
            },
            None,
        )
        .await?;
    let sent = s.chat(&sid, "isolated offline diagnostics").await?;
    turn(&mut rx, &id, &sent, 1).await?;
    assert_eq!(s.streams.unsubscribe(Some(id)).await, Ok(()));
    Ok(sid)
}

fn partition<'a>(status: &'a DebugLogStatus, scope: &WorkspaceScope) -> Test<&'a WorkspaceScopeId> {
    let usage = status
        .workspaces
        .iter()
        .find(|w| Some(&w.workspace_scope_id) == scope.scope_id())
        .ok_or_else(|| format!("missing {scope:?} in {status:?}"))?;
    assert!(usage.bytes.get() > 0 && usage.file_count > 0);
    Ok(&usage.workspace_scope_id)
}

async fn status(s: &Sample) -> Test<DebugLogStatus> {
    let QueryResponse::DebugLogStatus { status } = s.query(QueryRequest::DebugLogStatus).await?
    else {
        return Err("DebugLogStatus".into());
    };
    Ok(status)
}

async fn toggle(s: &Sample, enabled: bool) -> Test {
    assert_eq!(
        s.command(CommandRequest::SetDebugLogging { enabled })
            .await?,
        CommandResponse::DebugLoggingUpdated { enabled }
    );
    assert_eq!(status(s).await?.enabled, enabled);
    Ok(())
}

async fn exercise(s: &Sample, home: &std::path::Path, report: &mut impl Write) -> Test {
    let (id, mut rx) = s.listen(StreamTopic::CuaGlobalStatus, None).await?;
    let first = next(&mut rx).await?;
    writeln!(
        report,
        "pid={} epoch={} {first:?}",
        s.peer.pid, s.peer.epoch
    )?;
    assert!(
        matches!(first,ServerFrame::StreamEvent{subscription_id,daemon_instance_epoch,payload:StreamPayload::CuaGlobalStatus{snapshot},..}
        if subscription_id==id && daemon_instance_epoch==s.peer.epoch && snapshot.instance_epoch==s.peer.epoch && snapshot.active_run_count==0 && snapshot.active_runs.is_empty())
    );
    let stop = s
        .command(CommandRequest::EmergencyStopCua { session_id: None })
        .await?;
    writeln!(report, "idle {stop:?}")?;
    assert!(
        matches!(stop,CommandResponse::CuaEmergencyStopped{ack} if ack.outcome==CuaStopOutcome::Rejected && ack.affected_run_count==0)
    );
    assert_eq!(s.streams.unsubscribe(Some(id)).await, Ok(()));
    let initial = status(s).await?;
    writeln!(report, "initial {initial:?}")?;
    assert!(!initial.enabled && initial.total_bytes.get() == 0);
    toggle(s, true).await?;
    let bot_id = s.bots().await?.first().ok_or("offline bot")?.bot_id.clone();
    let a = fixture(home, "partition-a")?;
    let b = fixture(home, "partition-b")?;
    assert_ne!(a.scope_id(), b.scope_id());
    let global_sid = logged_turn(s, &bot_id, WorkspaceScope::Unbound).await?;
    let a_sid = logged_turn(s, &bot_id, a.clone()).await?;
    let b_sid = logged_turn(s, &bot_id, b.clone()).await?;
    writeln!(report, "enabled {:?}", status(s).await?)?;
    toggle(s, false).await?;
    let frozen = status(s).await?;
    writeln!(report, "disabled {frozen:?}")?;
    assert!(frozen.global_bytes.get() > 0);
    let _ = s.bots().await?;
    assert_eq!(status(s).await?, frozen);
    assert_eq!(frozen.workspaces.len(), 2);
    let a_id = partition(&frozen, &a)?;
    let b_id = partition(&frozen, &b)?;
    let logs = home.join(".hexagon/v2/logs");
    assert_eq!(logs.canonicalize()?, logs);
    for (scope, sid, other) in [(a_id, &a_sid, &b_sid), (b_id, &b_sid, &a_sid)] {
        let path = logs.join("workspaces").join(scope.as_str());
        assert_eq!(path.canonicalize()?, path);
        let bundle = s
            .command(CommandRequest::ExportDebugBundle {
                workspace_scope_id: Some(scope.clone()),
            })
            .await?;
        writeln!(report, "export {scope} {bundle:?}")?;
        let CommandResponse::DebugBundleExported {
            archive_path,
            bytes,
            redacted,
        } = bundle
        else {
            return Err("export".into());
        };
        let path = PathBuf::from(archive_path);
        assert!(path.is_absolute() && path.starts_with(home.join(".hexagon/v2/exports")));
        assert_eq!(path.canonicalize()?, path);
        assert!(redacted && bytes.get() > 0);
        let data = fs::read_to_string(path)?;
        assert_eq!(data.len() as u64, bytes.get());
        assert!(data.contains(sid.as_str()));
        assert!(!data.contains(other.as_str()) && !data.contains(global_sid.as_str()));
    }
    let clear_a = s
        .command(CommandRequest::ClearDebugLogs {
            workspace_scope_id: Some(a_id.clone()),
        })
        .await?;
    let remaining = status(s).await?;
    writeln!(report, "clear A {clear_a:?} remaining {remaining:?}")?;
    assert!(
        matches!(clear_a,CommandResponse::DebugLogsCleared{freed_bytes} if freed_bytes.get()>0)
    );
    assert_eq!(remaining.workspaces.len(), 1);
    assert_eq!(partition(&remaining, &b)?, b_id);
    assert!(remaining.global_bytes.get() > 0);
    assert_eq!(remaining.global_bytes, frozen.global_bytes);
    assert_eq!(
        remaining.workspaces[0],
        *frozen
            .workspaces
            .iter()
            .find(|w| &w.workspace_scope_id == b_id)
            .ok_or("B missing")?
    );
    let cleared = s
        .command(CommandRequest::ClearDebugLogs {
            workspace_scope_id: None,
        })
        .await?;
    writeln!(report, "clear {cleared:?}")?;
    assert!(
        matches!(cleared,CommandResponse::DebugLogsCleared{freed_bytes} if freed_bytes.get()>0)
    );
    let empty = status(s).await?;
    assert_eq!(empty.total_bytes, SafeU64::ZERO);
    assert!(empty.workspaces.is_empty());
    assert!(Arc::ptr_eq(
        &s.peer,
        &s.host.current().map_err(|_| "lost generation")?
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "requires a trusted W1W offline binary in HEX_TEST_DAEMON"]
async fn full_host_idle_and_d20() -> Test {
    let home = tempfile::tempdir()?;
    let root = home.path().canonicalize()?;
    let host = Host::new(
        root.clone(),
        PathBuf::from(std::env::var("HEX_TEST_DAEMON")?),
    );
    let peer = host.peer().await.map_err(|e| format!("bootstrap: {e:?}"))?;
    assert_eq!(peer.run, root.join(".hexagon/v2/run"));
    let s = Sample {
        host,
        peer,
        streams: Default::default(),
    };
    let mut report = Vec::new();
    let outcome = exercise(&s, &root, &mut report).await;
    let stopped = s.stop().await;
    if let Ok(path) = std::env::var("HEX_D20_REPORT") {
        fs::write(path, report)?;
    }
    outcome?;
    stopped
}
