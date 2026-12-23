#![forbid(unsafe_code)]
//! Pure zero-I/O POSIX §2.2 shell lexer, single-layer login-shell unwrapper,
//! and quote-aware command/redirection splitter (`<= 240L`).

use std::{collections::VecDeque, iter::Peekable, str::Chars};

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

/// Restricts commands carrying quoted heredocs strictly to inert file-write sinks (`cat` / `tee`),
/// optionally preceded/accompanied by harmless prep (`mkdir [-p] <dir>...` or `set -C`), with ZERO
/// pipes and every heredoc delimiter consumed by a valid sink. Returns any `tee` target file paths
/// so the caller can validate them against the workspace shield.
pub(crate) fn validate_heredoc_write_sinks(header: &str, delims: &[&str]) -> Option<Vec<String>> {
    let segs = split_shell_commands(header)?;
    let mut remaining: Vec<&str> = delims.to_vec();
    let mut tee_targets = Vec::new();
    let mut sinks = 0usize;
    for (after_pipe, seg) in segs {
        if after_pipe {
            return None;
        }
        let mut cmd: Option<&str> = None;
        let mut args: Vec<&str> = Vec::new();
        let mut redirs = 0usize;
        for (kind, tok) in &seg {
            match kind {
                ShellTokenKind::Command => {
                    if cmd.is_some() {
                        return None;
                    }
                    cmd = Some(tok.as_str());
                }
                ShellTokenKind::Arg => args.push(tok.as_str()),
                ShellTokenKind::RedirectTarget => redirs += 1,
            }
        }
        match cmd? {
            "mkdir" | "/bin/mkdir" | "/usr/bin/mkdir" => {
                if redirs != 0 {
                    return None;
                }
                let mut dirs = 0usize;
                for a in args {
                    if a == "-p" {
                        continue;
                    }
                    if a.is_empty() || a.starts_with('-') {
                        return None;
                    }
                    dirs += 1;
                }
                if dirs == 0 {
                    return None;
                }
            }
            "set" => {
                if redirs != 0 || args != ["-C"] {
                    return None;
                }
            }
            "cat" | "/bin/cat" => {
                if redirs == 0 {
                    return None;
                }
                let mut consumed = 0usize;
                for a in args {
                    let pos = remaining.iter().position(|&d| d == a)?;
                    remaining.remove(pos);
                    consumed += 1;
                }
                if consumed == 0 {
                    return None;
                }
                sinks += 1;
            }
            "tee" | "/usr/bin/tee" => {
                let mut consumed = 0usize;
                let mut targets = 0usize;
                for a in args {
                    if a == "-a" {
                        continue;
                    }
                    if let Some(pos) = remaining.iter().position(|&d| d == a) {
                        remaining.remove(pos);
                        consumed += 1;
                    } else if !a.is_empty() && !a.starts_with('-') {
                        tee_targets.push(a.to_owned());
                        targets += 1;
                    } else {
                        return None;
                    }
                }
                if consumed == 0 || (targets == 0 && redirs == 0) {
                    return None;
                }
                sinks += 1;
            }
            _ => return None,
        }
    }
    (remaining.is_empty() && sinks >= 1).then_some(tee_targets)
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

    #[test]
    fn validate_heredoc_sinks_allows_inert_writes_and_blocks_interpreters_and_pipes() {
        assert_eq!(
            validate_heredoc_write_sinks("cat <<'EOF' > art.svg", &["EOF"]),
            Some(vec![])
        );
        assert_eq!(
            validate_heredoc_write_sinks(
                "mkdir -p sub/dir && set -C && cat <<'EOF' > sub/dir/a.svg",
                &["EOF"]
            ),
            Some(vec![])
        );
        assert_eq!(
            validate_heredoc_write_sinks("tee -a out.txt <<'EOF'", &["EOF"]),
            Some(vec!["out.txt".to_owned()])
        );
        assert_eq!(
            validate_heredoc_write_sinks("tee .env <<'EOF'", &["EOF"]),
            Some(vec![".env".to_owned()])
        );
        for bad in [
            "sh <<'EOF'",
            "bash <<'EOF'",
            "python3 - <<'EOF'",
            "node <<'EOF'",
            "perl <<'EOF'",
            "cat <<'EOF' | sh",
            "cat <<'EOF' | python3",
            "cat <<'EOF'",
            "cat .env <<'EOF' > out.txt",
            "tee <<'EOF'",
            "mkdir -p a > out.txt && cat <<'EOF' > b.txt",
            "set -e && cat <<'EOF' > b.txt",
        ] {
            assert_eq!(
                validate_heredoc_write_sinks(bad, &["EOF"]),
                None,
                "must reject {bad}"
            );
        }
    }
}
