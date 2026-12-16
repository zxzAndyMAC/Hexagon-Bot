//! The private frame contains digests only. Reconstruct the typed decision when the
//! command arrives, and sample the resource again inside the command's transaction.
use super::*;

const TOOL: &str = "ResolveToolApproval";
const MODE: &str = "SetSessionPermissionMode";
const SETTINGS: &str = "UpdateAppSettings";
const MCP: &str = "AddMcpServer";
const SKILL: &str = "CreateSkill";
const CONFIG_BACKUP: &str = "ApplyConfigBackupImport";
const ECOSYSTEM_IMPORT: &str = "ApplyEcosystemImport";

fn hex(value: Digest) -> String {
    hex_core::ContentDigest::from_bytes(value).to_hex()
}

fn check(value: bool) -> Result<()> {
    if value { Ok(()) } else { Err(Error::Denied) }
}

fn skill_scope(db: &Connection, target: &str) -> Result<Option<WorkspaceScopeId>> {
    let (tag, rest) = target.split_once(':').ok_or(Error::Denied)?;
    if tag == "global" {
        check(!rest.trim().is_empty())?;
        return Ok(None);
    }
    let (id, name) = rest.split_once(':').ok_or(Error::Denied)?;
    check(!name.trim().is_empty())?;
    match tag {
        "workspace" => Ok(Some(WorkspaceScopeId::new(id))),
        "bot" => {
            Bot::get(db, &BotId::new(id))?;
            Ok(None)
        }
        _ => Err(Error::Denied),
    }
}

fn authority(
    db: &Connection,
    kind: &str,
    target: &str,
    expected: &str,
    resource: Digest,
) -> Result<(Option<String>, Digest)> {
    let (scope, inner) = match kind {
        TOOL => {
            let (entry, inner) = w3_bots::pending_tool(db, &ToolApprovalId::new(target))?;
            check(entry.rev.get().to_string() == expected && digest(&entry)? == resource)?;
            (entry.workspace_scope_id, inner)
        }
        MODE => {
            let mut session = SessionSummary::get(db, &SessionId::new(target))?;
            workspace::check(db, &session)?;
            sessions::project_labels(db, std::slice::from_mut(&mut session))?;
            check(
                !session.archived
                    && session.updated_at_ms.get().to_string() == expected
                    && digest(&(
                        &session.session_id,
                        &session.target,
                        &session.workspace,
                        session.permission_mode,
                    ))? == resource,
            )?;
            (session.workspace.scope_id().cloned(), resource)
        }
        SETTINGS => {
            check(
                target == "global_app_settings"
                    && expected == hex(resource)
                    && digest(&settings::load(db)?)? == resource,
            )?;
            (None, resource)
        }
        MCP => {
            check(target == hex(resource))?;
            let scope = (expected != "global").then(|| WorkspaceScopeId::new(expected));
            (scope, resource)
        }
        SKILL => {
            check(
                expected.len() == 64
                    && expected
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            )?;
            (skill_scope(db, target)?, resource)
        }
        CONFIG_BACKUP => {
            check(
                target.len() == 64
                    && target
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    && expected == target,
            )?;
            (None, resource)
        }
        ECOSYSTEM_IMPORT => {
            check(target == hex(resource))?;
            let scope = (expected != "global").then(|| WorkspaceScopeId::new(expected));
            (scope, resource)
        }
        _ => return Err(Error::Denied),
    };
    let generation = scope.map(|id| workspace::generation(db, &id)).transpose()?;
    Ok((generation, inner))
}

pub(in crate::transport::wire) struct Grant(Approval);

