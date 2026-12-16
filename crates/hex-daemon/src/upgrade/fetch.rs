//! Bounded streaming download, progress throttling, cancellation, and staging
//! for D21 one-click Ed25519 hot upgrades.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hex_agent::live::{TransferError, TransferPolicy, TurnCancel, fetch_manifest_bytes_blocking};
use hex_protocol::{
    AppUpdateAvailability, Sha256Hex, UpgradeRollbackReason, UpgradeStatusSnapshot,
};

pub use super::verify::AppUpdateHostConfig;
pub(crate) use super::verify::RuntimeOverlay;
use super::verify::{
    StageErr, build_availability, decode_hex_fixed, download_verified_tmp, encode_hex_lower,
    resolve_config, valid_target_version, verify_eligible_manifest, verify_signed_manifest,
};
use crate::{Error, Result, store::Store};

const PROGRESS_THROTTLE: Duration = Duration::from_millis(150);
const STAGING_DIR_NAME: &str = "upgrade-staging";
type Notify = dyn Fn() + Send + Sync;

#[derive(Default)]
struct State {
    overlay: Option<RuntimeOverlay>,
    cancel: Option<TurnCancel>,
    in_flight: bool,
    job_id: u64,
}

#[derive(Clone, Default)]
pub(crate) struct AppUpdateManager(Arc<Mutex<State>>);

struct DownloadJob {
    job_id: u64,
    run_dir: PathBuf,
    target_version: String,
    expected_sha256: Sha256Hex,
    cfg: (String, [u8; 32], TransferPolicy, String),
    started_at_ms: u64,
    cancel: TurnCancel,
}

impl AppUpdateManager {
    pub(crate) fn overlay(&self) -> Option<RuntimeOverlay> {
        self.0.lock().ok().and_then(|s| s.overlay.clone())
    }

    pub(crate) fn clear_overlay(&self) {
        if let Ok(mut s) = self.0.lock() {
            s.overlay = None;
        }
    }

    fn is_current(&self, job_id: u64, cancel: &TurnCancel) -> bool {
        !cancel.is_cancelled() && self.0.lock().ok().is_some_and(|s| s.job_id == job_id)
    }

    fn finish(&self, job_id: Option<u64>, overlay: Option<RuntimeOverlay>, notify: &Notify) {
        let ok = self.0.lock().ok().is_some_and(|mut s| {
            if job_id.is_some_and(|id| s.job_id != id) {
                return false;
            }
            (s.in_flight, s.cancel, s.overlay) = (false, None, overlay);
            true
        });
        if ok {
            notify();
        }
    }

    fn last_rolled_back(&self, run_dir: &Path) -> Option<String> {
        super::last_rolled_back_version(run_dir).or_else(|| {
            self.0.lock().ok().and_then(|s| match &s.overlay {
                Some(RuntimeOverlay::RolledBack {
                    failed_target_ver, ..
                }) => Some(failed_target_ver.clone()),
                _ => None,
            })
        })
    }

    pub(crate) fn check_update(
        &self,
        run_dir: &Path,
        cfg: Option<&AppUpdateHostConfig>,
    ) -> Result<AppUpdateAvailability> {
        let (url, pk, policy, current_ver) = resolve_config(cfg)?;
        let raw = fetch_manifest_bytes_blocking(&policy, &url, &TurnCancel::default())
            .map_err(|_| Error::Exhausted)?;
        let m = verify_signed_manifest(&raw, &pk, &url).inspect_err(|e| {
            if matches!(e, Error::Denied) {
                let ov = RuntimeOverlay::rolled_back(
                    "unknown".into(),
                    UpgradeRollbackReason::SignatureInvalid,
                );
                self.finish(None, Some(ov), &|| {});
            }
        })?;
        let last_rb = self.last_rolled_back(run_dir);
        build_availability(current_ver, m, last_rb.as_deref())
    }

