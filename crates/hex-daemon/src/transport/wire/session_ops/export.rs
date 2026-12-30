//! Read-only sanitized chunked Markdown session export (`<= MAX_MEDIA_CHUNK_BYTES`).
use super::*;
use hex_core::{
    ExportAttachmentSummary, ExportMessage, ExportMessageSpeaker, ExportToolSummary,
    MarkdownExportInput, SecretRedactor, render_sanitized_markdown, slice_markdown_chunk,
};
use std::collections::HashMap;

fn attachment_summary(att: &MessageAttachment) -> ExportAttachmentSummary {
    match att {
        MessageAttachment::FileRef { display_path, .. } => ExportAttachmentSummary {
            display_name: display_path.clone(),
            kind_label: "file".into(),
        },
        MessageAttachment::ElementAnnotation { .. } => ExportAttachmentSummary {
            display_name: "element-annotation".into(),
            kind_label: "annotation".into(),
        },
        MessageAttachment::StagedAsset {
            display_name,
            asset_kind,
            ..
        } => ExportAttachmentSummary {
            display_name: display_name.clone(),
            kind_label: match asset_kind {
                AttachmentKind::Image => "image",
                AttachmentKind::Document => "document",
                AttachmentKind::Folder => "folder",
            }
            .into(),
        },
    }
}

fn workspace_label(scope: &WorkspaceScope) -> Option<String> {
    match scope {
        WorkspaceScope::Unbound => None,
        WorkspaceScope::GitRepo { display_name, .. }
        | WorkspaceScope::Directory { display_name, .. } => Some(display_name.clone()),
    }
}

pub(super) fn export_markdown(
    k: &Kernel,
    session_id: SessionId,
    include_tool_summaries: bool,
    offset: Option<SafeU64>,
    max_bytes: Option<SafeU64>,
) -> Result<R> {
    k.store.db.call(move |db| {
        let mut summary = SessionSummary::get(db, &session_id)?;
        sessions::project_labels(db, std::slice::from_mut(&mut summary))?;
        let bot_names: HashMap<BotId, String> = Bot::all(db)?
            .into_iter()
            .map(|b| (b.bot_id, b.display_name))
            .collect();
        let mut stmt =
            db.prepare("SELECT body FROM wire_timeline WHERE session=? ORDER BY seq ASC")?;
        let rows = stmt.query_map([session_id.as_str()], |r| r.get::<_, String>(0))?;
        let mut messages = Vec::new();
        for row in rows {
            let entry = sessions::history_entry(db, &session_id, row?)?;
            let ts_label = format!("{}ms", entry.timestamp_ms.get());
            match entry.kind {
                TimelineEntryKind::UserMessage {
                    text, attachments, ..
                } => {
                    messages.push(ExportMessage {
                        seq: entry.seq.get(),
                        speaker: ExportMessageSpeaker::User,
                        speaker_name: "User".into(),
                        timestamp_label: ts_label,
                        text,
                        attachments: attachments.iter().map(attachment_summary).collect(),
                        tool_summaries: Vec::new(),
                    });
                }
                TimelineEntryKind::AssistantMessage {
                    bot_id,
                    text,
                    tool_receipts,
                    ..
                } => {
                    let speaker_name = bot_names
                        .get(&bot_id)
                        .cloned()
                        .unwrap_or_else(|| "Assistant".into());
                    let tool_summaries = if include_tool_summaries {
                        tool_receipts
                            .into_iter()
                            .map(|r| ExportToolSummary {
                                tool_name: r.tool_name,
                                summary: r.summary,
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    messages.push(ExportMessage {
                        seq: entry.seq.get(),
                        speaker: ExportMessageSpeaker::Assistant,
                        speaker_name,
                        timestamp_label: ts_label,
                        text,
                        attachments: Vec::new(),
                        tool_summaries,
                    });
                }
                TimelineEntryKind::SystemNotice { message, .. } => {
                    messages.push(ExportMessage {
                        seq: entry.seq.get(),
                        speaker: ExportMessageSpeaker::System,
                        speaker_name: "System".into(),
                        timestamp_label: ts_label,
                        text: message,
                        attachments: Vec::new(),
                        tool_summaries: Vec::new(),
                    });
                }
                TimelineEntryKind::SwitchoverNotice { .. }
                | TimelineEntryKind::WorkspaceChanged { .. }
                | TimelineEntryKind::ContextEpochDivider { .. }
                | TimelineEntryKind::CliInteropDelta { .. } => {}
            }
        }
        let input = MarkdownExportInput {
            session_title: summary.title,
            workspace_display_name: workspace_label(&summary.workspace),
            include_tool_summaries,
            messages,
        };
        let rendered = render_sanitized_markdown(&input, &SecretRedactor::new());
        let chunk = slice_markdown_chunk(
            &rendered.markdown,
            offset.map_or(0, SafeU64::get),
            max_bytes.map(SafeU64::get),
        )
        .map_err(|_| Error::Invalid)?;
        Ok(R::SessionMarkdownChunk {
            session_id,
            suggested_filename: rendered.suggested_filename,
            content_sha256: Sha256Hex::new(rendered.content_sha256),
            total_bytes: safe(chunk.total_bytes)?,
            offset: safe(chunk.offset)?,
            markdown_chunk: chunk.markdown_chunk,
            next_offset: chunk.next_offset.map(safe).transpose()?,
            done: chunk.done,
        })
    })
}
