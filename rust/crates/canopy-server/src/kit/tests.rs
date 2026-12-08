//! src/server/kit.test.ts, case by case: the hub's scans, applies, MCP
//! servers, skill adopts and tool installs on scratch homes, and the
//! loadouts its scan reads (`loadouts.rs` here).

use super::testkit::*;
use super::*;
use canopy_core::exec::ExecResult;
use canopy_core::kit::KitMcpDef;
use canopy_core::kitfake::fake_claude;

#[test]
fn kit_hub_default_state_and_tail_lines() {
    let hub = KitHub::new("mac".into(), "/dev".into());
    assert_eq!(hub.info()["ok"], false);
    assert_eq!(hub.info()["error"], "not scanned yet");
    assert_eq!(tail_lines("a\nb\nc\n", 2), "b\nc");
}

fn manifest() -> Value {
    json!({
        "version": 1,
        "machines": { "mac": { "backend": "mac" }, "mini": { "backend": "mini" }, "gpd": { "ssh": "gpd", "via": "mac", "dev": "/home/eric/dev" } },
        "targets": [
            { "agent": "claude", "skills": "~/.claude/skills", "mode": "store" },
            { "agent": "codex", "skills": "~/.codex/skills", "mode": "link" },
        ],
        "skills": {},
    })
}

fn with_loadouts() -> Value {
    let mut m = manifest();
    m["mcp"] = json!({
        "probe": { "command": "~/bin/probe", "machines": ["mac"] },
        "elsewhere": { "command": "~/bin/else", "machines": ["gpd"] },
        "needy": { "command": "~/bin/needy", "env": { "TOKEN": "${env:LOADOUT_TEST_UNSET}" }, "machines": ["mac"] },
    });
    m["loadouts"] = json!({ "docs": { "note": "docs work", "mcp": ["probe"] } });
    m
}

struct Setup1 {
    _dir: tempfile::TempDir,
    h: String,
    kit: Kit,
}

/// `setup()`: a home with a store holding ship, kit.json in it, and gpd away.
async fn setup(
    manifest: &str,
    me: &'static str,
    host_home: Option<&str>,
    run: Option<Arc<HostRun>>,
) -> Setup1 {
    let (dir, h) = scratch();
    home_with_ship(&h).await;
    let kit_path = format!("{h}/.claude/kit.json");
    write(&kit_path, manifest);
    let loadouts_home = host_home.unwrap_or(&h).to_string();
    let kit = hub_at(
        &h,
        &kit_path,
        Over {
            me,
            deps: KitDeps {
                env: vec![("HOME".into(), h.clone())],
                run: Some(run.unwrap_or_else(gpd_away)),
                host_home: Some(host_home.unwrap_or(&h).to_string()),
                proc_env: Some(BTreeMap::new()),
                secrets: None,
            },
            loadouts_home,
            loadouts_env: BTreeMap::new(),
        },
    )
    .await;
    Setup1 { _dir: dir, h, kit }
}

fn link_ship() -> Value {
    json!({ "kind": "link", "agent": "codex", "name": "ship", "link": "../../.claude/skills/ship" })
}

/* ---------- KitHub ---------- */

