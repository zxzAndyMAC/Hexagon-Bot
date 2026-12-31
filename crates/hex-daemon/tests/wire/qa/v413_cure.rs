use super::*;
use crate::p2_b::{attest, digest};
use std::os::unix::fs::PermissionsExt;

fn write_skill(base: &Path, name: &str, desc: &str, body: &str) -> Test<PathBuf> {
    let dir = base.join("skills").join(name);
    fs::create_dir_all(&dir)?;
    let path = dir.join("SKILL.md");
    fs::write(
        &path,
        format!("---\nname: {name}\ndescription: {desc}\n---\n{body}\n"),
    )?;
    Ok(path)
}

fn signed_create_skill(
    p: &mut Peer,
    name: &str,
    trigger: &str,
    scope: SkillScope,
    body: &str,
) -> Test<C> {
    let kind = "CreateSkill";
    let target = match &scope {
        SkillScope::Global => format!("global:{name}"),
        SkillScope::Workspace { workspace_scope_id } => {
            format!("workspace:{}:{name}", workspace_scope_id.as_str())
        }
        SkillScope::Bot { bot_id } => format!("bot:{}:{name}", bot_id.as_str()),
    };
    let slash: Option<SlashCommandSummary> = None;
    let hook: Option<LifecycleHookSpecSummary> = None;
    let receipt = attest(
        p,
        kind,
        &target,
        hex_core::sha256(body.as_bytes()).to_hex(),
        digest(&(name, trigger, &scope, body, &slash, &hook))?,
        digest(&(kind, name, trigger, &scope, body, &slash, &hook))?,
    )?;
    Ok(C::CreateSkill {
        name: name.into(),
        trigger_description: trigger.into(),
        scope,
        body_markdown: body.into(),
        slash_command: slash,
        lifecycle_hook: hook,
        host_approval_receipt_id: Some(receipt),
    })
}

#[test]
fn inv_v412_sec3_04_text_delta_carries_authoritative_ttft_once() -> Test {
    let h = home()?;
    let d = desktop(h.path())?;
    let sid = session(&d, WorkspaceScope::Unbound)?;
    let mut sub = d.client()?;
    sub.sub(
        "ttft",
        StreamTopic::SessionTimeline {
            session_id: sid.clone(),
        },
        None,
    )?;
    d.client()?.chat(&sid, "hello ttft")?;
    let events = sub.turn("ttft", 1)?;
    let text_deltas: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            StreamDeltaEvent::TextDelta { delta, ttft_ms, .. } => Some((delta.as_str(), *ttft_ms)),
            _ => None,
        })
        .collect();
    assert!(!text_deltas.is_empty());
    assert!(
        text_deltas[0].1.is_some(),
        "first non-empty TextDelta must carry authoritative ttft_ms"
    );
    for (_, extra_ttft) in &text_deltas[1..] {
        assert_eq!(
            *extra_ttft, None,
            "subsequent TextDelta frames must omit ttft_ms"
        );
    }
    d.stop()
}

