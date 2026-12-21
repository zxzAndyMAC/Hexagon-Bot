//! Offline peers only. The fixture credential is fixed by HttpBinding::loopback.
#![forbid(unsafe_code)]

use super::*;
use NativeProtocol::*;
use c::{SessionPermissionMode as Permission, ToolRiskClass};
use inference_relay::{Relay, Scope};
use std::{
    fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    process::{Child, Command},
    sync::Mutex,
};
use tokio::net::TcpStream;

const KEY: &str = "fixture-only-canary";
const BODY: &str = r#"{"model":"m"}"#;
const POST: &str = "/v1/responses";

fn scope(protocol: NativeProtocol) -> Scope {
    Scope {
        protocol,
        model: "m".into(),
        expires: Instant::now() + Duration::from_secs(15),
        turn: TurnCancel::default(),
        revoked: TurnCancel::default(),
        current: Arc::new(|| true),
        reached: Arc::default(),
        active: Arc::new(AtomicBool::new(true)),
    }
}

fn start(listener: &TcpListener, scope: Scope) -> requests::Test<Relay> {
    let api = match scope.protocol {
        ClaudeStream => Api::AnthropicMessages,
        GeminiAcp | AgyAcp => Api::OpenAiChat,
        _ => Api::OpenAiResponses,
    };
    Ok(Relay::loopback(api, listener.local_addr()?, scope)?)
}

fn request(relay: &Relay, path: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{BODY}",
        relay.port(),
        relay.token.as_str(),
        BODY.len()
    )
}

async fn connect(port: u16) -> io::Result<TcpStream> {
    TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await
}

async fn send(relay: &Relay, raw: &str) -> requests::Test<String> {
    let mut socket = connect(relay.port()).await?;
    socket.write_all(raw.as_bytes()).await?;
    let mut answer = String::new();
    tokio::time::timeout(Duration::from_secs(4), socket.read_to_string(&mut answer)).await??;
    assert!(!answer.contains(KEY) && !answer.contains(relay.token.as_str()));
    assert!(!answer.contains("synthetic-oauth-value"));
    Ok(answer)
}

async fn refused(port: u16) -> Check {
    let err = connect(port)
        .await
        .err()
        .ok_or("listener still reachable")?;
    assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
    Ok(())
}

