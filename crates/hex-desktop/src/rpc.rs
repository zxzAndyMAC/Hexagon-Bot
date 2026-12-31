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
        TimelineEntryKind::AssistantMessage {
            text,
            full_text_bytes,
            full_text_sha256,
            ..
        } => {
            return workspace::checked_text(text, 32768, workspace::TextKind::Assistant)
                && match (full_text_bytes, full_text_sha256) {
                    (None, None) => true,
                    (Some(bytes), Some(hash)) => {
                        entry.seq.get() > 0
                            && !text.is_empty()
                            && (text.len() as u64) < bytes.get()
                            && bytes.get() <= MAX_ASSISTANT_FULL_TEXT_BYTES
                            && sha256_hex(hash.as_str())
                    }
                    _ => false,
                };
        }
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
        TimelineEntryKind::ContextEpochDivider {
            rotation_id,
            scope,
            epoch_no,
            capsule_id,
            measurement_source,
            ..
        } => {
            return crate::approval::v7(rotation_id)
                && valid_epoch_rotation_scope(scope)
                && *epoch_no >= 1
                && capsule_id.as_deref().is_none_or(crate::approval::v7)
                && workspace::source_safe_text(measurement_source, 128);
        }
        TimelineEntryKind::CliInteropDelta {
            lease_id,
            backend_id,
            summary,
            ..
        } => {
            return crate::approval::v7(lease_id.as_str())
                && id(backend_id.as_str())
                && &summary.lease_id == lease_id
                && summary
                    .goal
                    .as_deref()
                    .is_none_or(|g| workspace::source_safe_text(g, MAX_CLI_INTEROP_SUMMARY_BYTES))
                && summary.edits.len() <= MAX_CLI_RECONCILE_ITEMS
                && summary.pending.len() <= MAX_CLI_RECONCILE_ITEMS;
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
        Q::ReadTimelineEntryTextChunk {
            session_id,
            seq,
            offset,
            max_bytes,
        } => {
            id(session_id.as_str())
                && seq.get() > 0
                && offset.get() <= MAX_ASSISTANT_FULL_TEXT_BYTES
                && (4..=MAX_TIMELINE_TEXT_CHUNK_BYTES).contains(&max_bytes.get())
        }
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
        Q::ListContextEpochs { session_id, .. } => crate::approval::v7(session_id.as_str()),
        Q::GetEpochCapsule {
            session_id,
            capsule_id,
        } => crate::approval::v7(session_id.as_str()) && crate::approval::v7(capsule_id.as_str()),
        Q::GetEpochPolicy { session_id } => session_id
            .as_ref()
            .is_none_or(|sid| crate::approval::v7(sid.as_str())),
        _ => true,
    }
}

pub(crate) fn valid_epoch_rotation_scope(scope: &EpochRotationScope) -> bool {
    match scope {
        EpochRotationScope::SingleBot { bot_id } => {
            id(bot_id.as_str()) && bot_id.as_str().len() <= 128
        }
        EpochRotationScope::SelectedBots { bot_ids } => {
            if bot_ids.is_empty() || bot_ids.len() > MAX_EPOCH_SELECTED_BOTS {
                return false;
            }
            let mut seen = std::collections::HashSet::with_capacity(bot_ids.len());
            bot_ids.iter().all(|bot_id| {
                id(bot_id.as_str()) && bot_id.as_str().len() <= 128 && seen.insert(bot_id.as_str())
            })
        }
        EpochRotationScope::WholeRoom => true,
    }
}

pub(crate) fn valid_epoch_capsule_digest(digest: &EpochCapsuleDigest) -> bool {
    let valid_list = |items: &[String]| {
        items.len() <= MAX_EPOCH_CAPSULE_LIST_ITEMS
            && items
                .iter()
                .all(|item| workspace::source_safe_text(item, MAX_EPOCH_CAPSULE_FIELD_BYTES))
    };
    workspace::source_safe_text(&digest.goal, MAX_EPOCH_CAPSULE_FIELD_BYTES)
        && workspace::source_safe_text(&digest.approved_plan_ref, MAX_EPOCH_CAPSULE_FIELD_BYTES)
        && valid_list(&digest.architecture_decisions)
        && valid_list(&digest.touched_files)
        && valid_list(&digest.verified_tests)
        && valid_list(&digest.open_issues)
        && digest.receipts.len() <= MAX_EPOCH_CAPSULE_RECEIPTS
        && digest.receipts.iter().all(|receipt| {
            id(&receipt.tool_name)
                && receipt.tool_name.len() <= 128
                && workspace::source_safe_text(&receipt.summary, MAX_EPOCH_CAPSULE_FIELD_BYTES)
                && receipt.affected_target.as_deref().is_none_or(|target| {
                    workspace::source_safe_text(target, MAX_EPOCH_CAPSULE_FIELD_BYTES)
                })
                && receipt
                    .digest
                    .as_ref()
                    .is_none_or(|hash| sha256_hex(hash.as_str()))
        })
        && serde_json::to_vec(digest)
            .is_ok_and(|bytes| bytes.len() <= MAX_EPOCH_CAPSULE_DIGEST_BYTES)
}

fn valid_bot_context_epoch_summary(
    summary: &BotContextEpochSummary,
    expected_session: &SessionId,
) -> bool {
    crate::approval::v7(summary.context_epoch_id.as_str())
        && &summary.session_id == expected_session
        && id(summary.bot_id.as_str())
        && summary.bot_id.as_str().len() <= 128
        && summary.epoch_no >= 1
        && summary
            .rotation_id
            .as_ref()
            .is_none_or(|rid| crate::approval::v7(rid.as_str()))
        && summary
            .parent_context_epoch_id
            .as_ref()
            .is_none_or(|pid| crate::approval::v7(pid.as_str()))
        && summary
            .capsule_id
            .as_ref()
            .is_none_or(|cid| crate::approval::v7(cid.as_str()))
        && summary
            .title
            .as_deref()
            .is_none_or(|title| workspace::source_safe_text(title, MAX_EPOCH_TITLE_BYTES))
}

fn valid_bot_context_usage_entry(entry: &BotContextUsageEntry) -> bool {
    id(entry.bot_id.as_str())
        && entry.bot_id.as_str().len() <= 128
        && entry
            .context_epoch_id
            .as_ref()
            .is_none_or(|cid| crate::approval::v7(cid.as_str()))
        && entry.epoch_no >= 1
        && entry.used_pct <= 100
        && workspace::source_safe_text(&entry.measurement_source, 128)
}

fn valid_epoch_capsule_view(capsule: &EpochCapsuleView, expected_session: &SessionId) -> bool {
    crate::approval::v7(capsule.capsule_id.as_str())
        && &capsule.session_id == expected_session
        && id(capsule.bot_id.as_str())
        && capsule.bot_id.as_str().len() <= 128
        && crate::approval::v7(capsule.context_epoch_id.as_str())
        && capsule
            .focus_hint
            .as_deref()
            .is_none_or(|hint| workspace::source_safe_text(hint, MAX_EPOCH_FOCUS_HINT_BYTES))
        && valid_epoch_capsule_digest(&capsule.digest)
        && sha256_hex(capsule.capsule_sha256.as_str())
}
fn image(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    )
}
pub fn valid_stt_model_status(status: &SttModelStatus) -> bool {
    !status.display_name.trim().is_empty()
        && status.display_name.len() <= 128
        && !status.display_name.chars().any(char::is_control)
        && match &status.phase {
            SttModelDownloadPhase::Downloading {
                downloaded_bytes,
                total_bytes,
            } => total_bytes.is_none_or(|total| *downloaded_bytes <= total),
            SttModelDownloadPhase::Failed { reason } => {
                !reason.trim().is_empty()
                    && reason.len() <= 512
                    && !reason.chars().any(char::is_control)
            }
            SttModelDownloadPhase::NotInstalled
            | SttModelDownloadPhase::Verifying
            | SttModelDownloadPhase::Ready { .. } => true,
        }
}

pub fn valid_active_runs(runs: &[ActiveRunEntry]) -> bool {
    runs.len() <= MAX_ACTIVE_RUNS
        && runs.iter().all(|run| {
            id(run.session_id.as_str())
                && id(run.turn_id.as_str())
                && id(run.bot_id.as_str())
                && run.group_id.as_ref().is_none_or(|g| id(g.as_str()))
                && run.group_task_id.as_ref().is_none_or(|t| id(t.as_str()))
                && run.session_title.len() <= 256
                && !run.session_title.chars().any(char::is_control)
                && run.current_tool_name.as_deref().is_none_or(|name| {
                    !name.trim().is_empty()
                        && name.len() <= 128
                        && !name.chars().any(char::is_control)
                })
                && run.updated_at_ms >= run.started_at_ms
        })
        && serde_json::to_vec(runs).is_ok_and(|b| b.len() <= MAX_ACTIVE_RUNS_FRAME_BYTES)
}

