//! Integration-only synthetic PNG. One uncompressed DEFLATE block.
pub fn noise() -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, tag: &[u8], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut crc = !0u32;
        for b in tag.iter().chain(data) {
            out.push(*b);
            crc ^= u32::from(*b);
            for _ in 0..8 {
                crc = (crc >> 1) ^ if crc & 1 == 1 { 0xedb88320 } else { 0 };
            }
        }
        out.extend((!crc).to_be_bytes());
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(
        &mut png,
        b"IHDR",
        &[0, 0, 0, 144, 0, 0, 0, 144, 8, 2, 0, 0, 0],
    );
    chunk(&mut png, b"tEXt", b"Title\0synthetic");
    let mut data = vec![120, 1, 1];
    let n = 144u16 * 433;
    data.extend(n.to_le_bytes());
    data.extend((!n).to_le_bytes());
    let (mut a, mut b, mut seed) = (1u32, 0u32, 0x72edc881u32);
    for i in 0..n {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let v = if i % 433 == 0 { 0 } else { seed >> 24 };
        data.push(v as u8);
        a = (a + v) % 65521;
        b = (b + a) % 65521;
    }
    data.extend(((b << 16) | a).to_be_bytes());
    chunk(&mut png, b"IDAT", &data);
    chunk(&mut png, b"IEND", &[]);
    png
}

use hex_daemon::{Error, Result, assets::ImageGenTransport};
use std::{
    cell::Cell,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};

#[derive(Default)]
pub struct Loopback {
    pub requests: Cell<usize>,
    pub status: Cell<u16>,
}
impl ImageGenTransport for Loopback {
    fn generate(
        &self,
        route: &hex_protocol::ModelRoute,
        prompt: &str,
        _: &hex_agent::live::TurnCancel,
        _: &hex_core::SecretRedactor,
    ) -> Result<Vec<u8>> {
        self.requests.set(self.requests.get() + 1);
        assert_eq!(route.service_id.as_str(), "art");
        assert_eq!(route.model_id, "brush");
        assert!(prompt.contains("Ada") && prompt.contains("Build") && !prompt.contains("hidden"));
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let timeout = Duration::from_secs(3);
        let mut client = TcpStream::connect_timeout(&listener.local_addr()?, timeout)?;
        let (mut server, _) = listener.accept()?;
        for socket in [&server, &client] {
            socket.set_read_timeout(Some(timeout))?;
            socket.set_write_timeout(Some(timeout))?;
        }
        let body =
            serde_json::json!({"model":route.model_id,"prompt":prompt,"n":1,"size":hex_daemon::assets::GENERATION_SIZE})
                .to_string();
        assert!(body.contains("256x256"));
        write!(
            client,
            "POST {} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{body}",
            hex_daemon::assets::GENERATION_PATH,
            body.len()
        )?;
        client.shutdown(std::net::Shutdown::Write)?;
        let mut request = String::new();
        Read::by_ref(&mut server)
            .take(4096)
            .read_to_string(&mut request)?;
        assert!(
            request.starts_with("POST /images/generations ") && !request.contains("Authorization")
        );
        let (code, image) = match self.status.get() {
            302 => (302, vec![]),
            413 => (200, vec![1; 5 * 1024 * 1024 + 1]),
            422 => (200, super::PNG[..33].to_vec()),
            500 => (500, vec![]),
            _ => (200, super::PNG.to_vec()),
        };
        std::thread::scope(|scope| {
            let peer = scope.spawn(move || -> std::io::Result<()> {
                write!(
                    server,
                    "HTTP/1.1 {code} Response\r\nLocation: /hidden\r\nContent-Length: {}\r\n\r\n",
                    image.len()
                )?;
                server.write_all(&image)
            });
            let mut response = Vec::new();
            client.take(6 * 1024 * 1024).read_to_end(&mut response)?;
            peer.join().map_err(|_| Error::Stopped)??;
            if !response.starts_with(b"HTTP/1.1 200 ") {
                return Err(Error::Public(
                    hex_protocol::ErrorCode::Unauthorized,
                    "hidden",
                ));
            }
            let start = response
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .ok_or(Error::Invalid)?
                + 4;
            Ok(response.split_off(start))
        })
    }
}
pub const WIDE: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 31, 65, 0, 0, 0, 3, 8, 2,
    0, 0, 0, 126, 11, 197, 120, 0, 0, 0, 93, 73, 68, 65, 84, 120, 156, 237, 193, 129, 0, 0, 0, 0,
    195, 160, 249, 83, 223, 224, 4, 85, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 207, 0, 25, 91, 0, 1, 218, 13, 32, 204,
    0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

