//! Stage full batches privately and commit only after the guarded CDP reply.
use super::{style::Rule, *};
use hex_core::{CssDiffEntry, CssDiffPatch};
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub struct CssStyleMutation<'a> {
    pub target: StyleTarget,
    pub property: &'a str,
    pub value: &'a str,
}

#[derive(Clone, Copy, Debug)]
pub enum CssRevertTarget<'a> {
    Element(u8),
    One {
        target: StyleTarget,
        property: &'a str,
    },
    All,
}

impl StyleLedger {
    fn target(&self, t: StyleTarget) -> Result<(&PickedElement, &MatchedStyle)> {
        let (_, pick) = self
            .picks
            .get(usize::from(t.ref_index) - 1)
            .ok_or(Error::StaleFrame)?;
        let style = pick
            .styles
            .iter()
            .find(|s| s.target == t)
            .ok_or(Error::StaleFrame)?;
        Ok((pick, style))
    }

    pub(super) fn patch(&self, ep: u64, f: &Filter) -> Result<Option<CssDiffPatch>> {
        let mut entries: Vec<_> = self
            .rules
            .iter()
            .flat_map(|r| r.edits.values().cloned())
            .collect();
        entries.sort_by(|a, b| (a.ref_index, &a.property).cmp(&(b.ref_index, &b.property)));
        if entries.is_empty() {
            return Ok(None);
        }
        CssDiffPatch::new(ep, entries, &f.0)
            .map(Some)
            .ok_or(Error::Denied)
    }
}

