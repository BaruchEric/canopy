//! A `multipart/form-data` body read into its fields, for `POST
//! /api/coordinator/new` (`newGoal()` in src/server/index.ts), where the Bun
//! server asks the runtime for `formData()`.
//!
//! The Bun server's answer turns on what Bun's own parser makes of a body,
//! so this reads one the way Bun 1.4 does, step for step, quirks included
//! (the tests hold what Bun answered for each body):
//! - the boundary is the content type's `boundary` parameter, as written up
//!   to the next `;`, in quotes or not, at most 72 bytes;
//! - the body must hold the closing `--boundary--`, and its last one ends
//!   the form;
//! - what lies before it is split on `--boundary\r\n`, and the piece before
//!   the first split is skipped;
//! - a part's header lines end at the first blank line, and each needs a
//!   colon while the part's name or file name is still unread;
//! - a `Content-Disposition` line gives the name and the file name, a part
//!   with no name is skipped, and one with a `filename` is a file;
//! - a value is the part's bytes less one closing line break, and a text
//!   value is read as UTF-8 with U+FFFD for what is not.
//!
//! A name is kept as written: the percent codes a form encoder puts in a
//! name (`%22`, `%0D`, `%0A`) are not decoded, as Bun does not decode them.
//!
//! One body is not read here: a content type that also names
//! `application/x-www-form-urlencoded`, which Bun reads as a URL-encoded
//! form. That is `TwoTypes`, and the route answers 501.

/// One field's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    /// A part with a `filename`. An empty `name` is a `filename=""`, which
    /// Bun hands over as a blob with no name.
    File {
        name: String,
        data: Vec<u8>,
    },
}

/// A form's fields in the order they were sent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Form {
    pub fields: Vec<(String, Part)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormError {
    /// `formData()` rejects
    Unreadable,
    /// the content type names a URL-encoded form too
    TwoTypes,
}

impl Form {
    /// `form.get(name)`: the first field of that name.
    pub fn get(&self, name: &str) -> Option<&Part> {
        self.fields.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// `form.getAll(name)`.
    pub fn get_all(&self, name: &str) -> Vec<&Part> {
        self.fields
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v)
            .collect()
    }
}

/// the longest boundary Bun's parser takes
const BOUNDARY_MAX: usize = 72;

fn starts_with_word(s: &str, word: &str) -> bool {
    s.len() >= word.len()
        && s.is_char_boundary(word.len())
        && s[..word.len()].eq_ignore_ascii_case(word)
}

/// The `boundary` parameter of a content type: the first one, its value as
/// written up to the next `;`. None for a value that opens a quote it does
/// not close, and for none at all.
pub fn boundary_of(content_type: &str) -> Option<String> {
    for param in content_type.split(';').skip(1) {
        let param = param.trim_start_matches([' ', '\t']);
        if !starts_with_word(param, "boundary=") {
            continue;
        }
        let value = &param["boundary=".len()..];
        if value.is_empty() {
            return None;
        }
        if let Some(quoted) = value.strip_prefix('"') {
            return quoted.strip_suffix('"').map(String::from);
        }
        return Some(value.to_string());
    }
    None
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    hay.windows(needle.len()).rposition(|w| w == needle)
}

