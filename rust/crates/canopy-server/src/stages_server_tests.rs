//! The server and the stage runner (`src/server/stages.test.ts`): a stage
//! starts only through the runner, or here under the unisolated switch, and
//! the incubator says which. A queued sprout waits while the runner is away
//! and starts on its own once it answers. A stage process still alive in a
//! seed after its run ended keeps canopy's git out of the seed, and a
//! flow's end waits for it before it reads the seed's status.
//!
//! The TypeScript starts one server for each `describe`. A Rust test has a
//! runtime of its own, so each test here starts its own server, and its own
//! runner where it needs one, on a scratch folder of its own. The runner is
//! the real one (`startStageRunner`), in a bun process: what the TypeScript
//! hands it as functions, its fence probe and its word on its claude login,
//! are files here that a test rewrites (`keeper_testkit.rs`).

use crate::keeper::testkit::{
    Form, Opts, Play, Reply, RunnerSetup, Served, StageRunner, delete, get, listen, post_form,
    post_json, repo_at, scratch, serve, until, write_fence, write_login,
};
use canopy_core::seedgit::{SEED_BUSY, seed_busy};
use serde_json::{Value, json};

const NO_RUNNER: &str =
    "stages need the stage runner (CANOPY_STAGE_SOCKET), or CANOPY_INCUBATOR_UNISOLATED=1";
const NO_STAGES: &str = "this backend has nowhere to run a stage, so a project started here would never start: start it on a backend whose incubator says stages isolated, or set CANOPY_INCUBATOR_UNISOLATED=1 here and restart canopy";
const AWAY: &str = "the stage runner is not answering";
/// what a stage runner behind a fence probes, which times out
const PROBE: &str = "http://probe.test/";
const HELD: &str = "---\nname: held\nblurb: b\n---\n\n## Do\n\nDo it.\n";
const CHECK_ONLY: &str = "---\nname: checkonly\nblurb: b\n---\n\n## Test\ncheck: true\n";
/// the seed made by hand, as a route names it
const COIN: &str = "_incubator%2Fcoin";

/// A fresh config folder and launch root for one server.
pub(crate) struct World {
    _dir: tempfile::TempDir,
    /// the scratch folder: the socket, and the runner's own files
    pub base: String,
    pub root: String,
    pub config: String,
}

pub(crate) fn fresh() -> World {
    let (dir, root, config) = scratch();
    let base = root.trim_end_matches("/root").to_string();
    std::fs::create_dir_all(format!("{root}/_incubator")).expect("the seeds dir");
    World {
        _dir: dir,
        base,
        root,
        config,
    }
}

impl World {
    pub fn seed(&self, name: &str) -> String {
        format!("{}/_incubator/{name}", self.root)
    }

    /// a seed made by hand: no project need start here to make one
    pub async fn coin(&self) -> String {
        let seed = self.seed("coin");
        repo_at(&seed).await;
        seed
    }

    pub fn workflow(&self, name: &str, text: &str) {
        let dir = format!("{}/workflows", self.config);
        std::fs::create_dir_all(&dir).expect("the workflows folder");
        std::fs::write(format!("{dir}/{name}.md"), text).expect("a workflow");
    }

    pub fn sock(&self) -> String {
        format!("{}/s.sock", self.base)
    }

    /// a runner behind its fence over this root's seeds, with the command
    /// `claude` and `codex` each run
    pub fn runner(&self, claude: &str, codex: &str) -> RunnerSetup {
        RunnerSetup {
            dir: self.base.clone(),
            socket: self.sock(),
            root: format!("{}/_incubator", self.root),
            home: self.base.clone(),
            programs: json!({ "claude": claude, "codex": codex }),
            fence_every: None,
            unwritable: false,
            login_probe: false,
        }
    }

    pub async fn serve(&self, opts: Opts) -> Served {
        serve(&self.root, &self.config, opts).await
    }

    /// a server with its queue live, on this world's stage runner socket,
    /// asking after the runner every `every` ms
    pub async fn through_runner(&self, every: u64) -> Served {
        self.serve(Opts {
            autostart: true,
            socket: Some(self.sock()),
            watch: Some((every, crate::stages::STAGE_GRACE_MS)),
            health: true,
            ..Opts::default()
        })
        .await
    }
}

pub(crate) async fn stages(s: &Served) -> Value {
    get(&s.addr, "/api/incubator/stages").await.json()
}

