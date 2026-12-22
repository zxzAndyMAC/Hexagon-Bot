//! Ordered model families with reversible effort selection.
#![forbid(unsafe_code)]
use crate::EffortLevel as Level;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct RawModelEntry {
    pub wire_id: String,
    pub display_name: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldedModelFamily {
    pub family_id: String,
    pub display_name: String,
    pub effort_levels: Vec<Level>,
    pub default_effort: Option<Level>,
    pub wire_by_effort: BTreeMap<Level, String>,
    pub standalone_wire_id: Option<String>,
}
fn variant(id: &str) -> Option<(&str, Level)> {
    let (prefix, suffix) = id.rsplit_once('-')?;
    let level = Level::parse_wire(suffix)?;
    (prefix.as_bytes().last()?.is_ascii_alphanumeric()
        && suffix.eq_ignore_ascii_case(level.as_str()))
    .then_some((prefix, level))
}

pub fn fold_model_families(entries: &[RawModelEntry]) -> Vec<FoldedModelFamily> {
    let mut groups = BTreeMap::<_, BTreeMap<_, _>>::new();
    let mut standalone = std::collections::BTreeSet::new();
    for e in entries {
        standalone.insert(e.wire_id.as_str());
        if let Some((name, level)) = variant(&e.wire_id) {
            let wires = groups.entry(name).or_default();
            if let Some(id) = wires.insert(level, e.wire_id.clone())
                && id != e.wire_id
            {
                // Two spellings for one effort cannot share a reversible family.
                standalone.insert(name);
            }
        }
    }
    groups.retain(|prefix, wires| wires.len() > 1 && !standalone.contains(prefix));
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for e in entries {
        let id = e.wire_id.as_str();
        let (name, first, wires) = if let Some((prefix, l)) = variant(id)
            && let Some(g) = groups.get(prefix)
        {
            (prefix, Some(l), g.clone())
        } else {
            (id, None, BTreeMap::new())
        };
        if !seen.insert(name) {
            continue;
        }
        let levels: Vec<_> = wires.keys().copied().collect();
        let default_effort = first
            .filter(|l| matches!(l, Level::Medium | Level::High))
            .or_else(|| {
                [Level::High, Level::Medium]
                    .into_iter()
                    .find(|l| wires.contains_key(l))
            })
            .or_else(|| levels.first().copied());
        let mut display = e.display_name.as_deref().unwrap_or(name);
        if let Some(l) = first
            && let Some((base, suffix)) = display.strip_suffix(')').and_then(|s| s.rsplit_once('('))
            && suffix.eq_ignore_ascii_case(l.as_str())
        {
            display = base.trim_end();
        }
        out.push(FoldedModelFamily {
            family_id: name.into(),
            display_name: display.into(),
            effort_levels: levels,
            default_effort,
            wire_by_effort: wires,
            standalone_wire_id: first.is_none().then(|| id.into()),
        });
    }
    out
}

pub fn resolve_folded_wire_id(
    families: &[FoldedModelFamily],
    model: &str,
    effort: Option<Level>,
) -> Option<String> {
    for f in families {
        if f.family_id == model {
            if let Some(id) = &f.standalone_wire_id {
                return effort.is_none().then(|| id.clone());
            }
            return f.wire_by_effort.get(&effort.or(f.default_effort)?).cloned();
        }
        if let Some((level, id)) = f.wire_by_effort.iter().find(|(_, v)| v.as_str() == model) {
            return effort.is_none_or(|l| l == *level).then(|| id.clone());
        }
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    proptest! {
        #![proptest_config(ProptestConfig {
            rng_seed: proptest::test_runner::RngSeed::Fixed(5802),
            cases: 128,
            failure_persistence: None,
            ..Default::default()
        })]
        #[test]
        fn reversible(prefix in "[a-z]{1,12}", levels in prop::collection::btree_set(0usize..6, 1..7)) {
            verify(&prefix, levels);
        }
    }

    fn verify(prefix: &str, levels: std::collections::BTreeSet<usize>) {
        let all = [
            Level::Minimal,
            Level::Low,
            Level::Medium,
            Level::High,
            Level::XHigh,
            Level::Max,
        ];
        let entries: Vec<_> = levels
            .iter()
            .map(|&i| RawModelEntry {
                wire_id: format!("{prefix}-{}", all[i].as_str().to_ascii_uppercase()),
                display_name: Some(format!("Name ({})", all[i])),
            })
            .collect();
        let f = fold_model_families(&entries);
        assert_eq!(f.len(), 1);
        let single = levels.len() == 1;
        assert_eq!(f[0].standalone_wire_id.is_some(), single);
        let mut repeated = entries.clone();
        repeated.extend(entries.clone());
        assert_eq!(fold_model_families(&repeated), f);
        for (i, lvl) in all.into_iter().enumerate() {
            let wire = levels
                .contains(&i)
                .then(|| format!("{prefix}-{}", lvl.as_str().to_ascii_uppercase()));
            assert_eq!(
                resolve_folded_wire_id(&f, prefix, Some(lvl)),
                if single { None } else { wire.clone() }
            );
            if let Some(id) = wire {
                assert_eq!(resolve_folded_wire_id(&f, &id, None), Some(id.clone()));
                assert_eq!(
                    resolve_folded_wire_id(&f, &id, Some(all[(i + 1) % 6])),
                    None
                );
            }
        }
        if !single {
            assert_eq!(&f[0].display_name, "Name");
        }
    }
}
