use crate::lifecycle::{self, Lifecycle};
use crate::{frame, tool_result, Computer, INPUT, TOOL};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{self, BufRead, Write};

pub const MCP_VERSION: &str = "2025-11-25";
pub const MAX_REQUEST_IDS: usize = 4096;

#[derive(PartialEq)]
enum Phase {
    New,
    Negotiated,
    Ready,
}

fn error(id: &Value, code: i32, message: &'static str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn valid_id(id: &Value) -> bool {
    id.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 128)
        || id
            .as_i64()
            .is_some_and(|n| n.unsigned_abs() <= 9_007_199_254_740_991)
}

type RpcError = (i32, &'static str);
trait Tools {
    fn list(&self) -> Value;
    fn call(&mut self, params: &Value) -> Result<Value, RpcError>;
}
fn computer_call(computer: &mut impl Computer, args: &Value) -> Result<Value, RpcError> {
    if args["protocol_version"].as_f64() != Some(1.0) {
        return Err((-32602, "Unsupported computer protocol version"));
    }
    if !INPUT.is_valid(args) {
        return Err((-32602, "Invalid params"));
    }
    Ok(tool_result(computer.call(args), args))
}
struct Contract<C>(C);
impl<C: Computer> Tools for Contract<C> {
    fn list(&self) -> Value {
        json!({"tools":[*TOOL]})
    }
    fn call(&mut self, params: &Value) -> Result<Value, RpcError> {
        if params["name"] != "computer" {
            return Err((-32602, "Unknown tool"));
        }
        computer_call(&mut self.0, &params["arguments"])
    }
}
struct Bound<'a, F>(&'a mut F);
impl<F: Lifecycle> Tools for Bound<'_, F> {
    fn list(&self) -> Value {
        lifecycle::list()
    }
    fn call(&mut self, params: &Value) -> Result<Value, RpcError> {
        if params
            .as_object()
            .is_none_or(|o| o.keys().any(|k| k != "name" && k != "arguments"))
        {
            return Err((-32602, "Invalid params"));
        }
        let args = &params["arguments"];
        let name = params["name"]
            .as_str()
            .ok_or((-32602, "Invalid tool name"))?;
        if name == "computer" {
            return computer_call(self.0, args);
        }
        lifecycle::call(self.0, name, args)
    }
}
enum Incoming {
    Reply(Value),
    Last(Value),
    Call { id: Value, params: Value },
    List { id: Value },
    Cancel(Value),
}

/// A complete frame admitted once by the connection's bounded ID ledger.
/// The runtime may fence a validated stop while the preceding ABI call returns.
pub struct Accepted(Incoming);

