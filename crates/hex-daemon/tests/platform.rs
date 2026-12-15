mod common;
use hex_daemon::platform::*;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};
use uuid::Uuid;
type Test = Result<(), Box<dyn std::error::Error>>;
fn fake(home: &Path) -> Test {
    fs::create_dir_all(home.join(".local/bin"))?;
    fs::copy(
        env!("CARGO_BIN_EXE_hex-daemon"),
        home.join(".local/bin/codex"),
    )?;
    Ok(())
}
#[test]
fn discovery_deduplicates_rejects_bad_signatures_and_invalidates_user_pin() -> Test {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let path = root.join("bin");
    fs::create_dir(&path)?;
    symlink("missing", path.join("codex"))?;
    let path_list = std::env::join_paths([Path::new("relative"), &path])?;
    let profile = hex_daemon::ids::BackendId::fresh();
    let scan =
        |profile, version, pin| inspect(Agent::Codex, root, &path_list, profile, version, pin);
    assert_eq!(scan(profile, 1, None)?.installation, Installation::Missing);
    fs::remove_file(path.join("codex"))?;
    fs::write(path.join("codex"), "#!/bin/false")?;
    fs::set_permissions(path.join("codex"), fs::Permissions::from_mode(0o700))?;
    assert_eq!(scan(profile, 1, None)?.installation, Installation::Blocked);
    fs::remove_file(path.join("codex"))?;
    fake(root)?;
    let bin = root.join(".local/bin/codex");
    fs::hard_link(&bin, path.join("codex"))?;
    let report = scan(profile, 1, None)?;
    assert_eq!(report.installation, Installation::Available);
    assert_eq!(report.count(), 1);
    assert_eq!(report.auth, Auth::Unknown);
    assert_eq!(report.protocol, Protocol::Unknown);
    let nvm = root.join(".nvm/versions/node/v20/bin");
    fs::create_dir_all(&nvm)?;
    fs::copy(&bin, nvm.join("codex"))?;
    let multi = scan(profile, 1, None)?;
    assert_eq!(multi.installation, Installation::Ambiguous);
    let pin = multi.choose(0)?.pin();
    assert_eq!(
        scan(profile, 1, Some(pin))?.installation,
        Installation::Available
    );
    assert_eq!(
        scan(hex_daemon::ids::BackendId::fresh(), 1, Some(pin))?.installation,
        Installation::Ambiguous
    );
    assert_eq!(
        scan(profile, 2, Some(pin))?.installation,
        Installation::Ambiguous
    );
    Ok(())
}

use hex_daemon::auth::{AppKey, AuthGate, Op, Session};
use std::time::Duration;
fn local() -> Result<(AuthGate, Session), Box<dyn std::error::Error>> {
    let gate = AuthGate::new([2; 32]);
    let c = gate.challenge()?;
    let proof = AppKey::new([2; 32]).prove(c.bytes());
    let s = gate.accept(c, &proof)?;
    Ok((gate, s))
}
// Keep two independent cold launches in flight. Admission precedes all permits and deadlines.
type ColdSlot = std::sync::MutexGuard<'static, ()>;
fn fixture(root: &Path) -> Result<(ColdSlot, AgentRef), Box<dyn std::error::Error>> {
    use std::sync::Mutex;
    static SLOTS: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];
    let slot = SLOTS[0]
        .try_lock()
        .or_else(|_| SLOTS[1].lock())
        .map_err(|_| "fixture admission")?;
    common::compile_agent(root, "codex")?;
    Ok((
        slot,
        inspect(
            Agent::Codex,
            root,
            std::ffi::OsStr::new(""),
            hex_daemon::ids::BackendId::fresh(),
            1,
            None,
        )?
        .selected()?,
    ))
}
#[test]
fn managed_group_has_bounded_acp_separate_from_pty_and_idempotent_stop() -> Test {
    let dir = tempfile::tempdir()?;
    let (_slot, agent) = fixture(dir.path())?;
    let (gate, s) = local()?;
    let host = Host::new(&gate, &s);
    let workspace = WorkspaceRef::bind(dir.path())?;
    let permit = || gate.issue(&s, agent.id(), Op::Run, Duration::from_secs(2));
    assert!(
        host.start(&agent, &workspace, Mode::Restricted, permit()?)
            .is_err()
    );
    let mut run = host.start(&agent, &workspace, Mode::LocalUser, permit()?)?;
    assert_eq!(run.mode(), Mode::LocalUser);
    let reply = run.exchange(
        1,
        br#"{"id":1,"method":"initialize"}"#,
        Duration::from_secs(2),
    )?;
    assert_eq!(reply["result"], true);
    let report = run.stop();
    assert!(report.leader_exit.is_some());
    assert_eq!(report.group_cleanup, Cleanup::Confirmed);
    assert_eq!(report.cleanup, Cleanup::Unknown);
    assert_eq!(run.stop(), report);
    fs::write(agent.path(), "replaced")?;
    assert!(
        host.start(&agent, &workspace, Mode::LocalUser, permit()?)
            .is_err()
    );
    Ok(())
}