#[test]
fn inv_v412_sec7_and_sec10_malformed_sibling_isolated_for_create_list_and_bind() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    // Valid skills moon (CJK desc) + sun + malformed sibling trial/SKILL.md (missing YAML header)
    write_skill(&main.join(".hexagon"), "moon", "月色练习", "回答月色四一二")?;
    write_skill(&main.join(".hexagon"), "sun", "日光练习", "回答日光四一二")?;
    let trial_dir = main.join(".hexagon/skills/trial");
    fs::create_dir_all(&trial_dir)?;
    fs::write(
        trial_dir.join("SKILL.md"),
        "当用户打招呼时，回复“你好！”。\n",
    )?;
    // Cross-layer malformed global skill must not block workspace create or bind
    let bad_global = h.path().join(".hexagon/v2/skills/bad-global");
    fs::create_dir_all(&bad_global)?;
    fs::write(bad_global.join("SKILL.md"), "malformed global")?;

    let d = desktop(h.path())?;
    let w = pick(&d, &main)?;
    let scope_id = w.scope_id().ok_or("scope")?.clone();
    let bot_id = d.client()?.bots()?.remove(0).bot_id;

    // INV-V412-SEC10-02: scoped ListSkills skips malformed trial/SKILL.md and returns [moon, sun]
    let R::SkillCatalog { manifests, .. } = d.client()?.query(Q::ListSkills {
        workspace_scope_id: Some(scope_id.clone()),
        bot_id: Some(bot_id.clone()),
    })?
    else {
        return Err("catalog".into());
    };
    let names: Vec<_> = manifests.iter().map(|m| m.name.as_str()).collect();
    assert!(names.contains(&"moon") && names.contains(&"sun"));
    assert!(!names.contains(&"trial"));

    // INV-V412-SEC10-01 & 03: binding moon & sun succeeds; binding malformed trial fails closed
    for name in ["moon", "sun"] {
        let m = manifests
            .iter()
            .find(|m| m.name == name)
            .ok_or("manifest")?;
        d.client()?.cmd(C::BindBotSkill {
            bot_id: bot_id.clone(),
            workspace_scope_id: Some(scope_id.clone()),
            skill_name: m.name.clone(),
            content_digest: m.content_digest.clone(),
            credential_ref: None,
        })?;
    }
    assert!(
        d.client()?
            .call(C::BindBotSkill {
                bot_id: bot_id.clone(),
                workspace_scope_id: Some(scope_id.clone()),
                skill_name: "trial".into(),
                content_digest: hex_core::sha256("当用户打招呼时，回复“你好！”。\n".as_bytes())
                    .to_hex()
                    .into(),
                credential_ref: None,
            })?
            .is_err()
    );

    // INV-V412-SEC7-01: CreateSkill("bright412") succeeds despite malformed trial/SKILL.md and bad-global
    let mut p = d.client()?;
    let create_ok = signed_create_skill(
        &mut p,
        "bright412",
        "光束问候练习",
        SkillScope::Workspace {
            workspace_scope_id: scope_id.clone(),
        },
        "问光束问候时只回答星灯四一二",
    )?;
    assert!(matches!(p.cmd(create_ok)?, A::SkillCreated { skill } if skill.name == "bright412"));

    // INV-V412-SEC7-02: Creating same-name "trial" over malformed disk dir still fails closed with Conflict
    let create_conflict = signed_create_skill(
        &mut p,
        "trial",
        "冲突测试",
        SkillScope::Workspace {
            workspace_scope_id: scope_id.clone(),
        },
        "不应覆盖畸形目录",
    )?;
    assert_eq!(p.call(create_conflict)?, Err(ErrorCode::Conflict));

    // INV-V412-SEC7-05: Field-specific ValidationFailed message (not bare "ValidationFailed")
    let bad_name = signed_create_skill(&mut p, "UpperBad", "desc", SkillScope::Global, "body")?;
    let req_id = RequestId::from(uuid::Uuid::now_v7().to_string());
    p.send(&ClientFrame::Command {
        request_id: req_id,
        command: bad_name,
    })?;
    let ServerFrame::Error { error, .. } = p.read()? else {
        return Err("expected validation error".into());
    };
    assert_eq!(error.code, ErrorCode::ValidationFailed);
    assert!(
        error.message.contains("Skill name"),
        "expected field-specific error message, got: {}",
        error.message
    );

    // Restart preserves bright412 + moon/sun enabled=true bindings
    d.stop()?;
    let d = desktop(h.path())?;
    let R::SkillCatalog {
        manifests,
        bindings,
    } = d.client()?.query(Q::ListSkills {
        workspace_scope_id: Some(scope_id.clone()),
        bot_id: Some(bot_id.clone()),
    })?
    else {
        return Err("catalog after restart".into());
    };
    assert!(manifests.iter().any(|m| m.name == "bright412"));
    assert!(bindings.iter().any(|b| b.skill_name == "moon" && b.enabled));
    assert!(bindings.iter().any(|b| b.skill_name == "sun" && b.enabled));

    // INV-V412-SEC10-02 negative control: 0o666 permission violation still fails closed on scoped ListSkills
    fs::set_permissions(
        main.join(".hexagon/skills/moon/SKILL.md"),
        fs::Permissions::from_mode(0o666),
    )?;
    refused(
        &d,
        Q::ListSkills {
            workspace_scope_id: Some(scope_id),
            bot_id: Some(bot_id),
        },
        ErrorCode::Unauthorized,
    )?;
    fs::set_permissions(
        main.join(".hexagon/skills/moon/SKILL.md"),
        fs::Permissions::from_mode(0o600),
    )?;
    d.stop()
}

