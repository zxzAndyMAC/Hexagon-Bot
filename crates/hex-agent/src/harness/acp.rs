use super::*;
use std::borrow::Cow;

// Only a one-file call can display a patch without a path. Keep it reversible.
#[derive(Default)]
pub(super) struct Files {
    items: Vec<File>,
    provisional: Option<DiffSummary>,
    scope: Scope,
}

struct File {
    identity: ContentDigest,
    call: String,
    path: String,
    evidence: Option<Evidence>,
}

enum Evidence {
    Original(DiffSummary),
    Replacement(DiffSummary),
}

fn merge(current: &mut Option<Evidence>, new: Option<Evidence>) {
    match (&*current, new) {
        (_, None) | (Some(Evidence::Original(_)), Some(Evidence::Replacement(_))) => {}
        (_, value) => *current = value,
    }
}

#[derive(Default, Clone, Copy)]
pub(super) enum Scope {
    #[default]
    Unset,
    One(ContentDigest),
    Many,
}

impl Scope {
    fn include(&mut self, key: ContentDigest) {
        match *self {
            Self::Unset => *self = Self::One(key),
            Self::One(old) if old != key => *self = Self::Many,
            _ => {}
        }
    }
}

impl Harness {
    fn scope(&self, id: &str, source: Option<&str>, target: Option<&str>) -> Scope {
        let mut scope = match self.calls.get(id) {
            Some(Call::Unknown(scope)) => *scope,
            Some(Call::Files(files)) => files.scope,
            _ => Scope::Unset,
        };
        for p in [source, target].into_iter().flatten() {
            scope.include(identity(p));
        }
        scope
    }