fn list(v: Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

async fn sprouts(s: &Served) -> Vec<Value> {
    list(get(&s.addr, "/api/incubator").await.json())
}

/// a sprout off the list; Null when it is not there
async fn sprout(s: &Served, id: &str) -> Value {
    let all = sprouts(s).await;
    all.into_iter()
        .find(|x| x["id"] == id)
        .unwrap_or(Value::Null)
}

async fn intake(s: &Served, text: &str) -> Reply {
    post_form(&s.addr, "/api/incubator", Form::new().text("text", text)).await
}

/// a new project's id
async fn idea(s: &Served, text: &str) -> String {
    let res = intake(s, text).await;
    assert_eq!(res.status, 201, "{}", res.error());
    res.json()["id"].as_str().expect("an id").to_string()
}

pub(crate) async fn flows(s: &Served) -> Vec<Value> {
    list(get(&s.addr, "/api/flows").await.json())
}

/// a flow off the list; Null when it is not there
pub(crate) async fn flow_of(s: &Served, id: &str) -> Value {
    let all = flows(s).await;
    all.into_iter()
        .find(|f| f["id"] == id)
        .unwrap_or(Value::Null)
}

/// a flow of `workflow` started on the seed made by hand; its id
async fn flow_on_coin(s: &Served, workflow: &str) -> String {
    let body = json!({ "workflow": workflow, "note": "" });
    let res = post_json(&s.addr, &format!("/api/repos/flow?id={COIN}"), &body).await;
    assert_eq!(res.status, 201, "{}", res.error());
    res.json()["id"].as_str().expect("an id").to_string()
}

pub(crate) async fn runs(s: &Served) -> Vec<Value> {
    list(get(&s.addr, "/api/runs").await.json())
}

/// One check off the health page; Null when it is not there. Once a seed
/// is in the scan the page answers 501, since the fetch and pull request
/// pass would work on the seed and is not in this port. The check is then
/// read off the hub, whose list is all the page sends.
async fn health_of(s: &Served, id: &str) -> Value {
    let page = get(&s.addr, "/api/health").await;
    if page.status == 501 {
        let hub = &s.state.health.get().expect("health's checks").hub;
        let check = hub.get(id).and_then(|c| serde_json::to_value(c).ok());
        return check.unwrap_or(Value::Null);
    }
    let page = page.json();
    let checks = list(page["checks"].clone());
    checks
        .into_iter()
        .find(|c| c["id"] == id)
        .unwrap_or(Value::Null)
}

/// `toMatchObject`: every field of `want` is in `have` with that value
fn like(have: &Value, want: Value) {
    for (key, value) in want.as_object().expect("an object") {
        assert_eq!(&have[key], value, "{key} of {have}");
    }
}

/// what a server says of its stages with nothing waiting and nothing wrong
fn said(isolated: bool, mode: &str) -> Value {
    json!({ "isolated": isolated, "mode": mode, "waiting": null, "unfenced": null, "login": null, "notKeeping": null })
}

// ---------- with no stage runner and no unisolated switch ----------

/// A server with its queue live and nowhere to run a stage, a seed made by
/// hand in its root, and the two workflows the tests start on it.
async fn nowhere() -> (World, Served) {
    let w = fresh();
    w.coin().await;
    w.workflow("held", HELD);
    w.workflow("checkonly", CHECK_ONLY);
    let s = w
        .serve(Opts {
            autostart: true,
            ..Opts::default()
        })
        .await;
    (w, s)
}

#[tokio::test]
async fn stages_are_not_isolated_and_a_new_idea_is_refused_with_why_it_would_wait_here_for_good() {
    let (_w, s) = nowhere().await;
    like(
        &stages(&s).await,
        json!({ "isolated": false, "mode": "off" }),
    );
    let res = intake(&s, "a coin counter").await;
    assert_eq!(res.status, 409);
    assert_eq!(res.error(), NO_STAGES);
    assert!(sprouts(&s).await.is_empty());
    assert!(flows(&s).await.is_empty());
    s.stop().await;
}

#[tokio::test]
async fn a_run_started_on_a_seed_by_hand_is_refused_rather_than_run_here() {
    let (_w, s) = nowhere().await;
    let ask = json!({ "action": "ask", "note": "hi" });
    let res = post_json(&s.addr, &format!("/api/repos/run?id={COIN}"), &ask).await;
    assert_eq!(res.status, 503);
    // no runner is set up here, so the answer names the env, not a runner to wait for
    assert_eq!(res.error(), NO_RUNNER);
    s.stop().await;
}

#[tokio::test]
async fn a_flow_on_a_seed_parks_with_the_env_words_at_a_step_s_start_and_at_a_check_alike() {
    let (_w, s) = nowhere().await;
    for workflow in ["checkonly", "held"] {
        let id = flow_on_coin(&s, workflow).await;
        until(&format!("{workflow} to park"), async || {
            flow_of(&s, &id).await["parkedFor"] == "stage"
        })
        .await;
        assert_eq!(flow_of(&s, &id).await["steps"][0]["reason"], NO_RUNNER);
        post_json(&s.addr, "/api/flows/stop", &json!({ "id": id })).await;
        until(&format!("{workflow} to stop"), async || {
            flow_of(&s, &id).await["status"] == "stopped"
        })
        .await;
    }
    s.stop().await;
}

// ---------- through a stage runner that comes and goes ----------

#[tokio::test]
async fn a_queued_idea_waits_while_the_runner_is_away_and_starts_on_its_own_when_it_answers() {
    let w = fresh();
    let s = w.through_runner(50).await;
    assert_eq!(stages(&s).await, said(false, "runner"));
    let id = idea(&s, "a tip jar").await;
    until("the runner's absence", async || {
        stages(&s).await["waiting"] == AWAY
    })
    .await;
    assert_eq!(sprout(&s, &id).await["status"], "queued");
    let heard = listen(&s.addr).await;
    let runner = StageRunner::start(&w.runner("/usr/bin/true", "/nonexistent/codex")).await;
    until("clarify to start", async || {
        sprout(&s, &id).await["status"] == "clarifying"
    })
    .await;
    assert_eq!(stages(&s).await, said(true, "runner"));
    heard
        .first("the stages event", |e| {
            e["type"] == "stages"
                && e["stages"]["isolated"] == true
                && e["stages"]["waiting"].is_null()
        })
        .await;
    // the runner going away is said too, with nothing queued behind it
    runner.stop().await;
    heard
        .first("the runner's going", |e| {
            e["type"] == "stages" && e["stages"]["isolated"] == false
        })
        .await;
    assert_eq!(stages(&s).await["isolated"], false);
    s.stop().await;
}

// ---------- the leftovers sweep at start ----------

#[tokio::test]
async fn the_canopy_that_keeps_the_incubator_takes_old_leftovers_away_when_it_starts_and_leaves_young_ones()
 {
    let w = fresh();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 3600);
    let making = format!("{}/.canopy-making/tip.sp_aaaaaaaaaaaa", w.root);
    let tmp = format!("{}/_incubator/.shared/.tmp-1-abcdef", w.root);
    let young = format!("{}/_incubator/.shared/.tmp-2-abcdef", w.root);
    for path in [&making, &tmp, &young] {
        std::fs::create_dir_all(path).expect("a leftover");
    }
    for path in [&making, &tmp] {
        let times = std::fs::FileTimes::new()
            .set_accessed(old)
            .set_modified(old);
        let folder = std::fs::File::open(path).expect("the leftover");
        folder.set_times(times).expect("its age");
    }
    let s = w
        .serve(Opts {
            unisolated: true,
            ..Opts::default()
        })
        .await;
    until("the sweep", async || {
        !std::path::Path::new(&making).exists() && !std::path::Path::new(&tmp).exists()
    })
    .await;
    assert!(std::path::Path::new(&young).exists());
    s.stop().await;
}

