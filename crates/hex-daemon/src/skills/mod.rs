//! Trusted host supplies mount points and resolution context. Discovery
//! yields untrusted summaries only, never executable instructions or permits.
pub mod commands;
use crate::{
    Error, Result,
    auth::{AuthGate, Session, workspace},
};
use hex_core::{AutonomyLevel, Revision, SecretRedactor, harness_primitives::*, sha256};
use nix::{
    fcntl::{OFlag, openat},
    sys::stat::Mode,
};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
pub struct Summary {
    pub manifest: SkillManifest,
    pub slash: Option<SlashCommandSpec>,
    pub hook: Option<HookSpec>,
}
struct Root {
    scope: SkillScope,
    path: PathBuf,
    identity: String,
    shield: Option<hex_core::PrivacyShield>,
}
pub struct Catalog<'a> {
    gate: &'a AuthGate,
    session: &'a Session,
    generation: u64,
    roots: Vec<Root>,
    bindings: Vec<(SkillScope, SkillBinding, bool)>,
}
fn trusted(path: &Path) -> Result<fs::Metadata> {
    let m = path.symlink_metadata()?;
    if path.canonicalize()?.as_os_str() != path.as_os_str()
        || m.uid() != nix::unistd::geteuid().as_raw()
        || m.mode() & 0o022 != 0
    {
        return Err(Error::Denied);
    }
    Ok(m)
}
// Walk from an open ancestor so a symlink swap cannot redirect a later
// component between canonicalization and the open of SKILL.md.
fn child(parent: &fs::File, name: &std::ffi::OsStr, flags: OFlag) -> Result<fs::File> {
    Ok(fs::File::from(
        openat(
            parent,
            name,
            flags | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
            Mode::empty(),
        )
        .map_err(|_| Error::Denied)?,
    ))
}
fn directory(path: &Path) -> Result<fs::File> {
    let mut fd = fs::File::open("/")?;
    for part in path.strip_prefix("/").map_err(|_| Error::Denied)?.iter() {
        fd = child(&fd, part, OFlag::O_DIRECTORY)?;
    }
    Ok(fd)
}
fn matches_file(path: &Path, file: &fs::File) -> Result<()> {
    let m = trusted(path)?;
    let actual = file.metadata()?;
    if m.dev() != actual.dev() || m.ino() != actual.ino() {
        return Err(Error::Denied);
    }
    Ok(())
}
const MAX_SKILL_BYTES: u64 = 64 * 1024;

fn read_document(fd: &fs::File, root: &Path, name: &str) -> Result<String> {
    let dir = root.join(name);
    let path = dir.join("SKILL.md");
    let before = trusted(&path)?;
    if !before.is_file() || before.nlink() != 1 {
        return Err(Error::Denied);
    }
    let folder = child(fd, name.as_ref(), OFlag::O_DIRECTORY)?;
    matches_file(&dir, &folder)?;
    let file = child(&folder, "SKILL.md".as_ref(), OFlag::O_RDONLY)?;
    let opened = file.metadata()?;
    if (before.dev(), before.ino()) != (opened.dev(), opened.ino()) {
        return Err(Error::Denied);
    }
    let mut data = String::new();
    (&file)
        .take(MAX_SKILL_BYTES + 1)
        .read_to_string(&mut data)?;
    matches_file(&path, &file)?;
    matches_file(&dir, &folder)?;
    if file.metadata()?.nlink() != 1 {
        return Err(Error::Denied);
    }
    if data.len() as u64 > MAX_SKILL_BYTES || data.contains('\0') {
        return Err(Error::Invalid);
    }
    SecretRedactor::new()
        .inspect(&data)
        .map_err(|_| Error::Denied)?;
    SecretRedactor::new()
        .inspect_workspace_source(&data)
        .map_err(|_| Error::Denied)?;
    Ok(data)
}

