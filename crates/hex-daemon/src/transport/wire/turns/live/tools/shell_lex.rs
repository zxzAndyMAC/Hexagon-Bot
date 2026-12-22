#![forbid(unsafe_code)]
//! Pure zero-I/O POSIX §2.2 shell lexer, single-layer login-shell unwrapper,
//! and quote-aware command/redirection splitter (`<= 240L`).

use std::{iter::Peekable, str::Chars};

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
fn step_q(
    q: &mut Option<char>,
    ch: char,
    it: &mut impl Iterator<Item = char>,
    cur: &mut String,
) -> Option<()> {
    match (*q, ch) {
        (Some('\''), '\'') | (Some('"'), '"') => *q = None,
        (Some('"'), '\\') => match it.next()? {
            '\n' => {}
            c @ ('"' | '\\' | '$' | '`') => cur.push(c),
            c => cur.extend(['\\', c]),
        },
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
    let (mut out, mut cur, mut on, mut q) = (Vec::new(), String::new(), false, None);
    let mut it = input.chars();
    while let Some(ch) = it.next() {
        if q.is_some() {
            step_q(&mut q, ch, &mut it, &mut cur)?;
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

#[derive(Default)]
struct Lex {
    segs: Segs,
    seg: Vec<(ShellTokenKind, String)>,
    cur: String,
    on: bool,
    quoted: bool,
    has_cmd: bool,
    redir: bool,
    pipe: bool,
}
impl Lex {
    fn flush(&mut self) {
        if std::mem::take(&mut self.on) {
            let k = if std::mem::take(&mut self.redir) {
                ShellTokenKind::RedirectTarget
            } else if !self.has_cmd {
                self.has_cmd = true;
                ShellTokenKind::Command
            } else {
                ShellTokenKind::Arg
            };
            self.seg.push((k, std::mem::take(&mut self.cur)));
            self.quoted = false;
        }
    }
}

/// Quote-aware command segmentation with POSIX §2.2 unescaping and redirection tagging.
pub(crate) fn split_shell_commands(script: &str) -> Option<Segs> {
    let (mut s, mut q, mut it) = (Lex::default(), None, script.chars().peekable());
    while let Some(ch) = it.next() {
        if q.is_some() {
            step_q(&mut q, ch, &mut it, &mut s.cur)?;
            continue;
        }
        match ch {
            '\'' | '"' => (q, s.on, s.quoted) = (Some(ch), true, true),
            '\\' => step_bs(&mut it, &mut s.cur, &mut s.on)?,
            '&' if it.peek() == Some(&'>') => {
                s.flush();
                (!s.redir).then_some(())?;
                let _ = (it.next(), it.next_if_eq(&'>'));
                s.redir = true;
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
                (!s.redir).then_some(())?;
                s.redir = match (ch, it.peek().copied()) {
                    ('>', Some('>' | '|')) | ('<', Some('>')) => it.next().is_some(),
                    ('<', Some('<')) => {
                        let _ = (it.next(), it.next_if(|c| matches!(c, '<' | '-')));
                        false
                    }
                    ('>' | '<', Some('&')) => {
                        it.next();
                        !consume_fd_dup(&mut it)?
                    }
                    _ => true,
                };
            }
            c if is_sep(c) => {
                s.flush();
                (!s.redir).then_some(())?;
                let next_pipe = match (c, it.peek()) {
                    ('|', Some('|')) | ('&', Some('&')) => it.next().is_none(),
                    ('|', Some('&')) => it.next().is_some(),
                    ('|', _) => true,
                    ('(' | '{', _) => s.seg.is_empty() && s.pipe,
                    _ => false,
                };
                if !s.seg.is_empty() {
                    s.segs.push((s.pipe, std::mem::take(&mut s.seg)));
                    s.has_cmd = false;
                }
                s.pipe = next_pipe;
            }
            c if c.is_ascii_whitespace() => s.flush(),
            c => {
                s.cur.push(c);
                s.on = true;
            }
        }
    }
    (q.is_none() && {
        s.flush();
        !s.redir
    })
    .then_some(())?;
    if !s.seg.is_empty() {
        s.segs.push((s.pipe, s.seg));
    }
    Some(s.segs)
}
