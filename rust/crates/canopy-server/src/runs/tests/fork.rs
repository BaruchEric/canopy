//! src/server/fork.test.ts: forks over the API (FR-043 plan 3). `POST
//! /api/runs/fork` on a finished run makes a new branch run cut from the
//! original's base, and how it gets the original's context: a Claude
//! transcript cut after the step and placed for the fork's worktree (removed
//! once the fork ends), the whole session from the end or when the step is
//! not in the transcript, a Codex thread forked, or a fenced brief when
//! nothing can be resumed. Against a scratch repo, a scratch Claude config
//! dir and a driver that records its spec.
//!
//! Each case has a server of its own with the original run made first. A
//! profile and a role's route are written into config.json, since this port
//! has no route that saves one, and Claude's config dir is the server's own
//! (`Runs::claude_home`) where the TypeScript sets CLAUDE_CONFIG_DIR.

use super::loadout::{Kitted, commit, id_of, serve_kit};
use super::*;
use canopy_core::forkcut::{real_dir, transcript_path};
use canopy_core::handoff::HANDOFF_OPEN;
use canopy_core::runtypes::{NewStep, RunResult, RunTool, StepKind, ToolStatus};

const SESSION: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const CODEX_THREAD: &str = "cccccccc-0000-4000-8000-000000000003";
const FORKED: &str = "bbbbbbbb-0000-4000-8000-000000000002";

#[derive(Clone)]
struct Start {
    harness: &'static str,
    cwd: String,
    message: String,
    resume: Option<String>,
    fork: bool,
    /// the transcript copy at the resumed id for this worktree, as the
    /// driver found it
    copy: Option<Vec<String>>,
}

type Starts = Arc<std::sync::Mutex<Vec<Start>>>;

/// A driver that records what it was started with, makes three steps and
/// ends done, with a session id of its harness's.
struct ForkDriver {
    harness: &'static str,
    claude: String,
    starts: Starts,
}

impl RunDriver for ForkDriver {
    fn harness(&self) -> &'static str {
        self.harness
    }
    fn label(&self) -> &'static str {
        "fake"
    }
    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }
    fn check(&self) -> Option<String> {
        None
    }
    fn start(&self, ctx: Arc<RunCtx>, message: String) {
        let (harness, claude, starts) = (self.harness, self.claude.clone(), self.starts.clone());
        tokio::spawn(async move {
            let resume = ctx.spec.resume.clone();
            // the CLI's cwd is the real path, so that is the slug it reads
            let real = real_dir(&ctx.cwd).await.unwrap();
            let copy = resume
                .as_deref()
                .map(|r| transcript_path(&real, r, &claude))
                .and_then(|file| std::fs::read_to_string(file).ok())
                .map(|text| {
                    text.split('\n')
                        .filter(|l| !l.is_empty())
                        .map(String::from)
                        .collect()
                });
            starts.lock().unwrap().push(Start {
                harness,
                cwd: ctx.cwd.clone(),
                message,
                resume: resume.clone(),
                fork: ctx.spec.fork,
                copy,
            });
            let text = |words: &str| NewStep {
                kind: StepKind::Text,
                text: Some(words.into()),
                tool: None,
                parent: None,
            };
            ctx.step(text("Looking."));
            let input = json!({ "file_path": format!("{}/a.txt", ctx.cwd) });
            ctx.step(NewStep {
                kind: StepKind::Tool,
                text: None,
                tool: Some(RunTool {
                    name: "Read".into(),
                    title: canopy_core::actions::describe_tool(
                        "Read",
                        input.as_object().unwrap(),
                        Some(&ctx.cwd),
                    ),
                    status: ToolStatus::Ok,
                    output: None,
                    paths: None,
                    touches_unknown: false,
                }),
                parent: None,
            });
            ctx.step(text("Read it."));
            ctx.session(if harness == "codex" {
                CODEX_THREAD
            } else if resume.is_some() {
                FORKED
            } else {
                SESSION
            });
            ctx.result(
                RunResult {
                    text: "done".into(),
                    duration_ms: 1.0,
                    turns: 1.0,
                    ..Default::default()
                },
                None,
            );
            ctx.exited(DriveExit {
                code: Some(0),
                ..Default::default()
            });
        });
    }
    fn say(&self, _text: String) {}
    fn stop(&self) {}
}

