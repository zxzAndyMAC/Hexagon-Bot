use super::*;

pub(super) fn add_server(
    p: &mut Peer,
    scope: Option<WorkspaceScopeId>,
    idle: Option<SafeU64>,
    refs: Vec<SecretRefDescriptor>,
) -> Test<McpServerSummary> {
    use p2_b::{attest, digest};
    let transport = McpServerTransportSpec::Stdio {
        command: "inert-fixture".into(),
        args: vec![],
        env_keys: vec![],
    };
    let max = Some(SafeU64::from(134_217_728_u32));
    let spec = ("local", &transport, &scope, false, idle, max, &refs);
    let approved = digest(&spec)?;
    let kind = "AddMcpServer";
    let ticket = attest(
        p,
        kind,
        &approved.to_hex(),
        scope
            .as_ref()
            .map_or_else(|| "global".into(), ToString::to_string),
        approved,
        digest(&(kind, &spec))?,
    )?;
    let A::McpServerAdded { server } = p.cmd(C::AddMcpServer {
        name: "local".into(),
        transport,
        workspace_scope_id: scope,
        shared_across_sessions: false,
        idle_timeout_ms: idle,
        max_rss_bytes: max,
        secret_refs: refs,
        host_approval_receipt_id: Some(ticket),
    })?
    else {
        return Err("registration".into());
    };
    assert_eq!(server.server_fingerprint.as_str(), approved.to_hex());
    assert!(!server.enabled);
    assert_eq!(server.state, McpServerState::Dormant);
    Ok(server)
}

#[test]
fn persisted_mcp_without_an_exact_host_is_dormant_not_an_unknown_id() -> Test {
    use hex_daemon::transport::HostServices;
    use wave::{Host, servers};

    let h = home()?;
    let root = h.path().join("runtime");
    let mut d = Host::start(&root, HostServices::default())?;
    let mut p = d.client()?;
    let server = add_server(&mut p, None, None, vec![])?;
    d.stop()?;

    let marker = h.path().join("builtin");
    let host = wave::registration(
        HostServices::default(),
        "local",
        None,
        &marker,
        134_217_728,
        None,
    )?;
    let mut d = Host::start(&root, host)?;
    let mut p = d.client()?;
    let list = servers(&mut p, None)?;
    assert_eq!(list.len(), 2);
    assert!(list.contains(&server));
    let control = |server_id| C::ControlMcpServer {
        server_id,
        action: McpServerControlAction::Enable { secret_ref: None },
    };
    assert_eq!(
        p.call(control(server.server_id.clone()))?,
        Err(ErrorCode::BackendUnavailable)
    );
    let builtin = list
        .iter()
        .find(|v| v.server_id != server.server_id)
        .ok_or("builtin")?;
    assert_eq!(
        p.call(C::RemoveMcpServer {
            server_id: builtin.server_id.clone(),
        })?,
        Err(ErrorCode::Unauthorized)
    );
    let base = p.bots()?.remove(0);
    p.cmd(C::UpsertBot {
        bot_id: Some(base.bot_id),
        display_name: "Local Bot".into(),
        color_token: base.color_token,
        soul_markdown: base.soul.markdown,
        fallback_chain_id: base.fallback_chain_id,
        tool_permissions: base.tool_permissions,
        default_workspace_id: None,
        capability_overrides: Some(vec![CapabilityOverride {
            target: CapabilityOverrideTarget::McpServer {
                server_id: server.server_id.clone(),
            },
            mode: CapabilityOverrideMode::ForceEnable,
        }]),
        look_around: None,
    })?;
    let session = p.direct()?;
    assert_eq!(
        p.call(send_text(&session, "Check"))?,
        Err(ErrorCode::Unauthorized)
    );
    assert!(p.load(&session)?.entries.is_empty());
    p.cmd(C::RemoveMcpServer {
        server_id: server.server_id.clone(),
    })?;
    assert_eq!(
        p.call(control(server.server_id))?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(servers(&mut p, None)?.len(), 1);
    assert!(!marker.exists());
    d.stop()
}
