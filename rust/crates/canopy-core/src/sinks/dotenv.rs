//! Dotenv sink parsing and rewriting.
//!
//! A sink write changes only the keys it owns.  In `notes` mode, lines that
//! are not dotenv pairs are carried byte-for-byte, while malformed definitions
//! of a managed key still refuse the operation so a second value cannot be
//! left behind.

use crate::pathx::{js_trim, js_trim_end, js_trim_start, js_ws};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvLine {
    Pair {
        key: String,
        value: String,
        exported: bool,
        raw: String,
    },
    Other {
        raw: String,
    },
}

#[derive(Debug, Clone, Copy)]
struct PairShape<'a> {
    key: &'a str,
    value: &'a str,
    exported: bool,
}

fn skip_ws(s: &str, mut at: usize) -> usize {
    while at < s.len() {
        let Some(c) = s[at..].chars().next() else {
            break;
        };
        if !js_ws(c) {
            break;
        }
        at += c.len_utf8();
    }
    at
}

fn ascii_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The part accepted by `PAIR`, even when its value is not readable.  The
/// loose parser needs this shape to identify an unreadable managed key.
fn pair_shape(raw: &str) -> Option<PairShape<'_>> {
    let mut at = skip_ws(raw, 0);
    let mut exported = false;
    if raw[at..].starts_with("export") {
        let after = at + "export".len();
        if raw[after..].chars().next().is_some_and(js_ws) {
            exported = true;
            at = skip_ws(raw, after);
        }
    }

    let key_start = at;
    let first = raw[at..].chars().next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    at += first.len_utf8();
    while at < raw.len() {
        let c = raw[at..].chars().next()?;
        if !ascii_key_char(c) {
            break;
        }
        at += c.len_utf8();
    }
    let key = &raw[key_start..at];
    at = skip_ws(raw, at);
    if raw.as_bytes().get(at) != Some(&b'=') {
        return None;
    }
    let value = &raw[skip_ws(raw, at + 1)..];
    // JavaScript's dot excludes all four line terminators. Whitespace before the value
    // is consumed by the previous part of the pair expression.
    if value.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    Some(PairShape {
        key,
        value,
        exported,
    })
}

/// The key matched by `SETS`, including a colon label and a key whose value
/// is in a form we do not understand.
fn set_key(raw: &str) -> Option<&str> {
    let mut at = skip_ws(raw, 0);
    if raw[at..].starts_with("export") {
        let after = at + "export".len();
        if raw[after..].chars().next().is_some_and(js_ws) {
            at = skip_ws(raw, after);
        }
    }
    let start = at;
    let first = raw[at..].chars().next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    at += first.len_utf8();
    while at < raw.len() {
        let c = raw[at..].chars().next()?;
        if !ascii_key_char(c) {
            break;
        }
        at += c.len_utf8();
    }
    let key = &raw[start..at];
    at = skip_ws(raw, at);
    matches!(raw.as_bytes().get(at), Some(b'=') | Some(b':')).then_some(key)
}

fn rest_ok(rest: &str) -> bool {
    let rest = js_trim_start(rest);
    rest.is_empty() || rest.starts_with('#')
}

fn parse_value(value: &str) -> Option<String> {
    if let Some(quoted) = value.strip_prefix('\'') {
        let (literal, rest) = quoted.split_once('\'')?;
        return rest_ok(rest).then(|| literal.to_owned());
    }
    if value.starts_with('"') {
        let mut out = String::new();
        let mut at = 1;
        while at < value.len() {
            let c = value[at..].chars().next()?;
            if c == '\\' {
                at += c.len_utf8();
                let escaped = value[at..].chars().next()?;
                out.push(match escaped {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    other => other,
                });
                at += escaped.len_utf8();
            } else if c == '"' {
                return rest_ok(&value[at + c.len_utf8()..]).then_some(out);
            } else {
                out.push(c);
                at += c.len_utf8();
            }
        }
        return None;
    }

    // `/\s+#.*$/` removes a comment only when `#` is preceded by whitespace.
    let mut comment_at = None;
    let mut at = 0;
    while at < value.len() {
        let c = value[at..].chars().next()?;
        if js_ws(c) {
            let start = at;
            at += c.len_utf8();
            while at < value.len() {
                let next = value[at..].chars().next()?;
                if !js_ws(next) {
                    break;
                }
                at += next.len_utf8();
            }
            if value[at..].starts_with('#') {
                comment_at = Some(start);
                break;
            }
        } else {
            at += c.len_utf8();
        }
    }
    let bare = comment_at.map_or(value, |start| &value[..start]);
    Some(js_trim_end(bare).to_string())
}