#[test]
fn inv_v412_sec8_01_pty_exit_retires_stream_without_spurious_resync() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    let d = desktop(h.path())?;
    let w = pick(&d, &main)?;
    let scope_id = w.scope_id().ok_or("scope")?.clone();
    let sid = session(&d, w)?;
    let pty_id = terminal(&mut d.client()?, Some(sid), Some(scope_id))?;
    let mut sub = output(&d, &pty_id)?;
    write(&mut d.client()?, &pty_id, "echo v413_done && exit 0\n")?;
    let mut seq = 1u64;
    loop {
        let ev = pty_event(&mut sub, seq)?;
        seq += 1;
        if matches!(ev, PtyStreamEvent::Exited { .. }) {
            break;
        }
    }
    // Trigger daemon state changes after PTY exit; retired stream must NEVER receive ResyncRequired.
    let _ = d.client()?.query(Q::ListBoundWorkspaces)?;
    let _ = d.client()?.cmd(C::SetDebugLogging { enabled: false })?;
    sub.0.set_read_timeout(Some(Duration::from_millis(250)))?;
    let next: Test<ServerFrame> = sub.read();
    assert!(
        !matches!(next, Ok(ServerFrame::ResyncRequired { .. })),
        "exited PTY stream must retire without spurious ResyncRequired: {next:?}"
    );
    d.stop()
}