/// A `Content-Disposition` line's value read for its `name` and
/// `filename`, on top of what earlier lines gave.
fn disposition(value: &[u8], name: &mut Vec<u8>, filename: &mut Option<Vec<u8>>) {
    let blank = |b: &u8| *b == b' ' || *b == b'\t';
    let trim = |mut v: &[u8], drop: &dyn Fn(&u8) -> bool| -> Vec<u8> {
        while v.first().is_some_and(drop) {
            v = &v[1..];
        }
        while v.last().is_some_and(drop) {
            v = &v[..v.len() - 1];
        }
        v.to_vec()
    };
    let mut value = trim(value, &blank);
    let word = b"form-data;";
    if value.len() >= word.len() && value[..word.len()].eq_ignore_ascii_case(word) {
        value = trim(&value[word.len()..], &blank);
    }
    while let Some(eq) = value.iter().position(|b| *b == b'=') {
        let key = trim(&value[..eq], &|b: &u8| blank(b) || *b == b';');
        let mut rest = &value[eq + 1..];
        if rest.first() == Some(&b'"') {
            rest = &rest[1..];
        }
        // up to the closing quote; a backslash keeps the quote after it
        let mut end = rest.len();
        let mut i = 0;
        while i < rest.len() {
            match rest[i] {
                b'"' => {
                    end = i;
                    break;
                }
                b'\\' if rest.get(i + 1) == Some(&b'"') => i += 1,
                _ => {}
            }
            i += 1;
        }
        let field = rest[..end].to_vec();
        let after = rest[(i + 1).min(rest.len())..].to_vec();
        if key.eq_ignore_ascii_case(b"name") {
            *name = field;
        } else if key.eq_ignore_ascii_case(b"filename") {
            *filename = Some(field);
        }
        if !name.is_empty() && filename.is_some() {
            break;
        }
        match after.iter().position(|b| *b == b';') {
            Some(semi) => value = after[semi + 1..].to_vec(),
            None => break,
        }
    }
}

/// The form in `body`, whose content type is `content_type`.
pub fn parse(content_type: &str, body: &[u8]) -> Result<Form, FormError> {
    if content_type
        .to_ascii_lowercase()
        .contains("application/x-www-form-urlencoded")
    {
        return Err(FormError::TwoTypes);
    }
    let boundary = boundary_of(content_type).ok_or(FormError::Unreadable)?;
    if boundary.len() > BOUNDARY_MAX {
        return Err(FormError::Unreadable);
    }
    let closing = format!("--{boundary}--").into_bytes();
    let end = rfind(body, &closing).ok_or(FormError::Unreadable)?;
    let mut rest = &body[..end];
    let separator = format!("--{boundary}\r\n").into_bytes();
    let mut form = Form::default();
    // the piece before the first separator is skipped
    let mut first = true;
    loop {
        let (chunk, more) = match find(rest, &separator) {
            Some(at) => (&rest[..at], Some(&rest[at + separator.len()..])),
            None => (rest, None),
        };
        if !first && let Some((name, part)) = part_of(chunk)? {
            form.fields.push((name, part));
        }
        first = false;
        match more {
            Some(next) => rest = next,
            None => return Ok(form),
        }
    }
}