use hex_daemon::assets::*;
use hex_protocol::*;
pub fn check_frame(
    domain: MediaKind,
    result: QueryResponse,
    offset: u32,
) -> Result<(String, SafeU64, bool)> {
    let frame = ServerFrame::QueryResult {
        request_id: RequestId::from("a".repeat(36)),
        result,
    };
    assert!(
        serde_json::to_vec(&frame)
            .map_err(|_| Error::Invalid)?
            .len()
            <= 53248
    );
    let ServerFrame::QueryResult { result, .. } = frame else {
        return Err(Error::Invalid);
    };
    let (data, total, next, done) = match (domain, result) {
        (
            MediaKind::Avatar,
            QueryResponse::AvatarChunk {
                data_base64,
                total_bytes,
                next_offset,
                done,
                ..
            },
        )
        | (
            MediaKind::AttachmentPreview,
            QueryResponse::AttachmentPreviewChunk {
                data_base64,
                total_bytes,
                next_offset,
                done,
                ..
            },
        ) => (data_base64, total_bytes, next_offset, done),
        _ => return Err(Error::Invalid),
    };
    let len = total.get() as u32;
    assert!(len > 40000);
    let end = (offset + 32768).min(len);
    assert_eq!(data.len(), ((end - offset) as usize).div_ceil(3) * 4);
    assert_eq!(done, end == len);
    assert_eq!(next, (!done).then_some(SafeU64::from_u32(end)));
    Ok((data, total, done))
}
pub fn roundtrip(s: &AssetStore, avatar: &Sha256Hex, preview: &Sha256Hex) -> super::Test {
    let max = SafeU64::from_u32(32768);
    assert!(
        s.read_chunk(MediaKind::Avatar, preview, SafeU64::ZERO, max)
            .is_err()
    );
    assert!(
        s.read_chunk(MediaKind::AttachmentPreview, avatar, SafeU64::ZERO, max)
            .is_err()
    );
    let c = Connection {
        owner: super::OWNER,
        conn_id: uuid::Uuid::now_v7(),
    };
    for (domain, hash) in [
        (MediaKind::Avatar, avatar),
        (MediaKind::AttachmentPreview, preview),
    ] {
        let mut id = None;
        let mut next = SafeU64::ZERO;
        loop {
            let response = s.read_chunk(domain, hash, next, max)?;
            let (data, total, done) = check_frame(domain, response, next.get() as u32)?;
            if id.is_none() {
                id = Some(s.begin_media(
                    c,
                    BeginMedia {
                        asset_kind: AttachmentKind::Image,
                        byte_len: total,
                        sha256: hash.clone(),
                        mime_type: "image/png".into(),
                        ..super::doc()
                    },
                )?);
            }
            let upload = id.ok_or("no upload")?;
            assert!(
                s.append_media_base64(c, upload, next, &"A".repeat(43692))
                    .is_err()
            );
            next = s.append_media_base64(c, upload, next, &data)?;
            if done {
                assert_eq!(next, total);
                let t = s.finish_media(c, upload)?;
                assert_eq!(&t.sha256, hash);
                s.cancel(c.owner, &t.token)?;
                break;
            }
        }
    }
    Ok(())
}
#[test]
fn failed_unlink_is_reported_and_retried() -> super::Test {
    use std::{fs, os::unix::fs::PermissionsExt, time::Instant};
    let root = tempfile::tempdir()?;
    let s = AssetStore::open(root.path())?;
    let c = Connection {
        owner: super::OWNER,
        conn_id: uuid::Uuid::now_v7(),
    };
    let dir = root.path().join("staging");
    let count = || fs::read_dir(&dir).map(|d| d.count());
    for fail in [false, true] {
        for op in 0..3 {
            let id = s.begin_media(c, super::doc())?;
            s.append_media(c, id, SafeU64::ZERO, b"abc")?;
            let token = if op == 0 {
                Some(s.finish_media(c, id)?.token)
            } else {
                None
            };
            if fail {
                fs::set_permissions(&dir, fs::Permissions::from_mode(0o500))?;
            }
            let result = match token {
                Some(t) => s.cancel(c.owner, &t),
                None if op == 1 => s.abort_media(c, id),
                None => s.disconnect(c),
            };
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
            assert_eq!(result.is_err(), fail);
            assert_eq!(count()?, usize::from(fail));
            s.sweep_expired(Instant::now())?;
            assert_eq!(count()?, 0);
        }
    }
    Ok(())
}
#[test]
fn rejected_folder_never_publishes() -> super::Test {
    use std::fs;
    let root = tempfile::tempdir()?;
    let s = AssetStore::open(root.path())?;
    let folder = |name: &str| {
        s.stage_folder(
            super::OWNER,
            &super::sid(),
            "project",
            format!(
                r#"{{"entries":[{{"path":"{name}","kind":"file"}}],"folder_truncated":false}}"#
            )
            .as_bytes(),
            super::TTL,
        )
    };
    let first = folder("keep")?;
    s.consume_attachment(super::OWNER, &super::sid(), &first.token)?;
    let dir = root.path().join("attachments");
    let file = fs::read_dir(&dir)?.next().ok_or("no manifest")??.path();
    let prior = fs::read(&file)?;
    for _ in 0..64 {
        s.stage_attachment(
            super::OWNER,
            &super::sid(),
            "note",
            "text/plain",
            b"a",
            super::TTL,
        )?;
    }
    assert!(folder("reject").is_err() && folder("keep").is_err());
    assert_eq!(fs::read_dir(&dir)?.count(), 1);
    assert_eq!(fs::read(file)?, prior);
    Ok(())
}
#[test]
fn snapshot_bounds_and_normal_names() -> super::Test {
    let root = tempfile::tempdir()?;
    let mut path = String::new();
    let mut entries = Vec::new();
    for part in ["a", "/b", "/c", "/d", "/e", "/f"] {
        path.push_str(part);
        entries.push(FolderEntry {
            path: path.clone(),
            kind: EntryKind::Directory,
        });
    }
    std::fs::create_dir_all(root.path().join(path))?;
    let bytes = serde_json::to_vec(&FolderSnapshotInput {
        entries,
        folder_truncated: false,
        hexignore_utf8: None,
    })?;
    let snapshot = FolderContextManifest::from_snapshot(&bytes)?;
    assert_eq!(snapshot, FolderContextManifest::index(root.path())?);
    assert!(snapshot.folder_truncated);
    let large = tempfile::tempdir()?;
    for i in 0..210 {
        let dir = large.path().join(format!("{i:098}"));
        std::fs::create_dir(&dir)?;
        std::fs::write(dir.join("main.rs"), b"")?;
    }
    let m = FolderContextManifest::index(large.path())?;
    let len = serde_json::to_vec(&m)?.len();
    assert!(m.folder_truncated && (32000..=32768).contains(&len));
    assert_eq!(m.languages["Rust"], m.file_count);
    assert_eq!(m.entry_points.len(), m.file_count as usize);
    let data = tempfile::tempdir()?;
    let s = AssetStore::open(data.path())?;
    s.stage_attachment(
        super::OWNER,
        &super::sid(),
        "tokens.txt",
        "text/plain",
        b"a",
        super::TTL,
    )?;
    Ok(())
}

