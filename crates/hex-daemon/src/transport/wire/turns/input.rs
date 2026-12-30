//! Privileged resources never enter a client command or the durable lane record.
use super::*;
use hex_agent::Attachment;
use std::{
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
    sync::Arc,
};

#[derive(Default)]
pub(super) struct InputData {
    pub(super) admission: Option<String>,
    pub(super) advice: Option<context::routing::Advice>,
    pub(super) bots: Vec<Bot>,
    pub(super) scope: Option<WorkspaceScopeId>,
    pub(super) resources: Arc<Resources>,
    pub(super) redeemed_attachments: Vec<MessageAttachment>,
    pub(super) digest: Option<String>,
}

pub(super) const MAX_MESSAGE_TEXT_BYTES: usize = 16 * 1024;
pub(super) const MAX_CUMULATIVE_TEXT_ATTACHMENTS_BYTES: usize = 128 * 1024;

fn validate_message_text(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(Error::Protocol(Box::new(ProtocolError::new(
            ErrorCode::ValidationFailed,
            "Message text cannot be empty.",
        ))));
    }
    if text.len() > MAX_MESSAGE_TEXT_BYTES {
        return Err(Error::Protocol(Box::new(ProtocolError::new(
            ErrorCode::ValidationFailed,
            format!(
                "Message text exceeds the maximum limit of {MAX_MESSAGE_TEXT_BYTES} bytes (got {} bytes). For content over 16 KiB, upload it as a file attachment (up to 128 KiB per turn).",
                text.len()
            ),
        ))));
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Resources {
    wizard: Option<Box<AskWizardView>>,
    pub host: Option<Arc<context::TurnHost>>,
    pub root: Option<Root>,
    pub items: Vec<Attachment>,
    item_names: Vec<String>,
    pub workspace_instructions: Option<String>,
    pub diff_annotations_l3: Option<String>,
    pub(super) piggybacked_fyi: Option<w3_bots::coalesce::FlushedFyiBatch>,
    images: usize,
}

impl Resources {
    pub(super) fn image_count(&self) -> usize {
        self.images
    }

    pub(super) fn item_name(&self, idx: usize) -> Option<&str> {
        self.item_names.get(idx).map(String::as_str)
    }
}

#[derive(Clone)]
pub(super) struct Root {
    scope: WorkspaceScopeId,
    path: PathBuf,
    generation: String,
    fingerprint: String,
}

impl Root {
    pub(super) fn restore(db: &Connection, scope: &WorkspaceScopeId) -> Result<Self> {
        let r = workspace::persisted_roots(db, scope)?
            .into_iter()
            .next()
            .ok_or(Error::Denied)?;
        require(workspace::fingerprint(&r.canonical_path)? == r.directory)?;
        Ok(Self {
            scope: scope.clone(),
            generation: r.generation,
            fingerprint: r.directory,
            path: r.canonical_path,
        })
    }
    pub(super) fn load(
        k: &Kernel,
        s: &Session,
        id: &SessionId,
        scope: &WorkspaceScopeId,
    ) -> Result<Self> {
        let owner = k.owner(s, Some(id.clone()), Some(scope.clone()))?;
        let generation = owner.generation.ok_or(Error::Denied)?;
        let path = k.directory(scope)?;
        let fingerprint = workspace::fingerprint(&path)?;
        let (sc, gen_chk, fp_chk) = (scope.clone(), generation.clone(), fingerprint.clone());
        k.store
            .db
            .call(move |db| require(workspace::selected(db, &sc, &gen_chk, &fp_chk)?))?;
        Ok(Self {
            scope: scope.clone(),
            path,
            generation,
            fingerprint,
        })
    }
    pub(super) fn to_work_root(&self, session: SessionId) -> Result<w3_work::files::Root> {
        w3_work::files::Root::from_verified(
            session,
            self.scope.clone(),
            self.generation.clone(),
            self.fingerprint.clone(),
            self.path.clone(),
        )
    }
    pub fn check(&self, db: &Connection, scope: &WorkspaceScopeId) -> Result<()> {
        require(workspace::selected(
            db,
            scope,
            &self.generation,
            &self.fingerprint,
        )?)
    }
    pub fn prepare(&self, store: &Store, session: &SessionId) -> Result<CheckedRoot> {
        require(self.path.canonicalize()? == self.path)?;
        let dir = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_DIRECTORY | nix::libc::O_CLOEXEC)
            .open(&self.path)?;
        let meta = dir.metadata()?;
        require(workspace::directory_fingerprint(&self.path, &meta)? == self.fingerprint)?;
        let root = self.clone();
        let session = session.clone();
        store.db.call(move |db| {
            let summary = SessionSummary::get(db, &session)?;
            root.check(db, summary.workspace.scope_id().ok_or(Error::Denied)?)
        })?;
        Ok(CheckedRoot {
            path: self.path.to_str().ok_or(Error::Denied)?.into(),
            identity: (meta.dev(), meta.ino()),
            _dir: dir,
        })
    }
}