#[test]
fn explicit_guide_requires_matching_purpose_and_private_tty() -> Test {
    let dir = tempfile::tempdir()?;
    let (_slot, agent) = fixture(dir.path())?;
    let (gate, s) = local()?;
    let host = Host::new(&gate, &s);
    let permit = |op| gate.issue(&s, agent.id(), op, Duration::from_secs(2));
    assert!(host.login(&agent, permit(Op::Install)?).is_err());
    let mut guide = host.login(&agent, permit(Op::Login)?)?;
    let mut bytes = [0; 64];
    assert!(matches!(
        guide.read(&mut bytes, Duration::ZERO),
        Err(hex_daemon::Error::Timeout)
    ));
    let n = guide.read(&mut bytes, Duration::from_secs(2))?;
    assert!(bytes[..n].starts_with(b"fixture-tty"));
    assert_eq!(guide.stop().cleanup, Cleanup::Partial);
    assert!(matches!(
        guide.read(&mut bytes, Duration::from_millis(50)),
        Err(hex_daemon::Error::Eof)
    ));
    assert!(guide.write(b"x").is_err());
    let release = Release::codex("1.2.3", [1; 32])?;
    assert!(release.preview(agent.path(), dir.path()).is_err());
    assert!(Release::codex("../../bad", [1; 32]).is_err());
    Ok(())
}

use static_assertions::assert_not_impl_any;
assert_not_impl_any!(RunRef:std::fmt::Debug,std::fmt::Display,serde::Serialize,Clone);
assert_not_impl_any!(CredentialRef:std::fmt::Debug,std::fmt::Display,serde::Serialize,Clone);
assert_not_impl_any!(SecretHandle:std::fmt::Debug,std::fmt::Display,serde::Serialize,Clone);

#[test]
fn synthetic_secret_ref_is_revocable_and_cannot_cross_sessions() -> Test {
    struct Synthetic;
    impl SecretStore for Synthetic {
        fn put(&self, _: Uuid, _: &[u8]) -> hex_daemon::Result<()> {
            Ok(())
        }
        fn read(&self, _: Uuid) -> hex_daemon::Result<zeroize::Zeroizing<Vec<u8>>> {
            Ok(zeroize::Zeroizing::new(vec![42]))
        }
        fn remove(&self, _: Uuid) -> hex_daemon::Result<()> {
            Ok(())
        }
    }
    let (gate, s) = local()?;
    let (second, other) = local()?;
    let host = Host::new(&gate, &s);
    let vault = Vault::new(Synthetic);
    let purpose = Uuid::now_v7();
    let permit = || gate.issue(&s, purpose, Op::Keychain, Duration::from_secs(1));
    let handle = vault.save(&host, purpose, permit()?, zeroize::Zeroizing::new(vec![42]))?;
    let grant = || vault.grant(&host, &handle, permit()?);
    let first = grant()?;
    assert!(
        vault
            .use_once(&Host::new(&second, &other), purpose, first, |_| ())
            .is_err()
    );
    assert!(
        vault
            .use_once(&host, Uuid::now_v7(), grant()?, |_| ())
            .is_err()
    );
    assert!(vault.use_once(&host, purpose, grant()?, |b| b == [42])?);
    let stale = grant()?;
    gate.rotate(&s)?;
    assert!(vault.use_once(&host, purpose, stale, |_| ()).is_err());
    let revoked = grant()?;
    vault.remove(&host, handle, permit()?)?;
    assert!(vault.use_once(&host, purpose, revoked, |_| ()).is_err());
    Ok(())
}

