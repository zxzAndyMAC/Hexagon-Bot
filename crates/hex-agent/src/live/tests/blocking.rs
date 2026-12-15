use super::*;
use nix::{
    errno::Errno,
    sys::signal::killpg,
    unistd::{Pid, getpgid},
};
use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpListener as Listener, TcpStream},
    sync::mpsc::{self, Receiver},
    thread,
};

const WAIT: Duration = Duration::from_secs(2);
const END: &str = "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":13,\"output_tokens\":4,\"output_tokens_details\":{\"reasoning_tokens\":1}}}}\n\n";

struct Worker<T> {
    cancel: TurnCancel,
    events: Receiver<Payload>,
    done: Receiver<()>,
    handle: thread::JoinHandle<T>,
}
impl<T: Send + 'static> Worker<T> {
    fn start(mut case: Case, work: impl FnOnce(Case) -> T + Send + 'static) -> Self {
        let cancel = case.cancel.clone();
        let (tx, events) = mpsc::channel();
        case.host.committed = Some(tx);
        let (finished, done) = mpsc::channel();
        let handle = thread::spawn(move || {
            let outcome = work(case);
            let _ = finished.send(());
            outcome
        });
        Self {
            cancel,
            events,
            done,
            handle,
        }
    }
    fn join(self) -> Result<T> {
        self.done
            .recv_timeout(WAIT)
            .map_err(|_| AgentError::Timeout)?;
        self.handle.join().map_err(|_| Unavailable)
    }
}

pub(super) fn run(mut case: Case) -> Result<Outcome> {
    let mut observation = Observation::default();
    let result = case
        .lane
        .open_live(
            &mut case.host,
            &*case.driver,
            case.spec,
            case.attribution,
            case.cancel.clone(),
        )?
        .run_blocking(&mut observation);
    Ok(Outcome {
        lane: case.lane,
        host: case.host,
        observation,
        result,
        cancel: case.cancel,
    })
}

fn loopback() -> Result<(Case, Listener)> {
    let api = Api::OpenAiResponses;
    let listener = Listener::bind("127.0.0.1:0").map_err(|_| Unavailable)?;
    listener.set_nonblocking(true).map_err(|_| Unavailable)?;
    let binding = HttpBinding::loopback(api, listener.local_addr().map_err(|_| Unavailable)?)?;
    Ok((
        setup(Transport::Http(binding), http(api, "test"), false, false)?,
        listener,
    ))
}

fn connect(listener: &Listener) -> std::io::Result<TcpStream> {
    let until = Instant::now() + WAIT;
    let socket = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < until => {
                thread::sleep(Duration::from_millis(2))
            }
            Err(e) => return Err(e),
        }
    };
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(WAIT))?;
    socket.set_write_timeout(Some(WAIT))?;
    Ok(socket)
}

