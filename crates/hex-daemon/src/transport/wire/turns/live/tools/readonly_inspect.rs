#![forbid(unsafe_code)]
use super::shell_lex::{self, StaticBucketCommand};
use super::shell_risk::{has_word, inspection_paths, safe_sed, std_bin};

pub(super) fn extract_find(args: &[String], paths: &mut Vec<String>) -> Option<()> {
    let mut it = args.iter().peekable();
    while it.next_if(|a| has_word("-P -E -x", a)).is_some() {}
    while let Some(path) =
        it.next_if(|a| !a.starts_with('-') && !matches!(a.as_str(), "!" | "(" | ")"))
    {
        paths.push(path.clone());
    }
    if paths.is_empty() {
        paths.push(".".into());
    }
    if paths.iter().any(|p| super::skill_discovery_operand(p)) {
        return super::is_safe_skill_discovery_find(args).then_some(());
    }
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "(" | ")" | "-ls" | "-depth" | "-not" | "!" | "-and" | "-or" | "-o" | "-a"
            | "-print" | "-print0" | "-prune" | "-empty" => {}
            "-name" | "-iname" | "-path" | "-ipath" | "-regex" | "-iregex" | "-type"
            | "-maxdepth" | "-mindepth" | "-size" | "-mtime" => {
                it.next()?;
            }
            _ => return None,
        }
    }
    Some(())
}
// Only known switches can consume a non-path operand. Everything after -- is positional.
pub(super) fn extract_tool(bin: &str, args: &[String], paths: &mut Vec<String>) -> Option<()> {
    let (flags, vals) = match bin {
        "sed" => ("nEr", ""),
        "rg" => (
            "ainvHhFwxloqscIS",
            "-m --max-count -A -B -C -g --glob -t --type -T --type-not --max-depth --colors --context --after-context --before-context --sort --sortr",
        ),
        "grep" => (
            "ainvHhFwxloqscIrRE",
            "-m --max-count -A -B -C --context --after-context --before-context -d --devices --directories --label --exclude --include --exclude-dir",
        ),
        "du" => ("ashckm", "-d --max-depth"),
        "head" | "tail" => ("qv", "-n -c --lines --bytes"),
        "nl" => ("p", "-b -d -f -h -i -l -n -s -v -w"),
        "stat" => ("lnqrsx", "-f -c --format --printf"),
        "tree" => ("adfFisuhpD", "-L -P -I"),
        "ls" => ("1aABbCcdEFfGghiklmnopqRrSstTuUwXx", ""),
        "file" => ("bhiINr", ""),
        "wc" => ("clmwL", ""),
        "cat" => ("benstuvET", ""),
        "pwd" => ("LP", ""),
        "sort" => ("bdfghinMruV", "-k -t"),
        "uniq" => ("cdiu", "-f -s -w"),
        "cut" => ("ns", "-b -c -d -f"),
        "diff" => ("abBiqrsuw", "-U -I"),
        "cmp" => ("ls", "-n -i"),
        "shasum" => ("btU", "-a"),
        "sha256sum" => ("bt", ""),
        "od" => ("aBbcDdeFfHhiIlOoSsvXx", "-A -j -N -t -w"),
        _ => return None,
    };
    let search = matches!(bin, "rg" | "grep");
    let (mut pat, mut dd) = (!(bin == "sed" || search), false);
    let mut positional_pattern = false;
    let mut it = args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        if bin == "uniq" && !paths.is_empty() {
            return None;
        }
        if !dd && a == "--" {
            dd = true;
        } else if !dd && a.starts_with('-') && a.len() > 1 {
            // A late explicit pattern would turn the original pattern into an unchecked path.
            if positional_pattern && (a.starts_with("-e") || a == "--files") {
                return None;
            }
            if a == "-e" && (search || bin == "sed") {
                let expr = it.next()?;
                (search || safe_sed(expr)).then_some(())?;
                pat = true;
            } else if bin == "rg" && a == "--files" {
                pat = true;
            } else if bin == "rg" && a == "--color" {
                (it.next()? == "never").then_some(())?;
            } else if has_word(vals, a) {
                it.next()?;
            } else if attached_read_option(bin, a, vals) {
                pat |= search && a.starts_with("-e");
            } else {
                a[1..].chars().all(|c| flags.contains(c)).then_some(())?;
            }
        } else if !pat {
            (bin != "sed" || safe_sed(a)).then_some(())?;
            positional_pattern = search;
            pat = true;
            if !search && !dd && it.clone().any(|rest| rest.starts_with('-') && rest != "-") {
                return None;
            }
        } else {
            paths.push(a.to_owned());
        }
    }
    if bin == "rg" && paths.is_empty() && args.first().is_some_and(|a| a == "--files") {
        paths.push(".".into());
    }
    pat.then_some(())
}
pub(super) fn safe_printf_args(args: &[String], is_env: fn(&str) -> bool) -> bool {
    let (fmt, rest) = match args {
        [d, f, r @ ..] if d == "--" => (f, r),
        [f, r @ ..] => (f, r),
        [] => return false,
    };
    let opt = fmt
        .strip_prefix("--")
        .or_else(|| fmt.strip_prefix('-'))
        .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_alphabetic()));
    if opt || is_env(fmt) {
        return false;
    }
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if !matches!(chars.next(), Some('n' | 't')) => return false,
            '%' => {
                if chars.next_if_eq(&'%').is_some() {
                    continue;
                }
                chars.next_if_eq(&'-');
                let width: String =
                    std::iter::from_fn(|| chars.next_if(char::is_ascii_digit)).collect();
                if !width.is_empty() && !width.parse::<u16>().is_ok_and(|n| n <= 4096) {
                    return false;
                }
                match chars.next() {
                    Some('s') => {}
                    Some('d') if rest.iter().all(|v| v.parse::<i64>().is_ok()) => {}
                    _ => return false,
                }
            }
            _ => {}
        }
    }
    true
}

