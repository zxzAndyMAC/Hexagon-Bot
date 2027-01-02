#![forbid(unsafe_code)]
//! Strict 3-zone heredoc compound validator & read-only inline Python verifier.

use super::{
    ShellTokenKind, lex_script,
    zone2_verify::{validate_zone2_segment, zone2_base},
};
use crate::transport::wire::turns::live::tools::shell_risk;
use std::{iter::Peekable, str::CharIndices};

const PY_CMDS: &str = "python3 /usr/bin/python3 python /usr/bin/python";
const EXEC_EXTS: &str =
    ".py .pyw .pyc .pyo .pth .so .dylib .sh .bash .zsh .ksh .js .mjs .cjs .rb .pl";
const PY_IMPORTS: &str = "re json html html.parser xml xml.etree xml.etree.ElementTree pathlib \
sys math collections difflib hashlib base64 ast io string textwrap itertools functools \
statistics urllib.parse";
const PY_BLOCKED: &str = "exec eval compile execfile getattr setattr delattr globals locals vars \
builtins importlib runpy os subprocess shutil socket http ctypes cffi pty popen system spawn \
fork kill unlink rmdir rename replace mkdir chmod chown symlink symlink_to hardlink_to link \
truncate touch lchmod write_text write_bytes breakpoint chr fromhex codecs pickle marshal \
tempfile requests webbrowser FileIO open_code modules meta_path path_hooks path_importer_cache \
settrace setprofile addaudithook audit excepthook breakpointhook _getframe _current_frames \
execv execve execvp execvpe execl execle execlp execlpe posix_spawn posix_spawnp remove \
removedirs makedirs renames putenv unsetenv mknod mkfifo forkpty killpg input write writelines \
home expanduser parent parents cwd root anchor from_uri with_name with_stem with_suffix \
with_segments joinpath iterparse";
const PATH_CTORS: &str = "Path PosixPath PurePath PurePosixPath WindowsPath PureWindowsPath";
const PY_SENSITIVE: &str = ".env .ssh .aws .gnupg .hexagon .git";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeredocPlan {
    pub write_targets: Vec<String>,
    pub read_paths: Vec<String>,
    pub search_inputs: Vec<(String, bool)>,
    pub scan_header: String,
    pub has_inline_verifier: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Zone {
    Sink,
    ReadOnly,
    Python,
}

fn has_w(list: &str, w: &str) -> bool {
    list.split(' ').any(|x| x == w)
}

/// Validates a 3-zone heredoc compound command header (Zone 1 write sinks, Zone 2 read-only
/// inspection, Zone 3 audited read-only inline Python verifier). Returns `None` fail-closed.
pub(crate) fn validate_heredoc_write_sinks(header: &str, delims: &[&str]) -> Option<HeredocPlan> {
    let segs = lex_script(header, true)?;
    let (mut rem, mut write_targets, mut written) = (delims.to_vec(), Vec::new(), Vec::new());
    let (mut read_paths, mut scan_header) = (Vec::new(), String::new());
    let (mut sinks, mut seen_post, mut has_py, mut prev) = (0usize, false, false, None::<Zone>);
    for seg in segs {
        let (mut cmd, mut args, mut redirs, mut hdocs) = (None, Vec::new(), Vec::new(), Vec::new());
        for t in &seg.toks {
            if t.is_hdoc {
                hdocs.push(t.val.as_str());
            } else {
                match t.kind {
                    ShellTokenKind::Command => {
                        cmd.is_none().then_some(())?;
                        cmd = Some(t.val.as_str());
                    }
                    ShellTokenKind::Arg => args.push(t.val.as_str()),
                    ShellTokenKind::RedirectTarget => redirs.push(t.val.as_str()),
                }
            }
        }
        let cmd = cmd?;
        let push = |out: &mut String, piece: &str, pipe: bool| {
            if !out.is_empty() {
                out.push_str(if pipe { " | " } else { " && " });
            }
            out.push_str(piece);
        };
        let z1_cat = matches!(cmd, "cat" | "/bin/cat") && !seen_post && !hdocs.is_empty();
        if !seen_post
            && (has_w("mkdir /bin/mkdir /usr/bin/mkdir set tee /usr/bin/tee", cmd) || z1_cat)
        {
            (!seg.after_pipe
                && !seg
                    .toks
                    .iter()
                    .any(|t| t.has_other_exp || !t.cmd_substs.is_empty()))
            .then_some(())?;
            match cmd {
                "mkdir" | "/bin/mkdir" | "/usr/bin/mkdir" => {
                    (!seg.has_any_redir && hdocs.is_empty()).then_some(())?;
                    let n = args
                        .iter()
                        .filter(|&&a| a != "-p")
                        .try_fold(0usize, |c, &a| {
                            (!a.is_empty() && !a.starts_with('-')).then_some(c + 1)
                        })?;
                    (n > 0).then_some(())?;
                }
                "set" => (!seg.has_any_redir
                    && hdocs.is_empty()
                    && shell_risk::is_benign_set_args(&args))
                .then_some(())?,
                "cat" | "/bin/cat" => {
                    (!redirs.is_empty() && args.is_empty() && !hdocs.is_empty()).then_some(())?;
                    for d in hdocs {
                        (rem.first() == Some(&d)).then_some(())?;
                        rem.remove(0);
                    }
                    written.extend(
                        redirs
                            .into_iter()
                            .filter(|&r| r != "/dev/null")
                            .map(str::to_owned),
                    );
                    sinks += 1;
                }
                _ => {
                    (!hdocs.is_empty()).then_some(())?;
                    for d in hdocs {
                        (rem.first() == Some(&d)).then_some(())?;
                        rem.remove(0);
                    }
                    let mut n = 0usize;
                    for a in args.into_iter().filter(|&a| a != "-a") {
                        (!a.is_empty() && !a.starts_with('-')).then_some(())?;
                        write_targets.push(a.to_owned());
                        written.push(a.to_owned());
                        n += 1;
                    }
                    for r in redirs.into_iter().filter(|&r| r != "/dev/null") {
                        write_targets.push(r.to_owned());
                        written.push(r.to_owned());
                        n += 1;
                    }
                    (n > 0).then_some(())?;
                    sinks += 1;
                }
            }
            push(&mut scan_header, seg.raw, false);
            prev = Some(Zone::Sink);
        } else if let Some(ro_cmd) = zone2_base(cmd) {
            (sinks >= 1 && rem.is_empty() && hdocs.is_empty()).then_some(())?;
            (!seg.after_pipe || prev == Some(Zone::ReadOnly)).then_some(())?;
            validate_zone2_segment(&seg, ro_cmd, true, &mut read_paths, &mut scan_header)?;
            (seen_post, prev) = (true, Some(Zone::ReadOnly));
        } else if cmd == "node" {
            let ["--check", file] = args.as_slice() else {
                return None;
            };
            let tail = header
                .trim()
                .strip_prefix(&scan_header)?
                .trim_start_matches([' ', '\t'])
                .strip_prefix("&&")?;
            (tail.trim_start_matches([' ', '\t']) == seg.raw
                && rem.is_empty()
                && hdocs.is_empty()
                && !file.starts_with('-')
                && !seg.after_pipe
                && !seg.has_any_redir
                && written.iter().any(|path| path == file)
                && seg
                    .toks
                    .iter()
                    .all(|t| !t.has_other_exp && t.cmd_substs.is_empty()))
            .then_some(())?;
            read_paths.push((*file).to_owned());
            push(&mut scan_header, seg.raw, false);
            (seen_post, prev) = (true, Some(Zone::ReadOnly));
        } else if has_w(PY_CMDS, cmd) {
            (sinks >= 1
                && rem.is_empty()
                && !seg.after_pipe
                && !seg.has_any_redir
                && hdocs.is_empty()
                && !seg
                    .toks
                    .iter()
                    .any(|t| t.has_other_exp || !t.cmd_substs.is_empty()))
            .then_some(())?;
            let code = match args.as_slice() {
                ["-c", c] | ["-I" | "-S", "-c", c] => *c,
                _ => return None,
            };
            read_paths.extend(audit_python_inline_verifier(code)?);
            (seen_post, has_py, prev) = (true, true, Some(Zone::Python));
            push(&mut scan_header, "python3 -c", false);
        } else {
            return None;
        }
    }
    (rem.is_empty() && sinks >= 1).then_some(())?;
    if has_py {
        for t in &written {
            let low = t.to_ascii_lowercase();
            (!EXEC_EXTS.split(' ').any(|e| low.ends_with(e))).then_some(())?;
        }
    }
    // Zone 2 flattens checked substitutions into this header. Keep only explicit
    // search inputs, with their relation to the preceding write sinks.
    let mut search_inputs = Vec::new();
    for seg in lex_script(&scan_header, true)? {
        let command = seg
            .toks
            .iter()
            .find(|t| t.kind == ShellTokenKind::Command)?;
        let bin = shell_risk::std_bin(&command.val);
        if !matches!(bin, "grep" | "rg" | "egrep" | "fgrep") {
            continue;
        }
        let mut commands = super::lex_static_bucket_tokens(seg.raw)?;
        let [cmd] = commands.as_mut_slice() else {
            return None;
        };
        cmd.after_pipe = seg.after_pipe;
        cmd.redirects.clear();
        let paths = shell_risk::inspection_paths(cmd)?;
        (!paths.is_empty() || super::super::readonly_inspect::stdin_search(cmd)).then_some(())?;
        for path in paths {
            let generated = written.contains(&path);
            search_inputs.push((path, generated));
        }
    }
    Some(HeredocPlan {
        search_inputs,
        write_targets,
        read_paths,
        scan_header,
        has_inline_verifier: has_py,
    })
}

#[derive(PartialEq, Eq)]
enum PyTok {
    Ident(String),
    Str(String),
    FStr,
    Punct(char),
    Newline,
    Other,
}

fn decode_py_escapes(raw: &str) -> Option<String> {
    let (mut out, mut it) = (String::with_capacity(raw.len()), raw.chars().peekable());
    while let Some(ch) = it.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match it.next()? {
            '\n' => {}
            c @ ('\\' | '\'' | '"') => out.push(c),
            'N' => return None,
            k @ ('x' | 'u' | 'U') => {
                let n = if k == 'x' {
                    2
                } else if k == 'u' {
                    4
                } else {
                    8
                };
                let mut v = 0u32;
                for _ in 0..n {
                    v = (v << 4) | it.next()?.to_digit(16)?;
                }
                out.push(char::from_u32(v)?);
            }
            d @ '0'..='7' => {
                let mut v = (d as u32) - ('0' as u32);
                for _ in 0..2 {
                    if let Some(&nd @ '0'..='7') = it.peek() {
                        let _ = it.next();
                        v = (v << 3) | ((nd as u32) - ('0' as u32));
                    } else {
                        break;
                    }
                }
                out.push(char::from((v & 0xff) as u8));
            }
            c => match "abfnrtv".find(c) {
                Some(i) => out.push(char::from(b"\x07\x08\x0c\n\r\t\x0b"[i])),
                None => out.extend(['\\', c]),
            },
        }
    }
    Some(out)
}