/// Resolve only the bound global file. No workspace or bot overrides participate.
pub(crate) fn read_global_skill(root: &Path, name: &str) -> Result<(Summary, String)> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
    {
        return Err(Error::Denied);
    }
    let fd = directory(root)?;
    matches_file(root, &fd)?;
    let data = read_document(&fd, root, name)?;
    matches_file(root, &fd)?;
    let entry = parse(&data, SkillScope::Global)?;
    if entry.0.manifest.name() != name {
        return Err(Error::Denied);
    }
    Ok(entry)
}

#[test]
fn global_skill_rejects_links_path_traversal_and_writable_files() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?.join("skills");
    let dir = root.join("demo");
    fs::create_dir_all(&dir)?;
    let file = dir.join("SKILL.md");
    let body = "---
name: demo
description: Review
---
Review this";
    fs::write(&file, body)?;
    let (entry, _) = read_global_skill(&root, "demo")?;
    assert_eq!(entry.manifest.content_digest(), sha256(body.as_bytes()));
    assert!(read_global_skill(&root, "../skills/demo").is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o666))?;
    assert!(read_global_skill(&root, "demo").is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    let other = tmp.path().join("outside");
    fs::rename(&file, &other)?;
    symlink(&other, &file)?;
    assert!(read_global_skill(&root, "demo").is_err());
    fs::remove_file(&file)?;
    fs::rename(&other, &file)?;
    fs::rename(&dir, &other)?;
    symlink(&other, dir)?;
    assert!(read_global_skill(&root, "demo").is_err());
    Ok(())
}

/// The caller supplies an identity-checked workspace descriptor and live shield.
pub(crate) fn read_workspace_skill(
    base: &fs::File,
    path: &Path,
    rel: &str,
    shield: &hex_core::PrivacyShield,
) -> Result<String> {
    if !hex_core::privacy_shield::is_safe_workspace_skill_path(rel, false)
        || shield.evaluate_skill_readable(rel, false).is_blocked()
    {
        return Err(Error::Denied);
    }
    let name = rel.split('/').nth(2).ok_or(Error::Denied)?;
    let meta = child(base, ".hexagon".as_ref(), OFlag::O_DIRECTORY)?;
    let skills = child(&meta, "skills".as_ref(), OFlag::O_DIRECTORY)?;
    let root = path.join(".hexagon/skills");
    matches_file(&path.join(".hexagon"), &meta)?;
    matches_file(&root, &skills)?;
    let data = read_document(&skills, &root, name)?;
    matches_file(&root, &skills)?;
    matches_file(&path.join(".hexagon"), &meta)?;
    Ok(data)
}

/// Fail-closed physical + `.hexignore` + direct-child validation for read-only `.hexagon/skills`
/// discovery commands. Rejects symlinks, group/world-writable dirs, foreign UIDs, broken
/// `.hexignore`, and any direct child that is a symlink, high-risk segment, or ignored/secret.
pub(crate) fn verify_workspace_skill_discovery_dir(
    base: &fs::File,
    path: &Path,
    shield: &hex_core::PrivacyShield,
) -> Result<()> {
    use nix::fcntl::AtFlags;
    use nix::sys::stat::fstatat;
    if matches!(shield.state(), hex_core::HexignoreState::Error { .. })
        || !shield
            .evaluate_skill_readable(".hexagon", true)
            .is_allowed()
        || !shield
            .evaluate_skill_readable(".hexagon/skills", true)
            .is_allowed()
    {
        return Err(Error::Denied);
    }
    let meta_path = path.join(".hexagon");
    let root = meta_path.join("skills");
    let meta = child(base, ".hexagon".as_ref(), OFlag::O_DIRECTORY)?;
    let skills = child(&meta, "skills".as_ref(), OFlag::O_DIRECTORY)?;
    matches_file(&meta_path, &meta)?;
    matches_file(&root, &skills)?;
    let mut listing = nix::dir::Dir::openat(
        &skills,
        ".",
        OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| Error::Denied)?;
    let redactor = SecretRedactor::new();
    for item in listing.iter() {
        let item = item.map_err(|_| Error::Denied)?;
        let name = item.file_name().to_str().map_err(|_| Error::Denied)?;
        if matches!(name, "." | "..") {
            continue;
        }
        let st = fstatat(&skills, name, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|_| Error::Denied)?;
        let kind = st.st_mode & nix::libc::S_IFMT;
        if name == ".DS_Store" {
            if kind != nix::libc::S_IFREG || st.st_nlink != 1 {
                return Err(Error::Denied);
            }
            continue;
        }
        if kind == nix::libc::S_IFLNK
            || hex_core::is_builtin_high_risk_segment(name)
            || redactor.inspect(name).is_err()
        {
            return Err(Error::Denied);
        }
        let is_dir = kind == nix::libc::S_IFDIR;
        if !shield
            .evaluate_skill_readable(&format!(".hexagon/skills/{name}"), is_dir)
            .is_allowed()
        {
            return Err(Error::Denied);
        }
    }
    matches_file(&root, &skills)?;
    matches_file(&meta_path, &meta)?;
    Ok(())
}