#[tokio::test]
async fn only_unambiguous_authorized_posts_reach_the_upstream() -> Check {
    let up = TcpListener::bind("127.0.0.1:0").await?;
    let relay = start(&up, scope(CodexAppServer))?;
    let other = start(&up, scope(CodexAppServer))?;
    assert_ne!(relay.port(), other.port());
    let token = relay.token.as_str();
    assert!(token.starts_with("hex-relay-") && token.len() == 74);
    assert!(token[10..].bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(token != other.token.as_str());
    other.scope.active.store(false, Ordering::Release);
    assert!(
        send(&other, &request(&other, POST))
            .await?
            .starts_with("HTTP/1.1 403 ")
    );
    let good = request(&relay, POST);
    let auth = format!("Authorization: Bearer {token}\r\n");
    for raw in [
        good.replace(&auth, ""),
        good.replace(token, other.token.as_str()),
        good.replace(token, "bad"),
        good.replace("Authorization:", "X-Goog-Api-Key:"),
    ] {
        assert!(send(&relay, &raw).await?.starts_with("HTTP/1.1 401 "));
    }
    for path in [
        "/admin",
        "/v1/models",
        "/v1/messages",
        "/v1/responses/../keys",
        "/v1/responses%2f..",
        "/v1/responses?url=http://127.0.0.1",
        "/v1/responses/evil",
        "//169.254.169.254/",
        "https://example.invalid/v1/responses",
        "/v1/responses#frag",
        "/v1/responses\\..",
        "/v1/%72esponses",
        "/v1/responses//",
    ] {
        assert!(
            send(&relay, &request(&relay, path))
                .await?
                .starts_with("HTTP/1.1 403 ")
        );
    }
    for raw in [
        good.replace("POST ", "CONNECT "),
        good.replace("POST ", "GET "),
        good.replace("1.1\r", "1.0\r"),
        good.replace("127.0.0.1", "localhost"),
        good.replace("Host:", "HOST: foreign\r\nHost:"),
        good.replace("Authorization:", &format!("{auth}authorization:")),
        good.replace("Content-Length:", "content-length: 13\r\nContent-Length:"),
        good.replace(
            "Content-Length:",
            "Transfer-Encoding: chunked\r\nContent-Length:",
        ),
        good.replace(
            "Content-Length:",
            "Connection: authorization\r\nContent-Length:",
        ),
        good.replace("Content-Length:", " trailer: x\r\nContent-Length:"),
        good.replace("Content-Length:", "Content-Length :"),
        good.replace("Content-Length:", "Content-Length:\n"),
        good.replace("Content-Length: 13", "Content-Length: +13"),
        good.replace("Content-Length: 13", "Content-Length: 8388609"),
        good.replace(BODY, r#"{"model":"x"}"#),
        "X".repeat(16384),
    ] {
        let response = send(&relay, &raw).await?;
        assert!(response.starts_with("HTTP/1.1 4") && response.ends_with("\r\n\r\n"));
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(40), up.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn no_redirect_error_body_cookie_or_credential_echo() -> Check {
    let up = TcpListener::bind("127.0.0.1:0").await?;
    let trap = TcpListener::bind("127.0.0.1:0").await?;
    for status in [302, 307, 401, 500, 200] {
        let proof = scope(CodexAppServer);
        let reached = proof.reached.clone();
        let relay = start(&up, proof)?;
        let raw = request(&relay, POST).replace("Host:", "Cookie: tainted\r\nX-Forwarded-For: tainted\r\nForwarded: tainted\r\nProxy-Authorization: tainted\r\nHost:");
        let serve = async {
            let (mut peer, wire) = read_request(&up).await?;
            assert!(wire.contains(&format!("authorization: Bearer {KEY}")));
            assert!(!wire.contains("tainted") && !wire.contains(relay.token.as_str()));
            let response = format!(
                "HTTP/1.1 {status} test\r\nLocation: http://{}/trap\r\nSet-Cookie: {KEY}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{{\"error\":\"{KEY} Bearer synthetic-oauth-value\"}}",
                trap.local_addr()?
            );
            peer.write_all(response.as_bytes()).await
        };
        let (served, result) = tokio::join!(serve, send(&relay, &raw));
        served?;
        let response = result?;
        assert!(response.starts_with("HTTP/1.1 502 ") && response.ends_with("\r\n\r\n"));
        assert!(!response.contains("Location") && !response.contains("Cookie"));
        assert!(!reached.load(Ordering::Acquire));
        assert!(relay.active_port().is_err());
    }
    for listener in [&up, &trap] {
        assert!(
            tokio::time::timeout(Duration::from_millis(40), listener.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn sse_deltas_and_chunked_echoes_never_reconstruct_the_host_key() -> Check {
    let up = TcpListener::bind("127.0.0.1:0").await?;
    for i in 0..=KEY.len() {
        let proof = scope(CodexAppServer);
        let reached = proof.reached.clone();
        let relay = start(&up, proof)?;
        let raw = request(&relay, POST);
        let (a, b) = KEY.split_at(i);
        let serve = async {
            let mut peer = accept(&up).await?;
            let body = format!(
                "{HEAD}{TEXT}data: {{\"delta\":\"{a}\"}}\n\ndata: {{\"delta\":\"{b}\"}}\n\ndata: [DONE]\n\n"
            );
            peer.write_all(body.as_bytes()).await
        };
        let (sent, result) = tokio::join!(serve, send(&relay, &raw));
        sent?;
        let visible = result?;
        assert!(visible.contains("hello") && !visible.contains("[DONE]"));
        let deltas = visible
            .lines()
            .filter_map(|s| s.strip_prefix("data: "))
            .map(serde_json::from_str::<Value>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let joined = deltas
            .iter()
            .filter_map(|v| v["delta"].as_str())
            .collect::<String>();
        assert!(!joined.contains(KEY) && !visible.contains("fixture-"));
        assert!(!reached.load(Ordering::Acquire));
    }
    let relay = start(&up, scope(CodexAppServer))?;
    let raw = request(&relay, POST);
    let serve = async {
        let mut peer = accept(&up).await?;
        peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n").await?;
        let text = format!("data: {{\"delta\":\"{KEY}\"}}\n\n");
        let mut wire = String::new();
        for ch in text.chars() {
            wire.push_str(&format!("1\r\n{ch}\r\n"));
        }
        peer.write_all(format!("{wire}0\r\n\r\n").as_bytes()).await
    };
    let (sent, result) = tokio::join!(serve, send(&relay, &raw));
    sent?;
    assert!(result?.starts_with("HTTP/1.1 502 "));
    Ok(())
}

#[tokio::test]
async fn revoke_cancel_expire_and_drop_close_both_sockets() -> Check {
    for action in 0..4 {
        let up = TcpListener::bind("127.0.0.1:0").await?;
        let mut proof = scope(CodexAppServer);
        if action == 2 {
            proof.expires = Instant::now() + Duration::from_secs(1);
        }
        let revoke = proof.revoked.clone();
        let cancel = proof.turn.clone();
        let relay = start(&up, proof)?;
        let port = relay.port();
        let mut local = connect(port).await?;
        local.write_all(request(&relay, POST).as_bytes()).await?;
        let mut remote = accept(&up).await?;
        match action {
            0 => revoke.cancel(),
            1 => cancel.cancel(),
            2 => {}
            _ => drop(relay),
        }
        for stream in [&mut remote, &mut local] {
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(3), stream.read(&mut [0])).await??,
                0
            );
        }
        refused(port).await?;
    }
    Ok(())
}

fn install(home: &Path, name: &str, script: &str) -> requests::Test<Installation> {
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin)?;
    let path = bin.join(name);
    let program = format!("#!/bin/bash\nset -eu\n{script}\n");
    fs::write(&path, &program)?;
    for p in [home, &home.join(".local"), &bin, &path] {
        fs::set_permissions(p, fs::Permissions::from_mode(0o700))?;
    }
    Ok(Installation::from_verified_path_with_home(
        name,
        home.to_owned(),
        path,
        c::sha256(program.as_bytes()),
        None,
    )?)
}

#[test]
fn no_write_mode_can_use_the_one_shot_entry() -> Check {
    let dir = tempfile::tempdir_in("/tmp")?;
    let home = dir.path().canonicalize()?;
    use CliVersion::*;
    for (name, cli) in [
        ("codex", Some(CodexExecV1)),
        ("claude", Some(ClaudeStreamV1)),
        ("gemini", Some(GeminiStreamV1)),
        ("agy", None),
    ] {
        let installation = install(&home, name, "exit 0")?;
        for mode in [
            Permission::ControlledApproval,
            Permission::WorkspaceAuto,
            Permission::FullAutonomy,
        ] {
            assert!(matches!(
                installation.command(&home, &home, cli, mode),
                Err(Denied)
            ));
        }
        assert!(
            installation
                .command(&home, &home, cli, Permission::ReadOnlyPlan)
                .is_ok()
        );
    }
    Ok(())
}

struct Peer {
    host: Mutex<Host>,
    spec: Mutex<Option<OpenSpec>>,
    binding: NativeBinding,
    registered: AtomicBool,
    begun: tokio::sync::Notify,
    guard: SecretRedactor,
    relay: Relay,
}

impl NativeHost for Peer {
    fn binding(&self) -> Result<NativeBinding> {
        Ok(self.binding.clone())
    }
    fn redactor(&self) -> &SecretRedactor {
        &self.guard
    }
    fn register(&self, _: &NativeBinding, _: &TurnCancel) -> Result<()> {
        assert!(!self.registered.swap(true, Ordering::AcqRel));
        Ok(())
    }
    fn launch(&self, binding: &NativeBinding, mut cmd: Command) -> Result<Child> {
        assert!(self.registered.load(Ordering::Acquire));
        let home = &binding.private_home;
        self.relay.configure(&mut cmd, home)?;
        let args = cmd
            .get_args()
            .map(|s| s.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        let env = cmd.get_envs().filter_map(|(_, v)| v).collect::<Vec<_>>();
        assert!(!args.contains(KEY) && !args.contains(self.relay.token.as_str()));
        assert!(env.iter().all(|v| !v.to_string_lossy().contains(KEY)));
        match binding.protocol {
            CodexAppServer => {
                assert!(args.starts_with("app-server --listen stdio://"));
                let file = home.join(".codex/config.toml");
                assert_eq!(file.metadata().map_err(|_| Denied)?.mode() & 0o777, 0o600);
                let data = fs::read_to_string(file).map_err(|_| Denied)?;
                assert!(data.contains("model_provider = \"hex_relay\""));
                assert!(data.contains("env_key = \"HEX_RELAY_TOKEN\""));
                assert!(!data.contains(KEY) && !data.contains(self.relay.token.as_str()));
            }
            ClaudeStream => {
                assert!(args.contains("--bare") && args.contains("--permission-prompt-tool stdio"))
            }
            GeminiAcp => assert!(args.contains("--experimental-acp")),
            AgyAcp => {
                assert!(args.contains("--no-server --cloud_code_endpoint http://127.0.0.1:"));
                assert!(args.contains("--gemini-dir") && args.contains("--app-data-dir"));
                assert!(args.contains("--disable-telemetry --log-file /dev/null"));
                assert!(
                    !env.iter()
                        .any(|v| v.to_string_lossy().contains("hex-relay-"))
                );
                // The synthetic peer authenticates independently. This is not an Agy login.
                cmd.env("FIXTURE_TURN", self.relay.token.as_str());
            }
            LegacyCodex => return Err(Denied),
        }
        cmd.spawn().map_err(|_| Unavailable)
    }
    fn open_acp(&self, backend: AcpBackend) -> Result<(Session, Outbound)> {
        let spec = self.spec.lock().map_err(|_| Denied)?.take().ok_or(Denied)?;
        let mut host = self.host.lock().map_err(|_| Denied)?;
        let session = backend.open(spec, &mut *host)?;
        Ok((session, host.queue.pop_front().ok_or(Denied)?))
    }
    fn resume(&self, _: &NativeBinding, _: &str) -> Result<()> {
        Err(Denied)
    }
    fn begin_turn(&self, _: &NativeBinding, turn: u64, _: c::ContentDigest) -> Result<()> {
        assert_eq!(turn, 1);
        self.begun.notify_one();
        Ok(())
    }
    fn quiesce(&self, _: &NativeBinding, _: u64) -> Result<()> {
        Ok(())
    }
    fn classify(&self, _: &Value) -> Result<(ToolRiskClass, bool)> {
        Err(Denied)
    }
    async fn review(&self, _: &NativeCall, _: &Value) -> Result<Option<NativeReceipt>> {
        Err(Denied)
    }
    fn consume(&self, _: NativeReceipt) -> Result<()> {
        Err(Denied)
    }
    fn finish(&self, _: &NativeBinding, _: Option<GroupExit>, _: bool) {
        self.relay.cancel();
    }
}

const SCRIPT: &str = r#"
recv() { IFS= read -r row; case "$row" in *"$1"*) ;; *) exit 77 ;; esac; }
emit() { printf '%s\n' "$1"; }
infer() {
    case "$url" in http://127.0.0.1:*) ;; *) exit 81 ;; esac
    address=${url#http://127.0.0.1:}
    port=${address%%/*}
    case "$port" in ''|*[!0-9]*) exit 81 ;; esac
    exec 3<>"/dev/tcp/127.0.0.1/$port"
    printf 'POST /%s HTTP/1.1\r\nHost: 127.0.0.1:%s\r\n%s\r\nContent-Length: 13\r\n\r\n{"model":"m"}' "${address#*/}" "$port" "$auth" >&3
    seen=no
    while IFS= read -r -t 4 row <&3; do
        case "$row" in
            'data: '*'"delta":"hello"'*) seen=yes ;;
            'data: [DONE]') test "$seen" = yes; exec 3>&-; return ;;
        esac
    done
    exit 82
}
case "$1" in
app-server)
    recv initialize
    emit '{"id":1,"result":{}}'
    recv initialized
    recv thread/start
    emit '{"id":2,"result":{"thread":{"id":"s"}}}'
    recv turn/start
    emit '{"id":3,"result":{"turn":{"id":"t"}}}'
    while IFS='"' read -r key value tail; do
        if test "$key" = 'base_url = '; then url="$value/responses"; fi
    done < "$CODEX_HOME/config.toml"
    auth="Authorization: Bearer $HEX_RELAY_TOKEN"
    infer
    emit '{"method":"item/agentMessage/delta","params":{"threadId":"s","turnId":"t","delta":"hello"}}'
    emit '{"method":"turn/completed","params":{"threadId":"s","turn":{"id":"t","status":"completed"}}}'
    ;;
-p)
    test "$CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC" = 1
    recv user
    emit '{"type":"system","subtype":"init","session_id":"s"}'
    url="$ANTHROPIC_BASE_URL/v1/messages?beta=true"
    auth="x-api-key: $ANTHROPIC_API_KEY"
    infer
    emit '{"type":"result","subtype":"success","is_error":false,"session_id":"s","result":"hello"}'
    ;;
--experimental-acp|acp)
    recv initialize
    emit '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
    recv session/new
    emit '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}'
    recv session/prompt
    if test "$1" = acp; then
        while test "$1" != --cloud_code_endpoint; do shift; done
        url="$2/v1internal:streamGenerateContent?alt=sse"
        auth="Authorization: Bearer $FIXTURE_TURN"
    else
        url="$GOOGLE_GEMINI_BASE_URL/v1beta/models/m:streamGenerateContent?alt=sse"
        auth="x-goog-api-key: $GEMINI_API_KEY"
    fi
    infer
    emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}}}'
    emit '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
    ;;
