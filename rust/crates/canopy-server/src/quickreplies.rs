//! Each person's quick replies (FR-095): the short messages the page offers
//! as one-tap chips, kept here so the list follows a person between devices.
//! The page holds a list of its own and sends it with the time it was
//! changed; the later change wins, so a device that was away cannot put an
//! old list back.
//!
//! A change holds one lock from checking the kept record through the
//! temp-file rename, and replaces the held state only after that succeeds.
//! A change that is kept then goes out as a frame that names the person and
//! the time and holds no reply (FR-096). The event stream hands it only to
//! that person's own pages, which read the list again.

use crate::routes::BunJson;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Extension, Router};
use canopy_auth::{Caller, CallerKind};
use canopy_core::jsjson;
use canopy_core::pathx::{basename, dirname, join, js_squash_ws, js_trim};
use rand::Rng as _;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::sync::Arc;
use tokio::sync::{Mutex, broadcast};

use crate::app::AppState;
use crate::gate::GateCaller;
use crate::push::person_of;

/// The most replies kept for a person, as the page caps its own list.
const MOST: usize = 8;
/// The most characters in one reply.
const LONGEST: usize = 200;
/// How far past this server's clock a change may be dated. A device's clock
/// can run a little ahead; one far ahead would win over every later change.
const AHEAD_MS: u64 = 86_400_000;

/// How a frame about a person's list starts, for the event stream to tell
/// it from the frames every stream hears.
pub const FRAME: &str = r#"{"type":"quick-replies","person":"#;

/// The frame for a list changed at `at`: whose it is and when, and none of
/// the replies.
fn frame(person: &str, at: u64) -> String {
    format!("{FRAME}{},\"at\":{at}}}", Value::String(person.to_owned()))
}

/// Whether the stream of this caller hears a frame about a person's list:
/// only that person's own, and the owner's where nobody is named.
pub fn hears(data: &str, caller: Option<&Caller>) -> bool {
    let person = serde_json::from_str::<Value>(data)
        .ok()
        .and_then(|frame| frame.get("person")?.as_str().map(str::to_owned));
    person.as_deref() == Some(person_of(caller))
}

/// The replies held to the page's rules: single lines, trimmed and capped,
/// each once, in order.
fn tidy(replies: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in replies.iter().filter_map(Value::as_str) {
        let line = js_squash_ws(raw);
        let cut: String = js_trim(&line).chars().take(LONGEST).collect();
        let reply = js_trim(&cut);
        if !reply.is_empty() && !out.iter().any(|kept| kept == reply) {
            out.push(reply.to_owned());
        }
        if out.len() == MOST {
            break;
        }
    }
    out
}

/// A whole number above 0. JavaScript has one number type, so `5.0` and
/// `5e3` are whole here as they are there.
fn when(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    value
        .as_u64()
        .or_else(|| {
            value
                .as_f64()
                .filter(|at| at.fract() == 0.0 && *at > 0.0)
                .map(|at| at as u64)
        })
        .filter(|at| *at > 0)
}

#[derive(Clone)]
struct Record {
    replies: Vec<String>,
    at: u64,
}

impl Record {
    fn value(&self) -> Value {
        json!({ "replies": self.replies, "at": self.at })
    }
}

type Kept = BTreeMap<String, Record>;

/// The file read back, with each entry checked again. Invalid entries are
/// dropped while the valid ones stay.
fn parse_kept(raw: Option<&str>) -> Kept {
    let value = raw
        .and_then(|text| jsjson::parse(text).ok().flatten())
        .unwrap_or(Value::Null);
    let Some(people) = value.as_object() else {
        return Kept::new();
    };
    people
        .iter()
        .filter_map(|(person, entry)| {
            let replies = tidy(entry.get("replies")?.as_array()?);
            let at = when(entry.get("at"))?;
            Some((person.clone(), Record { replies, at }))
        })
        .collect()
}

