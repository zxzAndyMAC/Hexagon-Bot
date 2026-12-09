//! H02 skill-only consumer. The embedding host supplies independently reviewed
//! versions. Neither parsed project/global files nor model inputs can add pins.
use super::{
    Binding, Envelope, FailureMode, Handler, Host, Instance, Matched, Registry, SkillMode, Source,
    SourceKind,
};
use crate::{
    db::Db,
    provider::{ContentBlock, Message, Role},
    tools::{LoadSkill, ToolContext, ToolError},
    trace::EventKind,
    turn::TurnError,
};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    path::Path,
    sync::{Arc, RwLock},
};

/// No Deserialize: review authority enters exclusively through Workbench's
/// in-process host API. The scope and both content versions are mandatory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReviewedSkillHook {
    pub project_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub binding: Binding,
    pub skill: String,
    pub canonical_source: String,
    pub source_digest: String,
    pub instructions_digest: String,
}

#[derive(Default, Clone, Debug)]
pub struct SkillHooks {
    live: Arc<RwLock<Vec<ReviewedSkillHook>>>,
    sources: Arc<RwLock<Registry>>,
    child_ceiling: Option<Arc<Vec<ReviewedSkillHook>>>,
    #[cfg(test)]
    fixture_root: Arc<RwLock<Option<Arc<FixtureAuthority>>>>,
}
#[cfg(test)]
pub(crate) static FIXTURE_AUTHORITY: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A test fixture owns one explicitly selected closure. The synthetic global
/// home lives inside that closure; tests never inherit or mutate the host HOME.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct FixtureAuthority {
    id: u64,
    root: std::path::PathBuf,
    home: std::path::PathBuf,
}

#[cfg(test)]
static FIXTURE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
#[cfg(test)]
static FIXTURE_HOMES: std::sync::Mutex<Vec<(u64, std::path::PathBuf, std::path::PathBuf)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
impl FixtureAuthority {
    fn new(root: &Path) -> Arc<Self> {
        let root = root.canonicalize().unwrap();
        let home = root.join(".hexagon/local/fixture-global-home");
        let id = FIXTURE_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let authority = Arc::new(Self { id, root, home });
        FIXTURE_HOMES.lock().expect("fixture registry").push((
            id,
            authority.root.clone(),
            authority.home.clone(),
        ));
        authority
    }
}

#[cfg(test)]
impl Drop for FixtureAuthority {
    fn drop(&mut self) {
        if let Ok(mut homes) = FIXTURE_HOMES.lock() {
            homes.retain(|(id, _, _)| *id != self.id);
        }
    }
}

/// Resolve the synthetic HOME for a registered fixture root. The lookup is keyed
/// by canonical closure membership, never by TMPDIR or process environment.
#[cfg(test)]
pub(crate) fn fixture_home(root: &Path) -> Option<std::path::PathBuf> {
    let root = root.canonicalize().ok()?;
    let homes = FIXTURE_HOMES.lock().ok()?;
    homes
        .iter()
        .filter(|(_, base, _)| root.starts_with(base))
        .max_by_key(|(_, base, _)| base.components().count())
        .map(|(_, _, home)| home.clone())
}

#[cfg(test)]
fn resolved_within(base: &Path, path: &Path) -> Option<std::path::PathBuf> {
    if path
        .components()
        .any(|p| matches!(p, std::path::Component::ParentDir))
    {
        return None;
    }
    let mut cursor = path.to_path_buf();
    let mut suffix = Vec::new();
    loop {
        if let Ok(mut resolved) = cursor.canonicalize() {
            for part in suffix.iter().rev() {
                resolved.push(part);
            }
            return resolved.starts_with(base).then_some(resolved);
        }
        let name = cursor.file_name()?.to_os_string();
        suffix.push(name);
        if !cursor.pop() {
            return None;
        }
    }
}

#[cfg(test)]
fn fixture_path(base: &Path, path: &Path) -> bool {
    let Some(path) = resolved_within(base, path) else {
        return false;
    };
    for item in path.ancestors().take_while(|p| p.starts_with(base)) {
        match item.symlink_metadata() {
            Ok(m) if m.is_symlink() => return false,
            Ok(m) if m.is_file() => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if m.nlink() != 1 {
                        return false;
                    }
                }
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return false,
        }
    }
    true
}
impl SkillHooks {
    pub(crate) fn receiver_owned(&self, root: &Path) -> bool {
        #[cfg(test)]
        {
            self.fixture_root
                .read()
                .expect("fixture authority poisoned")
                .as_ref()
                .is_some_and(|authority| {
                    root.canonicalize()
                        .is_ok_and(|root| root.starts_with(&authority.root))
                })
        }
        #[cfg(not(test))]
        {
            let _ = root;
            false
        }
    }
    /// The isolated regression harness explicitly selects the fixture closure it
    /// owns. Nested host/worker scenarios select their common test-created
    /// container; no TMPDIR, HOME, or HEXAGON_* environment variable participates.
    #[cfg(test)]
    pub(crate) fn own_fixture(&self, root: &Path) {
        let authority = FixtureAuthority::new(root);
        *self
            .fixture_root
            .write()
            .expect("fixture authority poisoned") = Some(authority);
    }
    pub(crate) fn with_receiver_authority<T>(
        &self,
        root: &Path,
        f: impl FnOnce() -> Result<T, crate::provider::ProviderError>,
    ) -> Result<T, crate::provider::ProviderError> {
        #[cfg(test)]
        if self.receiver_owned(root) {
            let fail = || {
                crate::provider::ProviderError::Unsupported(
                    "fixture authority outside exclusive scope".into(),
                )
            };
            let authority = self
                .fixture_root
                .read()
                .expect("fixture authority poisoned")
                .clone()
                .ok_or_else(fail)?;
            let base = authority.root.clone();
            let _permit = FIXTURE_AUTHORITY.lock().map_err(|_| fail())?;
            let policy_paths = [
                root.join(".hexagon/hooks.json"),
                root.join(".hexagon/local/skill-mutes.json"),
                root.join(".hexagon/evaluation-worker"),
                root.join(".hexagon/evaluation-control.json"),
                root.join(".hexagon/evaluation-budget.json"),
                root.join(".hexagon/state.db"),
                authority.home.join(".hexagon/skill-mutes.json"),
                authority.home.join(".hexagon/skills"),
            ];
            if policy_paths.iter().any(|p| !fixture_path(&base, p)) {
                return Err(fail());
            }
            if !root.join(".hexagon/evaluation-worker").exists() {
                if crate::skills::skill_dirs(root)
                    .iter()
                    .any(|p| !fixture_path(&base, p))
                {
                    return Err(fail());
                }
                return f();
            }
            // A controlled evaluation may have two SQLite owners. The host and
            // budget bindings must denote the same private debug database.
            let read = |name: &str| -> Option<serde_json::Value> {
                serde_json::from_slice(&std::fs::read(root.join(".hexagon").join(name)).ok()?).ok()
            };
            let control = read("evaluation-control.json").ok_or_else(fail)?;
            let budget = read("evaluation-budget.json").ok_or_else(fail)?;
            let host = Path::new(control["host"].as_str().ok_or_else(fail)?);
            let db_path = host.join(".hexagon/state.db");
            if budget["scope"] != "scripted_debug"
                || budget["host"] != control["host"]
                || host == root
                || !fixture_path(&base, &db_path)
                || !root.starts_with(host.join(".hexagon/evaluation-runs"))
            {
                return Err(fail());
            }
            let host_db = Db::open_current(db_path).map_err(|_| fail())?;
            host_db
                .conn()
                .busy_timeout(std::time::Duration::ZERO)
                .map_err(|_| fail())?;
            let _host = rusqlite::Transaction::new_unchecked(
                host_db.conn(),
                rusqlite::TransactionBehavior::Immediate,
            )
            .map_err(|_| fail())?;
            return crate::evaluation::control::with_fenced_authority(f);
        }
        let _ = (root, f);
        Err(crate::provider::ProviderError::Unsupported(
            "protected receiver lacks exclusive authority".into(),
        ))
    }

