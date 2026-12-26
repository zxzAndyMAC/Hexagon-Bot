//! Independent directory grants. A host pins and re-checks the selected
//! directory before each use. This policy never computes a shared root.
use crate::{PrivacyShield, WorkspaceScopeId, validate_workspace_rel_path};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RootFingerprint {
    pub scope_id: WorkspaceScopeId,
    pub generation: u64,
    pub dev_ino: (u64, u64),
}

/// Host attestation for one authorized, canonical, no-follow directory.
pub struct CheckedRoot<'a> {
    pub alias: &'a str,
    pub path: &'a str,
    pub fingerprint: RootFingerprint,
    pub read_only: bool,
    pub shield: &'a PrivacyShield,
}

pub struct WorkspaceSetSpec<'a> {
    roots: Vec<CheckedRoot<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootAccess {
    ReadFile,
    ReadDirectory,
    WriteFile,
    WriteDirectory,
}

pub struct ResolvedWorkspacePath<'a, 'p> {
    pub root: &'a CheckedRoot<'a>,
    pub relative: &'p str,
}

impl<'a> WorkspaceSetSpec<'a> {
    pub fn new(primary: CheckedRoot<'a>, linked: Vec<CheckedRoot<'a>>) -> Option<Self> {
        if linked.len() >= 8 {
            return None;
        }
        let mut roots: Vec<CheckedRoot<'a>> = Vec::with_capacity(1 + linked.len());
        for root in std::iter::once(primary).chain(linked) {
            let path = root.path.strip_prefix('/')?;
            if !(1..=32).contains(&root.alias.len())
                || !root
                    .alias
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
                || validate_workspace_rel_path(path, false).is_err()
            {
                return None;
            }
            for other in &roots {
                if root.alias == other.alias
                    || root.fingerprint.scope_id == other.fingerprint.scope_id
                    || root.fingerprint.dev_ino == other.fingerprint.dev_ino
                    || Path::new(root.path).starts_with(other.path)
                    || Path::new(other.path).starts_with(root.path)
                {
                    return None;
                }
            }
            roots.push(root);
        }
        Some(Self { roots })
    }

    pub fn primary(&self) -> &CheckedRoot<'a> {
        &self.roots[0]
    }

    /// None for a missing/revoked binding, changed generation or replaced inode.
    pub fn resolve<'p>(
        &self,
        uri: &'p str,
        current: Option<RootFingerprint>,
        access: RootAccess,
    ) -> Option<ResolvedWorkspacePath<'_, 'p>> {
        use RootAccess::*;
        let (alias, relative) = uri.split_once("://")?;
        let root = self.roots.iter().find(|r| r.alias == alias)?;
        let directory = matches!(access, ReadDirectory | WriteDirectory);
        if root.fingerprint != current?
            || (root.read_only && matches!(access, WriteFile | WriteDirectory))
            || relative.contains(['%', '?', '#'])
            || !root.shield.evaluate(relative, directory).is_allowed()
        {
            return None;
        }
        Some(ResolvedWorkspacePath { root, relative })
    }
}
