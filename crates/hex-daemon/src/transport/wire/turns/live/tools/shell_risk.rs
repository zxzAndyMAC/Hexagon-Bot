//! Fail-closed shell risk classifier and lexical analyzers (`<= 445L`).
use hex_core::ToolRiskClass;

const GIT_VAL: &str = "-C -c --git-dir --work-tree --namespace --super-prefix --config-env";
const ALWAYS_BAD: &str = "sudo su doas chmod chown chgrp dd kill pkill killall eval \
halt poweroff shutdown reboot mkfs fdisk diskutil crontab launchctl security ln curl wget";
const LOGIN_SH: &str =
    "zsh bash sh /bin/zsh /bin/bash /bin/sh /usr/bin/zsh /usr/bin/bash /usr/bin/sh";
const RG_VAL: &str = "-m --max-count -A -B -C -g --glob -t --type -T --type-not --max-depth \
--color --colors --context --after-context --before-context --sort --sortr -d --devices \
--directories --label --exclude --include --exclude-dir";
const XARGS_V: &str =
    "-I -J -L -n -P -s -d -E -R -a --max-args --max-procs --replace --delimiter --eof";
const FIND_BAD: &str = "-delete -exec -execdir -ok -okdir -fls -fprint -fprint0 -fprintf";
const GIT_SUBS: &str = "status diff log show rev-parse ls-files branch";
const GIT_OPT_BAD: &str = "--ext-diff --output --textconv --no-index --git-dir --work-tree";
const GIT_BR_BAD: &str = "--delete --move --copy --force --set-upstream-to --unset-upstream \
--edit-description --create-reflog";
const RO_EXACT: &str = "pwd|ls|ls -la|ls -l|git status|git status -s|git status --short|\
git branch|git branch --show-current|git rev-parse --short HEAD|git diff --stat";
const METACHARS: &str = ";&><`$(){}\n\r\0";

