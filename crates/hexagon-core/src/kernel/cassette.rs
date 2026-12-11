//! 协议级 cassette mock server（R2 spec v1.5 §8）：golden parity 在真实
//! provider 形态下的继任机制。
//!
//! 设计裁决（spec §8.1 原文机制）：
//! - 本地 HTTP server 实现 Anthropic/OpenAI 两协议 wire 形状，SSE streaming
//!   按字节脚本播放；legacy 与 kernel 的真实 adapter 都走真 HTTP/SSE 代码
//!   路径打 mock——被测面包含 codec/折叠器/错误分类全链，不是内存结构。
//! - cassette 是版本化声明式 JSON（schema hexagon.r2-cassette/v1）：
//!   status/headers/frame 序/可注入截断点。frame 的 data 是 JSON value
//!   （compact 序列化上线）或 raw 字符串（verbatim——[DONE] 等非 JSON
//!   frame）；wire 字节流因此是 cassette 的纯函数。
//! - 崩溃注入：cassette 可声明 `truncate_after_bytes`——写满 N 个 wire
//!   字节（含 chunked framing，序列化 deterministic 故计数确定）后即
//!   close，deterministic mid-stream death（spec §8.2）。
//! - 传输编码：chunked（真实 SSE 服务的形状）；truncation 即字节流切断
//!   后 close——client 在 chunk 中段遇 EOF，正是 transport death 形状。
//! - fingerprint = cassette canonical digest + 协议版本 + codec 版本
//!   （spec §8.1）；本模块指纹只含前两者，codec 版本由 harness 侧补充。
//!
//! 非目标：不模拟 TLS、不模拟并发连接内部的 interleaving（accept 串行
//! 处理——测试节奏由 harness 控制，并发语义不是被测面）。

use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

pub const CASSETTE_SCHEMA_VERSION: &str = "hexagon.r2-cassette/v1";
/// 协议线版本：wire 序列化格式变更时 bump——指纹随之失效是刻意的
/// （cassette 与新 wire 形状的绑定关系必须重证）。
pub const WIRE_FORMAT_VERSION: &str = "wire-v1";

#[derive(Debug, Clone)]
pub struct Cassette {
    pub protocol: String, // "anthropic" | "openai"
    pub status: u16,
    pub sse: bool,
    pub frames: Vec<Frame>,
    /// 非 SSE 回退路径的 JSON body（spec §8 两协议 wire 形状含 fallback）。
    pub json_body: Option<Value>,
    pub truncate_after_bytes: Option<usize>,
    /// fingerprint 输入的 canonical 原文（装载时冻结）。
    canonical_source: String,
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub event: Option<String>,
    /// data 上线字节：JSON compact 或 raw verbatim（装载时已定型）。
    pub data_wire: String,
}

impl Cassette {
    pub fn parse(source: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(source).map_err(|e| format!("cassette json: {e}"))?;
        let version = v["version"].as_str().unwrap_or("");
        if version != CASSETTE_SCHEMA_VERSION {
            return Err(format!(
                "unsupported cassette version {version:?} (want {CASSETTE_SCHEMA_VERSION})"
            ));
        }
        let protocol = v["protocol"]
            .as_str()
            .ok_or("missing protocol")?
            .to_string();
        if protocol != "anthropic" && protocol != "openai" {
            return Err(format!("unknown protocol {protocol:?}"));
        }
        let status = v["status"].as_u64().unwrap_or(200) as u16;
        let sse = v["sse"].as_bool().unwrap_or(true);
        let mut frames = Vec::new();
        for f in v["frames"].as_array().cloned().unwrap_or_default() {
            let event = f["event"].as_str().map(str::to_string);
            let data_wire = match &f["data"] {
                Value::String(s) => s.clone(),
                other => serde_json::to_string(other).map_err(|e| format!("frame data: {e}"))?,
            };
            frames.push(Frame { event, data_wire });
        }
        let json_body = v.get("json_body").cloned();
        let truncate_after_bytes = v["truncate_after_bytes"].as_u64().map(|n| n as usize);
        // fingerprint 源：剔除无关字段后 canonical——版本/协议/帧序/截断
        // 全在内，注释性字段不进（它们不改 wire 行为）。
        let canonical_source = crate::kernel::canon::canonical_string(&serde_json::json!({
            "version": version,
            "protocol": protocol,
            "status": status,
            "sse": sse,
            "frames": v["frames"].clone(),
            "json_body": json_body.clone().unwrap_or(Value::Null),
            "truncate_after_bytes": truncate_after_bytes,
        }))
        .map_err(|e| format!("canonical: {e:?}"))?;
        Ok(Self {
            protocol,
            status,
            sse,
            frames,
            json_body,
            truncate_after_bytes,
            canonical_source,
        })
    }

