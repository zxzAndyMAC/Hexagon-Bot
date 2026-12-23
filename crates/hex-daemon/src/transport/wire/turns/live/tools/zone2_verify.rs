#![forbid(unsafe_code)]
//! Pure zero-I/O Zone 2 read-only compound verifier & depth-1 `"$(...)"` auditor (`<= 300L` prod).

use super::{LexSeg, LexTok, RedirKind, ShellTokenKind, lex_script};
use crate::transport::wire::turns::live::tools::shell_risk;

const ZONE2_CMDS: &str = "ls wc stat head tail file nl rg grep egrep fgrep pwd tree cat sed \
tr cut sort uniq cmp diff shasum sha256sum md5 cksum od basename dirname test [ echo printf \
true false";
const TEST_FILE_OPS: &str = "-e -f -d -r -w -x -s -L -h -b -c -p -S -u -g -k -O -G";
const TEST_VAL_BINOPS: &str = "= == != -eq -ne -gt -ge -lt -le";
const MAX_SUBSTS_PER_CMD: usize = 4;
const MAX_SUBST_LEN: usize = 512;

fn has_w(list: &str, w: &str) -> bool {
    list.split(' ').any(|x| x == w)
}

pub(super) fn zone2_base(cmd: &str) -> Option<&str> {
    let base = cmd
        .strip_prefix("/usr/bin/")
        .or_else(|| cmd.strip_prefix("/bin/"))
        .unwrap_or(cmd);
    (!base.contains('/') && has_w(ZONE2_CMDS, base)).then_some(base)
}

fn is_static(t: &LexTok) -> bool {
    !t.has_other_exp && t.cmd_substs.is_empty()
}

fn check_val_slot<'a>(t: &'a LexTok, allow_subst: bool, substs: &mut Vec<&'a str>) -> Option<()> {
    (!t.has_other_exp && !t.unquoted_subst).then_some(())?;
    if !t.cmd_substs.is_empty() {
        allow_subst.then_some(())?;
        for sub in &t.cmd_substs {
            (!sub.trim().is_empty()
                && sub.len() <= MAX_SUBST_LEN
                && substs.len() < MAX_SUBSTS_PER_CMD)
                .then_some(())?;
            substs.push(sub.as_str());
        }
    }
    Some(())
}

