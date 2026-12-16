//! Internal zero-dependency RFC 8259 JSON + Codex TOML subset parser and
//! canonical ASCII JSON serializer shared by `upgrade_manifest` and `ecosystem_import`.

use core::fmt::Write as _;
use std::collections::BTreeMap;

pub(crate) const MAX_CONFIG_BYTES: usize = 128 * 1024;
pub(crate) const MAX_PARSE_DEPTH: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConfigVal {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<ConfigVal>),
    Obj(BTreeMap<String, ConfigVal>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParseError {
    TooLarge(usize),
    NestingTooDeep,
    JsonSyntax(usize),
    TomlSyntax(usize),
}

struct Cursor<'a> {
    src: &'a [u8],
    pos: usize,
    line: usize,
    toml: bool,
}

impl<'a> Cursor<'a> {
    fn err(&self) -> ParseError {
        if self.toml {
            ParseError::TomlSyntax(self.line)
        } else {
            ParseError::JsonSyntax(self.pos)
        }
    }
    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }
    fn take(&mut self, b: u8) -> bool {
        let hit = self.peek() == Some(b);
        if hit {
            self.line += usize::from(b == b'\n');
            self.pos += 1;
        }
        hit
    }
    fn ws(&mut self, nl: bool) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r') || (nl && b == b'\n') {
                self.line += usize::from(b == b'\n');
                self.pos += 1;
            } else if self.toml && b == b'#' {
                while self.peek().is_some_and(|c| c != b'\n') {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }
    fn dq_str(&mut self) -> Result<String, ParseError> {
        if !self.take(b'"') {
            return Err(self.err());
        }
        let hex4 = |src: &[u8], pos: &mut usize| -> Option<u16> {
            let s = core::str::from_utf8(src.get(*pos..*pos + 4)?).ok()?;
            *pos += 4;
            u16::from_str_radix(s, 16).ok()
        };
        let mut out = String::new();
        while let Some(b) = self.peek() {
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b < 0x20 {
                return Err(self.err());
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = self.peek().ok_or_else(|| self.err())?;
                self.pos += 1;
                let ch = match esc {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'/' => '/',
                    b'b' => '\u{0008}',
                    b'f' => '\u{000c}',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    b'u' => {
                        let u1 = hex4(self.src, &mut self.pos).ok_or_else(|| self.err())?;
                        let cp = if (0xD800..=0xDBFF).contains(&u1) {
                            if self.src.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err(self.err());
                            }
                            self.pos += 2;
                            let u2 = hex4(self.src, &mut self.pos).ok_or_else(|| self.err())?;
                            if !(0xDC00..=0xDFFF).contains(&u2) {
                                return Err(self.err());
                            }
                            0x10000 + ((u32::from(u1) - 0xD800) << 10) + (u32::from(u2) - 0xDC00)
                        } else {
                            u32::from(u1)
                        };
                        char::from_u32(cp).ok_or_else(|| self.err())?
                    }
                    _ => return Err(self.err()),
                };
                out.push(ch);
            } else {
                let ch = core::str::from_utf8(&self.src[self.pos..])
                    .ok()
                    .and_then(|s| s.chars().next())
                    .ok_or_else(|| self.err())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(self.err())
    }
    fn sq_str(&mut self) -> Result<String, ParseError> {
        self.pos += 1;
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == b'\'' {
                let out = core::str::from_utf8(&self.src[start..self.pos])
                    .map_err(|_| self.err())?
                    .to_owned();
                self.pos += 1;
                return Ok(out);
            }
            if matches!(b, b'\n' | b'\r') {
                return Err(self.err());
            }
            self.pos += 1;
        }
        Err(self.err())
    }
    fn toml_path(&mut self) -> Result<Vec<String>, ParseError> {
        let mut parts = Vec::new();
        loop {
            self.ws(false);
            let seg = match self.peek() {
                Some(b'"') => self.dq_str()?,
                Some(b'\'') => self.sq_str()?,
                _ => {
                    let s = self.pos;
                    while self
                        .peek()
                        .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    {
                        self.pos += 1;
                    }
                    if self.pos == s {
                        return Err(self.err());
                    }
                    core::str::from_utf8(&self.src[s..self.pos])
                        .map_err(|_| self.err())?
                        .to_owned()
                }
            };
            parts.push(seg);
            self.ws(false);
            if !self.take(b'.') {
                return Ok(parts);
            }
        }
    }
    fn val(&mut self, depth: usize) -> Result<ConfigVal, ParseError> {
        if depth > MAX_PARSE_DEPTH {
            return Err(ParseError::NestingTooDeep);
        }
        self.ws(!self.toml);
        match self.peek() {
            Some(b'{') => self.obj(depth + 1),
            Some(b'[') => self.arr(depth + 1),
            Some(b'"') => self.dq_str().map(ConfigVal::Str),
            Some(b'\'') if self.toml => self.sq_str().map(ConfigVal::Str),
            _ => self.scalar(),
        }
    }
    fn obj(&mut self, depth: usize) -> Result<ConfigVal, ParseError> {
        self.pos += 1;
        let (mut map, nl) = (BTreeMap::new(), !self.toml);
        loop {
            self.ws(nl);
            if map.is_empty() && self.take(b'}') {
                return Ok(ConfigVal::Obj(map));
            }
            let path = if self.toml {
                self.toml_path()?
            } else {
                vec![self.dq_str()?]
            };
            self.ws(nl);
            if !self.take(if self.toml { b'=' } else { b':' }) {
                return Err(self.err());
            }
            let v = self.val(depth)?;
            if !self.toml && map.contains_key(&path[0]) {
                return Err(self.err());
            }
            insert_path(&mut map, &path, v, self.line)?;
            self.ws(nl);
            if self.take(b',') {
                if self.toml && {
                    self.ws(false);
                    self.take(b'}')
                } {
                    return Ok(ConfigVal::Obj(map));
                }
                continue;
            }
            return if self.take(b'}') {
                Ok(ConfigVal::Obj(map))
            } else {
                Err(self.err())
            };
        }
    }
    fn arr(&mut self, depth: usize) -> Result<ConfigVal, ParseError> {
        self.pos += 1;
        let mut xs = Vec::new();
        loop {
            self.ws(true);
            if xs.is_empty() && self.take(b']') {
                return Ok(ConfigVal::Arr(xs));
            }
            xs.push(self.val(depth)?);
            self.ws(true);
            if self.take(b',') {
                if self.toml && {
                    self.ws(true);
                    self.take(b']')
                } {
                    return Ok(ConfigVal::Arr(xs));
                }
                continue;
            }
            return if self.take(b']') {
                Ok(ConfigVal::Arr(xs))
            } else {
                Err(self.err())
            };
        }
    }
    fn scalar(&mut self) -> Result<ConfigVal, ParseError> {
        let s = self.pos;
        while self
            .peek()
            .is_some_and(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}' | b'#'))
        {
            self.pos += 1;
        }
        let tok = core::str::from_utf8(&self.src[s..self.pos]).map_err(|_| self.err())?;
        match tok {
            "true" => Ok(ConfigVal::Bool(true)),
            "false" => Ok(ConfigVal::Bool(false)),
            "null" if !self.toml => Ok(ConfigVal::Null),
            t if is_valid_num(t, self.toml) => Ok(ConfigVal::Num(if self.toml {
                t.replace('_', "")
            } else {
                t.to_owned()
            })),
            _ => Err(self.err()),
        }
    }
}