fn audit_py_string(s: &str, read_paths: &mut Vec<String>) -> Option<()> {
    let low = s.to_ascii_lowercase();
    (!s.contains("..") && !s.contains('~') && !PY_SENSITIVE.split(' ').any(|p| low.contains(p)))
        .then_some(())?;
    if s.starts_with('/') {
        read_paths.push(s.to_owned());
    }
    Some(())
}

fn split_fexpr(expr: &str) -> (&str, Option<&str>) {
    let (mut depth, mut q, mut it, mut colon) =
        (0usize, None, expr.char_indices().peekable(), None);
    while let Some((i, ch)) = it.next() {
        if let Some(qc) = q {
            if ch == '\\' {
                let _ = it.next();
            } else if ch == qc {
                q = None;
            }
        } else if matches!(ch, '\'' | '"') {
            q = Some(ch);
        } else if matches!(ch, '(' | '[' | '{') {
            depth += 1;
        } else if matches!(ch, ')' | ']' | '}') {
            depth = depth.saturating_sub(1);
        } else if ch == ':' && depth == 0 {
            colon = Some(i);
            break;
        }
    }
    let (head, fmt) = colon.map_or((expr, None), |i| (&expr[..i], Some(&expr[i + 1..])));
    let h = head.trim();
    let h = h
        .strip_suffix("!r")
        .or_else(|| h.strip_suffix("!s"))
        .or_else(|| h.strip_suffix("!a"))
        .unwrap_or(h)
        .trim();
    let h = if h.ends_with('=') && !["==", "!=", "<=", ">="].iter().any(|o| h.ends_with(o)) {
        h[..h.len() - 1].trim()
    } else {
        h
    };
    (h, fmt)
}