    pub(crate) fn register_host(
        &self,
        source: Source,
        bytes: &[u8],
        mandatory: &std::collections::BTreeSet<String>,
    ) -> Result<(), super::ContractError> {
        if !matches!(
            source.kind,
            SourceKind::Managed | SourceKind::Builtin | SourceKind::Plugin
        ) {
            return Err(super::ContractError::Configuration);
        }
        #[cfg(test)]
        let _gate = self
            .fixture_root
            .read()
            .expect("fixture authority poisoned")
            .is_some()
            .then(|| FIXTURE_AUTHORITY.lock().expect("fixture authority"));
        self.sources
            .write()
            .expect("skill hook sources poisoned")
            .register(source, bytes, mandatory)
    }
    pub(crate) fn replace(&self, reviews: Vec<ReviewedSkillHook>) {
        #[cfg(test)]
        let _gate = self
            .fixture_root
            .read()
            .expect("fixture authority poisoned")
            .is_some()
            .then(|| FIXTURE_AUTHORITY.lock().expect("fixture authority"));
        *self.live.write().expect("skill hook policy poisoned") = reviews;
    }
    pub(crate) fn for_child(&self) -> Self {
        Self {
            live: self.live.clone(),
            #[cfg(test)]
            fixture_root: self.fixture_root.clone(),
            sources: self.sources.clone(),
            child_ceiling: Some(Arc::new(
                self.live
                    .read()
                    .expect("skill hook policy poisoned")
                    .clone(),
            )),
        }
    }
    fn proof(&self, host: &Host, matched: &Matched, snapshot: &Snapshot) -> Option<String> {
        let reviews = self.live.read().ok()?;
        let pin = reviews.iter().find(|p| {
            self.child_ceiling
                .as_ref()
                .is_none_or(|ceiling| ceiling.contains(p))
                && p.project_id == host.project_id
                && p.session_id == host.session_id
                && p.agent_id == host.agent_id
                && p.binding == matched.key.hook
                && p.skill == snapshot.skill
                && p.canonical_source == snapshot.canonical_source
                && p.source_digest == snapshot.digest
                && p.instructions_digest == snapshot.instructions_digest
        })?;
        crate::evaluation::config::digest(pin).ok()
    }
}

fn reason_code(error: &TurnError) -> &str {
    match error {
        TurnError::Tool(ToolError::NotExecuted(code)) if code.starts_with("hook_") => code,
        _ => "hook_skill_rejected",
    }
}

fn refused(reason: &str) -> TurnError {
    ToolError::NotExecuted(reason.into()).into()
}

/// One monotonic budget covers source discovery, the cross-process lease and
/// every selected handler. Only the host can shorten it or cancel the work.
struct EventBudget<'a> {
    db: &'a Db,
    ctx: &'a ToolContext,
    end: std::time::Instant,
    cancelled: std::cell::Cell<bool>,
}
impl<'a> EventBudget<'a> {
    fn new(db: &'a Db, ctx: &'a ToolContext) -> Self {
        let end = std::time::Instant::now() + super::budget::EVENT_WAIT;
        Self {
            db,
            ctx,
            end: ctx.deadline.unwrap_or(end).min(end),
            cancelled: Default::default(),
        }
    }
    fn active(&self) -> bool {
        if !self.cancelled.get()
            && std::time::Instant::now() < self.end
            && !crate::turn::halted(self.db, self.ctx)
        {
            return true;
        }
        self.cancelled.set(true);
        false
    }
    fn check(&self) -> Result<(), TurnError> {
        if self.active() {
            Ok(())
        } else {
            Err(refused("hook_event_cancelled_or_expired"))
        }
    }
    // H1: SQLite's normal writer wait can exceed a short parent deadline.
    // Probe for the write lease without blocking the caller's cancellation
    // checks, then restore this connection's own timeout for other consumers.
    fn transaction(&self) -> Result<rusqlite::Transaction<'_>, TurnError> {
        let conn = self.db.conn();
        let previous: u32 = conn.pragma_query_value(None, "busy_timeout", |r| r.get(0))?;
        loop {
            // Empty configurations still freeze for replay even for a sleeping
            // role. Cancellation becomes relevant when admitting a handler or
            // waiting on a contested resource.
            conn.busy_timeout(std::time::Duration::ZERO)?;
            let tx = rusqlite::Transaction::new_unchecked(
                conn,
                rusqlite::TransactionBehavior::Immediate,
            );
            conn.busy_timeout(std::time::Duration::from_millis(previous.into()))?;
            match tx {
                Ok(tx) => return Ok(tx),
                Err(err) if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => {
                    self.check()?;
                    self.wait();
                }
                Err(err) => return Err(err.into()),
            }
        }
    }
    fn wait(&self) {
        std::thread::sleep(
            self.end
                .saturating_duration_since(std::time::Instant::now())
                .min(std::time::Duration::from_millis(5)),
        );
    }
    fn lease(&self) -> Result<std::fs::File, TurnError> {
        loop {
            self.check()?;
            match crate::usage::acquire_request_lock(&self.ctx.repo_root, "hook-skill-v1") {
                Ok((lease, _)) => return Ok(lease),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    self.wait();
                }
                Err(e) => return Err(ToolError::Io(e).into()),
            }
        }
    }
}

