use super::*;

fn skill(base: &Path, name: &str) -> Test<PathBuf> {
    let root = base.join("skills").join(name);
    fs::create_dir_all(&root)?;
    let file = root.join("SKILL.md");
    fs::write(
        &file,
        format!("---\nname: {name}\ndescription: Offline review\n---\nReview only"),
    )?;
    Ok(file)
}
fn skills(
    d: &Daemon,
    scope: Option<&WorkspaceScopeId>,
    bot: Option<&BotId>,
) -> Test<Vec<SkillManifestSummary>> {
    let R::SkillCatalog { manifests, .. } = d.client()?.query(Q::ListSkills {
        workspace_scope_id: scope.cloned(),
        bot_id: bot.cloned(),
    })?
    else {
        return Err("catalog".into());
    };
    Ok(manifests)
}
#[test]
fn qa_skill_roots() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    let data = h.path().join(".hexagon/v2");
    let d = desktop(h.path())?;
    let bot = d.client()?.bots()?.remove(0).bot_id;
    skill(&data, "qa-shared")?;
    skill(&data.join("bots").join(bot.as_str()), "qa-bot")?;
    skill(&main.join(".hexagon"), "qa-local")?;
    let plain = project(&h)?;
    skill(&plain.join(".hexagon"), "qa-local")?;
    skill(&h.path().join("unbound/.hexagon"), "qa-hidden")?;
    assert_eq!(skills(&d, None, None)?.len(), 1);
    let w = pick(&d, &main)?;
    let a = w.scope_id().ok_or("main")?;
    let id = create_tree(&d, a)?;
    let path = fs::read_dir(h.path().join(".hexagon-worktrees"))?
        .next()
        .ok_or("tree")??
        .path();
    skill(&path.join(".hexagon"), "qa-tree")?;
    let before = skills(&d, None, None)?;
    writeln!(
        std::io::stderr(),
        "global and picked: {:?}",
        before.iter().map(|m| &m.name).collect::<Vec<_>>()
    )?;
    assert_eq!(before.len(), 2);
    assert!(before.iter().any(|m| m.name == "qa-local"
        && matches!(&m.scope,SkillScope::Workspace{workspace_scope_id} if workspace_scope_id==a)));
    assert_eq!(pick(&d, &path)?.scope_id(), Some(a));
    assert!(
        trees(&mut d.client()?, a)?
            .iter()
            .any(|t| t.worktree_id == id)
    );
    let b = pick(&d, &plain)?.scope_id().ok_or("plain")?.clone();
    let all = skills(&d, None, None)?;
    fn names(items: &[SkillManifestSummary]) -> Vec<&str> {
        let mut names: Vec<_> = items.iter().map(|m| m.name.as_str()).collect();
        names.sort_unstable();
        names
    }
    assert_eq!(names(&all), ["qa-local", "qa-shared", "qa-tree"]);
    assert!(all.iter().any(|m| m.name == "qa-local"
        && matches!(&m.scope,SkillScope::Workspace{workspace_scope_id} if workspace_scope_id==&b)));
    assert!(
        all.iter()
            .all(|m| m.name != "qa-hidden" && m.name != "qa-bot")
    );
    assert_eq!(names(&skills(&d, Some(a), None)?), ["qa-shared", "qa-tree"]);
    assert_eq!(
        names(&skills(&d, Some(&b), None)?),
        ["qa-local", "qa-shared"]
    );
    assert_eq!(
        names(&skills(&d, None, Some(&bot))?),
        ["qa-bot", "qa-local", "qa-shared", "qa-tree"]
    );
    let item = all
        .iter()
        .find(|m| m.name == "qa-tree")
        .ok_or("tree skill")?;
    let attach = |scope| C::BindBotSkill {
        bot_id: bot.clone(),
        workspace_scope_id: scope,
        skill_name: item.name.clone(),
        content_digest: item.content_digest.clone(),
        credential_ref: None,
    };
    assert_eq!(
        d.client()?.call(attach(Some(b.clone())))?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(
        d.client()?.call(attach(None))?,
        Err(ErrorCode::Unauthorized)
    );
    d.client()?.cmd(attach(Some(a.clone())))?;
    let main_id = trees(&mut d.client()?, a)?
        .into_iter()
        .find(|t| t.is_main == Some(true))
        .ok_or("main worktree")?
        .worktree_id;
    d.client()?.cmd(C::SelectActiveWorktree {
        workspace_scope_id: a.clone(),
        worktree_id: main_id,
    })?;
    assert_eq!(
        names(&skills(&d, Some(a), None)?),
        ["qa-local", "qa-shared"]
    );
    assert_eq!(
        names(&skills(&d, None, None)?),
        ["qa-local", "qa-local", "qa-shared"]
    );
    assert_eq!(
        d.client()?.call(attach(Some(a.clone())))?,
        Err(ErrorCode::Unauthorized)
    );
    d.client()?.cmd(C::UnbindWorkspace {
        workspace_scope_id: a.clone(),
    })?;
    assert_eq!(skills(&d, None, None)?.len(), 2);
    refused(
        &d,
        Q::ListSkills {
            workspace_scope_id: Some(a.clone()),
            bot_id: None,
        },
        ErrorCode::Unauthorized,
    )?;
    assert_eq!(
        d.client()?.call(attach(Some(a.clone())))?,
        Err(ErrorCode::Unauthorized)
    );
    let foreign = home()?;
    let other = desktop(foreign.path())?;
    assert!(skills(&other, None, None)?.is_empty());
    refused(
        &other,
        Q::ListSkills {
            workspace_scope_id: Some(b.clone()),
            bot_id: None,
        },
        ErrorCode::Unauthorized,
    )?;
    other.stop()?;
    fs::rename(&plain, h.path().join("old"))?;
    skill(&plain.join(".hexagon"), "qa-imposter")?;
    assert_eq!(skills(&d, None, None)?.len(), 1);
    assert!(skills(&d, Some(&b), None).is_err());
    d.stop()
}
fn label(scope: &WorkspaceScope) -> Test<&str> {
    match scope {
        WorkspaceScope::GitRepo { display_name, .. }
        | WorkspaceScope::Directory { display_name, .. } => Ok(display_name),
        _ => Err("no name".into()),
    }
}
#[test]
fn qa_picker_labels() -> Test {
    let h = home()?;
    let d = desktop(h.path())?;
    let parent = h.path().join("hidden-parent");
    fs::create_dir(&parent)?;
    let main = repo(&parent)?;
    fs::rename(main, parent.join("qa-git"))?;
    let mut saved = vec![];
    for name in [
        "qa-git",
        "plain",
        "中文目录",
        "token-unsafe",
        "bad\u{202e}name",
        "private-folder",
        "dot.env",
    ] {
        let path = parent.join(name);
        fs::create_dir_all(&path)?;
        let scope = pick(&d, &path)?;
        let encoded = serde_json::to_string(&scope)?;
        assert!(!encoded.contains("hidden-parent"));
        assert_eq!(scope.scope_id(), resolved(&path)?.scope_id());
        if matches!(name, "qa-git" | "plain" | "中文目录") {
            assert_eq!(label(&scope)?, name);
        } else {
            assert!(!encoded.contains(name));
            let expected = ["Workspace", "Workspace 2", "Workspace 3", "Workspace 4"];
            assert_eq!(label(&scope)?, expected[saved.len() - 3]);
            for prior in &saved {
                assert_ne!(label(prior)?, label(&scope)?);
            }
            let (_, digest) = scope
                .scope_id()
                .ok_or("scope")?
                .as_str()
                .split_once('-')
                .ok_or("digest")?;
            assert!(!label(&scope)?.contains(&digest[..8]));
        }
        let id = session(&d, scope.clone())?;
        assert_eq!(d.client()?.load(&id)?.summary.workspace, scope);
        saved.push(scope);
    }
    d.stop()?;
    let d = desktop(h.path())?;
    let R::BoundWorkspaces { workspaces } = d.client()?.query(Q::ListBoundWorkspaces)? else {
        return Err("list".into());
    };
    assert!(saved.iter().all(|s| workspaces.contains(s)));
    d.stop()
}
#[test]
fn qa_count_receipt_delta_and_history() -> Test {
    let h = home()?;
    let d = desktop(h.path())?;
    let mut c = d.client()?;
    let id = c.direct()?;
    for empty in ["", " \n"] {
        assert_eq!(
            c.call(send_text(&id, empty))?,
            Err(ErrorCode::ValidationFailed)
        );
    }
    assert!(c.load(&id)?.entries.is_empty());
    for (text, expected) in [
        ("Hi", "1 word · 2 characters"),
        ("中", "1 word · 1 character"),
        ("A B", "2 words · 3 characters"),
    ] {
        let id = c.direct()?;
        let mut p = d.client()?;
        p.sub("count", timeline(&id), None)?;
        c.chat(&id, text)?;
        let events = p.turn("count", 1)?;
        let StreamDeltaEvent::ToolEvent { receipt, .. } = &events[1] else {
            return Err("receipt".into());
        };
        let StreamDeltaEvent::TextDelta { delta, .. } = &events[2] else {
            return Err("delta".into());
        };
        let snap = c.load(&id)?;
        let TimelineEntryKind::AssistantMessage {
            text: reply,
            tool_receipts,
            ..
        } = &snap.entries[1].kind
        else {
            return Err("reply".into());
        };
        writeln!(
            std::io::stderr(),
            "input={text}, receipt={}, delta={delta}, saved={reply}",
            receipt.summary
        )?;
        assert_eq!(receipt.summary, expected);
        assert_eq!(tool_receipts.as_slice(), std::slice::from_ref(receipt));
        assert!(delta.contains(expected));
        assert_eq!(reply, delta);
    }
    d.stop()
}