fn attached_read_option(bin: &str, arg: &str, vals: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if matches!(bin, "head" | "tail") && arg.strip_prefix('-').is_some_and(digits) {
        return true;
    }
    if arg.starts_with("--") {
        return match bin {
            "sed" => matches!(arg, "--quiet" | "--silent"),
            "ls" => matches!(arg, "--color=never" | "--all"),
            "cat" => arg == "--number",
            "wc" => matches!(arg, "--lines" | "--bytes" | "--words" | "--chars"),
            "head" | "tail" => arg
                .strip_prefix("--lines=")
                .or_else(|| arg.strip_prefix("--bytes="))
                .is_some_and(|v| digits(v.strip_prefix(['+', '-']).unwrap_or(v))),
            "tree" => matches!(arg, "--noreport" | "--dirsfirst"),
            "file" => matches!(arg, "--mime-type" | "--brief"),
            "sort" => matches!(
                arg,
                "--unique" | "--reverse" | "--numeric-sort" | "--version-sort"
            ),
            "du" => arg.strip_prefix("--max-depth=").is_some_and(digits),
            "rg" | "grep" => {
                has_word(
                    "--line-number --fixed-strings --color=never --ignore-case --files-with-matches --count",
                    arg,
                ) || bin == "rg"
                    && has_word(
                        "--hidden --no-ignore --no-heading --heading --smart-case --no-line-number --files-without-match",
                        arg,
                    )
                    || arg
                        .split_once('=')
                        .is_some_and(|(k, v)| !v.is_empty() && has_word(vals, k))
            }
            _ => false,
        };
    }
    let Some((flag, value)) = arg.split_at_checked(2) else {
        return false;
    };
    if value.is_empty() {
        return false;
    }
    match (bin, flag) {
        ("head" | "tail", "-n" | "-c") => digits(value.strip_prefix(['+', '-']).unwrap_or(value)),
        ("uniq", "-f" | "-s" | "-w") | ("shasum", "-a") | ("diff", "-U") => digits(value),
        ("du", "-d") | ("tree", "-L") => digits(value),
        ("sort", "-k") => value
            .split([',', '.'])
            .all(|s| digits(s.trim_end_matches(|c| "bdfghinMrV".contains(c)))),
        ("cut", "-f" | "-c" | "-b") => value
            .bytes()
            .all(|b| b.is_ascii_digit() || b",-".contains(&b)),
        ("cut", "-d") | ("sort", "-t") => value.chars().count() == 1,
        ("nl", "-w" | "-v" | "-i") => digits(value),
        ("nl", "-b" | "-s" | "-n") | ("rg" | "grep", "-e") => true,
        ("od", "-A" | "-j" | "-N" | "-t" | "-w") => true,
        _ => false,
    }
}

// Match the option position, never the same spelling in a positional operand.
pub(in crate::transport::wire::turns::live) fn is_safe_exclude_arg(
    seg: &StaticBucketCommand,
    i: usize,
) -> bool {
    let (before, rest) = seg.args.split_at(i);
    let a = rest[0].as_str();
    if before.iter().any(|s| s == "--") {
        return false;
    }
    let prev = before.last().map(String::as_str);
    match std_bin(&seg.command) {
        "find" if a.contains(".git") => {
            // Only complete expressions can prove the exclusion governs every output.
            let args = seg.args.iter().map(String::as_str);
            let expr: Vec<_> = args
                .skip_while(|s| !s.starts_with('-') && !matches!(*s, "!" | "("))
                .collect();
            let at = i.checked_sub(seg.args.len() - expr.len());
            match expr.as_slice() {
                ["-name", ".git", "-prune", "-o" | "-or", out] => {
                    at == Some(1) && has_word("-print -print0 -ls", out)
                }
                [
                    "-not" | "!",
                    "-path",
                    "*/.git/*" | "*/.git" | ".git" | "./.git/*",
                    tail @ ..,
                ] => at == Some(2) && matches!(tail, [] | ["-print" | "-print0" | "-ls"]),
                _ => false,
            }
        }
        "rg" => {
            matches!(prev, Some("-g" | "--glob"))
                && matches!(a, "!.git/**" | "!**/.git/**" | "!.git")
        }
        "grep" => a == "--exclude-dir=.git" || prev == Some("--exclude-dir") && a == ".git",
        "tree" => prev == Some("-I") && a == ".git",
        _ => false,
    }
}

// Only independently complete static lines can precede a removable comment.
pub(in crate::transport::wire::turns::live) fn strip_static_readonly_comments(
    hdr: &str,
) -> Option<String> {
    if !hdr
        .lines()
        .any(|l| l.trim_start_matches([' ', '\t']).starts_with('#'))
        || hdr.contains("<<")
    {
        return None;
    }
    let mut out = String::new();
    for line in hdr.lines() {
        if line.trim_start_matches([' ', '\t']).starts_with('#') {
            continue;
        }
        if !line.trim().is_empty() {
            shell_lex::lex_static_bucket_tokens(line)?
                .iter()
                .all(|s| inspection_paths(s).is_some())
                .then_some(())?;
        }
        out.push_str(line);
        out.push('\n');
    }
    Some(out)
}
