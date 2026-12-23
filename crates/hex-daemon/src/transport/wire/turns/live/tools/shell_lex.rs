#![forbid(unsafe_code)]
//! Pure zero-I/O POSIX §2.2 shell lexer, single-layer login-shell unwrapper,
//! and quote-aware command/redirection splitter (`<= 240L`).

use std::{collections::VecDeque, iter::Peekable, str::Chars};

#[path = "heredoc_plan.rs"]
mod heredoc_plan;
pub(crate) use heredoc_plan::{HeredocPlan, validate_heredoc_write_sinks};

const LOGIN_SH: &str =
    "zsh bash sh /bin/zsh /bin/bash /bin/sh /usr/bin/zsh /usr/bin/bash /usr/bin/sh";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UnwrappedShell<'a> {
    Direct(&'a str),
    LoginInner(String),
    Malformed,
}
impl UnwrappedShell<'_> {
    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::Direct(s) => Some(s),
            Self::LoginInner(s) => Some(s.as_str()),
            Self::Malformed => None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellTokenKind {
    Command,
    Arg,
    RedirectTarget,
}
fn is_login(w: &str) -> bool {
    LOGIN_SH.split(' ').any(|x| x == w)
}
fn is_sep(c: char) -> bool {
    ";|&\n\r(){}`".contains(c)
}
fn is_exp_next(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(c, '(' | '{' | '_' | '@' | '*' | '#' | '?' | '!' | '$' | '-')
}
fn step_q(
    q: &mut Option<char>,
    ch: char,
    it: &mut Peekable<Chars<'_>>,
    cur: &mut String,
    exp: &mut bool,
) -> Option<()> {
    match (*q, ch) {
        (Some('\''), '\'') | (Some('"'), '"') => *q = None,
        (Some('"'), '\\') => match it.next()? {
            '\n' => {}
            c @ ('"' | '\\' | '$' | '`') => cur.push(c),
            c => cur.extend(['\\', c]),
        },
        (Some('"'), '`') => {
            *exp = true;
            cur.push('`');
        }
        (Some('"'), '$') => {
            *exp |= it.peek().is_some_and(|&n| is_exp_next(n));
            cur.push('$');
        }
        (_, c) => cur.push(c),
    }
    Some(())
}

fn step_bs(it: &mut impl Iterator<Item = char>, cur: &mut String, on: &mut bool) -> Option<()> {
    let next = it.next()?;
    if next != '\n' {
        cur.push(next);
        *on = true;
    }
    Some(())
}

/// Splits `input` into words using POSIX §2.2 quoting/escaping (preserves `''`/`""`).
/// Returns `None` fail-closed on unclosed quotes or a trailing lone unquoted `\`.
pub(crate) fn posix_split_words(input: &str) -> Option<Vec<String>> {
    let (mut out, mut cur, mut on, mut q, mut exp) =
        (Vec::new(), String::new(), false, None, false);
    let mut it = input.chars().peekable();
    while let Some(ch) = it.next() {
        if q.is_some() {
            step_q(&mut q, ch, &mut it, &mut cur, &mut exp)?;
        } else if matches!(ch, '\'' | '"') {
            (q, on) = (Some(ch), true);
        } else if ch == '\\' {
            step_bs(&mut it, &mut cur, &mut on)?;
        } else if ch.is_ascii_whitespace() {
            if std::mem::take(&mut on) {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
            on = true;
        }
    }
    q.is_none().then_some(())?;
    if on {
        out.push(cur);
    }
    Some(out)
}

/// Strips AT MOST ONE outer `(/bin/|/usr/bin/)?(zsh|bash|sh) (-c|-lc|-cl) <script>` wrapper.
pub(crate) fn unwrap_single_login_shell(cmd: &str) -> UnwrappedShell<'_> {
    let s = cmd.trim();
    let mut raw = s.split_ascii_whitespace();
    let is_c = |f: &str| matches!(f, "-c" | "-lc" | "-cl");
    let extract = |w: Vec<String>| match w.as_slice() {
        [_, _, body] if !body.trim().is_empty() => UnwrappedShell::LoginInner(body.clone()),
        _ => UnwrappedShell::Malformed,
    };
    if matches!((raw.next(), raw.next()), (Some(p), Some(f)) if is_login(p) && is_c(f)) {
        return posix_split_words(s).map_or(UnwrappedShell::Malformed, extract);
    }
    match posix_split_words(s) {
        Some(w) if w.len() >= 2 && is_login(&w[0]) && is_c(&w[1]) => extract(w),
        _ => UnwrappedShell::Direct(s),
    }
}