    pub fn acp(&mut self, u: &Value, guard: &SecretRedactor, out: &mut Vec<Payload>) -> Result<()> {
        let phase = match u["status"].as_str() {
            Some("failed" | "cancelled") => ToolPhase::Failed,
            Some("completed") => ToolPhase::Completed,
            _ if u["sessionUpdate"] == "tool_call" => ToolPhase::Started,
            _ => ToolPhase::Updated,
        };
        let Some(id) = self.active(&u["toolCallId"], guard)? else {
            return Ok(());
        };
        let input = &u["rawInput"];
        if !input.is_null() && !input.is_object() {
            return Err(InvalidFrame);
        }
        let output = &u["rawOutput"];
        let content = u["content"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let source = path(input)?;
        let target = path(output)?.or(source);
        let mut scope = self.scope(id, source, target);
        let mut location = None;
        for loc in u["locations"].as_array().into_iter().flatten() {
            if let Some(p) = path(loc)? {
                scope.include(identity(p));
                location.get_or_insert(p);
            }
        }
        let mut parts = diff_parts(content.iter().filter(|p| p["type"] == "diff"), guard)?;
        let detail = if parts.is_empty() {
            classify(name(u), input, source.or(location), guard)
        } else {
            None
        };
        if matches!(detail, Some(ToolDetail::FileEdit { .. })) {
            parts.push((source.or(location).ok_or(InvalidFrame)?, None));
        }
        if matches!(self.calls.get(id), Some(Call::Files(_))) || !parts.is_empty() {
            if parts.is_empty() && detail.is_some() {
                return Err(InvalidFrame);
            }
            let mut frame = Changes::new(parts, scope);
            frame.observe(source, input, guard);
            frame.observe(target, output, guard);
            return self.file_changes(id, frame, phase, guard, out);
        }
        let mut result = Cow::Borrowed(output);
        for part in content {
            if part["content"]["type"] == "text" && (result.is_null() || result.is_object()) {
                result.to_mut()["output"] = part["content"]["text"].clone();
            }
        }
        out.push(self.record(id, detail, &result, phase, guard, scope)?);
        Ok(())
    }

    pub(super) fn codex_files(
        &mut self,
        item: &Value,
        phase: ToolPhase,
        guard: &SecretRedactor,
        out: &mut Vec<Payload>,
    ) -> Result<()> {
        let Some(id) = self.active(&item["id"], guard)? else {
            return Ok(());
        };
        let changes = item["changes"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if changes.len() > LIMIT {
            return Err(TooLarge);
        }
        let mut parts = diff_parts(changes.iter(), guard)?;
        let args = &item["arguments"];
        let argument = path(args)?;
        let source = path(item)?.or(argument);
        let target = path(&item["result"])?.or(source);
        let mut scope = self.scope(id, source, target);
        if let Some(p) = argument {
            scope.include(identity(p));
        }
        if parts.is_empty() && !matches!(self.calls.get(id), Some(Call::Files(_))) {
            let Some(p) = source else {
                out.push(self.record(id, None, item, phase, guard, scope)?);
                return Ok(());
            };
            parts.push((p, None));
        }
        let mut frame = Changes::new(parts, scope);
        frame.observe(argument, args, guard);
        frame.observe(source, item, guard);
        frame.observe(target, &item["result"], guard);
        self.file_changes(id, frame, phase, guard, out)
    }

    fn file_changes(
        &mut self,
        id: &str,
        mut frame: Changes<'_>,
        phase: ToolPhase,
        guard: &SecretRedactor,
        out: &mut Vec<Payload>,
    ) -> Result<()> {
        let mut available = self.remaining();
        let prior = match self.calls.get(id) {
            Some(Call::Files(files)) => files.items.as_slice(),
            Some(Call::Unknown(_)) => {
                available += 1;
                &[]
            }
            None => &[],
            _ => return Err(InvalidFrame),
        };
        let (pending, edits) = frame.plan(id, prior, available, guard)?;
        let mut tracked = match self.calls.remove(id) {
            Some(Call::Files(files)) => files,
            _ => Files::default(),
        };
        tracked.items.extend(pending);
        let mut changed = [false; LIMIT];
        for (index, evidence) in edits {
            changed[index] = true;
            merge(&mut tracked.items[index].evidence, evidence);
        }
        tracked.scope = frame.scope;
        if matches!(tracked.scope, Scope::Many) && tracked.provisional.take().is_some() {
            changed[0] = true;
        }
        for (path, summary) in frame.patches {
            if let Some(index) = tracked.patch(path, summary) {
                changed[index] = true;
            }
        }
        for (index, file) in tracked.items.iter().enumerate() {
            if changed[index] || phase.terminal() {
                out.push(Payload::ToolRichEvent(Box::new(ToolRichEvent {
                    original_call: id.into(),
                    call: file.call.clone(),
                    phase,
                    detail: file.detail(tracked.provisional.as_ref()),
                })));
            }
        }
        self.calls.insert(
            id.into(),
            if phase.terminal() {
                Call::Closed(tracked.len())
            } else {
                Call::Files(tracked)
            },
        );
        Ok(())
    }
}

fn name(u: &Value) -> &str {
    let title = u["title"]
        .as_str()
        .unwrap_or_default()
        .split_whitespace()
        .next()
        .unwrap_or_default();
    match u["kind"].as_str() {
        Some("read") => "Read",
        Some("search") if !title.eq_ignore_ascii_case("glob") => "Grep",
        Some("edit") => "Edit",
        Some("execute") => "Shell",
        _ => title,
    }
}

type Change<'a> = (&'a str, Option<Evidence>);

struct Changes<'a> {
    parts: Vec<Change<'a>>,
    patches: Vec<(Option<ContentDigest>, DiffSummary)>,
    scope: Scope,
}

type Edits = Vec<(usize, Option<Evidence>)>;

impl<'a> Changes<'a> {
    fn new(parts: Vec<Change<'a>>, scope: Scope) -> Self {
        Self {
            parts,
            patches: vec![],
            scope,
        }
    }

    fn plan(
        &mut self,
        id: &str,
        prior: &[File],
        available: usize,
        guard: &SecretRedactor,
    ) -> Result<(Vec<File>, Edits)> {
        // Validate the whole batch, including derived display IDs, before merging any file.
        let mut pending = Vec::new();
        let mut edits = Vec::new();
        for (path, evidence) in self.parts.drain(..) {
            let key = identity(path);
            self.scope.include(key);
            let index = if let Some(i) = prior.iter().position(|f| f.identity == key) {
                i
            } else {
                if pending.len() >= available {
                    return Err(TooLarge);
                }
                let i = prior.len() + pending.len();
                let call = if i == 0 {
                    id.to_owned()
                } else {
                    format!("{id}#{i}")
                };
                if !safe(&call, guard) {
                    return Err(Denied);
                }
                pending.push(File {
                    identity: key,
                    call,
                    path: display(path, guard, false),
                    evidence: None,
                });
                i
            };
            edits.push((index, evidence));
        }
        Ok((pending, edits))
    }