fn valid_voice_transcription(result: &VoiceTranscriptionResult) -> bool {
    result.raw_text.len() <= MAX_VOICE_TRANSCRIPT_BYTES
        && result
            .polished_text
            .as_deref()
            .is_none_or(|text| text.len() <= MAX_VOICE_TRANSCRIPT_BYTES)
        && (!result.used_polish || result.polished_text.is_some())
        && result.fallback_reason.as_deref().is_none_or(|r| {
            !r.trim().is_empty() && r.len() <= 256 && !r.chars().any(char::is_control)
        })
        && result.duration_ms.get() <= MAX_VOICE_DURATION_MS
}

// The authenticated bridge scans the body with the live peer's context.
pub(crate) fn chunk_pair(q: &Q, s: &S) -> bool {
    match (q, s) {
        (
            Q::ReadTimelineEntryTextChunk {
                session_id,
                seq,
                offset,
                max_bytes,
            },
            S::TimelineEntryTextChunk {
                session_id: sid,
                seq: actual_seq,
                offset: start,
                total_bytes,
                content_sha256,
                text_chunk,
                next_offset,
                done,
            },
        ) => {
            valid_query(q)
                && session_id == sid
                && seq == actual_seq
                && offset == start
                && (1..=MAX_ASSISTANT_FULL_TEXT_BYTES).contains(&total_bytes.get())
                && sha256_hex(content_sha256.as_str())
                && text_chunk.len() <= max_bytes.get() as usize
                && start
                    .checked_add(text_chunk.len() as u64)
                    .is_some_and(|end| {
                        if *done {
                            end == *total_bytes && next_offset.is_none()
                        } else {
                            *start < end && end < *total_bytes && *next_offset == Some(end)
                        }
                    })
        }
        _ => false,
    }
}

const WINDOW: usize = 96;
const MAX_HISTORY_SESSION_ID: usize = 96;

fn decode_sha256_bytes(hex: &str) -> Option<[u8; 32]> {
    let raw = hex.as_bytes();
    if raw.len() != 64 {
        return None;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = (nibble(raw[i * 2])? << 4) | nibble(raw[i * 2 + 1])?;
    }
    Some(out)
}

// Keep exact bytes (including session IDs) in fixed storage. Oversize IDs
// retain strict standalone validation, never a truncated or hashed identity.
struct Tail {
    session: [u8; MAX_HISTORY_SESSION_ID],
    session_len: u8,
    seq: u64,
    hash: [u8; 32],
    next: u32,
    total: u32,
    bytes: [u8; WINDOW],
    len: u8,
    inside_word: bool,
}

impl Drop for Tail {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.bytes.zeroize();
    }
}

#[derive(Default)]
pub(crate) struct History([Option<Tail>; 8]);

const _: () = assert!(size_of::<std::sync::Mutex<History>>() <= 2048);

impl History {
    fn find(&self, sid: &SessionId, seq: SafeU64, hash: &Sha256Hex, next: u64) -> Option<usize> {
        let digest = decode_sha256_bytes(hash.as_str())?;
        self.0.iter().position(|slot| {
            slot.as_ref().is_some_and(|t| {
                t.seq == seq.get()
                    && u64::from(t.next) == next
                    && t.hash == digest
                    && &t.session[..usize::from(t.session_len)] == sid.as_str().as_bytes()
            })
        })
    }

    fn remember(
        &mut self,
        (sid, seq, hash): (&SessionId, SafeU64, &Sha256Hex),
        total: SafeU64,
        next: SafeU64,
        text: &str,
        inside_word: bool,
    ) {
        let id = sid.as_str().as_bytes();
        let Some(digest) = decode_sha256_bytes(hash.as_str()) else {
            return;
        };
        if id.len() > MAX_HISTORY_SESSION_ID {
            return;
        }
        let start = text.ceil_char_boundary(text.len().saturating_sub(WINDOW));
        let suffix = &text.as_bytes()[start..];
        let mut tail = Tail {
            session: [0; MAX_HISTORY_SESSION_ID],
            session_len: id.len() as u8,
            seq: seq.get(),
            hash: digest,
            total: total.get() as u32,
            next: next.get() as u32,
            bytes: [0; WINDOW],
            len: suffix.len() as u8,
            inside_word: if start == 0 {
                inside_word
            } else {
                workspace::word_char(char::from(text.as_bytes()[start - 1]))
            },
        };
        tail.session[..id.len()].copy_from_slice(id);
        tail.bytes[..suffix.len()].copy_from_slice(suffix);
        let existing = self.find(sid, seq, hash, next.get());
        let i = existing
            .or_else(|| self.0.iter().position(Option::is_none))
            .unwrap_or(self.0.len() - 1);
        self.0[..=i].rotate_right(1);
        // A reordered fragment ending at this cursor must not erase known context.
        if existing.is_none() || self.0[0].as_ref().is_none_or(|old| old.len < tail.len) {
            self.0[0] = Some(tail);
        }
    }

    // Called only after authenticating and pairing the complete frame.
    pub(crate) fn accept(&mut self, result: &S) -> bool {
        match result {
            S::SessionLoaded { snapshot } => {
                for entry in &snapshot.entries {
                    if let TimelineEntryKind::AssistantMessage {
                        text,
                        full_text_bytes: Some(total),
                        full_text_sha256: Some(hash),
                        ..
                    } = &entry.kind
                    {
                        self.remember(
                            (&entry.session_id, entry.seq, hash),
                            *total,
                            (text.len() as u32).into(),
                            text,
                            false,
                        );
                    }
                }
            }
            S::TimelineEntryTextChunk {
                session_id,
                seq,
                content_sha256,
                offset,
                total_bytes,
                text_chunk,
                next_offset,
                ..
            } => {
                let hit = self.find(session_id, *seq, content_sha256, offset.get());
                let mut joined =
                    zeroize::Zeroizing::new(String::with_capacity(WINDOW + text_chunk.len()));
                let mut inside = false;
                if let Some(t) = hit.and_then(|i| self.0[i].as_ref()) {
                    if u64::from(t.total) != total_bytes.get() {
                        return false;
                    }
                    let Ok(prefix) = std::str::from_utf8(&t.bytes[..usize::from(t.len)]) else {
                        return false;
                    };
                    joined.push_str(prefix);
                    inside = t.inside_word;
                }
                joined.push_str(text_chunk);
                if !workspace::history_text(&joined, inside) {
                    return false;
                }
                if let Some(i) = hit {
                    self.0[i] = None;
                }
                if let Some(next) = next_offset {
                    self.remember(
                        (session_id, *seq, content_sha256),
                        *total_bytes,
                        *next,
                        &joined,
                        inside,
                    );
                }
            }
            _ => return false,
        }
        true
    }
}