// ---------- a runner that never answered since canopy started ----------

#[tokio::test]
async fn the_stage_runner_check_goes_down_with_why_once_the_grace_is_up_never_unknown_for_good() {
    let w = fresh();
    // nothing listens on this socket, from the start
    let s = w
        .serve(Opts {
            autostart: true,
            socket: Some(format!("{}/none.sock", w.base)),
            watch: Some((50, 300)),
            health: true,
            ..Opts::default()
        })
        .await;
    until("the check to go down", async || {
        health_of(&s, "canopy:stages").await["state"] == "down"
    })
    .await;
    assert_eq!(
        health_of(&s, "canopy:stages").await["why"],
        "the stage runner has not answered since canopy started: check that the stages container is up (docker compose ps, docker compose logs stages)"
    );
    like(
        &stages(&s).await,
        json!({ "isolated": false, "mode": "runner" }),
    );
    s.stop().await;
}

// ---------- a runner that can start no harness ----------

#[tokio::test]
async fn its_check_is_down_with_why_and_a_project_waits_with_the_same_words_instead_of_starting() {
    const NONE: &str = "the stage runner answers but can start neither claude nor codex: both must be installed on its PATH, outside the stage root, where the stage user cannot change them";
    let w = fresh();
    let runner = StageRunner::start(&w.runner("/nonexistent/claude", "/nonexistent/codex")).await;
    let s = w.through_runner(50).await;
    until("the check to go down", async || {
        health_of(&s, "canopy:stages").await["state"] == "down"
    })
    .await;
    assert_eq!(health_of(&s, "canopy:stages").await["why"], NONE);
    let id = idea(&s, "a jar").await;
    until("the queue to say why it waits", async || {
        stages(&s).await["waiting"] == NONE
    })
    .await;
    assert_eq!(sprout(&s, &id).await["status"], "queued");
    assert!(flows(&s).await.is_empty());
    s.stop().await;
    runner.stop().await;
}

// ---------- a runner that blinks between two beats ----------

