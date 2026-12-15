//! Subject and byte-count checks for the additive Wave 3.2 DTOs.
use crate::{
    pair::{bound, chunk_len, sha256_hex},
    v3::id,
    workspace,
};
use hex_protocol::{
    CommandRequest as C, CommandResponse as A, QueryRequest as Q, QueryResponse as S, *,
};

pub fn timeline(entry: &TimelineEntry) -> bool {
    if !serde_json::to_vec(entry).is_ok_and(|b| b.len() <= 32768) {
        return false;
    }
    let session_id = &entry.session_id;
    let attachments = match &entry.kind {
        TimelineEntryKind::SwitchoverNotice { trace } => return session_id == &trace.session_id,
        TimelineEntryKind::WorkspaceChanged { previous, current } => {
            return [previous, current]
                .into_iter()
                .all(|w| w.is_unbound() || bound(w));
        }
        TimelineEntryKind::UserMessage {
            reply_to,
            attachments,
            ..
        } => {
            if reply_to
                .as_ref()
                .is_some_and(|r| !crate::v3::reply(session_id, r) || r.target_seq >= entry.seq)
            {
                return false;
            }
            attachments
        }
        _ => return true,
    };
    attachments.iter().all(|a| match a {
        MessageAttachment::StagedAsset {
            display_name,
            byte_len,
            preview_hash,
            attachment_id,
            folder_file_count,
            ..
        } => {
            id(attachment_id)
                && workspace::public_text(attachment_id)
                && crate::files::safe(display_name)
                && byte_len.get() != 0
                && preview_hash.as_ref().is_none_or(|h| sha256_hex(h.as_str()))
                && folder_file_count.is_none_or(|n| n <= 500)
                && serde_json::to_vec(a).is_ok_and(|b| b.len() < 1024)
        }
        _ => true,
    })
}

pub fn valid_query(q: &Q) -> bool {
    match q {
        Q::ReadAttachmentPreview {
            preview_hash: hash,
            offset,
            max_bytes,
        }
        | Q::ReadAvatar {
            avatar_hash: hash,
            offset,
            max_bytes,
        } => {
            sha256_hex(hash.as_str())
                && (1..=MAX_MEDIA_CHUNK_BYTES).contains(&max_bytes.get())
                && offset.checked_add(1).is_some()
        }
        _ => true,
    }
}
fn image(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    )
}
pub fn query(q: &Q, s: &S) -> bool {
    match (q, s) {
        (Q::GetAppSettings, S::AppSettings { settings }) => crate::settings::valid(settings),
        (
            Q::ReadAttachmentPreview {
                preview_hash: h,
                offset: o,
                max_bytes,
            },
            S::AttachmentPreviewChunk {
                preview_hash: hash,
                mime_type,
                total_bytes,
                offset,
                data_base64,
                next_offset,
                done,
            },
        )
        | (
            Q::ReadAvatar {
                avatar_hash: h,
                offset: o,
                max_bytes,
            },
            S::AvatarChunk {
                avatar_hash: hash,
                mime_type,
                total_bytes,
                offset,
                data_base64,
                next_offset,
                done,
            },
        ) => {
            valid_query(q)
                && h == hash
                && o == offset
                && image(mime_type)
                && (!matches!(q, Q::ReadAvatar { .. })
                    || total_bytes.get() <= MAX_AVATAR_TOTAL_BYTES)
                && chunk_len(data_base64).is_some_and(|n| {
                    let end = o.get() + n;
                    n <= max_bytes.get()
                        && end <= total_bytes.get()
                        && *done == (end == total_bytes.get())
                        && if *done {
                            next_offset.is_none()
                        } else {
                            next_offset.is_some_and(|v| v.get() == end)
                        }
                })
        }
        _ => false,
    }
}
pub fn valid(c: &C) -> bool {
    match c {
        C::SendMessage {
            attachments,
            attachment_tokens,
            ..
        } => crate::media::valid_attachments(attachments, attachment_tokens),
        C::UpdateSessionMeta {
            session_id,
            title,
            pinned,
            archived,
        } => id(session_id.as_str()) && (title.is_some() || pinned.is_some() || archived.is_some()),
        C::ResolveToolApproval {
            session_id,
            approval_id,
            ..
        } => id(session_id.as_str()) && id(approval_id.as_str()),
        C::HandoffSession { session_id, .. } | C::SetSessionPermissionMode { session_id, .. } => {
            id(session_id.as_str())
        }
        C::SetContextPolicy {
            session_id,
            auto_compact_threshold_pct,
            working_budget_tokens,
        } => {
            id(session_id.as_str())
                && auto_compact_threshold_pct.is_none_or(|v| (50..=90).contains(&v))
                && working_budget_tokens.is_none_or(|n| n.get() > 0)
        }
        C::UploadAvatar { target, crop, .. } => {
            avatar(target)
                && crop.is_none_or(|r| {
                    (0.0..1.0).contains(&r.x)
                        && (0.0..1.0).contains(&r.y)
                        && r.size > 0.0
                        && r.size <= 1.0
                })
        }
        C::DeleteAvatar { target } | C::GenerateAvatar { target, .. } => avatar(target),
        C::UpdateAppSettings { patch, .. } => {
            crate::settings::valid(&crate::settings::patched(AppSettings::default(), patch))
        }
        C::RemoveMcpServer { server_id } => id(server_id.as_str()),
        C::AddMcpServer {
            name,
            transport,
            secret_refs,
            ..
        } => {
            id(name)
                && workspace::public_text(name)
                && secret_refs
                    .iter()
                    .all(|r| workspace::public_text(&r.redacted_label))
                && match transport {
                    McpServerTransportSpec::Stdio {
                        command,
                        args,
                        env_keys,
                    } => {
                        id(command)
                            && workspace::non_secret(command)
                            && args.iter().all(|s| {
                                workspace::non_secret(s) && !s.chars().any(char::is_control)
                            })
                            && env_keys.iter().all(|k| {
                                id(k) && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                            })
                    }
                    McpServerTransportSpec::StreamableHttp { endpoint_url } => {
                        crate::v3::endpoint(endpoint_url, false)
                            || crate::v3::endpoint(endpoint_url, true)
                    }
                }
        }
        C::CreateSkill {
            name,
            trigger_description,
            body_markdown,
            ..
        } => {
            id(name)
                && workspace::public_text(name)
                && !name.contains(':')
                && id(trigger_description)
                && !body_markdown.trim().is_empty()
                && workspace::non_secret(body_markdown)
        }
        _ => true,
    }
}