#[test]
fn qa_skill_manifest_links_and_permissions() -> Test {
    use std::os::unix::fs::PermissionsExt;
    let h = home()?;
    let d = desktop(h.path())?;
    let path = project(&h)?;
    let source = skill(&path.join(".hexagon"), "qa-local")?;
    let w = pick(&d, &path)?;
    let scope = w.scope_id().ok_or("scope")?;
    assert_eq!(skills(&d, Some(scope), None)?.len(), 1);
    let parent = path.join(".hexagon");
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o777))?;
    assert!(skills(&d, Some(scope), None).is_err());
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&source, fs::Permissions::from_mode(0o666))?;
    assert!(skills(&d, Some(scope), None).is_err());
    fs::set_permissions(&source, fs::Permissions::from_mode(0o600))?;
    let other = h.path().join("outside");
    fs::hard_link(&source, &other)?;
    assert!(skills(&d, Some(scope), None).is_err());
    fs::remove_file(&other)?;
    fs::rename(&source, &other)?;
    std::os::unix::fs::symlink(&other, &source)?;
    assert!(skills(&d, Some(scope), None).is_err());
    fs::remove_file(&source)?;
    fs::rename(&other, &source)?;
    fs::rename(path.join(".hexagon"), &other)?;
    std::os::unix::fs::symlink(&other, path.join(".hexagon"))?;
    assert!(skills(&d, Some(scope), None).is_err());
    d.stop()
}