struct Forked {
    k: Kitted,
    starts: Starts,
    claude: String,
    original: Value,
}

impl std::ops::Deref for Forked {
    type Target = Kitted;
    fn deref(&self) -> &Kitted {
        &self.k
    }
}

/// The original's transcript as Claude Code would have filed it for its
/// worktree: its first two steps and the result; the third step's words are
/// left out, so a fork at it has nothing to cut at.
fn transcript(cwd: &str) -> Vec<String> {
    let line = |kind: &str, uuid: &str, parent: Option<&str>, message: Value| {
        json!({ "type": kind, "uuid": uuid, "parentUuid": parent, "sessionId": SESSION, "cwd": cwd, "isSidechain": false, "message": message })
            .to_string()
    };
    vec![
        json!({ "type": "summary", "summary": "looked at a.txt", "leafUuid": "u6" }).to_string(),
        line(
            "user",
            "u1",
            None,
            json!({ "role": "user", "content": "look at a.txt" }),
        ),
        line(
            "assistant",
            "u2",
            Some("u1"),
            json!({ "role": "assistant", "content": [{ "type": "text", "text": "Looking." }] }),
        ),
        line(
            "assistant",
            "u3",
            Some("u2"),
            json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": "toolu_1", "name": "Read", "input": { "file_path": format!("{cwd}/a.txt") } }] }),
        ),
        line(
            "user",
            "u4",
            Some("u3"),
            json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "toolu_1", "content": "one" }] }),
        ),
        line(
            "assistant",
            "u5",
            Some("u4"),
            json!({ "role": "assistant", "content": [{ "type": "text", "text": "It says one." }] }),
        ),
        line(
            "assistant",
            "u6",
            Some("u5"),
            json!({ "role": "assistant", "content": [{ "type": "text", "text": "done" }] }),
        ),
    ]
}

