use super::{AssetStore, BeginMedia, Owner, Staged, files};
use crate::{Error, Result};
use hex_protocol::*;
use nix::{
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, SFlag, fstatat},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::Path,
    time::Duration,
};

pub(super) const FOLDER_BYTES: usize = 32 * 1024;
const MAX_SNAPSHOT_HEXIGNORE_BYTES: usize = 4 * 1024;
const ENTRIES: usize = 512;
const FILES: u32 = 500;
const DEPTH: usize = 6;

#[derive(Deserialize, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Directory,
    File,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FolderEntry {
    pub path: String,
    pub kind: EntryKind,
}
#[derive(Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
pub struct FolderSnapshotInput {
    pub entries: Vec<FolderEntry>,
    pub folder_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hexignore_utf8: Option<String>,
}

#[derive(Default, Debug, Serialize, PartialEq, Eq)]
pub struct FolderContextManifest {
    pub tree: Vec<String>,
    pub languages: BTreeMap<&'static str, u32>,
    pub entry_points: Vec<String>,
    pub file_count: u32,
    pub folder_truncated: bool,
}
pub(super) fn safe(name: &str) -> bool {
    let lower = name.to_lowercase();
    !matches!(
        lower.as_str(),
        "" | "."
            | ".."
            | ".git"
            | ".hg"
            | ".svn"
            | ".hexagon"
            | ".ssh"
            | ".gnupg"
            | ".aws"
            | ".kube"
            | ".npmrc"
            | ".netrc"
            | "node_modules"
            | "target"
            | "dist"
            | "build"
            | ".next"
            | "__pycache__"
            | ".ds_store"
            | "thumbs.db"
    ) && !lower.starts_with(".env")
        && !lower.starts_with(".hex-write-")
        && !lower.ends_with(".pem")
        && name.len() <= 255
        && !name.contains(['/', ':', '\\'])
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}'))
        && hex_core::SecretRedactor::new().inspect(name).is_ok()
}

impl FolderContextManifest {
    fn walk(&mut self, dir: &File, prefix: &str, depth: usize) -> Result<()> {
        // Keep the lexically first names even when readdir order changes.
        let mut names = BTreeSet::new();
        let remaining = ENTRIES - self.tree.len();
        for e in files::listing(dir)?.iter() {
            let e = e.map_err(|_| Error::Denied)?;
            let Ok(name) = e.file_name().to_str() else {
                continue;
            };
            if !safe(name) {
                continue;
            }
            let m = fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|_| Error::Denied)?;
            let kind = match SFlag::from_bits_truncate(m.st_mode) & SFlag::S_IFMT {
                SFlag::S_IFREG if m.st_nlink == 1 => false,
                SFlag::S_IFDIR => true,
                _ => continue,
            };
            names.insert((name.to_owned(), kind));
            if names.len() > remaining {
                names.pop_last();
            }
        }
        for (name, is_dir) in names {
            if self.folder_truncated {
                break;
            }
            let path = format!("{prefix}{name}");
            self.push(path.clone(), is_dir, depth)?;
            if is_dir && !self.folder_truncated {
                let sub = File::from(
                    openat(
                        dir,
                        name.as_str(),
                        OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
                        Mode::empty(),
                    )
                    .map_err(|_| Error::Denied)?,
                );
                self.walk(&sub, &format!("{path}/"), depth + 1)?;
            }
        }
        Ok(())
    }
}
impl FolderContextManifest {
    /// Only for an already authorized native picker root. No RPC accepts a path.
    pub fn index(root: &Path) -> Result<Self> {
        let mut input = Self::default();
        input.walk(&files::directory(root)?, "", 1)?;
        Ok(input)
    }
    pub fn from_snapshot(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > FOLDER_BYTES {
            return Err(Error::Invalid);
        }
        let input: FolderSnapshotInput =
            serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        if !input
            .hexignore_utf8
            .as_deref()
            .is_none_or(|s| s.len() <= MAX_SNAPSHOT_HEXIGNORE_BYTES && !s.contains('\0'))
        {
            return Err(Error::Invalid);
        }
        let mut paths = BTreeMap::new();
        for FolderEntry { path, kind } in input.entries {
            if !path.split('/').all(safe)
                || path
                    .rsplit_once('/')
                    .is_some_and(|(parent, _)| paths.get(parent) != Some(&EntryKind::Directory))
                || paths.insert(path, kind).is_some()
            {
                return Err(Error::Invalid);
            }
        }
        let mut m = Self::default();
        let mut paths: Vec<_> = paths.into_iter().collect();
        paths.sort_by(|a, b| a.0.split('/').cmp(b.0.split('/')));
        for (path, kind) in paths {
            if m.folder_truncated {
                break;
            }
            let depth = path.split('/').count();
            m.push(path, kind == EntryKind::Directory, depth)?;
        }
        m.folder_truncated |= input.folder_truncated;
        Ok(m)
    }
    fn push(&mut self, path: String, directory: bool, depth: usize) -> Result<()> {
        let name = path.rsplit('/').next().ok_or(Error::Invalid)?;
        let entry = !directory
            && matches!(
                name,
                "Cargo.toml"
                    | "main.rs"
                    | "lib.rs"
                    | "package.json"
                    | "main.py"
                    | "index.js"
                    | "index.ts"
                    | "main.go"
                    | "README.md"
                    | "pyproject.toml"
                    | "go.mod"
            );
        let lang = match name.rsplit_once('.').map(|(_, ext)| ext) {
            Some("rs") => "Rust",
            Some("ts" | "tsx") => "TypeScript",
            Some("js" | "jsx") => "JavaScript",
            Some("py") => "Python",
            Some("go") => "Go",
            Some("swift") => "Swift",
            Some("java") => "Java",
            Some("h" | "c" | "cpp") => "C/C++",
            _ => "Other",
        };
        if directory {
            self.tree.push(format!("{path}/"))
        } else {
            self.file_count += 1;
            *self.languages.entry(lang).or_default() += 1;
            if entry {
                self.entry_points.push(path.clone())
            }
            self.tree.push(path);
        }
        let size = self.encode()?.len();
        if size > FOLDER_BYTES {
            self.tree.pop();
            if !directory {
                self.file_count -= 1;
                if let Some(n) = self.languages.get_mut(lang) {
                    *n -= 1;
                    if *n == 0 {
                        self.languages.remove(lang);
                    }
                }
                if entry {
                    self.entry_points.pop();
                }
            }
        }
        self.folder_truncated = depth >= DEPTH
            || size >= FOLDER_BYTES
            || self.file_count >= FILES
            || self.tree.len() >= ENTRIES;
        Ok(())
    }
    pub(super) fn encode(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|_| Error::Invalid)
    }
}