fn file_text(kept: &Kept) -> String {
    let people: Map<String, Value> = kept
        .iter()
        .map(|(person, record)| (person.clone(), record.value()))
        .collect();
    format!("{}\n", jsjson::stringify_pretty(&Value::Object(people)))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
}

fn write_file(dir: &str, file: &str, text: &str) -> Result<(), String> {
    use std::fs::{DirBuilder, OpenOptions};

    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|error| error.to_string())?;

    let tmp = join(
        &dirname(file),
        &format!(".{}.{:08x}.tmp", basename(file), rand::rng().next_u32()),
    );
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut out = options.open(&tmp).map_err(|error| error.to_string())?;
        out.write_all(text.as_bytes())
            .and_then(|()| out.flush())
            .map_err(|error| error.to_string())?;
        drop(out);
        std::fs::rename(&tmp, file).map_err(|error| error.to_string())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn refused(status: u16, words: &str) -> (u16, Value) {
    (status, json!({ "error": words }))
}

/// The record a PUT's body holds, or the words of the 400 it gets.
fn parse_body(body: &[u8], now_ms: u64) -> Result<Record, &'static str> {
    let fields = match jsjson::parse(&String::from_utf8_lossy(body)) {
        Ok(Some(Value::Object(fields))) => fields,
        Ok(Some(_)) => return Err("the body is an object"),
        Ok(None) => return Err("the body is not JSON"),
        Err(_) => return Err("the body holds JSON this server cannot read"),
    };
    let replies = fields
        .get("replies")
        .and_then(Value::as_array)
        .ok_or("replies is a list of strings")?;
    let at = when(fields.get("at")).ok_or("at is when the list was changed, in milliseconds")?;
    if at > now_ms.saturating_add(AHEAD_MS) {
        return Err("at is in the future");
    }
    Ok(Record {
        replies: tidy(replies),
        at,
    })
}

pub struct QuickReplies {
    dir: String,
    file: String,
    kept: Mutex<Kept>,
    events: broadcast::Sender<String>,
}

impl QuickReplies {
    pub fn new(dir: &str, events: broadcast::Sender<String>) -> QuickReplies {
        let file = join(dir, "quick-replies.json");
        let raw = jsjson::read_text(&file).ok();
        QuickReplies {
            dir: dir.into(),
            file,
            kept: Mutex::new(parse_kept(raw.as_deref())),
            events,
        }
    }

    async fn list(&self, person: &str) -> Value {
        self.kept
            .lock()
            .await
            .get(person)
            .map_or_else(|| json!({ "replies": null, "at": 0 }), Record::value)
    }

    /// Keep `record` for a person unless theirs is as new, and answer the one
    /// kept. The lock spans the blocking write, so of two changes sent at
    /// once the later one is what stays.
    async fn keep(&self, person: &str, record: Record) -> Result<Value, String> {
        let mut held = self.kept.lock().await;
        if let Some(kept) = held.get(person).filter(|kept| kept.at >= record.at) {
            return Ok(kept.value());
        }
        let answer = record.value();
        let at = record.at;
        let mut next = held.clone();
        next.insert(person.to_owned(), record);
        let text = file_text(&next);
        let dir = self.dir.clone();
        let file = self.file.clone();
        blocking(move || write_file(&dir, &file, &text)).await?;
        *held = next;
        // an error here only means no page is listening
        let _ = self.events.send(frame(person, at));
        Ok(answer)
    }

    /// One request to `/api/quick-replies`, by this server's clock.
    async fn handle(
        &self,
        method: &Method,
        caller: Option<&Caller>,
        body: &[u8],
        now_ms: u64,
    ) -> (u16, Value) {
        let person = person_of(caller);
        if method == Method::GET {
            return (200, self.list(person).await);
        }
        if method != Method::PUT {
            return refused(404, "not found");
        }
        // The list is what a person taps to answer an agent, so an agent's
        // or a shell's token does not get to write it.
        if caller.is_some_and(|c| c.kind != CallerKind::Page) {
            return refused(403, "only canopy's page keeps a person's quick replies");
        }
        let record = match parse_body(body, now_ms) {
            Ok(record) => record,
            Err(words) => return refused(400, words),
        };
        match self.keep(person, record).await {
            Ok(answer) => (200, answer),
            Err(error) => refused(500, &error),
        }
    }
}