/// A runner that answers, a seed of its own for a flow started by hand,
/// and a server whose beats are far apart, so an outage falls between two.
async fn blinking() -> (World, StageRunner, Served) {
    let w = fresh();
    w.coin().await;
    w.workflow("held", HELD);
    let runner = StageRunner::start(&w.runner("/usr/bin/true", "/nonexistent/codex")).await;
    let s = w.through_runner(4000).await;
    until("the runner", async || stages(&s).await["isolated"] == true).await;
    (w, runner, s)
}

#[tokio::test]
async fn a_hello_a_run_made_while_the_runner_was_away_holds_the_queue_and_the_next_beat_that_finds_it_back_starts_it()
 {
    let (w, runner, s) = blinking().await;
    runner.stop().await;
    // a run's or a check's hello finds it gone, between two beats
    let client = s.state.stages.client().expect("the stage client");
    assert_eq!(client.hello(None).await, None);
    let id = idea(&s, "a tally").await;
    until("the hold", async || stages(&s).await["waiting"] == AWAY).await;
    assert_eq!(sprout(&s, &id).await["status"], "queued");
    let runner = StageRunner::start(&w.runner("/usr/bin/true", "/nonexistent/codex")).await;
    until("clarify to start", async || {
        sprout(&s, &id).await["status"] == "clarifying"
    })
    .await;
    assert_eq!(stages(&s).await["waiting"], Value::Null);
    s.stop().await;
    runner.stop().await;
}

#[tokio::test]
async fn a_flow_parked_for_the_runner_runs_its_step_again_on_the_next_good_hello_on_its_own() {
    let (w, runner, s) = blinking().await;
    runner.stop().await;
    let client = s.state.stages.client().expect("the stage client");
    assert_eq!(client.hello(None).await, None);
    let id = flow_on_coin(&s, "held").await;
    until("the park", async || {
        flow_of(&s, &id).await["parkedFor"] == "stage"
    })
    .await;
    assert_eq!(flow_of(&s, &id).await["status"], "gated");
    let runner = StageRunner::start(&w.runner("/usr/bin/true", "/nonexistent/codex")).await;
    until("the step to run again", async || {
        flow_of(&s, &id).await["steps"][0]["status"] == "running"
    })
    .await;
    assert!(flow_of(&s, &id).await.get("parkedFor").is_none());
    s.stop().await;
    runner.stop().await;
}

// ---------- a runner whose fence is not confirmed ----------

#[tokio::test]
async fn an_answering_runner_whose_probe_gets_through_is_unfenced_the_queue_holds_and_a_flow_parks_then_both_go_once_it_is_fenced()
 {
    let down = format!("the fence is down: {PROBE} answered");
    let w = fresh();
    w.coin().await;
    w.workflow("held", HELD);
    // the runner's probe target answers while the fence is down
    write_fence(&w.base, "open");
    let runner = StageRunner::start(&RunnerSetup {
        fence_every: Some(50),
        ..w.runner("/usr/bin/true", "/nonexistent/codex")
    })
    .await;
    let s = w.through_runner(50).await;
    until("the runner's word on its fence", async || {
        stages(&s).await["unfenced"] == down.as_str()
    })
    .await;
    like(
        &stages(&s).await,
        json!({ "isolated": false, "mode": "runner", "unfenced": down }),
    );
    let id = idea(&s, "a jar").await;
    until("the hold", async || {
        stages(&s).await["waiting"] == down.as_str()
    })
    .await;
    assert_eq!(sprout(&s, &id).await["status"], "queued");
    // a flow on a seed meets the fence at its step's start and waits for it
    let flow = flow_on_coin(&s, "held").await;
    until("the park", async || {
        flow_of(&s, &flow).await["parkedFor"] == "stage"
    })
    .await;
    assert_eq!(
        flow_of(&s, &flow).await["steps"][0]["reason"],
        down.as_str()
    );
    // Good hellos that still say unfenced leave it parked. The TypeScript
    // sleeps 300 ms, six of the server's beats; these are three hellos
    // more, asked for here, each of which the flows hear.
    let client = s.state.stages.client().expect("the stage client");
    for _ in 0..3 {
        assert!(client.hello(None).await.is_some());
    }
    s.state.flows.settled().await;
    assert_eq!(flow_of(&s, &flow).await["parkedFor"], "stage");
    runner.fence("blocked");
    until("the step to run once fenced", async || {
        flow_of(&s, &flow).await["steps"][0]["status"] == "running"
    })
    .await;
    assert!(flow_of(&s, &flow).await.get("parkedFor").is_none());
    until("the sprout to start", async || {
        sprout(&s, &id).await["status"] == "clarifying"
    })
    .await;
    like(
        &stages(&s).await,
        json!({ "isolated": true, "unfenced": null }),
    );
    s.stop().await;
    runner.stop().await;
}

