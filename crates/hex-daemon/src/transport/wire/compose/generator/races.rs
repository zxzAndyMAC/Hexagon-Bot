//! Rendezvous at the scheduling boundary only. All assertions use the
//! authenticated socket, durable stream, and the host's end of a real pair.
use super::*;
use crate::{
    auth::AppKey,
    transport::{Client, Reply, Request, recv, serve_with_composer},
};
use std::sync::mpsc::{self, Receiver, SyncSender};

struct Pause {
    label: String,
    entered: SyncSender<()>,
    resume: Receiver<()>,
}
static PAUSES: Mutex<Vec<Pause>> = Mutex::new(Vec::new());
pub(super) fn dequeued(label: &str) {
    let pause = {
        let mut pauses = PAUSES.lock().unwrap_or_else(|e| e.into_inner());
        pauses
            .iter()
            .position(|p| p.label == label)
            .map(|i| pauses.swap_remove(i))
    };
    if let Some(p) = pause {
        let _ = p.entered.send(());
        let _ = p.resume.recv_timeout(Duration::from_secs(4));
    }
}

type Test<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
fn command(c: &mut Client, command: C) -> Test<A> {
    let result = c.ping(ClientFrame::Command {
        request_id: fresh().into(),
        command,
    })?;
    match result {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        _ => Err("command".into()),
    }
}
fn start(c: &mut Client, label: &str, scope: Option<WorkspaceScopeId>) -> Test<DraftId> {
    let A::ComposeDraftStarted { draft_id } = command(
        c,
        C::StartComposeDraft {
            request: ComposeDraftRequest {
                prompt: label.into(),
                preferred_kind: Some(ComposeDraftKind::Bot),
                workspace_scope_id: scope,
                preferred_backend_id: None,
            },
        },
    )?
    else {
        return Err("start".into());
    };
    Ok(draft_id)
}
// Use a dedicated authenticated control connection so early assertion
// failures and half-read application frames cannot prevent shutdown.
struct TestServer {
    host: UnixStream,
    control: Option<Client>,
    finished: Receiver<Result<()>>,
}
impl TestServer {
    fn stop(&mut self) -> Test {
        if let Some(mut client) = self.control.take() {
            let reply = client.request(&Request::Shutdown)?;
            if !matches!(reply, Reply::Ok) {
                return Err("shutdown rejected".into());
            }
        }
        self.finished.recv_timeout(Duration::from_secs(4))??;
        Ok(())
    }
}
impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = self.host.shutdown(std::net::Shutdown::Both);
        if self.control.is_some() {
            let _ = self.stop();
        }
    }
}
fn boot(tmp: &tempfile::TempDir, unconfirmed: bool) -> Test<(TestServer, Client, Client)> {
    let root = tmp.path().join("run");
    let path = root.join("daemon.sock");
    let (mut host, child) = UnixStream::pair()?;
    host.set_read_timeout(Some(Duration::from_secs(3)))?;
    send(&mut host, &serde_json::json!({"type":"ready","version":1}))?;
    let (finished, done) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let result = if unconfirmed {
            crate::transport::serve_configured(
                &root,
                [42; 32],
                None,
                Box::new(crate::platform::Protected),
                || false,
                Default::default(),
                Some(crate::transport::LiveSource::Socket(child)),
            )
        } else {
            serve_with_composer(&root, [42; 32], child)
        };
        let _ = finished.send(result);
    });
    let key = AppKey::new([42; 32]);
    let deadline = Instant::now() + Duration::from_secs(4);
    let control = loop {
        match Client::connect(&path, &key) {
            Ok(c) => break c,
            Err(_) if Instant::now() < deadline => thread::yield_now(),
            Err(e) => return Err(e.into()),
        }
    };
    let server = TestServer {
        host,
        control: Some(control),
        finished: done,
    };
    Ok((
        server,
        Client::connect(&path, &key)?,
        Client::connect(&path, &key)?,
    ))
}

