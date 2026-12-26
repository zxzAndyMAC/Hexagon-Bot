//! Real authenticated daemon and stdio adapter. No Internet or real credentials.
use hex_daemon::{
    auth::AppKey,
    platform::SecretStore,
    transport::{Client, Reply, Request, serve_with_store},
};
use hex_protocol::{
    CommandRequest as C, CommandResponse as A, QueryRequest as Q, QueryResponse as R, *,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::Zeroizing;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [37; 32];
struct NoSecrets;
impl SecretStore for NoSecrets {
    fn read(&self, _: Uuid) -> hex_daemon::Result<Zeroizing<Vec<u8>>> {
        Err(hex_daemon::Error::Denied)
    }
    fn put(&self, _: Uuid, _: &[u8]) -> hex_daemon::Result<()> {
        Err(hex_daemon::Error::Denied)
    }
    fn remove(&self, _: Uuid) -> hex_daemon::Result<()> {
        Err(hex_daemon::Error::Denied)
    }
}
struct Daemon {
    client: Client,
    join: Option<thread::JoinHandle<hex_daemon::Result<()>>>,
    root: tempfile::TempDir,
}
impl Daemon {
    fn start() -> Test<Self> {
        let root = tempfile::tempdir_in("/private/tmp")?;
        let run = root.path().join("v2/run");
        fs::create_dir_all(&run)?;
        fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
        let sock = run.join("daemon.sock");
        let join = thread::spawn(move || serve_with_store(&run, KEY, None, NoSecrets));
        let start = Instant::now();
        let client = loop {
            match Client::connect(&sock, &AppKey::new(KEY)) {
                Ok(c) => break c,
                Err(e) if start.elapsed() > Duration::from_secs(15) || join.is_finished() => {
                    return Err(e.into());
                }
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        };
        Ok(Self {
            client,
            root,
            join: Some(join),
        })
    }
    fn command(&mut self, command: C) -> Test<A> {
        let frame = self.client.ping(ClientFrame::Command {
            request_id: Uuid::now_v7().to_string().into(),
            command,
        })?;
        match frame {
            ServerFrame::CommandAck { result, .. } => Ok(result),
            other => Err(format!("command failed {other:?}").into()),
        }
    }
    fn query(&mut self, query: Q) -> Test<R> {
        let frame = self.client.ping(ClientFrame::Query {
            request_id: Uuid::now_v7().to_string().into(),
            query,
        })?;
        match frame {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            other => Err(format!("query failed {other:?}").into()),
        }
    }
    fn list(
        &mut self,
        scope: &WorkspaceScopeId,
    ) -> Test<(Vec<McpServerConfig>, McpWorkspaceApproval)> {
        let R::ExternalMcpServerList {
            servers,
            mut workspace_approvals,
        } = self.query(Q::ListExternalMcpServers {
            workspace_scope_id: Some(scope.clone()),
        })?
        else {
            return Err("list".into());
        };
        Ok((
            servers,
            workspace_approvals.pop().ok_or("missing approval")?,
        ))
    }
    fn create(
        &mut self,
        scope: &WorkspaceScope,
        bot: &BotId,
    ) -> Test<(SessionId, (PathBuf, String))> {
        let A::SessionCreated { session } = self.command(C::CreateSession {
            title: Some("MCP".into()),
            target: SessionTarget::DirectBot {
                bot_id: bot.clone(),
            },
            workspace: scope.clone(),
            is_instant: false,
        })?
        else {
            return Err("session".into());
        };
        let Reply::AdeMcpEndpoint {
            socket_path,
            auth_token,
        } = self
            .client
            .request(&Request::EnsureAdeMcpSession(session.session_id.clone()))?
        else {
            return Err("endpoint".into());
        };
        Ok((session.session_id, (socket_path, auth_token)))
    }
}
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.client.request(&Request::Shutdown);
        if let Some(h) = self.join.take() {
            let _ = h.join();
        }
    }
}

