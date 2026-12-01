//! The incubator's writes to the memory vault (`src/core/vault.ts`), through
//! the gateway's write API (the one `vault write` uses) with a token of
//! canopy's own, `CANOPY_VAULT_TOKEN`. Only the token in the env is read,
//! never the vault CLI's token file, and nothing under `NODE_ENV=test`.
//! canopy-core has no HTTP client, so every request goes through an injected
//! `shipper::FetchFn`, and the tests pass a stand-in gateway.

use crate::jsjson::stringify_compact;
use crate::pathx::js_trim;
use crate::shipper::{FetchFn, HttpRequest, HttpResponse, RedirectMode, encode_uri_component};
use serde::Serialize;
use serde::ser::SerializeStruct;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fmt;

#[derive(Clone, PartialEq, Eq)]
pub struct VaultConfig {
    pub url: String,
    pub token: String,
}

/// The url alone: a config in a log line or a failed assertion never shows
/// the token.
impl fmt::Debug for VaultConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultConfig")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// `vaultConfig()`: None with no token and under `NODE_ENV=test`; the url is
/// `CANOPY_VAULT_URL` or the default gateway, its trailing slashes dropped.
pub fn vault_config(env: &HashMap<String, String>) -> Option<VaultConfig> {
    if env.get("NODE_ENV").map(String::as_str) == Some("test") {
        return None;
    }
    let read = |k: &str| -> Option<String> {
        env.get(k)
            .map(|v| js_trim(v))
            .filter(|v| !v.is_empty())
            .map(String::from)
    };
    let token = read("CANOPY_VAULT_TOKEN")?;
    let url = read("CANOPY_VAULT_URL").unwrap_or_else(|| "https://mem.beric.ca".into());
    Some(VaultConfig {
        url: url.trim_end_matches('/').to_string(),
        token,
    })
}

/// What the gateway refused, with the status it answered. The status is 0
/// when no answer came at all (see `VaultNotes::send`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultError {
    pub status: u16,
    pub message: String,
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for VaultError {}

const TIMEOUT: u64 = 20_000;
/// a put's writes at most: its path, the owner's other path, and a race at each
const PUT_TRIES: usize = 5;

/// Whose a note is: a line only its owner's notes carry in their
/// frontmatter, and the path the owner writes to instead when another's
/// note holds the one asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoteOwner {
    pub mark: String,
    pub elsewhere: String,
    /// Lines the owner's notes carried in their frontmatter before marks
    /// existed. A note with every one of them and no mark of anyone's (no line
    /// starting with the mark's own `name:`) is the owner's too, so a note
    /// written before marks is replaced in place, not left behind. Empty
    /// where the TypeScript leaves the field out.
    pub legacy: Vec<String>,
}

/// a note's frontmatter lines (from its opening `---` to the next, or to the end), trimmed; None when it has none
fn frontmatter(text: &str) -> Option<Vec<&str>> {
    let lines: Vec<&str> = text.split('\n').map(js_trim).collect();
    if lines.first() != Some(&"---") {
        return None;
    }
    let end = lines
        .iter()
        .skip(1)
        .position(|l| *l == "---")
        .map_or(lines.len(), |i| i + 1);
    Some(lines[1..end].to_vec())
}

/// whether a note's frontmatter (between its opening `---` and the next) has the line `mark`
pub fn marked(text: &str, mark: &str) -> bool {
    frontmatter(text).is_some_and(|fm| fm.contains(&mark))
}

/// whether the note is the owner's: its mark, or every legacy line and no mark at all
fn owns(text: &str, owner: &NoteOwner) -> bool {
    let Some(fm) = frontmatter(text) else {
        return false;
    };
    if fm.contains(&owner.mark.as_str()) {
        return true;
    }
    if owner.legacy.is_empty() {
        return false;
    }
    // the mark's own `name:`, colon included; a mark with no colon has none
    let Some(colon) = owner.mark.find(':') else {
        return false;
    };
    let name = &owner.mark[..=colon];
    !fm.iter().any(|l| l.starts_with(name)) && owner.legacy.iter().all(|l| fm.contains(&l.as_str()))
}

/// Where a put went and the revision to replace the note with next; no
/// revision when the gateway queued the write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotePut {
    pub rev: Option<String>,
    pub path: String,
}

/// one write's answer: the status, and the body when it is a JSON object
struct Answer {
    status: u16,
    body: Map<String, Value>,
}

impl Answer {
    fn done(&self) -> bool {
        self.status == 200 || self.status == 202
    }
}

/// the note as the gateway has it now, with its revision
struct Head {
    text: String,
    rev: Option<String>,
}