fn peer(listener: &Listener) -> std::io::Result<TcpStream> {
    let mut socket = connect(listener)?;
    let mut body = Vec::new();
    while !body.ends_with(b"}") {
        let mut buf = [0; 4096];
        let n = socket.read(&mut buf)?;
        assert!(n > 0 && body.len() < 16384);
        body.extend_from_slice(&buf[..n]);
    }
    let text = String::from_utf8_lossy(&body);
    assert!(text.starts_with("POST ") && !text.contains("\"tools\":"));
    Ok(socket)
}
fn disconnected(mut s: TcpStream) -> Check {
    match s.read(&mut [0u8]) {
        Ok(0) => Ok(()),
        Err(e) if e.kind() == ErrorKind::ConnectionReset => Ok(()),
        _ => Err(AgentError::Timeout.into()),
    }
}
fn cancelled(host: &Host) {
    let terminals: Vec<_> = host
        .events
        .iter()
        .filter_map(|p| {
            if let Payload::Terminal(stop) = p {
                Some(stop.clone())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(terminals, [Stop::Cancelled]);
}

#[test]
fn commits_text_before_server_releases_usage_and_terminal() -> Check {
    let (case, listener) = loopback()?;
    let worker = Worker::start(case, run);
    let mut s = peer(&listener)?;
    write!(s, "{HEAD}{TEXT}")?;
    assert!(
        matches!(worker.events.recv_timeout(WAIT)?, Payload::Delta(_, text) if text == "hello")
    );
    assert!(!worker.handle.is_finished());
    write!(s, "{END}")?;
    assert!(
        matches!(worker.events.recv_timeout(WAIT)?, Payload::Usage { counts, .. } if counts.output == Some(4))
    );
    assert_eq!(
        worker.events.recv_timeout(WAIT)?,
        Payload::Terminal(Stop::Completed)
    );
    let out = worker.join()??;
    assert_eq!(out.result?, Stop::Completed);
    assert_eq!(out.host.billable, (13, 4));
    assert_eq!(out.lane.state().emitted_visible_text(), "hello");
    disconnected(s)
}

#[test]
fn cancel_interrupts_stalled_tls_connection() -> Check {
    let (mut case, listener) = loopback()?;
    case.host.transport = Some(Transport::Http(HttpBinding::https(
        Api::OpenAiResponses,
        &format!("https://{}/", listener.local_addr()?),
        "fixture-only-canary".into(),
    )?));
    let worker = Worker::start(case, run);
    let mut socket = connect(&listener)?;
    // Wait for the TLS ClientHello, never answer it.
    let mut record = [0; 5];
    socket.read_exact(&mut record)?;
    assert_eq!(record[0], 22);
    let len = u16::from_be_bytes([record[3], record[4]]);
    socket.read_exact(&mut vec![0; usize::from(len)])?;
    worker.cancel.cancel();
    let out = worker.join()??;
    assert_eq!(out.result?, Stop::Cancelled);
    assert_eq!(out.observation.status, None);
    cancelled(&out.host);
    disconnected(socket)
}

#[test]
fn cancels_during_headers_first_frame_and_silent_stream() -> Check {
    for stage in 0..3 {
        let (case, listener) = loopback()?;
        let worker = Worker::start(case, run);
        let mut s = peer(&listener)?;
        if stage > 0 {
            write!(s, "{HEAD}")?;
        }
        if stage == 2 {
            write!(s, "{TEXT}")?;
            assert!(matches!(
                worker.events.recv_timeout(WAIT)?,
                Payload::Delta(..)
            ));
        }
        worker.cancel.cancel();
        worker.cancel.cancel();
        let out = worker.join()??;
        assert_eq!(out.result?, Stop::Cancelled);
        assert!(out.observation.submitted);
        cancelled(&out.host);
        assert!(out.lane.state().pending_target_slot().is_none());
        disconnected(s)?;
    }
    Ok(())
}

#[test]
fn committed_terminal_wins_over_late_cancel_during_native_drain() -> Check {
    let case = process(
        r#"cat >/dev/null
sleep 30 &
echo '{"type":"turn.completed"}'
wait"#,
        false,
    )?;
    let worker = Worker::start(case, run);
    assert_eq!(
        worker.events.recv_timeout(WAIT)?,
        Payload::Terminal(Stop::Completed)
    );
    worker.cancel.cancel();
    let out = worker.join()??;
    assert_eq!(out.result?, Stop::Completed);
    assert_eq!(out.host.events, [Payload::Terminal(Stop::Completed)]);
    clean(&out.cancel)
}

#[test]
fn composer_requires_readonly_workspace_and_clean_native_exit() -> Check {
    for writable in [true, false] {
        let mut case = process(
            r#"cat >/dev/null
printf '%s\n' '{"type":"item.completed","item":{"id":"a","type":"agent_message","text":"{\"members\":[{\"name\":\"Editor\",\"soul\":\"Review\"}],\"rationale\":\"Simple\"}"}}'
echo '{"type":"turn.completed"}'
exit 1"#,
            false,
        )?;
        prepare(&mut case, DraftKind::Bot);
        let cancel = case.cancel.clone();
        if !writable {
            readonly(&case)?;
        }
        let (result, _, observed) = compose(case, DraftKind::Bot, DraftBackend::Codex);
        if writable {
            assert!(matches!(result, Err(Denied)));
            assert!(!observed.prompted && cancel.group_exit().is_none());
        } else {
            assert!(matches!(result, Err(Unavailable)));
            clean(&cancel)?;
            assert_eq!(cancel.group_exit().and_then(|e| e.code), Some(1));
        }
    }
    Ok(())
}

#[test]
fn composer_acp_context_usage_is_not_token_billing() -> Check {
    let mut case = process(
        r#"
read -r init || exit 1
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
read -r new || exit 1
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}'
read -r prompt || exit 1
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"usage_update","used":99}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"{\"members\":[{\"name\":\"Editor\",\"soul\":\"Review\"}],\"rationale\":\"Simple\"}"}}}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
"#,
        true,
    )?;
    prepare(&mut case, DraftKind::Bot);
    readonly(&case)?;
    let cancel = case.cancel.clone();
    let (result, host, observed) = Worker::start(case, |case| {
        compose(case, DraftKind::Bot, DraftBackend::Agy)
    })
    .join()?;
    let DraftOutcome::Ready(draft) = result? else {
        return Err(Denied.into());
    };
    assert!(observed.prompted && draft.usage.is_none());
    assert_eq!(draft.source, DraftSource::Fixture);
    assert_eq!(host.billable, (0, 0));
    assert!(host.events.contains(&Payload::ContextUsed(99)));
    clean(&cancel)
}