    fn observe(&mut self, path: Option<&str>, value: &Value, guard: &SecretRedactor) {
        if let Some(summary) = diff(value, guard) {
            self.patches.push((path.map(identity), summary));
        }
    }
}

impl Files {
    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    fn patch(&mut self, path: Option<ContentDigest>, summary: DiffSummary) -> Option<usize> {
        if let Some(identity) = path {
            let index = self
                .items
                .iter()
                .position(|file| file.identity == identity)?;
            self.items[index].evidence = Some(Evidence::Original(summary));
            Some(index)
        } else if matches!(self.scope, Scope::One(_)) {
            self.provisional = Some(summary);
            Some(0)
        } else {
            None
        }
    }
}

impl File {
    fn detail(&self, provisional: Option<&DiffSummary>) -> ToolDetail {
        let diff = match &self.evidence {
            Some(Evidence::Original(summary)) => Some(summary),
            Some(Evidence::Replacement(summary)) => provisional.or(Some(summary)),
            None => provisional,
        };
        ToolDetail::FileEdit {
            path: self.path.clone(),
            diff: diff.cloned(),
        }
    }
}

fn diff_parts<'a>(
    parts: impl Iterator<Item = &'a Value>,
    guard: &SecretRedactor,
) -> Result<Vec<Change<'a>>> {
    let mut files: Vec<Change<'_>> = vec![];
    for part in parts {
        let path = path(part)?.ok_or(InvalidFrame)?;
        let evidence = diff(part, guard)
            .map(Evidence::Original)
            .or_else(|| replacement(part, guard).map(Evidence::Replacement));
        if let Some((_, prior)) = files.iter_mut().find(|(p, _)| *p == path) {
            merge(prior, evidence);
        } else {
            if files.len() >= LIMIT {
                return Err(TooLarge);
            }
            files.push((path, evidence));
        }
    }
    Ok(files)
}

// ACP provides full before/after text. Show the single replaced range, omitting shared edges.
fn replacement(part: &Value, guard: &SecretRedactor) -> Option<DiffSummary> {
    let old = part["oldText"].as_str()?;
    let new = part["newText"].as_str()?;
    if old == new {
        return Some(DiffSummary {
            added: 0,
            removed: 0,
            excerpt: String::new(),
        });
    }
    let common = old
        .lines()
        .zip(new.lines())
        .take_while(|(a, b)| a == b)
        .count();
    let before: Vec<_> = old.lines().skip(common).collect();
    let after: Vec<_> = new.lines().skip(common).collect();
    let tail = before
        .iter()
        .rev()
        .zip(after.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut patch = String::from("@@\n");
    for (sign, lines) in [('-', before), ('+', after)] {
        for line in &lines[..lines.len() - tail] {
            patch.push(sign);
            patch.push_str(line);
            patch.push('\n');
        }
    }
    summarize(&patch, guard)
}

#[test]
fn rejected_batch_never_commits_its_valid_prefix() -> Result<()> {
    use serde_json::json;
    let mut h = Harness::default();
    let mut guard = SecretRedactor::default();
    guard.register_canary("edit#2");
    let mut out = Vec::new();
    let send = |parts: Vec<Value>| json!({"toolCallId":"edit","content":parts});
    let part = |path: &str, patch: &str| json!({"type":"diff","path":path,"diff":patch});
    h.acp(&send(vec![part("x", "+x")]), &guard, &mut out)?;
    let bad = send(vec![part("x", "+wrong"), part("y", "+y"), part("z", "+z")]);
    assert_eq!(h.acp(&bad, &guard, &mut out), Err(Denied));
    assert_eq!(out.len(), 1);
    assert_eq!(h.remaining(), LIMIT - 1);
    h.acp(
        &json!({"toolCallId":"edit","status":"completed"}),
        &guard,
        &mut out,
    )?;
    assert_eq!(out.len(), 2);
    assert!(matches!(&out[1], Payload::ToolRichEvent(t)
        if matches!(&t.detail, ToolDetail::FileEdit {diff:Some(d),..} if d.excerpt=="+x")));
    Ok(())
}