*) exit 83 ;;
esac
IFS= read -r unused || exit 0
"#;

#[tokio::test]
async fn four_native_protocol_peers_complete_one_turn_over_sse() -> Check {
    for (protocol, name, path, auth) in [
        (CodexAppServer, "codex", POST, "authorization: Bearer"),
        (
            ClaudeStream,
            "claude",
            "/v1/messages?beta=true",
            "x-api-key:",
        ),
        (
            GeminiAcp,
            "gemini",
            "/v1beta/models/m:streamGenerateContent?alt=sse",
            "x-goog-api-key:",
        ),
        (
            AgyAcp,
            "agy",
            "/v1internal:streamGenerateContent?alt=sse",
            "authorization: Bearer",
        ),
    ] {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let home = tmp.path().canonicalize()?;
        let private_home = home.join("private");
        fs::create_dir(&private_home)?;
        fs::set_permissions(&private_home, fs::Permissions::from_mode(0o700))?;
        let install = install(&home, name, SCRIPT)?;
        let Case { mut host, spec, .. } = setup(
            Transport::Native(install),
            AcpBackend {
                initialize_id: 1,
                load_session: None,
            },
            true,
            false,
        )?;
        let Some(Transport::Native(install)) = host.transport.take() else {
            return Err(Denied.into());
        };
        let root = host.dir.path().canonicalize()?;
        let meta = root.metadata()?;
        let binding = NativeBinding {
            session: spec.fence.token.session_id,
            subject: spec.fence.token.bot_id,
            generation: 1,
            identity: (meta.dev(), meta.ino()),
            root,
            private_home,
            protocol,
            binary: c::sha256(&fs::read(home.join(".local/bin").join(name))?),
            requested: Permission::ControlledApproval,
            ancestor: Permission::FullAutonomy,
            organization: Permission::FullAutonomy,
            capability: Permission::FullAutonomy,
            expires: Instant::now() + Duration::from_secs(10),
            ade: None,
        };
        let up = TcpListener::bind("127.0.0.1:0").await?;
        let proof = scope(protocol);
        let reached = proof.reached.clone();
        let peer = Peer {
            host: Mutex::new(host),
            spec: Mutex::new(Some(spec)),
            binding,
            guard: SecretRedactor::new(),
            registered: AtomicBool::new(false),
            begun: tokio::sync::Notify::new(),
            relay: start(&up, proof)?,
        };
        let (tx, rx) = native_mailbox();
        let (turn, _, mut done) = NativeTurn::prepare("go".into());
        tx.try_send(turn).map_err(|_| Denied)?;
        drop(tx);
        let cancel = TurnCancel::default();
        let serve = async {
            // Keep the HTTP deadline separate from starting the process and its handshake.
            tokio::time::timeout_at(peer.binding.expires.into(), peer.begun.notified()).await?;
            let (mut stream, wire) = read_request(&up).await?;
            assert!(wire.starts_with(&format!("POST {path} HTTP/1.1")));
            assert!(wire.contains(&format!("{auth} {KEY}")) && !wire.contains("hex-relay-"));
            stream
                .write_all(format!("{HEAD}{TEXT}data: [DONE]\n\n").as_bytes())
                .await
        };
        let (result, sent) = tokio::join!(install.serve(&peer, None, rx, cancel.clone()), serve);
        result.map_err(|e| {
            format!(
                "{name} native turn failed: {e:?}, registered={}, reached={}, upstream={sent:?}",
                peer.registered.load(Ordering::Acquire),
                reached.load(Ordering::Acquire)
            )
        })?;
        sent.map_err(|e| format!("{name} upstream: {e}"))?;
        assert_eq!(done.try_recv()?.text, "hello");
        assert!(reached.load(Ordering::Acquire));
        clean(&cancel)?;
        let port = peer.relay.port();
        drop(peer);
        refused(port).await?;
    }
    Ok(())
}

