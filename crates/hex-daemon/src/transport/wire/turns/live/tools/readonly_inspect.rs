#![forbid(unsafe_code)]
use super::shell_lex::{self, StaticBucketCommand};
use super::shell_risk::{has_word, inspection_paths, safe_sed, std_bin};

pub(in crate::transport::wire::turns::live) mod find;

pub(super) fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn extract_git_ro(seg: &StaticBucketCommand) -> Option<Vec<String>> {
    matches!(seg.command.as_str(), "git" | "/usr/bin/git").then_some(())?;
    let mut args = seg.args.as_slice();
    if args.first().is_some_and(|a| a == "--no-pager") {
        args = &args[1..];
    }
    let (sub, args) = args.split_first()?;
    let mut paths = Vec::new();
    git_args(sub, args, &mut paths)?;
    Some(paths)
}

pub(super) fn git_args(sub: &str, args: &[String], paths: &mut Vec<String>) -> Option<()> {
    let mut metadata = sub == "log";
    let mut index_diff = sub == "diff";
    let flags = match sub {
        "status" => {
            "-s -b -sb -bs --short --branch --porcelain --porcelain=v1 --porcelain=v2 --untracked-files=no"
        }
        "diff" | "log" | "show" => "--oneline --no-color --no-ext-diff --no-textconv",
        "rev-parse" => "--short --verify --abbrev-ref --show-toplevel --is-inside-work-tree",
        "branch" => {
            "--list --show-current --all --remotes --verbose --no-color -a -r -v -vv -av -avv"
        }
        _ => return None,
    };
    let mut it = args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        if matches!(sub, "show" | "log" | "diff")
            && has_word(
                "--stat --shortstat --numstat --name-only --name-status --no-patch -s",
                a,
            )
        {
            metadata = true;
            continue;
        }
        if sub == "diff" && matches!(a, "--cached" | "--staged") {
            index_diff = false;
            continue;
        }
        if has_word(flags, a) {
            continue;
        }
        if sub == "log" && matches!(a, "-n" | "--max-count") {
            digits(it.next()?).then_some(())?;
            continue;
        }
        if sub == "log"
            && a.strip_prefix("--max-count=")
                .or_else(|| a.strip_prefix('-'))
                .is_some_and(digits)
        {
            continue;
        }
        if a == "--" && !matches!(sub, "branch" | "rev-parse") {
            for p in it {
                (!p.is_empty() && !p.contains([':', '*', '?', '['])).then_some(())?;
                paths.push(p.to_owned());
            }
            break;
        }
        if matches!(sub, "log" | "show" | "rev-parse" | "diff")
            && (a == "HEAD"
                || a.strip_prefix("HEAD~").is_some_and(digits)
                || sub == "rev-parse"
                    && (7..=64).contains(&a.len())
                    && a.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            index_diff = false;
            continue;
        }
        if sub == "status"
            && !a.is_empty()
            && !a.starts_with('-')
            && !a.contains([':', '*', '?', '['])
        {
            paths.push(a.to_owned());
            continue;
        }
        return None;
    }
    // A pathspec can name a directory in history even when it is a file today.
    // Only an explicit working file against the index can carry patch text.
    (!matches!(sub, "show" | "diff") || metadata || index_diff && !paths.is_empty()).then_some(())
}

pub(in crate::transport::wire::turns::live) fn stdin_search(seg: &StaticBucketCommand) -> bool {
    seg.after_pipe
        && match std_bin(&seg.command) {
            "rg" => !seg.args.iter().any(|a| a == "--files"),
            "grep" => seg.args.iter().all(|arg| {
                arg.strip_prefix('-')
                    .is_none_or(|flags| flags.chars().all(|c| "ainvHhFwxloqscIE".contains(c)))
            }),
            _ => false,
        }
}