fn visible(scope: SkillScope, c: &SkillResolutionContext) -> bool {
    match scope {
        SkillScope::Global => true,
        SkillScope::Workspace(w) => Some(w) == c.workspace_scope_id,
        SkillScope::Bot(b) => Some(b) == c.target_bot,
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanMode {
    Strict,
    SkipMalformed,
    Lenient,
}

impl<'a> Catalog<'a> {
    pub fn new(gate: &'a AuthGate, session: &'a Session) -> Result<Self> {
        Ok(Self {
            gate,
            session,
            generation: gate.local_generation(session)?,
            roots: vec![],
            bindings: vec![],
        })
    }
    fn check(&self) -> Result<()> {
        if self.gate.local_generation(self.session)? != self.generation {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub fn mount(&mut self, scope: SkillScope, path: &Path) -> Result<()> {
        if self.roots.iter().any(|r| r.scope == scope) {
            return Err(Error::Denied);
        }
        self.mount_pick(scope, path)
    }
    pub(crate) fn mount_pick(&mut self, scope: SkillScope, path: &Path) -> Result<()> {
        self.mount_filtered(scope, path, None)
    }
    pub(crate) fn mount_filtered(
        &mut self,
        scope: SkillScope,
        path: &Path,
        shield: Option<hex_core::PrivacyShield>,
    ) -> Result<()> {
        self.check()?;
        if matches!(scope, SkillScope::Workspace(_)) && path.ends_with(".hexagon/skills") {
            // The workspace metadata directory can redirect the entire
            // catalog if another user can replace entries in it.
            let parent = path.parent().ok_or(Error::Denied)?;
            if !trusted(parent)?.is_dir() {
                return Err(Error::Denied);
            }
        }
        if !trusted(path)?.is_dir() || self.roots.iter().any(|r| r.path == path) {
            return Err(Error::Denied);
        }
        self.roots.push(Root {
            scope,
            path: path.into(),
            identity: workspace::fingerprint(path)?,
            shield,
        });
        Ok(())
    }
    fn scan(&self, c: &SkillResolutionContext, mode: ScanMode) -> Result<Vec<(Summary, String)>> {
        self.check()?;
        let mut found = vec![];
        for root in self.roots.iter().filter(|r| visible(r.scope, c)) {
            if !trusted(&root.path)?.is_dir()
                || workspace::fingerprint(&root.path)? != root.identity
            {
                return Err(Error::Denied);
            }
            let fd = directory(&root.path)?;
            matches_file(&root.path, &fd)?;
            let mut listing = nix::dir::Dir::openat(
                &fd,
                ".",
                OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| Error::Denied)?;
            for item in listing.iter() {
                let item = item.map_err(|_| Error::Denied)?;
                let read = || -> Result<_> {
                    let name = item.file_name().to_str().map_err(|_| Error::Invalid)?;
                    if matches!(name, "." | "..") {
                        return Ok(None);
                    }
                    if root.shield.as_ref().is_some_and(|shield| {
                        shield
                            .evaluate_skill_readable(
                                &format!(".hexagon/skills/{name}/SKILL.md"),
                                false,
                            )
                            .is_blocked()
                    }) {
                        return Ok(None);
                    }
                    let dir = root.path.join(name);
                    if !trusted(&dir)?.is_dir() {
                        return Ok(None);
                    }
                    let path = dir.join("SKILL.md");
                    match path.symlink_metadata() {
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                        Err(e) => return Err(e.into()),
                        _ => (),
                    }
                    let data = read_document(&fd, &root.path, name)?;
                    let entry = parse(&data, root.scope)?;
                    if dir.file_name().and_then(|n| n.to_str()) != Some(entry.0.manifest.name()) {
                        return Err(Error::Denied);
                    }
                    Ok(Some(entry))
                };
                match read() {
                    Ok(Some(entry)) => {
                        if found.len() >= 256 {
                            return Err(Error::Denied);
                        }
                        found.push(entry);
                    }
                    Ok(None) => {}
                    Err(_) if mode == ScanMode::Lenient => continue,
                    Err(Error::Invalid) if mode == ScanMode::SkipMalformed => continue,
                    Err(e) => return Err(e),
                }
            }
            matches_file(&root.path, &fd)?;
            if workspace::fingerprint(&root.path)? != root.identity {
                return Err(Error::Denied);
            }
        }
        self.dedup_entries(found)
    }

    fn dedup_entries(&self, mut found: Vec<(Summary, String)>) -> Result<Vec<(Summary, String)>> {
        found.sort_by_key(|(s, _)| {
            (
                s.manifest.name().to_owned(),
                match s.manifest.scope() {
                    SkillScope::Global => 0,
                    SkillScope::Workspace(_) => 1,
                    SkillScope::Bot(_) => 2,
                },
            )
        });
        // Each source passed the same ownership, no-follow and digest
        // checks. Within one context, equal names in a layer are adjacent.
        // Equivalent Git copies are one skill. A divergent working copy
        // must not win by traversal order, even during later consumption.
        let mut unique: Vec<(Summary, String)> = Vec::with_capacity(found.len());
        for entry in found {
            if let Some((prev, _)) = unique.last()
                && prev.manifest.scope() == entry.0.manifest.scope()
                && prev.manifest.name() == entry.0.manifest.name()
            {
                if prev.manifest.content_digest() != entry.0.manifest.content_digest() {
                    return Err(Error::Denied);
                }
                continue;
            }
            unique.push(entry);
        }
        self.check()?;
        Ok(unique)
    }

    /// Targeted single-skill scan: validates ONLY `<root>/<name>/SKILL.md` across mounted
    /// visible roots so unrelated malformed siblings never poison valid skill binding/injection,
    /// while remaining 100% fail-closed on the target's own frontmatter, links, perms, secrets,
    /// `.hexignore`, and cross-worktree digest divergence.
    fn scan_target(
        &self,
        c: &SkillResolutionContext,
        name: &str,
    ) -> Result<Vec<(Summary, String)>> {
        self.check()?;
        if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
            return Err(Error::Denied);
        }
        if !hex_core::privacy_shield::is_safe_workspace_skill_dir_name(name) {
            return Ok(Vec::new());
        }
        let mut found = Vec::new();
        for root in self.roots.iter().filter(|r| visible(r.scope, c)) {
            if !trusted(&root.path)?.is_dir()
                || workspace::fingerprint(&root.path)? != root.identity
            {
                return Err(Error::Denied);
            }
            let fd = directory(&root.path)?;
            matches_file(&root.path, &fd)?;
            if root.shield.as_ref().is_some_and(|shield| {
                shield
                    .evaluate_skill_readable(&format!(".hexagon/skills/{name}/SKILL.md"), false)
                    .is_blocked()
            }) {
                matches_file(&root.path, &fd)?;
                continue;
            }
            let dir = root.path.join(name);
            match dir.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    matches_file(&root.path, &fd)?;
                    continue;
                }
                Err(e) => return Err(e.into()),
                Ok(_) => {
                    if !trusted(&dir)?.is_dir() {
                        return Err(Error::Denied);
                    }
                }
            }
            let path = dir.join("SKILL.md");
            match path.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    matches_file(&root.path, &fd)?;
                    continue;
                }
                Err(e) => return Err(e.into()),
                Ok(_) => {}
            }
            let data = read_document(&fd, &root.path, name)?;
            let entry = parse(&data, root.scope)?;
            if dir.file_name().and_then(|n| n.to_str()) != Some(entry.0.manifest.name()) {
                return Err(Error::Denied);
            }
            found.push(entry);
            matches_file(&root.path, &fd)?;
            if workspace::fingerprint(&root.path)? != root.identity {
                return Err(Error::Denied);
            }
        }
        self.dedup_entries(found)
    }

    /// Scoped conflict check for `CreateSkill`: checks `<root>/<name>` via `symlink_metadata()`
    /// FIRST (blocking creation over even a malformed or symlinked directory), then leniently
    /// checks unrelated siblings in `target_scope` only.
    pub(crate) fn has_entry_in_scope(
        &self,
        c: &SkillResolutionContext,
        target_scope: SkillScope,
        name: &str,
    ) -> Result<bool> {
        self.check()?;
        if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
            return Err(Error::Invalid);
        }
        for root in self
            .roots
            .iter()
            .filter(|r| r.scope == target_scope && visible(r.scope, c))
        {
            if !trusted(&root.path)?.is_dir()
                || workspace::fingerprint(&root.path)? != root.identity
            {
                return Err(Error::Denied);
            }
            let dir = root.path.join(name);
            match dir.symlink_metadata() {
                Ok(_) => return Ok(true),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        let found = self.scan(c, ScanMode::Lenient)?;
        Ok(found
            .iter()
            .any(|(s, _)| s.manifest.scope() == target_scope && s.manifest.name() == name))
    }

    pub fn discover(&self, c: &SkillResolutionContext) -> Result<Vec<Summary>> {
        Ok(self
            .scan(c, ScanMode::Strict)?
            .into_iter()
            .map(|(s, _)| s)
            .collect())
    }
    pub(crate) fn discover_skip_malformed(
        &self,
        c: &SkillResolutionContext,
    ) -> Result<Vec<Summary>> {
        Ok(self
            .scan(c, ScanMode::SkipMalformed)?
            .into_iter()
            .map(|(s, _)| s)
            .collect())
    }
    pub(crate) fn discover_lenient(&self, c: &SkillResolutionContext) -> Result<Vec<Summary>> {
        Ok(self
            .scan(c, ScanMode::Lenient)?
            .into_iter()
            .map(|(s, _)| s)
            .collect())
    }
    pub(crate) fn discover_target(
        &self,
        c: &SkillResolutionContext,
        name: &str,
    ) -> Result<Vec<Summary>> {
        Ok(self
            .scan_target(c, name)?
            .into_iter()
            .map(|(s, _)| s)
            .collect())
    }
    fn bind_with_candidates(&mut self, b: SkillBinding, all: Vec<Summary>) -> Result<()> {
        let same = |x: &SkillBinding| x.target == b.target && x.skill_name == b.skill_name;
        let (scope, hook) = if !b.enabled {
            self.bindings
                .iter()
                .find(|(_, x, _)| same(x))
                .map(|(s, _, hook)| (*s, *hook))
                .unwrap_or((SkillScope::Global, false))
        } else {
            let mut candidates = all.iter().filter(|s| {
                s.manifest.name() == b.skill_name && s.manifest.content_digest() == b.content_digest
            });
            let candidate = candidates.next().ok_or(Error::Denied)?;
            let scope = candidate.manifest.scope();
            if candidates.next().is_some()
                || matches!(scope,SkillScope::Bot(id) if b.target!=SkillBindingTarget::Bot(id))
            {
                return Err(Error::Denied);
            }
            (scope, candidate.hook.is_some())
        };
        self.bindings.retain(|(_, x, _)| !same(x));
        self.bindings.push((scope, b, hook));
        Ok(())
    }
    pub fn bind(&mut self, c: &SkillResolutionContext, b: SkillBinding) -> Result<()> {
        self.check()?;
        if matches!(b.target,SkillBindingTarget::Bot(id) if Some(id)!=c.target_bot) {
            return Err(Error::Denied);
        }
        let all = if b.enabled {
            self.discover(c)?
        } else {
            Vec::new()
        };
        self.bind_with_candidates(b, all)
    }
    pub(crate) fn bind_target(
        &mut self,
        c: &SkillResolutionContext,
        b: SkillBinding,
    ) -> Result<()> {
        self.check()?;
        if matches!(b.target,SkillBindingTarget::Bot(id) if Some(id)!=c.target_bot) {
            return Err(Error::Denied);
        }
        let all = if b.enabled {
            self.discover_target(c, &b.skill_name)?
        } else {
            Vec::new()
        };
        self.bind_with_candidates(b, all)
    }
    fn inject_from(
        &self,
        c: &SkillResolutionContext,
        name: &str,
        entries: Vec<(Summary, String)>,
    ) -> Result<String> {
        let (scope, b, had_hook) = self
            .bindings
            .iter()
            .filter(|(_, b, _)| {
                b.skill_name == name
                    && match b.target {
                        SkillBindingTarget::Global => true,
                        SkillBindingTarget::Bot(id) => Some(id) == c.target_bot,
                    }
            })
            .max_by_key(|(_, b, _)| matches!(b.target, SkillBindingTarget::Bot(_)))
            .ok_or(Error::Denied)?;
        if !visible(*scope, c) {
            return Err(Error::Denied);
        }
        let (entry, body) = entries
            .into_iter()
            .find(|(s, _)| {
                s.manifest.name() == name
                    && s.manifest.scope() == *scope
                    && (s.manifest.content_digest() == b.content_digest
                        || (matches!(scope, SkillScope::Workspace(_))
                            && !*had_hook
                            && s.hook.is_none()))
            })
            .ok_or(Error::Denied)?;
        let mut live = b.clone();
        live.content_digest = entry.manifest.content_digest();
        let only = std::slice::from_ref(&live);
        if resolve_effective_skills(c, only, only, &[entry.manifest]).is_empty() {
            return Err(Error::Denied);
        }
        Ok(body)
    }
    /// Re-read the entire manifest at injection. A changed or removed bot
    /// override masks the lower layer until a human explicitly rebinds it.
    pub fn inject(&self, c: &SkillResolutionContext, name: &str) -> Result<String> {
        let entries = self.scan(c, ScanMode::Strict)?;
        self.inject_from(c, name, entries)
    }
    pub(crate) fn inject_target(&self, c: &SkillResolutionContext, name: &str) -> Result<String> {
        let entries = self.scan_target(c, name)?;
        self.inject_from(c, name, entries)
    }
}
// Explicit scalar front matter subset. Unknown/duplicate fields fail
// closed instead of partially interpreting YAML tags, scripts or aliases.
pub(crate) fn parse(data: &str, scope: SkillScope) -> Result<(Summary, String)> {
    let (head, body) = data
        .strip_prefix("---\n")
        .and_then(|s| s.split_once("\n---\n"))
        .ok_or(Error::Invalid)?;
    let mut fields = BTreeMap::new();
    for line in head.lines() {
        let (key, v) = line.split_once(':').ok_or(Error::Invalid)?;
        let v = v.trim();
        if v.is_empty()
            || v.len() > 512
            || v.chars().any(char::is_control)
            || fields.insert(key, v).is_some()
        {
            return Err(Error::Invalid);
        }
    }
    let name = fields.remove("name").ok_or(Error::Invalid)?;
    if !hex_core::privacy_shield::is_safe_workspace_skill_dir_name(name) || body.trim().is_empty() {
        return Err(Error::Invalid);
    }
    let desc = fields.remove("description").ok_or(Error::Invalid)?;
    let manifest = SkillManifest::new(
        name,
        desc,
        scope,
        sha256(data.as_bytes()),
        Revision::initial(),
    )
    .map_err(|_| Error::Invalid)?;
    let slash = fields
        .remove("slash")
        .map(|cmd| {
            SlashCommandSpec::new(
                cmd,
                desc,
                SlashCommandTarget::Skill(name.into()),
                AutonomyLevel::L0,
            )
        })
        .transpose()
        .map_err(|_| Error::Invalid)?;
    let hook = if let Some(event) = fields
        .remove("hook")
        .or_else(|| fields.remove("lifecycle_hook"))
    {
        use LifecycleHookEvent::*;
        let event = match event {
            "PreTool" => PreTool,
            "PostTool" => PostTool,
            "TurnStart" => TurnStart,
            "TurnEnd" => TurnEnd,
            "WorktreeSetup" => WorktreeSetup,
            _ => return Err(Error::Invalid),
        };
        Some(
            HookSpec::new(name, event, 5000, HookExitPolicy::FailClosed)
                .map_err(|_| Error::Invalid)?,
        )
    } else {
        None
    };
    if !fields.is_empty() {
        return Err(Error::Invalid);
    }
    Ok((
        Summary {
            manifest,
            slash,
            hook,
        },
        body.into(),
    ))
}

