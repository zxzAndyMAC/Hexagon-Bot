//! Pure fail-closed risk classifier for `run_shell` commands (`<= 420L`).
//!
//! Splits on all shell command/subshell/backtick delimiters, strips transparent wrapper
//! prefixes iteratively (`env`, `command`, `nohup`, `nice`, `time`, `timeout`, `xargs`,
//! `exec`, `builtin` + path basenames), detects out-of-workspace redirections with or
//! without whitespace/fd prefixes, and inspects tokenized `rm`, `git`, and subshell args.

use hex_core::ToolRiskClass;

/// Classifies a shell command into `ReadOnlyProbe`, `CommandExec`, or `DestructiveMutation`.
///
/// Fail-closed: whenever in doubt, classifies as `CommandExec` (or `DestructiveMutation` on any
/// destructive/escalation/wrapper/subshell/out-of-workspace pattern).
pub fn classify_shell_risk(command: &str) -> ToolRiskClass {
    let trimmed = command.trim();
    if is_destructive_command(trimmed) {
        return ToolRiskClass::DestructiveMutation;
    }
    if is_strict_readonly_allowlist(trimmed) {
        return ToolRiskClass::ReadOnlyProbe;
    }
    ToolRiskClass::CommandExec
}

fn is_destructive_command(cmd: &str) -> bool {
    if has_outside_redirection(cmd) {
        return true;
    }
    let mut after_pipe = false;
    for (idx, segment) in split_shell_segments(cmd) {
        let tokens = tokenize_segment(segment);
        let unwrapped = strip_wrappers(&tokens);
        let Some((first, args)) = unwrapped.split_first() else {
            after_pipe = idx;
            continue;
        };
        let bin = cmd_basename(first).to_ascii_lowercase();
        if is_always_destructive_bin(&bin) {
            return true;
        }
        if is_shell_bin(&bin) && (after_pipe || has_shell_exec_flag(args)) {
            return true;
        }
        match bin.as_str() {
            "rm" if is_destructive_rm(args) => return true,
            "git" if is_destructive_git(args) => return true,
            "defaults"
                if args.iter().any(|a| {
                    a.eq_ignore_ascii_case("write") || a.eq_ignore_ascii_case("delete")
                }) =>
            {
                return true;
            }
            "mv" | "cp" | "tee" if has_outside_target(args) => return true,
            _ => {}
        }
        after_pipe = idx;
    }
    false
}

/// Detects `>` / `>>` redirections targeting `/...`, `~...`, or `..` with or without
/// intervening whitespace, quotes, or fd/combined prefixes (`2>`, `&>`, `1>>`, etc.).
fn has_outside_redirection(cmd: &str) -> bool {
    let bytes = cmd.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'>' {
            i += 1;
            if i < bytes.len() && (bytes[i] == b'>' || bytes[i] == b'|') {
                i += 1;
            }
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            while i < bytes.len() && matches!(bytes[i], b'\'' | b'"') {
                i += 1;
            }
            if i < bytes.len() {
                let rest = &cmd[i..];
                if rest.starts_with('/') || rest.starts_with('~') || rest.starts_with("..") {
                    return true;
                }
            }
        } else {
            i += 1;
        }
    }
    false
}

/// Splits a shell command into segments on `;`, `|`, `&`, `\n`, `\r`, `(`, `)`, `` ` ``, `{`, `}`.
/// Returns `(next_is_pipe, segment)` pairs so pipe-to-shell (`| sh`) is detected cleanly.
fn split_shell_segments(cmd: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = cmd.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if matches!(
            b,
            b';' | b'|' | b'&' | b'\n' | b'\r' | b'(' | b')' | b'`' | b'{' | b'}'
        ) {
            let is_pipe = b == b'|' && bytes.get(i + 1) != Some(&b'|');
            if i > start {
                out.push((is_pipe, &cmd[start..i]));
            } else if is_pipe && let Some(last) = out.last_mut() {
                last.0 = true;
            }
            if matches!(b, b'|' | b'&') && bytes.get(i + 1) == Some(&b) {
                i += 2;
            } else {
                i += 1;
            }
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

/// Quote-aware whitespace tokenizer preserving original case and stripping surrounding quotes.
fn tokenize_segment(seg: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;
    for ch in seg.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
                in_token = true;
            }
            Some(_) => {
                cur.push(ch);
                in_token = true;
            }
            None if ch == '\'' || ch == '"' => {
                quote = Some(ch);
                in_token = true;
            }
            None if ch.is_ascii_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            None => {
                cur.push(ch);
                in_token = true;
            }
        }
    }
    if in_token {
        tokens.push(cur);
    }
    tokens
}

fn cmd_basename(token: &str) -> &str {
    let stripped = token.trim_start_matches('\\');
    stripped.rsplit('/').next().unwrap_or(stripped)
}