const BOT: &str = r#"{"members":[{"name":"Editor","soul":"Review drafts"}],"rationale":"Simple"}"#;
const TEAM: &str = r#"{"title":"Team","members":[{"name":"One","soul":"Write"},{"name":"Two","soul":"Review"}],"rationale":"Two roles"}"#;

fn prepare(case: &mut Case, kind: DraftKind) {
    let prompt = &mut case.spec.prompt;
    prompt.goal = "Help me review a draft".into();
    prompt.constraints = vec![kind.instruction().into()];
    prompt.manifest.content_digest = prompt.compute_content_digest();
}
pub(super) fn readonly(case: &Case) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(case.host.dir.path(), std::fs::Permissions::from_mode(0o500))
}
type DraftResult = (Result<DraftOutcome>, Host, Observation);
fn compose(mut case: Case, kind: DraftKind, backend: DraftBackend) -> DraftResult {
    let request = DraftRequest {
        kind,
        backend,
        spec: case.spec,
        attribution: case.attribution,
    };
    let mut observed = Observation::default();
    let outcome = compose_blocking(
        case.lane,
        &mut case.host,
        request,
        case.cancel,
        &mut observed,
    );
    (outcome, case.host, observed)
}
fn direct(api: Api) -> DraftBackend {
    DraftBackend::Direct {
        api,
        model: "test".into(),
        max_tokens: 512,
    }
}
fn draft_worker(mut case: Case, kind: DraftKind, api: Api) -> Worker<DraftResult> {
    prepare(&mut case, kind);
    Worker::start(case, move |case| compose(case, kind, direct(api)))
}
fn delta(s: &str) -> String {
    format!(
        "data: {}\n\n",
        json!({"type":"response.output_text.delta","item_id":"d","delta":s})
    )
}

#[test]
fn composer_validates_group_and_deduplicates_snapshot_with_exact_counts() -> Check {
    let (case, listener) = loopback()?;
    let worker = draft_worker(case, DraftKind::Group, Api::OpenAiResponses);
    let mut s = peer(&listener)?;
    let start = delta(&TEAM[..10]);
    let snapshot = json!({"type":"response.output_text.done","item_id":"d","text":TEAM});
    write!(s, "{HEAD}{start}data: {snapshot}\n\n{END}")?;
    let (result, host, observed) = worker.join()?;
    let DraftOutcome::Ready(draft) = result? else {
        return Err(Denied.into());
    };
    assert_eq!(draft.kind, DraftKind::Group);
    assert_eq!(draft.proposal.title.as_deref(), Some("Team"));
    assert_eq!(draft.proposal.members.len(), 2);
    assert_eq!(draft.proposal.members[1].soul, "Review");
    assert_eq!(draft.proposal.rationale, "Two roles");
    assert_eq!(draft.source, DraftSource::Fixture);
    assert_eq!(draft.requested_model.as_deref(), Some("test"));
    assert_eq!(draft.request_id, c::RequestId::from_uuid(uid(10)));
    let counts = draft.usage.ok_or(Denied)?;
    assert_eq!(
        (counts.input, counts.output, counts.reasoning),
        (Some(13), Some(4), Some(1))
    );
    assert_eq!(counts.cache_read, None);
    assert_eq!(host.billable, (13, 4));
    assert_eq!(observed.status, Some(200));
    assert!(matches!(
        host.events.as_slice(),
        [Payload::Usage { .. }, Payload::Terminal(Stop::Completed)]
    ));
    disconnected(s)
}