/// `str()`: a string that is not empty
fn text_of(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn refused(path: &str, r: &Answer) -> VaultError {
    let why = text_of(r.body.get("error"))
        .unwrap_or_else(|| format!("the gateway answered {}", r.status));
    VaultError {
        status: r.status,
        message: format!("{path}: {why}"),
    }
}

#[derive(Clone)]
pub struct VaultNotes {
    url: String,
    token: String,
    fetch: FetchFn,
}

/// The url alone, as the TypeScript keeps the token in a private field: a
/// print of this object never shows it.
impl fmt::Debug for VaultNotes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultNotes")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// `toJSON()`: `{ url }`, and nothing of the token.
impl Serialize for VaultNotes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("VaultNotes", 1)?;
        s.serialize_field("url", &self.url)?;
        s.end()
    }
}

impl VaultNotes {
    pub fn new(cfg: VaultConfig, fetch: FetchFn) -> Self {
        Self {
            url: cfg.url,
            token: cfg.token,
            fetch,
        }
    }

    fn auth(&self) -> (String, String) {
        ("authorization".into(), format!("Bearer {}", self.token))
    }

    /// One request through the injected fetch. A fetch that fails (nothing
    /// answered, or the timeout passed) throws in the TypeScript, where the
    /// caller sees the thrown error's message and no `VaultError`; here it
    /// is a `VaultError` of status 0 with the message the fetch gave.
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, VaultError> {
        (self.fetch)(req)
            .await
            .map_err(|message| VaultError { status: 0, message })
    }

    async fn write(
        &self,
        op: &str,
        path: &str,
        content: &str,
        base_rev: Option<&str>,
    ) -> Result<Answer, VaultError> {
        // the keys in the order the TypeScript writes them
        let mut body = Map::new();
        body.insert("op".into(), op.into());
        body.insert("path".into(), path.into());
        body.insert("content".into(), content.into());
        if let Some(rev) = base_rev.filter(|r| !r.is_empty()) {
            body.insert("base_rev".into(), rev.into());
        }
        let res = self
            .send(HttpRequest {
                url: format!("{}/write", self.url),
                method: "POST".into(),
                headers: vec![
                    self.auth(),
                    ("content-type".into(), "application/json".into()),
                ],
                body: Some(stringify_compact(&Value::Object(body))),
                redirect: RedirectMode::Follow,
                timeout_ms: TIMEOUT,
            })
            .await?;
        // `res.json().catch(() => ({}))`: a body that is not JSON, or not an object, is `{}`
        let body = match res.json() {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        Ok(Answer {
            status: res.status,
            body,
        })
    }

    /// the note as the gateway has it now, with its revision; None when there is none
    async fn head(&self, path: &str) -> Result<Option<Head>, VaultError> {
        let res = self
            .send(HttpRequest {
                url: format!("{}/file?path={}", self.url, encode_uri_component(path)),
                method: "GET".into(),
                headers: vec![self.auth()],
                body: None,
                redirect: RedirectMode::Follow,
                timeout_ms: TIMEOUT,
            })
            .await?;
        if res.status == 404 {
            return Ok(None);
        }
        if !res.ok() {
            return Err(VaultError {
                status: res.status,
                message: format!("{path}: reading it answered {}", res.status),
            });
        }
        let rev = res
            .header("x-vault-rev")
            .filter(|r| !r.is_empty())
            .map(String::from);
        Ok(Some(Head {
            text: res.body,
            rev,
        }))
    }

    /// Writes the whole note, at `path` or, when another's note holds that,
    /// at `owner.elsewhere`. A conflict reads the note in the way and writes
    /// over it only when its frontmatter carries `owner.mark`, or, for a note
    /// written before marks, every line of `owner.legacy` and no mark: two
    /// backends can pick the same slug, and each must keep its own note. Answers where
    /// the note went and the revision to replace it with next, None when
    /// the gateway queued the write.
    pub async fn put(
        &self,
        path: &str,
        text: &str,
        rev: Option<&str>,
        owner: &NoteOwner,
    ) -> Result<NotePut, VaultError> {
        let mut at = path.to_string();
        // an empty revision is no revision, as it is falsy in the TypeScript
        let mut base = rev.filter(|r| !r.is_empty()).map(String::from);
        for _ in 0..PUT_TRIES {
            let op = if base.is_some() { "replace" } else { "create" };
            let r = self.write(op, &at, text, base.as_deref()).await?;
            match r.status {
                200 => {
                    return Ok(NotePut {
                        rev: text_of(r.body.get("rev")),
                        path: at,
                    });
                }
                202 => {
                    return Ok(NotePut {
                        rev: None,
                        path: at,
                    });
                }
                404 if base.is_some() => base = None,
                409 => {
                    let Some(there) = self.head(&at).await? else {
                        // gone since the write: made again
                        base = None;
                        continue;
                    };
                    if owns(&there.text, owner) {
                        let Some(head_rev) = there.rev else {
                            return Err(VaultError {
                                status: 409,
                                message: format!(
                                    "{at}: in conflict, with no revision to replace yet"
                                ),
                            });
                        };
                        base = Some(head_rev);
                        continue;
                    }
                    if at == owner.elsewhere {
                        return Err(VaultError {
                            status: 409,
                            message: format!(
                                "{at}: another note is there, and it is not this one's"
                            ),
                        });
                    }
                    at = owner.elsewhere.clone();
                    base = None;
                }
                _ => return Err(refused(&at, &r)),
            }
        }
        Err(VaultError {
            status: 409,
            message: format!("{at}: still in conflict after {PUT_TRIES} tries"),
        })
    }

    /// Adds a line at the end; a note that is not there yet is made from `head`.
    pub async fn append(&self, path: &str, line: &str, head: &str) -> Result<(), VaultError> {
        let r = self.write("append", path, line, None).await?;
        if r.done() {
            return Ok(());
        }
        if r.status != 404 {
            return Err(refused(path, &r));
        }
        let c = self
            .write("create", path, &format!("{head}{line}"), None)
            .await?;
        if c.done() {
            return Ok(());
        }
        if c.status != 409 {
            return Err(refused(path, &c));
        }
        // made by someone else a moment ago
        let again = self.write("append", path, line, None).await?;
        if again.done() {
            Ok(())
        } else {
            Err(refused(path, &again))
        }
    }
}

/// `vaultNotes()`: the notes of a backend with a vault set up, None of one
/// without. The TypeScript's default fetch has no stand-in here, so the
/// caller hands its own in.
pub fn vault_notes(cfg: Option<VaultConfig>, fetch: FetchFn) -> Option<VaultNotes> {
    cfg.map(|c| VaultNotes::new(c, fetch))
}

/// `VaultNotes` against a stand-in gateway with the real one's write rules.
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use url::Url;

