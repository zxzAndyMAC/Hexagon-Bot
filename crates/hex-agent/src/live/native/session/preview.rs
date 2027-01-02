use super::*;

type Roots<'a> = (&'a Path, &'a [LinkedNativeRoot]);

// Diagnostics only, after the host has denied the parsed command. Never echo a shell word.
pub(in crate::live::native::session) fn command_preview(
    request: &Value,
    red: &SecretRedactor,
    roots: Roots<'_>,
) -> Option<String> {
    // A command alone cannot describe a rejected multi-target ACP request.
    if let Some(input) = request.get("rawInput")
        && (request.get("content").is_some()
            || request.get("locations").is_some()
            || input.as_object()?.keys().any(|k| {
                k != "cwd"
                    && !NativeBinding::COMMAND_KEYS
                        .split_ascii_whitespace()
                        .any(|name| k == name)
            }))
    {
        return None;
    }
    let command = [
        &request["request"]["params"],
        &request["item"],
        &request["rawInput"],
        request,
    ]
    .into_iter()
    .find_map(|input| {
        NativeBinding::COMMAND_KEYS
            .split_ascii_whitespace()
            .find_map(|k| input[k].as_str())
    })?;
    check_request(request, red, roots)?;
    skeleton(command, red, true, roots)
}

fn protected(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric() && !".-_".contains(c))
        .any(protected_segment)
}

fn check_request(value: &Value, red: &SecretRedactor, roots: Roots<'_>) -> Option<()> {
    match value {
        Value::Object(map) => {
            for (key, val) in map {
                if protected(key) {
                    return None;
                }
                if NativeBinding::COMMAND_KEYS
                    .split_ascii_whitespace()
                    .any(|k| k == key)
                {
                    skeleton(val.as_str()?, red, true, roots)?;
                } else if matches!(key.as_str(), "id" | "itemId" | "turnId" | "threadId")
                    && let Some(id) = val.as_str()
                {
                    if protected(id)
                        || !matches!(
                            red.inspect_workspace_source(id),
                            Ok(()) | Err(hex_core::SecretFinding::HighEntropyToken)
                        )
                    {
                        return None;
                    }
                } else {
                    check_request(val, red, roots)?;
                }
            }
        }
        Value::Array(values) => {
            for v in values {
                check_request(v, red, roots)?;
            }
        }
        Value::String(s) => {
            red.inspect_workspace_source(s).ok()?;
            (!protected(s)).then_some(())?;
        }
        _ => (),
    }
    Some(())
}

