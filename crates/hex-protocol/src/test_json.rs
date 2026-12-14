//! Compact RFC 8259 JSON serde Serializer & Deserializer for `hex-protocol` unit tests.
//!
//! Keeps `crates/hex-protocol/Cargo.toml` and root `Cargo.lock` untouched while verifying
//! real JSON wire serialization, deserialization (including internally-tagged enums), and
//! exact compact JSON byte budgets.

use core::fmt;
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::ser::{
    self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
    SerializeTupleStruct, SerializeTupleVariant,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonError(String);

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for JsonError {}

impl ser::Error for JsonError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

impl de::Error for JsonError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

pub fn to_string<T: Serialize>(value: &T) -> Result<String, JsonError> {
    let mut serializer = JsonSerializer { out: String::new() };
    value.serialize(&mut serializer)?;
    Ok(serializer.out)
}

pub fn from_str<T: for<'de> Deserialize<'de>>(input: &str) -> Result<T, JsonError> {
    let mut parser = Parser::new(input);
    let value = parser.parse_value()?;
    parser.skip_ws();
    if !parser.is_eof() {
        return Err(JsonError(format!(
            "trailing characters at byte {}",
            parser.pos
        )));
    }
    T::deserialize(ValueDeserializer(value))
}

struct JsonSerializer {
    out: String,
}

impl JsonSerializer {
    fn push_escaped_str(&mut self, value: &str) {
        self.out.push('"');
        for ch in value.chars() {
            match ch {
                '"' => self.out.push_str("\\\""),
                '\\' => self.out.push_str("\\\\"),
                '\x08' => self.out.push_str("\\b"),
                '\x0c' => self.out.push_str("\\f"),
                '\n' => self.out.push_str("\\n"),
                '\r' => self.out.push_str("\\r"),
                '\t' => self.out.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    let _ = fmt::Write::write_fmt(&mut self.out, format_args!("\\u{:04x}", c as u32));
                }
                c => self.out.push(c),
            }
        }
        self.out.push('"');
    }
}

impl<'a> ser::Serializer for &'a mut JsonSerializer {
    type Ok = ();
    type Error = JsonError;

    type SerializeSeq = SeqSer<'a>;
    type SerializeTuple = SeqSer<'a>;
    type SerializeTupleStruct = SeqSer<'a>;
    type SerializeTupleVariant = VariantSeqSer<'a>;
    type SerializeMap = MapSer<'a>;
    type SerializeStruct = MapSer<'a>;
    type SerializeStructVariant = VariantStructSer<'a>;

    fn serialize_bool(self, v: bool) -> Result<(), JsonError> {
        self.out.push_str(if v { "true" } else { "false" });
        Ok(())
    }

    fn serialize_i8(self, v: i8) -> Result<(), JsonError> {
        self.serialize_i64(i64::from(v))
    }

    fn serialize_i16(self, v: i16) -> Result<(), JsonError> {
        self.serialize_i64(i64::from(v))
    }

    fn serialize_i32(self, v: i32) -> Result<(), JsonError> {
        self.serialize_i64(i64::from(v))
    }

    fn serialize_i64(self, v: i64) -> Result<(), JsonError> {
        let _ = fmt::Write::write_fmt(&mut self.out, format_args!("{v}"));
        Ok(())
    }

    fn serialize_u8(self, v: u8) -> Result<(), JsonError> {
        self.serialize_u64(u64::from(v))
    }

    fn serialize_u16(self, v: u16) -> Result<(), JsonError> {
        self.serialize_u64(u64::from(v))
    }

    fn serialize_u32(self, v: u32) -> Result<(), JsonError> {
        self.serialize_u64(u64::from(v))
    }

    fn serialize_u64(self, v: u64) -> Result<(), JsonError> {
        let _ = fmt::Write::write_fmt(&mut self.out, format_args!("{v}"));
        Ok(())
    }

    fn serialize_f32(self, v: f32) -> Result<(), JsonError> {
        if !v.is_finite() {
            return Err(JsonError("non-finite f32 in JSON".to_owned()));
        }
        let _ = fmt::Write::write_fmt(&mut self.out, format_args!("{v}"));
        Ok(())
    }

    fn serialize_f64(self, v: f64) -> Result<(), JsonError> {
        if !v.is_finite() {
            return Err(JsonError("non-finite f64 in JSON".to_owned()));
        }
        let _ = fmt::Write::write_fmt(&mut self.out, format_args!("{v}"));
        Ok(())
    }