#[test]
fn qa_skill_restart_requires_revalidated_native_pick() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    let d = desktop(h.path())?;
    skill(&h.path().join(".hexagon/v2"), "qa-shared")?;
    skill(&main.join(".hexagon"), "qa-local")?;
    let w = pick(&d, &main)?;
    let id = w.scope_id().ok_or("scope")?;
    assert_eq!(skills(&d, None, None)?.len(), 2);
    assert_eq!(skills(&d, Some(id), None)?.len(), 2);
    d.stop()?;
    let d = desktop(h.path())?;
    let R::BoundWorkspaces { workspaces } = d.client()?.query(Q::ListBoundWorkspaces)? else {
        return Err("registry".into());
    };
    assert_eq!(workspaces, vec![w.clone()]);
    skill(&h.path().join("unpicked/.hexagon"), "qa-hidden")?;
    let all = skills(&d, None, None)?;
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|m| m.name == "qa-shared"));
    let local = all.iter().find(|m| m.name == "qa-local").ok_or("local")?;
    let scoped = skills(&d, Some(id), None)?;
    assert_eq!(scoped.len(), all.len());
    assert!(all.iter().all(|m| scoped.contains(m)));
    let bind = C::BindBotSkill {
        bot_id: d.client()?.bots()?.remove(0).bot_id,
        workspace_scope_id: Some(id.clone()),
        skill_name: local.name.clone(),
        content_digest: local.content_digest.clone(),
        credential_ref: None,
    };
    let malformed = skill(&main.join(".hexagon"), "qa-malformed")?;
    fs::write(&malformed, "missing YAML")?;
    assert_eq!(skills(&d, None, None)?, all);
    let bind_malformed = C::BindBotSkill {
        bot_id: match &bind {
            C::BindBotSkill { bot_id, .. } => bot_id.clone(),
            _ => return Err("bind".into()),
        },
        workspace_scope_id: Some(id.clone()),
        skill_name: "qa-malformed".into(),
        content_digest: hex_core::sha256(b"missing YAML").to_hex().into(),
        credential_ref: None,
    };
    assert!(d.client()?.call(bind_malformed)?.is_err());
    assert!(d.client()?.call(bind.clone())?.is_ok());
    fs::remove_file(malformed)?;
    assert_eq!(pick(&d, &main)?, w);
    for scope in [None, Some(id)] {
        let list = skills(&d, scope, None)?;
        assert_eq!(list.len(), 2);
        assert!(list.iter().any(|item| item.name == "qa-local"));
    }
    d.stop()?;
    fs::rename(&main, h.path().join("original"))?;
    skill(&main.join(".hexagon"), "qa-impostor")?;
    let d = desktop(h.path())?;
    let visible = skills(&d, None, None)?;
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].name, "qa-shared");
    assert!(skills(&d, Some(id), None).is_err());
    assert!(d.client()?.call(bind)?.is_err());
    d.stop()
}

