//! A JSON file read as `JSON.parse` reads it and written back as
//! `JSON.stringify` writes what it parsed, for routes that hand a record on
//! disk to the page as it is. serde_json and JavaScript part in three
//! places this covers: a whole number prints without a point, an object's
//! array-index keys ("0", "17") come first in numeric order, and a file
//! that JavaScript reads but serde_json will not (a lone surrogate escape,
//! a number past f64, nesting past 128) is told apart from one that is not
//! JSON at all, so a caller can say the record will not read rather than
//! answer a wrong empty list.
//! `stringify_pretty` writes a whole state file as `JSON.stringify(v, null,
//! 2)` does, for the files canopy writes from the Rust side too.

mod syntax;
pub use syntax::syntax_error;

use crate::js::num as js_num;
use serde_json::{Map, Value};

/// JavaScript would read this text, but serde_json cannot hold what it
/// holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unheld;

/// `JSON.parse(text)`: Some(value), None for text that is not JSON (where
/// JavaScript throws too), or `Unheld`.
pub fn parse(text: &str) -> Result<Option<Value>, Unheld> {
    match serde_json::from_str::<Value>(text) {
        Ok(v) => Ok(Some(v)),
        Err(_) if syntax_error(text).is_some() => Ok(None),
        Err(_) => Err(Unheld),
    }
}

/// A JSON.parse diagnostic that fits a Rust string. Callers whose wire
/// format supports isolated UTF-16 units can use `syntax_error` directly.
pub fn syntax_error_text(text: &str) -> Option<String> {
    String::from_utf16(&syntax_error(text)?).ok()
}

/// A file as Node's `readFile(path, "utf8")` reads it: bytes that are not
/// UTF-8 become U+FFFD.
pub fn read_text(path: &str) -> std::io::Result<String> {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// An array index as JavaScript orders an object's keys: a canonical
/// decimal below 2^32 - 1.
fn index_key(k: &str) -> Option<u32> {
    if k.is_empty() || k.len() > 10 || (k.len() > 1 && k.starts_with('0')) {
        return None;
    }
    if !k.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    k.parse::<u64>()
        .ok()
        .filter(|n| *n < u32::MAX as u64)
        .map(|n| n as u32)
}

/// A parsed value as `JSON.stringify` writes it back.
pub fn to_js(v: &Value) -> Value {
    match v {
        Value::Number(n) => n.as_f64().map_or(Value::Null, js_num),
        Value::Array(a) => Value::Array(a.iter().map(to_js).collect()),
        Value::Object(m) => {
            let mut index: Vec<(u32, &String, &Value)> = m
                .iter()
                .filter_map(|(k, x)| index_key(k).map(|i| (i, k, x)))
                .collect();
            index.sort_by_key(|(i, _, _)| *i);
            let mut out = Map::new();
            for (_, k, x) in index {
                out.insert(k.clone(), to_js(x));
            }
            for (k, x) in m.iter().filter(|(k, _)| index_key(k).is_none()) {
                out.insert(k.clone(), to_js(x));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `JSON.stringify(v, null, 2)`, byte for byte: array-index keys first in
/// numeric order, every number as `String(n)` prints it (`1e+21`, no point
/// on a whole one at any size), strings escaped as JavaScript escapes them
/// (the control characters, `"` and `\`, nothing else), two spaces a level,
/// and an empty array or object on one line. A state file canopy writes
/// whole (config.json, a spec record) goes through this.
pub fn stringify_pretty(v: &Value) -> String {
    render(v, true)
}

/// Compact `JSON.stringify(v)`, with the same key order and numbers as the
/// pretty form. Used when a saved record travels straight to an HTTP caller.
pub fn stringify_compact(v: &Value) -> String {
    render(v, false)
}

fn render(v: &Value, pretty: bool) -> String {
    fn write(v: &Value, depth: usize, pretty: bool, out: &mut String) {
        let pad = |out: &mut String, d: usize| {
            if pretty {
                out.push('\n');
                out.push_str(&"  ".repeat(d));
            }
        };
        match v {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) => out.push_str(
                &n.as_f64()
                    .map_or_else(|| n.to_string(), crate::js::number_string),
            ),
            Value::String(s) => out.push_str(&serde_json::to_string(s).unwrap_or_default()),
            Value::Array(a) if a.is_empty() => out.push_str("[]"),
            Value::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    pad(out, depth + 1);
                    write(x, depth + 1, pretty, out);
                }
                pad(out, depth);
                out.push(']');
            }
            Value::Object(m) if m.is_empty() => out.push_str("{}"),
            Value::Object(m) => {
                out.push('{');
                let mut index: Vec<(u32, &String)> = m
                    .keys()
                    .filter_map(|k| index_key(k).map(|i| (i, k)))
                    .collect();
                index.sort_by_key(|(i, _)| *i);
                let keys = index
                    .into_iter()
                    .map(|(_, k)| k)
                    .chain(m.keys().filter(|k| index_key(k).is_none()));
                for (i, k) in keys.enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    pad(out, depth + 1);
                    out.push_str(&serde_json::to_string(k).unwrap_or_default());
                    out.push_str(if pretty { ": " } else { ":" });
                    write(&m[k], depth + 1, pretty, out);
                }
                pad(out, depth);
                out.push('}');
            }
        }
    }
    let mut out = String::new();
    write(v, 0, pretty, &mut out);
    out
}

/// JSON.stringify for a JavaScript string, including lone surrogates left
/// when a UTF-16 slice splits a pair.
pub fn quote_units(units: &[u16]) -> Box<serde_json::value::RawValue> {
    use std::fmt::Write;
    let mut encoded = String::from("\"");
    let mut part = String::new();
    let flush = |out: &mut String, part: &str| {
        let quoted = serde_json::to_string(part).expect("string serialization");
        out.push_str(&quoted[1..quoted.len() - 1]);
    };
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(ch) => part.push(ch),
            Err(error) => {
                flush(&mut encoded, &part);
                part.clear();
                write!(encoded, "\\u{:04x}", error.unpaired_surrogate()).unwrap();
            }
        }
    }
    flush(&mut encoded, &part);
    encoded.push('"');
    serde_json::value::RawValue::from_string(encoded).expect("encoded JSON string")
}