    fn serialize_char(self, v: char) -> Result<(), JsonError> {
        let mut buf = [0_u8; 4];
        self.push_escaped_str(v.encode_utf8(&mut buf));
        Ok(())
    }

    fn serialize_str(self, v: &str) -> Result<(), JsonError> {
        self.push_escaped_str(v);
        Ok(())
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<(), JsonError> {
        let mut seq = self.serialize_seq(Some(v.len()))?;
        for byte in v {
            SerializeSeq::serialize_element(&mut seq, byte)?;
        }
        SerializeSeq::end(seq)
    }

    fn serialize_none(self) -> Result<(), JsonError> {
        self.out.push_str("null");
        Ok(())
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<(), JsonError> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), JsonError> {
        self.out.push_str("null");
        Ok(())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<(), JsonError> {
        self.serialize_unit()
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<(), JsonError> {
        self.serialize_str(variant)
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<(), JsonError> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), JsonError> {
        self.out.push('{');
        self.push_escaped_str(variant);
        self.out.push(':');
        value.serialize(&mut *self)?;
        self.out.push('}');
        Ok(())
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, JsonError> {
        self.out.push('[');
        Ok(SeqSer {
            ser: self,
            first: true,
        })
    }

    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, JsonError> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct, JsonError> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, JsonError> {
        self.out.push('{');
        self.push_escaped_str(variant);
        self.out.push_str(":[");
        Ok(VariantSeqSer {
            ser: self,
            first: true,
        })
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, JsonError> {
        self.out.push('{');
        Ok(MapSer {
            ser: self,
            first: true,
        })
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, JsonError> {
        self.serialize_map(Some(len))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, JsonError> {
        self.out.push('{');
        self.push_escaped_str(variant);
        self.out.push_str(":{");
        Ok(VariantStructSer {
            ser: self,
            first: true,
        })
    }
}

struct SeqSer<'a> {
    ser: &'a mut JsonSerializer,
    first: bool,
}

impl SerializeSeq for SeqSer<'_> {
    type Ok = ();
    type Error = JsonError;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), JsonError> {
        if !self.first {
            self.ser.out.push(',');
        }
        self.first = false;
        value.serialize(&mut *self.ser)
    }

    fn end(self) -> Result<(), JsonError> {
        self.ser.out.push(']');
        Ok(())
    }
}

impl SerializeTuple for SeqSer<'_> {
    type Ok = ();
    type Error = JsonError;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), JsonError> {
        SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<(), JsonError> {
        SerializeSeq::end(self)
    }
}

impl SerializeTupleStruct for SeqSer<'_> {
    type Ok = ();
    type Error = JsonError;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), JsonError> {
        SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<(), JsonError> {
        SerializeSeq::end(self)
    }
}

struct VariantSeqSer<'a> {
    ser: &'a mut JsonSerializer,
    first: bool,
}

impl SerializeTupleVariant for VariantSeqSer<'_> {
    type Ok = ();
    type Error = JsonError;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), JsonError> {
        if !self.first {
            self.ser.out.push(',');
        }
        self.first = false;
        value.serialize(&mut *self.ser)
    }

    fn end(self) -> Result<(), JsonError> {
        self.ser.out.push_str("]}");
        Ok(())
    }
}

struct MapSer<'a> {
    ser: &'a mut JsonSerializer,
    first: bool,
}

impl SerializeMap for MapSer<'_> {
    type Ok = ();
    type Error = JsonError;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), JsonError> {
        if !self.first {
            self.ser.out.push(',');
        }
        self.first = false;
        key.serialize(&mut *self.ser)
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), JsonError> {
        self.ser.out.push(':');
        value.serialize(&mut *self.ser)
    }

    fn end(self) -> Result<(), JsonError> {
        self.ser.out.push('}');
        Ok(())
    }
}

impl SerializeStruct for MapSer<'_> {
    type Ok = ();
    type Error = JsonError;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), JsonError> {
        if !self.first {
            self.ser.out.push(',');
        }
        self.first = false;
        self.ser.push_escaped_str(key);
        self.ser.out.push(':');
        value.serialize(&mut *self.ser)
    }

    fn end(self) -> Result<(), JsonError> {
        self.ser.out.push('}');
        Ok(())
    }
}

struct VariantStructSer<'a> {
    ser: &'a mut JsonSerializer,
    first: bool,
}

impl SerializeStructVariant for VariantStructSer<'_> {
    type Ok = ();
    type Error = JsonError;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), JsonError> {
        if !self.first {
            self.ser.out.push(',');
        }
        self.first = false;
        self.ser.push_escaped_str(key);
        self.ser.out.push(':');
        value.serialize(&mut *self.ser)
    }

    fn end(self) -> Result<(), JsonError> {
        self.ser.out.push_str("}}");
        Ok(())
    }
}

