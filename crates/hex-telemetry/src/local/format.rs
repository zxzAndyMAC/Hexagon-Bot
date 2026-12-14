use super::*;
use serde_json::Value;
use sqlite::{Database, Value as Field};
type Row = (DigestId, Counts);
fn n(v: &Value) -> Result<u64> {
    if v.is_null() {
        Ok(0)
    } else {
        v.as_u64().ok_or(Error::Format)
    }
}
fn id(v: &Value) -> Option<DigestId> {
    Some(hash(v.as_str()?.as_bytes()))
}
fn count(v: &Value) -> Result<Counts> {
    Ok(Counts {
        input: n(&v["input"])?,
        output: n(&v["output"])?,
        read: n(&v["cache"]["read"])?,
        write: n(&v["cache"]["write"])?,
        reasoning: n(&v["reasoning"])?,
    })
}
pub(super) fn parse(source: Source, v: &Value) -> Result<Option<Row>> {
    let (stable, c) = match source {
        Source::Claude if v["type"] == "assistant" && v["message"]["usage"].is_object() => {
            let u = &v["message"]["usage"];
            (
                id(&v["requestId"]).or_else(|| id(&v["message"]["id"])),
                Counts {
                    input: n(&u["input_tokens"])?,
                    output: n(&u["output_tokens"])?,
                    read: n(&u["cache_read_input_tokens"])?,
                    write: n(&u["cache_creation_input_tokens"])?,
                    reasoning: 0,
                },
            )
        }
        Source::Codex if v["type"] == "event_msg" && v["payload"]["type"] == "token_count" => {
            let u = &v["payload"]["info"]["last_token_usage"];
            if !u.is_object() {
                return Ok(None);
            }
            let counts = Counts::inclusive(
                n(&u["input_tokens"])?,
                n(&u["cached_input_tokens"])?,
                n(&u["output_tokens"])?,
                n(&u["reasoning_output_tokens"])?,
            )
            .ok_or(Error::Format)?;
            let fallback = || {
                Some(hash(
                    format!("{}:{counts:?}", v["timestamp"].as_str()?).as_bytes(),
                ))
            };
            (id(&v["payload"]["request_id"]).or_else(fallback), counts)
        }
        Source::Gemini if v["type"] == "gemini" && v["tokens"].is_object() => {
            let u = &v["tokens"];
            let mut counts = count(u)?;
            counts.read = n(&u["cached"])?;
            counts.reasoning = n(&u["thoughts"])?;
            counts.output = counts
                .output
                .checked_add(counts.reasoning)
                .ok_or(Error::Format)?;
            let tool = n(&u["tool"])?;
            if u["total"]
                .as_u64()
                .is_none_or(|t| u128::from(t) < counts.total() + u128::from(tool))
            {
                counts.input = counts.input.checked_sub(counts.read).ok_or(Error::Format)?;
            }
            counts.input = counts.input.checked_add(tool).ok_or(Error::Format)?;
            (id(&v["id"]), counts)
        }
        Source::OpenCode if v["role"] == "assistant" && v["tokens"].is_object() => {
            (id(&v["id"]), count(&v["tokens"])?)
        }
        Source::Antigravity if v["type"] == "usage" => {
            let mut c = count(v)?;
            c.read = n(&v["cacheRead"])?;
            c.write = n(&v["cacheWrite"])?;
            if v["v"] == 2 {
                c.output = c.output.checked_add(c.reasoning).ok_or(Error::Format)?
            }
            (id(&v["responseId"]), c)
        }
        _ => return Ok(None),
    };
    Ok(Some((
        stable.unwrap_or_else(|| hash(v.to_string().as_bytes())),
        c,
    )))
}

