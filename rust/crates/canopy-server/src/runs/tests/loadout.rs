//! src/server/loadout-route.test.ts: a run started with a loadout from
//! kit.json (FR-065), over real HTTP on a server whose gate enforces. A
//! scratch kit.json whose one machine is this backend, a scratch repo with a
//! skill of its own, a scratch home with one user skill and one plugin
//! holding one skill (so what the run turns off is the same on every
//! machine), and a driver that holds each run open until the test stops it.
//! The run gets the loadout's model and effort, one settings file of its own
//! and the loadout's servers, and both files go when it ends or fails to
//! start.
//!
//! Each case has a server of its own, the three that fork a run included
//! (`fork.rs` has the fork's own cases). The kit is scanned by hand, as the
//! TypeScript's cases post `/api/kit/scan`, and a route the cases set through
//! `/api/agents/...` is written into config.json, since this port has no
//! route that saves one. The home the skills are read under and the env a
//! kit entry reads are the hub's own (`LoadoutsHub::setup`, `skills`), where
//! the TypeScript sets HOME and CANOPY_KIT.

use super::tools::{Tooled, serve_with};
use super::*;
use crate::loadouts::Setup as KitSetup;
use std::collections::BTreeMap;

pub(super) struct Kitted {
    pub(super) t: Tooled,
    pub(super) scratch: String,
    pub(super) kit: String,
    pub(super) harnesses: Arc<std::sync::Mutex<Vec<&'static str>>>,
}

impl std::ops::Deref for Kitted {
    type Target = Tooled;
    fn deref(&self) -> &Tooled {
        &self.t
    }
}

pub(super) async fn commit(dir: &str, message: &str) {
    canopy_core::exec::git(dir, &["add", "-A"]).await;
    canopy_core::exec::git(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            message,
        ],
    )
    .await;
}

