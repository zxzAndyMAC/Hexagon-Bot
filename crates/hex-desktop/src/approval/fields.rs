//! Serde omits valid `null` and `[]` fields via `skip_serializing_if`.
//! Exact Known-Field Sentinel Probe (`INV-D83-01`): verify every omitted
//! `null`/`[]` key directly against `T` instead of maintaining a manual allowlist.
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

const MAX_OMITTED_PROBES: usize = 32;

#[derive(Clone, Copy)]
enum PathStep<'a> {
    Key(&'a str),
    Index(usize),
}

pub(super) fn valid<T: DeserializeOwned + Serialize>(input: &Value, typed: &Value) -> bool {
    let Some(op) = typed.pointer("/frame/command/op").and_then(Value::as_str) else {
        return false;
    };
    let mut path = Vec::new();
    let mut probes = 0usize;
    compare::<T>(input, input, typed, op, &mut path, &mut probes)
}

fn is_avatar_crop_coord(op: &str, path: &[PathStep<'_>]) -> bool {
    op == "upload_avatar"
        && matches!(
            path,
            [
                PathStep::Key("frame"),
                PathStep::Key("command"),
                PathStep::Key("crop"),
                PathStep::Key("x" | "y" | "size"),
            ]
        )
}

fn navigate<'a>(mut value: &'a Value, path: &[PathStep<'_>]) -> Option<&'a Value> {
    for step in path {
        value = match *step {
            PathStep::Key(k) => value.get(k)?,
            PathStep::Index(i) => value.get(i)?,
        };
    }
    Some(value)
}

fn navigate_mut<'a>(mut value: &'a mut Value, path: &[PathStep<'_>]) -> Option<&'a mut Value> {
    for step in path {
        value = match *step {
            PathStep::Key(k) => value.get_mut(k)?,
            PathStep::Index(i) => value.get_mut(i)?,
        };
    }
    Some(value)
}

fn probe_known_omitted_field<T: DeserializeOwned + Serialize>(
    root_input: &Value,
    parent_path: &[PathStep<'_>],
    key: &str,
) -> bool {
    let mut probe_input = root_input.clone();
    let Some(target_obj) =
        navigate_mut(&mut probe_input, parent_path).and_then(Value::as_object_mut)
    else {
        return false;
    };
    target_obj.insert(key.to_owned(), Value::Array(vec![Value::Bool(true)]));
    match serde_json::from_value::<T>(probe_input) {
        // Serde silently ignores unknown keys regardless of their JSON value;
        // a deserialization failure proves `key` is a known field of `T`.
        Err(_) => true,
        Ok(probe_args) => {
            let Ok(probe_typed) = serde_json::to_value(&probe_args) else {
                return false;
            };
            navigate(&probe_typed, parent_path)
                .and_then(Value::as_object)
                .is_some_and(|obj| obj.contains_key(key))
        }
    }
}

fn compare<'a, T: DeserializeOwned + Serialize>(
    root_input: &Value,
    input: &'a Value,
    typed: &Value,
    op: &str,
    path: &mut Vec<PathStep<'a>>,
    probes: &mut usize,
) -> bool {
    match input {
        Value::Object(map) => {
            if !typed.is_object() {
                return false;
            }
            for (key, v) in map {
                if let Some(t) = typed.get(key) {
                    path.push(PathStep::Key(key.as_str()));
                    let ok = compare::<T>(root_input, v, t, op, path, probes);
                    path.pop();
                    if !ok {
                        return false;
                    }
                    continue;
                }
                if !(v.is_null() || v.as_array().is_some_and(Vec::is_empty)) {
                    return false;
                }
                *probes += 1;
                if *probes > MAX_OMITTED_PROBES {
                    return false;
                }
                if !probe_known_omitted_field::<T>(root_input, path, key.as_str()) {
                    return false;
                }
            }
            true
        }
        Value::Array(list) => typed.as_array().is_some_and(|out| {
            list.len() == out.len()
                && list.iter().zip(out).enumerate().all(|(idx, (i, t))| {
                    path.push(PathStep::Index(idx));
                    let ok = compare::<T>(root_input, i, t, op, path, probes);
                    path.pop();
                    ok
                })
        }),
        // JS has one numeric type. AvatarCrop alone stores these coordinates as f32.
        Value::Number(n) if is_avatar_crop_coord(op, path) => n
            .as_f64()
            .is_some_and(|x| typed.as_f64() == Some(f64::from(x as f32))),
        // Both signs fit i64 throughout the exact range. Check before rounding to f64.
        Value::Number(n) if typed.is_f64() && !n.is_f64() => n
            .as_i64()
            .is_some_and(|i| i.unsigned_abs() <= 1 << 53 && typed.as_f64() == Some(i as f64)),
        _ => input == typed,
    }
}
