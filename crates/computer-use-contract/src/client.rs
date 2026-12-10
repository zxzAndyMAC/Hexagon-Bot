//! Serial protocol client for contract tests and C05. The caller owns the
//! child process, pipe lifetime and deadline. A lost response is never retried.
use crate::{frame, MCP_VERSION};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

#[derive(Debug)]
struct RpcError(i64);

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RPC error {}", self.0)
    }
}
impl std::error::Error for RpcError {}

pub struct Client<R, W> {
    input: R,
    output: W,
    next_id: u64,
    broken: bool,
}

impl<R: BufRead, W: Write> Client<R, W> {
    pub fn connect(input: R, output: W) -> io::Result<Self> {
        let mut client = Self {
            input,
            output,
            next_id: 1,
            broken: false,
        };
        let init = client.request(
            "initialize",
            json!({
                "protocolVersion":MCP_VERSION,"capabilities":{},
                "clientInfo":{"name":"hexagon-contract-client","version":"1"}
            }),
        )?;
        if init["protocolVersion"] != MCP_VERSION
            || !init["capabilities"]["tools"].is_object()
            || !init["serverInfo"]["name"].is_string()
            || !init["serverInfo"]["version"].is_string()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Incompatible handshake",
            ));
        }
        let ready = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
        frame::write_frame(&mut client.output, &ready, frame::REQUEST_BYTES)?;
        Ok(client)
    }

    pub fn request(&mut self, method: &str, params: Value) -> io::Result<Value> {
        if self.broken {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Connection closed",
            ));
        }
        self.broken = true;
        let id = self.next_id;
        self.next_id += 1;
        frame::write_frame(
            &mut self.output,
            &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            frame::REQUEST_BYTES,
        )?;
        let bytes = frame::read_frame(&mut self.input, frame::RESPONSE_BYTES)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "Response missing"))?;
        let reply: Value = serde_json::from_slice(&bytes)?;
        if reply["jsonrpc"] != "2.0" || reply["id"] != id || reply.get("method").is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unexpected response",
            ));
        }
        match (reply.get("result"), reply.get("error")) {
            (Some(result), None) if result.is_object() => {
                self.broken = false;
                Ok(result.clone())
            }
            (None, Some(error)) if error["code"].is_i64() && error["message"].is_string() => {
                self.broken = false;
                Err(io::Error::other(RpcError(error["code"].as_i64().unwrap())))
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Malformed response",
            )),
        }
    }
}

// C05: an object-shaped but mismatched result cannot confirm a mutation.
fn check_result(result: &Value, args: &Value) -> bool {
    use base64::{engine::general_purpose::STANDARD, Engine};
    if result.as_object().is_none_or(|map| {
        map.keys()
            .any(|k| !matches!(k.as_str(), "content" | "structuredContent" | "isError"))
    }) {
        return false;
    }
    let meta = &result["structuredContent"];
    let Some(blocks) = result["content"].as_array() else {
        return false;
    };
    let (text, png) = match blocks.as_slice() {
        [text] => (text, None),
        [text, image]
            if args["action"]["type"] == "screenshot"
                && image["type"] == "image"
                && image["mimeType"] == "image/png"
                && image.as_object().is_some_and(|map| map.len() == 3) =>
        {
            let Some(bytes) = image["data"].as_str().and_then(|s| STANDARD.decode(s).ok()) else {
                return false;
            };
            (text, Some(bytes))
        }
        _ => return false,
    };
    text.as_object().is_some_and(|map| map.len() == 2)
        && text["type"] == "text"
        && text["text"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .as_ref()
            == Some(meta)
        && result["isError"].as_bool()
            == Some(matches!(
                meta["status"].as_str(),
                Some("failed" | "unknown" | "cancelled")
            ))
        && crate::valid_reply(
            &crate::Reply {
                metadata: meta.clone(),
                png,
            },
            args,
        )
}

impl<R: BufRead, W: Write> Client<R, W> {
    /// A missing or uncorrelated reply after a mutation may hide dispatch.
    /// Surface that uncertainty through the frozen result and keep the pipe broken.
    pub fn computer(&mut self, arguments: Value) -> io::Result<Value> {
        if self.broken {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if !crate::INPUT.is_valid(&arguments) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mutation = !matches!(
            arguments["action"]["type"].as_str(),
            Some("wait" | "screenshot")
        );
        let response = self
            .request(
                "tools/call",
                json!({"name":"computer","arguments":arguments}),
            )
            .and_then(|result| {
                if check_result(&result, &arguments) {
                    Ok(result)
                } else {
                    self.broken = true;
                    Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Malformed computer result",
                    ))
                }
            });
        // C01 rejects these envelope, handshake, quota and parameter errors
        // before calling the handler. An internal or unfamiliar peer error
        // can arrive after dispatch and cannot authorize a retry.
        if mutation
            && response.as_ref().is_err_and(|e| {
                e.get_ref()
                    .and_then(|v| v.downcast_ref::<RpcError>())
                    .is_some_and(|rpc| {
                        !matches!(rpc.0, -32700 | -32600 | -32601 | -32602 | -32002 | -32000)
                    })
            })
        {
            self.broken = true;
        }
        match response {
            Err(_) if mutation && self.broken => {
                let reply = crate::Reply {
                    metadata: json!({"protocol_version":1,"session_id":arguments["session_id"],
                    "status":"unknown","dispatch":"possibly_dispatched","outcome_unknown":true,"error_code":"outcome_unknown","next_step":"reobserve"}),
                    png: None,
                };
                Ok(crate::tool_result(reply, &arguments))
            }
            other => other,
        }
    }
}

impl<R, W> Client<R, W> {
    /// Return the original streams, for an explicit half-close or a pipelined
    /// caller that takes over JSON-RPC ID management.
    pub fn into_parts(self) -> (R, W) {
        (self.input, self.output)
    }
}