#[tokio::test]
async fn scans_its_own_machine_and_the_ssh_machine_it_is_via_and_broadcasts() {
    let mut t = setup(&manifest().to_string(), "mac", None, None).await;
    let info = t.kit.scan().await;
    assert_eq!(info["ok"], true);
    let machines: Vec<&Value> = info["machines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["machine"])
        .collect();
    assert_eq!(machines, ["mac", "gpd"]);
    assert_eq!(
        info["machines"][1]["seen"]["away"],
        "Tailscale SSH requires an additional check."
    );
    assert_eq!(info["machines"][0]["plan"], json!([link_ship()]));
    assert_eq!(t.kit.last_frame(), json!({ "type": "kit", "kit": info }));
}

#[tokio::test]
async fn a_machine_whose_spawn_fails_reads_away_and_the_scan_still_resolves() {
    // Rust's exec answers a command that cannot spawn with code 127 and the
    // error, where Bun's spawn throws
    let run =
        run_by(|host, _, _| (host == Some("gpd")).then(|| ExecResult::fail(127, "spawn failed")));
    let t = setup(&manifest().to_string(), "mac", None, Some(run)).await;
    let info = t.kit.scan().await;
    let seen: Vec<(Value, Value)> = info["machines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["machine"].clone(), m["seen"]["away"].clone()))
        .collect();
    assert_eq!(
        seen,
        [
            (json!("mac"), Value::Null),
            (json!("gpd"), json!("spawn failed"))
        ]
    );
}

#[tokio::test]
async fn apply_carries_out_the_plan_and_rescans_a_dry_run_changes_nothing() {
    let t = setup(&manifest().to_string(), "mac", None, None).await;
    t.kit.scan().await;
    let dry = t.kit.apply("mac", None, true).await.unwrap();
    assert_eq!(dry["done"].as_array().unwrap().len(), 1);
    assert_eq!(t.kit.plan("mac").len(), 1);
    let real = t.kit.apply("mac", None, false).await.unwrap();
    assert_eq!(real["failed"], json!([]));
    assert_eq!(t.kit.plan("mac"), Vec::<Value>::new());
}

#[tokio::test]
async fn routes_get_scan_apply_unknown_machine_400_away_machine_409() {
    let t = setup(&manifest().to_string(), "mac", None, None).await;
    t.kit.scan().await;
    assert_eq!(t.kit.route("GET", "/api/kit", None).await.0, StatusCode::OK);
    assert_eq!(
        t.kit.route("POST", "/api/kit/scan", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        t.kit
            .route("POST", "/api/kit/apply", Some(json!({ "machine": "nope" })))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        t.kit
            .route("POST", "/api/kit/apply", Some(json!({ "machine": "gpd" })))
            .await
            .0,
        StatusCode::CONFLICT
    );
    // a path that is not the kit's is not routed here
    assert_eq!(
        t.kit.route("GET", "/api/other", None).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_malformed_kit_json_is_an_error_with_no_machines_and_apply_refuses() {
    let t = setup("{ not json", "mac", None, None).await;
    let info = t.kit.scan().await;
    assert_eq!(info["ok"], false);
    assert_eq!(info["machines"], json!([]));
    assert_eq!(info["cells"], json!([]));
    assert!(info["error"].as_str().unwrap().contains("kit.json"));
    assert!(t.kit.apply("mac", None, false).await.is_err());
}

#[tokio::test]
async fn an_action_not_in_the_plan_is_refused() {
    let t = setup(&manifest().to_string(), "mac", None, None).await;
    t.kit.scan().await;
    let err = t
        .kit
        .apply(
            "mac",
            Some(json!([{ "kind": "remove", "agent": "codex", "name": "ship" }])),
            false,
        )
        .await
        .unwrap_err();
    assert!(
        err.message.contains("not in the current plan"),
        "{}",
        err.message
    );
}

/* ---------- KitHub loadouts ---------- */

fn loadout_names(info: &Value) -> Vec<String> {
    names(&info["loadouts"])
}

#[tokio::test]
async fn the_scan_carries_the_parsed_loadouts() {
    let t = setup(
        &with_loadouts().to_string(),
        "mac",
        Some("/home/eric"),
        None,
    )
    .await;
    let hub = &t.kit.s.runs.loadouts;
    assert!(hub.info().loadouts.is_empty());
    t.kit.scan().await;
    let names: Vec<String> = hub.info().loadouts.iter().map(|l| l.name.clone()).collect();
    assert_eq!(names, ["docs"]);
    assert_eq!(loadout_names(&t.kit.info()["loadouts"]), ["docs"]);
}

#[tokio::test]
async fn loadouts_carry_every_kit_server_by_name_and_read_here_only_for_the_ones_this_machine_gets()
{
    let t = setup(
        &with_loadouts().to_string(),
        "mac",
        Some("/home/eric"),
        None,
    )
    .await;
    let hub = &t.kit.s.runs.loadouts;
    assert!(hub.info().servers.is_empty());
    t.kit.scan().await;
    // sorted; canopy's own server is no card's to take; needy has an unset
    // secret, so a run would refuse it
    let servers = json!(hub.info().servers);
    assert_eq!(
        servers,
        json!([
            { "name": "elsewhere", "here": false },
            { "name": "needy", "here": false },
            { "name": "probe", "here": true },
        ])
    );
    assert_eq!(t.kit.info()["loadouts"]["servers"], servers);
    // names only: no definition, env or headers
    assert!(!servers.to_string().contains("LOADOUT_TEST_UNSET"));
}

#[tokio::test]
async fn a_backend_that_is_no_kit_machine_reads_every_server_away() {
    let t = setup(&with_loadouts().to_string(), "elsewhere", None, None).await;
    t.kit.scan().await;
    let here: Vec<bool> = t
        .kit
        .s
        .runs
        .loadouts
        .info()
        .servers
        .iter()
        .map(|x| x.here)
        .collect();
    assert_eq!(here, [false, false, false]);
}

#[tokio::test]
async fn a_backend_that_is_no_kit_machine_still_sends_the_loadouts_to_the_page() {
    let mut t = setup(&with_loadouts().to_string(), "elsewhere", None, None).await;
    let info = t.kit.scan().await;
    assert_eq!(t.kit.s.runs.loadouts.machine_name(), None);
    assert_eq!(info["machines"], json!([]));
    assert_eq!(loadout_names(&info["loadouts"]), ["docs"]);
    let sent = t.kit.last_frame();
    assert_eq!(sent["type"], "kit");
    assert_eq!(loadout_names(&sent["kit"]["loadouts"]), ["docs"]);
}

#[tokio::test]
async fn a_backend_that_is_no_kit_machine_reads_ok_with_no_error_left_from_before_it() {
    let mut t = setup("{ not json", "elsewhere", None, None).await;
    assert_eq!(t.kit.scan().await["ok"], false);
    write(
        &format!("{}/.claude/kit.json", t.h),
        &with_loadouts().to_string(),
    );
    let info = t.kit.scan().await;
    assert_eq!(info["ok"], true);
    assert_eq!(info["error"], Value::Null);
    assert_eq!(info["machines"], json!([]));
    assert_eq!(info["cells"], json!([]));
    assert_eq!(loadout_names(&info["loadouts"]), ["docs"]);
    assert_eq!(t.kit.last_frame(), json!({ "type": "kit", "kit": info }));
    // a first scan has no "not scanned yet" left in it either
    let fresh = setup(&with_loadouts().to_string(), "elsewhere", None, None).await;
    let first = fresh.kit.scan().await;
    assert_eq!(first["ok"], true);
    assert_eq!(first["error"], Value::Null);
}

#[tokio::test]
async fn a_kit_json_that_does_not_parse_leaves_no_loadouts_and_says_why() {
    let t = setup("{ not json", "mac", None, None).await;
    t.kit.scan().await;
    let hub = &t.kit.s.runs.loadouts;
    assert!(hub.info().loadouts.is_empty());
    // The TypeScript's loadouts carried the parse error too. This port's
    // LoadoutsHub marks a kit.json that is not JSON unread instead, and a
    // start or GET /api/loadouts answers 500 (loadouts.rs, runstart.rs).
    assert!(hub.unread());
    let errors = &t.kit.info()["loadouts"]["errors"];
    assert!(
        errors[0].as_str().unwrap().starts_with("kit.json: "),
        "{errors}"
    );
}

#[tokio::test]
async fn run_entry_builds_the_claude_entry_with_the_hosts_home() {
    let t = setup(
        &with_loadouts().to_string(),
        "mac",
        Some("/home/eric"),
        None,
    )
    .await;
    t.kit.scan().await;
    let hub = &t.kit.s.runs.loadouts;
    assert_eq!(hub.machine_name().as_deref(), Some("mac"));
    assert_eq!(
        hub.run_entry("probe"),
        Ok(json!({ "type": "stdio", "command": "/home/eric/bin/probe", "args": [] }))
    );
    assert_eq!(
        hub.run_entry("elsewhere"),
        Err("the kit does not put elsewhere on mac".into())
    );
    assert_eq!(
        hub.run_entry("nope"),
        Err("no server named nope in the kit".into())
    );
}

#[tokio::test]
async fn a_backend_that_is_no_kit_machine_gets_no_entry() {
    let t = setup(
        &with_loadouts().to_string(),
        "stranger",
        Some("/home/eric"),
        None,
    )
    .await;
    t.kit.scan().await;
    let hub = &t.kit.s.runs.loadouts;
    assert_eq!(hub.machine_name(), None);
    assert_eq!(
        hub.run_entry("probe"),
        Err("this backend is not a machine in kit.json".into())
    );
}

#[tokio::test]
async fn a_server_build_entry_refuses_answers_its_why_without_the_state() {
    let t = setup(
        &with_loadouts().to_string(),
        "mac",
        Some("/home/eric"),
        None,
    )
    .await;
    t.kit.scan().await;
    assert_eq!(
        t.kit.s.runs.loadouts.run_entry("needy"),
        Err("${env:LOADOUT_TEST_UNSET} is not set for canopy here".into())
    );
}

/* ---------- KitHub and MCP servers ---------- */

fn hand() -> Value {
    json!({ "type": "stdio", "command": "bunx", "args": ["-y", "@modelcontextprotocol/server-github"], "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "hand-literal-0x6b" } })
}

fn gh_def() -> KitMcpDef {
    KitMcpDef {
        command: Some("bunx".into()),
        args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
        url: None,
        env: vec!["GITHUB_PERSONAL_ACCESS_TOKEN".into()],
        headers: Vec::new(),
    }
}

fn mcp_manifest() -> Value {
    json!({
        "version": 1,
        "machines": { "mac": { "backend": "mac" } },
        "targets": [
            { "agent": "claude", "skills": "~/.claude/skills", "mode": "store", "mcp": { "file": "~/.claude.json", "format": "claude-json" } },
            { "agent": "codex", "skills": "~/.codex/skills", "mode": "link", "mcp": { "file": "~/.codex/config.toml", "format": "codex-toml" } },
        ],
        "skills": {},
        "mcp": {
            "github": { "command": "bunx", "args": ["-y", "@modelcontextprotocol/server-github"], "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "${secret:gh_token}" } },
            "excalidraw": { "command": "npx", "args": ["-y", "excalidraw-render"], "agents": ["claude"] },
        },
    })
}

fn store_info(allow: &[String], sink: &str) -> Value {
    json!({
        "ok": true, "error": null, "backend": "mac", "role": "reader", "head": "abc", "refused": null,
        "lock": if sink == "waiting" { "locked" } else { "open" }, "recipient": null,
        "secrets": [{
            "name": "gh_token", "allow": allow, "description": "", "tags": [],
            "created": "2026-10-14T12:00:00.000Z", "rotated": "2026-10-14T12:00:00.000Z",
            "to": ["mac", "mini"], "usedBy": ["mcp-github-mac"],
        }],
        "sinks": [{
            "id": "mcp-github-mac", "machine": "mac", "path": "/x", "format": "dotenv",
            "keys": { "GITHUB_PERSONAL_ACCESS_TOKEN": "gh_token" },
            "state": { "GITHUB_PERSONAL_ACCESS_TOKEN": sink }, "error": null,
        }],
        "proposals": [], "passkeys": [], "session": false, "firstPasskey": false, "gate": "", "unpushed": 0,
    })
}

/// no digits, so mask_entry leaves the path as it is
const HOST: &str = "/home/hostside";

struct Mcp {
    _dir: tempfile::TempDir,
    h: String,
    kit_path: String,
    kit: Kit,
    store: Arc<Store>,
}

impl Mcp {
    fn grants() -> Vec<String> {
        vec![
            format!("mcp:github#{}", mcp_hash(&gh_def())),
            "sink:mcp-github-mac".into(),
        ]
    }

    fn allow(&self, sink: &str) {
        self.store.set(store_info(&Self::grants(), sink));
    }

    fn claude_servers(&self) -> Value {
        read_json(&format!("{}/.claude.json", self.h))["mcpServers"].clone()
    }

    fn owned(&self) -> Value {
        read_json(&format!("{}/.claude/.canopy-kit-mcp.json", self.h))
    }

    fn github(&self, agent: &str) -> Option<Value> {
        self.kit.cell("mac", agent, "github", Some("mcp"))
    }
}

/// `setupMcp()`: a store that ignores the ownership file, a hand-made
/// github in claude's file, a fake claude, and a host home that is not the
/// scan's HOME, as on the mini (/home/eric beside /home/bun).
async fn setup_mcp(run: Option<Arc<HostRun>>) -> Mcp {
    let (dir, h) = scratch();
    let store_dir = format!("{h}/.claude");
    run_cmd(&["git", "init", "-q", "-b", "main", &store_dir]).await;
    std::fs::create_dir_all(format!("{store_dir}/skills")).unwrap();
    write(&format!("{store_dir}/bin/canopy-mcp-env"), "#!/bin/sh\n");
    std::fs::set_permissions(
        format!("{store_dir}/bin/canopy-mcp-env"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    write(
        &format!("{store_dir}/.gitignore"),
        "mcp-env/\n.canopy-kit-mcp.json\n",
    );
    std::fs::create_dir_all(format!("{h}/.codex/skills")).unwrap();
    write(&format!("{h}/.codex/config.toml"), "");
    write(
        &format!("{h}/.claude.json"),
        &json!({ "mcpServers": { "github": hand() } }).to_string(),
    );
    let kit_path = format!("{store_dir}/kit.json");
    write(&kit_path, &mcp_manifest().to_string());
    let store = Arc::new(Store::default());
    store.set(store_info(&[], "same"));
    let kit = hub_at(
        &h,
        &kit_path,
        Over {
            me: "mac",
            deps: KitDeps {
                env: vec![
                    ("HOME".into(), h.clone()),
                    ("KIT_CLAUDE".into(), fake_claude(&h)),
                ],
                run: Some(run.unwrap_or_else(|| run_by(|_, _, _| None))),
                host_home: Some(HOST.into()),
                proc_env: Some(BTreeMap::new()),
                secrets: Some(store.read()),
            },
            loadouts_home: HOST.into(),
            loadouts_env: BTreeMap::new(),
        },
    )
    .await;
    Mcp {
        _dir: dir,
        h,
        kit_path,
        kit,
        store,
    }
}

async fn run_cmd(cmd: &[&str]) {
    run(cmd).await;
}

fn wrapper() -> Value {
    json!({ "command": format!("{HOST}/.claude/bin/canopy-mcp-env"), "args": ["github", "--", "bunx", "-y", "@modelcontextprotocol/server-github"] })
}

/// `toMatchObject`: every key `want` names has the same value in `got`.
fn matches(got: &Value, want: &Value) -> bool {
    match (got, want) {
        (Value::Object(g), Value::Object(w)) => w
            .iter()
            .all(|(k, v)| g.get(k).is_some_and(|x| matches(x, v))),
        _ => got == want,
    }
}

#[tokio::test]
async fn cells_and_plans_carry_servers_kit_info_holds_no_raw_entry_the_allow_sheet_gets_names_and_the_hash()
 {
    let mut t = setup_mcp(None).await;
    let info = t.kit.scan().await;
    assert_eq!(info["machines"][0]["seen"]["away"], Value::Null);
    assert_eq!(t.github("claude").unwrap()["state"], "not-allowed");
    assert_eq!(
        t.kit
            .cell("mac", "claude", "excalidraw", Some("mcp"))
            .unwrap()["state"],
        "missing"
    );
    assert!(
        t.kit
            .plan("mac")
            .contains(&json!({ "kind": "mcp-set", "agent": "claude", "name": "excalidraw" }))
    );
    assert_eq!(info["machines"][0]["home"], HOST);
    assert_ne!(info["machines"][0]["seen"]["home"], HOST);
    assert_eq!(
        info["mcp"],
        json!([{
            "name": "github", "def": gh_def(), "hash": mcp_hash(&gh_def()),
            "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "gh_token" }, "headers": {}, "machines": ["mac"],
        }])
    );
    assert!(!info.to_string().contains("hand-literal-0x6b"));
    assert!(
        !json!(t.kit.kit_frames())
            .to_string()
            .contains("hand-literal-0x6b")
    );
}

#[tokio::test]
async fn an_allowance_landing_in_the_store_republishes_the_kit_and_only_then_can_github_be_adopted()
{
    let t = setup_mcp(None).await;
    t.kit.scan().await;
    let adopt = json!({ "machine": "mac", "agent": "claude", "names": ["github"] });
    let early = t
        .kit
        .route("POST", "/api/kit/adopt", Some(adopt.clone()))
        .await;
    assert_eq!(early.0, StatusCode::CONFLICT);
    assert!(early.1.contains("not allowed"), "{}", early.1);
    t.allow("same");
    t.kit.republish().await;
    assert_eq!(t.github("claude").unwrap()["state"], "adoptable");
    let r = t.kit.route("POST", "/api/kit/adopt", Some(adopt)).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    assert!(
        matches(&t.claude_servers()["github"], &wrapper()),
        "{}",
        t.claude_servers()
    );
    assert!(matches(
        &t.github("claude").unwrap(),
        &json!({ "state": "ok", "restore": true })
    ));
    let back = t
        .kit
        .route(
            "POST",
            "/api/kit/restore",
            Some(json!({ "machine": "mac", "agent": "claude", "name": "github" })),
        )
        .await;
    assert_eq!(back.0, StatusCode::OK, "{}", back.1);
    assert_eq!(t.claude_servers()["github"], hand());
}

#[tokio::test]
async fn an_unlock_that_brings_the_sink_to_same_republishes_the_kit_and_only_then_can_github_be_adopted()
 {
    let mut t = setup_mcp(None).await;
    t.allow("waiting");
    t.kit.scan().await;
    assert!(matches(
        &t.github("claude").unwrap(),
        &json!({ "state": "no-sink", "why": "waiting for unlock" })
    ));
    let early = t
        .kit
        .route(
            "POST",
            "/api/kit/adopt",
            Some(json!({ "machine": "mac", "agent": "claude", "names": ["github"] })),
        )
        .await;
    assert_eq!(early.0, StatusCode::CONFLICT);
    assert!(early.1.contains("waiting for unlock"), "{}", early.1);
    t.allow("same");
    let before = t.kit.kit_frames().len();
    t.kit.republish().await;
    assert_eq!(t.kit.kit_frames().len(), before + 1);
    assert_eq!(t.github("claude").unwrap()["state"], "adoptable");
}

#[tokio::test]
async fn the_preview_masks_the_hand_made_entrys_values() {
    let t = setup_mcp(None).await;
    t.allow("same");
    t.kit.scan().await;
    let (status, text) = t
        .kit
        .route(
            "GET",
            "/api/kit/preview?machine=mac&agent=claude&name=github",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let p: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(p["state"], "adoptable");
    assert!(
        matches(
            &p["have"],
            &json!({ "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "•••" } })
        ),
        "{p}"
    );
    assert!(matches(&p["want"], &wrapper()), "{p}");
    assert!(!text.contains("hand-literal-0x6b"));
}

#[tokio::test]
async fn apply_all_writes_what_it_plans_and_leaves_an_adoptable_hand_made_entry_alone() {
    let t = setup_mcp(None).await;
    t.allow("same");
    t.kit.scan().await;
    assert_eq!(t.github("claude").unwrap()["state"], "adoptable");
    let (_, r) = t
        .kit
        .route_json("POST", "/api/kit/apply", Some(json!({ "machine": "mac" })))
        .await;
    let touches = |a: &Value| a["agent"] == "claude" && a["name"] == "github";
    assert!(!r["done"].as_array().unwrap().iter().any(touches), "{r}");
    assert!(
        !r["failed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| touches(&f["action"])),
        "{r}"
    );
    assert!(
        r["done"]
            .as_array()
            .unwrap()
            .contains(&json!({ "kind": "mcp-set", "agent": "claude", "name": "excalidraw" }))
    );
    assert_eq!(t.claude_servers()["github"], hand());
    assert_eq!(
        t.claude_servers()["excalidraw"],
        json!({ "type": "stdio", "command": "npx", "args": ["-y", "excalidraw-render"] })
    );
    assert_eq!(t.github("claude").unwrap()["state"], "adoptable");
}

#[tokio::test]
async fn adopt_put_back_and_the_preview_refuse_what_is_not_there() {
    let t = setup_mcp(None).await;
    t.kit.scan().await;
    let post = |path: &'static str, body: Value| {
        let kit = &t.kit;
        async move { kit.route("POST", path, Some(body)).await.0 }
    };
    assert_eq!(
        post("/api/kit/adopt", json!({ "machine": "mac" })).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post(
            "/api/kit/adopt",
            json!({ "machine": "nope", "agent": "claude" })
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post(
            "/api/kit/adopt",
            json!({ "machine": "mac", "agent": "claude", "names": "github" })
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post(
            "/api/kit/adopt",
            json!({ "machine": "mac", "agent": "claude", "names": ["nope"] })
        )
        .await,
        StatusCode::CONFLICT
    );
    assert_eq!(
        post(
            "/api/kit/restore",
            json!({ "machine": "mac", "agent": "claude" })
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post(
            "/api/kit/restore",
            json!({ "machine": "mac", "agent": "claude", "name": "github" })
        )
        .await,
        StatusCode::CONFLICT
    );
    assert_eq!(
        t.kit
            .route(
                "GET",
                "/api/kit/preview?machine=mac&agent=claude&name=nope",
                None
            )
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    // adopt and put back are never in a plan, so apply refuses them
    assert_eq!(
        post(
            "/api/kit/apply",
            json!({ "machine": "mac", "actions": [{ "kind": "mcp-adopt", "agent": "claude", "name": "github" }] })
        )
        .await,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn two_adopts_that_overlap_on_one_machine_both_keep_their_hand_made_entries() {
    let t = setup_mcp(None).await;
    write(
        &format!("{}/.codex/config.toml", t.h),
        "[mcp_servers.github]\ncommand = \"bunx\"\nargs = [\"-y\", \"@modelcontextprotocol/server-github\"]\n",
    );
    t.allow("same");
    t.kit.scan().await;
    let s = &t.kit.s;
    let (a, b) = tokio::join!(
        s.kit.adopt(s, "mac", "claude", Some(vec!["github".into()])),
        s.kit.adopt(s, "mac", "codex", Some(vec!["github".into()])),
    );
    assert_eq!((a.unwrap().failed.len(), b.unwrap().failed.len()), (0, 0));
    let owned = t.owned();
    assert_eq!(
        owned["placed"],
        json!({ "claude": ["github"], "codex": ["github"] })
    );
    let keys = |agent: &str| -> Vec<String> {
        owned["adoptedFrom"][agent]
            .as_object()
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default()
    };
    assert_eq!(keys("claude"), ["github"]);
    assert_eq!(keys("codex"), ["github"]);
}

#[tokio::test]
async fn an_apply_that_overlaps_an_adopt_keeps_the_adopts_record_and_a_refused_call_does_not_stop_the_next()
 {
    let t = setup_mcp(None).await;
    t.allow("same");
    t.kit.scan().await;
    let s = &t.kit.s;
    let (bad, a, b) = tokio::join!(
        s.kit.adopt(s, "mac", "claude", Some(vec!["nope".into()])),
        s.kit.adopt(s, "mac", "claude", Some(vec!["github".into()])),
        s.kit.apply(s, "mac", None, false),
    );
    assert!(bad.is_err());
    assert!(a.is_ok(), "{:?}", a.err().map(|e| e.message));
    assert!(b.is_ok(), "{:?}", b.err().map(|e| e.message));
    let owned = t.owned();
    assert_eq!(
        owned["placed"]["claude"],
        json!(["canopy", "excalidraw", "github"])
    );
    let keys: Vec<String> = owned["adoptedFrom"]["claude"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert_eq!(keys, ["github"]);
}

#[tokio::test]
async fn adopt_and_adopt_all_are_refused_while_dotclaude_does_not_ignore_the_ownership_file() {
    let t = setup_mcp(None).await;
    write(&format!("{}/.claude/.gitignore", t.h), "mcp-env/\n");
    t.allow("same");
    t.kit.scan().await;
    for body in [
        json!({ "machine": "mac", "agent": "claude", "names": ["github"] }),
        json!({ "machine": "mac", "agent": "claude" }),
    ] {
        let (status, text) = t.kit.route("POST", "/api/kit/adopt", Some(body)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(
            text.contains("dotclaude does not ignore .canopy-kit-mcp.json here"),
            "{text}"
        );
    }
    assert_eq!(t.claude_servers()["github"], hand());
}

#[tokio::test]
async fn an_mcp_scan_that_fails_paints_each_server_the_reason_instead_of_an_empty_table() {
    let run = run_by(|_, cmd, _| {
        (cmd.get(3).map(String::as_str) == Some("kit-mcp-scan")).then(|| ExecResult {
            code: 2,
            stdout: String::new(),
            stderr: "sh: base64: not found\n".into(),
        })
    });
    let t = setup_mcp(Some(run)).await;
    let info = t.kit.scan().await;
    let servers: Vec<Value> = info["cells"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["kind"] == "mcp")
        .cloned()
        .collect();
    let mut seen: Vec<String> = servers
        .iter()
        .map(|c| {
            format!(
                "{}/{} {}",
                c["agent"].as_str().unwrap(),
                c["skill"].as_str().unwrap(),
                c["state"].as_str().unwrap()
            )
        })
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            "claude/canopy away",
            "claude/excalidraw away",
            "claude/github away",
            "codex/canopy away",
            "codex/github away"
        ]
    );
    assert_eq!(
        servers[0]["why"],
        "the MCP scan failed: sh: base64: not found"
    );
    let mcp_plan: Vec<Value> = t
        .kit
        .plan("mac")
        .into_iter()
        .filter(|a| a["kind"].as_str().is_some_and(|k| k.starts_with("mcp-")))
        .collect();
    assert_eq!(mcp_plan, Vec::<Value>::new());
}

#[tokio::test]
async fn the_hosts_home_is_what_the_kit_writes_the_scan_still_reads_under_home() {
    let t = setup_mcp(None).await;
    t.allow("same");
    let info = t.kit.scan().await;
    assert_eq!(info["machines"][0]["home"], HOST);
    assert_eq!(info["machines"][0]["seen"]["home"], t.h.as_str());
    let (_, p) = t
        .kit
        .route_json(
            "GET",
            "/api/kit/preview?machine=mac&agent=claude&name=github",
            None,
        )
        .await;
    // the hand-made entry came from HOME's .claude.json, the planned wrapper
    // from the host's home
    assert_eq!(p["have"]["command"], "bunx");
    assert_eq!(
        p["want"]["command"],
        format!("{HOST}/.claude/bin/canopy-mcp-env")
    );
}

#[tokio::test]
async fn a_republish_that_waits_on_the_store_while_kit_json_changes_leaves_the_new_kits_plan() {
    let t = setup_mcp(None).await;
    t.kit.scan().await;
    let release = t.store.hold();
    let asked = t.store.reads();
    let s = Arc::clone(&t.kit.s);
    let late = tokio::spawn(async move { s.kit.republish(&s).await });
    t.store.asked(asked + 1).await;
    // kit.json drops excalidraw and gains fetch while that republish waits
    let mut m = mcp_manifest();
    m["mcp"].as_object_mut().unwrap().remove("excalidraw");
    m["mcp"]["fetch"] =
        json!({ "command": "uvx", "args": ["mcp-server-fetch"], "agents": ["claude"] });
    write(&t.kit_path, &m.to_string());
    t.kit.scan().await;
    release.send(store_info(&[], "same")).unwrap();
    late.await.unwrap();
    let mcp: Vec<String> = t
        .kit
        .cells()
        .into_iter()
        .filter(|c| c["kind"] == "mcp" && c["agent"] == "claude")
        .filter_map(|c| c["skill"].as_str().map(str::to_string))
        .collect();
    assert!(mcp.contains(&"fetch".into()), "{mcp:?}");
    assert!(!mcp.contains(&"excalidraw".into()), "{mcp:?}");
    let plan = t.kit.plan("mac");
    assert!(plan.contains(&json!({ "kind": "mcp-set", "agent": "claude", "name": "fetch" })));
    assert!(!plan.contains(&json!({ "kind": "mcp-set", "agent": "claude", "name": "excalidraw" })));
    assert_eq!(
        t.kit
            .route(
                "GET",
                "/api/kit/preview?machine=mac&agent=claude&name=excalidraw",
                None
            )
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        t.kit
            .route(
                "GET",
                "/api/kit/preview?machine=mac&agent=claude&name=fetch",
                None
            )
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn two_publishes_that_answer_out_of_order_leave_the_newer_ones_result() {
    let t = setup_mcp(None).await;
    t.kit.scan().await;
    let allowed = store_info(&Mcp::grants(), "same");
    let asked = t.store.reads();
    let release_older = t.store.hold();
    let s = Arc::clone(&t.kit.s);
    let older = tokio::spawn(async move { s.kit.republish(&s).await });
    t.store.asked(asked + 1).await;
    let release_newer = t.store.hold();
    let s = Arc::clone(&t.kit.s);
    let newer = tokio::spawn(async move { s.kit.republish(&s).await });
    t.store.asked(asked + 2).await;
    release_newer.send(allowed).unwrap();
    newer.await.unwrap();
    release_older.send(store_info(&[], "same")).unwrap();
    older.await.unwrap();
    assert_eq!(t.github("claude").unwrap()["state"], "adoptable");
}

/* ---------- skill adopt, put back and tools (phase 3 part B) ---------- */

struct B {
    _dirs: (tempfile::TempDir, tempfile::TempDir),
    mac: String,
    gpd: String,
    kit: Kit,
    hosts: Arc<Mutex<Vec<Option<String>>>>,
}

impl B {
    /// A codex skill cell, or a tool's on any agent.
    fn cell(&self, machine: &str, skill: &str, tool: bool) -> Option<Value> {
        if tool {
            self.kit
                .cells()
                .into_iter()
                .find(|c| c["machine"] == machine && c["skill"] == skill && c["kind"] == "tool")
        } else {
            self.kit.cell(machine, "codex", skill, None)
        }
    }
}

fn all_os(line: &str) -> Value {
    json!({ "darwin": line, "arch": line, "debian": line })
}

/// `setupB()`: the mac and gpd each on a scratch home holding ship; gpd
/// runs here on its own home, as ssh would run it there. The tests may run
/// in a container themselves, so each machine says whether it is one.
async fn setup_b(tools: Value, container: &str) -> B {
    let (mac_dir, mac) = scratch();
    let (gpd_dir, gpd) = scratch();
    home_with_ship(&mac).await;
    home_with_ship(&gpd).await;
    let mut m = manifest();
    m["tools"] = tools;
    let kit_path = format!("{mac}/.claude/kit.json");
    write(&kit_path, &m.to_string());
    let hosts: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
    let seen = Arc::clone(&hosts);
    let gpd_home = gpd.clone();
    let run = run_by(move |host, _, opts| {
        seen.lock().unwrap().push(host.map(str::to_string));
        if host == Some("gpd") {
            opts.env = vec![
                ("HOME".into(), gpd_home.clone()),
                ("KIT_CONTAINER".into(), "0".into()),
            ];
        }
        None
    });
    let kit = hub_at(
        &mac,
        &kit_path,
        Over {
            me: "mac",
            deps: KitDeps {
                env: vec![
                    ("HOME".into(), mac.clone()),
                    ("KIT_CONTAINER".into(), container.into()),
                ],
                run: Some(run),
                host_home: Some(mac.clone()),
                proc_env: Some(BTreeMap::new()),
                secrets: None,
            },
            loadouts_home: mac.clone(),
            loadouts_env: BTreeMap::new(),
        },
    )
    .await;
    B {
        _dirs: (mac_dir, gpd_dir),
        mac,
        gpd,
        kit,
        hosts,
    }
}

#[tokio::test]
async fn adopt_over_ssh_moves_gpds_hand_made_skill_aside_and_links_put_back_brings_it_back() {
    let t = setup_b(json!({}), "0").await;
    write(
        &format!("{}/.codex/skills/ship/SKILL.md", t.gpd),
        "gpd's own",
    );
    t.kit.scan().await;
    assert_eq!(t.cell("gpd", "ship", false).unwrap()["state"], "adoptable");
    // never in a plan, so apply all leaves it alone
    assert_eq!(t.kit.plan("gpd"), Vec::<Value>::new());
    let body = json!({ "machine": "gpd", "agent": "codex", "name": "ship" });
    let (status, r) = t
        .kit
        .route_json("POST", "/api/kit/skill-adopt", Some(body.clone()))
        .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["failed"], json!([]));
    assert!(t.hosts.lock().unwrap().contains(&Some("gpd".into())));
    assert_eq!(
        read(&format!(
            "{}/.codex/.canopy-kit-adopted/ship/SKILL.md",
            t.gpd
        )),
        "gpd's own"
    );
    assert!(matches(
        &t.cell("gpd", "ship", false).unwrap(),
        &json!({ "state": "ok", "restore": true })
    ));
    assert_eq!(
        t.kit
            .route("POST", "/api/kit/skill-adopt", Some(body.clone()))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let (_, back) = t
        .kit
        .route_json("POST", "/api/kit/skill-restore", Some(body))
        .await;
    assert_eq!(back["failed"], json!([]), "{back}");
    assert_eq!(
        read(&format!("{}/.codex/skills/ship/SKILL.md", t.gpd)),
        "gpd's own"
    );
    let cell = t.cell("gpd", "ship", false).unwrap();
    assert_eq!(cell["state"], "adoptable");
    assert_eq!(cell.get("restore"), None);
}

#[tokio::test]
async fn adopt_and_put_back_are_refused_where_the_cell_does_not_offer_them_and_an_adopt_is_never_an_apply_action()
 {
    let t = setup_b(json!({}), "0").await;
    t.kit.scan().await;
    let body = json!({ "machine": "mac", "agent": "codex", "name": "ship" });
    assert_eq!(
        t.kit
            .route("POST", "/api/kit/skill-adopt", Some(body.clone()))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        t.kit
            .route("POST", "/api/kit/skill-restore", Some(body))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        t.kit
            .route(
                "POST",
                "/api/kit/skill-adopt",
                Some(json!({ "machine": "mac", "agent": "codex" }))
            )
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let err = t
        .kit
        .apply(
            "mac",
            Some(json!([{ "kind": "skill-adopt", "agent": "codex", "name": "ship", "link": "../../.claude/skills/ship" }])),
            false,
        )
        .await
        .unwrap_err();
    assert!(
        err.message.contains("not in the current plan"),
        "{}",
        err.message
    );
}

#[tokio::test]
async fn apply_takes_one_cells_actions_alone() {
    let t = setup_b(json!({}), "0").await;
    write(&format!("{}/.claude/skills/desk/SKILL.md", t.mac), "x");
    commit_all(&format!("{}/.claude", t.mac), "desk").await;
    t.kit.scan().await;
    assert_eq!(t.kit.plan("mac").len(), 2);
    let r = t
        .kit
        .apply(
            "mac",
            Some(json!([{ "kind": "link", "agent": "codex", "name": "desk", "link": "../../.claude/skills/desk" }])),
            false,
        )
        .await
        .unwrap();
    assert_eq!(r["done"].as_array().unwrap().len(), 1);
    assert_eq!(t.kit.plan("mac"), [link_ship()]);
}

#[tokio::test]
async fn tools_a_missing_tool_installs_from_its_line_and_checks_again_ok_sudo_and_unknown_tools_are_refused()
 {
    let t = setup_b(
        json!({
            "marker": { "check": "[ -f \"$HOME/installed\" ] || exit 127", "install": all_os("touch \"$HOME/installed\"") },
            "rooted": { "check": "kit-no-such-tool-x9", "install": all_os("sudo pacman -S --noconfirm x9") },
            "fine": { "check": "true" },
        }),
        "0",
    )
    .await;
    t.kit.scan().await;
    assert!(matches(
        &t.cell("mac", "marker", true).unwrap(),
        &json!({ "state": "missing", "install": "touch \"$HOME/installed\"" })
    ));
    assert!(matches(
        &t.cell("mac", "rooted", true).unwrap(),
        &json!({ "state": "missing", "sudo": true })
    ));
    assert_eq!(t.cell("mac", "fine", true).unwrap()["state"], "ok");
    // gpd's tools come from its own run
    assert_eq!(t.cell("gpd", "fine", true).unwrap()["state"], "ok");
    let refused = |body: Value, status: StatusCode, text: &'static str| {
        let kit = &t.kit;
        async move {
            let (got, r) = kit.route_json("POST", "/api/kit/install", Some(body)).await;
            assert_eq!(got, status, "{r}");
            assert!(r["error"].as_str().unwrap().contains(text), "{r}");
        }
    };
    refused(
        json!({ "machine": "mac", "tool": "rooted", "line": "sudo pacman -S --noconfirm x9" }),
        StatusCode::CONFLICT,
        "uses sudo",
    )
    .await;
    refused(
        json!({ "machine": "mac", "tool": "nope", "line": "x" }),
        StatusCode::NOT_FOUND,
        "not a tool kit.json lists",
    )
    .await;
    refused(
        json!({ "machine": "mac", "tool": "fine", "line": "true" }),
        StatusCode::CONFLICT,
        "nothing to install",
    )
    .await;
    refused(
        json!({ "machine": "mac", "tool": "marker", "line": "touch \"$HOME/other\"" }),
        StatusCode::CONFLICT,
        "has changed since it was shown",
    )
    .await;
    refused(
        json!({ "machine": "mac", "tool": "marker" }),
        StatusCode::BAD_REQUEST,
        "required",
    )
    .await;
    let (status, r) = t
        .kit
        .route_json(
            "POST",
            "/api/kit/install",
            Some(
                json!({ "machine": "mac", "tool": "marker", "line": "touch \"$HOME/installed\"" }),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["code"], 0);
    assert!(std::path::Path::new(&format!("{}/installed", t.mac)).exists());
    assert_eq!(t.cell("mac", "marker", true).unwrap()["state"], "ok");
    // never part of apply all
    assert!(t.kit.plan("mac").iter().all(|a| a["kind"] == "link"));
}

#[tokio::test]
async fn tools_a_machine_that_checks_in_a_container_shows_its_line_and_refuses_the_install() {
    let t = setup_b(
        json!({ "marker": { "check": "[ -f \"$HOME/installed\" ] || exit 127", "install": all_os("touch \"$HOME/installed\"") } }),
        "1",
    )
    .await;
    t.kit.scan().await;
    assert!(matches(
        &t.cell("mac", "marker", true).unwrap(),
        &json!({ "state": "missing", "container": true })
    ));
    // gpd is a host, so its line still runs
    assert_eq!(
        t.cell("gpd", "marker", true).unwrap().get("container"),
        None
    );
    let (status, r) = t
        .kit
        .route_json(
            "POST",
            "/api/kit/install",
            Some(
                json!({ "machine": "mac", "tool": "marker", "line": "touch \"$HOME/installed\"" }),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .contains("add marker to the image"),
        "{r}"
    );
    assert!(!std::path::Path::new(&format!("{}/installed", t.mac)).exists());
}