impl AssetStore {
    pub fn stage_folder(
        &self,
        owner: Owner,
        session: &SessionId,
        name: &str,
        bytes: &[u8],
        ttl: Duration,
    ) -> Result<Staged> {
        self.stage(
            owner,
            BeginMedia {
                purpose: AttachmentPurpose::ComposerAttachment,
                session_id: Some(session.clone()),
                asset_kind: AttachmentKind::Folder,
                display_name: name.into(),
                mime_type: "application/json".into(),
                byte_len: SafeU64::new(bytes.len() as u64).map_err(|_| Error::Invalid)?,
                sha256: Sha256Hex::new(files::digest(bytes)),
            },
            bytes,
            ttl,
        )
    }
}

#[cfg(test)]
mod w32b1_tests {
    use super::*;

    #[test]
    fn from_snapshot_accepts_bounded_hexignore_and_rejects_oversize_or_nul() -> Result<()> {
        let with_rules = serde_json::to_vec(&FolderSnapshotInput {
            entries: vec![FolderEntry {
                path: "README.md".into(),
                kind: EntryKind::File,
            }],
            folder_truncated: false,
            hexignore_utf8: Some("build/\n*.log\n".into()),
        })
        .map_err(|_| Error::Invalid)?;
        let manifest = FolderContextManifest::from_snapshot(&with_rules)?;
        assert_eq!(manifest.file_count, 1);
        assert_eq!(manifest.tree, vec!["README.md".to_owned()]);

        let legacy = br#"{"entries":[{"path":"README.md","kind":"file"}],"folder_truncated":false}"#;
        assert_eq!(FolderContextManifest::from_snapshot(legacy)?.file_count, 1);

        let oversized = serde_json::to_vec(&FolderSnapshotInput {
            entries: Vec::new(),
            folder_truncated: false,
            hexignore_utf8: Some("a".repeat(MAX_SNAPSHOT_HEXIGNORE_BYTES + 1)),
        })
        .map_err(|_| Error::Invalid)?;
        assert!(matches!(
            FolderContextManifest::from_snapshot(&oversized),
            Err(Error::Invalid)
        ));

        let with_nul = serde_json::to_vec(&FolderSnapshotInput {
            entries: Vec::new(),
            folder_truncated: false,
            hexignore_utf8: Some("ok\0bad".into()),
        })
        .map_err(|_| Error::Invalid)?;
        assert!(matches!(
            FolderContextManifest::from_snapshot(&with_nul),
            Err(Error::Invalid)
        ));
        Ok(())
    }
}
