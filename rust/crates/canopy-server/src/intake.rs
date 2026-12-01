//! A project's form, read (`readIntake` and `clipLabel` in
//! `src/server/incubator.ts`).
//!
//! The TypeScript hands the request to Bun's `req.formData()`. There is no
//! multipart crate here, so this file reads the form itself, and it reads it
//! the way Bun 1.4.5 was measured to (the table of cases is above the tests).
//! Bun's reader is not the one the RFCs describe:
//!
//! - The form ends at the last `--boundary--` anywhere in the body, and the
//!   parts are whatever lies between `--boundary\r\n` lines. Neither needs a
//!   line break before it. What comes before the first such line is dropped.
//! - A part's headers are read only until both a name and a filename are
//!   known. A browser writes `Content-Disposition` first, so the
//!   `Content-Type` under it is never read: the file's type is then taken
//!   from its extension (Bun's own table, `BUN_TYPES`), and failing that
//!   from its first bytes. A `Content-Type` written above the disposition is
//!   kept as sent.
//! - A name or a filename of eight bytes or fewer ends at its first NUL.
//! - A request type that names `application/x-www-form-urlencoded` anywhere
//!   is read as that, even when it starts `multipart/form-data`.
//!
//! Where Bun throws, `read_intake` answers the 400 the TypeScript does.
//! Nothing measured was too irregular to copy: the reader was run against
//! Bun on over 170,000 generated forms, well formed and broken, and on
//! every extension of the table in three cases, and answered the same on
//! all of them.
//!
//! Two answers still differ, neither in how the form is read. A label cut
//! inside a surrogate pair holds U+FFFD where JavaScript holds half the pair
//! (`clip_label`). And a body that fails mid-read is the 413 here, because
//! `body_up_to` does not tell a failed read from a long one, where Bun's
//! `formData()` throws and the TypeScript answers the 400.

use axum::body::Body;
use axum::http::HeaderMap;
use canopy_core::incubator::{IncubatorError, Intake, IntakeFile};
use canopy_core::js::{number_of, slice_units};
use canopy_core::pathx::js_trim;
use canopy_core::sprout::INPUT_TOTAL_MAX;

/// a little over the inputs' cap, for the form's own framing
pub const BODY_MAX: usize = INPUT_TOTAL_MAX + 1024 * 1024;

/// how many links, and how many files, one intake may carry
pub const INTAKE_FIELDS_MAX: usize = 50;
/// a file's name as canopy keeps it, its extension kept
pub const LABEL_MAX: usize = 200;

/// `clipLabel`: a name cut to `LABEL_MAX` UTF-16 code units, its extension
/// kept, since the extension is how a markdown file is told apart. A cut that
/// lands inside a surrogate pair leaves U+FFFD where JavaScript leaves half
/// the pair.
pub fn clip_label(name: &str) -> String {
    let len = name.encode_utf16().count();
    if len <= LABEL_MAX {
        return name.to_string();
    }
    // `lastIndexOf(".")` in code units; a dot is never half of a pair
    let dot = name.rfind('.').map(|at| name[..at].encode_utf16().count());
    let ext = match dot {
        Some(dot) if dot > 0 && len - dot <= 16 => slice_units(name, dot, None),
        _ => String::new(),
    };
    let keep = LABEL_MAX - ext.encode_utf16().count();
    slice_units(name, 0, Some(keep)) + &ext
}

/// `readIntake`: the checks in the TypeScript's order, with its statuses and
/// words.
pub async fn read_intake(headers: &HeaderMap, body: Body) -> Result<Intake, IncubatorError> {
    // `headers.get` joins a header sent twice with ", "; Bun's form reader
    // goes by the first one alone
    let types: Vec<&[u8]> = headers
        .get_all("content-type")
        .iter()
        .map(|v| trim(v.as_bytes(), b" \t"))
        .collect();
    if !starts_with_ci(&types.join(&b", "[..]), b"multipart/form-data") {
        return Err(IncubatorError::new(
            415,
            "send a project as multipart/form-data",
        ));
    }
    // `Number(header ?? "0") > BODY_MAX`: a length that is no number is NaN,
    // which is over nothing
    let length = headers.get("content-length").map_or(0.0, |v| {
        number_of(
            &v.as_bytes()
                .iter()
                .map(|&b| char::from(b))
                .collect::<String>(),
        )
    });
    let over = || IncubatorError::new(413, "a project's inputs come to over 100 MB");
    if length > BODY_MAX as f64 {
        return Err(over());
    }
    let Some(bytes) = crate::body::body_up_to(headers, body, BODY_MAX).await else {
        return Err(over());
    };
    let Some(form) = form_entries(types.first().copied().unwrap_or_default(), &bytes) else {
        return Err(IncubatorError::new(400, "the form could not be read"));
    };
    intake_of(form)
}

/// What a form's entry holds: a string, or a file with the name and the type
/// Bun gives it.
#[derive(Debug, PartialEq, Eq)]
enum Held {
    Text(String),
    File {
        name: String,
        media_type: String,
        data: Vec<u8>,
    },
}

/// `FormData`'s entries, in the order they were sent.
type Form = Vec<(String, Held)>;

/// The rest of `readIntake`, from the form on.
fn intake_of(form: Form) -> Result<Intake, IncubatorError> {
    // `getAll("file")` then `getAll("files[]")`, and the same for the links
    let (mut file, mut files, mut url, mut urls) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut text: Vec<String> = Vec::new();
    // `form.get`: the first entry of that name, whatever it holds
    let (mut repo, mut via): (Option<Held>, Option<Held>) = (None, None);
    for (name, held) in form {
        match (name.as_str(), held) {
            ("file", held) => file.push(held),
            ("files[]", held) => files.push(held),
            // a file among the links or the words is skipped
            ("url", Held::Text(s)) => url.push(s),
            ("urls[]", Held::Text(s)) => urls.push(s),
            ("text", Held::Text(s)) => text.push(s),
            ("repo", held) if repo.is_none() => repo = Some(held),
            ("via", held) if via.is_none() => via = Some(held),
            _ => {}
        }
    }
    // the count is of every entry under the two names, strings included
    file.append(&mut files);
    if file.len() > INTAKE_FIELDS_MAX {
        return Err(IncubatorError::new(
            400,
            format!("at most {INTAKE_FIELDS_MAX} files at a time"),
        ));
    }
    url.append(&mut urls);
    if url.len() > INTAKE_FIELDS_MAX {
        return Err(IncubatorError::new(
            400,
            format!("at most {INTAKE_FIELDS_MAX} links at a time"),
        ));
    }
    let files = file
        .into_iter()
        .filter_map(|held| match held {
            // a string among the files is skipped
            Held::Text(_) => None,
            Held::File {
                name,
                media_type,
                data,
            } => Some(IntakeFile {
                // `v.name || "upload"`
                label: clip_label(if name.is_empty() { "upload" } else { &name }),
                media_type,
                data,
            }),
        })
        .collect();
    let repo = match repo {
        Some(Held::Text(s)) if !js_trim(&s).is_empty() => Some(s),
        _ => None,
    };
    let via = match via {
        Some(Held::Text(s)) if s == "cli" => "cli",
        _ => "sheet",
    };
    Ok(Intake {
        text: text.join("\n\n"),
        urls: url,
        files,
        repo,
        via: via.to_string(),
    })
}

/// `req.formData()`: the entries of a body under a request type, or `None`
/// where Bun throws.
fn form_entries(content_type: &[u8], body: &[u8]) -> Option<Form> {
    if contains_ci(content_type, b"application/x-www-form-urlencoded") {
        return Some(urlencoded(body));
    }
    if !contains_ci(content_type, b"multipart/form-data") {
        return None;
    }
    multipart(body, boundary_of(content_type)?)
}

/// A urlencoded body: read as text first (a byte that is not UTF-8 becomes
/// U+FFFD before any `%XX` is decoded, and one leading BOM goes), then split
/// as the URL standard splits it.
fn urlencoded(body: &[u8]) -> Form {
    let text = String::from_utf8_lossy(body);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    form_urlencoded::parse(text.as_bytes())
        .map(|(k, v)| (k.into_owned(), Held::Text(v.into_owned())))
        .collect()
}

/// The request type's boundary. Bun walks the type past quoted strings (a
/// backslash inside one takes the next byte with it) and takes the first
/// parameter after a `;` that starts `boundary=`, in any case. The value
/// runs to the next `;`, quoted or not, and a quoted one must end right
/// there in a quote. `None` where Bun finds no boundary.
fn boundary_of(content_type: &[u8]) -> Option<&[u8]> {
    let mut quoted = false;
    let mut at = 0;
    while at < content_type.len() {
        let byte = content_type[at];
        if quoted {
            match byte {
                b'\\' => at += 1,
                b'"' => quoted = false,
                _ => {}
            }
        } else if byte == b'"' {
            quoted = true;
        } else if byte == b';' {
            let rest = &content_type[at + 1..];
            let rest = &rest[rest
                .iter()
                .take_while(|&&b| b == b' ' || b == b'\t')
                .count()..];
            if starts_with_ci(rest, b"boundary=") {
                let value = &rest[b"boundary=".len()..];
                if value.is_empty() {
                    return None;
                }
                let end = value.iter().position(|&b| b == b';').unwrap_or(value.len());
                if value[0] != b'"' {
                    return Some(&value[..end]);
                }
                return (end > 1 && value[end - 1] == b'"').then(|| &value[1..end - 1]);
            }
        }
        at += 1;
    }
    None
}

/// The longest boundary Bun takes: `--boundary--` has to fit its 76 bytes.
const BOUNDARY_MAX: usize = 72;

/// A multipart body's entries, or `None` where Bun throws: no closing
/// boundary, a boundary too long, a part with no blank line after its
/// headers, a header line with no colon.
fn multipart(body: &[u8], boundary: &[u8]) -> Option<Form> {
    if boundary.len() > BOUNDARY_MAX {
        return None;
    }
    let closing = [b"--", boundary, b"--"].concat();
    let line = [b"--", boundary, b"\r\n"].concat();
    // the last closing boundary ends the form, wherever it is
    let mut rest = &body[..rfind(body, &closing)?];
    let mut form = Form::new();
    // what is before the first boundary line is no part
    let mut first = true;
    loop {
        let (chunk, after) = match find(rest, &line) {
            Some(at) => (&rest[..at], Some(&rest[at + line.len()..])),
            None => (rest, None),
        };
        if !first && let Some(entry) = part(chunk)? {
            form.push(entry);
        }
        first = false;
        match after {
            Some(after) => rest = after,
            None => return Some(form),
        }
    }
}

/// One part: `Err`-like `None` where Bun throws, `Some(None)` for a part
/// with no name, which Bun leaves out.
fn part(chunk: &[u8]) -> Option<Option<(String, Held)>> {
    let blank = find(chunk, b"\r\n\r\n")?;
    let mut headers = &chunk[..blank + 2];
    let data = &chunk[blank + 4..];
    let mut name: &[u8] = b"";
    let mut filename: Option<&[u8]> = None;
    let mut content_type: &[u8] = b"";
    // the headers are read only until the name and the filename are known
    while !headers.is_empty() && (filename.is_none() || short(name).is_empty()) {
        let end = find(headers, b"\r\n")?;
        let (line, after) = (&headers[..end], &headers[end + 2..]);
        headers = after;
        let colon = line.iter().position(|&b| b == b':')?;
        let (key, value) = (&line[..colon], &line[colon + 1..]);
        if key.eq_ignore_ascii_case(b"content-disposition") {
            disposition(value, &mut name, &mut filename);
        } else if content_type.is_empty() && key.eq_ignore_ascii_case(b"content-type") {
            // a type with a byte outside tab and printable ASCII is no type,
            // and a later header may still name one
            let value = trim(value, b"; \t");
            if value
                .iter()
                .all(|&b| b == b'\t' || (0x20..=0x7e).contains(&b))
            {
                content_type = value;
            }
        }
    }
    let name = short(name);
    if name.is_empty() {
        return Some(None);
    }
    let name = String::from_utf8_lossy(name).into_owned();
    // one line break before the next boundary is the part's own
    let data = data.strip_suffix(b"\r\n").unwrap_or(data);
    let Some(filename) = filename else {
        // a string: UTF-8 with one leading BOM dropped, whatever type the part names
        let text = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
        return Some(Some((
            name,
            Held::Text(String::from_utf8_lossy(text).into_owned()),
        )));
    };
    let filename = short(filename);
    let media_type = if !content_type.is_empty() {
        String::from_utf8_lossy(content_type).into_owned()
    } else {
        type_by_extension(filename)
            .or_else(|| sniffed(data))
            .unwrap_or_default()
            .to_string()
    };
    Some(Some((
        name,
        Held::File {
            name: String::from_utf8_lossy(filename).into_owned(),
            media_type,
            data: data.to_vec(),
        },
    )))
}

/// A `Content-Disposition` value's `name` and `filename`, as Bun picks them
/// out: `key=value` pairs, a value running from an optional opening quote to
/// the next quote (one after a backslash does not count) or the line's end,
/// never to a `;`. After a value the reader skips to past the next `;`, and
/// stops where there is none or once it has both.
fn disposition<'a>(value: &'a [u8], name: &mut &'a [u8], filename: &mut Option<&'a [u8]>) {
    let mut rest = trim(value, b" \t");
    if starts_with_ci(rest, b"form-data;") {
        rest = trim(&rest[b"form-data;".len()..], b" \t");
    }
    while let Some(equals) = rest.iter().position(|&b| b == b'=') {
        let key = trim(&rest[..equals], b" ;\t");
        rest = &rest[equals + 1..];
        rest = rest.strip_prefix(b"\"").unwrap_or(rest);
        let mut end = 0;
        while end < rest.len() && rest[end] != b'"' {
            if rest[end] == b'\\' && rest.get(end + 1) == Some(&b'"') {
                end += 1;
            }
            end += 1;
        }
        let end = end.min(rest.len());
        let held = &rest[..end];
        rest = &rest[(end + 1).min(rest.len())..];
        if key.eq_ignore_ascii_case(b"name") {
            *name = held;
        } else if key.eq_ignore_ascii_case(b"filename") {
            *filename = Some(held);
        }
        // Bun asks here whether the name's eight bytes are all zero, not
        // whether it is empty once cut at a NUL
        let named = name.len() > 8 || name.iter().any(|&b| b != 0);
        if named && filename.is_some() {
            return;
        }
        match rest.iter().position(|&b| b == b';') {
            Some(semi) => rest = &rest[semi + 1..],
            None => return,
        }
    }
}

/// A name or a filename as Bun keeps it: one of eight bytes or fewer sits in
/// a word of its own and ends at its first NUL. Eight bytes ending in one of
/// 0x80 and up do not fit the word, and stay whole like a longer one.
fn short(value: &[u8]) -> &[u8] {
    let inline = value.len() < 8 || (value.len() == 8 && value[7] < 0x80);
    match value.iter().position(|&b| b == 0) {
        Some(nul) if inline => &value[..nul],
        _ => value,
    }
}

/// The type Bun gives a file by its name: the extension of the last path
/// segment (trailing slashes dropped, a leading dot no extension), in any
/// case, looked up in `BUN_TYPES`.
fn type_by_extension(filename: &[u8]) -> Option<&'static str> {
    let end = filename.iter().rposition(|&b| b != b'/')? + 1;
    let base = match filename[..end].iter().rposition(|&b| b == b'/') {
        Some(slash) => &filename[slash + 1..end],
        None => &filename[..end],
    };
    let dot = base.iter().rposition(|&b| b == b'.').filter(|&at| at > 0)?;
    let ext = &base[dot + 1..];
    BUN_TYPES.lines().find_map(|line| {
        let mut words = line.split(' ');
        let media_type = words.next()?;
        words
            .any(|w| w.as_bytes().eq_ignore_ascii_case(ext))
            .then_some(media_type)
    })
}

/// The type Bun gives a file by its first bytes, when its name says nothing:
/// these five image formats and no other (GIF87a is not among them).
fn sniffed(data: &[u8]) -> Option<&'static str> {
    const MAGIC: [(&[u8], &str); 6] = [
        (b"BM", "image/bmp"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (b"GIF89a", "image/gif"),
        (b"II*\0", "image/tiff"),
        (b"MM\0*", "image/tiff"),
    ];
    MAGIC
        .iter()
        .find(|(magic, _)| data.starts_with(magic))
        .map(|&(_, media_type)| media_type)
}

/// `bytes` without the leading and trailing bytes that are in `set`.
fn trim<'a>(bytes: &'a [u8], set: &[u8]) -> &'a [u8] {
    let start = bytes
        .iter()
        .position(|b| !set.contains(b))
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !set.contains(b))
        .map_or(start, |at| at + 1);
    &bytes[start..end]
}