fn config_at(
    reg: &mut Registry,
    root: &Path,
    kind: SourceKind,
    source_id: &str,
    time: &EventBudget,
) -> Result<(), TurnError> {
    let path = root.join(".hexagon/hooks.json");
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Ok(meta) if meta.file_type().is_file() => {}
        _ => return Err(refused("invalid_hook_configuration")),
    }
    let canonical_root = root.canonicalize().map_err(ToolError::Io)?;
    if path.canonicalize().map_err(ToolError::Io)? != canonical_root.join(".hexagon/hooks.json")
        || crate::tools::sensitive_file_path(&path)
    {
        return Err(refused("invalid_hook_configuration"));
    }
    time.check()?;
    let file = crate::tools::host::open_readonly(&canonical_root.join(".hexagon/hooks.json"))?;
    let result = reg.register_reader(
        Source {
            kind,
            id: source_id.into(),
        },
        file,
        &Default::default(),
        &|| time.active(),
    );
    time.check()?;
    result.map_err(|e| refused(&e.to_string()))
}

fn registry(ctx: &ToolContext, time: &EventBudget) -> Result<Registry, TurnError> {
    let mut reg = ctx
        .skill_hooks
        .sources
        .read()
        .expect("skill hook sources poisoned")
        .clone();
    if !ctx.repo_root.join(".hexagon/evaluation-worker").exists() {
        let ambient_home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        #[cfg(test)]
        let ambient_home = fixture_home(&ctx.repo_root).or(ambient_home);
        if let Some(home) = ambient_home {
            config_at(
                &mut reg,
                &home,
                SourceKind::Global,
                "~/.hexagon/hooks.json",
                time,
            )?;
        }
    }
    config_at(
        &mut reg,
        &ctx.repo_root,
        SourceKind::Project,
        ".hexagon/hooks.json",
        time,
    )?;
    Ok(reg)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    skill: String,
    canonical_source: String,
    digest: String,
    manual_only: bool,
    grant_id: Option<String>,
    instructions_digest: String,
    mode: SkillMode,
    trust_digest: Option<String>,
    // Stored in the protected workbench DB. Never put the text into a trace,
    // a filesystem spill, a diagnostic, or a public Hook receipt.
    text: String,
    original_instructions: Option<String>,
}