// ---------- a runner whose claude login is dead ----------

/// A runner behind its fence that says `login` of its claude login, and a
/// server on it.
async fn logged(login: Value) -> (World, StageRunner, Served) {
    let w = fresh();
    write_login(&w.base, login);
    let runner = StageRunner::start(&w.runner("/usr/bin/true", "/nonexistent/codex")).await;
    let s = w.through_runner(50).await;
    (w, runner, s)
}

#[tokio::test]
async fn health_says_so_a_project_waits_with_what_to_do_and_spends_nothing_and_it_starts_on_its_own_once_the_login_is_back()
 {
    const EXPIRED: &str = "the stages' claude login expired on 2026-11-01: save a token from claude setup-token as ~/.config/canopy-stages/claude/oauth-token.txt on the host, or log in again in the stages container (docs/deploy.md, Stages, step 7)";
    // 2026-11-01 14:31:59 UTC, in ms
    let until_ms: u64 = 1_793_543_519_000;
    let (_w, runner, s) = logged(json!({ "how": "expired", "until": until_ms })).await;
    let check = async || health_of(&s, "canopy:stage-login").await;
    until("the login check to go down", async || {
        check().await["state"] == "down"
    })
    .await;
    assert_eq!(check().await["why"], EXPIRED);
    // the runner itself answers behind its fence: only the login is wrong
    like(
        &stages(&s).await,
        json!({ "isolated": true, "mode": "runner", "unfenced": null, "login": EXPIRED }),
    );
    let id = idea(&s, "a tip jar").await;
    until("the queue to say why it waits", async || {
        stages(&s).await["waiting"] == EXPIRED
    })
    .await;
    // held, not parked: no flow, no run, and nothing for anyone to resume
    let now = sprout(&s, &id).await;
    assert_eq!(now["status"], "queued");
    assert!(now.get("parked").is_none(), "{now}");
    assert_eq!(now["flows"], json!([]));
    assert!(flows(&s).await.is_empty());
    // a token beside the login: the next hello says so, and the stage starts with nobody asking
    runner.login(json!({ "how": "token" }));
    until("clarify to start", async || {
        sprout(&s, &id).await["status"] == "clarifying"
    })
    .await;
    assert_eq!(check().await["state"], "ok");
    assert_eq!(check().await["detail"], "signed in with a token");
    like(
        &stages(&s).await,
        json!({ "isolated": true, "waiting": null, "login": null }),
    );
    s.stop().await;
    runner.stop().await;
}

#[tokio::test]
async fn a_runner_that_says_nothing_of_its_login_holds_nothing_back_and_the_check_does_not_call_it_well()
 {
    let (_w, runner, s) = logged(Value::Null).await;
    let check = async || health_of(&s, "canopy:stage-login").await;
    until("the check to say the runner is silent", async || {
        check().await["state"] == "off"
    })
    .await;
    assert_eq!(check().await["why"], "the runner does not say");
    like(
        &stages(&s).await,
        json!({ "isolated": true, "login": null }),
    );
    s.stop().await;
    runner.stop().await;
}

// ---------- a runner whose login Anthropic refuses though the file reads well ----------

/// whether `text` is a day as health writes one: 2026-11-01
fn is_day(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            _ => c.is_ascii_digit(),
        })
}

