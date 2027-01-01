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

    // Start target PTY #0 (slot 1 of 16) and subscribe BEFORE reading any output (slow subscriber).
    let slow_pty = terminal(&mut d.client()?, Some(sid.clone()), Some(scope_id.clone()))?;
    let mut slow_sub = output(&d, &slow_pty)?;

    // Keep 15 concurrent live non-target helper PTYs simultaneously alive alongside slow_pty
    // so all 16 slots of `Pool.jobs` are occupied right now.
    let mut live_ptys = Vec::with_capacity(16);
    for _ in 0..15 {
        live_ptys.push(terminal(
            &mut d.client()?,
            Some(sid.clone()),
            Some(scope_id.clone()),
        )?);
    }
    assert_eq!(
        d.client()?.call(C::StartPtySession {
            session_id: Some(sid.clone()),
            workspace_scope_id: Some(scope_id.clone()),
            dimensions: PtyDimensions { cols: 80, rows: 24 },
            initial_label: None,
        })?,
        Err(ErrorCode::QuotaExhausted),
        "16 live slots (slow_pty + 15 helpers) must saturate Pool.jobs"
    );

    // Emit ~27 KiB (< 64 KiB Log cap, < 256 events, > 16 KiB AF_UNIX socket buffer so server
    // backpressures with PtySubGuard still held and Exited undrained) then exit 0.
    let cmd = "awk 'BEGIN{s=\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\";for(i=0;i<180;i++)printf \"slow_v413_%03d_%s\\n\",i,s}' && exit 0\n";
    write(&mut d.client()?, &slow_pty, cmd)?;

    // Once slow_pty exits, starting a 16th concurrent live non-target PTY forces `evict_for_slot`
    // to deterministically evict `slow_pty` from `Pool.jobs` while `slow_sub` is still open!
    let deadline = Instant::now() + Duration::from_secs(2);
    let sixteenth = loop {
        match d.client()?.call(C::StartPtySession {
            session_id: Some(sid.clone()),
            workspace_scope_id: Some(scope_id.clone()),
            dimensions: PtyDimensions { cols: 80, rows: 24 },
            initial_label: None,
        })? {
            Ok(A::PtySessionStarted { pty }) => break pty.pty_session_id,
            Err(ErrorCode::QuotaExhausted) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => {
                return Err(format!(
                    "expected 16th live PTY to evict exited slow_pty, got: {other:?}"
                )
                .into());
            }
        }
    };
    live_ptys.push(sixteenth);
    assert_eq!(live_ptys.len(), 16);

    // All 16 slots are now occupied by concurrent live non-target PTYs:
    // (a) a 17th PTY fails with QuotaExhausted,
    // (b) ResizePtySession(slow_pty) returns NotFound, and
    // (c) a fresh Subscribe(since: 1) on slow_pty returns ResyncRequired(0) — proving slow_pty
    //     is genuinely evicted from Pool.jobs while slow_sub has not yet drained Exited!
    assert_eq!(
        d.client()?.call(C::StartPtySession {
            session_id: Some(sid.clone()),
            workspace_scope_id: Some(scope_id.clone()),
            dimensions: PtyDimensions { cols: 80, rows: 24 },
            initial_label: None,
        })?,
        Err(ErrorCode::QuotaExhausted)
    );
    assert_eq!(
        d.client()?.call(C::ResizePtySession {
            pty_session_id: slow_pty.clone(),
            dimensions: PtyDimensions { cols: 90, rows: 30 },
        })?,
        Err(ErrorCode::NotFound),
        "slow_pty must be evicted from Pool.jobs by the 16 concurrent live PTYs"
    );
    let mut probe_sub = d.client()?;
    probe_sub.sub(
        "probe-evicted-pty",
        StreamTopic::PtyOutput {
            pty_session_id: slow_pty.clone(),
        },
        Some(1.into()),
    )?;
    let probe_frame = probe_sub.read()?;
    assert!(
        matches!(
            probe_frame,
            ServerFrame::ResyncRequired {
                current_head_seq,
                ..
            } if current_head_seq == SafeU64::ZERO
        ),
        "fresh subscribe with since>0 after pool eviction must return ResyncRequired(0), got: {probe_frame:?}"
    );

    // Now let the original slow subscriber read from its original cursor (seq 1..):
    // it MUST receive all output and EXACTLY ONE Exited event with ZERO ResyncRequired frames.
    let mut seq = 1u64;
    let mut exits = 0usize;
    let mut collected = String::new();
    loop {
        match slow_sub.read::<ServerFrame>()? {
            ServerFrame::StreamEvent {
                subscription_id,
                seq: got_seq,
                payload: StreamPayload::PtyOutput { event },
                ..
            } => {
                assert_eq!(subscription_id.as_str(), "pty");
                assert_eq!(got_seq.get(), seq);
                seq += 1;
                match event {
                    PtyStreamEvent::OutputChunk { data, .. } => collected.push_str(&data),
                    PtyStreamEvent::Exited { .. } => {
                        exits += 1;
                        break;
                    }
                    PtyStreamEvent::Osc7501 { .. } => {}
                }
            }
            ServerFrame::ResyncRequired { .. } => {
                return Err("slow subscriber must NEVER receive ResyncRequired".into());
            }
            other => return Err(format!("unexpected frame on slow_sub: {other:?}").into()),
        }
    }
    assert_eq!(exits, 1);
    assert!(
        collected.contains("slow_v413_179_"),
        "slow subscriber must receive complete output before Exited"
    );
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

    // Clean up all 16 concurrent live helper PTYs and prove zero leaked pool slots/handles.
    for pty in live_ptys {
        assert!(matches!(
            d.client()?.cmd(C::TerminatePtySession {
                pty_session_id: pty,
                force: false,
            })?,
            A::PtySessionTerminated { .. }
        ));
    }
    let fresh_pty = terminal(&mut d.client()?, Some(sid), Some(scope_id))?;
    assert!(matches!(
        d.client()?.cmd(C::TerminatePtySession {
            pty_session_id: fresh_pty,
            force: false,
        })?,
        A::PtySessionTerminated { .. }
    ));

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
    fs::write(main.join("root-marker.txt"), "MAIN-ROOT-ONLY\n")?;
    git(&main, &["add", "root-marker.txt"])?;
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
    // Place genuinely distinct files/contents in `main` vs `ext` AFTER creating `ext`:
    // - `only-ext.txt` exists ONLY in `ext` and NEVER in `main`;
    // - `only-main.txt` exists ONLY in `main` and NEVER in `ext`;
    // - `root-marker.txt` holds `"MAIN-ROOT-ONLY\n"` in `main` vs `"EXT-ROOT-ONLY\n"` in `ext`.
    fs::write(main.join("only-main.txt"), "main-only-body\n")?;
    fs::write(ext.join("only-ext.txt"), "ext-only-body\n")?;
    fs::write(ext.join("root-marker.txt"), "EXT-ROOT-ONLY\n")?;
    assert!(!main.join("only-ext.txt").exists());
    assert!(!ext.join("only-main.txt").exists());
    assert_eq!(
        fs::read_to_string(main.join("root-marker.txt"))?,
        "MAIN-ROOT-ONLY\n"
    );
    assert_eq!(
        fs::read_to_string(ext.join("root-marker.txt"))?,
        "EXT-ROOT-ONLY\n"
    );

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

    // Sanity check: while `ext` is current, root-marker.txt reads EXT-ROOT-ONLY and only-ext.txt exists.
    let R::WorkspaceFileContent { file, .. } = d.client()?.query(Q::ReadWorkspaceFile {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        rel_path: "root-marker.txt".into(),
        max_bytes: None,
    })?
    else {
        return Err("expected ext root-marker before switching to main".into());
    };
    assert_eq!(file.content_utf8, "EXT-ROOT-ONLY\n");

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
            worktree_id: wt_ext.worktree_id.clone(),
        })?,
        Err(ErrorCode::SecretRedactionBlocked)
    );

    let assert_main_active = |daemon: &Daemon, check_summary: bool| -> Test {
        // 1. Reading `only-ext.txt` MUST fail with NotFound (proves `ext` is NOT active).
        refused(
            daemon,
            Q::ReadWorkspaceFile {
                session_id: sid.clone(),
                scope_id: scope_id.clone(),
                rel_path: "only-ext.txt".into(),
                max_bytes: None,
            },
            ErrorCode::NotFound,
        )?;
        // 2. Reading `root-marker.txt` MUST return `main`'s unique content (and != `ext`'s).
        let R::WorkspaceFileContent { file, .. } =
            daemon.client()?.query(Q::ReadWorkspaceFile {
                session_id: sid.clone(),
                scope_id: scope_id.clone(),
                rel_path: "root-marker.txt".into(),
                max_bytes: None,
            })?
        else {
            return Err("expected main root-marker.txt".into());
        };
        assert_eq!(file.content_utf8, "MAIN-ROOT-ONLY\n");
        assert_ne!(file.content_utf8, "EXT-ROOT-ONLY\n");
        // Also verify `only-main.txt` is readable from `main`.
        let R::WorkspaceFileContent { file, .. } =
            daemon.client()?.query(Q::ReadWorkspaceFile {
                session_id: sid.clone(),
                scope_id: scope_id.clone(),
                rel_path: "only-main.txt".into(),
                max_bytes: None,
            })?
        else {
            return Err("expected only-main.txt".into());
        };
        assert_eq!(file.content_utf8, "main-only-body\n");
        // 3. Active worktree summary MUST report `main` (`is_current == true`, `is_main == true`).
        if check_summary {
            let current_list = trees(&mut daemon.client()?, &scope_id)?;
            let main_summary = current_list
                .iter()
                .find(|t| t.worktree_id == wt_main.worktree_id)
                .ok_or("main summary")?;
            let ext_summary = current_list
                .iter()
                .find(|t| t.worktree_id == wt_ext.worktree_id)
                .ok_or("ext summary")?;
            assert_eq!(main_summary.is_current, Some(true));
            assert_eq!(main_summary.is_main, Some(true));
            assert_eq!(ext_summary.is_current, Some(false));
            assert_eq!(ext_summary.is_main, Some(false));
        }
        Ok(())
    };

    // Immediate proof BEFORE restoring ext's branch (zero daemon/DB/git mutation):
    assert_main_active(&d, false)?;
    // Restore ext's branch name purely in git (zero daemon RPC mutation) so ListWorktrees
    // can enumerate both worktrees and prove active worktree summary is still `main`.
    git(&ext, &["branch", "-m", "valid_ext"])?;
    assert_main_active(&d, true)?;

    // Post-restart proof MUST ALSO confirm SQLite persisted active root is still `main`
    // (distinct files, NotFound on `only-ext.txt`, and `ListWorktrees` active summary).
    d.stop()?;
    let d = desktop(h.path())?;
    assert_main_active(&d, true)?;
    d.stop()
}