    #[derive(Clone)]
    struct Note {
        text: String,
        rev: u64,
    }

    #[derive(Default)]
    struct Gateway {
        notes: HashMap<String, Note>,
        revs: u64,
        queue_next: bool,
        /// every request, in order
        seen: Vec<HttpRequest>,
    }

    fn reply(status: u16, body: Value) -> HttpResponse {
        HttpResponse {
            status,
            headers: Vec::new(),
            body: body.to_string(),
        }
    }

    impl Gateway {
        fn commit(&mut self, path: &str, text: String) -> HttpResponse {
            self.revs += 1;
            let rev = self.revs;
            self.notes.insert(path.to_string(), Note { text, rev });
            reply(
                200,
                json!({ "rev": rev.to_string(), "seq": rev, "hash": "h", "path": path }),
            )
        }

        fn answer(&mut self, req: &HttpRequest) -> HttpResponse {
            self.seen.push(req.clone());
            let auth = req
                .headers
                .iter()
                .find(|(k, _)| k == "authorization")
                .map(|(_, v)| v.as_str());
            if auth != Some("Bearer t0k") {
                return reply(401, json!({ "error": "no token" }));
            }
            let url = Url::parse(&req.url).unwrap();
            if url.path() == "/file" && req.method == "GET" {
                let path = url
                    .query_pairs()
                    .find(|(k, _)| k == "path")
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default();
                return match self.notes.get(&path) {
                    None => reply(404, json!({ "error": "not found" })),
                    Some(n) => HttpResponse {
                        status: 200,
                        headers: vec![("x-vault-rev".into(), n.rev.to_string())],
                        body: n.text.clone(),
                    },
                };
            }
            if url.path() != "/write" || req.method != "POST" {
                return reply(404, json!({ "error": "no route" }));
            }
            let b: Value = serde_json::from_str(req.body.as_deref().unwrap_or("")).unwrap();
            let op = b["op"].as_str().unwrap();
            let path = b["path"].as_str().unwrap();
            let content = b["content"].as_str().unwrap().to_string();
            if self.queue_next {
                self.queue_next = false;
                return reply(202, json!({ "outboxId": 1 }));
            }
            let held = self.notes.get(path).cloned();
            if op == "create" {
                return match held {
                    Some(n) => reply(
                        409,
                        json!({ "error": "exists", "headRev": n.rev.to_string() }),
                    ),
                    None => self.commit(path, content),
                };
            }
            let Some(n) = held else {
                return reply(404, json!({ "error": format!("{path} does not exist") }));
            };
            match op {
                "append" => self.commit(path, format!("{}{content}", n.text)),
                "replace" => match b.get("base_rev").and_then(Value::as_str) {
                    None => reply(400, json!({ "error": "replace needs base_rev" })),
                    Some(base) if base == n.rev.to_string() => self.commit(path, content),
                    Some(_) => reply(
                        409,
                        json!({ "error": "stale-base", "headRev": n.rev.to_string() }),
                    ),
                },
                _ => reply(400, json!({ "error": "bad op" })),
            }
        }
    }