/// `s.slice(0, n)` in UTF-16 code units, or None when the cut halves a
/// pair: `JSON.stringify` writes the half left as an escape a Rust string
/// cannot hold.
pub fn slice_units(s: &str, n: usize) -> Option<String> {
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16(&units).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_javascript_reads_is_told_from_text_that_is_not_json() {
        assert_eq!(parse("[1]"), Ok(Some(serde_json::json!([1]))));
        assert_eq!(parse("{"), Ok(None));
        assert_eq!(parse(""), Ok(None));
        assert_eq!(parse(r#"["\ud800"]"#), Err(Unheld));
        assert_eq!(parse(r#"["\udc00"]"#), Err(Unheld));
        assert_eq!(
            parse(r#"["\ud83d\ude00"]"#),
            Ok(Some(serde_json::json!(["😀"])))
        );
        assert_eq!(parse(r#"["\u12"]"#), Ok(None));
        assert_eq!(parse("[1e400]"), Err(Unheld));
        assert_eq!(parse("[1e400,]"), Ok(None));
        assert_eq!(parse(r#"["\ud800",#"#), Ok(None));
        assert_eq!(
            parse(&format!("{}1{}", "[".repeat(200), "]".repeat(200))),
            Err(Unheld)
        );
    }

    #[test]
    fn written_back_as_json_stringify_writes_it() {
        let v = parse(r#"{"b": 1.0, "10": true, "a": [2.5, 3.0], "2": null, "01": 0}"#)
            .unwrap()
            .unwrap();
        assert_eq!(
            to_js(&v).to_string(),
            r#"{"2":null,"10":true,"b":1,"a":[2.5,3],"01":0}"#
        );
    }

    /// What Bun 1.3 printed for the same value.
    #[test]
    fn pretty_as_json_stringify_with_two_spaces_writes_it() {
        let v = parse(
            r#"{"a": [], "b": {}, "c": [1, {}], "d": "\u0001\u007f\u2028", "e": 1e21, "f": 1.5e-7, "2": 0, "01": 1, "1": 2.0}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            stringify_pretty(&v),
            "{\n  \"1\": 2,\n  \"2\": 0,\n  \"a\": [],\n  \"b\": {},\n  \"c\": [\n    1,\n    {}\n  ],\n  \"d\": \"\\u0001\u{7f}\u{2028}\",\n  \"e\": 1e+21,\n  \"f\": 1.5e-7,\n  \"01\": 1\n}"
        );
        assert_eq!(
            stringify_compact(
                &parse(r#"{"b":1.0,"10":1e21,"2":[12345678901234567890]}"#)
                    .unwrap()
                    .unwrap()
            ),
            r#"{"2":[12345678901234567000],"10":1e+21,"b":1}"#
        );
        assert_eq!(stringify_pretty(&serde_json::json!([])), "[]");
        assert_eq!(
            stringify_pretty(&serde_json::json!(12345678901234567890u64)),
            "12345678901234567000"
        );
    }

    #[test]
    fn a_cut_that_halves_a_pair_is_none() {
        assert_eq!(slice_units("ab😀", 3), None);
        assert_eq!(slice_units("ab😀", 4).as_deref(), Some("ab😀"));
        assert_eq!(slice_units("abc", 2).as_deref(), Some("ab"));
    }
}