pub(super) struct CheckedRoot {
    path: String,
    identity: (u64, u64),
    // Pin the inode until the native attempt finishes, including ACP follow-ups.
    _dir: std::fs::File,
}
impl CheckedRoot {
    pub fn path(&self) -> Result<&str> {
        let meta = std::fs::symlink_metadata(&self.path)?;
        require(meta.is_dir() && (meta.dev(), meta.ino()) == self.identity)?;
        Ok(&self.path)
    }
}

pub(in crate::transport::wire) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    // Queue retirement and epoch carry-over must never consume a visual draft.
    handle_input(k, s, c, None, false, None)
}

pub(in crate::transport::wire) fn resume_wizard(
    k: &Kernel,
    s: &Session,
    wizard: Box<AskWizardView>,
    reply: String,
) -> Result<A> {
    let session_id = wizard.session_id.clone();
    k.authorize(
        s,
        uuid::Uuid::try_parse(session_id.as_str()).map_err(|_| Error::Denied)?,
        Op::Run,
    )?;
    let bot_id = wizard.bot_id.clone().ok_or(Error::Denied)?;
    let command = C::SendMessage {
        session_id,
        text: format!("{}\n{reply}", context::speculative::WIZARD_HEADER),
        reply_target: Some(ReplyTarget::SingleBot { bot_id }),
        mentions: vec![],
        attachments: vec![],
        attachment_tokens: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        retire_queued_item_id: None,
        diff_annotations: vec![],
    };
    handle_input(k, s, command, None, false, Some(wizard))
}

pub(in crate::transport::wire) fn command_with_attempt(
    k: &Kernel,
    s: &Session,
    c: C,
    attempt: Option<context::routing::Attempted>,
) -> Result<A> {
    handle_input(k, s, c, attempt, true, None)
}