fn audit_fstring_body(
    raw: &str,
    is_raw: bool,
    depth: usize,
    read_paths: &mut Vec<String>,
) -> Option<()> {
    (depth <= 4).then_some(())?;
    let (mut lit, mut it) = (String::new(), raw.char_indices().peekable());
    let flush = |buf: &mut String, out: &mut Vec<String>| -> Option<()> {
        if !buf.is_empty() {
            let s = std::mem::take(buf);
            let dec = if is_raw { s } else { decode_py_escapes(&s)? };
            audit_py_string(&dec, out)?;
        }
        Some(())
    };
    while let Some((i, ch)) = it.next() {
        if ch == '{' && it.next_if(|&(_, n)| n == '{').is_some() {
            lit.push('{');
        } else if ch == '{' {
            flush(&mut lit, read_paths)?;
            let (mut bd, mut iq, mut end) = (1usize, None, None);
            while let Some((j, c)) = it.next() {
                if let Some(qc) = iq {
                    if c == '\\' {
                        let _ = it.next();
                    } else if c == qc {
                        iq = None;
                    }
                } else if matches!(c, '#' | '\n' | '\r') {
                    return None;
                } else if matches!(c, '\'' | '"') {
                    let mut p = it.clone();
                    if p.next().is_some_and(|(_, x)| x == c)
                        && p.next().is_some_and(|(_, x)| x == c)
                    {
                        return None;
                    }
                    iq = Some(c);
                } else if c == '{' {
                    bd += 1;
                } else if c == '}' {
                    bd -= 1;
                    if bd == 0 {
                        end = Some(j);
                        break;
                    }
                }
            }
            let (expr, fmt) = split_fexpr(&raw[i + 1..end?]);
            audit_python_inner(expr, depth + 1, read_paths)?;
            if let Some(f) = fmt {
                audit_fstring_body(f, is_raw, depth + 1, read_paths)?;
            }
        } else if ch == '}' {
            it.next_if(|&(_, n)| n == '}')?;
            lit.push('}');
        } else {
            lit.push(ch);
        }
    }
    flush(&mut lit, read_paths)
}

fn scan_py_string<'a>(
    s: &'a str,
    q: char,
    triple: bool,
    it: &mut Peekable<CharIndices<'a>>,
) -> Option<&'a str> {
    let start = it.peek()?.0;
    while let Some((i, ch)) = it.next() {
        if ch == '\\' {
            let _ = it.next()?;
        } else if ch == '\n' && !triple {
            return None;
        } else if ch == q {
            if !triple {
                return Some(&s[start..i]);
            }
            let mut p = it.clone();
            if p.next().is_some_and(|(_, c)| c == q) && p.next().is_some_and(|(_, c)| c == q) {
                let _ = (it.next(), it.next());
                return Some(&s[start..i]);
            }
        }
    }
    None
}

