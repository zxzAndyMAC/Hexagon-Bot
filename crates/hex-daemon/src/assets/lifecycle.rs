use super::*;
use crate::{Error, Result};
use hex_protocol::*;
use std::{
    os::unix::fs::OpenOptionsExt,
    sync::{Mutex, mpsc},
    time::Duration,
};
use uuid::Uuid;

struct Paused {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}
impl ImageNormalizer for Paused {
    fn avatar(&self, _: &[u8], _: Option<AvatarCrop>) -> Result<Vec<u8>> {
        Err(Error::Invalid)
    }
    fn validate(&self, _: &[u8], _: AttachmentPurpose) -> Result<()> {
        self.entered.send(()).map_err(|_| Error::Stopped)?;
        self.release
            .lock()
            .map_err(|_| Error::Stopped)?
            .recv_timeout(Duration::from_secs(4))
            .map_err(|_| Error::Timeout)?;
        Ok(())
    }
}
#[test]
fn finishing_upload_remains_revocable_and_counts_toward_quota() -> Result<()> {
    for action in 0..3 {
        let root = tempfile::tempdir()?;
        let mut store = AssetStore::open(root.path())?;
        let (entered, start) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        store.normalizer = Box::new(Paused {
            entered,
            release: Mutex::new(release),
        });
        let c = Connection {
            owner: Owner {
                app: Uuid::now_v7(),
                epoch: SafeU64::ZERO,
            },
            conn_id: Uuid::now_v7(),
        };
        let begin = || {
            store.begin_media(
                c,
                BeginMedia {
                    purpose: AttachmentPurpose::AvatarUpload,
                    asset_kind: AttachmentKind::Image,
                    session_id: None,
                    display_name: "avatar".into(),
                    mime_type: "image/png".into(),
                    byte_len: SafeU64::from_u32(3),
                    sha256: Sha256Hex::new(hex_core::sha256(b"abc").to_hex()),
                },
            )
        };
        let id = begin()?;
        store.append_media(c, id, SafeU64::ZERO, b"abc")?;
        for _ in 1..8 {
            begin()?;
        }
        std::thread::scope(|scope| -> Result<()> {
            let task = scope.spawn(|| store.finish_media(c, id));
            start
                .recv_timeout(Duration::from_secs(2))
                .map_err(|_| Error::Timeout)?;
            assert!(begin().is_err());
            match action {
                0 => store.abort_media(c, id)?,
                1 => store.disconnect(c)?,
                _ => store.sweep_expired(std::time::Instant::now() + Duration::from_secs(61))?,
            }
            if action < 2 {
                assert_eq!(
                    std::fs::read_dir(root.path().join("staging"))?.count(),
                    if action == 0 { 7 } else { 0 }
                );
            }
            resume.send(()).map_err(|_| Error::Stopped)?;
            assert!(
                task.join()
                    .unwrap_or_else(|e| std::panic::resume_unwind(e))
                    .is_err()
            );
            Ok(())
        })?;
        store.disconnect(c)?;
        assert_eq!(std::fs::read_dir(root.path().join("staging"))?.count(), 0);
    }
    Ok(())
}

#[test]
fn generation_limits_before_decode_and_rejects_bad_images() -> Result<()> {
    use hex_agent::live::TurnCancel;
    use hex_core::SecretRedactor;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct Counter(Arc<AtomicUsize>);
    impl ImageNormalizer for Counter {
        fn validate(&self, bytes: &[u8], purpose: AttachmentPurpose) -> Result<()> {
            Sips.validate(bytes, purpose)
        }
        fn avatar(&self, bytes: &[u8], crop: Option<AvatarCrop>) -> Result<Vec<u8>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Sips.avatar(bytes, crop)
        }
    }
    struct Response(usize);
    impl ImageGenTransport for Response {
        fn generate(
            &self,
            _: &ModelRoute,
            _: &str,
            _: &TurnCancel,
            _: &SecretRedactor,
        ) -> Result<Vec<u8>> {
            Ok(vec![1; self.0])
        }
    }
    let root = tempfile::tempdir()?;
    let mut s = AssetStore::open(root.path())?;
    let calls = Arc::new(AtomicUsize::new(0));
    s.normalizer = Box::new(Counter(calls.clone()));
    let settings = AppSettings {
        image_generation_route: Some(ModelRoute {
            service_id: ServiceId::from("art"),
            model_id: "brush".into(),
        }),
        ..Default::default()
    };
    for (size, expected) in [(5 * 1024 * 1024 + 1, 0), (5 * 1024 * 1024, 1)] {
        assert!(
            s.generate_avatar(
                &settings,
                AvatarPrompt {
                    name: "Bot",
                    duty: "Draw"
                },
                &Response(size),
                &TurnCancel::default(),
                &SecretRedactor::new(),
                SafeU64::ZERO
            )
            .is_err()
        );
        assert_eq!(calls.load(Ordering::Relaxed), expected);
    }
    assert_eq!(std::fs::read_dir(root.path().join("avatars"))?.count(), 0);
    Ok(())
}