// Only known switches can consume a non-path operand. Everything after -- is positional.
pub(super) fn extract_tool(
    bin: &str,
    args: &[String],
    stdin: bool,
    paths: &mut Vec<String>,
) -> Option<()> {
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
    let mut positional_pattern = None;
    let mut it = args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        if bin == "uniq" && !paths.is_empty() {
            return None;
        }
        if !dd && a == "--" {
            dd = true;
        } else if !dd && a.starts_with('-') && a.len() > 1 {
            // A late explicit pattern would turn the original pattern into an unchecked path.
            if positional_pattern.is_some() && a.starts_with("-e") {
                return None;
            }
            if a == "-e" && (search || bin == "sed") {
                let expr = it.next()?;
                (search || safe_sed(expr)).then_some(())?;
                pat = true;
            } else if bin == "rg" && a == "--files" {
                if let Some(path) = positional_pattern.take() {
                    paths.insert(0, path);
                }
                pat = true;
            } else if bin == "rg" && a == "--color" {
                (it.next()? == "never").then_some(())?;
            } else if has_word(vals, a) {
                let value = it.next()?;
                if search && value.starts_with('-') {
                    return None;
                }
            } else if attached_read_option(bin, a, vals) {
                pat |= search && a.starts_with("-e");
            } else {
                a[1..].chars().all(|c| flags.contains(c)).then_some(())?;
            }
        } else if !pat {
            (bin != "sed" || safe_sed(a)).then_some(())?;
            positional_pattern = search.then(|| a.to_owned());
            pat = true;
            if !search && !dd && it.clone().any(|rest| rest.starts_with('-') && rest != "-") {
                return None;
            }
        } else {
            paths.push(a.to_owned());
        }
    }
    if bin == "rg" && paths.is_empty() && !stdin {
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

pub(in crate::transport::wire::turns::live) const RG_METADATA_FILES: &[&str] =
    &[".gitignore", ".DS_Store"];

// extract_tool has already rejected unknown options. A positive glob overrides hidden
// filtering, and the star in *.ext may be empty. Prove it misses every pruned entry.
pub(in crate::transport::wire::turns::live) fn is_safe_rg_tree_args(
    seg: &StaticBucketCommand,
) -> bool {
    let safe_glob = |g: &str| {
        matches!(g, "!.git/**" | "!**/.git/**" | "!.git")
            || g.strip_prefix("*.").is_some_and(|ext| {
                !ext.is_empty()
                    && ext.bytes().all(|b| b.is_ascii_alphanumeric())
                    && !ext.eq_ignore_ascii_case("env")
                    && !hex_core::is_builtin_high_risk_segment(g)
                    && !super::is_protected_workspace_metadata_path(&g[1..])
                    && !RG_METADATA_FILES
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(&g[1..]))
            })
    };
    seg.env_assigns.is_empty()
        && seg.args.iter().enumerate().all(|(i, a)| match a.as_str() {
            "--hidden" | "--no-ignore" | "-t" | "--type" => false,
            _ if a.starts_with("--type=") => false,
            "-g" | "--glob" => seg.args.get(i + 1).is_some_and(|v| safe_glob(v)),
            _ => a.strip_prefix("--glob=").is_none_or(safe_glob),
        })
}

// These must be options, not a pattern, option value, or operand following --.
pub(in crate::transport::wire::turns::live) fn grep_tree(seg: &StaticBucketCommand) -> bool {
    let (mut recursive, mut exclude) = (false, false);
    let mut it = seg.args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        match a {
            "--" => break,
            "--exclude-dir=.git" => exclude = true,
            "-e" | "-A" | "-B" | "-C" | "-m" | "--max-count" | "--context" | "--after-context"
            | "--before-context" | "--exclude" | "--include" | "--exclude-dir" | "--label"
            | "-d" | "--devices" | "--directories" => {
                it.next();
            }
            _ if a.starts_with('-') && !a.starts_with("--") && !a.starts_with("-e") => {
                recursive |= a.contains(['r', 'R'])
            }
            _ => (),
        }
    }
    recursive && exclude && seg.env_assigns.is_empty()
}

fn attached_read_option(bin: &str, arg: &str, vals: &str) -> bool {
    if matches!(bin, "head" | "tail") && arg.strip_prefix('-').is_some_and(digits) {
        return true;
    }
    if arg.starts_with("--") {
        return match bin {
            "sed" => matches!(arg, "--quiet" | "--silent"),
            "ls" => has_word(
                "--color=never --all --almost-all --human-readable --classify --group-directories-first --reverse --size",
                arg,
            ),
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
