use super::*;
use McpServerControlAction::*;
use hex_core::{AutonomyLevel::*, AutonomyPolicy, sha256};
use hex_daemon::{
    mcp::{Credential, Server, Tool},
    transport::HostServices,
};
use mcp::add_server;
use wave::{Host, control, servers};

fn launcher(pid: &Path) -> Test<Server> {
    let script = r#"import json, os, sys
with open(sys.argv[1], 'w') as marker:
    marker.write(str(os.getpid()))
responses = {
    'initialize': {'protocolVersion':'2025-03-26', 'capabilities':{'tools':{}},
                   'serverInfo':{'name':'native', 'version':'1'}},
    'tools/list': {'tools':[{'name':'run', 'inputSchema':{}}]}
}
for request in map(json.loads, sys.stdin):
    if 'id' in request:
        reply = responses[request['method']]
        print(json.dumps({'jsonrpc':'2.0', 'id':request['id'], 'result':reply}), flush=True)
"#;
    Ok(Server {
        program: "/usr/bin/python3".into(),
        args: vec![
            "-I".into(),
            "-u".into(),
            "-c".into(),
            script.into(),
            pid.to_str().ok_or("path")?.into(),
        ],
        workspace: None,
        policy: AutonomyPolicy::new(L3, L2),
        rss_limit: 134_217_728,
        credential: None,
    })
}

fn mount(host: HostServices, spec: &McpServerSummary, server: Server) -> Test<HostServices> {
    Ok(host.with_approved_mcp(
        spec.server_id.clone(),
        spec.server_fingerprint.clone(),
        spec.workspace_scope_id.clone(),
        server,
        vec![Tool {
            name: "run".into(),
            description: "fixture".into(),
            schema_sha256: sha256(b"{}").to_hex(),
            minimum_tier: 2,
        }],
    )?)
}

fn reaped_pid(marker: &Path) -> Test<bool> {
    let pid = std::fs::read_to_string(marker)?.parse()?;
    Ok(
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None)
            == Err(nix::errno::Errno::ESRCH),
    )
}

#[test]
fn approved_same_name_slots_keep_distinct_processes_schemas_and_lifetimes() -> Test {
    let h = home()?;
    let root = h.path().join("runtime");
    let marker = h.path().join("pid");
    let mut d = Host::start(&root, HostServices::default())?;
    let mut p = d.client()?;
    let a = add_server(&mut p, None, Some(60_000_u32.into()), vec![])?;
    let b = add_server(&mut p, None, Some(60_000_u32.into()), vec![])?;
    assert_ne!(a.server_id, b.server_id);
    assert_eq!(a.server_fingerprint, b.server_fingerprint);
    d.stop()?;

    let services = || -> Test<_> {
        let host = mount(HostServices::default(), &a, launcher(&marker)?)?;
        let host = mount(host, &b, launcher(&marker)?)?;
        Ok(host.with_mcp_schema(a.server_id.as_str(), "run", "{}")?)
    };
    let mut d = Host::start(&root, services()?)?;
    let mut p = d.client()?;
    let list = servers(&mut p, None)?;
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(|v| v.cached_tool_count == 1 && !v.enabled));
    let enable = Enable { secret_ref: None };
    control(&mut p, &b.server_id, enable.clone())?;
    assert_eq!(p.bots()?.remove(0).estimated_mcp_context_tokens, 0);
    control(&mut p, &a.server_id, enable.clone())?;
    assert_eq!(p.bots()?.remove(0).estimated_mcp_context_tokens, 31);
    assert!(!marker.exists());
    let warm = control(&mut p, &a.server_id, Wake)?;
    assert!(matches!(warm.state, McpServerState::Warm { .. }));
    assert_eq!(warm.server_id, a.server_id);
    assert_eq!(warm.server_fingerprint, a.server_fingerprint);
    assert_eq!(warm.idle_timeout_ms, a.idle_timeout_ms);
    assert!(
        warm.scale_to_zero_remaining_ms
            .is_some_and(|v| v.get() <= 60_000)
    );
    let list = servers(&mut p, None)?;
    let other = list
        .iter()
        .find(|v| v.server_id == b.server_id)
        .ok_or("b")?;
    assert_eq!(other.state, McpServerState::Dormant);
    assert_eq!(other.spawn_count, SafeU64::ZERO);
    assert!(control(&mut p, &a.server_id, Reclaim)?.enabled);
    assert!(reaped_pid(&marker)?);
    assert!(!control(&mut p, &a.server_id, Disable)?.enabled);
    d.stop()?;

    let mut d = Host::start(&root, services()?)?;
    let mut p = d.client()?;
    let list = servers(&mut p, None)?;
    assert_eq!(list.len(), 2);
    for item in list {
        assert!(!item.enabled);
        assert_eq!(item.spawn_count, SafeU64::ZERO);
        assert_eq!(item.state, McpServerState::Dormant);
    }
    control(&mut p, &a.server_id, enable)?;
    control(&mut p, &a.server_id, Wake)?;
    p.cmd(C::RemoveMcpServer {
        server_id: a.server_id.clone(),
    })?;
    assert!(reaped_pid(&marker)?);
    let left = servers(&mut p, None)?;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].server_id, b.server_id);
    assert_eq!(
        p.call(C::ControlMcpServer {
            server_id: a.server_id.clone(),
            action: Wake,
        })?,
        Err(ErrorCode::Unauthorized)
    );
    d.stop()
}