#[test]
fn composer_cancel_before_request_first_frame_and_mid_json_never_exposes_partial() -> Check {
    let (case, listener) = loopback()?;
    case.cancel.cancel();
    let (result, host, observed) =
        draft_worker(case, DraftKind::Bot, Api::OpenAiResponses).join()?;
    assert!(matches!(result?, DraftOutcome::Stopped(Stop::Cancelled)));
    assert!(!observed.submitted && host.claimed.is_none());
    assert!(matches!(listener.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
    for partial in [false, true] {
        let (mut case, listener) = loopback()?;
        let api = Api::OpenAiChat;
        case.host.transport = Some(Transport::Http(HttpBinding::loopback(
            api,
            listener.local_addr()?,
        )?));
        let worker = draft_worker(case, DraftKind::Bot, api);
        let mut s = peer(&listener)?;
        write!(s, "{HEAD}")?;
        if partial {
            let text = json!({"choices":[{"index":0,"delta":{"content":&BOT[..12]}}]});
            // A subsequent metering event proves the private text was already processed.
            write!(
                s,
                "data: {text}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":5}}}}\n\n"
            )?;
            assert!(matches!(
                worker.events.recv_timeout(WAIT)?,
                Payload::Usage { .. }
            ));
        }
        worker.cancel.cancel();
        let (result, host, _) = worker.join()?;
        assert!(matches!(result?, DraftOutcome::Stopped(Stop::Cancelled)));
        assert!(host.events.iter().all(|p| matches!(
            p,
            Payload::Usage { .. } | Payload::Terminal(Stop::Cancelled)
        )));
        cancelled(&host);
        disconnected(s)?;
    }
    Ok(())
}

#[test]
fn composer_codex_fixture_has_no_invented_model_or_usage_and_rejects_tools() -> Check {
    for tool in [false, true] {
        let mut case = process(
            if tool {
                r#"cat >/dev/null
echo '{"type":"item.started","item":{"type":"command_execution","id":"t"}}'
echo '{"type":"turn.completed"}'"#
            } else {
                r#"cat >/dev/null
printf '%s\n' '{"type":"item.completed","item":{"id":"a","type":"agent_message","text":"{\"members\":[{\"name\":\"Editor\",\"soul\":\"Review\"}],\"rationale\":\"Simple\"}"}}'
echo '{"type":"turn.completed"}'"#
            },
            false,
        )?;
        prepare(&mut case, DraftKind::Bot);
        readonly(&case)?;
        let cancel = case.cancel.clone();
        let (result, host, observed) = Worker::start(case, |case| {
            compose(case, DraftKind::Bot, DraftBackend::Codex)
        })
        .join()?;
        assert!(observed.prompted);
        clean(&cancel)?;
        if tool {
            assert!(matches!(result, Err(Denied)));
            assert!(host.events.is_empty());
        } else {
            let DraftOutcome::Ready(draft) = result? else {
                return Err(Denied.into());
            };
            assert_eq!(draft.source, DraftSource::Fixture);
            assert_eq!(draft.proposal.members[0].name, "Editor");
            assert!(draft.requested_model.is_none() && draft.usage.is_none());
        }
    }
    Ok(())
}

