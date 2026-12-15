use super::*;
use hex_daemon::{
    platform::Agent,
    transport::{HostServices, UpdateRelease},
};
use std::{fs, os::unix::fs::MetadataExt};

fn stage(h: &Path) -> Test<PathBuf> {
    fs::create_dir_all(h.join(".hexagon/v2"))?;
    fs::create_dir_all(h.join(".local/bin"))?;
    let dst = h.join(".local/bin/agy");
    fs::copy("/usr/bin/true", &dst)?;
    fs::copy("/usr/bin/false", h.join("candidate"))?;
    Ok(dst)
}

fn run_update(h: &Path, crash: bool) -> Test {
    let staged = h.join("candidate");
    let release = UpdateRelease::new(
        Agent::Agy,
        h,
        (
            "1.0.0",
            *hex_core::sha256(&fs::read("/usr/bin/true")?).as_bytes(),
        ),
        &staged,
        ("2.0.0", *hex_core::sha256(&fs::read(&staged)?).as_bytes()),
        move |path| {
            if crash {
                std::process::exit(77)
            }
            let displaced = path.with_extension("displaced");
            fs::rename(path, &displaced)?;
            fs::copy(displaced, path)?;
            Err(hex_daemon::Error::Invalid)
        },
    )?;
    let mut d = wave::Host::start(
        &h.join(".hexagon/v2/run"),
        HostServices::default().with_update(release),
    )?;
    let mut p = d.client()?;
    let R::BackendUpdateList { updates } = p.query(Q::CheckBackendUpdate { backend_id: None })?
    else {
        return Err("updates".into());
    };
    let backend_id = updates
        .into_iter()
        .find(|v| v.status == BackendUpdateStatus::UpdateAvailable)
        .ok_or("managed")?
        .backend_id;
    let A::BackendUpdatePrepared { plan } = p.cmd(C::PrepareBackendUpdate { backend_id })? else {
        return Err("plan".into());
    };
    let mut stream = d.client()?;
    stream.sub(
        "recovery",
        StreamTopic::BackendUpdate {
            plan_id: plan.plan_id.clone(),
        },
        Some(SafeU64::ZERO),
    )?;
    let receipt = authorized_update(&mut d.client()?, &plan)?;
    let result = p.call(C::ConfirmBackendUpdate {
        plan_id: plan.plan_id,
        expected_pin: plan.expected_pin,
        approval_receipt_id: receipt,
    })?;
    assert_eq!(result, Err(ErrorCode::UnknownSideEffectInFlight));
    for n in 1..=6 {
        let StreamPayload::BackendUpdateProgress { event } = stream.event("recovery", n)? else {
            return Err("event".into());
        };
        assert_ne!(event.stage, BackendUpdateStage::Failed);
        if n == 6 {
            assert_eq!(
                event.error.map(|e| e.code),
                Some(ErrorCode::UnknownSideEffectInFlight)
            );
        }
    }
    d.stop()
}

fn inspect_after_restart(h: &Path) -> Test<BackendUpdateInfo> {
    let d = Daemon::launch(h, false)?;
    let mut p = d.client()?;
    let R::BackendUpdateList { updates } = p.query(Q::CheckBackendUpdate { backend_id: None })?
    else {
        return Err("check".into());
    };
    let uncertain = updates
        .into_iter()
        .find(|i| {
            i.install_path_kind == BackendInstallPathKind::Managed
                && i.status == BackendUpdateStatus::CheckFailed
        })
        .ok_or("lost interrupted install")?;
    assert!(
        p.call(C::PrepareBackendUpdate {
            backend_id: uncertain.backend_id.clone()
        })?
        .is_err()
    );
    d.stop()?;
    Ok(uncertain)
}

#[test]
fn w3_runtime_unknown_rollback_preserves_the_replacement() -> Test {
    let h = home()?;
    let dst = stage(h.path())?;
    run_update(h.path(), false)?;
    let replacement = dst.metadata()?.ino();
    assert_ne!(
        replacement,
        dst.with_extension("displaced").metadata()?.ino()
    );
    let info = inspect_after_restart(h.path())?;
    assert!(
        info.reason
            .as_deref()
            .is_some_and(|s| s.contains("identity mismatch"))
    );
    assert_eq!(dst.metadata()?.ino(), replacement);
    Ok(())
}

#[test]
fn w3_runtime_interrupted_install_recovers_only_verified_original() -> Test {
    if std::env::var_os("HEX_TEST_W3_CRASH").is_some() {
        let tmp = std::env::current_dir()?;
        assert_eq!(
            tmp.parent(),
            Some(Path::new("/tmp").canonicalize()?.as_path())
        );
        assert_eq!(
            tmp,
            PathBuf::from(std::env::var_os("HOME").ok_or("home")?).canonicalize()?
        );
        return run_update(&tmp, true);
    }
    let h = home()?;
    let dst = stage(h.path())?;
    let original = dst.metadata()?.ino();
    let status = Command::new(std::env::current_exe()?)
        .env_clear()
        .env("HOME", h.path())
        .env("HEX_TEST_W3_CRASH", "1")
        .current_dir(h.path())
        .args([
            "--exact",
            "w3_runtime::recovery::w3_runtime_interrupted_install_recovers_only_verified_original",
        ])
        .status()?;
    assert_eq!(status.code(), Some(77));
    let candidate = dst.metadata()?.ino();
    assert_ne!(candidate, original);
    let info = inspect_after_restart(h.path())?;
    let old = fs::read_dir(dst.parent().ok_or("bin")?)?
        .filter_map(Result::ok)
        .map(|e| e.path().join("previous"))
        .find(|p| p.is_file())
        .ok_or("no backup")?;
    assert_eq!(old.metadata()?.ino(), original);
    assert_eq!(dst.metadata()?.ino(), candidate);
    let reason = info.reason.ok_or("missing recovery locator")?;
    assert!(
        reason.contains("unverified activation")
            && reason.contains(
                old.parent()
                    .and_then(Path::file_name)
                    .and_then(|s| s.to_str())
                    .ok_or("backup")?
            )
    );
    // Simulate a second interruption between removing the candidate and restoring the old inode.
    fs::remove_file(&dst)?;
    let held = h.path().join("held");
    fs::rename(&old, &held)?;
    fs::copy(&held, &old)?;
    let changed = inspect_after_restart(h.path())?;
    assert!(
        changed
            .reason
            .as_deref()
            .is_some_and(|s| s.contains("identity mismatch"))
    );
    assert!(!dst.exists());
    fs::rename(&held, &old)?;
    let gap = inspect_after_restart(h.path())?;
    assert!(
        gap.reason
            .as_deref()
            .is_some_and(|s| s.contains("verified backup"))
    );
    assert!(!dst.exists());
    // A human restored exactly the pinned file. No new activation is authorized.
    fs::rename(&old, &dst)?;
    let d = Daemon::launch(h.path(), false)?;
    let R::BackendUpdateList { updates } = d.client()?.query(Q::CheckBackendUpdate {
        backend_id: Some(info.backend_id),
    })?
    else {
        return Err("recheck".into());
    };
    assert_eq!(updates[0].status, BackendUpdateStatus::Unknown);
    assert_eq!(dst.metadata()?.ino(), original);
    d.stop()
}
