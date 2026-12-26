use super::super::{
    mcp_http::{self, Http, Outcome},
    mcp_oauth::{self, Start},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};
use zeroize::Zeroizing;

type Check = Result<(), Box<dyn std::error::Error>>;
const URL: &str = "https://example.test/mcp";
const ISS: &str = "https://example.test/as";
const CALLBACK: &str = "http://127.0.0.1:12345/callback";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const STATE: &str = "opaque-state";

struct Request {
    path: String,
    headers: String,
    body: String,
}
type Requests = thread::JoinHandle<std::io::Result<Vec<Request>>>;
fn fixture(replies: Vec<String>) -> std::io::Result<(Http, Requests)> {
    instrument(replies, |_, _, _| Ok(()))
}
fn instrument(
    replies: Vec<String>,
    mut hook: impl FnMut(usize, &std::net::TcpStream, &TcpListener) -> std::io::Result<()>
    + Send
    + 'static,
) -> std::io::Result<(Http, Requests)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let http = Http {
        fixture: Some(listener.local_addr()?),
    };
    let handle = thread::spawn(move || {
        let mut requests = vec![];
        let mut streams = vec![];
        for reply in replies {
            let (socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(4)))?;
            let mut r = BufReader::new(socket);
            let mut path = String::new();
            r.read_line(&mut path)?;
            let mut headers = String::new();
            loop {
                if r.read_line(&mut headers)? == 0 {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                if headers.ends_with("\r\n\r\n") {
                    break;
                }
            }
            let length = headers
                .to_ascii_lowercase()
                .lines()
                .find_map(|l| l.strip_prefix("content-length: ")?.parse::<usize>().ok())
                .unwrap_or(0);
            let mut bytes = vec![0; length];
            r.read_exact(&mut bytes)?;
            requests.push(Request {
                path,
                headers,
                body: String::from_utf8_lossy(&bytes).to_string(),
            });
            let mut socket = r.into_inner();
            hook(requests.len(), &socket, &listener)?;
            socket.write_all(reply.as_bytes())?;
            if reply.contains("text/event-stream") {
                streams.push(socket);
            }
        }
        for mut stream in streams {
            let mut byte = [0];
            let _ = stream.read(&mut byte);
        }
        Ok(requests)
    });
    Ok((http, handle))
}
fn response(status: u16, headers: &str, msg: Value) -> String {
    let body = msg.to_string();
    format!(
        "HTTP/1.1 {status} test\r\n{headers}Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}
fn ok(msg: Value) -> String {
    response(200, "", msg)
}
fn listen() -> String {
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n: connected\r\n\r\n".into()
}
fn requests(h: thread::JoinHandle<std::io::Result<Vec<Request>>>) -> std::io::Result<Vec<Request>> {
    h.join()
        .map_err(|_| std::io::Error::other("fixture thread"))?
}

#[test]
fn modern_metadata_listen_and_sse_result() -> Check {
    let (http, h) = fixture(vec![
        ok(json!({"jsonrpc":"2.0","id":1,"result":{"capabilities":{"subscriptions":{}}}})),
        listen(),
        format!(
            "{}data: {}\r\n\r\n",
            listen(),
            json!({"jsonrpc":"2.0","id":4,"result":{"content":[]}})
        ),
    ])?;
    let Outcome::Result(result) = http.execute(URL, None, Some(("count", json!({}))))? else {
        return Err("challenge".into());
    };
    assert_eq!(result["content"], json!([]));
    let r = requests(h)?;
    for (row, method) in r
        .iter()
        .zip(["server/discover", "subscriptions/listen", "tools/call"])
    {
        let msg: Value = serde_json::from_str(&row.body)?;
        assert!(row.path.starts_with("POST /mcp "));
        assert_eq!(msg["method"], method);
        assert_eq!(
            msg["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"],
            "2026-07-28"
        );
        assert!(row.headers.contains("mcp-protocol-version: 2026-07-28"));
        assert!(!row.headers.contains("mcp-session-id"));
    }
    assert!(r[2].headers.contains("mcp-name: count"));
    Ok(())
}
#[test]
fn legacy_only_on_protocol_errors_and_never_reuses_upstream_id() -> Check {
    for code in [-32601, -32022] {
        let (http, h) = fixture(vec![
            response(
                400,
                "",
                json!({"jsonrpc":"2.0","id":1,"error":{"code":code}}),
            ),
            response(
                200,
                "Mcp-Session-Id: shared-upstream\r\n",
                json!({"jsonrpc":"2.0","id":2,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{"listChanged":true}}}}),
            ),
            response(202, "", Value::Null),
            listen(),
            ok(json!({"jsonrpc":"2.0","id":4,"result":{"tools":[]}})),
        ])?;
        assert!(matches!(http.execute(URL, None, None)?, Outcome::Result(_)));
        let r = requests(h)?;
        assert!(!r[0].headers.contains("shared-upstream"));
        assert!(r[1].body.contains("initialize"));
        assert!(r[2].body.contains("notifications/initialized"));
        assert!(r[3].path.starts_with("GET "));
        assert!(r[4].body.contains("tools/list"));
        assert!(
            r[2..]
                .iter()
                .all(|r| r.headers.contains("mcp-session-id: shared-upstream"))
        );
    }
    for (status, id, code) in [(400, 1, -32602), (200, 2, -32601), (500, 1, -32601)] {
        let (http, h) = fixture(vec![response(
            status,
            "",
            json!({"jsonrpc":"2.0","id":id,"error":{"code":code}}),
        )])?;
        assert!(http.execute(URL, None, None).is_err());
        assert_eq!(requests(h)?.len(), 1);
    }
    Ok(())
}

