use super::*;
use crate::platform::{Agent, Protocol};
use hex_protocol::{
    BackendInstallPathKind as Kind, BackendUpdateStage as Stage, BackendUpdateStatus as Status,
};
use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use uuid::Uuid;

type Probe = Box<dyn Fn(&Path) -> Result<(String, Protocol)> + Send + Sync>;
type Identity = (u64, u64, [u8; 32]);

/// Only a trusted launcher can supply the managed release, both digests and a
/// version/protocol probe. No RPC accepts a filename, executable or arguments.
pub struct UpdateRelease {
    agent: Agent,
    destination: PathBuf,
    current: String,
    original: Identity,
    directory: (u64, u64),
    staged: PathBuf,
    target: String,
    candidate: Identity,
    probe: Probe,
}

fn identity(path: &Path) -> Result<Identity> {
    require(path.canonicalize()? == path)?;
    let mut f = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    let m = f.metadata()?;
    require(m.is_file() && m.mode() & 0o111 != 0 && m.mode() & 0o022 == 0 && m.nlink() == 1)?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = [0; 32768];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    require(
        Command::new("/usr/bin/codesign")
            .env_clear()
            .args(["--verify", "--strict", "-R=anchor apple generic"])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success(),
    )?;
    let after = path.symlink_metadata()?;
    require((m.dev(), m.ino()) == (after.dev(), after.ino()))?;
    Ok((
        m.dev(),
        m.ino(),
        hash.finish()
            .as_ref()
            .try_into()
            .map_err(|_| Error::Invalid)?,
    ))
}
fn version(v: &str) -> Result<[u32; 3]> {
    valid(v.len() <= 32 && v.bytes().all(|b| b.is_ascii_digit() || b == b'.'))?;
    v.split('.')
        .map(|part| part.parse().map_err(|_| Error::Invalid))
        .collect::<Result<Vec<_>>>()?
        .try_into()
        .map_err(|_| Error::Invalid)
}

impl UpdateRelease {
    pub fn new(
        agent: Agent,
        home: &Path,
        current: (&str, [u8; 32]),
        staged: &Path,
        target: (&str, [u8; 32]),
        probe: impl Fn(&Path) -> Result<(String, Protocol)> + Send + Sync + 'static,
    ) -> Result<Self> {
        valid(version(target.0)? > version(current.0)? && current.1 != target.1)?;
        let home = home.canonicalize()?;
        let destination = home.join(".local/bin").join(agent.binary());
        require(classify(&destination) == Kind::Unknown)?;
        let dir = destination.parent().ok_or(Error::Denied)?.metadata()?;
        require(dir.uid() == nix::unistd::geteuid().as_raw() && dir.mode() & 0o022 == 0)?;
        let original = identity(&destination)?;
        let staged = staged.canonicalize()?;
        let candidate = identity(&staged)?;
        require(original.2 == current.1 && candidate.2 == target.1)?;
        Ok(Self {
            agent,
            destination,
            current: current.0.into(),
            original,
            directory: (dir.dev(), dir.ino()),
            staged,
            target: target.0.into(),
            candidate,
            probe: Box::new(probe),
        })
    }
    fn verify(&self, k: &Kernel) -> Result<()> {
        let dir = self
            .destination
            .parent()
            .ok_or(Error::Denied)?
            .symlink_metadata()?;
        require(
            (dir.dev(), dir.ino()) == self.directory
                && dir.uid() == nix::unistd::geteuid().as_raw()
                && dir.mode() & 0o022 == 0,
        )?;
        require(
            k.home()?.join(".local/bin").join(self.agent.binary()) == self.destination
                && self.original == identity(&self.destination)?
                && self.candidate == identity(&self.staged)?,
        )
    }
    fn pin(&self) -> Result<Sha256Hex> {
        Ok(Sha256Hex::new(
            core::sha256(
                json(&(
                    self.agent.binary(),
                    &self.current,
                    &self.target,
                    self.directory,
                    self.original,
                    self.candidate,
                ))?
                .as_bytes(),
            )
            .to_hex(),
        ))
    }
}