#[test]
fn service_origin_protocol_and_model_must_all_be_authorized() -> Check {
    use Api::*;
    assert!(
        Relay::start(
            HttpBinding::loopback(OpenAiResponses, "127.0.0.1:1024".parse()?)?,
            scope(CodexAppServer)
        )
        .is_err()
    );
    assert!(CodexAppServer.supports_relay(
        OpenAiResponses,
        "https://registered.invalid/v1/responses",
        "m"
    ));
    assert!(ClaudeStream.supports_relay(
        AnthropicMessages,
        "https://api.anthropic.com/v1/messages",
        "m"
    ));
    assert!(GeminiAcp.supports_relay(OpenAiChat, provider_url::GOOGLE_CHAT, "m"));
    for url in [
        "http://127.0.0.1:1024/v1/responses",
        "http://registered.invalid/v1/responses",
        "https://registered.invalid:8443/v1/responses",
        "https://user:pass@registered.invalid/v1/responses",
        "https://:pass@registered.invalid/v1/responses",
        "https:///v1/responses",
        "https://1.1.1.1/v1/responses",
        "https://[::1]/v1/responses",
        "https://169.254.169.254/v1/responses",
        "https://user@registered.invalid/v1/responses",
        "https://registered.invalid/admin/responses",
        "https://registered.invalid/v1/responses?key=x",
        "https://chatgpt.com/backend-api/codex/responses",
    ] {
        assert!(!CodexAppServer.supports_relay(OpenAiResponses, url, "m"));
    }
    assert!(!GeminiAcp.supports_relay(OpenAiChat, provider_url::GOOGLE_CHAT, "../billing"));
    assert!(!AgyAcp.supports_relay(OpenAiChat, provider_url::GOOGLE_CHAT, "m"));
    assert!(!ClaudeStream.supports_relay(
        OpenAiResponses,
        "https://api.openai.com/v1/responses",
        "m"
    ));
    Ok(())
}

