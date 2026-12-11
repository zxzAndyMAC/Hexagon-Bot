//! canonical JSON 与 digest 规则（R1-SPEC §4.2/§4.3）——内核一切哈希输入的
//! 唯一序列化面。禁止调用方自己 `format!`/`to_string` 后 hash（spec 原文）。
//!
//! canonical 形态：UTF-8、无 BOM、无 insignificant whitespace；object key
//! 递归按 UTF-8 byte order 排序；array 保持顺序；浮点只接受 finite number。
//! 本 crate 的 serde_json 未启用 preserve_order（Cargo.lock 无 indexmap 依赖），
//! `serde_json::Map` 由 BTreeMap 承载——序列化输出天然 key 有序；Rust 字符串
//! 序按字节比较，恰等于 UTF-8 byte order。本模块仍显式递归重建排序，不依赖
//! 依赖图偶然性——若未来有人开 preserve_order，canonical 输出不变。

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
pub enum CanonError {
    #[error("non-finite float cannot enter canonical form")]
    NonFiniteFloat,
}

/// 递归重建：object key 按 UTF-8 字节序排列；非有限浮点拒绝。
/// array 序不动（序即语义）。
pub fn canonicalize(value: &Value) -> Result<Value, CanonError> {
    Ok(match value {
        Value::Object(map) => {
            let mut out = Map::new();
            // BTreeMap iteration 已是字节序；显式收集排序钉死语义。
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            for k in keys {
                out.insert(k.clone(), canonicalize(&map[k])?);
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(canonicalize).collect::<Result<_, _>>()?)
        }
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                if !f.is_finite() {
                    return Err(CanonError::NonFiniteFloat);
                }
            }
            value.clone()
        }
        _ => value.clone(),
    })
}

/// canonical JSON bytes：compact serializer 无 insignificant whitespace。
pub fn canonical_bytes(value: &Value) -> Result<Vec<u8>, CanonError> {
    let canon = canonicalize(value)?;
    // serde_json::to_vec 是 compact 形态（无空格无换行），key 序由上面
    // 重建保证。序列化 serde_json::Value 不经过调用方自定义格式面。
    Ok(serde_json::to_vec(&canon).expect("serde_json value serialization is infallible"))
}

pub fn canonical_string(value: &Value) -> Result<String, CanonError> {
    Ok(String::from_utf8(canonical_bytes(value)?).expect("json is utf-8"))
}

/// lowercase hex SHA-256（spec §4.2 统一形态）。
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// 对 canonical JSON bytes 取 digest。
pub fn digest_canon(value: &Value) -> Result<String, CanonError> {
    Ok(sha256_hex(&canonical_bytes(value)?))
}

/// 内核 ID 派生（spec §4.3）：输入必须是 canonical array bytes
/// `["hexagon.kernel-id/v1", a, b, ...]`；禁止字符串直接拼接。
/// 返回完整 64 hex；前缀与截取由 [`kernel_id`] 统一完成。
pub fn kernel_digest(parts: &[Value]) -> String {
    let mut arr = Vec::with_capacity(parts.len() + 1);
    arr.push(Value::String("hexagon.kernel-id/v1".into()));
    arr.extend(parts.iter().cloned());
    // 输入都是调用方已 canonicalize 的语义原子（string/number），
    // array 本身无浮点风险面；canonicalize 仍走一遍防御。
    digest_canon(&Value::Array(arr)).expect("kernel id parts must be canonicalizable")
}

/// `prefix` + sha256(parts...) 前 `hex_len` hex（从 lowercase hex 开头截，spec §4.3）。
pub fn kernel_id(prefix: &str, parts: &[Value], hex_len: usize) -> String {
    let hex = kernel_digest(parts);
    format!("{}{}", prefix, &hex[..hex_len])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_sort_by_byte_order_recursively() {
        let v = json!({"b":1,"a":{"z":2,"y":3},"aa":[4]});
        assert_eq!(
            canonical_string(&v).unwrap(),
            r#"{"a":{"y":3,"z":2},"aa":[4],"b":1}"#
        );
    }

    #[test]
    fn no_insignificant_whitespace() {
        let v: Value = serde_json::from_str("{ \"a\" : 1, \"b\" : [ 2, 3 ] }").unwrap();
        assert_eq!(canonical_string(&v).unwrap(), r#"{"a":1,"b":[2,3]}"#);
    }

    #[test]
    fn digest_is_lowercase_hex_and_stable() {
        let v = json!({"k":"v"});
        let d = digest_canon(&v).unwrap();
        assert_eq!(d.len(), 64);
        assert!(d
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_eq!(d, digest_canon(&v).unwrap());
    }

    #[test]
    fn kernel_id_truncates_from_front() {
        let id = kernel_id("cmd_", &[Value::String("p".into())], 32);
        assert!(id.starts_with("cmd_"));
        assert_eq!(id.len(), 4 + 32);
        // byte-boundary ambiguity: 拼接串不得撞 digest 语义——同一 prefix
        // 不同 parts 必不同。
        let other = kernel_id("cmd_", &[Value::String("q".into())], 32);
        assert_ne!(id, other);
    }

    #[test]
    fn fixture_constants_sha_match_spec() {
        // spec §2.1 表：seed/tail/write 的字节 sha 是验收常量，派生纪律的
        // 试金石——canon/sha 实现错这里先红。
        assert_eq!(
            sha256_hex(b"seed-v1\n"),
            "3f4425820c31534490af18d495cc2c7b3ba8ff53f911ced03675729304499835"
        );
        assert_eq!(
            sha256_hex(b"tail-canary-v1\n"),
            "f85acd58d7ae7fd88f9d87756f41637bdd2434072f5ff83d646ca95c1b727713"
        );
        assert_eq!(
            sha256_hex(b"fixture-write-v1\n"),
            "87bec775b4e7ac0d92529df7de2d14270d9124c8eb9c85cec8ce51ad986c4dfc"
        );
    }
}
