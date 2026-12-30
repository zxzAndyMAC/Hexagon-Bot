use hex_daemon::assets::*;
use hex_protocol::*;
use std::{fs, time::Duration};

type Test = Result<(), Box<dyn std::error::Error>>;
const OWNER: Owner = Owner {
    app: uuid::Uuid::from_u128(42),
    epoch: SafeU64::from_u32(7),
};
const TTL: Duration = Duration::from_secs(300);

#[test]
fn document_tokens_bind_owner_epoch_and_expiry_and_have_one_winner() -> Test {
    let root = tempfile::tempdir()?;
    let store = AssetStore::open(root.path())?;
    let consume = |owner, stage: &Staged| store.consume_attachment(owner, &sid(), &stage.token);
    let issue = |ttl| store.stage_attachment(OWNER, &sid(), "notes.txt", "text/plain", b"abc", ttl);
    assert!(issue(TTL + Duration::from_nanos(1)).is_err());
    let valid = issue(TTL)?;
    let cancelled = issue(TTL)?;
    store.cancel(OWNER, &cancelled.token)?;
    assert!(consume(OWNER, &cancelled).is_err());
    for wrong in [
        Owner {
            app: uuid::Uuid::nil(),
            ..OWNER
        },
        Owner {
            epoch: SafeU64::ZERO,
            ..OWNER
        },
    ] {
        let token = issue(TTL)?;
        assert!(consume(wrong, &token).is_err());
        assert!(consume(OWNER, &token).is_err());
    }
    let stale = issue(Duration::from_millis(1))?;
    std::thread::sleep(Duration::from_millis(5));
    store.sweep_expired(std::time::Instant::now())?;
    assert!(consume(OWNER, &stale).is_err());
    let results = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| store.consume_attachment(OWNER, &sid(), &valid.token)))
            .collect();
        workers
            .into_iter()
            .filter_map(|w| {
                w.join()
                    .unwrap_or_else(|e| std::panic::resume_unwind(e))
                    .ok()
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(results.len(), 1);
    let MessageAttachment::StagedAsset {
        attachment_id,
        byte_len,
        ..
    } = &results[0]
    else {
        return Err("missing reference".into());
    };
    assert_eq!(*byte_len, SafeU64::from_u32(3));
    assert_eq!(
        attachment_id,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        fs::read(root.path().join("attachments").join(attachment_id))?,
        b"abc"
    );
    Ok(())
}
#[test]
fn staged_digest_detects_tampering_and_sweeps_only_inactive_parts() -> Test {
    use std::{
        os::unix::fs::{PermissionsExt, symlink},
        time::SystemTime,
    };
    let root = tempfile::tempdir()?;
    let path = root.path();
    let symlink_root = tempfile::tempdir()?;
    symlink(path, symlink_root.path().join("avatars"))?;
    assert!(AssetStore::open(symlink_root.path()).is_err());
    let s = AssetStore::open(path)?;
    let dir = path.join("staging");
    assert_eq!(dir.metadata()?.permissions().mode() & 0o777, 0o700);
    let issue = || s.stage_attachment(OWNER, &sid(), "a", "text/plain", b"abc", TTL);
    let raw = issue()?;
    assert_eq!(raw.byte_len.get(), 3);
    assert_eq!(
        raw.sha256.as_str(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let part = fs::read_dir(&dir)?
        .filter_map(Result::ok)
        .find(|e| e.file_name().to_string_lossy().starts_with(".part-"))
        .ok_or("missing stage")?
        .path();
    let orphan = dir.join(format!(".part-{}", uuid::Uuid::now_v7()));
    fs::write(&orphan, b"old")?;
    fs::set_permissions(&orphan, fs::Permissions::from_mode(0o600))?;
    for p in [&part, &orphan] {
        fs::File::open(p)?.set_modified(SystemTime::now() - TTL)?;
    }
    s.sweep_expired(std::time::Instant::now())?;
    assert!(!orphan.exists() && part.exists());
    fs::File::create(&orphan)?.set_permissions(fs::Permissions::from_mode(0o600))?;
    AssetStore::open(path)?;
    assert!(!orphan.exists() && part.exists());
    fs::write(&part, b"xyz")?;
    assert!(s.consume_attachment(OWNER, &sid(), &raw.token).is_err());
    symlink(&dir, path.join("attachments").join(raw.sha256.as_str()))?;
    assert!(
        s.consume_attachment(OWNER, &sid(), &issue()?.token)
            .is_err()
    );
    Ok(())
}
fn sid() -> SessionId {
    SessionId::from("s1")
}
fn doc() -> BeginMedia {
    BeginMedia {
        purpose: AttachmentPurpose::ComposerAttachment,
        session_id: Some(sid()),
        asset_kind: AttachmentKind::Document,
        display_name: "note".into(),
        mime_type: "text/plain".into(),
        byte_len: SafeU64::from_u32(3),
        sha256: Sha256Hex::new(hex_core::sha256(b"abc").to_hex()),
    }
}
#[test]
fn upload_is_bound_ordered_bounded_and_verified_before_mint() -> Test {
    let root = tempfile::tempdir()?;
    let s = AssetStore::open(root.path())?;
    let c = Connection {
        owner: OWNER,
        conn_id: uuid::Uuid::now_v7(),
    };
    let other = Connection {
        conn_id: uuid::Uuid::now_v7(),
        ..c
    };
    let begin = || s.begin_media(c, doc());
    assert!(
        s.begin_media(
            c,
            BeginMedia {
                session_id: None,
                ..doc()
            }
        )
        .is_err()
    );
    let id = begin()?;
    assert!(s.append_media(other, id, SafeU64::ZERO, b"abc").is_err());
    assert!(s.append_media(c, id, SafeU64::from_u32(1), b"a").is_err());
    assert!(s.append_media(c, id, SafeU64::ZERO, b"").is_err());
    let n = s.append_media(c, id, SafeU64::ZERO, b"a")?;
    s.append_media(c, id, n, b"bc")?;
    let t = s.finish_media(c, id)?;
    assert!(
        s.consume_attachment(OWNER, &SessionId::from("s2"), &t.token)
            .is_err()
    );
    assert!(s.consume_attachment(OWNER, &sid(), &t.token).is_err());
    for data in [b"xyz".as_slice(), b"ab"] {
        let id = begin()?;
        s.append_media(c, id, SafeU64::ZERO, data)?;
        assert!(s.finish_media(c, id).is_err());
    }
    for _ in 0..8 {
        begin()?;
    }
    assert!(begin().is_err());
    s.disconnect(c)?;
    let id = begin()?;
    s.abort_media(c, id)?;
    assert!(s.finish_media(c, id).is_err());
    begin()?;
    s.sweep_expired(std::time::Instant::now() + TTL)?;
    assert_eq!(fs::read_dir(root.path().join("staging"))?.count(), 0);
    Ok(())
}
#[test]
fn document_limit_and_token_quota() -> Test {
    let root = tempfile::tempdir()?;
    let s = AssetStore::open(root.path())?;
    let issue = |b: &[u8]| s.stage_attachment(OWNER, &sid(), "note", "text/plain", b, TTL);
    let data = vec![1; 10 * 1024 * 1024 + 1];
    assert!(issue(&data).is_err() && issue(&[]).is_err());
    issue(&data[1..])?;
    for _ in 1..64 {
        issue(b"x")?;
    }
    assert!(issue(b"x").is_err());
    s.sweep_expired(std::time::Instant::now() + TTL)?;
    issue(b"x")?;
    Ok(())
}
const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 3, 0, 0, 0, 2, 8, 2, 0,
    0, 0, 18, 22, 241, 77, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 65, 48,
    250, 63, 3, 0, 62, 213, 5, 251, 168, 46, 47, 77, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
#[test]
fn avatar_decodes_real_pixels_and_rejects_cross_purpose() -> Test {
    let root = tempfile::tempdir()?;
    let s = AssetStore::open(root.path())?;
    let stage = |b: &[u8]| s.stage_avatar(OWNER, b, TTL);
    let upload = |t: &AttachmentToken, c| s.upload_avatar(OWNER, t, c, SafeU64::MAX);
    let a = stage(PNG)?;
    let d = s.stage_attachment(OWNER, &sid(), "a", "image/jpeg", PNG, TTL)?;
    assert!(s.consume_attachment(OWNER, &sid(), &a.token).is_err());
    assert!(upload(&a.token, None).is_err());
    assert!(upload(&d.token, None).is_err());
    assert!(s.consume_attachment(OWNER, &sid(), &d.token).is_err());
    assert!(stage(&vec![0; 2097153]).is_err());
    for bad in [
        &PNG[..33],
        b"GIF89agarbage",
        b"RIFF1234WEBP",
        b"\xff\xd8\xff\xd9",
    ] {
        assert!(stage(bad).and_then(|a| upload(&a.token, None)).is_err());
    }
    for (x, size) in [(f32::NAN, 0.5), (0., 0.), (-0.1, 0.2), (0.9, 0.8)] {
        assert!(upload(&stage(PNG)?.token, Some(AvatarCrop { x, y: 0., size })).is_err());
    }
    for (crop, side) in [
        (None, 2u32),
        (
            Some(AvatarCrop {
                x: 0.,
                y: 0.5,
                size: 0.5,
            }),
            1,
        ),
    ] {
        let ticket = stage(PNG)?;
        let spec = upload(&ticket.token, crop)?;
        assert_eq!(spec.updated_at_ms, SafeU64::MAX);
        assert_eq!(spec.mime_type, "image/png");
        assert_ne!(spec.hash, ticket.sha256);
        let bytes = fs::read(root.path().join("avatars").join(spec.hash.as_str()))?;
        assert_eq!(&bytes[16..24], side.to_be_bytes().repeat(2));
    }
    Ok(())
}
#[test]
fn animation_is_preserved_only_after_every_frame_validates() -> Test {
    fixtures::crop_pixels_and_animation()?;
    let h = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff";
    let f = b"!\xf9\x04\0\n\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0";
    let mut data = [h.as_slice(), f, f, b";"].concat();
    assert_eq!(Sips.avatar(&data, None)?, data);
    data.truncate(data.len() - 5);
    data.push(b';');
    assert!(Sips.avatar(&data, None).is_err());
    Ok(())
}
#[path = "../src/assets/fixtures.rs"]
mod fixtures;

#[test]
fn remote_avatar_is_private_square_png_without_source_metadata() -> Test {
    use std::{os::unix::fs::PermissionsExt, time::Instant};
    let root = tempfile::tempdir()?;
    let store = AssetStore::open(root.path())?;
    let import =
        |bytes: &[u8]| store.import_remote_avatar(bytes, Instant::now() + Duration::from_secs(10));
    assert!(store.import_remote_avatar(PNG, Instant::now()).is_err());
    for bad in [b"<svg/>".as_slice(), b"GIF89a;", fixtures::WIDE, &PNG[..33]] {
        assert!(import(bad).is_err());
    }
    let noise = fixtures::noise();
    for input in [PNG, noise.as_slice()] {
        let hash = import(input)?;
        let path = root.path().join("avatars").join(hash.as_str());
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        let output = fs::read(path)?;
        assert_eq!(hash.as_str(), hex_core::sha256(&output).to_hex());
        assert!(output.len() <= 128 * 1024);
        assert_eq!(&output[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&output[16..24], &[0, 0, 0, 128, 0, 0, 0, 128]);
        let mut chunks = &output[8..];
        while !chunks.is_empty() {
            let len = u32::from_be_bytes(chunks[..4].try_into()?) as usize;
            assert!(matches!(
                &chunks[4..8],
                b"IHDR" | b"PLTE" | b"tRNS" | b"IDAT" | b"IEND"
            ));
            chunks = &chunks[12 + len..];
        }
    }
    Ok(())
}

#[test]
fn fitted_attachment_and_avatar_chunk_wire_budget() -> Test {
    let root = tempfile::tempdir()?;
    let s = AssetStore::open(root.path())?;
    assert!(s.stage_avatar(OWNER, fixtures::WIDE, TTL).is_err());
    let wide = s.stage_attachment(OWNER, &sid(), "wide", "image/png", fixtures::WIDE, TTL)?;
    let (_, fit) = s.consume_for_send(OWNER, &sid(), &wide.token)?;
    let fit = fit.ok_or("missing fit")?;
    assert_eq!(&fit.bytes[16..20], 8000u32.to_be_bytes());
    let bytes = fixtures::noise();
    let ticket = s.stage_attachment(OWNER, &sid(), "a", "image/jpeg", &bytes, TTL)?;
    let (reference, image) = s.consume_for_send(OWNER, &sid(), &ticket.token)?;
    assert!(serde_json::to_vec(&reference)?.len() < 1024);
    let image = image.ok_or("missing image")?;
    assert_eq!(image.mime_type, "image/png");
    assert!(image.bytes.len() <= 3931136 && !image.bytes.windows(4).any(|w| w == b"tEXt"));
    let MessageAttachment::StagedAsset {
        preview_hash: Some(preview),
        ..
    } = reference
    else {
        return Err("missing preview".into());
    };
    let raw = s.stage_avatar(OWNER, &bytes, TTL)?;
    let crop = AvatarCrop {
        x: 0.,
        y: 0.,
        size: 0.9,
    };
    let avatar = s.upload_avatar(OWNER, &raw.token, Some(crop), SafeU64::ZERO)?;
    assert_ne!(avatar.hash, preview);
    fixtures::roundtrip(&s, &avatar.hash, &preview)?;
    let mut seed = 0xc038_3975u32;
    for (domain, hash) in [
        (MediaKind::Avatar, avatar.hash),
        (MediaKind::AttachmentPreview, preview),
    ] {
        let read = |h: &Sha256Hex, i, n| {
            s.read_chunk(domain, h, SafeU64::from_u32(i), SafeU64::from_u32(n))
        };
        assert!(read(&raw.sha256, 0, 32).is_err());
        assert!(read(&Sha256Hex::from("../attachments"), 0, 32).is_err());
        assert!(read(&hash, 0, 32769).is_err() && read(&hash, 0, 0).is_err());
        for i in 0..32 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let offset = if i == 0 { 0 } else { seed % 40000 };
            let result = read(&hash, offset, 32768)?;
            fixtures::check_frame(domain, result, offset)?;
        }
    }
    Ok(())
}
#[test]
fn folder_pairing_budget_and_safe_traversal() -> Test {
    use std::os::unix::fs::symlink;
    let json=br#"{"entries":[{"path":"src","kind":"directory"},{"path":"src/main.rs","kind":"file"}],"folder_truncated":false}"#;
    let data = tempfile::tempdir()?;
    let s = AssetStore::open(data.path())?;
    let stage = |b: &[u8]| s.stage_folder(OWNER, &sid(), "project", b, TTL);
    let t = stage(json)?;
    assert_eq!(t.byte_len.get(), 109);
    assert_eq!(
        t.sha256.as_str(),
        "acd8275e2296c7da8bdad9b92184db753d1b273b3d7ac711e204df3005925249"
    );
    let asset = s.consume_attachment(OWNER, &sid(), &t.token)?;
    assert!(serde_json::to_vec(&asset)?.len() < 1024);
    let MessageAttachment::StagedAsset {
        attachment_id,
        folder_file_count: Some(1),
        ..
    } = asset
    else {
        return Err("missing folder".into());
    };
    for bad in [
        "../f",
        "/tmp",
        ".EnV.local",
        "a.pem",
        "a\\b",
        "a:b",
        "unknown/file",
        "src",
        "\u{200b}",
    ] {
        let invalid = String::from_utf8(json.to_vec())?.replace("src/main.rs", bad);
        assert!(stage(invalid.as_bytes()).is_err());
    }
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/main.rs"), b"content")?;
    for name in [
        ".git",
        "node_modules",
        "target",
        "dist",
        "build",
        ".next",
        "__pycache__",
        ".DS_Store",
        "Thumbs.db",
        ".aws",
        ".ssh",
        ".env",
        "key.pem",
    ] {
        fs::write(root.join(name), b"")?;
    }
    symlink(data.path(), root.join("outside"))?;
    let index = || FolderContextManifest::index(root);
    let m = index()?;
    assert_eq!(m.languages["Rust"], 1);
    assert_eq!(m.entry_points, ["src/main.rs"]);
    assert_eq!(m.tree, ["src/", "src/main.rs"]);
    assert_eq!(
        fs::read(data.path().join("attachments").join(attachment_id))?,
        serde_json::to_vec(&m)?
    );
    let deep = tempfile::tempdir()?;
    fs::create_dir_all(deep.path().join("a/b/c/d/e/f/g"))?;
    let depth = FolderContextManifest::index(deep.path())?;
    assert_eq!(depth.tree.len(), 6);
    assert!(depth.folder_truncated);
    for i in (0..501).rev() {
        fs::write(root.join(format!("{i:03}")), b"")?;
    }
    let m = index()?;
    assert_eq!(m.file_count, 500);
    assert!(m.folder_truncated);
    assert_eq!(index()?, m);
    for (n, len) in [(512, 4), (300, 160)] {
        let entries = (0..n)
            .map(|i| FolderEntry {
                kind: EntryKind::Directory,
                path: format!("{i:0len$}"),
            })
            .collect();
        let data = serde_json::to_vec(&FolderSnapshotInput {
            entries,
            folder_truncated: false,
            hexignore_utf8: None,
        })?;
        if data.len() > 32768 {
            assert!(stage(&data).is_err());
        } else {
            let bound = FolderContextManifest::from_snapshot(&data)?;
            assert_eq!(bound.tree.len(), 512);
            assert!(bound.folder_truncated);
        }
    }
    assert!(serde_json::to_vec(&m)?.len() <= 32768);
    Ok(())
}
#[test]
fn image_route_is_exclusive_guarded_and_cancellable() -> Test {
    use hex_agent::live::TurnCancel;
    use hex_core::SecretRedactor;
    let dir = tempfile::tempdir()?;
    let s = AssetStore::open(dir.path())?;
    let mut guard = SecretRedactor::new();
    guard.register_canary("hidden");
    let cancel = TurnCancel::default();
    let mut settings = AppSettings::default();
    let http = fixtures::Loopback::default();
    let generate = |settings: &AppSettings, duty: &str| {
        s.generate_avatar(
            settings,
            AvatarPrompt { name: "Ada", duty },
            &http,
            &cancel,
            &guard,
            SafeU64::ZERO,
        )
    };
    assert!(matches!(
        generate(&settings, "Build"),
        Err(hex_daemon::Error::Rpc(ErrorCode::BackendUnavailable))
    ));
    settings.image_generation_route = Some(ModelRoute {
        service_id: ServiceId::from("art"),
        model_id: "brush".into(),
    });
    assert!(generate(&settings, "hidden").is_err());
    assert_eq!(http.requests.get(), 0);
    let generated = generate(&settings, "# hidden\n\nBuild. hidden")?;
    assert_eq!(generated.mime_type, "image/png");
    for status in [302, 413, 422, 500] {
        http.status.set(status);
        let e = generate(&settings, "Build")
            .err()
            .ok_or("accepted bad response")?;
        assert!(!format!("{e:?}").contains("hidden"));
    }
    cancel.cancel();
    assert!(generate(&settings, "Build").is_err());
    assert_eq!(http.requests.get(), 5);
    Ok(())
}

#[test]
fn private_frame_rejects_bad_padding_and_overflow() -> Test {
    let dir = tempfile::tempdir()?;
    let store = AssetStore::open(dir.path())?;
    let c = Connection {
        owner: OWNER,
        conn_id: uuid::Uuid::now_v7(),
    };
    let id = store.begin_media(c, doc())?;
    let send = |data: &str| store.append_media_base64(c, id, SafeU64::ZERO, data);
    for invalid in [
        "", "=", "===", "YQ=", "YQ==AAAA", "YR==", "YWL=", "YWJ_", " YWJ", "====", "Y==A", "AA=A",
    ] {
        assert!(send(invalid).is_err());
    }
    assert!(send(&"A".repeat(43696)).is_err());
    assert_eq!(send("YWJj")?.get(), 3);
    store.finish_media(c, id)?;
    Ok(())
}
