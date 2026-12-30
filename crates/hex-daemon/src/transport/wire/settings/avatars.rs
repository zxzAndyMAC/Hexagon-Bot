use super::*;
use crate::assets::{AssetStore, MediaKind};
use crate::store::actor::Actor;
use std::{cell::RefCell, collections::HashMap, sync::Arc};

// A hash locates one candidate, never authority. Legacy and duplicate references
// still work if the candidate disappears.
#[derive(serde::Serialize, serde::Deserialize)]
struct PreviewLocation {
    hash: Sha256Hex,
    session: SessionId,
    seq: SafeU64,
}
record!(PreviewLocation, Sha256Hex, hash);

pub(in crate::transport::wire) fn index_previews(
    db: &Connection,
    entry: &TimelineEntry,
) -> Result<()> {
    let TimelineEntryKind::UserMessage { attachments, .. } = &entry.kind else {
        return Ok(());
    };
    for attachment in attachments {
        if let MessageAttachment::StagedAsset {
            preview_hash: Some(hash),
            ..
        } = attachment
        {
            PreviewLocation {
                hash: hash.clone(),
                session: entry.session_id.clone(),
                seq: entry.seq,
            }
            .save(db)?;
        }
    }
    Ok(())
}

fn avatar_referenced(db: &Connection, hash: &Sha256Hex) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM wire_records WHERE kind IN ('Bot','Group')
                AND json_extract(body,'$.avatar.hash')=?1
            UNION ALL SELECT 1 FROM wire_records WHERE kind='Connector'
                AND json_extract(body,'$.view.kind')='github'
                AND json_extract(body,'$.view.status')='connected'
                AND json_extract(body,'$.view.avatar_hash')=?1)",
        [hash.as_str()],
        |r| r.get(0),
    )?)
}

// The single writer serializes pin changes, committed reference checks and unlink.
// No borrow or SQL transaction spans file publication or a wait for the writer.
thread_local! {
    static PUBLISHING: RefCell<HashMap<Sha256Hex, usize>> = RefCell::new(HashMap::new());
}

fn track(writer: Actor, assets: Arc<AssetStore>) -> Result<impl Drop> {
    AssetStore::track_avatar(move |store, hash| {
        require(std::ptr::eq(store, assets.as_ref()))?;
        let key = hash.clone();
        writer.call(move |_| {
            PUBLISHING.with_borrow_mut(|pins| *pins.entry(key).or_default() += 1);
            Ok(())
        })?;
        Ok(Box::new(move || {
            // Runs on the command worker, after commit or rollback, including early errors.
            let _ = writer.call(move |db| {
                PUBLISHING.with_borrow_mut(|pins| {
                    let count = pins.get_mut(&hash).ok_or(Error::Stale)?;
                    *count -= 1;
                    if *count == 0 {
                        pins.remove(&hash);
                    }
                    Ok::<_, Error>(())
                })?;
                reclaim(db, &assets, &hash)
            });
        }))
    })
}

pub(in crate::transport::wire) fn publication(k: &Kernel) -> Result<impl Drop> {
    track(k.store.db.clone(), k.assets.clone())
}

fn reclaim(db: &Connection, assets: &AssetStore, hash: &Sha256Hex) -> Result<bool> {
    if PUBLISHING.with_borrow(|pins| pins.contains_key(hash)) || avatar_referenced(db, hash)? {
        return Ok(false);
    }
    assets.unlink_avatar(hash)
}

pub(in crate::transport::wire) fn reclaim_avatar(k: &Kernel, hash: Sha256Hex) -> Result<bool> {
    let assets = k.assets.clone();
    k.store.db.call(move |db| reclaim(db, &assets, &hash))
}

