use super::{GIT, SYNCS};
use crate::{Error, Result, scm::ShadowCheckpointStore};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
};

fn stamp(path: &std::path::Path) -> Result<(Vec<u8>, u64, u32)> {
    let meta = path.metadata()?;
    Ok((fs::read(path)?, meta.ino(), meta.mode()))
}

#[test]
fn inv_fix10_preflight_before_any_rollback() -> Result<()> {
    let home = tempfile::tempdir()?;
    let repo = tempfile::tempdir()?;
    let file = repo.path().join("test");
    fs::write(&file, "a\n")?;
    let store = ShadowCheckpointStore::open(home.path(), repo.path())?;
    let pre = store.capture_pre_turn()?;
    fs::write(&file, "b\n")?;
    store.capture_post_turn("edit", &pre)?;
    let latest = store.git_dir().join("refs/hex/latest");
    let turn = store.git_dir().join("refs/hex/turns/edit");
    let link = home.path().join("alias");
    fs::hard_link(&latest, &link)?;
    let before = (stamp(&file)?, stamp(&latest)?, stamp(&turn)?);
    let diff = store.diff_turn("edit");
    assert!(matches!(
        store.update_turn_post_file("edit", "test", b"a\n"),
        Err(Error::Denied)
    ));
    assert!(matches!(
        store.revert_turn_checkpoint("edit"),
        Err(Error::Denied)
    ));
    assert_eq!(before, (stamp(&file)?, stamp(&latest)?, stamp(&turn)?));
    assert!(matches!(diff, Err(Error::Denied)));
    fs::remove_file(&link)?;
    for name in ["packed-refs", "refs/hex/turns"] {
        let path = store.git_dir().join(name);
        if path.exists() {
            fs::rename(&path, &link)?;
        }
        symlink(&link, &path)?;
        assert!(matches!(store.capture_pre_turn(), Err(Error::Denied)));
        assert!(matches!(store.has_turn("edit"), Err(Error::Denied)));
        fs::remove_file(&path)?;
        if link.exists() {
            fs::rename(&link, &path)?;
        }
        assert_eq!(before, (stamp(&file)?, stamp(&latest)?, stamp(&turn)?));
    }
    assert!(store.maintain_gc(true)?);
    assert_eq!(store.revert_turn_checkpoint("edit")?, ["test"]);
    assert_eq!(fs::read(&file)?, b"a\n");
    assert_eq!(store.capture_pre_turn()?.commit_oid, pre.commit_oid);
    Ok(())
}

#[test]
fn inv_fix10_missing_objects() -> Result<()> {
    damaged_objects(false)
}

#[test]
fn inv_fix10_overwritten_objects() -> Result<()> {
    damaged_objects(true)
}

fn damaged_objects(overwrite: bool) -> Result<()> {
    let home = tempfile::tempdir()?;
    let repo = tempfile::tempdir()?;
    let file = repo.path().join("a");
    fs::write(&file, "a")?;
    let store = ShadowCheckpointStore::open(home.path(), repo.path())?;
    let pre = store.capture_pre_turn()?;
    let latest = store.git_dir().join("refs/hex/latest");
    let before = (stamp(&file)?, stamp(&latest)?);
    for oid in [&pre.commit_oid, &pre.tree_oid] {
        assert!(store.capture_pre_turn()?.reused);
        let obj = store
            .git_dir()
            .join("objects")
            .join(&oid[..2])
            .join(&oid[2..]);
        let (bytes, _, mode) = stamp(&obj)?;
        if overwrite {
            let mut changed = bytes.clone();
            changed[2] ^= 1;
            fs::set_permissions(&obj, fs::Permissions::from_mode(0o600))?;
            fs::write(&obj, changed)?;
            fs::set_permissions(&obj, fs::Permissions::from_mode(mode))?;
        } else {
            fs::remove_file(&obj)?;
        }
        GIT.set(0);
        SYNCS.set(0);
        assert!(matches!(store.capture_pre_turn(), Err(Error::Denied)));
        assert_eq!((GIT.get(), SYNCS.get()), (0, 0));
        assert_eq!(before, (stamp(&file)?, stamp(&latest)?));
        if overwrite {
            fs::remove_file(&obj)?;
        }
        fs::write(&obj, bytes)?;
        fs::set_permissions(&obj, fs::Permissions::from_mode(mode))?;
        assert_eq!(store.capture_pre_turn()?.commit_oid, pre.commit_oid);
        assert!(GIT.get() > 0);
    }
    fs::write(&file, "b")?;
    assert!(store.capture_post_turn("edit", &pre)?.changed);
    assert_eq!(store.revert_turn_checkpoint("edit")?, ["a"]);
    assert_eq!(fs::read(&file)?, b"a");
    Ok(())
}