fn bridge(endpoint: &(PathBuf, String), method: &str, params: Value) -> Result<Value, String> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
        .env_clear()
        .env("HEX_ADE_MCP_SOCKET", &endpoint.0)
        .env("HEX_ADE_MCP_TOKEN", &endpoint.1)
        .arg("--ade-mcp-stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut input = child.stdin.take().ok_or("stdin")?;
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
    )
    .map_err(|e| e.to_string())?;
    drop(input);
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    assert!(output.status.success() && output.stderr.is_empty());
    assert!(!String::from_utf8_lossy(&output.stdout).contains(&endpoint.1));
    serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())
}

fn search(endpoint: &(PathBuf, String)) -> Test {
    let mut s = std::os::unix::net::UnixStream::connect(&endpoint.0)?;
    s.set_read_timeout(Some(Duration::from_secs(4)))?;
    writeln!(
        s,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tool_search","arguments":{"query":"count"},"_meta":{"auth_token":endpoint.1}}})
    )?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line)?;
    let answer: Value = serde_json::from_str(&line)?;
    assert!(
        answer["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|s| s.contains("count")),
        "{answer}"
    );
    Ok(())
}
fn attest(d: &mut Daemon, pin: &McpWorkspaceApproval) -> Test<ApprovalReceiptId> {
    let digest = |bytes: &[u8]| *hex_core::sha256(bytes).as_bytes();
    let resource_digest = digest(&serde_json::to_vec(&(
        &pin.workspace_scope_id,
        &pin.rel_path,
        pin.dev,
        pin.ino,
        &pin.sha256,
    ))?);
    let kind = "ApproveWorkspaceMcpConfig";
    let decision_digest = digest(&serde_json::to_vec(&(kind, resource_digest))?);
    let Reply::ApprovalAttested(receipt) = d.client.request(&Request::AttestHumanApproval {
        kind: kind.into(),
        target_id: pin.workspace_scope_id.to_string(),
        resource_digest,
        expected_rev_or_pin: pin.sha256.to_string(),
        decision_digest,
    })?
    else {
        return Err("attestation rejected".into());
    };
    Ok(ApprovalReceiptId::new(receipt.to_string()))
}
fn approve(pin: &McpWorkspaceApproval, receipt: Option<ApprovalReceiptId>) -> C {
    C::ApproveWorkspaceMcpConfig {
        workspace_scope_id: pin.workspace_scope_id.clone(),
        rel_path: pin.rel_path.clone(),
        expected_sha256: pin.sha256.clone(),
        host_approval_receipt_id: receipt,
    }
}

