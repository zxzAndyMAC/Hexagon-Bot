use crate::{Result, denied};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::atomic::Ordering,
};
use tauri::{Manager, Url, Webview};

pub const EMBEDDED: bool = cfg!(feature = "custom-protocol");

// The default capability also restricts Tauri's request-origin ACL. Deny
// navigation away from this origin, including before the first page load.
pub fn allowed(window: &str, view: &str, url: &Url, embedded: bool) -> bool {
    window == "main"
        && view == "main"
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str() == Some("localhost")
        && if embedded {
            url.scheme() == "tauri" && url.port().is_none()
        } else {
            cfg!(debug_assertions) && url.scheme() == "http" && url.port() == Some(1420)
        }
}

pub fn navigation(view: &Webview, url: &Url) -> bool {
    allowed(view.window_ref().label(), view.label(), url, EMBEDDED)
}

pub fn trusted(view: &Webview) -> bool {
    view.url().is_ok_and(|url| navigation(view, &url))
}

pub fn trusted_cached(state: &crate::Desktop) -> bool {
    state.loaded.load(Ordering::Acquire) && state.trusted_origin.load(Ordering::Acquire)
}

pub(crate) fn artifact_frame_url(
    store: &crate::artifact_preview::ArtifactPreviewStore,
    url: &Url,
) -> bool {
    crate::artifact_preview::extract_token(url).is_some_and(|token| store.contains_token(token))
}

pub(crate) fn artifact_frame(view: &Webview, url: &Url) -> bool {
    view.label() == "main"
        && trusted(view)
        && view
            .try_state::<crate::Desktop>()
            .is_some_and(|state| artifact_frame_url(&state.artifact_previews, url))
}

#[derive(PartialEq, Eq)]
pub struct Identity(u64, u64, u64, i64, i64);

fn identity(m: &fs::Metadata) -> Identity {
    Identity(m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec())
}

impl Identity {
    pub fn check(&self, path: &Path) -> Result<()> {
        let m = fs::symlink_metadata(path).map_err(|_| denied())?;
        if !m.is_file() || self != &identity(&m) {
            return Err(denied());
        }
        Ok(())
    }
}

// Pin the final signed artifact at build time. Never accept a runtime digest,
// mutable adjacent manifest, or a fallback to the development policy.
pub fn bundled(path: &Path, pin: Option<&str>) -> Result<Identity> {
    let pin = pin.ok_or_else(denied)?;
    if !path.ends_with("Contents/MacOS/hex-daemon")
        || path.ancestors().nth(3).and_then(Path::extension) != Some("app".as_ref())
        || path.canonicalize().map_err(|_| denied())? != path
        || pin.len() != 64
    {
        return Err(denied());
    }
    let mut file = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(path)
        .map_err(|_| denied())?;
    let meta = file.metadata().map_err(|_| denied())?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(denied());
    }
    let id = identity(&meta);
    let mut hash = Sha256::new();
    let mut buf = [0; 16384];
    loop {
        let n = file.read(&mut buf).map_err(|_| denied())?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    if !matches_hash(pin, &hash.finalize()) {
        return Err(denied());
    }
    id.check(path)?;
    Ok(id)
}

pub fn matches_hash(pin: &str, hash: &[u8]) -> bool {
    hash.len() == 32
        && pin.len() == 64
        && pin.is_ascii()
        && hash
            .iter()
            .enumerate()
            .all(|(i, b)| u8::from_str_radix(&pin[2 * i..2 * i + 2], 16) == Ok(*b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_top_level_navigation_is_always_hard_rejected() {
        // W34B §1.3: `tauri.conf.json` widens only `frame-src` to `blob:` for sandboxed
        // artifact iframes; top-level navigation to any `blob:` URL MUST stay hard-rejected.
        for raw in [
            "blob:tauri://localhost/01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01",
            "blob:http://localhost:1420/01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
            "blob:null/01960c1a-7b2e-7a11-8f30-aa2b3c4d5e03",
            "blob:https://example.com/01960c1a-7b2e-7a11-8f30-aa2b3c4d5e04",
        ] {
            let parsed = Url::parse(raw);
            assert!(parsed.is_ok(), "failed to parse test URL {raw}");
            if let Ok(url) = parsed {
                assert!(!allowed("main", "main", &url, true));
                assert!(!allowed("main", "main", &url, false));
            }
        }
    }
}