fn parse_line(raw: &str) -> Option<EnvLine> {
    let trimmed = js_trim(raw);
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return Some(EnvLine::Other {
            raw: raw.to_string(),
        });
    }
    let shape = pair_shape(raw)?;
    let value = parse_value(shape.value)?;
    Some(EnvLine::Pair {
        key: shape.key.to_string(),
        value,
        exported: shape.exported,
        raw: raw.to_string(),
    })
}

fn closes(value: &str, mut at: usize, quote: char) -> bool {
    while at < value.len() {
        let Some(c) = value[at..].chars().next() else {
            break;
        };
        if quote == '"' && c == '\\' {
            at += c.len_utf8();
            if let Some(next) = value[at..].chars().next() {
                at += next.len_utf8();
            }
        } else if c == quote {
            return true;
        } else {
            at += c.len_utf8();
        }
    }
    false
}

struct Loose {
    lines: Vec<EnvLine>,
    newline: bool,
    skipped: Vec<usize>,
    unread: Vec<(String, usize)>,
    open: Option<usize>,
}

fn lookup_unread(unread: &[(String, usize)], key: &str) -> Option<usize> {
    unread
        .iter()
        .find(|(known, _)| known == key)
        .map(|(_, line)| *line)
}

fn loose_lines(text: &str) -> Loose {
    let newline = text.is_empty() || text.ends_with('\n');
    let mut parts: Vec<&str> = if text.is_empty() {
        vec![]
    } else {
        text.split('\n').collect()
    };
    if newline && !parts.is_empty() {
        parts.pop();
    }

    let mut lines = Vec::with_capacity(parts.len());
    let mut skipped = Vec::new();
    let mut unread = Vec::new();
    let mut open: Option<(char, usize)> = None;
    for (index, raw) in parts.into_iter().enumerate() {
        let line = index + 1;
        if let Some((quote, _opened)) = open {
            skipped.push(line);
            lines.push(EnvLine::Other {
                raw: raw.to_string(),
            });
            if closes(raw, 0, quote) {
                open = None;
            }
            continue;
        }

        if let Some(parsed) = parse_line(raw) {
            lines.push(parsed);
            continue;
        }

        skipped.push(line);
        lines.push(EnvLine::Other {
            raw: raw.to_string(),
        });
        if let Some(key) = set_key(raw) {
            if let Some((_, previous)) = unread.iter_mut().find(|(known, _)| known == key) {
                *previous = line;
            } else {
                unread.push((key.to_string(), line));
            }
        }
        if let Some(shape) = pair_shape(raw)
            && let Some(quote @ ('\'' | '"')) = shape.value.chars().next()
            && !closes(shape.value, quote.len_utf8(), quote)
        {
            open = Some((quote, line));
        }
    }
    Loose {
        lines,
        newline,
        skipped,
        unread,
        open: open.map(|(_, line)| line),
    }
}

pub fn parse_dotenv(text: &str) -> Result<(Vec<EnvLine>, bool), String> {
    if text.is_empty() {
        return Ok((Vec::new(), true));
    }
    let newline = text.ends_with('\n');
    let mut parts: Vec<&str> = text.split('\n').collect();
    if newline {
        parts.pop();
    }
    let mut lines = Vec::with_capacity(parts.len());
    for (index, raw) in parts.into_iter().enumerate() {
        let Some(line) = parse_line(raw) else {
            return Err(format!(
                "line {} is not KEY=value, a comment or blank",
                index + 1
            ));
        };
        lines.push(line);
    }
    Ok((lines, newline))
}

fn sink_lines(text: &str, notes: bool, keys: &[String]) -> Result<(Vec<EnvLine>, bool), String> {
    if !notes {
        return parse_dotenv(text);
    }
    let loose = loose_lines(text);
    if let Some(line) = loose.open {
        return Err(format!("line {line} opens a quote that never closes"));
    }
    for key in keys {
        if let Some(line) = lookup_unread(&loose.unread, key) {
            return Err(format!(
                "line {line} sets {key} in a form canopy cannot read"
            ));
        }
    }
    Ok((loose.lines, loose.newline))
}