#[test]
fn v414_active_catalog_after_restart() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    git(&main, &["worktree", "add", "-b", "linked", "../linked"])?;
    let linked = h.path().join("linked");
    for tree in [&main, &linked] {
        write_skill(&tree.join(".hexagon"), "moon", "Moon", "旧暗号")?;
        write_skill(&tree.join(".hexagon"), "sun", "Sun", "太阳")?;
    }
    let trial = main.join(".hexagon/skills/trial");
    fs::create_dir_all(&trial)?;
    fs::write(trial.join("SKILL.md"), "malformed")?;
    let d = desktop(h.path())?;
    pick(&d, &linked)?;
    let scope = pick(&d, &main)?.scope_id().ok_or("scope")?.clone();
    let bot = d.client()?.bots()?.remove(0).bot_id;
    let q = Q::ListSkills {
        workspace_scope_id: Some(scope.clone()),
        bot_id: Some(bot.clone()),
    };
    let R::SkillCatalog { manifests, .. } = d.client()?.query(q.clone())? else {
        return Err("list".into());
    };
    let old = manifests
        .iter()
        .find(|m| m.name == "moon")
        .ok_or("moon")?
        .content_digest
        .clone();
    let bind = |content_digest| C::BindBotSkill {
        bot_id: bot.clone(),
        workspace_scope_id: Some(scope.clone()),
        skill_name: "moon".into(),
        content_digest,
        credential_ref: None,
    };
    d.client()?.cmd(bind(old.clone()))?;
    let layer = SkillScope::Workspace {
        workspace_scope_id: scope.clone(),
    };
    let mut c = d.client()?;
    let create = signed_create_skill(&mut c, "sea-breeze413", "Sea breeze", layer.clone(), "海风")?;
    c.cmd(create)?;
    drop(c);
    d.stop()?;
    let changed = write_skill(&main.join(".hexagon"), "moon", "Moon", "白帆四一三")?;
    let digest = hex_core::sha256(&fs::read(changed)?).to_hex();
    let d = desktop(h.path())?;
    for (scoped, request) in [
        q.clone(),
        Q::ListSkills {
            workspace_scope_id: None,
            bot_id: None,
        },
    ]
    .into_iter()
    .enumerate()
    {
        let R::SkillCatalog {
            manifests,
            bindings,
            ..
        } = d.client()?.query(request)?
        else {
            return Err("catalog".into());
        };
        assert_eq!(manifests.len(), 3);
        assert!(
            manifests
                .iter()
                .any(|m| m.name == "moon" && m.content_digest.as_str() == digest)
        );
        for name in ["sun", "sea-breeze413"] {
            assert!(manifests.iter().any(|m| m.name == name));
        }
        if scoped == 0 {
            assert_eq!(
                bindings,
                [SkillBindingSummary {
                    target: SkillBindingTarget::Bot {
                        bot_id: bot.clone()
                    },
                    skill_name: "moon".into(),
                    content_digest: digest.clone().into(),
                    enabled: true,
                    credential_ref: None,
                }]
            );
        } else {
            assert!(bindings.is_empty());
        }
    }
    d.client()?.cmd(bind(digest.into()))?;
    d.client()?.cmd(C::DeleteSkill {
        name: "sea-breeze413".into(),
        scope: layer,
    })?;
    pick(&d, &linked)?;
    let R::SkillCatalog {
        manifests,
        bindings,
        ..
    } = d.client()?.query(q)?
    else {
        return Err("catalog".into());
    };
    assert!(
        manifests
            .iter()
            .any(|m| m.name == "moon" && m.content_digest == old)
    );
    assert_eq!(
        bindings,
        [SkillBindingSummary {
            target: SkillBindingTarget::Bot { bot_id: bot },
            skill_name: "moon".into(),
            content_digest: old,
            enabled: true,
            credential_ref: None,
        }]
    );
    d.stop()
}