// The same tracked file can be present in two separately picked checkouts
// sharing one Git scope. A working-copy edit must not silently win by order.
#[test]
fn qa_equivalent_skills() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    let original = skill(&main.join(".hexagon"), "qa-tracked")?;
    git(&main, &["add", ".hexagon/skills"])?;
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
            "track skill",
        ],
    )?;
    let d = desktop(h.path())?;
    let bot = d.client()?.bots()?.remove(0).bot_id;
    let w = pick(&d, &main)?;
    let scope = w.scope_id().ok_or("main")?;
    create_tree(&d, scope)?;
    let path = fs::read_dir(h.path().join(".hexagon-worktrees"))?
        .next()
        .ok_or("tree")??
        .path();
    let copy = path.join(original.strip_prefix(&main)?);
    let data = fs::read(&original)?;
    assert_eq!(fs::read(&copy)?, data);
    let single = skills(&d, Some(scope), Some(&bot))?;
    assert_eq!(single.len(), 1);
    assert_eq!(
        single[0].content_digest.as_str(),
        hex_core::sha256(&data).to_hex()
    );
    assert_eq!(pick(&d, &path)?.scope_id(), Some(scope));
    let copies = skills(&d, Some(scope), Some(&bot))?;
    let attach = |digest| C::BindBotSkill {
        bot_id: bot.clone(),
        workspace_scope_id: Some(scope.clone()),
        skill_name: "qa-tracked".into(),
        content_digest: digest,
        credential_ref: None,
    };
    let bind = d.client()?.call(attach(single[0].content_digest.clone()))?;
    writeln!(
        std::io::stderr(),
        "picked copies={} bind={:?}",
        copies.len(),
        bind.as_ref().err()
    )?;
    assert_eq!(copies, single);
    assert_eq!(skills(&d, None, None)?, single);
    assert!(matches!(bind,Ok(A::BotSkillBindingUpdated{binding}) if binding.enabled));
    let catalog = Q::ListSkills {
        workspace_scope_id: Some(scope.clone()),
        bot_id: Some(bot.clone()),
    };
    let enabled_digest = || -> Test<Sha256Hex> {
        let R::SkillCatalog { bindings, .. } = d.client()?.query(catalog.clone())? else {
            return Err("catalog".into());
        };
        assert_eq!(bindings.len(), 1);
        assert!(bindings[0].enabled);
        Ok(bindings[0].content_digest.clone())
    };
    assert_eq!(enabled_digest()?, single[0].content_digest);
    let changed = [data.as_slice(), b"\nChanged"].concat();
    fs::write(&copy, &changed)?;
    let new_digest = hex_core::sha256(&changed).to_hex();
    assert_eq!(enabled_digest()?.as_str(), new_digest);
    assert!(
        d.client()?
            .call(attach(single[0].content_digest.clone()))?
            .is_err()
    );
    d.client()?.cmd(attach(new_digest.clone().into()))?;
    let list = trees(&mut d.client()?, scope)?;
    for main_active in [true, false] {
        let tree = list
            .iter()
            .find(|t| t.is_main == Some(main_active))
            .ok_or("tree")?;
        d.client()?.cmd(C::SelectActiveWorktree {
            workspace_scope_id: scope.clone(),
            worktree_id: tree.worktree_id.clone(),
        })?;
        assert_eq!(
            enabled_digest()?.as_str(),
            if main_active {
                single[0].content_digest.as_str()
            } else {
                &new_digest
            }
        );
    }
    fs::write(&original, &changed)?;
    // A hook-free workspace binding follows matching Markdown across both roots.
    assert_eq!(
        enabled_digest()?.as_str(),
        hex_core::sha256(&changed).to_hex()
    );
    fs::write(&original, &data)?;
    fs::write(&copy, &data)?;
    assert_eq!(enabled_digest()?, single[0].content_digest);
    let other = project(&h)?;
    skill(&other.join(".hexagon"), "qa-tracked")?;
    let separate = pick(&d, &other)?;
    assert_ne!(separate.scope_id(), Some(scope));
    assert_eq!(skills(&d, None, None)?.len(), 2);
    d.client()?.cmd(C::UnbindWorkspace {
        workspace_scope_id: scope.clone(),
    })?;
    refused(&d, catalog.clone(), ErrorCode::Unauthorized)?;
    assert_eq!(skills(&d, None, None)?.len(), 1);
    assert_eq!(pick(&d, &main)?, w);
    let R::SkillCatalog { bindings, .. } = d.client()?.query(catalog)? else {
        return Err("catalog".into());
    };
    assert!(bindings.is_empty());
    d.stop()
}
fn assert_surviving_roots(d: &Daemon, live: &WorkspaceScope) -> Test {
    let manifests = skills(d, None, None)?;
    assert_eq!(manifests.len(), 2);
    assert!(
        manifests
            .iter()
            .any(|m| m.name == "qa-shared" && m.scope == SkillScope::Global)
    );
    assert!(manifests.iter().any(|m| m.name == "qa-live"
        && matches!(&m.scope, SkillScope::Workspace {workspace_scope_id} if Some(workspace_scope_id) == live.scope_id())));
    Ok(())
}

