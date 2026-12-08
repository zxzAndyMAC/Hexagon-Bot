//! R04 / ADR 0094: provider evidence stays with the text block that owns it.
//! A cited excerpt is from the source document, so it supplies no answer offset.
use super::{ContentBlock, ProviderKind};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub type ReplayOrigin = crate::search_route::ProviderRouteIdentity;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NativeCitations {
    pub block_index: Option<u32>,
    pub origin: Option<ReplayOrigin>,
    entries: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct SearchSource {
    pub block_index: Option<u32>,
    pub title: Option<String>,
    pub url: Option<String>,
    pub unmapped: bool,
}

// R04: false negative costs native continuity, false positive discloses opaque
// material to a different destination. Legacy blocks without an origin fail closed.
pub(super) fn same_origin(origin: Option<&ReplayOrigin>, target: Option<&ReplayOrigin>) -> bool {
    origin.is_some_and(|id| id.protocol == ProviderKind::Anthropic && Some(id) == target)
}

/// R04: a partial second search does not invalidate an earlier confirmed pair.
/// Duplicate, reversed or unbound pairs stay in history but have no wire indices.
pub(crate) fn confirmed_server_blocks(
    message: &super::Message,
    target: Option<&ReplayOrigin>,
) -> std::collections::HashSet<usize> {
    use std::collections::{HashMap, HashSet};
    let mut confirmed = HashSet::new();
    if target.is_none() || message.role != super::Role::Assistant {
        return confirmed;
    }
    let mut pairs = HashMap::new();
    for (index, block) in message.content.iter().enumerate() {
        let ContentBlock::Opaque { raw, origin } = block else {
            continue;
        };
        let (key, is_call) = match raw["type"].as_str() {
            Some("server_tool_use") => ("id", true),
            Some("web_search_tool_result") => ("tool_use_id", false),
            _ => continue,
        };
        let Some(id) = raw[key].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        let (call, result, invalid) = pairs.entry(id).or_insert((None, None, false));
        let slot = if is_call { call } else { result };
        *invalid |= slot.replace(index).is_some() || !same_origin(origin.as_ref(), target);
    }
    for (call, result, invalid) in pairs.into_values() {
        if let (Some(start), Some(end), false) = (call, result, invalid) {
            if start < end {
                confirmed.extend([start, end]);
            }
        }
    }
    confirmed
}

pub(super) fn outbound_text(
    text: &str,
    citations: Option<&NativeCitations>,
    target: Option<&ReplayOrigin>,
) -> Option<Value> {
    match citations {
        Some(c) if c.block_index.is_none() => None,
        Some(c) => Some(c.wire_text(text, target)),
        None => Some(json!({"type":"text","text":text})),
    }
}

fn source_url(entry: &Value) -> Option<&str> {
    if entry["type"] != "web_search_result_location" {
        return None;
    }
    let raw = entry["url"].as_str()?;
    browser_url(raw).map(|_| raw)
}

impl NativeCitations {
    pub(super) fn entries(value: &Value) -> Vec<Value> {
        match value {
            Value::Null => vec![],
            Value::Array(items) => items.clone(),
            // Preserve the malformed container without interpreting it as one valid citation.
            other => vec![json!({"invalid_citations": other})],
        }
    }

    pub(super) fn text(text: String, index: u32, entries: Vec<Value>) -> ContentBlock {
        let unique = Self::unique_entries(entries);
        ContentBlock::Text {
            text,
            citations: (!unique.is_empty()).then(|| {
                Box::new(Self {
                    block_index: Some(index),
                    origin: None,
                    entries: unique,
                })
            }),
        }
    }

    fn unique_entries(entries: Vec<Value>) -> Vec<Value> {
        let mut seen = std::collections::HashSet::new();
        entries
            .into_iter()
            .filter(|entry| seen.insert(entry.clone()))
            .collect()
    }

    pub(super) fn unattached(entries: Vec<Value>) -> ContentBlock {
        ContentBlock::Text {
            text: String::new(),
            citations: Some(Box::new(Self {
                block_index: None,
                origin: None,
                entries: Self::unique_entries(entries),
            })),
        }
    }

    pub(crate) fn budget_material(&self, text: &str, target: Option<&ReplayOrigin>) -> String {
        if self.block_index.is_none() {
            return String::new();
        }
        // R04 review: private evidence retained for history can be much longer
        // than the readable fallback after compaction. Count only the wire copy.
        self.wire_text(text, target).to_string()
    }

    fn sources(&self) -> impl Iterator<Item = SearchSource> + '_ {
        self.entries.iter().map(|entry| {
            let url = self
                .block_index
                .and_then(|_| source_url(entry))
                .map(str::to_owned);
            SearchSource {
                block_index: self.block_index,
                title: (entry["type"] == "web_search_result_location")
                    .then(|| entry["title"].as_str())
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned),
                unmapped: url.is_none(),
                url,
            }
        })
    }

    pub(super) fn wire_text(&self, text: &str, target: Option<&ReplayOrigin>) -> Value {
        let mut body = text.to_string();
        let mut replay = Vec::new();
        for entry in &self.entries {
            let Some(url) = source_url(entry) else {
                continue;
            };
            // The service gives each completed text citation its own opaque ref.
            // A second partial search has no authority over this text block.
            if same_origin(self.origin.as_ref(), target)
                && entry["encrypted_index"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
                && entry["cited_text"].is_string()
            {
                replay.push(entry);
            } else {
                body.push('\n');
                if let Some(title) = entry["title"].as_str() {
                    body.push_str(title);
                    body.push(' ');
                }
                body.push_str(url);
            }
        }
        let mut block = json!({"type":"text","text":body});
        if !replay.is_empty() {
            block["citations"] = json!(replay);
        }
        block
    }

    pub(crate) fn message_sources(blocks: &[ContentBlock]) -> Vec<SearchSource> {
        blocks
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text {
                    text,
                    citations: Some(c),
                } if !text.is_empty() || c.block_index.is_none() => Some(c.sources()),
                _ => None,
            })
            .flatten()
            .collect()
    }
}