fn consume_fd_dup(it: &mut Peekable<Chars<'_>>) -> Option<bool> {
    while it.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
    let first = *it.peek()?;
    (!is_sep(first) && !matches!(first, '<' | '>')).then_some(())?;
    let (mut probe, mut n, mut digits, mut dash) = (it.clone(), 0usize, true, false);
    while let Some(&c) = probe.peek() {
        if c.is_ascii_whitespace() || is_sep(c) || matches!(c, '<' | '>') {
            break;
        }
        if matches!(c, '\'' | '"' | '\\') {
            return Some(false);
        }
        (dash, digits, n) = (n == 0 && c == '-', digits && c.is_ascii_digit(), n + 1);
        probe.next();
    }
    if n > 0 && (dash || digits) {
        (0..n).for_each(|_| _ = it.next());
        return Some(true);
    }
    Some(false)
}

type Segs = Vec<(bool, Vec<(ShellTokenKind, String)>)>;

struct LexTok {
    pub kind: ShellTokenKind,
    pub val: String,
    pub is_hdoc: bool,
    pub shell_exp: bool,
}
struct LexSeg<'a> {
    pub after_pipe: bool,
    pub raw: &'a str,
    pub toks: Vec<LexTok>,
    pub has_any_redir: bool,
}

#[derive(Default)]
struct Lex<'a> {
    segs: Vec<LexSeg<'a>>,
    seg: Vec<LexTok>,
    cur: String,
    on: bool,
    quoted: bool,
    has_cmd: bool,
    redir: bool,
    hdoc: bool,
    any_redir: bool,
    exp: bool,
    pipe: bool,
    strict_op: u8, // 0=none, 1=seq, 2=and_or_pipe
    seg_start: usize,
}
impl<'a> Lex<'a> {
    fn flush(&mut self) {
        if std::mem::take(&mut self.on) {
            let is_hdoc = std::mem::take(&mut self.hdoc);
            let kind = if std::mem::take(&mut self.redir) {
                ShellTokenKind::RedirectTarget
            } else if !self.has_cmd && !is_hdoc {
                self.has_cmd = true;
                ShellTokenKind::Command
            } else {
                ShellTokenKind::Arg
            };
            self.seg.push(LexTok {
                kind,
                val: std::mem::take(&mut self.cur),
                is_hdoc,
                shell_exp: std::mem::take(&mut self.exp),
            });
            self.quoted = false;
        }
    }
    fn push(&mut self, script: &'a str, end: usize, next_start: usize, next_pipe: bool, op: u8) {
        self.segs.push(LexSeg {
            after_pipe: self.pipe,
            raw: script[self.seg_start..end].trim(),
            toks: std::mem::take(&mut self.seg),
            has_any_redir: std::mem::take(&mut self.any_redir),
        });
        (self.has_cmd, self.pipe, self.strict_op, self.seg_start) =
            (false, next_pipe, op, next_start);
    }
}