impl HostServices {
    pub fn with_update(mut self, release: UpdateRelease) -> Self {
        self.update_release = Some(release);
        self
    }
}

fn classify(path: &Path) -> Kind {
    let Ok(path) = path.canonicalize() else {
        return Kind::Unknown;
    };
    let has = |part: &str| path.iter().any(|p| p == part);
    if path
        .ancestors()
        .any(|p| p.extension().is_some_and(|s| s == "app"))
    {
        Kind::AppBundleReadOnly
    } else if has("nix") || has(".nix-profile") || has("mise") || has(".mise") || has("shims") {
        Kind::NixOrMiseReadOnly
    } else if has("node_modules") || has(".npm-global") || has(".nvm") {
        Kind::Npm
    } else if path.starts_with("/opt/homebrew") || has("Cellar") || has("Caskroom") {
        Kind::Homebrew
    } else {
        Kind::Unknown
    }
}

// The journal contains identities and a local UUID, never a path supplied by a client.
// A single installation can have at most one unresolved write across daemon epochs.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct BackendUpdateIntent {
    backend_id: BackendId,
    plan: Uuid,
    pin: Sha256Hex,
    agent: Agent,
    directory: (u64, u64),
    backup: (u64, u64),
    original: Identity,
    candidate: Identity,
}
record!(BackendUpdateIntent, BackendId, backend_id);

fn private_directory(path: &Path) -> Result<(u64, u64)> {
    let m = path.symlink_metadata()?;
    require(
        path.canonicalize()? == path
            && m.is_dir()
            && m.uid() == nix::unistd::geteuid().as_raw()
            && m.mode() & 0o022 == 0,
    )?;
    Ok((m.dev(), m.ino()))
}