#[test]
fn composer_rejects_shape_mismatch_unknown_fields_and_split_or_escaped_secrets() -> Check {
    for body in [
        TEAM.to_string(),
        BOT.replace("\"name\":", "\"permissions\":true,\"name\":"),
        BOT.replace("Editor", "fixture-only-canary"),
        BOT.replace("Editor", r#"fixture-only-\u0063anary"#),
        BOT.replace("Editor", r#"blocked-\u006darker"#),
    ] {
        let (mut case, listener) = loopback()?;
        case.host.redactor.register_canary("blocked-marker");
        let worker = draft_worker(case, DraftKind::Bot, Api::OpenAiResponses);
        let mut s = peer(&listener)?;
        let (a, b) = body.split_at(29);
        write!(s, "{HEAD}{}{}{END}", delta(a), delta(b))?;
        let (result, host, _) = worker.join()?;
        assert!(matches!(result, Err(Denied | AgentError::InvalidFrame)));
        assert!(
            !host
                .events
                .iter()
                .any(|p| matches!(p, Payload::Delta(..) | Payload::Snapshot(..)))
        );
    }
    Ok(())
}

#[test]
fn composer_preflight_binds_authorized_capsule_and_model() -> Check {
    for scenario in 0..3 {
        let (mut case, _) = loopback()?;
        prepare(&mut case, DraftKind::Bot);
        match scenario {
            0 => case.spec.prompt.goal.push_str(" altered"),
            1 => case.spec.backend.auth = Auth::SignedOut,
            _ => case.host.redactor.register_canary("review a draft"),
        }
        let (result, host, observed) = compose(case, DraftKind::Bot, direct(Api::OpenAiResponses));
        assert!(matches!(result, Err(Denied)));
        assert!(host.claimed.is_none() && !observed.submitted);
    }
    Ok(())
}

#[test]
fn pre_cancel_before_and_after_open_skips_bind_and_transport() -> Check {
    let (case, listener) = loopback()?;
    case.cancel.cancel();
    assert!(matches!(run(case), Err(Stale)));
    for mut case in [loopback()?.0, process(HANG, false)?] {
        let turn = case.lane.open_live(
            &mut case.host,
            &*case.driver,
            case.spec,
            case.attribution,
            case.cancel.clone(),
        )?;
        case.cancel.cancel();
        let mut observed = Observation::default();
        assert_eq!(turn.run_blocking(&mut observed)?, Stop::Cancelled);
        assert!(case.host.transport.is_some() && !observed.submitted && !observed.prompted);
        assert!(case.cancel.group_exit().is_none());
        cancelled(&case.host);
    }
    assert!(matches!(listener.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
    Ok(())
}

#[tokio::test]
async fn nested_runtime_rejected_without_panic_or_submission() -> Check {
    let (case, _) = loopback()?;
    let out = run(case)?;
    assert_eq!(out.result, Err(AgentError::Incompatible));
    assert!(!out.observation.submitted && out.host.transport.is_some());
    assert!(out.cancel.is_cancelled());
    Ok(())
}

#[test]
fn cancel_in_one_chat_frame_beats_late_usage_and_terminal() -> Check {
    let (mut case, listener) = loopback()?;
    case.host.transport = Some(Transport::Http(HttpBinding::loopback(
        Api::OpenAiChat,
        listener.local_addr()?,
    )?));
    case.driver = Box::new(http(Api::OpenAiChat, "test"));
    case.host.cancel_on_text = Some(case.cancel.clone());
    let worker = Worker::start(case, run);
    let mut s = peer(&listener)?;
    write!(
        s,
        "{HEAD}data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"one\"}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"completion_tokens\":8}}}}\n\ndata: [DONE]\n\n"
    )?;
    let out = worker.join()??;
    assert_eq!(out.result?, Stop::Cancelled);
    cancelled(&out.host);
    assert_eq!(out.host.events.len(), 2);
    assert!(out.lane.state().pending_target_slot().is_none());
    Ok(())
}

#[test]
fn silent_acp_handshake_and_codex_stream_reap_leader_and_descendant() -> Check {
    for acp in [true, false] {
        let script = if acp {
            "read -r init || exit 1; sleep 30 & echo $$ $! > ready; wait"
        } else {
            r#"cat >/dev/null
sleep 30 & echo $$ $! > ready
echo '{"type":"item.completed","item":{"type":"agent_message","id":"a","text":"hello"}}'
wait"#
        };
        let case = process(script, acp)?;
        let ready = case.host.dir.path().join("ready");
        let worker = Worker::start(case, run);
        let until = Instant::now() + WAIT;
        let pids = loop {
            if let Ok(line) = std::fs::read_to_string(&ready)
                && line.ends_with('\n')
            {
                break line;
            }
            if Instant::now() >= until {
                return Err(AgentError::Timeout.into());
            }
            thread::sleep(Duration::from_millis(2));
        };
        let (leader, child) = pids.trim().split_once(' ').ok_or(Denied)?;
        let (leader, child) = (
            Pid::from_raw(leader.parse()?),
            Pid::from_raw(child.parse()?),
        );
        assert_eq!(getpgid(Some(leader))?, leader);
        assert_eq!(getpgid(Some(child))?, leader);
        if !acp {
            assert!(matches!(
                worker.events.recv_timeout(WAIT)?,
                Payload::Snapshot(..)
            ));
        }
        worker.cancel.cancel();
        let out = worker.join()??;
        assert_eq!(out.result?, Stop::Cancelled);
        assert_eq!(out.observation.prompted, !acp);
        cancelled(&out.host);
        clean(&out.cancel)?;
        assert_eq!(killpg(leader, None), Err(Errno::ESRCH));
        assert_eq!(getpgid(Some(child)), Err(Errno::ESRCH));
    }
    Ok(())
}

fn catalog(listener: &Listener) -> std::result::Result<CatalogBinding, Box<dyn std::error::Error>> {
    let root = format!("http://{}/v1", listener.local_addr()?);
    Ok(CatalogBinding::loopback(
        Api::OpenAiChat,
        &format!("{root}/chat/completions"),
        &format!("{root}/models"),
    )?)
}

fn catalog_peer(listener: &Listener) -> std::io::Result<TcpStream> {
    let mut socket = connect(listener)?;
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let mut buf = [0; 1024];
        let n = socket.read(&mut buf)?;
        assert!(n > 0 && request.len() < 4096);
        request.extend_from_slice(&buf[..n]);
    }
    assert!(request.starts_with(b"GET /v1/models HTTP/1.1\r\n"));
    Ok(socket)
}

#[test]
fn catalog_on_std_workers_preserves_results_and_guard() -> Check {
    let listener = Listener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let mut guard = SecretRedactor::new();
    guard.register_canary("blocked-model");
    for (test, model) in [(true, "demo"), (false, "demo"), (false, "blocked-model")] {
        let binding = catalog(&listener)?;
        let cancel = TurnCancel::default();
        thread::scope(|scope| -> Check {
            let worker = scope.spawn(|| {
                if test {
                    let result = binding.test_service_blocking(Some("demo"), &cancel, &guard)?;
                    assert_eq!(result.model_count, 1);
                    assert_eq!(result.model_listed, Some(true));
                } else {
                    let rows = binding.fetch_models_blocking(&cancel, &guard);
                    if model == "demo" {
                        assert_eq!(rows?[0].id, model);
                    } else {
                        assert_eq!(rows, Err(DiscoveryError::UnsafeMetadata));
                    }
                }
                Ok::<_, DiscoveryError>(())
            });
            let mut socket = catalog_peer(&listener)?;
            let body = json!({"data":[{"id":model}]}).to_string();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )?;
            worker.join().map_err(|_| Unavailable)??;
            disconnected(socket)
        })?;
    }
    Ok(())
}

#[test]
fn catalog_std_worker_cancels_before_headers_and_closes_socket() -> Check {
    let listener = Listener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let binding = catalog(&listener)?;
    let control = TurnCancel::default();
    let token = control.clone();
    thread::scope(|scope| -> Check {
        let worker = scope.spawn(|| binding.fetch_models_blocking(&token, &SecretRedactor::new()));
        let socket = catalog_peer(&listener)?;
        control.cancel();
        disconnected(socket)?;
        assert_eq!(
            worker.join().map_err(|_| Unavailable)?,
            Err(DiscoveryError::Cancelled)
        );
        Ok(())
    })
}

#[tokio::test]
async fn catalog_rejects_nested_runtime_before_using_token() -> Check {
    let listener = Listener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let token = TurnCancel::default();
    let guard = SecretRedactor::new();
    assert_eq!(
        catalog(&listener)?.test_service_blocking(None, &token, &guard),
        Err(DiscoveryError::Denied)
    );
    assert_eq!(
        catalog(&listener)?.fetch_models_blocking(&token, &guard),
        Err(DiscoveryError::Denied)
    );
    assert!(!token.0.started.load(Ordering::Acquire));
    assert!(matches!(listener.accept(),Err(e) if e.kind()==ErrorKind::WouldBlock));
    Ok(())
}