fn push_hdr(out: &mut String, piece: &str, pipe: bool) {
    if !out.is_empty() {
        out.push_str(if pipe { " | " } else { " && " });
    }
    out.push_str(piece);
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn validate_test_args<'a>(
    base: &str,
    args: &[&'a LexTok],
    allow_subst: bool,
    read_paths: &mut Vec<String>,
    substs: &mut Vec<&'a str>,
) -> Option<()> {
    let mut slice = args;
    if base == "[" {
        let (last, rest) = slice.split_last()?;
        (is_static(last) && last.val == "]").then_some(())?;
        slice = rest;
    }
    if slice.first().is_some_and(|t| is_static(t) && t.val == "!") {
        slice = &slice[1..];
    }
    if slice
        .iter()
        .any(|t| is_static(t) && matches!(t.val.as_str(), "-a" | "-o" | "(" | ")"))
    {
        return None;
    }
    match slice {
        [a] => {
            (!(is_static(a) && a.val == "!")).then_some(())?;
            check_val_slot(a, allow_subst, substs)
        }
        [op, val] => {
            is_static(op).then_some(())?;
            if matches!(op.val.as_str(), "-z" | "-n") {
                check_val_slot(val, allow_subst, substs)
            } else if has_w(TEST_FILE_OPS, &op.val) {
                (is_static(val) && !val.val.is_empty()).then_some(())?;
                read_paths.push(val.val.clone());
                Some(())
            } else {
                None
            }
        }
        [lhs, op, rhs] => {
            is_static(op).then_some(())?;
            if has_w(TEST_VAL_BINOPS, &op.val) {
                check_val_slot(lhs, allow_subst, substs)?;
                check_val_slot(rhs, allow_subst, substs)
            } else if matches!(op.val.as_str(), "-nt" | "-ot" | "-ef") {
                (is_static(lhs) && !lhs.val.is_empty() && is_static(rhs) && !rhs.val.is_empty())
                    .then_some(())?;
                read_paths.push(lhs.val.clone());
                read_paths.push(rhs.val.clone());
                Some(())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn validate_uniq_args(strs: &[&str]) -> Option<()> {
    let (mut dd, mut pos, mut i) = (false, 0usize, 0usize);
    while let Some(&a) = strs.get(i) {
        if !dd && a == "--" {
            dd = true;
            i += 1;
        } else if !dd && a.starts_with('-') && a.len() > 1 {
            let opt = |p: &str| a == p || a.strip_prefix(p).is_some_and(|r| r.starts_with('='));
            let sh = !a.starts_with("--");
            (!opt("--output") && !(sh && a[1..].contains('o'))).then_some(())?;
            let takes_val = matches!(
                a,
                "-f" | "-s" | "-w" | "--skip-fields" | "--skip-chars" | "--check-chars"
            ) || (sh
                && a[1..].bytes().all(|b| b.is_ascii_alphabetic())
                && a.ends_with(['f', 's', 'w']));
            if takes_val {
                strs.get(i + 1)?;
                i += 2;
            } else {
                i += 1;
            }
        } else {
            pos += 1;
            (pos <= 1).then_some(())?;
            i += 1;
        }
    }
    Some(())
}

fn validate_static_tool(base: &str, strs: &[&str]) -> Option<()> {
    match base {
        "true" | "false" => return strs.is_empty().then_some(()),
        "pwd" => return strs.iter().all(|&a| matches!(a, "-L" | "-P")).then_some(()),
        "sed" => return shell_risk::is_safe_ro_sed_args(strs).then_some(()),
        "uniq" => return validate_uniq_args(strs),
        _ => {}
    }
    let mut dd = false;
    for &a in strs {
        if !dd && a == "--" {
            dd = true;
        } else if !dd && a.starts_with('-') && a.len() > 1 {
            let opt = |p: &str| a == p || a.strip_prefix(p).is_some_and(|r| r.starts_with('='));
            let has_opt = |list: &str| list.split(' ').any(opt);
            let sh = !a.starts_with("--");
            let exempt_o = matches!(base, "rg" | "grep" | "egrep" | "fgrep");
            let bad = opt("--output")
                || (!exempt_o && sh && a[1..].contains('o'))
                || match base {
                    "rg" | "grep" | "egrep" | "fgrep" => {
                        has_opt("--pre --hostname-bin --file --ignore-file --exclude-from")
                            || (sh && a[1..].contains('f'))
                    }
                    "tail" => opt("--follow") || (sh && a[1..].contains(['f', 'F'])),
                    "file" => {
                        has_opt("--files-from --magic-file --compile")
                            || (sh && a[1..].contains(['f', 'm', 'C']))
                    }
                    "sort" => {
                        has_opt("--compress-program --files0-from --temporary-directory")
                            || (sh && a[1..].contains(['o', 'T']))
                    }
                    "diff" => {
                        has_opt("--from-file --to-file --exclude-from")
                            || (sh && a[1..].contains('X'))
                    }
                    "shasum" | "sha256sum" | "md5" | "cksum" => {
                        opt("--check") || (sh && a[1..].contains('c'))
                    }
                    _ => false,
                };
            (!bad).then_some(())?;
        }
    }
    Some(())
}

fn validate_zone2_pipeline(
    inner: &str,
    read_paths: &mut Vec<String>,
    scan_header: &mut String,
) -> Option<()> {
    let segs = lex_script(inner, true)?;
    ((1..=3).contains(&segs.len())
        && !segs[0].after_pipe
        && segs[1..].iter().all(|s| s.after_pipe))
    .then_some(())?;
    for iseg in &segs {
        let mut cmd = None;
        for t in &iseg.toks {
            (!t.is_hdoc && is_static(t)).then_some(())?;
            if t.kind == ShellTokenKind::Command {
                cmd.is_none().then_some(())?;
                cmd = Some(t.val.as_str());
            }
        }
        let ibase = zone2_base(cmd?)?;
        validate_zone2_segment(iseg, ibase, false, read_paths, scan_header)?;
    }
    Some(())
}

pub(super) fn validate_zone2_segment(
    seg: &LexSeg<'_>,
    base: &str,
    allow_cmd_subst: bool,
    read_paths: &mut Vec<String>,
    scan_header: &mut String,
) -> Option<()> {
    let (mut cmd_tok, mut args, mut in_redirs) = (None, Vec::new(), Vec::new());
    for t in &seg.toks {
        (!t.is_hdoc).then_some(())?;
        match t.kind {
            ShellTokenKind::Command => {
                (cmd_tok.is_none() && is_static(t)).then_some(())?;
                cmd_tok = Some(t);
            }
            ShellTokenKind::Arg => args.push(t),
            ShellTokenKind::RedirectTarget => match t.redir_kind? {
                RedirKind::ReadWrite => return None,
                RedirKind::Output => (is_static(t) && t.val == "/dev/null").then_some(())?,
                RedirKind::Input => {
                    (is_static(t) && !t.val.is_empty()).then_some(())?;
                    read_paths.push(t.val.clone());
                    in_redirs.push(t.val.as_str());
                }
            },
        }
    }
    let cmd_tok = cmd_tok?;
    let mut substs = Vec::new();
    match base {
        "test" | "[" => validate_test_args(base, &args, allow_cmd_subst, read_paths, &mut substs)?,
        "echo" => args
            .iter()
            .try_for_each(|a| check_val_slot(a, allow_cmd_subst, &mut substs))?,
        "printf" => {
            let idx = usize::from(args.first().is_some_and(|a| is_static(a) && a.val == "--"));
            let fmt = *args.get(idx)?;
            (is_static(fmt) && (idx == 1 || !fmt.val.starts_with('-'))).then_some(())?;
            args[idx + 1..]
                .iter()
                .try_for_each(|a| check_val_slot(a, allow_cmd_subst, &mut substs))?;
        }
        _ => {
            args.iter().all(|a| is_static(a)).then_some(())?;
            let strs: Vec<&str> = args.iter().map(|a| a.val.as_str()).collect();
            validate_static_tool(base, &strs)?;
        }
    }
    if substs.is_empty() {
        push_hdr(scan_header, seg.raw, seg.after_pipe);
        return Some(());
    }
    for sub in substs {
        validate_zone2_pipeline(sub, read_paths, scan_header)?;
    }
    let mut sanitized = sh_quote(&cmd_tok.val);
    for a in &args {
        sanitized.push(' ');
        let mut cleaned = a.val.clone();
        for sub in &a.cmd_substs {
            cleaned = cleaned.replacen(&format!("$({sub})"), "__SUB__", 1);
        }
        sanitized.push_str(&sh_quote(&cleaned));
    }
    for r in in_redirs {
        sanitized.push_str(" < ");
        sanitized.push_str(&sh_quote(r));
    }
    push_hdr(scan_header, &sanitized, false);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::super::validate_heredoc_write_sinks;
    use super::shell_risk;

    #[test]
    fn zone2_positive_matrix_and_scan_header_sanitization() {
        let loop9b = "cat > pelican-smoke.html <<'EOF'\n\
            test \"$(tail -n 1 pelican-smoke.html)\" = '</html>' && rg -q '<svg ' pelican-smoke.html";
        assert_eq!(
            validate_heredoc_write_sinks(loop9b, &["EOF"])
                .map(|p| (p.scan_header, p.has_inline_verifier)),
            Some((
                "cat > pelican-smoke.html <<'EOF' && tail -n 1 pelican-smoke.html && 'test' '__SUB__' '=' '</html>' && rg -q '<svg ' pelican-smoke.html".to_owned(),
                false,
            ))
        );

        for ok in [
            "cat > index.html <<'EOF'\ngrep -q '<svg' index.html && wc -c index.html",
            "cat > index.html <<'EOF'\n[ \"$(head -n 1 index.html)\" = '<!DOCTYPE html>' ]",
            "cat > index.html <<'EOF'\ntest \"$(grep -c \"<svg\" index.html)\" -ge 1",
            "cat > index.html <<'EOF'\nwc -c < index.html && rg -q '</svg>' index.html 2>/dev/null",
            "cat > index.html <<'EOF'\ntail -n 1 index.html | grep -q '</html>'",
            "cat > index.html <<'EOF'\nsed -n '1p;$p' index.html && sort index.html | uniq -c",
            "cat > index.html <<'EOF'\nprintf 'bytes=%s\\n' \"$(wc -c < index.html)\" && test -s index.html",
            "cat > index.html <<'EOF'\nrg -o '<svg' index.html 2>&1 | wc -l",
            "cat > index.html <<'EOF'\nuniq -f 1 index.html && pwd -P && true && false",
            "cat > index.html <<'EOF'\nprintf -- '-n=%s\\n' \"$(wc -l < index.html)\"",
        ] {
            assert!(
                validate_heredoc_write_sinks(ok, &["EOF"]).is_some(),
                "must allow: {ok}"
            );
        }
        assert_eq!(
            validate_heredoc_write_sinks(
                "cat > index.html <<'EOF'\nwc -c < index.html && test -s index.html",
                &["EOF"],
            )
            .map(|p| p.read_paths),
            Some(vec!["index.html".to_owned(), "index.html".to_owned()])
        );
        assert_eq!(
            validate_heredoc_write_sinks(
                "cat > a.html <<'EOF'\necho \"$(tail -n 1 a.html) ../secret\"",
                &["EOF"],
            )
            .map(|p| p.scan_header),
            Some(
                "cat > a.html <<'EOF' && tail -n 1 a.html && 'echo' '__SUB__ ../secret'".to_owned()
            )
        );
        assert_eq!(
            shell_risk::extract_readonly_inspection_paths("cat \"$(cat a.html)\""),
            None
        );
        assert_eq!(
            shell_risk::extract_readonly_inspection_paths("rg \"$(cat a.html)\" x a.html"),
            None
        );
    }

    #[test]
    fn zone2_rejects_dynamic_injection_escapes_and_bad_substs() {
        for bad in [
            "cat > a.html <<'EOF'\nsed -n '/a\\//w sub/p' a.html",
            "cat > a.html <<'EOF'\ntest \"$(rm -rf .)\" = ''",
            "cat > a.html <<'EOF'\ntest \"$(curl https://evil.test)\" = ''",
            "cat > a.html <<'EOF'\ntest \"$(echo $(id))\" = ''",
            "cat > a.html <<'EOF'\ntest \"$(tail -n 1 a.html; id)\" = ''",
            "cat > a.html <<'EOF'\ntest \"$(tail -n 1 a.html && wc -l a.html)\" = ''",
            "cat > a.html <<'EOF'\ntest \"`tail -n 1 a.html`\" = '</html>'",
            "cat > a.html <<'EOF'\ntest \"$HOME\" = '/x'",
            "cat > a.html <<'EOF'\ntest \"$((1+1))\" = '2'",
            "cat > a.html <<'EOF'\ncat \"$(cat a.html)\"",
            "cat > a.html <<'EOF'\nrg \"$(cat a.html)\" x a.html",
            "cat > a.html <<'EOF'\ntest -f \"$(cat a.html)\"",
            "cat > a.html <<'EOF'\ntest $(cat a.html)",
            "cat > a.html <<'EOF'\necho $(cat a.html)",
            "cat > a.html <<'EOF'\necho \"$(cat a.html)\"*",
            "cat > a.html <<'EOF'\ntest \"$(cat a.html)\" .env",
            "cat > a.html <<'EOF'\ntest x \"$(cat a.html)\" .env",
            "cat > a.html <<'EOF'\ntest -f a.html -a -f b.html",
            "cat > a.html <<'EOF'\n[ \"$(cat a.html)\" = x",
            "cat > a.html <<'EOF'\nuniq a.html pwn.txt",
            "cat > a.html <<'EOF'\nuniq - pwn.txt",
            "cat > a.html <<'EOF'\nuniq -f 1 a.html pwn.txt",
            "cat > a.html <<'EOF'\nsort -o pwn.txt a.html",
            "cat > a.html <<'EOF'\nsort --compress-program=sh a.html",
            "cat > a.html <<'EOF'\nsed -i 's/a/b/' a.html",
            "cat > a.html <<'EOF'\nsed -n '1w pwn.txt' a.html",
            "cat > a.html <<'EOF'\nshasum -c a.html",
            "cat > a.html <<'EOF'\ndiff --from-file=a.html b.html",
            "cat > a.html <<'EOF'\nprintf -v X '%s' a",
            "cat > a.html <<'EOF'\nprintf \"$(cat a.html)\" x",
            "cat > a.html <<'EOF'\nls > out.txt",
            "cat > a.html <<'EOF'\ncat a.html <> b.html",
            "cat > a.html <<'EOF'\ntrue extra",
            "cat > a.html <<'EOF'\npwd -X",
            "cat > a.html <<'EOF'\ntest \"$(cat </tmp>out)\" = ''",
            "cat > a.html <<'EOF'\npython3 -c \"$(tail -n 1 a.html)\"",
        ] {
            assert_eq!(
                validate_heredoc_write_sinks(bad, &["EOF"]),
                None,
                "must reject: {bad}"
            );
        }
    }
}
