//! Deterministic parsing for the explicitly offline template only. Bind
//! cardinality to a member noun so "一个群组" and "three files" don't count.
use super::*;
const EN: [&str; 16] = [
    "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
    "twelve", "thirteen", "fourteen", "fifteen", "sixteen",
];
const ZH: [&str; 16] = [
    "一", "二", "三", "四", "五", "六", "七", "八", "九", "十", "十一", "十二", "十三", "十四",
    "十五", "十六",
];
fn number(word: &str) -> Option<usize> {
    match word {
        "single" | "a" | "an" => Some(1),
        "两" => Some(2),
        _ => word.parse::<usize>().ok().or_else(|| {
            EN.iter()
                .zip(ZH)
                .position(|(en, zh)| word == *en || word == zh)
                .map(|i| i + 1)
        }),
    }
}
fn chinese_count(text: &str) -> Option<(usize, usize)> {
    for (i, _) in text.char_indices() {
        let tail = &text[i..];
        let digits = tail
            .chars()
            .take_while(|c| c.is_ascii_digit() || "一二两三四五六七八九十".contains(*c))
            .map(char::len_utf8)
            .sum::<usize>();
        if digits == 0 {
            continue;
        }
        let suffix = tail[digits..]
            .trim_start()
            .trim_start_matches(['个', '名', '位'])
            .trim_start();
        if ["人", "机器人", "成员", "助手", "智能体", "bot"]
            .iter()
            .any(|noun| suffix.starts_with(noun))
        {
            return Some((number(&tail[..digits]).unwrap_or(17), i));
        }
    }
    None
}
pub(super) struct Plan {
    pub kind: ComposeDraftKind,
    count: usize,
    roles: Vec<String>,
}
impl Plan {
    pub fn parse(prompt: &str) -> Self {
        let text = prompt.to_lowercase();
        let words: Vec<_> = text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect();
        let group = words
            .iter()
            .any(|s| matches!(*s, "team" | "group" | "squad"))
            || ["群组", "团队", "小组", "群聊", "建群"]
                .iter()
                .any(|s| text.contains(s));
        let zh = chinese_count(&text);
        let count = zh
            .map(|(n, _)| n)
            .or_else(|| {
                words.windows(2).find_map(|pair| {
                    if matches!(
                        pair[1],
                        "bot" | "bots" | "member" | "members" | "agents" | "assistants"
                    ) {
                        number(pair[0])
                    } else {
                        None
                    }
                })
            })
            .or_else(|| {
                words.windows(3).find_map(|p| {
                    if matches!(p[0], "group" | "team") && p[1] == "of" {
                        number(p[2])
                    } else {
                        None
                    }
                })
            });
        let mut roles = vec![];
        let candidate = [
            "包含",
            "包括",
            "分别是",
            "角色为",
            "角色：",
            "成员：",
            "成员为",
            "：",
            ":",
            " with ",
        ]
        .iter()
        .find_map(|key| text.split_once(key).map(|x| x.1))
        .or_else(|| text.contains('、').then_some(text.as_str()));
        if let Some(list) = candidate {
            let list =
                chinese_count(list).map_or(list, |(_, i)| if i == 0 { list } else { &list[..i] });
            let list = list
                .split(['。', '；', ';'])
                .next()
                .unwrap_or_default()
                .replace(" and ", "、");
            let parts = list
                .split(['、', '，', ',', '和', '与', '及', '/', '+'])
                .map(|p| p.trim().trim_end_matches(['.', '。']))
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>();
            if parts.len() >= 2 && parts.iter().all(|p| p.len() <= 96) {
                roles = parts.into_iter().map(String::from).collect()
            }
        }
        let n = count.unwrap_or_else(|| roles.len().max(if group { 2 } else { 1 }));
        Self {
            kind: if n > 1 {
                ComposeDraftKind::Group
            } else {
                ComposeDraftKind::Bot
            },
            roles,
            count: n,
        }
    }
    pub fn names(self, kind: ComposeDraftKind) -> Result<Vec<String>> {
        if kind == ComposeDraftKind::Bot {
            return Ok(vec!["Assistant".into()]);
        }
        let n = self.count.max(2);
        valid(n <= 16)?;
        Ok((0..n)
            .map(|i| {
                self.roles.get(i).cloned().unwrap_or_else(|| match i {
                    0 => "Lead".into(),
                    1 => "Reviewer".into(),
                    _ => format!("Member {}", i + 1),
                })
            })
            .collect())
    }
}