fn is_env_assignment(token: &str) -> bool {
    let Some((key, _)) = token.split_once('=') else {
        return false;
    };
    !key.is_empty()
        && !key.starts_with('-')
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Advances past option flags of a wrapper command; stops on non-option or `--`.
fn skip_opts(tokens: &[String], i: &mut usize, val: &str, any_dash: bool, unit: &str, env: bool) {
    let has = |list: &str, tok: &str| !list.is_empty() && list.split(' ').any(|x| x == tok);
    while *i < tokens.len() {
        let t = tokens[*i].as_str();
        if t == "--" {
            *i += 1;
            break;
        }
        if has(val, t) {
            *i = (*i + 2).min(tokens.len());
        } else if (any_dash && t.starts_with('-')) || has(unit, t) || (env && is_env_assignment(t))
        {
            *i += 1;
        } else {
            break;
        }
    }
}

/// Iteratively strips transparent wrapper prefixes (`env`, `command`, `nohup`, `nice`, `time`,
/// `timeout`, `xargs`, `exec`, `builtin`) and leading `KEY=VAL` assignments.
fn strip_wrappers(tokens: &[String]) -> &[String] {
    const ENV_VAL: &str = "-u --unset -C --chdir -S --split-string -P";
    const XARGS_VAL: &str =
        "-I -J -L -n -P -s -d -E -R -a --max-args --max-procs --replace --delimiter --eof";
    let mut i = 0;
    while i < tokens.len() {
        if is_env_assignment(&tokens[i]) {
            i += 1;
            continue;
        }
        match cmd_basename(&tokens[i]).to_ascii_lowercase().as_str() {
            "env" => {
                i += 1;
                skip_opts(tokens, &mut i, ENV_VAL, true, "", true);
            }
            "command" => {
                i += 1;
                skip_opts(tokens, &mut i, "", false, "-p -v -V", false);
            }
            "nohup" | "builtin" => {
                i += 1;
                skip_opts(tokens, &mut i, "", false, "", false);
            }
            "nice" => {
                i += 1;
                skip_opts(tokens, &mut i, "-n --adjustment", true, "", false);
            }
            "time" => {
                i += 1;
                skip_opts(tokens, &mut i, "", false, "-p -l -h", false);
            }
            "timeout" => {
                i += 1;
                skip_opts(
                    tokens,
                    &mut i,
                    "-k --kill-after -s --signal",
                    true,
                    "",
                    false,
                );
                i = (i + 1).min(tokens.len()); // Skip duration operand (e.g. `5`, `10s`).
            }
            "xargs" => {
                i += 1;
                skip_opts(tokens, &mut i, XARGS_VAL, true, "", false);
            }
            "exec" => {
                i += 1;
                skip_opts(tokens, &mut i, "-a", false, "-c -l", false);
            }
            _ => break,
        }
    }
    &tokens[i..]
}

const ALWAYS_DESTRUCTIVE: &str = "sudo su doas chmod chown chgrp dd kill pkill killall eval \
halt poweroff shutdown reboot mkfs fdisk diskutil crontab launchctl security ln curl wget";

fn is_always_destructive_bin(bin: &str) -> bool {
    ALWAYS_DESTRUCTIVE.split(' ').any(|x| x == bin) || bin.starts_with("mkfs.")
}

fn is_shell_bin(bin: &str) -> bool {
    matches!(bin, "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "ash")
}

fn has_shell_exec_flag(args: &[String]) -> bool {
    args.iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "--command" || short_flag_contains(a, |c| c == 'c'))
}

fn is_destructive_rm(args: &[String]) -> bool {
    let recursive = args
        .iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "--recursive" || short_flag_contains(a, |c| c == 'r' || c == 'R'));
    recursive || has_outside_target(args)
}

fn is_destructive_git(args: &[String]) -> bool {
    const GIT_VAL: &str = "-C -c --git-dir --work-tree --namespace --super-prefix --config-env";
    let mut i = 0;
    skip_opts(args, &mut i, GIT_VAL, true, "", false);
    let Some((sub, rest)) = args[i..].split_first() else {
        return false;
    };
    let flags = || rest.iter().take_while(|a| a.as_str() != "--");
    match sub.to_ascii_lowercase().as_str() {
        "push" | "filter-branch" => true,
        "reset" => rest.iter().any(|a| a == "--hard" || a == "--merge"),
        "clean" => flags().any(|a| a == "--force" || short_flag_contains(a, |c| c == 'f')),
        "branch" => {
            flags().any(|a| short_flag_contains(a, |c| c == 'D'))
                || (flags().any(|a| a == "--delete" || short_flag_contains(a, |c| c == 'd'))
                    && flags().any(|a| a == "--force" || short_flag_contains(a, |c| c == 'f')))
        }
        _ => false,
    }
}

fn has_outside_target(args: &[String]) -> bool {
    let mut after_dd = false;
    args.iter().any(|arg| {
        if !after_dd {
            if arg == "--" {
                after_dd = true;
                return false;
            }
            if arg.starts_with('-') {
                return false;
            }
        }
        arg.starts_with('/') || arg.starts_with('~') || arg.contains("..")
    })
}

fn short_flag_contains(arg: &str, pred: impl Fn(char) -> bool) -> bool {
    arg.starts_with('-')
        && !arg.starts_with("--")
        && arg.len() > 1
        && arg[1..].chars().all(|c| c.is_ascii_alphabetic())
        && arg[1..].chars().any(pred)
}

/// Strict read-only allowlist with zero shell metacharacters, redirections, or parent traversals.
fn is_strict_readonly_allowlist(cmd: &str) -> bool {
    if cmd.is_empty()
        || cmd.contains([
            ';', '|', '&', '>', '<', '`', '$', '(', ')', '{', '}', '\n', '\r', '\\', '"', '\'',
        ])
        || cmd.contains("..")
    {
        return false;
    }
    let tokens: Vec<&str> = cmd.split_whitespace().collect();
    if tokens.is_empty()
        || tokens
            .iter()
            .any(|t| t.starts_with('/') || t.starts_with('~'))
    {
        return false;
    }
    matches!(
        tokens.as_slice(),
        ["pwd"]
            | ["ls"]
            | ["ls", "-la"]
            | ["ls", "-l"]
            | ["git", "status"]
            | ["git", "status", "-s"]
            | ["git", "status", "--short"]
            | ["git", "branch"]
            | ["git", "branch", "--show-current"]
            | ["git", "rev-parse", "--short", "HEAD"]
            | ["git", "diff", "--stat"]
    )
}