    /// the stand-in gateway and the fetch that reaches it
    struct Stand {
        gw: Arc<Mutex<Gateway>>,
        fetch: FetchFn,
    }

    impl Stand {
        fn new() -> Self {
            let gw = Arc::new(Mutex::new(Gateway::default()));
            let fetch: FetchFn = Arc::new({
                let gw = Arc::clone(&gw);
                move |req| {
                    let gw = Arc::clone(&gw);
                    Box::pin(async move { Ok(gw.lock().unwrap().answer(&req)) })
                }
            });
            Self { gw, fetch }
        }

        fn vault(&self) -> VaultNotes {
            self.vault_as("t0k")
        }

        fn vault_as(&self, token: &str) -> VaultNotes {
            VaultNotes::new(
                VaultConfig {
                    url: "http://gw.test".into(),
                    token: token.into(),
                },
                Arc::clone(&self.fetch),
            )
        }

        fn text(&self, path: &str) -> Option<String> {
            self.gw
                .lock()
                .unwrap()
                .notes
                .get(path)
                .map(|n| n.text.clone())
        }

        fn rev(&self, path: &str) -> Option<String> {
            self.gw
                .lock()
                .unwrap()
                .notes
                .get(path)
                .map(|n| n.rev.to_string())
        }

        fn set(&self, path: &str, text: &str, rev: u64) {
            self.gw.lock().unwrap().notes.insert(
                path.into(),
                Note {
                    text: text.into(),
                    rev,
                },
            );
        }

        fn clear(&self) {
            self.gw.lock().unwrap().notes.clear();
        }

        fn seen(&self) -> Vec<HttpRequest> {
            self.gw.lock().unwrap().seen.clone()
        }
    }

    /// a fetch that answers from a script, one answer a request, and keeps what was asked
    fn scripted(
        script: Vec<Result<HttpResponse, String>>,
    ) -> (Arc<Mutex<Vec<HttpRequest>>>, FetchFn) {
        let seen: Arc<Mutex<Vec<HttpRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let script = Arc::new(Mutex::new(script));
        let fetch: FetchFn = Arc::new({
            let seen = Arc::clone(&seen);
            move |req| {
                let seen = Arc::clone(&seen);
                let script = Arc::clone(&script);
                Box::pin(async move {
                    seen.lock().unwrap().push(req);
                    script.lock().unwrap().remove(0)
                })
            }
        });
        (seen, fetch)
    }

    fn notes_on(fetch: FetchFn) -> VaultNotes {
        VaultNotes::new(
            VaultConfig {
                url: "http://gw.test".into(),
                token: "t0k".into(),
            },
            fetch,
        )
    }

    /// a note of project `id`'s, as the incubator writes one: its mark in the frontmatter
    fn note_of(id: &str, body: &str) -> String {
        format!("---\ntype: project\nsprout: {id}\n---\n# {body}\n")
    }

    const MINE: &str = "sp_aaaaaaaaaaaa";
    const THEIRS: &str = "sp_bbbbbbbbbbbb";

    fn mine() -> NoteOwner {
        NoteOwner {
            mark: format!("sprout: {MINE}"),
            elsewhere: "a-aaaaaaaaaaaa.md".into(),
            legacy: Vec::new(),
        }
    }

    fn mine_with(legacy: &[&str]) -> NoteOwner {
        NoteOwner {
            legacy: legacy.iter().map(|l| (*l).to_string()).collect(),
            ..mine()
        }
    }

    const LEGACY: [&str; 3] = [
        "source: canopy incubator",
        "seed: _incubator/a",
        "created: 2026-11-02",
    ];

    fn put_at(rev: Option<String>, path: &str) -> NotePut {
        NotePut {
            rev,
            path: path.into(),
        }
    }