fn starts_with_ci(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn contains_ci(bytes: &[u8], needle: &[u8]) -> bool {
    bytes
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Where `needle` first starts in `hay`. A needle here is never empty.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let (&first, tail) = needle.split_first()?;
    let mut from = 0;
    while let Some(at) = hay[from..].iter().position(|&b| b == first) {
        let start = from + at;
        if hay[start + 1..].starts_with(tail) {
            return Some(start);
        }
        from = start + 1;
    }
    None
}

/// Where `needle` last starts in `hay`.
fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let (&first, tail) = needle.split_first()?;
    let mut to = hay.len();
    while let Some(start) = hay[..to].iter().rposition(|&b| b == first) {
        if hay[start + 1..].starts_with(tail) {
            return Some(start);
        }
        to = start;
    }
    None
}

/// Bun 1.4.5's types by extension, one type a line with its extensions
/// after it. Measured, not copied. The keys of Bun's own table sit end to end
/// in its binary, and every run of characters from there went through
/// `req.formData()` as an extension. So did every extension of up to five
/// characters over `a-z0-9-_+`, and every one in mime-db. The three agree on
/// these 1184. Bun cuts mime-db's `n-gage`, `sfd-hdstx`, `vbox-extpack` and
/// `disposition-notification` one character after the dash.
const BUN_TYPES: &str = "\
application/andrew-inset ez\n\
application/applixware aw\n\
application/atom+xml atom\n\
application/atomcat+xml atomcat\n\
application/atomdeleted+xml atomdeleted\n\
application/atomsvc+xml atomsvc\n\
application/atsc-dwd+xml dwd\n\
application/atsc-held+xml held\n\
application/atsc-rsat+xml rsat\n\
application/calendar+xml xcs\n\
application/ccxml+xml ccxml\n\
application/cdfx+xml cdfx\n\
application/cdmi-capability cdmia\n\
application/cdmi-container cdmic\n\
application/cdmi-domain cdmid\n\
application/cdmi-object cdmio\n\
application/cdmi-queue cdmiq\n\
application/cpl+xml cpl\n\
application/cu-seeme cu\n\
application/dash+xml mpd\n\
application/davmount+xml davmount\n\
application/docbook+xml dbk\n\
application/dssc+der dssc\n\
application/dssc+xml xdssc\n\
application/ecmascript ecma es\n\
application/emma+xml emma\n\
application/emotionml+xml emotionml\n\
application/epub+zip epub\n\
application/exi exi\n\
application/express exp\n\
application/fdt+xml fdt\n\
application/font-tdpfr pfr\n\
application/geo+json geojson\n\
application/gml+xml gml\n\
application/gpx+xml gpx\n\
application/gxf gxf\n\
application/gzip gz\n\
application/hjson hjson\n\
application/hyperstudio stk\n\
application/inkml+xml ink inkml\n\
application/ipfix ipfix\n\
application/its+xml its\n\
application/java-archive ear jar war\n\
application/java-serialized-object ser\n\
application/java-vm class\n\
application/json5 json5\n\
application/json;charset=utf-8 json map\n\
application/jsonml+json jsonml\n\
application/ld+json jsonld\n\
application/lgr+xml lgr\n\
application/lost+xml lostxml\n\
application/mac-binhex40 hqx\n\
application/mac-compactpro cpt\n\
application/mads+xml mads\n\
application/manifest+json webmanifest\n\
application/marc mrc\n\
application/marcxml+xml mrcx\n\
application/mathematica ma mb nb\n\
application/mathml+xml mathml\n\
application/mbox mbox\n\
application/media-policy-dataset+xml mpf\n\
application/mediaservercontrol+xml mscml\n\
application/metalink+xml metalink\n\
application/metalink4+xml meta4\n\
application/mets+xml mets\n\
application/mmt-aei+xml maei\n\
application/mmt-usd+xml musd\n\
application/mods+xml mods\n\
application/mp21 m21 mp21\n\
application/mp4 m4p mp4s\n\
application/msword doc dot\n\
application/mxf mxf\n\
application/n-quads nq\n\
application/n-triples nt\n\
application/octet-stream bin bpk buffer deploy dist distz dms dump elc img lrf mar msm msp pkg so\n\
application/oda oda\n\
application/oebps-package+xml opf\n\
application/ogg ogx\n\
application/omdoc+xml omdoc\n\
application/onenote onepkg onetmp onetoc onetoc2\n\
application/oxps oxps\n\
application/p2p-overlay+xml relo\n\
application/patch-ops-error+xml xer\n\
application/pdf pdf\n\
application/pgp-encrypted pgp\n\
application/pgp-signature asc sig\n\
application/pics-rules prf\n\
application/pkcs10 p10\n\
application/pkcs7-mime p7c p7m\n\
application/pkcs7-signature p7s\n\
application/pkcs8 p8\n\
application/pkix-cert cer\n\
application/pkix-crl crl\n\
application/pkix-pkipath pkipath\n\
application/pkixcmp pki\n\
application/pls+xml pls\n\
application/postscript ai eps ps\n\
application/provenance+xml provx\n\
application/prs.cww cww\n\
application/pskc+xml pskcxml\n\
application/raml+yaml raml\n\
application/rdf+xml owl rdf\n\
application/reginfo+xml rif\n\
application/relax-ng-compact-syntax rnc\n\
application/resource-lists+xml rl\n\
application/resource-lists-diff+xml rld\n\
application/rls-services+xml rs\n\
application/route-apd+xml rapd\n\
application/route-s-tsid+xml sls\n\
application/route-usd+xml rusd\n\
application/rpki-ghostbusters gbr\n\
application/rpki-manifest mft\n\
application/rpki-roa roa\n\
application/rsd+xml rsd\n\
application/rss+xml rss\n\
application/sbml+xml sbml\n\
application/scvp-cv-request scq\n\
application/scvp-cv-response scs\n\
application/scvp-vp-request spq\n\
application/scvp-vp-response spp\n\
application/sdp sdp\n\
application/senml+xml senmlx\n\
application/sensml+xml sensmlx\n\
application/set-payment-initiation setpay\n\
application/set-registration-initiation setreg\n\
application/shf+xml shf\n\
application/sieve sieve siv\n\
application/smil+xml smi smil\n\
application/sparql-query rq\n\
application/sparql-results+xml srx\n\
application/srgs gram\n\
application/srgs+xml grxml\n\
application/sru+xml sru\n\
application/ssdl+xml ssdl\n\
application/ssml+xml ssml\n\
application/swid+xml swidtag\n\
application/tei+xml tei teicorpus\n\
application/thraud+xml tfi\n\
application/timestamped-data tsd\n\
application/toml toml\n\
application/trig trig\n\
application/ttml+xml ttml\n\
application/ubjson ubj\n\
application/urc-ressheet+xml rsheet\n\
application/urc-targetdesc+xml td\n\
application/vnd.1000minds.decision-model+xml 1km\n\
application/vnd.3gpp.pic-bw-large plb\n\
application/vnd.3gpp.pic-bw-small psb\n\
application/vnd.3gpp.pic-bw-var pvb\n\
application/vnd.3gpp2.tcap tcap\n\
application/vnd.3m.post-it-notes pwn\n\
application/vnd.accpac.simply.aso aso\n\
application/vnd.accpac.simply.imp imp\n\
application/vnd.acucobol acu\n\
application/vnd.acucorp acutc atc\n\
application/vnd.adobe.air-application-installer-package+zip air\n\
application/vnd.adobe.formscentral.fcdt fcdt\n\
application/vnd.adobe.fxp fxp fxpl\n\
application/vnd.adobe.xdp+xml xdp\n\
application/vnd.adobe.xfdf xfdf\n\
application/vnd.age age\n\
application/vnd.ahead.space ahead\n\
application/vnd.airzip.filesecure.azf azf\n\
application/vnd.airzip.filesecure.azs azs\n\
application/vnd.amazon.ebook azw\n\
application/vnd.americandynamics.acc acc\n\
application/vnd.amiga.ami ami\n\
application/vnd.android.package-archive apk\n\
application/vnd.anser-web-certificate-issue-initiation cii\n\
application/vnd.anser-web-funds-transfer-initiation fti\n\
application/vnd.antix.game-component atx\n\
application/vnd.apple.installer+xml mpkg\n\
application/vnd.apple.mpegurl m3u8\n\
application/vnd.apple.pkpass pkpass\n\
application/vnd.aristanetworks.swi swi\n\
application/vnd.astraea-software.iota iota\n\
application/vnd.audiograph aep\n\
application/vnd.balsamiq.bmml+xml bmml\n\
application/vnd.blueice.multipass mpm\n\
application/vnd.bmi bmi\n\
application/vnd.businessobjects rep\n\
application/vnd.chemdraw+xml cdxml\n\
application/vnd.chipnuts.karaoke-mmd mmd\n\
application/vnd.cinderella cdy\n\
application/vnd.citationstyles.style+xml csl\n\
application/vnd.claymore cla\n\
application/vnd.cloanto.rp9 rp9\n\
application/vnd.clonk.c4group c4d c4f c4g c4p c4u\n\
application/vnd.cluetrust.cartomobile-config c11amc\n\
application/vnd.cluetrust.cartomobile-config-pkg c11amz\n\
application/vnd.commonspace csp\n\
application/vnd.contact.cmsg cdbcmsg\n\
application/vnd.cosmocaller cmc\n\
application/vnd.crick.clicker clkx\n\
application/vnd.crick.clicker.keyboard clkk\n\
application/vnd.crick.clicker.palette clkp\n\
application/vnd.crick.clicker.template clkt\n\
application/vnd.crick.clicker.wordbank clkw\n\
application/vnd.criticaltools.wbs+xml wbs\n\
application/vnd.ctc-posml pml\n\
application/vnd.cups-ppd ppd\n\
application/vnd.curl.car car\n\
application/vnd.curl.pcurl pcurl\n\
application/vnd.dart dart\n\
application/vnd.data-vision.rdz rdz\n\
application/vnd.dbf dbf\n\
application/vnd.dece.data uvd uvf uvvd uvvf\n\
application/vnd.dece.ttml+xml uvt uvvt\n\
application/vnd.dece.unspecified uvvx uvx\n\
application/vnd.dece.zip uvvz uvz\n\
application/vnd.denovo.fcselayout-link fe_launch\n\
application/vnd.dna dna\n\
application/vnd.dolby.mlp mlp\n\
application/vnd.dpgraph dpg\n\
application/vnd.dreamfactory dfac\n\
application/vnd.ds-keypoint kpxx\n\
application/vnd.dvb.ait ait\n\
application/vnd.dvb.service svc\n\
application/vnd.dynageo geo\n\
application/vnd.ecowin.chart mag\n\
application/vnd.enliven nml\n\
application/vnd.epson.esf esf\n\
application/vnd.epson.msf msf\n\
application/vnd.epson.quickanime qam\n\
application/vnd.epson.salt slt\n\
application/vnd.epson.ssf ssf\n\
application/vnd.eszigno3+xml es3 et3\n\
application/vnd.ezpix-album ez2\n\
application/vnd.ezpix-package ez3\n\
application/vnd.fdf fdf\n\
application/vnd.fdsn.mseed mseed\n\
application/vnd.fdsn.seed dataless seed\n\
application/vnd.flographit gph\n\
application/vnd.fluxtime.clip ftc\n\
application/vnd.framemaker book fm frame maker\n\
application/vnd.frogans.fnc fnc\n\
application/vnd.frogans.ltf ltf\n\
application/vnd.fsc.weblaunch fsc\n\
application/vnd.fujitsu.oasys oas\n\
application/vnd.fujitsu.oasys2 oa2\n\
application/vnd.fujitsu.oasys3 oa3\n\
application/vnd.fujitsu.oasysgp fg5\n\
application/vnd.fujitsu.oasysprs bh2\n\
application/vnd.fujixerox.ddd ddd\n\
application/vnd.fujixerox.docuworks xdw\n\
application/vnd.fujixerox.docuworks.binder xbd\n\
application/vnd.fuzzysheet fzs\n\
application/vnd.genomatix.tuxedo txd\n\
application/vnd.geogebra.file ggb\n\
application/vnd.geogebra.tool ggt\n\
application/vnd.geometry-explorer gex gre\n\
application/vnd.geonext gxt\n\
application/vnd.geoplan g2w\n\
application/vnd.geospace g3w\n\
application/vnd.gmx gmx\n\
application/vnd.google-apps.document gdoc\n\
application/vnd.google-apps.presentation gslides\n\
application/vnd.google-apps.spreadsheet gsheet\n\
application/vnd.google-earth.kml+xml kml\n\
application/vnd.google-earth.kmz kmz\n\
application/vnd.grafeq gqf gqs\n\
application/vnd.groove-account gac\n\
application/vnd.groove-help ghf\n\
application/vnd.groove-identity-message gim\n\
application/vnd.groove-injector grv\n\
application/vnd.groove-tool-message gtm\n\
application/vnd.groove-tool-template tpl\n\
application/vnd.groove-vcard vcg\n\
application/vnd.hal+xml hal\n\
application/vnd.handheld-entertainment+xml zmm\n\
application/vnd.hbci hbci\n\
application/vnd.hhe.lesson-player les\n\
application/vnd.hp-hpgl hpgl\n\
application/vnd.hp-hpid hpid\n\
application/vnd.hp-hps hps\n\
application/vnd.hp-jlyt jlt\n\
application/vnd.hp-pcl pcl\n\
application/vnd.hp-pclxl pclxl\n\
application/vnd.hydrostatix.sof-data sfd-h\n\
application/vnd.ibm.minipay mpy\n\
application/vnd.ibm.modcap afp list3820 listafp\n\
application/vnd.ibm.rights-management irm\n\
application/vnd.ibm.secure-container sc\n\
application/vnd.iccprofile icc icm\n\
application/vnd.igloader igl\n\
application/vnd.immervision-ivp ivp\n\
application/vnd.immervision-ivu ivu\n\
application/vnd.insors.igm igm\n\
application/vnd.intercon.formnet xpw xpx\n\
application/vnd.intergeo i2g\n\
application/vnd.intu.qbo qbo\n\
application/vnd.intu.qfx qfx\n\
application/vnd.ipunplugged.rcprofile rcprofile\n\
application/vnd.irepository.package+xml irp\n\
application/vnd.is-xpr xpr\n\
application/vnd.isac.fcs fcs\n\
application/vnd.jam jam\n\
application/vnd.jcp.javame.midlet-rms rms\n\
application/vnd.jisp jisp\n\
application/vnd.joost.joda-archive joda\n\
application/vnd.kahootz ktr ktz\n\
application/vnd.kde.karbon karbon\n\
application/vnd.kde.kchart chrt\n\
application/vnd.kde.kformula kfo\n\
application/vnd.kde.kivio flw\n\
application/vnd.kde.kontour kon\n\
application/vnd.kde.kpresenter kpr kpt\n\
application/vnd.kde.kspread ksp\n\
application/vnd.kde.kword kwd kwt\n\
application/vnd.kenameaapp htke\n\
application/vnd.kidspiration kia\n\
application/vnd.kinar kne knp\n\
application/vnd.koan skd skm skp skt\n\
application/vnd.kodak-descriptor sse\n\
application/vnd.las.las+xml lasxml\n\
application/vnd.llamagraphics.life-balance.desktop lbd\n\
application/vnd.llamagraphics.life-balance.exchange+xml lbe\n\
application/vnd.lotus-1-2-3 123\n\
application/vnd.lotus-approach apr\n\
application/vnd.lotus-freelance pre\n\
application/vnd.lotus-notes nsf\n\
application/vnd.lotus-screencam scm\n\
application/vnd.lotus-wordpro lwp\n\
application/vnd.macports.portpkg portpkg\n\
application/vnd.mapbox-vector-tile mvt\n\
application/vnd.mcd mcd\n\
application/vnd.medcalcdata mc1\n\
application/vnd.mediastation.cdkey cdkey\n\
application/vnd.mfer mwf\n\
application/vnd.mfmp mfm\n\
application/vnd.micrografx.flo flo\n\
application/vnd.micrografx.igx igx\n\
application/vnd.mif mif\n\
application/vnd.mobius.daf daf\n\
application/vnd.mobius.dis dis\n\
application/vnd.mobius.mbk mbk\n\
application/vnd.mobius.mqy mqy\n\
application/vnd.mobius.msl msl\n\
application/vnd.mobius.plc plc\n\
application/vnd.mobius.txf txf\n\
application/vnd.mophun.application mpn\n\
application/vnd.mophun.certificate mpc\n\
application/vnd.mozilla.xul+xml xul\n\
application/vnd.ms-artgalry cil\n\
application/vnd.ms-cab-compressed cab\n\
application/vnd.ms-excel xla xlc xlm xls xlt xlw\n\
application/vnd.ms-excel.addin.macroenabled.12 xlam\n\
application/vnd.ms-excel.sheet.binary.macroenabled.12 xlsb\n\
application/vnd.ms-excel.sheet.macroenabled.12 xlsm\n\
application/vnd.ms-excel.template.macroenabled.12 xltm\n\
application/vnd.ms-fontobject eot\n\
application/vnd.ms-htmlhelp chm\n\
application/vnd.ms-ims ims\n\
application/vnd.ms-lrm lrm\n\
application/vnd.ms-officetheme thmx\n\
application/vnd.ms-outlook msg\n\
application/vnd.ms-pki.seccat cat\n\
application/vnd.ms-powerpoint pot pps ppt\n\
application/vnd.ms-powerpoint.addin.macroenabled.12 ppam\n\
application/vnd.ms-powerpoint.presentation.macroenabled.12 pptm\n\
application/vnd.ms-powerpoint.slide.macroenabled.12 sldm\n\
application/vnd.ms-powerpoint.slideshow.macroenabled.12 ppsm\n\
application/vnd.ms-powerpoint.template.macroenabled.12 potm\n\
application/vnd.ms-project mpp mpt\n\
application/vnd.ms-word.document.macroenabled.12 docm\n\
application/vnd.ms-word.template.macroenabled.12 dotm\n\
application/vnd.ms-works wcm wdb wks wps\n\
application/vnd.ms-wpl wpl\n\
application/vnd.ms-xpsdocument xps\n\
application/vnd.mseq mseq\n\
application/vnd.musician mus\n\
application/vnd.muvee.style msty\n\
application/vnd.mynfc taglet\n\
application/vnd.neurolanguage.nlu nlu\n\
application/vnd.nitf nitf ntf\n\
application/vnd.noblenet-directory nnd\n\
application/vnd.noblenet-sealer nns\n\
application/vnd.noblenet-web nnw\n\
application/vnd.nokia.n-gage.ac+xml ac\n\
application/vnd.nokia.n-gage.data ngdat\n\
application/vnd.nokia.n-gage.symbian.install n-g\n\
application/vnd.nokia.radio-preset rpst\n\
application/vnd.nokia.radio-presets rpss\n\
application/vnd.novadigm.edm edm\n\
application/vnd.novadigm.edx edx\n\
application/vnd.novadigm.ext ext\n\
application/vnd.oasis.opendocument.chart odc\n\
application/vnd.oasis.opendocument.chart-template otc\n\
application/vnd.oasis.opendocument.database odb\n\
application/vnd.oasis.opendocument.formula odf\n\
application/vnd.oasis.opendocument.formula-template odft\n\
application/vnd.oasis.opendocument.graphics odg\n\
application/vnd.oasis.opendocument.graphics-template otg\n\
application/vnd.oasis.opendocument.image odi\n\
application/vnd.oasis.opendocument.image-template oti\n\
application/vnd.oasis.opendocument.presentation odp\n\
application/vnd.oasis.opendocument.presentation-template otp\n\
application/vnd.oasis.opendocument.spreadsheet ods\n\
application/vnd.oasis.opendocument.spreadsheet-template ots\n\
application/vnd.oasis.opendocument.text odt\n\
application/vnd.oasis.opendocument.text-master odm\n\
application/vnd.oasis.opendocument.text-template ott\n\
application/vnd.oasis.opendocument.text-web oth\n\
application/vnd.olpc-sugar xo\n\
application/vnd.oma.dd2+xml dd2\n\
application/vnd.openblox.game+xml obgx\n\
application/vnd.openofficeorg.extension oxt\n\
application/vnd.openstreetmap.data+xml osm\n\
application/vnd.openxmlformats-officedocument.presentationml.presentation pptx\n\
application/vnd.openxmlformats-officedocument.presentationml.slide sldx\n\
application/vnd.openxmlformats-officedocument.presentationml.slideshow ppsx\n\
application/vnd.openxmlformats-officedocument.presentationml.template potx\n\
application/vnd.openxmlformats-officedocument.spreadsheetml.sheet xlsx\n\
application/vnd.openxmlformats-officedocument.spreadsheetml.template xltx\n\
application/vnd.openxmlformats-officedocument.wordprocessingml.document docx\n\
application/vnd.openxmlformats-officedocument.wordprocessingml.template dotx\n\
application/vnd.osgeo.mapguide.package mgp\n\
application/vnd.osgi.dp dp\n\
application/vnd.osgi.subsystem esa\n\
application/vnd.palm oprc pqa\n\
application/vnd.pawaafile paw\n\
application/vnd.pg.format str\n\
application/vnd.pg.osasli ei6\n\
application/vnd.picsel efif\n\
application/vnd.pmi.widget wg\n\
application/vnd.pocketlearn plf\n\
application/vnd.powerbuilder6 pbd\n\
application/vnd.previewsystems.box box\n\
application/vnd.proteus.magazine mgz\n\
application/vnd.publishare-delta-tree qps\n\
application/vnd.pvi.ptid1 ptid\n\
application/vnd.quark.quarkxpress qwd qwt qxb qxd qxl qxt\n\
application/vnd.realvnc.bed bed\n\
application/vnd.recordare.musicxml mxl\n\
application/vnd.recordare.musicxml+xml musicxml\n\
application/vnd.rig.cryptonote cryptonote\n\
application/vnd.rim.cod cod\n\
application/vnd.rn-realmedia rm\n\
application/vnd.rn-realmedia-vbr rmvb\n\
application/vnd.route66.link66+xml link66\n\
application/vnd.sailingtracker.track st\n\
application/vnd.seemail see\n\
application/vnd.sema sema\n\
application/vnd.semd semd\n\
application/vnd.semf semf\n\
application/vnd.shana.informed.formdata ifm\n\
application/vnd.shana.informed.formtemplate itp\n\
application/vnd.shana.informed.interchange iif\n\
application/vnd.shana.informed.package ipk\n\
application/vnd.simtech-mindmapper twd twds\n\
application/vnd.smaf mmf\n\
application/vnd.smart.teacher teacher\n\
application/vnd.software602.filler.form+xml fo\n\
application/vnd.solent.sdkm+xml sdkd sdkm\n\
application/vnd.spotfire.dxp dxp\n\
application/vnd.spotfire.sfs sfs\n\
application/vnd.stardivision.calc sdc\n\
application/vnd.stardivision.draw sda\n\
application/vnd.stardivision.impress sdd\n\
application/vnd.stardivision.math smf\n\
application/vnd.stardivision.writer sdw vor\n\
application/vnd.stardivision.writer-global sgl\n\
application/vnd.stepmania.package smzip\n\
application/vnd.stepmania.stepchart sm\n\
application/vnd.sun.wadl+xml wadl\n\
application/vnd.sun.xml.calc sxc\n\
application/vnd.sun.xml.calc.template stc\n\
application/vnd.sun.xml.draw sxd\n\
application/vnd.sun.xml.draw.template std\n\
application/vnd.sun.xml.impress sxi\n\
application/vnd.sun.xml.impress.template sti\n\
application/vnd.sun.xml.math sxm\n\
application/vnd.sun.xml.writer sxw\n\
application/vnd.sun.xml.writer.global sxg\n\
application/vnd.sun.xml.writer.template stw\n\
application/vnd.sus-calendar sus susp\n\
application/vnd.svd svd\n\
application/vnd.symbian.install sis sisx\n\
application/vnd.syncml+xml xsm\n\
application/vnd.syncml.dm+wbxml bdm\n\
application/vnd.syncml.dm+xml xdm\n\
application/vnd.syncml.dmddf+xml ddf\n\
application/vnd.tao.intent-module-archive tao\n\
application/vnd.tcpdump.pcap cap dmp pcap\n\
application/vnd.tmobile-livetv tmo\n\
application/vnd.trid.tpt tpt\n\
application/vnd.triscape.mxs mxs\n\
application/vnd.trueapp tra\n\
application/vnd.ufdl ufd ufdl\n\
application/vnd.uiq.theme utz\n\
application/vnd.umajin umj\n\
application/vnd.unity unityweb\n\
application/vnd.uoml+xml uoml\n\
application/vnd.vcx vcx\n\
application/vnd.visio vsd vss vst vsw\n\
application/vnd.visionary vis\n\
application/vnd.vsf vsf\n\
application/vnd.wap.wbxml wbxml\n\
application/vnd.wap.wmlc wmlc\n\
application/vnd.wap.wmlscriptc wmlsc\n\
application/vnd.webturbo wtb\n\
application/vnd.wolfram.player nbp\n\
application/vnd.wordperfect wpd\n\
application/vnd.wqd wqd\n\
application/vnd.wt.stf stf\n\
application/vnd.xara xar\n\
application/vnd.xfdl xfdl\n\
application/vnd.yamaha.hv-dic hvd\n\
application/vnd.yamaha.hv-script hvs\n\
application/vnd.yamaha.hv-voice hvp\n\
application/vnd.yamaha.openscoreformat osf\n\
application/vnd.yamaha.openscoreformat.osfpvg+xml osfpvg\n\
application/vnd.yamaha.smaf-audio saf\n\
application/vnd.yamaha.smaf-phrase spf\n\
application/vnd.yellowriver-custom-menu cmp\n\
application/vnd.zul zir zirz\n\
application/vnd.zzazz.deck+xml zaz\n\
application/voicexml+xml vxml\n\
application/wasm wasm\n\
application/watcherinfo+xml wif\n\
application/widget wgt\n\
application/winhlp hlp\n\
application/wsdl+xml wsdl\n\
application/wspolicy+xml wspolicy\n\
application/x-7z-compressed 7z\n\
application/x-abiword abw\n\
application/x-ace-compressed ace\n\
application/x-apple-diskimage dmg\n\
application/x-arj arj\n\
application/x-authorware-bin aab u32 vox x32\n\
application/x-authorware-map aam\n\
application/x-authorware-seg aas\n\
application/x-bcpio bcpio\n\
application/x-bdoc bdoc\n\
application/x-bittorrent torrent\n\
application/x-blorb blb blorb\n\
application/x-bzip bz\n\
application/x-bzip2 boz bz2\n\
application/x-cbr cb7 cba cbr cbt cbz\n\
application/x-cdlink vcd\n\
application/x-cfs-compressed cfs\n\
application/x-chat chat\n\
application/x-chess-pgn pgn\n\
application/x-chrome-extension crx\n\
application/x-cocoa cco\n\
application/x-conference nsc\n\
application/x-cpio cpio\n\
application/x-csh csh\n\
application/x-debian-package deb udeb\n\
application/x-dgc-compressed dgc\n\
application/x-director cct cst cxt dcr dir dxr fgd swa w3d\n\
application/x-doom wad\n\
application/x-dtbncx+xml ncx\n\
application/x-dtbook+xml dtb\n\
application/x-dtbresource+xml res\n\
application/x-dvi dvi\n\
application/x-envoy evy\n\
application/x-eva eva\n\
application/x-font-bdf bdf\n\
application/x-font-ghostscript gsf\n\
application/x-font-linux-psf psf\n\
application/x-font-pcf pcf\n\
application/x-font-snf snf\n\
application/x-font-type1 afm pfa pfb pfm\n\
application/x-freearc arc\n\
application/x-futuresplash spl\n\
application/x-gca-compressed gca\n\
application/x-glulx ulx\n\
application/x-gnumeric gnumeric\n\
application/x-gramps-xml gramps\n\
application/x-gtar gtar\n\
application/x-hdf hdf\n\
application/x-httpd-php php\n\
application/x-install-instructions install\n\
application/x-iso9660-image iso\n\
application/x-iwork-keynote-sffkey key\n\
application/x-iwork-numbers-sffnumbers numbers\n\
application/x-iwork-pages-sffpages pages\n\
application/x-java-archive-diff jardiff\n\
application/x-java-jnlp-file jnlp\n\
application/x-keepass2 kdbx\n\
application/x-latex latex\n\
application/x-lua-bytecode luac\n\
application/x-lzh-compressed lha lzh\n\
application/x-makeself run\n\
application/x-mie mie\n\
application/x-mobipocket-ebook mobi\n\
application/x-ms-application application\n\
application/x-ms-shortcut lnk\n\
application/x-ms-wmd wmd\n\
application/x-ms-xbap xbap\n\
application/x-msaccess mdb\n\
application/x-msbinder obd\n\
application/x-mscardfile crd\n\
application/x-msclip clp\n\
application/x-msdownload bat com dll exe msi\n\
application/x-msmediaview m13 m14 mvb\n\
application/x-msmetafile emz wmz\n\
application/x-msmoney mny\n\
application/x-mspublisher pub\n\
application/x-msschedule scd\n\
application/x-msterminal trm\n\
application/x-mswrite wri\n\
application/x-netcdf cdf nc\n\
application/x-ns-proxy-autoconfig pac\n\
application/x-nzb nzb\n\
application/x-perl pl pm\n\
application/x-pilot pdb\n\
application/x-pkcs12 p12 pfx\n\
application/x-pkcs7-certificates p7b spc\n\
application/x-pkcs7-certreqresp p7r\n\
application/x-rar-compressed rar\n\
application/x-redhat-package-manager rpm\n\
application/x-research-info-systems ris\n\
application/x-sea sea\n\
application/x-sh sh\n\
application/x-shar shar\n\
application/x-shockwave-flash swf\n\
application/x-silverlight-app xap\n\
application/x-sql sql\n\
application/x-stuffit sit\n\
application/x-stuffitx sitx\n\
application/x-subrip srt\n\
application/x-sv4cpio sv4cpio\n\
application/x-sv4crc sv4crc\n\
application/x-t3vm-image t3\n\
application/x-tads gam\n\
application/x-tar tar\n\
application/x-tcl tcl tk\n\
application/x-tex tex\n\
application/x-tex-tfm tfm\n\
application/x-texinfo texi texinfo\n\
application/x-ustar ustar\n\
application/x-virtualbox-hdd hdd\n\
application/x-virtualbox-ova ova\n\
application/x-virtualbox-ovf ovf\n\
application/x-virtualbox-vbox vbox\n\
application/x-virtualbox-vbox-extpack vbox-e\n\
application/x-virtualbox-vdi vdi\n\
application/x-virtualbox-vhd vhd\n\
application/x-virtualbox-vmdk vmdk\n\
application/x-wais-source src\n\
application/x-web-app-manifest+json webapp\n\
application/x-x509-ca-cert crt der pem\n\
application/x-xfig fig\n\
application/x-xpinstall xpi\n\
application/x-xz xz\n\
application/x-zmachine z1 z2 z3 z4 z5 z6 z7 z8\n\
application/xaml+xml xaml\n\
application/xcap-att+xml xav\n\
application/xcap-caps+xml xca\n\
application/xcap-diff+xml xdf\n\
application/xcap-el+xml xel\n\
application/xcap-ns+xml xns\n\
application/xenc+xml xenc\n\
application/xhtml+xml xht xhtml\n\
application/xliff+xml xlf\n\
application/xml rng xml xsd\n\
application/xml-dtd dtd\n\
application/xop+xml xop\n\
application/xproc+xml xpl\n\
application/xslt+xml xsl xslt\n\
application/xspf+xml xspf\n\
application/xv+xml mxml xhvml xvm xvml\n\
application/yang yang\n\
application/yin+xml yin\n\
application/zip zip\n\
audio/adpcm adp\n\
audio/amr amr\n\
audio/basic au snd\n\
audio/midi kar mid midi rmi\n\
audio/mobile-xmf mxmf\n\
audio/mp4 mp4a\n\
audio/mpeg m2a m3a mp2 mp2a mp3 mpga\n\
audio/ogg oga ogg opus spx\n\
audio/s3m s3m\n\
audio/silk sil\n\
audio/vnd.dece.audio uva uvva\n\
audio/vnd.digital-winds eol\n\
audio/vnd.dra dra\n\
audio/vnd.dts dts\n\
audio/vnd.dts.hd dtshd\n\
audio/vnd.lucent.voice lvp\n\
audio/vnd.ms-playready.media.pya pya\n\
audio/vnd.nuera.ecelp4800 ecelp4800\n\
audio/vnd.nuera.ecelp7470 ecelp7470\n\
audio/vnd.nuera.ecelp9600 ecelp9600\n\
audio/vnd.rip rip\n\
audio/webm weba\n\
audio/x-aac aac\n\
audio/x-aiff aif aifc aiff\n\
audio/x-caf caf\n\
audio/x-flac flac\n\
audio/x-m4a m4a\n\
audio/x-matroska mka\n\
audio/x-mpegurl m3u\n\
audio/x-ms-wax wax\n\
audio/x-ms-wma wma\n\
audio/x-pn-realaudio ram\n\
audio/x-pn-realaudio-plugin rmp\n\
audio/x-realaudio ra\n\
audio/x-wav wav\n\
audio/xm xm\n\
chemical/x-cdx cdx\n\
chemical/x-cif cif\n\
chemical/x-cmdf cmdf\n\
chemical/x-cml cml\n\
chemical/x-csml csml\n\
chemical/x-xyz xyz\n\
font/collection ttc\n\
font/otf otf\n\
font/ttf ttf\n\
font/woff woff\n\
font/woff2 woff2\n\
image/aces exr\n\
image/apng apng\n\
image/avci avci\n\
image/avcs avcs\n\
image/avif avif\n\
image/cgm cgm\n\
image/dicom-rle drle\n\
image/emf emf\n\
image/fits fits\n\
image/g3fax g3\n\
image/gif gif\n\
image/heic heic\n\
image/heic-sequence heics\n\
image/heif heif\n\
image/heif-sequence heifs\n\
image/hej2k hej2\n\
image/hsj2 hsj2\n\
image/ief ief\n\
image/jls jls\n\
image/jp2 jp2 jpg2\n\
image/jpeg jpe jpeg jpg\n\
image/jph jph\n\
image/jphc jhc\n\
image/jpx jpf jpx\n\
image/jxr jxr\n\
image/jxra jxra\n\
image/jxrs jxrs\n\
image/jxs jxs\n\
image/jxsc jxsc\n\
image/jxsi jxsi\n\
image/jxss jxss\n\
image/ktx ktx\n\
image/ktx2 ktx2\n\
image/png png\n\
image/prs.btif btif\n\
image/prs.pti pti\n\
image/sgi sgi\n\
image/svg+xml svg svgz\n\
image/t38 t38\n\
image/tiff tif tiff\n\
image/tiff-fx tfx\n\
image/vnd.adobe.photoshop psd\n\
image/vnd.airzip.accelerator.azv azv\n\
image/vnd.dece.graphic uvg uvi uvvg uvvi\n\
image/vnd.djvu djv djvu\n\
image/vnd.dwg dwg\n\
image/vnd.dxf dxf\n\
image/vnd.fastbidsheet fbs\n\
image/vnd.fpx fpx\n\
image/vnd.fst fst\n\
image/vnd.fujixerox.edmics-mmr mmr\n\
image/vnd.fujixerox.edmics-rlc rlc\n\
image/vnd.ms-dds dds\n\
image/vnd.ms-modi mdi\n\
image/vnd.ms-photo wdp\n\
image/vnd.net-fpx npx\n\
image/vnd.pco.b16 b16\n\
image/vnd.tencent.tap tap\n\
image/vnd.valve.source.texture vtf\n\
image/vnd.wap.wbmp wbmp\n\
image/vnd.xiff xif\n\
image/webp webp\n\
image/wmf wmf\n\
image/x-3ds 3ds\n\
image/x-cmu-raster ras\n\
image/x-cmx cmx\n\
image/x-freehand fh fh4 fh5 fh7 fhc\n\
image/x-icon ico\n\
image/x-jng jng\n\
image/x-mrsid-image sid\n\
image/x-ms-bmp bmp\n\
image/x-pcx pcx\n\
image/x-pict pct pic\n\
image/x-portable-anymap pnm\n\
image/x-portable-bitmap pbm\n\
image/x-portable-graymap pgm\n\
image/x-portable-pixmap ppm\n\
image/x-rgb rgb\n\
image/x-tga tga\n\
image/x-xbitmap xbm\n\
image/x-xpixmap xpm\n\
image/x-xwindowdump xwd\n\
message/disposition-notification disposition-n\n\
message/global u8msg\n\
message/global-delivery-status u8dsn\n\
message/global-disposition-notification u8mdn\n\
message/global-headers u8hdr\n\
message/rfc822 eml mime\n\
message/vnd.wfa.wsc wsc\n\
model/3mf 3mf\n\
model/gltf+json gltf\n\
model/gltf-binary glb\n\
model/iges iges igs\n\
model/mesh mesh msh silo\n\
model/mtl mtl\n\
model/obj obj\n\
model/prc prc\n\
model/step+xml stpx\n\
model/step+zip stpz\n\
model/step-xml+zip stpxz\n\
model/stl stl\n\
model/u3d u3d\n\
model/vnd.collada+xml dae\n\
model/vnd.dwf dwf\n\
model/vnd.gdl gdl\n\
model/vnd.gtw gtw\n\
model/vnd.opengex ogex\n\
model/vnd.parasolid.transmit.binary x_b\n\
model/vnd.parasolid.transmit.text x_t\n\
model/vnd.sap.vds vds\n\
model/vnd.usdz+zip usdz\n\
model/vnd.valve.source.compiled-map bsp\n\
model/vnd.vtu vtu\n\
model/vrml vrml wrl\n\
model/x3d+binary x3dbz\n\
model/x3d+fastinfoset x3db\n\
model/x3d+vrml x3dv x3dvz\n\
model/x3d+xml x3d x3dz\n\
text/cache-manifest appcache manifest\n\
text/calendar ics ifb\n\
text/coffeescript coffee litcoffee\n\
text/css;charset=utf-8 css\n\
text/csv csv\n\
text/html;charset=utf-8 htm html shtml\n\
text/jade jade\n\
text/javascript;charset=utf-8 cjs cts js jsx mjs mts mtsx ts tsx\n\
text/less less\n\
text/markdown markdown md\n\
text/mathml mml\n\
text/mdx mdx\n\
text/n3 n3\n\
text/plain;charset=utf-8 conf def in ini list log text txt\n\
text/prs.lines.tag dsc\n\
text/richtext rtx\n\
text/rtf rtf\n\
text/sgml sgm sgml\n\
text/shex shex\n\
text/slim slim slm\n\
text/spdx spdx\n\
text/stylus styl stylus\n\
text/tab-separated-values tsv\n\
text/troff man me ms roff t tr\n\
text/turtle ttl\n\
text/uri-list uri uris urls\n\
text/vcard vcard\n\
text/vnd.curl curl\n\
text/vnd.curl.dcurl dcurl\n\
text/vnd.curl.mcurl mcurl\n\
text/vnd.curl.scurl scurl\n\
text/vnd.dvb.subtitle sub\n\
text/vnd.familysearch.gedcom ged\n\
text/vnd.fly fly\n\
text/vnd.fmi.flexstor flx\n\
text/vnd.graphviz gv\n\
text/vnd.in3d.3dml 3dml\n\
text/vnd.in3d.spot spot\n\
text/vnd.sun.j2me.app-descriptor jad\n\
text/vnd.wap.wml wml\n\
text/vnd.wap.wmlscript wmls\n\
text/vtt vtt\n\
text/x-asm asm s\n\
text/x-c c cc cpp cxx dic h hh\n\
text/x-component htc\n\
text/x-fortran f f77 f90 for\n\
text/x-handlebars-template hbs\n\
text/x-java-source java\n\
text/x-lua lua\n\
text/x-markdown mkd\n\
text/x-nfo nfo\n\
text/x-opml opml\n\
text/x-org org\n\
text/x-pascal p pas\n\
text/x-processing pde\n\
text/x-sass sass\n\
text/x-scss scss\n\
text/x-setext etx\n\
text/x-sfv sfv\n\
text/x-suse-ymp ymp\n\
text/x-uuencode uu\n\
text/x-vcalendar vcs\n\
text/x-vcard vcf\n\
text/yaml yaml yml\n\
video/3gpp 3gp 3gpp\n\
video/3gpp2 3g2\n\
video/h261 h261\n\
video/h263 h263\n\
video/h264 h264\n\
video/iso.segment m4s\n\
video/jpeg jpgv\n\
video/jpm jpgm jpm\n\
video/mj2 mj2 mjp2\n\
video/mp4 mp4 mp4v mpg4\n\
video/mpeg m1v m2v mpe mpeg mpg\n\
video/ogg ogv\n\
video/quicktime mov qt\n\
video/vnd.dece.hd uvh uvvh\n\
video/vnd.dece.mobile uvm uvvm\n\
video/vnd.dece.pd uvp uvvp\n\
video/vnd.dece.sd uvs uvvs\n\
video/vnd.dece.video uvv uvvv\n\
video/vnd.dvb.file dvb\n\
video/vnd.fvt fvt\n\
video/vnd.mpegurl m4u mxu\n\
video/vnd.ms-playready.media.pyv pyv\n\
video/vnd.uvvu.mp4 uvu uvvu\n\
video/vnd.vivo viv\n\
video/webm webm\n\
video/x-f4v f4v\n\
video/x-fli fli\n\
video/x-flv flv\n\
video/x-m4v m4v\n\
video/x-matroska mk3d mks mkv\n\
video/x-mng mng\n\
video/x-ms-asf asf asx\n\
video/x-ms-vob vob\n\
video/x-ms-wm wm\n\
video/x-ms-wmv wmv\n\
video/x-ms-wmx wmx\n\
video/x-ms-wvx wvx\n\
video/x-msvideo avi\n\
video/x-sgi-movie movie\n\
video/x-smv smv\n\
x-conference/x-cooltalk ice\n\
";

