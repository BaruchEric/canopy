//! The incubator's routes on a real server (`src/server/incubator.test.ts`),
//! with autostart off so no agent runs: intake (text, a voice memo, a
//! markdown file sent the way a browser often sends one, refusals), the
//! seed landing in the scan, answers, stop, resume and dismiss, the events,
//! clarify kept out of every repo's list, and a second server on the same
//! config dir, which lists but takes nothing in.
//!
//! The TypeScript file starts one server for all its tests. A Rust test has
//! a runtime of its own, so each test here starts its own server on its own
//! scratch folder, and makes for itself what an earlier test left behind
//! there. The speech model is a listener on 127.0.0.1 that answers every
//! clip with "count the quarters".
//!
//! `the Vercel and Firebase tokens leave canopy's env once the server has
//! read them` is in `keeper_tests.rs`, beside the code that reads them.

use super::*;
use crate::keeper::testkit::{
    Form, Opts, Reply, Served, delete, get, hello_runner, listen, post_form, post_json, run,
    scratch, send, serve, until,
};
use canopy_core::stagewire::{Fenced, StageFrame};
use canopy_core::types::Repo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A server for one test: a launch root holding the repo `app`, a config
/// folder of its own, autostart off and no stage runner.
struct World {
    _dir: tempfile::TempDir,
    root: String,
    config: String,
    s: Served,
}

/// A speech model that hears `words` in every clip; its origin.
async fn speech_model(words: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let origin = format!("http://{}", listener.local_addr().expect("its address"));
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                // the request whole: its head, then the body its length names
                let (mut buf, mut chunk) = (Vec::new(), [0u8; 8192]);
                loop {
                    let n = s.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let Some(split) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                        continue;
                    };
                    let head = String::from_utf8_lossy(&buf[..split]).to_ascii_lowercase();
                    let length = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if buf.len() >= split + 4 + length {
                        break;
                    }
                }
                let body = json!({ "text": words }).to_string();
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(answer.as_bytes()).await;
            });
        }
    });
    origin
}

async fn world() -> World {
    let (dir, root, config) = scratch();
    std::fs::create_dir_all(format!("{root}/app")).expect("the repo's folder");
    run(&["git", "-C", &format!("{root}/app"), "init", "-q"]).await;
    let s = serve(
        &root,
        &config,
        Opts {
            speech: Some(speech_model("count the quarters").await),
            ..Opts::default()
        },
    )
    .await;
    World {
        _dir: dir,
        root,
        config,
        s,
    }
}

impl World {
    async fn idea(&self, form: Form) -> Reply {
        post_form(&self.s.addr, "/api/incubator", form).await
    }

    /// a project made from words alone; its record
    async fn sprout(&self, text: &str) -> Value {
        let res = self.idea(Form::new().text("text", text)).await;
        assert_eq!(res.status, 201, "{}", res.error());
        res.json()
    }

    async fn detail(&self, id: &str) -> Value {
        get(&self.s.addr, &format!("/api/incubator/one?id={id}"))
            .await
            .json()
    }