#[tokio::test]
async fn health_goes_down_with_claude_s_words_a_project_waits_on_them_and_a_new_login_checked_good_lets_it_start()
 {
    use std::os::unix::fs::PermissionsExt;
    let w = fresh();
    // a stand-in for the check's claude, answering with what the test writes
    let (claude, says, code) = (
        format!("{}/fake-claude", w.base),
        format!("{}/claude-says", w.base),
        format!("{}/claude-code", w.base),
    );
    let script = format!(
        "#!/bin/sh\ncat '{says}' 2>/dev/null\nexit \"$(cat '{code}' 2>/dev/null || echo 0)\"\n"
    );
    std::fs::write(&claude, script).expect("the stand-in");
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).expect("its mode");
    std::fs::write(
        &says,
        "Failed to authenticate. API Error: 401 OAuth token has been revoked.\n",
    )
    .expect("its words");
    std::fs::write(&code, "1\n").expect("its code");
    // what the runner's file says of its login
    write_login(&w.base, json!({ "how": "token" }));
    let runner = StageRunner::start(&RunnerSetup {
        // the stand-in sits in the test's own temp folder
        unwritable: true,
        login_probe: true,
        ..w.runner(&claude, "/nonexistent/codex")
    })
    .await;
    let s = w.through_runner(50).await;
    let check = async || health_of(&s, "canopy:stage-login").await;
    until("the check to go down", async || {
        check().await["state"] == "down"
    })
    .await;
    let why = check().await["why"].as_str().unwrap_or("").to_string();
    assert!(
        why.starts_with(
            "Anthropic refused the stages' claude login when the runner checked it on "
        ),
        "{why}"
    );
    assert!(
        why.contains("(Failed to authenticate. API Error: 401 OAuth token has been revoked.)"),
        "{why}"
    );
    assert!(
        why.ends_with("save a fresh token from claude setup-token as ~/.config/canopy-stages/claude/oauth-token.txt on the host, or log in again in the stages container (docs/deploy.md, Stages, step 7)"),
        "{why}"
    );
    assert_eq!(stages(&s).await["login"], why.as_str());
    let id = idea(&s, "a tip jar").await;
    until("the queue to say why it waits", async || {
        stages(&s).await["waiting"] == why.as_str()
    })
    .await;
    assert_eq!(sprout(&s, &id).await["status"], "queued");
    // a fresh login on file is checked at once, and taken
    std::fs::write(&says, "ok\n").expect("its words");
    std::fs::write(&code, "0\n").expect("its code");
    let month = canopy_core::types::now_ms() + 30 * 24 * 3_600_000;
    runner.login(json!({ "how": "login", "until": month }));
    until("clarify to start", async || {
        sprout(&s, &id).await["status"] == "clarifying"
    })
    .await;
    let detail = async || check().await["detail"].as_str().unwrap_or("").to_string();
    until("the check's word", async || {
        detail().await.contains("Anthropic took it on")
    })
    .await;
    assert_eq!(check().await["state"], "ok");
    // /^logged in until \d{4}-\d{2}-\d{2}; Anthropic took it on \d{4}-\d{2}-\d{2}$/
    let detail = detail().await;
    let days = detail
        .strip_prefix("logged in until ")
        .and_then(|rest| rest.split_once("; Anthropic took it on "));
    assert!(
        days.is_some_and(|(until, took)| is_day(until) && is_day(took)),
        "{detail}"
    );
    s.stop().await;
    runner.stop().await;
}

// ---------- stage routing with an unchanged dead claude login ----------

/// `test.each` over two dead logins in the TypeScript: "codex stages start
/// and routing changes refresh the queue (%j)".
///
/// The TypeScript changes the flow role through `POST /api/agents/role`,
/// with beats a minute apart, to show the change is taken at once and not
/// at the next hello. That route is not in this port (it answers 501), so
/// here the role changes where the route would write it, in config.json,
/// and the server takes it at its next beat, 50 ms apart. Left out: that a
/// routing change refreshes the queue with no beat in between.
#[tokio::test]
async fn codex_stages_start_and_routing_changes_refresh_the_queue_j() {
    let claude = json!({ "harness": "claude", "model": "default", "effort": "default", "yolo": true, "extra": "" });
    let codex = json!({ "harness": "codex", "model": "default", "effort": "default", "yolo": true, "extra": "" });
    for login in [
        json!({ "how": "expired", "until": 0 }),
        json!({ "how": "none" }),
    ] {
        let w = fresh();
        let route = |pick: &Value| {
            let config = json!({ "agentRoles": { "flow": pick } });
            let tmp = format!("{}/config.json.tmp", w.config);
            std::fs::write(&tmp, config.to_string()).expect("the config");
            std::fs::rename(&tmp, format!("{}/config.json", w.config)).expect("the config");
        };
        route(&codex);
        write_login(&w.base, login.clone());
        let runner = StageRunner::start(&w.runner("/usr/bin/true", "/usr/bin/true")).await;
        let s = w
            .serve(Opts {
                autostart: true,
                socket: Some(w.sock()),
                watch: Some((50, crate::stages::STAGE_GRACE_MS)),
                harnesses: vec!["claude", "codex"],
                ..Opts::default()
            })
            .await;
        until("the runner", async || stages(&s).await["isolated"] == true).await;
        like(
            &stages(&s).await,
            json!({ "isolated": true, "login": null, "waiting": null }),
        );
        let asked = json!({ "role": "flow", "pick": claude });
        let refused = post_json(&s.addr, "/api/agents/role", &asked).await;
        assert_eq!(refused.status, 501, "{login}");
        route(&claude);
        until("the claude route to say its login", async || {
            stages(&s).await["login"]
                .as_str()
                .is_some_and(|l| l.contains("claude"))
        })
        .await;
        let id = idea(&s, "a codex tip jar").await;
        until("the claude route to hold the queue", async || {
            !stages(&s).await["waiting"].is_null()
        })
        .await;
        assert_eq!(sprout(&s, &id).await["status"], "queued");
        route(&codex);
        until("the codex route to say nothing of a login", async || {
            stages(&s).await["login"].is_null()
        })
        .await;
        until("the codex route to release the queue", async || {
            sprout(&s, &id).await["status"] == "clarifying"
        })
        .await;
        assert_eq!(stages(&s).await["waiting"], Value::Null, "{login}");
        s.stop().await;
        runner.stop().await;
    }
}