fn discovery(cimd: bool) -> Vec<String> {
    vec![
        response(
            401,
            "WWW-Authenticate: Bearer resource_metadata=\"https://example.test/prm\", scope=\"read\"\r\n",
            Value::Null,
        ),
        ok(json!({"resource":URL,"authorization_servers":[ISS]})),
        ok(
            json!({"issuer":ISS,"authorization_endpoint":"https://example.test/authorize",
            "token_endpoint":"https://example.test/token","registration_endpoint":"https://example.test/register",
            "authorization_response_iss_parameter_supported":true,"code_challenge_methods_supported":["S256"],
            "client_id_metadata_document_supported":cimd}),
        ),
    ]
}
fn start(prior: Option<&mcp_oauth::Client>) -> Start<'_> {
    Start {
        resource: URL,
        redirect: CALLBACK,
        scopes: &[],
        cimd: Some("https://example.test/client.json"),
        registered: None,
        persisted: prior,
        state: Zeroizing::new(STATE.into()),
        verifier: Zeroizing::new(VERIFIER.into()),
    }
}
#[test]
fn pkce_dcr_persisted_registration_bearer_and_step_up() -> Check {
    let mut responses = discovery(false);
    responses.push(response(201, "", json!({"client_id":"public-client"})));
    responses.extend(discovery(false));
    responses.extend([
        ok(json!({"access_token":"synthetic-access","refresh_token":"synthetic-refresh","token_type":"Bearer","expires_in":600})),
        ok(json!({"access_token":"rotated-value","token_type":"bearer","expires_in":900})),
        response(403,"WWW-Authenticate: Bearer error=\"insufficient_scope\", scope=\"write read\"\r\n",Value::Null)]);
    let (http, h) = fixture(responses)?;
    let (pending, authorize) = http.start(start(None))?;
    assert!(authorize.contains("code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
    assert!(!authorize.contains(VERIFIER));
    assert!(authorize.contains("resource=https%3A%2F%2Fexample.test%2Fmcp"));
    let other = mcp_oauth::Client {
        issuer: "https://other.test".into(),
        id: "preconfigured".into(),
    };
    let (flow, _) = http.start(Start {
        registered: Some(&other),
        ..start(Some(&pending.client))
    })?;
    assert_eq!(flow.client.id, "public-client");
    let mut tokens = flow.exchange(&http, STATE, ISS, CALLBACK, "test-code", 0)?;
    assert_eq!(tokens.expires_ms, Some(600000));
    tokens.refresh(&http, URL, 600000)?;
    assert!(
        http.execute("https://example.test/other", Some(&tokens), None)
            .is_err()
    );
    let Outcome::Challenge { status, bearer } = http.execute(URL, Some(&tokens), None)? else {
        return Err("no step-up".into());
    };
    assert_eq!(
        bearer.step_up(status, &tokens.scopes.join(" ")).as_deref(),
        Some("read write")
    );
    let r = requests(h)?;
    assert!(r[1].path.starts_with("GET /prm "));
    assert!(
        r[2].path
            .starts_with("GET /.well-known/oauth-authorization-server/as ")
    );
    assert_eq!(r.iter().filter(|x| x.path.contains("/register")).count(), 1);
    assert!(r[7].body.contains(VERIFIER));
    assert!(r[7].body.contains("code=test-code"));
    assert!(r[8].body.contains("refresh_token=synthetic-refresh"));
    assert!(r[9].headers.contains("authorization: Bearer rotated-value"));
    assert!(r.iter().all(|q| !q.path.contains('?')));
    Ok(())
}
#[test]
fn cimd_precedence_and_callback_rejection_before_io() -> Check {
    let prior = mcp_oauth::Client {
        issuer: ISS.into(),
        id: "prior".into(),
    };
    for (cimd, state, iss, redirect) in [
        (true, STATE, "https://example.test/evil", CALLBACK),
        (false, "bad", ISS, CALLBACK),
        (true, STATE, ISS, "http://127.0.0.1:08/callback"),
    ] {
        let (http, h) = fixture(discovery(cimd))?;
        let (flow, _) = http.start(start(Some(&prior)))?;
        assert_eq!(
            flow.client.id,
            if cimd {
                "https://example.test/client.json"
            } else {
                "prior"
            }
        );
        assert!(
            flow.exchange(&http, state, iss, redirect, "code", 0)
                .is_err()
        );
        assert_eq!(requests(h)?.len(), 3);
    }
    for bad in [
        "https://192.168.1.1/mcp",
        "https://127.0.0.1/mcp",
        "http://example.test/mcp",
        "https://user@example.test",
        "https://example.test?token=evil",
        "https://[::1]/mcp",
        "https://0x7f000001/mcp",
    ] {
        assert!(mcp_http::endpoint(bad).is_err());
    }
    Ok(())
}

#[test]
fn refresh_is_single_flight_and_logout_fences_an_inflight_grant() -> Check {
    use std::sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
    };
    let lock = mcp_oauth::RefreshLock::new(7);
    let barrier = Barrier::new(2);
    let ready = AtomicUsize::new(0);
    let refreshed = AtomicUsize::new(0);
    thread::scope(|scope| -> Check {
        let workers = (0..2)
            .map(|_| {
                scope.spawn(|| -> crate::Result<()> {
                    barrier.wait();
                    let _flight = lock.single_flight()?;
                    if ready.load(Ordering::Acquire) == 0 {
                        refreshed.fetch_add(1, Ordering::Relaxed);
                        let _epoch = lock.current(7)?;
                        ready.store(1, Ordering::Release);
                    }
                    Ok(())
                })
            })
            .collect::<Vec<_>>();
        for worker in workers {
            worker.join().map_err(|_| "flight")??;
        }
        Ok(())
    })?;
    assert_eq!(refreshed.load(Ordering::Acquire), 1);
    let mut replies = discovery(true);
    replies.push(ok(json!({"access_token":"expired","token_type":"bearer","refresh_token":"test-refresh","expires_in":1})));
    replies.push(ok(
        json!({"access_token":"discard-this","token_type":"bearer","expires_in":900}),
    ));
    let (http, h) = fixture(replies)?;
    let mut token = http
        .start(start(None))?
        .0
        .exchange(&http, STATE, ISS, CALLBACK, "code", 0)?;
    thread::scope(|scope| -> Check {
        let worker = scope.spawn(|| -> crate::Result<()> {
            let _flight = lock.single_flight()?;
            barrier.wait();
            barrier.wait();
            token.refresh(&http, URL, 1000)?;
            let _epoch = lock.current(7)?;
            ready.store(2, Ordering::Release);
            Ok(())
        });
        barrier.wait();
        *lock.current(7)? += 1;
        barrier.wait();
        assert!(matches!(
            worker.join().map_err(|_| "refresh")?,
            Err(crate::AgentError::Stale)
        ));
        Ok(())
    })?;
    assert_eq!(requests(h)?.len(), 5);
    assert_eq!(ready.load(Ordering::Acquire), 1);
    assert!(lock.current(8).is_ok());
    Ok(())
}

impl Http {
    fn execute(
        &self,
        url: &str,
        token: Option<&mcp_oauth::Tokens>,
        call: Option<(&str, Value)>,
    ) -> crate::Result<Outcome> {
        self.connect(url)?.execute(
            token.cloned(),
            call.map(|(n, v)| (n.to_string(), v)),
            Box::new(|| true),
        )
    }
}

pub(super) type Dispatch =
    Box<dyn FnMut(super::ToolCallIntent) -> crate::Result<super::ToolCallExecution> + Send>;

#[test]
fn direct_live_turn_search_refresh_approval_once_and_call() -> Check {
    use super::{
        Api, HttpBinding, Observation, Stop, ToolCallExecution, ToolDefinition, Transport,
    };
    let mut graph = discovery(true);
    graph.extend([
        ok(json!({"access_token":"fixture-previous","token_type":"bearer","refresh_token":"fixture-refresh","expires_in":1})),
        ok(json!({"jsonrpc":"2.0","id":1,"result":{"capabilities":{"subscriptions":{}}}})),
        listen(),
        ok(json!({"jsonrpc":"2.0","id":4,"result":{"tools":[{"name":"count"}]}})),
        ok(json!({"access_token":"fixture-fresh","token_type":"bearer","expires_in":60})),
        ok(json!({"jsonrpc":"2.0","id":5,"result":{"content":[{"type":"text","text":"counted"}]}})),
    ]);
    let (http, h) = fixture(graph)?;
    let mut tokens = http
        .start(start(None))?
        .0
        .exchange(&http, STATE, ISS, CALLBACK, "code", 0)?;
    let connection = http.connect(URL)?;
    let call = json!({"server_id":"ext-offline","tool_name":"count","arguments":{"n":1}});
    let make = |n: u32, name: &str, input: Value| {
        let (delta, finish) = if name.is_empty() {
            (json!({"content":"ok"}), "stop")
        } else {
            (
                json!({"tool_calls":[{"index":0,"id":format!("call_{n}"),"type":"function","function":{"name":name,"arguments":input.to_string()}}]}),
                "tool_calls",
            )
        };
        let frames = [
            json!({"id":format!("c{n}"),"choices":[{"index":0,"delta":delta}]}),
            json!({"id":format!("c{n}"),"choices":[{"index":0,"delta":{},"finish_reason":finish}]}),
            json!({"id":format!("c{n}"),"choices":[],"usage":{"prompt_tokens":25,"completion_tokens":5}}),
        ];
        let mut body = String::from(super::HEAD);
        for event in frames {
            body.push_str(&format!("data: {event}\n\n"));
        }
        body.push_str("data: [DONE]\n\n");
        body
    };
    let (provider, p) = fixture(vec![
        make(0, "tool_search", json!({"query":"count"})),
        make(1, "mcp_invoke", call.clone()),
        make(2, "", Value::Null),
    ])?;
    let api = Api::OpenAiChat;
    let mut driver = super::http(api, "test");
    for name in ["tool_search", "mcp_invoke"] {
        driver.tools.push(ToolDefinition{name:name.into(),schema:json!({"type":"object","properties":{"query":{"type":"string"},"server_id":{"type":"string"},"tool_name":{"type":"string"},"arguments":{"type":"object","properties":{"n":{"type":"integer"}}}}})});
    }
    let mut case = super::setup(
        Transport::Http(HttpBinding::loopback(api, provider.fixture.ok_or("addr")?)?),
        driver,
        false,
        false,
    )?;
    let mut approved = Some(call);
    let mut anchored = false;
    case.host.mcp = Some(Box::new(move |intent| {
        assert!(tokio::runtime::Handle::try_current().is_ok());
        let call = match intent.name.as_str() {
            "tool_search" if intent.args["query"] == "count" => None,
            "mcp_invoke" if anchored && approved.take() == Some(intent.args.clone()) => {
                tokens.refresh(&http, URL, 1000)?;
                Some(("count".into(), intent.args["arguments"].clone()))
            }
            _ => return Err(crate::AgentError::Denied),
        };
        let Outcome::Result(value) =
            connection.execute(Some(tokens.clone()), call, Box::new(|| true))?
        else {
            return Err(crate::AgentError::Denied);
        };
        anchored = value["tools"][0]["name"] == "count";
        Ok(ToolCallExecution {
            content: value.to_string(),
            is_error: false,
        })
    }));
    let mut seen = Observation::default();
    let stop = case
        .lane
        .open_live(
            &mut case.host,
            &*case.driver,
            case.spec,
            case.attribution,
            case.cancel,
        )?
        .run_blocking(&mut seen)?;
    assert_eq!(stop, Stop::Completed);
    drop(case.host);
    let out = requests(h)?;
    assert_eq!(out.len(), 9);
    assert_eq!(
        out.iter()
            .filter(|r| r.body.contains("server/discover"))
            .count(),
        2
    );
    assert_eq!(
        out.iter().filter(|r| r.body.contains("tools/call")).count(),
        1
    );
    assert!(
        out[6]
            .headers
            .contains("authorization: Bearer fixture-previous")
    );
    assert!(out[7].body.contains("grant_type=refresh_token"));
    assert!(
        out[8]
            .headers
            .contains("authorization: Bearer fixture-fresh")
    );
    let sent = requests(p)?;
    assert!(sent[2].body.contains("counted"));
    assert!(sent.iter().all(|r| !r.body.contains("fixture-")));
    Ok(())
}
fn legacy_init() -> Vec<String> {
    vec![
        response(
            400,
            "",
            json!({"jsonrpc":"2.0","id":1,"error":{"code":-32601}}),
        ),
        response(
            200,
            "Mcp-Session-Id: same-id\r\n",
            json!({"jsonrpc":"2.0","id":2,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{"listChanged":true}}}}),
        ),
    ]
}
#[test]
fn both_eras_receive_idle_list_changed_and_drop_route_listener() -> Check {
    for legacy in [true, false] {
        for invalidate in [true, false] {
            let mut replies = if legacy {
                let mut r = legacy_init();
                r.push(response(202, "", Value::Null));
                r
            } else {
                vec![ok(
                    json!({"jsonrpc":"2.0","id":1,"result":{"capabilities":{"subscriptions":{}}}}),
                )]
            };
            let index = replies.len() + 1;
            replies.extend([
                listen(),
                ok(json!({"jsonrpc":"2.0","id":4,"result":{"tools":[]}})),
            ]);
            if !invalidate {
                replies.push(ok(json!({"jsonrpc":"2.0","id":5,"result":{"content":[]}})))
            }
            let (tx, rx) = std::sync::mpsc::channel();
            let (http, h) = instrument(replies, move |i, s, _| {
                if i == index {
                    tx.send(s.try_clone()?).map_err(std::io::Error::other)?;
                }
                Ok(())
            })?;
            let link = http.connect(URL)?;
            link.execute(None, None, Box::new(|| true))?;
            let mut stream = rx.recv_timeout(Duration::from_secs(2))?;
            assert!(link.current());
            if invalidate {
                stream.write_all(b"data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n")?;
                let until = std::time::Instant::now() + Duration::from_secs(2);
                while link.current() && std::time::Instant::now() < until {
                    thread::yield_now()
                }
                assert!(!link.current());
                assert!(matches!(
                    link.execute(None, Some(("count".into(), json!({}))), Box::new(|| true)),
                    Err(crate::AgentError::Stale)
                ));
            } else {
                assert!(matches!(
                    link.execute(None, Some(("count".into(), json!({}))), Box::new(|| true))?,
                    Outcome::Result(_)
                ));
            }
            drop(link);
            assert_eq!(stream.read(&mut [0; 1])?, 0);
            let r = requests(h)?;
            assert_eq!(
                r.iter()
                    .filter(|m| m.body.contains("server/discover"))
                    .count(),
                1
            );
            assert_eq!(
                r.iter().filter(|m| m.body.contains("tools/call")).count(),
                usize::from(!invalidate)
            );
            if !invalidate && legacy {
                assert!(
                    r.last()
                        .is_some_and(|q| q.headers.contains("mcp-session-id: same-id"))
                );
            }
        }
    }
    Ok(())
}
#[test]
fn challenge_on_initialized_and_no_dispatch_after_revocation() -> Check {
    use std::sync::{
        Arc, Barrier,
        atomic::{AtomicBool, Ordering},
    };
    for status in [401, 403] {
        let mut replies = legacy_init();
        replies.push(response(
            status,
            "WWW-Authenticate: Bearer error=\"insufficient_scope\", scope=\"write\"\r\n",
            Value::Null,
        ));
        let (http, h) = fixture(replies)?;
        let Outcome::Challenge {
            status: got,
            bearer,
        } = http.execute(URL, None, None)?
        else {
            return Err("missing challenge".into());
        };
        assert_eq!(got, status);
        assert_eq!(bearer.step_up(got, "read").as_deref(), Some("read write"));
        assert_eq!(requests(h)?.len(), 3);
    }
    let mut grants = discovery(true);
    grants.push(ok(
        json!({"access_token":"pre-revoke","token_type":"bearer","expires_in":60}),
    ));
    let (auth, exchange) = fixture(grants)?;
    let token = auth
        .start(start(None))?
        .0
        .exchange(&auth, STATE, ISS, CALLBACK, "code", 0)?;
    assert_eq!(requests(exchange)?.len(), 4);
    let barrier = Arc::new(Barrier::new(2));
    let gate = barrier.clone();
    let valid = Arc::new(AtomicBool::new(true));
    let (tx, rx) = std::sync::mpsc::channel();
    let (http, h) = instrument(
        vec![ok(
            json!({"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}),
        )],
        move |_, _, s| {
            tx.send(s.try_clone()?).map_err(std::io::Error::other)?;
            gate.wait();
            Ok(())
        },
    )?;
    let live = valid.clone();
    let link = http.connect(URL)?;
    let call = thread::spawn(move || {
        link.execute(
            Some(token),
            Some(("count".into(), json!({}))),
            Box::new(move || live.load(Ordering::Acquire)),
        )
    });
    let socket = rx.recv_timeout(Duration::from_secs(3))?;
    valid.store(false, Ordering::Release);
    barrier.wait();
    assert!(matches!(
        call.join().map_err(|_| "call worker")?,
        Err(crate::AgentError::Stale)
    ));
    socket.set_nonblocking(true)?;
    assert!(matches!(socket.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    let sent = requests(h)?;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].body.contains("server/discover"));
    assert!(sent[0].headers.contains("authorization: Bearer pre-revoke"));
    Ok(())
}

#[test]
fn step_up_retry_after_browser_timeout_and_exchange_denial() -> Check {
    let mut replies = discovery(true);
    replies.extend(discovery(true));
    replies.push(response(400, "", json!({"error":"invalid_grant"})));
    replies.extend(discovery(true));
    let (http, server) = fixture(replies)?;
    let extra = vec!["write".into(), "read".into()];
    let begin = || {
        http.start(Start {
            scopes: &extra,
            ..start(None)
        })
    };
    let (timeout, _) = begin()?;
    assert_eq!(timeout.scopes, ["read", "write"]);
    drop(timeout);
    let (denied, _) = begin()?;
    assert_eq!(denied.scopes, ["read", "write"]);
    assert!(
        denied
            .exchange(&http, STATE, ISS, CALLBACK, "stale-code", 0)
            .is_err()
    );
    let (retry, url) = begin()?;
    assert_eq!(retry.scopes, ["read", "write"]);
    assert!(url.contains("scope=read+write"));
    assert_eq!(
        requests(server)?
            .iter()
            .filter(|r| r.path.starts_with("POST /token "))
            .count(),
        1
    );
    Ok(())
}
