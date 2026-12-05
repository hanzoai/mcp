//! Canonical JSON as HIP-1471 §3 defines it, so a listing's digest and the bytes a signature
//! covers are the same in every runtime: RFC 8785 (JCS) over a document restricted so that JCS
//! is exact in any language.
//!
//! [`parse`] judges the text before any value exists, because parsers erase what it checks:
//! a repeated member name, a number with a fraction or exponent (or outside ±(2⁵³−1)), and a
//! string or name that is not well-formed Unicode or not NFC are each an error.
//!
//! [`canonical`] then writes members ordered by the UTF-16 code units of their names, strings
//! escaping only `"`, `\` and U+0000–U+001F (`\b \f \n \r \t`, else lowercase `\u00xx`),
//! integers in plain decimal, and no insignificant whitespace.
//!
//! Checked byte for byte against HIP-1471's `fixtures/digest-vectors.json`
//! (`rust/tests/fixtures/hip-1471`).

use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use std::fmt;
use unicode_normalization::is_nfc;

const MAX_SAFE: i64 = 9_007_199_254_740_991;

/// A value parsed under HIP-1471 §3's rules.
struct Strict(Value);

fn text_ok<E: de::Error>(s: &str) -> Result<(), E> {
    if is_nfc(s) {
        Ok(())
    } else {
        Err(E::custom(format!("{s:?} is not in Unicode Normalization Form C")))
    }
}

impl<'de> serde::Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Strict;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON")
            }
            fn visit_unit<E>(self) -> Result<Strict, E> {
                Ok(Strict(Value::Null))
            }
            fn visit_bool<E>(self, b: bool) -> Result<Strict, E> {
                Ok(Strict(Value::Bool(b)))
            }
            fn visit_i64<E: de::Error>(self, n: i64) -> Result<Strict, E> {
                if !(-MAX_SAFE..=MAX_SAFE).contains(&n) {
                    return Err(E::custom(format!("{n} is outside ±(2^53-1)")));
                }
                Ok(Strict(Value::Number(n.into())))
            }
            fn visit_u64<E: de::Error>(self, n: u64) -> Result<Strict, E> {
                if n > MAX_SAFE as u64 {
                    return Err(E::custom(format!("{n} is outside ±(2^53-1)")));
                }
                Ok(Strict(Value::Number(Number::from(n))))
            }
            fn visit_f64<E: de::Error>(self, n: f64) -> Result<Strict, E> {
                Err(E::custom(format!("{n}: a number with a fraction or exponent; every number is an integer")))
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Strict, E> {
                text_ok(s)?;
                Ok(Strict(Value::String(s.to_string())))
            }
            fn visit_string<E: de::Error>(self, s: String) -> Result<Strict, E> {
                text_ok(&s)?;
                Ok(Strict(Value::String(s)))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Strict, A::Error> {
                let mut out = Vec::new();
                while let Some(Strict(v)) = seq.next_element()? {
                    out.push(v);
                }
                Ok(Strict(Value::Array(out)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Strict, A::Error> {
                let mut out = Map::new();
                while let Some(k) = map.next_key::<String>()? {
                    text_ok::<A::Error>(&k)?;
                    let Strict(v) = map.next_value()?;
                    if out.insert(k.clone(), v).is_some() {
                        return Err(de::Error::custom(format!("member {k:?} is repeated")));
                    }
                }
                Ok(Strict(Value::Object(out)))
            }
        }
        d.deserialize_any(V)
    }
}

/// Parses `bytes` under HIP-1471 §3: duplicate members, non-integer numbers and non-NFC or
/// ill-formed strings are errors, never silently resolved.
pub fn parse(bytes: &[u8]) -> Result<Value, String> {
    let mut d = serde_json::Deserializer::from_slice(bytes);
    let Strict(v) = serde::Deserialize::deserialize(&mut d).map_err(|e| e.to_string())?;
    d.end().map_err(|e| e.to_string())?;
    Ok(v)
}

/// The RFC 8785 serialization of `value`, which [`parse`] produced.
pub fn canonical(value: &Value) -> String {
    let mut out = String::new();
    write(value, &mut out);
    out
}

fn write(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        // `parse` admits integers only, whose RFC 8785 form is plain decimal.
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(v, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<(&String, Vec<u16>)> = map.keys().map(|k| (k, k.encode_utf16().collect())).collect();
            keys.sort_by(|a, b| a.1.cmp(&b.1));
            out.push('{');
            for (i, (k, _)) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                string(k, out);
                out.push(':');
                write(&map[*k], out);
            }
            out.push('}');
        }
    }
}

fn string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `sha256:<hex>` of the canonical form's UTF-8 bytes.
pub fn digest(value: &Value) -> String {
    format!("sha256:{}", super::manifest::sha256_hex(canonical(value).as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_parsers_erase_is_judged_on_the_text() {
        assert!(parse(br#"{"a":1,"a":2}"#).unwrap_err().contains("repeated"));
        assert!(parse(br#"{"a":{"b":1,"b":1}}"#).is_err());
        assert!(parse(br#"{"a":1.0}"#).is_err());
        assert!(parse(br#"{"a":1e2}"#).is_err());
        assert!(parse(br#"{"a":9007199254740992}"#).is_err());
        assert!(parse(br#"{"a":-9007199254740992}"#).is_err());
        assert!(parse(br#"{"a":"\ud800"}"#).is_err(), "a lone surrogate");
        assert!(parse("{\"a\":\"e\u{0301}\"}".as_bytes()).is_err(), "decomposed é is not NFC");
        assert!(parse("{\"e\u{0301}\":1}".as_bytes()).is_err(), "a member name is judged too");
        assert!(parse(br#"{"a":1} x"#).is_err());
        assert!(parse(b"{\"a\":-9007199254740991,\"b\":\"caf\\u00e9\"}").is_ok());
    }
}