pub(crate) fn has_replay(blocks: &[ContentBlock]) -> bool {
    blocks.iter().any(|b| {
        matches!(
            b,
            ContentBlock::Text {
                citations: Some(_),
                ..
            } | ContentBlock::Opaque { .. }
        )
    })
}

fn browser_url(raw: &str) -> Option<url::Url> {
    let parsed = url::Url::parse(raw).ok()?;
    (matches!(parsed.scheme(), "http" | "https") && parsed.has_host()).then_some(parsed)
}

impl SearchSource {
    pub(crate) fn browser_url(&self) -> Option<String> {
        if self.unmapped {
            return None;
        }
        browser_url(self.url.as_deref()?).map(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{anthropic_shape, openai_shape, ChatRequest, Message, Role, SseBlocks};
    use proptest::prelude::*;
    use std::io::BufReader;

    fn citation(index: usize) -> Value {
        json!({"type":"web_search_result_location","title":format!("Source {index}"),
            "url":format!("https://source.example.test/{index}"),"encrypted_index":format!("private-ref-{index}"),
            "cited_text":"This is an excerpt of the source, not the answer."})
    }

    proptest! {
        #[test]
        fn r04_sse_and_json_preserve_the_same_block_ownership(
            texts in prop::collection::vec("[字aé]{1,16}", 2..6),
            chunk in 1..9usize, wire_chunk in 1..70usize, reverse in any::<bool>(),
            duplicate in any::<bool>(), initial in any::<bool>(),
        ) {
            let mut blocks = Vec::new();
            let mut events = String::new();
            let mut send = |kind:&str, data:Value| events.push_str(&format!("event: {kind}\ndata: {data}\n\n"));
            for (i, text) in texts.iter().enumerate() {
                let entries = if i % 2 == 0 { vec![citation(i)] } else { vec![] };
                blocks.push(json!({"type":"text","text":text,"citations":entries}));
            }
            let mut indices: Vec<_> = (0..texts.len()).collect();
            if reverse { indices.reverse(); }
            for &i in &indices {
                let text = if initial { &texts[i] } else { "" };
                send("content_block_start",json!({"index":i,"content_block":{"type":"text","text":text}}));
            }
            for &i in &indices {
                if !initial {
                    for chars in texts[i].chars().collect::<Vec<_>>().chunks(chunk) {
                        send("content_block_delta",json!({"index":i,"delta":{"type":"text_delta","text":chars.iter().collect::<String>()}}));
                    }
                }
                if i % 2 == 0 {
                    for _ in 0..=usize::from(duplicate) {
                        send("content_block_delta",json!({"index":i,"delta":{"type":"citations_delta","citation":citation(i)}}));
                    }
                }
                send("content_block_stop",json!({"index":i}));
                // Never attach a late citation to the next open paragraph.
                send("content_block_delta",json!({"index":i,"delta":{"type":"citations_delta","citation":citation(999)}}));
            }
            send("message_stop",json!({}));
            let mut reader = SseBlocks::new(BufReader::with_capacity(wire_chunk,events.as_bytes()));
            let mut fold = anthropic_shape::SseFold::default();
            while let Some((ev, data)) = reader.next_block().unwrap() {
                if fold.event(&ev,&data,&mut |_|true).unwrap() { break; }
            }
            let stream = fold.finish().unwrap();
            let expected = anthropic_shape::from_response(&json!({"content":blocks})).unwrap();
            prop_assert_eq!(&stream.content, &expected.content);
            let sources = NativeCitations::message_sources(&stream.content);
            for (n,source) in sources.iter().enumerate() {
                prop_assert_eq!(source.block_index,Some(n as u32 * 2));
                let expected_url=format!("https://source.example.test/{}",n*2);
                prop_assert_eq!(source.url.as_deref(), Some(expected_url.as_str()));
            }
        }

        #[test]
        fn r04_replay_requires_the_saved_physical_identity(
            change in 0..6usize, legacy in any::<bool>(),
        ) {
            let id = ReplayOrigin::from_http(Some("p".into()),ProviderKind::Anthropic,"https://provider.example.test/a","m");
            let mut target = id.clone();
            match change {
                1 => target.provider_id = Some("other".into()),
                2 => target.protocol = ProviderKind::OpenAi,
                3 => target.endpoint_digest.push('x'),
                4 => target.model.push('x'),
                5 => target.endpoint_origin = None,
                _=>{}
            }
            let saved = (!legacy).then_some(id);
            let mut text = NativeCitations::text("answer".into(),2,vec![citation(0)]);
            if let ContentBlock::Text {citations:Some(c), ..}=&mut text { c.origin=saved.clone(); }
            // R04 review requires both sides of the service's confirmed exchange.
            let call=ContentBlock::Opaque{raw:json!({"type":"server_tool_use","id":"srv","name":"web_search"}),origin:saved.clone()};
            let opaque = ContentBlock::Opaque{raw:json!({"type":"web_search_tool_result","tool_use_id":"srv","content":"private-result"}),origin:saved};
            let req = ChatRequest{model_slot:"m".into(),messages:vec![Message{role:Role::Assistant,content:vec![call,opaque,text]}],tools:vec![],search_route:None};
            let restored:ChatRequest=serde_json::from_slice(&serde_json::to_vec(&req).unwrap()).unwrap();
            let wire=anthropic_shape::to_request_at(&restored,"m",512,&[],Some(&target)).to_string();
            prop_assert_eq!(wire.contains("private-ref-0"), !legacy && change == 0);
            prop_assert_eq!(wire.contains("private-result"), !legacy && change == 0);
            prop_assert!(wire.contains("https://source.example.test/0"));
            let other=openai_shape::to_request(&restored).to_string();
            prop_assert!(!other.contains("private-"));
            prop_assert!(other.contains("https://source.example.test/0"));
        }

        #[test]
        fn r04_browser_accepts_only_absolute_web_sources(value in ".*") {
            if let Some(url) = browser_url(&value) {
                prop_assert!(matches!(url.scheme(),"http"|"https"));
                prop_assert!(url.host().is_some());
            }
        }
    }

    #[test]
    fn r04_orphaned_citations_cannot_change_or_annotate_the_answer() {
        let mut fold = anthropic_shape::SseFold::default();
        fold.event(
            "content_block_start",
            r#"{"index":4,"content_block":{"type":"text","text":"answer"}}"#,
            &mut |_| true,
        )
        .unwrap();
        fold.event(
            "content_block_delta",
            &json!({"delta":{"type":"citations_delta","citation":citation(99)}}).to_string(),
            &mut |_| true,
        )
        .unwrap();
        fold.event("content_block_stop", r#"{"index":4}"#, &mut |_| true)
            .unwrap();
        fold.event("message_stop", "{}", &mut |_| true).unwrap();
        let content = fold.finish().unwrap().content;
        let sources = NativeCitations::message_sources(&content);
        assert_eq!(sources.len(), 1);
        assert!(
            sources[0].unmapped && sources[0].url.is_none() && sources[0].block_index.is_none()
        );
        assert!(serde_json::to_string(&content)
            .unwrap()
            .contains("private-ref-99"));
        let req = ChatRequest {
            messages: vec![Message {
                role: Role::Assistant,
                content,
            }],
            model_slot: "m".into(),
            tools: vec![],
            search_route: None,
        };
        assert_eq!(
            anthropic_shape::to_request(&req, "m", 100, &[])["messages"][0]["content"],
            json!([{"type":"text","text":"answer"}])
        );
        let mut bad = anthropic_shape::SseFold::default();
        assert!(bad
            .event(
                "content_block_start",
                r#"{"content_block":{"type":"text","text":"lost"}}"#,
                &mut |_| true
            )
            .is_err());
        assert!(bad
            .event(
                "content_block_delta",
                r#"{"index":4,"delta":{"type":"text_delta","text":"lost"}}"#,
                &mut |_| true
            )
            .is_err());
    }

    #[test]
    fn r04_missing_stop_index_retains_one_unmapped_reference() {
        let mut fold = anthropic_shape::SseFold::default();
        let start = json!({"index": 1, "content_block": {"type":"text","text":"answer","citations":[citation(1)]}});
        fold.event("content_block_start", &start.to_string(), &mut |_| true)
            .unwrap();
        for _ in 0..2 {
            let orphan = json!({"delta":{"type":"citations_delta","citation":citation(1)}});
            fold.event("content_block_delta", &orphan.to_string(), &mut |_| true)
                .unwrap();
        }
        fold.event("content_block_stop", "{}", &mut |_| true)
            .unwrap();
        fold.event("message_stop", "{}", &mut |_| true).unwrap();
        let content = fold.finish().unwrap().content;
        assert!(
            matches!(&content[0], ContentBlock::Text {text, citations:None} if text == "answer")
        );
        let sources = NativeCitations::message_sources(&content);
        assert_eq!(sources.len(), 1);
        assert!(
            sources[0].unmapped && sources[0].block_index.is_none() && sources[0].url.is_none()
        );
        assert_eq!(
            serde_json::to_string(&content)
                .unwrap()
                .matches("private-ref-1")
                .count(),
            1
        );
    }

    #[test]
    fn r04_an_incomplete_search_does_not_discard_a_completed_pair() {
        let id = ReplayOrigin::from_http(
            None,
            ProviderKind::Anthropic,
            "https://host.example.test",
            "m",
        );
        let mut fold = anthropic_shape::SseFold::default();
        for (i, block) in [
            json!({"type":"server_tool_use","id":"a","name":"web_search","input":{}}),
            json!({"type":"server_tool_use","id":"b","name":"web_search","input":{}}),
            json!({"type":"web_search_tool_result","tool_use_id":"a","content":"confirmed-result"}),
            json!({"type":"web_search_tool_result","tool_use_id":"b","content":"partial-result"}),
            json!({"type":"text","text":"answer","citations":[citation(0)]}),
        ]
        .into_iter()
        .enumerate()
        {
            fold.event(
                "content_block_start",
                &json!({"index":i,"content_block":block}).to_string(),
                &mut |_| true,
            )
            .unwrap();
            if i != 1 {
                fold.event(
                    "content_block_stop",
                    &json!({"index":i}).to_string(),
                    &mut |_| true,
                )
                .unwrap();
            }
        }
        fold.event("message_stop", "{}", &mut |_| true).unwrap();
        let content = fold.finish_at(Some(id.clone())).unwrap().content;
        let req = ChatRequest {
            model_slot: "m".into(),
            messages: vec![Message {
                role: Role::Assistant,
                content,
            }],
            tools: vec![],
            search_route: None,
        };
        let wire = anthropic_shape::to_request_at(&req, "m", 100, &[], Some(&id));
        let blocks = wire["messages"][0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0]["id"], "a");
        assert_eq!(blocks[1]["content"], "confirmed-result");
        assert_eq!(
            blocks[2]["citations"][0]["encrypted_index"],
            "private-ref-0"
        );
        assert!(!wire.to_string().contains("partial-result"));
    }

    #[test]
    fn r04_half_closed_server_pair_is_withheld_together() {
        let mut fold = anthropic_shape::SseFold::default();
        for (i, b) in [
            json!({"type":"server_tool_use","id":"s","name":"web_search","input":{}}),
            json!({"type":"web_search_tool_result","tool_use_id":"s","content":"sensitive"}),
        ]
        .into_iter()
        .enumerate()
        {
            fold.event(
                "content_block_start",
                &json!({"index":i,"content_block":b}).to_string(),
                &mut |_| true,
            )
            .unwrap();
        }
        fold.event("content_block_stop", r#"{"index":1}"#, &mut |_| true)
            .unwrap();
        fold.event("message_stop", "{}", &mut |_| true).unwrap();
        let id = ReplayOrigin::from_http(
            None,
            ProviderKind::Anthropic,
            "https://provider.example.test",
            "m",
        );
        let response = fold.finish_at(Some(id.clone())).unwrap();
        assert!(serde_json::to_string(&response.content)
            .unwrap()
            .contains("sensitive"));
        let req = ChatRequest {
            messages: vec![Message {
                role: Role::Assistant,
                content: response.content,
            }],
            model_slot: "m".into(),
            tools: vec![],
            search_route: None,
        };
        assert_eq!(
            anthropic_shape::to_request_at(&req, "m", 100, &[], Some(&id))["messages"],
            json!([])
        );
    }

    #[test]
    fn r04_truncated_cancelled_and_unmapped_sources() {
        let mut fold = anthropic_shape::SseFold::default();
        let start = json!({"index":7,"content_block":{"type":"text","text":"partial","citations":[citation(7)]}});
        fold.event("content_block_start", &start.to_string(), &mut |_| true)
            .unwrap();
        fold.event("content_block_stop", r#"{"index":7}"#, &mut |_| true)
            .unwrap();
        assert!(NativeCitations::message_sources(&fold.finish().unwrap().content).is_empty());
        let mut ambiguous = anthropic_shape::SseFold::default();
        ambiguous
            .event("content_block_start", &start.to_string(), &mut |_| true)
            .unwrap();
        assert!(ambiguous
            .event("content_block_start", &start.to_string(), &mut |_| true)
            .is_err());
        let mut cancelled = anthropic_shape::SseFold::default();
        assert!(matches!(
            cancelled.event("content_block_start", &start.to_string(), &mut |_| false),
            Err(crate::provider::ProviderError::Interrupted)
        ));

        let bad = [
            json!({"type":"future_ref","private_data":"protected"}),
            json!({"type":"web_search_result_location","url":"file:///etc/test"}),
            json!({"type":"web_search_result_location","url":"javascript:noop()"}),
        ];
        let reply = anthropic_shape::from_response(
            &json!({"content":[{"type":"text","text":"answer","citations":bad}]}),
        )
        .unwrap();
        let visible = NativeCitations::message_sources(&reply.content);
        assert_eq!(visible.len(), 3);
        assert!(visible.iter().all(|c| c.unmapped && c.url.is_none()));
        assert!(!serde_json::to_string(&visible)
            .unwrap()
            .contains("protected"));
        assert!(serde_json::to_string(&reply.content)
            .unwrap()
            .contains("protected"));
        let legacy: ContentBlock =
            serde_json::from_value(json!({"type":"text","text":"old answer"})).unwrap();
        assert_eq!(
            serde_json::to_value(legacy).unwrap(),
            json!({"type":"text","text":"old answer"})
        );
    }
}