#[test]
fn inv_df1_03_catalog_reloads_only_pure_workspace_markdown() -> Result<()> {
    use crate::auth::AppKey;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?.join(".hexagon/skills");
    let dir = root.join("demo");
    fs::create_dir_all(&dir)?;
    let path = dir.join("SKILL.md");
    let render =
        |hook: &str, body: &str| format!("---\nname: demo\ndescription: Review\n{hook}---\n{body}");
    fs::write(&path, render("", "before"))?;
    let gate = AuthGate::new([0; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([0; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    let mut catalog = Catalog::new(&gate, &session)?;
    let scope = hex_core::WorkspaceScopeId::from_digest(sha256(b"project"));
    let context = SkillResolutionContext {
        target_bot: None,
        workspace_scope_id: Some(scope),
    };
    catalog.mount(SkillScope::Workspace(scope), &root)?;
    let bind = |catalog: &mut Catalog<'_>| {
        let digest = catalog.discover(&context)?[0].manifest.content_digest();
        catalog.bind(
            &context,
            SkillBinding {
                target: SkillBindingTarget::Global,
                skill_name: "demo".into(),
                content_digest: digest,
                enabled: true,
            },
        )
    };
    bind(&mut catalog)?;
    let bad = root.join("malformed");
    fs::create_dir(&bad)?;
    fs::write(bad.join("SKILL.md"), "not a manifest")?;
    let listed = catalog.discover_lenient(&context)?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].manifest.name(), "demo");
    assert!(catalog.discover(&context).is_err());
    assert!(
        catalog
            .bind(
                &context,
                SkillBinding {
                    target: SkillBindingTarget::Global,
                    skill_name: "demo".into(),
                    content_digest: listed[0].manifest.content_digest(),
                    enabled: true,
                }
            )
            .is_err()
    );
    assert!(catalog.inject(&context, "demo").is_err());
    fs::remove_dir_all(bad)?;
    fs::write(&path, render("", "after"))?;
    assert_eq!(catalog.inject(&context, "demo")?, "after");
    fs::write(&path, render("hook: PreTool\n", "after"))?;
    assert!(matches!(
        catalog.inject(&context, "demo"),
        Err(Error::Denied)
    ));
    bind(&mut catalog)?;
    for hook in ["hook: PreTool\n", "lifecycle_hook: PostTool\n", ""] {
        fs::write(&path, render(hook, "edited"))?;
        assert!(matches!(
            catalog.inject(&context, "demo"),
            Err(Error::Denied)
        ));
    }
    Ok(())
}
