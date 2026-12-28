//! Registration stores an inert, approved spec. Only trusted launcher registrations
//! can supply executable processes and last-hop secret resolvers.
use super::*;
use hex_core::harness_primitives as h;

fn validate_transport(spec: &McpServerTransportSpec) -> Result<()> {
    match spec {
        McpServerTransportSpec::Stdio {
            command,
            args,
            env_keys,
        } => {
            valid(
                command.len() <= 1024
                    && !command.chars().any(char::is_control)
                    && args.len() <= 128
                    && env_keys.len() <= 64,
            )?;
            clean(command)?;
            for arg in args {
                valid(arg.len() <= 2048 && !arg.chars().any(char::is_control))?;
                clean(arg)?;
            }
            for name in env_keys {
                valid(
                    (1..=128).contains(&name.len())
                        && !name.as_bytes()[0].is_ascii_digit()
                        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
                )?;
            }
        }
        McpServerTransportSpec::StreamableHttp { endpoint_url } => {
            hex_core::SecretRedactor::new()
                .inspect(endpoint_url)
                .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
            valid(
                endpoint_url.starts_with("https://")
                    || hex_agent::provider_loopback::is_loopback(endpoint_url),
            )?;
            hex_agent::provider_url::preview(hex_agent::Api::OpenAiChat, endpoint_url)
                .map_err(|_| Error::Invalid)?;
        }
    }
    Ok(())
}

pub(super) fn command(db: &Connection, c: C, approved: bool) -> Result<A> {
    match c {
        C::AddMcpServer {
            name,
            transport,
            workspace_scope_id,
            shared_across_sessions,
            idle_timeout_ms,
            max_rss_bytes,
            secret_refs,
            ..
        } if approved => {
            valid(
                name.len() <= 128 && !name.chars().any(char::is_control) && secret_refs.len() <= 32,
            )?;
            clean(&name)?;
            validate_transport(&transport)?;
            for r in &secret_refs {
                let label = &r.redacted_label;
                valid(label.len() <= 128 && !label.chars().any(char::is_control))?;
                clean(label.strip_prefix("keychain:").unwrap_or(label))?;
                if let Some(id) = &r.credential_handle_id {
                    let handle = uuid::Uuid::parse_str(id.as_str()).map_err(|_| Error::Invalid)?;
                    valid(handle.get_version_num() == 7 && handle.to_string() == id.as_str())?;
                }
            }
            let fingerprint = hex_core::sha256(
                json(&(
                    &name,
                    &transport,
                    &workspace_scope_id,
                    shared_across_sessions,
                    idle_timeout_ms,
                    max_rss_bytes,
                    &secret_refs,
                ))?
                .as_bytes(),
            );
            let server = McpServerSummary {
                server_id: fresh().into(),
                name,
                server_fingerprint: fingerprint.to_hex().into(),
                workspace_scope_id,
                enabled: false,
                shared_across_sessions,
                state: McpServerState::Dormant,
                cached_tool_count: 0,
                cached_tools: vec![],
                idle_timeout_ms: idle_timeout_ms.unwrap_or(safe(h::DEFAULT_MCP_IDLE_TIMEOUT_MS)?),
                scale_to_zero_remaining_ms: None,
                observed_rss_bytes: SafeU64::ZERO,
                max_rss_bytes: max_rss_bytes.unwrap_or(safe(256 * 1024 * 1024)?),
                spawn_count: SafeU64::ZERO,
                secret_refs,
                lazy_search_active: false,
                exposed_schema_bytes: None,
            };
            valid(server.max_rss_bytes > SafeU64::ZERO && server.idle_timeout_ms > SafeU64::ZERO)?;
            multiplexer::approved::insert(db, transport, server)
        }
        C::CreateSkill { .. } if approved => manifests::create(db, c),
        C::DeleteSkill { name, scope } => manifests::delete(db, name, scope),
        C::DedupeMemories {
            workspace_scope_id,
            bot_id,
            dry_run,
        } => notes::dedupe(db, workspace_scope_id, bot_id, dry_run),
        _ => Err(Error::Denied),
    }
}
