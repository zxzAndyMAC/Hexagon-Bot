//! Bounded root-relative Git ignore rules. The independent privacy policy always wins.

use crate::privacy_shield::is_zero_width_or_bidi;
use crate::{MAX_HEXIGNORE_BYTES, MAX_HEXIGNORE_LINE_BYTES, MAX_HEXIGNORE_RULES, PrivacyShield};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitignoreError {
    Limit,
    InvalidRule(usize),
}

pub struct GitignoreMatcher {
    rules: Vec<Rule>,
}

struct Rule {
    negate: bool,
    directory: bool,
    anchored: bool,
    // An empty segment denotes **, never an empty path component.
    segments: Vec<Vec<Atom>>,
}

enum Atom {
    Star,
    One,
    Literal(char),
    Class(bool, Vec<(char, char)>),
}

impl GitignoreMatcher {
    /// Supply UTF-8 from the checked root, or "" for an absent file. Fail closed on error.
    pub fn parse(text: &str) -> Result<Self, GitignoreError> {
        if text.len() > MAX_HEXIGNORE_BYTES {
            return Err(GitignoreError::Limit);
        }
        let mut rules = Vec::new();
        for (idx, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            if raw.len() > MAX_HEXIGNORE_LINE_BYTES {
                return Err(GitignoreError::Limit);
            }
            let mut line = raw;
            while let Some(rest) = line.strip_suffix(' ') {
                if rest.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1 {
                    break;
                }
                line = rest;
            }
            if line.is_empty() || line.starts_with('#') || line == "/" {
                continue;
            }
            if rules.len() == MAX_HEXIGNORE_RULES {
                return Err(GitignoreError::Limit);
            }
            let invalid = GitignoreError::InvalidRule(idx + 1);
            if line
                .chars()
                .any(|c| c.is_control() || is_zero_width_or_bidi(c))
            {
                return Err(invalid);
            }
            let negate = line.starts_with('!');
            let line = line.strip_prefix('!').unwrap_or(line);
            let directory = line.ends_with('/');
            let line = line.strip_suffix('/').unwrap_or(line);
            let anchored = line.contains('/');
            let pattern = line.strip_prefix('/').unwrap_or(line);
            let segments = pattern
                .split('/')
                .map(parse_segment)
                .collect::<Option<_>>()
                .ok_or(invalid)?;
            rules.push(Rule {
                negate,
                directory,
                anchored,
                segments,
            });
        }
        Ok(Self { rules })
    }

    #[must_use]
    pub fn allows(&self, shield: &PrivacyShield, path: &str, is_dir: bool) -> bool {
        shield.evaluate(path, is_dir).is_allowed() && self.allows_by_rules(path, is_dir)
    }

    pub(crate) fn valid_hook_path(shield: &PrivacyShield, tool: &str, path: &str) -> bool {
        if tool == "native_read" {
            shield.evaluate_skill_readable(path, false).is_allowed()
        } else {
            shield.evaluate(path, false).is_allowed()
        }
    }

    pub(crate) fn matches_hook_path(&self, shield: &PrivacyShield, tool: &str, path: &str) -> bool {
        Self::valid_hook_path(shield, tool, path) && !self.allows_by_rules(path, false)
    }

    fn allows_by_rules(&self, path: &str, is_dir: bool) -> bool {
        let parts: Vec<Vec<char>> = path.split('/').map(|s| s.chars().collect()).collect();
        let mut ignored = vec![false; parts.len()];
        let mut matched = vec![false; parts.len() + 1];
        for rule in &self.rules {
            matched.fill(!rule.anchored);
            matched[0] = true;
            for (index, segment) in rule.segments.iter().enumerate() {
                if segment.is_empty() {
                    // A final /** requires a descendant. Interior ** may consume zero.
                    let trailing = index + 1 == rule.segments.len();
                    let mut earlier = false;
                    for slot in &mut matched {
                        let old = *slot;
                        *slot = earlier || (!trailing && old);
                        earlier |= old;
                    }
                } else {
                    for i in (0..parts.len()).rev() {
                        matched[i + 1] = matched[i] && matches_segment(segment, &parts[i]);
                    }
                    matched[0] = false;
                }
            }
            // Last match wins separately for every ancestor. A child cannot reopen a parent.
            for (i, excluded) in ignored.iter_mut().enumerate() {
                if matched[i + 1] && (!rule.directory || is_dir || i + 1 < parts.len()) {
                    *excluded = !rule.negate;
                }
            }
        }
        !ignored.contains(&true)
    }
}