fn handle_input(
    k: &Kernel,
    s: &Session,
    mut c: C,
    attempt: Option<context::routing::Attempted>,
    user_send: bool,
    wizard: Option<Box<AskWizardView>>,
) -> Result<A> {
    k.gate.application(s)?;
    let C::SendMessage {
        session_id,
        attachments,
        attachment_tokens,
        text,
        mentions,
        reply_target,
        retire_queued_item_id,
        diff_annotations,
        ..
    } = &mut c
    else {
        let _ = k.turns.on_urgent_fyi(
            w3_bots::coalesce::GroupNoticeKind::ToolApproval,
            now()?.get(),
        );
        if let Some(ack) = k.turns.resolve_live_tool_approval(k, s, &c)? {
            return Ok(ack);
        }
        return super::approval::resolve(k, s, c);
    };
    validate_message_text(text)?;
    valid(
        !attachments
            .iter()
            .any(|a| matches!(a, MessageAttachment::StagedAsset { .. })),
    )?;
    let _ = validate_and_format_diff_annotations(diff_annotations)?;
    k.principal(s)?;
    if mentions.is_empty() && matches!(reply_target, None | Some(ReplyTarget::Smart)) {
        let id = session_id.clone();
        let text_for_fallback = text.clone();
        let resolved = k.store.db.call(move |db| {
            let session = SessionSummary::get(db, &id)?;
            context::routing::resolve_mention_only_text(
                db,
                &session.target,
                &text_for_fallback,
                &[],
            )
        })?;
        if !resolved.is_empty() {
            *mentions = resolved;
        }
    }
    let delivery = if user_send && retire_queued_item_id.is_none() {
        k.visual_delivery(s, session_id)?
    } else {
        None
    };
    let admission = if start::demo_command(text) {
        None
    } else {
        let id = session_id.clone();
        let providers = k.providers.clone();
        let reply = reply_target.clone();
        let mentions = mentions.clone();
        let has_tokens = delivery.is_some() || !attachment_tokens.is_empty();
        k.store.db.call(move |db| {
            let session = SessionSummary::get(db, &id)?;
            workspace::check(db, &session)?;
            start::preflight(
                db,
                &session,
                &providers,
                &mentions,
                reply.as_ref(),
                has_tokens,
            )
        })?
    };
    let result = submit(k, s, c, admission.clone(), attempt, delivery, wizard);
    // Failed dispatch rolls back the transfer to Active along with the user message.
    if result.is_err()
        && let Some(id) = admission
    {
        k.store.db.call(move |db| start::release(db, &id))?;
    }
    result
}