#[tokio::test]
async fn ninth_exchange_waits_for_capacity_and_json_is_delivered_once() -> Check {
    let up = TcpListener::bind("127.0.0.1:0").await?;
    let proof = scope(CodexAppServer);
    let reached = proof.reached.clone();
    let relay = start(&up, proof)?;
    let mut clients = Vec::new();
    let mut servers = Vec::new();
    for _ in 0..9 {
        let mut client = connect(relay.port()).await?;
        client.write_all(request(&relay, POST).as_bytes()).await?;
        clients.push(client);
        if servers.len() < 8 {
            servers.push(accept(&up).await?);
        }
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(50), up.accept())
            .await
            .is_err()
    );
    assert!(!reached.load(Ordering::Acquire));
    let mut first = servers.remove(0);
    let data = r#"{"output":[{"text":"hello"}]}"#;
    first.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{data}").as_bytes()).await?;
    drop(first);
    let mut result = String::new();
    tokio::time::timeout(
        Duration::from_secs(3),
        clients[0].read_to_string(&mut result),
    )
    .await??;
    assert!(result.ends_with(data) && !result.contains(KEY));
    assert!(reached.load(Ordering::Acquire));
    servers.push(accept(&up).await?);
    let port = relay.port();
    drop(relay);
    refused(port).await?;
    for mut peer in servers {
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), peer.read(&mut [0])).await??,
            0
        );
    }
    Ok(())
}