#[test]
fn inv_v412_sec11_01_to_05_select_active_worktree_roundtrip_restart_and_negatives() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    fs::write(main.join("only-main.txt"), "main-body\n")?;
    git(&main, &["add", "only-main.txt"])?;
    git(
        &main,
        &[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-m",
            "add main marker",
        ],
    )?;
    let ext = h.path().join("external412");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-b",
            "optics412",
            ext.to_str().ok_or("ext")?,
        ],
    )?;
    fs::write(ext.join("only-ext.txt"), "ext-body\n")?;
    let unpicked_ext = h.path().join("unbound_ext");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-b",
            "hidden412",
            unpicked_ext.to_str().ok_or("unpicked")?,
        ],
    )?;

    let d = desktop(h.path())?;
    // Pick main first, then pick external412 (so external412 becomes current)
    let w = pick(&d, &main)?;
    let scope_id = w.scope_id().ok_or("scope")?.clone();
    let _ = pick(&d, &ext)?;
    let sid = session(&d, w.clone())?;

    let list = trees(&mut d.client()?, &scope_id)?;
    // Unpicked external worktree must remain 100% hidden
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(|t| t.branch_name != "hidden412"));
    let wt_main = list
        .iter()
        .find(|t| t.branch_name == "main")
        .ok_or("main wt")?
        .clone();
    let wt_ext = list
        .iter()
        .find(|t| t.branch_name == "optics412")
        .ok_or("ext wt")?
        .clone();
    assert_eq!(wt_main.is_main, Some(true));
    assert_eq!(wt_main.is_bound, Some(true));
    assert_eq!(wt_main.is_current, Some(false));
    assert_eq!(wt_ext.is_bound, Some(true));
    assert_eq!(wt_ext.is_current, Some(true));

    // INV-V412-SEC11-01: SelectActiveWorktree switches active checkout back to main
    let A::ActiveWorktreeSelected {
        workspace_scope_id,
        worktree,
    } = d.client()?.cmd(C::SelectActiveWorktree {
        workspace_scope_id: scope_id.clone(),
        worktree_id: wt_main.worktree_id.clone(),
    })?
    else {
        return Err("expected ActiveWorktreeSelected".into());
    };
    assert_eq!(workspace_scope_id, scope_id);
    assert_eq!(worktree.worktree_id, wt_main.worktree_id);
    assert_eq!(worktree.is_current, Some(true));
    assert_eq!(worktree.is_main, Some(true));
    assert_eq!(worktree.is_bound, Some(true));
    // ReadWorkspaceFile immediately reads from main (and only-ext.txt is absent there)
    let R::WorkspaceFileContent { file, .. } = d.client()?.query(Q::ReadWorkspaceFile {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        rel_path: "only-main.txt".into(),
        max_bytes: None,
    })?
    else {
        return Err("read main file".into());
    };
    assert_eq!(file.content_utf8, "main-body\n");

    // INV-V412-SEC11-04: Unpicked ManagedWorktree reports is_bound=Some(false) and refuses SelectActiveWorktree
    let managed_id = create_tree(&d, &scope_id)?;
    let list_with_managed = trees(&mut d.client()?, &scope_id)?;
    let managed = list_with_managed
        .iter()
        .find(|t| t.worktree_id == managed_id)
        .ok_or("managed")?;
    assert_eq!(managed.is_bound, Some(false));
    assert_eq!(
        d.client()?.call(C::SelectActiveWorktree {
            workspace_scope_id: scope_id.clone(),
            worktree_id: managed_id.clone(),
        })?,
        Err(ErrorCode::Unauthorized)
    );
    // Forged unpicked external worktree ID also refused with Unauthorized
    assert_eq!(
        d.client()?.call(C::SelectActiveWorktree {
            workspace_scope_id: scope_id.clone(),
            worktree_id: WorktreeId::new("forged-unpicked-id"),
        })?,
        Err(ErrorCode::Unauthorized)
    );

    // INV-V412-SEC11-02: Rapid back-and-forth swap persists across daemon restart AND cold-start select works before ListWorktrees
    d.client()?.cmd(C::SelectActiveWorktree {
        workspace_scope_id: scope_id.clone(),
        worktree_id: wt_ext.worktree_id.clone(),
    })?;
    d.client()?.cmd(C::SelectActiveWorktree {
        workspace_scope_id: scope_id.clone(),
        worktree_id: wt_main.worktree_id.clone(),
    })?;
    d.stop()?;
    let d = desktop(h.path())?;
    // Fix #9 (§11): BEFORE calling any new SelectActiveWorktree (or ListWorktrees),
    // verify the previously selected active root (`main`) persisted across restart!
    let R::WorkspaceFileContent { file, .. } = d.client()?.query(Q::ReadWorkspaceFile {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        rel_path: "only-main.txt".into(),
        max_bytes: None,
    })?
    else {
        return Err("expected persisted main file before new SelectActiveWorktree".into());
    };
    assert_eq!(file.content_utf8, "main-body\n");
    refused(
        &d,
        Q::ReadWorkspaceFile {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            rel_path: "only-ext.txt".into(),
            max_bytes: None,
        },
        ErrorCode::NotFound,
    )?;

    // Cold start: immediately call SelectActiveWorktree(ext) BEFORE ListWorktrees!
    let A::ActiveWorktreeSelected { worktree, .. } = d.client()?.cmd(C::SelectActiveWorktree {
        workspace_scope_id: scope_id.clone(),
        worktree_id: wt_ext.worktree_id.clone(),
    })?
    else {
        return Err("cold start select".into());
    };
    assert_eq!(worktree.is_current, Some(true));
    assert_eq!(worktree.worktree_id, wt_ext.worktree_id);
    let R::WorkspaceFileContent { file, .. } = d.client()?.query(Q::ReadWorkspaceFile {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        rel_path: "only-ext.txt".into(),
        max_bytes: None,
    })?
    else {
        return Err("read ext file".into());
    };
    assert_eq!(file.content_utf8, "ext-body\n");

    // INV-V412-SEC11-05: SelectActiveWorktree while a turn is active returns Conflict
    // and leaves the active directory completely unchanged.
    let mut active_sub = d.client()?;
    active_sub.sub(
        "active-turn",
        StreamTopic::SessionTimeline {
            session_id: sid.clone(),
        },
        None,
    )?;
    d.client()?.chat(&sid, "keep workspace busy")?;
    assert_eq!(
        d.client()?.call(C::SelectActiveWorktree {
            workspace_scope_id: scope_id.clone(),
            worktree_id: wt_main.worktree_id.clone(),
        })?,
        Err(ErrorCode::Conflict),
        "SelectActiveWorktree during active turn must fail with Conflict"
    );
    let _ = active_sub.turn("active-turn", 1)?;
    let R::WorkspaceFileContent { file, .. } = d.client()?.query(Q::ReadWorkspaceFile {
        session_id: sid,
        scope_id: scope_id.clone(),
        rel_path: "only-ext.txt".into(),
        max_bytes: None,
    })?
    else {
        return Err("active dir must stay ext after Conflict".into());
    };
    assert_eq!(file.content_utf8, "ext-body\n");

    // Pick managed worktree -> now is_bound=Some(true) and SelectActiveWorktree succeeds
    let managed_path = fs::read_dir(h.path().join(".hexagon-worktrees"))?
        .next()
        .ok_or("managed path")??
        .path();
    let _ = pick(&d, &managed_path)?;
    let A::ActiveWorktreeSelected { worktree, .. } = d.client()?.cmd(C::SelectActiveWorktree {
        workspace_scope_id: scope_id,
        worktree_id: managed_id,
    })?
    else {
        return Err("select picked managed".into());
    };
    assert_eq!(worktree.is_bound, Some(true));
    assert_eq!(worktree.is_current, Some(true));
    d.stop()
}

