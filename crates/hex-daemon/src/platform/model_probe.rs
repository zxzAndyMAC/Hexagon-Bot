//! Verified local metadata only. No credentials or provider requests.
#![forbid(unsafe_code)]
use super::{
    Auth, Protocol,
    probe::{self, valid_model_id},
};
use hex_core::{EffortLevel as Level, SecretRedactor, model_catalog::*};
use hex_protocol::EffortSpec;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs::File, io::Read, path::Path};
pub(super) const MAX_MODELS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbedModel {
    pub id: String,
    pub display_name: Option<String>,
    pub effort_spec: EffortSpec,
    pub wire_variants: Vec<(String, String)>,
}
fn clean(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && !s.chars().any(char::is_control)
        && SecretRedactor::new().inspect(s).is_ok()
}
pub(super) fn entries(stdout: &str, cap: usize) -> Vec<RawModelEntry> {
    let mut seen = std::collections::HashSet::new();
    stdout
        .lines()
        .filter_map(|line| {
            let line = line.trim().trim_start_matches(['-', '*', '•']).trim();
            let (id, name) = match line.split_once('\t') {
                Some((id, name)) => (id.trim(), Some(name.trim()).filter(|s| clean(s))),
                None => (line.split_whitespace().next()?, None),
            };
            if !valid_model_id(id)
                || !clean(id)
                || "model models id name available error error:"
                    .split_whitespace()
                    .any(|s| s.eq_ignore_ascii_case(id))
                || !seen.insert(id)
            {
                return None;
            }
            Some(RawModelEntry {
                wire_id: id.into(),
                display_name: name.map(str::to_owned),
            })
        })
        .take(cap)
        .collect()
}
fn levels(values: Vec<Level>, default: Option<Level>) -> EffortSpec {
    if values.is_empty() {
        return EffortSpec::Unsupported;
    }
    EffortSpec::Levels {
        default_value: default
            .filter(|v| values.contains(v))
            .map(|v| v.to_string()),
        values: values.iter().map(ToString::to_string).collect(),
    }
}
pub(super) fn agy(stdout: &str) -> Vec<ProbedModel> {
    fold_model_families(&entries(stdout, MAX_MODELS))
        .into_iter()
        .map(|f| ProbedModel {
            id: f.family_id,
            display_name: Some(f.display_name),
            effort_spec: levels(f.effort_levels, f.default_effort),
            wire_variants: f
                .wire_by_effort
                .into_iter()
                .map(|(l, w)| (l.to_string(), w))
                .collect(),
        })
        .collect()
}
impl ProbedModel {
    pub fn resolve(&self, model: &str, effort: Option<Level>) -> Option<String> {
        let mut family = FoldedModelFamily {
            family_id: self.id.clone(),
            display_name: self.display_name.clone().unwrap_or_default(),
            effort_levels: vec![],
            default_effort: None,
            wire_by_effort: Default::default(),
            standalone_wire_id: self.wire_variants.is_empty().then(|| self.id.clone()),
        };
        if let EffortSpec::Levels { default_value, .. } = &self.effort_spec {
            family.default_effort = default_value.as_deref().and_then(Level::parse_wire);
        }
        for (level, id) in &self.wire_variants {
            let level = Level::parse_wire(level)?;
            family.effort_levels.push(level);
            family.wire_by_effort.insert(level, id.clone());
        }
        resolve_folded_wire_id(&[family], model, effort)
    }
    pub(super) fn valid(&self) -> bool {
        valid_model_id(&self.id)
            && clean(&self.id)
            && self.display_name.as_deref().is_none_or(clean)
            && self
                .wire_variants
                .iter()
                .all(|(l, id)| Level::parse_wire(l).is_some() && valid_model_id(id) && clean(id))
            && match &self.effort_spec {
                EffortSpec::Levels {
                    values,
                    default_value,
                } => {
                    values.iter().all(|s| Level::parse_wire(s).is_some())
                        && default_value.as_ref().is_none_or(|s| values.contains(s))
                }
                EffortSpec::Unsupported | EffortSpec::Unknown => true,
                _ => false,
            }
    }
}
pub(super) fn simple(id: &str, effort_spec: EffortSpec) -> ProbedModel {
    ProbedModel {
        id: id.into(),
        display_name: None,
        effort_spec,
        wire_variants: vec![],
    }
}
pub(super) fn claude(id: &str) -> ProbedModel {
    use Level::*;
    simple(
        id,
        levels(vec![Low, Medium, High, XHigh, Max], Some(Medium)),
    )
}
fn cache(home: &Path) -> Option<Value> {
    use nix::{
        fcntl::{OFlag, open, openat},
        sys::stat::Mode,
    };
    const LIMIT: u64 = 2 * 1024 * 1024;
    let flags = OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let dir = open(
        &home.join(".codex"),
        flags | OFlag::O_DIRECTORY,
        Mode::empty(),
    )
    .ok()?;
    let file = File::from(openat(&dir, "models_cache.json", flags, Mode::empty()).ok()?);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut data = Vec::new();
    let mut reader = file.take(LIMIT);
    reader.read_to_end(&mut data).ok()?;
    if data.len() as u64 != meta.len() || reader.get_ref().metadata().ok()?.len() != meta.len() {
        return None;
    }
    serde_json::from_slice(&data).ok()
}
pub(super) fn codex(home: &Path) -> Vec<ProbedModel> {
    let data = cache(home).unwrap_or_default();
    let mut models: Vec<_> = data["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["slug"].as_str()?;
            if m["visibility"] == "hide" || !valid_model_id(id) || !clean(id) {
                return None;
            }
            let spec = if let Some(list) = m["supported_reasoning_levels"].as_array() {
                let mut allowed: Vec<_> = list
                    .iter()
                    .filter_map(|v| Level::parse_wire(v["effort"].as_str()?))
                    .collect();
                allowed.sort();
                allowed.dedup();
                levels(
                    allowed,
                    m["default_reasoning_level"]
                        .as_str()
                        .and_then(Level::parse_wire),
                )
            } else {
                EffortSpec::Unknown
            };
            let mut model = simple(id, spec);
            model.display_name = m["display_name"]
                .as_str()
                .filter(|s| clean(s))
                .map(str::to_owned);
            Some((
                m["priority"]
                    .as_u64()
                    .and_then(|i| u32::try_from(i).ok())
                    .unwrap_or(u32::MAX),
                model,
            ))
        })
        .collect();
    models.sort_by(|(a, x), (b, y)| (a, &x.id).cmp(&(b, &y.id)));
    let mut seen = std::collections::HashSet::new();
    if models.is_empty() {
        return vec![simple("default", EffortSpec::Unknown)];
    }
    models
        .into_iter()
        .map(|(_, m)| m)
        .filter(|m| seen.insert(m.id.clone()))
        .take(64)
        .collect()
}

/// Four-element rows predate model evidence and must trigger a refresh.
pub(super) fn decode(body: &str, observed: std::time::Instant) -> Option<probe::ProbeReport> {
    let Ok((version, auth, protocol, available_models, model_catalog)) = serde_json::from_str::<(
        Option<String>,
        Auth,
        Protocol,
        Vec<String>,
        Vec<ProbedModel>,
    )>(body) else {
        return None;
    };
    if version
        .as_ref()
        .is_some_and(|v| v.len() > 64 || probe::parse_semver(v).as_ref() != Some(v))
        || available_models.len() > MAX_MODELS
        || model_catalog.len() != available_models.len()
        || model_catalog
            .iter()
            .zip(&available_models)
            .any(|(m, id)| m.id != *id || !m.valid())
    {
        return None;
    }
    Some(probe::ProbeReport {
        legacy_codex: false,
        version,
        auth,
        protocol,
        available_models,
        model_catalog,
        observed,
    })
}
