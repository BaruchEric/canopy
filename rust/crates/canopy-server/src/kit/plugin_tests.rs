//! src/server/kitplugins.test.ts, case by case: a scratch home whose
//! `~/.claude` is a dotclaude checkout with settings.json tracked, with the
//! fake claude and codex plugin CLIs (`canopy_core::pluginfake`), and gpd
//! away. The ops go through `/api/kit/plugins`, where the TypeScript called
//! `pluginOp`, `catalog` and `details` directly.
//!
//! Where the TypeScript filtered the fake's calls by `c[1]`, the op's name,
//! these read `c[2]`: each call is logged as `[agent, "plugin", op, ...]`,
//! so `c[1]` was always "plugin" and those filters matched nothing.

use super::testkit::*;
use super::*;
use canopy_core::pluginfake::{fake_plugin_cli, seed_fake_plugins};
use std::path::Path;

fn manifest(commits: bool, plugins: &[&str]) -> Value {
    let mut mac = json!({ "backend": "mac" });
    if commits {
        mac["commits"] = json!(true);
    }
    json!({
        "version": 1,
        "machines": { "mac": mac, "gpd": { "ssh": "gpd", "via": "mac", "dev": "/home/eric/dev" } },
        "targets": [
            { "agent": "claude", "skills": "~/.claude/skills", "mode": "store" },
            { "agent": "codex", "skills": "~/.codex/skills", "mode": "link" },
        ],
        "skills": {},
        "plugins": plugins,
    })
}

const CODEX_CONFIG: &str = "model = \"gpt-6\"\n# kept as it is\n\n[marketplaces.openai-bundled]\nsource = \"/bundled\"\n\n[plugins.\"pdf@openai-bundled\"]\nenabled = true\n\n[plugins.\"stuck@openai-bundled\"]\nenabled = true\n\n[features]\nenabled = true\n";

fn settings_value() -> Value {
    json!({
        "enabledPlugins": { "superpowers@official": true, "remember@official": true },
        "extraKnownMarketplaces": { "official": { "source": { "source": "github", "repo": "anthropics/official" } } },
    })
}

/// `JSON.stringify(v, null, 2)`
fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap()
}

struct Opts {
    commits: bool,
    plugins: &'static [&'static str],
    host_home: Option<String>,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            commits: false,
            plugins: &["claude", "codex"],
            host_home: None,
        }
    }
}

struct P {
    _dir: tempfile::TempDir,
    h: String,
    store: String,
    kit: Kit,
}