fn skeleton(line: &str, red: &SecretRedactor, unwrap: bool, roots: Roots<'_>) -> Option<String> {
    red.inspect_workspace_source(line).ok()?;
    let mut parts = Vec::new();
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (Some('\''), _) => word.push(c),
            (_, '\\') => {
                word.push(chars.next()?);
                started = true;
            }
            (None, '&') if word == "2>" && chars.as_str().starts_with('1') => {
                word.push('&');
            }
            (None, ' ' | '\t' | ';' | '&' | '|' | '\n') => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
                if !matches!(c, ' ' | '\t') && !words.is_empty() {
                    parts.push(std::mem::take(&mut words));
                }
            }
            _ => {
                word.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if started {
        words.push(word);
    }
    if !words.is_empty() {
        parts.push(words);
    }
    let mut labels = Vec::new();
    for args in &parts {
        let bin = args.first()?.rsplit('/').next()?;
        let rest: Vec<_> = args[1..].iter().map(String::as_str).collect();
        if unwrap
            && parts.len() == 1
            && matches!(bin, "bash" | "sh" | "zsh")
            && !protected(&args[0])
            && let ["-lc" | "-cl" | "-c", script] = rest.as_slice()
        {
            return skeleton(script, red, false, roots);
        }
        for (i, s) in args.iter().enumerate() {
            red.inspect_workspace_source(s).ok()?;
            if !protected(s) {
                continue;
            }
            let prev = i
                .checked_sub(1)
                .and_then(|n| args.get(n))
                .map(String::as_str);
            let excluded = match bin {
                "find" => {
                    prev == Some("-name")
                        && s == ".git"
                        && args.get(i + 1).is_some_and(|a| a == "-prune")
                }
                "grep" => {
                    s == "--exclude-dir=.git"
                        && args[1..i].iter().all(|a| {
                            a.starts_with('-') && a[1..].chars().all(|c| "rinRF".contains(c))
                        })
                }
                "rg" => {
                    matches!(prev, Some("-g" | "--glob"))
                        && args[1..i - 1].iter().all(|a| {
                            !a.starts_with('-') || matches!(a.as_str(), "--files" | "-n" | "-i")
                        })
                        && matches!(s.as_str(), "!.git/**" | "!**/.git/**" | "!.git")
                }
                "tree" => prev == Some("-I") && s == ".git",
                _ => false,
            };
            if !excluded || args[..i].iter().any(|v| v == "--") {
                return None;
            }
        }
        let category = if rest.iter().any(|arg| arg.contains("://")) {
            Some("<alias://>")
        } else if rest.iter().any(|arg| arg.split('/').any(|s| s == "..")) {
            Some("<parent>")
        } else {
            rest.iter()
                .find(|arg| arg.starts_with(['/', '~']))
                .map(|arg| {
                    let path = Path::new(arg);
                    if path.starts_with(roots.0) {
                        "<workspace>"
                    } else if let Some(link) = roots.1.iter().find(|r| path.starts_with(&r.root)) {
                        if link.read_only {
                            "<linked-ro>"
                        } else {
                            "<linked-rw>"
                        }
                    } else {
                        "<outside>"
                    }
                })
        };
        if bin == "cd" && labels.is_empty() && rest.len() == 1 {
            if let Some(target) = category {
                labels.push(format!("cd {target}"));
            }
            continue;
        }
        if bin == "ls" && labels.len() < 4 {
            let mut label = String::from("ls");
            if let Some(flag) = rest.iter().find(|s| {
                matches!(
                    **s,
                    "-L" | "-H" | "--dereference" | "-la" | "-al" | "-a" | "-l"
                )
            }) && (category.is_some()
                || parts.len() == 1
                || !labels.is_empty()
                || matches!(*flag, "-L" | "-H" | "--dereference"))
            {
                label.push(' ');
                label.push_str(flag);
            }
            if let Some(target) = category {
                label.push(' ');
                label.push_str(target);
            }
            labels.push(label);
            continue;
        }
        const PROGRAMS: &str = "python python3 node curl wget nc sudo ls cat rg grep find tree stat sort sed file du jq git wc head tail awk cp mv mkdir rm npm npx cargo echo printf set for";
        if !PROGRAMS.split_ascii_whitespace().any(|s| s == bin) {
            return None;
        }
        if labels.len() < 4 {
            let mut label = match rest.first().copied() {
                Some(
                    flag @ ("--files" | "-c" | "-lc" | "-e" | "--eval" | "-i" | "-L" | "-H"
                    | "--pre" | "-o" | "--version"),
                ) => format!("{bin} {flag}"),
                Some(
                    sub @ ("add" | "commit" | "log" | "show" | "diff" | "status" | "branch"
                    | "rev-parse" | "push"),
                ) if bin == "git" => format!("git {sub}"),
                _ => bin.to_owned(),
            };
            if matches!(
                bin,
                "rg" | "find" | "grep" | "cat" | "head" | "tail" | "tree" | "stat" | "file" | "du"
            ) && let Some(target) = category
            {
                label.push(' ');
                label.push_str(target);
            }
            labels.push(label);
        }
    }
    let preview = labels.join(" && ");
    (!preview.is_empty() && preview.len() <= 96).then_some(preview)
}