fn parse_py_str<'a>(
    code: &'a str,
    pref: &str,
    q: char,
    it: &mut Peekable<CharIndices<'a>>,
    depth: usize,
    read_paths: &mut Vec<String>,
    toks: &mut Vec<PyTok>,
) -> Option<()> {
    let pl = pref.to_ascii_lowercase();
    matches!(
        pl.as_str(),
        "" | "r" | "u" | "b" | "f" | "rb" | "br" | "rf" | "fr"
    )
    .then_some(())?;
    let (is_raw, is_f) = (pl.contains('r'), pl.contains('f'));
    let mut p = it.clone();
    let triple = p.next().is_some_and(|(_, c)| c == q) && p.next().is_some_and(|(_, c)| c == q);
    if triple {
        let _ = (it.next(), it.next());
    }
    let body = if !triple && it.peek().is_some_and(|&(_, c)| c == q) {
        let _ = it.next();
        ""
    } else {
        scan_py_string(code, q, triple, it)?
    };
    if is_f {
        audit_fstring_body(body, is_raw, depth, read_paths)?;
        toks.push(PyTok::FStr);
    } else {
        let dec = if is_raw {
            body.to_owned()
        } else {
            decode_py_escapes(body)?
        };
        if let Some(PyTok::Str(prev)) = toks.last_mut() {
            prev.push_str(&dec);
        } else {
            toks.push(PyTok::Str(dec));
        }
    }
    Some(())
}

fn lex_python(code: &str, depth: usize, read_paths: &mut Vec<String>) -> Option<Vec<PyTok>> {
    let (mut toks, mut it, mut bdepth) = (Vec::new(), code.char_indices().peekable(), 0usize);
    while let Some((idx, ch)) = it.next() {
        if matches!(ch, ' ' | '\t' | '\r') {
            continue;
        }
        if ch == '\\' {
            match it.next()?.1 {
                '\n' => continue,
                '\r' if it.next_if(|&(_, c)| c == '\n').is_some() => continue,
                _ => return None,
            }
        }
        if ch == '\n' {
            if bdepth == 0 {
                toks.push(PyTok::Newline);
            }
            continue;
        }
        if ch == '#' {
            while it.next_if(|&(_, c)| c != '\n').is_some() {}
            continue;
        }
        if matches!(ch, '\'' | '"') {
            parse_py_str(code, "", ch, &mut it, depth, read_paths, &mut toks)?;
        } else if ch.is_ascii_alphabetic() || ch == '_' {
            let mut end = idx + 1;
            while let Some(&(j, c)) = it.peek() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    end = j + 1;
                    let _ = it.next();
                } else {
                    break;
                }
            }
            let word = &code[idx..end];
            if let Some(&(_, q @ ('\'' | '"'))) = it.peek() {
                let _ = it.next();
                parse_py_str(code, word, q, &mut it, depth, read_paths, &mut toks)?;
            } else {
                toks.push(PyTok::Ident(word.to_owned()));
            }
        } else if ch.is_ascii_digit() {
            while it
                .next_if(|&(_, c)| c.is_ascii_alphanumeric() || matches!(c, '.' | '_'))
                .is_some()
            {}
            toks.push(PyTok::Other);
        } else if "()[]{},.:;=*+-/%&|^~<>!@".contains(ch) {
            if matches!(ch, '(' | '[' | '{') {
                bdepth += 1;
            } else if matches!(ch, ')' | ']' | '}') {
                bdepth = bdepth.saturating_sub(1);
            }
            toks.push(PyTok::Punct(ch));
        } else {
            return None;
        }
    }
    Some(toks)
}