thread_local! {
    static PAUSE: std::cell::Cell<Option<mpsc::Sender<mpsc::Sender<()>>>> = const { std::cell::Cell::new(None) };
}

pub(super) fn pause_next_file_operation() -> Result<()> {
    if let Some(notify) = PAUSE.take() {
        let (release, wait) = mpsc::channel();
        notify.send(release).map_err(|_| Error::Stopped)?;
        wait.recv_timeout(Duration::from_secs(5))
            .map_err(|_| Error::Timeout)?;
    }
    Ok(())
}

fn create_during_sweep(startup: bool) -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = AssetStore::open(root.path())?;
    let c = Connection {
        owner: Owner {
            app: Uuid::now_v7(),
            epoch: SafeU64::ZERO,
        },
        conn_id: Uuid::now_v7(),
    };
    let orphan = root
        .path()
        .join("staging")
        .join(format!(".part-{}", Uuid::now_v7()));
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&orphan)?;
    let id = std::thread::scope(|scope| -> Result<Uuid> {
        // Wait until cleanup has released the book, before it enumerates staging.
        let (scanning, waiting) = mpsc::channel();
        let sweep = scope.spawn(|| {
            PAUSE.set(Some(scanning));
            if startup {
                AssetStore::open(root.path()).map(drop)
            } else {
                store.sweep_expired(std::time::Instant::now())
            }
        });
        let scan = waiting
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| Error::Timeout)?;
        let (created, waiting) = mpsc::channel();
        let begin = scope.spawn(|| {
            PAUSE.set(Some(created));
            store.begin_media(
                c,
                BeginMedia {
                    purpose: AttachmentPurpose::ComposerAttachment,
                    session_id: Some(SessionId::from("s1")),
                    asset_kind: AttachmentKind::Document,
                    display_name: "notes.txt".into(),
                    mime_type: "text/plain".into(),
                    byte_len: SafeU64::from_u32(3),
                    sha256: Sha256Hex::new(hex_core::sha256(b"abc").to_hex()),
                },
            )
        });
        let register = waiting
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| Error::Timeout)?;
        scan.send(()).map_err(|_| Error::Stopped)?;
        sweep
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e))?;
        register.send(()).map_err(|_| Error::Stopped)?;
        begin
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e))
    })?;
    assert!(!orphan.exists());
    assert_eq!(
        std::fs::read_dir(root.path().join("staging"))?.count(),
        1,
        "successful begin lost its staging file"
    );
    store.append_media(c, id, SafeU64::ZERO, b"abc")?;
    let staged = store.finish_media(c, id)?;
    let asset = store.consume_attachment(c.owner, &SessionId::from("s1"), &staged.token)?;
    assert!(
        matches!(asset, MessageAttachment::StagedAsset { attachment_id, .. }
            if attachment_id == staged.sha256.as_str())
    );
    assert_eq!(std::fs::read_dir(root.path().join("staging"))?.count(), 0);
    Ok(())
}
#[test]
fn active_sweep_preserves_upload_before_registration() -> Result<()> {
    create_during_sweep(false)
}
#[test]
fn another_store_open_preserves_upload_before_registration() -> Result<()> {
    create_during_sweep(true)
}
