//! Controlled trust-root and layered executable verification for native CLIs.
use crate::{AgentError::Denied, Result};
use hex_core::{ContentDigest, Sha256};
use std::fs::{File, Metadata};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

pub(super) type Identity = (u64, u64, i64, i64);

#[derive(Clone, Copy, PartialEq, Eq)]
enum RootKind {
    UserHome,
    PackageManager,
}

#[derive(Clone)]
pub(super) struct VerifiedNode {
    pub(super) path: PathBuf,
    pub(super) identity: Identity,
    pub(super) sha256: ContentDigest,
}

pub(super) struct VerifiedOutcome {
    pub(super) identity: Identity,
    pub(super) node: Option<VerifiedNode>,
}

const PKG_ROOTS: [&str; 6] = [
    "/opt/homebrew/bin",
    "/opt/homebrew/Cellar",
    "/usr/local/bin",
    "/usr/local/Cellar",
    "/opt/homebrew/lib/node_modules",
    "/usr/local/lib/node_modules",
];
const USER_ROOTS: [&str; 7] = [
    ".local/bin",
    ".codex/packages/standalone",
    ".local/share/claude/versions",
    ".antigravity/antigravity/bin",
    ".opencode/bin",
    ".cargo/bin",
    ".npm-global/bin",
];

fn identity(m: &Metadata) -> Identity {
    (m.dev(), m.ino(), m.ctime(), m.ctime_nsec())
}

fn current_euid() -> Result<u32> {
    static EUID: OnceLock<Option<u32>> = OnceLock::new();
    EUID.get_or_init(|| {
        let out = Command::new("/usr/bin/id")
            .arg("-u")
            .env_clear()
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let s = std::str::from_utf8(&out.stdout).ok()?;
        out.status
            .success()
            .then(|| s.trim().parse().ok())
            .flatten()
    })
    .ok_or(Denied)
}

fn has_shims(path: &Path) -> bool {
    path.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("shims"))
    })
}

fn is_nvm_bin(path: &Path, home: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(home.join(".nvm/versions/node")) else {
        return false;
    };
    let mut parts = rel.components();
    let v = matches!(parts.next(), Some(Component::Normal(v)) if !v.is_empty());
    let b = matches!(parts.next(), Some(Component::Normal(b)) if b == "bin");
    v && b && parts.next().is_some()
}

fn classify_root(canonical: &Path, home: &Path, node_only: bool) -> Option<RootKind> {
    if is_nvm_bin(canonical, home)
        || (!node_only
            && USER_ROOTS
                .iter()
                .any(|r| canonical.starts_with(home.join(r))))
    {
        return Some(RootKind::UserHome);
    }
    let pkg = if node_only {
        &PKG_ROOTS[..4]
    } else {
        &PKG_ROOTS[..]
    };
    pkg.iter()
        .any(|r| canonical.starts_with(r))
        .then_some(RootKind::PackageManager)
}

fn check_chain(canonical: &Path, home: &Path, kind: RootKind, euid: u32) -> Result<()> {
    if !canonical.is_absolute() || has_shims(canonical) {
        return Err(Denied);
    }
    let mut prefix = PathBuf::new();
    for part in canonical.components() {
        prefix.push(part.as_os_str());
        let meta = prefix.symlink_metadata().map_err(|_| Denied)?;
        let (uid, mode) = (meta.uid(), meta.mode());
        let ok = match kind {
            RootKind::UserHome if prefix.starts_with(home) => uid == euid && mode & 0o022 == 0,
            RootKind::UserHome => {
                (uid == 0 || uid == euid) && (mode & 0o002 == 0 || (uid == 0 && mode & 0o1000 != 0))
            }
            RootKind::PackageManager => (uid == 0 || uid == euid) && mode & 0o002 == 0,
        };
        if !ok {
            return Err(Denied);
        }
    }
    Ok(())
}