#[test]
fn unconfirmed_pty_drain_still_interrupts_active_composer() -> Test {
    let tmp = tempfile::tempdir_in("/tmp")?;
    let (mut server, mut c, mut other) = boot(&tmp, true)?;
    let A::WorkspaceBound { scope } = command(
        &mut c,
        C::BindWorkspacePath {
            raw_path: tmp.path().to_str().ok_or("path")?.into(),
        },
    )?
    else {
        return Err("scope".into());
    };
    let scope = scope.scope_id().ok_or("scope")?.clone();
    command(
        &mut c,
        C::StartPtySession {
            session_id: None,
            workspace_scope_id: Some(scope.clone()),
            dimensions: PtyDimensions { cols: 80, rows: 24 },
            initial_label: None,
        },
    )?;
    let id = start(&mut c, "active before unbind", Some(scope.clone()))?;
    let request: serde_json::Value = recv(&mut server.host)?;
    assert_eq!(request["draft_id"], id.as_str());
    let result = other.ping(ClientFrame::Command {
        request_id: fresh().into(),
        command: C::UnbindWorkspace {
            workspace_scope_id: scope,
        },
    })?;
    let cancel: serde_json::Value = recv(&mut server.host)?;
    assert_eq!(cancel, serde_json::json!({"type":"cancel","draft_id":id}));
    send(
        &mut server.host,
        &serde_json::json!({"type":"cancelled","draft_id":id}),
    )?;
    assert!(
        matches!(result,ServerFrame::Error{error,..} if error.code==ErrorCode::UnknownSideEffectInFlight)
    );
    server.stop()
}

fn race(unbind: bool) -> Test {
    let tmp = tempfile::tempdir_in("/tmp")?;
    let (mut server, mut c, mut other) = boot(&tmp, false)?;
    let label = if unbind {
        "work proposal"
    } else {
        "personal proposal"
    };
    let (entered, waiting) = mpsc::sync_channel(1);
    let (release, resume) = mpsc::sync_channel(1);
    PAUSES.lock().map_err(|_| "pause")?.push(Pause {
        label: label.into(),
        entered,
        resume,
    });
    let A::WorkspaceBound { scope } = command(
        &mut c,
        C::BindWorkspacePath {
            raw_path: tmp.path().to_str().ok_or("path")?.into(),
        },
    )?
    else {
        return Err("scope".into());
    };
    let scope = scope.scope_id().ok_or("scope")?.clone();
    let id = start(&mut c, label, Some(scope.clone()))?;
    waiting.recv_timeout(Duration::from_secs(3))?;
    let cancel = |id: &DraftId| C::CancelComposerDraft {
        draft_id: id.clone(),
    };
    let revoke = || C::UnbindWorkspace {
        workspace_scope_id: scope.clone(),
    };
    let ack = command(&mut other, if unbind { revoke() } else { cancel(&id) })?;
    assert_eq!(
        ack,
        if unbind {
            A::WorkspaceUnbound {
                workspace_scope_id: scope.clone(),
            }
        } else {
            A::ComposerDraftCancelled {
                draft_id: id.clone(),
            }
        }
    );
    release.send(())?;
    let next = start(&mut c, "next proposal", None)?;
    let first: serde_json::Value = recv(&mut server.host)?;
    let subscribe = |since_seq| ClientFrame::Subscribe {
        subscription_id: fresh().into(),
        topic: StreamTopic::ComposeDraft {
            draft_id: id.clone(),
        },
        since_seq,
    };
    let head = other.ping(subscribe(Some(SafeU64::MAX)))?;
    let replay = other.ping(subscribe(None))?;
    server.stop()?;
    assert_eq!(
        first["draft_id"],
        next.as_str(),
        "revoked prompt must never reach host"
    );
    assert_eq!(first["prompt"], "next proposal");
    assert!(
        matches!(head,ServerFrame::ResyncRequired{current_head_seq,..} if current_head_seq.get()==1)
    );
    assert!(matches!(replay,ServerFrame::StreamEvent{
        seq:outer,payload:StreamPayload::ComposeDraft{
            event:ComposeDraftStreamEvent::DraftFailed{draft_id,seq,error}
        },..
    } if outer==seq && seq.get()==1 && draft_id==id && error.code==ErrorCode::UserCancelled));
    Ok(())
}
#[test]
fn cancel_before_delivery() -> Test {
    race(false)
}
#[test]
fn unbind_before_delivery() -> Test {
    race(true)
}