/// One part between two boundaries: its name and value, None for a part
/// with no name.
fn part_of(chunk: &[u8]) -> Result<Option<(String, Part)>, FormError> {
    let header_end = find(chunk, b"\r\n\r\n").ok_or(FormError::Unreadable)?;
    let mut header = &chunk[..header_end + 2];
    let mut value = &chunk[header_end + 4..];
    let mut name: Vec<u8> = vec![];
    let mut filename: Option<Vec<u8>> = None;
    while !header.is_empty() && (filename.is_none() || name.is_empty()) {
        let line_end = find(header, b"\r\n").ok_or(FormError::Unreadable)?;
        let line = &header[..line_end];
        header = &header[line_end + 2..];
        let colon = line
            .iter()
            .position(|b| *b == b':')
            .ok_or(FormError::Unreadable)?;
        if line[..colon].eq_ignore_ascii_case(b"content-disposition") {
            disposition(&line[colon + 1..], &mut name, &mut filename);
        }
    }
    if name.is_empty() {
        return Ok(None);
    }
    if value.ends_with(b"\r\n") {
        value = &value[..value.len() - 2];
    }
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let part = match filename {
        Some(f) => Part::File {
            name: text(&f),
            data: value.to_vec(),
        },
        None => Part::Text(text(value)),
    };
    Ok(Some((text(&name), part)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TYPE: &str = "multipart/form-data; boundary=xx";

    fn one(head: &str, body: &str) -> String {
        format!("--xx\r\n{head}\r\n\r\n{body}\r\n--xx--\r\n")
    }

    fn text(name: &str, value: &str) -> (String, Part) {
        (name.to_string(), Part::Text(value.to_string()))
    }

    fn file(name: &str, file: &str, data: &str) -> (String, Part) {
        (
            name.to_string(),
            Part::File {
                name: file.to_string(),
                data: data.as_bytes().to_vec(),
            },
        )
    }

    fn fields(content_type: &str, body: &str) -> Result<Vec<(String, Part)>, FormError> {
        parse(content_type, body.as_bytes()).map(|f| f.fields)
    }

    #[test]
    fn reads_text_fields_and_files_in_order() {
        let body = "--xx\r\nContent-Disposition: form-data; name=\"goal\"\r\n\r\nship it\r\n--xx\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"a.txt\"\r\nContent-Type: application/octet-stream\r\n\r\nline\r\nmore\r\n--xx\r\nContent-Disposition: form-data; name=\"repos[]\"\r\n\r\nweb\r\n--xx\r\nContent-Disposition: form-data; name=\"repos[]\"\r\n\r\napi\r\n--xx--\r\n";
        let form = parse(TYPE, body.as_bytes()).unwrap();
        assert_eq!(form.get("goal"), Some(&Part::Text("ship it".into())));
        assert_eq!(
            form.get_all("files[]"),
            vec![&Part::File {
                name: "a.txt".into(),
                data: b"line\r\nmore".to_vec()
            }]
        );
        assert_eq!(
            form.get_all("repos[]"),
            vec![&Part::Text("web".into()), &Part::Text("api".into())]
        );
        assert_eq!(form.fields.len(), 4);
    }

    #[test]
    fn a_form_ends_at_its_last_closing_boundary_and_needs_one() {
        let goal = "Content-Disposition: form-data; name=\"goal\"";
        assert_eq!(fields(TYPE, "--xx--\r\n"), Ok(vec![]));
        assert_eq!(fields(TYPE, "--xx--"), Ok(vec![]));
        assert_eq!(fields(TYPE, ""), Err(FormError::Unreadable));
        assert_eq!(fields(TYPE, "goal=x"), Err(FormError::Unreadable));
        for cut in [
            "--xx\r\nContent-Disposition: form-data; name=\"goal\"\r\n\r\nship it",
            "--xx\r\nContent-Disposition: form-data; name=\"goal\"\r\n\r\nship it\r\n",
            "--xx\r\nContent-Disposition: form-data; name=\"goal\"\r\n\r\nship it\r\n--xx\r\n",
        ] {
            assert_eq!(fields(TYPE, cut), Err(FormError::Unreadable), "{cut}");
        }
        // no line break after the closing boundary, text before the first
        // boundary and after the last
        assert_eq!(
            fields(
                TYPE,
                "--xx\r\nContent-Disposition: form-data; name=\"goal\"\r\n\r\nship it\r\n--xx--"
            ),
            Ok(vec![text("goal", "ship it")])
        );
        assert_eq!(
            fields(TYPE, &format!("hello\r\n{}trailing", one(goal, "ship it"))),
            Ok(vec![text("goal", "ship it")])
        );
        assert_eq!(
            fields(TYPE, &format!("--xx--\r\n{}", one(goal, "v"))),
            Ok(vec![text("goal", "v")])
        );
        // the last closing boundary counts, so an earlier one is the value's
        assert_eq!(
            fields(TYPE, &format!("{}tail --xx-- more", one(goal, "v"))),
            Ok(vec![text("goal", "v\r\n--xx--\r\ntail ")])
        );
        assert_eq!(
            fields(
                TYPE,
                "--xx\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nsee --xx-- there\r\n--xx--\r\n"
            ),
            Ok(vec![text("a", "see --xx-- there")])
        );
        assert_eq!(
            fields(
                TYPE,
                "--xx\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n1--xx--"
            ),
            Ok(vec![text("a", "1")])
        );
    }

    #[test]
    fn parts_split_on_the_boundary_and_a_line_break_wherever_they_stand() {
        let goal = "Content-Disposition: form-data; name=\"goal\"";
        // the boundary inside a line is no split, at a line's end it is one
        assert_eq!(
            fields(TYPE, &one(goal, "see --xx here")),
            Ok(vec![text("goal", "see --xx here")])
        );
        assert_eq!(
            fields(TYPE, &one(goal, "see --xx\r\nmore")),
            Err(FormError::Unreadable)
        );
        // bare line feeds, and spaces after the boundary, make no part
        assert_eq!(
            fields(
                TYPE,
                "--xx\nContent-Disposition: form-data; name=\"goal\"\n\nship it\n--xx--\n"
            ),
            Ok(vec![])
        );
        assert_eq!(
            fields(
                TYPE,
                "--xx  \r\nContent-Disposition: form-data; name=\"goal\"\r\n\r\nship it\r\n--xx--\r\n"
            ),
            Ok(vec![])
        );
        assert_eq!(
            fields(
                TYPE,
                "--xx\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n1\n--xx\r\nContent-Disposition: form-data; name=\"b\"\r\n\r\n2\r\n--xx--\r\n"
            ),
            Ok(vec![text("a", "1\n"), text("b", "2")])
        );
        // a value loses one closing line break and no more
        assert_eq!(
            fields(TYPE, &one(goal, "x\r\n")),
            Ok(vec![text("goal", "x\r\n")])
        );
        assert_eq!(fields(TYPE, &one(goal, "")), Ok(vec![text("goal", "")]));
    }

    #[test]
    fn a_parts_header_lines_need_a_blank_line_and_a_colon_while_its_name_is_unread() {
        assert_eq!(
            fields(
                TYPE,
                "--xx\r\nContent-Disposition: form-data; name=\"goal\"\r\nship it\r\n--xx--\r\n"
            ),
            Err(FormError::Unreadable)
        );
        assert_eq!(
            fields(
                TYPE,
                &one(
                    "X-Bad\r\nContent-Disposition: form-data; name=\"goal\"",
                    "v"
                )
            ),
            Err(FormError::Unreadable)
        );
        assert_eq!(
            fields(
                TYPE,
                &one(
                    "Content-Disposition: form-data; name=\"goal\"\r\nX-Bad",
                    "v"
                )
            ),
            Err(FormError::Unreadable)
        );
        assert_eq!(
            fields(
                TYPE,
                "--xx\r\n\r\nContent-Disposition: form-data; name=\"goal\"\r\n\r\nv\r\n--xx--\r\n"
            ),
            Err(FormError::Unreadable)
        );
        // with the name and the file name read, the later lines are not
        assert_eq!(
            fields(
                TYPE,
                &one(
                    "Content-Disposition: form-data; name=\"goal\"; filename=\"f\"\r\nX-Bad",
                    "v"
                )
            ),
            Ok(vec![file("goal", "f", "v")])
        );
        assert_eq!(
            fields(
                TYPE,
                &one(
                    "Content-Type: text/plain\r\nContent-Disposition: form-data; name=\"goal\"",
                    "v"
                )
            ),
            Ok(vec![text("goal", "v")])
        );
        assert_eq!(
            fields(
                TYPE,
                &one(
                    "Content-Disposition: form-data; name=\"goal\"\r\nContent-Type: application/json",
                    "{}"
                )
            ),
            Ok(vec![text("goal", "{}")])
        );
    }

    #[test]
    fn a_part_with_no_name_is_skipped() {
        for head in [
            "Content-Type: text/plain",
            "Content-Disposition: form-data",
            "Content-Disposition: attachment; name=\"goal\"",
            "Content-Disposition: xform-data; name=\"goal\"",
            "Content-Disposition: form-data ; name=\"goal\"",
            "Content-Disposition: form-data name=\"goal\"",
            "Content-Disposition: form-data; form-data; name=\"goal\"",
            "Content-Disposition: form-data; filename=\"f\"",
            "Content-Disposition: form-data; name=\"\"; filename=\"f\"",
            " Content-Disposition: form-data; name=\"goal\"",
            "Content-Disposition : form-data; name=\"goal\"",
            "Content-Disposition: form-data;\x0bname=\"goal\"",
        ] {
            assert_eq!(fields(TYPE, &one(head, "v")), Ok(vec![]), "{head}");
        }
        assert_eq!(
            fields(
                TYPE,
                "--xx\r\nContent-Disposition: form-data\r\n\r\nskip\r\n--xx\r\nContent-Disposition: form-data; name=\"b\"\r\n\r\nv\r\n--xx--\r\n"
            ),
            Ok(vec![text("b", "v")])
        );
    }

    #[test]
    fn a_dispositions_name_and_file_name_as_bun_reads_them() {
        let cases: Vec<(&str, (String, Part))> = vec![
            (
                "content-disposition:form-data;name=\"goal\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: form-data; name=goal",
                text("goal", "v"),
            ),
            ("Content-Disposition: name=\"goal\"", text("goal", "v")),
            ("Content-Disposition:\tname=\"goal\"", text("goal", "v")),
            ("Content-Disposition: \tname=\"goal\"", text("goal", "v")),
            (
                "Content-Disposition: Form-Data; name=\"goal\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: FORM-DATA; NAME=\"goal\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: FORM-DATA;name=\"goal\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition:  form-data;  name=\"goal\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: form-data;\tname=\"goal\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition:\t form-data;\t name=\"goal\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: form-data; name\t=\"goal\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: form-data; name =\"goal\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: form-data;  ;; name=\"goal\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"goal\"\t",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"goal",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: form-data; x=\"1\"; name=\"goal\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: form-data; x=\"1\";\tname=\"goal\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"a;b\"",
                text("a;b", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"a%22b\"",
                text("a%22b", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"a%0D%0Ab\"",
                text("a%0D%0Ab", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"a\\\"b\"",
                text("a\\\"b", "v"),
            ),
            (
                "Content-Disposition: form-data; name = \"goal\"",
                text(" ", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"a\"; name=\"b\"",
                text("b", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"a\"\r\nContent-Disposition: form-data; name=\"b\"",
                text("b", "v"),
            ),
            // a value with no quote runs to the next quote on the line
            (
                "Content-Disposition: form-data; name=goal; filename=\"x\"",
                text("goal; filename=", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"goal\"; x=1; filename=\"f\"",
                text("goal", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"a\\\\\"; filename=\"f\"",
                text("a\\\\\"; filename=", "v"),
            ),
            // `filename*` is no file name
            (
                "Content-Disposition: form-data; name=\"file\"; filename*=UTF-8''a%20b.txt",
                text("file", "v"),
            ),
            (
                "Content-Disposition: form-data;name=\"goal\";filename=\"f\"",
                file("goal", "f", "v"),
            ),
            (
                "Content-Disposition:\tform-data; name=\"goal\"; filename=\"f\"",
                file("goal", "f", "v"),
            ),
            (
                "Content-Disposition: form-data; filename=\"n\"; name=\"file\"",
                file("file", "n", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"a\"x; filename=\"f\"",
                file("a", "f", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"a\"; filename=\"f\"; name=\"b\"",
                file("a", "f", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"a\"\r\nContent-Disposition: form-data; filename=\"f\"",
                file("a", "f", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"f\"; filename=\"a%22b%0Ac.txt\"",
                file("f", "a%22b%0Ac.txt", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"file\"; filename=\"C:\\\\dir\\\\a.txt\"",
                file("file", "C:\\\\dir\\\\a.txt", "v"),
            ),
            (
                "Content-Disposition: form-data; name=\"né\"; filename=\"ü.txt\"",
                file("né", "ü.txt", "v"),
            ),
            // an empty file name is a file all the same, with no name
            (
                "Content-Disposition: form-data; name=\"f\"; filename=\"\"",
                file("f", "", "v"),
            ),
        ];
        for (head, want) in cases {
            assert_eq!(fields(TYPE, &one(head, "v")), Ok(vec![want]), "{head}");
        }
    }

    #[test]
    fn a_text_value_reads_as_utf8_with_the_replacement_character() {
        let mut body = b"--xx\r\nContent-Disposition: form-data; name=\"goal\"\r\n\r\na".to_vec();
        body.extend([0xff, 0xfe]);
        body.extend(b"b\r\n--xx--\r\n");
        assert_eq!(
            parse(TYPE, &body).map(|f| f.fields),
            Ok(vec![text("goal", "a\u{fffd}\u{fffd}b")])
        );
    }

    #[test]
    fn the_boundary_is_the_content_types_first_boundary_parameter_as_written() {
        let goal = "Content-Disposition: form-data; name=\"goal\"";
        let with = |b: &str| format!("--{b}\r\n{goal}\r\n\r\nv\r\n--{b}--\r\n");
        let got = vec![text("goal", "v")];
        for (content_type, boundary) in [
            ("multipart/form-data; boundary=\"xx\"", "xx"),
            ("multipart/form-data;boundary=xx", "xx"),
            ("multipart/form-data;\tboundary=xx", "xx"),
            ("Multipart/Form-Data; Boundary=XxY", "XxY"),
            ("multipart/form-data; BOUNDARY=xx", "xx"),
            ("multipart/form-data; boundary=xx; charset=utf-8", "xx"),
            ("multipart/form-data; charset=utf-8; boundary=xx", "xx"),
            ("multipart/form-data; boundary=\"xx\"; charset=utf-8", "xx"),
            ("multipart/form-data; boundary=\"x x\"", "x x"),
            ("multipart/form-data; note=aboundary=zz; boundary=xx", "xx"),
        ] {
            assert_eq!(
                fields(content_type, &with(boundary)),
                Ok(got.clone()),
                "{content_type}"
            );
        }
        for content_type in [
            "multipart/form-data",
            "multipart/form-data; boundary=",
            "multipart/form-data; boundary = xx",
            "multipart/form-data; boundary=\"xx",
            "multipart/form-data; boundary=\"",
            "multipart/form-data; boundary=\"\"",
            "multipart/form-data; boundary=\"x;x\"",
            "multipart/form-data; xboundary=xx",
            // the first boundary parameter is the one, and its value is not
            // trimmed
            "multipart/form-data; boundary=aa; boundary=xx",
            "multipart/form-data; boundary=xx ; charset=utf-8",
            "multipart/form-data; boundary=\"xx\" ; charset=utf-8",
            "multipart/form-data; boundary=xx, text/plain",
        ] {
            assert_eq!(
                fields(content_type, &with("xx")),
                Err(FormError::Unreadable),
                "{content_type}"
            );
        }
        // 72 bytes is the longest
        let (fits, long) = ("b".repeat(72), "b".repeat(73));
        assert_eq!(
            fields(
                &format!("multipart/form-data; boundary={fits}"),
                &with(&fits)
            ),
            Ok(got)
        );
        assert_eq!(
            fields(
                &format!("multipart/form-data; boundary={long}"),
                &with(&long)
            ),
            Err(FormError::Unreadable)
        );
    }

    #[test]
    fn a_content_type_that_names_a_url_encoded_form_too_is_not_read() {
        let body = one("Content-Disposition: form-data; name=\"goal\"", "v");
        for content_type in [
            "multipart/form-data; boundary=xx; note=application/x-www-form-urlencoded",
            "multipart/form-data; boundary=xx; note=APPLICATION/X-WWW-FORM-URLENCODED",
        ] {
            assert_eq!(
                fields(content_type, &body),
                Err(FormError::TwoTypes),
                "{content_type}"
            );
        }
    }
}