fn avatar(t: &AvatarTarget) -> bool {
    match t {
        AvatarTarget::Bot { bot_id } => id(bot_id.as_str()),
        AvatarTarget::Group { group_id } => id(group_id.as_str()),
    }
}
fn summary(s: &SessionSummary, sid: &SessionId) -> bool {
    &s.session_id == sid
        && s.host_id.is_local()
        && (s.workspace.is_unbound() || bound(&s.workspace))
}

pub fn command(c: &C, a: &A) -> bool {
    match (c, a) {
        (
            C::UpdateSessionMeta {
                session_id,
                title,
                pinned,
                archived,
            },
            A::SessionMetaUpdated { summary: s },
        ) => {
            summary(s, session_id)
                && title.as_ref().is_none_or(|t| t == &s.title)
                && pinned.is_none_or(|b| b == s.pinned)
                && archived.is_none_or(|b| b == s.archived)
        }
        (
            C::SetSessionPermissionMode {
                session_id, mode, ..
            },
            A::SessionPermissionModeUpdated {
                session_id: s,
                mode: m,
            },
        ) => session_id == s && mode == m,
        (C::HandoffSession { session_id, .. }, A::SessionHandedOff { summary: s, .. }) => {
            crate::approval::v7(s.session_id.as_str())
                && &s.session_id != session_id
                && s.parent_session_id.as_ref() == Some(session_id)
                && summary(s, &s.session_id)
        }
        (
            C::ResolveToolApproval {
                session_id,
                approval_id,
                resolution,
                ..
            },
            A::ToolApprovalResolved {
                session_id: s,
                approval_id: i,
                resolution: r,
                ..
            },
        ) => session_id == s && approval_id == i && resolution == r,
        (
            C::SetContextPolicy {
                session_id,
                auto_compact_threshold_pct,
                working_budget_tokens,
            },
            A::ContextPolicyUpdated {
                session_id: s,
                auto_compact_threshold_pct: p,
                working_budget_tokens: b,
            },
        ) => {
            session_id == s
                && auto_compact_threshold_pct.is_none_or(|v| Some(v) == *p)
                && working_budget_tokens.is_none_or(|v| Some(v) == *b)
        }
        (
            C::UploadAvatar { target, .. } | C::GenerateAvatar { target, .. },
            A::AvatarUpdated { target: t, avatar },
        ) => target == t && sha256_hex(avatar.hash.as_str()) && image(&avatar.mime_type),
        (C::DeleteAvatar { target }, A::AvatarDeleted { target: t }) => target == t,
        (C::SetImageGenerationRoute { route, .. }, A::ImageGenerationRouteUpdated { route: r }) => {
            route == r
        }
        (C::UpdateAppSettings { patch, .. }, A::AppSettingsUpdated { settings }) => {
            crate::settings::valid(settings)
                && crate::settings::patched(settings.clone(), patch) == *settings
        }
        (
            C::AddMcpServer {
                name,
                workspace_scope_id,
                shared_across_sessions,
                idle_timeout_ms,
                max_rss_bytes,
                secret_refs,
                ..
            },
            A::McpServerAdded { server: s },
        ) => {
            id(s.server_id.as_str())
                && sha256_hex(s.server_fingerprint.as_str())
                && name == &s.name
                && workspace_scope_id == &s.workspace_scope_id
                && shared_across_sessions == &s.shared_across_sessions
                && secret_refs == &s.secret_refs
                && idle_timeout_ms.is_none_or(|t| t == s.idle_timeout_ms)
                && max_rss_bytes.is_none_or(|m| m == s.max_rss_bytes)
        }
        (C::RemoveMcpServer { server_id }, A::McpServerRemoved { server_id: s }) => server_id == s,
        (
            C::CreateSkill {
                name,
                trigger_description,
                scope,
                slash_command,
                lifecycle_hook,
                ..
            },
            A::SkillCreated { skill: s },
        ) => {
            name == &s.name
                && trigger_description == &s.trigger_description
                && scope == &s.scope
                && slash_command == &s.slash_command
                && lifecycle_hook == &s.lifecycle_hook
                && sha256_hex(s.content_digest.as_str())
        }
        (C::DedupeMemories { dry_run, .. }, A::MemoriesDeduped { dry_run: b, .. }) => dry_run == b,
        _ => false,
    }
}