impl BackendUpdateIntent {
    fn backup_name(&self) -> String {
        format!(".hexagon-update-{}", self.plan)
    }
    fn verify_backup(&self, dir: &Path) -> Result<()> {
        let backup = dir.join(self.backup_name());
        require(
            private_directory(dir)? == self.directory
                && private_directory(&backup)? == self.backup
                && identity(&backup.join("previous"))? == self.original,
        )
    }
    fn reason(&self, home: &Path) -> String {
        let dir = home.join(".local/bin");
        let dst = dir.join(self.agent.binary());
        if self.verify_backup(&dir).is_ok() {
            let state = if identity(&dst).is_ok_and(|id| id == self.candidate) {
                Some("unverified activation")
            } else if matches!(dst.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            {
                Some("missing installation")
            } else {
                None
            };
            if let Some(state) = state {
                return format!(
                    "Update outcome unknown ({state}). Review verified backup {}/previous.",
                    self.backup_name()
                );
            }
        }
        "Update outcome unknown (identity mismatch). Manual review required.".into()
    }
    fn receipt(&self, result: &str) -> Result<String> {
        Ok(core::sha256(json(&(self, result))?.as_bytes()).to_hex())
    }
}

// Reopening does not authorize moving any file or retrying an interrupted install.
// Clear a fence only when the exact original is back and no backup is in flight.
pub(super) fn recover(store: &Store) -> Result<()> {
    let pending = store.db.call(|db| BackendUpdateIntent::all(db))?;
    if pending.is_empty() {
        return Ok(());
    }
    let root = store.root.canonicalize()?;
    if !root.ends_with(".hexagon/v2/run") {
        return Ok(());
    }
    let dir = root
        .ancestors()
        .nth(3)
        .ok_or(Error::Denied)?
        .join(".local/bin");
    for intent in pending {
        if private_directory(&dir).ok() != Some(intent.directory)
            || identity(&dir.join(intent.agent.binary())).ok() != Some(intent.original)
            || !matches!(dir.join(intent.backup_name()).join("previous").symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        {
            continue;
        }
        store.db.write(move |db| {
            db.execute(
                "INSERT INTO wire_records VALUES('BackendUpdateRecovery',?,?)",
                [
                    intent.plan.to_string(),
                    json(&("OriginalVerified", intent.receipt("OriginalVerified")?))?,
                ],
            )?;
            BackendUpdateIntent::remove(db, &intent.backend_id)
        })?;
    }
    Ok(())
}

pub(super) fn check(k: &Kernel, filter: Option<BackendId>) -> Result<Vec<BackendUpdateInfo>> {
    let pending = k.store.db.call(|db| BackendUpdateIntent::all(db))?;
    let mut updates = vec![];
    for b in k.backends(false)? {
        if b.kind == BackendKind::DirectLlm
            || b.display_name.starts_with("Offline demo")
            || filter.as_ref().is_some_and(|id| id != &b.backend_id)
        {
            continue;
        }
        let resolved = match &b.orthogonal.installation {
            InstallationState::Available {
                resolved_path: Some(path),
                ..
            } => Some(PathBuf::from(path)),
            _ => None,
        };
        let (mut kind, mut status, mut installed_version) = match b.orthogonal.installation {
            InstallationState::Available {
                resolved_path: Some(path),
                version,
                ..
            } => {
                let kind = classify(Path::new(&path));
                let status = match kind {
                    Kind::Homebrew | Kind::Npm => Status::ExternalManaged,
                    Kind::AppBundleReadOnly | Kind::NixOrMiseReadOnly => Status::ManualOnly,
                    _ => Status::Unknown,
                };
                (kind, status, version)
            }
            InstallationState::Missing => (Kind::Unknown, Status::NotInstalled, None),
            InstallationState::Available { version, .. } => {
                (Kind::Unknown, Status::Unknown, version)
            }
            _ => (Kind::Unknown, Status::CheckFailed, None),
        };
        let mut latest_version = None;
        if let Some(r) = &k.host.update_release
            && r.agent.binary() == b.display_name
            && resolved.as_ref() == Some(&r.destination)
            && k.providers.route(&b.backend_id).is_none()
        {
            kind = Kind::Managed;
            if r.verify(k).is_ok() {
                installed_version = Some(r.current.clone());
                latest_version = Some(r.target.clone());
                status = Status::UpdateAvailable;
            } else if k.home()?.join(".local/bin").join(r.agent.binary()) == r.destination
                && identity(&r.destination).is_ok_and(|i| i.2 == r.candidate.2)
            {
                installed_version = Some(r.target.clone());
                latest_version = installed_version.clone();
                status = Status::UpToDate;
            } else {
                status = Status::CheckFailed;
            }
        }
        let mut recovery = None;
        if let Some(intent) = pending.iter().find(|i| {
            i.agent.binary() == b.display_name && k.providers.route(&b.backend_id).is_none()
        }) {
            kind = Kind::Managed;
            status = Status::CheckFailed;
            installed_version = None;
            latest_version = None;
            recovery = Some(intent.reason(&k.home()?));
        }
        let channel = match kind {
            Kind::Homebrew => "homebrew",
            Kind::Npm => "npm",
            Kind::Managed => "managed",
            Kind::AppBundleReadOnly => "app_bundle",
            Kind::NixOrMiseReadOnly => "nix_or_mise",
            Kind::Unknown => "unknown",
        };
        updates.push(BackendUpdateInfo {
            backend_id: b.backend_id,
            installed_version,
            channel: channel.into(),
            install_path_kind: kind,
            status,
            release_summary_lines: Vec::new(),
            checked_at_ms: now()?,
            reason: recovery.or_else(|| {
                latest_version.is_none().then(|| {
                    match kind {
                        Kind::Homebrew => "Manage updates in Homebrew.",
                        Kind::Npm => "Manage updates in npm.",
                        Kind::AppBundleReadOnly => "Use the application's signed updater.",
                        Kind::NixOrMiseReadOnly => "Manage updates in the original environment.",
                        _ => {
                            "No verified release available. Check the original installation source."
                        }
                    }
                    .to_owned()
                })
            }),
            latest_version,
        });
    }
    Ok(updates)
}

pub(super) struct Plan {
    owner: Uuid,
    epoch: SafeU64,
    until: Instant,
    data: BackendUpdatePlan,
    consumed: bool,
}
pub(in crate::transport::wire) fn update_plan(
    k: &Kernel,
    s: &Session,
    id: &BackendUpdatePlanId,
) -> Result<BackendUpdatePlan> {
    let owner = k.gate.application(s)?;
    let time = now()?;
    k.runtime_state
        .plans
        .lock()
        .map_err(|_| Error::Stopped)?
        .iter()
        .find(|p| {
            p.owner == owner
                && p.epoch == k.epoch
                && &p.data.plan_id == id
                && p.until > Instant::now()
                && p.data.expires_at_ms > time
        })
        .map(|p| p.data.clone())
        .ok_or(Error::Denied)
}
pub(in crate::transport::wire) fn approval_plan(
    k: &Kernel,
    s: &Session,
    id: &BackendUpdatePlanId,
) -> Result<BackendUpdatePlan> {
    let plan = update_plan(k, s, id)?;
    let release = k.host.update_release.as_ref().ok_or(Error::Denied)?;
    require(plan.runnable && plan.expected_pin == release.pin()?)?;
    require(
        k.runtime_state
            .plans
            .lock()
            .map_err(|_| Error::Stopped)?
            .iter()
            .any(|p| p.data == plan && !p.consumed),
    )?;
    release.verify(k)?;
    let backend = plan.backend_id.to_string();
    let name = release.agent.binary();
    require(k.store.db.call(move |db| {
        if BackendUpdateIntent::all(db)?
            .iter()
            .any(|i| i.agent.binary() == name)
        {
            return Ok(false);
        }
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM wire_drivers WHERE name=? AND id=?)",
            [name, &backend],
            |r| r.get(0),
        )?)
    })?)?;
    Ok(plan)
}
pub(super) fn prepare(k: &Kernel, s: &Session, backend_id: BackendId) -> Result<A> {
    let release = k.host.update_release.as_ref().ok_or(Error::Denied)?;
    let info = check(k, Some(backend_id.clone()))?
        .pop()
        .ok_or(Error::Denied)?;
    if info.status != Status::UpdateAvailable || info.install_path_kind != Kind::Managed {
        return Err(Error::Denied);
    }
    let plan = BackendUpdatePlan {
        plan_id: fresh().into(),
        backend_id,
        from_version: info.installed_version,
        target_version: release.target.clone(),
        channel: info.channel,
        install_path_kind: Kind::Managed,
        expected_pin: release.pin()?,
        display_command: format!(
            "Update managed {} {} to {}",
            release.agent.binary(),
            release.current,
            release.target
        ),
        rollback_hint: "Restore the previously verified executable".into(),
        runnable: true,
        expires_at_ms: now()?.checked_add(300_000).ok_or(Error::Invalid)?,
    };
    let mut plans = k.runtime_state.plans.lock().map_err(|_| Error::Stopped)?;
    plans.retain(|p| p.until > Instant::now());
    valid(plans.len() < 32)?;
    plans.push(Plan {
        owner: k.gate.application(s)?,
        epoch: k.epoch,
        until: Instant::now() + Duration::from_secs(300),
        data: plan.clone(),
        consumed: false,
    });
    Ok(A::BackendUpdatePrepared { plan })
}