fn open_and_hash(path: &Path) -> Result<(Identity, ContentDigest, Vec<u8>)> {
    let mut opts = File::options();
    opts.read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    let mut file = opts.open(path).map_err(|_| Denied)?;
    let meta = file.metadata().map_err(|_| Denied)?;
    let live = path.symlink_metadata().map_err(|_| Denied)?;
    if !meta.is_file()
        || meta.mode() & 0o111 == 0
        || (live.dev(), live.ino()) != (meta.dev(), meta.ino())
        || path.canonicalize().map_err(|_| Denied)? != path
    {
        return Err(Denied);
    }
    let before = identity(&meta);
    let (mut hasher, mut header, mut buf) = (Sha256::new(), Vec::new(), [0u8; 32768]);
    loop {
        let n = file.read(&mut buf).map_err(|_| Denied)?;
        if n == 0 {
            break;
        }
        if header.len() < 256 {
            header.extend_from_slice(&buf[..n.min(256 - header.len())]);
        }
        hasher.update(&buf[..n]);
    }
    (identity(&file.metadata().map_err(|_| Denied)?) == before)
        .then_some((before, hasher.finalize(), header))
        .ok_or(Denied)
}

fn is_native_binary(header: &[u8]) -> bool {
    if cfg!(target_os = "macos") {
        header.len() >= 4
            && matches!(
                &header[..4],
                b"\xcf\xfa\xed\xfe" | b"\xca\xfe\xba\xbe" | b"\xca\xfe\xba\xbf"
            )
    } else {
        header.starts_with(b"\x7fELF")
    }
}

fn classify_shebang(header: &[u8]) -> Option<bool> {
    let rest = header.strip_prefix(b"#!")?;
    let end = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
    let line = std::str::from_utf8(&rest[..end])
        .ok()?
        .trim_end_matches('\r')
        .trim();
    let mut p = line.split_ascii_whitespace();
    match (p.next(), p.next(), p.next()) {
        (Some("/usr/bin/env"), Some("node"), _)
        | (Some("/usr/bin/env"), Some("-S"), Some("node")) => Some(true),
        (Some("/bin/sh" | "/bin/bash"), _, _) => Some(false),
        (Some(prog), _, _) if Path::new(prog).file_name().is_some_and(|n| n == "node") => {
            Some(true)
        }
        _ => None,
    }
}

fn codesign_ok(path: &Path) -> bool {
    !cfg!(target_os = "macos")
        || Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(path)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
}

pub(super) fn verify_path(
    home: &Path,
    canonical_path: &Path,
    expected_sha256: ContentDigest,
    verified_node: Option<(&Path, ContentDigest)>,
) -> Result<VerifiedOutcome> {
    let canonical_home = home.canonicalize().map_err(|_| Denied)?;
    let euid = current_euid()?;
    let kind = classify_root(canonical_path, &canonical_home, false).ok_or(Denied)?;
    check_chain(canonical_path, &canonical_home, kind, euid)?;
    let (id, digest, header) = open_and_hash(canonical_path)?;
    if digest != expected_sha256 {
        return Err(Denied);
    }
    if let Some((node_path, expected_node_sha256)) = verified_node {
        if classify_shebang(&header) != Some(true) {
            return Err(Denied);
        }
        let node_kind = classify_root(node_path, &canonical_home, true).ok_or(Denied)?;
        check_chain(node_path, &canonical_home, node_kind, euid)?;
        let (node_id, node_digest, node_header) = open_and_hash(node_path)?;
        if node_digest != expected_node_sha256 || !is_native_binary(&node_header) {
            return Err(Denied);
        }
        let node = VerifiedNode {
            path: node_path.to_path_buf(),
            identity: node_id,
            sha256: expected_node_sha256,
        };
        return Ok(VerifiedOutcome {
            identity: id,
            node: Some(node),
        });
    }
    let ok = (is_native_binary(&header) && codesign_ok(canonical_path))
        || classify_shebang(&header) == Some(false);
    ok.then_some(VerifiedOutcome {
        identity: id,
        node: None,
    })
    .ok_or(Denied)
}
