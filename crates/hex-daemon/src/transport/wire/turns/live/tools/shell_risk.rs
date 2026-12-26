//! Fail-closed shell risk classifier and lexical analyzers (`<= 450L` prod).
use super::shell_lex::{self, ShellTokenKind as Kind};
use hex_core::ToolRiskClass;

const GIT_VAL: &str = "-C -c --git-dir --work-tree --namespace --super-prefix --config-env";
const ALWAYS_BAD: &str = "sudo su doas chmod chown chgrp dd kill pkill killall eval \
halt poweroff shutdown reboot mkfs fdisk diskutil crontab launchctl security ln curl wget";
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
const SENSITIVE: &str = "~/.ssh ~/.hexagon ~/.aws ~/.gnupg $home/.ssh $home/.hexagon \
$home/.aws $home/.gnupg /.ssh /.hexagon /.aws /.gnupg /etc/passwd /etc/shadow";
const SENSITIVE_ENV: &str = "HOME PWD OLDPWD USERPROFILE XDG_CONFIG_HOME XDG_DATA_HOME \
TMPDIR TEMP TMP APPDATA LOCALAPPDATA";
const LOCAL_TEXT_CMDS: &str = "test [ rg grep egrep fgrep sed echo printf tr cut head tail wc \
cat ls stat file nl cmp diff sort uniq shasum sha256sum md5 cksum od basename dirname true false";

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
/// Detects hardcoded sensitive paths or environment variable references (`$HOME`, `${TMPDIR}`, ...).
pub(crate) fn has_sensitive_shell(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    let var = |part: &str| {
        let r = part.strip_prefix('{').unwrap_or(part);
        let n = r
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        n > 0 && has_word(SENSITIVE_ENV, &r[..n].to_ascii_uppercase())
    };
    SENSITIVE.split(' ').any(|p| low.contains(p)) || text.split('$').skip(1).any(var)
}
fn std_bin(c: &str) -> &str {
    let b = c.strip_prefix("/usr").unwrap_or(c);
    b.strip_prefix("/bin/").unwrap_or(c)
}
fn strip_tags(s: &str) -> String {
    let (mut out, mut r) = (String::with_capacity(s.len()), s);
    let ok = |t: &str| {
        t.starts_with(|c: char| c.is_ascii_alphabetic())
            && t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":_-".contains(&b))
    };
    while let Some((pre, a)) = r.split_once("</") {
        let (p, n) = a.split_once('>').filter(|x| ok(x.0)).unwrap_or(("</", a));
        out.extend([pre, p]);
        r = n;
    }
    out + r
}
fn is_http_part(prev: &str, r: &str) -> bool {
    let w = prev.rsplit(|c: char| !c.is_ascii_alphabetic()).next();
    r.starts_with("//")
        && !r.starts_with("///")
        && w.is_some_and(|w| has_word("http https", &w.to_ascii_lowercase()))
}
fn push_cands(a: &str, k: Kind, http: bool, out: &mut Vec<(Kind, String)>) {
    let d = a.strip_prefix('-').filter(|t| !t.starts_with('-'));
    let t = d.and_then(|s| s.get(1..)).filter(|s| !s.is_empty());
    let xs = [
        Some((k, a)),
        a.split_once('=').map(|(_, r)| (Kind::Arg, r)),
        d.filter(|s| s.starts_with(['/', '.']))
            .map(|s| (Kind::Arg, s)),
        t.map(|s| (Kind::Arg, s)),
        t.and_then(|s| s.find(['/', '.']).map(|i| (Kind::Arg, &s[i..]))),
    ];
    for (ck, c) in xs.into_iter().flatten() {
        if !c.is_empty() || ck == Kind::RedirectTarget {
            out.push((ck, c.to_owned()));
            let mut prev = "";
            for (i, r) in c.split(':').enumerate() {
                if i > 0 && !r.is_empty() && !(http && is_http_part(prev, r)) {
                    out.push((Kind::Arg, r.to_owned()));
                }
                prev = r;
            }
        }
    }
}
/// Expands a shell script into `(ShellTokenKind, candidate)` pairs across segments, redirections,
/// `=`/`-` short-opt/`:` suffixes, and whitespace/metachar sub-words. Returns `None` fail-closed.
pub(crate) fn expand_command_candidates(inner: &str) -> Option<Vec<(Kind, String)>> {
    let (segs, mut out) = (shell_lex::split_shell_commands(inner)?, Vec::new());
    let sep = |c: char| c.is_ascii_whitespace() || ";|&<>()`".contains(c);
    for (_, seg) in segs {
        let is_txt = |c: &str| has_word(LOCAL_TEXT_CMDS, std_bin(c));
        let txt = seg.iter().any(|(k, c)| *k == Kind::Command && is_txt(c));
        for (k, tok) in seg {
            let ta = txt && k == Kind::Arg && !tok.contains("$(") && !tok.contains('`');
            push_cands(&tok, k, ta, &mut out);
            let scan = if ta { strip_tags(&tok) } else { tok };
            if scan.contains(sep) {
                for s in scan.split(sep).map(|r| r.trim_matches(['\'', '"'])) {
                    if !s.is_empty() {
                        push_cands(s, Kind::Arg, ta, &mut out);
                    }
                }
            }
        }
    }
    Some(out)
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
/// Detects `git ... push` across arbitrary global flags/chains and `.git/hooks` / `core.hooksPath`.
pub(crate) fn is_push_or_setup_hook(inner: &str) -> bool {
    let hook = |s: &str| {
        let l = s.to_ascii_lowercase();
        l.contains(".git/hooks") || l.contains("core.hookspath")
    };
    let hit = |seg: Vec<(Kind, String)>| {
        let ts: Vec<String> = seg.into_iter().map(|(_, t)| t).collect();
        ts.iter().any(|t| hook(t))
            || strip_wrappers(&ts).split_first().is_some_and(|(f, a)| {
                cmd_base(f).eq_ignore_ascii_case("git")
                    && git_sub(a).is_some_and(|(s, _)| s.eq_ignore_ascii_case("push"))
            })
    };
    hook(inner)
        || shell_lex::split_shell_commands(inner).is_none_or(|s| s.into_iter().any(|(_, g)| hit(g)))
}
/// Only a single literal reader with a single workspace operand. No flags, redirects or pipelines.
pub(crate) fn workspace_skill_reader(cmd: &str) -> bool {
    let mut words = cmd.split_ascii_whitespace();
    !cmd.chars().any(char::is_control)
        && matches!(words.next(), Some("cat" | "head" | "tail" | "wc" | "nl"))
        && words
            .next()
            .is_some_and(|p| hex_core::privacy_shield::is_safe_workspace_skill_path(p, false))
        && words.next().is_none()
}

/// Pure lexical read-only command validator + path extractor (`1..=2` single-pipe segments).
pub(crate) fn extract_readonly_inspection_paths(inner: &str) -> Option<Vec<String>> {
    let t = inner.trim();
    (!t.contains("$(") && !t.contains('`')).then_some(())?;
    let ok = !t.is_empty() && !t.starts_with('|') && !t.ends_with('|');
    let segs = (ok && !t.chars().any(|c| METACHARS.contains(c)))
        .then(|| shell_lex::split_shell_commands(t))??;
    (segs.len() == 1 || (segs.len() == 2 && segs[1].0)).then_some(())?;
    let mut paths = Vec::new();
    for (_, seg) in segs {
        let toks: Vec<String> = seg.into_iter().map(|(_, w)| w).collect();
        let (first, args) = toks.split_first()?;
        let bin = std_bin(first);
        (!bin.contains('/')).then_some(())?;
        match bin {
            "find" => extract_find(args, &mut paths)?,
            "git" => extract_git(args, &mut paths)?,
            _ if has_word("sed rg grep cat head tail nl wc ls stat pwd tree file", bin) => {
                extract_tool(bin, args, &mut paths)?;
            }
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
    let (mut n, mut it) = (0usize, s.split([';', '\n']).map(str::trim));
    it.all(|mut r| {
        if r.is_empty() {
            return true;
        }
        n += 1;
        for _ in 0..2 {
            r = r.trim_start_matches(|c: char| c.is_ascii_digit() || "$, !".contains(c));
            if let Some(rest) = r.strip_prefix('/') {
                let Some((_, tail)) = rest.split_once('/').filter(|x| !x.0.contains('\\')) else {
                    return false;
                };
                r = tail;
            }
        }
        has_word("p d q = l", r.trim_start_matches([',', ' ', '!']))
    }) && n > 0
}
pub(crate) fn is_safe_ro_sed_args(args: &[&str]) -> bool {
    let owned: Vec<String> = args.iter().map(|&s| s.to_owned()).collect();
    extract_tool("sed", &owned, &mut Vec::new()).is_some()
}
/// Validates strictly side-effect-free POSIX `set` safety options (`-e`/`-u`/`-C` and
/// `-o errexit|nounset|noclobber|pipefail`, including combined trailing `o` like `-euo pipefail`).
pub(crate) fn is_benign_set_args<S: AsRef<str>>(args: &[S]) -> bool {
    if args.is_empty() {
        return false;
    }
    let mut it = args.iter().map(AsRef::as_ref);
    while let Some(arg) = it.next() {
        let Some(flags) = arg.strip_prefix('-').filter(|f| !f.is_empty()) else {
            return false;
        };
        let (short, takes_opt) = flags
            .strip_suffix('o')
            .map_or((flags, false), |p| (p, true));
        if !short.bytes().all(|b| matches!(b, b'e' | b'u' | b'C')) {
            return false;
        }
        if takes_opt
            && !it
                .next()
                .is_some_and(|o| matches!(o, "errexit" | "nounset" | "noclobber" | "pipefail"))
        {
            return false;
        }
    }
    true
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
            let bad = !a.starts_with('-') || a == "--" || has_word(GIT_BR_BAD, a);
            (!bad && !a.starts_with("--set-upstream-to=") && !has_sf(a, "dDmMcCfu"))
                .then_some(())?;
        } else if !dd && a == "--" {
            dd = true;
        } else if !dd && a.starts_with('-') {
            if has_word("-n -U --max-count --unified --skip", a) {
                let v = it.next()?;
                (!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())).then_some(())?;
            }
        } else {
            for p in a.split(':').filter(|p| !p.is_empty()) {
                paths.push(p.to_owned());
            }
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
        } else if !dd && a.starts_with('-') && a.len() > 1 {
            if is_sed {
                if !has_word("-n --quiet --silent -E -r --regexp-extended", a) {
                    let e = match a {
                        "-e" | "--expression" => it.next()?.as_str(),
                        _ => a.strip_prefix("--expression=")?,
                    };
                    safe_sed(e).then_some(())?;
                    pat = true;
                }
            } else if bin == "rg" && a == "--files" {
                pat = true;
            } else {
                let rg_b = has_opt(
                    "--file --pre --hostname-bin --ignore-file --exclude-from",
                    a,
                ) || (!a.starts_with("--") && a[1..].contains('f'));
                let bad = a == "-o"
                    || a.starts_with("--output")
                    || match bin {
                        "rg" | "grep" => rg_b,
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
            }
        } else if pat {
            paths.push(a.to_owned());
        } else {
            (!is_sed || safe_sed(a)).then_some(())?;
            pat = true;
        }
    }
    pat.then_some(())
}
fn is_destructive(cmd: &str) -> bool {
    let Some(segs) = shell_lex::split_shell_commands(cmd) else {
        return true;
    };
    segs.into_iter().any(|(after_pipe, seg)| {
        let mut toks = Vec::with_capacity(seg.len());
        for (k, t) in seg {
            let ext = t != "/dev/null" && (t.starts_with(['/', '~']) || t.starts_with(".."));
            if k == Kind::RedirectTarget && ext {
                return true;
            }
            if k != Kind::RedirectTarget {
                toks.push(t);
            }
        }
        let Some((f, args)) = strip_wrappers(&toks).split_first() else {
            return false;
        };
        let bin = cmd_base(f).to_ascii_lowercase();
        let pre = || args.iter().take_while(|a| a.as_str() != "--");
        let sh = has_word("sh bash zsh dash ksh fish ash", &bin);
        has_word(ALWAYS_BAD, &bin)
            || bin.starts_with("mkfs.")
            || (sh && (after_pipe || pre().any(|a| a == "--command" || has_sf(a, "c"))))
            || match bin.as_str() {
                "rm" => pre().any(|a| a == "--recursive" || has_sf(a, "rR")) || outside_arg(args),
                "git" => bad_git(args),
                "defaults" => args
                    .iter()
                    .any(|a| has_word("write delete", &a.to_ascii_lowercase())),
                "mv" | "cp" | "tee" => outside_arg(args),
                "set" => !is_benign_set_args(args),
                _ => false,
            }
    })
}
fn cmd_base(t: &str) -> &str {
    t.trim_start_matches('\\').rsplit('/').next().unwrap_or(t)
}
fn is_env(t: &str) -> bool {
    let ok = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let kv = t.split_once('=');
    kv.is_some_and(|(k, _)| !k.is_empty() && !k.starts_with('-') && k.bytes().all(ok))
}
fn skip_opts(toks: &[String], i: &mut usize, val: &str, dash: bool, unit: &str, env: bool) {
    while let Some(t) = toks.get(*i).map(String::as_str) {
        match t {
            "--" => {
                *i += 1;
                break;
            }
            _ if has_word(val, t) => *i = (*i + 2).min(toks.len()),
            _ if (dash && t.starts_with('-')) || has_word(unit, t) || (env && is_env(t)) => *i += 1,
            _ => break,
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
        i = (i + usize::from(name == "timeout")).min(toks.len());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn benign_set_args_whitelist_and_risk_classification() {
        for ok in [
            &["-C"][..],
            &["-e"],
            &["-u"],
            &["-eu"],
            &["-eC"],
            &["-uC"],
            &["-euC"],
            &["-o", "noclobber"],
            &["-o", "errexit"],
            &["-o", "nounset"],
            &["-o", "pipefail"],
            &["-euo", "pipefail"],
            &["-euCo", "noclobber"],
            &[
                "-o",
                "errexit",
                "-o",
                "nounset",
                "-o",
                "noclobber",
                "-o",
                "pipefail",
            ],
            &["-euo", "pipefail", "-o", "noclobber"],
            &["-e", "-u", "-C"],
        ] {
            assert!(is_benign_set_args(ok), "must allow set args: {ok:?}");
        }
        for bad in [
            &[][..],
            &["-"],
            &["--"],
            &["--", "arg1"],
            &["-C", "--", "arg1"],
            &["-x"],
            &["-v"],
            &["-a"],
            &["-f"],
            &["-k"],
            &["-c"],
            &["+C"],
            &["+e"],
            &["+u"],
            &["+o", "noclobber"],
            &["-o"],
            &["-euo"],
            &["-oo", "noclobber"],
            &["-oe", "noclobber"],
            &["-o=noclobber"],
            &["-o", "unknownopt"],
            &["-o", "xtrace"],
            &["-o", "NOCLOBBER"],
            &["-o", "-e"],
            &["-o", ""],
            &["-o", "noclobber", "extra"],
            &["arg1"],
        ] {
            assert!(!is_benign_set_args(bad), "must reject set args: {bad:?}");
        }
        assert_eq!(
            classify_shell_risk("set -o noclobber\ncat > pelican-smoke.html <<'EOF'"),
            ToolRiskClass::CommandExec
        );
        assert_eq!(
            classify_shell_risk("set -o noclobber\ncat >| pelican-smoke.html <<'EOF'"),
            ToolRiskClass::CommandExec
        );
        assert_eq!(
            classify_shell_risk("set -euo pipefail\nprintf '%s\\n' ok > out.txt"),
            ToolRiskClass::CommandExec
        );
        assert_eq!(
            classify_shell_risk("set\ncat > a.html <<'EOF'"),
            ToolRiskClass::DestructiveMutation
        );
        assert_eq!(
            classify_shell_risk("set -x\ncat > a.html <<'EOF'"),
            ToolRiskClass::DestructiveMutation
        );
        assert_eq!(
            classify_shell_risk("set +o noclobber\ncat > a.html <<'EOF'"),
            ToolRiskClass::DestructiveMutation
        );
        assert_eq!(
            classify_shell_risk("set -o noclobber\ncat > ../evil.html <<'EOF'"),
            ToolRiskClass::DestructiveMutation
        );
        assert_eq!(extract_readonly_inspection_paths("set -o noclobber"), None);
    }
}