pub fn query(q: &Q, s: &S) -> bool {
    match (q, s) {
        (Q::GetAppSettings, S::AppSettings { settings }) => {
            crate::settings::valid(settings)
                && crate::bridge::valid_voice_settings(&settings.voice)
                && settings.default_epoch_policy.is_valid()
        }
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
        (
            Q::ListGroupTasks {
                group_id,
                session_id,
                ..
            },
            S::GroupTaskList { tasks, .. },
        ) => tasks.iter().all(|t| {
            group_id.as_ref().is_none_or(|g| g == &t.group_id)
                && session_id
                    .as_ref()
                    .is_none_or(|sid| t.session_id.as_ref() == Some(sid))
        }),
        (Q::GetGroupTask { task_id, .. }, S::GroupTaskDetail { task, comments, .. }) => {
            task_id == &task.task_id && comments.iter().all(|c| task_id == &c.task_id)
        }
        (
            Q::SearchHistory {
                session_id,
                workspace_scope_id,
                ..
            },
            S::HistorySearchResults { hits, .. },
        ) => hits.iter().all(|h| {
            session_id.as_ref().is_none_or(|sid| sid == &h.session_id)
                && workspace_scope_id
                    .as_ref()
                    .is_none_or(|w| h.workspace_scope_id.as_ref() == Some(w))
                && h.highlight_ranges
                    .iter()
                    .all(|r| r.is_valid_for_text(&h.snippet))
        }),
        (Q::ReadTimelineEntryTextChunk { .. }, S::TimelineEntryTextChunk { text_chunk, .. }) => {
            chunk_pair(q, s) && workspace::history_text(text_chunk, false)
        }
        (
            Q::ExportSessionMarkdown {
                session_id,
                offset,
                max_bytes,
                ..
            },
            S::SessionMarkdownChunk {
                session_id: sid,
                content_sha256,
                total_bytes,
                offset: actual_offset,
                markdown_chunk,
                next_offset,
                done,
                ..
            },
        ) => {
            let requested_offset = offset.unwrap_or(SafeU64::ZERO);
            let limit = max_bytes.map_or(MAX_MEDIA_CHUNK_BYTES, SafeU64::get);
            session_id == sid
                && sha256_hex(content_sha256.as_str())
                && requested_offset == *actual_offset
                && (markdown_chunk.len() as u64) <= limit
                && requested_offset
                    .checked_add(markdown_chunk.len() as u64)
                    .is_some_and(|end| {
                        if *done {
                            end == *total_bytes && next_offset.is_none()
                        } else {
                            !markdown_chunk.is_empty()
                                && end < *total_bytes
                                && *next_offset == Some(end)
                        }
                    })
        }
        (Q::GetWorkspaceContextPolicy { session_id }, S::WorkspaceContextPolicy { policy }) => {
            session_id == &policy.session_id && policy.builtin_shield_active
        }
        (Q::GetSessionDraft { session_id }, S::SessionDraft { draft }) => {
            draft.as_ref().is_none_or(|d| {
                let stashed_len = d.stashed_text.as_deref().map_or(0, str::len);
                session_id == &d.session_id
                    && valid_draft_queue(&d.text, d.stashed_text.as_deref(), &d.queued_messages)
                    && d.text.len() <= MAX_SESSION_DRAFT_TEXT_BYTES
                    && stashed_len <= MAX_SESSION_DRAFT_STASHED_BYTES
                    && d.text.len().saturating_add(stashed_len) <= MAX_SESSION_DRAFT_COMBINED_BYTES
                    && d.attachments.len() <= MAX_SESSION_DRAFT_ATTACHMENTS
                    && d.attachments.iter().all(|att| {
                        sha256_hex(&att.attachment_id)
                            && crate::files::safe(&att.display_name)
                            && att
                                .preview_hash
                                .as_ref()
                                .is_none_or(|h| sha256_hex(h.as_str()))
                            && (!att.missing || att.resend_token.is_none())
                            && att.resend_token.as_ref().is_none_or(|t| {
                                id(t.as_str()) && t.as_str().len() <= MAX_SESSION_DRAFT_TOKEN_BYTES
                            })
                    })
            })
        }
        (Q::CheckAppUpdate, S::AppUpdateInfo { info }) => {
            id(&info.current_version)
                && id(&info.channel)
                && info
                    .payload_sha256
                    .as_ref()
                    .is_none_or(|h| sha256_hex(h.as_str()))
        }
        (Q::GetUiResumeState, S::UiResumeState { state }) => {
            state.open_session_ids.len() <= MAX_UI_RESUME_OPEN_SESSIONS
                && serde_json::to_vec(state).is_ok_and(|b| b.len() <= MAX_UI_RESUME_STATE_BYTES)
        }
        (
            Q::RefreshQuotaWindows { backend_id },
            S::QuotaWindows {
                backend_id: b,
                windows,
                ..
            },
        ) => backend_id == b && crate::v3::quotas(b, windows),
        (Q::GetStorageSummary, S::StorageSummary { summary }) => {
            summary.reclaimable_bytes.get() <= summary.total_bytes.get()
                && summary
                    .buckets
                    .iter()
                    .all(|b| b.reclaimable_bytes.get() <= b.bytes.get())
        }
        (Q::QueryAuditLog { filter, limit, .. }, S::AuditLogPage { entries, .. }) => {
            entries.len() <= usize::from(*limit)
                && entries.iter().all(|e| {
                    id(&e.entry_id)
                        && e.title.len() <= MAX_AUDIT_LOG_TITLE_BYTES
                        && e.detail.len() <= MAX_AUDIT_LOG_DETAIL_BYTES
                        && filter.category.is_none_or(|c| c == e.category)
                        && filter
                            .session_id
                            .as_ref()
                            .is_none_or(|sid| e.session_id.as_ref() == Some(sid))
                })
                && serde_json::to_vec(entries).is_ok_and(|b| b.len() <= MAX_AUDIT_LOG_PAGE_BYTES)
        }
        (Q::ExportConfigBackup, S::ConfigBackupExported { backup }) => {
            backup.redacted
                && backup.secret_fields_omitted
                && sha256_hex(backup.checksum_sha256.as_str())
                && backup.payload_json.len() <= MAX_CONFIG_BACKUP_PAYLOAD_BYTES
        }
        (Q::PreviewConfigBackupImport { .. }, S::ConfigBackupPreview { .. }) => true,
        (Q::ScanEcosystemConfigs { .. }, S::EcosystemScanResult { items, .. }) => items
            .iter()
            .all(|i| id(&i.item_id) && id(&i.name) && workspace::public_text(&i.name)),
        (Q::ListSlashCommands { .. }, S::SlashCommandCatalog { commands }) => commands
            .iter()
            .all(|c| id(&c.command) && sha256_hex(c.content_digest.as_str())),
        (Q::ListSttModels, S::SttModelList { models }) => {
            models.len() <= 16 && models.iter().all(valid_stt_model_status)
        }
        (Q::ListActiveRuns, S::ActiveRunList { runs, .. }) => valid_active_runs(runs),
        (
            Q::ResolveWorkspaceGitRemote { workspace_scope_id },
            S::WorkspaceGitRemote {
                workspace_scope_id: wid,
                remote,
            },
        ) => {
            workspace_scope_id == wid
                && remote.as_ref().is_none_or(|r| {
                    !r.host.is_empty()
                        && workspace::public_text(&r.host)
                        && !r.owner.is_empty()
                        && workspace::public_text(&r.owner)
                        && !r.repo.is_empty()
                        && workspace::public_text(&r.repo)
                        && !r.remote_name.is_empty()
                        && workspace::public_text(&r.remote_name)
                })
        }
        (
            Q::FetchGitHubFailedCheckLogs {
                account_scope,
                repository,
                run_id,
                max_bytes,
            },
            S::GitHubFailedCheckLogs {
                account_scope: acct,
                repository: repo,
                run_id: rid,
                log_excerpt,
                redacted,
                ..
            },
        ) => {
            account_scope == acct
                && repository == repo
                && run_id == rid
                && *redacted
                && (log_excerpt.len() as u64)
                    <= u64::from(max_bytes.unwrap_or(MAX_GITHUB_CHECK_LOG_BYTES))
        }
        (
            Q::ReadWorkspaceFileChunk {
                session_id,
                workspace_scope_id,
                rel_path,
                offset_bytes,
                max_bytes,
            },
            S::WorkspaceFileChunk {
                session_id: sid,
                workspace_scope_id: wid,
                rel_path: path,
                chunk_base64,
                offset_bytes: actual_offset,
                chunk_bytes,
                total_bytes,
                sha256,
                eof,
            },
        ) => {
            session_id == sid
                && workspace_scope_id == wid
                && rel_path == path
                && offset_bytes == actual_offset
                && *chunk_bytes <= *max_bytes
                && *chunk_bytes <= MAX_FILE_CHUNK_BYTES
                && total_bytes.get() <= MAX_CHUNKED_FILE_BYTES
                && sha256_hex(sha256.as_str())
                && if *chunk_bytes == 0 {
                    chunk_base64.is_empty() && *eof && offset_bytes == total_bytes
                } else {
                    chunk_len(chunk_base64).is_some_and(|n| {
                        n == u64::from(*chunk_bytes)
                            && offset_bytes.checked_add(n).is_some_and(|end| {
                                end <= *total_bytes && *eof == (end == *total_bytes)
                            })
                    })
                }
        }
        (
            Q::ListManagedProcesses { session_id },
            S::ManagedProcessList {
                session_id: sid,
                processes,
                max_per_session,
            },
        ) => {
            session_id == sid
                && *max_per_session <= MAX_MANAGED_PROCESSES_PER_SESSION
                && processes.len() <= *max_per_session as usize
                && processes.iter().all(|p| {
                    &p.session_id == sid
                        && id(p.proc_id.as_str())
                        && id(p.workspace_scope_id.as_str())
                        && id(&p.run_ref_id)
                        && workspace::non_secret(&p.command_preview)
                        && p.listening_ports.iter().all(|&port| port >= 1)
                })
        }
        (
            Q::ReadManagedProcessLog {
                session_id,
                proc_id,
                cursor,
                max_bytes,
            },
            S::ManagedProcessLog {
                session_id: sid,
                proc_id: pid,
                cursor: actual_cursor,
                next_cursor,
                log_chunk,
                redacted,
                ..
            },
        ) => {
            session_id == sid
                && proc_id == pid
                && cursor == actual_cursor
                && *next_cursor >= *actual_cursor
                && *redacted
                && (log_chunk.len() as u64)
                    <= u64::from(max_bytes.unwrap_or(MAX_MANAGED_PROCESS_LOG_READ_BYTES))
        }
        (
            Q::ListManagedPorts { session_id },
            S::ManagedPortList {
                session_id: sid,
                ports,
                ..
            },
        ) => {
            session_id == sid
                && ports.iter().all(|p| {
                    &p.session_id == sid
                        && p.port >= 1
                        && matches!(p.host.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]")
                        && p.proc_id.as_ref().is_none_or(|pid| id(pid.as_str()))
                })
        }
        (Q::GetGitWorkingStatus { workspace_scope_id }, S::GitWorkingStatus { status }) => {
            workspace_scope_id == &status.workspace_scope_id
                && status.entries.len() <= MAX_GIT_STATUS_ENTRIES
                && status.branch.as_deref().is_none_or(workspace::branch)
        }
        (
            Q::GetGitWorkingDiff {
                workspace_scope_id,
                rel_path,
                staged,
            },
            S::GitWorkingDiff {
                workspace_scope_id: wid,
                staged: actual_staged,
                entry,
                ..
            },
        ) => {
            workspace_scope_id == wid && staged == actual_staged && rel_path == &entry.relative_path
        }
        (
            Q::ListGitBranches {
                workspace_scope_id,
                limit,
            },
            S::GitBranchList {
                workspace_scope_id: wid,
                branches,
                ..
            },
        ) => {
            workspace_scope_id == wid
                && branches.len() <= limit.unwrap_or(MAX_GIT_BRANCH_LIST_LIMIT) as usize
                && branches.iter().all(|b| workspace::branch(&b.name))
        }
        (
            Q::GetGitCommitLog {
                workspace_scope_id,
                limit,
                ..
            },
            S::GitCommitLog {
                workspace_scope_id: wid,
                commits,
                ..
            },
        ) => {
            workspace_scope_id == wid
                && commits.len() <= limit.unwrap_or(MAX_GIT_COMMIT_LOG_LIMIT) as usize
                && commits
                    .iter()
                    .all(|c| !c.oid.is_empty() && workspace::source_safe_text(&c.subject, 4_096))
        }
        (
            Q::ListGitStashes { workspace_scope_id },
            S::GitStashList {
                workspace_scope_id: wid,
                stashes,
            },
        ) => {
            workspace_scope_id == wid
                && stashes
                    .iter()
                    .all(|st| workspace::source_safe_text(&st.message, 4_096))
        }
        (
            Q::QuickOpenFiles {
                workspace_scope_id,
                limit,
                ..
            },
            S::QuickOpenFileList {
                workspace_scope_id: wid,
                hits,
                ..
            },
        ) => {
            workspace_scope_id == wid
                && hits.len() <= limit.unwrap_or(MAX_QUICK_OPEN_LIMIT) as usize
                && hits.iter().all(|h| {
                    h.highlight_ranges
                        .iter()
                        .all(|r| r.is_valid_for_text(&h.rel_path))
                })
        }
        (
            Q::SearchWorkspaceCode {
                workspace_scope_id,
                max_matches,
                ..
            },
            S::WorkspaceCodeSearchResults {
                workspace_scope_id: wid,
                matches,
                ..
            },
        ) => {
            workspace_scope_id == wid
                && matches.len() <= max_matches.unwrap_or(MAX_CODE_SEARCH_MATCHES) as usize
                && matches.iter().all(|m| {
                    workspace::source_safe_text(&m.line_text, 4_096)
                        && m.highlight_ranges
                            .iter()
                            .all(|r| r.is_valid_for_text(&m.line_text))
                })
        }
        (
            Q::GetWorkspaceDiagnostics { workspace_scope_id },
            S::WorkspaceDiagnostics { snapshot },
        ) => {
            workspace_scope_id == &snapshot.workspace_scope_id
                && snapshot
                    .diagnostics
                    .iter()
                    .all(|d| workspace::source_safe_text(&d.message, 8_192))
        }
        (
            Q::InspectWorkspaceEntryForTrash {
                scope_id, rel_path, ..
            },
            S::WorkspaceEntryTrashInfo {
                scope_id: sid,
                info,
            },
        ) => {
            scope_id == sid
                && rel_path == &info.rel_path
                && info.descendant_count <= MAX_TRASH_DESCENDANT_SCAN
        }
        (
            Q::ListContextEpochs { session_id, .. },
            S::ContextEpochList {
                session_id: sid,
                epochs,
                member_usage,
                ..
            },
        ) => {
            session_id == sid
                && epochs
                    .iter()
                    .all(|item| valid_bot_context_epoch_summary(item, sid))
                && member_usage.iter().all(valid_bot_context_usage_entry)
                && serde_json::to_vec(s)
                    .is_ok_and(|bytes| bytes.len() <= MAX_EPOCH_RESPONSE_PAYLOAD_BYTES)
        }
        (
            Q::GetEpochCapsule {
                session_id,
                capsule_id,
            },
            S::EpochCapsuleDetail { capsule },
        ) => {
            session_id == &capsule.session_id
                && capsule_id == &capsule.capsule_id
                && valid_epoch_capsule_view(capsule, session_id)
                && serde_json::to_vec(s)
                    .is_ok_and(|bytes| bytes.len() <= MAX_EPOCH_RESPONSE_PAYLOAD_BYTES)
        }
        (
            Q::GetEpochPolicy { session_id },
            S::EpochPolicyDetail {
                effective,
                room_override,
                global_default,
            },
        ) => {
            effective.is_valid()
                && room_override
                    .as_ref()
                    .is_none_or(EpochRotationPolicy::is_valid)
                && global_default.is_valid()
                && (session_id.is_some() || room_override.is_none())
        }
        (
            Q::ListExternalMcpServers { .. },
            S::ExternalMcpServerList {
                servers,
                workspace_approvals,
            },
        ) => {
            servers.len() <= MAX_EXTERNAL_MCP_SERVERS
                && servers.iter().all(|s| {
                    id(s.server_id.as_str())
                        && workspace::source_safe_text(&s.display_name, 128)
                        && s.oauth_secret_ref
                            .as_ref()
                            .is_none_or(|r| workspace::public_text(&r.redacted_label))
                })
                && workspace_approvals
                    .iter()
                    .all(|a| id(a.workspace_scope_id.as_str()) && sha256_hex(a.sha256.as_str()))
        }
        (
            Q::ListUserHooks { .. },
            S::UserHookList {
                hooks,
                workspace_approvals,
            },
        ) => {
            hooks.len() <= MAX_USER_HOOKS
                && hooks.iter().all(|h| id(&h.hook_id))
                && workspace_approvals
                    .iter()
                    .all(|a| id(a.workspace_scope_id.as_str()) && sha256_hex(a.sha256.as_str()))
        }
        (Q::GetAskWizard { wizard_id }, S::AskWizardDetail { wizard }) => wizard
            .as_ref()
            .is_none_or(|w| &w.wizard_id == wizard_id && valid_ask_wizard_view(w)),
        (
            Q::ListAskWizards { session_id, .. },
            S::AskWizardList {
                session_id: sid,
                wizards,
            },
        ) => {
            session_id == sid
                && wizards
                    .iter()
                    .all(|w| &w.session_id == sid && valid_ask_wizard_view(w))
        }
        (
            Q::ListQuestionBubbles {
                parent_session_id, ..
            },
            S::QuestionBubbleList {
                parent_session_id: sid,
                bubbles,
            },
        ) => {
            parent_session_id == sid
                && bubbles
                    .iter()
                    .all(|b| &b.parent_session_id == sid && valid_question_bubble_view(b))
        }
        (
            Q::GetCliInteropLease { session_id },
            S::CliInteropLeaseDetail {
                session_id: sid,
                lease,
            },
        ) => {
            session_id == sid
                && lease.as_ref().is_none_or(|l| {
                    &l.session_id == sid
                        && crate::approval::v7(l.lease_id.as_str())
                        && id(l.bot_id.as_str())
                        && id(l.backend_id.as_str())
                })
        }
        (Q::ListCliAdapterManifests, S::CliAdapterManifestList { manifests }) => manifests
            .iter()
            .all(|m| id(&m.manifest_id) && m.bin_path.starts_with('/')),
        (
            Q::LspGotoDefinition {
                workspace_scope_id, ..
            }
            | Q::LspFindReferences {
                workspace_scope_id, ..
            },
            S::LspLocations {
                workspace_scope_id: wid,
                locations,
                ..
            },
        ) => {
            workspace_scope_id == wid
                && locations.len() <= MAX_LSP_LOCATIONS
                && locations.iter().all(|l| {
                    !l.rel_path.is_empty()
                        && l.preview
                            .as_deref()
                            .is_none_or(|p| workspace::source_safe_text(p, 1_024))
                })
        }
        (
            Q::LspHover {
                workspace_scope_id,
                rel_path,
                ..
            },
            S::LspHoverResult {
                workspace_scope_id: wid,
                result,
            },
        ) => {
            workspace_scope_id == wid
                && rel_path == &result.rel_path
                && result
                    .contents_markdown
                    .as_deref()
                    .is_none_or(|m| workspace::source_safe_text(m, MAX_LSP_HOVER_BYTES))
        }
        (
            Q::GetRepoMap {
                workspace_scope_id, ..
            },
            S::RepoMapSnapshot { snapshot },
        ) => {
            workspace_scope_id == &snapshot.workspace_scope_id
                && snapshot.total_estimated_tokens <= MAX_REPO_MAP_TOKENS
                && snapshot.static_segment.estimated_tokens <= MAX_REPO_MAP_STATIC_TOKENS
                && workspace::source_safe_text(&snapshot.static_segment.content, MAX_REPO_MAP_BYTES)
                && snapshot.dynamic_segment.as_ref().is_none_or(|d| {
                    d.estimated_tokens <= MAX_REPO_MAP_DYNAMIC_TOKENS
                        && workspace::source_safe_text(&d.content, MAX_REPO_MAP_BYTES)
                })
        }
        (Q::GetLspHostStatus, S::LspHostStatus { status }) => {
            status.active_count <= MAX_LIVE_LSPS
                && status.instances.len() <= MAX_LIVE_LSPS as usize + 8
        }
        (Q::GetVerifyPulse { session_id }, S::VerifyPulse { envelope }) => envelope
            .as_ref()
            .is_none_or(|e| &e.session_id == session_id && valid_verify_pulse_envelope(e)),
        (
            Q::GetShadowPrecompactStatus { session_id, bot_id },
            S::ShadowPrecompactStatus {
                session_id: sid,
                statuses,
            },
        ) => {
            session_id == sid
                && statuses.iter().all(|st| {
                    &st.session_id == sid
                        && bot_id.as_ref().is_none_or(|b| b == &st.bot_id)
                        && valid_shadow_precompact_status(st)
                })
        }
        (
            Q::GetWorktreePoolStatus { workspace_scope_id },
            S::WorktreePoolStatus {
                workspace_scope_id: wid,
                slots,
                ..
            },
        ) => {
            workspace_scope_id == wid
                && slots.len() <= usize::from(MAX_WORKTREE_POOL_SLOTS)
                && slots
                    .iter()
                    .all(|s| &s.workspace_scope_id == wid && id(&s.slot_id))
        }
        (Q::ListWorkspaceSets, S::WorkspaceSetList { sets }) => sets.iter().all(|s| {
            crate::approval::v7(s.set_id.as_str())
                && id(s.primary_scope_id.as_str())
                && s.linked_roots.len() <= MAX_LINKED_WORKSPACE_ROOTS
        }),
        (Q::ListUnifiedThreads { limit, .. }, S::UnifiedThreadList { rows, .. }) => {
            rows.len() <= limit.unwrap_or(MAX_UNIFIED_THREADS_LIMIT) as usize
                && rows.iter().all(|r| {
                    id(r.session_id.as_str()) && workspace::source_safe_text(&r.title, 256)
                })
        }
        (Q::RunDoctorChecks { .. }, S::DoctorReport { report }) => {
            report.checks.len() <= MAX_DOCTOR_CHECKS
                && report.checks.iter().all(|c| {
                    id(&c.check_id)
                        && id(&c.plain_cause_i18n_key)
                        && id(&c.impact_i18n_key)
                        && workspace::source_safe_text(&c.detail_redacted, 512)
                })
                && report
                    .ai_guidance_markdown
                    .as_deref()
                    .is_none_or(|m| workspace::source_safe_text(m, 16_384))
        }
        (Q::ListAccountProfiles { provider }, S::AccountProfileList { profiles }) => {
            profiles.len() <= MAX_ACCOUNT_PROFILES
                && profiles.iter().all(|p| {
                    id(&p.account_id)
                        && provider.as_deref().is_none_or(|pr| pr == p.provider)
                        && workspace::source_safe_text(&p.display_label, MAX_ACCOUNT_LABEL_BYTES)
                        && workspace::source_safe_text(&p.secret_ref.uri, MAX_SECRET_REF_URI_BYTES)
                })
        }
        (
            Q::PreviewAccountSwitch {
                session_id,
                bot_id,
                target_account_id,
            },
            S::AccountSwitchPreview { preview },
        ) => {
            session_id == &preview.session_id
                && bot_id == &preview.bot_id
                && target_account_id == &preview.to_account_id
                && preview
                    .action_digest
                    .as_ref()
                    .is_none_or(|d| sha256_hex(d.as_str()))
        }
        (Q::GetSecretProviderStatus, S::SecretProviderStatus { providers }) => providers.len() <= 8,
        _ => false,
    }
}

