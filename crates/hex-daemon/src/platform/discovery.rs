use crate::ids::BackendId;
use crate::{Error, Result};
use hex_core::ContentDigest;
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    env,
    ffi::OsStr,
    fs::{self, File, Metadata},
    io::Read,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, OnceLock},
};
use uuid::Uuid;

type Identity = (u64, u64, i64, i64);

const PACKAGE_ROOTS: [&str; 6] = [
    "/opt/homebrew/bin",
    "/opt/homebrew/Cellar",
    "/opt/homebrew/lib/node_modules",
    "/usr/local/bin",
    "/usr/local/Cellar",
    "/usr/local/lib/node_modules",
];

const PACKAGE_NODE_ROOTS: [&str; 4] = [
    "/opt/homebrew/bin",
    "/opt/homebrew/Cellar",
    "/usr/local/bin",
    "/usr/local/Cellar",
];

const USER_HOME_ROOTS: [&str; 7] = [
    ".local/bin",
    ".codex/packages/standalone",
    ".local/share/claude/versions",
    ".antigravity/antigravity/bin",
    ".opencode/bin",
    ".cargo/bin",
    ".npm-global/bin",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrustTier {
    SignedMachO,
    ControlledScript,
    UserLocalUnsigned,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RootKind {
    UserHome,
    PackageManager,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VerifiedNode {
    pub(crate) path: PathBuf,
    pub(crate) sha256: ContentDigest,
    pub(crate) identity: Identity,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Debug)]
pub enum Agent {
    Codex,
    Claude,
    OpenCode,
    Devin,
    Agy,
    Gemini,
}
impl Agent {
    pub fn binary(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::OpenCode => "opencode",
            Self::Devin => "devin",
            Self::Agy => "agy",
            Self::Gemini => "gemini",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Installation {
    Missing,
    Blocked,
    Ambiguous,
    Available,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Auth {
    Unknown,
    SignedOut,
    Configured,
    Authenticated,
    Expired,
    NotRequired,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Protocol {
    Unknown,
    Cli,
    Acp,
    Incompatible,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Pin {
    fingerprint: [u8; 32],
    agent: Agent,
    profile: BackendId,
    adapter: u32,
}
#[derive(Clone)]
pub struct AgentRef {
    pub(super) path: PathBuf,
    home: PathBuf,
    source: PathBuf,
    source_identity: Identity,
    identity: Identity,
    pin: Pin,
    id: Uuid,
    trust_tier: TrustTier,
    in_controlled_root: bool,
    binary_sha256: ContentDigest,
    verified_node: Option<VerifiedNode>,
}
impl AgentRef {
    pub fn pin(&self) -> Pin {
        self.pin
    }
    pub fn id(&self) -> Uuid {
        self.id
    }
    pub fn agent(&self) -> Agent {
        self.pin.agent
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub(crate) fn trust_tier(&self) -> TrustTier {
        self.trust_tier
    }
    pub(crate) fn in_controlled_root(&self) -> bool {
        self.in_controlled_root
    }
    pub(crate) fn binary_sha256(&self) -> ContentDigest {
        self.binary_sha256
    }
    pub(crate) fn verified_node(&self) -> Option<&VerifiedNode> {
        self.verified_node.as_ref()
    }
    pub(crate) fn command(&self) -> Result<Command> {
        self.recheck()?;
        let mut cmd = if let Some(node) = &self.verified_node {
            let mut c = Command::new(&node.path);
            c.arg(&self.path);
            c
        } else {
            Command::new(&self.path)
        };
        cmd.env_clear().env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        Ok(cmd)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CandidateSource {
    Path,
    LocalBin,
    Homebrew,
    System,
    UserTool,
    Nvm,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InspectionReason {
    PublisherUnverified,
    NoCandidate,
    SelectionRequired,
    VerificationFailed,
}
pub struct Inspection {
    pub observed_at: u64,
    pub reason: InspectionReason,
    pub candidate_sources: Vec<CandidateSource>,
    pub installation: Installation,
    pub auth: Auth,
    pub protocol: Protocol,
    candidates: Vec<AgentRef>,
    selected: Option<usize>,
}
impl Inspection {
    pub fn count(&self) -> usize {
        self.candidates.len()
    }
    pub fn candidate(&self, index: usize) -> Option<&AgentRef> {
        self.candidates.get(index)
    }
    pub fn choose(mut self, index: usize) -> Result<AgentRef> {
        if index >= self.count() {
            return Err(Error::Denied);
        }
        Ok(self.candidates.swap_remove(index))
    }
    pub fn selected(self) -> Result<AgentRef> {
        let index = self.selected.ok_or(Error::Denied)?;
        self.choose(index)
    }
}

fn identity(meta: &Metadata) -> Identity {
    (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
}

fn has_shims(path: &Path) -> bool {
    path.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("shims"))
    })
}

fn is_nvm_bin(path: &Path, home: &Path) -> bool {
    let base = home.join(".nvm/versions/node");
    let Ok(rel) = path.strip_prefix(&base) else {
        return false;
    };
    let mut parts = rel.components();
    matches!(parts.next(), Some(Component::Normal(ver)) if !ver.is_empty())
        && matches!(parts.next(), Some(Component::Normal(bin)) if bin == "bin")
        && parts.next().is_some()
}

fn classify_controlled_root(canonical: &Path, home: &Path) -> Option<RootKind> {
    if is_nvm_bin(canonical, home)
        || USER_HOME_ROOTS
            .iter()
            .any(|rel| canonical.starts_with(home.join(rel)))
    {
        return Some(RootKind::UserHome);
    }
    if PACKAGE_ROOTS.iter().any(|root| canonical.starts_with(root)) {
        return Some(RootKind::PackageManager);
    }
    None
}

fn classify_node_root(canonical: &Path, home: &Path) -> Option<RootKind> {
    if is_nvm_bin(canonical, home) {
        return Some(RootKind::UserHome);
    }
    if PACKAGE_NODE_ROOTS
        .iter()
        .any(|root| canonical.starts_with(root))
    {
        return Some(RootKind::PackageManager);
    }
    None
}

fn check_chain(canonical: &Path, home: &Path, kind: RootKind) -> Result<()> {
    if !canonical.is_absolute() || has_shims(canonical) {
        return Err(Error::Denied);
    }
    let euid = nix::unistd::geteuid().as_raw();
    let mut prefix = PathBuf::new();
    for component in canonical.components() {
        prefix.push(component.as_os_str());
        let meta = prefix.symlink_metadata().map_err(|_| Error::Denied)?;
        let uid = meta.uid();
        let mode = meta.mode();
        match kind {
            RootKind::UserHome if prefix.starts_with(home) => {
                if uid != euid || mode & 0o022 != 0 {
                    return Err(Error::Denied);
                }
            }
            RootKind::UserHome => {
                let sticky_root = uid == 0 && mode & 0o1000 != 0;
                if (uid != 0 && uid != euid) || (mode & 0o002 != 0 && !sticky_root) {
                    return Err(Error::Denied);
                }
            }
            RootKind::PackageManager => {
                if (uid != 0 && uid != euid) || mode & 0o002 != 0 {
                    return Err(Error::Denied);
                }
            }
        }
    }
    Ok(())
}

fn digest_from_ctx(ctx: Context) -> Result<ContentDigest> {
    let bytes: [u8; 32] = ctx
        .finish()
        .as_ref()
        .try_into()
        .map_err(|_| Error::Invalid)?;
    Ok(ContentDigest::from_bytes(bytes))
}

fn update_identity(ctx: &mut Context, id: Identity) {
    // Pin dev + ino (stable across same-inode renames); live recheck() still enforces full ctime.
    ctx.update(&id.0.to_be_bytes());
    ctx.update(&id.1.to_be_bytes());
}

fn open_and_read_file(
    path: &Path,
    extra: Option<&mut Context>,
) -> Result<(Identity, ContentDigest, Vec<u8>)> {
    let mut file = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Error::Denied)?;
    let meta = file.metadata().map_err(|_| Error::Denied)?;
    if !meta.is_file() || meta.mode() & 0o111 == 0 {
        return Err(Error::Denied);
    }
    let live = path.symlink_metadata().map_err(|_| Error::Denied)?;
    if (live.dev(), live.ino()) != (meta.dev(), meta.ino())
        || path.canonicalize().map_err(|_| Error::Denied)? != path
    {
        return Err(Error::Denied);
    }
    let before = identity(&meta);
    let mut hash = Context::new(&SHA256);
    let mut header = Vec::new();
    let mut buf = [0u8; 32768];
    let mut extra = extra;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if header.len() < 256 {
            let take = (256 - header.len()).min(n);
            header.extend_from_slice(&buf[..take]);
        }
        hash.update(&buf[..n]);
        if let Some(ctx) = extra.as_deref_mut() {
            ctx.update(&buf[..n]);
        }
    }
    if identity(&file.metadata().map_err(|_| Error::Denied)?) != before {
        return Err(Error::Denied);
    }
    Ok((before, digest_from_ctx(hash)?, header))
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

fn shebang_line(header: &[u8]) -> Option<&str> {
    let rest = header.strip_prefix(b"#!")?;
    let end = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
    std::str::from_utf8(&rest[..end])
        .ok()
        .map(|s| s.trim_end_matches('\r').trim())
}

enum ShebangKind<'a> {
    EnvNode,
    ExplicitNode(&'a Path),
    SystemShell,
}

fn classify_shebang(header: &[u8]) -> Option<ShebangKind<'_>> {
    let line = shebang_line(header)?;
    let mut parts = line.split_ascii_whitespace();
    match (parts.next(), parts.next(), parts.next()) {
        (Some("/usr/bin/env"), Some("node"), _) => Some(ShebangKind::EnvNode),
        (Some("/usr/bin/env"), Some("-S"), Some("node")) => Some(ShebangKind::EnvNode),
        (Some("/bin/sh" | "/bin/bash"), _, _) => Some(ShebangKind::SystemShell),
        (Some(prog), _, _) if Path::new(prog).file_name().is_some_and(|n| n == "node") => {
            Some(ShebangKind::ExplicitNode(Path::new(prog)))
        }
        _ => None,
    }
}

fn codesign_ok(path: &Path) -> bool {
    if !cfg!(target_os = "macos") {
        return true;
    }
    super::probe::run_bounded(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(path),
        Path::new("/"),
        super::probe::PROBE_TIMEOUT,
    )
    .is_ok_and(|output| output.success)
}

fn resolve_controlled_node(
    explicit: Option<&Path>,
    home: &Path,
    pin_ctx: &mut Context,
) -> Result<VerifiedNode> {
    let mut candidates = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p.to_path_buf());
    } else {
        candidates.push(PathBuf::from("/opt/homebrew/bin/node"));
        candidates.push(PathBuf::from("/usr/local/bin/node"));
        if let Ok(entries) = fs::read_dir(home.join(".nvm/versions/node")) {
            let mut nvm: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path().join("bin/node"))
                .collect();
            nvm.sort();
            nvm.reverse();
            candidates.extend(nvm);
        }
    }
    for candidate in candidates {
        if has_shims(&candidate) {
            continue;
        }
        let Ok(canonical) = candidate.canonicalize() else {
            continue;
        };
        let Some(kind) = classify_node_root(&canonical, home) else {
            continue;
        };
        if check_chain(&canonical, home, kind).is_err() {
            continue;
        }
        let mut node_ctx = pin_ctx.clone();
        let Ok((id, sha256, header)) = open_and_read_file(&canonical, Some(&mut node_ctx)) else {
            continue;
        };
        if !is_native_binary(&header) {
            continue;
        }
        *pin_ctx = node_ctx;
        return Ok(VerifiedNode {
            path: canonical,
            sha256,
            identity: id,
        });
    }
    Err(Error::Denied)
}

#[derive(Clone)]
struct VerifiedCandidate {
    fingerprint: [u8; 32],
    identity: Identity,
    trust_tier: TrustTier,
    in_controlled_root: bool,
    binary_sha256: ContentDigest,
    verified_node: Option<VerifiedNode>,
}

type VerifyKey = (Agent, PathBuf, Identity, u64, u32, bool);
type VerifySlot = Arc<OnceLock<Option<VerifiedCandidate>>>;
static VERIFY_CACHE: OnceLock<Mutex<HashMap<VerifyKey, VerifySlot>>> = OnceLock::new();

impl Pin {
    pub(crate) fn display_digest(&self, path: &Path, stamp: &str) -> Option<String> {
        let meta = path.symlink_metadata().ok()?;
        let id = identity(&meta);
        if !meta.is_file()
            || path.canonicalize().ok()? != path
            || format!("{id:?}:{id:?}:None") != stamp
        {
            return None;
        }
        Some(self.digest())
    }

    fn digest(&self) -> String {
        self.fingerprint
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    // Reject contradictions in evidence already collected by the L2 launcher.
    // A miss leaves the route unavailable until the worker verifies it.
    pub(crate) fn preflight(
        &self,
        agent: Agent,
        profile: BackendId,
        path: &Path,
        binary: Option<ContentDigest>,
    ) -> Result<()> {
        if self.agent != agent || self.profile != profile || self.adapter != 1 {
            return Err(Error::Denied);
        }
        let Some(cache) = VERIFY_CACHE.get() else {
            return Ok(());
        };
        let (id, len, mode, _) = stat_executable_nofollow(path)?;
        let key = (agent, path.to_owned(), id, len, mode, true);
        let cache = cache.lock().map_err(|_| Error::Stopped)?;
        if let Some(known) = cache.get(&key).and_then(|slot| slot.get()) {
            let known = known.as_ref().ok_or(Error::Denied)?;
            if known.fingerprint != self.fingerprint
                || binary.is_some_and(|d| d != known.binary_sha256)
            {
                return Err(Error::Denied);
            }
        }
        Ok(())
    }
}

fn stat_executable_nofollow(path: &Path) -> Result<(Identity, u64, u32, [u8; 4])> {
    let mut file = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Error::Denied)?;
    let meta = file.metadata().map_err(|_| Error::Denied)?;
    if !meta.is_file() || meta.mode() & 0o111 == 0 {
        return Err(Error::Denied);
    }
    let live = path.symlink_metadata().map_err(|_| Error::Denied)?;
    if (live.dev(), live.ino()) != (meta.dev(), meta.ino())
        || path.canonicalize().map_err(|_| Error::Denied)? != path
    {
        return Err(Error::Denied);
    }
    let mut magic = [0u8; 4];
    let _ = file.read(&mut magic);
    Ok((identity(&meta), meta.len(), meta.mode(), magic))
}

fn verify_candidate_uncached(
    agent: Agent,
    home: &Path,
    canonical: &Path,
    in_controlled_root: bool,
    magic: [u8; 4],
) -> Result<VerifiedCandidate> {
    let native_hint = is_native_binary(&magic);
    let mut pin_ctx = Context::new(&SHA256);
    let (read_res, signed) = std::thread::scope(|scope| {
        let cs = native_hint.then(|| scope.spawn(|| codesign_ok(canonical)));
        let read_res = open_and_read_file(canonical, Some(&mut pin_ctx));
        let signed = cs.and_then(|h| h.join().ok()).unwrap_or(false);
        (read_res, signed)
    });
    let (id, binary_sha256, header) = read_res?;

    if is_native_binary(&header) {
        let signed = if native_hint {
            signed
        } else {
            codesign_ok(canonical)
        };
        if signed {
            update_identity(&mut pin_ctx, id);
            pin_ctx.update(canonical.as_os_str().as_bytes());
            let fp: [u8; 32] = pin_ctx
                .finish()
                .as_ref()
                .try_into()
                .map_err(|_| Error::Invalid)?;
            return Ok(VerifiedCandidate {
                fingerprint: fp,
                identity: id,
                trust_tier: TrustTier::SignedMachO,
                in_controlled_root,
                binary_sha256,
                verified_node: None,
            });
        }
        if agent == Agent::OpenCode
            && in_controlled_root
            && canonical.starts_with(home.join(".opencode/bin"))
        {
            pin_ctx.update(b"hex-user-local-unsigned-v1");
            update_identity(&mut pin_ctx, id);
            pin_ctx.update(canonical.as_os_str().as_bytes());
            let fp: [u8; 32] = pin_ctx
                .finish()
                .as_ref()
                .try_into()
                .map_err(|_| Error::Invalid)?;
            return Ok(VerifiedCandidate {
                fingerprint: fp,
                identity: id,
                trust_tier: TrustTier::UserLocalUnsigned,
                in_controlled_root: true,
                binary_sha256,
                verified_node: None,
            });
        }
        return Err(Error::Denied);
    }

    if !in_controlled_root {
        return Err(Error::Denied);
    }

    match classify_shebang(&header) {
        Some(ShebangKind::EnvNode) => {
            let node = resolve_controlled_node(None, home, &mut pin_ctx)?;
            pin_ctx.update(b"hex-script-node-v1");
            update_identity(&mut pin_ctx, id);
            update_identity(&mut pin_ctx, node.identity);
            pin_ctx.update(canonical.as_os_str().as_bytes());
            pin_ctx.update(node.path.as_os_str().as_bytes());
            let fp: [u8; 32] = pin_ctx
                .finish()
                .as_ref()
                .try_into()
                .map_err(|_| Error::Invalid)?;
            Ok(VerifiedCandidate {
                fingerprint: fp,
                identity: id,
                trust_tier: TrustTier::ControlledScript,
                in_controlled_root: true,
                binary_sha256,
                verified_node: Some(node),
            })
        }
        Some(ShebangKind::ExplicitNode(node_path)) => {
            let node = resolve_controlled_node(Some(node_path), home, &mut pin_ctx)?;
            pin_ctx.update(b"hex-script-node-v1");
            update_identity(&mut pin_ctx, id);
            update_identity(&mut pin_ctx, node.identity);
            pin_ctx.update(canonical.as_os_str().as_bytes());
            pin_ctx.update(node.path.as_os_str().as_bytes());
            let fp: [u8; 32] = pin_ctx
                .finish()
                .as_ref()
                .try_into()
                .map_err(|_| Error::Invalid)?;
            Ok(VerifiedCandidate {
                fingerprint: fp,
                identity: id,
                trust_tier: TrustTier::ControlledScript,
                in_controlled_root: true,
                binary_sha256,
                verified_node: Some(node),
            })
        }
        Some(ShebangKind::SystemShell) => {
            pin_ctx.update(b"hex-script-shell-v1");
            update_identity(&mut pin_ctx, id);
            pin_ctx.update(canonical.as_os_str().as_bytes());
            let fp: [u8; 32] = pin_ctx
                .finish()
                .as_ref()
                .try_into()
                .map_err(|_| Error::Invalid)?;
            Ok(VerifiedCandidate {
                fingerprint: fp,
                identity: id,
                trust_tier: TrustTier::ControlledScript,
                in_controlled_root: true,
                binary_sha256,
                verified_node: None,
            })
        }
        None => Err(Error::Denied),
    }
}

fn verify_candidate(
    agent: Agent,
    home: &Path,
    canonical: &Path,
    allow_legacy_signed_home: bool,
) -> Result<VerifiedCandidate> {
    let controlled = classify_controlled_root(canonical, home);
    let (kind, in_controlled_root) = match controlled {
        Some(k) => (k, true),
        None if allow_legacy_signed_home && canonical.starts_with(home) => {
            (RootKind::UserHome, false)
        }
        None => return Err(Error::Denied),
    };
    check_chain(canonical, home, kind)?;
    let (id, len, mode, magic) = stat_executable_nofollow(canonical)?;
    let key = (
        agent,
        canonical.to_path_buf(),
        id,
        len,
        mode,
        in_controlled_root,
    );
    let store = VERIFY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let slot = store
        .lock()
        .ok()
        .map(|mut map| {
            if map.len() >= 64 && !map.contains_key(&key) {
                map.clear();
            }
            Arc::clone(map.entry(key.clone()).or_default())
        })
        .unwrap_or_default();
    let cached = slot
        .get_or_init(|| {
            verify_candidate_uncached(agent, home, canonical, in_controlled_root, magic).ok()
        })
        .clone();
    let Some(cand) = cached else {
        return Err(Error::Denied);
    };
    if let Some(node) = &cand.verified_node {
        let node_ok = classify_node_root(&node.path, home).is_some_and(|nk| {
            check_chain(&node.path, home, nk).is_ok()
                && stat_executable_nofollow(&node.path)
                    .is_ok_and(|(nid, _, _, _)| nid == node.identity)
        });
        if !node_ok {
            if let Ok(mut map) = store.lock() {
                map.remove(&key);
            }
            return verify_candidate_uncached(agent, home, canonical, in_controlled_root, magic);
        }
    }
    Ok(cand)
}

/// The host supplies a trusted home and search path. No shell, shim,
/// authentication or version command is executed during discovery.
pub fn inspect(
    agent: Agent,
    home: &Path,
    path: &OsStr,
    profile: BackendId,
    adapter: u32,
    pin: Option<Pin>,
) -> Result<Inspection> {
    if !home.is_absolute() {
        return Err(Error::Invalid);
    }
    let canonical_home = home.canonicalize().map_err(|_| Error::Invalid)?;
    let mut dirs: Vec<_> = env::split_paths(path).filter(|p| p.is_absolute()).collect();
    let path_len = dirs.len();
    dirs.extend(
        [
            ".local/bin",
            ".codex/packages/standalone/current/bin",
            ".cargo/bin",
            ".antigravity/antigravity/bin",
            ".opencode/bin",
            ".npm-global/bin",
        ]
        .map(|d| canonical_home.join(d)),
    );
    if let Ok(entries) = fs::read_dir(canonical_home.join(".nvm/versions/node")) {
        let mut nvm = entries
            .flatten()
            .map(|e| e.path().join("bin"))
            .collect::<Vec<_>>();
        nvm.sort();
        dirs.extend(nvm);
    }
    let local_bin = canonical_home.join(".local/bin");
    let mut seen = HashSet::new();
    let mut candidates = vec![];
    let mut blocked = false;
    let mut candidate_sources = vec![];
    for (index, dir) in dirs.into_iter().enumerate() {
        let raw_candidate = dir.join(agent.binary());
        let Ok(source) = raw_candidate.symlink_metadata() else {
            continue;
        };
        if has_shims(&raw_candidate) {
            blocked = true;
            continue;
        }
        let Ok(canonical) = raw_candidate.canonicalize() else {
            continue;
        };
        if has_shims(&canonical) {
            blocked = true;
            continue;
        }
        let allow_legacy_signed_home =
            dir == local_bin || (agent == Agent::Devin && index < path_len);
        let Ok(verified) =
            verify_candidate(agent, &canonical_home, &canonical, allow_legacy_signed_home)
        else {
            blocked = true;
            continue;
        };
        if !seen.insert((verified.identity.0, verified.identity.1)) {
            continue;
        }
        candidate_sources.push(if dir == Path::new("/opt/homebrew/bin") {
            CandidateSource::Homebrew
        } else if dir == Path::new("/usr/local/bin")
            || dir == Path::new("/usr/bin")
            || dir == Path::new("/bin")
        {
            CandidateSource::System
        } else if index < path_len {
            CandidateSource::Path
        } else if dir == local_bin {
            CandidateSource::LocalBin
        } else if dir.starts_with(canonical_home.join(".nvm")) {
            CandidateSource::Nvm
        } else {
            CandidateSource::UserTool
        });
        candidates.push(AgentRef {
            path: canonical,
            source: raw_candidate,
            source_identity: identity(&source),
            identity: verified.identity,
            home: canonical_home.clone(),
            pin: Pin {
                agent,
                profile,
                adapter,
                fingerprint: verified.fingerprint,
            },
            id: Uuid::now_v7(),
            trust_tier: verified.trust_tier,
            in_controlled_root: verified.in_controlled_root,
            binary_sha256: verified.binary_sha256,
            verified_node: verified.verified_node,
        });
    }
    let selected = match pin {
        Some(p) => candidates.iter().position(|c| c.pin == p),
        None if candidates.len() == 1 => Some(0),
        _ => None,
    };
    let installation = match (selected, candidates.len(), blocked) {
        (Some(_), _, _) => Installation::Available,
        (_, 0, true) => Installation::Blocked,
        (_, 0, false) => Installation::Missing,
        _ => Installation::Ambiguous,
    };
    Ok(Inspection {
        observed_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::Invalid)?
            .as_millis()
            .try_into()
            .map_err(|_| Error::Invalid)?,
        reason: match installation {
            Installation::Available => InspectionReason::PublisherUnverified,
            Installation::Missing => InspectionReason::NoCandidate,
            Installation::Ambiguous => InspectionReason::SelectionRequired,
            Installation::Blocked => InspectionReason::VerificationFailed,
        },
        candidate_sources,
        installation,
        auth: Auth::Unknown,
        protocol: Protocol::Unknown,
        candidates,
        selected,
    })
}

pub fn inspect_system(
    agent: Agent,
    profile: BackendId,
    adapter: u32,
    pin: Option<Pin>,
) -> Result<Inspection> {
    let home = PathBuf::from(env::var_os("HOME").ok_or(Error::Denied)?);
    let mut path = env::var_os("PATH").unwrap_or_default();
    path.push(":/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin");
    inspect(agent, &home, &path, profile, adapter, pin)
}
impl AgentRef {
    // Metadata can invalidate a snapshot, but can never authorize an exec.
    pub(crate) fn current_identity(&self) -> bool {
        let matches = |path: &Path, expected| {
            path.symlink_metadata()
                .is_ok_and(|m| m.is_file() && identity(&m) == expected)
        };
        matches(&self.path, self.identity)
            && self
                .source
                .symlink_metadata()
                .is_ok_and(|m| identity(&m) == self.source_identity)
            && self
                .source
                .canonicalize()
                .is_ok_and(|path| path == self.path)
            && self
                .verified_node
                .as_ref()
                .is_none_or(|n| matches(&n.path, n.identity))
    }

    pub(crate) fn identity_stamp(&self) -> String {
        let node = self.verified_node.as_ref().map(|n| n.identity);
        format!("{:?}:{:?}:{node:?}", self.source_identity, self.identity)
    }

    pub(crate) fn verify_content(&self) -> Result<()> {
        self.recheck()?;
        let (id, digest, _) = open_and_read_file(&self.path, None)?;
        if id != self.identity || digest != self.binary_sha256 {
            return Err(Error::Stale);
        }
        if let Some(node) = &self.verified_node {
            let (id, digest, _) = open_and_read_file(&node.path, None)?;
            if id != node.identity || digest != node.sha256 {
                return Err(Error::Stale);
            }
        }
        Ok(())
    }

    pub(super) fn recheck(&self) -> Result<()> {
        if !self.current_identity() {
            return Err(Error::Denied);
        }
        let verified = verify_candidate(
            self.pin.agent,
            &self.home,
            &self.path,
            !self.in_controlled_root,
        )?;
        if verified.fingerprint != self.pin.fingerprint
            || verified.binary_sha256 != self.binary_sha256
            || verified.verified_node != self.verified_node
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
impl AgentRef {
    pub(crate) fn fingerprint(&self) -> String {
        self.pin.digest()
    }
}

/// ROOT binds the workspace subtree. Strict parents get only literal metadata access.
pub fn native_sandbox_policy(root: &Path) -> Result<String> {
    native_sandbox_policy_with_relay(root, None)
}

pub fn native_sandbox_policy_with_relay(
    root: &Path,
    relay: Option<&hex_agent::live::inference_relay::Relay>,
) -> Result<String> {
    native_launch_policy(root, None, relay)
}

/// Only the final PROGRAM, SCRIPT and INTERPRETER bindings participate in path lookup.
pub fn native_launch_policy(
    root: &Path,
    roles: Option<[&Path; 3]>,
    relay: Option<&hex_agent::live::inference_relay::Relay>,
) -> Result<String> {
    let port = relay
        .map(|r| r.active_port())
        .transpose()
        .map_err(|_| Error::Denied)?;
    sandbox_policy(root, port, roles)
}

fn checked_parent(path: &Path) -> Result<&Path> {
    let parent = path.parent().ok_or(Error::Denied)?;
    let depth = parent.components().skip(1).count();
    let text = path.to_str().ok_or(Error::Denied)?;
    if depth > 64
        || text
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\\' | '\u{2028}' | '\u{2029}'))
        || path.canonicalize()?.as_os_str() != path.as_os_str()
    {
        return Err(Error::Denied);
    }
    Ok(parent)
}

fn sandbox_policy(
    root: &Path,
    relay_port: Option<u16>,
    roles: Option<[&Path; 3]>,
) -> Result<String> {
    let network = match relay_port {
        None => String::new(),
        Some(port @ 1024..) => {
            format!(r#" (allow network-outbound (remote tcp "localhost:{port}"))"#)
        }
        Some(_) => return Err(Error::Denied),
    };
    let parent = checked_parent(root)?;
    if Path::new("/private/tmp").starts_with(root) || !root.is_dir() {
        return Err(Error::Denied);
    }
    let mut seen = HashSet::from(["/", "/private", "/private/tmp"]);
    let mut metadata = String::new();
    let mut parents = vec![parent];
    for file in roles.into_iter().flatten() {
        let dir = checked_parent(file)?;
        if !file.is_file() {
            return Err(Error::Denied);
        }
        parents.push(dir);
    }
    for dir in parents {
        for path in dir.ancestors() {
            let path = path.to_str().ok_or(Error::Denied)?;
            if seen.insert(path) {
                metadata.push_str(&format!(
                    r#" (allow file-read-metadata (literal "{path}"))"#
                ));
            }
        }
    }
    let ancestors = "/[^/]+".repeat(parent.components().skip(1).count());
    Ok(format!(
        r#"(version 1)
            (deny default)
            (allow process-exec (literal (param "PROGRAM")) (literal (param "INTERPRETER")))
            (allow file-read-data (literal "/"))
            (allow file-read-metadata (literal "/") (subpath (param "ROOT")))
            (allow file-read-metadata (literal "/private") (literal "/private/tmp")){metadata}
            (allow file-read* file-map-executable
                (literal (param "PROGRAM")) (literal (param "SCRIPT")) (literal (param "INTERPRETER"))
                (subpath "/usr/lib") (subpath "/System/Library")
                (subpath "/System/Volumes/Preboot/Cryptexes/OS/usr/lib"))
            (allow file-read* (subpath (param "ROOT")) (literal "/dev/null")
                (literal "/dev/urandom") (literal "/dev/random"))
            (deny file-read-data (require-all (subpath (param "ROOT"))
                (require-any (regex #"^{ancestors}(/[^/]+)*/(\.[^/]+|credentials\..*|secrets\..*|service-account\.json|terraform\.tfstate.*|id_[^/]+)(/|$)")
                    (regex #"\.(pem|key|p12|pfx|jks|keystore|kdbx|ovpn|ppk|age|gpg|asc)$"))))
            (allow file-read* file-write* (subpath (param "PRIVATE")))
            (allow sysctl-read){network}"#
    ))
}

// Only this pinned build was measured. Shared objects are not preference domains.
const CODEX_0_177_4_SHA256: &str =
    "6d04966587a2a8e4673cb93d1e2ea42c750b272b30abfa03c69e70a32012dd53";

fn codex_sync_rules() -> String {
    let uid = nix::unistd::geteuid().as_raw();
    format!(
        r#" (allow file-read-metadata (literal "/etc")) (allow ipc-posix-shm-read-data (ipc-posix-name "apple.cfprefs.{uid}v1")) (allow ipc-posix-shm-read-data (ipc-posix-name "apple.cfprefs.daemonv1")) (allow mach-lookup (global-name "com.apple.cfprefsd.daemon") (global-name "com.apple.cfprefsd.agent"))"#
    )
}

// Even approved native operations are committed by the daemon. A CLI can
// ignore its own tool flags, so it never receives a writable checkout.
impl AgentRef {
    pub(crate) fn confined(
        &self,
        binding: &hex_agent::live::NativeBinding,
        cmd: std::process::Command,
        staging: &tempfile::TempDir,
        relay: Option<&hex_agent::live::inference_relay::Relay>,
    ) -> crate::Result<std::process::Command> {
        use crate::Error::Denied;
        use std::{os::unix::process::CommandExt, process::Stdio};
        self.verify_content()?;
        let program = self.verified_node().map_or(self.path(), |node| &node.path);
        let root = binding.root.symlink_metadata()?;
        if !cfg!(target_os = "macos")
            || (root.dev(), root.ino()) != binding.identity
            || binding.private_home.canonicalize()? != binding.private_home
            || binding.binary != self.binary_sha256()
            || cmd.get_current_dir() != Some(binding.root.as_path())
            || self.trust_tier() == TrustTier::UserLocalUnsigned
            || !self.in_controlled_root()
            || cmd.get_program() != program.as_os_str()
            || binding.ade.is_some()
        {
            return Err(Denied);
        }
        // sandbox-exec accepts a path. Do not let a last-moment rename of
        // that path substitute another program between verification and exec.
        let dir = staging.path().canonicalize()?;
        let pin = |name: &str, source: &Path, digest| -> crate::Result<_> {
            let target = dir.join(name);
            let mut src = File::options()
                .read(true)
                .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
                .open(source)?;
            if !src.metadata()?.is_file() {
                return Err(Denied);
            }
            let mut out = File::options()
                .write(true)
                .create_new(true)
                .mode(0o500)
                .open(&target)?;
            std::io::copy(&mut src, &mut out)?;
            drop(out);
            let (_, actual, header) = open_and_read_file(&target, None)?;
            if actual != digest || target.symlink_metadata()?.mode() & 0o777 != 0o500 {
                return Err(Denied);
            }
            Ok((target, header))
        };
        let (script, header) = pin(self.agent().binary(), self.path(), binding.binary)?;
        let mut args = cmd.get_args();
        let executable = if let Some(node) = self.verified_node() {
            if args.next() != Some(self.path().as_os_str()) {
                return Err(Denied);
            }
            pin("node", &node.path, node.sha256)?.0
        } else {
            script.clone()
        };
        let program = executable.as_path();
        let interpreter =
            if self.trust_tier() != TrustTier::ControlledScript || self.verified_node().is_some() {
                program
            } else if header.starts_with(b"#!/bin/bash\n") {
                Path::new("/bin/bash")
            } else if header.starts_with(b"#!/bin/sh\n") {
                Path::new("/bin/sh")
            } else {
                return Err(Denied);
            };
        let mut policy = native_launch_policy(
            &binding.root,
            Some([program, script.as_path(), interpreter]),
            relay,
        )?;
        let codex_sync = relay.is_some()
            && self.agent() == Agent::Codex
            && binding.protocol == hex_agent::live::NativeProtocol::CodexAppServer
            && self.trust_tier() == TrustTier::SignedMachO
            && self.verified_node().is_none()
            && binding.binary.to_hex() == CODEX_0_177_4_SHA256
            && cmd
                .get_args()
                .take(3)
                .eq(["app-server", "--listen", "stdio://"].map(OsStr::new));
        if codex_sync {
            policy.push_str(&codex_sync_rules());
        }
        let mut sandbox = Command::new("/usr/bin/sandbox-exec");
        for (name, path) in [
            ("PROGRAM", program),
            ("INTERPRETER", interpreter),
            ("SCRIPT", script.as_path()),
            ("ROOT", binding.root.as_path()),
            ("PRIVATE", binding.private_home.as_path()),
        ] {
            sandbox
                .arg("-D")
                .arg(format!("{name}={}", path.to_str().ok_or(Denied)?));
        }
        sandbox.arg("-p").arg(policy).arg(program);
        if self.verified_node().is_some() {
            sandbox.arg(&script);
        }
        sandbox
            .args(args)
            .current_dir(&binding.root)
            .env_clear()
            .env("HOME", &binding.private_home)
            .env("TMPDIR", &binding.private_home)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        if binding.protocol == hex_agent::live::NativeProtocol::ClaudeStream {
            sandbox.env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
        }
        if binding.protocol == hex_agent::live::NativeProtocol::CodexAppServer {
            sandbox.env("CODEX_HOME", binding.private_home.join(".codex"));
        }
        if let Some(relay) = relay {
            relay
                .configure(&mut sandbox, &binding.private_home)
                .map_err(|_| Denied)?;
            // Only the Codex relay configurator supplies this key after env_clear.
            if codex_sync
                && !sandbox.get_envs().any(|(key, value)| {
                    key == "HEX_RELAY_TOKEN" && value.is_some_and(|v| !v.is_empty())
                })
            {
                return Err(Denied);
            }
        }
        Ok(sandbox)
    }
}

// This sink never forwards or authenticates. Inspect only the first request line.
#[cfg(all(test, target_os = "macos"))]
#[test]
#[ignore = "B4b D23 only: one explicitly authorized offline Agy observation"]
fn agy_confined_offline_observation() -> std::result::Result<(), Box<dyn std::error::Error>> {
    use serde_json::{Value, json};
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        os::unix::{fs::PermissionsExt, process::CommandExt},
        process::Stdio,
        time::{Duration, Instant},
    };
    let home = env::home_dir().ok_or(Error::Denied)?.canonicalize()?;
    let source = PathBuf::from(env::var_os("HEX_B4B_AGY_BINARY").ok_or(Error::Denied)?);
    let verified = verify_candidate(Agent::Agy, &home, &source, false)?;
    if verified.trust_tier != TrustTier::SignedMachO || !source.ends_with("agy") {
        return Err(Error::Denied.into());
    }
    let tmp = tempfile::tempdir_in("/tmp")?;
    let base = tmp.path().canonicalize()?;
    let program = base.join("agy");
    fs::copy(&source, &program)?;
    fs::set_permissions(&program, fs::Permissions::from_mode(0o500))?;
    if open_and_read_file(&program, None)?.1 != verified.binary_sha256 {
        return Err(Error::Stale.into());
    }
    let root = base.join("empty");
    let private = base.join("private");
    for dir in [&root, &private] {
        fs::create_dir(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        assert_eq!(dir.symlink_metadata()?.permissions().mode() & 0o777, 0o700);
        assert!(dir.read_dir()?.next().is_none());
    }
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    for (name, path) in [
        ("ROOT", &root),
        ("PRIVATE", &private),
        ("PROGRAM", &program),
        ("SCRIPT", &program),
        ("INTERPRETER", &program),
    ] {
        cmd.arg("-D").arg(format!("{name}={}", path.display()));
    }
    let mut child = cmd
        .arg("-p")
        .arg(sandbox_policy(
            &root,
            Some(addr.port()),
            Some([program.as_path(); 3]),
        )?)
        .arg(program)
        .args(["acp", "--sandbox", "--no-server", "--cloud_code_endpoint"])
        .arg(format!("http://{addr}"))
        .arg("--app-data-dir")
        .arg(private.join("agy-data"))
        .arg("--gemini-dir")
        .arg(private.join(".gemini"))
        .args(["--disable-telemetry", "--log-file", "/dev/null"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("HOME", &private)
        .env("TMPDIR", &private)
        .current_dir(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let mut input = child.stdin.take().ok_or(Error::Stopped)?;
    let output = child.stdout.take().ok_or(Error::Stopped)?;
    let outcome = std::thread::scope(|scope| {
        let acp = scope.spawn(move || -> Option<&'static str> {
            let mut lines = BufReader::new(output.take(65536)).lines();
            let mut session = Value::Null;
            for (id, method) in [(1, "initialize"), (2, "session/new"), (3, "session/prompt")] {
                let params = match id {
                    1 => json!({"protocolVersion":1,"clientCapabilities":{}}),
                    2 => json!({"cwd":root,"mcpServers":[]}),
                    _ => json!({"sessionId":session,"prompt":[{"type":"text","text":"Reply OK"}]}),
                };
                let rpc = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
                writeln!(input, "{rpc}").ok()?;
                loop {
                    let v: Value = serde_json::from_str(&lines.next()?.ok()?).ok()?;
                    if v["id"] != id || v.get("method").is_some() {
                        continue;
                    }
                    if let Some(e) = v.get("error") {
                        return Some(if e["code"] == -32000 {
                            "ACP authentication required"
                        } else {
                            "ACP rejected before inference"
                        });
                    }
                    if id == 2 {
                        session = v["result"]["sessionId"].clone();
                        session.as_str()?;
                    }
                    break;
                }
            }
            None
        });
        let until = Instant::now() + Duration::from_secs(12);
        let mut observed = None;
        while Instant::now() < until {
            if let Ok((mut stream, _)) = listener.accept() {
                if stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .is_ok()
                {
                    let mut line = zeroize::Zeroizing::new(Vec::new());
                    let _ = BufReader::new((&mut stream).take(512)).read_until(b'\n', &mut line);
                    observed = Some(
                        if line.starts_with(b"POST /v1internal:")
                            && line.ends_with(b" HTTP/1.1\r\n")
                        {
                            "Cloud Code HTTP/1.1 POST observed, authorization unproven"
                        } else {
                            "other transport or operation observed"
                        },
                    );
                }
                break;
            }
            if acp.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = child.kill();
        child.wait()?;
        let result = acp.join().map_err(|_| Error::Stopped)?;
        Ok::<_, Error>(
            observed
                .or(result)
                .unwrap_or("no inference request observed"),
        )
    })?;
    writeln!(
        std::io::stderr(),
        "Agy offline probe: {outcome}. Lease denied."
    )?;
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn relay_contract_codex_metadata_ab() -> std::result::Result<(), Box<dyn std::error::Error>> {
    super::relay_contract::codex_ab(AgentRef::confined)
}