/// `setup()`: the checkout, the fakes seeded, codex's own config.toml, and
/// one scan.
async fn setup(opts: Opts) -> P {
    let (dir, h) = scratch();
    let store = format!("{h}/.claude");
    run(&["git", "init", "-q", "-b", "main", &store]).await;
    write(&format!("{store}/skills/ship/SKILL.md"), "x");
    write(
        &format!("{store}/settings.json"),
        &pretty(&settings_value()),
    );
    commit_all(&store, "init").await;
    std::fs::create_dir_all(format!("{h}/.codex/skills")).unwrap();
    let kit_path = format!("{store}/kit.json");
    write(&kit_path, &manifest(opts.commits, opts.plugins).to_string());
    let bin = format!("{h}/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = format!("{h}/plugin.log");
    seed_fake_plugins(
        Path::new(&h),
        PluginAgent::Claude,
        &json!({
            "installed": {
                "superpowers@official": { "enabled": true, "version": "7.0.0" },
                "context-mode@cm": { "enabled": false, "servers": { "context-mode": { "command": "node", "args": ["server.mjs"] } } },
            },
            "markets": { "official": "anthropics/official" },
            "catalog": [
                { "id": "superpowers@official", "description": "skills", "installs": 10 },
                { "id": "remember@official", "description": "Continuous memory", "installs": 5 },
                { "id": "fresh@official", "description": "a new one", "installs": 1 },
                { "id": "needs-cmd@official", "description": "runs a command" },
            ],
        }),
    )
    .unwrap();
    seed_fake_plugins(
        Path::new(&h),
        PluginAgent::Codex,
        &json!({
            "installed": {
                "pdf@openai-bundled": { "enabled": true },
                "gmail@openai-curated-remote": { "enabled": true, "remote": true },
                "stuck@openai-bundled": { "enabled": true },
            },
            "markets": { "openai-bundled": "/bundled" },
            "catalog": [{ "id": "gmail@openai-curated" }],
        }),
    )
    .unwrap();
    // codex's own config: a comment, a marketplace, and the tables it
    // writes for local plugins
    let config = format!("{h}/.codex/config.toml");
    write(&config, CODEX_CONFIG);
    std::fs::set_permissions(&config, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let claude = fake_plugin_cli(Path::new(&bin), PluginAgent::Claude).unwrap();
    let codex = fake_plugin_cli(Path::new(&bin), PluginAgent::Codex).unwrap();
    let env = vec![
        ("HOME".into(), h.clone()),
        ("KIT_CLAUDE".into(), claude.to_string_lossy().into_owned()),
        ("KIT_CODEX".into(), codex.to_string_lossy().into_owned()),
        ("FAKE_PLUGIN_LOG".into(), log),
    ];
    // no host home of its own reads as the scan's HOME, as the TypeScript's
    // absent hostHome did
    let host_home = opts.host_home.unwrap_or_else(|| h.clone());
    let kit = hub_at(
        &h,
        &kit_path,
        Over {
            me: "mac",
            deps: KitDeps {
                env,
                run: Some(gpd_away()),
                host_home: Some(host_home.clone()),
                proc_env: Some(BTreeMap::new()),
                secrets: None,
            },
            loadouts_home: host_home,
            loadouts_env: BTreeMap::new(),
        },
    )
    .await;
    kit.scan().await;
    P {
        _dir: dir,
        h,
        store,
        kit,
    }
}

impl P {
    /// Every call the fakes logged, as `[agent, ...args]`.
    fn calls(&self) -> Vec<Vec<String>> {
        read(&format!("{}/plugin.log", self.h))
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn calls_of(&self, op: &str) -> Vec<Vec<String>> {
        self.calls()
            .into_iter()
            .filter(|c| c.get(2).map(String::as_str) == Some(op))
            .collect()
    }

    fn settings(&self) -> Value {
        read_json(&format!("{}/settings.json", self.store))
    }

    async fn dirty(&self) -> bool {
        let r = run(&[
            "git",
            "-C",
            &self.store,
            "status",
            "--porcelain",
            "--",
            "settings.json",
        ])
        .await;
        !r.stdout.trim().is_empty()
    }

    async fn git(&self, args: &[&str]) -> String {
        let mut cmd = vec!["git", "-C", self.store.as_str()];
        cmd.extend_from_slice(args);
        run(&cmd).await.stdout.trim().to_string()
    }

    /// `post()`: the op's status and answer.
    async fn post(&self, body: Value) -> (StatusCode, Value) {
        self.kit
            .route_json("POST", "/api/kit/plugins", Some(body))
            .await
    }

    /// `pluginOp()`: an op that the route takes.
    async fn op(&self, body: Value) -> Value {
        let (status, data) = self.post(body).await;
        assert_eq!(status, StatusCode::OK, "{data}");
        data
    }

    fn machine(&self) -> Value {
        self.kit.info()["plugins"][0].clone()
    }

    fn ids(&self, agent: &str) -> Vec<String> {
        self.machine()["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent"] == agent)
            .map(|a| {
                a["plugins"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|p| p["id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn plugin(&self, agent: &str, id: &str) -> Value {
        self.machine()["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent"] == agent)
            .and_then(|a| {
                a["plugins"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|p| p["id"] == id)
                    .cloned()
            })
            .unwrap_or(Value::Null)
    }
}

fn error_of(data: &Value) -> String {
    data["error"].as_str().unwrap_or_default().to_string()
}

/* ---------- the kit's plugins ---------- */

#[tokio::test]
async fn a_scan_reads_each_agents_plugins_marketplaces_and_settings_and_that_settings_json_is_shared_and_clean()
 {
    let t = setup(Opts::default()).await;
    let ps = t.kit.info()["plugins"].clone();
    let away: Vec<(Value, Value)> = ps
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["machine"].clone(), p["away"].clone()))
        .collect();
    assert_eq!(
        away,
        [
            (json!("mac"), Value::Null),
            (
                json!("gpd"),
                json!("Tailscale SSH requires an additional check.")
            )
        ]
    );
    let mac = &ps[0];
    assert_eq!(
        [&mac["shared"], &mac["settingsDirty"], &mac["commits"]],
        [&json!(true), &json!(false), &json!(false)]
    );
    let c = mac["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent"] == "claude")
        .unwrap();
    let plugins: Vec<(Value, Value)> = c["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["id"].clone(), p["enabled"].clone()))
        .collect();
    assert_eq!(
        plugins,
        [
            (json!("superpowers@official"), json!(true)),
            (json!("context-mode@cm"), json!(false))
        ]
    );
    assert_eq!(
        c["plugins"][1]["servers"],
        json!({ "context-mode": "node server.mjs" })
    );
    assert_eq!(
        c["markets"],
        json!([{ "name": "official", "source": "anthropics/official" }])
    );
    assert_eq!(c["declared"], settings_value()["enabledPlugins"]);
    assert_eq!(
        t.ids("codex"),
        [
            "pdf@openai-bundled",
            "gmail@openai-curated-remote",
            "stuck@openai-bundled"
        ]
    );
}

#[tokio::test]
async fn no_plugins_in_kit_json_no_plugin_scan_and_no_plugins_in_the_info() {
    let t = setup(Opts {
        plugins: &[],
        ..Opts::default()
    })
    .await;
    assert_eq!(t.kit.info().get("plugins"), None);
    assert!(!Path::new(&format!("{}/plugin.log", t.h)).exists());
}

#[tokio::test]
async fn on_the_shared_settings_json_a_machine_that_does_not_commit_dotclaude_refuses_an_edit_and_catches_up_with_a_declared_plugin()
 {
    let t = setup(Opts::default()).await;
    let (status, refused) = t.post(json!({ "machine": "mac", "agent": "claude", "op": "disable", "id": "superpowers@official" })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        error_of(&refused).contains("kit.json machines.<name>.commits"),
        "{refused}"
    );
    let caught = t.op(json!({ "machine": "mac", "agent": "claude", "op": "install", "id": "remember@official" })).await;
    assert_eq!(caught["outcome"], "ok", "{caught}");
    assert!(!t.dirty().await);
    assert_eq!(t.settings(), settings_value());
    assert!(t.ids("claude").contains(&"remember@official".into()));
    assert_eq!(
        t.post(
            json!({ "machine": "mac", "agent": "claude", "op": "install", "id": "fresh@official" })
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
}

async fn an_install_is_refused_when_pulled_settings_have(state: &str) {
    let t = setup(Opts::default()).await;
    let mut pulled = settings_value();
    if state == "disabled" {
        pulled["enabledPlugins"]["remember@official"] = json!(false);
    } else {
        pulled["enabledPlugins"]
            .as_object_mut()
            .unwrap()
            .remove("remember@official");
    }
    write(&format!("{}/settings.json", t.store), &pretty(&pulled));
    t.git(&["add", "settings.json"]).await;
    t.git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-qm",
        "pull",
    ])
    .await;

    let (status, result) = t.post(json!({ "machine": "mac", "agent": "claude", "op": "install", "id": "remember@official" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{result}");
    assert!(
        error_of(&result).contains("reads dotclaude's shared settings.json"),
        "{result}"
    );
    assert_eq!(t.calls_of("install"), Vec::<Vec<String>>::new());
    assert_eq!(read(&format!("{}/settings.json", t.store)), pretty(&pulled));
    assert!(!t.dirty().await);
}

#[tokio::test]
async fn an_install_is_refused_when_dotclaudes_pulled_settings_have_disabled_its_declaration() {
    an_install_is_refused_when_pulled_settings_have("disabled").await;
}

#[tokio::test]
async fn an_install_is_refused_when_dotclaudes_pulled_settings_have_removed_its_declaration() {
    an_install_is_refused_when_pulled_settings_have("removed").await;
}

#[tokio::test]
async fn a_plugin_op_is_refused_when_dotclaude_becomes_shared_after_the_scan() {
    let t = setup(Opts::default()).await;
    t.git(&["rm", "--cached", "-q", "settings.json"]).await;
    t.git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-qm",
        "stop tracking settings",
    ])
    .await;
    t.kit.scan().await;
    assert_eq!(t.machine()["shared"], false);

    t.git(&["add", "settings.json"]).await;
    t.git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-qm",
        "pull",
    ])
    .await;
    let (status, result) = t.post(json!({ "machine": "mac", "agent": "claude", "op": "disable", "id": "superpowers@official" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{result}");
    assert_eq!(t.calls_of("disable"), Vec::<Vec<String>>::new());
    assert!(!t.dirty().await);
}

#[tokio::test]
async fn a_plugin_op_uses_the_current_kit_json_commit_permission() {
    let t = setup(Opts {
        commits: true,
        ..Opts::default()
    })
    .await;
    let kit_path = format!("{}/kit.json", t.store);
    let mut kit = read_json(&kit_path);
    kit["machines"]["mac"]
        .as_object_mut()
        .unwrap()
        .remove("commits");
    write(&kit_path, &kit.to_string());

    let (status, result) = t.post(json!({ "machine": "mac", "agent": "claude", "op": "disable", "id": "superpowers@official" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{result}");
    assert!(error_of(&result).contains("Make it on"), "{result}");
    assert_eq!(t.calls_of("disable"), Vec::<Vec<String>>::new());
    assert!(!t.dirty().await);
}

#[tokio::test]
async fn the_machine_that_commits_dotclaude_edits_it_and_the_view_says_settings_json_changed() {
    let t = setup(Opts {
        commits: true,
        ..Opts::default()
    })
    .await;
    let r = t.op(json!({ "machine": "mac", "agent": "claude", "op": "disable", "id": "superpowers@official" })).await;
    assert_eq!(
        (&r["outcome"], &r["op"]),
        (&json!("ok"), &json!("disable")),
        "{r}"
    );
    assert_eq!(
        t.settings()["enabledPlugins"]["superpowers@official"],
        false
    );
    assert!(t.dirty().await);
    assert_eq!(t.machine()["settingsDirty"], true);
    assert_eq!(t.plugin("claude", "superpowers@official")["enabled"], false);
    // turning off what is off is the op's goal
    assert_eq!(
        t.op(json!({ "machine": "mac", "agent": "claude", "op": "disable", "id": "superpowers@official" })).await["outcome"],
        "ok"
    );
    assert_eq!(
        t.op(json!({ "machine": "mac", "agent": "claude", "op": "uninstall", "id": "context-mode@cm" })).await["outcome"],
        "ok"
    );
    assert_eq!(t.ids("claude"), ["superpowers@official"]);
}

#[tokio::test]
async fn a_marketplace_declared_command_comes_back_to_be_shown_and_runs_once_its_sha256_is_sent() {
    let t = setup(Opts {
        commits: true,
        ..Opts::default()
    })
    .await;
    let first = t.op(json!({ "machine": "mac", "agent": "claude", "op": "install", "id": "needs-cmd@official" })).await;
    assert_eq!(first["outcome"], "confirm", "{first}");
    assert_eq!(first["command"], "run-me");
    let sha = first["sha256"].as_str().unwrap().to_string();
    let base = [
        "claude",
        "plugin",
        "install",
        "needs-cmd@official",
        "--scope",
        "user",
        "--json",
    ];
    assert_eq!(t.calls_of("install"), [base.map(String::from).to_vec()]);
    let second = t
        .op(json!({ "machine": "mac", "agent": "claude", "op": "install", "id": "needs-cmd@official", "accept": sha }))
        .await;
    assert_eq!(second["outcome"], "ok", "{second}");
    let mut accepted: Vec<String> = base.map(String::from).to_vec();
    accepted.extend(["--accept-command".to_string(), sha]);
    assert_eq!(t.calls_of("install").last(), Some(&accepted));
}

#[tokio::test]
async fn codex_add_and_remove_run_through_its_cli() {
    let t = setup(Opts::default()).await;
    let added = t.op(json!({ "machine": "mac", "agent": "codex", "op": "install", "id": "gmail@openai-curated" })).await;
    assert_eq!(added["outcome"], "ok", "{added}");
    assert_eq!(
        t.ids("codex"),
        [
            "pdf@openai-bundled",
            "gmail@openai-curated-remote",
            "stuck@openai-bundled",
            "gmail@openai-curated"
        ]
    );
    assert_eq!(
        t.post(json!({ "machine": "mac", "agent": "codex", "op": "update", "id": "pdf@openai-bundled" })).await.0,
        StatusCode::BAD_REQUEST
    );
}

fn codex_dir(h: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(format!("{h}/.codex"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn codexs_switch_the_plugins_enabled_line_in_config_toml_its_mode_kept_and_nothing_else_touched()
 {
    let t = setup(Opts::default()).await;
    let file = format!("{}/.codex/config.toml", t.h);
    assert_eq!(
        t.plugin("codex", "gmail@openai-curated-remote")["account"],
        true
    );
    let off = t.op(json!({ "machine": "mac", "agent": "codex", "op": "disable", "id": "pdf@openai-bundled" })).await;
    assert_eq!(
        (&off["outcome"], &off["message"]),
        (&json!("ok"), &json!("turned off in config.toml")),
        "{off}"
    );
    assert_eq!(
        read(&file),
        CODEX_CONFIG.replace(
            "[plugins.\"pdf@openai-bundled\"]\nenabled = true",
            "[plugins.\"pdf@openai-bundled\"]\nenabled = false"
        )
    );
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // no copy of before and no temporary file is left beside it
    assert_eq!(codex_dir(&t.h), ["config.toml", "skills"]);
    assert_eq!(t.plugin("codex", "pdf@openai-bundled")["enabled"], false);
    let again = t.op(json!({ "machine": "mac", "agent": "codex", "op": "disable", "id": "pdf@openai-bundled" })).await;
    assert!(
        again["message"].as_str().unwrap().contains("already off"),
        "{again}"
    );
    assert_eq!(
        t.op(json!({ "machine": "mac", "agent": "codex", "op": "enable", "id": "pdf@openai-bundled" })).await["outcome"],
        "ok"
    );
    assert_eq!(read(&file), CODEX_CONFIG);
}

#[tokio::test]
async fn codexs_switch_changes_only_the_value_the_lines_indent_and_its_comment_stay() {
    let t = setup(Opts::default()).await;
    let file = format!("{}/.codex/config.toml", t.h);
    let line = "[plugins.\"pdf@openai-bundled\"]\nenabled = true";
    let kept = CODEX_CONFIG.replace(
        line,
        "[plugins.\"pdf@openai-bundled\"]\n  enabled =  true   # codex wrote this",
    );
    write(&file, &kept);
    let disable =
        json!({ "machine": "mac", "agent": "codex", "op": "disable", "id": "pdf@openai-bundled" });
    let enable =
        json!({ "machine": "mac", "agent": "codex", "op": "enable", "id": "pdf@openai-bundled" });
    assert_eq!(t.op(disable.clone()).await["outcome"], "ok");
    assert_eq!(read(&file), kept.replace("=  true   #", "=  false   #"));
    assert_eq!(t.op(enable).await["outcome"], "ok");
    assert_eq!(read(&file), kept);
    // no space before the comment
    let tight = CODEX_CONFIG.replace(
        line,
        "[plugins.\"pdf@openai-bundled\"]\n\tenabled=true#codex",
    );
    write(&file, &tight);
    assert_eq!(t.op(disable).await["outcome"], "ok");
    assert_eq!(
        read(&file),
        tight.replace("enabled=true#", "enabled=false#")
    );
}

#[tokio::test]
async fn codexs_switch_is_refused_for_the_accounts_plugins_and_one_not_installed_and_put_back_when_codex_does_not_follow_it()
 {
    let t = setup(Opts::default()).await;
    let file = format!("{}/.codex/config.toml", t.h);
    let (status, remote) = t.post(json!({ "machine": "mac", "agent": "codex", "op": "disable", "id": "gmail@openai-curated-remote" })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(error_of(&remote).contains("ChatGPT account"), "{remote}");
    assert_eq!(
        t.post(json!({ "machine": "mac", "agent": "codex", "op": "disable", "id": "nope@openai-bundled" })).await.0,
        StatusCode::CONFLICT
    );
    // codex lists it on whatever config.toml says: the edit goes back, byte
    // for byte
    let stuck = t.op(json!({ "machine": "mac", "agent": "codex", "op": "disable", "id": "stuck@openai-bundled" })).await;
    assert_eq!(stuck["outcome"], "failed");
    assert_eq!(
        stuck["message"],
        "codex still lists stuck@openai-bundled on after the edit; config.toml is back as it was"
    );
    assert_eq!(read(&file), CODEX_CONFIG);
    assert_eq!(codex_dir(&t.h), ["config.toml", "skills"]);
    // a plugin codex lists with no table of its own: nothing is added
    write(
        &file,
        &CODEX_CONFIG.replace("[plugins.\"pdf@openai-bundled\"]\nenabled = true\n", ""),
    );
    let bare = t.op(json!({ "machine": "mac", "agent": "codex", "op": "disable", "id": "pdf@openai-bundled" })).await;
    assert_eq!(
        (&bare["outcome"], &bare["message"]),
        (
            &json!("failed"),
            &json!("config.toml has no [plugins.\"pdf@openai-bundled\"] table")
        )
    );
}

#[tokio::test]
async fn the_catalog_is_read_once_searched_and_read_again_after_an_op() {
    let t = setup(Opts {
        commits: true,
        ..Opts::default()
    })
    .await;
    let reads = || {
        t.calls()
            .iter()
            .filter(|c| c.iter().any(|a| a == "--available"))
            .count()
    };
    let catalog = |q: &'static str, limit: u32| {
        let kit = &t.kit;
        async move {
            let (status, data) = kit
                .route_json(
                    "GET",
                    &format!(
                        "/api/kit/plugins/catalog?machine=mac&agent=claude&q={q}&limit={limit}"
                    ),
                    None,
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{data}");
            data
        }
    };
    let one = catalog("memory", 10).await;
    let entries: Vec<(Value, Value)> = one["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["id"].clone(), e["installed"].clone()))
        .collect();
    assert_eq!(entries, [(json!("remember@official"), json!(false))]);
    catalog("", 2).await;
    assert_eq!(reads(), 1);
    t.op(
        json!({ "machine": "mac", "agent": "claude", "op": "install", "id": "remember@official" }),
    )
    .await;
    let again = catalog("memory", 10).await;
    assert_eq!(reads(), 2);
    assert_eq!(again["entries"][0]["installed"], true);
    let fresh = catalog("new", 5).await;
    let ids: Vec<&Value> = fresh["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["id"])
        .collect();
    assert_eq!(ids, ["fresh@official"]);
}

#[tokio::test]
async fn details_come_back_as_plain_text_an_away_machine_and_a_bad_request_are_refused() {
    let t = setup(Opts::default()).await;
    let (status, d) = t
        .kit
        .route_json(
            "GET",
            "/api/kit/plugins/details?machine=mac&agent=claude&id=superpowers@official",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{d}");
    assert_eq!(
        d["text"],
        "superpowers@official 1.0.0\n  Skills (1)  one\n  MCP servers (0)"
    );
    let (_, away) = t
        .kit
        .route_json(
            "GET",
            "/api/kit/plugins/details?machine=gpd&agent=claude&id=superpowers@official",
            None,
        )
        .await;
    assert!(error_of(&away).contains("gpd is away"), "{away}");
    assert_eq!(
        t.post(json!({ "machine": "mac", "agent": "claude", "op": "explode" }))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        t.post(json!({ "machine": "mac", "agent": "claude", "op": "install", "id": "-x@y" }))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn where_canopys_home_is_not_the_hosts_the_mini_claude_runs_under_the_hosts_home_and_records_its_paths()
 {
    // the mini mounts the host's ~/.claude at both homes; the fake keeps its
    // state beside it
    let (_host_dir, host) = scratch();
    let t = setup(Opts {
        commits: true,
        host_home: Some(host.clone()),
        ..Opts::default()
    })
    .await;
    std::os::unix::fs::symlink(format!("{}/.claude", t.h), format!("{host}/.claude")).unwrap();
    std::os::unix::fs::symlink(
        format!("{}/.fake-claude-plugins.json", t.h),
        format!("{host}/.fake-claude-plugins.json"),
    )
    .unwrap();
    t.kit.scan().await;
    let r = t
        .op(json!({ "machine": "mac", "agent": "claude", "op": "install", "id": "fresh@official" }))
        .await;
    assert_eq!(r["outcome"], "ok", "{r}");
    let j = read_json(&format!("{}/.claude/plugins/installed_plugins.json", t.h));
    assert_eq!(
        j["plugins"]["fresh@official"][0]["installPath"],
        format!("{host}/.claude/plugins/cache/official/fresh/1.0.0")
    );
    // the scan reads claude under the host's home too, codex under its own
    assert!(t.ids("claude").contains(&"fresh@official".into()));
    assert_eq!(
        t.ids("codex"),
        [
            "pdf@openai-bundled",
            "gmail@openai-curated-remote",
            "stuck@openai-bundled"
        ]
    );
}

/* ---------- committing dotclaude's settings.json ---------- */

struct Remote {
    other: String,
}

impl Remote {
    /// The remote moves ahead by a commit that adds `file`.
    async fn ahead(&self, file: &str) {
        run(&["git", "-C", &self.other, "pull", "-q", "--rebase"]).await;
        write(&format!("{}/{file}", self.other), "elsewhere");
        run(&["git", "-C", &self.other, "add", "."]).await;
        run(&[
            "git",
            "-C",
            &self.other,
            "-c",
            "user.name=o",
            "-c",
            "user.email=o@o",
            "commit",
            "-qm",
            &format!("add {file}"),
        ])
        .await;
        run(&["git", "-C", &self.other, "push", "-q"]).await;
    }
}

/// The store with an upstream: a bare remote it pushes to, and a second
/// clone that can move it ahead.
async fn remote(t: &P) -> Remote {
    let bare = format!("{}/dotclaude.git", t.h);
    run(&["git", "init", "-q", "--bare", "-b", "main", &bare]).await;
    t.git(&["config", "user.name", "t"]).await;
    t.git(&["config", "user.email", "t@t"]).await;
    t.git(&["remote", "add", "origin", &bare]).await;
    t.git(&["push", "-q", "-u", "origin", "main"]).await;
    let other = format!("{}/other", t.h);
    run(&["git", "clone", "-q", &bare, &other]).await;
    Remote { other }
}

async fn log(t: &P) -> Vec<String> {
    t.git(&["log", "--format=%s", "origin/main"])
        .await
        .lines()
        .map(str::to_string)
        .collect()
}

async fn preview(t: &P, machine: &str) -> (StatusCode, Value) {
    t.kit
        .route_json(
            "GET",
            &format!("/api/kit/plugins/commit?machine={machine}"),
            None,
        )
        .await
}

async fn commit(t: &P, body: Value) -> (StatusCode, Value) {
    t.kit
        .route_json("POST", "/api/kit/plugins/commit", Some(body))
        .await
}

#[tokio::test]
async fn the_preview_names_what_changed_never_a_value_the_commit_holds_settings_json_alone_and_pushes()
 {
    let t = setup(Opts {
        commits: true,
        ..Opts::default()
    })
    .await;
    remote(&t).await;
    assert_eq!(
        error_of(&preview(&t, "mac").await.1),
        "mac's settings.json has nothing to commit"
    );
    t.op(json!({ "machine": "mac", "agent": "claude", "op": "disable", "id": "superpowers@official" })).await;
    let mut s = t.settings();
    s["env"] = json!({ "TOKEN": "s3cret" });
    write(&format!("{}/settings.json", t.store), &pretty(&s));
    // another file changed and staged stays out of the commit
    write(&format!("{}/notes.md", t.store), "mine");
    t.git(&["add", "notes.md"]).await;
    let (status, p) = preview(&t, "mac").await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(
        p["change"],
        json!({ "on": [], "off": ["superpowers@official"], "dropped": [], "marketsAdded": [], "marketsRemoved": [], "marketsChanged": [], "other": ["env"] })
    );
    assert_eq!(
        p["lines"],
        json!(["turns off superpowers@official", "also changes env"])
    );
    assert!(!p.to_string().contains("s3cret"));
    assert_eq!(
        p["message"],
        "settings.json: 2 changes\n\n- turn off superpowers@official\n- change env\n\nCommitted from canopy on mac."
    );
    let (_, r) = commit(&t, json!({ "machine": "mac", "sha": p["sha"] })).await;
    assert_eq!(r["outcome"], "pushed", "{r}");
    assert!(!t.dirty().await);
    assert_eq!(log(&t).await[0], "settings.json: 2 changes");
    assert_eq!(
        t.git(&["show", "--name-only", "--format=", "HEAD"]).await,
        "settings.json"
    );
    assert_eq!(
        t.git(&["diff", "--cached", "--name-only"]).await,
        "notes.md"
    );
    assert_eq!(t.machine()["settingsDirty"], false);
    assert_eq!(t.machine().get("unpushed"), None);
}

#[tokio::test]
async fn bytes_that_changed_since_the_preview_a_machine_that_does_not_commit_and_a_bad_request_are_refused()
 {
    let t = setup(Opts {
        commits: true,
        ..Opts::default()
    })
    .await;
    remote(&t).await;
    t.op(json!({ "machine": "mac", "agent": "claude", "op": "disable", "id": "superpowers@official" })).await;
    let (_, p) = preview(&t, "mac").await;
    let file = format!("{}/settings.json", t.store);
    write(&file, &(read(&file) + "\n"));
    let (status, stale) = commit(&t, json!({ "machine": "mac", "sha": p["sha"] })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        stale["error"],
        "settings.json changed since it was shown; look at it again"
    );
    assert_eq!(
        commit(&t, json!({ "machine": "mac", "sha": "nope" }))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let other = setup(Opts::default()).await;
    assert!(
        error_of(&preview(&other, "mac").await.1)
            .contains("does not mark mac as the machine dotclaude is committed on")
    );
}

#[tokio::test]
async fn a_push_turned_away_is_rebased_onto_the_remote_and_sent_again_unless_another_tracked_file_is_changed()
 {
    let t = setup(Opts {
        commits: true,
        ..Opts::default()
    })
    .await;
    let up = remote(&t).await;
    up.ahead("a.md").await;
    t.op(json!({ "machine": "mac", "agent": "claude", "op": "disable", "id": "superpowers@official" })).await;
    let sha = preview(&t, "mac").await.1["sha"].clone();
    let (_, first) = commit(&t, json!({ "machine": "mac", "sha": sha })).await;
    assert_eq!(first["outcome"], "pushed", "{first}");
    assert_eq!(
        log(&t).await[..2],
        ["settings.json: turn off superpowers@official", "add a.md"]
    );
    up.ahead("b.md").await;
    t.op(json!({ "machine": "mac", "agent": "claude", "op": "enable", "id": "superpowers@official" })).await;
    write(
        &format!("{}/skills/ship/SKILL.md", t.store),
        "an edit of Eric's own",
    );
    let sha = preview(&t, "mac").await.1["sha"].clone();
    let (_, second) = commit(&t, json!({ "machine": "mac", "sha": sha })).await;
    assert_eq!(second["outcome"], "committed", "{second}");
    let message = second["message"].as_str().unwrap();
    assert!(
        message.contains("the push failed: ! [rejected]"),
        "{message}"
    );
    assert!(!message.contains("hint:"), "{message}");
    // the checkout is not left mid-rebase, and the edit is where it was
    assert_eq!(
        t.git(&["status", "--porcelain", "--untracked-files=no"])
            .await,
        "M skills/ship/SKILL.md"
    );
    assert_eq!(
        read(&format!("{}/skills/ship/SKILL.md", t.store)),
        "an edit of Eric's own"
    );
    // the commit the remote lacks shows on the machine after the rescan
    assert_eq!(t.machine()["unpushed"], 1);
}