fn submit(
    k: &Kernel,
    s: &Session,
    mut c: C,
    admission: Option<String>,
    attempt: Option<context::routing::Attempted>,
    delivery: Option<browser::VisualDelivery>,
    wizard: Option<Box<AskWizardView>>,
) -> Result<A> {
    let C::SendMessage {
        session_id,
        attachment_tokens,
        diff_annotations,
        ..
    } = &mut c
    else {
        return Err(Error::Invalid);
    };
    let diff_annotations_l3 = validate_and_format_diff_annotations(diff_annotations)?;
    let mut resources = Resources {
        wizard,
        host: Some(k.turn_host.clone()),
        diff_annotations_l3,
        ..Default::default()
    };
    let mut has_image = delivery.is_some();
    let owner = k.media_owner(s)?;
    for token in attachment_tokens.iter() {
        has_image |= k
            .assets
            .peek_attachment_kind(owner, session_id, token)
            .map_err(drafts::attachment_error)?
            == AttachmentKind::Image;
    }
    context::refresh_mcp(k, s, session_id)?;
    resources.workspace_instructions = context::refresh_instructions(k, s, session_id)?;
    context::speculative::resume(&k.store, session_id)?;
    let advice = match attempt {
        Some(context::routing::Attempted(advice)) => advice,
        None => context::routing::prepare(k, &c)?,
    };
    let C::SendMessage {
        session_id,
        mentions,
        reply_target,
        ..
    } = &c
    else {
        return Err(Error::Invalid);
    };
    let (scope, bots) = w3_bots::check_host(
        k,
        s,
        session_id,
        mentions,
        reply_target.clone(),
        advice.clone(),
    )?;
    let C::SendMessage {
        session_id,
        attachment_tokens,
        attachments,
        override_backend_id,
        override_model_id,
        text,
        ..
    } = &mut c
    else {
        return Err(Error::Invalid);
    };
    if has_image {
        let sid = session_id.clone();
        let routes = k.providers.clone();
        let home = k.home()?;
        let store = k.store.clone();
        let requested = (override_backend_id.clone(), override_model_id.clone());
        let recipients = bots.clone();
        let demo = start::demo_command(text);
        k.store.db.call(move |db| {
            let at = now()?;
            for bot in recipients {
                let chain = FallbackChain::get(db, &bot.fallback_chain_id)?;
                let choice = if requested == (None, None) {
                    selection::next_choice(db, &sid, &bot.bot_id)?
                } else {
                    None
                };
                let backend = requested
                    .0
                    .as_ref()
                    .or_else(|| choice.as_ref().map(|v| &v.0));
                let model = requested
                    .1
                    .as_ref()
                    .or_else(|| choice.as_ref().map(|v| &v.1));
                let primary = chain.slots.iter().find(|slot| {
                    backend.is_none_or(|b| *b == slot.backend_id)
                        && model.is_none_or(|m| *m == slot.model_id)
                        && routes.selectable(slot, true, &[])
                        && match slot.health {
                            FallbackSlotHealth::Ready => true,
                            FallbackSlotHealth::CoolingDown { until_ms } => until_ms <= at,
                            _ => false,
                        }
                });
                let selected = model.or_else(|| primary.map(|slot| &slot.model_id));
                let route = primary
                    .map(|slot| &slot.backend_id)
                    .or(backend)
                    .and_then(|id| routes.route(id))
                    .ok_or(Error::Rpc(ErrorCode::Unsupported))?;
                if demo
                    || !routes.vision_at(&route, at)?
                    || !route.accepts_images(&store, &home, Some(selected.unwrap_or(&route.model)))
                {
                    return Err(Error::Rpc(ErrorCode::Unsupported));
                }
            }
            Ok(())
        })?;
    }
    // Recheck after routing. Never hold a browser lock while submitting to the writer.
    if let Some(ticket) = &delivery {
        require(
            k.visual_delivery(s, session_id)?
                .is_some_and(|v| Arc::ptr_eq(&v, ticket)),
        )?;
    }
    let mut pending = delivery
        .as_ref()
        .map(|d| d.try_lock().map_err(|_| Error::Stale))
        .transpose()?;
    if let Some(slot) = &pending {
        let (shot, context) = slot.as_ref().ok_or(Error::Stale)?;
        resources.attach_visual(shot.host_bytes(), context)?;
    }
    resources.redeem(
        k,
        s,
        session_id,
        attachments,
        std::mem::take(attachment_tokens),
    )?;
    k.resources.track_managed_proc_session(session_id.clone());
    if let Some(scope) = &scope {
        if k.providers.all().iter().any(|r| r.native().is_some()) {
            resources.root = Some(Root::load(k, s, session_id, scope)?);
        } else if !k.providers.all().is_empty() {
            // After daemon restart before workspace re-selection, degrade fail-closed to 0 coding tools.
            resources.root = Root::load(k, s, session_id, scope).ok();
        }
    }
    resources.piggybacked_fyi = k.turns.on_urgent_fyi(
        w3_bots::coalesce::GroupNoticeKind::UserMessage,
        now()?.get(),
    );
    let result = k.turns.submit(
        c,
        Some(Box::new(InputData {
            admission,
            advice,
            bots,
            scope,
            resources: Arc::new(resources),
            redeemed_attachments: Vec::new(),
            digest: None,
        })),
    );
    if result.is_ok()
        && let Some(slot) = &mut pending
    {
        **slot = None;
    }
    result
}

#[derive(Deserialize)]
struct Manifest {
    tree: Vec<String>,
    folder_truncated: bool,
}