#[derive(Clone, Copy)]
pub enum Signal<'a> {
    Request { id: &'a Value, session: &'a Value },
    CancelRequest(&'a Value),
    StopSession(&'a Value),
}
impl Accepted {
    pub fn signal(&self) -> Option<Signal<'_>> {
        match &self.0 {
            Incoming::Cancel(id) => Some(Signal::CancelRequest(id)),
            Incoming::Call { id, params } => {
                let name = params["name"].as_str()?;
                let args = &params["arguments"];
                if params
                    .as_object()?
                    .keys()
                    .any(|k| k != "name" && k != "arguments")
                {
                    return None;
                }
                if name == "computer" && INPUT.is_valid(args) {
                    return Some(Signal::Request {
                        id,
                        session: &args["session_id"],
                    });
                }
                match lifecycle::validate(name, args).ok()?.tool {
                    lifecycle::Tool::Status => Some(Signal::Request {
                        id,
                        session: &args["session_id"],
                    }),
                    lifecycle::Tool::Cancel
                    | lifecycle::Tool::Pause
                    | lifecycle::Tool::End
                    | lifecycle::Tool::Revoke => Some(Signal::StopSession(&args["session_id"])),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}
pub struct RequestReader<R> {
    input: R,
    phase: Phase,
    ids: HashSet<Value>,
    name: &'static str,
    finished: bool,
}
impl<R: BufRead> RequestReader<R> {
    pub fn facade(input: R) -> Self {
        Self::new(input, "hexagon-computer-use-mcp")
    }
    fn new(input: R, name: &'static str) -> Self {
        Self {
            input,
            phase: Phase::New,
            ids: HashSet::new(),
            name,
            finished: false,
        }
    }
    pub fn receive(&mut self) -> io::Result<Option<Accepted>> {
        while !self.finished {
            let Some(bytes) = frame::read_frame(&mut self.input, frame::REQUEST_BYTES)? else {
                break;
            };
            let Ok(message) = serde_json::from_slice::<Value>(&bytes) else {
                return Ok(Some(Accepted(Incoming::Reply(error(
                    &Value::Null,
                    -32700,
                    "Parse error",
                )))));
            };
            if let Some(incoming) = self.admit(message) {
                return Ok(Some(Accepted(incoming)));
            }
        }
        Ok(None)
    }
    fn admit(&mut self, mut message: Value) -> Option<Incoming> {
        let id = &message["id"];
        let method = message["method"].as_str();
        let params = &message["params"];
        if message["jsonrpc"] != "2.0"
            || method.is_none()
            || message.get("result").is_some()
            || message.get("error").is_some()
            || message.get("params").is_some_and(|p| !p.is_object())
        {
            return Some(Incoming::Reply(error(
                &Value::Null,
                -32600,
                "Invalid Request",
            )));
        }
        let method = method?;
        if message.get("id").is_none() {
            if method == "notifications/initialized" && self.phase == Phase::Negotiated {
                self.phase = Phase::Ready;
            }
            if method == "notifications/cancelled"
                && self.phase == Phase::Ready
                && message
                    .as_object()?
                    .keys()
                    .all(|k| matches!(k.as_str(), "jsonrpc" | "method" | "params"))
                && params
                    .as_object()?
                    .keys()
                    .all(|k| matches!(k.as_str(), "requestId" | "reason"))
                && params.get("reason").is_none_or(Value::is_string)
                && valid_id(&params["requestId"])
            {
                return Some(Incoming::Cancel(params["requestId"].clone()));
            }
            return None;
        }
        if !valid_id(id) {
            return Some(Incoming::Reply(error(
                &Value::Null,
                -32600,
                "Invalid request ID",
            )));
        }
        if self.ids.contains(id) {
            return Some(Incoming::Reply(error(id, -32600, "Duplicate request ID")));
        }
        if self.ids.len() == MAX_REQUEST_IDS {
            // C01: evicting earlier IDs would make an old mutation replayable.
            self.finished = true;
            return Some(Incoming::Last(error(id, -32000, "Request ID limit")));
        }
        self.ids.insert(id.clone());
        let reply = match method {
            "ping" => json!({"jsonrpc":"2.0","id":id,"result":{}}),
            "initialize" if self.phase == Phase::New => {
                if params["protocolVersion"].as_str().is_none_or(str::is_empty)
                    || !params["capabilities"].is_object()
                    || !params["clientInfo"]["name"].is_string()
                    || !params["clientInfo"]["version"].is_string()
                {
                    error(id, -32602, "Invalid params")
                } else {
                    self.phase = Phase::Negotiated;
                    json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":MCP_VERSION,"capabilities":{"tools":{}},
                        "serverInfo":{"name":self.name,"version":env!("CARGO_PKG_VERSION")}}})
                }
            }
            "initialize" => error(id, -32600, "Already initialized"),
            _ if self.phase != Phase::Ready => error(id, -32002, "Initialization incomplete"),
            "tools/list" if params.get("cursor").is_some() => error(id, -32602, "Invalid params"),
            "tools/list" => return Some(Incoming::List { id: id.clone() }),
            "tools/call" => {
                return Some(Incoming::Call {
                    id: id.clone(),
                    params: message["params"].take(),
                })
            }
            _ => error(id, -32601, "Method not found"),
        };
        Some(Incoming::Reply(reply))
    }
}

/// Run exactly one serial connection. EOF releases its ID set and handler.
pub fn serve(input: impl BufRead, output: impl Write, computer: impl Computer) -> io::Result<()> {
    let tools = Contract(computer);
    let mut reader = RequestReader::new(input, "hexagon-computer-use-contract");
    run(|| reader.receive(), output, tools)
}

pub fn serve_facade(
    input: impl BufRead,
    output: impl Write,
    handler: &mut impl Lifecycle,
) -> io::Result<()> {
    let mut reader = RequestReader::facade(input);
    serve_facade_frames(|| reader.receive(), output, handler)
}
/// The reader can fence a cancellation while a bounded ABI call is returning.
/// This single consumer serializes all tool calls and responses.
pub fn serve_facade_frames(
    read: impl FnMut() -> io::Result<Option<Accepted>>,
    output: impl Write,
    handler: &mut impl Lifecycle,
) -> io::Result<()> {
    let result = run(read, output, Bound(handler));
    handler.disconnected();
    result
}
fn run(
    mut read: impl FnMut() -> io::Result<Option<Accepted>>,
    mut output: impl Write,
    mut tools: impl Tools,
) -> io::Result<()> {
    loop {
        let frame = match read() {
            Ok(Some(frame)) => frame,
            Ok(None) => return Ok(()),
            Err(e) => {
                if e.kind() == io::ErrorKind::InvalidData {
                    frame::write_frame(
                        &mut output,
                        &error(&Value::Null, -32700, "Invalid frame"),
                        frame::RESPONSE_BYTES,
                    )?;
                }
                return Err(e);
            }
        };
        let response = match frame.0 {
            Incoming::Cancel(_) => continue,
            Incoming::Reply(response) => response,
            Incoming::Last(response) => {
                return frame::write_frame(&mut output, &response, frame::RESPONSE_BYTES)
            }
            Incoming::List { id } => json!({"jsonrpc":"2.0","id":id,"result":tools.list()}),
            Incoming::Call { id, params } => match tools.call(&params) {
                Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
                Err((code, msg)) => error(&id, code, msg),
            },
        };
        frame::write_frame(&mut output, &response, frame::RESPONSE_BYTES)?;
    }
}
