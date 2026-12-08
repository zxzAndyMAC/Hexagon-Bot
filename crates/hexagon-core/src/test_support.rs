//! Shared test-only fixtures that must not depend on the caller's process
//! environment.

/// GATE-18 / owner ruling on R04 (2026-12-07): Trash behavior is
/// volume-dependent, so probes for the real Trash must create their targets on
/// the system volume even when a build job points TMPDIR at another volume.
/// On the wrong volume host_fs_trash is correctly fail-closed by SYSTEM_ROOTS
/// and the test would prove the wrong world. `/private/tmp` is the canonical
/// system-volume temporary location on macOS; do not replace this with the
/// inherited process TMPDIR.
#[cfg(target_os = "macos")]
pub(crate) fn system_volume_tempdir() -> tempfile::TempDir {
    tempfile::tempdir_in("/private/tmp").expect("system-volume temporary directory")
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn system_volume_tempdir() -> tempfile::TempDir {
    tempfile::tempdir().expect("temporary directory")
}
