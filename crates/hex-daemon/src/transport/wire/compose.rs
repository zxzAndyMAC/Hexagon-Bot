pub(super) mod online;
use super::*;
use serde::{Deserialize, Serialize};

mod generator;
mod template;
pub(in crate::transport) use generator::Generator;
pub(super) use generator::{cancel, recover};
#[derive(Serialize, Deserialize, Default, PartialEq, Eq)]
enum Status {
    #[default]
    Ready,
    Generating,
    Failed,
    Cancelled,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Draft {
    #[serde(default)]
    origin: DraftOrigin,
    draft_id: DraftId,
    kind: ComposeDraftKind,
    pub(super) scope: Option<WorkspaceScopeId>,
    #[serde(default)]
    generation: Option<String>,
    confirmed: Option<(String, A)>,
    #[serde(default)]
    status: Status,
}
record!(Draft, DraftId, draft_id);
pub(super) fn validate(db: &Connection) -> Result<()> {
    for draft in Draft::all(db)? {
        require(draft.status != Status::Generating || draft.confirmed.is_none())?;
    }
    Ok(())
}

// A provider adapter may generate a proposal, never perform a save. Human
// edits and model output both cross the same validation at confirmation.
trait Composer {
    fn propose(
        &self,
        id: DraftId,
        prompt: &str,
        kind: ComposeDraftKind,
        slots: Vec<FallbackSlot>,
    ) -> Result<AssemblyDraft>;
}
struct Offline;
impl Composer for Offline {
    fn propose(
        &self,
        id: DraftId,
        prompt: &str,
        kind: ComposeDraftKind,
        slots: Vec<FallbackSlot>,
    ) -> Result<AssemblyDraft> {
        let title: String = prompt.trim().chars().take(22).collect();
        let mut bots = vec![];
        for role in template::Plan::parse(prompt).names(kind)? {
            bots.push(BotDraft {
                temp_id: fresh(),
                display_name: if kind == ComposeDraftKind::Group {
                    role.clone()
                } else {
                    format!("{title} · {role}")
                },
                color_token: "accent".into(),
                soul_markdown: format!("{role} · {prompt}"),
                recommended_slots: slots.clone(),
                tool_permissions: ToolPermissionProfile::ReadOnly,
            });
        }
        let group = (kind == ComposeDraftKind::Group).then(|| GroupDraft {
            display_name: title,
            color_token: "accent".into(),
            policy: GroupPolicy {
                routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 2 },
                max_bot_hops: 3,
            },
            member_temp_ids: bots.iter().map(|b| b.temp_id.clone()).collect(),
        });
        Ok(AssemblyDraft {
            draft_id: id,
            kind,
            bots,
            group,
            rationale: "Offline template · no model connected".into(),
            ready_backend_count: slots.len() as u32,
            complete: true,
        })
    }
}
pub(super) fn exists(db: &Connection, id: &DraftId) -> Result<()> {
    Draft::get(db, id).map(|_| ())
}
fn begin(db: &Connection, r: ComposeDraftRequest) -> Result<(Draft, String, Vec<FallbackSlot>)> {
    clean(&r.prompt)?;
    valid(r.prompt.len() <= 2048)?;
    if let Some(scope_id) = &r.workspace_scope_id {
        turns::admission::check_bind(db, scope_id)?;
        notes::allowed(
            db,
            &MemoryScope::Workspace {
                scope_id: scope_id.clone(),
            },
        )?;
    }
    let draft_id = DraftId::new(fresh());
    let kind = r
        .preferred_kind
        .unwrap_or_else(|| template::Plan::parse(&r.prompt).kind);
    let mut slots = catalog::demo_slots(db)?;
    if let Some(b) = r.preferred_backend_id {
        let index = slots
            .iter()
            .position(|s| s.backend_id == b)
            .ok_or(Error::Exhausted)?;
        slots.rotate_left(index);
    }
    Ok((
        Draft {
            origin: DraftOrigin::PrivateProposal,
            draft_id,
            kind,
            generation: r
                .workspace_scope_id
                .as_ref()
                .map(|id| workspace::generation(db, id))
                .transpose()?,
            scope: r.workspace_scope_id,
            confirmed: None,
            status: Status::Generating,
        },
        r.prompt,
        slots,
    ))
}
fn start(db: &Connection, r: ComposeDraftRequest, composer: &dyn Composer) -> Result<A> {
    let (mut row, prompt, slots) = begin(db, r)?;
    let draft_id = row.draft_id.clone();
    let draft = composer.propose(draft_id.clone(), &prompt, row.kind, slots)?;
    let topic = StreamTopic::ComposeDraft {
        draft_id: draft_id.clone(),
    };
    let mut partial = draft.clone();
    partial.complete = false;
    partial.group = None;
    partial.bots.truncate(1);
    streams::emit(db, &topic, |seq| StreamPayload::ComposeDraft {
        event: ComposeDraftStreamEvent::DraftDelta {
            draft_id: draft_id.clone(),
            seq,
            partial,
        },
    })?;
    streams::emit(db, &topic, |seq| StreamPayload::ComposeDraft {
        event: ComposeDraftStreamEvent::DraftReady {
            draft_id: draft_id.clone(),
            seq,
            draft,
        },
    })?;
    row.status = Status::Ready;
    row.origin = DraftOrigin::OfflineTemplate {
        reason: OfflineReason::NoAuthorizedProvider,
    };
    row.save(db)?;
    Ok(A::ComposeDraftStarted { draft_id })
}
fn confirm(db: &Connection, r: ConfirmDraftRequest) -> Result<A> {
    let mut saved = Draft::get(db, &r.draft_id)?;
    require(saved.status == Status::Ready)?;
    // Only the fields validated by save_chain/bot/group may persist. The
    // wire request also includes user-editable rationale and temporary IDs.
    let digest = hex_core::sha256(json(&r)?.as_bytes()).to_hex();
    if let Some((old, ack)) = saved.confirmed {
        require(old == digest)?;
        return Ok(ack);
    }
    if let Some(id) = &saved.scope {
        require(Some(workspace::generation(db, id)?) == saved.generation)?;
    }
    let d = &r.edited_draft;
    let invalid = |message| Error::Public(ErrorCode::ValidationFailed, message);
    if d.draft_id != r.draft_id {
        return Err(invalid("Draft ID mismatch"));
    }
    if !d.complete {
        return Err(invalid("Draft is incomplete"));
    }
    // The original kind selects a template. Only the final edited shape is saved.
    if (d.kind == ComposeDraftKind::Group) != d.group.is_some() {
        return Err(invalid("Draft kind and group do not match"));
    }
    if !(1..=16).contains(&d.bots.len()) {
        return Err(invalid("Draft must contain 1 to 16 bots"));
    }
    if d.kind == ComposeDraftKind::Bot && d.bots.len() != 1 {
        return Err(invalid("Bot draft must contain exactly one bot"));
    }
    let mut created_bots = vec![];
    let mut ids = std::collections::HashMap::new();
    for b in &d.bots {
        if b.temp_id.is_empty() {
            return Err(invalid("Missing temporary bot ID"));
        }
        if ids.contains_key(&b.temp_id) {
            return Err(invalid("Duplicate temporary bot ID"));
        }
        if b.recommended_slots.is_empty() {
            return Err(invalid("Missing fallback slots"));
        }
        let chain = catalog::save_chain(
            db,
            None,
            b.display_name.clone(),
            false,
            b.recommended_slots.clone(),
        )
        .map_err(|e| match e {
            Error::Invalid if clean_catalog_text(&b.display_name, 128, false).is_ok() => {
                invalid("Invalid fallback slots")
            }
            other => other,
        })?;
        let bot = catalog::save_bot(
            db,
            None,
            (b.display_name.clone(), b.color_token.clone()),
            b.soul_markdown.clone(),
            chain.chain_id,
            b.tool_permissions,
            Default::default(),
        )?;
        ids.insert(b.temp_id.clone(), bot.bot_id.clone());
        created_bots.push(bot);
    }
    let created_group = if let Some(g) = &d.group {
        let mismatch = || invalid("Group members must match draft bots");
        if g.member_temp_ids.len() != ids.len() {
            return Err(mismatch());
        }
        let mut policy = g.policy.clone();
        if let GroupRoutingMode::LeadBot { lead_bot_id } = &mut policy.routing_mode {
            *lead_bot_id = ids
                .get(lead_bot_id.as_str())
                .cloned()
                .ok_or_else(|| invalid("Lead bot must be a group member"))?;
        }
        let members = g
            .member_temp_ids
            .iter()
            .map(|id| ids.remove(id).ok_or_else(mismatch))
            .collect::<Result<_>>()?;
        Some(catalog::save_group(
            db,
            None,
            g.display_name.clone(),
            g.color_token.clone(),
            members,
            policy,
        )?)
    } else {
        None
    };
    let started_session = if r.start_session {
        let target = match &created_group {
            Some(g) => SessionTarget::GroupChat {
                group_id: g.group_id.clone(),
            },
            None => SessionTarget::DirectBot {
                bot_id: created_bots[0].bot_id.clone(),
            },
        };
        let workspace = if let Some(id) = &saved.scope {
            workspace::current(db, id)?
        } else {
            WorkspaceScope::Unbound
        };
        Some(sessions::create(db, target, workspace, None)?)
    } else {
        None
    };
    let ack = A::ComposeDraftConfirmed {
        created_bots,
        created_group,
        started_session,
    };
    saved.confirmed = Some((digest, ack.clone()));
    saved.save(db)?;
    Ok(ack)
}
pub(super) fn revoke(db: &Connection, id: &WorkspaceScopeId) -> Result<Vec<DraftId>> {
    let mut ids = vec![];
    for row in Draft::all(db)? {
        if row.scope.as_ref() == Some(id)
            && row.confirmed.is_none()
            && matches!(row.status, Status::Generating | Status::Ready)
        {
            cancel(db, &row.draft_id)?;
            ids.push(row.draft_id);
        }
    }
    Ok(ids)
}
pub(super) fn command(db: &Connection, c: C) -> Result<A> {
    match c {
        C::StartComposeDraft { request } => start(db, request, &Offline),
        C::ConfirmComposeDraft { request } => confirm(db, request),
        _ => notes::command(db, c),
    }
}
#[derive(Serialize, Deserialize, Default, Debug, PartialEq, Eq)]
pub enum DraftOrigin {
    #[default]
    Unknown,
    OfflineTemplate {
        reason: OfflineReason,
    },
    PrivateProposal,
    Fixture {
        backend_id: BackendId,
        attempt_id: uuid::Uuid,
    },
    ModelGenerated {
        backend_id: BackendId,
        attempt_id: uuid::Uuid,
    },
}
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub enum OfflineReason {
    NoAuthorizedProvider,
}
impl Store {
    pub fn draft_origin(
        &self,
        gate: &crate::auth::AuthGate,
        session: &Session,
        permit: crate::platform::Permit,
        id: &DraftId,
    ) -> Result<DraftOrigin> {
        gate.consume(
            session,
            uuid::Uuid::parse_str(id.as_str()).map_err(|_| Error::Invalid)?,
            Op::Read,
            permit,
        )?;
        let id = id.clone();
        self.db.call(move |db| Ok(Draft::get(db, &id)?.origin))
    }
}
