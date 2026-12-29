#![forbid(unsafe_code)]
//! Cross-crate V46 regressions. Native protocol fixtures live in v44_track_a_cure.
use hex_core::{WorkspaceScopeId, harness_primitives::*, privacy_shield::*, sha256};
use hex_daemon::{
    Error,
    auth::{AppKey, AuthGate},
    skills::Catalog,
    store::Store,
};
use std::{fs, process::Command};
type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn inv_v46_skill_discovery_and_negative_names() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join(".hexagon/skills");
    fs::create_dir_all(root.join("山泉便签"))?;
    fs::write(
        root.join("山泉便签/SKILL.md"),
        "---\nname: 山泉便签\ndescription: 记录\n---\n正文",
    )?;
    let gate = AuthGate::new([31; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([31; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    let ws = WorkspaceScopeId::from_digest(sha256(b"workspace"));
    let mut catalog = Catalog::new(&gate, &session)?;
    catalog.mount(SkillScope::Workspace(ws), &root)?;
    let found = catalog.discover(&SkillResolutionContext {
        target_bot: None,
        workspace_scope_id: Some(ws),
    })?;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].manifest.name(), "山泉便签");
    let mut seed = 0x46_05_u32;
    let bad = [
        '\u{202e}',
        '\u{2066}',
        '\u{3164}',
        '\u{301}',
        '\u{200b}',
        '／',
        ' ',
        '$',
        '\u{e0001}',
    ];
    for _ in 0..256 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let path = format!(
            ".hexagon/skills/山{}泉{seed}/SKILL.md",
            bad[seed as usize % bad.len()]
        );
        assert!(!is_safe_workspace_skill_path(&path, false));
    }
    for name in [
        "-x",
        "target",
        "node_modules",
        "__pycache__",
        &"山".repeat(22),
    ] {
        assert!(!is_safe_workspace_skill_dir_name(name));
    }
    Ok(())
}

#[test]
fn inv_v46_git_switch_preserves_dirty_checkout() -> Test {
    let tmp = tempfile::tempdir()?;
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo)?;
    let git = |args: &[&str]| -> Test {
        assert!(
            Command::new("/usr/bin/git")
                .env_clear()
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .current_dir(&repo)
                .args([
                    "-c",
                    "user.name=fixture",
                    "-c",
                    "user.email=a@example.invalid",
                    "-c",
                    "core.hooksPath=/dev/null"
                ])
                .args(args)
                .status()?
                .success()
        );
        Ok(())
    };
    git(&["init", "-q", "-b", "main"])?;
    fs::write(repo.join("file"), "base")?;
    git(&["add", "file"])?;
    git(&["commit", "-qm", "base"])?;
    git(&["branch", "other"])?;
    fs::write(repo.join("file"), "new")?;
    git(&["commit", "-qam", "new"])?;
    let gate = AuthGate::new([32; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([32; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    let store = Store::open(tmp.path())?;
    let trees = store.worktrees(&gate, &session);
    let checkout = trees.select(&repo)?;
    let active = trees.turn(&checkout)?;
    assert!(matches!(
        trees.switch(&checkout, "other"),
        Err(Error::Stale)
    ));
    drop(active);
    assert!(matches!(
        trees.switch(&checkout, "missing"),
        Err(Error::Rpc(hex_protocol::ErrorCode::NotFound))
    ));
    fs::write(repo.join("file"), "dirty")?;
    assert!(matches!(
        trees.switch(&checkout, "other"),
        Err(Error::Stale)
    ));
    assert_eq!(fs::read_to_string(repo.join("file"))?, "dirty");
    fs::write(repo.join("file"), "new")?;
    trees.switch(&checkout, "other")?;
    assert_eq!(fs::read_to_string(repo.join("file"))?, "base");
    Ok(())
}

#[test]
fn inv_v46_pkg_and_dispatch_guards() {
    let build = include_str!("../../../scripts/release/build-macos-app.sh");
    assert!(build.contains("4.6.0") && build.contains("rev-list --count HEAD"));
    assert!(build.contains("\"CFBundleVersion\": build_version"));
    let prompt = include_str!("../src/transport/wire/group_tasks/coordinator_prompt.rs");
    assert!(prompt.contains("stop immediately") && prompt.contains("Never silently perform"));
    let host = include_str!("../../hex-desktop/src/host.rs");
    assert!(host.contains("ErrorCode::Conflict") && host.contains("another instance"));
}