#[test]
fn qa_replaced_directory_is_not_a_catalog() -> Test {
    let h = home()?;
    let d = desktop(h.path())?;
    skill(&h.path().join(".hexagon/v2"), "qa-shared")?;
    let other = project(&h)?;
    let main = repo(h.path())?;
    skill(&other.join(".hexagon"), "qa-gone")?;
    skill(&main.join(".hexagon"), "qa-live")?;
    let dead = pick(&d, &other)?;
    let live = pick(&d, &main)?;
    assert_eq!(skills(&d, None, None)?.len(), 3);
    fs::rename(&other, h.path().join("previous"))?;
    fs::write(&other, "no directory")?;
    assert_surviving_roots(&d, &live)?;
    refused(
        &d,
        Q::ListSkills {
            workspace_scope_id: dead.scope_id().cloned(),
            bot_id: None,
        },
        ErrorCode::Unauthorized,
    )?;
    d.stop()
}

// A linked checkout can lose its repository while its own directory and
// inode remain unchanged. Its broken gitfile is never a plain-directory pick.
#[test]
fn qa_broken_linked_checkout_is_not_a_catalog() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    let linked = h.path().join("linked");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            linked.to_str().ok_or("linked")?,
        ],
    )?;
    let d = desktop(h.path())?;
    skill(&h.path().join(".hexagon/v2"), "qa-shared")?;
    let other = project(&h)?;
    skill(&other.join(".hexagon"), "qa-live")?;
    skill(&linked.join(".hexagon"), "qa-orphan")?;
    let dead = pick(&d, &linked)?;
    let live = pick(&d, &other)?;
    assert_eq!(skills(&d, None, None)?.len(), 3);
    fs::rename(&main, h.path().join("moved-repo"))?;
    assert!(linked.join(".git").is_file());
    assert_surviving_roots(&d, &live)?;
    refused(
        &d,
        Q::ListSkills {
            workspace_scope_id: dead.scope_id().cloned(),
            bot_id: None,
        },
        ErrorCode::Unauthorized,
    )?;
    d.stop()
}