    #[tokio::test]
    async fn no_rev_creates_the_rev_it_returns_replaces() {
        let s = Stand::new();
        let r1 = s
            .vault()
            .put("a.md", &note_of(MINE, "one"), None, &mine())
            .await
            .unwrap();
        assert_eq!(s.text("a.md"), Some(note_of(MINE, "one")));
        assert_eq!(r1.path, "a.md");
        let r2 = s
            .vault()
            .put("a.md", &note_of(MINE, "two"), r1.rev.as_deref(), &mine())
            .await
            .unwrap();
        assert_eq!(s.text("a.md"), Some(note_of(MINE, "two")));
        assert_ne!(r2.rev, r1.rev);
    }

    #[tokio::test]
    async fn a_stale_rev_on_its_own_note_takes_the_heads_and_still_writes() {
        let s = Stand::new();
        s.vault()
            .put("a.md", &note_of(MINE, "one"), None, &mine())
            .await
            .unwrap();
        let r = s
            .vault()
            .put("a.md", &note_of(MINE, "mine"), Some("999"), &mine())
            .await
            .unwrap();
        assert_eq!(s.text("a.md"), Some(note_of(MINE, "mine")));
        assert_eq!(r, put_at(s.rev("a.md"), "a.md"));
        assert!(r.rev.is_some());
    }

    #[tokio::test]
    async fn no_rev_on_its_own_note_a_lost_record_replaces_it() {
        let s = Stand::new();
        s.vault()
            .put("a.md", &note_of(MINE, "old"), None, &mine())
            .await
            .unwrap();
        s.vault()
            .put("a.md", &note_of(MINE, "new"), None, &mine())
            .await
            .unwrap();
        assert_eq!(s.text("a.md"), Some(note_of(MINE, "new")));
    }

    #[tokio::test]
    async fn a_note_another_project_holds_is_left_alone_and_the_write_goes_to_the_owners_own_path()
    {
        let s = Stand::new();
        let theirs = NoteOwner {
            mark: format!("sprout: {THEIRS}"),
            elsewhere: "a-bbbbbbbbbbbb.md".into(),
            legacy: Vec::new(),
        };
        s.vault()
            .put("a.md", &note_of(THEIRS, "theirs"), None, &theirs)
            .await
            .unwrap();
        let r = s
            .vault()
            .put("a.md", &note_of(MINE, "mine"), None, &mine())
            .await
            .unwrap();
        assert_eq!(s.text("a.md"), Some(note_of(THEIRS, "theirs")));
        assert_eq!(s.text("a-aaaaaaaaaaaa.md"), Some(note_of(MINE, "mine")));
        assert_eq!(r, put_at(s.rev("a-aaaaaaaaaaaa.md"), "a-aaaaaaaaaaaa.md"));
        assert!(r.rev.is_some());
    }

    #[tokio::test]
    async fn a_stale_rev_at_a_path_another_project_took_over_is_not_written_over_either() {
        let s = Stand::new();
        let first = s
            .vault()
            .put("a.md", &note_of(MINE, "one"), None, &mine())
            .await
            .unwrap();
        s.set("a.md", &note_of(THEIRS, "theirs"), 77);
        let r = s
            .vault()
            .put("a.md", &note_of(MINE, "two"), first.rev.as_deref(), &mine())
            .await
            .unwrap();
        assert_eq!(s.text("a.md"), Some(note_of(THEIRS, "theirs")));
        assert_eq!(r.path, "a-aaaaaaaaaaaa.md");
        assert_eq!(s.text("a-aaaaaaaaaaaa.md"), Some(note_of(MINE, "two")));
    }

    #[tokio::test]
    async fn its_own_note_from_before_marks_known_by_every_legacy_line_is_written_over_in_place() {
        let s = Stand::new();
        let old = "---\ntype: project\nstatus: parked\ncreated: 2026-11-02\nsource: canopy incubator\nseed: _incubator/a\n---\n# old\n";
        s.set("a.md", old, 5);
        let r = s
            .vault()
            .put(
                "a.md",
                &note_of(MINE, "new"),
                Some("4"),
                &mine_with(&LEGACY),
            )
            .await
            .unwrap();
        assert_eq!(r, put_at(s.rev("a.md"), "a.md"));
        assert!(r.rev.is_some());
        assert_eq!(s.text("a.md"), Some(note_of(MINE, "new")));
        assert_eq!(s.text("a-aaaaaaaaaaaa.md"), None);
    }

