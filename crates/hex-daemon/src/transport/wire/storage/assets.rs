//! Read-only asset reference scanning and safe orphan asset reclamation helpers.

use super::{Stat, list_names, lstat, open_dir, walk_sub};
use crate::transport::wire::*;
use nix::unistd::{UnlinkatFlags, geteuid, unlinkat};
use std::{collections::HashSet, fs::File, time::Instant};

fn collect_tokens(v: &serde_json::Value, out: &mut HashSet<String>) {
    match v {
        serde_json::Value::String(s)
            if !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_whitespace) =>
        {
            out.insert(s.clone());
            if let Some(tail) = s.rsplit('/').next()
                && !tail.is_empty()
            {
                out.insert(tail.to_owned());
            }
        }
        serde_json::Value::Array(xs) => xs.iter().for_each(|x| collect_tokens(x, out)),
        serde_json::Value::Object(m) => m.values().for_each(|x| collect_tokens(x, out)),
        _ => {}
    }
}

fn referenced_asset_tokens(db: &Connection) -> Result<HashSet<String>> {
    let mut stmt = db.prepare(
        "SELECT attachments_json FROM session_drafts
         UNION ALL SELECT body FROM wire_timeline
         UNION ALL SELECT body FROM wire_records WHERE kind IN ('Bot','Group','Connector')",
    )?;
    let mut rows = stmt.query([])?;
    let mut refs = HashSet::new();
    while let Some(r) = rows.next()? {
        if let Ok(raw) = r.get::<_, String>(0)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        {
            collect_tokens(&val, &mut refs);
        }
    }
    Ok(refs)
}

fn is_referenced_asset(name: &str, refs: &HashSet<String>) -> bool {
    if refs.contains(name) {
        return true;
    }
    name.split_once('.').is_some_and(|(stem, _)| {
        stem.len() == 64 && stem.bytes().all(|b| b.is_ascii_hexdigit()) && refs.contains(stem)
    })
}

pub(super) fn walk_managed_assets(root: &File) -> Stat {
    let mut acc = Stat::default();
    for d in ["staging", "attachments", "previews", "avatars"] {
        acc.add(walk_sub(root, d, None, None).0);
    }
    acc
}

pub(super) fn orphan_assets(k: &Kernel, root: &File, delete: bool) -> Result<Stat> {
    let mut acc = Stat::default();
    if delete {
        let before = walk_managed_assets(root);
        let _ = k.assets.sweep_expired(Instant::now());
        let assets = k.assets.clone();
        k.store.db.write(move |db| {
            for _ in 0..16 {
                let r = drafts::gc_orphan_blobs(db, &assets)?;
                if r.inspected < drafts::MAX_GC_BATCH {
                    break;
                }
            }
            Ok(())
        })?;
        let after = walk_managed_assets(root);
        acc.add(Stat(
            before.0.saturating_sub(after.0),
            before.1.saturating_sub(after.1),
        ));
    }
    let refs = k.store.db.call(|db| referenced_asset_tokens(db))?;
    let uid = geteuid().as_raw();
    if let Some(dir) = open_dir(root, "avatars") {
        for name in list_names(&dir) {
            if refs.contains(&name)
                || name.bytes().any(|b| b.is_ascii_uppercase())
                || name.parse::<hex_core::ContentDigest>().is_err()
            {
                continue;
            }
            if let Some((nix::sys::stat::SFlag::S_IFREG, bytes, owner, 1, _)) = lstat(&dir, &name)
                && owner == uid
                && (!delete || settings::avatars::reclaim_avatar(k, name.into())?)
            {
                acc.add(Stat(bytes, 1));
            }
        }
    }
    let Some(dir) = open_dir(root, "assets") else {
        return Ok(acc);
    };
    for name in list_names(&dir) {
        let Some((nix::sys::stat::SFlag::S_IFREG, bytes, fuid, nlink, _)) = lstat(&dir, &name)
        else {
            continue;
        };
        if !is_referenced_asset(&name, &refs) {
            let can_rm = fuid == uid && nlink == 1;
            if !delete
                || (can_rm && unlinkat(&dir, name.as_str(), UnlinkatFlags::NoRemoveDir).is_ok())
            {
                acc.add(Stat(bytes, 1));
            }
        }
    }
    Ok(acc)
}