#[test]
fn mismatched_mounts_stay_inert_and_do_not_resolve_credentials() -> Test {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let h = home()?;
    let root = h.path().join("runtime");
    let marker = h.path().join("pid");
    let mut d = Host::start(&root, HostServices::default())?;
    let mut p = d.client()?;
    let scope = p.bind(&project(&h)?)?.scope_id().ok_or("scope")?.clone();
    let spec = add_server(&mut p, None, None, vec![])?;
    let reference = SecretRefDescriptor {
        scheme: SecretRefScheme::Keychain,
        redacted_label: "keychain:fixture".into(),
        credential_handle_id: None,
    };
    let sealed = add_server(&mut p, None, None, vec![reference.clone()])?;
    d.stop()?;

    let reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    let credential = Arc::new(Credential::bind(
        hex_core::harness_primitives::SecretRefScheme::Keychain,
        "keychain:fixture",
        move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(zeroize::Zeroizing::new("inert-protected-marker".into()))
        },
    )?);
    let mut wrong_pin = spec.clone();
    wrong_pin.server_fingerprint = sha256(b"other").to_hex().into();
    let mut wrong_scope = spec.clone();
    wrong_scope.workspace_scope_id = Some(scope);
    let mut oversized = launcher(&marker)?;
    oversized.rss_limit += 1;
    let mut extra = launcher(&marker)?;
    extra.credential = Some(credential.clone());
    for (candidate, server) in [
        (&wrong_pin, launcher(&marker)?),
        (&wrong_scope, launcher(&marker)?),
        (&spec, oversized),
        (&spec, extra),
    ] {
        let host = mount(HostServices::default(), candidate, server)?;
        let host = mount(host, &sealed, launcher(&marker)?)?;
        let mut d = Host::start(&root, host)?;
        let mut p = d.client()?;
        assert_eq!(servers(&mut p, None)?, vec![spec.clone(), sealed.clone()]);
        for item in [&spec, &sealed] {
            assert_eq!(
                p.call(C::ControlMcpServer {
                    server_id: item.server_id.clone(),
                    action: Enable {
                        secret_ref: item.secret_refs.first().cloned()
                    },
                })?,
                Err(ErrorCode::BackendUnavailable)
            );
        }
        d.stop()?;
    }
    let mut server = launcher(&marker)?;
    server.credential = Some(credential);
    let mut d = Host::start(&root, mount(HostServices::default(), &sealed, server)?)?;
    let mut p = d.client()?;
    assert_eq!(
        p.call(C::ControlMcpServer {
            server_id: sealed.server_id.clone(),
            action: Enable { secret_ref: None },
        })?,
        Err(ErrorCode::Unauthorized)
    );
    control(
        &mut p,
        &sealed.server_id,
        Enable {
            secret_ref: Some(reference),
        },
    )?;
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    assert!(!marker.exists());
    control(&mut p, &sealed.server_id, Wake)?;
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    d.stop()
}