#[tokio::test]
async fn private_codex_config_does_not_follow_old_links() -> Check {
    use std::os::unix::fs::symlink;
    let up = TcpListener::bind("127.0.0.1:0").await?;
    let relay = start(&up, scope(CodexAppServer))?;
    let dir = tempfile::tempdir_in("/tmp")?;
    let private = dir.path().canonicalize()?;
    let config = private.join(".codex");
    let outside = tempfile::tempdir_in("/tmp")?;
    let sentinel = outside.path().join("config.toml");
    fs::write(&sentinel, "sentinel")?;
    symlink(outside.path(), &config)?;
    let mut command = Command::new("not-executed");
    assert!(relay.configure(&mut command, &private).is_err());
    fs::remove_file(&config)?;
    fs::create_dir(&config)?;
    fs::set_permissions(&config, fs::Permissions::from_mode(0o700))?;
    symlink(&sentinel, config.join("config.toml"))?;
    relay.configure(&mut command, &private)?;
    assert_eq!(fs::read_to_string(&sentinel)?, "sentinel");
    assert!(config.join("config.toml").symlink_metadata()?.is_file());
    Ok(())
}

#[test]
fn drop_join_observes_worker_panic_and_error_without_leaking_secrets() -> Check {
    let string_secret = format!("secret {KEY} hex-relay-deadbeef");
    let str_line = inference_relay::drop_panic_line(&KEY);
    let owned_line = inference_relay::drop_panic_line(&string_secret);
    let other_line = inference_relay::drop_panic_line(&42u32);
    assert_eq!(
        str_line,
        "hex-agent RELAY drop worker_panic payload_kind=str"
    );
    assert_eq!(
        owned_line,
        "hex-agent RELAY drop worker_panic payload_kind=string"
    );
    assert_eq!(
        other_line,
        "hex-agent RELAY drop worker_panic payload_kind=non_string"
    );
    for line in [str_line, owned_line, other_line] {
        assert!(!line.contains(KEY) && !line.contains("hex-relay-deadbeef"));
    }

    let panics_before = Relay::worker_join_panics();
    let errors_before = Relay::worker_run_errors();

    let panic_str_handle = std::thread::Builder::new()
        .name("relay-test-panic-str".into())
        .spawn(|| std::panic::resume_unwind(Box::new(KEY)))?;
    let relay_panic_str = Relay {
        scope: Arc::new(scope(CodexAppServer)),
        token: Arc::default(),
        port: 0,
        worker: Some(panic_str_handle),
    };
    drop(relay_panic_str);
    let panics_after_str = Relay::worker_join_panics();
    assert!(panics_after_str > panics_before);

    let owned_payload = format!("secret {KEY}");
    let panic_owned_handle = std::thread::Builder::new()
        .name("relay-test-panic-string".into())
        .spawn(move || std::panic::resume_unwind(Box::new(owned_payload)))?;
    let relay_panic_owned = Relay {
        scope: Arc::new(scope(CodexAppServer)),
        token: Arc::default(),
        port: 0,
        worker: Some(panic_owned_handle),
    };
    drop(relay_panic_owned);
    assert!(Relay::worker_join_panics() > panics_after_str);

    let err_handle = std::thread::Builder::new()
        .name("relay-test-worker-err".into())
        .spawn(|| Err("hex-agent RELAY drop worker_error reason=worker_runtime_error"))?;
    let relay_err = Relay {
        scope: Arc::new(scope(CodexAppServer)),
        token: Arc::default(),
        port: 0,
        worker: Some(err_handle),
    };
    drop(relay_err);
    assert!(Relay::worker_run_errors() > errors_before);

    let ok_handle = std::thread::Builder::new()
        .name("relay-test-worker-ok".into())
        .spawn(|| Ok(()))?;
    let relay_ok = Relay {
        scope: Arc::new(scope(CodexAppServer)),
        token: Arc::default(),
        port: 0,
        worker: Some(ok_handle),
    };
    drop(relay_ok);
    Ok(())
}