// What Bun 1.4.5 does with a form, measured: raw bytes through
// `new Request(..).formData()`, and through `Bun.serve` on a local socket for
// what the server does to the header first. One line a case; "unreadable" is
// a throw, which `readIntake` answers 400 "the form could not be read".
//
// The request's type (the header's value, blanks and tabs off its ends)
//   boundary=XbX | boundary="XbX" | ;boundary=XbX | BOUNDARY=XbX     read
//   Multipart/Form-Data | x-multipart/form-data | multipart/form-datax    read
//   charset=utf-8 before or after the boundary                       read
//   no boundary | boundary= | boundary = XbX | xboundary=XbX         unreadable
//   boundary='XbX'                               the quotes are the boundary's
//   boundary=nope; boundary=XbX                  the first decides: unreadable
//   a="x; boundary=nope"; boundary=XbX           read: a quoted string hides it
//   boundary="XbX | boundary="XbX"x | boundary="X;bX"                unreadable
//   boundary=XbX ; charset=utf-8                 the boundary is `XbX ` with the blank
//   boundary="" with `--` lines in the body      read
//   a boundary of 72 bytes | of 73               read | unreadable
//   names application/x-www-form-urlencoded anywhere    read as urlencoded
//   sent twice                  `headers.get` joins them, the form reads the first
//
// The body
//   empty | no closing boundary | only `--XbX\r\n`                   unreadable
//   only `--XbX--`, with or without a line break                     no entries
//   closing boundary with no line break after, or `\n`               read
//   a preamble, a part-like preamble, an epilogue                    dropped
//   a second closing boundary after the first    the last ends the form, the
//                                                first is inside the last part
//   `--XbX--` inside data, a real one after | none after       data | cut there
//   `--XbX` inside data | `--XbX\r\n` inside data              data | splits it
//   LF-only line ends | `--XbX  \r\n` | first line `XbX\r\n`         no entries
//   LF-only headers under CRLF boundaries                            unreadable
//   no blank line after the headers | no headers | an empty part     unreadable
//   data ending `\r\n` | `\r\n\r\n`              one `\r\n` goes, the rest stays
//   no line break before the next boundary | `\n` before it     read | `\n` kept
//   empty data                                                  an empty string
//
// A part's headers
//   Content-Disposition then Content-Type        the type is never read
//   Content-Type then Content-Disposition        the type as sent, in its case,
//                                                with its parameters
//   two types above | an empty one first         the first that says anything
//   a type with a byte outside tab and 0x20-0x7e  no type; a later one may stand
//   header names in any case, no blank after the colon               read
//   `Content-Disposition :` | `X-Content-Disposition`                not it
//   a line with no colon under a string's disposition, or above one  unreadable
//   a line with no colon under a file's disposition                  never read
//   no Content-Disposition | no name | name="" | attachment; name=   part left out
//   name="text" with no `form-data;` | Form-Data; NAME=              read
//   name=text | filename=a b.md (no quotes)                          to the line's end
//   name=file; filename="a.md"                   one string named `file; filename=`
//   name="file" filename="a.md" (no semicolon)   a string: the filename is not reached
//   foo="bar"; name="file"; x=y; filename="a.md" a string, for the same reason
//   filename="a.md (no closing quote)                                a.md
//   filename*=UTF-8''x.md alone | after filename= | before it   string | ignored | string
//   two dispositions                             the later name wins, a filename stays
//
// A file
//   filename=""                                  a file with no name (`v.name` undefined)
//   spaces, UTF-8, %20, %22, a/b.txt, C:\x\y.txt, a;b.txt            kept as sent
//   a\"b.md                                      kept, backslash and quote
//   bytes that are not UTF-8                     U+FFFD each
//   no type read: a.md | a.MD | a.txt | v.webm   text/markdown | text/markdown |
//                                                text/plain;charset=utf-8 | video/webm
//   .md | a. | a.md. | a.md?x | a.b/c | a/.md    no type
//   a..md | a.tar.gz | a.md/ | a\b.md | ..md     by the last extension
//   no known extension: PNG, JPEG, GIF89a, BMP, TIFF first bytes     image/...
//   GIF87a, PDF, WebP, zip, ogg, mp3, mp4, html, json, text          no type
//
// NUL
//   in a name or a filename of 8 bytes or fewer  it ends there; nothing left of
//                                                a name leaves the part out
//   in one of 9 bytes or more, or of 8 ending in a byte of 0x80 up   kept
//   in a string's value or a file's data                             kept
//
// A string
//   bytes that are not UTF-8                     U+FFFD, a cut-short sequence one
//   a leading BOM | a second one | one in a file's data      dropped | kept | kept
//   a Content-Type on the part                                       ignored
#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    const CT: &[u8] = b"multipart/form-data; boundary=XbX";
    const END: &[u8] = b"--XbX--\r\n";

    /// One part under the boundary `XbX`: its header lines, a blank line,
    /// its data.
    fn part(headers: &[&[u8]], data: &[u8]) -> Vec<u8> {
        let mut out = b"--XbX\r\n".to_vec();
        for line in headers {
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(data);
        out.extend_from_slice(b"\r\n");
        out
    }

    /// A part under one `Content-Disposition` value and no other header.
    fn under(disposition: &[u8], data: &[u8]) -> Vec<u8> {
        part(&[&[b"Content-Disposition: ", disposition].concat()], data)
    }

    /// A string field as a browser writes it.
    fn field(name: &str, value: &str) -> Vec<u8> {
        under(
            format!("form-data; name=\"{name}\"").as_bytes(),
            value.as_bytes(),
        )
    }

    /// A file as a browser and Bun's own `FormData` write it: the
    /// disposition, then its type.
    fn upload(name: &str, filename: &str, media_type: &str, data: &[u8]) -> Vec<u8> {
        part(
            &[
                format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"")
                    .as_bytes(),
                format!("Content-Type: {media_type}").as_bytes(),
            ],
            data,
        )
    }

    /// The parts, closed.
    fn form(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut out = parts.concat();
        out.extend_from_slice(END);
        out
    }

    /// What `formData()` holds for a body, entry by entry: `name=value` for
    /// a string and `name=file(filename, type, data)` for a file, with line
    /// breaks, tabs and NULs written out. "unreadable" where Bun throws.
    fn seen(content_type: &[u8], body: &[u8]) -> String {
        let show = |s: &str| {
            s.replace('\r', "\\r")
                .replace('\n', "\\n")
                .replace('\t', "\\t")
                .replace('\0', "\\0")
        };
        let Some(form) = form_entries(content_type, body) else {
            return "unreadable".into();
        };
        if form.is_empty() {
            return "nothing".into();
        }
        let words: Vec<String> = form
            .iter()
            .map(|(name, held)| match held {
                Held::Text(s) => format!("{}={}", show(name), show(s)),
                Held::File {
                    name: file,
                    media_type,
                    data,
                } => format!(
                    "{}=file({}, {}, {})",
                    show(name),
                    show(file),
                    show(media_type),
                    show(&String::from_utf8_lossy(data))
                ),
            })
            .collect();
        words.join(" | ")
    }

    /// `seen` for parts under the usual boundary, closed.
    fn parts(parts: &[Vec<u8>]) -> String {
        seen(CT, &form(parts))
    }

    /// `seen` for one part under a `Content-Disposition` value, its data `x`.
    fn disposed(disposition: &[u8]) -> String {
        parts(&[under(disposition, b"x")])
    }

    /// The type a file gets from its name and its data alone.
    fn type_of(filename: &[u8], data: &[u8]) -> String {
        let disposition = [b"form-data; name=\"file\"; filename=\"", filename, b"\""].concat();
        match form_entries(CT, &form(&[under(&disposition, data)])).as_deref() {
            Some([(_, Held::File { media_type, .. })]) => media_type.clone(),
            other => panic!("not one file: {other:?}"),
        }
    }

    /// `read_intake` on a request with these headers and this body.
    fn read(
        content_type: Option<&[u8]>,
        length: Option<&str>,
        body: &[u8],
    ) -> Result<Intake, IncubatorError> {
        let mut headers = HeaderMap::new();
        if let Some(value) = content_type {
            headers.insert("content-type", HeaderValue::from_bytes(value).unwrap());
        }
        if let Some(value) = length {
            headers.insert("content-length", HeaderValue::from_str(value).unwrap());
        }
        read_with(&headers, body)
    }

    fn read_with(headers: &HeaderMap, body: &[u8]) -> Result<Intake, IncubatorError> {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(read_intake(headers, Body::from(body.to_vec())))
    }

    /// `read_intake` on parts under the usual type.
    fn intake(parts: &[Vec<u8>]) -> Result<Intake, IncubatorError> {
        read(Some(CT), None, &form(parts))
    }

    fn refused(status: u16, message: &str) -> Result<Intake, IncubatorError> {
        Err(IncubatorError::new(status, message))
    }

    // the TypeScript's own tests, as far as the form goes

    #[test]
    fn a_voice_memo_with_its_codec_named_comes_in_as_audio_and_gets_its_transcript() {
        // Bun never reads the memo's own type and calls a .webm a video;
        // `inputType` then takes it by its extension
        let got = intake(&[upload(
            "file",
            "voice.webm",
            "audio/webm;codecs=opus",
            &[1, 2, 3],
        )])
        .unwrap();
        assert_eq!(
            got.files,
            vec![IntakeFile {
                label: "voice.webm".into(),
                media_type: "video/webm".into(),
                data: vec![1, 2, 3],
            }]
        );
        assert_eq!(
            canopy_core::sprout::input_type(&got.files[0].media_type, &got.files[0].label)
                .as_deref(),
            Some("audio/webm")
        );
    }

    #[test]
    fn a_markdown_file_sent_as_octet_stream_is_taken_as_markdown() {
        let got = intake(&[upload(
            "file",
            "notes.md",
            "application/octet-stream",
            b"# notes\n",
        )])
        .unwrap();
        assert_eq!(got.files[0].label, "notes.md");
        assert_eq!(got.files[0].media_type, "text/markdown");
        assert_eq!(got.files[0].data, b"# notes\n");
    }

    #[test]
    fn a_zip_a_json_body_an_empty_form_and_an_oversized_file_are_refused() {
        // the form's share of each: the zip and the blank idea come through
        // for the incubator to refuse, the JSON body is refused here
        let zip = intake(&[upload("file", "a.zip", "application/zip", &[1])]).unwrap();
        assert_eq!(zip.files[0].media_type, "application/zip");
        assert_eq!(
            canopy_core::sprout::input_type("application/zip", "a.zip"),
            None
        );
        assert_eq!(
            read(Some(b"application/json"), None, b"{\"text\":\"x\"}"),
            refused(415, "send a project as multipart/form-data")
        );
        let blank = intake(&[field("text", " ")]).unwrap();
        assert_eq!((blank.text.as_str(), blank.files.len()), (" ", 0));
        // a request that says it is over the cap is refused unread
        let over = (BODY_MAX + 1).to_string();
        assert_eq!(
            read(Some(CT), Some(&over), &form(&[field("text", "x")])),
            refused(413, "a project's inputs come to over 100 MB")
        );
    }

    #[test]
    fn more_than_50_links_or_50_files_is_refused() {
        let links: Vec<Vec<u8>> = (0..51)
            .map(|i| {
                field(
                    if i % 2 == 1 { "url" } else { "urls[]" },
                    &format!("https://example.com/{i}"),
                )
            })
            .collect();
        assert_eq!(intake(&links), refused(400, "at most 50 links at a time"));
        let files: Vec<Vec<u8>> = (0..51)
            .map(|i| {
                upload(
                    if i % 2 == 1 { "file" } else { "files[]" },
                    &format!("n{i}.txt"),
                    "text/plain;charset=utf-8",
                    b"x",
                )
            })
            .collect();
        assert_eq!(intake(&files), refused(400, "at most 50 files at a time"));
        // fifty of each is fine, `file` before `files[]` and `url` before `urls[]`
        let mut both = links[1..].to_vec();
        both.extend_from_slice(&files[1..]);
        let got = intake(&both).unwrap();
        assert_eq!(got.urls.len(), 50);
        assert_eq!(got.urls[0], "https://example.com/1");
        assert_eq!(got.urls[25], "https://example.com/2");
        assert_eq!(got.files.len(), 50);
        assert_eq!(got.files[0].label, "n1.txt");
        assert_eq!(got.files[25].label, "n2.txt");
    }

    #[test]
    fn a_long_file_name_is_cut_to_200_characters_with_its_extension_kept() {
        let name = format!("{}.md", "n".repeat(300));
        let got = intake(&[upload(
            "file",
            &name,
            "application/octet-stream",
            b"# notes\n",
        )])
        .unwrap();
        assert_eq!(got.files[0].label, format!("{}.md", "n".repeat(197)));
        assert_eq!(got.files[0].media_type, "text/markdown");
        assert_eq!(clip_label("short.md"), "short.md");
        assert_eq!(clip_label(&"x".repeat(250)).len(), 200);
    }

    // clipLabel

    #[test]
    fn clip_label_counts_utf_16_code_units() {
        let units = |s: &str| s.encode_utf16().count();
        assert_eq!(clip_label(&"y".repeat(200)), "y".repeat(200));
        assert_eq!(clip_label(&"y".repeat(201)), "y".repeat(200));
        // 153 units in 303 bytes is under the cap
        let accents = format!("{}.md", "\u{e9}".repeat(150));
        assert_eq!(clip_label(&accents), accents);
        assert_eq!(
            clip_label(&format!("{}.md", "\u{e9}".repeat(250))),
            format!("{}.md", "\u{e9}".repeat(197))
        );
        // an emoji is two units: 100 of them fit, and the cut falls between two
        assert_eq!(
            clip_label(&"\u{1f600}".repeat(100)),
            "\u{1f600}".repeat(100)
        );
        let cut = clip_label(&format!(
            "{}\u{1f600}{}.md",
            "a".repeat(195),
            "b".repeat(50)
        ));
        assert_eq!(cut, format!("{}\u{1f600}.md", "a".repeat(195)));
        assert_eq!(units(&cut), 200);
    }

    #[test]
    fn clip_label_keeps_an_extension_of_up_to_16_units_with_its_dot() {
        let long = "a".repeat(250);
        assert_eq!(
            clip_label(&format!("{long}.{}", "e".repeat(15))),
            format!("{}.{}", "a".repeat(184), "e".repeat(15))
        );
        assert_eq!(
            clip_label(&format!("{long}.{}", "e".repeat(16))),
            "a".repeat(200)
        );
        // only what follows the last dot is the extension
        assert_eq!(
            clip_label(&format!("{long}.tar.gz")),
            format!("{}.gz", "a".repeat(197))
        );
        assert_eq!(
            clip_label(&format!("{long}.")),
            format!("{}.", "a".repeat(199))
        );
        // a leading dot starts no extension
        assert_eq!(
            clip_label(&format!(".{}", "h".repeat(250))),
            format!(".{}", "h".repeat(199))
        );
        // the extension is measured in units too: seven emoji and the dot are 15
        assert_eq!(
            clip_label(&format!("{long}.{}", "\u{1f600}".repeat(7))),
            format!("{}.{}", "a".repeat(185), "\u{1f600}".repeat(7))
        );
        assert_eq!(
            clip_label(&format!("{long}.{}", "\u{1f600}".repeat(8))),
            "a".repeat(200)
        );
    }

    #[test]
    fn clip_label_leaves_u_fffd_where_a_cut_splits_a_surrogate_pair() {
        // JavaScript's slice leaves the pair's first half there; Bun writes
        // that half as U+FFFD wherever the label is written out as UTF-8
        assert_eq!(
            clip_label(&format!(
                "{}\u{1f600}{}.md",
                "a".repeat(196),
                "b".repeat(50)
            )),
            format!("{}\u{fffd}.md", "a".repeat(196))
        );
        assert_eq!(
            clip_label(&format!("{}\u{1f600}{}", "a".repeat(199), "b".repeat(50))),
            format!("{}\u{fffd}", "a".repeat(199))
        );
        assert_eq!(
            clip_label(&format!("{}.md", "\u{1f600}".repeat(101))),
            format!("{}\u{fffd}.md", "\u{1f600}".repeat(98))
        );
        // a cut that falls beside the pair leaves it whole or leaves it out
        assert_eq!(
            clip_label(&format!(
                "{}\u{1f600}{}.md",
                "a".repeat(197),
                "b".repeat(50)
            )),
            format!("{}.md", "a".repeat(197))
        );
    }

    // readIntake's own checks

    #[test]
    fn anything_but_a_multipart_type_is_a_415() {
        let body = form(&[field("text", "one")]);
        let not = refused(415, "send a project as multipart/form-data");
        assert_eq!(read(None, None, &body), not);
        assert_eq!(read(Some(b""), None, &body), not);
        assert_eq!(read(Some(b"text/plain; boundary=XbX"), None, &body), not);
        assert_eq!(
            read(
                Some(b"application/x-www-form-urlencoded"),
                None,
                b"text=one"
            ),
            not
        );
        assert_eq!(
            read(Some(b"x-multipart/form-data; boundary=XbX"), None, &body),
            not
        );
        // the type in any case, and whatever follows it
        for ok in [
            &b"Multipart/Form-Data; boundary=XbX"[..],
            b"MULTIPART/FORM-DATA; BOUNDARY=XbX",
            b"multipart/form-datax; boundary=XbX",
        ] {
            assert_eq!(read(Some(ok), None, &body).unwrap().text, "one", "{ok:?}");
        }
    }

    #[test]
    fn a_type_sent_twice_is_tested_joined_and_read_by_its_first() {
        // measured on `Bun.serve`: `headers.get` joins the two with ", ",
        // and the form's reader goes by the first header alone
        let body = form(&[field("text", "one")]);
        let twice = |first: &'static str, second: &'static str| {
            let mut headers = HeaderMap::new();
            headers.append("content-type", HeaderValue::from_static(first));
            headers.append("content-type", HeaderValue::from_static(second));
            read_with(&headers, &body)
        };
        assert_eq!(
            twice("multipart/form-data; boundary=XbX", "text/plain")
                .unwrap()
                .text,
            "one"
        );
        assert_eq!(
            twice("text/plain", "multipart/form-data; boundary=XbX"),
            refused(415, "send a project as multipart/form-data")
        );
        assert_eq!(
            twice("multipart/form-data", "multipart/form-data; boundary=XbX"),
            refused(400, "the form could not be read")
        );
    }

    #[test]
    fn blanks_and_tabs_around_the_type_are_not_part_of_it() {
        let body = form(&[field("text", "one")]);
        assert_eq!(
            read(
                Some(b" \tmultipart/form-data; boundary=XbX \t"),
                None,
                &body
            )
            .unwrap()
            .text,
            "one"
        );
    }

    #[test]
    fn a_length_over_the_cap_is_a_413_and_one_that_is_no_number_is_over_nothing() {
        let body = form(&[field("text", "one")]);
        let over = refused(413, "a project's inputs come to over 100 MB");
        assert_eq!(BODY_MAX, 105_906_176);
        assert_eq!(read(Some(CT), Some("105906177"), &body), over);
        assert_eq!(read(Some(CT), Some("1e9"), &body), over);
        assert_eq!(read(Some(CT), Some("Infinity"), &body), over);
        assert_eq!(read(Some(CT), Some("0x7000000"), &body), over);
        for under in ["105906176", "abc", "", "-1", "12 34"] {
            assert_eq!(
                read(Some(CT), Some(under), &body).unwrap().text,
                "one",
                "{under:?}"
            );
        }
        // the type is looked at first
        assert_eq!(
            read(Some(b"text/plain"), Some("105906177"), &body),
            refused(415, "send a project as multipart/form-data")
        );
    }

    #[test]
    fn a_form_bun_cannot_read_is_a_400() {
        let not = refused(400, "the form could not be read");
        assert_eq!(read(Some(CT), None, b""), not);
        assert_eq!(read(Some(CT), None, &field("text", "one")), not);
        assert_eq!(
            read(
                Some(b"multipart/form-data"),
                None,
                &form(&[field("text", "one")])
            ),
            not
        );
    }

    #[test]
    fn an_empty_form_is_an_empty_intake_from_the_sheet() {
        assert_eq!(
            read(Some(CT), None, END),
            Ok(Intake {
                via: "sheet".into(),
                ..Intake::default()
            })
        );
    }

    #[test]
    fn the_words_join_with_a_blank_line_and_the_links_and_files_keep_their_order() {
        let got = intake(&[
            field("urls[]", "https://b"),
            field("text", "one"),
            upload("files[]", "b.md", "text/markdown", b"b"),
            field("url", "https://a"),
            field("text", "two"),
            upload("file", "a.md", "text/markdown", b"a"),
            field("other", "ignored"),
            field("text", ""),
        ])
        .unwrap();
        assert_eq!(got.text, "one\n\ntwo\n\n");
        assert_eq!(got.urls, ["https://a", "https://b"]);
        let labels: Vec<&str> = got.files.iter().map(|f| f.label.as_str()).collect();
        assert_eq!(labels, ["a.md", "b.md"]);
        assert_eq!((got.repo, got.via.as_str()), (None, "sheet"));
    }

    #[test]
    fn a_string_among_the_files_and_a_file_among_the_links_or_the_words_is_skipped() {
        let got = intake(&[
            field("file", "a string"),
            upload("file", "a.md", "text/markdown", b"a"),
            upload("url", "u.txt", "text/plain", b"u"),
            field("url", "https://a"),
            upload("text", "t.txt", "text/plain", b"t"),
            field("text", "one"),
        ])
        .unwrap();
        assert_eq!(got.text, "one");
        assert_eq!(got.urls, ["https://a"]);
        assert_eq!(got.files.len(), 1);
        // the string still counts toward the files' limit, the file not toward the links'
        let mut files: Vec<Vec<u8>> = (0..50)
            .map(|i| upload("file", &format!("n{i}.txt"), "text/plain", b"x"))
            .collect();
        files.push(field("files[]", "a string"));
        assert_eq!(intake(&files), refused(400, "at most 50 files at a time"));
        let mut links: Vec<Vec<u8>> = (0..50)
            .map(|i| field("url", &format!("https://example.com/{i}")))
            .collect();
        links.push(upload("urls[]", "u.txt", "text/plain", b"u"));
        assert_eq!(intake(&links).unwrap().urls.len(), 50);
        // too many of both: the files are counted first
        files.extend(links);
        files.push(field("url", "https://example.com/one-more"));
        assert_eq!(intake(&files), refused(400, "at most 50 files at a time"));
    }

    #[test]
    fn a_file_with_no_name_is_called_upload() {
        // Bun's own FormData writes a Blob appended without a name this way
        let got = intake(&[upload("file", "", "application/octet-stream", b"x")]).unwrap();
        assert_eq!(
            got.files,
            vec![IntakeFile {
                label: "upload".into(),
                media_type: String::new(),
                data: b"x".to_vec(),
            }]
        );
    }

    #[test]
    fn repo_is_the_first_one_when_it_is_a_string_that_is_not_blank() {
        let repo = |parts: &[Vec<u8>]| intake(parts).unwrap().repo;
        assert_eq!(
            repo(&[field("repo", "https://github.com/a/b")]).as_deref(),
            Some("https://github.com/a/b")
        );
        // kept as sent, blanks and all
        assert_eq!(repo(&[field("repo", " r ")]).as_deref(), Some(" r "));
        assert_eq!(repo(&[field("repo", "")]), None);
        assert_eq!(repo(&[field("repo", " \t\r\n")]), None);
        // JavaScript's trim takes a no-break space and a BOM for blanks, and
        // U+0085 for none
        assert_eq!(repo(&[field("repo", " \u{a0}\u{feff}\u{2028}")]), None);
        assert_eq!(repo(&[field("repo", "\u{85}")]).as_deref(), Some("\u{85}"));
        // `form.get` is the first of the name, whatever it holds
        assert_eq!(repo(&[field("repo", ""), field("repo", "late")]), None);
        assert_eq!(
            repo(&[field("repo", "first"), field("repo", "late")]).as_deref(),
            Some("first")
        );
        assert_eq!(
            repo(&[
                upload("repo", "r.txt", "text/plain", b"r"),
                field("repo", "late")
            ]),
            None
        );
    }

    #[test]
    fn via_is_cli_only_when_the_first_one_says_just_that() {
        let via = |parts: &[Vec<u8>]| intake(parts).unwrap().via;
        assert_eq!(via(&[field("via", "cli")]), "cli");
        assert_eq!(via(&[field("text", "x")]), "sheet");
        assert_eq!(via(&[field("via", "sheet")]), "sheet");
        assert_eq!(via(&[field("via", " cli")]), "sheet");
        assert_eq!(via(&[field("via", "CLI")]), "sheet");
        assert_eq!(via(&[field("via", "sheet"), field("via", "cli")]), "sheet");
        assert_eq!(via(&[field("via", "cli"), field("via", "sheet")]), "cli");
        assert_eq!(
            via(&[
                upload("via", "v.txt", "text/plain", b"cli"),
                field("via", "cli")
            ]),
            "sheet"
        );
    }

    #[test]
    fn a_type_that_names_urlencoded_is_read_as_urlencoded() {
        let ct = b"multipart/form-data; boundary=XbX; application/x-www-form-urlencoded";
        assert_eq!(
            seen(ct, b"text=hello+there&via=cli&url=a%20b&text=two%C3%A9%ff"),
            "text=hello there | via=cli | url=a b | text=two\u{e9}\u{fffd}"
        );
        // the body is text before it is a form: a raw byte that is not UTF-8
        // is U+FFFD before any %XX is decoded, and one leading BOM goes
        assert_eq!(seen(ct, b"text=\xc3%A9"), "text=\u{fffd}\u{fffd}");
        assert_eq!(
            seen(ct, b"\xef\xbb\xbf\xef\xbb\xbftext=a"),
            "\u{feff}text=a"
        );
        assert_eq!(
            seen(ct, b"text&=x&&te%78t=a=b&text=%zz%4"),
            "text= | =x | text=a=b | text=%zz%4"
        );
        assert_eq!(seen(ct, b""), "nothing");
        // a multipart body under it is one odd pair, not parts
        assert_eq!(
            seen(ct, &form(&[field("text", "one")])),
            "--XbX\\r\\nContent-Disposition: form-data; name=\"text\"\\r\\n\\r\\none\\r\\n--XbX--\\r\\n"
        );
        // in any case, anywhere in the type
        let upper = b"multipart/form-data; x=APPLICATION/X-WWW-FORM-URLENCODED";
        let got = read(
            Some(upper),
            None,
            b"text=a+b&text=c&urls[]=u&repo=r&via=cli",
        )
        .unwrap();
        assert_eq!(
            got,
            Intake {
                text: "a b\n\nc".into(),
                urls: vec!["u".into()],
                files: vec![],
                repo: Some("r".into()),
                via: "cli".into(),
            }
        );
    }

    // the request's boundary

    #[test]
    fn the_boundary_quoted_or_not_with_other_parameters_around_it() {
        let body = form(&[field("text", "one")]);
        for ct in [
            &b"multipart/form-data; boundary=XbX"[..],
            b"multipart/form-data; boundary=\"XbX\"",
            b"multipart/form-data;boundary=XbX",
            b"multipart/form-data;\t \tboundary=XbX",
            b"multipart/form-data ; boundary=XbX",
            b"multipart/form-data;; boundary=XbX",
            b"multipart/form-data; boundary=XbX;",
            b"multipart/form-data; charset=utf-8; boundary=XbX",
            b"multipart/form-data; boundary=XbX; charset=utf-8",
            b"multipart/form-data; boundary=\"XbX\"; charset=utf-8",
            b"multipart/form-data; BOUNDARY=XbX",
            b"multipart/form-data; bOuNdArY=XbX",
            b"x-multipart/form-data; boundary=XbX",
            b"text/plain; x=multipart/form-data; boundary=XbX",
            b"\"multipart/form-data\"; boundary=XbX",
        ] {
            assert_eq!(
                seen(ct, &body),
                "text=one",
                "{:?}",
                String::from_utf8_lossy(ct)
            );
        }
    }

    #[test]
    fn a_type_with_no_boundary_parameter_is_unreadable() {
        let body = form(&[field("text", "one")]);
        for ct in [
            &b"multipart/form-data"[..],
            b"multipart/form-data; boundary",
            b"multipart/form-data; boundary=",
            b"multipart/form-data; boundary = XbX",
            b"multipart/form-data; boundary =XbX",
            b"multipart/form-data boundary=XbX",
            b"multipart/form-data, boundary=XbX",
            b"multipart/form-data; xboundary=XbX",
            b"multipart/form-data; x-boundary=XbX",
            b"multipart/form-data; x boundary=XbX",
            b"multipart/form-data; x=boundary=XbX",
            b"boundary=XbX; multipart/form-data",
            b"multipart/mixed; boundary=XbX",
            b"text/plain; boundary=XbX",
        ] {
            assert_eq!(
                seen(ct, &body),
                "unreadable",
                "{:?}",
                String::from_utf8_lossy(ct)
            );
        }
    }

    #[test]
    fn the_first_boundary_parameter_decides() {
        let body = form(&[field("text", "one")]);
        assert_eq!(
            seen(b"multipart/form-data; boundary=XbX; boundary=nope", &body),
            "text=one"
        );
        assert_eq!(
            seen(b"multipart/form-data; boundary=nope; boundary=XbX", &body),
            "unreadable"
        );
        assert_eq!(
            seen(b"multipart/form-data; boundary=; boundary=XbX", &body),
            "unreadable"
        );
        assert_eq!(
            seen(b"multipart/form-data; boundary=\"a\"b; boundary=XbX", &body),
            "unreadable"
        );
        // a parameter that only starts or ends like it is passed over
        assert_eq!(
            seen(
                b"multipart/form-data; xboundary=nope; boundaryx=nope; boundary =nope; boundary=XbX",
                &body
            ),
            "text=one"
        );
    }

    #[test]
    fn a_quoted_string_in_the_type_hides_what_is_in_it() {
        let body = form(&[field("text", "one")]);
        for ct in [
            &b"multipart/form-data; a=\"x; boundary=nope\"; boundary=XbX"[..],
            b"multipart/form-data; a=\"boundary=nope\"; boundary=XbX",
            // a backslash in one takes the next byte with it
            b"multipart/form-data; a=\"x\\\"; boundary=nope\"; boundary=XbX",
            b"multipart/form-data; a=\"x\\\\\"; boundary=XbX",
            b"multipart/form-data; a=\"1\" b=\"2; boundary=nope\"; boundary=XbX",
            // one left open after the boundary is no matter
            b"multipart/form-data; boundary=\"XbX\"; x=\"",
            // a single quote opens nothing, nor does a backslash outside
            b"multipart/form-data; a='x'; boundary=XbX",
            b"multipart/form-data; a=\\; boundary=XbX",
        ] {
            assert_eq!(
                seen(ct, &body),
                "text=one",
                "{:?}",
                String::from_utf8_lossy(ct)
            );
        }
        for ct in [
            // one left open hides the rest of the type
            &b"multipart/form-data; a=\"x; boundary=XbX"[..],
            b"multipart/form-data; a=x\"y; boundary=XbX",
            b"multipart/form-data; a=\"x\\\"; boundary=XbX",
            b"multipart/form-data; a=\\\"; boundary=XbX",
            b"multipart/form-data\"; boundary=XbX",
            b"multipart/form-data; \"boundary=XbX\"",
        ] {
            assert_eq!(
                seen(ct, &body),
                "unreadable",
                "{:?}",
                String::from_utf8_lossy(ct)
            );
        }
    }

    #[test]
    fn the_boundarys_value_runs_to_the_next_semicolon() {
        let body = form(&[field("text", "one")]);
        let with = |boundary: &str| {
            String::from_utf8(body.clone())
                .unwrap()
                .replace("XbX", boundary)
                .into_bytes()
        };
        // what is not a semicolon is the boundary's: a blank, a comma, a quote
        for (ct, boundary) in [
            (
                &b"multipart/form-data; boundary=XbX ; charset=utf-8"[..],
                "XbX ",
            ),
            (
                b"multipart/form-data; boundary=XbX, charset=utf-8",
                "XbX, charset=utf-8",
            ),
            (b"multipart/form-data; boundary=X b X", "X b X"),
            (b"multipart/form-data; boundary='XbX'", "'XbX'"),
            (b"multipart/form-data; boundary=XbX\"", "XbX\""),
            (b"multipart/form-data; boundary=X\\bX", "X\\bX"),
            (b"multipart/form-data; boundary=\"X b X\"", "X b X"),
            (b"multipart/form-data; boundary=\"X\\\"bX\"", "X\\\"bX"),
            (b"multipart/form-data; boundary=\"\"\"", "\""),
            (b"multipart/form-data; boundary==XbX", "=XbX"),
            // an empty one is a boundary too
            (b"multipart/form-data; boundary=\"\"", ""),
            (b"multipart/form-data; boundary=;XbX", ""),
        ] {
            let ct_words = String::from_utf8_lossy(ct);
            assert_eq!(seen(ct, &with(boundary)), "text=one", "{ct_words:?}");
            assert_eq!(seen(ct, &with("other")), "unreadable", "{ct_words:?}");
        }
        // a quoted one has to end in its quote right before the semicolon
        for ct in [
            &b"multipart/form-data; boundary=\"XbX"[..],
            b"multipart/form-data; boundary=\"",
            b"multipart/form-data; boundary=\"XbX\"x",
            b"multipart/form-data; boundary=\"XbX\" ; charset=utf-8",
            b"multipart/form-data; boundary=\"Xb\"X",
            b"multipart/form-data; boundary=\"X;bX\"",
            b"multipart/form-data; boundary=\"nope; boundary=XbX\"",
        ] {
            assert_eq!(
                seen(ct, &body),
                "unreadable",
                "{:?}",
                String::from_utf8_lossy(ct)
            );
        }
        // the body's boundary is the type's, byte for byte
        assert_eq!(
            seen(b"multipart/form-data; boundary=xbx", &body),
            "unreadable"
        );
    }

    #[test]
    fn a_boundary_of_73_bytes_is_too_long() {
        let body = form(&[field("text", "one")]);
        for (len, want) in [
            (70, "text=one"),
            (72, "text=one"),
            (73, "unreadable"),
            (100, "unreadable"),
        ] {
            let boundary = "b".repeat(len);
            let ct = format!("multipart/form-data; boundary={boundary}");
            let body = String::from_utf8(body.clone())
                .unwrap()
                .replace("XbX", &boundary);
            assert_eq!(seen(ct.as_bytes(), body.as_bytes()), want, "{len}");
        }
        let webkit = "----WebKitFormBoundary4bf4e4d324f14c71bc276cc85970111b";
        let ct = format!("multipart/form-data; boundary={webkit}");
        let body = String::from_utf8(body).unwrap().replace("XbX", webkit);
        assert_eq!(seen(ct.as_bytes(), body.as_bytes()), "text=one");
    }

    // the body's framing

    #[test]
    fn a_body_with_no_closing_boundary_is_unreadable() {
        assert_eq!(seen(CT, b""), "unreadable");
        assert_eq!(seen(CT, b"hello world"), "unreadable");
        assert_eq!(seen(CT, b"--XbX\r\n"), "unreadable");
        assert_eq!(seen(CT, &field("text", "one")), "unreadable");
        assert_eq!(
            seen(CT, &[field("text", "one"), b"--XbX\r\n".to_vec()].concat()),
            "unreadable"
        );
    }

    #[test]
    fn only_the_closing_boundary_is_a_form_with_nothing_in_it() {
        assert_eq!(seen(CT, b"--XbX--\r\n"), "nothing");
        assert_eq!(seen(CT, b"--XbX--"), "nothing");
    }

    #[test]
    fn the_closing_boundary_needs_no_line_break_around_it() {
        let one = field("text", "one");
        assert_eq!(seen(CT, &[&one[..], b"--XbX--"].concat()), "text=one");
        assert_eq!(seen(CT, &[&one[..], b"--XbX--\n"].concat()), "text=one");
        // nor before it: the data just ends there
        assert_eq!(
            seen(
                CT,
                b"--XbX\r\nContent-Disposition: form-data; name=\"text\"\r\n\r\none--XbX--\r\n"
            ),
            "text=one"
        );
    }

    #[test]
    fn what_is_before_the_first_boundary_line_and_after_the_last_closing_one_is_dropped() {
        let one = form(&[field("text", "one")]);
        assert_eq!(
            seen(CT, &[b"this is a preamble\r\n", &one[..]].concat()),
            "text=one"
        );
        assert_eq!(seen(CT, &[b"preamble", &one[..]].concat()), "text=one");
        assert_eq!(seen(CT, &[b"\r\n", &one[..]].concat()), "text=one");
        // a part with no boundary line above it is a preamble too
        assert_eq!(
            seen(
                CT,
                &[
                    b"Content-Disposition: form-data; name=\"text\"\r\n\r\nzero\r\n",
                    &one[..]
                ]
                .concat()
            ),
            "text=one"
        );
        assert_eq!(
            seen(CT, &[&one[..], b"this is an epilogue\r\n"].concat()),
            "text=one"
        );
        // a part after the closing boundary is an epilogue
        assert_eq!(
            seen(CT, &[&one[..], &field("text", "two")[..]].concat()),
            "text=one"
        );
    }

    #[test]
    fn the_last_closing_boundary_ends_the_form() {
        // so an earlier one is inside the part above it
        let one = form(&[field("text", "one")]);
        assert_eq!(seen(CT, &[&one[..], END].concat()), "text=one\\r\\n--XbX--");
        assert_eq!(
            seen(CT, &[&one[..], &form(&[field("text", "two")])[..]].concat()),
            "text=one\\r\\n--XbX-- | text=two"
        );
        // one inside the data is data while a real one follows, and the end when none does
        assert_eq!(parts(&[field("text", "a--XbX--b")]), "text=a--XbX--b");
        assert_eq!(seen(CT, &field("text", "a--XbX--b")), "text=a");
    }

    #[test]
    fn a_boundary_line_splits_the_data_it_is_in() {
        // the boundary's words alone are data
        assert_eq!(parts(&[field("text", "a--XbXb")]), "text=a--XbXb");
        // with its line break they start a part, here one with no headers
        assert_eq!(parts(&[field("text", "a--XbX\r\nb")]), "unreadable");
        assert_eq!(
            seen(
                CT,
                b"--XbX\r\nContent-Disposition: form-data; name=\"text\"\r\n\r\none--XbX\r\nContent-Disposition: form-data; name=\"text\"\r\n\r\ntwo\r\n--XbX--\r\n"
            ),
            "text=one | text=two"
        );
    }

    #[test]
    fn a_boundary_line_is_the_boundary_and_a_crlf_and_nothing_else() {
        let one = form(&[field("text", "one")]);
        let text = String::from_utf8(one).unwrap();
        // LF-only line ends: the closing boundary is found and no part is
        assert_eq!(seen(CT, text.replace("\r\n", "\n").as_bytes()), "nothing");
        assert_eq!(
            seen(CT, text.replacen("--XbX\r\n", "--XbX  \r\n", 1).as_bytes()),
            "nothing"
        );
        assert_eq!(
            seen(CT, text.replacen("--XbX\r\n", "XbX\r\n", 1).as_bytes()),
            "nothing"
        );
    }

    #[test]
    fn a_part_needs_a_blank_line_after_its_headers() {
        let after = form(&[field("text", "after")]);
        // LF-only headers under CRLF boundaries
        assert_eq!(
            seen(
                CT,
                b"--XbX\r\nContent-Disposition: form-data; name=\"text\"\n\none\r\n--XbX--\r\n"
            ),
            "unreadable"
        );
        // headers and no blank line, no headers and no blank line, nothing at all
        assert_eq!(
            seen(
                CT,
                b"--XbX\r\nContent-Disposition: form-data; name=\"text\"\r\nhello\r\n--XbX--\r\n"
            ),
            "unreadable"
        );
        assert_eq!(seen(CT, b"--XbX\r\nhello\r\n--XbX--\r\n"), "unreadable");
        assert_eq!(seen(CT, &[b"--XbX\r\n", &after[..]].concat()), "unreadable");
        // a blank line straight away is no header end: the end is two line breaks
        assert_eq!(
            seen(CT, &[b"--XbX\r\n\r\nhello\r\n", &after[..]].concat()),
            "unreadable"
        );
        // and two line breaks straight away are one empty header line, with no colon
        assert_eq!(
            seen(CT, &[b"--XbX\r\n\r\n\r\n", &after[..]].concat()),
            "unreadable"
        );
    }

    #[test]
    fn one_line_break_before_the_next_boundary_is_the_parts_own() {
        assert_eq!(parts(&[field("text", "")]), "text=");
        assert_eq!(parts(&[field("text", "one\r\n")]), "text=one\\r\\n");
        assert_eq!(
            parts(&[field("text", "one\r\n\r\n")]),
            "text=one\\r\\n\\r\\n"
        );
        assert_eq!(parts(&[field("text", "\r\n")]), "text=\\r\\n");
        assert_eq!(parts(&[field("text", "\r\none")]), "text=\\r\\none");
        // a bare LF before the boundary is the data's
        assert_eq!(
            seen(
                CT,
                b"--XbX\r\nContent-Disposition: form-data; name=\"text\"\r\n\r\none\n--XbX--\r\n"
            ),
            "text=one\\n"
        );
        assert_eq!(
            parts(&[upload("file", "a.txt", "text/plain", b"a\r\n\r\nb")]),
            "file=file(a.txt, text/plain;charset=utf-8, a\\r\\n\\r\\nb)"
        );
        assert_eq!(
            parts(&[upload("file", "a.md", "text/markdown", b"")]),
            "file=file(a.md, text/markdown, )"
        );
        // every byte of a file comes through
        let all: Vec<u8> = (0..=255).collect();
        let got = intake(&[upload("file", "a.bin", "application/octet-stream", &all)]).unwrap();
        assert_eq!(got.files[0].data, all);
        assert_eq!(got.files[0].media_type, "application/octet-stream");
    }

    // a part's headers

    #[test]
    fn fields_come_in_the_order_sent_and_a_name_may_repeat() {
        assert_eq!(
            parts(&[
                field("text", "one"),
                field("url", "https://a"),
                field("text", "two"),
                field("via", "cli")
            ]),
            "text=one | url=https://a | text=two | via=cli"
        );
        assert_eq!(
            parts(&[field("files[]", "x"), field("a=b", "x"), field("a;b", "x")]),
            "files[]=x | a=b=x | a;b=x"
        );
    }

    #[test]
    fn a_type_under_the_disposition_is_never_read() {
        // the order a browser and Bun's own FormData write: the file's type
        // is then its extension's, whatever the part says
        assert_eq!(
            parts(&[upload(
                "file",
                "voice.webm",
                "audio/webm;codecs=opus",
                b"abc"
            )]),
            "file=file(voice.webm, video/webm, abc)"
        );
        assert_eq!(
            parts(&[upload(
                "file",
                "notes.md",
                "application/octet-stream",
                b"# hi"
            )]),
            "file=file(notes.md, text/markdown, # hi)"
        );
        assert_eq!(
            parts(&[upload("file", "a.md", "IMAGE/PNG", b"# hi")]),
            "file=file(a.md, text/markdown, # hi)"
        );
        assert_eq!(
            parts(&[upload("file", "a/b.txt", "text/plain", b"x")]),
            "file=file(a/b.txt, text/plain;charset=utf-8, x)"
        );
        // and none at all when the extension says nothing
        assert_eq!(
            parts(&[upload("file", "a.zzzq", "image/png", b"hello")]),
            "file=file(a.zzzq, , hello)"
        );
        assert_eq!(
            parts(&[upload("file", "notes", "audio/webm;codecs=opus", b"hello")]),
            "file=file(notes, , hello)"
        );
        // nothing under a file's disposition is read, a line with no colon included
        assert_eq!(
            parts(&[part(
                &[
                    b"Content-Disposition: form-data; name=\"file\"; filename=\"a.md\"",
                    b"garbage line"
                ],
                b"hello"
            )]),
            "file=file(a.md, text/markdown, hello)"
        );
    }

    /// A file named `notes` under these lines and then its disposition.
    fn typed(lines: &[&[u8]]) -> String {
        let mut headers = lines.to_vec();
        headers.push(b"Content-Disposition: form-data; name=\"file\"; filename=\"notes\"");
        parts(&[part(&headers, b"hello")])
    }

    #[test]
    fn a_type_above_the_disposition_is_kept_as_sent() {
        let file = |media_type: &str| format!("file=file(notes, {media_type}, hello)");
        assert_eq!(
            typed(&[b"Content-Type: audio/webm;codecs=opus"]),
            file("audio/webm;codecs=opus")
        );
        // in its own case, with its parameters
        assert_eq!(
            typed(&[b"Content-Type: Text/Markdown; charset=UTF-8"]),
            file("Text/Markdown; charset=UTF-8")
        );
        assert_eq!(typed(&[b"Content-Type: nonsense"]), file("nonsense"));
        // blanks, tabs and semicolons go from its ends, and stay inside it
        assert_eq!(
            typed(&[b"Content-Type:  \t audio/webm ; \t "]),
            file("audio/webm")
        );
        assert_eq!(
            typed(&[b"Content-Type: text/\tplain; a=b c"]),
            file("text/\\tplain; a=b c")
        );
        // the header's name in any case, a blank after its colon or none
        assert_eq!(typed(&[b"content-type:image/png"]), file("image/png"));
        assert_eq!(typed(&[b"CONTENT-TYPE: image/png"]), file("image/png"));
        // but nothing between the name and the colon, and no other name
        assert_eq!(typed(&[b"Content-Type : image/png"]), file(""));
        assert_eq!(typed(&[b"Content-Types: image/png"]), file(""));
        // it beats the extension and the first bytes
        assert_eq!(
            parts(&[part(
                &[
                    b"Content-Type: application/zip",
                    b"Content-Disposition: form-data; name=\"file\"; filename=\"a.md\""
                ],
                b"\x89PNG\r\n\x1a\n"
            )]),
            "file=file(a.md, application/zip, \u{fffd}PNG\\r\\n\u{1a}\\n)"
        );
        // and means nothing on a string
        assert_eq!(
            parts(&[part(
                &[
                    b"Content-Type: image/gif",
                    b"Content-Disposition: form-data; name=\"text\""
                ],
                b"hello"
            )]),
            "text=hello"
        );
    }

    #[test]
    fn the_first_type_that_says_anything_is_the_parts() {
        let file = |media_type: &str| format!("file=file(notes, {media_type}, hello)");
        assert_eq!(
            typed(&[b"Content-Type: image/png", b"Content-Type: image/gif"]),
            file("image/png")
        );
        assert_eq!(
            typed(&[b"Content-Type:", b"Content-Type: image/gif"]),
            file("image/gif")
        );
        assert_eq!(
            typed(&[b"Content-Type:   ", b"Content-Type: image/gif"]),
            file("image/gif")
        );
        assert_eq!(
            typed(&[b"Content-Type: \t;\t; ", b"Content-Type: image/gif"]),
            file("image/gif")
        );
        // one with a byte outside tab and printable ASCII says nothing
        assert_eq!(typed(&[b"Content-Type: text/m\xc3\xa9"]), file(""));
        assert_eq!(typed(&[b"Content-Type: text/plain\x7f"]), file(""));
        assert_eq!(typed(&[b"Content-Type: image/p\x00g"]), file(""));
        assert_eq!(typed(&[b"Content-Type:\x0bimage/png"]), file(""));
        assert_eq!(
            typed(&[b"Content-Type: te\x80xt", b"Content-Type: image/gif"]),
            file("image/gif")
        );
        assert_eq!(
            typed(&[b"Content-Type: te\x01xt", b"Content-Type: image/gif"]),
            file("image/gif")
        );
        // and then the extension and the first bytes are asked after all
        assert_eq!(
            parts(&[part(
                &[
                    b"Content-Type: text/m\xc3\xa9",
                    b"Content-Disposition: form-data; name=\"file\"; filename=\"a.md\""
                ],
                b"hello"
            )]),
            "file=file(a.md, text/markdown, hello)"
        );
    }

    #[test]
    fn the_headers_are_read_until_the_name_and_the_filename_are_known() {
        // a filename first, the type under it is still read, and a second
        // disposition may bring the name
        assert_eq!(
            parts(&[part(
                &[
                    b"Content-Disposition: form-data; filename=\"notes\"",
                    b"Content-Type: image/png",
                    b"Content-Disposition: form-data; name=\"file\""
                ],
                b"hello"
            )]),
            "file=file(notes, image/png, hello)"
        );
        assert_eq!(
            parts(&[part(
                &[
                    b"Content-Disposition: form-data; name=\"file\"",
                    b"Content-Type: image/png",
                    b"Content-Disposition: form-data; filename=\"notes\""
                ],
                b"hello"
            )]),
            "file=file(notes, image/png, hello)"
        );
        // a later name replaces an earlier one
        assert_eq!(
            parts(&[part(
                &[
                    b"Content-Disposition: form-data; name=\"one\"",
                    b"Content-Disposition: form-data; name=\"two\""
                ],
                b"hello"
            )]),
            "two=hello"
        );
        // other headers are passed over, above or below
        assert_eq!(
            parts(&[part(
                &[
                    b"X-Extra: 1",
                    b"Content-Disposition: form-data; name=\"text\"",
                    b"Content-Transfer-Encoding: binary"
                ],
                b"hello"
            )]),
            "text=hello"
        );
    }

    #[test]
    fn a_header_line_with_no_colon_is_unreadable_where_it_is_read() {
        let lines = |headers: &[&[u8]]| parts(&[part(headers, b"hello")]);
        assert_eq!(
            lines(&[
                b"Content-Disposition: form-data; name=\"text\"",
                b"garbage line"
            ]),
            "unreadable"
        );
        assert_eq!(
            lines(&[
                b"garbage line",
                b"Content-Disposition: form-data; name=\"text\""
            ]),
            "unreadable"
        );
        // a folded header is a line with no colon
        assert_eq!(
            lines(&[b"Content-Disposition: form-data;", b" name=\"text\""]),
            "unreadable"
        );
        // the colon may be anywhere in the line
        assert_eq!(
            lines(&[b"Content-Disposition: form-data; name=\"a:b\"", b"x:"]),
            "a:b=hello"
        );
    }

    #[test]
    fn header_names_match_in_any_case_and_whole() {
        assert_eq!(
            parts(&[part(
                &[b"content-disposition:form-data;name=\"file\";filename=\"a.md\""],
                b"x"
            )]),
            "file=file(a.md, text/markdown, x)"
        );
        assert_eq!(
            parts(&[part(
                &[b"CONTENT-DISPOSITION: form-data; name=\"text\""],
                b"x"
            )]),
            "text=x"
        );
        for not in [
            &b"Content-Disposition : form-data; name=\"text\""[..],
            b" Content-Disposition: form-data; name=\"text\"",
            b"X-Content-Disposition: form-data; name=\"text\"",
            b"Content-Dispositions: form-data; name=\"text\"",
        ] {
            assert_eq!(
                parts(&[part(&[not], b"x")]),
                "nothing",
                "{:?}",
                String::from_utf8_lossy(not)
            );
        }
    }

    #[test]
    fn a_part_with_no_name_is_left_out() {
        // no disposition at all, and the part after it still read
        assert_eq!(
            parts(&[
                part(&[b"Content-Type: text/plain"], b"hello"),
                field("text", "after")
            ]),
            "text=after"
        );
        for none in [
            &b"form-data; filename=\"a.md\""[..],
            b"form-data; name=\"\"",
            b"form-data; name=\"\"; filename=\"a.md\"",
            b"form-data; name=",
            b"form-data; name",
            b"form-data;",
            b"form-data",
            b"",
        ] {
            assert_eq!(
                disposed(none),
                "nothing",
                "{:?}",
                String::from_utf8_lossy(none)
            );
        }
    }

    #[test]
    fn the_disposition_is_form_data_then_a_semicolon_or_nothing() {
        // the word in any case, blanks and tabs around it, or left out
        for ok in [
            &b"Form-Data; name=\"text\""[..],
            b"FORM-DATA; name=\"text\"",
            b"\tform-data;\tname=\"text\"",
            b"form-data;name=\"text\"",
            b"form-data;; name=\"text\"",
            b"form-data; ; name=\"text\"",
            b"name=\"text\"",
            b";name=\"text\"",
        ] {
            assert_eq!(disposed(ok), "text=x", "{:?}", String::from_utf8_lossy(ok));
        }
        // anything else in front is part of the first key, which is then not `name`
        for not in [
            &b"attachment; name=\"text\""[..],
            b"inline; name=\"text\"",
            b"form-data ; name=\"text\"",
            b"form-data name=\"text\"",
            b"form-dataX; name=\"text\"",
            b"xform-data; name=\"text\"",
            b";form-data; name=\"text\"",
            b"form-data; form-data; name=\"text\"",
            b"form-data; x; name=\"text\"",
            b"form-data; ,name=\"text\"",
            b"\x0bform-data; name=\"text\"",
        ] {
            assert_eq!(
                disposed(not),
                "nothing",
                "{:?}",
                String::from_utf8_lossy(not)
            );
        }
    }

    #[test]
    fn a_dispositions_keys_match_in_any_case_with_blanks_tabs_and_semicolons_around_them() {
        assert_eq!(disposed(b"form-data; NAME=\"text\""), "text=x");
        assert_eq!(
            disposed(b"form-data; Name=\"file\"; FileName=\"a.md\""),
            "file=file(a.md, text/markdown, x)"
        );
        assert_eq!(disposed(b"form-data; name\t=\"text\""), "text=x");
        assert_eq!(disposed(b"form-data; name;=\"text\""), "text=x");
        assert_eq!(disposed(b"form-data; ;;; name ;;=\"text\""), "text=x");
        assert_eq!(
            disposed(b"form-data; name=\"file\"\t;\tfilename=\"a.md\""),
            "file=file(a.md, text/markdown, x)"
        );
        // a blank after the equals sign is the value's: it runs to the quote
        assert_eq!(disposed(b"form-data; name = \"text\""), " =x");
        assert_eq!(disposed(b"form-data; name=\t\"text\""), "\\t=x");
        assert_eq!(
            disposed(b"form-data; name=\"t\"; filename = \"a.md\""),
            "t=file( , , x)"
        );
    }

    #[test]
    fn a_dispositions_value_runs_to_the_next_quote_or_the_lines_end() {
        // no quotes: to the line's end, blanks and tabs off the line's end
        assert_eq!(disposed(b"form-data; name=text"), "text=x");
        assert_eq!(disposed(b"form-data; name=text \t"), "text=x");
        assert_eq!(disposed(b"form-data; name=text\x0b"), "text\u{b}=x");
        assert_eq!(
            disposed(b"form-data; name=\"file\"; filename=a b.md"),
            "file=file(a b.md, text/markdown, x)"
        );
        // so a semicolon ends nothing
        assert_eq!(
            disposed(b"form-data; name=file; filename=\"a.md\""),
            "file; filename==x"
        );
        assert_eq!(
            disposed(b"form-data; name=t; filename=a.md"),
            "t; filename=a.md=x"
        );
        assert_eq!(
            disposed(b"form-data; name=\"file\"; filename=a.md; size=3"),
            "file=file(a.md; size=3, , x)"
        );
        assert_eq!(
            disposed(b"form-data; name=; filename=\"a.md\""),
            "; filename==x"
        );
        // a quote ends an unquoted value too
        assert_eq!(
            disposed(b"form-data; name=t\"u\"; filename=\"a.md\""),
            "t=file(a.md, text/markdown, x)"
        );
        // no closing quote: to the line's end
        assert_eq!(disposed(b"form-data; name=\"text"), "text=x");
        assert_eq!(
            disposed(b"form-data; name=\"file\"; filename=\"a.md"),
            "file=file(a.md, text/markdown, x)"
        );
        // what is inside the quotes is kept: blanks, semicolons, single quotes
        assert_eq!(disposed(b"form-data; name=\" text \""), " text =x");
        assert_eq!(disposed(b"form-data; name='text'"), "'text'=x");
        assert_eq!(
            disposed(b"form-data; name=\"a;b\"; filename=\"c;d.md\""),
            "a;b=file(c;d.md, text/markdown, x)"
        );
        assert_eq!(disposed(b"form-data; name=\"\"t\""), "nothing");
    }

    #[test]
    fn a_quote_after_a_backslash_does_not_end_a_value() {
        assert_eq!(disposed(b"form-data; name=\"te\\\"xt\""), "te\\\"xt=x");
        assert_eq!(
            disposed(b"form-data; name=\"file\"; filename=\"a\\\"b.md\""),
            "file=file(a\\\"b.md, text/markdown, x)"
        );
        // the backslash right before the quote is the one that counts, so
        // two of them hide the quote as one does
        assert_eq!(
            disposed(b"form-data; name=\"t\\\\\"; filename=\"a.md\""),
            "t\\\\\"; filename==x"
        );
        assert_eq!(
            disposed(b"form-data; name=\"file\"; filename=\"a\\\""),
            "file=file(a\\\", , x)"
        );
        // any other backslash is a backslash
        assert_eq!(
            disposed(b"form-data; name=\"file\"; filename=\"C:\\x\\y.txt\""),
            "file=file(C:\\x\\y.txt, text/plain;charset=utf-8, x)"
        );
        assert_eq!(disposed(b"form-data; name=\"t\\"), "t\\=x");
    }

    #[test]
    fn after_a_value_the_reader_skips_to_past_the_next_semicolon() {
        // with none, it stops: the filename is never reached
        assert_eq!(
            disposed(b"form-data; name=\"file\" filename=\"a.md\""),
            "file=x"
        );
        assert_eq!(disposed(b"form-data; name=\"t\", filename=\"a.md\""), "t=x");
        // what stands before the semicolon is skipped with it
        assert_eq!(
            disposed(b"form-data; name=\"file\"junk; filename=\"a.md\""),
            "file=file(a.md, text/markdown, x)"
        );
        assert_eq!(
            disposed(b"form-data; name=\"t\" filename=\"a.md\"; filename=\"b.md\""),
            "t=file(b.md, text/markdown, x)"
        );
        // an unquoted parameter in between swallows the next one up to its quote
        assert_eq!(
            disposed(b"form-data; foo=\"bar\"; name=\"file\"; x=y; filename=\"a.md\""),
            "file=x"
        );
        assert_eq!(disposed(b"form-data; a=b=c; name=\"t\""), "nothing");
        // a quoted one does not
        assert_eq!(
            disposed(b"form-data; foo=\"name=zzz\"; name=\"text\""),
            "text=x"
        );
        assert_eq!(disposed(b"form-data; a=\"b;c\"; name=\"t\""), "t=x");
    }

    #[test]
    fn the_reader_stops_once_it_has_a_name_and_a_filename() {
        assert_eq!(
            disposed(b"form-data; name=\"a\"; name=\"b\"; filename=\"c\"; filename=\"d\""),
            "b=file(c, , x)"
        );
        assert_eq!(
            disposed(b"form-data; filename=\"c\"; filename=\"d\"; name=\"a\"; name=\"b\""),
            "a=file(d, , x)"
        );
        // an empty filename is one, an empty name is not
        assert_eq!(
            disposed(b"form-data; name=\"t\"; filename=\"\"; filename=\"late.md\""),
            "t=file(, , x)"
        );
        assert_eq!(
            disposed(b"form-data; name=\"\"; filename=\"a.md\"; name=\"real\""),
            "real=file(a.md, text/markdown, x)"
        );
        assert_eq!(disposed(b"form-data; name=\"t\"; filename"), "t=x");
        assert_eq!(
            disposed(b"form-data; name=\"t\"; filename="),
            "t=file(, , x)"
        );
    }

    #[test]
    fn filename_star_is_not_a_filename() {
        assert_eq!(
            disposed(b"form-data; name=\"file\"; filename*=UTF-8''caf%C3%A9.md"),
            "file=x"
        );
        assert_eq!(
            disposed(
                b"form-data; name=\"file\"; filename=\"plain.md\"; filename*=UTF-8''caf%C3%A9.md"
            ),
            "file=file(plain.md, text/markdown, x)"
        );
        // before the filename it runs on to that one's quote and takes it along
        assert_eq!(
            disposed(
                b"form-data; name=\"file\"; filename*=UTF-8''caf%C3%A9.md; filename=\"plain.md\""
            ),
            "file=x"
        );
        assert_eq!(
            disposed(b"form-data; filename*=UTF-8''b.md; name=\"t\""),
            "nothing"
        );
    }

    // a file's name and type

    #[test]
    fn a_filename_is_kept_as_sent() {
        let named = |filename: &[u8]| {
            let disposition = [b"form-data; name=\"file\"; filename=\"", filename, b"\""].concat();
            match form_entries(CT, &form(&[under(&disposition, b"x")])).as_deref() {
                Some([(_, Held::File { name, .. })]) => name.clone(),
                other => panic!("not one file: {other:?}"),
            }
        };
        for same in [
            "my notes  file.md",
            "a%20b%C3%A9.md",
            "a%22b.md",
            "a/b.txt",
            "C:\\x\\y.txt",
            "a;b.txt",
            "a=b.txt",
            "caf\u{e9} \u{1f600}.md",
        ] {
            assert_eq!(named(same.as_bytes()), same);
        }
        // bytes that are not UTF-8 are U+FFFD, one a byte
        assert_eq!(named(b"caf\xe9.md"), "caf\u{fffd}.md");
        assert_eq!(named(b"\xff\xfe\xc3.md"), "\u{fffd}\u{fffd}\u{fffd}.md");
        // an empty one is a file with no name
        assert_eq!(
            parts(&[upload("file", "", "text/plain", b"hello")]),
            "file=file(, , hello)"
        );
        assert_eq!(
            disposed(b"form-data; filename=\"\"; name=\"file\""),
            "file=file(, , x)"
        );
    }

    #[test]
    fn a_file_with_no_type_read_gets_its_extensions() {
        for (name, want) in [
            ("a.md", "text/markdown"),
            ("a.markdown", "text/markdown"),
            ("a.txt", "text/plain;charset=utf-8"),
            ("a.json", "application/json;charset=utf-8"),
            ("a.pdf", "application/pdf"),
            ("a.zip", "application/zip"),
            ("a.bin", "application/octet-stream"),
            ("a.png", "image/png"),
            ("a.jpg", "image/jpeg"),
            ("a.jpeg", "image/jpeg"),
            ("a.gif", "image/gif"),
            ("a.webp", "image/webp"),
            ("a.heic", "image/heic"),
            ("a.bmp", "image/x-ms-bmp"),
            ("a.svg", "image/svg+xml"),
            // not the types canopy's own table has for these
            ("a.webm", "video/webm"),
            ("a.mp4", "video/mp4"),
            ("a.m4a", "audio/x-m4a"),
            ("a.wav", "audio/x-wav"),
            ("a.flac", "audio/x-flac"),
            ("a.aac", "audio/x-aac"),
            ("a.mp3", "audio/mpeg"),
            ("a.ogg", "audio/ogg"),
            ("a.oga", "audio/ogg"),
            ("a.opus", "audio/ogg"),
            ("a.weba", "audio/webm"),
            // Bun's own
            ("a.ts", "text/javascript;charset=utf-8"),
            ("a.tsx", "text/javascript;charset=utf-8"),
            ("a.mtsx", "text/javascript;charset=utf-8"),
            ("a.webmanifest", "application/manifest+json"),
            // its table cuts mime-db's n-gage, sfd-hdstx, vbox-extpack and
            // disposition-notification one character after the dash
            ("a.n-g", "application/vnd.nokia.n-gage.symbian.install"),
            ("a.sfd-h", "application/vnd.hydrostatix.sof-data"),
            ("a.vbox-e", "application/x-virtualbox-vbox-extpack"),
            ("a.disposition-n", "message/disposition-notification"),
            ("a.n-gage", ""),
            ("a.sfd-hdstx", ""),
            ("a.vbox-extpack", ""),
            ("a.disposition-notification", ""),
            // the longest of the others
            ("a.atomdeleted", "application/atomdeleted+xml"),
            ("a.zzzq", ""),
            ("notes", ""),
        ] {
            assert_eq!(type_of(name.as_bytes(), b"hello"), want, "{name}");
        }
    }

    #[test]
    fn the_extension_is_the_last_one_of_the_last_path_segment_in_any_case() {
        for (name, want) in [
            ("a.MD", "text/markdown"),
            ("a.Md", "text/markdown"),
            ("a.PNG", "image/png"),
            ("a.JPeG", "image/jpeg"),
            ("a.MARKDOWN", "text/markdown"),
            ("a.WEBMANIFEST", "application/manifest+json"),
            ("a..md", "text/markdown"),
            ("..md", "text/markdown"),
            (".hidden.md", "text/markdown"),
            ("a.tar.gz", "application/gzip"),
            ("/a.md", "text/markdown"),
            ("dir/a.md", "text/markdown"),
            // trailing slashes go before the segment is taken
            ("a.md/", "text/markdown"),
            ("a.md//", "text/markdown"),
            // a backslash is no slash
            ("a\\b.md", "text/markdown"),
            ("a.md\\b", ""),
            // a leading dot starts no extension, and an empty one is none
            (".md", ""),
            ("a/.md", ""),
            ("a/b.c/.md", ""),
            ("a.", ""),
            ("a.md.", ""),
            ("...", ""),
            ("a.b/c", ""),
            ("dir.png/a", ""),
            ("/", ""),
            // nothing is trimmed from it
            ("a.md ", ""),
            ("a. md", ""),
            ("a.md?x", ""),
            ("a.md#x", ""),
            ("a.m\u{e9}", ""),
        ] {
            assert_eq!(type_of(name.as_bytes(), b"hello"), want, "{name}");
        }
    }

    #[test]
    fn a_file_with_no_known_extension_gets_a_type_from_its_first_bytes() {
        for (data, want) in [
            (&b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"[..], "image/png"),
            (b"\x89PNG\r\n\x1a\n", "image/png"),
            (b"\x89PNG\r\n\x1a", ""),
            (b"\xff\xd8\xff\xe0\x00\x10JFIF", "image/jpeg"),
            (b"\xff\xd8\xff", "image/jpeg"),
            (b"\xff\xd8", ""),
            (b"GIF89a\x01\x00", "image/gif"),
            (b"GIF89", ""),
            (b"GIF87a\x01\x00", ""),
            (b"BM6\x00\x00\x00", "image/bmp"),
            (b"BM", "image/bmp"),
            (b"B", ""),
            (b"II*\x00\x08\x00", "image/tiff"),
            (b"MM\x00*\x00\x00", "image/tiff"),
            (b"II*", ""),
            (b"MM\x00\x00", ""),
            // and from nothing else
            (b"%PDF-1.7\n", ""),
            (b"RIFF\x24\x00\x00\x00WEBPVP8 ", ""),
            (b"RIFF\x24\x00\x00\x00WAVEfmt ", ""),
            (b"OggS\x00\x02\x00\x00", ""),
            (b"ID3\x03\x00\x00\x00", ""),
            (b"fLaC\x00\x00\x00\x22", ""),
            (b"\x00\x00\x00\x18ftypM4A ", ""),
            (b"\x1a\x45\xdf\xa3\x01\x00\x00\x00", ""),
            (b"PK\x03\x04\x14\x00", ""),
            (b"<!DOCTYPE html><html>", ""),
            (b"{\"a\":1}", ""),
            (b"just some plain words\n", ""),
            (b"", ""),
        ] {
            assert_eq!(
                type_of(b"blob", data),
                want,
                "{:?}",
                String::from_utf8_lossy(data)
            );
            // a file with no name is asked the same way
            assert_eq!(type_of(b"", data), want);
            // and one whose extension says something is not asked
            assert_eq!(type_of(b"a.md", data), "text/markdown");
        }
    }

    #[test]
    fn the_type_table_is_one_type_a_line_and_no_extension_twice() {
        let mut seen = std::collections::HashSet::new();
        let mut types = std::collections::HashSet::new();
        for line in BUN_TYPES.lines() {
            let mut words = line.split(' ');
            let media_type = words.next().unwrap();
            assert!(media_type.contains('/'), "{line:?}");
            assert!(types.insert(media_type), "{media_type} has two lines");
            let mut some = false;
            for ext in words {
                some = true;
                assert!(
                    !ext.is_empty()
                        && ext.bytes().all(|b| b.is_ascii_lowercase()
                            || b.is_ascii_digit()
                            || b"-_+".contains(&b)),
                    "{line:?}"
                );
                assert!(seen.insert(ext), "{ext} is there twice");
            }
            assert!(some, "{line:?}");
        }
        assert_eq!((seen.len(), types.len()), (1184, 937));
    }

    // NUL, and what a string is

    #[test]
    fn a_name_of_eight_bytes_or_fewer_ends_at_its_first_nul() {
        assert_eq!(disposed(b"form-data; name=\"te\x00xt\""), "te=x");
        assert_eq!(disposed(b"form-data; name=\"abcdefg\x00\""), "abcdefg=x");
        assert_eq!(disposed(b"form-data; name=text\x00"), "text=x");
        // nothing left of it leaves the part out
        assert_eq!(disposed(b"form-data; name=\"\x00text\""), "nothing");
        assert_eq!(disposed(b"form-data; name=\"\x00abcdefg\""), "nothing");
        // nine bytes and up are kept whole
        assert_eq!(
            disposed(b"form-data; name=\"abcdefg\x00h\""),
            "abcdefg\\0h=x"
        );
        assert_eq!(
            disposed(b"form-data; name=\"\x00abcdefgh\""),
            "\\0abcdefgh=x"
        );
        // and so are eight that end in a byte of 0x80 or more
        assert_eq!(
            disposed(b"form-data; name=\"a\x00cdefg\x80\""),
            "a\\0cdefg\u{fffd}=x"
        );
        assert_eq!(disposed(b"form-data; name=\"a\x00cdefg\x7f\""), "a=x");
    }

    #[test]
    fn a_filename_of_eight_bytes_or_fewer_ends_at_its_first_nul() {
        assert_eq!(
            disposed(b"form-data; name=\"file\"; filename=\"a.md\x00zzz\""),
            "file=file(a.md, text/markdown, x)"
        );
        assert_eq!(
            disposed(b"form-data; name=\"file\"; filename=\"a\x00b.md\""),
            "file=file(a, , x)"
        );
        assert_eq!(
            disposed(b"form-data; name=\"file\"; filename=\"\x00a.md\""),
            "file=file(, , x)"
        );
        assert_eq!(
            disposed(b"form-data; name=\"file\"; filename=\"abcdefgh\x00i.md\""),
            "file=file(abcdefgh\\0i.md, text/markdown, x)"
        );
        assert_eq!(
            disposed(b"form-data; name=\"file\"; filename=\"a\x00cdef\xc3\xa9\""),
            "file=file(a\\0cdef\u{e9}, , x)"
        );
    }

    #[test]
    fn a_name_of_nuls_is_no_name_but_still_ends_the_dispositions_reading() {
        // Bun asks two different questions of the name. Inside the
        // disposition: are its eight bytes all zero? `\0x` is not, so with a
        // filename the reading stops, and a later name never replaces it.
        assert_eq!(
            disposed(b"form-data; name=\"\x00x\"; filename=\"a.md\"; name=\"real\""),
            "nothing"
        );
        // Between header lines: is it empty once cut at the NUL? It is, so
        // the next lines are read, type and second disposition both.
        assert_eq!(
            parts(&[part(
                &[
                    b"Content-Disposition: form-data; name=\"\x00x\"; filename=\"a.md\"",
                    b"Content-Type: image/png",
                    b"Content-Disposition: form-data; name=\"real\""
                ],
                b"hello"
            )]),
            "real=file(a.md, image/png, hello)"
        );
        // nine NULs are a name
        assert_eq!(
            disposed(b"form-data; name=\"\x00\x00\x00\x00\x00\x00\x00\x00\x00\""),
            "\\0\\0\\0\\0\\0\\0\\0\\0\\0=x"
        );
    }

    #[test]
    fn a_string_is_utf_8_with_one_leading_bom_dropped() {
        assert_eq!(
            parts(&[field("text", "caf\u{e9} \u{1f600}")]),
            "text=caf\u{e9} \u{1f600}"
        );
        let text = |data: &[u8]| parts(&[under(b"form-data; name=\"text\"", data)]);
        // bytes that are not UTF-8: U+FFFD a byte, a sequence cut short one in all
        assert_eq!(
            text(b"caf\xe9 \xff\xfe ok"),
            "text=caf\u{fffd} \u{fffd}\u{fffd} ok"
        );
        assert_eq!(text(b"ok \xf0\x9f\x98"), "text=ok \u{fffd}");
        assert_eq!(text(b"\xf0\x9f\x98Z"), "text=\u{fffd}Z");
        assert_eq!(text(b"\xe2\x82Z"), "text=\u{fffd}Z");
        assert_eq!(text(b"\x80\x80Z"), "text=\u{fffd}\u{fffd}Z");
        // overlong forms and surrogates are a U+FFFD a byte
        assert_eq!(
            text(b"a\xc0\xafb\xed\xa0\x80c\xf4\x90\x80\x80d"),
            "text=a\u{fffd}\u{fffd}b\u{fffd}\u{fffd}\u{fffd}c\u{fffd}\u{fffd}\u{fffd}\u{fffd}d"
        );
        assert_eq!(text(b"\xf4\x8f\xbf\xbf"), "text=\u{10ffff}");
        // one BOM at the very start goes
        assert_eq!(text(b"\xef\xbb\xbfhello"), "text=hello");
        assert_eq!(text(b"\xef\xbb\xbf\xef\xbb\xbfhello"), "text=\u{feff}hello");
        assert_eq!(text(b"he\xef\xbb\xbfllo"), "text=he\u{feff}llo");
        // a NUL stays, in a short value too, and so do bare line breaks
        assert_eq!(text(b"a\x00b"), "text=a\\0b");
        assert_eq!(text(b"\x00"), "text=\\0");
        assert_eq!(text(b"a\rb\nc\r\nd"), "text=a\\rb\\nc\\r\\nd");
        // a name is UTF-8 too, its BOM kept
        assert_eq!(disposed(b"form-data; name=\"t\xc3\xa9xt\""), "t\u{e9}xt=x");
        assert_eq!(
            disposed(b"form-data; name=\"\xef\xbb\xbftext\""),
            "\u{feff}text=x"
        );
        // a file's bytes are its bytes
        let got = intake(&[upload(
            "file",
            "a.txt",
            "text/plain",
            b"\xef\xbb\xbfa\x00\xff",
        )])
        .unwrap();
        assert_eq!(got.files[0].data, b"\xef\xbb\xbfa\x00\xff");
    }
}