fn skill_refusal(c: &mut Peer, id: &SessionId, expected: &str) -> Test {
    let request_id = RequestId::from(uuid::Uuid::now_v7().to_string());
    c.send(&ClientFrame::Command {
        request_id: request_id.clone(),
        command: send_text(id, "Check changed skill"),
    })?;
    let ServerFrame::Error {
        request_id: Some(got),
        error,
        ..
    } = c.read()?
    else {
        return Err("expected pre-dispatch skill refusal".into());
    };
    assert_eq!(got, request_id);
    assert_eq!(error.code, ErrorCode::PolicyHardRefusal);
    assert_eq!(error.message, expected);
    Ok(())
}

#[test]
fn v414_sec6_skill_source_names_and_turn_bytes() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    let disk = write_skill(&main.join(".hexagon"), "绘图", "Draw", "DISK-MARKER")?;
    let long = "a".repeat(65);
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&server)?];
    let d = live::boot(h.path(), serde_json::json!(list))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &list)?;
    let w = pick(&d, &main)?;
    let scope = w.scope_id().ok_or("scope")?.clone();
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: w,
    })?;
    let bot = c.bots()?.remove(0).bot_id;
    let create = signed_create_skill(
        &mut c,
        &long,
        "Learn",
        SkillScope::Workspace {
            workspace_scope_id: scope.clone(),
        },
        "CREATED-MARKER",
    )?;
    c.cmd(create)?;
    let R::SkillCatalog { manifests, .. } = c.query(Q::ListSkills {
        workspace_scope_id: Some(scope.clone()),
        bot_id: Some(bot.clone()),
    })?
    else {
        return Err("catalog".into());
    };
    for name in ["绘图", &long] {
        let m = manifests.iter().find(|m| m.name == name).ok_or("skill")?;
        let A::BotSkillBindingUpdated { binding } = c.cmd(C::BindBotSkill {
            bot_id: bot.clone(),
            workspace_scope_id: Some(scope.clone()),
            skill_name: name.into(),
            content_digest: m.content_digest.clone(),
            credential_ref: None,
        })?
        else {
            return Err("bind".into());
        };
        assert!(
            binding.enabled
                && binding.skill_name == name
                && binding.content_digest == m.content_digest
        );
    }
    let mut sub = d.client()?;
    sub.sub("skills", timeline(&id), None)?;
    c.chat(&id, "Use the active skills")?;
    let (mut io, body) = live::accept_body(&server)?;
    for marker in [
        "## Active Skills",
        "绘图",
        "DISK-MARKER",
        &long,
        "CREATED-MARKER",
    ] {
        assert!(body.contains(marker), "{marker}");
    }
    live::headers(&mut io)?;
    live::delta(&mut io, serde_json::json!({"content":"done"}))?;
    live::done(&mut io)?;
    assert!(matches!(
        sub.turn("skills", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let original = fs::read_to_string(&disk)?;
    fs::write(
        &disk,
        original.replace("description: Draw", "description: Draw\nhook: PreTool"),
    )?;
    skill_refusal(&mut c, &id, "SkillDigestChanged:绘图")?;
    fs::write(&disk, original)?;
    d.stop()?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    assert_eq!(db.execute("UPDATE wire_records SET body=json_set(body,'$.body','modified') WHERE kind='CreatedSkill'",[])?,1);
    drop(db);
    let d = live::boot(h.path(), serde_json::json!(list))?;
    skill_refusal(&mut d.client()?, &id, "SkillDigestChanged:[redacted]")?;
    d.stop()
}

#[test]
fn v414_sec7_collision_keeps_healthy_skills_and_pinned_source() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    git(&main, &["worktree", "add", "-b", "linked", "../linked"])?;
    let linked = h.path().join("linked");
    let moon = write_skill(&linked.join(".hexagon"), "moon", "Moon", "disk")?;
    write_skill(&linked.join(".hexagon"), "sun", "Sun", "healthy")?;
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let list_routes = vec![live::direct(&server)?];
    let d = live::boot(h.path(), serde_json::json!(list_routes))?;
    live::configure(&mut d.client()?, &list_routes)?;
    pick(&d, &linked)?;
    let w = pick(&d, &main)?;
    let scope = w.scope_id().ok_or("scope")?.clone();
    let bot = d.client()?.bots()?.remove(0).bot_id;
    let id = session(&d, w)?;
    let mut c = d.client()?;
    let create = signed_create_skill(
        &mut c,
        "moon",
        "Moon",
        SkillScope::Workspace {
            workspace_scope_id: scope.clone(),
        },
        "created",
    )?;
    let A::SkillCreated { skill } = c.cmd(create)? else {
        return Err("create".into());
    };
    let bind = C::BindBotSkill {
        bot_id: bot.clone(),
        workspace_scope_id: Some(scope.clone()),
        skill_name: "moon".into(),
        content_digest: skill.content_digest.clone(),
        credential_ref: None,
    };
    c.cmd(bind.clone())?;
    let list = Q::ListSkills {
        workspace_scope_id: Some(scope.clone()),
        bot_id: Some(bot),
    };
    pick(&d, &linked)?;
    let conflict = |d: &Daemon| -> Test {
        let mut c = d.client()?;
        let R::SkillCatalog {
            manifests,
            bindings,
        } = c.query(list.clone())?
        else {
            return Err("catalog".into());
        };
        assert_eq!(
            manifests
                .iter()
                .map(|m| m.name.as_str())
                .collect::<Vec<_>>(),
            ["sun"]
        );
        assert!(!bindings.iter().any(|b| b.enabled));
        assert_eq!(c.call(bind.clone())?, Err(ErrorCode::Unauthorized));
        skill_refusal(&mut c, &id, "SkillWorktreeDivergence:moon")
    };
    conflict(&d)?;
    drop(c);
    d.stop()?;
    let d = live::boot(h.path(), serde_json::json!(list_routes))?;
    conflict(&d)?;
    fs::remove_dir_all(moon.parent().ok_or("dir")?)?;
    let R::SkillCatalog {
        manifests,
        bindings,
    } = d.client()?.query(list)?
    else {
        return Err("catalog".into());
    };
    assert_eq!(manifests.len(), 2);
    assert_eq!(bindings.len(), 1);
    assert!(
        bindings[0].enabled
            && bindings[0].skill_name == "moon"
            && bindings[0].content_digest == skill.content_digest
    );
    d.stop()
}
