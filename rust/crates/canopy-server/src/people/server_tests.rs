use super::*;
use crate::app::{AppState, Setup, about, router};
use crate::gate::Gatekeeper;
use crate::gated::Gates;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use canopy_auth::{Caller, CallerBook, CallerGate, CallersMode, MintOpts, OriginPolicy};
use canopy_core::store::CanopyConfig;
use canopy_core::types::Repo;
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tempfile::TempDir;
use tower::util::ServiceExt;

const EMMA: &str = "p-emmaemma";
const AVERY: &str = "p-averyave";
const GUEST: &str = "p-guestgue";

struct Tokens {
    owner: String,
    emma: String,
    avery: String,
    guest: String,
}

struct Server {
    app: Router,
    state: Arc<AppState>,
    root: TempDir,
    _web: TempDir,
    tokens: Tokens,
}

fn roster() -> Value {
    json!({
        "owner": { "name": "Eric" },
        "people": [
            { "id": EMMA, "name": "Emma", "role": "admin", "teams": [], "created": 1 },
            { "id": AVERY, "name": "Avery", "role": "member", "teams": [], "created": 1 },
            { "id": GUEST, "name": "Guest", "role": "viewer", "teams": [], "created": 1 }
        ],
        "teams": [],
        "invites": []
    })
}

impl Server {
    async fn new() -> Server {
        Server::at(None).await
    }