    /// spec §8.1：fingerprint=cassette canonical digest+协议版本。
    /// codec 版本由 harness 拼接（本模块不知 codec）。
    pub fn fingerprint(&self) -> String {
        let digest = crate::kernel::canon::sha256_hex(self.canonical_source.as_bytes());
        format!("{WIRE_FORMAT_VERSION}:{digest}")
    }

    /// wire 字节流（chunked 编码，一 frame 一 chunk）——序列化
    /// deterministic，truncate 计数因此对同一 cassette 恒定。
    pub fn wire_bytes(&self) -> Vec<u8> {
        let mut body = Vec::new();
        if self.sse {
            for f in &self.frames {
                let mut frame_bytes = Vec::new();
                if let Some(ev) = &f.event {
                    frame_bytes.extend_from_slice(format!("event: {ev}\n").as_bytes());
                }
                frame_bytes.extend_from_slice(format!("data: {}\n\n", f.data_wire).as_bytes());
                body.extend_from_slice(format!("{:x}\r\n", frame_bytes.len()).as_bytes());
                body.extend_from_slice(&frame_bytes);
                body.extend_from_slice(b"\r\n");
            }
            body.extend_from_slice(b"0\r\n\r\n");
        } else {
            let payload = serde_json::to_string(self.json_body.as_ref().unwrap_or(&Value::Null))
                .unwrap_or_else(|_| "null".into());
            body.extend_from_slice(payload.as_bytes());
        }
        body
    }
}

/// 一次请求的取证记录——parity harness 断言请求面（model/messages/
/// stream flag）的原材料。
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

pub struct CassetteServer {
    pub base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl CassetteServer {
    /// 启动监听（127.0.0.1 随机端口），逐连接回放 cassette。cassettes
    /// 按序消费——第 N 个连接拿第 N 盘（in-turn retry 对拍需要多盘）；
    /// 用尽后循环最后一盘（smoke 便利，语义由 harness 控制连接数）。
    pub fn start(cassettes: Vec<Cassette>) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let requests: Arc<Mutex<Vec<RecordedRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let reqs = requests.clone();
        let join = std::thread::spawn(move || {
            let mut served = 0usize;
            for conn in listener.incoming() {
                let Ok(mut socket) = conn else { continue };
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                    .ok();
                let cassette = &cassettes[served.min(cassettes.len() - 1)];
                served += 1;
                let request = read_request(&mut socket);
                if let Some(r) = request {
                    reqs.lock().unwrap().push(r);
                }
                {
                    let body = cassette.wire_bytes();
                    let (body, truncated) = match cassette.truncate_after_bytes {
                        Some(n) if n < body.len() => (body[..n].to_vec(), true),
                        _ => (body, false),
                    };
                    let content_type = if cassette.sse {
                        "text/event-stream"
                    } else {
                        "application/json"
                    };
                    let head = if cassette.sse {
                        format!(
                            "HTTP/1.1 {}\r\nContent-Type: {content_type}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                            status_line(cassette.status),
                        )
                    } else {
                        format!(
                            "HTTP/1.1 {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            status_line(cassette.status),
                            body.len(),
                        )
                    };
                    // 截断注入：写 head+截断 body 即 close——client 在
                    // chunk 中段 EOF（truncated 时连终止 chunk 都不到）。
                    let _ = socket.write_all(head.as_bytes());
                    let _ = socket.write_all(&body);
                    let _ = truncated; // 语义在字节切断本身，无需额外动作
                    let _ = socket.shutdown(std::net::Shutdown::Both);
                }
            }
        });
        Ok(Self {
            base_url: format!("http://{address}"),
            requests,
            join: Some(join),
        })
    }

    pub fn recorded(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }
}

fn status_line(status: u16) -> String {
    match status {
        200 => "200 OK".into(),
        400 => "400 Bad Request".into(),
        401 => "401 Unauthorized".into(),
        429 => "429 Too Many Requests".into(),
        500 => "500 Internal Server Error".into(),
        other => format!("{other} Status"),
    }
}

