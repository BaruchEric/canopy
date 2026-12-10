//! The routes a person calls on standing managers (FR-089), through a real
//! server and its gate: each change and its frame, every refusal with its
//! status, and the rights a token needs. The goals and the coordinator's two
//! lane routes are tested with the coordinator's runner, in
//! `coordrunner/tests`.

use super::*;
use crate::app::{Setup, about, router};
use crate::gate::Gatekeeper;
use crate::gated::Gates;
use crate::people::People;
use canopy_auth::book::MintOpts;
use canopy_auth::{CallerBook, CallerGate, CallersMode, OriginPolicy};
use canopy_core::standing::{LIMITS, MEMORY_FULL, MEMORY_MOVED, NO_EARLIER};
use canopy_core::store::CanopyConfig;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::broadcast;

struct Up {
    port: u16,
    state: Arc<AppState>,
    book: Arc<CallerBook>,
    /// a page's token tied to no person, which holds the owner's rights
    page: String,
    events: broadcast::Receiver<String>,
    root: tempfile::TempDir,
}

/// A server on a scratch root holding the repos `app` and `web`, its gate
/// enforcing who calls with the roster's roles, as production does.
async fn up() -> Up {
    let root = tempfile::tempdir().unwrap();
    let at = |name: &str| root.path().join(name).to_str().unwrap().to_string();
    for repo in ["r/app", "r/web"] {
        std::fs::create_dir_all(at(repo)).unwrap();
        canopy_core::exec::git(&at(repo), &["init", "-q"]).await;
    }
    let config_dir = at("config");
    std::fs::create_dir_all(&config_dir).unwrap();
    let state = Arc::new(
        AppState::start(Setup {
            root: at("r"),
            config_dir: config_dir.clone(),
            about: about("/r"),
            config: Box::new(|| Ok(CanopyConfig::default())),
            harnesses: Box::new(|| vec!["claude"]),
            people: Arc::new(People::new(&config_dir)),
            gates: Gates {
                tmux: false,
                chan: false,
                voice: false,
                evaluator: false,
            },
        })
        .await
        .unwrap(),
    );
    let book = Arc::new(CallerBook::open(root.path().join("config/callers.json")));
    let page = book.mint(CallerKind::Page, MintOpts::label("a page")).token;
    let keeper = Arc::new(Gatekeeper {
        gate: Gatekeeper::with_roster(
            CallerGate::new(book.clone(), CallersMode::Enforce, Arc::new(|_: &str| {})),
            state.people.clone(),
        ),
        policy: OriginPolicy::default(),
        beyond_loopback: false,
        loopback_wanted: false,
        people: Some(state.people.clone()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = router(state.clone(), keeper, root.path().to_str().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let events = state.events.subscribe();
    Up {
        port,
        state,
        book,
        page,
        events,
        root,
    }
}

impl Up {
    /// One request with the page's token: the status and the body as JSON.
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call_as(&self.page.clone(), method, path, body).await
    }

    async fn call_as(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        let text = body.map(|b| b.to_string()).unwrap_or_default();
        self.raw(token, method, path, &text).await
    }

    async fn raw(&self, token: &str, method: &str, path: &str, text: &str) -> (u16, Value) {
        let port = self.port;
        let mut raw = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nX-Canopy-Token: {token}\r\n"
        );
        if !text.is_empty() {
            raw += "Content-Type: application/json\r\n";
        }
        raw += &format!("Content-Length: {}\r\n\r\n{text}", text.len());
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        s.write_all(raw.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        let mut buf = [0u8; 16 * 1024];
        while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(30), s.read(&mut buf)).await
        {
            if n == 0 {
                break;
            }
            answer.extend_from_slice(&buf[..n]);
        }
        let answer = String::from_utf8_lossy(&answer).into_owned();
        let status = answer.get(9..12).and_then(|s| s.parse().ok()).unwrap_or(0);
        let body = answer.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }

    /// The `managers` frames sent since the last look, each its list.
    fn heard(&mut self) -> Vec<Value> {
        let mut out = vec![];
        while let Ok(f) = self.events.try_recv() {
            let v: Value = serde_json::from_str(&f).unwrap();
            if v["type"] == "managers" {
                out.push(v["managers"].clone());
            }
        }
        out
    }

    /// A manager made through the route: its id.
    async fn make(&mut self, name: &str, repos: &[&str]) -> String {
        let (status, body) = self
            .call(
                "POST",
                "/api/managers",
                Some(json!({ "name": name, "repos": repos })),
            )
            .await;
        assert_eq!(status, 201, "{body}");
        self.heard();
        body["manager"]["id"].as_str().unwrap().to_string()
    }

    fn dir(&self) -> String {
        self.state.config_dir.clone()
    }

    /// A page's token tied to a person the roster holds.
    fn token_of(&self, person: &str) -> String {
        self.book
            .mint(
                CallerKind::Page,
                MintOpts {
                    user: Some(person.into()),
                    ..MintOpts::label("a person's page")
                },
            )
            .token
    }

    fn roster(&self, roster: Value) {
        std::fs::write(
            self.root.path().join("config/people.json"),
            roster.to_string(),
        )
        .unwrap();
    }
}

fn error(body: &Value) -> &str {
    body["error"].as_str().unwrap_or("")
}

#[tokio::test]
async fn a_manager_is_made_listed_renamed_given_other_repos_and_removed_each_change_heard_on_the_stream()
 {
    let mut s = up().await;
    let (status, body) = s
        .call(
            "POST",
            "/api/managers",
            Some(json!({ "name": " Shop ", "repos": ["app", "app"] })),
        )
        .await;
    assert_eq!(status, 201, "{body}");
    let m = &body["manager"];
    let id = m["id"].as_str().unwrap().to_string();
    assert!(canopy_core::standing::is_manager_id(&id), "{id}");
    assert_eq!(
        (m["name"].clone(), m["repos"].clone()),
        (json!("Shop"), json!(["app"]))
    );
    assert_eq!(m["memory"]["version"], 0);
    let heard = s.heard();
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0][0]["id"], json!(id));

    let (status, list) = s.call("GET", "/api/managers", None).await;
    assert_eq!(status, 200);
    assert_eq!(list["managers"].as_array().unwrap().len(), 1);
    assert_eq!(list["managers"][0]["name"], "Shop");
    // a read sends nothing
    assert!(s.heard().is_empty());

    let (status, body) = s
        .call(
            "PATCH",
            "/api/managers",
            Some(json!({ "id": id, "name": "Store" })),
        )
        .await;
    assert_eq!(
        (status, body["manager"]["name"].clone()),
        (200, json!("Store"))
    );
    assert_eq!(s.heard()[0][0]["name"], "Store");

    let (status, body) = s
        .call(
            "PATCH",
            "/api/managers",
            Some(json!({ "id": id, "repos": ["web", "app"] })),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["manager"]["repos"], json!(["web", "app"]));
    assert_eq!(body["manager"]["name"], "Store");
    assert_eq!(s.heard().len(), 1);

    let (status, body) = s
        .call("DELETE", &format!("/api/managers?id={id}"), None)
        .await;
    assert_eq!((status, body), (200, json!({ "ok": true })));
    assert_eq!(s.heard(), vec![json!([])]);
    let (_, list) = s.call("GET", "/api/managers", None).await;
    assert_eq!(list, json!({ "managers": [] }));
    // the folder is moved aside, not deleted
    let removed = std::path::Path::new(&s.dir()).join("managers/.removed");
    assert_eq!(std::fs::read_dir(removed).unwrap().count(), 1);
}