    /// A server whose `CANOPY_PUBLIC_ORIGIN` is `public`.
    async fn at(public: Option<&str>) -> Server {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("repo/.git")).unwrap();
        let config = root.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("people.json"), roster().to_string()).unwrap();
        let root_string = root.path().to_string_lossy().into_owned();
        let config_string = config.to_string_lossy().into_owned();
        let people = Arc::new(People::new(&config_string));
        let state = Arc::new(
            AppState::start(Setup {
                root: root_string,
                config_dir: config_string.clone(),
                about: about("/r"),
                config: Box::new(|| Ok(CanopyConfig::default())),
                harnesses: Box::new(|| vec!["claude"]),
                people: people.clone(),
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
        let book = Arc::new(CallerBook::open(root.path().join("callers.json")));
        let owner = book.mint(CallerKind::Page, MintOpts::label("owner")).token;
        let emma = book
            .mint(
                CallerKind::Page,
                MintOpts::label("Emma").user(EMMA.to_string()),
            )
            .token;
        let avery = book
            .mint(
                CallerKind::Page,
                MintOpts::label("Avery").user(AVERY.to_string()),
            )
            .token;
        let guest = book
            .mint(
                CallerKind::Page,
                MintOpts::label("Guest").user(GUEST.to_string()),
            )
            .token;
        book.flush().unwrap();
        let keeper = Arc::new(Gatekeeper {
            gate: Gatekeeper::with_roster(
                CallerGate::new(book, CallersMode::Enforce, Arc::new(|_: &str| {})),
                people,
            ),
            policy: OriginPolicy {
                public_origin: public.map(str::to_string),
                ..OriginPolicy::default()
            },
            beyond_loopback: false,
            loopback_wanted: false,
            people: Some(state.people.clone()),
        });
        let web = tempfile::tempdir().unwrap();
        let app = router(state.clone(), keeper, web.path().to_str().unwrap());
        Server {
            app,
            state,
            root,
            _web: web,
            tokens: Tokens {
                owner,
                emma,
                avery,
                guest,
            },
        }
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        token: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost");
        if let Some(token) = token {
            request = request.header("x-canopy-token", token);
        }
        let body = body.map(|value| value.to_string());
        if let Some(body) = &body {
            request = request
                .header("content-type", "application/json")
                .header("content-length", body.len());
        }
        let mut request = request
            .body(body.map_or_else(Body::empty, Body::from))
            .unwrap();
        request.extensions_mut().insert(ConnectInfo(
            "127.0.0.1:12345".parse::<SocketAddr>().unwrap(),
        ));
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                panic!(
                    "{method} {path}: {error}: {}",
                    String::from_utf8_lossy(&bytes)
                )
            })
        };
        (status, value)
    }

    fn people_path(&self) -> std::path::PathBuf {
        self.root.path().join("config/people.json")
    }

    fn persisted(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.people_path()).unwrap()).unwrap()
    }

    fn activity_path(&self) -> std::path::PathBuf {
        self.root.path().join("config/activity.jsonl")
    }

    fn write_roster(&self, value: &Value, offset_seconds: u64) {
        let raw = format!("{}\n", canopy_core::js::pretty(value));
        std::fs::write(self.people_path(), raw).unwrap();
        std::fs::File::open(self.people_path())
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(offset_seconds))
            .unwrap();
    }

    fn assert_byte_stable(&self) {
        let raw = std::fs::read_to_string(self.people_path()).unwrap();
        let value: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(raw, format!("{}\n", canopy_core::js::pretty(&value)));
        let mode = std::fs::metadata(self.people_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}

use canopy_auth::rights::CallerKind;
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn server_people_mutations_persist_permissions_notifications_and_activity() {
    let server = Server::new().await;
    let mut events = server.state.events.subscribe();

    let (status, info) = server
        .call("GET", "/api/people", None, Some(&server.tokens.owner))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["people"][0]["id"], "owner");
    assert_eq!(info["invites"], json!([]));
    let (status, _) = server
        .call(
            "POST",
            "/api/people/nothing",
            Some(json!({})),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = server
        .call("DELETE", "/api/people", None, Some(&server.tokens.owner))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = server
        .call(
            "POST",
            "/api/people/add",
            Some(json!({ "name": "Friend" })),
            Some(&server.tokens.avery),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/add",
            Some(json!({ "name": "AdminTemp", "role": "viewer" })),
            Some(&server.tokens.emma),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({ "id": "owner", "name": "Mine" })),
            Some(&server.tokens.emma),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/add",
            Some(json!({ "name": "Friend", "role": "boss" })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, added) = server
        .call(
            "POST",
            "/api/people/add",
            Some(json!({
                "name": "  Temp  ",
                "role": "viewer",
                "invite": true,
                "hours": 2
            })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let temp = added["person"]["id"].as_str().unwrap().to_string();
    assert_eq!(added["person"]["name"], "Temp");
    assert!(added["invite"]["expires"].as_i64().unwrap() > 0);
    let frame: Value = serde_json::from_str(&events.recv().await.unwrap()).unwrap();
    assert_eq!(frame["type"], "people");
    server.assert_byte_stable();

    let (status, _) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({ "id": temp, "role": "admin", "color": 420 })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, changed) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({ "id": temp, "role": "viewer", "color": 120 })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(changed["person"]["color"], 120);

    let (status, me) = server
        .call(
            "POST",
            "/api/people/me",
            Some(json!({ "color": 90 })),
            Some(&server.tokens.guest),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["person"]["color"], 90);

    let (status, _) = server
        .call(
            "POST",
            "/api/people/team",
            Some(json!({ "name": "Bad", "folders": ["relative"] })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, made_team) = server
        .call(
            "POST",
            "/api/people/team",
            Some(json!({ "name": "Rio", "folders": ["/srv/rio/", "/srv/rio"] })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let team = made_team["team"]["id"].as_str().unwrap().to_string();
    let (status, updated_team) = server
        .call(
            "POST",
            "/api/people/team",
            Some(json!({ "id": team, "name": "Rio Laundromat" })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated_team["team"]["name"], "Rio Laundromat");
    let (status, _) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({ "id": temp, "teams": [team] })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, off) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({ "id": temp, "off": true })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(off["person"]["off"], true);
    let (status, on) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({ "id": temp, "off": false })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(on["person"].get("off").is_none());

    let (status, invited) = server
        .call(
            "POST",
            "/api/people/invite",
            Some(json!({ "id": AVERY, "hours": 1 })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(invited["code"].as_str().unwrap().starts_with("cnv_"));
    let (status, dropped) = server
        .call(
            "POST",
            "/api/people/uninvite",
            Some(json!({ "id": AVERY })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dropped["dropped"], 1);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/invite",
            Some(json!({ "id": AVERY, "hours": 0 })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/invite",
            Some(json!({ "id": AVERY })),
            Some(&server.tokens.guest),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    for _ in 0..MOST_INVITES {
        let (status, _) = server
            .call(
                "POST",
                "/api/people/invite",
                Some(json!({ "id": AVERY })),
                Some(&server.tokens.owner),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let (status, _) = server
        .call(
            "POST",
            "/api/people/invite",
            Some(json!({ "id": AVERY })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, dropped) = server
        .call(
            "POST",
            "/api/people/uninvite",
            Some(json!({ "id": AVERY })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dropped["dropped"], MOST_INVITES);

    let (status, _) = server
        .call(
            "POST",
            "/api/people/team/remove",
            Some(json!({ "id": team })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/team/remove",
            Some(json!({ "id": team })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = server
        .call(
            "POST",
            "/api/people/remove",
            Some(json!({ "id": "owner" })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/remove",
            Some(json!({ "id": temp })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !server.persisted()["people"]
            .as_array()
            .unwrap()
            .iter()
            .any(|person| person["id"] == temp)
    );

    let (status, activity) = server
        .call(
            "GET",
            "/api/people/activity?limit=200",
            None,
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let what: Vec<&str> = activity["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|line| line["what"].as_str())
        .collect();
    for expected in [
        "added a person",
        "changed a person",
        "changed a team",
        "made an invite",
        "removed a person",
        "removed a team",
    ] {
        assert!(what.contains(&expected), "missing {expected}: {what:?}");
    }
    let (status, emma_activity) = server
        .call(
            "GET",
            &format!("/api/people/activity?person={EMMA}"),
            None,
            Some(&server.tokens.guest),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        emma_activity["lines"]
            .as_array()
            .unwrap()
            .iter()
            .all(|line| line["person"] == EMMA)
    );
    server.assert_byte_stable();
    assert_eq!(
        std::fs::metadata(server.activity_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[tokio::test]
async fn server_people_covers_edge_mutations_and_redeem_lifecycle() {
    let server = Server::new().await;

    let (status, _) = server
        .call(
            "POST",
            "/api/people/add",
            Some(json!({ "name": "   " })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, added) = server
        .call(
            "POST",
            "/api/people/add",
            Some(json!({ "name": "  Avery Copy  " })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let avery_copy = added["person"]["id"].as_str().unwrap().to_string();
    let (status, _) = server
        .call(
            "POST",
            "/api/people/add",
            Some(json!({ "name": "avery copy" })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/add",
            Some(json!({ "name": "Owner Copy", "role": "owner" })),
            Some(&server.tokens.emma),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, changed) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({
                "id": avery_copy,
                "name": "Ari",
                "role": "viewer",
                "color": 120
            })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(changed["person"]["name"], "Ari");
    assert_eq!(changed["person"]["role"], "viewer");
    let (status, _) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({ "id": "p-zzzzzzzz", "role": "viewer" })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = server
        .call(
            "POST",
            "/api/people/me",
            Some(json!({ "name": "Eric" })),
            Some(&server.tokens.guest),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/me",
            Some(json!({ "name": "Guest two" })),
            Some(&server.tokens.guest),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, invited) = server
        .call(
            "POST",
            "/api/people/add",
            Some(json!({ "name": "  Joined  ", "invite": true, "hours": 2 })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let joined_id = invited["person"]["id"].as_str().unwrap().to_string();
    let joined_code = invited["invite"]["code"].as_str().unwrap().to_string();
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/join",
            Some(json!({
                "code": "cnv_aaaaaaaaaaaaaaaaaaaaaaaa",
                "label": "wrong"
            })),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, joined) = server
        .call(
            "POST",
            "/api/auth/join",
            Some(json!({ "code": joined_code, "label": "joined device" })),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(joined["person"], "Joined");
    let joined_token = joined["token"].as_str().unwrap();
    let (status, joined_info) = server
        .call("GET", "/api/people", None, Some(joined_token))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(joined_info["invites"], json!([]));
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/join",
            Some(json!({ "code": joined_code, "label": "again" })),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = server
        .call(
            "POST",
            "/api/people/invite",
            Some(json!({ "id": "owner" })),
            Some(&server.tokens.emma),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, off_invite) = server
        .call(
            "POST",
            "/api/people/invite",
            Some(json!({ "id": AVERY })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let off_code = off_invite["code"].as_str().unwrap().to_string();
    let (status, _) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({ "id": AVERY, "off": true })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/join",
            Some(json!({ "code": off_code, "label": "off device" })),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({ "id": AVERY, "off": false })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/join",
            Some(json!({ "code": off_code, "label": "back device" })),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, team) = server
        .call(
            "POST",
            "/api/people/team",
            Some(json!({ "name": "Edge team", "folders": ["/srv/edge"] })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let team_id = team["team"]["id"].as_str().unwrap().to_string();
    let (status, _) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({ "id": joined_id, "teams": ["t-zzzzzzzz"] })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({ "id": joined_id, "teams": [team_id.clone()] })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/team/remove",
            Some(json!({ "id": team_id.clone() })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let persisted = server.persisted();
    let joined = persisted["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|person| person["id"] == joined_id)
        .unwrap();
    assert_eq!(joined["teams"], json!([]));

    let (status, _) = server
        .call(
            "POST",
            "/api/people/remove",
            Some(json!({ "id": joined_id })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        server.persisted()["people"]
            .as_array()
            .unwrap()
            .iter()
            .all(|person| person["id"] != joined_id)
    );

    server.state.result.write().await.repos.push(Repo {
        id: "repo-activity".into(),
        name: "Activity repo".into(),
        ..Repo::default()
    });
    let (status, _) = server
        .call(
            "POST",
            "/api/people/add",
            Some(json!({ "name": "Named write", "repo": "repo-activity" })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, activity) = server
        .call(
            "GET",
            "/api/people/activity?limit=200",
            None,
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let named_lines: Vec<&Value> = activity["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|line| line["what"] == "added a person" && line["repoId"] == "repo-activity")
        .collect();
    assert_eq!(named_lines.len(), 1);
    let named = named_lines[0];
    assert_eq!(named["repo"], "Activity repo");
    server.assert_byte_stable();
}

#[tokio::test]
async fn server_join_redeems_once_even_when_requests_race() {
    let server = Server::new().await;
    let (status, invite) = server
        .call(
            "POST",
            "/api/people/invite",
            Some(json!({ "id": GUEST })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let code = invite["code"].as_str().unwrap().to_string();
    let results = join_all((0..8).map(|_| {
        let code = code.clone();
        let server = &server;
        async move {
            server
                .call(
                    "POST",
                    "/api/auth/join",
                    Some(json!({ "code": code, "label": "Guest laptop" })),
                    None,
                )
                .await
        }
    }))
    .await;
    assert_eq!(
        results
            .iter()
            .filter(|(status, _)| *status == StatusCode::OK)
            .count(),
        1
    );
    assert_eq!(
        results
            .iter()
            .filter(|(status, _)| *status == StatusCode::FORBIDDEN)
            .count(),
        7
    );
    let file = server.persisted();
    assert!(file["invites"].as_array().unwrap().is_empty());
    server.assert_byte_stable();
}

#[tokio::test]
async fn server_people_presence_keeps_places_for_the_right_browser() {
    let server = Server::new().await;
    let avery = Caller {
        id: "caller-avery".into(),
        kind: CallerKind::Page,
        label: "Avery".into(),
        created: 1,
        used: 1,
        term: None,
        run: None,
        user: Some(AVERY.into()),
    };
    let owner_browser = json!({
        "id": "aaaaaaaaaaaaaaaa",
        "name": "owner browser",
        "platform": "mac",
        "person": "owner"
    });
    let avery_browser = json!({
        "id": "bbbbbbbbbbbbbbbb",
        "name": "avery browser",
        "platform": "mac",
        "person": AVERY
    });
    let devices = vec![owner_browser.clone(), avery_browser.clone()];

    let said = server.state.people.at(
        Some(&avery),
        &json!({ "client": "bbbbbbbbbbbbbbbb", "repos": ["rio", "clms", "rio"] }),
        &devices,
        1.0,
    );
    assert_eq!(said.status, 200);
    assert!(said.publish);
    let here = server.state.people.here(&devices, 1.0);
    assert_eq!(here["people"][2]["devices"][0]["id"], "bbbbbbbbbbbbbbbb");
    assert_eq!(here["people"][2]["at"], json!(["rio", "clms"]));

    // A browser belonging to someone else cannot be placed by Avery.
    let before = server.state.people.here(&devices, 2.0);
    let wrong_browser = server.state.people.at(
        Some(&avery),
        &json!({ "client": "aaaaaaaaaaaaaaaa", "repos": ["secret"] }),
        &devices,
        2.0,
    );
    assert_eq!(wrong_browser.status, 200);
    assert!(!wrong_browser.publish);
    assert_eq!(server.state.people.here(&devices, 2.0), before);

    // Repeating a place is a no-op, while saying it before the stream opens
    // makes it visible once the matching browser appears.
    let repeated = server.state.people.at(
        Some(&avery),
        &json!({ "client": "bbbbbbbbbbbbbbbb", "repos": ["rio", "clms"] }),
        &devices,
        3.0,
    );
    assert_eq!(repeated.status, 200);
    assert!(!repeated.publish);
    let before_stream = server.state.people.at(
        Some(&avery),
        &json!({ "client": "cccccccccccccccc", "repos": ["later"] }),
        &[],
        4.0,
    );
    assert_eq!(before_stream.status, 200);
    assert!(!before_stream.publish);
    let late_browser = json!({
        "id": "cccccccccccccccc",
        "name": "late browser",
        "platform": "mac",
        "person": AVERY
    });
    let with_late_browser = server
        .state
        .people
        .here(std::slice::from_ref(&late_browser), 4.0);
    assert_eq!(with_late_browser["people"][2]["at"], json!(["later"]));

    // Once the browser list closes, old places expire instead of leaking into
    // a later people event.
    server.state.people.saw_devices(&[], 40_005.0);
    let after_close = server.state.people.here(&[], 40_005.0);
    assert_eq!(after_close["people"][0]["at"], json!([]));
    assert_eq!(after_close["people"][2]["at"], json!([]));
}

#[tokio::test]
async fn server_people_activity_skips_broken_lines_and_empty_logs() {
    let server = Server::new().await;
    let (status, empty) = server
        .call(
            "GET",
            "/api/people/activity?limit=10",
            None,
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty["lines"], json!([]));

    std::fs::write(
        server.activity_path(),
        concat!(
            "not json\n",
            "{\"at\":5,\"person\":\"owner\",\"kind\":\"page\",\"what\":\"pushed\"}\n",
            "{\"at\":\"x\"}\n"
        ),
    )
    .unwrap();
    let (status, activity) = server
        .call(
            "GET",
            "/api/people/activity?limit=10",
            None,
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        activity["lines"],
        json!([{
            "at": 5,
            "person": "owner",
            "kind": "page",
            "what": "pushed"
        }])
    );
}

#[tokio::test]
async fn server_people_reloads_external_writes_and_keeps_last_valid_roster() {
    let server = Server::new().await;
    let (status, _) = server
        .call("GET", "/api/people", None, Some(&server.tokens.owner))
        .await;
    assert_eq!(status, StatusCode::OK);

    let mut external = server.persisted();
    external["people"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|person| person["id"] == AVERY)
        .unwrap()["role"] = json!("viewer");
    server.write_roster(&external, 10);
    let (status, changed) = server
        .call("GET", "/api/people", None, Some(&server.tokens.owner))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(changed["people"][2]["role"], "viewer");

    // A later malformed writer must not turn a known roster into owner-only.
    std::fs::write(server.people_path(), "{ not json").unwrap();
    std::fs::File::open(server.people_path())
        .unwrap()
        .set_modified(SystemTime::now() + Duration::from_secs(20))
        .unwrap();
    let (status, kept) = server
        .call("GET", "/api/people", None, Some(&server.tokens.owner))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(kept["people"][2]["role"], "viewer");

    // A mutation after an external valid write starts from that disk state,
    // rather than the pre-edit copy held by this People instance.
    external["people"].as_array_mut().unwrap().push(json!({
        "id": "p-diskdisk",
        "name": "Disk peer",
        "role": "member",
        "teams": [],
        "created": 2
    }));
    server.write_roster(&external, 30);
    let (status, _) = server
        .call(
            "POST",
            "/api/people/add",
            Some(json!({ "name": "Local peer" })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let people = server.persisted()["people"].as_array().unwrap().clone();
    assert!(people.iter().any(|person| person["name"] == "Disk peer"));
    assert!(people.iter().any(|person| person["name"] == "Local peer"));
    server.assert_byte_stable();
}

#[tokio::test]
async fn server_people_hashes_invites_expires_them_and_renames_owner() {
    let server = Server::new().await;
    let (status, renamed) = server
        .call(
            "POST",
            "/api/people/me",
            Some(json!({ "name": "Eric renamed" })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(renamed["person"]["name"], "Eric renamed");
    let (status, people) = server
        .call("GET", "/api/people", None, Some(&server.tokens.owner))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(people["people"][0]["name"], "Eric renamed");

    let (status, invite) = server
        .call(
            "POST",
            "/api/people/invite",
            Some(json!({ "id": AVERY })),
            Some(&server.tokens.owner),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let code = invite["code"].as_str().unwrap();
    let raw = std::fs::read_to_string(server.people_path()).unwrap();
    assert!(!raw.contains(code));
    let persisted_invite = server.persisted()["invites"][0].clone();
    assert_eq!(
        persisted_invite["hash"],
        canopy_core::people::invite_hash(code)
    );
    assert_eq!(persisted_invite["hash"].as_str().unwrap().len(), 64);

    let expired_code = "cnv_abcdefghijklmnopqrstuvwx";
    let mut expired = server.persisted();
    expired["invites"] = json!([{
        "hash": canopy_core::people::invite_hash(expired_code),
        "person": AVERY,
        "created": 1,
        "expires": 1,
        "by": "owner"
    }]);
    server.write_roster(&expired, 40);
    let (status, error) = server
        .call(
            "POST",
            "/api/auth/join",
            Some(json!({ "code": expired_code, "label": "expired device" })),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        error["error"],
        "that invite is not one: it was used, has expired, or was typed wrong"
    );
}

#[tokio::test]
async fn a_viewers_page_has_push_of_its_own_until_they_are_turned_off() {
    let server = Server::new().await;
    server.state.push.set_app(Arc::downgrade(&server.state));
    server.state.push.start().await;
    let (guest, avery, owner) = (
        &server.tokens.guest,
        &server.tokens.avery,
        &server.tokens.owner,
    );
    let at = "/api/push/subscribe?client=0123456789abcdef";
    let body = json!({
        "client": "0123456789abcdef",
        "device": "Guest's phone",
        "subscription": {
            "endpoint": "https://push.example.net/send/1",
            "keys": { "p256dh": "BCVx", "auth": "BTBZ" },
        },
    });
    let (status, made) = server
        .call("POST", "/api/push/subscribe", Some(body), Some(guest))
        .await;
    assert_eq!(
        (status, &made["entry"]["person"]),
        (StatusCode::OK, &json!(GUEST))
    );

    let key = "/api/push/key?client=0123456789abcdef";
    let (_, seen) = server.call("GET", key, None, Some(guest)).await;
    assert_eq!(seen["mine"]["device"], "Guest's phone");
    let (_, seen) = server.call("GET", key, None, Some(avery)).await;
    assert_eq!(seen["mine"], Value::Null);
    let (status, gone) = server.call("DELETE", at, None, Some(avery)).await;
    assert_eq!((status, &gone["removed"]), (StatusCode::OK, &json!(false)));
    let (status, _) = server
        .call("POST", "/api/push/test", None, Some(guest))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (_, list) = server.call("GET", "/api/push", None, Some(owner)).await;
    assert_eq!(list["entries"][0]["name"], "Guest");
    let (status, _) = server
        .call(
            "POST",
            "/api/people/set",
            Some(json!({ "id": GUEST, "off": true })),
            Some(owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, list) = server.call("GET", "/api/push", None, Some(owner)).await;
    assert_eq!(list["entries"], json!([]));
}

#[tokio::test]
async fn an_invite_names_the_public_origin_its_link_is_built_on_or_null() {
    for (set, told) in [
        (
            Some("https://canopy.example"),
            json!("https://canopy.example"),
        ),
        (None, Value::Null),
        // the origin gate admits neither, so no link is built on one
        (Some("https://canopy.example/"), Value::Null),
        (Some("http://canopy.example"), Value::Null),
    ] {
        let server = Server::at(set).await;
        let owner = Some(server.tokens.owner.as_str());
        let add = json!({ "name": "Rae", "role": "viewer", "invite": true });
        let (status, added) = server
            .call("POST", "/api/people/add", Some(add), owner)
            .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(added["invite"].get("public"), Some(&told), "{set:?}");
        let (status, invited) = server
            .call(
                "POST",
                "/api/people/invite",
                Some(json!({ "id": AVERY })),
                owner,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(invited.get("public"), Some(&told), "{set:?}");
    }
}