impl Resources {
    pub(super) fn push_staged_asset(
        &mut self,
        asset: &MessageAttachment,
        bytes: Vec<u8>,
        ws_shield: &hex_core::PrivacyShield,
        (total, text): (&mut u64, &mut usize),
    ) -> Result<()> {
        let MessageAttachment::StagedAsset {
            asset_kind,
            display_name,
            byte_len,
            ..
        } = asset
        else {
            return Err(Error::Invalid);
        };
        valid(json(asset)?.len() < 1024)?;
        *total += byte_len.get().max(bytes.len() as u64);
        valid(*total <= 20 * 1024 * 1024)?;
        if *asset_kind != AttachmentKind::Image {
            if matches!(ws_shield.state(), hex_core::HexignoreState::Error { .. }) {
                return Err(Error::Denied);
            }
            *text += bytes.len();
            if *text > MAX_CUMULATIVE_TEXT_ATTACHMENTS_BYTES {
                return Err(Error::Protocol(Box::new(ProtocolError::new(
                    ErrorCode::ValidationFailed,
                    format!(
                        "Cumulative text attachments exceed the maximum limit of {MAX_CUMULATIVE_TEXT_ATTACHMENTS_BYTES} bytes (got {} bytes).",
                        *text
                    ),
                ))));
            }
        }
        self.item_names.push(display_name.clone());
        self.items.push(match asset_kind {
            AttachmentKind::Image => {
                // AssetStore normalizes both fresh and restored PNG/JPEG uploads to fitted PNGs.
                const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
                valid(
                    bytes.len() <= MAX_IMAGE_BYTES
                        && bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
                        && bytes.ends_with(b"IEND\xaeB`\x82"),
                )?;
                self.images += 1;
                valid(self.images <= 10)?;
                Attachment::Image {
                    mime: "image/png".into(),
                    bytes,
                }
            }
            AttachmentKind::Document => {
                if !ws_shield.evaluate(display_name, false).is_allowed() {
                    return Err(Error::Denied);
                }
                let doc =
                    String::from_utf8(bytes).map_err(|_| Error::Rpc(ErrorCode::Unsupported))?;
                valid(
                    !doc.trim().is_empty()
                        && !doc
                            .chars()
                            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')),
                )?;
                core::SecretRedactor::new()
                    .inspect_workspace_source(&doc)
                    .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
                Attachment::Text(doc)
            }
            AttachmentKind::Folder => {
                let m: Manifest = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
                let mut entries = Vec::with_capacity(m.tree.len());
                for raw in m.tree {
                    let is_dir = raw.ends_with('/');
                    let trimmed = raw.trim_end_matches('/');
                    if ws_shield.evaluate(trimmed, is_dir).is_allowed() {
                        entries.push(trimmed.to_owned());
                    }
                }
                Attachment::Folder {
                    entries,
                    truncated: m.folder_truncated,
                }
            }
        });
        Ok(())
    }

    fn attach_visual(&mut self, png: &[u8], context: &str) -> Result<()> {
        valid(
            png.len() <= 5 * 1024 * 1024 && context.len() <= MAX_CUMULATIVE_TEXT_ATTACHMENTS_BYTES,
        )?;
        core::SecretRedactor::new()
            .inspect_workspace_source(context)
            .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
        self.images += 1;
        self.item_names.push("visual.png".into());
        self.items.push(Attachment::Image {
            mime: "image/png".into(),
            bytes: png.to_vec(),
        });
        self.item_names.push("visual.json".into());
        self.items.push(Attachment::Text(context.to_owned()));
        Ok(())
    }