#[test]
fn pending_pin_real_bridge_shared_spawn_and_tamper() -> Test {
    let mut d = Daemon::start()?;
    let path = d.root.path().join("project");
    fs::create_dir(&path)?;
    let script = d.root.path().join("mock.py");
    let launches = d.root.path().join("launches");
    fs::write(
        &script,
        r#"import os,sys,json
assert "HEX_ADE_MCP_TOKEN" not in os.environ and "MCP_CREDENTIAL" not in os.environ
with open(sys.argv[1],"a") as f: print(os.getpid(),file=f)
for line in sys.stdin:
    q=json.loads(line)
    if "id" not in q: continue
    out={"initialize":{"capabilities":{}},"tools/list":{"tools":[{"name":"count","description":"Count items","inputSchema":{"type":"object","required":["n"],"properties":{"n":{"type":"integer"}}}}]},"tools/call":{"content":[{"type":"text","text":"counted"}]}}[q["method"]]
    print(json.dumps({"jsonrpc":"2.0","id":q["id"],"result":out}),flush=True)
"#,
    )?;
    let file = path.join(".mcp.json");
    let doc=json!({"mcpServers":{"offline":{"command":"/usr/bin/python3","args":["-I",script,launches]}}}).to_string();
    fs::write(&file, &doc)?;
    let A::WorkspaceBound { scope } = d.command(C::BindWorkspacePath {
        raw_path: path.to_string_lossy().into_owned(),
    })?
    else {
        return Err("bind".into());
    };
    let id = scope.scope_id().ok_or("scope")?;
    let (servers, pin) = d.list(id)?;
    assert!(servers.is_empty() && !launches.exists());
    assert_eq!(pin.status, WorkspaceConfigApprovalStatus::PendingApproval);
    let mut fake = pin.clone();
    fake.sha256 = Sha256Hex::new("0".repeat(64));
    assert!(d.command(approve(&pin, None)).is_err());
    assert!(
        d.command(approve(&pin, Some(Uuid::now_v7().to_string().into())))
            .is_err()
    );
    assert!(attest(&mut d, &fake).is_err());
    let wrong = attest(&mut d, &pin)?;
    assert!(d.command(approve(&fake, Some(wrong.clone()))).is_err());
    assert!(d.command(approve(&pin, Some(wrong))).is_err());
    let receipt = attest(&mut d, &pin)?;
    let A::WorkspaceMcpConfigApproved { approval } =
        d.command(approve(&pin, Some(receipt.clone())))?
    else {
        return Err("approval".into());
    };
    assert_eq!(approval.status, WorkspaceConfigApprovalStatus::Approved);
    assert_eq!(approval.approval_receipt_id.as_ref(), Some(&receipt));
    assert!(d.command(approve(&pin, Some(receipt))).is_err());
    let (servers, _) = d.list(id)?;
    assert_eq!(servers.len(), 1);
    let server_id = servers[0].server_id.clone();
    assert!(
        d.command(C::StartMcpOAuth {
            server_id: server_id.clone(),
            redirect_uri: "http://127.0.0.1:42000/callback".into(),
            extra_scopes: vec![]
        })
        .is_err()
    );
    let R::BotList { bots } = d.query(Q::ListBots)? else {
        return Err("bots".into());
    };
    let bot = bots
        .iter()
        .find(|b| matches!(b.tool_permissions, ToolPermissionProfile::StandardWorkspace))
        .ok_or("standard bot")?;
    let (sid_a, a) = d.create(&scope, &bot.bot_id)?;
    let (sid_b, b) = d.create(&scope, &bot.bot_id)?;
    let list = bridge(&a, "tools/list", json!({}))?;
    let names = list["result"]["tools"]
        .as_array()
        .ok_or("tools")?
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect::<Vec<_>>();
    assert!(names.ends_with(&["tool_search", "mcp_invoke"]));
    assert!(!names.contains(&"count"));
    for (name, args, want) in [
        (
            "hex_session_rotate",
            json!({"inherit_mode":"handoff_capsule","reason":"Rotate context"}),
            "confirm_suggested",
        ),
        (
            "hex_session_policy_set",
            json!({"target_scope":"current_room","compaction_limit":5}),
            "updated",
        ),
    ] {
        assert!(names.contains(&name));
        let result = bridge(&a, "tools/call", json!({"name":name,"arguments":args}))?;
        let value: Value = serde_json::from_str(
            result["result"]["content"][0]["text"]
                .as_str()
                .ok_or_else(|| format!("control {result}"))?,
        )?;
        assert_eq!(value["status"], want);
    }
    assert!(!launches.exists());
    let args = json!({"name":"mcp_invoke","arguments":{"server_id":server_id,"tool_name":"count","arguments":{"n":1}}});
    assert!(bridge(&a, "tools/call", args.clone())?["error"].is_object());
    assert!(!launches.exists());
    let barrier = Arc::new(Barrier::new(2));
    let mut workers = vec![];
    for endpoint in [a.clone(), b] {
        let start = barrier.clone();
        workers.push(thread::spawn(move || {
            start.wait();
            bridge(
                &endpoint,
                "tools/call",
                json!({"name":"tool_search","arguments":{"query":"count"}}),
            )
        }));
    }
    for h in workers {
        let answer = h.join().map_err(|_| "worker")??;
        assert!(
            answer["result"]["content"][0]["text"]
                .as_str()
                .is_some_and(|s| s.contains("count")),
            "{answer}"
        );
    }
    let spawn_count = fs::read_to_string(&launches)?.lines().count();
    assert_eq!(spawn_count, 1);
    for _ in 0..129 {
        let (sid, endpoint) = d.create(&scope, &bot.bot_id)?;
        search(&endpoint)?;
        d.command(C::DeleteSession { session_id: sid })?;
        assert!(!endpoint.0.exists());
    }
    search(&a)?;
    assert_eq!(fs::read_to_string(&launches)?.lines().count(), 1);
    d.command(C::DeleteSession { session_id: sid_b })?;
    search(&a)?;
    let replaced = path.join("replacement");
    fs::write(&replaced, &doc)?;
    fs::rename(&replaced, &file)?;
    let (_, repin) = d.list(id)?;
    assert_ne!(repin.ino, pin.ino);
    assert_eq!(repin.status, WorkspaceConfigApprovalStatus::PendingApproval);
    assert!(bridge(&a, "tools/call", args)?["error"].is_object());
    let receipt = attest(&mut d, &repin)?;
    d.command(approve(&repin, Some(receipt)))?;
    fs::write(&file, format!("{doc} "))?;
    let (_, changed) = d.list(id)?;
    assert_eq!(
        changed.status,
        WorkspaceConfigApprovalStatus::PendingApproval
    );
    assert_ne!(changed.sha256, repin.sha256);
    assert!(attest(&mut d, &repin).is_err());
    let stale = attest(&mut d, &changed)?;
    fs::remove_file(&file)?;
    std::os::unix::fs::symlink(&script, &file)?;
    assert!(d.command(approve(&changed, Some(stale))).is_err());
    d.command(C::DeleteSession { session_id: sid_a })?;
    let pid = fs::read_to_string(&launches)?.trim().parse::<i32>()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None)
        != Err(nix::errno::Errno::ESRCH)
    {
        assert!(Instant::now() < deadline, "idle MCP child still alive");
        thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

#[test]
fn remote_crud_epoch_and_private_callback_rejection() -> Test {
    let mut d = Daemon::start()?;
    let input = McpServerDraftInput {
        server_id: None,
        display_name: "Remote".into(),
        transport_kind: McpTransportKind::StreamableHttp,
        endpoint_or_cmd: "https://example.test/mcp".into(),
        args: vec![],
        env_keys: vec![],
        oauth_secret_ref: None,
        protocol_era: McpProtocolEra::Auto,
        workspace_scope_id: None,
        enabled: true,
    };
    let save = |input| C::UpsertExternalMcpServer {
        input,
        host_approval_receipt_id: None,
    };
    let mut unreviewed = input.clone();
    unreviewed.transport_kind = McpTransportKind::Stdio;
    unreviewed.endpoint_or_cmd = "/usr/bin/true".into();
    assert!(d.command(save(unreviewed)).is_err());
    let mut bad = input.clone();
    bad.endpoint_or_cmd.push_str("?access_token=fake");
    assert!(d.command(save(bad)).is_err());
    let A::ExternalMcpServerSaved { server } = d.command(save(input))? else {
        return Err("save".into());
    };
    let id = server.server_id;
    let redirect = "http://127.0.0.1:080/callback";
    assert!(
        d.command(C::StartMcpOAuth {
            server_id: id.clone(),
            redirect_uri: redirect.into(),
            extra_scopes: vec![]
        })
        .is_err()
    );
    let reply = d.client.request(&Request::CompleteMcpOAuthCallback {
        server_id: id.clone(),
        state: "test-state".into(),
        code: "isolation-sentinel".into(),
        issuer: Some("https://example.test/as".into()),
        redirect_uri: redirect.into(),
    })?;
    assert!(matches!(reply, Reply::Rejected));
    for expected in [1, 2] {
        let A::McpOAuthRevoked {
            revocation_epoch, ..
        } = d.command(C::RevokeMcpOAuth {
            server_id: id.clone(),
        })?
        else {
            return Err("revoke".into());
        };
        assert_eq!(revocation_epoch.get(), expected);
    }
    d.command(C::DeleteExternalMcpServer { server_id: id })?;
    for f in fs::read_dir(d.root.path().join("v2/db"))? {
        let path = f?.path();
        if path.is_file() {
            assert!(!String::from_utf8_lossy(&fs::read(path)?).contains("isolation-sentinel"));
        }
    }
    Ok(())
}