impl Snapshot {
    fn echoes(&self, text: &str) -> bool {
        self.mode == SkillMode::Activate
            && [
                &self.text[..],
                self.original_instructions.as_deref().unwrap_or(""),
            ]
            .into_iter()
            .flat_map(str::lines)
            .map(str::trim)
            .any(|line| {
                !line.is_empty()
                    && (text.contains(line)
                        || (!text.trim().is_empty() && line.contains(text.trim())))
            })
    }
}
/// A recovery packet written by an older host may contain a verbatim model
/// echo. Classify its partial against the original protected consumption facts.
pub(crate) fn public_recovery_partial(
    db: &Db,
    project: &str,
    agent: &str,
    stage: Option<&str>,
    turn: i64,
    partial: Option<String>,
) -> Option<String> {
    let text = partial?;
    let mut stmt=db.conn().prepare("SELECT DISTINCT r.snapshot FROM hook_skill_deliveries d
        JOIN events e ON e.id=d.request_id JOIN hook_skill_receipts r ON r.execution_key=d.execution_key
        WHERE e.project_id=?1 AND e.agent_id=?2 AND e.stage_run_id IS ?3
          AND (e.root_turn_id=?4 OR e.root_turn_id=(SELECT root_turn_id FROM events WHERE id=?4 AND project_id=?1 AND agent_id=?2 AND stage_run_id IS ?3))").ok()?;
    let rows = stmt
        .query_map(params![project, agent, stage, turn], |r| {
            r.get::<_, String>(0)
        })
        .ok()?;
    for row in rows {
        let snapshot: Snapshot = serde_json::from_str(&row.ok()?).ok()?;
        // R11 round-2 review: line matching is not a containment proof — a
        // cross-frame or prefix/suffix fragment can still carry protected
        // body. Once Activate instructions were delivered to this turn, the
        // raw partial stays inside the protected boundary; the public view
        // only ever sees verifiably-safe content.
        if snapshot.mode == SkillMode::Activate || snapshot.echoes(&text) {
            return None;
        }
    }
    Some(text)
}
fn allowed(
    db: &Db,
    ctx: &ToolContext,
    snapshot: &Snapshot,
    time: &EventBudget,
) -> Result<(), TurnError> {
    let name = &snapshot.skill;
    let session = ctx.stage_run_id.as_ref().unwrap_or(&ctx.agent_id);
    if crate::skills::protected_muted(&ctx.repo_root, session, name)
        .map_err(|_| refused("hook_skill_mutes_unreadable"))?
    {
        return Err(refused("hook_skill_muted"));
    }
    // H4: a version pin identifies content; it cannot grant read access to a
    // file. Reuse the file policy for the discovered source on every delivery.
    let source = Path::new(&snapshot.canonical_source);
    if source.is_absolute() {
        let root = ctx.repo_root.canonicalize().map_err(ToolError::Io)?;
        let path = source.strip_prefix(root).unwrap_or(source);
        if !matches!(
            crate::permissions::evaluate_logged(
                db,
                ctx,
                &crate::tools::FsRead,
                "fs_read",
                &json!({"path":path})
            )?,
            crate::permissions::Decision::Allow { .. }
        ) {
            return Err(refused("hook_skill_read_denied"));
        }
    }
    if snapshot.mode == SkillMode::Activate {
        if let Some(id) = &snapshot.grant_id {
            let valid: bool=db.conn().query_row("SELECT EXISTS(SELECT 1 FROM grants WHERE id=?1 AND agent_id=?2 AND kind='skill' AND name=?3)",params![id,ctx.agent_id,name],|r|r.get(0))?;
            if !valid {
                return Err(refused("hook_skill_grant_revoked"));
            }
        }
        // H4: only the existing host's actual owner invocation can satisfy this
        // manual gate. A reviewed Hook never creates an invocation or a grant.
        let current =
            crate::skills::SkillLoader::resolve(&ctx.repo_root, name, true, &|| time.active())
                .ok_or_else(|| refused("hook_skill_unavailable"))?;
        if current.canonical_source != snapshot.canonical_source {
            return Err(refused("hook_skill_source_changed"));
        }
        let manual_now = current.disable_model_invocation;
        time.check()?;
        if (snapshot.manual_only || manual_now) && !ctx.manual_skill_invocations.contains(name) {
            return Err(refused("hook_skill_manual_only"));
        }
        if !matches!(
            crate::permissions::evaluate_logged(
                db,
                ctx,
                &LoadSkill,
                "load_skill",
                &json!({"name": name})
            )?,
            crate::permissions::Decision::Allow { .. }
        ) {
            return Err(refused("hook_skill_permission_required"));
        }
    }
    Ok(())
}

fn load(
    db: &Db,
    ctx: &ToolContext,
    env: &Envelope,
    matched: &Matched,
    time: &EventBudget,
) -> Result<Snapshot, TurnError> {
    let Handler::Skill { mode, skill } = &matched.handler else {
        return Err(refused("command_hook_unavailable"));
    };
    let selected =
        crate::skills::SkillLoader::resolve(&ctx.repo_root, skill, true, &|| time.active());
    time.check()?;
    let selected = selected.ok_or_else(|| refused("hook_skill_unavailable"))?;
    let mut snapshot = Snapshot {
        skill: skill.clone(),
        mode: *mode,
        digest: selected.source_digest.clone(),
        manual_only: selected.disable_model_invocation,
        canonical_source: selected.canonical_source.clone(),
        grant_id: db
            .conn()
            .query_row(
                "SELECT id FROM grants WHERE agent_id=?1 AND kind='skill' AND name=?2",
                params![ctx.agent_id, skill],
                |r| r.get(0),
            )
            .optional()?,
        instructions_digest: String::new(),
        trust_digest: None,
        text: String::new(),
        original_instructions: None,
    };
    allowed(db, ctx, &snapshot, time)?;
    match mode {
        SkillMode::Suggest => snapshot.text = selected.description.clone(),
        SkillMode::Activate => {
            // H4: read full instructions only after live permission, mute and
            // manual gates. Recheck the identity/flags on the actual open file.
            let body = crate::skills::SkillLoader::resolve(&ctx.repo_root, skill, false, &|| {
                time.active()
            });
            time.check()?;
            let selected = body
                .filter(|s| {
                    s.canonical_source == snapshot.canonical_source
                        && s.disable_model_invocation == snapshot.manual_only
                })
                .ok_or_else(|| refused("hook_skill_source_changed"))?;
            snapshot.digest = selected.source_digest.clone();
            snapshot.text = crate::experience::loading_view(db, ctx, skill, &selected.instructions)
                .map_err(|_| refused("hook_skill_view_unavailable"))?;
            snapshot.original_instructions = Some(selected.instructions.clone());
            snapshot.instructions_digest =
                crate::evaluation::config::digest(&snapshot.text).map_err(ToolError::Io)?;
            snapshot.trust_digest = Some(
                ctx.skill_hooks
                    .proof(&env.host, matched, &snapshot)
                    .ok_or_else(|| refused("hook_skill_untrusted"))?,
            );
        }
    }
    Ok(snapshot)
}

#[derive(Clone, Debug)]
pub(crate) struct Selection {
    pub env: Envelope,
    pub key: String,
    pub matched: Matched,
    snapshot: Snapshot,
    candidates: Option<super::budget::CandidateBudget>,
}

impl Selection {
    fn recheck(&self, db: &Db, ctx: &ToolContext) -> Result<(), TurnError> {
        let current = crate::session_host::current(db, &ctx.project_id)?;
        if current.is_none_or(|s| {
            s.session_id != self.env.host.session_id
                || s.status.terminal()
                || s.status == crate::session_host::SessionStatus::Paused
        }) {
            return Err(refused("hook_session_changed"));
        }
        if let Some(dispatch) = self.env.host.child_dispatch_id {
            let closed:bool=db.conn().query_row("SELECT EXISTS(SELECT 1 FROM events WHERE project_id=?1 AND kind='system'
                AND json_extract(payload,'$.kind')='child_dispatch_outcome' AND json_extract(payload,'$.child_origin.reservation')=?2)",
                params![ctx.project_id,dispatch],|r|r.get(0))?;
            if closed {
                return Err(refused("hook_child_closed"));
            }
        }
        allowed(db, ctx, &self.snapshot, &EventBudget::new(db, ctx))?;
        if self.snapshot.mode == SkillMode::Activate
            && (crate::evaluation::config::digest(&self.snapshot.text).map_err(ToolError::Io)?
                != self.snapshot.instructions_digest
                || self.snapshot.trust_digest.is_none()
                || ctx
                    .skill_hooks
                    .proof(&self.env.host, &self.matched, &self.snapshot)
                    != self.snapshot.trust_digest)
        {
            return Err(refused("hook_skill_review_revoked"));
        }
        // revision15 (msg_1faac8bd9208): the live source gate fires only on
        // an explicit 'materializing' receipt — a pin whose admission is
        // still open and never reached verified handoff. Frozen receipts
        // replay stored bytes unconditionally: the freeze boundary is the
        // column, not envelope or call-site inference.
        let materializing = self.snapshot.mode == SkillMode::Activate
            && db.conn().query_row(
                "SELECT freeze_state='materializing' FROM hook_skill_receipts WHERE execution_key=?1",
                [&self.key],
                |r| r.get::<_, bool>(0),
            )?;
        if materializing {
            // R11 gate red "source before" (joint write-sides): restore()
            // replays the STORED snapshot, so every hash compare above is
            // stored-against-stored and nothing re-reads the file. The pinned
            // source_digest is the only attestation of the SKILL.md bytes;
            // an in-place overwrite after Prepared must refuse the same way a
            // deny rule does. Fail closed: unreadable source = revoked pin.
            let body = std::fs::read_to_string(&self.snapshot.canonical_source)
                .map_err(|_| refused("hook_skill_source_changed"))?;
            if crate::evaluation::config::digest(&body).map_err(ToolError::Io)?
                != self.snapshot.digest
            {
                return Err(refused("hook_skill_source_changed"));
            }
        }
        if let Some(text) = &self.snapshot.original_instructions {
            let view = crate::experience::loading_view(db, ctx, &self.snapshot.skill, text)
                .map_err(|_| refused("hook_skill_view_unavailable"))?;
            if view != self.snapshot.text {
                return Err(refused("hook_skill_view_revoked"));
            }
        }
        Ok(())
    }
    pub(crate) fn echoes_instructions(&self, text: &str) -> bool {
        self.snapshot.echoes(text)
    }
    pub(crate) fn carries_instructions(&self) -> bool {
        self.snapshot.mode == SkillMode::Activate
    }
    pub(crate) fn block(&self) -> ContentBlock {
        let data = match self.snapshot.mode {
            SkillMode::Suggest => {
                json!({"skill_suggestion":self.snapshot.skill,"reason":self.snapshot.text,"source":self.snapshot.canonical_source,"hook":self.matched.key.hook,"candidate_budget":self.candidates,"count_limit":super::budget::CANDIDATES,"text_bytes_limit":super::budget::TEXT_BYTES})
            }
            SkillMode::Activate => {
                json!({"skill":self.snapshot.skill,"instructions":self.snapshot.text,"source":self.snapshot.canonical_source,"digest":self.snapshot.digest,"resource_scope":"SKILL.md"})
            }
        };
        ContentBlock::Text {
            text: data.to_string(),
            citations: None,
        }
    }
}

