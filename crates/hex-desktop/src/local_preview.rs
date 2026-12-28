//! Controlled read-only local file preview (`INV-D68-03`).
//! Pure Rust, zero execution, zero `/usr/bin/open`, `O_NOFOLLOW`, 512 KiB cap.
use crate::{Result, denied, invalid, workspace};
use hex_protocol::{ErrorCode, ProtocolError, SafeU64};
use serde::Serialize;
use std::{
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

pub(crate) const MAX_PREVIEW_BYTES: usize = 512 * 1024;
const ALLOWED_EXTS: &str = "md markdown txt json yaml yml toml log diff patch csv html htm svg mermaid rs ts tsx js jsx py go css sql xml";
const BLOCKED_EXACT: &str = ".ssh .aws .gnupg .kube .docker .hexagon keychains cookies .env .npmrc .netrc .pypirc .git-credentials auth.json credentials";
const BLOCKED_PREFIX: &[&str] = &[".env.", "credentials.", "id_rsa", "id_ed25519", "wallet"];
const BLOCKED_SUFFIX: &[&str] = &[
    ".pem", ".key", ".p12", ".pfx", ".kdbx", ".app", ".sh", ".command", ".pkg", ".dmg",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct LocalPreviewFile {
    pub file_name: String,
    pub display_path: String,
    pub content_utf8: String,
    pub byte_len: SafeU64,
}

fn bad(msg: &'static str) -> ProtocolError {
    ProtocolError::new(ErrorCode::ValidationFailed, msg)
}

fn percent_decode(raw: &str) -> Result<String> {
    let b = raw.as_bytes();
    let hex = |idx: usize| b.get(idx).and_then(|c| (*c as char).to_digit(16));
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        if b[i] == b'%' {
            let (Some(h), Some(l)) = (hex(i + 1), hex(i + 2)) else {
                return Err(bad("Invalid percent-encoding in local path"));
            };
            out.push(((h << 4) | l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| bad("Local path is not valid UTF-8"))
}

fn check_components(path: &Path) -> Result<()> {
    let ok = path.components().all(|c| match c {
        Component::RootDir => true,
        Component::Normal(os) => os.to_str().is_some_and(|name| {
            let s = name.to_ascii_lowercase();
            !s.is_empty()
                && !BLOCKED_EXACT.split(' ').any(|b| b == s)
                && !BLOCKED_PREFIX.iter().any(|p| s.starts_with(p))
                && !BLOCKED_SUFFIX.iter().any(|e| s.ends_with(e))
        }),
        _ => false,
    });
    ok.then_some(()).ok_or_else(denied)
}

fn parse_local_path(raw: &str) -> Result<PathBuf> {
    if raw.is_empty() || raw.len() > 4_096 || raw.chars().any(char::is_control) {
        return Err(bad("Invalid local preview path"));
    }
    let encoded = match raw.split_once("://") {
        Some((s, _)) if !s.eq_ignore_ascii_case("file") => return Err(bad("Only local files")),
        Some((_, r)) if r.starts_with('/') => r.split(['#', '?']).next().unwrap_or(""),
        Some((_, r))
            if r.get(..10)
                .is_some_and(|p| p.eq_ignore_ascii_case("localhost/")) =>
        {
            r[9..].split(['#', '?']).next().unwrap_or("")
        }
        Some(_) => return Err(denied()),
        None if raw
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("file:")) =>
        {
            return Err(bad("Invalid file URI"));
        }
        None => raw,
    };
    let decoded = percent_decode(encoded)?;
    if !decoded.starts_with('/')
        || decoded.contains(['\0', '\\'])
        || decoded.chars().any(char::is_control)
    {
        return Err(bad("Local preview requires a valid absolute path"));
    }
    let path = PathBuf::from(decoded);
    // Accept the system /tmp spelling without following a user-controlled parent.
    Ok(if let Ok(rel) = path.strip_prefix("/tmp") {
        Path::new("/private/tmp").join(rel)
    } else {
        path
    })
}

#[derive(serde::Serialize)]
enum PrivateRequest<'a> {
    ResolveLocalPreviewTarget {
        session_id: &'a str,
        scope_id: &'a str,
        path: &'a Path,
    },
}
#[derive(serde::Deserialize)]
enum PrivateReply {
    WorkspaceTargetResolved {
        canonical_path: PathBuf,
        dev: u64,
        ino: u64,
        is_dir: bool,
    },
    Rejected,
}
pub(crate) async fn preview(
    state: &crate::Desktop,
    args: crate::invoke::ReadLocalPreviewFileArgs,
) -> Result<LocalPreviewFile> {
    let path = parse_local_path(&args.path)?;
    let identity = match (args.session_id, args.scope_id) {
        (Some(sid), Some(scope)) if crate::approval::v7(&sid) && crate::v3::id(&scope) => {
            check_components(&path)?;
            let peer = state.host.bound().await?;
            let mut link = peer.private_link().await?;
            let reply = link
                .private(
                    &PrivateRequest::ResolveLocalPreviewTarget {
                        session_id: &sid,
                        scope_id: &scope,
                        path: &path,
                    },
                    &|| peer.live(),
                )
                .await?;
            link.park();
            let PrivateReply::WorkspaceTargetResolved {
                canonical_path,
                dev,
                ino,
                is_dir: false,
            } = reply
            else {
                return Err(denied());
            };
            if canonical_path != path {
                return Err(denied());
            }
            Some((dev, ino))
        }
        (None, None) => {
            let exports = state.host.home().join(".hexagon/v2/exports");
            if path.parent() != Some(exports.as_path()) {
                return Err(denied());
            }
            check_components(path.strip_prefix(exports).map_err(|_| denied())?)?;
            None
        }
        _ => return Err(denied()),
    };
    crate::files::blocking(move || read_file(path, identity)).await?
}

#[cfg(test)]
pub(crate) fn read_local_preview_file(root: &Path, raw: &str) -> Result<LocalPreviewFile> {
    let path = parse_local_path(raw)?;
    check_components(&path)?;
    if !path.starts_with(root) {
        return Err(denied());
    }
    let m = path
        .symlink_metadata()
        .map_err(|_| ProtocolError::new(ErrorCode::NotFound, "Local file not found"))?;
    read_file(path, Some((m.dev(), m.ino())))
}

fn read_file(path: PathBuf, identity: Option<(u64, u64)>) -> Result<LocalPreviewFile> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    if !ext.is_some_and(|e| ALLOWED_EXTS.split(' ').any(|a| a == e)) {
        return Err(denied());
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(denied)?
        .to_owned();
    let target = path;
    let file = crate::files::open(&target, false)?;
    let meta = file.metadata().map_err(|_| denied())?;
    if meta.mode() & 0o111 != 0 || identity.is_some_and(|id| id != (meta.dev(), meta.ino())) {
        return Err(denied());
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_PREVIEW_BYTES));
    file.take((MAX_PREVIEW_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|_| denied())?;
    if buf.len() > MAX_PREVIEW_BYTES {
        return Err(bad("Local preview file exceeds 512 KiB limit"));
    }
    let content_utf8 = String::from_utf8(buf)
        .ok()
        .filter(|s| !s.contains('\0'))
        .ok_or_else(|| bad("Local preview file is not valid UTF-8"))?;
    if !workspace::non_secret_text(&content_utf8) {
        return Err(ProtocolError::new(
            ErrorCode::SecretRedactionBlocked,
            "Local preview blocked by secret policy",
        ));
    }
    Ok(LocalPreviewFile {
        file_name,
        display_path: target.to_str().ok_or_else(denied)?.to_owned(),
        byte_len: SafeU64::new(content_utf8.len() as u64).map_err(|_| invalid())?,
        content_utf8,
    })
}