impl Kernel {
    pub(in crate::transport) fn attest(
        &self,
        s: &Session,
        kind: String,
        target: String,
        resource: Digest,
        expected: String,
        decision: Digest,
    ) -> Result<Reply> {
        let app = self.gate.application(s)?;
        let (generation, inner, candidate) = match kind.as_str() {
            MINIMAL => {
                let (rev, outer, inner) = services::minimal_binding(self, s, &target)?;
                if resource != outer || expected != rev.get().to_string() {
                    return Err(Error::Denied);
                }
                (None, inner, None)
            }
            "PrepareAppUpdateRestart" => {
                let status = self.app_update_status()?;
                let UpgradePhase::StagedVerified {
                    target_version: staged_ver,
                    binary_digest,
                } = &status.phase
                else {
                    return Err(Error::Denied);
                };
                let want_resource = digest(&(
                    "PrepareAppUpdateRestart",
                    &status.current_version,
                    staged_ver,
                    binary_digest,
                ))?;
                let want_decision =
                    digest(&("PrepareAppUpdateRestart", staged_ver, binary_digest))?;
                if target != *staged_ver
                    || expected != binary_digest.as_str()
                    || resource != want_resource
                    || decision != want_decision
                {
                    return Err(Error::Denied);
                }
                (None, want_resource, None)
            }
            "BackendUpdateConfirm" => {
                let plan = w3_runtime::approval_plan(self, s, &BackendUpdatePlanId::new(&target))?;
                if !plan.runnable
                    || update_resource(&plan)? != resource
                    || plan.expected_pin.as_str() != expected
                    || update_decision(&plan)? != decision
                {
                    return Err(Error::Denied);
                }
                (None, digest(&plan)?, None)
            }
            "NeedsYouHookApproval" | "NeedsYouRecoveryConfirm" => {
                let entry = w3_bots::needs_entry(self, s, &NeedsYouEntryId::new(&target))?;
                if !entry.requires_host_approval_receipt
                    || digest(&entry)? != resource
                    || entry.rev.get().to_string() != expected
                {
                    return Err(Error::Denied);
                }
                let candidate = match (&entry.detail, kind.as_str()) {
                    (NeedsYouDetail::HookApproval { .. }, "NeedsYouHookApproval") => None,
                    (NeedsYouDetail::RecoveryCheckpoint { .. }, "NeedsYouRecoveryConfirm") => {
                        Some(CommandId::new(fresh()))
                    }
                    _ => return Err(Error::Denied),
                };
                let inner = w3_bots::needs_resource(self, s, &entry)?;
                (
                    self.receipt_scope(s, entry.workspace_scope_id)?.generation,
                    inner,
                    candidate,
                )
            }
            _ => {
                let (name, id, pin) = (kind.clone(), target.clone(), expected.clone());
                let (generation, inner) = self
                    .store
                    .db
                    .call(move |db| authority(db, &name, &id, &pin, resource))?;
                (generation, inner, None)
            }
        };
        let scope = Scope {
            app,
            epoch: self.epoch,
            generation,
        };
        let mut map = self.receipts.approvals.lock().map_err(|_| Error::Denied)?;
        map.retain(|_, a| a.until > Instant::now());
        if kind == MINIMAL
            && map
                .values()
                .any(|a| a.kind == MINIMAL && a.scope.app == app && a.target == target)
        {
            return Err(Error::Denied);
        }
        valid(map.len() < 128)?;
        let receipt = Uuid::now_v7();
        map.insert(
            receipt,
            Approval {
                inner,
                candidate,
                scope,
                until: Instant::now() + Duration::from_secs(30),
                kind,
                target,
                resource,
                expected,
                decision,
            },
        );
        Ok(Reply::ApprovalAttested(receipt))
    }

    pub(in crate::transport::wire) fn take_grant(
        &self,
        s: &Session,
        receipt: &ApprovalReceiptId,
    ) -> Result<Grant> {
        let a = self.pop_approval(receipt)?;
        check(
            a.scope.app == self.gate.application(s)?
                && a.scope.epoch == self.epoch
                && a.until > Instant::now(),
        )?;
        Ok(Grant(a))
    }
}

impl Grant {
    pub(in crate::transport::wire) fn consume(self, db: &Connection, c: &C) -> Result<()> {
        let a = self.0;
        check(!db.is_autocommit())?;
        let decision = match c {
            C::ResolveToolApproval {
                session_id,
                approval_id,
                resolution,
                note,
                ..
            } => {
                check(a.kind == TOOL && a.target == approval_id.as_str())?;
                let note = note.as_ref().filter(|n| !n.trim().is_empty());
                digest(&(TOOL, session_id, approval_id, resolution, note))?
            }
            C::SetSessionPermissionMode {
                session_id, mode, ..
            } => {
                check(a.kind == MODE && a.target == session_id.as_str())?;
                digest(&(MODE, session_id, mode))?
            }
            C::UpdateAppSettings { patch, .. } => {
                check(a.kind == SETTINGS)?;
                digest(&(SETTINGS, patch))?
            }
            C::AddMcpServer {
                name,
                transport,
                workspace_scope_id,
                shared_across_sessions,
                idle_timeout_ms,
                max_rss_bytes,
                secret_refs,
                ..
            } => {
                let spec = (
                    name,
                    transport,
                    workspace_scope_id,
                    shared_across_sessions,
                    idle_timeout_ms,
                    max_rss_bytes,
                    secret_refs,
                );
                check(
                    a.kind == MCP
                        && a.resource == digest(&spec)?
                        && a.expected
                            == workspace_scope_id
                                .as_ref()
                                .map_or("global", |id| id.as_str()),
                )?;
                digest(&(MCP, spec))?
            }
            C::CreateSkill {
                name,
                trigger_description,
                scope,
                body_markdown,
                slash_command,
                lifecycle_hook,
                ..
            } => {
                let target = match scope {
                    SkillScope::Global => format!("global:{name}"),
                    SkillScope::Workspace { workspace_scope_id } => {
                        format!("workspace:{workspace_scope_id}:{name}")
                    }
                    SkillScope::Bot { bot_id } => format!("bot:{bot_id}:{name}"),
                };
                check(
                    a.kind == SKILL
                        && a.target == target
                        && a.expected == hex_core::sha256(body_markdown.as_bytes()).to_hex()
                        && a.resource
                            == digest(&(
                                name,
                                trigger_description,
                                scope,
                                body_markdown,
                                slash_command,
                                lifecycle_hook,
                            ))?,
                )?;
                digest(&(
                    SKILL,
                    name,
                    trigger_description,
                    scope,
                    body_markdown,
                    slash_command,
                    lifecycle_hook,
                ))?
            }
            _ => return Err(Error::Denied),
        };
        check(decision == a.decision)?;
        let (generation, inner) = authority(db, &a.kind, &a.target, &a.expected, a.resource)
            .map_err(|_| Error::Denied)?;
        check(a.until > Instant::now() && a.scope.generation == generation && a.inner == inner)
    }
}