/// First persist the event binding, then atomically claim the Skill execution
/// and commit its complete result. Replay never rediscovers a finished handler.
pub(crate) fn event(
    db: &Db,
    ctx: &ToolContext,
    env: Envelope,
) -> Result<Vec<Selection>, TurnError> {
    let time = EventBudget::new(db, ctx);
    let key = serde_json::to_string(&env.event_key())?;
    let bound: bool = db.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM hook_skill_events WHERE event_key=?1)",
        [&key],
        |r| r.get(0),
    )?;
    if !bound {
        let matches = registry(ctx, &time)?
            .freeze_checked(&env, &|| time.active())
            .map_err(|e| refused(&e.to_string()))?;
        let tx = time.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO hook_skill_events(event_key,envelope,matches_json,disposition) VALUES (?1,?2,?3,?4)",
            params![key,serde_json::to_string(&env)?,serde_json::to_string(&matches)?,if matches.is_empty(){"committed"}else{"pending"}])?;
        tx.commit()?;
    }
    let empty: bool = db.conn().query_row(
        "SELECT matches_json='[]' FROM hook_skill_events WHERE event_key=?1",
        [&key],
        |r| r.get(0),
    )?;
    if empty {
        return Ok(Vec::new());
    }
    // The OS lease coordinates concurrent readers across processes and is
    // released by exit. SQLite receipts remain authoritative across reopen.
    // Never hold the SQLite writer while reading a Skill: owner revocation
    // and cancellation must be able to commit on their control connection.
    let _lease = time.lease()?;
    let (host,definitions,status,keys):(String,String,String,String)=db.conn().query_row(
        "SELECT envelope,matches_json,disposition,selected_keys FROM hook_skill_events WHERE event_key=?1",
        [&key],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    let frozen: Envelope = serde_json::from_str(&host)?;
    if frozen.host.agent_id != env.host.agent_id
        || frozen.host.child_dispatch_id != env.host.child_dispatch_id
    {
        return Ok(Vec::new());
    }
    if status == "committed" {
        let refs: Vec<ViewRef> = serde_json::from_str(&keys)?;
        return refs
            .iter()
            .map(|r| restore(db, ctx, &env.host.session_id, r))
            .collect();
    }
    if status != "pending" {
        return Err(refused("hook_event_blocked"));
    }
    let matches: Vec<Matched> = serde_json::from_str(&definitions)?;
    let mut selected = Vec::new();
    let mut failure = None;
    for matched in matches {
        let execution = serde_json::to_string(&matched.key)?;
        let outcome = load_once(&time, &frozen, &matched, &key, &execution)?;
        let snapshot = match outcome {
            Ok(value) => value,
            Err(code) => {
                rejected(db, ctx, &frozen, &matched, &code)?;
                if matched.mode == FailureMode::Blocking {
                    failure = Some(refused(&code));
                    break;
                }
                continue;
            }
        };
        selected.push(Selection {
            env: frozen.clone(),
            key: execution,
            matched,
            snapshot,
            candidates: None,
        });
    }
    let mut budget = super::budget::CandidateBudget::default();
    selected.retain(|s| s.snapshot.mode != SkillMode::Suggest || budget.admit(&s.snapshot.text));
    for item in &mut selected {
        if item.snapshot.mode == SkillMode::Suggest {
            item.candidates = Some(budget.clone());
        }
    }
    let refs = selected
        .iter()
        .map(Selection::reference)
        .collect::<Result<Vec<_>, _>>()?;
    time.check()?;
    let tx = time.transaction()?;
    tx.execute("UPDATE hook_skill_events SET disposition=?2,selected_keys=?3,candidate_summary=?4 WHERE event_key=?1",
        params![key,if failure.is_some(){"blocked"}else{"committed"},serde_json::to_string(&refs)?,
        serde_json::to_string(&budget)?])?;
    if budget.truncation.is_some() {
        db.append_event(
            &ctx.project_id,
            EventKind::System,
            json!({"kind":"hook_candidates_truncated","event":env.event_key(),
            "original":budget.original,"retained":budget.retained,"reason":budget.truncation}),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
        )?;
    }
    tx.commit()?;
    match failure {
        Some(e) => Err(e),
        None => Ok(selected),
    }
}