pub(crate) fn valid_verify_pulse_envelope(e: &VerifyPulseEnvelope) -> bool {
    crate::approval::v7(e.session_id.as_str())
        && e.trust == ContentTrust::UntrustedWebContent
        && e.cards.len() <= MAX_VERIFY_PULSE_CARDS
        && (e.rendered_l3_bytes as usize) <= MAX_VERIFY_PULSE_RENDERED_BYTES
        && e.cards.iter().all(|c| {
            c.trust == ContentTrust::UntrustedWebContent
                && sha256_hex(c.primary.fingerprint.as_str())
                && workspace::source_safe_text(&c.primary.message, 2_048)
                && c.correlated_browser_symptoms.iter().all(|s| {
                    sha256_hex(s.fingerprint.as_str())
                        && workspace::source_safe_text(&s.message, 2_048)
                })
        })
}

pub(crate) fn valid_shadow_precompact_status(s: &ShadowPrecompactStatus) -> bool {
    crate::approval::v7(s.session_id.as_str())
        && id(s.bot_id.as_str())
        && s.capsule_sha256
            .as_ref()
            .is_none_or(|h| sha256_hex(h.as_str()))
}

pub(crate) fn valid_ask_wizard_view(w: &AskWizardView) -> bool {
    crate::approval::v7(w.wizard_id.as_str())
        && crate::approval::v7(w.session_id.as_str())
        && id(w.turn_id.as_str())
        && (1..=MAX_ASK_WIZARD_QUESTIONS).contains(&w.questions.len())
        && w.questions.iter().all(|q| {
            id(&q.question_id)
                && workspace::source_safe_text(&q.header, MAX_ASK_WIZARD_HEADER_BYTES)
                && workspace::source_safe_text(&q.prompt, MAX_ASK_WIZARD_TEXT_BYTES)
                && (MIN_ASK_WIZARD_OPTIONS..=MAX_ASK_WIZARD_OPTIONS).contains(&q.options.len())
        })
}

