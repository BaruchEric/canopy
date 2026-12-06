//! JavaScriptCore's JSON syntax diagnostics. Used only when serde could not
//! read a document. Keep the parser iterative so nested input cannot exhaust
//! the stack. The diagnostic may itself contain an isolated UTF-16 unit.
use std::str::Chars;

type Message = Vec<u16>;

fn message(s: &str) -> Message {
    s.encode_utf16().collect()
}

fn with_unit(before: &str, c: char, after: &str) -> Message {
    before
        .encode_utf16()
        .chain(std::iter::once(c.encode_utf16(&mut [0; 2])[0]))
        .chain(after.encode_utf16())
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token<'a> {
    Eof,
    Symbol(char),
    String,
    Literal,
    Name(&'a str),
}

struct Lexer<'a> {
    chars: Chars<'a>,
}

impl<'a> Lexer<'a> {
    fn next(&mut self) -> Result<Token<'a>, Message> {
        let start = self
            .chars
            .as_str()
            .trim_start_matches([' ', '\t', '\r', '\n']);
        self.chars = start.chars();
        let Some(c) = self.chars.next() else {
            return Ok(Token::Eof);
        };
        match c {
            '[' | ']' | '{' | '}' | ':' | ',' | '(' | ')' | '.' | ';' => Ok(Token::Symbol(c)),
            '\'' => Err(message("Single quotes (') are not allowed in JSON")),
            '"' => self.string(),
            '-' | '0'..='9' => self.number(c),
            'a'..='z' | 'A'..='Z' | '_' | '$' => {
                let rest = self.chars.as_str();
                let keyword = match c {
                    'f' => "alse",
                    't' => "rue",
                    'n' => "ull",
                    _ => "",
                };
                if !keyword.is_empty()
                    && let Some(tail) = rest.strip_prefix(keyword)
                {
                    self.chars = tail.chars();
                    return Ok(Token::Literal);
                }
                let end = rest
                    .bytes()
                    .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$'))
                    .count();
                self.chars = rest[end..].chars();
                Ok(Token::Name(&start[..1 + end]))
            }
            _ => Err(with_unit("Unrecognized token '", c, "'")),
        }
    }

    fn string(&mut self) -> Result<Token<'a>, Message> {
        while let Some(c) = self.chars.next() {
            match c {
                '"' => return Ok(Token::String),
                '\\' => match self.chars.next() {
                    Some('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') => (),
                    Some('u') => {
                        for _ in 0..4 {
                            if !self.chars.next().is_some_and(|c| c.is_ascii_hexdigit()) {
                                return Err(message("\\u must be followed by 4 hex digits"));
                            }
                        }
                    }
                    Some(c) => return Err(with_unit("Invalid escape character ", c, "")),
                    None => break,
                },
                c if c < ' ' => break,
                _ => (),
            }
        }
        Err(message("Unterminated string"))
    }

    fn number(&mut self, first: char) -> Result<Token<'a>, Message> {
        let digit = if first == '-' {
            self.chars
                .next()
                .filter(char::is_ascii_digit)
                .ok_or_else(|| message("Invalid number"))?
        } else {
            first
        };
        let mut rest = self.chars.as_str();
        let digits = |s: &'a str| s.trim_start_matches(|c: char| c.is_ascii_digit());
        if digit != '0' {
            rest = digits(rest);
        }
        if let Some(fraction) = rest.strip_prefix('.') {
            rest = digits(fraction);
            if fraction.len() == rest.len() {
                return Err(message("Invalid digits after decimal point"));
            }
        }
        if let Some(exponent) = rest.strip_prefix(['e', 'E']) {
            let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
            let tail = digits(exponent);
            if tail.len() < exponent.len() {
                rest = tail;
            }
        }
        self.chars = rest.chars();
        Ok(Token::Literal)
    }
}

#[derive(Clone, Copy)]
enum Expect {
    Value,
    End,
    FirstKey,
    Key,
    Colon,
    ObjectEnd,
    FirstItem,
    Item,
    ArrayEnd,
}