fn lex_script(script: &str, strict: bool) -> Option<Vec<LexSeg<'_>>> {
    let (mut s, mut q, mut it) = (Lex::default(), None, script.chars().peekable());
    let mut pos = 0usize;
    while let Some(ch) = it.next() {
        let idx = pos;
        pos += ch.len_utf8();
        if q.is_some() {
            let before = it.clone().count();
            step_q(&mut q, ch, &mut it, &mut s.cur, &mut s.exp)?;
            if it.clone().count() < before {
                pos = script.len() - it.clone().map(char::len_utf8).sum::<usize>();
            }
            continue;
        }
        match ch {
            '\'' | '"' => (q, s.on, s.quoted) = (Some(ch), true, true),
            '\\' => {
                step_bs(&mut it, &mut s.cur, &mut s.on)?;
                pos = script.len() - it.clone().map(char::len_utf8).sum::<usize>();
            }
            '&' if it.peek() == Some(&'>') => {
                s.flush();
                (!s.redir && !s.hdoc).then_some(())?;
                let _ = (it.next(), it.next_if_eq(&'>'));
                pos = script.len() - it.clone().map(char::len_utf8).sum::<usize>();
                (s.redir, s.any_redir) = (true, true);
            }
            '>' | '<' => {
                if s.on
                    && !s.quoted
                    && !s.cur.is_empty()
                    && s.cur.bytes().all(|b| b.is_ascii_digit())
                {
                    s.cur.clear();
                    s.on = false;
                } else {
                    s.flush();
                }
                (!s.redir && !s.hdoc).then_some(())?;
                s.any_redir = true;
                s.redir = match (ch, it.peek().copied()) {
                    ('>', Some('>' | '|')) | ('<', Some('>')) => it.next().is_some(),
                    ('<', Some('<')) => {
                        let _ = it.next();
                        if it.peek() == Some(&'<') {
                            (!strict).then_some(())?;
                            let _ = it.next();
                        } else {
                            let _ = it.next_if_eq(&'-');
                            s.hdoc = true;
                        }
                        false
                    }
                    ('>' | '<', Some('&')) => {
                        let _ = it.next();
                        !consume_fd_dup(&mut it)?
                    }
                    _ => true,
                };
                pos = script.len() - it.clone().map(char::len_utf8).sum::<usize>();
            }
            c if is_sep(c) => {
                s.flush();
                (!s.redir && !s.hdoc).then_some(())?;
                if strict {
                    match (c, it.peek().copied()) {
                        ('(' | ')' | '{' | '}' | '`', _) | ('|', Some('|' | '&')) => return None,
                        ('&', Some('&')) => {
                            let _ = it.next();
                            pos += 1;
                            (!s.seg.is_empty()).then_some(())?;
                            s.push(script, idx, pos, false, 2);
                        }
                        ('&', _) => return None,
                        ('|', _) => {
                            (!s.seg.is_empty()).then_some(())?;
                            s.push(script, idx, pos, true, 2);
                        }
                        (';' | '\n' | '\r', _) if !s.seg.is_empty() => {
                            s.push(script, idx, pos, false, 1);
                        }
                        (';', _) if s.strict_op == 2 => return None,
                        _ => s.seg_start = pos,
                    }
                } else {
                    let next_pipe = match (c, it.peek()) {
                        ('|', Some('|')) | ('&', Some('&')) => it.next().is_none(),
                        ('|', Some('&')) => it.next().is_some(),
                        ('|', _) => true,
                        ('(' | '{', _) => s.seg.is_empty() && s.pipe,
                        _ => false,
                    };
                    pos = script.len() - it.clone().map(char::len_utf8).sum::<usize>();
                    if !s.seg.is_empty() {
                        s.push(script, idx, pos, next_pipe, 0);
                    } else {
                        s.pipe = next_pipe;
                        s.seg_start = pos;
                    }
                }
            }
            c if c.is_ascii_whitespace() => s.flush(),
            '$' => {
                s.exp |= it.peek().is_some_and(|&n| is_exp_next(n));
                s.cur.push('$');
                s.on = true;
            }
            c => {
                s.cur.push(c);
                s.on = true;
            }
        }
    }
    (q.is_none() && {
        s.flush();
        !s.redir && !s.hdoc
    })
    .then_some(())?;
    if !s.seg.is_empty() {
        s.push(script, script.len(), script.len(), false, 1);
    } else if strict && s.strict_op == 2 {
        return None;
    }
    Some(s.segs)
}

/// Quote-aware command segmentation with POSIX §2.2 unescaping and redirection tagging.
pub(crate) fn split_shell_commands(script: &str) -> Option<Segs> {
    Some(
        lex_script(script, false)?
            .into_iter()
            .map(|s| {
                (
                    s.after_pipe,
                    s.toks.into_iter().map(|t| (t.kind, t.val)).collect(),
                )
            })
            .collect(),
    )
}