/// 最小 HTTP/1.1 请求读取：head + content-length body。够解析 ureq 发出
/// 的 POST JSON；不是通用 HTTP 栈（非目标）。
fn read_request(socket: &mut std::net::TcpStream) -> Option<RecordedRequest> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut head_end = None;
    for _ in 0..64 {
        match socket.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if head_end.is_none() {
                    head_end = find_subsequence(&buf, b"\r\n\r\n").map(|p| p + 4);
                }
                if let Some(end) = head_end {
                    let head = String::from_utf8_lossy(&buf[..end]).to_string();
                    let content_length = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if buf.len() >= end + content_length {
                        let mut lines = head.lines();
                        let request_line = lines.next().unwrap_or("");
                        let mut parts = request_line.split_whitespace();
                        let method = parts.next().unwrap_or("").to_string();
                        let path = parts.next().unwrap_or("").to_string();
                        let headers = lines
                            .filter_map(|l| {
                                l.split_once(':')
                                    .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                            })
                            .collect();
                        let body =
                            String::from_utf8_lossy(&buf[end..end + content_length]).to_string();
                        return Some(RecordedRequest {
                            method,
                            path,
                            headers,
                            body,
                        });
                    }
                }
            }
            Err(_) => break,
        }
    }
    None
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

impl Drop for CassetteServer {
    fn drop(&mut self) {
        // listener 在 accept 线程内——线程随进程/测试结束；无显式停机
        // 协议（harness 生命周期即测试进程）。join 不等待以防阻塞：
        // accept 是阻塞调用，没有 non-blocking 改造之前 drop 必须无等待。
        drop(self.join.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::CredentialStore;
    use crate::provider::{ContentBlock, HttpProvider, ModelProvider, ProviderKind, StreamDelta};
    use serde_json::json;
    use std::sync::Arc;

    fn provider(kind: ProviderKind, base: &str) -> HttpProvider {
        let creds = Arc::new(crate::credentials::MemoryStore::default());
        creds.set("k", "test-key").unwrap();
        HttpProvider::new(
            kind,
            base.into(),
            "m".into(),
            "k".into(),
            creds,
            crate::provider::ModelMeta::default(),
        )
    }

    fn text_request() -> crate::provider::ChatRequest {
        crate::provider::ChatRequest {
            model_slot: "default".into(),
            messages: vec![crate::provider::Message {
                role: crate::provider::Role::User,
                content: vec![ContentBlock::Text {
                    text: "hi".into(),
                    citations: None,
                }],
            }],
            tools: vec![],
            search_route: None,
        }
    }

    /// Anthropic 文本 cassette（声明式——帧序即 wire 序）。
    fn anthropic_text_cassette() -> String {
        serde_json::to_string(&json!({
            "version": "hexagon.r2-cassette/v1",
            "protocol": "anthropic",
            "frames": [
                {"event":"message_start","data":{"type":"message_start","message":{"usage":{"input_tokens":21}}}},
                {"event":"content_block_start","data":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}},
                {"event":"content_block_delta","data":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"你好"}}},
                {"event":"content_block_delta","data":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"世界"}}},
                {"event":"content_block_stop","data":{"type":"content_block_stop","index":0}},
                {"event":"message_delta","data":{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}},
                {"event":"message_stop","data":{"type":"message_stop"}},
            ],
        }))
        .unwrap()
    }

    fn openai_text_cassette() -> String {
        serde_json::to_string(&json!({
            "version": "hexagon.r2-cassette/v1",
            "protocol": "openai",
            "frames": [
                {"data":{"choices":[{"delta":{"content":"你好"}}]}},
                {"data":{"choices":[{"delta":{"content":"世界"}}]}},
                {"data":{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":11,"completion_tokens":9}}},
                // raw 字符串 verbatim——[DONE] 非 JSON 帧的声明通道。
                {"data":"[DONE]"},
            ],
        }))
        .unwrap()
    }

    fn stream_texts(p: &HttpProvider) -> (Vec<String>, crate::provider::ChatResponse) {
        let mut texts = Vec::new();
        let resp = p
            .stream(&text_request(), &mut |d| {
                if let StreamDelta::Text(t) = d {
                    texts.push(t.clone());
                }
                true
            })
            .expect("stream must succeed");
        (texts, resp)
    }

    #[test]
    fn anthropic_cassette_replays_through_real_wire() {
        let cassette = Cassette::parse(&anthropic_text_cassette()).unwrap();
        let server = CassetteServer::start(vec![cassette]).unwrap();
        let p = provider(ProviderKind::Anthropic, &server.base_url);
        let (texts, resp) = stream_texts(&p);
        assert_eq!(texts, vec!["你好", "世界"]);
        assert_eq!(
            (resp.usage.prompt_tokens, resp.usage.completion_tokens),
            (21, 7)
        );
        let recorded = server.recorded();
        assert_eq!(recorded.len(), 1);
        assert!(
            recorded[0].path.ends_with("/v1/messages"),
            "anthropic path: {}",
            recorded[0].path
        );
        assert!(
            recorded[0]
                .headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("x-api-key")),
            "anthropic auth header"
        );
        assert!(
            recorded[0].body.contains("\"stream\":"),
            "request body should carry stream flag, got: {}",
            &recorded[0].body[..recorded[0].body.len().min(300)]
        );
    }

    #[test]
    fn openai_cassette_replays_through_real_wire() {
        let cassette = Cassette::parse(&openai_text_cassette()).unwrap();
        let server = CassetteServer::start(vec![cassette]).unwrap();
        let p = provider(ProviderKind::OpenAi, &server.base_url);
        let (texts, resp) = stream_texts(&p);
        assert_eq!(texts, vec!["你好", "世界"]);
        assert_eq!(
            (resp.usage.prompt_tokens, resp.usage.completion_tokens),
            (11, 9)
        );
        let recorded = server.recorded();
        assert_eq!(recorded.len(), 1);
        assert!(
            recorded[0].path.ends_with("/chat/completions"),
            "openai path: {}",
            recorded[0].path
        );
        assert!(
            recorded[0]
                .headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v.starts_with("Bearer")),
            "openai bearer header"
        );
    }

    #[test]
    fn truncation_after_bytes_is_midstream_death() {
        // 截断点在流中段：完整 wire 长度的 40%——必在某个 chunk 中间切断。
        let full = Cassette::parse(&anthropic_text_cassette()).unwrap();
        let wire_len = full.wire_bytes().len();
        let mut cassette_value: serde_json::Value =
            serde_json::from_str(&anthropic_text_cassette()).unwrap();
        cassette_value["truncate_after_bytes"] = serde_json::json!(wire_len * 2 / 5);
        let truncated_src = serde_json::to_string(&cassette_value).unwrap();
        let cassette = Cassette::parse(&truncated_src).unwrap();
        assert!(cassette.truncate_after_bytes.unwrap() < wire_len);
        let server = CassetteServer::start(vec![cassette]).unwrap();
        let p = provider(ProviderKind::Anthropic, &server.base_url);
        let mut sink_count = 0usize;
        let outcome = p.stream(&text_request(), &mut |_| {
            sink_count += 1;
            true
        });
        // 必须 Err（transport 类——折叠器遇 chunk 中段 EOF）且不得伪造成功。
        assert!(outcome.is_err(), "midstream death must surface as error");
        let _ = sink_count; // partial delta 数量不约束——取决于截断点落位
    }

    #[test]
    fn non_sse_json_fallback_replays() {
        let cassette_src = serde_json::to_string(&json!({
            "version": "hexagon.r2-cassette/v1",
            "protocol": "openai",
            "sse": false,
            "json_body": {"choices":[{"message":{"content":"hi"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1}},
        }))
        .unwrap();
        let cassette = Cassette::parse(&cassette_src).unwrap();
        let server = CassetteServer::start(vec![cassette]).unwrap();
        let p = provider(ProviderKind::OpenAi, &server.base_url);
        let resp = p
            .stream(&text_request(), &mut |_| true)
            .expect("json fallback must succeed");
        assert!(matches!(&resp.content[0], ContentBlock::Text { text, .. } if text == "hi"));
    }

    #[test]
    fn fingerprint_is_stable_and_sensitive() {
        let a = Cassette::parse(&anthropic_text_cassette()).unwrap();
        let a2 = Cassette::parse(&anthropic_text_cassette()).unwrap();
        assert_eq!(
            a.fingerprint(),
            a2.fingerprint(),
            "same cassette same fingerprint"
        );
        assert!(a.fingerprint().starts_with("wire-v1:"));
        // 改一个 delta 字节 → 指纹必须变（cassette 与 wire 行为绑定）。
        let drifted = anthropic_text_cassette().replace("你好", "你好!");
        let b = Cassette::parse(&drifted).unwrap();
        assert_ne!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn wrong_version_rejected() {
        let bad = anthropic_text_cassette().replace("v1", "v0");
        assert!(Cassette::parse(&bad).is_err());
    }
}