type Asker = Option<Extension<GateCaller>>;

async fn route(
    State(s): State<Arc<AppState>>,
    caller: Asker,
    method: Method,
    body: Bytes,
) -> Response {
    let now_ms = u64::try_from(canopy_core::types::now_ms()).unwrap_or(0);
    let caller = crate::runs::caller_of(&caller);
    let (status, answer) = s
        .quick_replies
        .handle(&method, caller.as_ref(), &body, now_ms)
        .await;
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, BunJson(answer)).into_response()
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/quick-replies", any(route))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::{TempDir, tempdir};

    const NOW: u64 = 1_766_990_000_000;

    fn caller_as(kind: CallerKind, user: Option<&str>) -> Caller {
        Caller {
            id: "s1".into(),
            kind,
            label: String::new(),
            created: 0,
            used: 0,
            term: None,
            run: None,
            user: user.map(str::to_owned),
        }
    }

    fn scratch() -> (TempDir, QuickReplies) {
        let root = tempdir().unwrap();
        let kept = at_dir(config(&root).as_str());
        (root, kept)
    }

    /// A store on this folder that nothing listens to.
    fn at_dir(dir: &str) -> QuickReplies {
        QuickReplies::new(dir, broadcast::channel(8).0)
    }

    fn config(root: &TempDir) -> String {
        root.path().join("config").to_str().unwrap().to_owned()
    }

    async fn get(kept: &QuickReplies, caller: Option<&Caller>) -> (u16, Value) {
        kept.handle(&Method::GET, caller, b"", NOW).await
    }

    async fn put(kept: &QuickReplies, caller: Option<&Caller>, body: &Value) -> (u16, Value) {
        kept.handle(&Method::PUT, caller, body.to_string().as_bytes(), NOW)
            .await
    }

    fn tidied(replies: Value) -> Vec<String> {
        tidy(replies.as_array().unwrap())
    }

    #[test]
    fn a_reply_is_one_trimmed_line_of_at_most_200_characters() {
        assert_eq!(
            tidied(json!(["  do\t it \n\n now\u{a0}\u{feff}", " \n "])),
            ["do it now"]
        );
        // counted in characters, so one outside the basic plane is one
        assert_eq!(tidied(json!(["🌲".repeat(201)])), ["🌲".repeat(200)]);
        // a cut that lands after a space leaves none at the end
        let words = format!("{} tail", "a".repeat(199));
        assert_eq!(tidied(json!([words])), ["a".repeat(199)]);
    }

    #[test]
    fn a_list_drops_repeats_and_what_is_not_a_string_and_stops_at_eight() {
        assert_eq!(
            tidied(json!(["b", 1, null, "a", ["c"], " b ", {}, "", "c"])),
            ["b", "a", "c"]
        );
        let many: Vec<Value> = (0..12).map(|i| json!(format!("r{i}"))).collect();
        assert_eq!(
            tidy(&many),
            ["r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7"]
        );
    }

    #[tokio::test]
    async fn a_put_is_what_the_next_get_answers() {
        let (_root, kept) = scratch();
        let page = caller_as(CallerKind::Page, None);
        let (status, answer) = get(&kept, Some(&page)).await;
        assert_eq!(status, 200);
        assert_eq!(answer.to_string(), r#"{"replies":null,"at":0}"#);

        let body = json!({ "replies": [" continue ", "do  it"], "at": NOW });
        let want = r#"{"replies":["continue","do it"],"at":1766990000000}"#;
        let (status, answer) = put(&kept, Some(&page), &body).await;
        assert_eq!((status, answer.to_string().as_str()), (200, want));
        let (status, answer) = get(&kept, Some(&page)).await;
        assert_eq!((status, answer.to_string().as_str()), (200, want));

        // an empty list is a choice of its own, told apart from none kept
        let body = json!({ "replies": [], "at": NOW + 1 });
        let want = json!({ "replies": [], "at": NOW + 1 });
        assert_eq!(put(&kept, Some(&page), &body).await, (200, want.clone()));
        assert_eq!(get(&kept, Some(&page)).await, (200, want));
    }

    #[tokio::test]
    async fn a_change_no_newer_than_the_kept_one_loses_and_writes_nothing() {
        let (root, kept) = scratch();
        let first = json!({ "replies": ["first"], "at": NOW });
        assert_eq!(put(&kept, None, &first).await, (200, first.clone()));
        let file = join(&config(&root), "quick-replies.json");
        std::fs::remove_file(&file).unwrap();
        for at in [NOW - 1, NOW] {
            let late = json!({ "replies": ["late"], "at": at });
            assert_eq!(put(&kept, None, &late).await, (200, first.clone()), "{at}");
        }
        assert_eq!(get(&kept, None).await, (200, first));
        assert!(!std::path::Path::new(&file).exists());
    }

    #[tokio::test]
    async fn each_person_has_a_list_of_their_own() {
        let (_root, kept) = scratch();
        let avery = caller_as(CallerKind::Page, Some("p-aaaaaaaa"));
        let emma = caller_as(CallerKind::Page, Some("p-eeeeeeee"));
        let hers = json!({ "replies": ["go"], "at": NOW });
        let theirs = json!({ "replies": ["wait"], "at": NOW - 5 });
        assert_eq!(put(&kept, Some(&avery), &hers).await.0, 200);
        assert_eq!(put(&kept, Some(&emma), &theirs).await.0, 200);
        assert_eq!(get(&kept, Some(&avery)).await, (200, hers));
        assert_eq!(get(&kept, Some(&emma)).await, (200, theirs));
        assert_eq!(get(&kept, None).await.1["replies"], Value::Null);
    }

    #[tokio::test]
    async fn only_a_page_or_a_caller_nobody_named_writes_the_list() {
        let (_root, kept) = scratch();
        let body = json!({ "replies": ["go"], "at": NOW });
        for kind in CallerKind::ALL {
            if kind == CallerKind::Page {
                continue;
            }
            let (status, answer) = put(&kept, Some(&caller_as(kind, None)), &body).await;
            assert_eq!(status, 403, "{kind}");
            assert_eq!(
                answer,
                json!({ "error": "only canopy's page keeps a person's quick replies" })
            );
        }
        assert_eq!(get(&kept, None).await.1["at"], 0);
        assert_eq!(put(&kept, None, &body).await, (200, body.clone()));
        // no caller and a page that names nobody are both the owner
        let owner = caller_as(CallerKind::Page, Some(canopy_core::people::OWNER_ID));
        assert_eq!(get(&kept, Some(&owner)).await, (200, body));
    }

    #[tokio::test]
    async fn a_body_that_is_not_a_dated_list_is_refused() {
        const LIST: &str = "replies is a list of strings";
        const AT: &str = "at is when the list was changed, in milliseconds";
        let (_root, kept) = scratch();
        for (body, words) in [
            ("", "the body is not JSON"),
            ("{", "the body is not JSON"),
            ("[]", "the body is an object"),
            ("null", "the body is an object"),
            (
                r#"{"replies":["\ud800"],"at":1}"#,
                "the body holds JSON this server cannot read",
            ),
            (r#"{"at":1}"#, LIST),
            (r#"{"replies":"go","at":1}"#, LIST),
            (r#"{"replies":[]}"#, AT),
            (r#"{"replies":[],"at":"1"}"#, AT),
            (r#"{"replies":[],"at":1.5}"#, AT),
            (r#"{"replies":[],"at":0}"#, AT),
            (r#"{"replies":[],"at":-1}"#, AT),
        ] {
            let answer = kept.handle(&Method::PUT, None, body.as_bytes(), NOW).await;
            assert_eq!(answer, (400, json!({ "error": words })), "{body}");
        }
        assert_eq!(get(&kept, None).await.1["at"], 0);
    }

    #[tokio::test]
    async fn a_change_may_be_dated_a_day_ahead_and_no_more() {
        let (_root, kept) = scratch();
        let edge = NOW + AHEAD_MS;
        for at in [json!(edge + 1), json!(1e300)] {
            let body = json!({ "replies": ["go"], "at": at });
            assert_eq!(
                put(&kept, None, &body).await,
                (400, json!({ "error": "at is in the future" }))
            );
        }
        let body = json!({ "replies": ["go"], "at": edge });
        assert_eq!(put(&kept, None, &body).await, (200, body));
    }

    #[tokio::test]
    async fn another_method_is_not_found() {
        let (_root, kept) = scratch();
        for method in [Method::POST, Method::DELETE, Method::PATCH] {
            assert_eq!(
                kept.handle(&method, None, b"{}", NOW).await,
                (404, json!({ "error": "not found" })),
                "{method}"
            );
        }
    }

    #[tokio::test]
    async fn the_file_is_private_and_read_back_by_the_next_server() {
        let (root, kept) = scratch();
        let body = json!({ "replies": ["go"], "at": NOW });
        assert_eq!(put(&kept, None, &body).await.0, 200);
        let dir = config(&root);
        let file = join(&dir, "quick-replies.json");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "{\n  \"owner\": {\n    \"replies\": [\n      \"go\"\n    ],\n    \"at\": 1766990000000\n  }\n}\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &str| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&file), mode(&dir)), (0o600, 0o700));
        }
        // the temp file was renamed, not left beside it
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(get(&at_dir(&dir), None).await, (200, body));
    }

    #[tokio::test]
    async fn a_damaged_file_is_empty_and_a_damaged_entry_is_skipped() {
        let root = tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        let file = join(dir, "quick-replies.json");
        for text in ["", "{\"owner\":", "[]", "null"] {
            std::fs::write(&file, text).unwrap();
            let kept = at_dir(dir);
            assert!(kept.kept.lock().await.is_empty(), "{text}");
        }
        std::fs::write(
            &file,
            r#"{"a":1,"b":{"replies":"x","at":1},"c":{"replies":["x"],"at":0},"d":{"replies":["x"]},"owner":{"replies":[" go ",2,"go"],"at":7}}"#,
        )
        .unwrap();
        let kept = at_dir(dir);
        assert_eq!(kept.kept.lock().await.len(), 1);
        assert_eq!(
            get(&kept, None).await,
            (200, json!({ "replies": ["go"], "at": 7 }))
        );
    }

    #[tokio::test]
    async fn a_kept_change_says_whose_list_changed_and_when_and_no_more() {
        let root = tempdir().unwrap();
        let (events, mut heard) = broadcast::channel(8);
        let kept = QuickReplies::new(config(&root).as_str(), events);
        let avery = caller_as(CallerKind::Page, Some("p-aaaaaaaa"));
        let body = json!({ "replies": ["ship it"], "at": 7 });
        assert_eq!(put(&kept, Some(&avery), &body).await.0, 200);
        assert_eq!(
            heard.try_recv().unwrap(),
            r#"{"type":"quick-replies","person":"p-aaaaaaaa","at":7}"#
        );
        // a change that loses is no change, and neither is a read
        let older = json!({ "replies": ["old"], "at": 6 });
        assert_eq!(put(&kept, Some(&avery), &older).await.0, 200);
        assert_eq!(get(&kept, Some(&avery)).await.0, 200);
        assert_eq!(put(&kept, Some(&avery), &json!({ "at": 9 })).await.0, 400);
        assert!(heard.try_recv().is_err());
    }

    #[test]
    fn only_a_persons_own_stream_hears_that_their_list_changed() {
        let avery = caller_as(CallerKind::Page, Some("p-aaaaaaaa"));
        let blake = caller_as(CallerKind::Page, Some("p-bbbbbbbb"));
        let owner = caller_as(CallerKind::Page, None);
        let theirs = frame("p-aaaaaaaa", 7);
        assert!(theirs.starts_with(FRAME));
        assert!(hears(&theirs, Some(&avery)));
        assert!(!hears(&theirs, Some(&blake)));
        assert!(!hears(&theirs, Some(&owner)));
        assert!(!hears(&theirs, None));
        // where nobody is named the list is the owner's
        let owners = frame(canopy_core::people::OWNER_ID, 7);
        assert!(hears(&owners, Some(&owner)));
        assert!(hears(&owners, None));
        assert!(!hears(&owners, Some(&avery)));
        // a shell of the person's is theirs too: the frame holds no reply
        assert!(hears(
            &theirs,
            Some(&caller_as(CallerKind::Shell, Some("p-aaaaaaaa")))
        ));
        // a name with a quote in it stays one JSON string
        let odd = frame("a\"b", 1);
        assert_eq!(
            serde_json::from_str::<Value>(&odd).unwrap()["person"],
            "a\"b"
        );
        assert!(!hears("not json", Some(&avery)));
        assert!(!hears(r#"{"type":"quick-replies"}"#, Some(&avery)));
    }

    #[tokio::test]
    async fn the_route_reads_the_caller_the_gate_found() {
        use crate::app::{Setup, about};
        use axum::body::{Body, to_bytes};
        use axum::http::Request;
        use tower::util::ServiceExt as _;

        let root = tempdir().unwrap();
        let config_dir = config(&root);
        let state = AppState::start(Setup {
            root: root.path().to_str().unwrap().to_owned(),
            config_dir: config_dir.clone(),
            about: about("/r"),
            config: Box::new(|| Ok(canopy_core::store::CanopyConfig::default())),
            harnesses: Box::new(|| vec!["claude"]),
            people: Arc::new(crate::people::People::new(&config_dir)),
            gates: crate::gated::Gates {
                tmux: false,
                chan: false,
                voice: false,
                evaluator: false,
            },
        })
        .await
        .unwrap();
        let app = routes().with_state(Arc::new(state));
        let ask = async |method: &str, caller: Caller, body: &str| {
            let mut request = Request::builder()
                .method(method)
                .uri("/api/quick-replies")
                .body(Body::from(body.to_owned()))
                .unwrap();
            request
                .extensions_mut()
                .insert(GateCaller(Some(caller), canopy_auth::CallersMode::Enforce));
            let answer = app.clone().oneshot(request).await.unwrap();
            let status = answer.status().as_u16();
            let bytes = to_bytes(answer.into_body(), 1 << 16).await.unwrap();
            (status, String::from_utf8(bytes.to_vec()).unwrap())
        };
        let avery = || caller_as(CallerKind::Page, Some("p-aaaaaaaa"));
        let shell = caller_as(CallerKind::Shell, Some("p-aaaaaaaa"));
        let body = r#"{"replies":["go"],"at":1700000000000}"#;
        assert_eq!(ask("PUT", shell, body).await.0, 403);
        assert_eq!(ask("PUT", avery(), body).await, (200, body.to_owned()));
        assert_eq!(ask("GET", avery(), "").await, (200, body.to_owned()));
        let owner = caller_as(CallerKind::Page, None);
        assert_eq!(
            ask("GET", owner, "").await,
            (200, r#"{"replies":null,"at":0}"#.to_owned())
        );
        assert_eq!(
            ask("POST", avery(), body).await,
            (404, r#"{"error":"not found"}"#.to_owned())
        );
    }
}