fn has_word(list: &str, tok: &str) -> bool {
    !list.is_empty() && list.split(' ').any(|x| x == tok)
}
fn has_prefix(list: &str, tok: &str) -> bool {
    list.split(' ').any(|p| tok.starts_with(p))
}
fn has_opt(list: &str, tok: &str) -> bool {
    list.split(' ')
        .any(|p| tok == p || tok.strip_prefix(p).is_some_and(|r| r.starts_with('=')))
}
fn has_sf(a: &str, cs: &str) -> bool {
    a.strip_prefix('-').is_some_and(|f| {
        !f.is_empty()
            && f.bytes().all(|b| b.is_ascii_alphabetic())
            && f.contains(|c| cs.contains(c))
    })
}
/// Classifies a shell command into `ReadOnlyProbe`, `CommandExec`, or `DestructiveMutation`.
pub fn classify_shell_risk(command: &str) -> ToolRiskClass {
    let t = command.trim();
    if is_destructive(t) {
        return ToolRiskClass::DestructiveMutation;
    }
    let norm = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if !norm.is_empty() && RO_EXACT.split('|').any(|x| x == norm) {
        return ToolRiskClass::ReadOnlyProbe;
    }
    ToolRiskClass::CommandExec
}
/// Strips AT MOST ONE outer `(/bin/|/usr/bin/)?(zsh|bash|sh) (-c|-lc|-cl) <script>` wrapper.
pub(crate) fn unwrap_single_login_shell(cmd: &str) -> &str {
    let s = cmd.trim();
    let Some((prog, flag, b)) = s.split_once(char::is_whitespace).and_then(|(p, r)| {
        r.trim_start()
            .split_once(char::is_whitespace)
            .map(|(f, t)| (p, f, t.trim()))
    }) else {
        return s;
    };
    if !has_word(LOGIN_SH, prog) || !matches!(flag, "-c" | "-lc" | "-cl") || b.is_empty() {
        return s;
    }
    if let Some(x) = b.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
        return if x.contains('\'') { s } else { x };
    }
    if let Some(x) = b.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        return if x.contains(['"', '\\']) { s } else { x };
    }
    let bad = b
        .bytes()
        .any(|c| c.is_ascii_whitespace() || matches!(c, b'\'' | b'"'));
    if bad { s } else { b }
}
/// Detects `git ... push` across arbitrary global flags/chains and `.git/hooks` / `core.hooksPath`.
pub(crate) fn is_push_or_setup_hook(inner: &str) -> bool {
    let hook = |s: &str| {
        let l = s.to_ascii_lowercase();
        l.contains(".git/hooks") || l.contains("core.hookspath")
    };
    hook(inner)
        || split_segs(inner).into_iter().any(|(_, seg)| {
            let toks = tokenize(seg, false).unwrap_or_default();
            toks.iter().any(|t| hook(t))
                || strip_wrappers(&toks).split_first().is_some_and(|(f, a)| {
                    cmd_base(f).eq_ignore_ascii_case("git")
                        && git_sub(a).is_some_and(|(s, _)| s.eq_ignore_ascii_case("push"))
                })
        })
}
/// Tokenizes a shell command across segments and redirections, flagging command-position words.
pub(crate) fn command_tokens(inner: &str) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    for (_, seg) in split_segs(inner) {
        let mut cmd = true;
        for t in tokenize(&seg.replace(['>', '<'], " \x1f "), false).unwrap_or_default() {
            if t == "\x1f" {
                cmd = false;
            } else {
                out.push((std::mem::replace(&mut cmd, false), t));
            }
        }
    }
    out
}
/// Pure lexical read-only command validator + path extractor (`1..=2` single-pipe segments).
pub(crate) fn extract_readonly_inspection_paths(inner: &str) -> Option<Vec<String>> {
    let t = inner.trim();
    if t.is_empty() || t.chars().any(|c| METACHARS.contains(c)) {
        return None;
    }
    let (mut q, mut pipe) = (None, None);
    for (i, ch) in t.char_indices() {
        match (q, ch) {
            (Some(c), x) if x == c => q = None,
            (None, '\'' | '"') => q = Some(ch),
            (None, '|') if pipe.replace(i).is_some() => return None,
            _ => {}
        }
    }
    let segs: &[&str] = match pipe {
        _ if q.is_some() => return None,
        Some(i) => &[t[..i].trim(), t[i + 1..].trim()],
        None => &[t],
    };
    let mut paths = Vec::new();
    for seg in segs {
        let toks = tokenize(seg, true)?;
        let (first, args) = toks.split_first()?;
        let bin = first
            .strip_prefix("/usr/bin/")
            .or_else(|| first.strip_prefix("/bin/"))
            .unwrap_or(first);
        (!bin.contains('/')).then_some(())?;
        match bin {
            "find" => extract_find(args, &mut paths)?,
            "git" => extract_git(args, &mut paths)?,
            "sed" | "rg" | "grep" | "cat" | "head" | "tail" | "nl" | "wc" | "ls" | "stat"
            | "pwd" | "tree" | "file" => extract_tool(bin, args, &mut paths)?,
            _ => return None,
        }
    }
    Some(paths)
}
fn extract_find(args: &[String], paths: &mut Vec<String>) -> Option<()> {
    let bad = |a: &String| has_word(FIND_BAD, &a.to_ascii_lowercase()) || has_prefix("-L -H -f", a);
    (!args.iter().any(bad)).then_some(())?;
    let stop = |a: &String| !matches!(a.as_str(), "-P" | "-E" | "-x");
    let i = args.iter().position(stop).unwrap_or(args.len());
    (!args.get(i).is_some_and(|a| a.starts_with('-'))).then_some(())?;
    let keep = |a: &&String| !a.starts_with('-') && !matches!(a.as_str(), "!" | "(");
    paths.extend(args[i..].iter().take_while(keep).cloned());
    Some(())
}
fn safe_sed(s: &str) -> bool {
    let mut r = s.trim();
    for _ in 0..2 {
        r = r.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, ',' | ' ' | '!'));
        if let Some(rest) = r.strip_prefix('/') {
            let Some((_, tail)) = rest.split_once('/') else {
                return false;
            };
            r = tail;
        }
    }
    matches!(
        r.trim_start_matches([',', ' ', '!']),
        "p" | "d" | "q" | "=" | "l"
    )
}
fn extract_git(args: &[String], paths: &mut Vec<String>) -> Option<()> {
    let mut it = args.iter();
    let sub = loop {
        match it.next()?.as_str() {
            "-C" => paths.push(it.next()?.clone()),
            a if a.starts_with("-C") => paths.push(a[2..].to_owned()),
            "--no-pager" | "--literal-pathspecs" => {}
            a if a.starts_with('-') => return None,
            a => break a,
        }
    };
    has_word(GIT_SUBS, sub).then_some(())?;
    let mut dd = false;
    while let Some(a) = it.next().map(String::as_str) {
        (!has_opt(GIT_OPT_BAD, a)).then_some(())?;
        if sub == "branch" {
            let b = !a.starts_with('-')
                || a == "--"
                || has_word(GIT_BR_BAD, a)
                || a.starts_with("--set-upstream-to=")
                || has_sf(a, "dDmMcCfu");
            (!b).then_some(())?;
        } else if !dd && a == "--" {
            dd = true;
        } else if !dd && a.starts_with('-') {
            if has_word("-n -U --max-count --unified --skip", a) {
                let v = it.next()?;
                (!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())).then_some(())?;
            }
        } else if let Some((l, r)) = a.split_once(':') {
            paths.extend(
                [l, r]
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned),
            );
        } else {
            paths.push(a.to_owned());
        }
    }
    Some(())
}
fn extract_tool(bin: &str, args: &[String], paths: &mut Vec<String>) -> Option<()> {
    let (is_sed, is_s) = (bin == "sed", matches!(bin, "rg" | "grep"));
    let vals = match bin {
        "rg" | "grep" => RG_VAL,
        "head" | "tail" => "-n -c --lines --bytes",
        "nl" => "-b -d -f -h -i -l -n -s -v -w",
        "stat" => "-f -c --format --printf",
        "tree" => "-L -P -I",
        _ => "",
    };
    let (mut it, mut pat, mut dd) = (args.iter(), !(is_sed || is_s), false);
    while let Some(a) = it.next().map(String::as_str) {
        if !dd && a == "--" {
            dd = true;
            continue;
        }
        if !dd && a.starts_with('-') && a.len() > 1 {
            if is_sed {
                match a {
                    "-n" | "--quiet" | "--silent" | "-E" | "-r" | "--regexp-extended" => {}
                    "-e" | "--expression" => {
                        safe_sed(it.next()?).then_some(())?;
                        pat = true;
                    }
                    _ => {
                        safe_sed(a.strip_prefix("--expression=")?).then_some(())?;
                        pat = true;
                    }
                }
                continue;
            }
            if bin == "rg" && a == "--files" {
                pat = true;
                continue;
            }
            let bad = a == "-o"
                || a.starts_with("--output")
                || match bin {
                    "rg" | "grep" => {
                        has_opt(
                            "--file --pre --hostname-bin --ignore-file --exclude-from",
                            a,
                        ) || (!a.starts_with("--") && a[1..].contains('f'))
                    }
                    "tail" => a == "--follow" || has_sf(a, "fF"),
                    "file" => {
                        has_prefix("--files-from --magic-file --compile", a) || has_sf(a, "fmC")
                    }
                    _ => false,
                };
            (!bad).then_some(())?;
            if is_s && matches!(a, "-e" | "--regexp") {
                it.next()?;
                pat = true;
            } else if is_s && (a.starts_with("--regexp=") || a.starts_with("-e")) {
                pat = true;
            } else if has_word(vals, a) {
                it.next()?;
            }
            continue;
        }
        if pat {
            paths.push(a.to_owned());
        } else {
            (!is_sed || safe_sed(a)).then_some(())?;
            pat = true;
        }
    }
    pat.then_some(())
}
fn is_destructive(cmd: &str) -> bool {
    if cmd.split('>').skip(1).any(|r| {
        let t = r.trim_start_matches(['>', '|', ' ', '\t', '\'', '"']);
        t.starts_with(['/', '~']) || t.starts_with("..")
    }) {
        return true;
    }
    let mut after_pipe = false;
    for (idx, seg) in split_segs(cmd) {
        let toks = tokenize(seg, false).unwrap_or_default();
        if let Some((f, args)) = strip_wrappers(&toks).split_first() {
            let bin = cmd_base(f).to_ascii_lowercase();
            let pre = || args.iter().take_while(|a| a.as_str() != "--");
            let sh = has_word("sh bash zsh dash ksh fish ash", &bin);
            let bad = has_word(ALWAYS_BAD, &bin)
                || bin.starts_with("mkfs.")
                || (sh && (after_pipe || pre().any(|a| a == "--command" || has_sf(a, "c"))))
                || match bin.as_str() {
                    "rm" => {
                        pre().any(|a| a == "--recursive" || has_sf(a, "rR")) || outside_arg(args)
                    }
                    "git" => bad_git(args),
                    "defaults" => ["write", "delete"]
                        .iter()
                        .any(|w| args.iter().any(|a| a.eq_ignore_ascii_case(w))),
                    "mv" | "cp" | "tee" => outside_arg(args),
                    _ => false,
                };
            if bad {
                return true;
            }
        }
        after_pipe = idx;
    }
    false
}
fn split_segs(cmd: &str) -> Vec<(bool, &str)> {
    let (mut out, mut start, mut i, b) = (Vec::new(), 0, 0, cmd.as_bytes());
    while i < b.len() {
        if b";|&\n\r()`{}".contains(&b[i]) {
            let pipe = b[i] == b'|' && b.get(i + 1) != Some(&b'|');
            if i > start {
                out.push((pipe, &cmd[start..i]));
            } else if pipe && let Some(l) = out.last_mut() {
                l.0 = true;
            }
            i += 1 + usize::from(matches!(b[i], b'|' | b'&') && b.get(i + 1) == Some(&b[i]));
            start = i;
        } else {
            i += 1;
        }
    }
    if start < cmd.len() {
        out.push((false, &cmd[start..]));
    }
    out
}
fn tokenize(seg: &str, strict: bool) -> Option<Vec<String>> {
    let (mut out, mut cur, mut q, mut on) = (Vec::new(), String::new(), None, false);
    for ch in seg.chars() {
        match (q, ch) {
            (Some(c), x) if x == c => (q, on) = (None, true),
            (None, '\'' | '"') => (q, on) = (Some(ch), true),
            (None, x) if x.is_ascii_whitespace() => {
                if std::mem::take(&mut on) {
                    out.push(std::mem::take(&mut cur));
                }
            }
            (_, x) => {
                cur.push(x);
                on = true;
            }
        }
    }
    (!strict || q.is_none()).then_some(())?;
    if on {
        out.push(cur);
    }
    (!strict || !out.is_empty()).then_some(out)
}
fn cmd_base(t: &str) -> &str {
    t.trim_start_matches('\\').rsplit('/').next().unwrap_or(t)
}
fn is_env(t: &str) -> bool {
    let ok = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    t.split_once('=')
        .is_some_and(|(k, _)| !k.is_empty() && !k.starts_with('-') && k.bytes().all(ok))
}
fn skip_opts(toks: &[String], i: &mut usize, val: &str, dash: bool, unit: &str, env: bool) {
    while let Some(t) = toks.get(*i).map(String::as_str) {
        if t == "--" {
            *i += 1;
            break;
        } else if has_word(val, t) {
            *i = (*i + 2).min(toks.len());
        } else if (dash && t.starts_with('-')) || has_word(unit, t) || (env && is_env(t)) {
            *i += 1;
        } else {
            break;
        }
    }
}
fn strip_wrappers(toks: &[String]) -> &[String] {
    let mut i = 0;
    while let Some(tok) = toks.get(i) {
        if is_env(tok) {
            i += 1;
            continue;
        }
        let name = cmd_base(tok).to_ascii_lowercase();
        let (v, d, u, e) = match name.as_str() {
            "env" => ("-u --unset -C --chdir -S --split-string -P", true, "", true),
            "command" => ("", false, "-p -v -V", false),
            "nohup" | "builtin" => ("", false, "", false),
            "nice" => ("-n --adjustment", true, "", false),
            "time" => ("", false, "-p -l -h", false),
            "timeout" => ("-k --kill-after -s --signal", true, "", false),
            "xargs" => (XARGS_V, true, "", false),
            "exec" => ("-a", false, "-c -l", false),
            _ => break,
        };
        i += 1;
        skip_opts(toks, &mut i, v, d, u, e);
        if name == "timeout" {
            i = (i + 1).min(toks.len());
        }
    }
    &toks[i..]
}
fn git_sub(args: &[String]) -> Option<(&str, &[String])> {
    let mut i = 0;
    skip_opts(args, &mut i, GIT_VAL, true, "", false);
    args[i..].split_first().map(|(s, r)| (s.as_str(), r))
}
fn bad_git(args: &[String]) -> bool {
    let Some((sub, rest)) = git_sub(args) else {
        return false;
    };
    let fl = || rest.iter().take_while(|a| a.as_str() != "--");
    let has = |l: &str, s: &str| fl().any(|a| a == l || has_sf(a, s));
    match sub.to_ascii_lowercase().as_str() {
        "push" | "filter-branch" => true,
        "reset" => rest.iter().any(|a| a == "--hard" || a == "--merge"),
        "clean" => has("--force", "f"),
        "branch" => fl().any(|a| has_sf(a, "D")) || (has("--delete", "d") && has("--force", "f")),
        _ => false,
    }
}
fn outside_arg(args: &[String]) -> bool {
    let mut dd = false;
    args.iter().any(|a| {
        if !dd && a == "--" {
            dd = true;
            return false;
        }
        (dd || !a.starts_with('-')) && (a.starts_with(['/', '~']) || a.contains(".."))
    })
}