/// The readable pairs and line numbers that were skipped in a hand-maintained
/// dotenv file.
pub fn loose_dotenv(text: &str) -> (Vec<(String, String)>, Vec<usize>) {
    let loose = loose_lines(text);
    let pairs = loose
        .lines
        .into_iter()
        .filter_map(|line| match line {
            EnvLine::Pair { key, value, .. } => Some((key, value)),
            EnvLine::Other { .. } => None,
        })
        .collect();
    (pairs, loose.skipped)
}

/// Read the requested keys in request order.  A missing key is represented by
/// `None`; duplicate definitions use the last readable pair, as compose does.
pub fn read_dotenv(
    text: &str,
    keys: &[String],
    notes: bool,
) -> Result<Vec<(String, Option<String>)>, String> {
    let (lines, _) = sink_lines(text, notes, keys)?;
    Ok(keys
        .iter()
        .map(|key| {
            let value = lines.iter().rev().find_map(|line| match line {
                EnvLine::Pair {
                    key: line_key,
                    value,
                    ..
                } if line_key == key => Some(value.clone()),
                _ => None,
            });
            (key.clone(), value)
        })
        .collect())
}

fn raw_ok(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | ':' | '@' | '+' | ',' | '=' | '-')
}

pub fn quote_dotenv(value: &str) -> Result<String, String> {
    if value.chars().all(raw_ok) {
        return Ok(value.to_string());
    }
    if !value.contains('\'') && !value.contains('\n') && !value.contains('\r') {
        return Ok(format!("'{value}'"));
    }
    if value.contains('$') {
        return Err(
            "the value has a quote or newline and a $, which no dotenv quoting keeps literal for every reader"
                .into(),
        );
    }
    let mut out = String::from('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out.push('"');
    Ok(out)
}

/// Apply updates while preserving every unmanaged raw line and the original
/// final-newline convention.
pub fn apply_dotenv(
    text: Option<&str>,
    updates: &[(String, String)],
    notes: bool,
) -> Result<String, String> {
    let text = text.unwrap_or("");
    let keys: Vec<String> = updates.iter().map(|(key, _)| key.clone()).collect();
    let (lines, newline) = sink_lines(text, notes, &keys)?;
    let quoted: Vec<(String, String)> = updates
        .iter()
        .map(|(key, value)| {
            quote_dotenv(value)
                .map(|quoted| (key.clone(), quoted))
                .map_err(|error| format!("{key}: {error}"))
        })
        .collect::<Result<_, _>>()?;

    let mut seen: Vec<String> = Vec::new();
    let mut output = Vec::with_capacity(lines.len() + quoted.len());
    for line in lines {
        match line {
            EnvLine::Other { raw } => output.push(raw),
            EnvLine::Pair {
                key, exported, raw, ..
            } => {
                let Some((_, value)) = quoted.iter().find(|(update, _)| update == &key) else {
                    output.push(raw);
                    continue;
                };
                if !seen.contains(&key) {
                    seen.push(key.clone());
                }
                output.push(format!(
                    "{}{}={value}",
                    if exported { "export " } else { "" },
                    key
                ));
            }
        }
    }
    for (key, value) in quoted {
        if !seen.contains(&key) {
            output.push(format!("{key}={value}"));
        }
    }
    let mut result = output.join("\n");
    if newline {
        result.push('\n');
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn updates(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(key, value)| ((*key).into(), (*value).into()))
            .collect()
    }

    #[test]
    fn reads_and_rewrites_only_managed_pairs() {
        let file =
            "# the dns stack\nexport CF_TOKEN=old # rotated by hand\n\nKEEP_ME='as is'\nPLAIN=x\n";
        assert_eq!(
            read_dotenv(
                file,
                &["CF_TOKEN", "KEEP_ME", "PLAIN", "ABSENT"].map(String::from),
                false,
            )
            .unwrap(),
            vec![
                ("CF_TOKEN".into(), Some("old".into())),
                ("KEEP_ME".into(), Some("as is".into())),
                ("PLAIN".into(), Some("x".into())),
                ("ABSENT".into(), None),
            ]
        );
        assert_eq!(
            apply_dotenv(
                Some(file),
                &updates(&[("CF_TOKEN", "new"), ("ADDED", "y")]),
                false
            )
            .unwrap(),
            "# the dns stack\nexport CF_TOKEN=new\n\nKEEP_ME='as is'\nPLAIN=x\nADDED=y\n"
        );
        assert_eq!(
            apply_dotenv(Some("A=1"), &updates(&[("A", "2")]), false).unwrap(),
            "A=2"
        );
    }

    #[test]
    fn quotes_values_so_they_round_trip() {
        for value in [
            "plain",
            "",
            "with space",
            "has#hash",
            "it's",
            "say \"hi\"",
            "multi\nline",
            "back\\slash",
            "a=b",
        ] {
            let written = apply_dotenv(None, &updates(&[("K", value)]), false).unwrap();
            assert_eq!(
                read_dotenv(&written, &[String::from("K")], false).unwrap(),
                vec![(String::from("K"), Some(value.into()))]
            );
        }
        let error = apply_dotenv(None, &updates(&[("K", "it's $HOME")]), false).unwrap_err();
        assert!(error.contains('$'));
    }

    #[test]
    fn loose_mode_preserves_notes_and_reports_skips() {
        let notes = "# keys\nOPENAI_API_KEY=sk-old\nCloudflare Global API Key: 0123abcd\nx-api-key=zzz\nme@example.com hunter2\n\nexport GROQ_API_KEY='gq old'  # mine\n";
        assert_eq!(
            loose_dotenv(notes),
            (
                vec![
                    ("OPENAI_API_KEY".into(), "sk-old".into()),
                    ("GROQ_API_KEY".into(), "gq old".into()),
                ],
                vec![3, 4, 5]
            )
        );
        assert!(read_dotenv(notes, &[String::from("OPENAI_API_KEY")], false).is_err());
        assert_eq!(
            read_dotenv(
                notes,
                &["OPENAI_API_KEY", "GROQ_API_KEY", "ABSENT"].map(String::from),
                true,
            )
            .unwrap(),
            vec![
                ("OPENAI_API_KEY".into(), Some("sk-old".into())),
                ("GROQ_API_KEY".into(), Some("gq old".into())),
                ("ABSENT".into(), None),
            ]
        );
        assert_eq!(
            apply_dotenv(
                Some(notes),
                &updates(&[("OPENAI_API_KEY", "sk-new"), ("ADDED", "y")]),
                true,
            )
            .unwrap(),
            "# keys\nOPENAI_API_KEY=sk-new\nCloudflare Global API Key: 0123abcd\nx-api-key=zzz\nme@example.com hunter2\n\nexport GROQ_API_KEY='gq old'  # mine\nADDED=y\n"
        );
        assert_eq!(loose_dotenv("A=1\nnote\n").1, vec![2]);
        assert_eq!(loose_dotenv("A=1\nnote").1, vec![2]);
    }

    #[test]
    fn multiline_and_unreadable_managed_values_fail_closed() {
        let text = "CERT=\"-----BEGIN\nB=inside\n-----END\"\nB=real\n";
        assert_eq!(
            loose_dotenv(text),
            (vec![("B".into(), "real".into())], vec![1, 2, 3])
        );
        assert_eq!(
            apply_dotenv(Some(text), &updates(&[("B", "new")]), true).unwrap(),
            "CERT=\"-----BEGIN\nB=inside\n-----END\"\nB=new\n"
        );
        assert_eq!(
            apply_dotenv(Some("A=\"x\" junk\nB=1\n"), &updates(&[("A", "2")]), true,).unwrap_err(),
            "line 1 sets A in a form canopy cannot read"
        );
        assert_eq!(
            apply_dotenv(Some("Note: one\r\nA=1\r\n"), &updates(&[("A", "2")]), true,).unwrap_err(),
            "line 2 sets A in a form canopy cannot read"
        );
        assert_eq!(
            apply_dotenv(
                Some("A=1\nNOTE='never closed\nB=2\n"),
                &updates(&[("B", "3")]),
                true,
            )
            .unwrap_err(),
            "line 2 opens a quote that never closes"
        );
    }
}