fn is_valid_num(t: &str, toml: bool) -> bool {
    let cleaned;
    let s = if toml {
        if t.starts_with('_') || t.ends_with('_') || t.contains("__") {
            return false;
        }
        cleaned = t.replace('_', "");
        cleaned.strip_prefix('+').unwrap_or(&cleaned)
    } else {
        t
    };
    let rest = s.strip_prefix('-').unwrap_or(s);
    let (mant, exp) = rest
        .split_once(['e', 'E'])
        .map_or((rest, None), |(m, e)| (m, Some(e)));
    let (int_p, frac_p) = mant
        .split_once('.')
        .map_or((mant, None), |(i, f)| (i, Some(f)));
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit());
    let int_ok = int_p == "0" || (digits(int_p) && (toml || !int_p.starts_with('0')));
    let frac_ok = frac_p.is_none_or(digits);
    let exp_ok = exp.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    int_ok && frac_ok && exp_ok
}

fn insert_path(
    root: &mut BTreeMap<String, ConfigVal>,
    path: &[String],
    val: ConfigVal,
    line: usize,
) -> Result<(), ParseError> {
    let Some((first, rest)) = path.split_first() else {
        return Err(ParseError::TomlSyntax(line));
    };
    if rest.is_empty() {
        root.insert(first.clone(), val);
        return Ok(());
    }
    let ConfigVal::Obj(child) = root
        .entry(first.clone())
        .or_insert_with(|| ConfigVal::Obj(BTreeMap::new()))
    else {
        return Err(ParseError::TomlSyntax(line));
    };
    insert_path(child, rest, val, line)
}