// ---------- a stage process alive after its run ended ----------

/// A server whose stages run here, with a seed made by hand and a harness
/// whose result comes at once while its process stays alive.
async fn lingering() -> (World, String, Served) {
    let w = fresh();
    let seed = w.coin().await;
    w.workflow(
        "held",
        "---\nname: held\nblurb: b\nexpects-change: true\n---\n\n## Do\n\nDo it.\n",
    );
    let s = w
        .serve(Opts {
            unisolated: true,
            play: Play::Tracks,
            ..Opts::default()
        })
        .await;
    (w, seed, s)
}

#[tokio::test]
async fn the_stages_say_they_run_here_unisolated() {
    let (_w, _seed, s) = lingering().await;
    assert_eq!(stages(&s).await, said(false, "unisolated"));
    s.stop().await;
}

#[tokio::test]
async fn keeps_the_seed_busy_once_the_run_is_done_until_the_process_is_gone() {
    let (_w, seed, s) = lingering().await;
    let ask = json!({ "action": "ask", "note": "hi" });
    let res = post_json(&s.addr, &format!("/api/repos/run?id={COIN}"), &ask).await;
    assert_eq!(res.status, 201, "{}", res.error());
    let run = res.json()["id"].as_str().expect("an id").to_string();
    until("the run's end", async || {
        runs(&s)
            .await
            .iter()
            .any(|r| r["id"] == run.as_str() && r["status"] == "done")
    })
    .await;
    assert!(seed_busy(&seed));
    s.release(Some(0));
    until("the seed to be quiet", async || !seed_busy(&seed)).await;
    delete(&s.addr, &format!("/api/runs?id={run}")).await;
    s.stop().await;
}

#[tokio::test]
async fn a_flow_s_end_reads_the_seed_s_status_only_once_the_process_is_gone() {
    let (_w, seed, s) = lingering().await;
    let id = flow_on_coin(&s, "held").await;
    let run = flow_of(&s, &id).await["steps"][0]["runId"].clone();
    assert!(run.is_string(), "{run}");
    until("the step run's early result", async || {
        runs(&s)
            .await
            .iter()
            .any(|r| r["id"] == run && r["status"] == "done")
    })
    .await;
    // The TypeScript sleeps 300 ms for a wrong end to show. Here the flows
    // have heard every change the runner made, the run's result among them.
    s.state.flows.settled().await;
    let draining = flow_of(&s, &id).await;
    assert_eq!(draining["status"], "working");
    assert_eq!(draining["steps"][0]["status"], "running");
    assert!(draining["steps"][0].get("changed").is_none(), "{draining}");
    assert!(draining.get("outcome").is_none(), "{draining}");
    assert!(seed_busy(&seed));
    let read = canopy_core::exec::git(&seed, &["status", "--porcelain"]).await;
    assert_eq!(read.stderr, SEED_BUSY);
    s.release(Some(0));
    until("the flow's end and outcome once quiet", async || {
        let now = flow_of(&s, &id).await;
        now["status"] == "done" && now.get("outcome").is_some()
    })
    .await;
    let completed = flow_of(&s, &id).await;
    assert_eq!(completed["steps"][0]["status"], "passed");
    assert_eq!(completed["outcome"], "unchanged");
    assert!(!seed_busy(&seed));
    s.stop().await;
}

// ---------- a stage alive in one seed ----------

/// how many files a seed's card shows changed; -1 with no status on it
pub(crate) async fn dirty_files(s: &Served, id: &str) -> i64 {
    let tree = get(&s.addr, "/api/tree").await.json();
    let repos = list(tree["repos"].clone());
    let card = repos.into_iter().find(|r| r["id"] == id);
    card.and_then(|r| r["status"]["files"].as_array().map(|f| f.len() as i64))
        .unwrap_or(-1)
}

pub(crate) async fn rescan(s: &Served) {
    let res = crate::keeper::testkit::send(&s.addr, "POST", "/api/rescan", None, b"").await;
    assert_eq!(res.status, 200, "{}", res.error());
}