fn progress(k: &Kernel, plan: &BackendUpdatePlan, stage: Stage) -> Result<()> {
    publish(k, plan, stage, None, false)
}

fn publish(
    k: &Kernel,
    plan: &BackendUpdatePlan,
    stage: Stage,
    intent: Option<BackendUpdateIntent>,
    unknown: bool,
) -> Result<()> {
    let plan_id = plan.plan_id.clone();
    let backend_id = plan.backend_id.clone();
    k.store.db.write(move |db| {
        let topic = StreamTopic::BackendUpdate {
            plan_id: plan_id.clone(),
        };
        let timestamp_ms = now()?;
        let done = matches!(stage, Stage::Completed | Stage::Failed | Stage::RolledBack);
        if let Some(intent) = intent {
            require(
                !BackendUpdateIntent::all(db)?
                    .iter()
                    .any(|i| i.agent == intent.agent),
            )?;
            intent.save(db)?;
        }
        let receipt = if matches!(stage, Stage::Completed | Stage::RolledBack) {
            let intent = BackendUpdateIntent::get(db, &backend_id)?;
            require(intent.plan.to_string() == plan_id.as_str())?;
            BackendUpdateIntent::remove(db, &backend_id)?;
            Some(intent.receipt(if stage == Stage::Completed {
                "Completed"
            } else {
                "RolledBack"
            })?)
        } else {
            None
        };
        let error = if unknown {
            Some(ProtocolError::new(
                ErrorCode::UnknownSideEffectInFlight,
                "Update outcome unknown. Manual review required.",
            ))
        } else {
            matches!(stage, Stage::Failed | Stage::RolledBack)
                .then(|| ProtocolError::new(ErrorCode::BackendUnavailable, "Backend update failed"))
        };
        db.execute(
            "INSERT INTO wire_records VALUES('BackendUpdate',?,?)
             ON CONFLICT(kind,id) DO UPDATE SET body=excluded.body",
            [
                plan_id.as_str(),
                &json(&(&backend_id, stage, timestamp_ms, receipt, unknown))?,
            ],
        )?;
        streams::emit(db, &topic, |seq| StreamPayload::BackendUpdateProgress {
            event: BackendUpdateProgressEvent {
                plan_id,
                backend_id,
                stage,
                seq,
                done,
                error,
                timestamp_ms,
                log_lines: vec![format!("{stage:?}")],
            },
        })?;
        Ok(())
    })?;
    k.changes.notify();
    Ok(())
}

