use crate::ids::BackendId;
use crate::{Error, Result};
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    env,
    ffi::OsStr,
    fs::{self, File},
    io::Read,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use uuid::Uuid;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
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
pub struct AgentRef {
    pub(super) path: PathBuf,
    pin: Pin,
    id: Uuid,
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

fn fingerprint(path: &Path) -> Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.mode() & 0o111 == 0 || meta.mode() & 0o002 != 0 {
        return Err(Error::Denied);
    }
    let mut hash = Context::new(&SHA256);
    hash.update(&meta.dev().to_be_bytes());
    hash.update(&meta.ino().to_be_bytes());
    hash.update(path.as_os_str().as_bytes());
    let mut buf = [0; 32768];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    if !Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(path)
        .env_clear()
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::null())
        .status()?
        .success()
    {
        return Err(Error::Denied);
    }
    hash.finish()
        .as_ref()
        .try_into()
        .map_err(|_| Error::Invalid)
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
    let mut dirs: Vec<_> = env::split_paths(path).filter(|p| p.is_absolute()).collect();
    let path_len = dirs.len();
    dirs.extend(
        [
            ".local/bin",
            ".cargo/bin",
            ".antigravity/antigravity/bin",
            ".opencode/bin",
            ".npm-global/bin",
        ]
        .map(|d| home.join(d)),
    );
    if let Ok(entries) = fs::read_dir(home.join(".nvm/versions/node")) {
        let mut nvm = entries
            .flatten()
            .map(|e| e.path().join("bin"))
            .collect::<Vec<_>>();
        nvm.sort();
        dirs.extend(nvm);
    }
    let mut seen = HashSet::new();
    let mut candidates = vec![];
    let mut blocked = false;
    let mut candidate_sources = vec![];
    for (index, dir) in dirs.into_iter().enumerate() {
        let Ok(path) = dir.join(agent.binary()).canonicalize() else {
            continue;
        };
        let Ok(m) = path.metadata() else { continue };
        if !seen.insert((m.dev(), m.ino())) {
            continue;
        }
        if !m.is_file() || path.components().any(|c| c.as_os_str() == "shims") {
            blocked = true;
            continue;
        }
        let Ok(fingerprint) = fingerprint(&path) else {
            blocked = true;
            continue;
        };
        candidate_sources.push(if dir == Path::new("/opt/homebrew/bin") {
            CandidateSource::Homebrew
        } else if dir == Path::new("/usr/local/bin")
            || dir == Path::new("/usr/bin")
            || dir == Path::new("/bin")
        {
            CandidateSource::System
        } else if index < path_len {
            CandidateSource::Path
        } else if dir == home.join(".local/bin") {
            CandidateSource::LocalBin
        } else if dir.starts_with(home.join(".nvm")) {
            CandidateSource::Nvm
        } else {
            CandidateSource::UserTool
        });
        candidates.push(AgentRef {
            path,
            pin: Pin {
                agent,
                profile,
                adapter,
                fingerprint,
            },
            id: Uuid::now_v7(),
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
    pub(super) fn recheck(&self) -> Result<()> {
        if self.path.canonicalize()? != self.path
            || fingerprint(&self.path)? != self.pin.fingerprint
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
impl AgentRef {
    pub(crate) fn fingerprint(&self) -> String {
        self.pin
            .fingerprint
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}
