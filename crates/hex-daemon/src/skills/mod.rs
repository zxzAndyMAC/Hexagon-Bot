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
}
pub struct Catalog<'a> {
    gate: &'a AuthGate,
    session: &'a Session,
    generation: u64,
    roots: Vec<Root>,
    bindings: Vec<(SkillScope, SkillBinding)>,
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
fn visible(scope: SkillScope, c: &SkillResolutionContext) -> bool {
    match scope {
        SkillScope::Global => true,
        SkillScope::Workspace(w) => Some(w) == c.workspace_scope_id,
        SkillScope::Bot(b) => Some(b) == c.target_bot,
    }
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
        });
        Ok(())
    }
    fn scan(&self, c: &SkillResolutionContext) -> Result<Vec<(Summary, String)>> {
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
                let name = item.file_name().to_str().map_err(|_| Error::Invalid)?;
                if matches!(name, "." | "..") {
                    continue;
                }
                let dir = root.path.join(name);
                if !trusted(&dir)?.is_dir() {
                    continue;
                }
                let path = dir.join("SKILL.md");
                match path.symlink_metadata() {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.into()),
                    _ => (),
                }
                let before = trusted(&path)?;
                if !before.is_file() || before.nlink() != 1 || found.len() >= 256 {
                    return Err(Error::Denied);
                }
                let folder = child(&fd, name.as_ref(), OFlag::O_DIRECTORY)?;
                matches_file(&dir, &folder)?;
                let file = child(&folder, "SKILL.md".as_ref(), OFlag::O_RDONLY)?;
                let opened = file.metadata()?;
                if (before.dev(), before.ino()) != (opened.dev(), opened.ino()) {
                    return Err(Error::Denied);
                }
                let mut data = String::new();
                (&file).take(65537).read_to_string(&mut data)?;
                matches_file(&path, &file)?;
                matches_file(&dir, &folder)?;
                if file.metadata()?.nlink() != 1 {
                    return Err(Error::Denied);
                }
                if data.len() > 65536 || data.contains('\0') {
                    return Err(Error::Invalid);
                }
                SecretRedactor::new()
                    .inspect(&data)
                    .map_err(|_| Error::Denied)?;
                let entry = parse(&data, root.scope)?;
                if dir.file_name().and_then(|n| n.to_str()) != Some(entry.0.manifest.name()) {
                    return Err(Error::Denied);
                }
                found.push(entry);
            }
            matches_file(&root.path, &fd)?;
            if workspace::fingerprint(&root.path)? != root.identity {
                return Err(Error::Denied);
            }
        }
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
    pub fn discover(&self, c: &SkillResolutionContext) -> Result<Vec<Summary>> {
        Ok(self.scan(c)?.into_iter().map(|(s, _)| s).collect())
    }
    pub fn bind(&mut self, c: &SkillResolutionContext, b: SkillBinding) -> Result<()> {
        self.check()?;
        if matches!(b.target,SkillBindingTarget::Bot(id) if Some(id)!=c.target_bot) {
            return Err(Error::Denied);
        }
        let same = |x: &SkillBinding| x.target == b.target && x.skill_name == b.skill_name;
        // Revocation must work even when the file has vanished or become invalid.
        let scope = if !b.enabled {
            self.bindings
                .iter()
                .find(|(_, x)| same(x))
                .map(|(s, _)| *s)
                .unwrap_or(SkillScope::Global)
        } else {
            let all = self.discover(c)?;
            let mut candidates = all.iter().filter(|s| {
                s.manifest.name() == b.skill_name && s.manifest.content_digest() == b.content_digest
            });
            let scope = candidates.next().ok_or(Error::Denied)?.manifest.scope();
            if candidates.next().is_some()
                || matches!(scope,SkillScope::Bot(id) if b.target!=SkillBindingTarget::Bot(id))
            {
                return Err(Error::Denied);
            }
            scope
        };
        self.bindings.retain(|(_, x)| !same(x));
        self.bindings.push((scope, b));
        Ok(())
    }
    /// Re-read the entire manifest at injection. A changed or removed bot
    /// override masks the lower layer until a human explicitly rebinds it.
    pub fn inject(&self, c: &SkillResolutionContext, name: &str) -> Result<String> {
        let entries = self.scan(c)?;
        let (scope, b) = self
            .bindings
            .iter()
            .filter(|(_, b)| {
                b.skill_name == name
                    && match b.target {
                        SkillBindingTarget::Global => true,
                        SkillBindingTarget::Bot(id) => Some(id) == c.target_bot,
                    }
            })
            .max_by_key(|(_, b)| matches!(b.target, SkillBindingTarget::Bot(_)))
            .ok_or(Error::Denied)?;
        if !visible(*scope, c) {
            return Err(Error::Denied);
        }
        let (entry, body) = entries
            .into_iter()
            .find(|(s, _)| {
                s.manifest.name() == name
                    && s.manifest.scope() == *scope
                    && s.manifest.content_digest() == b.content_digest
            })
            .ok_or(Error::Denied)?;
        let only = std::slice::from_ref(b);
        if resolve_effective_skills(c, only, only, &[entry.manifest]).is_empty() {
            return Err(Error::Denied);
        }
        Ok(body)
    }
}
// Explicit scalar front matter subset. Unknown/duplicate fields fail
// closed instead of partially interpreting YAML tags, scripts or aliases.
fn parse(data: &str, scope: SkillScope) -> Result<(Summary, String)> {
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
    if !name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
        || body.trim().is_empty()
    {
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
    let hook = if let Some(event) = fields.remove("hook") {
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
