use super::{Error, Result, is_valid_regular_index_line, parse_hunk_counts};
use std::collections::HashSet;

fn header(line: &str, verified: &HashSet<String>) -> bool {
    let pair = |paths: &str, separator: &str| {
        paths
            .split_at_checked(paths.len().saturating_sub(separator.len()) / 2)
            .is_some_and(|(a, b)| b.strip_prefix(separator) == Some(a) && verified.contains(a))
    };
    if let Some(paths) = line.strip_prefix("diff --git a/") {
        return pair(paths, " b/");
    }
    if let Some(paths) = line
        .strip_prefix("Binary files ")
        .and_then(|s| s.strip_suffix(" differ"))
    {
        return paths.strip_prefix("a/").is_some_and(|s| pair(s, " and b/"))
            || paths
                .strip_prefix("/dev/null and b/")
                .or_else(|| paths.strip_prefix("a/")?.strip_suffix(" and /dev/null"))
                .is_some_and(|p| verified.contains(p));
    }
    line.strip_prefix("--- a/")
        .or_else(|| line.strip_prefix("+++ b/"))
        .is_some_and(|p| verified.contains(p.strip_suffix('\t').unwrap_or(p)))
        || is_valid_regular_index_line(line)
}

// A hunk body can look exactly like a verified path header. Consume counts first.
pub(super) fn staged_content(diff: &str, verified: &HashSet<String>) -> Result<String> {
    let mut content = String::new();
    let (mut old, mut new) = (0usize, 0usize);
    for line in diff.split_terminator('\n') {
        let text = if old > 0 || new > 0 {
            match line.as_bytes().first() {
                Some(b'+') if new > 0 => new -= 1,
                Some(b'-') if old > 0 => old -= 1,
                Some(b' ') if old > 0 && new > 0 => {
                    old -= 1;
                    new -= 1;
                }
                Some(b'\\') if line == "\\ No newline at end of file" => continue,
                _ => return Err(Error::Denied),
            }
            &line[1..]
        } else if let Some(counts) = parse_hunk_counts(line) {
            (old, new) = counts;
            line.split_once(" @@").ok_or(Error::Denied)?.1
        } else if header(line, verified) {
            continue;
        } else {
            line
        };
        content.push_str(text);
        content.push('\n');
    }
    (old == 0 && new == 0)
        .then_some(content)
        .ok_or(Error::Denied)
}

#[test]
fn inv_v415_sec7_02_04_header_lookalikes_are_always_body() -> Result<()> {
    let mut seed = 0x41507_u32;
    let path = ".hexagon/skills/ray415/SKILL.md";
    let verified = HashSet::from([path.to_owned()]);
    for _ in 0..128 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let (old, new) = (seed % 9 + 1, (seed >> 8) % 9 + 1);
        let diff = format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1,{old} +1,{new} @@ heading\n{}{}",
            format!("--- a/{path}\n").repeat(old as usize),
            format!("+++ b/{path}\n").repeat(new as usize)
        );
        let body = staged_content(&diff, &verified)?;
        assert!(body.starts_with(" heading\n"));
        assert_eq!(body.matches(path).count(), (old + new) as usize);
        assert!(hex_core::SecretRedactor::new().inspect(&body).is_err());
        assert!(
            staged_content(
                diff.trim_end_matches(&format!("+++ b/{path}\n")[..]),
                &verified
            )
            .is_err()
        );
    }
    Ok(())
}
