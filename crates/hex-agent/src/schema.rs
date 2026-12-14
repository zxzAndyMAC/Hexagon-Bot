//! Deliberately small, fail-closed JSON Schema subset for host catalog tools.
//! The host still enforces business constraints and issues a one-use permit.
use serde_json::Value;

pub(super) fn valid(schema: &Value, value: &Value) -> bool {
    let Some(fields) = schema.as_object() else {
        return false;
    };
    fields.iter().all(|(k, v)| match k.as_str() {
        "description" | "title" => v.is_string(),
        "enum" => v.as_array().is_some_and(|xs| xs.contains(value)),
        "const" => value == v,
        "type" => match v.as_str() {
            Some("object") => value.is_object(),
            Some("array") => value.is_array(),
            Some("integer") => value.is_i64() || value.is_u64(),
            Some("number") => value.is_number(),
            Some("boolean") => value.is_boolean(),
            Some("string") => value.is_string(),
            Some("null") => value.is_null(),
            _ => false,
        },
        "properties" => v.as_object().is_some_and(|props| {
            props
                .iter()
                .all(|(name, s)| value.get(name).is_none_or(|x| valid(s, x)))
        }),
        "required" => v.as_array().is_some_and(|names| {
            names
                .iter()
                .all(|n| n.as_str().is_some_and(|k| value.get(k).is_some()))
        }),
        "additionalProperties" => {
            v == true
                || (v == false
                    && value.as_object().is_some_and(|obj| {
                        obj.keys()
                            .all(|name| schema["properties"].get(name).is_some())
                    }))
        }
        "items" => value
            .as_array()
            .is_some_and(|items| items.iter().all(|item| valid(v, item))),
        _ => false,
    })
}