#[derive(Debug)]
enum JsonValue {
    Null,
    Bool(bool),
    Uint(u64),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    const fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    const fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Result<u8, JsonError> {
        let byte = self
            .bytes
            .get(self.pos)
            .copied()
            .ok_or_else(|| JsonError("unexpected EOF".to_owned()))?;
        self.pos += 1;
        Ok(byte)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_bytes(&mut self, expected: &[u8]) -> Result<(), JsonError> {
        for &b in expected {
            if self.next_byte()? != b {
                return Err(JsonError(format!("unexpected token at byte {}", self.pos)));
            }
        }
        Ok(())
    }

    fn parse_value(&mut self) -> Result<JsonValue, JsonError> {
        self.skip_ws();
        let b = self
            .peek()
            .ok_or_else(|| JsonError("expected JSON value".to_owned()))?;
        match b {
            b'n' => {
                self.expect_bytes(b"null")?;
                Ok(JsonValue::Null)
            }
            b't' => {
                self.expect_bytes(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            b'f' => {
                self.expect_bytes(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            b'"' => self.parse_string().map(JsonValue::Str),
            b'[' => self.parse_array(),
            b'{' => self.parse_object(),
            b'-' | b'0'..=b'9' => self.parse_number(),
            other => Err(JsonError(format!(
                "unexpected byte {other} at offset {}",
                self.pos
            ))),
        }
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        if self.next_byte()? != b'"' {
            return Err(JsonError("expected '\"'".to_owned()));
        }
        let mut out = String::new();
        loop {
            let start = self.pos;
            while let Some(b) = self.peek() {
                if b == b'"' || b == b'\\' {
                    break;
                }
                self.pos += 1;
            }
            if self.pos > start {
                let slice = self
                    .bytes
                    .get(start..self.pos)
                    .ok_or_else(|| JsonError("invalid string slice".to_owned()))?;
                let chunk = std::str::from_utf8(slice)
                    .map_err(|err| JsonError(format!("invalid UTF-8: {err}")))?;
                out.push_str(chunk);
            }
            match self.next_byte()? {
                b'"' => return Ok(out),
                b'\\' => match self.next_byte()? {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        let ch = char::from_u32(u32::from(code))
                            .ok_or_else(|| JsonError("unsupported unicode escape".to_owned()))?;
                        out.push(ch);
                    }
                    other => {
                        return Err(JsonError(format!("invalid escape byte {other}")));
                    }
                },
                _ => return Err(JsonError("unterminated string".to_owned())),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonError> {
        let mut value = 0_u16;
        for _ in 0..4 {
            let digit = match self.next_byte()? {
                b'0'..=b'9' => u16::from(self.bytes[self.pos - 1] - b'0'),
                b'a'..=b'f' => u16::from(self.bytes[self.pos - 1] - b'a' + 10),
                b'A'..=b'F' => u16::from(self.bytes[self.pos - 1] - b'A' + 10),
                _ => return Err(JsonError("invalid hex digit".to_owned())),
            };
            value = (value << 4) | digit;
        }
        Ok(value)
    }

    fn parse_array(&mut self) -> Result<JsonValue, JsonError> {
        let _ = self.next_byte()?;
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(entries));
        }
        loop {
            entries.push(self.parse_value()?);
            self.skip_ws();
            match self.next_byte()? {
                b',' => {}
                b']' => return Ok(JsonValue::Array(entries)),
                _ => return Err(JsonError("expected ',' or ']' in array".to_owned())),
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, JsonError> {
        let _ = self.next_byte()?;
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(fields));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.next_byte()? != b':' {
                return Err(JsonError("expected ':' after object key".to_owned()));
            }
            let val = self.parse_value()?;
            fields.push((key, val));
            self.skip_ws();
            match self.next_byte()? {
                b',' => {}
                b'}' => return Ok(JsonValue::Object(fields)),
                _ => return Err(JsonError("expected ',' or '}' in object".to_owned())),
            }
        }
    }

    fn parse_number(&mut self) -> Result<JsonValue, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut is_float = false;
        while let Some(b) = self.peek() {
            match b {
                b'0'..=b'9' => self.pos += 1,
                b'.' | b'e' | b'E' | b'+' | b'-' => {
                    is_float = true;
                    self.pos += 1;
                }
                _ => break,
            }
        }
        let slice = self
            .bytes
            .get(start..self.pos)
            .ok_or_else(|| JsonError("invalid number slice".to_owned()))?;
        let text = std::str::from_utf8(slice)
            .map_err(|err| JsonError(format!("invalid UTF-8 number: {err}")))?;
        if is_float {
            let parsed = text
                .parse::<f64>()
                .map_err(|err| JsonError(format!("invalid float '{text}': {err}")))?;
            Ok(JsonValue::Float(parsed))
        } else if text.starts_with('-') {
            let parsed = text
                .parse::<i64>()
                .map_err(|err| JsonError(format!("invalid i64 '{text}': {err}")))?;
            Ok(JsonValue::Int(parsed))
        } else {
            let parsed = text
                .parse::<u64>()
                .map_err(|err| JsonError(format!("invalid u64 '{text}': {err}")))?;
            Ok(JsonValue::Uint(parsed))
        }
    }
}

struct ValueDeserializer(JsonValue);

impl<'de> de::Deserializer<'de> for ValueDeserializer {
    type Error = JsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, JsonError> {
        match self.0 {
            JsonValue::Null => visitor.visit_unit(),
            JsonValue::Bool(b) => visitor.visit_bool(b),
            JsonValue::Uint(u) => visitor.visit_u64(u),
            JsonValue::Int(i) => visitor.visit_i64(i),
            JsonValue::Float(f) => visitor.visit_f64(f),
            JsonValue::Str(s) => visitor.visit_string(s),
            JsonValue::Array(arr) => visitor.visit_seq(ValueSeqAccess {
                iter: arr.into_iter(),
            }),
            JsonValue::Object(obj) => visitor.visit_map(ValueMapAccess {
                iter: obj.into_iter(),
                pending_val: None,
            }),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, JsonError> {
        match self.0 {
            JsonValue::Null => visitor.visit_none(),
            other => visitor.visit_some(ValueDeserializer(other)),
        }
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, JsonError> {
        match self.0 {
            JsonValue::Str(variant) => visitor.visit_enum(de::value::StringDeserializer::new(variant)),
            JsonValue::Object(mut fields) if fields.len() == 1 => {
                let (variant, payload) = fields.remove(0);
                visitor.visit_enum(SingleFieldEnumAccess { variant, payload })
            }
            other => Err(JsonError(format!("expected enum, got {other:?}"))),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, JsonError> {
        visitor.visit_newtype_struct(self)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes
        byte_buf unit unit_struct seq tuple tuple_struct map struct identifier
        ignored_any
    }
}

struct ValueSeqAccess {
    iter: std::vec::IntoIter<JsonValue>,
}

impl<'de> SeqAccess<'de> for ValueSeqAccess {
    type Error = JsonError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, JsonError> {
        match self.iter.next() {
            Some(v) => seed.deserialize(ValueDeserializer(v)).map(Some),
            None => Ok(None),
        }
    }
}

struct ValueMapAccess {
    iter: std::vec::IntoIter<(String, JsonValue)>,
    pending_val: Option<JsonValue>,
}

impl<'de> MapAccess<'de> for ValueMapAccess {
    type Error = JsonError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, JsonError> {
        match self.iter.next() {
            Some((k, v)) => {
                self.pending_val = Some(v);
                seed.deserialize(ValueDeserializer(JsonValue::Str(k)))
                    .map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, JsonError> {
        let val = self
            .pending_val
            .take()
            .ok_or_else(|| JsonError("value requested before key".to_owned()))?;
        seed.deserialize(ValueDeserializer(val))
    }
}

struct SingleFieldEnumAccess {
    variant: String,
    payload: JsonValue,
}

impl<'de> de::EnumAccess<'de> for SingleFieldEnumAccess {
    type Error = JsonError;
    type Variant = SingleFieldVariantAccess;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), JsonError> {
        let variant = seed.deserialize(ValueDeserializer(JsonValue::Str(self.variant)))?;
        Ok((variant, SingleFieldVariantAccess(self.payload)))
    }
}

struct SingleFieldVariantAccess(JsonValue);

impl<'de> de::VariantAccess<'de> for SingleFieldVariantAccess {
    type Error = JsonError;

    fn unit_variant(self) -> Result<(), JsonError> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, JsonError> {
        seed.deserialize(ValueDeserializer(self.0))
    }

    fn tuple_variant<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value, JsonError> {
        de::Deserializer::deserialize_seq(ValueDeserializer(self.0), visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, JsonError> {
        de::Deserializer::deserialize_map(ValueDeserializer(self.0), visitor)
    }
}