#[test]
fn inv_v413_sec8_slow_pty_subscriber_full_pool_and_reap_delivers_exited_once() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    let d = desktop(h.path())?;
    let w = pick(&d, &main)?;
    let scope_id = w.scope_id().ok_or("scope")?.clone();
    let sid = session(&d, w)?;

    // Start target PTY #0 and subscribe BEFORE reading any output (slow subscriber).
    let slow_pty = terminal(&mut d.client()?, Some(sid.clone()), Some(scope_id.clone()))?;
    let mut slow_sub = output(&d, &slow_pty)?;
    write(&mut d.client()?, &slow_pty, "echo slow_ok && exit 0\n")?;
    std::thread::sleep(Duration::from_millis(250));

    // Churn 16+ additional PTYs (full 16-slot pool pressure + eviction) while slow_sub
    // has NOT yet drained PTY #0's Exited event!
    for i in 0..17 {
        let pty = terminal(&mut d.client()?, Some(sid.clone()), Some(scope_id.clone()))?;
        write(
            &mut d.client()?,
            &pty,
            &format!("echo churn_{i} && exit 0\n"),
        )?;
        let mut sub = output(&d, &pty)?;
        let mut seq = 1u64;
        loop {
            let ev = pty_event(&mut sub, seq)?;
            seq += 1;
            if matches!(ev, PtyStreamEvent::Exited { .. }) {
                break;
            }
        }
    }

    // Slow subscriber MUST still receive PTY #0's Exited event exactly once (never ResyncRequired).
    let mut seq = 1u64;
    let mut exits = 0usize;
    loop {
        let ev = pty_event(&mut slow_sub, seq)?;
        seq += 1;
        if matches!(ev, PtyStreamEvent::Exited { .. }) {
            exits += 1;
            break;
        }
    }
    assert_eq!(exits, 1);
    let _ = d.client()?.cmd(C::SetDebugLogging { enabled: false })?;
    slow_sub
        .0
        .set_read_timeout(Some(Duration::from_millis(200)))?;
    let after: Test<ServerFrame> = slow_sub.read();
    assert!(
        !matches!(
            after,
            Ok(ServerFrame::ResyncRequired { .. })
                | Ok(ServerFrame::StreamEvent {
                    payload: StreamPayload::PtyOutput {
                        event: PtyStreamEvent::Exited { .. }
                    },
                    ..
                })
        ),
        "slow subscriber must get Exited exactly once without spurious ResyncRequired: {after:?}"
    );

    // Post-restart fresh Subscribe { since: Some(1) } MUST still return ResyncRequired(head=0).
    d.stop()?;
    let d = desktop(h.path())?;
    let mut fresh_sub = d.client()?;
    fresh_sub.sub(
        "post-restart-pty",
        StreamTopic::PtyOutput {
            pty_session_id: slow_pty,
        },
        Some(1.into()),
    )?;
    let frame = fresh_sub.read()?;
    assert!(
        matches!(
            frame,
            ServerFrame::ResyncRequired {
                current_head_seq,
                ..
            } if current_head_seq == SafeU64::ZERO
        ),
        "post-restart fresh subscribe with since>0 must return ResyncRequired(0), got: {frame:?}"
    );
    d.stop()
}