#[test]
fn timeout_and_kill_escalation_are_scoped_to_the_owned_group() -> Test {
    use std::os::unix::process::ExitStatusExt;
    let dir = tempfile::tempdir()?;
    let (_slot, agent) = fixture(dir.path())?;
    let (gate, s) = local()?;
    let host = Host::new(&gate, &s);
    let workspace = WorkspaceRef::bind(dir.path())?;
    let launch = || {
        host.start(
            &agent,
            &workspace,
            Mode::LocalUser,
            gate.issue(&s, agent.id(), Op::Run, Duration::from_secs(2))?,
        )
    };
    let mut stubborn = launch()?;
    let mut peer = launch()?;
    let response = stubborn.exchange(1, br#"{"id":1,"method":"hold"}"#, Duration::from_secs(2))?;
    assert_eq!(response["result"], true);
    assert!(
        stubborn
            .exchange(2, b"{}", Duration::from_millis(25))
            .is_err()
    );
    assert_eq!(stubborn.cancel(), ProtocolCancel::Unsupported);
    let stopped = stubborn.stop();
    assert_eq!(stubborn.cancel(), ProtocolCancel::NotRunning);
    assert_eq!(
        stopped.leader_exit.and_then(|s| s.signal()),
        Some(nix::libc::SIGKILL)
    );
    assert_eq!(
        peer.exchange(1, b"{}", Duration::from_secs(2))?["result"],
        true
    );
    assert_eq!(peer.cancel(), ProtocolCancel::Unsupported);
    assert_eq!(peer.stop().group_cleanup, Cleanup::Confirmed);
    assert_eq!(peer.stop().cleanup, Cleanup::Unknown);
    Ok(())
}

#[test]
fn detached_descendant_is_not_killed_or_reported_as_fully_cleaned() -> Test {
    let tmp = tempfile::tempdir()?;
    let (_slot, agent) = fixture(tmp.path())?;
    let (gate, s) = local()?;
    let mut run = Host::new(&gate, &s).start(
        &agent,
        &WorkspaceRef::bind(tmp.path())?,
        Mode::LocalUser,
        gate.issue(&s, agent.id(), Op::Run, Duration::from_secs(3))?,
    )?;
    run.exchange(1, br#"{"id":1,"method":"detach"}"#, Duration::from_secs(2))?;
    let report = run.stop();
    assert_eq!(report, run.stop());
    let finished = tmp.path().join("separate-finished");
    let end = std::time::Instant::now() + Duration::from_secs(3);
    while !finished.exists() && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10))
    }
    assert_eq!(fs::read(finished)?, b"done");
    assert!(report.leader_exit.is_some());
    assert!(matches!(
        report.cleanup,
        Cleanup::Partial | Cleanup::Unknown
    ));
    Ok(())
}

#[test]
fn credentialed_start_consumes_a_live_agent_bound_grant_over_a_private_pipe() -> Test {
    struct Synthetic;
    impl SecretStore for Synthetic {
        fn put(&self, _: Uuid, _: &[u8]) -> hex_daemon::Result<()> {
            Ok(())
        }
        fn read(&self, _: Uuid) -> hex_daemon::Result<zeroize::Zeroizing<Vec<u8>>> {
            Ok(zeroize::Zeroizing::new(vec![42, 13, 8]))
        }
        fn remove(&self, _: Uuid) -> hex_daemon::Result<()> {
            Ok(())
        }
    }
    let dir = tempfile::tempdir()?;
    let (_slot, agent) = fixture(dir.path())?;
    let workspace = WorkspaceRef::bind(dir.path())?;
    let (gate, s) = local()?;
    let host = Host::new(&gate, &s);
    let vault = Vault::new(Synthetic);
    let p = |op| gate.issue(&s, agent.id(), op, Duration::from_secs(3));
    let h = vault.save(
        &host,
        agent.id(),
        p(Op::Keychain)?,
        zeroize::Zeroizing::new(vec![42, 13, 8]),
    )?;
    let grant = || vault.grant(&host, &h, p(Op::Keychain)?);
    let start =
        |g| host.start_with_credential(&agent, &workspace, Mode::LocalUser, p(Op::Run)?, &vault, g);
    let stale = grant()?;
    gate.rotate(&s)?;
    assert!(start(stale).is_err());
    let mut run = start(grant()?)?;
    assert!(run.capabilities().credential_pipe);
    assert_eq!(
        run.exchange(
            1,
            br#"{"id":1,"method":"verify-pipe"}"#,
            Duration::from_secs(2)
        )?["result"],
        true
    );
    run.stop();
    let revoked = grant()?;
    vault.remove(&host, h, p(Op::Keychain)?)?;
    assert!(start(revoked).is_err());
    Ok(())
}