fn parse_segment(raw: &str) -> Option<Vec<Atom>> {
    if raw.is_empty() {
        return None;
    }
    let mut atoms = Vec::new();
    if raw == "**" {
        return Some(atoms);
    }
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        atoms.push(match c {
            '*' => Atom::Star,
            '?' => Atom::One,
            '\\' => Atom::Literal(chars.next()?),
            '[' => {
                let negated = chars.next_if(|c| matches!(*c, '!' | '^')).is_some();
                let mut ranges = Vec::new();
                loop {
                    let mut start = chars.next()?;
                    if start == ']' && !ranges.is_empty() {
                        break;
                    }
                    if start == '\\' {
                        start = chars.next()?;
                    }
                    if chars.peek() == Some(&'-') && chars.clone().nth(1) != Some(']') {
                        chars.next()?;
                        let mut end = chars.next()?;
                        if end == '\\' {
                            end = chars.next()?;
                        }
                        if start > end {
                            return None;
                        }
                        ranges.push((start, end));
                    } else {
                        ranges.push((start, start));
                    }
                }
                Atom::Class(negated, ranges)
            }
            literal => Atom::Literal(literal),
        });
    }
    Some(atoms)
}

fn matches_segment(pattern: &[Atom], text: &[char]) -> bool {
    let (mut p, mut t, mut star) = (0, 0, None);
    while t < text.len() {
        let c = text[t];
        let matched = match pattern.get(p) {
            Some(Atom::Star) => {
                p += 1;
                star = Some((p, t));
                continue;
            }
            Some(Atom::One) => true,
            Some(Atom::Literal(ch)) => *ch == c,
            Some(Atom::Class(negated, ranges)) => {
                ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&c)) != *negated
            }
            None => false,
        };
        if matched {
            p += 1;
            t += 1;
        } else if let Some((resume, from)) = star {
            p = resume;
            t = from + 1;
            star = Some((p, t));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|a| matches!(a, Atom::Star))
}

#[test]
fn align_native_read_skill_hook_globs() -> Result<(), crate::user_hooks::HookError> {
    use crate::user_hooks::{HookError, HookEvent, HookIndex, UserToolHookSpec};
    let skill = ".hexagon/skills/demo/SKILL.md";
    for event in [HookEvent::PreToolUse, HookEvent::PostToolUse] {
        let spec = |id: &str, glob: &str| {
            let mut spec = UserToolHookSpec::new(id, event, "hook");
            spec.path_matcher_glob = Some(glob.into());
            spec
        };
        let hooks = HookIndex::compile(vec![
            spec("exact", skill),
            spec("other", ".hexagon/skills/other/SKILL.md"),
            spec("wild", ".hexagon/skills/*/SKILL.md"),
        ])?;
        let ids: Vec<_> = hooks
            .matching(event, "native_read", Some(skill), 0)?
            .map(|s| s.hook_id.as_str())
            .collect();
        assert_eq!(ids, ["exact", "wild"]);
        for tool in ["native_write", "native_command", "read_file"] {
            assert!(matches!(
                hooks.matching(event, tool, Some(skill), 0),
                Err(HookError::InvalidTarget)
            ));
        }
        for path in [
            ".hexagon/hooks.json",
            ".hexagon/v2/data",
            ".hexagon/skills/../SKILL.md",
            "~/.hexagon/skills/demo/SKILL.md",
            ".hexagon/skills/id_rsa/SKILL.md",
        ] {
            assert!(matches!(
                hooks.matching(event, "native_read", Some(path), 0),
                Err(HookError::InvalidTarget)
            ));
        }
    }
    let empty = GitignoreMatcher::parse("").map_err(|_| HookError::InvalidMatcher)?;
    assert!(!empty.allows(&PrivacyShield::absent(), skill, false));
    for shield in [
        PrivacyShield::fail_closed("unsafe"),
        PrivacyShield::from_hexignore("skills/").map_err(|_| HookError::InvalidMatcher)?,
    ] {
        assert!(!GitignoreMatcher::valid_hook_path(
            &shield,
            "native_read",
            skill
        ));
    }
    Ok(())
}