pub(super) fn sqlite_rows(
    source: Source,
    data: &[u8],
    wal: &[u8],
    out: &mut Vec<Row>,
) -> Result<()> {
    let db = if wal.is_empty() {
        Database::open(data)
    } else {
        Database::open_with_wal(data, wal)
    }
    .map_err(|_| Error::Format)?;
    if !db.problems.is_empty() {
        return Err(Error::Format);
    }
    let names: &[&str] = match source {
        Source::OpenCode => &["message", "session_message"],
        Source::Antigravity => &["gen_metadata"],
        _ => return Err(Error::Format),
    };
    let mut found = false;
    for &name in names {
        let Some(table) = db.table(name) else {
            continue;
        };
        found = true;
        let cols = table.column_names();
        let mut rows = db.rows(name).map_err(|_| Error::Format)?;
        for row in &mut rows {
            let field = |k: &str| {
                cols.iter()
                    .position(|&s| s == k)
                    .and_then(|i| row.values.get(i))
            };
            match (source, field("data")) {
                (Source::OpenCode, Some(Field::Text(text))) => {
                    let v: Value = serde_json::from_str(text).map_err(|_| Error::Format)?;
                    let assistant = if name == "message" {
                        v["role"] == "assistant"
                    } else {
                        field("type").and_then(Field::as_text) == Some("assistant")
                    };
                    if assistant && v["tokens"].is_object() {
                        let key = field("id").and_then(Field::as_text).ok_or(Error::Format)?;
                        out.push((hash(key.as_bytes()), count(&v["tokens"])?))
                    }
                }
                (Source::Antigravity, Some(Field::Blob(blob))) => {
                    if let Some(row) = generation(blob)? {
                        out.push(row)
                    }
                }
                _ => return Err(Error::Format),
            }
        }
        if !rows.problems().is_empty() {
            return Err(Error::Format);
        }
    }
    if !found {
        return Err(Error::Format);
    }
    Ok(())
}

// Antigravity GeneratorMetadata.chatModel(1).usage(4). Unknown fields
// are skipped according to wire type; never materialize prompts or labels.
fn varint(data: &mut &[u8]) -> Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = data.split_first().ok_or(Error::Format)?;
        *data = rest;
        if shift == 63 && byte > 1 {
            return Err(Error::Format);
        }
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value);
        }
    }
    Err(Error::Format)
}
fn fields<'a>(mut bytes: &'a [u8], mut visit: impl FnMut(u64, u64, &'a [u8])) -> Result<()> {
    while !bytes.is_empty() {
        let tag = varint(&mut bytes)?;
        let len = match tag & 7 {
            0 => {
                visit(tag >> 3, varint(&mut bytes)?, &[]);
                continue;
            }
            1 => 8,
            2 => usize::try_from(varint(&mut bytes)?).map_err(|_| Error::Format)?,
            5 => 4,
            _ => return Err(Error::Format),
        };
        let (s, rest) = bytes.split_at_checked(len).ok_or(Error::Format)?;
        if tag & 7 == 2 {
            visit(tag >> 3, 0, s)
        }
        bytes = rest;
    }
    Ok(())
}
fn generation(blob: &[u8]) -> Result<Option<Row>> {
    let mut usage = blob;
    for tag in [1, 4] {
        let mut sub = None;
        fields(usage, |id, _, b| {
            if id == tag {
                sub = Some(b)
            }
        })?;
        let Some(inner) = sub else { return Ok(None) };
        usage = inner;
    }
    let mut c = Counts::default();
    let mut response = None;
    let mut text = 0;
    fields(usage, |id, n, b| match id {
        2 => c.input = n,
        3 => c.output = n,
        4 => c.write = n,
        5 => c.read = n,
        9 => c.reasoning = n,
        10 => text = n,
        11 if !b.is_empty() => response = Some(hash(b)),
        _ => {}
    })?;
    if c.output == 0 {
        c.output = c.reasoning.checked_add(text).ok_or(Error::Format)?
    }
    if c.reasoning > c.output {
        return Err(Error::Format);
    }
    Ok(Some((response.unwrap_or_else(|| hash(blob)), c)))
}