    async fn list(&self) -> Vec<Value> {
        get(&self.s.addr, "/api/incubator")
            .await
            .json()
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    async fn post(&self, path: &str, body: Value) -> Reply {
        post_json(&self.s.addr, path, &body).await
    }

    async fn advice_keys(&self) -> Vec<String> {
        keys(&get(&self.s.addr, "/api/incubator/advice").await.json())
    }

    /// `seedList`: three keys on offer, one of them from two projects
    fn seed_list(&self) {
        let entry = |key: &str, n: usize| {
            let from: Vec<Value> = (0..n)
                .map(|i| json!({ "id": format!("sp_{key}{i}"), "title": format!("P{i}"), "at": i }))
                .collect();
            json!({ "key": key, "lesson": format!("Lesson {key}."), "from": from })
        };
        let dir = format!("{}/incubator", self.config);
        std::fs::create_dir_all(&dir).expect("the store");
        let list = json!({ "entries": {
            "keep-me": entry("keep-me", 2),
            "drop-me": entry("drop-me", 1),
            "refuse-me": entry("refuse-me", 1),
        } });
        std::fs::write(format!("{dir}/improvements.json"), list.to_string()).expect("the list");
    }
}

fn keys(offers: &Value) -> Vec<String> {
    offers
        .as_array()
        .into_iter()
        .flatten()
        .map(|o| o["key"].as_str().unwrap_or("").to_string())
        .collect()
}

fn ids(list: &[Value]) -> Vec<String> {
    let mut ids: Vec<String> = list
        .iter()
        .map(|s| s["id"].as_str().unwrap_or("").to_string())
        .collect();
    ids.sort();
    ids
}

// ---------- intake ----------

#[tokio::test]
async fn an_idea_answers_at_once_then_its_seed_is_a_repo_in_the_scan_with_one_commit_by_canopy() {
    let w = world().await;
    let res = w
        .idea(
            Form::new()
                .text("text", "A coin counter for the laundromat")
                .text("url", "https://example.com/coins"),
        )
        .await;
    assert_eq!(res.status, 201);
    let s = res.json();
    assert_eq!(s["status"], "queued");
    assert_eq!(s["repoId"], "_incubator/coin-counter-laundromat");
    let id = s["id"].as_str().expect("an id").to_string();
    until("the seed in the scan", async || {
        get(&w.s.addr, "/api/tree").await.json()["repos"]
            .as_array()
            .is_some_and(|repos| repos.iter().any(|r| r["id"] == s["repoId"]))
    })
    .await;
    until("the sprout prepared", async || {
        w.detail(&id).await["sprout"]["prepared"] == true
    })
    .await;
    let seed = format!("{}/_incubator/coin-counter-laundromat", w.root);
    assert!(std::path::Path::new(&format!("{seed}/.canopy/brief.md")).exists());
    let log = run(&["git", "-C", &seed, "log", "--format=%an%x09%s"]).await;
    assert_eq!(log.trim(), "canopy\tseed: a new project from the incubator");
    let d = w.detail(&id).await;
    assert!(
        d["brief"]
            .as_str()
            .is_some_and(|b| b.contains("# A coin counter for the laundromat")),
        "{d}"
    );
    assert!(
        d["inputsIndex"]
            .as_str()
            .is_some_and(|i| i.contains("- [2] url 002-link.url: not summarized yet")),
        "{d}"
    );
    assert!(ids(&w.list().await).contains(&id));
}

#[tokio::test]
async fn a_voice_memo_with_its_codec_named_comes_in_as_audio_and_gets_its_transcript() {
    let w = world().await;
    let memo = Form::new().file("file", "voice.webm", "audio/webm;codecs=opus", &[1, 2, 3]);
    let res = w.idea(memo).await;
    assert_eq!(res.status, 201, "{}", res.error());
    let s = res.json();
    assert_eq!(s["inputs"][0]["type"], "audio/webm");
    let id = s["id"].as_str().expect("an id").to_string();
    let transcript = async || {
        w.detail(&id).await["sprout"]["inputs"]
            .as_array()
            .and_then(|inputs| inputs.iter().find(|e| e["kind"] == "transcript").cloned())
    };
    until("the transcript", async || transcript().await.is_some()).await;
    // the words stay in the inputs folder, out of the record and the index
    assert_eq!(transcript().await.expect("the transcript")["summary"], "");
}

#[tokio::test]
async fn a_markdown_file_sent_as_octet_stream_is_taken_as_markdown() {
    let w = world().await;
    let md = Form::new().file("file", "notes.md", "application/octet-stream", b"# notes\n");
    let res = w.idea(md).await;
    assert_eq!(res.status, 201, "{}", res.error());
    assert_eq!(res.json()["inputs"][0]["type"], "text/markdown");
}

#[tokio::test]
async fn a_zip_a_json_body_an_empty_form_and_an_oversized_file_are_refused() {
    let w = world().await;
    let zip = Form::new().file("file", "a.zip", "application/zip", &[1]);
    assert_eq!(w.idea(zip).await.status, 415);
    assert_eq!(
        w.post("/api/incubator", json!({ "text": "x" }))
            .await
            .status,
        415
    );
    assert_eq!(w.idea(Form::new().text("text", " ")).await.status, 400);
    let big = vec![0u8; 25 * 1024 * 1024 + 1];
    let big = Form::new().file("file", "big.png", "image/png", &big);
    assert_eq!(w.idea(big).await.status, 413);
}

#[tokio::test]
async fn a_new_sprout_is_broadcast() {
    let w = world().await;
    let heard = listen(&w.s.addr).await;
    w.sprout("a broadcast idea").await;
    let ev = heard
        .first("the new sprout's event", |e| {
            e["type"] == "incubator" && e["sprout"]["title"] == "a broadcast idea"
        })
        .await;
    assert_eq!(ev["type"], "incubator");
    assert_eq!(ev["sprout"]["title"], "a broadcast idea");
}

// ---------- the rest of the routes ----------

#[tokio::test]
async fn an_unknown_or_malformed_id_is_a_404_for_the_detail() {
    let w = world().await;
    let one = async |id: &str| {
        get(&w.s.addr, &format!("/api/incubator/one?id={id}"))
            .await
            .status
    };
    assert_eq!(one("sp_ffffffffffff").await, 404);
    assert_eq!(one("nope").await, 404);
}

#[tokio::test]
async fn answers_need_open_questions_an_unknown_id_is_a_404() {
    let w = world().await;
    let s = w.sprout("answers idea").await;
    let mine = format!(
        "/api/incubator/answer?id={}",
        s["id"].as_str().unwrap_or("")
    );
    assert_eq!(w.post(&mine, json!({ "skip": true })).await.status, 409);
    let unknown = "/api/incubator/answer?id=sp_ffffffffffff";
    assert_eq!(w.post(unknown, json!({ "answers": {} })).await.status, 404);
    assert_eq!(
        w.post(&mine, json!({ "answers": { "q": 1 } })).await.status,
        400
    );
}

#[tokio::test]
async fn more_input_takes_no_repo() {
    let w = world().await;
    let s = w.sprout("input idea").await;
    let input = format!("/api/incubator/input?id={}", s["id"].as_str().unwrap_or(""));
    let repo = Form::new().text("repo", "https://github.com/a/b");
    assert_eq!(post_form(&w.s.addr, &input, repo).await.status, 400);
    let more = Form::new().text("text", "one more thing");
    let res = post_form(&w.s.addr, &input, more).await;
    assert_eq!(res.status, 200, "{}", res.error());
    let numbers: Vec<Value> = res.json()["inputs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| e["n"].clone())
        .collect();
    assert_eq!(numbers, [json!(1), json!(2)]);
}

#[tokio::test]
async fn a_parked_project_resumes_a_clone_that_failed_is_tried_again() {
    let w = world().await;
    // nothing listens on port 1, so the clone fails at once and the sprout parks
    let res = w
        .idea(
            Form::new()
                .text("text", "resume idea")
                .text("repo", "https://127.0.0.1:1/canopy-test/nothing.git"),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.error());
    let id = res.json()["id"].as_str().expect("an id").to_string();
    // a text-only sprout stays queued with autostart off, so it is surely not parked
    let queued = w.sprout("queued idea").await;
    let resume = |id: &str| format!("/api/incubator/resume?id={id}");
    let retry = json!({ "choice": "retry" });
    assert_eq!(
        w.post(&resume(queued["id"].as_str().unwrap_or("")), retry.clone())
            .await
            .status,
        409
    );
    let parked = async || w.detail(&id).await["sprout"]["status"] == "parked";
    until("the sprout parked", parked).await;
    let why = w.detail(&id).await["sprout"]["parked"].clone();
    assert!(
        why.as_str()
            .is_some_and(|p| p.starts_with("could not make the seed: git clone failed")),
        "{why}"
    );
    let resumed = w.post(&resume(&id), retry).await;
    assert_eq!(resumed.status, 200, "{}", resumed.error());
    let back = resumed.json();
    assert_eq!(back["status"], "queued");
    assert!(back.get("parked").is_none(), "{back}");
    // and it parks again on the same clone, which settles its work before the test ends
    until("the sprout parked again", parked).await;
}

#[tokio::test]
async fn stop_then_dismiss_which_keeps_the_inputs_under_dismissed() {
    let w = world().await;
    let s = w.sprout("stop idea").await;
    let id = s["id"].as_str().expect("an id").to_string();
    let mine = format!("/api/incubator?id={id}");
    assert_eq!(delete(&w.s.addr, &mine).await.status, 409);
    let resume = format!("/api/incubator/resume?id={id}");
    assert_eq!(
        w.post(&resume, json!({ "choice": "sideways" }))
            .await
            .status,
        400
    );
    // a hand-off answer needs a yes or no and the head it is for, and a project with one waiting
    let handoff = format!("/api/incubator/handoff?id={id}");
    for (body, status) in [
        (json!({ "approve": "yes", "head": "h" }), 400),
        (json!({ "approve": true }), 400),
        (json!({ "approve": true, "head": "h" }), 409),
    ] {
        assert_eq!(
            w.post(&handoff, body.clone()).await.status,
            status,
            "{body}"
        );
    }
    let stopped = w
        .post(&format!("/api/incubator/stop?id={id}"), json!({}))
        .await
        .json();
    assert_eq!(stopped["status"], "stopped");
    let heard = listen(&w.s.addr).await;
    delete(&w.s.addr, &mine).await;
    let ev = heard
        .first("the sprout gone", |e| {
            e["type"] == "incubator-gone" && e["id"] == id.as_str()
        })
        .await;
    assert_eq!(ev["id"], id.as_str());
    let kept = format!("{}/incubator/.dismissed/{id}", w.config);
    assert!(std::path::Path::new(&kept).exists());
    assert!(!ids(&w.list().await).contains(&id));
}

#[tokio::test]
async fn clarify_is_in_no_repo_s_list_of_workflows() {
    let w = world().await;
    let list = get(&w.s.addr, "/api/repos/workflows?id=app").await.json();
    let names: Vec<String> = list
        .as_array()
        .expect("the workflows")
        .iter()
        .map(|e| {
            let name = if e["ok"] == true {
                &e["workflow"]["name"]
            } else {
                &e["name"]
            };
            name.as_str().unwrap_or("").to_string()
        })
        .collect();
    assert!(!names.is_empty());
    assert!(!names.iter().any(|n| n == "clarify"), "{names:?}");
}

#[tokio::test]
async fn the_flow_route_and_the_fleet_route_refuse_clarify() {
    let w = world().await;
    let flow = w
        .post(
            "/api/repos/flow?id=app",
            json!({ "workflow": "clarify", "note": "x" }),
        )
        .await;
    assert_eq!(flow.status, 400);
    assert_eq!(flow.error(), "clarify runs only inside the incubator");
    let fleet = w
        .post(
            "/api/fleet",
            json!({ "workflow": "clarify", "ids": ["app"], "note": "x" }),
        )
        .await;
    assert_eq!(fleet.status, 400);
    assert_eq!(fleet.error(), "clarify runs only inside the incubator");
}

// ---------- a server without the flows lock ----------

#[tokio::test]
async fn lists_what_the_owner_keeps_and_takes_nothing_in() {
    let w = world().await;
    // what the TypeScript's earlier tests left the owner holding
    w.sprout("an idea the owner keeps").await;
    w.sprout("and another").await;
    let mine = w.list().await;
    assert!(!mine.is_empty());
    // the first server holds the lock, so this one, on the same config dir and root, does not
    let second = serve(&w.root, &w.config, Opts::default()).await;
    let at = second.addr.as_str();
    let listed = get(at, "/api/incubator").await.json();
    assert_eq!(ids(listed.as_array().expect("the list")), ids(&mine));
    let one = mine[0]["id"].as_str().expect("an id");
    let d = get(at, &format!("/api/incubator/one?id={one}"))
        .await
        .json();
    assert_eq!(d["sprout"]["id"], one);
    let refused = post_form(at, "/api/incubator", Form::new().text("text", "not here")).await;
    assert_eq!(refused.status, 503);
    // the first server is this same process, holding the lock
    let elsewhere = format!(
        "this canopy is not keeping the incubator right now: canopy pid {} keeps it for this config folder",
        std::process::id()
    );
    assert_eq!(refused.error(), elsewhere);
    let more = Form::new().text("text", "more");
    assert_eq!(
        post_form(at, &format!("/api/incubator/input?id={one}"), more)
            .await
            .status,
        503
    );
    let stop = format!("/api/incubator/stop?id={one}");
    assert_eq!(send(at, "POST", &stop, None, b"").await.status, 503);
    // its stages answer says it keeps no incubator, and which canopy does, beside the fields it always had
    let st = get(at, "/api/incubator/stages").await.json();
    assert_eq!(st["notKeeping"], elsewhere.as_str());
    assert!(st["isolated"].is_boolean());
    assert!(["runner", "unisolated", "off"].contains(&st["mode"].as_str().unwrap_or("")));
    assert!(st.get("waiting").is_some());
    // the one that keeps it says so by saying nothing
    let owner = get(&w.s.addr, "/api/incubator/stages").await.json();
    assert_eq!(owner["notKeeping"], Value::Null);
    second.stop().await;
}

// ---------- intake limits ----------

#[tokio::test]
async fn more_than_50_links_or_50_files_is_refused() {
    let w = world().await;
    let mut links = Form::new();
    for i in 0..51 {
        let name = if i % 2 == 1 { "url" } else { "urls[]" };
        links = links.text(name, &format!("https://example.com/{i}"));
    }
    let r1 = w.idea(links).await;
    assert_eq!(r1.status, 400);
    assert_eq!(r1.error(), "at most 50 links at a time");
    let mut files = Form::new();
    for i in 0..51 {
        let name = if i % 2 == 1 { "file" } else { "files[]" };
        files = files.file(name, &format!("n{i}.txt"), "text/plain", b"x");
    }
    let r2 = w.idea(files).await;
    assert_eq!(r2.status, 400);
    assert_eq!(r2.error(), "at most 50 files at a time");
}

#[tokio::test]
async fn a_long_file_name_is_cut_to_200_characters_with_its_extension_kept() {
    let w = world().await;
    let name = format!("{}.md", "n".repeat(300));
    let res = w
        .idea(Form::new().file("file", &name, "", b"# notes\n"))
        .await;
    assert_eq!(res.status, 201, "{}", res.error());
    let s = res.json();
    assert_eq!(s["inputs"][0]["label"], format!("{}.md", "n".repeat(197)));
    assert_eq!(s["inputs"][0]["type"], "text/markdown");
    assert_eq!(crate::intake::clip_label("short.md"), "short.md");
    assert_eq!(
        crate::intake::clip_label(&"x".repeat(250))
            .encode_utf16()
            .count(),
        200
    );
}

// ---------- who keeps the incubator ----------
// `each refusal says why, in words that hold for it` is in `incubator.rs`.

#[test]
fn a_flow_on_a_seed_is_the_sprout_s_to_speak_for_owned_yet_or_not() {
    let none = |_: &str| false;
    assert!(sprout_flow("f1", "_incubator/coins", none));
    assert!(!sprout_flow("f2", "app", none));
    assert!(sprout_flow("f3", "app", |id: &str| id == "f3"));
    assert!(!sprout_flow("f4", "src:_incubator/x", none));
}

// ---------- whether a coordinator's project card may start here ----------
//
// The TypeScript asks `IncubatorHub.takesProjects()` of a hub over an
// incubator that makes nothing. The coordinator's project card, which is
// its caller there, is not in this port, so these ask `takes_projects`,
// the one function the route for a new project refuses by, of a real
// server's own state: whether it keeps the incubator, where its stages run
// and whether its queue starts anything.

/// what `takes_projects` says of a server as it stands
async fn takes(s: &Served) -> Option<String> {
    let keeping = s.state.incubator.read().await.clone();
    let mode = s.state.stages.stages_now(None, None)["mode"].clone();
    takes_projects(
        &keeping,
        mode.as_str().unwrap_or(""),
        s.state.inc_keeper.inc.starts(),
    )
}

/// a server on a scratch folder with no repo in it
async fn bare(opts: Opts) -> (tempfile::TempDir, Served) {
    let (dir, root, config) = scratch();
    let s = serve(&root, &config, opts).await;
    (dir, s)
}

const STARTING: &str = "this canopy is not keeping the incubator right now: it is still taking its projects back; try again in a moment";

#[tokio::test]
async fn the_owner_takes_one_with_its_queue_held_even_with_stages_off() {
    let (_dir, s) = bare(Opts::default()).await;
    assert_eq!(s.state.stages.stages_now(None, None)["mode"], "off");
    assert_eq!(takes(&s).await, None);
    // and the route for a new project takes it
    let idea = Form::new().text("text", "held, and taken");
    assert_eq!(post_form(&s.addr, "/api/incubator", idea).await.status, 201);
}

#[tokio::test]
async fn the_owner_with_stages_off_and_its_queue_live_refuses_with_no_stages_with_stages_on_it_takes_one()
 {
    let live = || Opts {
        autostart: true,
        ..Opts::default()
    };
    let (_off_dir, off) = bare(live()).await;
    assert_eq!(takes(&off).await.as_deref(), Some(NO_STAGES));
    let refused = post_form(
        &off.addr,
        "/api/incubator",
        Form::new().text("text", "nowhere to start"),
    )
    .await;
    assert_eq!((refused.status, refused.error().as_str()), (409, NO_STAGES));
    // a stage runner named, answering or not, is stages on
    let (dir, root, config) = scratch();
    let on = serve(
        &root,
        &config,
        Opts {
            socket: Some(format!("{}/none.sock", dir.path().display())),
            ..live()
        },
    )
    .await;
    assert_eq!(on.state.stages.stages_now(None, None)["mode"], "runner");
    assert_eq!(takes(&on).await, None);
}

#[tokio::test]
async fn the_stages_route_says_whether_this_server_keeps_the_incubator_starting_elsewhere_and_once_it_does()
 {
    // a runner that answers behind its fence, as the TypeScript's stand-in says of its stages
    let (dir, root, config) = scratch();
    let socket = format!(
        "{}/s.sock",
        std::fs::canonicalize(dir.path()).unwrap().display()
    );
    let runner = hello_runner(
        &socket,
        StageFrame::Hello {
            harnesses: vec!["claude".into()],
            fenced: Fenced::True,
            reason: None,
            claude: None,
            probe: None,
        },
    );
    let s = serve(
        &root,
        &config,
        Opts {
            autostart: true,
            socket: Some(socket),
            keep: false,
            ..Opts::default()
        },
    )
    .await;
    let ask = async || get(&s.addr, "/api/incubator/stages").await.json();
    let said = |not_keeping: Value| json!({ "isolated": true, "mode": "runner", "waiting": null, "unfenced": null, "login": null, "notKeeping": not_keeping });
    assert_eq!(ask().await, said(json!(STARTING)));
    *s.state.incubator.write().await = Keeping::ReadOnly { holder: 42 };
    let elsewhere = "this canopy is not keeping the incubator right now: canopy pid 42 keeps it for this config folder";
    assert_eq!(ask().await["notKeeping"], elsewhere);
    assert_eq!(
        s.state.incubator.read().await.why().as_deref(),
        Some(elsewhere)
    );
    // an owner: a server of its own that takes the flows lock
    let (_owner_dir, owner_root, owner_config) = scratch();
    let owner_socket = format!("{owner_config}/s.sock");
    let owner_runner = hello_runner(
        &owner_socket,
        StageFrame::Hello {
            harnesses: vec!["claude".into()],
            fenced: Fenced::True,
            reason: None,
            claude: None,
            probe: None,
        },
    );
    let owner = serve(
        &owner_root,
        &owner_config,
        Opts {
            autostart: true,
            socket: Some(owner_socket),
            ..Opts::default()
        },
    )
    .await;
    assert_eq!(
        get(&owner.addr, "/api/incubator/stages").await.json(),
        said(Value::Null)
    );
    assert_eq!(owner.state.incubator.read().await.why(), None);
    runner.abort();
    owner_runner.abort();
}

#[tokio::test]
async fn a_server_that_does_not_keep_the_incubator_refuses_in_notkeeping_s_words_starting_or_after()
{
    let (_dir, s) = bare(Opts {
        keep: false,
        ..Opts::default()
    })
    .await;
    assert_eq!(takes(&s).await.as_deref(), Some(STARTING));
    *s.state.incubator.write().await = Keeping::ReadOnly { holder: 0 };
    assert_eq!(
        takes(&s).await.as_deref(),
        Some(
            "this canopy is not keeping the incubator right now: it could not lock the flows folder"
        )
    );
    *s.state.incubator.write().await = Keeping::ReadOnly { holder: 42 };
    assert_eq!(
        takes(&s).await.as_deref(),
        Some(
            "this canopy is not keeping the incubator right now: canopy pid 42 keeps it for this config folder"
        )
    );
}

// ---------- retro advice ----------

#[tokio::test]
async fn the_keys_on_offer_most_repeated_first() {
    let w = world().await;
    w.seed_list();
    let offers = get(&w.s.addr, "/api/incubator/advice").await.json();
    let counted: Vec<Value> = offers
        .as_array()
        .expect("the offers")
        .iter()
        .map(|o| json!([o["key"], o["count"]]))
        .collect();
    assert_eq!(
        counted,
        [
            json!(["keep-me", 2]),
            json!(["drop-me", 1]),
            json!(["refuse-me", 1])
        ]
    );
}

#[tokio::test]
async fn dismissing_takes_a_key_off_offer_and_tells_the_page_accepting_answers_what_it_opened() {
    let w = world().await;
    w.seed_list();
    let heard = listen(&w.s.addr).await;
    let advice = "/api/incubator/advice";
    w.post(advice, json!({ "key": "drop-me", "accept": false }))
        .await;
    let ev = heard
        .first("the advice event", |e| e["type"] == "advice")
        .await;
    assert_eq!(keys(&ev["advice"]), ["keep-me", "refuse-me"]);
    let repo_path = format!("{}/app", w.root);
    std::fs::write(
        format!("{}/config.json", w.config),
        json!({"agents": {repo_path: {"harness": "claude", "yolo": true, "extra": "--verbose"}}})
            .to_string(),
    )
    .unwrap();
    let homepage = w.s.state.about["homepage"].as_str().unwrap().to_owned();
    w.s.state
        .result
        .write()
        .await
        .repos
        .iter_mut()
        .find(|r| r.id == "app")
        .unwrap()
        .remotes = Some(vec![homepage]);
    let replies = tokio::join!(
        w.post(advice, json!({ "key": "keep-me", "accept": true })),
        w.post(advice, json!({ "key": "keep-me", "accept": true }))
    );
    let (accepted, retry) = if replies.0.status == 200 {
        replies
    } else {
        (replies.1, replies.0)
    };
    assert_eq!(accepted.status, 200, "{}", accepted.error());
    assert_eq!(retry.status, 404);
    let reply = accepted.json();
    let chat = &reply["accepted"];
    assert_eq!(chat["kind"], "chat");
    assert_eq!(chat["repoId"], "app");
    assert_eq!(chat["runId"], chat["run"]["id"]);
    assert!(chat["draft"].as_str().unwrap().contains("Lesson keep-me."));
    assert_eq!(chat["run"]["action"], "chat");
    assert_eq!(chat["run"]["status"], "idle");
    assert_eq!(chat["run"]["note"], "");
    let ctx =
        w.s.state
            .runs
            .runner
            .ctx(chat["runId"].as_str().unwrap())
            .unwrap();
    assert_eq!(ctx.agent["yolo"], false);
    assert_eq!(ctx.agent["extra"], "");
    assert_eq!(keys(&reply["advice"]), ["refuse-me"]);
}

#[tokio::test]
async fn a_refused_accept_leaves_the_key_on_offer_an_unknown_key_a_decided_one_and_a_bad_body_are_refused()
 {
    let w = world().await;
    w.seed_list();
    let advice = "/api/incubator/advice";
    let refused = w
        .post(advice, json!({ "key": "refuse-me", "accept": true }))
        .await;
    assert_eq!(refused.status, 409);
    assert_eq!(
        refused.error(),
        "canopy's own checkout is not in this backend's scan, so there is no repo to open the chat on"
    );
    assert!(w.advice_keys().await.contains(&"refuse-me".to_string()));
    assert_eq!(
        w.post(advice, json!({ "key": "nope", "accept": true }))
            .await
            .status,
        404
    );
    let drop = json!({ "key": "drop-me", "accept": false });
    w.post(advice, drop.clone()).await;
    assert_eq!(w.post(advice, drop).await.status, 404);
    assert_eq!(
        w.post(advice, json!({ "key": "keep-me" })).await.status,
        400
    );
}

#[tokio::test]
async fn canopy_s_own_repo_is_found_by_its_real_path_else_by_a_remote_naming_its_homepage_never_on_another_host()
 {
    let repo = |id: &str, path: &str, remotes: &[&str], host: Option<&str>| Repo {
        id: id.into(),
        name: id.into(),
        path: path.into(),
        source: "root".into(),
        remotes: Some(remotes.iter().map(|r| r.to_string()).collect()),
        host: host.map(String::from),
        ..Default::default()
    };
    let real = |p: String| async move {
        Ok::<String, String>(if p == "/link/canopy" {
            "/real/canopy".into()
        } else {
            p
        })
    };
    let home = Some("https://github.com/BaruchEric/canopy");
    let by_path = [
        repo("a", "/x", &[], None),
        repo("c", "/real/canopy", &[], None),
    ];
    let found = canopy_repo_of(&by_path, "/link/canopy", home, real).await;
    assert_eq!(found.map(|r| r.id).as_deref(), Some("c"));
    let by_remote = [
        repo("a", "/x", &[], None),
        repo(
            "far",
            "/far",
            &["git@github.com:BaruchEric/canopy.git"],
            Some("mini"),
        ),
        repo(
            "c",
            "/dev/canopy",
            &["https://github.com/baruchEric/canopy.git"],
            None,
        ),
    ];
    let found = canopy_repo_of(&by_remote, "/app", home, real).await;
    assert_eq!(found.map(|r| r.id).as_deref(), Some("c"));
    let none = [repo("a", "/x", &[], None)];
    assert_eq!(canopy_repo_of(&none, "/app", home, real).await, None);
    assert_eq!(canopy_repo_of(&by_remote, "/app", None, real).await, None);
}