// A malformed commondir does not prove the linked checkout disappeared.
// Dropping it from discovery would silently resolve a real content conflict.
#[test]
fn qa_git_discovery_error_cannot_choose_one_skill_copy() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    let linked = h.path().join("linked");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            linked.to_str().ok_or("linked")?,
        ],
    )?;
    let first = skill(&main.join(".hexagon"), "qa-review")?;
    let second = skill(&linked.join(".hexagon"), "qa-review")?;
    let d = desktop(h.path())?;
    let w = pick(&d, &main)?;
    let scope = w.scope_id().ok_or("main")?;
    let bot = d.client()?.bots()?.remove(0).bot_id;
    let single = skills(&d, Some(scope), Some(&bot))?;
    assert_eq!(single.len(), 1);
    assert_eq!(pick(&d, &linked)?.scope_id(), Some(scope));
    let bind = C::BindBotSkill {
        bot_id: bot.clone(),
        workspace_scope_id: Some(scope.clone()),
        skill_name: single[0].name.clone(),
        content_digest: single[0].content_digest.clone(),
        credential_ref: None,
    };
    let filtered = Q::ListSkills {
        workspace_scope_id: Some(scope.clone()),
        bot_id: Some(bot),
    };
    let all = Q::ListSkills {
        workspace_scope_id: None,
        bot_id: None,
    };
    let body = fs::read(&first)?;
    fs::write(&second, [body.as_slice(), b"\nDiverged"].concat())?;
    assert_ne!(skills(&d, None, None)?, single);
    let admin = main.join(".git/worktrees/linked");
    let meta = admin.join("commondir");
    let original = fs::read(&meta)?;
    fs::write(&meta, "unresolvable\n")?;
    assert!(admin.is_dir() && linked.join(".git").is_file());
    let results = [
        query_frame(&d, all.clone())?,
        query_frame(&d, filtered.clone())?,
    ];
    let during = d.client()?.call(bind.clone())?.err();
    d.stop()?;
    // A cold cache and one hydrated checkout must both retain the unresolved sibling.
    let d = desktop(h.path())?;
    refused(&d, filtered.clone(), ErrorCode::ValidationFailed)?;
    assert_eq!(
        d.client()?.call(bind.clone())?,
        Err(ErrorCode::ValidationFailed)
    );
    assert_eq!(pick(&d, &main)?.scope_id(), Some(scope));
    assert_eq!(skills(&d, None, None)?, single);
    d.client()?.cmd(bind.clone())?;
    fs::write(&meta, original)?;
    let read = |r| -> Test<Option<ErrorCode>> {
        Ok(match r {
            ServerFrame::Error { error, .. } => Some(error.code),
            ServerFrame::QueryResult {
                result: R::SkillCatalog { manifests, .. },
                ..
            } if manifests == single => None,
            _ => return Err("unexpected catalog response".into()),
        })
    };
    let [a, b] = results;
    let reads = [read(a)?, read(b)?];
    writeln!(
        std::io::stderr(),
        "unresolved single-copy reads={reads:?} bind={during:?}"
    )?;
    assert_eq!(reads, [Some(ErrorCode::ValidationFailed); 2]);
    assert_eq!(during, Some(ErrorCode::ValidationFailed));
    assert!(matches!(d.client()?.query(all)?,R::SkillCatalog{manifests,..} if manifests==single));
    assert!(
        matches!(d.client()?.query(filtered)?,R::SkillCatalog{manifests,..} if manifests==single)
    );
    d.client()?.cmd(bind.clone())?;
    fs::write(&second, &body)?;
    assert_eq!(skills(&d, None, None)?, single);
    d.client()?.cmd(bind)?;
    d.stop()
}
