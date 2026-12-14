use hex_core::{BotId, DeterministicIdGen, WorkspaceScopeId, harness_primitives::*, sha256};
use hex_daemon::{
    auth::{AppKey, AuthGate},
    skills::*,
};
use std::fs;
#[test]
fn scoped_hot_reload_requires_fresh_digest_and_never_auto_grants()
-> Result<(), Box<dyn std::error::Error>> {
    let mut ids = DeterministicIdGen::new(1000, 18);
    let bot = BotId::generate(&mut ids);
    let other = BotId::generate(&mut ids);
    let ws = WorkspaceScopeId::from_digest(sha256(b"one"));
    let ctx = SkillResolutionContext {
        target_bot: Some(bot),
        workspace_scope_id: Some(ws),
    };
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let gate = AuthGate::new([0; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([0; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    let mut catalog = Catalog::new(&gate, &session)?;
    for (name, scope) in [
        ("global", SkillScope::Global),
        ("workspace", SkillScope::Workspace(ws)),
        ("agent", SkillScope::Bot(bot)),
    ] {
        let root = base.join(name);
        fs::create_dir_all(root.join("demo"))?;
        fs::write(
            root.join("demo/SKILL.md"),
            format!(
                "---\nname: demo\ndescription: Example\nslash: /demo\nhook: PreTool\n---\n{name}"
            ),
        )?;
        catalog.mount(scope, &root)?;
    }
    let found = catalog.discover(&ctx)?;
    assert_eq!(found.len(), 3);
    assert!(found.iter().all(|s| s.slash.is_some() && s.hook.is_some()));
    assert!(catalog.inject(&ctx, "demo").is_err());
    for s in found {
        let target = if s.manifest.scope() == SkillScope::Bot(bot) {
            SkillBindingTarget::Bot(bot)
        } else {
            SkillBindingTarget::Global
        };
        catalog.bind(
            &ctx,
            SkillBinding {
                target,
                skill_name: "demo".into(),
                content_digest: s.manifest.content_digest(),
                enabled: true,
            },
        )?;
    }
    assert_eq!(catalog.inject(&ctx, "demo")?, "agent");
    let foreign = SkillResolutionContext {
        target_bot: Some(other),
        workspace_scope_id: None,
    };
    assert!(catalog.inject(&foreign, "demo").is_err());
    let path = base.join("agent/demo/SKILL.md");
    let mtime = path.metadata()?.modified()?;
    fs::write(&path, fs::read_to_string(&path)?.replace("agent", "newer"))?;
    fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(mtime)?;
    assert!(catalog.inject(&ctx, "demo").is_err());
    let fresh = catalog
        .discover(&ctx)?
        .into_iter()
        .find(|s| s.manifest.scope() == SkillScope::Bot(bot))
        .ok_or("agent")?;
    let mut grant = SkillBinding {
        target: SkillBindingTarget::Bot(bot),
        skill_name: "demo".into(),
        content_digest: fresh.manifest.content_digest(),
        enabled: true,
    };
    catalog.bind(&ctx, grant.clone())?;
    assert_eq!(catalog.inject(&ctx, "demo")?, "newer");
    grant.enabled = false;
    catalog.bind(&ctx, grant)?;
    assert!(catalog.inject(&ctx, "demo").is_err());
    fs::write(&path, "bad")?;
    assert!(catalog.discover(&ctx).is_err());
    fs::remove_file(&path)?;
    assert_eq!(catalog.discover(&ctx)?.len(), 2);
    std::os::unix::fs::symlink(base.join("global/demo/SKILL.md"), path)?;
    assert!(catalog.discover(&ctx).is_err());
    gate.revoke(&session)?;
    assert!(catalog.discover(&foreign).is_err());
    Ok(())
}