/// The caller holds the crash-released project Hook lease. Each decided load
/// commits independently, including refusal, before the event admits any result.
fn load_once(
    time: &EventBudget,
    env: &Envelope,
    matched: &Matched,
    event: &str,
    execution: &str,
) -> Result<Result<Snapshot, String>, TurnError> {
    let (db, ctx) = (time.db, time.ctx);
    time.check()?;
    let prior: Option<(Option<String>, Option<String>)> = db
        .conn()
        .query_row(
            "SELECT snapshot,failure_code FROM hook_skill_receipts WHERE execution_key=?1",
            [execution],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((snapshot, failure)) = prior {
        return match (snapshot, failure) {
            (Some(bytes), None) => Ok(Ok(serde_json::from_str(&bytes)?)),
            (None, Some(code)) => Ok(Err(code)),
            _ => Err(refused("hook_receipt_missing")),
        };
    }
    let lost=matched.key.instance.is_none() && db.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM hook_skill_events e JOIN json_each(e.selected_keys) c WHERE json_extract(c.value,'$.execution')=?1)",
        [execution],|r|r.get::<_,bool>(0))?;
    let loaded = if lost {
        Err(refused("hook_receipt_missing"))
    } else {
        load(db, ctx, env, matched, time)
    };
    time.check()?;
    let result = loaded.map_err(|err| reason_code(&err).to_owned());
    let tx = time.transaction()?;
    tx.execute("INSERT INTO hook_skill_receipts(execution_key,event_key,snapshot,failure_code,freeze_state) VALUES (?1,?2,?3,?4,'materializing')",
        params![execution,event,result.as_ref().ok().map(serde_json::to_string).transpose()?,result.as_ref().err()])?;
    tx.commit()?;
    Ok(result)
}

fn rejected(
    db: &Db,
    ctx: &ToolContext,
    env: &Envelope,
    matched: &Matched,
    reason: &str,
) -> Result<(), TurnError> {
    db.append_event(
        &ctx.project_id,
        EventKind::System,
        json!({"kind":"hook_skill_rejected","event":env.event_key(),"hook":matched.key.hook,
        "reason":reason,"activation_root_turn_id":ctx.activation_root_turn_id}),
        Some(&ctx.agent_id),
        ctx.stage_run_id.as_deref(),
    )?;
    Ok(())
}

pub(crate) fn envelope(
    ctx: &ToolContext,
    session_id: &str,
    agent_type: &str,
    instance: Instance,
) -> Result<Envelope, TurnError> {
    Ok(Envelope {
        schema_version: 1,
        host: Host {
            project_id: ctx.project_id.clone(),
            session_id: session_id.into(),
            agent_id: ctx.agent_id.clone(),
            activation_id: ctx
                .activation_root_turn_id
                .ok_or_else(|| refused("hook_missing_activation"))?,
            turn_id: ctx.trigger_turn_id,
            child_dispatch_id: ctx.child_origin.as_ref().map(|c| c.reservation),
        },
        instance,
        agent_type: agent_type.into(),
        skill_scope: None,
        relative_path: None,
        tool_name: None,
        original_input_ref: None,
    })
}

/// Keep the host dynamic tail last. Admission is atomic for each complete
/// result and uses the same model accounting as its caller (H1/H4).
pub(crate) fn inject(
    db: &Db,
    ctx: &ToolContext,
    selected: &[Selection],
    messages: &mut Vec<Message>,
    fits: impl Fn(&[Message]) -> bool,
) -> Result<Vec<Selection>, TurnError> {
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let at = messages.len().saturating_sub(1);
    messages.insert(
        at,
        Message {
            role: Role::User,
            content: Vec::new(),
        },
    );
    let mut delivered = Vec::new();
    for item in selected {
        let admitted = item.recheck(db, ctx).and_then(|()| {
            messages[at].content.push(item.block());
            if fits(messages) {
                Ok(())
            } else {
                messages[at].content.pop();
                Err(refused("hook_skill_context_budget"))
            }
        });
        if let Err(error) = admitted {
            rejected(db, ctx, &item.env, &item.matched, reason_code(&error))?;
            if item.matched.mode == FailureMode::Blocking {
                return Err(error);
            }
        } else {
            delivered.push(item.clone());
        }
    }
    if delivered.is_empty() {
        messages.remove(at);
    }
    Ok(delivered)
}

/// The caller has already persisted the routed message, compaction or child
/// lifecycle fact. Legacy direct core callers may have no bound SessionHost.
pub(crate) fn lifecycle(
    db: &Db,
    ctx: &ToolContext,
    fact: Instance,
) -> Result<Vec<Selection>, TurnError> {
    let Some(session) = &ctx.hook_session else {
        return Ok(Vec::new());
    };
    let role = crate::permissions::agent_role(db, ctx)
        .ok_or_else(|| TurnError::NoAgent(ctx.agent_id.clone()))?;
    let notification = matches!(
        fact,
        Instance::ContextCompacted { .. } | Instance::SubagentStop { .. }
    );
    let env = envelope(ctx, session, &role, fact)?;
    let key = env.event_key();
    match event(db, ctx, env) {
        Err(error) if notification => {
            db.append_event(
                &ctx.project_id,
                EventKind::System,
                json!({"kind":"hook_skill_rejected","event":key,"reason":reason_code(&error)}),
                Some(&ctx.agent_id),
                ctx.stage_run_id.as_deref(),
            )?;
            Ok(Vec::new())
        }
        result => result,
    }
}

