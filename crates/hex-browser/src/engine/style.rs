//! CDP declaration ranges use zero-based UTF-16 positions. Only private,
//! bounded declaration blocks can be replayed. No stylesheet is exported.
use super::*;
use hex_core::CssDiffEntry;
use std::collections::BTreeMap;

type Position = (u32, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StyleRange {
    pub start: Position,
    pub end: Position,
}

impl StyleRange {
    pub(super) fn parse(range: &Value) -> Option<Self> {
        let n = |key: &str| u32::try_from(range[key].as_u64()?).ok();
        let start = (n("startLine")?, n("startColumn")?);
        let end = (n("endLine")?, n("endColumn")?);
        (start <= end).then_some(Self { start, end })
    }

    pub(super) fn json(self) -> Value {
        json!({"startLine":self.start.0, "startColumn":self.start.1,
               "endLine":self.end.0,"endColumn":self.end.1})
    }

    pub(super) fn slice(self, sheet: &str) -> Option<&str> {
        let offset = |(line, col): Position| {
            let start = if line == 0 {
                0
            } else {
                sheet.match_indices('\n').nth(line as usize - 1)?.0 + 1
            };
            let text = sheet[start..].split('\n').next()?;
            let mut units = 0;
            for (i, c) in text.char_indices() {
                if units == col {
                    return Some(start + i);
                }
                units += c.len_utf16() as u32;
            }
            (units == col).then_some(start + text.len())
        };
        sheet.get(offset(self.start)?..offset(self.end)?)
    }

    pub(super) fn shift_after(&mut self, end: Position, delta: i64) -> Result<()> {
        for p in [&mut self.start, &mut self.end] {
            if p.0 == end.0 && *p >= end {
                p.1 = u32::try_from(i64::from(p.1) + delta).map_err(|_| Error::Protocol)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Rule {
    pub sheet: String,
    pub selector: Option<String>,
    pub range: StyleRange,
    original_css_text: String,
    declared: BTreeMap<String, String>,
    pub edits: BTreeMap<String, CssDiffEntry>,
}

impl Rule {
    pub fn read(style: &Value, rule: &Value, f: &Filter) -> Option<Self> {
        let sheet = style["styleSheetId"]
            .as_str()
            .or_else(|| rule["styleSheetId"].as_str())?;
        let selector = rule["selectorList"]["text"]
            .as_str()
            .filter(|s| {
                s.len() <= 96
                    && f.allowed_input(s)
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".#-_:, >+".contains(&b))
            })
            .map(str::to_owned);
        let range = StyleRange::parse(&style["range"])?;
        let text = style["cssText"].as_str()?;
        if text.len() > 1024 {
            return None;
        }
        let lower = text.to_ascii_lowercase();
        if sheet.is_empty()
            || sheet.len() > 96
            || !f.safe(sheet)
            || !f.allowed_input(&text.replace(['\n', '\r', '\t'], " "))
            || text
                .chars()
                .any(|c| !c.is_ascii_alphanumeric() && !" \t\r\n#%:;,._-+()*!".contains(c))
            || [
                "url",
                "expression",
                "image",
                "javascript",
                "behavior",
                "binding",
                "src(",
            ]
            .iter()
            .any(|s| lower.contains(s))
        {
            return None;
        }
        let mut declared = BTreeMap::new();
        for p in style["cssProperties"].as_array()?.iter().take(64) {
            if p["disabled"] == true || p["parsedOk"] == false {
                continue;
            }
            let key = p["name"].as_str()?;
            let value = p["value"].as_str()?;
            if key.len() <= 32
                && value.len() <= 128
                && f.allowed_input(key)
                && f.allowed_input(value)
            {
                declared.insert(key.to_ascii_lowercase(), value.to_owned());
            }
        }
        Some(Self {
            sheet: sheet.to_owned(),
            selector,
            range,
            original_css_text: text.to_owned(),
            declared,
            edits: BTreeMap::new(),
        })
    }

    pub fn before(&self, property: &str) -> String {
        self.declared.get(property).cloned().unwrap_or_default()
    }

    // Append only generated overrides. Removing any subset leaves the exact
    // original whitespace, duplicate declarations and shorthand order intact.
    pub fn text(&self) -> String {
        let mut text = self.original_css_text.clone();
        if !self.edits.is_empty() && !text.trim_end().ends_with(';') {
            text.push(';');
        }
        for (property, diff) in &self.edits {
            text.push_str(property);
            text.push(':');
            text.push_str(&diff.after);
            text.push(';');
        }
        text
    }
}