    pub(super) fn redeem(
        &mut self,
        k: &Kernel,
        s: &Session,
        id: &SessionId,
        refs: &mut Vec<MessageAttachment>,
        tokens: Vec<AttachmentToken>,
    ) -> Result<()> {
        valid(
            tokens.len() + refs.len() + self.items.len() <= 20
                && tokens
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    == tokens.len(),
        )?;
        let ws_shield = if tokens.is_empty() {
            hex_core::PrivacyShield::absent()
        } else {
            workspace_policy::shield_for_session(k, s, id)?
        };
        let owner = k.media_owner(s)?;
        let mut total = 0;
        let mut text = 0;
        let supplied = self.items.len();
        for item in &self.items {
            match item {
                Attachment::Image { bytes, .. } => total += bytes.len() as u64,
                Attachment::Text(doc) => {
                    total += doc.len() as u64;
                    text += doc.len();
                }
                _ => {}
            }
        }
        for token in tokens {
            let (asset, bytes) = k
                .assets
                .consume_for_delivery(owner, id, &token)
                .map_err(drafts::attachment_error)?;
            let visual_duplicate = matches!(
                &asset,
                MessageAttachment::StagedAsset {
                    asset_kind: AttachmentKind::Image,
                    ..
                }
            ) && self.items[..supplied].iter().any(|item| {
                matches!(item,
                Attachment::Image { bytes: old, .. } if old == &bytes)
            });
            if !visual_duplicate {
                self.push_staged_asset(&asset, bytes, &ws_shield, (&mut total, &mut text))?;
            }
            refs.push(asset);
        }
        Ok(())
    }
    pub fn check(&self, providers: &Providers, id: &BackendId) -> Result<()> {
        if self.items.is_empty() {
            return Ok(());
        }
        let route = providers
            .route(id)
            .ok_or(Error::Rpc(ErrorCode::Unsupported))?;
        self.check_at(providers, &route, now()?)
    }