    #[tokio::test]
    async fn an_unmarked_note_that_differs_on_one_legacy_line_or_carries_anothers_mark_is_not_the_owners()
     {
        let s = Stand::new();
        let owner = mine_with(&LEGACY);
        let other_day = "---\ntype: project\ncreated: 2026-11-03\nsource: canopy incubator\nseed: _incubator/a\n---\n# theirs\n";
        s.set("a.md", other_day, 5);
        let r = s
            .vault()
            .put("a.md", &note_of(MINE, "mine"), None, &owner)
            .await
            .unwrap();
        assert_eq!(r.path, "a-aaaaaaaaaaaa.md");
        assert_eq!(s.text("a.md").as_deref(), Some(other_day));
        s.clear();
        let marked = format!(
            "---\ntype: project\ncreated: 2026-11-02\nsource: canopy incubator\nseed: _incubator/a\nsprout: {THEIRS}\n---\n# theirs\n"
        );
        s.set("a.md", &marked, 5);
        let r = s
            .vault()
            .put("a.md", &note_of(MINE, "mine"), None, &owner)
            .await
            .unwrap();
        assert_eq!(r.path, "a-aaaaaaaaaaaa.md");
        assert_eq!(s.text("a.md"), Some(marked));
        s.clear();
        // the legacy lines in a note's body, not its frontmatter, say nothing
        let body = format!("# by hand\n{}\n", LEGACY.join("\n"));
        s.set("a.md", &body, 5);
        let r = s
            .vault()
            .put("a.md", &note_of(MINE, "mine"), None, &owner)
            .await
            .unwrap();
        assert_eq!(r.path, "a-aaaaaaaaaaaa.md");
        assert_eq!(s.text("a.md"), Some(body));
    }

    #[tokio::test]
    async fn a_note_with_no_mark_at_all_is_not_taken_for_the_owners() {
        let s = Stand::new();
        let by_hand = "# a note someone wrote by hand\nsprout: sp_aaaaaaaaaaaa\n";
        s.set("a.md", by_hand, 5);
        let r = s
            .vault()
            .put("a.md", &note_of(MINE, "mine"), None, &mine())
            .await
            .unwrap();
        assert_eq!(s.text("a.md").as_deref(), Some(by_hand));
        assert_eq!(r.path, "a-aaaaaaaaaaaa.md");
    }

    #[tokio::test]
    async fn with_its_own_path_held_by_another_project_too_it_throws_and_writes_nothing() {
        let s = Stand::new();
        s.set("a.md", &note_of(THEIRS, "theirs"), 5);
        s.set("a-aaaaaaaaaaaa.md", &note_of(THEIRS, "theirs too"), 6);
        let err = s
            .vault()
            .put("a.md", &note_of(MINE, "mine"), None, &mine())
            .await
            .unwrap_err();
        assert_eq!(err.status, 409);
        assert_eq!(
            err.message,
            "a-aaaaaaaaaaaa.md: another note is there, and it is not this one's"
        );
        assert_eq!(s.text("a.md"), Some(note_of(THEIRS, "theirs")));
        assert_eq!(
            s.text("a-aaaaaaaaaaaa.md"),
            Some(note_of(THEIRS, "theirs too"))
        );
    }

    #[tokio::test]
    async fn a_rev_for_a_note_that_went_away_creates_it_again() {
        let s = Stand::new();
        s.vault()
            .put("gone.md", &note_of(MINE, "back"), Some("5"), &mine())
            .await
            .unwrap();
        assert_eq!(s.text("gone.md"), Some(note_of(MINE, "back")));
    }

    #[tokio::test]
    async fn queued_is_no_rev_at_the_path_it_asked_for() {
        let s = Stand::new();
        s.gw.lock().unwrap().queue_next = true;
        let r = s.vault().put("q.md", "x", None, &mine()).await.unwrap();
        assert_eq!(r, put_at(None, "q.md"));
    }

    #[tokio::test]
    async fn a_refused_token_throws_with_its_status() {
        let s = Stand::new();
        let err = s
            .vault_as("wrong")
            .put("a.md", "x", None, &mine())
            .await
            .unwrap_err();
        assert_eq!(err.status, 401);
        assert_eq!(err.message, "a.md: no token");
        assert!(!err.to_string().contains("wrong"));
        assert!(!format!("{err:?}").contains("wrong"));
    }

    #[test]
    fn the_token_never_shows_when_the_notes_object_is_printed_or_serialized() {
        let cfg = VaultConfig {
            url: "http://gw".into(),
            token: "s3cret-t0ken".into(),
        };
        assert!(!format!("{cfg:?}").contains("s3cret-t0ken"));
        let v = VaultNotes::new(cfg, Stand::new().fetch);
        assert!(!serde_json::to_string(&v).unwrap().contains("s3cret-t0ken"));
        assert!(!format!("{v:?}").contains("s3cret-t0ken"));
        assert!(!format!("{v:#?}").contains("s3cret-t0ken"));
        assert_eq!(
            json!({ "notes": v }).to_string(),
            r#"{"notes":{"url":"http://gw"}}"#
        );
    }