impl BrowserSession {
    /// Typed developer action. The host owns authorization and write receipts.
    /// The immutable patch reports first value -> current preview for each key.
    /// An empty before value denotes an absent declaration in this rule.
    pub fn preview_css_edits(
        &mut self,
        expected_epoch: u64,
        edits: &[CssStyleMutation<'_>],
    ) -> Result<CssDiffPatch> {
        let ledger = self.visual(expected_epoch)?;
        if edits.is_empty() || edits.len() > 32 {
            return Err(Error::InvalidInput);
        }
        let f = &self.link.shared.filter;
        let mut staged = ledger.rules.clone();
        let mut changed = BTreeSet::new();
        let mut entries = Vec::new();
        for &CssStyleMutation {
            target,
            property,
            value,
        } in edits
        {
            let (pick, style) = ledger.target(target)?;
            if value.trim().is_empty()
                || value.len() > 96
                || property.len() > 32
                || !f.allowed_input(property)
                || !f.allowed_input(value)
            {
                return Err(Error::Denied);
            }
            let rule = &mut staged[target.rule];
            if let Some(existing) = rule.edits.get(property)
                && existing.ref_index != target.ref_index
            {
                return Err(Error::Busy);
            }
            let entry = CssDiffEntry {
                ref_index: target.ref_index,
                selector: pick.element.annotation.css_selector.clone(),
                source_hint: style.source_hint.clone(),
                property: property.to_owned(),
                before: rule.before(property),
                after: value.to_owned(),
            };
            if !changed.insert((target.rule, property)) {
                return Err(Error::InvalidInput);
            }
            rule.edits.insert(property.to_owned(), entry.clone());
            entries.push(entry);
        }
        drop(ledger);
        // Core owns the property and function allowlists, control and secret checks.
        CssDiffPatch::new(expected_epoch, entries, &f.0).ok_or(Error::Denied)?;
        self.enable_css(expected_epoch)?;
        self.apply_styles(expected_epoch, staged)?;
        self.visual(expected_epoch)?
            .patch(expected_epoch, &self.link.shared.filter)?
            .ok_or(Error::Protocol)
    }

    pub fn revert_css_edits(
        &mut self,
        expected_epoch: u64,
        target: CssRevertTarget<'_>,
    ) -> Result<()> {
        let ledger = self.visual(expected_epoch)?;
        let mut staged = ledger.rules.clone();
        match target {
            CssRevertTarget::All => {
                for rule in &mut staged {
                    rule.edits.clear();
                }
            }
            CssRevertTarget::Element(index) => {
                if index == 0 || usize::from(index) > ledger.picks.len() {
                    return Err(Error::InvalidInput);
                }
                for rule in &mut staged {
                    rule.edits.retain(|_, e| e.ref_index != index);
                }
            }
            CssRevertTarget::One { target, property } => {
                ledger.target(target)?;
                let entry = staged[target.rule]
                    .edits
                    .remove(property)
                    .ok_or(Error::InvalidInput)?;
                if entry.ref_index != target.ref_index {
                    return Err(Error::Denied);
                }
            }
        }
        drop(ledger);
        self.apply_styles(expected_epoch, staged)
    }

    fn apply_styles(&mut self, ep: u64, mut staged: Vec<Rule>) -> Result<()> {
        let (edits, expected) = {
            let ledger = self.visual(ep)?;
            if ledger.rules.len() != staged.len() {
                return Err(Error::StaleFrame);
            }
            plan(&ledger.rules, &mut staged)?
        };
        if edits.is_empty() {
            return Ok(());
        }
        // Recheck exact blocks against live sheets (including hot reloads)
        // before touching any of them. A stale range never becomes a blind write.
        for sheet in expected
            .iter()
            .map(|e| &staged[e.rule].sheet)
            .collect::<BTreeSet<_>>()
        {
            let result = self.link.call(
                "CSS.getStyleSheetText",
                json!({"styleSheetId":sheet}),
                Some(ep),
            );
            drop(self.visual(ep)?);
            let reply = result?;
            let text = reply["text"].as_str().ok_or(Error::Protocol)?;
            for e in expected.iter().filter(|e| &staged[e.rule].sheet == sheet) {
                if e.before.slice(text) != Some(e.text.as_str()) {
                    return Err(Error::StaleFrame);
                }
            }
        }
        let params = json!({"edits":edits});
        if params.to_string().len() > 30 * 1024 {
            return Err(Error::InvalidInput);
        }
        let result = self.write("CSS.setStyleTexts", params, Some(ep));
        if self.epoch()? != ep {
            return Err(Error::StaleFrame);
        }
        let reply = result?;
        let valid = reply["styles"].as_array().is_some_and(|styles| {
            styles.len() == edits.len()
                && styles.iter().zip(&expected).all(|(style, e)| {
                    let rule = &staged[e.rule];
                    // Chrome can report the range immediately after this edit
                    // or after earlier blocks in the same batch have shifted it.
                    style["styleSheetId"] == rule.sheet
                        && style["cssText"] == rule.text()
                        && StyleRange::parse(&style["range"])
                            .is_some_and(|range| range == e.after || range == rule.range)
                })
        });
        if !valid {
            return self.unknown();
        }
        self.visual(ep)?.rules = staged;
        Ok(())
    }
}

struct ExpectedBlock {
    rule: usize,
    before: StyleRange,
    text: String,
    after: StyleRange,
}

fn plan(old: &[Rule], staged: &mut [Rule]) -> Result<(Vec<Value>, Vec<ExpectedBlock>)> {
    // Descending document order means no earlier edit can move a later input
    // range. Overrides contain no newlines, so only end-line columns shift.
    let mut indices: Vec<_> = (0..old.len())
        .filter(|&i| old[i].edits != staged[i].edits)
        .collect();
    indices.sort_by_key(|&i| std::cmp::Reverse(old[i].range.start));
    let mut edits = Vec::new();
    let mut expected = Vec::new();
    for i in indices {
        let rule = &old[i];
        let before = rule.text();
        let text = staged[i].text();
        let delta = text.len() as i64 - before.len() as i64;
        edits.push(json!({"styleSheetId":rule.sheet,"range":rule.range.json(),"text":text}));
        for (j, other) in staged.iter_mut().enumerate() {
            if other.sheet != rule.sheet {
                continue;
            }
            if j == i {
                other.range.end.1 = u32::try_from(i64::from(other.range.end.1) + delta)
                    .map_err(|_| Error::Protocol)?;
            } else if other.range.start >= rule.range.end {
                other.range.shift_after(rule.range.end, delta)?;
            }
        }
        expected.push(ExpectedBlock {
            rule: i,
            before: rule.range,
            text: before,
            after: staged[i].range,
        });
    }
    // Bound the entire active ledger so an all-revert always fits one pipe packet.
    let active = staged.iter().filter(|r| !r.edits.is_empty());
    if active.clone().count() > 12 || active.map(|r| r.text().len()).sum::<usize>() > 11 * 1024 {
        return Err(Error::InvalidInput);
    }
    Ok((edits, expected))
}

#[test]
fn inv_v46_br_cumulative_two_colors() -> Result<()> {
    let f = Filter(SecretRedactor::new());
    let mut ledger = StyleLedger::default();
    for index in [2, 1] {
        let style = json!({"styleSheetId":"s","cssText":"color:red;","cssProperties":[],
            "range":{"startLine":0,"startColumn":0,"endLine":0,"endColumn":10}});
        let mut rule = Rule::read(&style, &Value::Null, &f).ok_or(Error::Protocol)?;
        rule.edits.insert(
            "color".into(),
            CssDiffEntry {
                ref_index: index,
                selector: format!(".a{index}"),
                source_hint: None,
                property: "color".into(),
                before: "red".into(),
                after: "blue".into(),
            },
        );
        ledger.rules.push(rule);
    }
    let patch = ledger.patch(1, &f)?.ok_or(Error::Protocol)?;
    assert_eq!(patch.entries().len(), 2);
    assert_eq!(patch.entries()[0].ref_index, 1);
    ledger.rules[0].edits.clear();
    let left = ledger.patch(1, &f)?.ok_or(Error::Protocol)?;
    assert_eq!(left.entries().len(), 1);
    assert_eq!(left.entries()[0].ref_index, 1);
    Ok(())
}