pub(crate) fn valid_question_bubble_view(b: &QuestionBubbleView) -> bool {
    crate::approval::v7(b.bubble_id.as_str())
        && crate::approval::v7(b.parent_session_id.as_str())
        && id(b.child_task_id.as_str())
        && b.bubble_epoch.get() >= 1
        && workspace::source_safe_text(&b.question, MAX_QUESTION_BUBBLE_TEXT_BYTES)
        && b.answer_text
            .as_deref()
            .is_none_or(|t| workspace::source_safe_text(t, MAX_QUESTION_BUBBLE_TEXT_BYTES))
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
                && patch
                    .voice
                    .as_ref()
                    .is_none_or(crate::bridge::valid_voice_settings)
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
        C::DeleteSkill { name, scope } => {
            (1..=128).contains(&name.len())
                && workspace::public_text(name)
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
                && match scope {
                    SkillScope::Global => true,
                    SkillScope::Workspace { workspace_scope_id } => id(workspace_scope_id.as_str()),
                    SkillScope::Bot { bot_id } => id(bot_id.as_str()),
                }
        }
        C::CreateSkill {
            name,
            trigger_description,
            body_markdown,
            ..
        } => {
            (1..=128).contains(&name.len())
                && workspace::public_text(name)
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
                && id(trigger_description)
                && trigger_description.len() <= 512
                && !body_markdown.trim().is_empty()
                && !body_markdown.contains('\0')
                && workspace::non_secret(body_markdown)
        }
        C::RotateContextEpoch {
            command_id,
            session_id,
            scope,
            focus_hint,
            carry_over_prompt,
            ..
        } => {
            crate::approval::v7(command_id.as_str())
                && crate::approval::v7(session_id.as_str())
                && valid_epoch_rotation_scope(scope)
                && focus_hint.as_deref().is_none_or(|hint| {
                    workspace::source_safe_text(hint, MAX_EPOCH_FOCUS_HINT_BYTES)
                })
                && carry_over_prompt.as_deref().is_none_or(|prompt| {
                    workspace::source_safe_text(prompt, MAX_EPOCH_CARRY_OVER_PROMPT_BYTES)
                })
        }
        C::UndoEpochRotation {
            command_id,
            session_id,
            rotation_id,
        } => {
            crate::approval::v7(command_id.as_str())
                && crate::approval::v7(session_id.as_str())
                && crate::approval::v7(rotation_id.as_str())
        }
        C::UpdateEpochCapsule {
            session_id,
            capsule_id,
            digest,
            ..
        } => {
            crate::approval::v7(session_id.as_str())
                && crate::approval::v7(capsule_id.as_str())
                && valid_epoch_capsule_digest(digest)
        }
        C::SetEpochPolicy { session_id, policy } => {
            session_id
                .as_ref()
                .is_none_or(|sid| crate::approval::v7(sid.as_str()))
                && policy.is_valid()
        }
        C::ManageContextEpoch {
            session_id,
            context_epoch_id,
            action,
        } => {
            crate::approval::v7(session_id.as_str())
                && crate::approval::v7(context_epoch_id.as_str())
                && match action {
                    EpochManageAction::Rename { title } => {
                        !title.trim().is_empty()
                            && workspace::source_safe_text(title, MAX_EPOCH_TITLE_BYTES)
                    }
                    EpochManageAction::SetArchivedInUi { .. }
                    | EpochManageAction::SnoozeReminder => true,
                }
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
                && crate::bridge::valid_voice_settings(&settings.voice)
                && crate::settings::patched(settings.clone(), patch) == *settings
                && patch.voice.as_ref().is_none_or(|v| v == &settings.voice)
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
        (C::DeleteSkill { name, scope }, A::SkillDeleted { name: n, scope: s }) => {
            name == n && scope == s
        }
        (C::DedupeMemories { dry_run, .. }, A::MemoriesDeduped { dry_run: b, .. }) => dry_run == b,
        (
            C::CreateGroupTask {
                group_id,
                session_id,
                ..
            },
            A::GroupTaskSaved { task },
        ) => {
            id(task.task_id.as_str())
                && group_id == &task.group_id
                && session_id == &task.session_id
        }
        (
            C::UpdateGroupTask {
                task_id,
                expected_rev,
                ..
            },
            A::GroupTaskSaved { task },
        ) => task_id == &task.task_id && task.rev > *expected_rev,
        (C::AddGroupTaskComment { task_id, .. }, A::GroupTaskCommentAdded { comment, .. }) => {
            task_id == &comment.task_id && id(comment.comment_id.as_str())
        }
        (C::DeleteGroupTask { task_id, .. }, A::GroupTaskDeleted { task_id: tid }) => {
            task_id == tid
        }
        (
            C::ForkSession {
                source_session_id,
                up_to_seq,
                ..
            },
            A::SessionForked {
                session,
                source_session_id: src,
                forked_at_seq,
            },
        ) => {
            source_session_id == src
                && up_to_seq == forked_at_seq
                && &session.session_id != source_session_id
                && session.parent_session_id.as_ref() == Some(source_session_id)
                && session.forked_from_seq == Some(*up_to_seq)
                && summary(session, &session.session_id)
        }
        (
            C::EditAndRegenerate {
                session_id,
                target_user_seq,
                ..
            },
            A::SessionEditedAndRegenerated {
                branch_session,
                source_session_id,
                branched_before_seq,
                ..
            },
        ) => {
            session_id == source_session_id
                && &branch_session.session_id != session_id
                && branch_session.parent_session_id.as_ref() == Some(session_id)
                && target_user_seq.get() >= 1
                && branched_before_seq.get() == target_user_seq.get() - 1
                && summary(branch_session, &branch_session.session_id)
        }
        (
            C::RetryLastTurn { session_id, .. },
            A::LastTurnRetried {
                session_id: sid, ..
            },
        )
        | (C::DeleteSession { session_id }, A::SessionDeleted { session_id: sid }) => {
            session_id == sid
        }
        (
            C::SteerTurn {
                session_id,
                turn_id,
                ..
            },
            A::TurnSteered {
                session_id: sid,
                turn_id: tid,
                ..
            },
        ) => session_id == sid && turn_id == tid,
        (
            C::RevertTurnHunk {
                session_id,
                turn_id,
                rel_path,
                hunk_index,
                ..
            },
            A::TurnHunkReverted {
                session_id: sid,
                turn_id: tid,
                rel_path: path,
                hunk_index: idx,
                new_sha256,
                ..
            },
        ) => {
            session_id == sid
                && turn_id == tid
                && rel_path == path
                && hunk_index == idx
                && sha256_hex(new_sha256.as_str())
        }
        (
            C::SaveSessionDraft {
                session_id,
                text,
                attachment_tokens,
                retained_attachment_ids,
                stashed_text,
                queued_messages,
                ..
            },
            A::SessionDraftSaved {
                session_id: sid,
                attachment_count,
                cleared,
                writer_window_id,
                ..
            },
        ) => {
            let expected = attachment_tokens
                .len()
                .saturating_add(retained_attachment_ids.len());
            let cleared_ok = queued_messages.is_empty()
                && text.is_empty()
                && stashed_text.as_deref().is_none_or(str::is_empty)
                && expected == 0;
            session_id == sid
                && (*attachment_count as usize) <= MAX_SESSION_DRAFT_ATTACHMENTS
                && (*attachment_count as usize) <= expected
                && (!*cleared || *attachment_count == 0)
                && (*cleared == cleared_ok)
                && writer_window_id.len() <= MAX_WINDOW_ID_BYTES
        }
        (C::SaveSessionDraft { session_id, .. }, A::SessionDraftConflict { conflict }) => {
            session_id == &conflict.session_id
                && valid_draft_queue(
                    &conflict.server_text,
                    conflict.server_stashed_text.as_deref(),
                    &conflict.server_queued_messages,
                )
                && conflict.server_text.len() <= MAX_SESSION_DRAFT_TEXT_BYTES
                && conflict
                    .server_stashed_text
                    .as_deref()
                    .is_none_or(|s| s.len() <= MAX_SESSION_DRAFT_STASHED_BYTES)
                && conflict.server_writer_window_id.len() <= MAX_WINDOW_ID_BYTES
        }
        (
            C::SetBrowserScreencast { session_id, active },
            A::BrowserScreencastUpdated {
                session_id: sid,
                active: actual,
            },
        ) => session_id == sid && active == actual,
        (C::SaveUiResumeState { .. }, A::UiResumeStateSaved { .. }) => true,
        (
            C::StartAppUpdateDownload { target_version, .. },
            A::AppUpdateDownloadStarted {
                target_version: actual,
            },
        ) => target_version == actual,
        (C::CancelAppUpdate, A::AppUpdateCancelled { .. }) => true,
        (
            C::PrepareAppUpdateRestart {
                target_version,
                expected_sha256,
                ..
            },
            A::AppUpdateRestartPrepared {
                target_version: actual,
                binary_digest,
                ..
            },
        ) => {
            target_version == actual
                && expected_sha256 == binary_digest
                && sha256_hex(binary_digest.as_str())
        }
        (C::CleanStorage { .. }, A::StorageCleaned { summary, .. }) => {
            summary.reclaimable_bytes.get() <= summary.total_bytes.get()
                && summary
                    .buckets
                    .iter()
                    .all(|b| b.reclaimable_bytes.get() <= b.bytes.get())
        }
        (C::ApplyConfigBackupImport { .. }, A::ConfigBackupImported { .. }) => true,
        (C::ApplyEcosystemImport { .. }, A::EcosystemImported { .. }) => true,
        (
            C::ExpandSlashCommand { command, .. },
            A::SlashCommandExpanded {
                expanded_prompt,
                command: actual,
                content_digest,
            },
        ) => {
            command == actual
                && expanded_prompt.len() <= MAX_SLASH_COMMAND_EXPANDED_BYTES
                && sha256_hex(content_digest.as_str())
        }
        (
            C::StartSttModelDownload { engine_id },
            A::SttModelDownloadStarted { engine_id: actual },
        )
        | (
            C::CancelSttModelDownload { engine_id },
            A::SttModelDownloadCancelled { engine_id: actual },
        )
        | (
            C::DeleteSttModel { engine_id },
            A::SttModelDeleted {
                engine_id: actual, ..
            },
        ) => engine_id == actual,
        (C::TranscribeVoice { .. }, A::VoiceTranscribed { result }) => {
            valid_voice_transcription(result)
        }
        (C::CancelVoiceTranscription { .. }, A::VoiceTranscriptionCancelled) => true,
        (
            C::CreateGitHubPullRequest {
                workspace_scope_id,
                worktree_id,
                base_branch,
                draft,
                ..
            },
            A::GitHubPullRequestCreated {
                workspace_scope_id: wid,
                worktree_id: wtid,
                repository,
                pr_number,
                url,
                base_ref,
                draft: actual_draft,
                ..
            },
        ) => {
            workspace_scope_id == wid
                && worktree_id == wtid
                && pr_number.get() >= 1
                && base_branch == base_ref
                && draft == actual_draft
                && !repository.is_empty()
                && url.starts_with("https://")
                && workspace::non_secret(url)
        }
        (
            C::WatchGitHubPullRequest {
                session_id,
                account_scope,
                repository,
                pr_number,
                auto_fix_max_attempts,
            },
            A::GitHubPullRequestWatched {
                session_id: sid,
                account_scope: acct,
                repository: repo,
                pr_number: num,
                auto_fix_max_attempts: max_att,
                watch_generation,
                ..
            },
        ) => {
            session_id == sid
                && account_scope == acct
                && repository == repo
                && pr_number == num
                && auto_fix_max_attempts == max_att
                && *max_att <= MAX_GITHUB_AUTO_FIX_ATTEMPTS
                && watch_generation.get() >= 1
        }
        (
            C::BeginWorkspaceFileWrite { .. },
            A::WorkspaceFileWriteBegun {
                upload_id,
                max_chunk_bytes,
                ..
            },
        ) => id(upload_id.as_str()) && (1..=MAX_FILE_CHUNK_BYTES).contains(max_chunk_bytes),
        (
            C::AppendWorkspaceFileChunk {
                upload_id,
                offset_bytes,
                chunk_base64,
                ..
            },
            A::WorkspaceFileChunkAppended {
                upload_id: uid,
                received_bytes,
            },
        ) => {
            upload_id == uid
                && received_bytes.get() <= MAX_CHUNKED_FILE_BYTES
                && chunk_len(chunk_base64).is_some_and(|n| {
                    offset_bytes
                        .checked_add(n)
                        .is_some_and(|end| *received_bytes >= end)
                })
        }
        (
            C::CommitWorkspaceFileWrite { content_sha256, .. },
            A::WorkspaceFileWriteCommitted {
                sha256,
                bytes_written,
                ..
            },
        ) => {
            content_sha256 == sha256
                && sha256_hex(sha256.as_str())
                && bytes_written.get() <= MAX_CHUNKED_FILE_BYTES
        }
        (
            C::StartManagedProcess {
                session_id,
                workspace_scope_id,
                ..
            },
            A::ManagedProcessStarted {
                process,
                initial_log,
                ..
            },
        ) => {
            session_id == &process.session_id
                && workspace_scope_id == &process.workspace_scope_id
                && id(process.proc_id.as_str())
                && id(&process.run_ref_id)
                && workspace::non_secret(&process.command_preview)
                && process.listening_ports.iter().all(|&port| port >= 1)
                && workspace::non_secret(initial_log)
                && (initial_log.len() as u64) <= u64::from(MAX_MANAGED_PROCESS_LOG_READ_BYTES)
        }
        (
            C::StopManagedProcess {
                session_id,
                proc_id,
            },
            A::ManagedProcessStopped {
                session_id: sid,
                proc_id: pid,
                ..
            },
        ) => session_id == sid && proc_id == pid,
        (
            C::StageGitPaths {
                workspace_scope_id, ..
            },
            A::GitPathsStaged {
                workspace_scope_id: wid,
                ..
            },
        )
        | (
            C::UnstageGitPaths {
                workspace_scope_id, ..
            },
            A::GitPathsUnstaged {
                workspace_scope_id: wid,
                ..
            },
        )
        | (
            C::DiscardGitWorkingPaths {
                workspace_scope_id, ..
            },
            A::GitWorkingPathsDiscarded {
                workspace_scope_id: wid,
                ..
            },
        )
        | (
            C::RunGitStashOp {
                workspace_scope_id, ..
            },
            A::GitStashOpCompleted {
                workspace_scope_id: wid,
                ..
            },
        ) => workspace_scope_id == wid,
        (
            C::ApplyGitHunkIndex {
                workspace_scope_id,
                rel_path,
                reverse,
                ..
            },
            A::GitHunkIndexApplied {
                workspace_scope_id: wid,
                rel_path: path,
                reverse: actual_reverse,
                new_file_sha256,
            },
        ) => {
            workspace_scope_id == wid
                && rel_path == path
                && reverse == actual_reverse
                && sha256_hex(new_file_sha256.as_str())
        }
        (
            C::CreateGitCommit {
                workspace_scope_id, ..
            },
            A::GitCommitCreated {
                workspace_scope_id: wid,
                commit,
            },
        ) => {
            workspace_scope_id == wid
                && !commit.oid.is_empty()
                && workspace::source_safe_text(&commit.subject, 4_096)
        }
        (
            C::RunGitSyncOp {
                workspace_scope_id,
                sync_op,
                ..
            },
            A::GitSyncOpCompleted {
                workspace_scope_id: wid,
                sync_op: actual_op,
                summary,
                ..
            },
        ) => {
            workspace_scope_id == wid
                && sync_op == actual_op
                && workspace::source_safe_text(summary, 4_096)
        }
        (C::DraftGitCommitIntent { workspace_scope_id }, A::GitCommitIntentDrafted { draft }) => {
            workspace_scope_id == &draft.workspace_scope_id
                && workspace::source_safe_text(&draft.subject, 4_096)
                && workspace::source_safe_text(&draft.body, 16_384)
        }
        (
            C::SwitchGitBranch {
                workspace_scope_id,
                branch_name,
                ..
            },
            A::GitBranchSwitched { result },
        ) => workspace_scope_id == &result.workspace_scope_id && branch_name == &result.branch_name,
        (
            C::CreateGitBranch {
                workspace_scope_id,
                branch_name,
                ..
            },
            A::GitBranchCreated {
                workspace_scope_id: wid,
                branch,
                ..
            },
        ) => workspace_scope_id == wid && branch_name == &branch.name,
        (
            C::CreateWorkspaceEntry {
                scope_id,
                rel_path,
                kind,
                ..
            },
            A::WorkspaceEntryCreated {
                scope_id: sid,
                rel_path: path,
                kind: actual_kind,
            },
        ) => scope_id == sid && rel_path == path && kind == actual_kind,
        (
            C::RenameWorkspaceEntry {
                scope_id,
                from_rel_path,
                to_rel_path,
                ..
            },
            A::WorkspaceEntryRenamed {
                scope_id: sid,
                from_rel_path: from,
                to_rel_path: to,
            },
        ) => scope_id == sid && from_rel_path == from && to_rel_path == to,
        (
            C::RotateContextEpoch { session_id, .. },
            A::ContextEpochRotated {
                rotation_id,
                session_id: sid,
                active_epochs,
                ..
            },
        ) => {
            session_id == sid
                && crate::approval::v7(rotation_id.as_str())
                && active_epochs
                    .iter()
                    .all(|item| valid_bot_context_epoch_summary(item, sid))
                && serde_json::to_vec(a)
                    .is_ok_and(|bytes| bytes.len() <= MAX_EPOCH_RESPONSE_PAYLOAD_BYTES)
        }
        (
            C::UndoEpochRotation {
                session_id,
                rotation_id,
                ..
            },
            A::ContextEpochReverted {
                session_id: sid,
                rotation_id: rid,
                restored_epochs,
                native_resume_status,
            },
        ) => {
            session_id == sid
                && rotation_id == rid
                && restored_epochs
                    .iter()
                    .all(|item| valid_bot_context_epoch_summary(item, sid))
                && workspace::source_safe_text(native_resume_status, 256)
                && serde_json::to_vec(a)
                    .is_ok_and(|bytes| bytes.len() <= MAX_EPOCH_RESPONSE_PAYLOAD_BYTES)
        }
        (
            C::UpdateEpochCapsule {
                session_id,
                capsule_id,
                expected_revision,
                ..
            },
            A::EpochCapsuleUpdated { capsule },
        ) => {
            session_id == &capsule.session_id
                && capsule_id == &capsule.capsule_id
                && capsule.revision > *expected_revision
                && valid_epoch_capsule_view(capsule, session_id)
                && serde_json::to_vec(a)
                    .is_ok_and(|bytes| bytes.len() <= MAX_EPOCH_RESPONSE_PAYLOAD_BYTES)
        }
        (
            C::SetEpochPolicy { session_id, policy },
            A::EpochPolicyUpdated {
                session_id: sid,
                policy: actual,
            },
        ) => session_id == sid && policy == actual && actual.is_valid(),
        (
            C::ManageContextEpoch {
                session_id,
                context_epoch_id,
                ..
            },
            A::ContextEpochManaged {
                session_id: sid,
                context_epoch,
            },
        ) => {
            session_id == sid
                && context_epoch.as_ref().is_none_or(|item| {
                    &item.context_epoch_id == context_epoch_id
                        && valid_bot_context_epoch_summary(item, sid)
                })
                && serde_json::to_vec(a)
                    .is_ok_and(|bytes| bytes.len() <= MAX_EPOCH_RESPONSE_PAYLOAD_BYTES)
        }
        (C::UpsertExternalMcpServer { input, .. }, A::ExternalMcpServerSaved { server }) => {
            id(server.server_id.as_str())
                && input
                    .server_id
                    .as_ref()
                    .is_none_or(|sid| sid == &server.server_id)
                && server.transport_kind == input.transport_kind
        }
        (
            C::DeleteExternalMcpServer { server_id },
            A::ExternalMcpServerDeleted { server_id: sid },
        ) => server_id == sid,
        (C::StartMcpOAuth { server_id, .. }, A::McpOAuthStarted { result }) => {
            server_id == &result.server_id
                && crate::invoke::validate_external_https_url(&result.authorize_url).is_ok()
                && !result.state.is_empty()
                && result.state.len() <= 2_048
        }
        (C::RevokeMcpOAuth { server_id }, A::McpOAuthRevoked { server_id: sid, .. }) => {
            server_id == sid
        }
        (
            C::ApproveWorkspaceMcpConfig {
                workspace_scope_id,
                rel_path,
                expected_sha256,
                ..
            },
            A::WorkspaceMcpConfigApproved { approval },
        ) => {
            workspace_scope_id == &approval.workspace_scope_id
                && rel_path == &approval.rel_path
                && expected_sha256 == &approval.sha256
        }
        (C::UpsertUserHook { spec, .. }, A::UserHookSaved { spec: saved }) => {
            spec.hook_id == saved.hook_id && spec.event == saved.event
        }
        (C::DeleteUserHook { hook_id }, A::UserHookDeleted { hook_id: hid }) => hook_id == hid,
        (
            C::ApproveWorkspaceHookConfig {
                workspace_scope_id,
                rel_path,
                expected_sha256,
                ..
            },
            A::WorkspaceHookConfigApproved { approval },
        ) => {
            workspace_scope_id == &approval.workspace_scope_id
                && rel_path == &approval.rel_path
                && expected_sha256 == &approval.sha256
        }
        (C::SynthesizeUserHookDraft { .. }, A::UserHookDraftSynthesized { result }) => {
            id(&result.draft.hook_id) && workspace::source_safe_text(&result.rationale, 2_048)
        }
        (
            C::SaveAskWizardDraft { wizard_id, .. }
            | C::SubmitAskWizard { wizard_id, .. }
            | C::CancelAskWizard { wizard_id },
            A::AskWizardUpdated { wizard },
        ) => wizard_id == &wizard.wizard_id && valid_ask_wizard_view(wizard),
        (
            C::AnswerQuestionBubble { bubble_id, .. } | C::DismissQuestionBubble { bubble_id, .. },
            A::QuestionBubbleUpdated { bubble },
        ) => bubble_id == &bubble.bubble_id && valid_question_bubble_view(bubble),
        (
            C::SwitchToCliPty {
                session_id, bot_id, ..
            },
            A::CliPtySwitched { lease },
        ) => {
            session_id == &lease.session_id
                && bot_id == &lease.bot_id
                && crate::approval::v7(lease.lease_id.as_str())
        }
        (
            C::ReconcileCliPtyExit {
                session_id,
                lease_id,
                ..
            },
            A::CliPtyExitReconciled { lease, summary },
        ) => {
            session_id == &lease.session_id
                && lease_id == &lease.lease_id
                && lease_id == &summary.lease_id
        }
        (
            C::UpsertCliAdapterManifest { manifest, .. },
            A::CliAdapterManifestSaved { manifest: saved },
        ) => manifest.manifest_id == saved.manifest_id && saved.bin_path.starts_with('/'),
        (
            C::DeleteCliAdapterManifest { manifest_id },
            A::CliAdapterManifestDeleted { manifest_id: mid },
        ) => manifest_id == mid,
        (
            C::PickBrowserElement {
                session_id,
                frame_id,
                ..
            },
            A::BrowserElementPicked {
                session_id: sid,
                element,
            },
        ) => {
            session_id == sid
                && frame_id == &element.frame_id
                && frame_id.document_epoch == element.document_epoch
                && element.trust == ContentTrust::UntrustedWebContent
                && element.requires_human_confirmation
        }
        (
            C::PreviewBrowserCssEdits {
                session_id,
                expected_document_epoch,
                ..
            },
            A::BrowserCssEditsPreviewed {
                session_id: sid,
                patch,
            },
        ) => {
            session_id == sid
                && expected_document_epoch == &patch.document_epoch
                && patch.trust == ContentTrust::UntrustedWebContent
                && patch.requires_human_confirmation
        }
        (
            C::RevertBrowserCssEdits {
                session_id,
                expected_document_epoch,
                ..
            },
            A::BrowserCssEditsReverted {
                session_id: sid,
                document_epoch,
            },
        ) => session_id == sid && expected_document_epoch == document_epoch,
        (
            C::SubmitVisualAnnotationBundle {
                session_id, bundle, ..
            },
            A::VisualAnnotationBundleAccepted {
                session_id: sid,
                document_epoch,
                element_count,
            },
        ) => {
            session_id == sid
                && bundle.document_epoch == *document_epoch
                && usize::from(*element_count) == bundle.elements.len()
        }
        (
            C::WarmWorktreePool {
                workspace_scope_id, ..
            },
            A::WorktreePoolWarmed {
                workspace_scope_id: wid,
                slots,
                ..
            },
        ) => {
            workspace_scope_id == wid
                && slots.len() <= usize::from(MAX_WORKTREE_POOL_SLOTS)
                && slots.iter().all(|s| &s.workspace_scope_id == wid)
        }
        (
            C::ReleaseWorktreePoolSlot {
                workspace_scope_id,
                worktree_id,
            },
            A::WorktreePoolSlotReleased {
                workspace_scope_id: wid,
                worktree_id: wtid,
                ..
            },
        ) => workspace_scope_id == wid && worktree_id == wtid,
        (C::CloneRepository { clone_id, .. }, A::RepositoryCloneStarted { clone_id: cid, .. }) => {
            clone_id == cid
        }
        (
            C::UpsertWorkspaceSet {
                primary_scope_id, ..
            },
            A::WorkspaceSetSaved { set },
        ) => {
            crate::approval::v7(set.set_id.as_str())
                && primary_scope_id == &set.primary_scope_id
                && set.linked_roots.len() <= MAX_LINKED_WORKSPACE_ROOTS
        }
        (C::DeleteWorkspaceSet { set_id }, A::WorkspaceSetDeleted { set_id: sid }) => set_id == sid,
        (
            C::ApplyDoctorFix { fix_id, .. },
            A::DoctorFixApplied {
                fix_id: fid,
                summary,
                ..
            },
        ) => fix_id == fid && workspace::source_safe_text(summary, 1_024),
        (C::UpsertAccountProfile { profile }, A::AccountProfileSaved { profile: saved }) => {
            profile.account_id == saved.account_id
                && profile.provider == saved.provider
                && workspace::source_safe_text(&saved.secret_ref.uri, MAX_SECRET_REF_URI_BYTES)
        }
        (C::DeleteAccountProfile { account_id }, A::AccountProfileDeleted { account_id: aid }) => {
            account_id == aid
        }
        (
            C::SwitchSessionAccount {
                session_id,
                bot_id,
                target_account_id,
                ..
            },
            A::SessionAccountSwitched {
                session_id: sid,
                bot_id: bid,
                account_id,
                ..
            },
        ) => session_id == sid && bot_id == bid && target_account_id == account_id,
        _ => false,
    }
}