/// None for syntactically valid JSON, even when a number or string cannot
/// be represented in serde_json. Otherwise the full message from JSON.parse.
pub fn syntax_error(text: &str) -> Option<Vec<u16>> {
    let mut input = Lexer {
        chars: text.chars(),
    };
    let mut parents = Vec::new();
    let mut state = Expect::Value;
    let detail = loop {
        let token = match input.next() {
            Ok(token) => token,
            Err(error) => break error,
        };
        match state {
            Expect::End => {
                if token == Token::Eof {
                    return None;
                } else {
                    break message("Unable to parse JSON string");
                }
            }
            Expect::Key | Expect::FirstKey => match token {
                Token::String => state = Expect::Colon,
                Token::Symbol('}') if matches!(state, Expect::FirstKey) => {
                    state = parents.pop().unwrap_or(Expect::End)
                }
                _ if matches!(state, Expect::Key) => {
                    break message("Property name must be a string literal");
                }
                _ => break message("Expected '}'"),
            },
            Expect::Colon => {
                if token != Token::Symbol(':') {
                    break message("Expected ':' before value in object property definition");
                }
                parents.push(Expect::ObjectEnd);
                state = Expect::Value;
            }
            Expect::ObjectEnd | Expect::ArrayEnd => {
                let object = matches!(state, Expect::ObjectEnd);
                if token == Token::Symbol(',') {
                    state = if object { Expect::Key } else { Expect::Item };
                } else if token == Token::Symbol(if object { '}' } else { ']' }) {
                    state = parents.pop().unwrap_or(Expect::End);
                } else {
                    break message(if object {
                        "Expected '}'"
                    } else {
                        "Expected ']'"
                    });
                }
            }
            Expect::FirstItem | Expect::Item | Expect::Value => {
                if !matches!(state, Expect::Value) {
                    if token == Token::Symbol(']') {
                        if matches!(state, Expect::Item) {
                            break message("Unexpected comma at the end of array expression");
                        }
                        state = parents.pop().unwrap_or(Expect::End);
                        continue;
                    }
                    parents.push(Expect::ArrayEnd);
                }
                state = match token {
                    Token::Symbol('{') => Expect::FirstKey,
                    Token::Symbol('[') => Expect::FirstItem,
                    Token::String | Token::Literal => parents.pop().unwrap_or(Expect::End),
                    Token::Name(name) => {
                        break message(&format!("Unexpected identifier \"{name}\""));
                    }
                    Token::Symbol(c) => break message(&format!("Unexpected token '{c}'")),
                    Token::Eof => break message("Unexpected EOF"),
                };
            }
        }
    };
    Some("JSON Parse error: ".encode_utf16().chain(detail).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_the_lexer_or_container_that_refused_the_token() {
        for (text, error) in [
            ("{", "Expected '}'"),
            ("{foo", "Expected '}'"),
            ("[", "Unexpected EOF"),
            ("nope", "Unexpected identifier \"nope\""),
            ("{ \"a\": 1,}", "Property name must be a string literal"),
            ("[1,]", "Unexpected comma at the end of array expression"),
            ("[1,", "Unexpected EOF"),
            ("[1 @]", "Unrecognized token '@'"),
            ("[1 false]", "Expected ']'"),
            ("true!", "Unrecognized token '!'"),
            ("1e+", "Unable to parse JSON string"),
            ("-.", "Invalid number"),
            ("1.e2", "Invalid digits after decimal point"),
            (
                "{ \"a\" 0}",
                "Expected ':' before value in object property definition",
            ),
            (r#""\u01""#, "\\u must be followed by 4 hex digits"),
            (r#""\x""#, "Invalid escape character x"),
            (
                "{\"k\":[{},[1,2],null]} more",
                "Unable to parse JSON string",
            ),
        ] {
            assert_eq!(
                syntax_error(text),
                Some(message(&format!("JSON Parse error: {error}"))),
                "{text}"
            );
        }
        for text in [
            "42",
            r#""\ud800""#,
            "1e999",
            r#" [ {}, [1,2], {"a":{"b":-1.2E+45}} ] "#,
        ] {
            assert_eq!(syntax_error(text), None, "{text}");
        }
        assert!(syntax_error("😀").unwrap().contains(&0xd83d));
    }
}