    pub fn check_at(
        &self,
        providers: &Providers,
        route: &providers::Route,
        at: SafeU64,
    ) -> Result<()> {
        if self.items.is_empty() {
            return Ok(());
        }
        if self.images > 0 && !providers.vision_at(route, at)? {
            return Err(Error::Rpc(ErrorCode::Unsupported));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn with_test_image() -> Self {
        Self {
            items: vec![Attachment::Image {
                mime: "image/png".into(),
                bytes: vec![0x89, b'P', b'N', b'G'],
            }],
            images: 1,
            ..Default::default()
        }
    }
}

pub(super) fn dispatch(
    db: &Connection,
    lanes: &mut Lanes,
    c: C,
    providers: &Providers,
    data: InputData,
) -> Result<A> {
    let C::SendMessage {
        session_id,
        text,
        attachments,
        retire_queued_item_id,
        mut mentions,
        override_backend_id,
        override_model_id,
        reply_to,
        attachment_tokens: _,
        reply_target,
        diff_annotations: _,
    } = c
    else {
        return Err(Error::Invalid);
    };
    validate_message_text(&text)?;
    // Settle on the scheduler's writer. Any admission, routing or lane failure
    // below rolls back both the answer and the continuation.
    let resume = if let Some(w) = data.resources.wizard.as_deref() {
        require(w.session_id == session_id)?;
        let (ack, changed) = ask_wizard::Wizard::settle_resume(db, w)?;
        if !changed {
            return Ok(ack);
        }
        require(active(db, &session_id)?.is_empty())?;
        Some(ack)
    } else {
        None
    };
    let mut s = SessionSummary::get(db, &session_id)?;
    workspace::check(db, &s)?;
    if let Some(scope) = s.workspace.scope_id() {
        admission::check_bind(db, scope)?;
    }
    if active(db, &session_id)?
        .iter()
        .any(|t| t.state == TurnState::PausedUnknownSideEffect)
    {
        return Err(Error::OutcomeUnknown);
    }
    require(!s.is_running && lanes.len() < 64)?;

    if mentions.is_empty() && matches!(reply_target, None | Some(ReplyTarget::Smart)) {
        let resolved = context::routing::resolve_mention_only_text(db, &s.target, &text, &[])?;
        if !resolved.is_empty() {
            mentions = resolved;
        }
    }
    let context::routing::Route { bots, rationale } = context::routing::route(
        db,
        &s,
        &mentions,
        reply_target.as_ref(),
        data.advice.as_ref(),
    )?;
    require(s.workspace.scope_id() == data.scope.as_ref() && bots.len() == data.bots.len())?;
    if let Some(w) = data.resources.wizard.as_deref() {
        require(!s.archived && bots.as_slice() == w.bot_id.as_slice())?;
    }
    if let Some(root) = &data.resources.root {
        root.check(db, data.scope.as_ref().ok_or(Error::Denied)?)?;
    }
    valid(!bots.is_empty() && lanes.len() + bots.len() <= 64)?;
    if let Some(id) = &data.admission {
        start::release(db, id)?;
    }
    s.is_running = true;
    let reply_to = w3_work::reply(db, &s, reply_to)?;
    if resume.is_none() {
        drafts::retire_draft(
            db,
            &session_id,
            &attachments,
            retire_queued_item_id.as_deref(),
            now()?.get(),
        )?;
    }
    if matches!(s.target, SessionTarget::GroupChat { .. })
        && let Some(fyi) = &data.resources.piggybacked_fyi
    {
        sessions::append(
            db,
            &mut s,
            TimelineEntryKind::SystemNotice {
                code: None,
                message: format!("[FYI] {}", fyi.merged_summary),
                severity: NoticeSeverity::Info,
            },
        )?;
    }
    let kind = if let Some(w) = data.resources.wizard.as_deref() {
        TimelineEntryKind::SystemNotice {
            code: None,
            message: format!("Ask wizard {} answered", w.wizard_id),
            severity: NoticeSeverity::Info,
        }
    } else {
        TimelineEntryKind::UserMessage {
            text: text.clone(),
            attachments,
            mentions,
            reply_to,
        }
    };
    let user_entry_seq = sessions::append(db, &mut s, kind)?;
    let mut dispatched_turn_ids = vec![];
    for (i, bot_id) in bots.iter().enumerate() {
        let bot = Bot::get(db, bot_id)?;
        require(bot == data.bots[i])?;
        let mut lane = Lane::start(
            db,
            &s,
            bot,
            text.clone(),
            (override_backend_id.clone(), override_model_id.clone()),
            (data.resources.clone(), rationale.clone()),
            providers,
        )?;
        lane.fault = i == 0 && text.trim() == "/demo 429";
        let id = lane.active.turn_id.clone();
        lanes.insert(id.clone(), lane);
        dispatched_turn_ids.push(id);
    }
    Ok(resume.unwrap_or(A::MessageAccepted {
        session_id,
        user_entry_seq,
        dispatched_turn_ids,
    }))
}

/// Validates, redacts, and formats `SendMessage.diff_annotations` for L3 tail injection ONLY.
pub(crate) fn validate_and_format_diff_annotations(
    annotations: &[DiffAnnotationRef],
) -> Result<Option<String>> {
    if annotations.is_empty() {
        return Ok(None);
    }
    valid(annotations.len() <= MAX_DIFF_ANNOTATIONS_PER_MESSAGE)?;
    let redactor = core::SecretRedactor::new();
    let mut out = String::from("<diff_review_annotations>");
    for ann in annotations {
        valid(
            !ann.rel_path.is_empty()
                && ann.rel_path.len() <= MAX_DIFF_ANNOTATION_PATH_BYTES
                && ann.start_line >= 1
                && ann.end_line >= ann.start_line
                && !ann.comment.trim().is_empty()
                && ann.comment.len() <= MAX_DIFF_ANNOTATION_COMMENT_BYTES
                && !ann
                    .comment
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')),
        )?;
        w3_work::files::validate_rel_path(&ann.rel_path)?;
        if let Some(hunk) = &ann.hunk_id {
            valid(
                !hunk.trim().is_empty()
                    && hunk.len() <= 128
                    && !hunk.chars().any(|c| c.is_control()),
            )?;
        }
        let side = match ann.side {
            DiffAnnotationSide::Old => "old",
            DiffAnnotationSide::New => "new",
        };
        let stripped = core::markdown_export::strip_host_home_prefixes(&ann.comment);
        let safe_comment = if redactor.inspect(&stripped).is_ok() {
            stripped
        } else {
            let redacted = redactor.redact_for_diagnostic(&stripped);
            if redactor.inspect(&redacted).is_ok() {
                redacted
            } else {
                "[redacted]".to_owned()
            }
        };
        out.push_str(&format!(
            "\n- path: {} [side: {}, lines: {}-{}",
            ann.rel_path, side, ann.start_line, ann.end_line
        ));
        if let Some(hunk) = &ann.hunk_id {
            out.push_str(&format!(", hunk: {hunk}"));
        }
        out.push_str("]\n  comment: ");
        out.push_str(safe_comment.trim());
    }
    out.push_str("\n</diff_review_annotations>");
    Ok(Some(out))
}

#[cfg(test)]
mod d77_input_tests {
    use super::*;

    #[test]
    fn text_and_attachment_limits_report_exact_byte_counts() -> Result<()> {
        let ok_text = "a".repeat(MAX_MESSAGE_TEXT_BYTES);
        assert!(validate_message_text(&ok_text).is_ok());
        let too_big = "a".repeat(MAX_MESSAGE_TEXT_BYTES + 1);
        match validate_message_text(&too_big) {
            Err(Error::Protocol(err)) => {
                assert_eq!(err.code, ErrorCode::ValidationFailed);
                assert!(err.message.contains("16384"));
                assert!(err.message.contains("16385"));
                assert!(err.message.contains("file attachment"));
                assert!(err.message.contains("128 KiB"));
            }
            _ => return Err(Error::Invalid),
        }

        let shield = hex_core::PrivacyShield::absent();
        let asset = MessageAttachment::StagedAsset {
            attachment_id: fresh(),
            asset_kind: AttachmentKind::Document,
            display_name: "notes.txt".into(),
            mime_type: "text/plain".into(),
            byte_len: safe(MAX_CUMULATIVE_TEXT_ATTACHMENTS_BYTES as u64)?,
            width: None,
            height: None,
            preview_hash: None,
            folder_file_count: None,
            folder_truncated: false,
        };
        let mut res = Resources::default();
        let (mut total, mut text_bytes) = (0u64, 0usize);
        res.push_staged_asset(
            &asset,
            vec![b'x'; MAX_CUMULATIVE_TEXT_ATTACHMENTS_BYTES],
            &shield,
            (&mut total, &mut text_bytes),
        )?;
        assert_eq!(res.items.len(), 1);
        assert_eq!(res.image_count(), 0);

        let mut res_over = Resources::default();
        let (mut total2, mut text_bytes2) = (0u64, 0usize);
        match res_over.push_staged_asset(
            &asset,
            vec![b'x'; MAX_CUMULATIVE_TEXT_ATTACHMENTS_BYTES + 1],
            &shield,
            (&mut total2, &mut text_bytes2),
        ) {
            Err(Error::Protocol(err)) => {
                assert_eq!(err.code, ErrorCode::ValidationFailed);
                assert!(err.message.contains("131072"));
                assert!(err.message.contains("131073"));
            }
            _ => return Err(Error::Invalid),
        }

        // D70 R5: benign workspace source literals pass `push_staged_asset`, while real
        // Bearer / provider secrets remain hard-blocked with `SecretRedactionBlocked`.
        let mut res_code = Resources::default();
        let (mut total3, mut text_bytes3) = (0u64, 0usize);
        res_code.push_staged_asset(
            &asset,
            b"<script>const token = 'abc12345'; const session = 'local-demo';</script>".to_vec(),
            &shield,
            (&mut total3, &mut text_bytes3),
        )?;
        assert_eq!(res_code.items.len(), 1);

        let mut res_secret = Resources::default();
        let (mut total4, mut text_bytes4) = (0u64, 0usize);
        assert!(matches!(
            res_secret.push_staged_asset(
                &asset,
                b"Authorization: Bearer secret_live_token_1234567890abcdef".to_vec(),
                &shield,
                (&mut total4, &mut text_bytes4),
            ),
            Err(Error::Rpc(ErrorCode::SecretRedactionBlocked))
        ));
        Ok(())
    }
}
