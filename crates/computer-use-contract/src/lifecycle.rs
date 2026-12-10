//! C05 companion catalog v1. It cannot register arbitrary tools or owner commands.
use crate::{Computer, TOOL};
use serde_json::{json, Value};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Start,
    Status,
    Pause,
    Resume,
    Takeover,
    Cancel,
    End,
    Approval,
    Revoke,
}

pub trait Lifecycle: Computer {
    fn disconnected(&mut self) {}
    fn lifecycle(&mut self, tool: Tool, arguments: &Value) -> Value;
}

pub(crate) struct Entry {
    pub(crate) tool: Tool,
    descriptor: Value,
    validator: jsonschema::Validator,
}
const TOOLS: &[(Tool, &str, &str)] = &[
    (
        Tool::Start,
        "computer_session_start",
        "Start the session selected by the local host.",
    ),
    (
        Tool::Status,
        "computer_session_status",
        "Query the bound session and poll its current operation.",
    ),
    (
        Tool::Pause,
        "computer_session_pause",
        "Pause this controller and stop its pending work.",
    ),
    (
        Tool::Resume,
        "computer_session_resume",
        "Request a fresh binding after this controller's own pause.",
    ),
    (
        Tool::Takeover,
        "computer_session_takeover",
        "Human takeover requires the authenticated private host.",
    ),
    (
        Tool::Cancel,
        "computer_session_cancel",
        "Cancel this connection's current operation.",
    ),
    (
        Tool::End,
        "computer_session_end",
        "End this session and drain its pending operation.",
    ),
    (
        Tool::Approval,
        "computer_app_approval",
        "Request a decision or query a pending decision.",
    ),
    (
        Tool::Revoke,
        "computer_app_revoke",
        "Revoke this binding's application authorization.",
    ),
];
static OUTPUT: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../schema/lifecycle-result.v1.json")).expect("lifecycle v1")
});
static OUTPUT_VALIDATOR: LazyLock<jsonschema::Validator> =
    LazyLock::new(|| jsonschema::validator_for(&OUTPUT).expect("lifecycle output"));
static CATALOG: LazyLock<Vec<Entry>> =
    LazyLock::new(|| {
        TOOLS.iter().map(|&(tool, name, description)| {
        let mut input = json!({
            "type":"object", "properties":{"protocol_version":{"const":1}},
            "required":["protocol_version"], "additionalProperties":false
        });
        if tool != Tool::Start {
            input["properties"]["session_id"] = TOOL["inputSchema"]["$defs"]["id"].clone();
            input["required"] = json!(["protocol_version","session_id"]);
        }
        if tool == Tool::Approval {
            let mut request = TOOL["inputSchema"].clone();
            let envelope = request.as_object_mut().expect("C01 input object");
            input["$defs"] = envelope.remove("$defs").expect("C01 definitions");
            envelope.remove("$schema");
            input["properties"]["request"] = request;
            input["properties"]["approval_id"] = json!({"$ref":"#/$defs/id"});
            input["oneOf"] = json!([{"required":["request"]},{"required":["approval_id"]}]);
        }
        let validator = jsonschema::validator_for(&input).expect("lifecycle input");
        let descriptor = json!({
            "name":name, "description":description, "inputSchema":input, "outputSchema":*OUTPUT
        });
        Entry { tool, descriptor, validator }
    }).collect()
    });

pub(crate) fn list() -> Value {
    let tools: Vec<_> = std::iter::once(TOOL.clone())
        .chain(CATALOG.iter().map(|entry| entry.descriptor.clone()))
        .collect();
    json!({"tools":tools})
}
pub(crate) fn validate(name: &str, args: &Value) -> Result<&'static Entry, (i32, &'static str)> {
    let entry = CATALOG
        .iter()
        .find(|entry| entry.descriptor["name"] == name)
        .ok_or((-32602, "Unknown tool"))?;
    if !entry.validator.is_valid(args)
        || args
            .get("request")
            .is_some_and(|r| r["session_id"] != args["session_id"])
    {
        return Err((-32602, "Invalid params"));
    }
    Ok(entry)
}
pub(crate) fn call(
    handler: &mut impl Lifecycle,
    name: &str,
    args: &Value,
) -> Result<Value, (i32, &'static str)> {
    let entry = validate(name, args)?;
    let data = handler.lifecycle(entry.tool, args);
    if !OUTPUT_VALIDATOR.is_valid(&data) {
        return Err((-32603, "Invalid lifecycle receipt"));
    }
    Ok(
        json!({"structuredContent":data,"isError":matches!(data["status"].as_str(),Some("failed"|"unknown"|"cancelled")),"content":[{"type":"text","text":data.to_string()}]}),
    )
}