    #[tokio::test]
    async fn a_missing_daily_note_is_made_with_its_head_then_appended_to() {
        let s = Stand::new();
        s.vault()
            .append("d.md", "\n- one\n", "# Day\n")
            .await
            .unwrap();
        assert_eq!(s.text("d.md").as_deref(), Some("# Day\n\n- one\n"));
        s.vault()
            .append("d.md", "\n- two\n", "# Day\n")
            .await
            .unwrap();
        assert_eq!(s.text("d.md").as_deref(), Some("# Day\n\n- one\n\n- two\n"));
    }

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn off_without_a_token_and_under_bun_test_the_default_gateway_otherwise() {
        assert_eq!(vault_config(&env(&[])), None);
        assert_eq!(
            vault_config(&env(&[("CANOPY_VAULT_TOKEN", "x"), ("NODE_ENV", "test")])),
            None
        );
        assert_eq!(
            vault_config(&env(&[("CANOPY_VAULT_TOKEN", " x ")])),
            Some(VaultConfig {
                url: "https://mem.beric.ca".into(),
                token: "x".into()
            })
        );
        assert_eq!(
            vault_config(&env(&[
                ("CANOPY_VAULT_TOKEN", "x"),
                ("CANOPY_VAULT_URL", "http://gw:8787/")
            ])),
            Some(VaultConfig {
                url: "http://gw:8787".into(),
                token: "x".into()
            })
        );
    }

    // Below: what the TypeScript's tests get from a real server and `fetch`,
    // and a Rust port has to pin by hand.

