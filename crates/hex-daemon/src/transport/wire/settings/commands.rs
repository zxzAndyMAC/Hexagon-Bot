use super::*;
pub(in crate::transport::wire) fn sensitive(old: &AppSettings, new: &AppSettings) -> bool {
    let relaxed =
        |a: Option<SafeU64>, b: Option<SafeU64>| a.is_some_and(|cap| b.is_none_or(|n| n > cap));
    let (a, b) = (old.spend_guardrails, new.spend_guardrails);
    (new.default_autonomy_tier >= AutonomyTier::L2
        && new.default_autonomy_tier > old.default_autonomy_tier)
        || old.require_hook_sha256_verification && !new.require_hook_sha256_verification
        || old.anti_poisoning_guard_enabled && !new.anti_poisoning_guard_enabled
        || a.group_loop_breaker_enabled && !b.group_loop_breaker_enabled
        || b.max_tool_steps_per_turn > a.max_tool_steps_per_turn
        || relaxed(a.daily_hard_cap_micro_usd, b.daily_hard_cap_micro_usd)
        || relaxed(a.monthly_hard_cap_micro_usd, b.monthly_hard_cap_micro_usd)
}

fn preset(old: Option<String>, patch: Option<OptionalStringPatch>) -> Option<String> {
    match patch {
        None => old,
        Some(OptionalStringPatch::Clear) => None,
        Some(OptionalStringPatch::Set { value }) => Some(value),
    }
}

fn update(db: &Connection, p: AppSettingsPatch, approved: bool) -> Result<A> {
    let old = load(db)?;
    let mut settings = old.clone();
    macro_rules! apply {
        ($($field:ident),+) => { $(if let Some(value)=p.$field {settings.$field=value;})+ };
    }
    apply!(
        default_autonomy_tier,
        apfs_external_cache_enabled,
        require_hook_sha256_verification,
        anti_poisoning_guard_enabled,
        update_check_cadence,
        low_battery_guard_enabled,
        completion_sound_enabled,
        default_auto_compact_threshold_pct,
        send_shortcut_mode,
        spend_guardrails,
        close_to_tray,
        launch_at_login,
        voice
    );
    settings.native_execution_mode = NativeExecutionMode::Tier2LocalLoginDirect;
    settings.preferred_editor = preset(settings.preferred_editor, p.preferred_editor);
    settings.preferred_terminal = preset(settings.preferred_terminal, p.preferred_terminal);
    validate(&settings)?;
    if sensitive(&old, &settings) != approved {
        return Err(Error::Denied);
    }
    if settings.default_autonomy_tier != old.default_autonomy_tier {
        turns::clear_permissions(db, None)?;
    }
    save(db, &settings)?;
    Ok(A::AppSettingsUpdated { settings })
}

pub(in crate::transport::wire) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    match q {
        Q::GetAppSettings => k.store.db.call(|db| {
            Ok(R::AppSettings {
                settings: load(db)?,
            })
        }),
        _ => avatars::read(k, q),
    }
}