    pub(crate) fn start_download(
        &self,
        run_dir: PathBuf,
        target_version: String,
        expected_sha256: Sha256Hex,
        cfg: Option<AppUpdateHostConfig>,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<String> {
        valid_target_version(&target_version)?;
        let hex = encode_hex_lower(&decode_hex_fixed::<32>(expected_sha256.as_str())?);
        let expected_sha256 = Sha256Hex::new(hex);
        let cfg = resolve_config(cfg.as_ref())?;
        let started_at_ms = super::now()?;
        let cancel = TurnCancel::default();
        let job_id = {
            let mut s = self.0.lock().map_err(|_| Error::Stopped)?;
            if s.in_flight {
                return Err(Error::Stale);
            }
            s.job_id = s.job_id.wrapping_add(1);
            s.in_flight = true;
            s.cancel = Some(cancel.clone());
            s.overlay = Some(RuntimeOverlay::downloading(
                &target_version,
                started_at_ms,
                0,
                None,
                started_at_ms,
            ));
            s.job_id
        };
        notify();
        let job = DownloadJob {
            job_id,
            run_dir,
            target_version: target_version.clone(),
            expected_sha256,
            cfg,
            started_at_ms,
            cancel,
        };
        let mgr = self.clone();
        std::thread::Builder::new()
            .name("app-update-fetch".into())
            .spawn(move || mgr.run_job(job, &*notify))?;
        Ok(target_version)
    }

    fn run_job(&self, j: DownloadJob, notify: &Notify) {
        match self.stage_archive(&j, notify) {
            Ok(()) => notify(),
            Err(StageErr::Cancelled) => self.finish(Some(j.job_id), None, notify),
            Err(err) => {
                let r = match err {
                    StageErr::Signature => UpgradeRollbackReason::SignatureInvalid,
                    StageErr::Digest => UpgradeRollbackReason::DigestMismatch,
                    StageErr::Failed(d) => UpgradeRollbackReason::TrialFailed { detail: d.into() },
                    StageErr::Cancelled => return,
                };
                self.finish(
                    Some(j.job_id),
                    Some(RuntimeOverlay::rolled_back(j.target_version, r)),
                    notify,
                );
            }
        }
    }

    fn stage_archive(&self, j: &DownloadJob, notify: &Notify) -> std::result::Result<(), StageErr> {
        let (url, pk, policy, current_ver) = (&j.cfg.0, &j.cfg.1, &j.cfg.2, &j.cfg.3);
        let ver = j.target_version.as_str();
        let raw = fetch_manifest_bytes_blocking(policy, url, &j.cancel).map_err(|e| {
            if matches!(e, TransferError::Cancelled) || !self.is_current(j.job_id, &j.cancel) {
                StageErr::Cancelled
            } else {
                StageErr::Failed("manifest fetch failed")
            }
        })?;
        let rb = self.last_rolled_back(&j.run_dir);
        let m = verify_eligible_manifest(
            &raw,
            pk,
            url,
            current_ver,
            ver,
            &j.expected_sha256,
            rb.as_deref(),
        )?;
        let staging = j.run_dir.join(STAGING_DIR_NAME);
        super::private(&staging).map_err(|_| StageErr::Failed("staging unavailable"))?;
        let (tmp, work) = (
            staging.join(format!("{ver}.{}.tmp", j.job_id)),
            staging.join(format!("extract-{}", j.job_id)),
        );
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_dir_all(&work);
        let mut last_emit = Instant::now() - PROGRESS_THROTTLE;
        download_verified_tmp(
            policy,
            &m.payload_url,
            m.payload_bytes,
            j.expected_sha256.as_str(),
            &tmp,
            &j.cancel,
            |done| {
                if !self.is_current(j.job_id, &j.cancel) {
                    return false;
                }
                if last_emit.elapsed() >= PROGRESS_THROTTLE {
                    last_emit = Instant::now();
                    let ts = super::now().unwrap_or(j.started_at_ms);
                    let ov = RuntimeOverlay::downloading(
                        ver,
                        j.started_at_ms,
                        done,
                        Some(m.payload_bytes),
                        ts,
                    );
                    if self.0.lock().ok().is_some_and(|mut s| {
                        let ok = s.job_id == j.job_id && !j.cancel.is_cancelled();
                        if ok {
                            s.overlay = Some(ov);
                        }
                        ok
                    }) {
                        notify();
                    }
                }
                true
            },
        )?;
        if !self.is_current(j.job_id, &j.cancel) {
            let _ = fs::remove_file(&tmp);
            return Err(StageErr::Cancelled);
        }
        let extracted = super::extract::extract_tar_zst_app_bundle(&tmp, &work);
        let _ = fs::remove_file(&tmp);
        if extracted.is_err() {
            let _ = fs::remove_dir_all(&work);
            return Err(StageErr::Digest);
        }
        let ver_dir = staging.join(ver);
        let promoted = self.0.lock().ok().is_some_and(|mut s| {
            if s.job_id != j.job_id || j.cancel.is_cancelled() {
                return false;
            }
            let _ = fs::remove_dir_all(&ver_dir);
            if fs::rename(&work, &ver_dir).is_err() {
                return false;
            }
            (s.in_flight, s.cancel) = (false, None);
            s.overlay = Some(RuntimeOverlay::StagedVerified {
                target_version: j.target_version.clone(),
                binary_digest: j.expected_sha256.clone(),
                total_bytes: m.payload_bytes,
                updated_at_ms: super::now().unwrap_or(j.started_at_ms),
            });
            true
        });
        if !promoted {
            let _ = fs::remove_dir_all(&work);
            return Err(if self.is_current(j.job_id, &j.cancel) {
                StageErr::Digest
            } else {
                StageErr::Cancelled
            });
        }
        Ok(())
    }

    pub(crate) fn cancel_download(
        &self,
        store: &Store,
        cur: Option<&str>,
        notify: &Notify,
    ) -> Result<UpgradeStatusSnapshot> {
        let target = {
            let mut s = self.0.lock().map_err(|_| Error::Stopped)?;
            let old_id = s.job_id;
            s.job_id = s.job_id.wrapping_add(1);
            if let Some(c) = s.cancel.take() {
                c.cancel();
            }
            s.in_flight = false;
            match s.overlay.take() {
                Some(RuntimeOverlay::Downloading { target_version, .. }) => {
                    Some((target_version, old_id))
                }
                _ => None,
            }
        };
        if let Some((ver, old_id)) = target {
            let staging = store.root.join(STAGING_DIR_NAME);
            if super::private(&staging).is_ok() {
                let _ = fs::remove_file(staging.join(format!("{ver}.{old_id}.tmp")));
                let _ = fs::remove_dir_all(staging.join(format!("extract-{old_id}")));
            }
        }
        notify();
        super::status_with_runtime(store, None, cur)
    }
}