/// A server on a scratch root with the named repos, a kit.json `kit` writes
/// (it is handed the scratch folder and this backend's name) and what
/// `before` lays down first, scanned once.
pub(super) async fn serve_kit(
    repos: &[&str],
    before: impl FnOnce(&str),
    kit: impl FnOnce(&str, &str) -> Value,
) -> Kitted {
    let root = tempfile::tempdir().unwrap();
    let scratch = root.path().to_str().unwrap().to_string();
    let config_dir = format!("{scratch}/config");
    let home = format!("{scratch}/home");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::create_dir_all(format!("{home}/.claude/skills")).unwrap();
    before(&scratch);
    for name in repos {
        let dir = format!("{scratch}/{name}");
        std::fs::create_dir_all(&dir).unwrap();
        canopy_core::exec::git(&dir, &["init", "-q", "-b", "main"]).await;
        commit(&dir, "one").await;
    }
    let harnesses: Arc<std::sync::Mutex<Vec<&'static str>>> =
        Arc::new(std::sync::Mutex::new(vec!["claude", "codex"]));
    let has = harnesses.clone();
    let cfg_dir = config_dir.clone();
    let state = Arc::new(
        AppState::start(Setup {
            root: scratch.clone(),
            config_dir: config_dir.clone(),
            about: about("/r"),
            config: Box::new(move || {
                let text = std::fs::read_to_string(format!("{cfg_dir}/config.json"))
                    .unwrap_or_else(|_| "{}".into());
                Ok(canopy_core::store::normalize(
                    serde_json::from_str(&text).unwrap_or(json!({})),
                ))
            }),
            harnesses: Box::new(move || has.lock().unwrap().clone()),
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
    let book = CallerBook::open(root.path().join("unused-callers.json"));
    let keeper = Arc::new(Gatekeeper {
        gate: CallerGate::new(Arc::new(book), CallersMode::Log, Arc::new(|_: &str| {})),
        policy: OriginPolicy::default(),
        beyond_loopback: false,
        loopback_wanted: false,
        people: Some(state.people.clone()),
    });
    let me = canopy_core::backends::self_name(None, &state.hostname);
    let kit_file = format!("{scratch}/kit.json");
    std::fs::write(&kit_file, kit(&scratch, &me).to_string()).unwrap();
    *state.runs.kit.lock().unwrap() = kit_file.clone();
    *state.runs.loadouts.setup.lock().unwrap() = KitSetup {
        home: home.clone(),
        env: BTreeMap::new(),
        container: false,
    };
    *state.runs.loadouts.skills.lock().unwrap() = Some(home);
    let t = serve_with(Prepared {
        root,
        state: state.clone(),
        keeper,
    })
    .await;
    // a test server's kit never scans on its own
    crate::loadouts::rescan(&state).await;
    Kitted {
        t,
        scratch,
        kit: kit_file,
        harnesses,
    }
}

impl Kitted {
    /// A branch ask in a repo, with whatever the case adds.
    pub(super) async fn try_start(&self, extra: Value, repo: &str) -> (u16, Value) {
        let mut body = json!({ "action": "ask", "note": "x", "branch": true });
        for (k, v) in extra.as_object().into_iter().flatten() {
            if v.is_null() {
                body.as_object_mut().unwrap().remove(k);
            } else {
                body[k.as_str()] = v.clone();
            }
        }
        let path = format!("/api/repos/run?id={}", repo.replace('/', "%2F"));
        let (status, text) = self.post(&path, body, &self.cli).await;
        (status, json_of(&text))
    }

    /// A start in `app` that must go.
    pub(super) async fn go(&self, extra: Value) -> Value {
        let (status, body) = self.try_start(extra, "app").await;
        assert_eq!(status, 201, "start: {body}");
        body
    }

    pub(super) fn config(&self) -> String {
        self.s.state.config_dir.clone()
    }

    /// The files under `<config>/run-tools`, in name order.
    pub(super) fn held(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(format!("{}/run-tools", self.config()))
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    /// Stops one run and waits for it to be over.
    pub(super) async fn stop_run(&self, id: &str) {
        self.post("/api/runs/stop", json!({ "id": id }), &self.cli)
            .await;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let r = self.run_of(id).await;
            if r.is_null() || (r["status"] != "working" && r["branch"]["state"] != "working") {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "gave up waiting for run {id} to stop"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Reads the kit again, as `POST /api/kit/scan` has the Bun server do.
    pub(super) async fn rescan(&self) {
        crate::loadouts::rescan(&self.s.state).await;
    }

    pub(super) async fn loadouts(&self) -> Value {
        let (status, text) = self.get("/api/loadouts", &self.cli).await;
        assert_eq!(status, 200, "{text}");
        json_of(&text)
    }

    /// Writes config.json, which the server reads before each start.
    pub(super) fn set_config(&self, config: Value) {
        std::fs::write(format!("{}/config.json", self.config()), config.to_string()).unwrap();
    }
}

pub(super) fn id_of(run: &Value) -> &str {
    run["id"].as_str().unwrap()
}

fn read_json(path: &Option<String>) -> Value {
    json_of(&std::fs::read_to_string(path.as_deref().unwrap_or("")).unwrap_or_default())
}

fn exists(path: &Option<String>) -> bool {
    path.as_deref()
        .is_some_and(|p| std::path::Path::new(p).exists())
}

/// The file's server: `app` with a skill of its own, a seed, a home with one
/// user skill and one plugin of one skill, and a kit of five loadouts.
async fn serve_route() -> Kitted {
    serve_kit(
        &["app", "_incubator/seedy"],
        |scratch| {
            let skill = format!("{scratch}/app/.claude/skills/repo-skill");
            std::fs::create_dir_all(&skill).unwrap();
            std::fs::write(
                format!("{skill}/SKILL.md"),
                "---\nname: repo-skill\ndescription: the repo's own\n---\n\nDo the repo's thing.\n",
            )
            .unwrap();
            // the home the skills are read under: one user skill, and one
            // installed plugin with one skill, outside it as the CLI's cache is
            let home = format!("{scratch}/home");
            let plugin = format!("{scratch}/plugins/kitplug");
            std::fs::create_dir_all(format!("{home}/.claude/skills/user-one")).unwrap();
            std::fs::write(
                format!("{home}/.claude/skills/user-one/SKILL.md"),
                "---\nname: user-one\ndescription: the user's own\n---\n",
            )
            .unwrap();
            std::fs::create_dir_all(format!("{home}/.claude/plugins")).unwrap();
            std::fs::write(
                format!("{home}/.claude/plugins/installed_plugins.json"),
                json!({ "version": 2, "plugins": { "kitplug@scratch": [{ "scope": "user", "installPath": plugin }] } })
                    .to_string(),
            )
            .unwrap();
            std::fs::create_dir_all(format!("{plugin}/skills/helper")).unwrap();
            std::fs::write(
                format!("{plugin}/skills/helper/SKILL.md"),
                "---\nname: helper\ndescription: the plugin's own\n---\n",
            )
            .unwrap();
        },
        |scratch, me| {
            json!({
                "version": 1,
                "machines": { "here": { "backend": me } },
                "targets": [{ "agent": "claude", "skills": format!("{scratch}/store/skills"), "mode": "store" }],
                "skills": {},
                "mcp": { "probe": { "command": "bash", "args": ["-c", "true"], "machines": ["here"] } },
                "loadouts": {
                    "docs": { "model": "haiku", "effort": "low", "skills": ["repo-skill"] },
                    "tools": { "skills": ["repo-skill"], "mcp": ["probe"] },
                    "missing": { "skills": ["nope-xyz"] },
                    "quick": { "harness": "codex", "effort": "low" },
                    "helper": { "skills": ["repo-skill"], "canopyTools": true },
                },
            })
        },
    )
    .await
}

const DEFAULT_AGENT: &str =
    r#"{"harness":"claude","model":"default","effort":"default","yolo":false,"extra":""}"#;

/// The ask task's route on a Claude provider, as `POST /api/agents/scope`
/// saves it.
fn ask_on(provider: &str) -> Value {
    let mut agent = json_of(DEFAULT_AGENT);
    agent["provider"] = json!(provider);
    json!({ "agentTasks": { "ask": agent } })
}

// GET /api/loadouts

#[tokio::test]
async fn a_person_reads_the_kits_servers_beside_the_loadouts() {
    let k = serve_route().await;
    let info = k.loadouts().await;
    assert_eq!(info["loadouts"].as_array().map(Vec::len), Some(5));
    assert_eq!(info["servers"], json!([{ "name": "probe", "here": true }]));
}

#[test]
fn a_coordinator_reads_base_and_loadouts_only() {
    let info: canopy_core::loadout::LoadoutsInfo = serde_json::from_value(json!({
        "base": ["a"], "loadouts": [], "errors": ["kit.json: oops"], "servers": [{ "name": "probe", "here": true }],
    }))
    .unwrap();
    let view = canopy_core::loadout::loadouts_view(&info, Some("coordinator"));
    assert_eq!(view, json!({ "base": ["a"], "loadouts": [] }));
    assert!(view.get("servers").is_none());
    let whole = serde_json::to_value(&info).unwrap();
    assert_eq!(
        canopy_core::loadout::loadouts_view(&info, Some("cli")),
        whole
    );
    assert_eq!(canopy_core::loadout::loadouts_view(&info, None), whole);
}

// a run started with a loadout

#[tokio::test]
async fn a_loadout_run_starts_with_its_model_effort_and_one_settings_file() {
    let k = serve_route().await;
    let run = k.go(json!({ "loadout": "docs" })).await;
    let (ctx, _) = k.driver_of(id_of(&run)).await;
    assert_eq!(ctx.agent["model"], "haiku");
    assert_eq!(ctx.agent["effort"], "low");
    let settings = read_json(&ctx.spec.settings);
    assert_eq!(
        settings["skillOverrides"],
        json!({ "repo-skill": "on", "user-one": "off" })
    );
    // a plugin's skills take no off key; the plugin goes off whole
    assert_eq!(
        settings["enabledPlugins"],
        json!({ "kitplug@scratch": false })
    );
    assert_eq!(
        run["equip"],
        json!({ "loadout": "docs", "model": "haiku", "effort": "low", "skills": ["repo-skill"], "mcp": [], "off": 2, "pluginsOff": ["kitplug"] })
    );
    // no servers and no tools: no mcp.json at all
    assert!(ctx.spec.mcp_config.is_none());
    assert!(run.get("canopyTools").is_none());
    k.stop().await;
}

#[tokio::test]
async fn a_loadouts_servers_go_in_the_runs_mcp_json_without_canopys_unless_asked() {
    let k = serve_route().await;
    let run = k.go(json!({ "loadout": "tools" })).await;
    let (ctx, _) = k.driver_of(id_of(&run)).await;
    let file = read_json(&ctx.spec.mcp_config);
    let names: Vec<&String> = file["mcpServers"].as_object().unwrap().keys().collect();
    assert_eq!(names, ["probe"]);
    assert_eq!(ctx.spec.servers, Some(vec!["probe".to_string()]));
    assert!(run.get("canopyTools").is_none());
    k.stop_run(id_of(&run)).await;

    let with_tools = k
        .go(json!({ "loadout": "tools", "canopyTools": true }))
        .await;
    let (tctx, _) = k.driver_of(id_of(&with_tools)).await;
    let file = read_json(&tctx.spec.mcp_config);
    // canopy's entry last, so no server of the kit's can take the token's place
    let names: Vec<&String> = file["mcpServers"].as_object().unwrap().keys().collect();
    assert_eq!(names, ["probe", "canopy"]);
    assert_eq!(file["mcpServers"]["probe"]["command"], "bash");
    assert_eq!(file["mcpServers"]["probe"]["args"], json!(["-c", "true"]));
    assert_eq!(tctx.spec.servers, Some(vec!["probe".to_string()]));
    assert_eq!(with_tools["canopyTools"], true);
    k.stop().await;
}

#[tokio::test]
async fn a_loadout_with_canopy_tools_starts_with_canopys_tools_and_the_starts_word_beats_it() {
    let k = serve_route().await;
    let run = k.go(json!({ "loadout": "helper" })).await;
    let (ctx, _) = k.driver_of(id_of(&run)).await;
    assert!(ctx.spec.canopy);
    let file = read_json(&ctx.spec.mcp_config);
    let names: Vec<&String> = file["mcpServers"].as_object().unwrap().keys().collect();
    assert_eq!(names, ["canopy"]);
    let env = &file["mcpServers"]["canopy"]["env"];
    assert!(env["CANOPY_TOKEN"].as_str().is_some_and(|t| !t.is_empty()));
    assert_eq!(env["CANOPY_RUN"], run["id"]);
    assert_eq!(run["canopyTools"], true);
    assert_eq!(k.run_callers().await.len(), 1);
    k.stop_run(id_of(&run)).await;

    let without = k
        .go(json!({ "loadout": "helper", "canopyTools": false }))
        .await;
    let (wctx, _) = k.driver_of(id_of(&without)).await;
    assert!(wctx.spec.mcp_config.is_none());
    assert!(!wctx.spec.canopy);
    assert!(without.get("canopyTools").is_none());
    assert!(k.run_callers().await.is_empty());
    k.stop().await;
}

#[tokio::test]
async fn the_files_go_when_the_run_stops() {
    let k = serve_route().await;
    let run = k.go(json!({ "loadout": "tools" })).await;
    let (ctx, _) = k.driver_of(id_of(&run)).await;
    assert!(exists(&ctx.spec.settings));
    assert!(exists(&ctx.spec.mcp_config));
    k.post("/api/runs/stop", json!({ "id": run["id"] }), &k.cli)
        .await;
    k.gone(ctx.spec.settings.as_deref().unwrap()).await;
    k.gone(ctx.spec.mcp_config.as_deref().unwrap()).await;
}

#[tokio::test]
async fn the_files_go_when_the_run_ends() {
    let k = serve_route().await;
    let run = k.go(json!({ "loadout": "tools" })).await;
    let (ctx, _) = k.driver_of(id_of(&run)).await;
    k.end(id_of(&run)).await;
    k.gone(ctx.spec.settings.as_deref().unwrap()).await;
    k.gone(ctx.spec.mcp_config.as_deref().unwrap()).await;
}

#[tokio::test]
async fn with_canopys_tools_the_stop_takes_the_token_too() {
    let k = serve_route().await;
    let run = k
        .go(json!({ "loadout": "tools", "canopyTools": true }))
        .await;
    let (ctx, _) = k.driver_of(id_of(&run)).await;
    k.post("/api/runs/stop", json!({ "id": run["id"] }), &k.cli)
        .await;
    k.gone(ctx.spec.settings.as_deref().unwrap()).await;
    k.gone(ctx.spec.mcp_config.as_deref().unwrap()).await;
    assert!(k.run_callers().await.is_empty());
}

#[tokio::test]
async fn a_start_that_fails_after_the_files_are_written_leaves_none_behind() {
    let k = serve_route().await;
    for extra in [
        json!({ "loadout": "docs" }),
        json!({ "loadout": "tools" }),
        json!({ "loadout": "tools", "canopyTools": true }),
    ] {
        let before = k.held();
        // the runner refuses an empty note, after the files are written
        let mut body = extra.clone();
        body["note"] = json!("");
        let (status, refused) = k.try_start(body, "app").await;
        assert_eq!(status, 400, "{extra}: {refused}");
        assert!(
            refused["error"]
                .as_str()
                .is_some_and(|e| e.contains("write what the agent should do first")),
            "{extra}: {refused}"
        );
        assert_eq!(k.held(), before, "{extra}");
        assert!(k.run_callers().await.is_empty(), "{extra}");
    }
}

#[tokio::test]
async fn a_codex_loadout_takes_its_harness_model_and_effort_and_writes_no_files() {
    let k = serve_route().await;
    let before = k.held();
    let run = k.go(json!({ "loadout": "quick" })).await;
    let (ctx, _) = k.driver_of(id_of(&run)).await;
    assert_eq!(ctx.agent["harness"], "codex");
    assert_eq!(ctx.agent["effort"], "low");
    assert!(ctx.spec.settings.is_none());
    assert!(ctx.spec.mcp_config.is_none());
    assert_eq!(
        run["equip"],
        json!({ "loadout": "quick", "model": "default", "effort": "low", "skills": [], "mcp": [], "off": 0 })
    );
    assert_eq!(k.held(), before);
    // the loadout's harness is the one the action checks
    let (status, propose) = k
        .try_start(json!({ "loadout": "quick", "action": "propose" }), "app")
        .await;
    assert_eq!(status, 400, "{propose}");
    assert_eq!(propose["error"], "plan, then build needs Claude Code");
    k.stop().await;
}

#[tokio::test]
async fn a_start_naming_a_loadout_it_cannot_have_is_refused() {
    let k = serve_route().await;
    let cases = [
        (
            json!({ "loadout": "nope" }),
            "no loadout named nope; kit.json has docs, tools, missing",
        ),
        (
            json!({ "loadout": "missing" }),
            "loadout missing names nope-xyz, which",
        ),
        (
            json!({ "loadout": "docs", "times": 2 }),
            "a loadout starts one run; a group picks a profile per member",
        ),
        (json!({ "loadout": 7 }), "loadout must be a loadout's name"),
        (
            json!({ "loadout": "Not A Name" }),
            "loadout must be a loadout's name",
        ),
        (
            json!({ "loadout": "docs", "action": "coordinate", "branch": null }),
            "a coordinator starts without a loadout",
        ),
    ];
    for (extra, words) in cases {
        let before = k.held();
        let (status, body) = k.try_start(extra.clone(), "app").await;
        assert_eq!(status, 400, "{extra}: {body}");
        assert!(
            body["error"].as_str().is_some_and(|e| e.contains(words)),
            "{extra}: {body}"
        );
        assert_eq!(k.held(), before, "{extra}");
    }
}

#[tokio::test]
async fn an_incubator_seeds_run_takes_no_loadout() {
    let k = serve_route().await;
    let (status, body) = k
        .try_start(
            json!({ "loadout": "docs", "branch": false }),
            "_incubator/seedy",
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"], "an incubator seed's run takes no loadout");
}

/// A file that is there and is not JSON answers 501 here: the reason the Bun
/// server gives is JavaScriptCore's words for where the text stops parsing.
#[tokio::test]
async fn a_provider_whose_settings_file_cannot_be_read_refuses_the_start() {
    let k = serve_route().await;
    let providers = format!("{}/providers", k.config());
    k.set_config(ask_on("absent"));
    let before = k.held();
    let (status, absent) = k.try_start(json!({ "loadout": "docs" }), "app").await;
    assert_eq!(status, 400, "{absent}");
    assert_eq!(
        absent["error"],
        json!(format!(
            "provider absent's settings file {providers}/absent.json cannot be read: ENOENT: no such file or directory, open '{providers}/absent.json'"
        ))
    );
    std::fs::create_dir_all(&providers).unwrap();
    std::fs::write(format!("{providers}/broken.json"), "{ not json").unwrap();
    k.set_config(ask_on("broken"));
    let (status, broken) = k.try_start(json!({ "loadout": "docs" }), "app").await;
    assert_eq!(status, 501, "{broken}");
    std::fs::write(format!("{providers}/list.json"), "[1]").unwrap();
    k.set_config(ask_on("list"));
    let (status, list) = k.try_start(json!({ "loadout": "docs" }), "app").await;
    assert_eq!(status, 400, "{list}");
    assert_eq!(
        list["error"],
        json!(format!(
            "provider list's settings file {providers}/list.json cannot be read: it is not a JSON object"
        ))
    );
    assert_eq!(k.held(), before);
}

#[tokio::test]
async fn a_providers_settings_go_under_the_loadouts_skill_overrides() {
    let k = serve_route().await;
    let providers = format!("{}/providers", k.config());
    std::fs::create_dir_all(&providers).unwrap();
    std::fs::write(
        format!("{providers}/local.json"),
        json!({ "env": { "ANTHROPIC_BASE_URL": "http://127.0.0.1:4000" }, "skillOverrides": { "repo-skill": "off", "kept": "on" } })
            .to_string(),
    )
    .unwrap();
    k.set_config(ask_on("local"));
    let run = k.go(json!({ "loadout": "docs" })).await;
    let (ctx, _) = k.driver_of(id_of(&run)).await;
    let settings = read_json(&ctx.spec.settings);
    assert_eq!(
        settings["env"],
        json!({ "ANTHROPIC_BASE_URL": "http://127.0.0.1:4000" })
    );
    assert_eq!(settings["skillOverrides"]["repo-skill"], "on");
    assert_eq!(settings["skillOverrides"]["kept"], "on");
    k.stop().await;
}

#[tokio::test]
async fn the_kept_run_json_keeps_equip() {
    let k = serve_route().await;
    let run = k.go(json!({ "loadout": "docs" })).await;
    k.driver_of(id_of(&run)).await;
    k.stop_run(id_of(&run)).await;
    let file = format!("{}/runs/{}/run.json", k.config(), id_of(&run));
    let deadline = Instant::now() + Duration::from_secs(10);
    let kept = loop {
        if let Ok(text) = std::fs::read_to_string(&file) {
            let kept = json_of(&text);
            if !kept.is_null() {
                break kept;
            }
        }
        assert!(
            Instant::now() < deadline,
            "gave up waiting for the kept run.json"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(kept["equip"]["loadout"], "docs");
    assert_eq!(kept["equip"]["model"], "haiku");
}

// a restart keeps the run's loadout

/// A branch run with the loadout that changed a file and ended.
async fn ended_with(k: &Kitted, loadout: &str, file: &str) -> Value {
    let run = k.go(json!({ "loadout": loadout })).await;
    k.driver_of(id_of(&run)).await;
    let dir = run["branch"]["dir"].as_str().unwrap();
    std::fs::write(format!("{dir}/{file}"), "x\n").unwrap();
    commit(dir, file).await;
    k.end(id_of(&run)).await;
    k.run_of(id_of(&run)).await
}

/// The run sent back by a red gate, then fixed through the landing route.
async fn fixed(
    k: &Kitted,
    loadout: &str,
    file: &str,
    between: impl AsyncFnOnce(),
) -> (Value, Value) {
    let repo = format!("{}/app", k.scratch);
    std::fs::create_dir_all(format!("{repo}/.canopy")).unwrap();
    std::fs::write(
        format!("{repo}/.canopy/gates.json"),
        json!({ "gates": [{ "name": "test", "run": "false" }] }).to_string(),
    )
    .unwrap();
    commit(&repo, "red gate").await;
    let original = ended_with(k, loadout, file).await;
    let origin = original["branch"]["origin"].as_str().unwrap().to_string();
    let landed = k
        .post("/api/landing/land", json!({ "run": origin }), &k.cli)
        .await;
    assert_eq!(landed.0, 200, "{}", landed.1);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (_, text) = k.get("/api/landing", &k.cli).await;
        let red = json_of(&text)["entries"]
            .as_array()
            .is_some_and(|es| es.iter().any(|e| e["id"] == origin && e["state"] == "red"));
        if red {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "gave up waiting for the red gate"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    between().await;
    let fix = k
        .started("/api/landing/fix", json!({ "id": origin }), &k.cli)
        .await;
    (original, fix)
}

#[tokio::test]
async fn a_landing_fix_starts_with_the_same_loadout_model_and_a_settings_file() {
    let k = serve_route().await;
    let (original, fix) = fixed(&k, "docs", "fix-a.txt", async || {}).await;
    assert_eq!(fix["equip"], original["equip"]);
    assert_eq!(fix["equip"]["loadout"], "docs");
    assert_eq!(fix["equip"]["model"], "haiku");
    assert_eq!(fix["equip"]["effort"], "low");
    let (ctx, _) = k.driver_of(id_of(&fix)).await;
    assert_eq!(ctx.agent["model"], "haiku");
    assert_eq!(ctx.agent["effort"], "low");
    assert!(exists(&ctx.spec.settings));
    assert!(ctx.spec.mcp_config.is_none());
    assert!(fix.get("canopyTools").is_none());
    k.stop().await;
}

#[tokio::test]
async fn the_same_after_the_loadout_was_taken_out_of_kit_json() {
    let k = serve_route().await;
    let (_, fix) = fixed(&k, "tools", "fix-b.txt", async || {
        let mut kit = json_of(&std::fs::read_to_string(&k.kit).unwrap());
        kit["loadouts"].as_object_mut().unwrap().remove("tools");
        std::fs::write(&k.kit, kit.to_string()).unwrap();
        k.rescan().await;
        let names = k.loadouts().await["loadouts"].clone();
        assert!(
            !names
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["name"] == "tools")
        );
    })
    .await;
    assert_eq!(fix["equip"]["loadout"], "tools");
    assert_eq!(fix["equip"]["skills"], json!(["repo-skill"]));
    assert_eq!(fix["equip"]["mcp"], json!(["probe"]));
    let (ctx, _) = k.driver_of(id_of(&fix)).await;
    assert_eq!(ctx.spec.servers, Some(vec!["probe".to_string()]));
    assert!(exists(&ctx.spec.settings));
    assert!(exists(&ctx.spec.mcp_config));
    k.stop().await;
}

#[tokio::test]
async fn a_landing_fix_checks_the_harness_its_loadout_runs_not_the_job_routes() {
    let k = serve_route().await;
    let (_, fix) = fixed(&k, "docs", "fix-c.txt", async || {
        // the job route now names codex, which this backend no longer has;
        // the fix runs Claude Code, its loadout's harness, so it starts all
        // the same
        k.set_config(json!({ "agentRoles": { "job": { "harness": "codex", "model": "default", "effort": "default", "yolo": false, "extra": "" } } }));
        k.harnesses.lock().unwrap().retain(|h| *h != "codex");
    })
    .await;
    assert_eq!(fix["equip"]["loadout"], "docs");
    assert_eq!(fix["equip"]["model"], "haiku");
    let (ctx, _) = k.driver_of(id_of(&fix)).await;
    assert_eq!(ctx.agent["harness"], "claude");
    assert_eq!(ctx.agent["model"], "haiku");
    k.stop().await;
}

#[tokio::test]
async fn a_fork_of_a_loadout_run_carries_the_same_equip_and_a_settings_file() {
    let k = serve_route().await;
    let original = ended_with(&k, "docs", "fork-a.txt").await;
    let fork = k
        .started("/api/runs/fork", json!({ "run": original["id"] }), &k.cli)
        .await;
    assert_eq!(fork["equip"], original["equip"]);
    let (ctx, _) = k.driver_of(id_of(&fork)).await;
    assert_eq!(ctx.agent["model"], "haiku");
    assert_eq!(ctx.agent["effort"], "low");
    assert!(exists(&ctx.spec.settings));
    k.stop().await;
}

#[tokio::test]
async fn a_profile_named_for_the_fork_beats_the_original_runs_loadout() {
    let k = serve_route().await;
    k.set_config(json!({ "profiles": { "deep": { "harness": "claude", "model": "opus", "effort": "high", "yolo": false, "extra": "" } } }));
    let original = ended_with(&k, "docs", "fork-b.txt").await;
    let fork = k
        .started(
            "/api/runs/fork",
            json!({ "run": original["id"], "profile": "deep" }),
            &k.cli,
        )
        .await;
    assert!(fork.get("equip").is_none());
    let (ctx, _) = k.driver_of(id_of(&fork)).await;
    assert_eq!(ctx.agent["harness"], "claude");
    assert_eq!(ctx.agent["model"], "opus");
    assert_eq!(ctx.agent["effort"], "high");
    assert!(ctx.spec.settings.is_none());
    k.stop().await;
}

#[tokio::test]
async fn a_run_without_equip_restarts_without_a_loadout() {
    let k = serve_route().await;
    let plain = k.go(json!({})).await;
    k.end(id_of(&plain)).await;
    let fork = k
        .started("/api/runs/fork", json!({ "run": plain["id"] }), &k.cli)
        .await;
    assert!(fork.get("equip").is_none());
    let (ctx, _) = k.driver_of(id_of(&fork)).await;
    assert!(ctx.spec.settings.is_none());
    k.stop().await;
}
