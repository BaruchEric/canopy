//! Replace only managed JSON values, retaining whitespace, number spellings and unrelated keys.
use crate::jsjson::{stringify_compact, stringify_pretty};
use serde_json::{Value, value::RawValue};
use std::ops::Range;

struct Member {
    name: String,
    value: Range<usize>,
}

struct Object {
    open: usize,
    first_key: usize,
    members: Vec<Member>,
}

fn whitespace(bytes: &[u8], mut i: usize) -> usize {
    while matches!(bytes.get(i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        i += 1;
    }
    i
}

const INVALID: &str = "the file is not JSON";

/// Offsets are into the original validated text. Reading raw values keeps even
/// unrepresentably large numbers in an unrelated field exactly as they arrived.
fn object_at(text: &str, open: usize) -> Result<Object, String> {
    let bytes = text.as_bytes();
    let first_key = whitespace(bytes, open + 1);
    let mut i = first_key;
    let mut members = Vec::new();
    while bytes.get(i) == Some(&b'"') {
        let mut key = serde_json::Deserializer::from_str(&text[i..]).into_iter::<String>();
        let name = key.next().and_then(Result::ok).ok_or(INVALID)?;
        i = whitespace(bytes, i + key.byte_offset());
        if bytes.get(i) != Some(&b':') {
            return Err(INVALID.into());
        }
        let start = whitespace(bytes, i + 1);
        let mut val = serde_json::Deserializer::from_str(&text[start..]).into_iter::<&RawValue>();
        val.next().and_then(Result::ok).ok_or(INVALID)?;
        let end = start + val.byte_offset();
        members.push(Member {
            name,
            value: start..end,
        });
        i = whitespace(bytes, end);
        if bytes.get(i) != Some(&b',') {
            break;
        }
        i = whitespace(bytes, i + 1);
    }
    if bytes.get(i) != Some(&b'}') {
        return Err(INVALID.into());
    }
    Ok(Object {
        open,
        first_key,
        members,
    })
}

fn validate(text: &str) -> Result<usize, String> {
    let raw = serde_json::from_str::<&RawValue>(text).map_err(|_| INVALID)?;
    if !raw.get().starts_with('{') {
        return Err("the file is JSON but not an object".into());
    }
    Ok(whitespace(text.as_bytes(), 0))
}

pub fn read_json_keys(
    text: &str,
    keys: &[String],
) -> Result<Vec<(String, Option<String>)>, String> {
    let root = validate(text)?;
    let mut values = Vec::new();
    for key in keys {
        let mut at = root;
        let mut parts = key.split('.').peekable();
        let mut result = None;
        while let Some(name) = parts.next() {
            if text.as_bytes()[at] != b'{' {
                break;
            }
            let obj = object_at(text, at)?;
            let Some(hit) = obj.members.iter().rev().find(|m| m.name == name) else {
                break;
            };
            if parts.peek().is_none() {
                result = Some(
                    serde_json::from_str::<String>(&text[hit.value.clone()])
                        .map_err(|_| format!("{key} holds something other than a string"))?,
                );
            } else {
                at = hit.value.start;
            }
        }
        values.push((key.clone(), result));
    }
    Ok(values)
}

fn splice(text: &mut String, open: usize, key: &str, value: &str) -> Result<(), String> {
    let mut at = open;
    let path: Vec<_> = key.split('.').collect();
    for (i, name) in path.iter().enumerate() {
        let obj = object_at(text, at)?;
        let hit = obj.members.iter().rev().find(|m| m.name == *name);
        if let Some(hit) = hit {
            if i + 1 == path.len() {
                text.replace_range(hit.value.clone(), &stringify_compact(&Value::from(value)));
                return Ok(());
            }
            at = hit.value.start;
            if text.as_bytes()[at] != b'{' {
                return Err(format!("{key} runs through {name}, which is not an object"));
            }
        } else {
            let mut nested = Value::from(value);
            for part in path[i + 1..].iter().rev() {
                nested = serde_json::json!({(*part):nested});
            }
            let member = format!(
                "{}: {}",
                stringify_compact(&Value::from(*name)),
                stringify_compact(&nested)
            );
            if let Some(last) = obj.members.last() {
                let indent = &text[obj.open + 1..obj.first_key];
                let insert = format!(",{indent}{member}");
                text.insert_str(last.value.end, &insert);
            } else {
                text.insert_str(obj.open + 1, &member);
            }
            return Ok(());
        }
    }
    Ok(())
}

pub fn apply_json_keys(text: Option<&str>, updates: &[(String, String)]) -> Result<String, String> {
    let mut out = text.unwrap_or("{}").to_owned();
    let root = validate(&out)?;
    for (key, value) in updates {
        splice(&mut out, root, key, value)?;
    }
    if text.is_none() {
        let obj: Value = serde_json::from_str(&out).map_err(|_| INVALID)?;
        return Ok(stringify_pretty(&obj) + "\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changes_only_the_last_duplicate_and_keeps_number_and_escape_spelling() {
        let original = r#"{ "a": 1e999, "b": "\u0061", "x": {"a":2, "a":"first"} }"#;
        let updates = [
            ("x.a".into(), "last".into()),
            ("x.new.k".into(), "v".into()),
        ];
        let text = apply_json_keys(Some(original), &updates).unwrap();
        assert_eq!(
            text,
            r#"{ "a": 1e999, "b": "\u0061", "x": {"a":2, "a":"last","new": {"k":"v"}} }"#
        );
        assert_eq!(
            read_json_keys(&text, &["x.a".into(), "b".into(), "x.none".into()]).unwrap(),
            [
                ("x.a".into(), Some("last".into())),
                ("b".into(), Some("a".into())),
                ("x.none".into(), None)
            ]
        );
    }
    #[test]
    fn new_file_is_pretty_and_existing_scalars_refuse_a_child() {
        let updates = [("x.a".into(), "hi".into())];
        assert_eq!(
            apply_json_keys(None, &updates).unwrap(),
            "{\n  \"x\": {\n    \"a\": \"hi\"\n  }\n}\n"
        );
        assert_eq!(
            apply_json_keys(Some(r#"{"x": []}"#), &updates).unwrap_err(),
            "x.a runs through x, which is not an object"
        );
        assert_eq!(
            read_json_keys(r#"{"x": 4}"#, &["x".into()]).unwrap_err(),
            "x holds something other than a string"
        );
        assert_eq!(
            read_json_keys("[]", &[]).unwrap_err(),
            "the file is JSON but not an object"
        );
        assert_eq!(read_json_keys("{", &[]).unwrap_err(), INVALID);
    }
}
