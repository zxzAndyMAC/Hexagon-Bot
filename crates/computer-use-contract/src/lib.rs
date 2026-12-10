//! MCP server contract for Computer Use. The executable supplies only NoRuntime.
pub mod client;
pub mod frame;
pub mod lifecycle;
mod server;

pub use server::{
    serve, serve_facade, serve_facade_frames, Accepted, RequestReader, Signal, MAX_REQUEST_IDS,
    MCP_VERSION,
};

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::sync::LazyLock;

pub static TOOL: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../schema/computer.v1.json")).expect("checked-in v1 tool")
});
static INPUT: LazyLock<jsonschema::Validator> =
    LazyLock::new(|| jsonschema::validator_for(&TOOL["inputSchema"]).expect("v1 input schema"));
static OUTPUT: LazyLock<jsonschema::Validator> =
    LazyLock::new(|| jsonschema::validator_for(&TOOL["outputSchema"]).expect("v1 output schema"));

/// Receives schema-checked arguments. Any runtime must bind authority to this
/// connection independently of public references in the arguments (ADR 0101).
pub trait Computer {
    fn call(&mut self, arguments: &Value) -> Reply;
}

pub struct Reply {
    pub metadata: Value,
    pub png: Option<Vec<u8>>,
}

pub struct NoRuntime;

impl Computer for NoRuntime {
    fn call(&mut self, arguments: &Value) -> Reply {
        // ADR 0101: false rejection costs a host interaction; false acceptance
        // creates an unreviewed side effect. No ID, environment, or argument
        // can supply a controller, worker, or trusted approval host here.
        Reply {
            metadata: json!({
                "protocol_version": 1, "session_id": arguments["session_id"],
                "status": "failed", "dispatch": "not_executed", "error_code": "unsupported",
                "outcome_unknown": false, "next_step": "none"
            }),
            png: None,
        }
    }
}

// C01: cap compressed and decoded data before reading pixels. A signature
// alone also matches a truncated payload, which is not an observation.
fn valid_image(bytes: &[u8], target: &Value) -> bool {
    if bytes.len() > 1024 * 1024 {
        return false;
    }
    let decoder = png::Decoder::new_with_limits(
        std::io::Cursor::new(bytes),
        png::Limits {
            bytes: 4 * 1024 * 1024,
        },
    );
    let Ok(mut reader) = decoder.read_info() else {
        return false;
    };
    let info = reader.info();
    if info.animation_control.is_some()
        || target["width"] != info.width
        || target["height"] != info.height
        || reader
            .output_buffer_size()
            .is_none_or(|size| size > 16 * 1024 * 1024)
    {
        return false;
    }
    loop {
        match reader.next_row() {
            Ok(Some(_)) => continue,
            Ok(None) => return reader.finish().is_ok(),
            Err(_) => return false,
        }
    }
}

fn valid_reply(reply: &Reply, args: &Value) -> bool {
    let session = &args["session_id"];
    let completed = reply.metadata["status"] == "completed";
    // C01 independent review: a successful screenshot without pixels or a
    // reference for the next mutation stranded the client at the public seam.
    let screenshot = completed && args["action"]["type"] == "screenshot";
    OUTPUT.is_valid(&reply.metadata)
        && reply.metadata["session_id"] == *session
        && (!screenshot || reply.png.is_some())
        && reply.png.as_ref().is_none_or(|png| {
            completed
                && reply.metadata.get("observation_id").is_some()
                && reply.metadata.get("target_generation").is_some()
                && valid_image(png, &reply.metadata["target"])
        })
}

fn tool_result(reply: Reply, args: &Value) -> Value {
    let session = &args["session_id"];
    let valid = valid_reply(&reply, args);
    // C01: after a handler runs, a broken receipt cannot certify non-dispatch.
    // Drop the untrusted payload; preserve uncertainty and require observation.
    let metadata = if valid {
        reply.metadata
    } else {
        json!({"protocol_version":1,"session_id":session,"status":"unknown",
               "dispatch":"possibly_dispatched","error_code":"outcome_unknown","outcome_unknown":true,
               "next_step":"reobserve"})
    };
    let mut content = vec![json!({"type":"text","text":metadata.to_string()})];
    if valid {
        if let Some(image) = reply.png {
            content
                .push(json!({"type":"image","mimeType":"image/png","data":STANDARD.encode(image)}));
        }
    }
    let is_error = matches!(
        metadata["status"].as_str(),
        Some("failed" | "unknown" | "cancelled")
    );
    json!({"isError":is_error,"structuredContent":metadata,"content":content})
}

/// Maximum RGBA allocation accepted from one selected target. The caller can
/// reject the dimensions before asking an adapter to allocate the plane.
pub fn observation_rgba_len(width: u32, height: u32) -> Option<usize> {
    if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) {
        return None;
    }
    let bytes = u64::from(width) * u64::from(height) * 4;
    (bytes <= 16 * 1024 * 1024).then_some(bytes as usize)
}

/// Encode only the bounded RGBA plane of one observation. Source file metadata,
/// paths and trailing bytes cannot enter the MCP image block (C05).
pub fn observation_png(width: u32, height: u32, pixels: &[u8]) -> Option<Vec<u8>> {
    use std::io::{self, Write};
    struct Limited(Vec<u8>);
    impl Write for Limited {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > 1024 * 1024 - self.0.len() {
                return Err(io::Error::other("image limit"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    if observation_rgba_len(width, height) != Some(pixels.len()) {
        return None;
    }
    let mut out = Limited(Vec::new());
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(pixels).ok()?;
    writer.finish().ok()?;
    Some(out.0)
}