pub(in crate::transport::wire) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    if matches!(
        c,
        C::GenerateAvatar { .. } | C::SetImageGenerationRoute { .. }
    ) {
        return services::images::command(k, s, c);
    }
    if let C::UploadAvatar {
        target,
        attachment_token,
        crop,
    } = c
    {
        return avatars::upload(k, s, target, attachment_token, crop);
    }
    let receipt = match &c {
        C::UpdateAppSettings {
            host_approval_receipt_id,
            ..
        }
        | C::SetSessionPermissionMode {
            host_approval_receipt_id,
            ..
        }
        | C::AddMcpServer {
            host_approval_receipt_id,
            ..
        }
        | C::CreateSkill {
            host_approval_receipt_id,
            ..
        } => host_approval_receipt_id.as_ref(),
        _ => None,
    };
    let grant = receipt.map(|id| k.take_grant(s, id)).transpose()?;
    if let C::UpdateAppSettings { patch, .. } = &c {
        let patch = patch.clone();
        let result = k.store.db.call(move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let approved = grant.is_some();
            if let Some(grant) = grant {
                grant.consume(&tx, &c)?;
            }
            let value = update(&tx, patch, approved)?;
            tx.commit()?;
            Ok(value)
        })?;
        k.changes.notify();
        return Ok(result);
    }
    // Scan outside the writer. Only disclose a name conflict after validating the grant.
    let available = match &c {
        C::CreateSkill { scope, name, .. } if grant.is_some() => {
            k.check_skill_creation(s, scope, name)
        }
        _ => Ok(()),
    };
    let deletion = if let C::DeleteSkill {
        scope: SkillScope::Workspace { workspace_scope_id },
        ..
    } = &c
    {
        let owner = k.owner(s, None, Some(workspace_scope_id.clone()))?;
        if k.skill_paths(&owner)?.is_empty() {
            return Err(Error::Denied);
        }
        Some((workspace_scope_id.clone(), owner.generation))
    } else {
        None
    };
    let result = k.store.db.write(move |db| {
        let approved = grant.is_some();
        if let Some(grant) = grant {
            grant.consume(db, &c)?;
        }
        if let Some((scope, generation)) = deletion {
            require(Some(workspace::generation(db, &scope)?) == generation)?;
        }
        available?;
        match c {
            C::DeleteAvatar { target } => avatars::replace(db, target, None),
            C::UpdateSessionMeta {
                session_id,
                title,
                pinned,
                archived,
            } => metadata(db, session_id, title, pinned, archived),
            C::SetSessionPermissionMode {
                session_id, mode, ..
            } => permission(db, session_id, mode, approved),

            _ => capabilities_crud::command(db, c, approved),
        }
    })?;
    k.changes.notify();
    Ok(result)
}

fn metadata(
    db: &Connection,
    id: SessionId,
    title: Option<String>,
    pinned: Option<bool>,
    archived: Option<bool>,
) -> Result<A> {
    context::writable(db, &id)?;
    let mut summary = SessionSummary::get(db, &id)?;
    let title_changed = title.is_some();
    if let Some(title) = title {
        valid(
            title.len() <= 256 && !title.trim().is_empty() && !title.chars().any(char::is_control),
        )?;
        clean_display_label(&title, 256)?;
        summary.title = title;
    }
    if let Some(pinned) = pinned {
        summary.pinned = pinned;
    }
    if let Some(archived) = archived {
        require(!archived || !summary.is_running)?;
        if archived {
            sessions::clear_permissions(db, &mut summary)?;
        }
        summary.archived = archived;
    }
    sessions::persist(db, &mut summary)?;
    if title_changed {
        history_search::upsert_title(db, &summary)?;
    }
    sessions::project_labels(db, std::slice::from_mut(&mut summary))?;
    Ok(A::SessionMetaUpdated { summary })
}

fn permission(
    db: &Connection,
    session_id: SessionId,
    mode: SessionPermissionMode,
    approved: bool,
) -> Result<A> {
    use SessionPermissionMode::*;
    let mut session = SessionSummary::get(db, &session_id)?;
    let upgrade = matches!(
        (session.permission_mode, mode),
        (
            ReadOnlyPlan | ControlledApproval,
            WorkspaceAuto | FullAutonomy
        ) | (WorkspaceAuto, FullAutonomy)
    );
    if session.archived || upgrade != approved {
        return Err(Error::Denied);
    }
    if mode != session.permission_mode {
        sessions::clear_permissions(db, &mut session)?;
        db.execute(
            "UPDATE native_turns SET native_id=NULL WHERE session=?",
            [session_id.as_str()],
        )?;
        session.permission_mode = mode;
        sessions::persist(db, &mut session)?;
    }
    Ok(A::SessionPermissionModeUpdated { session_id, mode })
}