pub fn crop_pixels_and_animation() -> super::Test {
    let green = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2,
        0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 96, 248, 207, 0, 0,
        2, 2, 1, 0, 123, 9, 129, 120, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let header = b"GIF89a\x03\0\x02\0\x80\0\0\0\xff\0\xff\0\0";
    let frame = b"!\xf9\x04\x04\x0a\0\0\0,\0\0\0\0\x03\0\x02\0\0\x02\x05";
    // Six solid pixels per frame, palette index 0 (green) or 1 (red).
    let green_frame = &[4, 65, 16, 4, 81, 0];
    let red_frame = &[12, 195, 48, 12, 83, 0];
    let animation =
        |first: &[u8], last: &[u8]| [header.as_slice(), frame, first, frame, last, b";"].concat();
    let gif = animation(green_frame, red_frame);
    let expected_green = Sips.avatar(green, None)?;
    for size in [0.5, 1.0] {
        let crop = AvatarCrop {
            x: 0.,
            y: 0.5,
            size,
        };
        assert_eq!(Sips.avatar(super::PNG, Some(crop))?, expected_green);
    }
    assert_eq!(Sips.avatar(&gif, None)?, gif);
    let pixel = AvatarCrop {
        x: 0.,
        y: 0.,
        size: 0.5,
    };
    assert_eq!(Sips.avatar(&gif, Some(pixel))?, expected_green);
    let reversed = animation(red_frame, green_frame);
    assert_eq!(
        Sips.avatar(&reversed, Some(pixel))?,
        Sips.avatar(super::PNG, Some(pixel))?
    );
    let cropped = Sips.avatar(
        &gif,
        Some(AvatarCrop {
            x: 0.,
            y: 0.,
            size: 1.,
        }),
    )?;
    assert_eq!(&cropped[..8], &super::PNG[..8]);
    assert_eq!(&cropped[16..24], 2u32.to_be_bytes().repeat(2));
    Ok(())
}