    #[tokio::test]
    async fn a_write_and_a_read_go_out_as_the_typescript_sends_them() {
        let s = Stand::new();
        s.set("01 - Daily/a b.md", &note_of(THEIRS, "theirs"), 3);
        s.vault()
            .put("01 - Daily/a b.md", "say \"hi\"\n", Some("2"), &mine())
            .await
            .unwrap();
        let seen = s.seen();
        let auth = ("authorization".to_string(), "Bearer t0k".to_string());
        assert_eq!(
            seen[0],
            HttpRequest {
                url: "http://gw.test/write".into(),
                method: "POST".into(),
                headers: vec![
                    auth.clone(),
                    ("content-type".into(), "application/json".into())
                ],
                body: Some(
                    r#"{"op":"replace","path":"01 - Daily/a b.md","content":"say \"hi\"\n","base_rev":"2"}"#
                        .into()
                ),
                redirect: RedirectMode::Follow,
                timeout_ms: 20_000,
            }
        );
        assert_eq!(
            seen[1],
            HttpRequest {
                url: "http://gw.test/file?path=01%20-%20Daily%2Fa%20b.md".into(),
                method: "GET".into(),
                headers: vec![auth],
                body: None,
                redirect: RedirectMode::Follow,
                timeout_ms: 20_000,
            }
        );
        // a create carries no base_rev
        assert_eq!(
            seen[2].body.as_deref(),
            Some(r#"{"op":"create","path":"a-aaaaaaaaaaaa.md","content":"say \"hi\"\n"}"#)
        );
        assert_eq!(seen.len(), 3);
    }

    #[tokio::test]
    async fn a_fetch_that_fails_is_an_error_of_status_0_with_the_fetchs_own_words() {
        let (_, fetch) = scripted(vec![Err("The operation timed out.".into())]);
        let err = notes_on(fetch)
            .put("a.md", "x", None, &mine())
            .await
            .unwrap_err();
        assert_eq!(
            err,
            VaultError {
                status: 0,
                message: "The operation timed out.".into()
            }
        );
        let (_, fetch) = scripted(vec![Err("Unable to connect.".into())]);
        let err = notes_on(fetch)
            .append("d.md", "- one\n", "# Day\n")
            .await
            .unwrap_err();
        assert_eq!(err.status, 0);
        assert_eq!(err.to_string(), "Unable to connect.");
    }

    #[tokio::test]
    async fn a_refusal_with_no_error_to_read_says_the_status() {
        let plain = |status: u16, body: &str| {
            Ok(HttpResponse {
                status,
                headers: Vec::new(),
                body: body.into(),
            })
        };
        // not JSON, JSON that is no object, and an error that is no string or an empty one
        for body in ["<html>", "[1]", r#"{"error":5}"#, r#"{"error":""}"#] {
            let (_, fetch) = scripted(vec![plain(500, body)]);
            let err = notes_on(fetch)
                .put("a.md", "x", None, &mine())
                .await
                .unwrap_err();
            assert_eq!(
                err,
                VaultError {
                    status: 500,
                    message: "a.md: the gateway answered 500".into()
                },
                "{body}"
            );
        }
        // a read the gateway refuses
        let (_, fetch) = scripted(vec![plain(409, "{}"), plain(503, "down")]);
        let err = notes_on(fetch)
            .put("a.md", "x", None, &mine())
            .await
            .unwrap_err();
        assert_eq!(
            err,
            VaultError {
                status: 503,
                message: "a.md: reading it answered 503".into()
            }
        );
        // its own note in the way, with no revision in the answer's headers
        let (_, fetch) = scripted(vec![plain(409, "{}"), plain(200, &note_of(MINE, "one"))]);
        let err = notes_on(fetch)
            .put("a.md", "x", None, &mine())
            .await
            .unwrap_err();
        assert_eq!(
            err,
            VaultError {
                status: 409,
                message: "a.md: in conflict, with no revision to replace yet".into()
            }
        );
    }

    #[tokio::test]
    async fn a_put_that_loses_every_race_stops_after_five_writes() {
        // every write conflicts, and the note in the way is always its own
        let script = (0..5)
            .flat_map(|i| {
                [
                    Ok(reply(409, json!({ "error": "stale-base" }))),
                    Ok(HttpResponse {
                        status: 200,
                        headers: vec![("X-Vault-Rev".into(), format!("{}", i + 10))],
                        body: note_of(MINE, "raced"),
                    }),
                ]
            })
            .collect();
        let (seen, fetch) = scripted(script);
        let err = notes_on(fetch)
            .put("a.md", "x", None, &mine())
            .await
            .unwrap_err();
        assert_eq!(
            err,
            VaultError {
                status: 409,
                message: "a.md: still in conflict after 5 tries".into()
            }
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 10);
        // each write after the first replaces at the revision the read gave
        assert_eq!(
            seen[8].body.as_deref(),
            Some(r#"{"op":"replace","path":"a.md","content":"x","base_rev":"13"}"#)
        );
    }

    #[tokio::test]
    async fn an_append_to_a_note_made_a_moment_ago_by_someone_else_appends_again() {
        let s = Stand::new();
        // the first append finds no note, and by the create there is one
        let gw = Arc::clone(&s.gw);
        let inner = Arc::clone(&s.fetch);
        let raced: FetchFn = Arc::new(move |req| {
            let gw = Arc::clone(&gw);
            let inner = Arc::clone(&inner);
            Box::pin(async move {
                let res = inner(req).await;
                let mut g = gw.lock().unwrap();
                if g.seen.len() == 1 {
                    g.notes.insert(
                        "d.md".into(),
                        Note {
                            text: "# Day\n\n- theirs\n".into(),
                            rev: 9,
                        },
                    );
                }
                res
            })
        });
        notes_on(raced)
            .append("d.md", "\n- mine\n", "# Day\n")
            .await
            .unwrap();
        assert_eq!(
            s.text("d.md").as_deref(),
            Some("# Day\n\n- theirs\n\n- mine\n")
        );
        let ops: Vec<String> = s
            .seen()
            .iter()
            .map(|r| {
                serde_json::from_str::<Value>(r.body.as_deref().unwrap()).unwrap()["op"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(ops, ["append", "create", "append"]);
    }

    #[test]
    fn marked_reads_only_the_frontmatter() {
        let mark = format!("sprout: {MINE}");
        assert!(marked(&note_of(MINE, "one"), &mark));
        assert!(!marked(&note_of(THEIRS, "one"), &mark));
        // trimmed lines, CRLF endings included
        assert!(marked(
            &format!("---\r\n  sprout: {MINE}  \r\n---\r\n# one\r\n"),
            &mark
        ));
        // a frontmatter that never closes runs to the end
        assert!(marked(&format!("---\ntype: project\n{mark}"), &mark));
        // the mark below the frontmatter, or in a note with none, says nothing
        assert!(!marked(
            &format!("---\ntype: project\n---\n{mark}\n"),
            &mark
        ));
        assert!(!marked(&format!("# by hand\n{mark}\n"), &mark));
        assert!(!marked("", &mark));
    }

    #[test]
    fn vault_notes_is_none_without_a_config() {
        let s = Stand::new();
        assert!(vault_notes(None, Arc::clone(&s.fetch)).is_none());
        let cfg = VaultConfig {
            url: "http://gw".into(),
            token: "t0k".into(),
        };
        assert!(vault_notes(Some(cfg), s.fetch).is_some());
    }
}