#[tokio::test]
async fn an_edit_that_names_nothing_answers_the_manager_as_it_stands_and_writes_nothing() {
    let mut s = up().await;
    let id = s.make("Shop", &["app"]).await;
    let (_, before) = s.call("GET", "/api/managers", None).await;
    let (status, body) = s
        .call("PATCH", "/api/managers", Some(json!({ "id": id })))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["manager"], before["managers"][0]);
    assert!(s.heard().is_empty());
}

#[tokio::test]
async fn a_make_or_an_edit_is_refused_in_the_stores_words_or_the_routes_own() {
    let mut s = up().await;
    let id = s.make("Shop", &["app"]).await;
    for (body, want) in [
        (json!({ "repos": ["app"] }), "write a name first"),
        (
            json!({ "name": "Two", "repos": [] }),
            "name at least one repo",
        ),
        (json!({ "name": "Two" }), "name at least one repo"),
        (
            json!({ "name": "Two", "repos": ["nope"] }),
            "no repo nope on this backend",
        ),
        (
            json!({ "name": "shop", "repos": ["app"] }),
            "another standing manager has that name",
        ),
        (
            json!({ "name": "Two", "repos": "app" }),
            "repos must be a list of repo ids",
        ),
        (
            json!({ "name": "Two", "repos": ["app", 3] }),
            "repos must be a list of repo ids",
        ),
        (
            json!({ "name": 5, "repos": ["app"] }),
            "name must be a string",
        ),
    ] {
        let (status, got) = s.call("POST", "/api/managers", Some(body.clone())).await;
        assert_eq!((status, error(&got)), (400, want), "{body}");
    }
    let (status, got) = s.raw(&s.page.clone(), "POST", "/api/managers", "[1]").await;
    assert_eq!(
        (status, error(&got)),
        (400, "the body must be a JSON object")
    );

    let (status, got) = s
        .call("PATCH", "/api/managers", Some(json!({ "name": "x" })))
        .await;
    assert_eq!((status, error(&got)), (400, "id is required"));
    let (status, got) = s
        .call(
            "PATCH",
            "/api/managers",
            Some(json!({ "id": id, "repos": ["nope"] })),
        )
        .await;
    assert_eq!((status, error(&got)), (400, "no repo nope on this backend"));
    let (status, got) = s
        .call(
            "PATCH",
            "/api/managers",
            Some(json!({ "id": "m-aaaaaaaa", "name": "x" })),
        )
        .await;
    assert_eq!((status, error(&got)), (404, NO_MANAGER));
    let (status, got) = s.call("DELETE", "/api/managers", None).await;
    assert_eq!((status, error(&got)), (400, "id is required"));
    let (status, got) = s.call("DELETE", "/api/managers?id=m-aaaaaaaa", None).await;
    assert_eq!((status, error(&got)), (404, NO_MANAGER));
    // a method the routes do not take
    let (status, got) = s.call("PUT", "/api/managers", Some(json!({}))).await;
    assert_eq!((status, error(&got)), (404, "not found"));
    let (status, _) = s.call("GET", "/api/managers/proposed", None).await;
    assert_eq!(status, 404);
    // no refusal sent a frame
    assert!(s.heard().is_empty());
}