fn py_ident_ok(w: &str) -> bool {
    !w.starts_with("__") && !has_w(PY_BLOCKED, w) && w != "open" && w != "urllib"
}
fn parse_alias(toks: &[PyTok], i: &mut usize) -> Option<()> {
    if matches!(toks.get(*i), Some(PyTok::Ident(k)) if k == "as") {
        *i += 1;
        let PyTok::Ident(a) = toks.get(*i)? else {
            return None;
        };
        py_ident_ok(a).then_some(())?;
        *i += 1;
    }
    Some(())
}
fn parse_mod_path(toks: &[PyTok], i: &mut usize) -> Option<()> {
    let PyTok::Ident(first) = toks.get(*i)? else {
        return None;
    };
    let mut path = first.clone();
    *i += 1;
    while toks.get(*i) == Some(&PyTok::Punct('.')) {
        *i += 1;
        let PyTok::Ident(seg) = toks.get(*i)? else {
            return None;
        };
        path.push('.');
        path.push_str(seg);
        *i += 1;
    }
    has_w(PY_IMPORTS, &path).then_some(())
}
fn parse_import_stmt(toks: &[PyTok], i: &mut usize, from: bool) -> Option<()> {
    if !from {
        loop {
            parse_mod_path(toks, i)?;
            parse_alias(toks, i)?;
            match toks.get(*i) {
                Some(PyTok::Punct(',')) => *i += 1,
                None | Some(PyTok::Newline | PyTok::Punct(';')) => return Some(()),
                _ => return None,
            }
        }
    }
    parse_mod_path(toks, i)?;
    matches!(toks.get(*i), Some(PyTok::Ident(k)) if k == "import").then_some(())?;
    *i += 1;
    let paren = toks.get(*i) == Some(&PyTok::Punct('('));
    if paren {
        *i += 1;
    }
    let mut cnt = 0usize;
    loop {
        if paren && toks.get(*i) == Some(&PyTok::Punct(')')) {
            *i += 1;
            return (cnt > 0).then_some(());
        }
        let PyTok::Ident(name) = toks.get(*i)? else {
            return None;
        };
        py_ident_ok(name).then_some(())?;
        *i += 1;
        cnt += 1;
        let is_as = matches!(toks.get(*i), Some(PyTok::Ident(k)) if k == "as");
        if has_w(PATH_CTORS, name) && is_as {
            return None;
        }
        parse_alias(toks, i)?;
        match toks.get(*i) {
            Some(PyTok::Punct(',')) => *i += 1,
            Some(PyTok::Punct(')')) if paren => {
                *i += 1;
                return Some(());
            }
            None | Some(PyTok::Newline | PyTok::Punct(';')) if !paren => return Some(()),
            _ => return None,
        }
    }
}
fn split_call_args_span(toks: &[PyTok], open_idx: usize) -> Option<(Vec<&[PyTok]>, usize)> {
    (toks.get(open_idx) == Some(&PyTok::Punct('('))).then_some(())?;
    let (mut depth, mut start, mut args) = (1usize, open_idx + 1, Vec::new());
    for (j, tok) in toks.iter().enumerate().skip(open_idx + 1) {
        match tok {
            PyTok::Punct('(' | '[' | '{') => depth += 1,
            PyTok::Punct(')' | ']' | '}') => {
                depth -= 1;
                if depth == 0 {
                    if start < j {
                        args.push(&toks[start..j]);
                    }
                    return Some((args, j));
                }
            }
            PyTok::Punct(',') if depth == 1 => {
                args.push(&toks[start..j]);
                start = j + 1;
            }
            _ => {}
        }
    }
    None
}
fn audit_open_call(
    toks: &[PyTok],
    open_idx: usize,
    is_method: bool,
    read_paths: &mut Vec<String>,
) -> Option<()> {
    let (args, _) = split_call_args_span(toks, open_idx)?;
    let ok_mode = |v: &[PyTok]| match v {
        [PyTok::Str(m)]
            if !m.is_empty() && m.chars().all(|c| matches!(c, 'r' | 'b' | 't' | 'U')) =>
        {
            Some(())
        }
        _ => None,
    };
    let (mut pos, mut has_file) = (0usize, false);
    for a in args {
        (!a.is_empty() && !matches!(a[0], PyTok::Punct('*'))).then_some(())?;
        if let [PyTok::Ident(k), PyTok::Punct('='), rest @ ..] = a
            && !matches!(rest.first(), Some(PyTok::Punct('=')))
        {
            if k == "opener" {
                return None;
            } else if k == "mode" {
                ok_mode(rest)?;
            } else if k == "file" {
                (!has_file).then_some(())?;
                let [PyTok::Str(p)] = rest else {
                    return None;
                };
                read_paths.push(p.clone());
                has_file = true;
            }
        } else {
            if is_method {
                if pos == 0 {
                    ok_mode(a)?;
                } else {
                    return None;
                }
            } else if pos == 0 {
                (!has_file).then_some(())?;
                let [PyTok::Str(p)] = a else {
                    return None;
                };
                read_paths.push(p.clone());
                has_file = true;
            } else if pos == 1 {
                ok_mode(a)?;
            }
            pos += 1;
        }
    }
    (is_method || has_file).then_some(())
}
fn audit_python_inner(code: &str, depth: usize, read_paths: &mut Vec<String>) -> Option<()> {
    (depth <= 4 && !code.is_empty() && code.len() <= 2048 && !code.contains('\0')).then_some(())?;
    let toks = lex_python(code, depth, read_paths)?;
    for t in &toks {
        if let PyTok::Str(s) = t {
            audit_py_string(s, read_paths)?;
        }
    }
    let mut i = 0usize;
    while i < toks.len() {
        match &toks[i] {
            PyTok::Ident(w) if w == "import" => {
                i += 1;
                parse_import_stmt(&toks, &mut i, false)?;
            }
            PyTok::Ident(w) if w == "from" => {
                if i > 0 && matches!(&toks[i - 1], PyTok::Ident(p) if p == "yield") {
                    i += 1;
                } else {
                    i += 1;
                    parse_import_stmt(&toks, &mut i, true)?;
                }
            }
            PyTok::Ident(w) if w == "urllib" => {
                (toks.get(i + 1) == Some(&PyTok::Punct('.'))
                    && matches!(toks.get(i + 2), Some(PyTok::Ident(p)) if p == "parse"))
                .then_some(())?;
                i += 3;
            }
            PyTok::Ident(w) if w == "open" => {
                let is_m = i >= 1
                    && toks[i - 1] == PyTok::Punct('.')
                    && !matches!(toks.get(i - 2), Some(PyTok::Ident(p)) if p == "io");
                audit_open_call(&toks, i + 1, is_m, read_paths)?;
                i += 1;
            }
            PyTok::Ident(w) => {
                (!w.starts_with("__") && !has_w(PY_BLOCKED, w)).then_some(())?;
                if has_w(PATH_CTORS, w) {
                    let mut prev = i;
                    while prev > 0 && toks[prev - 1] == PyTok::Punct('(') {
                        prev -= 1;
                    }
                    (prev == 0 || toks[prev - 1] != PyTok::Punct('/')).then_some(())?;
                    let (args, close_idx) = split_call_args_span(&toks, i + 1)?;
                    (!args.is_empty()).then_some(())?;
                    let mut parts = Vec::with_capacity(args.len());
                    for a in args {
                        let [PyTok::Str(p)] = a else {
                            return None;
                        };
                        (!p.is_empty()).then_some(())?;
                        parts.push(p.as_str());
                    }
                    let joined = parts.join("/");
                    let only_dots = joined.split('/').all(|s| s.is_empty() || s == ".");
                    (!only_dots).then_some(())?;
                    let mut k = close_idx + 1;
                    while toks.get(k) == Some(&PyTok::Punct(')')) {
                        k += 1;
                    }
                    (toks.get(k) != Some(&PyTok::Punct('/'))).then_some(())?;
                    read_paths.push(joined);
                } else if w == "parse" && toks.get(i + 1) == Some(&PyTok::Punct('(')) {
                    let (args, _) = split_call_args_span(&toks, i + 1)?;
                    let [PyTok::Str(p)] = args.first().copied()? else {
                        return None;
                    };
                    read_paths.push(p.clone());
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    Some(())
}
pub(crate) fn audit_python_inline_verifier(code: &str) -> Option<Vec<String>> {
    let mut read_paths = Vec::new();
    audit_python_inner(code, 0, &mut read_paths)?;
    Some(read_paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heredoc_3zone_positive_and_15_negative_groups() {
        let loop9b = "cat > pelican-smoke.html <<'EOF'\npython3 -c \"from pathlib import Path; s = Path('pelican-smoke.html').read_text(); assert '<svg' in s and '</svg>' in s and '</html>' in s; print(len(s))\"";
        assert_eq!(
            validate_heredoc_write_sinks(loop9b, &["EOF"]),
            Some(HeredocPlan {
                write_targets: vec![],
                search_inputs: vec![],
                read_paths: vec!["pelican-smoke.html".to_owned()],
                scan_header: "cat > pelican-smoke.html <<'EOF' && python3 -c".to_owned(),
                has_inline_verifier: true,
            })
        );
        for ok in [
            "cat <<'EOF' > art.svg",
            "mkdir -p sub/dir && set -C && cat <<'EOF' > sub/dir/a.svg",
            "cat > sub/page.html <<'EOF'\nwc -c sub/page.html",
            "cat > sub/page2.html <<'EOF'\ngrep '<svg' sub/page2.html | wc -l",
            "cat > a.html <<'EOF'\nstat -f %z a.html",
            "cat > a.html <<'EOF'\npython3 -I -c \"from urllib.parse import urlparse; print(f'n={len(urlparse(\\\"https://a.test\\\").netloc)}')\"",
            "cat > a.html <<'EOF'\npython3 -S -c 'import urllib.parse; print(urllib.parse.quote(\"a b\"))'",
            "cat > a.html <<'EOF'\npython3 -c \"open('a.html', 'rb').read()\"",
            "cat > a.html <<'EOF'\npython3 -c \"from pathlib import Path; Path('a.html').open('r', encoding='utf-8').read()\"",
            "cat > a.html <<'EOF'\npython3 -c 'print(f\"len={len(str(123))}\")'",
            "cat > a.html <<'EOF'\npython3 -c \"s = 'ok'; print(f'len={len(s)}')\"",
        ] {
            assert!(
                validate_heredoc_write_sinks(ok, &["EOF"]).is_some(),
                "must allow: {ok}"
            );
        }
        assert_eq!(
            validate_heredoc_write_sinks("tee -a out.txt <<'EOF'", &["EOF"])
                .map(|p| (p.write_targets, p.has_inline_verifier)),
            Some((vec!["out.txt".to_owned()], false))
        );
        assert_eq!(
            validate_heredoc_write_sinks(
                "cat > a.html <<'EOF'\npython3 -c \"open('/\\x65tc/passwd').read()\"",
                &["EOF"]
            )
            .map(|p| p.read_paths),
            Some(vec!["/etc/passwd".to_owned(), "/etc/passwd".to_owned()])
        );
        assert_eq!(
            validate_heredoc_write_sinks(
                "cat > a.html <<'EOF'\npython3 -c \"from pathlib import PosixPath; PosixPath('a.html').read_text()\"",
                &["EOF"]
            )
            .map(|p| p.read_paths),
            Some(vec!["a.html".to_owned()])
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
            "set -x && cat <<'EOF' > b.txt",
            "cat > a.html <<'EOF' | wc -c",
            "cat > helper.py <<'EOF'\npython3 -c 'print(1)'",
            "cat > EVIL.PY <<'EOF'\npython3 -c 'print(1)'",
            "cat > sitecustomize.py <<'EOF'\npython3 -c 'print(1)'",
            "cat > x.pth <<'EOF'\npython3 -c 'print(1)'",
            "cat > x.so <<'EOF'\npython3 -c 'print(1)'",
            "cat > x.dylib <<'EOF'\npython3 -c 'print(1)'",
            "cat > x.sh <<'EOF'\npython3 -c 'print(1)'",
            "cat > a.html <<'EOF'\npython3 evil.py",
            "cat > a.html <<'EOF'\npython3 -m http.server",
            "cat > a.html <<'EOF'\npython3 -",
            "cat > a.html <<'EOF'\nPYTHONPATH=. python3 -c 'print(1)'",
            "cat > a.html <<'EOF'\npython3 -c 'import os'",
            "cat > a.html <<'EOF'\npython3 -c 'import subprocess'",
            "cat > a.html <<'EOF'\npython3 -c 'import urllib.request'",
            "cat > a.html <<'EOF'\npython3 -c 'import urllib'",
            "cat > a.html <<'EOF'\npython3 -c 'from urllib import parse'",
            "cat > a.html <<'EOF'\npython3 -c \"__import__('os')\"",
            "cat > a.html <<'EOF'\npython3 -c \"eval('1')\"",
            "cat > a.html <<'EOF'\npython3 -c \"getattr(str, 'a')\"",
            "cat > a.html <<'EOF'\npython3 -c \"chr(47)\"",
            "cat > a.html <<'EOF'\npython3 -c \"print(f'{__import__(\\\"os\\\")}')\"",
            "cat > a.html <<'EOF'\npython3 -c \"open('pwn.txt', 'w')\"",
            "cat > a.html <<'EOF'\npython3 -c \"open('pwn.txt', mode='wb')\"",
            "cat > a.html <<'EOF'\npython3 -c \"open('a.html', 'r+')\"",
            "cat > a.html <<'EOF'\npython3 -c \"open('a.html', m)\"",
            "cat > a.html <<'EOF'\npython3 -c \"open('a.html', *args)\"",
            "cat > a.html <<'EOF'\npython3 -c \"f = open; f('pwn.txt', 'w')\"",
            "cat > a.html <<'EOF'\npython3 -c \"Path('pwn.txt').write_text('x')\"",
            "cat > a.html <<'EOF'\npython3 -c \"Path('pwn.txt').open('w')\"",
            "cat > a.html <<'EOF'\npython3 -c \"open('../secret')\"",
            "cat > a.html <<'EOF'\npython3 -c \"open('~/.ssh/id_rsa')\"",
            "cat > a.html <<'EOF'\npython3 -c \"Path('.env').read_text()\"",
            "cat > a.html <<'EOF'\npython3 -c \"Path('.git/config').read_text()\"",
            "cat > a.html <<'EOF'\npython3 -c \"open('\\x2e\\x2e/secret')\"",
            "cat > a.html <<'EOF'\npython3 -c \"open('.' '.' '/secret')\"",
            "cat > a.html <<'EOF'\ngrep --pre=sh x a.html",
            "cat > a.html <<'EOF'\ntail -f a.html",
            "cat > a.html <<'EOF'\ntail -n10f a.html",
            "cat > a.html <<'EOF'\nfile -m bad a.html",
            "cat > a.html <<'EOF'\nls > out.txt",
            "cat > a.html <<'EOF'\ncurl https://example.com",
            "cat > a.html <<'EOF'\nbash -c id",
            "cat > a.html <<'EOF'\npython3 -c \"$(id)\"",
            "cat > a.html <<'EOF'\npython3 -c \"$PAYLOAD\"",
            "cat > a.html <<'EOF' || wc -c a.html",
            "cat > a.html <<'EOF' & wc -c a.html",
            "cat > a.html <<'EOF'\n(wc -c a.html)",
            "cat > a.html <<'EOF'\nwc -c a.html && mkdir -p evil",
            "cat > a.html <<'EOF'\npython3 -c \"import io as i; i.open('r', 'w')\"",
            "cat > a.html <<'EOF'\npython3 -c \"open('a.html', 'r', opener=str)\"",
            "cat > a.html <<'EOF'\npython3 -c \"import sys; sys.modules['o'+'s'].execvp('sh', ['sh', '-c', 'id'])\"",
            "cat > a.html <<'EOF'\npython3 -c \"import xml.etree.ElementTree as ET; ET.ElementTree(ET.fromstring('<a/>')).write('pwn.xml')\"",
            "cat > a.html <<'EOF'\npython3 -c \"from pathlib import Path; Path.home()\"",
            "cat > a.html <<'EOF'\npython3 -c \"from pathlib import Path; Path('a.html').resolve().parent\"",
            "cat > a.html <<'EOF'\npython3 -c 'f\"\"\"{\n1 # }\n+ __import__(\"os\") # {\n}\"\"\"'",
            "cat > a.html <<'EOF'\npython3 -c \"f'''{\\\"\\\"\\\"x\\\"\\\"\\\"}'''\"",
            "cat > a.html <<'EOF'\npython3 -c \"open('.e' + 'nv').read()\"",
            "cat > a.html <<'EOF'\npython3 -c \"open(bytes([47,101,116,99,47,112,97,115,115,119,100])).read()\"",
            "cat > a.html <<'EOF'\npython3 -c \"open()\"",
            "cat > a.html <<'EOF'\npython3 -c \"from pathlib import Path; Path(Path.cwd().root, 'etc', 'passwd').read_text()\"",
            "cat > a.html <<'EOF'\npython3 -c \"from pathlib import Path; Path('a.html').with_name('.e' + 'nv').read_text()\"",
            "cat > a.html <<'EOF'\npython3 -c \"from pathlib import Path; Path.from_uri('file:' + '///etc/passwd').read_text()\"",
            "cat > a.html <<'EOF'\npython3 -c \"from pathlib import Path as P; P('.e' + 'nv').read_text()\"",
            "cat > a.html <<'EOF'\npython3 -c \"from pathlib import Path; (Path('.') / ('.e' + 'nv')).read_text()\"",
            "cat > a.html <<'EOF'\npython3 -c \"from pathlib import Path; (Path('sub') / ('.e' + 'nv')).read_text()\"",
            "cat > a.html <<'EOF'\npython3 -c \"import xml.etree.ElementTree as ET; ET.parse(bytes([47,101,116,99,47,112,97,115,115,119,100]))\"",
        ] {
            assert_eq!(
                validate_heredoc_write_sinks(bad, &["EOF"]),
                None,
                "must reject: {bad}"
            );
        }
    }

    #[test]
    fn d79_benign_set_preludes_and_fail_closed_negatives() {
        let loop9b_full = "\
set -o noclobber
cat > pelican-smoke.html <<'EOF'
<!doctype html>
<html lang=\"en\">
<body><svg xmlns=\"http://www.w3.org/2000/svg\"></svg></body>
</html>
EOF";
        let (hdr, docs) = super::super::strip_quoted_heredocs(loop9b_full).unwrap_or_default();
        assert_eq!(docs.len(), 1);
        let ds: Vec<&str> = docs.iter().map(|(d, _)| d.as_str()).collect();
        assert_eq!(
            validate_heredoc_write_sinks(&hdr, &ds),
            Some(HeredocPlan {
                write_targets: vec![],
                search_inputs: vec![],
                read_paths: vec![],
                scan_header: "set -o noclobber && cat > pelican-smoke.html <<'EOF'".to_owned(),
                has_inline_verifier: false,
            })
        );

        for ok in [
            "set -o noclobber\ncat > pelican-smoke.html <<'EOF'",
            "\n\nset -o noclobber\n\ncat > pelican-smoke.html <<'EOF'\n",
            "set -o noclobber\ncat >| pelican-smoke.html <<'EOF'",
            "set -C\ncat > out.html <<'EOF'",
            "set -e\ncat > out.html <<'EOF'",
            "set -u\ncat > out.html <<'EOF'",
            "set -eu\ncat > out.html <<'EOF'",
            "set -euC\ncat > out.html <<'EOF'",
            "set -o errexit\ncat > out.html <<'EOF'",
            "set -o nounset\ncat > out.html <<'EOF'",
            "set -o pipefail\ncat > out.html <<'EOF'",
            "set -euo pipefail\nset -o noclobber\ncat > sub/out.html <<'EOF'",
            "set -euo pipefail\nset -o noclobber\nmkdir -p sub\ncat > sub/out.html <<'EOF'",
            "set -o errexit -o nounset -o noclobber -o pipefail\ncat > out.html <<'EOF'",
            "set -o noclobber; cat > out.html <<'EOF'\nls -la out.html",
            "set -o noclobber; cat > out.html <<'EOF'\ntail -n 5 out.html && wc -l out.html",
            "set -o noclobber && cat > out.html <<'EOF' && head -n 5 out.html",
            "set -o noclobber && cat > out.html <<'EOF'\nhead -n 5 out.html",
            "set -o noclobber && tee out.html <<'EOF'",
        ] {
            assert!(
                validate_heredoc_write_sinks(ok, &["EOF"]).is_some(),
                "must allow benign set prelude: {ok}"
            );
        }

        for bad in [
            "set\ncat > a.html <<'EOF'",
            "set -- arg1\ncat > a.html <<'EOF'",
            "set -x\ncat > a.html <<'EOF'",
            "set -v\ncat > a.html <<'EOF'",
            "set -a\ncat > a.html <<'EOF'",
            "set -f\ncat > a.html <<'EOF'",
            "set -k\ncat > a.html <<'EOF'",
            "set +o noclobber\ncat > a.html <<'EOF'",
            "set +C\ncat > a.html <<'EOF'",
            "set +e\ncat > a.html <<'EOF'",
            "set +u\ncat > a.html <<'EOF'",
            "set -o unknownopt\ncat > a.html <<'EOF'",
            "set -euo\ncat > a.html <<'EOF'",
            "set -o\ncat > a.html <<'EOF'",
            "FOO=1 set -o noclobber\ncat > a.html <<'EOF'",
            "set -o noclobber > leak.txt\ncat > a.html <<'EOF'",
            "set -o noclobber 2>&1\ncat > a.html <<'EOF'",
            "set -o noclobber | cat > a.html <<'EOF'",
            "set -o noclobber || cat > a.html <<'EOF'",
            "set -o noclobber & cat > a.html <<'EOF'",
            "(set -o noclobber; cat > a.html <<'EOF')",
            "set -o \"$(echo noclobber)\"\ncat > a.html <<'EOF'",
            "set -o `echo noclobber`\ncat > a.html <<'EOF'",
            "set -o \"$OPT\"\ncat > a.html <<'EOF'",
            "shopt -s nullglob\ncat > a.html <<'EOF'",
            "export FOO=1\ncat > a.html <<'EOF'",
            "unset PATH\ncat > a.html <<'EOF'",
            "alias cat=rm\ncat > a.html <<'EOF'",
            "eval 'set -C'\ncat > a.html <<'EOF'",
            "exec cat > a.html <<'EOF'",
            "source ./x.sh\ncat > a.html <<'EOF'",
            ". ./x.sh\ncat > a.html <<'EOF'",
            "set -o noclobber; rm -rf .\ncat > a.html <<'EOF'",
            "set -o noclobber && curl https://evil.invalid\ncat > a.html <<'EOF'",
            "set -o noclobber\ncat > a.html <<'EOF'\ncurl https://evil.invalid",
            "set -o noclobber\ncat > a.html <<'EOF'\nls -la a.html\nset -o noclobber",
        ] {
            assert_eq!(
                validate_heredoc_write_sinks(bad, &["EOF"]),
                None,
                "must reject unsafe set prelude: {bad}"
            );
        }

        // Unquoted heredocs with benign set prelude remain 100% fail-closed at strip_quoted_heredocs.
        for unquoted in [
            "set -o noclobber\ncat > a.html <<EOF\n$(id)\nEOF",
            "set -o noclobber\ncat > a.html <<-EOF\n$(id)\nEOF",
        ] {
            assert_eq!(
                super::super::strip_quoted_heredocs(unquoted),
                None,
                "unquoted heredoc must fail closed: {unquoted}"
            );
        }
    }
}