#[test]
fn inv_v413_sec11_select_active_worktree_summary_failure_zero_mutation() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    fs::write(main.join("only-main.txt"), "main-body\n")?;
    git(&main, &["add", "only-main.txt"])?;
    git(
        &main,
        &[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    )?;
    let ext = h.path().join("ext_rename_fail");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-b",
            "valid_ext",
            ext.to_str().ok_or("ext")?,
        ],
    )?;
    fs::write(ext.join("only-ext.txt"), "ext-body\n")?;

    let d = desktop(h.path())?;
    let w = pick(&d, &main)?;
    let scope_id = w.scope_id().ok_or("scope")?.clone();
    let _ = pick(&d, &ext)?;
    let sid = session(&d, w)?;
    let list = trees(&mut d.client()?, &scope_id)?;
    let wt_main = list
        .iter()
        .find(|t| t.branch_name == "main")
        .ok_or("main")?
        .clone();
    let wt_ext = list
        .iter()
        .find(|t| t.branch_name == "valid_ext")
        .ok_or("ext")?
        .clone();
    // Switch active root to main and keep wt_ext cached in resources.trees.entries.
    d.client()?.cmd(C::SelectActiveWorktree {
        workspace_scope_id: scope_id.clone(),
        worktree_id: wt_main.worktree_id.clone(),
    })?;

    // Externally rename ext's branch to a secret-bearing branch name so check_branch fails!
    git(
        &ext,
        &["branch", "-m", "sk-ant-api03-1234567890abcdefghijklmnop"],
    )?;
    assert_eq!(
        d.client()?.call(C::SelectActiveWorktree {
            workspace_scope_id: scope_id.clone(),
            worktree_id: wt_ext.worktree_id,
        })?,
        Err(ErrorCode::SecretRedactionBlocked)
    );

    // Immediate query MUST prove active root is still `main` (zero DB/cache mutation).
    let R::WorkspaceFileContent { file, .. } = d.client()?.query(Q::ReadWorkspaceFile {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        rel_path: "only-main.txt".into(),
        max_bytes: None,
    })?
    else {
        return Err("expected main active immediately after failed select".into());
    };
    assert_eq!(file.content_utf8, "main-body\n");

    // Post-restart query MUST ALSO prove SQLite persisted active root is still `main`.
    d.stop()?;
    let d = desktop(h.path())?;
    let R::WorkspaceFileContent { file, .. } = d.client()?.query(Q::ReadWorkspaceFile {
        session_id: sid,
        scope_id,
        rel_path: "only-main.txt".into(),
        max_bytes: None,
    })?
    else {
        return Err("expected main active after restart".into());
    };
    assert_eq!(file.content_utf8, "main-body\n");
    d.stop()
}