impl Forked {
    /// A run that has ended and whose branch the runner has read.
    async fn settled(&self, id: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let r = self.run_of(id).await;
            if r["status"] == "done" && r["branch"]["state"] != "working" {
                return r;
            }
            assert!(
                Instant::now() < deadline,
                "gave up waiting for run {id} to settle"
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    async fn fork(&self, body: Value) -> (u16, Value) {
        let (status, text) = self.post("/api/runs/fork", body, &self.cli).await;
        (status, json_of(&text))
    }

    /// A fork that must start.
    async fn forked(&self, body: Value) -> Value {
        let (status, fork) = self.fork(body).await;
        assert_eq!(status, 201, "{fork}");
        fork
    }

    fn last(&self) -> Start {
        self.starts.lock().unwrap().last().cloned().unwrap()
    }

    fn steps(&self) -> &Vec<Value> {
        self.original["steps"].as_array().unwrap()
    }

    /// A step's number as the replay bar and the route count them, from 1.
    fn nth(&self, step: &Value) -> usize {
        self.steps().iter().position(|x| x == step).unwrap() + 1
    }

    fn step_of(&self, kind: &str, last: bool) -> Value {
        let mut hits = self.steps().iter().filter(|x| x["kind"] == kind);
        if last { hits.next_back() } else { hits.next() }
            .cloned()
            .unwrap()
    }

    /// Where the CLI would have filed the original's transcript: under its
    /// worktree's real path.
    async fn transcript_file(&self, run: &Value) -> String {
        let dir = run["branch"]["dir"].as_str().unwrap();
        transcript_path(&real_dir(dir).await.unwrap(), SESSION, &self.claude)
    }

    async fn file_transcript(&self, run: &Value) -> String {
        let file = self.transcript_file(run).await;
        std::fs::create_dir_all(std::path::Path::new(&file).parent().unwrap()).unwrap();
        let dir = run["branch"]["dir"].as_str().unwrap();
        std::fs::write(&file, format!("{}\n", transcript(dir).join("\n"))).unwrap();
        file
    }
}

/// The file's server: `proj` with one file, the original run ended and its
/// transcript filed, and main moved on since.
async fn serve_fork() -> Forked {
    let k = serve_kit(
        &["proj"],
        |scratch| {
            std::fs::create_dir_all(format!("{scratch}/proj")).unwrap();
            std::fs::write(format!("{scratch}/proj/a.txt"), "one\n").unwrap();
        },
        |_, me| {
            json!({
                "version": 1,
                "machines": { "here": { "backend": me } },
                "targets": [],
                "skills": {},
            })
        },
    )
    .await;
    let claude = format!("{}/claude", k.scratch);
    *k.s.state.runs.claude_home.lock().unwrap() = claude.clone();
    let starts: Starts = Arc::default();
    let (made, home) = (starts.clone(), claude.clone());
    *k.s.state.runs.driver.lock().unwrap() = Some(Arc::new(move |h: &str| -> Arc<dyn RunDriver> {
        Arc::new(ForkDriver {
            harness: if h == "codex" { "codex" } else { "claude" },
            claude: home.clone(),
            starts: made.clone(),
        })
    }));
    let (status, start) = k
        .try_start(json!({ "note": "look at a.txt" }), "proj")
        .await;
    assert_eq!(status, 201, "{start}");
    let mut f = Forked {
        k,
        starts,
        claude,
        original: Value::Null,
    };
    f.original = f.settled(id_of(&start)).await;
    // the runner's own note on the worktree comes first, and counts as a step
    let kinds: Vec<&str> = f
        .steps()
        .iter()
        .map(|x| x["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["note", "text", "tool", "text"]);
    f.file_transcript(&f.original).await;
    // main moves on after the original ran, so a fork's base is not its tip
    let proj = format!("{}/proj", f.scratch);
    std::fs::write(format!("{proj}/b.txt"), "two\n").unwrap();
    commit(&proj, "two").await;
    f
}

const CODEX: &str =
    r#"{"harness":"codex","model":"default","effort":"default","yolo":true,"extra":""}"#;

#[tokio::test]
async fn at_a_tool_step_claude_onto_claude_a_cut_copy_of_the_transcript_resumed_under_a_new_id_in_a_fresh_worktree_from_the_originals_base_removed_once_the_fork_ends()
 {
    let f = serve_fork().await;
    let step = f.step_of("tool", false);
    let fork = f
        .forked(json!({ "run": f.original["id"], "step": step["id"] }))
        .await;
    assert_eq!(
        fork["forkOf"],
        json!({ "run": f.original["id"], "step": step["id"], "at": f.nth(&step), "how": "cut" })
    );
    assert_eq!(fork["action"], "ask");
    assert_eq!(fork["note"], "");
    assert_eq!(fork["branch"]["base"], f.original["branch"]["base"]);
    let proj = format!("{}/proj", f.scratch);
    let tip = canopy_core::exec::git(&proj, &["rev-parse", "main"]).await;
    assert_ne!(json!(tip.stdout.trim()), fork["branch"]["base"]);
    assert_ne!(fork["branch"]["dir"], f.original["branch"]["dir"]);
    let dir = fork["branch"]["dir"].as_str().unwrap();
    assert!(dir.starts_with(&format!("{}/config/worktrees", f.scratch)));
    let done = f.settled(id_of(&fork)).await;
    assert_eq!(done["forkOf"]["how"], "cut");
    let start = f.last();
    assert_eq!(start.cwd, dir);
    assert!(start.fork);
    let resume = start.resume.clone().unwrap();
    assert_ne!(resume, SESSION);
    // the copy: the lines through the Read's result, every sessionId the
    // new one, the later summary gone
    let copy: Vec<Value> = start
        .copy
        .unwrap_or_default()
        .iter()
        .map(|l| json_of(l))
        .collect();
    assert_eq!(copy.len(), 4);
    let ids: Vec<&str> = copy.iter().filter_map(|l| l["uuid"].as_str()).collect();
    assert_eq!(ids, ["u1", "u2", "u3", "u4"]);
    assert!(copy.iter().all(|l| l["sessionId"] == resume.as_str()));
    let total = f.steps().len();
    assert!(start.message.contains(&format!(
        "fork of the session so far, taken at step {} of {total} (\"read a.txt\")",
        f.nth(&step)
    )));
    assert!(
        start
            .message
            .contains("none of the files the original changed are changed here")
    );
    assert!(start.message.contains(&format!(
        "You work on the branch {}",
        fork["branch"]["name"].as_str().unwrap()
    )));
    assert!(start.message.contains("Go on from there."));
    assert!(!start.message.contains("Note from the user"));
    let placed = transcript_path(&real_dir(dir).await.unwrap(), &resume, &f.claude);
    f.gone(&placed).await;
    // the original's own transcript is untouched
    assert!(std::path::Path::new(&f.transcript_file(&f.original).await).exists());
    let (_, work) = f.get("/api/work?repo=proj", &f.cli).await;
    let titles: Vec<String> = json_of(&work)["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["title"].as_str().map(String::from))
        .collect();
    assert!(
        titles.contains(&format!("fork of {}: look at a.txt", id_of(&f.original))),
        "{titles:?}"
    );
}

#[tokio::test]
async fn from_the_end_the_whole_session_goes_on_under_a_new_id_with_the_users_note() {
    let f = serve_fork().await;
    let fork = f
        .forked(json!({ "run": f.original["id"], "note": "now try it with grep" }))
        .await;
    assert_eq!(
        fork["forkOf"],
        json!({ "run": f.original["id"], "at": f.steps().len(), "how": "whole" })
    );
    assert_eq!(fork["note"], "now try it with grep");
    f.settled(id_of(&fork)).await;
    let start = f.last();
    assert_eq!(start.resume.as_deref(), Some(SESSION));
    assert!(start.fork);
    assert!(start.copy.is_none());
    assert!(start.message.contains("taken at its end."));
    assert!(
        start
            .message
            .contains("Note from the user:\nnow try it with grep")
    );
    assert!(!start.message.contains("disregard"));
}

#[tokio::test]
async fn at_a_step_the_transcript_does_not_have_by_its_number_the_whole_session_the_cut_said_in_words()
 {
    let f = serve_fork().await;
    let last = f.step_of("text", true);
    let fork = f
        .forked(json!({ "run": f.original["id"], "step": f.nth(&last) }))
        .await;
    assert_eq!(
        fork["forkOf"],
        json!({ "run": f.original["id"], "step": last["id"], "at": f.nth(&last), "how": "whole" })
    );
    f.settled(id_of(&fork)).await;
    let start = f.last();
    assert_eq!(start.resume.as_deref(), Some(SESSION));
    assert!(start.message.contains(&format!(
        "taken at step {} of {} (\"Read it.\")",
        f.nth(&last),
        f.steps().len()
    )));
    assert!(start.message.contains("disregard everything after it"));
}

#[tokio::test]
async fn with_no_transcript_left_a_fresh_run_from_a_fenced_brief_of_the_steps_in_the_note() {
    let f = serve_fork().await;
    std::fs::remove_file(f.transcript_file(&f.original).await).unwrap();
    let first = f.step_of("text", false);
    let fork = f
        .forked(json!({ "run": f.original["id"], "step": f.nth(&first) }))
        .await;
    assert_eq!(
        fork["forkOf"],
        json!({ "run": f.original["id"], "step": first["id"], "at": f.nth(&first), "how": "brief" })
    );
    let note = fork["note"].as_str().unwrap();
    assert!(note.starts_with("The text between"), "{note}");
    assert!(
        note.contains(&format!(
            "{HANDOFF_OPEN}\nRun {} (ask on proj), forked at step {} of {}: Looking.",
            id_of(&f.original),
            f.nth(&first),
            f.steps().len()
        )),
        "{note}"
    );
    assert!(note.contains("Go on from where that run was forked"));
    f.settled(id_of(&fork)).await;
    let start = f.last();
    assert!(start.resume.is_none());
    assert!(!start.fork);
    assert!(start.message.contains(HANDOFF_OPEN));
    assert!(start.message.contains(&format!(
        "You work on the branch {}",
        fork["branch"]["name"].as_str().unwrap()
    )));
}

#[tokio::test]
async fn onto_the_other_harness_by_profile_a_brief_on_that_harness() {
    let f = serve_fork().await;
    f.set_config(json!({ "profiles": { "codexp": json_of(CODEX) } }));
    let fork = f
        .forked(json!({ "run": f.original["id"], "profile": "codexp" }))
        .await;
    assert_eq!(fork["harness"], "codex");
    assert_eq!(
        fork["forkOf"],
        json!({ "run": f.original["id"], "at": f.steps().len(), "how": "brief" })
    );
    assert!(fork["note"].as_str().unwrap().contains(&format!(
        "forked at its end, after {} steps.",
        f.steps().len()
    )));
    f.settled(id_of(&fork)).await;
    let start = f.last();
    assert_eq!(start.harness, "codex");
    assert!(start.resume.is_none());
    assert!(!start.fork);
}

#[tokio::test]
async fn a_fork_of_a_fork_says_so_and_the_step_a_fork_has_is_the_forks_own() {
    let f = serve_fork().await;
    let first = f.forked(json!({ "run": f.original["id"] })).await;
    f.settled(id_of(&first)).await;
    let second = f.forked(json!({ "run": first["id"], "step": 2 })).await;
    assert_eq!(second["forkOf"]["run"], first["id"]);
    assert_eq!(second["forkOf"]["at"], 2);
    f.settled(id_of(&second)).await;
}

#[tokio::test]
async fn refusals_an_unknown_run_a_step_past_the_end_a_step_by_a_name_the_run_has_not_a_profile_it_has_not_a_malformed_id()
 {
    let f = serve_fork().await;
    let id = f.original["id"].clone();
    assert_eq!(f.fork(json!({ "run": "00000000" })).await.0, 404);
    let (status, past) = f.fork(json!({ "run": id, "step": 9 })).await;
    assert_eq!(status, 400);
    assert_eq!(
        past["error"],
        json!(format!("step must be 1 to {}", f.steps().len()))
    );
    let (status, named) = f.fork(json!({ "run": id, "step": "nope" })).await;
    assert_eq!(status, 400);
    assert!(named["error"].as_str().unwrap().contains("no step nope"));
    assert_eq!(f.fork(json!({ "run": id, "step": true })).await.0, 400);
    let (status, profile) = f.fork(json!({ "run": id, "profile": "none" })).await;
    assert_eq!(status, 400);
    assert_eq!(profile["error"], "unknown agent profile none");
    assert_eq!(f.fork(json!({ "run": "../x" })).await.0, 400);
    assert_eq!(f.fork(json!({ "run": 7 })).await.0, 400);
    // none of them reached a driver
    assert_eq!(f.starts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_codex_run_forked_onto_codex_has_its_thread_forked_whole() {
    let f = serve_fork().await;
    f.set_config(json!({
        "profiles": { "codexp": json_of(CODEX) },
        "agentRoles": { "job": { "profile": "codexp" } },
    }));
    let (status, start) = f.try_start(json!({ "note": "look again" }), "proj").await;
    assert_eq!(status, 201, "{start}");
    let codex_run = f.settled(id_of(&start)).await;
    assert_eq!(codex_run["harness"], "codex");
    assert_eq!(codex_run["session"], CODEX_THREAD);
    let steps = codex_run["steps"].as_array().unwrap();
    let at = steps.iter().position(|x| x["kind"] == "text").unwrap() + 1;
    let fork = f
        .forked(json!({ "run": codex_run["id"], "step": at }))
        .await;
    assert_eq!(
        fork["forkOf"],
        json!({ "run": codex_run["id"], "step": steps[at - 1]["id"], "at": at, "how": "whole" })
    );
    f.settled(id_of(&fork)).await;
    let last = f.last();
    assert_eq!(last.harness, "codex");
    assert_eq!(last.resume.as_deref(), Some(CODEX_THREAD));
    assert!(last.fork);
    assert!(last.copy.is_none());
    assert!(last.message.contains("disregard everything after it"));
}