#[test]
fn scoped_mount_obeys_approved_idle_timeout_and_does_not_survive_rebind() -> Test {
    let h = home()?;
    let root = h.path().join("runtime");
    let path = project(&h)?;
    let marker = h.path().join("pid");
    let mut d = Host::start(&root, HostServices::default())?;
    let mut p = d.client()?;
    let scope = p.bind(&path)?.scope_id().ok_or("scope")?.clone();
    let spec = add_server(&mut p, Some(scope.clone()), Some(1_500_u32.into()), vec![])?;
    d.stop()?;

    let host = mount(HostServices::default(), &spec, launcher(&marker)?)?;
    let mut d = Host::start(&root, host)?;
    let mut p = d.client()?;
    assert_eq!(servers(&mut p, Some(scope.clone()))?, vec![spec.clone()]);
    let enable = C::ControlMcpServer {
        server_id: spec.server_id.clone(),
        action: Enable { secret_ref: None },
    };
    assert_eq!(p.call(enable.clone())?, Err(ErrorCode::BackendUnavailable));
    d.stop()?;

    let mut server = launcher(&marker)?;
    server.workspace = Some(hex_core::WorkspaceScopeId::from_digest(
        scope
            .as_str()
            .split_once('-')
            .ok_or("scope")?
            .1
            .parse()
            .map_err(|_| "digest")?,
    ));
    let mut d = Host::start(&root, mount(HostServices::default(), &spec, server)?)?;
    let mut p = d.client()?;
    p.cmd(enable.clone())?;
    let warm = control(&mut p, &spec.server_id, Wake)?;
    assert!(matches!(warm.state, McpServerState::Warm { .. }));
    let start = Instant::now();
    loop {
        let item = servers(&mut p, Some(scope.clone()))?.remove(0);
        if item.state == McpServerState::Dormant && reaped_pid(&marker)? {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(6));
        std::thread::sleep(Duration::from_millis(50));
    }
    p.cmd(C::UnbindWorkspace {
        workspace_scope_id: scope.clone(),
    })?;
    assert_eq!(p.bind(&path)?.scope_id(), Some(&scope));
    assert!(servers(&mut p, Some(scope))?.is_empty());
    assert_eq!(p.call(enable)?, Err(ErrorCode::Unauthorized));
    assert_eq!(
        p.call(C::RemoveMcpServer {
            server_id: spec.server_id,
        })?,
        Err(ErrorCode::Unauthorized)
    );
    d.stop()
}

#[test]
fn changed_declaration_cannot_reuse_the_stored_pin_or_runtime_state() -> Test {
    let h = home()?;
    let root = h.path().join("runtime");
    let marker = h.path().join("pid");
    let mut d = Host::start(&root, HostServices::default())?;
    let spec = add_server(&mut d.client()?, None, None, vec![])?;
    d.stop()?;
    let db = rusqlite::Connection::open_with_flags(
        root.join("main.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    assert_eq!(
        db.execute(
            "UPDATE wire_records SET body=json_set(body,
             '$.transport.command','changed', '$.summary.enabled',json('true'))
             WHERE kind='Registration' AND id=?",
            [spec.server_id.as_str()],
        )?,
        1
    );
    drop(db);
    let host = mount(HostServices::default(), &spec, launcher(&marker)?)?;
    let mut d = Host::start(&root, host)?;
    let mut p = d.client()?;
    assert_eq!(servers(&mut p, None)?, vec![spec.clone()]);
    assert_eq!(
        p.call(C::ControlMcpServer {
            server_id: spec.server_id.clone(),
            action: Enable { secret_ref: None },
        })?,
        Err(ErrorCode::BackendUnavailable)
    );
    assert_eq!(
        p.call(C::RemoveMcpServer {
            server_id: spec.server_id.clone(),
        })?,
        Err(ErrorCode::BackendUnavailable)
    );
    assert_eq!(servers(&mut p, None)?, vec![spec]);
    assert!(!marker.exists());
    d.stop()
}
