use super::*;
use std::{
    sync::mpsc,
    task::{Context, Wake, Waker},
    thread,
};
use tokio::sync::oneshot;

#[derive(Clone, Copy)]
enum End {
    Cancel,
    Deadline,
    Drop,
    DropReady,
    SpawnFailure,
}

struct Ready(Notify);
impl Wake for Ready {
    fn wake(self: Arc<Self>) {
        self.0.notify_one();
    }
}

async fn heartbeat(ready: oneshot::Receiver<thread::ThreadId>) -> Check {
    assert_ne!(ready.await?, thread::current().id());
    let beat = tokio::spawn(async {
        tokio::time::sleep(Duration::from_millis(1)).await;
        thread::current().id()
    });
    assert_eq!(beat.await?, thread::current().id());
    Ok(())
}

fn policies() -> std::io::Result<usize> {
    let files = env::temp_dir()
        .read_dir()?
        .collect::<std::io::Result<Vec<_>>>()?;
    Ok(files
        .iter()
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "toml"))
        .count())
}

fn stalled(home: &Path, wire: CliVersion, end: End) -> Check {
    let mut case = stream(wire)?;
    let (entered, ready) = oneshot::channel();
    let (release, wait) = mpsc::sync_channel(1);
    let Some(Transport::Native(installation)) = &mut case.host.transport else {
        return Err(Denied.into());
    };
    installation.before_ready = Some(Box::new(move || {
        let _ = entered.send(thread::current().id());
        let _ = wait.recv_timeout(Duration::from_secs(5));
    }));
    if matches!(end, End::Deadline) {
        case.spec.deadline_ms = 750;
    }
    let turn = case.lane.open_live(
        &mut case.host,
        &*case.driver,
        case.spec,
        case.attribution,
        case.cancel.clone(),
    )?;
    let mut observed = Observation::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut run = Box::pin(turn.run(&mut observed));
        tokio::select! {
            result = heartbeat(ready) => result?,
            _ = &mut run => return Err(Unavailable.into()),
        }
        assert_eq!(policies()?, usize::from(wire == GeminiStreamV1));
        match end {
            End::Cancel => {
                case.cancel.cancel();
                assert_eq!(run.await?, Stop::Cancelled);
            }
            End::Deadline => assert_eq!(run.await, Err(AgentError::Timeout)),
            End::Drop => drop(run),
            End::DropReady => {
                // Observe the completion wake without consuming the prepared command.
                let ready = Arc::new(Ready(Notify::new()));
                let waker = Waker::from(ready.clone());
                assert!(
                    run.as_mut()
                        .poll(&mut Context::from_waker(&waker))
                        .is_pending()
                );
                release.try_send(())?;
                timeout(Duration::from_secs(2), ready.0.notified()).await?;
                drop(run);
            }
            End::SpawnFailure => {
                let name = if wire == ClaudeStreamV1 {
                    "claude"
                } else {
                    "gemini"
                };
                fs::remove_file(home.join(".local/bin").join(name))?;
                release.try_send(())?;
                assert_eq!(run.await, Err(Unavailable));
            }
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    drop(runtime);
    if matches!(end, End::Cancel | End::Deadline | End::Drop) {
        // The future and its caller's runtime have gone away before preparation returns.
        release.try_send(())?;
    }
    drop(on_worker(native::reserve_all(), Denied, Unavailable)?);
    assert!(!observed.prompted);
    assert!(case.cancel.group_exit().is_none());
    assert!(!home.join("started").try_exists()?);
    assert_eq!(policies()?, 0);
    Ok(())
}

#[test]
fn cancel_while_preparing_never_starts() -> Check {
    isolated(|home, wire| stalled(home, wire, End::Cancel))
}

#[test]
fn deadline_while_preparing_never_starts() -> Check {
    isolated(|home, wire| stalled(home, wire, End::Deadline))
}

#[test]
fn dropped_run_while_preparing_never_starts() -> Check {
    isolated(|home, wire| stalled(home, wire, End::Drop))
}

#[test]
fn completed_but_unconsumed_command_releases_policy() -> Check {
    isolated(|home, wire| stalled(home, wire, End::DropReady))
}

#[test]
fn saturated_pool_rejects_without_queueing() -> Check {
    isolated(|home, wire| {
        let _held = on_worker(native::reserve_all(), Denied, Unavailable)?;
        rejected(run(stream(wire)?)?, Unavailable)?;
        assert!(!home.join("started").try_exists()?);
        Ok(())
    })
}

#[test]
fn failed_spawn_releases_prepared_policy() -> Check {
    isolated(|home, wire| stalled(home, wire, End::SpawnFailure))
}
