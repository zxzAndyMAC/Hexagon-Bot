use super::*;
use std::fs;

#[test]
fn inv_v414_sec5_drift_keeps_replacement_and_modified_original() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().canonicalize()?;
    let path = dir.join("item");
    fs::write(&path, "original")?;
    let saved = path.metadata()?;
    fs::rename(&path, dir.join("other"))?;
    fs::write(&path, "replaced")?;
    assert!(cleanup(&dir, "item", &saved).is_err());
    assert_eq!(fs::read(&path)?, b"replaced");
    fs::write(dir.join("other"), "additional edits")?;
    assert!(cleanup(&dir, "other", &saved).is_err());
    assert_eq!(fs::read(dir.join("other"))?, b"additional edits");
    Ok(())
}