pub(crate) fn routed(
    db: &Db,
    ctx: &ToolContext,
    message_id: i64,
) -> Result<Vec<Selection>, TurnError> {
    if ctx.subagent.is_some() {
        return Ok(Vec::new());
    }
    let Some(target_activation) = ctx.activation_root_turn_id else {
        return Ok(Vec::new());
    };
    lifecycle(
        db,
        ctx,
        Instance::UserPromptSubmit {
            message_id,
            target_activation,
        },
    )
}

pub(crate) mod delivery;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ViewRef {
    event: String,
    execution: String,
}

impl Selection {
    pub(crate) fn reference(&self) -> Result<ViewRef, TurnError> {
        Ok(ViewRef {
            event: serde_json::to_string(&self.env.event_key())?,
            execution: self.key.clone(),
        })
    }
}

fn restore(
    db: &Db,
    ctx: &ToolContext,
    session: &str,
    reference: &ViewRef,
) -> Result<Selection, TurnError> {
    let selected = stored(db, reference)?;
    let env = &selected.env;
    let key = &selected.matched.key;
    let scoped = match key.scope {
        super::Scope::Session => true,
        super::Scope::Activation => Some(env.host.activation_id) == ctx.activation_root_turn_id,
        super::Scope::Turn => {
            let ancestor = if let (Some(from), Some(original)) =
                (ctx.resume_from_turn_id, env.host.turn_id)
            {
                db.conn().query_row("WITH RECURSIVE chain(id) AS (
                    SELECT ?1 UNION SELECT json_extract(e.payload,'$.resume_from_turn_id') FROM events e JOIN chain c ON e.id=c.id
                    WHERE e.kind='turn_started' AND e.project_id=?3 AND e.agent_id=?4
                    AND COALESCE(json_extract(e.payload,'$.activation_root_turn_id'),e.id)=?5)
                    SELECT EXISTS(SELECT 1 FROM chain WHERE id=?2)",params![from,original,ctx.project_id,ctx.agent_id,ctx.activation_root_turn_id],|r|r.get::<_,bool>(0))?
            } else {
                false
            };
            Some(env.host.activation_id) == ctx.activation_root_turn_id
                && (env.host.turn_id == ctx.trigger_turn_id
                    || ancestor
                    || matches!(env.instance, Instance::SubagentStart { .. }))
        }
        super::Scope::Subagent => env.host.child_dispatch_id.is_some(),
    };
    if !scoped
        || env.host.session_id != session
        || env.host.project_id != ctx.project_id
        || env.host.agent_id != ctx.agent_id
        || env.host.child_dispatch_id != ctx.child_origin.as_ref().map(|c| c.reservation)
    {
        return Err(refused("hook_receipt_scope_mismatch"));
    }
    Ok(selected)
}