fn referenced(db: &Connection, kind: MediaKind, hash: &Sha256Hex) -> Result<()> {
    let sql = match kind {
        MediaKind::Avatar => {
            return if avatar_referenced(db, hash)? {
                Ok(())
            } else {
                Err(Error::Denied)
            };
        }
        MediaKind::AttachmentPreview => {
            "WITH refs AS NOT MATERIALIZED (
            SELECT t.session,t.seq FROM wire_timeline t
            JOIN wire_records s ON s.kind='SessionSummary' AND s.id=t.session
            JOIN json_each(t.body,'$.kind.attachments') a
            WHERE json_extract(t.body,'$.kind.kind')='user_message'
            AND json_extract(a.value,'$.kind')='staged_asset'
            AND json_extract(a.value,'$.preview_hash')=?1
        ) SELECT coalesce((
            SELECT 1 FROM wire_records p CROSS JOIN refs r
            WHERE p.kind='PreviewLocation' AND p.id=?1
            AND r.session=json_extract(p.body,'$.session') AND r.seq=json_extract(p.body,'$.seq')
            LIMIT 1
        ), EXISTS(SELECT 1 FROM refs))"
        }
    };
    if !db.query_row(sql, [hash.as_str()], |r| r.get::<_, bool>(0))? {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(in crate::transport::wire) fn read(k: &Kernel, q: Q) -> Result<R> {
    let (kind, hash, offset, max_bytes) = match q {
        Q::ReadAttachmentPreview {
            preview_hash,
            offset,
            max_bytes,
        } => (
            MediaKind::AttachmentPreview,
            preview_hash,
            offset,
            max_bytes,
        ),
        Q::ReadAvatar {
            avatar_hash,
            offset,
            max_bytes,
        } => (MediaKind::Avatar, avatar_hash, offset, max_bytes),
        _ => return Err(Error::Invalid),
    };
    valid((1..=MAX_MEDIA_CHUNK_BYTES).contains(&max_bytes.get()))?;
    valid(
        hash.as_str().len() == 64
            && hash
                .as_str()
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
    )?;
    let requested = hash.clone();
    k.store
        .db
        .call(move |db| referenced(db, kind, &requested))?;
    let result = k.assets.read_chunk(kind, &hash, offset, max_bytes)?;
    k.store.db.call(move |db| referenced(db, kind, &hash))?;
    Ok(result)
}

#[derive(Clone, PartialEq)]
pub(in crate::transport::wire) struct Subject {
    pub name: String,
    pub duty: String,
    revision: SafeU64,
    avatar: Option<AvatarSpec>,
}
pub(in crate::transport::wire) fn subject(
    db: &Connection,
    target: &AvatarTarget,
) -> Result<Subject> {
    Ok(match target {
        AvatarTarget::Bot { bot_id } => {
            let b = Bot::get(db, bot_id)?;
            Subject {
                name: b.display_name,
                duty: b.soul.markdown,
                revision: b.updated_at_ms,
                avatar: b.avatar,
            }
        }
        AvatarTarget::Group { group_id } => {
            let g = Group::get(db, group_id)?;
            Subject {
                name: g.display_name,
                duty: "Collaborative team".into(),
                revision: g.updated_at_ms,
                avatar: g.avatar,
            }
        }
    })
}

pub(in crate::transport::wire) fn replace(
    db: &Connection,
    target: AvatarTarget,
    avatar: Option<AvatarSpec>,
) -> Result<A> {
    let ts = now()?;
    let owner = match &target {
        AvatarTarget::Bot { bot_id } => {
            let mut b = Bot::get(db, bot_id)?;
            b.updated_at_ms = ts.max(b.updated_at_ms.checked_add(1).ok_or(Error::Invalid)?);
            b.avatar = avatar.clone();
            b.save(db)?;
            SessionTarget::DirectBot { bot_id: b.bot_id }
        }
        AvatarTarget::Group { group_id } => {
            let mut g = Group::get(db, group_id)?;
            g.updated_at_ms = ts.max(g.updated_at_ms.checked_add(1).ok_or(Error::Invalid)?);
            g.avatar = avatar.clone();
            g.save(db)?;
            SessionTarget::GroupChat {
                group_id: g.group_id,
            }
        }
    };
    for mut s in SessionSummary::all(db)? {
        if s.target == owner {
            s.avatar_hash = avatar.as_ref().map(|a| a.hash.clone());
            s.save(db)?;
        }
    }
    Ok(match avatar {
        Some(avatar) => A::AvatarUpdated { target, avatar },
        None => A::AvatarDeleted { target },
    })
}

pub(in crate::transport::wire) fn upload(
    k: &Kernel,
    s: &Session,
    target: AvatarTarget,
    token: AttachmentToken,
    crop: Option<AvatarCrop>,
) -> Result<A> {
    let requested = target.clone();
    let before = k.store.db.call(move |db| subject(db, &requested))?;
    let _publication = publication(k)?;
    let avatar = k
        .assets
        .upload_avatar(k.media_owner(s)?, &token, crop, now()?)?;
    let result = k.store.db.write(move |db| {
        require(before == subject(db, &target)?)?;
        replace(db, target, Some(avatar))
    })?;
    k.changes.notify();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_publisher_rechecks_only_its_hash_before_returning() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let actor = Actor::open(&root.join("test.sqlite"), *b"TEST", None, "")?;
        actor.write(catalog::init)?;
        let assets = Arc::new(AssetStore::open(&root)?);
        let publish = |bytes: &[u8]| assets.publish_fixture_avatar(bytes);
        let bytes = b"GIF89ashared";
        let hash = publish(bytes)?;
        let path = root.join("avatars").join(hash.as_str());
        let collect = || {
            let (store, digest) = (assets.clone(), hash.clone());
            actor.call(move |db| reclaim(db, &store, &digest))
        };
        let guard = track(actor.clone(), assets.clone())?;
        let other = publish(b"GIF89aother")?;
        assert!(collect()?);
        assert!(!path.exists());
        drop(guard);
        assert!(!root.join("avatars").join(other.as_str()).exists());

        let guard = track(actor.clone(), assets.clone())?;
        assert_eq!(publish(bytes)?, hash);
        assert!(!collect()?);
        let digest = hash.clone();
        actor.write(move |db| {
            for kind in ["Bot", "Group"] {
                db.execute(
                    "INSERT INTO wire_records VALUES(?1,'owner',json_object('avatar',json_object('hash',?2)))",
                    [kind, digest.as_str()],
                )?;
            }
            Ok(())
        })?;
        drop(guard);
        for kind in ["Bot", "Group"] {
            assert!(!collect()?);
            assert!(path.exists());
            actor.write(move |db| {
                db.execute("DELETE FROM wire_records WHERE kind=?1", [kind])?;
                Ok(())
            })?;
        }

        // Both publications lose their CAS. The last worker must finish unlinking
        // before it returns, without a subsequent actor job to flush a best-effort post.
        let guard = track(actor.clone(), assets.clone())?;
        assert_eq!(publish(bytes)?, hash);
        let late = std::thread::scope(|scope| {
            scope
                .spawn(|| -> Result<()> {
                    let _late = track(actor.clone(), assets.clone())?;
                    assert_eq!(publish(bytes)?, hash);
                    assert!(!collect()?);
                    let digest = hash.clone();
                    actor.write(move |db| {
                        db.execute(
                            "INSERT INTO wire_records VALUES('Bot','stale',json_object('avatar',json_object('hash',?1)))",
                            [digest.as_str()],
                        )?;
                        Err(Error::Stale)
                    })
                })
                .join()
                .map_err(|_| Error::Stopped)
        })?;
        assert!(matches!(late, Err(Error::Stale)));
        assert!(path.exists());
        let digest = hash.clone();
        assert!(matches!(
            actor.call(move |db| referenced(db, MediaKind::Avatar, &digest)),
            Err(Error::Denied)
        ));
        // Saturate the real actor queue with no transaction held. Prove a best-effort
        // post would be dropped, then release the writer to drain the backlog.
        use std::sync::mpsc;
        let (started, ready) = mpsc::channel();
        let (resume, paused) = mpsc::channel::<()>();
        actor.try_post(move |_| {
            let _ = started.send(());
            let _ = paused.recv();
        });
        ready.recv().map_err(|_| Error::Stopped)?;
        for _ in 0..128 {
            actor.try_post(|_| {});
        }
        let (probe, dropped) = mpsc::channel::<()>();
        actor.try_post(move |_| drop(probe));
        assert_eq!(dropped.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        drop(resume);
        drop(guard);
        assert!(!path.exists());
        assert!(assets.unlink_avatar(&"../test.sqlite".into()).is_err());
        Ok(())
    }
}