pub(super) fn confirm(
    k: &Kernel,
    s: &Session,
    id: BackendUpdatePlanId,
    pin: Sha256Hex,
    receipt: ApprovalReceiptId,
) -> Result<A> {
    let plan = approval_plan(k, s, &id)?;
    k.approve_update(s, &receipt, &plan, &pin)?;
    let r = k.host.update_release.as_ref().ok_or(Error::Denied)?;
    require(plan.runnable && pin == plan.expected_pin && pin == r.pin()?)?;
    let _admission = k
        .store
        .scm
        .admission
        .try_write()
        .map_err(|_| Error::Denied)?;
    let _guard = k.native.barrier.try_write().map_err(|_| Error::Denied)?;
    {
        let mut plans = k.runtime_state.plans.lock().map_err(|_| Error::Stopped)?;
        let p = plans
            .iter_mut()
            .find(|p| p.data == plan && !p.consumed)
            .ok_or(Error::Denied)?;
        p.consumed = true;
    }
    let started_at_ms = now()?;
    let mut pending = None;
    let mut rolled_back = false;
    let result = (|| {
        progress(k, &plan, Stage::Preflight)?;
        r.verify(k)?;
        progress(k, &plan, Stage::Draining)?;
        require(
            k.runtime_state
                .power
                .lock()
                .map_err(|_| Error::Stopped)?
                .turns
                .is_empty(),
        )?;
        let dir = r.destination.parent().ok_or(Error::Denied)?;
        let plan_uuid = Uuid::try_parse(plan.plan_id.as_str()).map_err(|_| Error::Invalid)?;
        let backup = tempfile::Builder::new()
            .prefix(&format!(".hexagon-update-{plan_uuid}"))
            .rand_bytes(0)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(dir)?;
        let mut staged = tempfile::Builder::new()
            .prefix("candidate")
            .rand_bytes(0)
            .tempfile_in(backup.path())?;
        std::io::copy(&mut File::open(&r.staged)?, &mut staged)?;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o700))?;
        staged.as_file().sync_all()?;
        progress(k, &plan, Stage::Verifying)?;
        let candidate = identity(staged.path())?;
        require(candidate.2 == r.candidate.2)?;
        let old = backup.path().join("previous");
        let intent = BackendUpdateIntent {
            backend_id: plan.backend_id.clone(),
            plan: plan_uuid,
            pin: plan.expected_pin.clone(),
            agent: r.agent,
            directory: r.directory,
            backup: private_directory(backup.path())?,
            original: r.original,
            candidate,
        };
        let bin_dir = File::open(dir)?;
        let backup_dir = File::open(backup.path())?;
        let sync_dirs = || -> Result<()> {
            backup_dir.sync_all()?;
            bin_dir.sync_all()?;
            Ok(())
        };
        sync_dirs()?;
        publish(k, &plan, Stage::Installing, Some(intent.clone()), false)?;
        pending = Some(Stage::Installing);
        r.verify(k)?;
        require(
            private_directory(backup.path())? == intent.backup
                && matches!(old.symlink_metadata(), Err(e) if e.kind()==std::io::ErrorKind::NotFound),
        )?;
        k.gate.application(s)?;
        // Disable recursive cleanup before the first change to the installed file.
        let backup = backup.keep();
        fs::rename(&r.destination, &old)?;
        let activated = (|| {
            sync_dirs()?;
            intent.verify_backup(dir)?;
            staged
                .persist_noclobber(&r.destination)
                .map_err(|e| e.error)?;
            sync_dirs()?;
            pending = Some(Stage::Reprobing);
            progress(k, &plan, Stage::Reprobing)?;
            require(identity(&r.destination)? == candidate)?;
            let (version, protocol) =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    (r.probe)(&r.destination)
                }))
                .map_err(|_| Error::Stopped)??;
            let expected = match r.agent {
                Agent::Agy | Agent::OpenCode | Agent::Devin => Protocol::Acp,
                _ => Protocol::Cli,
            };
            require(
                version == r.target
                    && protocol == expected
                    && identity(&r.destination)? == candidate,
            )?;
            *k.backends.lock().map_err(|_| Error::Stopped)? = Default::default();
            intent.verify_backup(dir)?;
            progress(k, &plan, Stage::Completed)
        })();
        if let Err(e) = activated {
            intent.verify_backup(dir)?;
            match r.destination.symlink_metadata() {
                Ok(m) if (m.dev(), m.ino()) == (candidate.0, candidate.1) => {
                    require(identity(&r.destination)? == candidate)?;
                    fs::remove_file(&r.destination)?
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                _ => return Err(Error::OutcomeUnknown),
            }
            fs::hard_link(&old, &r.destination).map_err(|_| Error::OutcomeUnknown)?;
            bin_dir.sync_all()?;
            fs::remove_file(&old)?;
            sync_dirs()?;
            require(identity(&r.destination)? == r.original)?;
            *k.backends.lock().map_err(|_| Error::Stopped)? = Default::default();
            rolled_back = true;
            let _ = fs::remove_dir(&backup);
            return Err(e);
        }
        if intent.verify_backup(dir).is_ok() && fs::remove_file(old).is_ok() {
            let _ = fs::remove_dir(backup);
        }
        Ok(())
    })();
    if let Err(error) = result {
        if !rolled_back && let Some(stage) = pending {
            // The durable intent remains authoritative even if appending the warning fails.
            let _ = publish(k, &plan, stage, None, true);
            return Err(Error::OutcomeUnknown);
        }
        progress(
            k,
            &plan,
            if rolled_back {
                Stage::RolledBack
            } else {
                Stage::Failed
            },
        )?;
        return Err(error);
    }
    Ok(A::BackendUpdateConfirmed {
        plan_id: id,
        backend_id: plan.backend_id,
        started_at_ms,
    })
}