fn stored(db: &Db, reference: &ViewRef) -> Result<Selection, TurnError> {
    let (env,defs,snapshot,summary):(String,String,String,String)=db.conn().query_row(
        "SELECT e.envelope,e.matches_json,r.snapshot,e.candidate_summary FROM hook_skill_events e
         JOIN json_each(e.selected_keys) c JOIN hook_skill_receipts r ON r.execution_key=json_extract(c.value,'$.execution')
         WHERE e.event_key=?1 AND r.execution_key=?2 AND e.disposition='committed'",
        params![reference.event,reference.execution],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or_else(||refused("hook_receipt_missing"))?;
    let env: Envelope = serde_json::from_str(&env)?;
    let key: super::ExecutionKey = serde_json::from_str(&reference.execution)?;
    if serde_json::to_string(&env.event_key())? != reference.event {
        return Err(refused("hook_receipt_mismatch"));
    }
    let matches: Vec<Matched> = serde_json::from_str(&defs)?;
    let matched = matches
        .into_iter()
        .find(|m| m.key == key)
        .ok_or_else(|| refused("hook_receipt_mismatch"))?;
    let snapshot: Snapshot = serde_json::from_str(&snapshot)?;
    matched
        .input(&env)
        .map_err(|_| refused("hook_receipt_scope_mismatch"))?;
    if !matches!(&matched.handler, Handler::Skill{mode,skill} if *mode==snapshot.mode && skill==&snapshot.skill)
        || (snapshot.mode == SkillMode::Activate && snapshot.original_instructions.is_none())
    {
        return Err(refused("hook_receipt_mismatch"));
    }

    let candidates = (snapshot.mode == SkillMode::Suggest)
        .then(|| serde_json::from_str(&summary))
        .transpose()?;
    let selected = Selection {
        env,
        matched,
        key: reference.execution.clone(),
        snapshot,
        candidates,
    };
    Ok(selected)
}

/// Checkpoint content is a protected receipt reference. Neither the public
/// checkpoint JSON nor ordinary event spill files contain Skill bodies.
pub(crate) fn checkpoint(
    ctx: &ToolContext,
    req: &crate::provider::ChatRequest,
) -> Result<(crate::provider::ChatRequest, Vec<ViewRef>), TurnError> {
    let mut saved = req.clone();
    if ctx.hook_view.is_empty() {
        return Ok((saved, Vec::new()));
    }
    let at = saved
        .messages
        .len()
        .checked_sub(2)
        .ok_or_else(|| refused("hook_checkpoint_view_mismatch"))?;
    let message = saved.messages.remove(at);
    let expected: Vec<_> = ctx.hook_view.iter().map(Selection::block).collect();
    if message.role != Role::User
        || serde_json::to_vec(&message.content)? != serde_json::to_vec(&expected)?
    {
        return Err(refused("hook_checkpoint_view_mismatch"));
    }
    Ok((
        saved,
        ctx.hook_view
            .iter()
            .map(Selection::reference)
            .collect::<Result<_, _>>()?,
    ))
}

pub(crate) fn restore_request(
    db: &Db,
    ctx: &ToolContext,
    session: &str,
    refs: &[ViewRef],
) -> Result<Vec<Selection>, TurnError> {
    refs.iter()
        .map(|r| {
            let selected = restore(db, ctx, session, r)?;
            selected.recheck(db, ctx)?;
            Ok(selected)
        })
        .collect()
}

/// Reinsert the exact frozen ordered blocks immediately before the saved dynamic tail.
pub(crate) fn restore_blocks(
    req: &mut crate::provider::ChatRequest,
    view: &[Selection],
) -> Result<(), TurnError> {
    if !view.is_empty() {
        let at = req
            .messages
            .len()
            .checked_sub(1)
            .ok_or_else(|| refused("hook_checkpoint_view_mismatch"))?;
        req.messages.insert(
            at,
            Message {
                role: Role::User,
                content: view.iter().map(Selection::block).collect(),
            },
        );
    }
    Ok(())
}

pub(crate) fn merge(selected: &mut Vec<Selection>, additions: Vec<Selection>) {
    for item in additions {
        if !selected.iter().any(|prior| prior.key == item.key) {
            selected.push(item);
        }
    }
}

fn prior_view(
    db: &Db,
    ctx: &ToolContext,
    session: &str,
    rebuilding: bool,
) -> Result<Vec<Selection>, TurnError> {
    // revision15 (msg_1faac8bd9208): admission entry closes every prior
    // candidate in this scope. prior_view is invoked by start_turn before
    // this admission's event() calls mint receipts, so any 'materializing'
    // receipt whose pinning event shares this scope belongs to a closed
    // admission — its freeze act can no longer occur. Ordering invariant:
    // this must stay before the facts loop in start_turn; a mid-admission
    // call site would settle this admission's own live candidates.
    db.conn().execute(
        "UPDATE hook_skill_receipts SET freeze_state='frozen'
         WHERE freeze_state='materializing' AND event_key IN (
            SELECT e.event_key FROM hook_skill_events e
            WHERE json_extract(e.envelope,'$.host.session_id')=?1
            AND json_extract(e.envelope,'$.host.agent_id')=?2
            AND json_extract(e.envelope,'$.host.project_id')=?3
            AND json_extract(e.envelope,'$.host.child_dispatch_id') IS ?4)",
        params![
            session,
            ctx.agent_id,
            ctx.project_id,
            ctx.child_origin.as_ref().map(|c| c.reservation),
        ],
    )?;
    // An exact continuation may recover a loaded but unsent receipt. A new
    // activation can recover unsent SessionStart material in session scope,
    // or rebuild previously delivered session content after a real Resume.
    let mut query=db.conn().prepare("SELECT e.event_key,json_extract(c.value,'$.execution') FROM hook_skill_events e JOIN json_each(e.selected_keys) c
        WHERE e.disposition='committed' AND json_extract(e.envelope,'$.host.session_id')=?1
        AND json_extract(e.envelope,'$.host.agent_id')=?2 AND json_extract(e.envelope,'$.host.project_id')=?3
        AND json_extract(e.envelope,'$.host.child_dispatch_id') IS ?4
        AND (json_extract(e.envelope,'$.host.activation_id')=?5 AND
            (json_extract(c.value,'$.execution') ->> '$.scope'!='turn' OR json_extract(e.envelope,'$.host.turn_id')=?6)
        OR (json_extract(c.value,'$.execution') ->> '$.scope'='session' AND
            ((?7 AND EXISTS(SELECT 1 FROM hook_skill_deliveries d WHERE d.execution_key=json_extract(c.value,'$.execution')))
             OR (json_extract(e.envelope,'$.instance.event')='SessionStart' AND NOT EXISTS(SELECT 1 FROM hook_skill_deliveries d WHERE d.execution_key=json_extract(c.value,'$.execution'))))))
        ORDER BY e.rowid,c.key")?;
    let refs = query
        .query_map(
            params![
                session,
                ctx.agent_id,
                ctx.project_id,
                ctx.child_origin.as_ref().map(|c| c.reservation),
                ctx.activation_root_turn_id,
                ctx.trigger_turn_id,
                rebuilding
            ],
            |r| {
                Ok(ViewRef {
                    event: r.get(0)?,
                    execution: r.get(1)?,
                })
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let mut restored = Vec::new();
    for r in refs {
        merge(&mut restored, vec![restore(db, ctx, session, &r)?]);
    }
    Ok(restored)
}

pub(crate) fn start_turn(
    db: &Db,
    ctx: &ToolContext,
    session: &crate::session_host::SessionRecord,
) -> Result<Vec<Selection>, TurnError> {
    let id = &session.session_id;
    let role = crate::permissions::agent_role(db, ctx)
        .ok_or_else(|| TurnError::NoAgent(ctx.agent_id.clone()))?;
    let mut facts = Vec::new();
    if ctx.child_origin.is_none() && ctx.subagent.is_none() {
        if session.current_turn_id.is_none() {
            facts.push(Instance::SessionStart {});
        }
        let previous = session
            .current_turn_id
            .as_deref()
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let mut query=db.conn().prepare("SELECT id FROM events WHERE project_id=?1 AND kind='system' AND id>?2 AND id<?3
            AND json_extract(payload,'$.kind')='session_transition' AND json_extract(payload,'$.reason_code')='owner_resumed'
            AND json_extract(payload,'$.session_id')=?4 ORDER BY id")?;
        for row in query.query_map(
            params![ctx.project_id, previous, ctx.trigger_turn_id, id],
            |r| r.get::<_, i64>(0),
        )? {
            facts.push(Instance::SessionResume {
                resume_event_id: row?,
            });
        }
        if let Some(message_id) = ctx.routed_owner_message {
            let valid:bool=db.conn().query_row("SELECT EXISTS(SELECT 1 FROM messages WHERE project_id=?1 AND id=?2 AND author='owner')",params![ctx.project_id,message_id],|r|r.get(0))?;
            if !valid {
                return Err(refused("hook_submit_identity_missing"));
            }
            facts.push(Instance::UserPromptSubmit {
                message_id,
                target_activation: ctx
                    .activation_root_turn_id
                    .ok_or_else(|| refused("hook_missing_activation"))?,
            });
        }
    }
    let rebuilding = facts
        .iter()
        .any(|f| matches!(f, Instance::SessionResume { .. }));
    let mut selected = prior_view(db, ctx, id, rebuilding)?;
    if ctx.subagent.is_some() {
        merge(&mut selected, ctx.hook_view.clone());
    }
    for fact in facts {
        merge(
            &mut selected,
            event(db, ctx, envelope(ctx, id, &role, fact)?)?,
        );
    }
    Ok(selected)
}