#[tokio::test]
async fn a_manager_with_a_goal_going_is_not_removed_until_the_goal_ends() {
    let mut s = up().await;
    let id = s.make("Shop", &["app"]).await;
    standingstore::add_goal(&s.dir(), &id, "r-going", "ship it", now_ms()).unwrap();
    let (status, got) = s
        .call("DELETE", &format!("/api/managers?id={id}"), None)
        .await;
    assert_eq!(
        (status, error(&got)),
        (
            409,
            "Shop has a goal going: r-going; it can be removed once that ends"
        )
    );
    standingstore::end_goal(&s.dir(), "r-going", now_ms(), &[]).unwrap();
    let (status, _) = s
        .call("DELETE", &format!("/api/managers?id={id}"), None)
        .await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn the_memory_is_read_saved_undone_and_restored_and_an_earlier_version_reads_by_number() {
    let mut s = up().await;
    let id = s.make("Shop", &["app"]).await;
    let memory = |q: &str| format!("/api/managers/memory?id={id}{q}");

    let (status, m) = s.call("GET", &memory(""), None).await;
    assert_eq!(status, 200, "{m}");
    assert_eq!(
        (m["text"].clone(), m["version"].clone()),
        (json!(""), json!(0))
    );
    assert_eq!(m["versions"], json!([]));
    assert!(m["path"].as_str().unwrap().ends_with("/memory.md"), "{m}");
    assert!(s.heard().is_empty());

    let save = |text: &str, base: u64| json!({ "id": id, "text": text, "base": base });
    let (status, m) = s
        .call("PUT", "/api/managers/memory", Some(save("- one\n", 0)))
        .await;
    assert_eq!((status, m["version"].clone()), (200, json!(1)), "{m}");
    // a token tied to no person is by its kind
    assert_eq!(m["versions"][0]["by"], "page");
    assert_eq!(s.heard().len(), 1);

    let (status, got) = s
        .call("PUT", "/api/managers/memory", Some(save("- stale\n", 0)))
        .await;
    assert_eq!((status, error(&got)), (409, MEMORY_MOVED));

    let (status, m) = s
        .call("PUT", "/api/managers/memory", Some(save("- two\n", 1)))
        .await;
    assert_eq!((status, m["text"].clone()), (200, json!("- two\n")));

    let (status, one) = s.call("GET", &memory("&version=1"), None).await;
    assert_eq!((status, one["text"].clone()), (200, json!("- one\n")));

    let (status, m) = s
        .call(
            "POST",
            "/api/managers/memory/undo",
            Some(json!({ "id": id })),
        )
        .await;
    assert_eq!(status, 200, "{m}");
    assert_eq!(
        (m["text"].clone(), m["version"].clone()),
        (json!("- one\n"), json!(3))
    );

    let (status, m) = s
        .call(
            "POST",
            "/api/managers/memory/restore",
            Some(json!({ "id": id, "version": 2 })),
        )
        .await;
    assert_eq!(status, 200, "{m}");
    assert_eq!(
        (m["text"].clone(), m["version"].clone()),
        (json!("- two\n"), json!(4))
    );
    // the save, the second save, the undo and the restore
    assert_eq!(s.heard().len(), 3);

    let fresh = s.make("Fresh", &["web"]).await;
    let (status, got) = s
        .call(
            "POST",
            "/api/managers/memory/undo",
            Some(json!({ "id": fresh })),
        )
        .await;
    assert_eq!((status, error(&got)), (409, NO_EARLIER));

    for (body, want) in [
        (
            json!({ "id": id, "text": "x" }),
            "base must be the version the text was read at",
        ),
        (
            json!({ "id": id, "text": "x", "base": "4" }),
            "base must be the version the text was read at",
        ),
        (json!({ "id": id, "base": 4 }), "text must be a string"),
        (json!({ "text": "x", "base": 4 }), "id is required"),
    ] {
        let (status, got) = s
            .call("PUT", "/api/managers/memory", Some(body.clone()))
            .await;
        assert_eq!((status, error(&got)), (400, want), "{body}");
    }
    let (status, got) = s.call("GET", &memory("&version=two"), None).await;
    assert_eq!(
        (status, error(&got)),
        (400, "version must be a version number")
    );
    let (status, got) = s
        .call(
            "POST",
            "/api/managers/memory/restore",
            Some(json!({ "id": id })),
        )
        .await;
    assert_eq!(
        (status, error(&got)),
        (400, "version must be a version number")
    );
    let (status, got) = s
        .call("GET", "/api/managers/memory?id=m-aaaaaaaa", None)
        .await;
    assert_eq!((status, error(&got)), (404, NO_MANAGER));
    assert!(s.heard().is_empty());
}

#[tokio::test]
async fn a_memory_change_is_by_the_name_of_the_person_the_token_is_tied_to() {
    let mut s = up().await;
    s.roster(json!({
        "teams": [],
        "people": [{ "id": "p-bbbbbbbb", "name": " Ali ", "role": "admin", "teams": [], "created": 1 }]
    }));
    let id = s.make("Shop", &["app"]).await;
    let ali = s.token_of("p-bbbbbbbb");
    let (status, m) = s
        .call_as(
            &ali,
            "PUT",
            "/api/managers/memory",
            Some(json!({ "id": id, "text": "- hi\n", "base": 0 })),
        )
        .await;
    assert_eq!(status, 200, "{m}");
    assert_eq!(m["versions"][0]["by"], "Ali");
    // a request with no caller, which only a gate that does not enforce
    // lets through, is the owner's
    assert_eq!(by_of(&s.state, None), "owner");
}

#[tokio::test]
async fn a_proposed_line_is_kept_into_the_memory_or_dropped() {
    let mut s = up().await;
    let id = s.make("Shop", &["app"]).await;
    let dir = s.dir();
    let propose =
        |text: &str| match standingstore::propose(&dir, &id, text, "r-goal", now_ms()).unwrap() {
            Proposed::Added(p) => p.id,
            Proposed::Known => panic!("{text} was known"),
        };
    let kept = propose("use bun");
    let dropped = propose("tabs not spaces");
    let settle =
        |proposal: &str, keep: Value| json!({ "id": id, "proposal": proposal, "keep": keep });

    let (status, body) = s
        .call(
            "POST",
            "/api/managers/proposed",
            Some(settle(&kept, json!(true))),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let m = &body["manager"];
    assert_eq!(m["proposed"].as_array().unwrap().len(), 1);
    assert_eq!(m["memory"]["version"], 1);
    assert_eq!(s.heard().len(), 1);
    let (_, memory) = s
        .call("GET", &format!("/api/managers/memory?id={id}"), None)
        .await;
    assert_eq!(memory["text"], "- use bun");
    assert_eq!(memory["versions"][0]["by"], "manager");

    let (status, body) = s
        .call(
            "POST",
            "/api/managers/proposed",
            Some(settle(&dropped, json!(false))),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["manager"]["proposed"], json!([]));
    assert_eq!(body["manager"]["memory"]["version"], 1);

    let (status, got) = s
        .call(
            "POST",
            "/api/managers/proposed",
            Some(settle(&dropped, json!(false))),
        )
        .await;
    assert_eq!(
        (status, error(&got)),
        (404, format!("no proposed line {dropped}").as_str())
    );
    let (status, got) = s
        .call(
            "POST",
            "/api/managers/proposed",
            Some(settle("p9", json!("yes"))),
        )
        .await;
    assert_eq!((status, error(&got)), (400, "keep must be true or false"));
    let (status, got) = s
        .call(
            "POST",
            "/api/managers/proposed",
            Some(json!({ "id": id, "keep": true })),
        )
        .await;
    assert_eq!(
        (status, error(&got)),
        (400, "proposal must be a proposed line's id")
    );

    // a line that would take the memory past its limit waits
    let full = "x".repeat(LIMITS.memory);
    let (status, _) = s
        .call(
            "PUT",
            "/api/managers/memory",
            Some(json!({ "id": id, "text": full, "base": 1 })),
        )
        .await;
    assert_eq!(status, 200);
    let waits = propose("one more");
    s.heard();
    let (status, got) = s
        .call(
            "POST",
            "/api/managers/proposed",
            Some(settle(&waits, json!(true))),
        )
        .await;
    assert_eq!((status, error(&got)), (409, MEMORY_FULL));
    let (_, list) = s.call("GET", "/api/managers", None).await;
    assert_eq!(list["managers"][0]["proposed"][0]["id"], json!(waits));
    assert!(s.heard().is_empty());
}

#[tokio::test]
async fn the_status_digest_names_the_manager_and_covers_its_repos() {
    let mut s = up().await;
    let id = s.make("Shop", &["web", "app"]).await;
    let (status, body) = s
        .call("GET", &format!("/api/managers/status?id={id}"), None)
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["manager"], json!({ "id": id, "name": "Shop" }));
    let text = body["text"].as_str().unwrap();
    assert!(text.starts_with("Shop:"), "{text}");
    for repo in ["web", "app"] {
        assert!(text.contains(repo), "{repo} in {text}");
    }
    assert!(body["at"].as_i64().unwrap() > 0);
    let (status, got) = s.call("GET", "/api/managers/status", None).await;
    assert_eq!((status, error(&got)), (400, "id is required"));
    let (status, got) = s
        .call("GET", "/api/managers/status?id=m-aaaaaaaa", None)
        .await;
    assert_eq!((status, error(&got)), (404, NO_MANAGER));
}

#[tokio::test]
async fn a_token_with_read_alone_lists_the_managers_and_reads_a_status_and_nothing_more() {
    let mut s = up().await;
    s.roster(json!({
        "teams": [],
        "people": [{ "id": "p-cccccccc", "name": "Vi", "role": "viewer", "teams": [], "created": 1 }]
    }));
    let id = s.make("Shop", &["app"]).await;
    let vi = s.token_of("p-cccccccc");
    for path in [
        "/api/managers".to_string(),
        format!("/api/managers/status?id={id}"),
    ] {
        let (status, body) = s.call_as(&vi, "GET", &path, None).await;
        assert_eq!(status, 200, "{path}: {body}");
    }
    for (method, path, body) in [
        ("GET", format!("/api/managers/memory?id={id}"), None),
        (
            "PUT",
            "/api/managers/memory".into(),
            Some(json!({ "id": id, "text": "", "base": 0 })),
        ),
        (
            "POST",
            "/api/managers".into(),
            Some(json!({ "name": "Two", "repos": ["app"] })),
        ),
        (
            "PATCH",
            "/api/managers".into(),
            Some(json!({ "id": id, "name": "Two" })),
        ),
        ("DELETE", format!("/api/managers?id={id}"), None),
        (
            "POST",
            "/api/managers/memory/undo".into(),
            Some(json!({ "id": id })),
        ),
        (
            "POST",
            "/api/managers/memory/restore".into(),
            Some(json!({ "id": id, "version": 1 })),
        ),
        (
            "POST",
            "/api/managers/proposed".into(),
            Some(json!({ "id": id, "proposal": "p1", "keep": true })),
        ),
    ] {
        let (status, got) = s.call_as(&vi, method, &path, body).await;
        assert_eq!(status, 403, "{method} {path}: {got}");
    }
    assert!(s.heard().is_empty());
    let (_, list) = s.call("GET", "/api/managers", None).await;
    assert_eq!(list["managers"][0]["name"], "Shop");
}

#[tokio::test]
async fn a_person_held_to_a_teams_folders_reaches_no_route_of_the_managers() {
    let mut s = up().await;
    let shop = s.root.path().join("r/app").to_str().unwrap().to_string();
    s.roster(json!({
        "teams": [{ "id": "t-aaaaaaaa", "name": "Shop", "folders": [shop], "created": 1 }],
        "people": [{ "id": "p-bbbbbbbb", "name": "Ali", "role": "member", "teams": ["t-aaaaaaaa"], "created": 1 }]
    }));
    let id = s.make("Shop", &["app"]).await;
    let ali = s.token_of("p-bbbbbbbb");
    for (method, path) in [
        ("GET", "/api/managers".to_string()),
        ("GET", format!("/api/managers/status?id={id}")),
        ("GET", format!("/api/managers/memory?id={id}")),
        ("PUT", "/api/managers/memory".into()),
        ("POST", "/api/managers".into()),
        ("PATCH", "/api/managers".into()),
        ("DELETE", format!("/api/managers?id={id}")),
        ("POST", "/api/managers/memory/undo".into()),
        ("POST", "/api/managers/memory/restore".into()),
        ("POST", "/api/managers/proposed".into()),
    ] {
        let (status, got) = s
            .call_as(&ali, method, &path, Some(json!({ "id": id })))
            .await;
        assert_eq!(status, 403, "{method} {path}: {got}");
        assert!(
            error(&got).contains("your teams' folders"),
            "{method} {path}: {got}"
        );
    }
    assert!(s.heard().is_empty());

    // nor does a managers frame reach that person's stream: a change by the
    // owner's page sends one, and a repo frame inside the team's folder
    // after it shows the stream went on past it
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut events = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("http://127.0.0.1:{}/api/events", s.port))
        .header("X-Canopy-Token", &ali)
        .send()
        .await
        .unwrap();
    assert!(events.status().is_success());
    let _ = tokio::time::timeout(Duration::from_secs(1), events.chunk()).await;
    s.make("Private", &["web"]).await;
    s.state
        .events
        .send(json!({ "type": "repo", "repo": { "path": shop }, "at": 123 }).to_string())
        .unwrap();
    let mut heard = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(chunk) = events.chunk().await.unwrap() {
            heard.extend_from_slice(&chunk);
            if String::from_utf8_lossy(&heard).contains(r#""at":123"#) {
                break;
            }
        }
    })
    .await
    .unwrap();
    let heard = String::from_utf8(heard).unwrap();
    assert!(heard.contains(r#""at":123"#), "{heard}");
    assert!(
        !heard.contains("managers") && !heard.contains("Private"),
        "{heard}"
    );
}

#[tokio::test]
async fn goals_left_open_by_the_last_server_end_at_startup_and_the_stream_hears_it() {
    let mut s = up().await;
    let id = s.make("Shop", &["app"]).await;
    standingstore::add_goal(&s.dir(), &id, "r-before", "ship it", now_ms()).unwrap();
    assert_eq!(close_open_goals(&s.state).await, 1);
    let heard = s.heard();
    assert_eq!(heard.len(), 1);
    let goal = &heard[0][0]["goals"][0];
    assert_eq!(goal["run"], "r-before");
    assert!(goal["endedAt"].as_i64().is_some(), "{goal}");
    // nothing left to end sends nothing
    assert_eq!(close_open_goals(&s.state).await, 0);
    assert!(s.heard().is_empty());
}
