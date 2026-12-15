use super::*;
use crate::assets::MediaKind;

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

fn referenced(db: &Connection, kind: MediaKind, hash: &Sha256Hex) -> Result<()> {
    let sql = match kind {
        MediaKind::Avatar => {
            "SELECT EXISTS(
            SELECT 1 FROM wire_records WHERE kind IN ('Bot','Group')
            AND json_extract(body,'$.avatar.hash')=?)"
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