pub(crate) fn parse_json(raw: &str) -> Result<ConfigVal, ParseError> {
    if raw.len() > MAX_CONFIG_BYTES {
        return Err(ParseError::TooLarge(raw.len()));
    }
    let mut c = Cursor {
        src: raw.as_bytes(),
        pos: 0,
        line: 1,
        toml: false,
    };
    let v = c.val(0)?;
    c.ws(true);
    if c.pos != c.src.len() {
        Err(c.err())
    } else {
        Ok(v)
    }
}

pub(crate) fn parse_toml(raw: &str) -> Result<BTreeMap<String, ConfigVal>, ParseError> {
    if raw.len() > MAX_CONFIG_BYTES {
        return Err(ParseError::TooLarge(raw.len()));
    }
    let mut c = Cursor {
        src: raw.as_bytes(),
        pos: 0,
        line: 1,
        toml: true,
    };
    let (mut root, mut sec, mut skip_aot) = (BTreeMap::new(), Vec::new(), false);
    loop {
        c.ws(true);
        let Some(b) = c.peek() else { break };
        if b == b'[' {
            c.pos += 1;
            let is_aot = c.take(b'[');
            sec = c.toml_path()?;
            c.ws(false);
            if !c.take(b']') || (is_aot && !c.take(b']')) {
                return Err(c.err());
            }
            skip_aot = is_aot;
        } else {
            let mut full = sec.clone();
            full.extend(c.toml_path()?);
            c.ws(false);
            if !c.take(b'=') {
                return Err(c.err());
            }
            let val = c.val(0)?;
            if !skip_aot {
                insert_path(&mut root, &full, val, c.line)?;
            }
        }
        c.ws(false);
        if c.peek().is_some() && !c.take(b'\n') {
            return Err(c.err());
        }
    }
    Ok(root)
}

pub(crate) fn write_canonical_json_ascii(out: &mut String, val: &ConfigVal) {
    match val {
        ConfigVal::Null => out.push_str("null"),
        ConfigVal::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        ConfigVal::Num(n) => out.push_str(n),
        ConfigVal::Str(s) => write_ascii_str(out, s),
        ConfigVal::Arr(xs) => {
            out.push('[');
            for (i, x) in xs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical_json_ascii(out, x);
            }
            out.push(']');
        }
        ConfigVal::Obj(m) => {
            out.push('{');
            for (i, (k, v)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_ascii_str(out, k);
                out.push(':');
                write_canonical_json_ascii(out, v);
            }
            out.push('}');
        }
    }
}

fn write_ascii_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (!c.is_ascii() && (c as u32) <= 0xFFFF) => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c if c.is_ascii() => out.push(c),
            c => {
                let mut pair = [0u16; 2];
                for u in c.encode_utf16(&mut pair) {
                    let _ = write!(out, "\\u{:04x}", *u);
                }
            }
        }
    }
    out.push('"');
}