#[tokio::test]
async fn holds_every_seed_busy_another_seed_s_status_read_waits_for_it_and_comes_once_it_ends() {
    let w = fresh();
    let alpha = w.seed("alpha");
    repo_at(&alpha).await;
    repo_at(&w.seed("beta")).await;
    let s = w
        .serve(Opts {
            unisolated: true,
            ..Opts::default()
        })
        .await;
    assert_eq!(dirty_files(&s, "_incubator/alpha").await, 0);
    let ask = json!({ "action": "ask", "note": "hi" });
    let res = post_json(&s.addr, "/api/repos/run?id=_incubator%2Fbeta", &ask).await;
    assert_eq!(res.status, 201, "{}", res.error());
    let run = res.json()["id"].as_str().expect("an id").to_string();
    // a stage can write every seed, so canopy runs git in none of them
    assert!(seed_busy(&alpha));
    let read = canopy_core::exec::git(&alpha, &["status", "--porcelain"]).await;
    assert_eq!(read.stderr, SEED_BUSY);
    std::fs::write(format!("{alpha}/a.txt"), "a\nmoved\n").expect("the edit");
    // The TypeScript waits 1.5 s, past its file watcher's debounce and a
    // retry, and finds nothing read in alpha. This server watches no
    // files yet, so the read is asked for by a rescan, which stands in for
    // the watcher here: alpha keeps the status it had.
    rescan(&s).await;
    assert_eq!(dirty_files(&s, "_incubator/alpha").await, 0);
    post_json(&s.addr, "/api/runs/stop", &json!({ "id": run })).await;
    until("alpha's read once beta's run is over", async || {
        dirty_files(&s, "_incubator/alpha").await == 1
    })
    .await;
    assert!(!seed_busy(&alpha));
    s.stop().await;
}

// ---------- a check through the stage runner ----------

/// `LingeringClient`: a stage runner that answers at once and calls a seed
/// busy until told. The TypeScript's is a client with its calls replaced;
/// this is a runner on a socket, which the server's own client asks.
struct Lingering {
    lingering: std::sync::Arc<std::sync::atomic::AtomicBool>,
    asked: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    answering: tokio::task::JoinHandle<()>,
}

fn lingering_runner(socket: &str) -> Lingering {
    use canopy_core::stagewire::{
        Fenced, StageFrame, StageRequest, WireMessage, encode_frame, parse_frame,
    };
    use std::sync::atomic::Ordering;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let listener = tokio::net::UnixListener::bind(socket).expect("the socket");
    let lingering = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (says, count) = (lingering.clone(), asked.clone());
    let answering = tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            let (says, count) = (says.clone(), count.clone());
            tokio::spawn(async move {
                let (read, mut write) = s.into_split();
                let mut line = String::new();
                let _ = tokio::io::BufReader::new(read).read_line(&mut line).await;
                let answer = match parse_frame(line.trim_end()) {
                    Some(WireMessage::Request(StageRequest::Hello)) => StageFrame::Hello {
                        harnesses: vec!["claude".into()],
                        fenced: Fenced::True,
                        reason: None,
                        claude: None,
                        probe: None,
                    },
                    Some(WireMessage::Request(StageRequest::Busy { .. })) => {
                        count.fetch_add(1, Ordering::SeqCst);
                        StageFrame::Busy {
                            busy: says.load(Ordering::SeqCst),
                        }
                    }
                    // a check: over at once, and well
                    Some(WireMessage::Request(StageRequest::Spawn { .. })) => {
                        StageFrame::Exit { code: Some(0) }
                    }
                    // git: the TypeScript's stand-in has no socket to run
                    // it on either, so the seed reads as away
                    _ => return,
                };
                let _ = write.write_all(encode_frame(&answer).as_bytes()).await;
            });
        }
    });
    Lingering {
        lingering,
        asked,
        answering,
    }
}

#[tokio::test]
async fn is_over_only_once_the_runner_calls_the_seed_quiet_the_seeds_stay_busy_until_it_does() {
    use std::sync::atomic::Ordering;
    let w = fresh();
    let seed = w.coin().await;
    w.workflow("checkonly", CHECK_ONLY);
    let runner = lingering_runner(&w.sock());
    let s = w
        .serve(Opts {
            socket: Some(w.sock()),
            ..Opts::default()
        })
        .await;
    // `quietWait: 200` in the TypeScript. Two seconds here, with the runner
    // asked once in them: the TypeScript's second ask has under 100 ms to
    // be answered in, and one cut short reads as quiet.
    s.state.stages.set_quiet_wait(2_000);
    let id = flow_on_coin(&s, "checkonly").await;
    until("the check to pass", async || {
        flow_of(&s, &id).await["status"] == "done"
    })
    .await;
    // the runner still says something runs there
    let asked = runner.asked.load(Ordering::SeqCst);
    assert!(asked > 0);
    assert!(seed_busy(&seed));
    // The TypeScript sleeps 500 ms, past its wait for quiet, and finds the
    // seed busy still. Here the runner is asked after the seed twice more,
    // and it is busy still.
    until("the runner asked again", async || {
        runner.asked.load(Ordering::SeqCst) >= asked + 2
    })
    .await;
    assert!(seed_busy(&seed));
    runner.lingering.store(false, Ordering::SeqCst);
    until("the seed to go quiet", async || !seed_busy(&seed)).await;
    s.stop().await;
    runner.answering.abort();
}