/// Separates POSIX §2.7.4 quoted heredocs (`<<'DELIM'`, `<<-'DELIM'`, `<<"DELIM"`, `<<-"DELIM"`)
/// into the command header (including any lines after closing delimiters) and `(delim, body)`
/// pairs. Ignores unquoted `#` end-of-line comments at word boundaries. Returns `None` fail-closed
/// on unquoted heredoc delimiters, malformed/unsafe delimiters, or unclosed heredocs reaching EOF.
pub(crate) fn strip_quoted_heredocs(script: &str) -> Option<(String, Vec<(String, String)>)> {
    if script.is_empty() {
        return Some((String::new(), Vec::new()));
    }
    let mut header = String::with_capacity(script.len().min(4096));
    let mut bodies = Vec::new();
    let mut pending: VecDeque<(String, bool)> = VecDeque::new();
    let mut cur_body: Option<(String, bool, String)> = None;
    let mut q: Option<char> = None;
    let mut rest = script;
    loop {
        let (line, has_nl) = match rest.find('\n') {
            Some(i) => {
                let l = &rest[..i];
                rest = &rest[i + 1..];
                (l, true)
            }
            None => {
                let l = rest;
                rest = "";
                (l, false)
            }
        };
        if let Some((delim, strip_tabs, mut buf)) = cur_body.take() {
            let candidate = if strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if candidate == delim {
                bodies.push((delim, buf));
                if let Some((next_d, next_tabs)) = pending.pop_front() {
                    cur_body = Some((next_d, next_tabs, String::new()));
                }
            } else {
                buf.push_str(line);
                if has_nl {
                    buf.push('\n');
                }
                cur_body = Some((delim, strip_tabs, buf));
            }
        } else {
            header.push_str(line);
            if has_nl {
                header.push('\n');
            }
            let mut it = line.chars().peekable();
            let mut at_word_start = true;
            while let Some(ch) = it.next() {
                if let Some(active) = q {
                    match (active, ch) {
                        ('\'', '\'') | ('"', '"') => q = None,
                        ('"', '\\') => {
                            let _ = it.next();
                        }
                        _ => {}
                    }
                    at_word_start = false;
                    continue;
                }
                if at_word_start && ch == '#' {
                    break;
                }
                match ch {
                    '\'' | '"' => {
                        q = Some(ch);
                        at_word_start = false;
                    }
                    '\\' => {
                        let _ = it.next();
                        at_word_start = false;
                    }
                    '<' if it.peek() == Some(&'<') => {
                        it.next();
                        if it.peek() == Some(&'<') {
                            it.next();
                            at_word_start = false;
                            continue;
                        }
                        let strip_tabs = it.next_if_eq(&'-').is_some();
                        while it.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
                        let Some(dq @ ('\'' | '"')) = it.next() else {
                            return None;
                        };
                        let mut delim = String::new();
                        let mut closed = false;
                        for dc in it.by_ref() {
                            if dc == dq {
                                closed = true;
                                break;
                            }
                            if dq == '"' && dc == '\\' {
                                return None;
                            }
                            delim.push(dc);
                        }
                        if !closed || delim.is_empty() || delim.len() > 64 {
                            return None;
                        }
                        if let Some(&next_ch) = it.peek()
                            && !next_ch.is_ascii_whitespace()
                            && !is_sep(next_ch)
                            && !matches!(next_ch, '<' | '>')
                        {
                            return None;
                        }
                        if !delim
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                        {
                            return None;
                        }
                        pending.push_back((delim, strip_tabs));
                        at_word_start = false;
                    }
                    c if c.is_ascii_whitespace() || ";|&(){\n\r".contains(c) => {
                        at_word_start = true;
                    }
                    _ => at_word_start = false,
                }
            }
            if has_nl && let Some((next_d, next_tabs)) = pending.pop_front() {
                cur_body = Some((next_d, next_tabs, String::new()));
            }
        }
        if !has_nl || rest.is_empty() {
            break;
        }
    }
    if cur_body.is_some() || !pending.is_empty() {
        return None;
    }
    Some((header, bodies))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_heredoc_ignores_word_boundary_comments_and_preserves_midword_hash() {
        let (hdr, docs) = strip_quoted_heredocs("echo hi # <<'EOF'").unwrap_or_default();
        assert_eq!(hdr, "echo hi # <<'EOF'");
        assert!(docs.is_empty());

        let (hdr2, docs2) = strip_quoted_heredocs("echo foo#bar && cat <<'EOF' > a.txt\nhi\nEOF")
            .unwrap_or_default();
        assert!(hdr2.contains("foo#bar"));
        assert_eq!(docs2, vec![("EOF".to_owned(), "hi\n".to_owned())]);
    }
}
