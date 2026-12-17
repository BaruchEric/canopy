//! src/server/equip-defaults.test.ts: a default loadout and the kit's
//! providers on a backend (FR-069), over real HTTP on a server whose gate
//! enforces. A scratch kit.json whose machine `here` is this backend, with
//! providers in each state a backend can find them in and a `defaults` block
//! naming a loadout per repo, per machine and for everything else.
//!
//! Each case has a server of its own, scanned once (`loadout.rs` says how
//! the kit, the home and a saved route reach it).

use super::loadout::{Kitted, id_of, serve_kit};
use super::*;
use std::os::unix::fs::PermissionsExt;

async fn serve_defaults() -> Kitted {
    serve_kit(
        &["app", "tools/one", "tools/two", "plain"],
        |scratch| {
            // a provider this machine keeps by hand, which the kit must not
            // write over
            use std::os::unix::fs::OpenOptionsExt;
            let providers = format!("{scratch}/config/providers");
            std::fs::create_dir_all(&providers).unwrap();
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .mode(0o600)
                .open(format!("{providers}/handp.json"))
                .unwrap();
            std::io::Write::write_all(
                &mut f,
                b"{\"env\":{\"ANTHROPIC_BASE_URL\":\"http://hand\"}}\n",
            )
            .unwrap();
        },
        |scratch, me| {
            json!({
                "version": 1,
                "machines": { "here": { "backend": me }, "far": { "backend": "nobody-here" } },
                "targets": [{ "agent": "claude", "skills": format!("{scratch}/store/skills"), "mode": "store" }],
                "skills": {},
                "providers": {
                    "gw": { "note": "a gateway", "settings": { "env": { "ANTHROPIC_BASE_URL": "http://gw:4000", "ANTHROPIC_MODEL": "big" } } },
                    "needsenv": { "settings": { "env": { "ANTHROPIC_AUTH_TOKEN": "${env:EQUIP_TEST_UNSET}" } } },
                    "farp": { "machines": ["far"], "settings": { "env": { "ANTHROPIC_BASE_URL": "http://far" } } },
                    "handp": { "settings": { "env": { "ANTHROPIC_BASE_URL": "http://kit" } } },
                    "or": { "harness": "codex" },
                },
                "loadouts": {
                    "docs": { "model": "haiku", "effort": "low" },
                    "feature": { "model": "opus", "effort": "high" },
                    "cx": { "harness": "codex", "effort": "low" },
                    "gwy": { "model": "sonnet", "provider": "gw" },
                    "far": { "provider": "farp" },
                },
                "defaults": {
                    "loadout": "feature",
                    "machines": { "here": "docs" },
                    "repos": { "app": "cx", "tools/*": "gwy", "tools/two": "none" },
                },
            })
        },
    )
    .await
}

fn providers(k: &Kitted) -> String {
    format!("{}/providers", k.config())
}

async fn resolve(k: &Kitted, query: &str) -> (u16, Value) {
    let (status, text) = k
        .get(&format!("/api/loadouts/resolve?{query}"), &k.cli)
        .await;
    (status, json_of(&text))
}

// providers from kit.json

#[tokio::test]
async fn the_loadouts_carry_the_defaults_the_machine_and_each_providers_state_here() {
    let k = serve_defaults().await;
    let info = k.loadouts().await;
    assert_eq!(info["errors"], json!([]));
    assert_eq!(info["machine"], "here");
    assert_eq!(
        info["defaults"],
        json!({ "loadout": "feature", "machines": { "here": "docs" }, "repos": { "app": "cx", "tools/*": "gwy", "tools/two": "none" } })
    );
    let all = info["providers"].as_array().unwrap();
    assert_eq!(all.len(), 5);
    let state = |id: &str| all.iter().find(|p| p["id"] == id).unwrap().clone();
    assert_eq!(state("gw")["state"], "ok");
    assert_eq!(state("needsenv")["state"], "unresolved");
    assert_eq!(state("farp")["state"], "off");
    assert_eq!(state("handp")["state"], "hand");
    assert_eq!(state("or")["state"], "declared");
    // names only: a value never goes to the page
    assert!(!info["providers"].to_string().contains("http://gw:4000"));
    assert_eq!(state("gw")["central"], true);
    assert_eq!(
        state("gw")["keys"],
        json!(["env", "env.ANTHROPIC_BASE_URL", "env.ANTHROPIC_MODEL"])
    );
    assert_eq!(
        state("needsenv")["why"],
        "the backend's env does not set EQUIP_TEST_UNSET"
    );
}

#[tokio::test]
async fn a_central_provider_is_written_here_at_0600_and_recorded_a_hand_file_is_left_as_it_was() {
    let k = serve_defaults().await;
    let dir = providers(&k);
    let file = format!("{dir}/gw.json");
    assert_eq!(
        json_of(&std::fs::read_to_string(&file).unwrap()),
        json!({ "env": { "ANTHROPIC_BASE_URL": "http://gw:4000", "ANTHROPIC_MODEL": "big" } })
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!std::path::Path::new(&format!("{dir}/farp.json")).exists());
    assert!(!std::path::Path::new(&format!("{dir}/needsenv.json")).exists());
    assert!(
        std::fs::read_to_string(format!("{dir}/handp.json"))
            .unwrap()
            .contains("http://hand")
    );
    let record = json_of(&std::fs::read_to_string(format!("{dir}/.canopy-kit.json")).unwrap());
    let written: Vec<&String> = record["written"].as_object().unwrap().keys().collect();
    assert_eq!(written, ["gw"]);
    // a second scan finds nothing to write and leaves the hand file alone
    k.rescan().await;
    assert!(
        std::fs::read_to_string(format!("{dir}/handp.json"))
            .unwrap()
            .contains("http://hand")
    );
    let again = k.loadouts().await;
    let gw = again["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "gw")
        .unwrap()
        .clone();
    assert_eq!(gw["state"], "ok");
}

// a start that names no loadout

#[tokio::test]
async fn takes_the_repos_default_and_says_where_it_came_from() {
    let k = serve_defaults().await;
    let (status, got) = k.try_start(json!({}), "app").await;
    assert_eq!(status, 201, "{got}");
    assert_eq!(got["harness"], "codex");
    assert_eq!(got["equip"]["loadout"], "cx");
    assert_eq!(
        got["equip"]["from"],
        json!({ "from": "repo", "key": "app" })
    );
    k.stop().await;
}

#[tokio::test]
async fn a_glob_matches_an_exact_none_stops_it_and_the_machines_comes_next() {
    let k = serve_defaults().await;
    let (_, one) = k.try_start(json!({}), "tools/one").await;
    assert_eq!(one["equip"]["loadout"], "gwy", "{one}");
    assert_eq!(one["equip"]["provider"], "gw");
    assert_eq!(
        one["equip"]["from"],
        json!({ "from": "repo", "key": "tools/*" })
    );
    // the keys in the order the Bun server writes them, which a landing
    // record copies
    let keys: Vec<&String> = one["equip"].as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "loadout", "model", "effort", "skills", "mcp", "off", "provider", "from"
        ]
    );
    let (ctx, _) = k.driver_of(id_of(&one)).await;
    assert_eq!(ctx.agent["provider"], "gw");
    // the run's one settings file is the provider's with the loadout's skills laid over
    let settings =
        json_of(&std::fs::read_to_string(ctx.spec.settings.as_deref().unwrap()).unwrap());
    assert_eq!(settings["env"]["ANTHROPIC_BASE_URL"], "http://gw:4000");

    let (status, two) = k.try_start(json!({}), "tools/two").await;
    assert_eq!(status, 201, "{two}");
    assert!(two.get("equip").is_none());

    let (_, plain) = k.try_start(json!({}), "plain").await;
    assert_eq!(plain["equip"]["loadout"], "docs", "{plain}");
    assert_eq!(
        plain["equip"]["from"],
        json!({ "from": "machine", "key": "here" })
    );
    k.stop().await;
}

#[tokio::test]
async fn a_starts_own_pick_beats_the_default_and_none_takes_none() {
    let k = serve_defaults().await;
    let picked = k.go(json!({ "loadout": "feature" })).await;
    assert_eq!(picked["equip"]["loadout"], "feature");
    assert!(picked["equip"].get("from").is_none());
    let (status, none) = k.try_start(json!({ "loadout": "none" }), "app").await;
    assert_eq!(status, 201, "{none}");
    assert!(none.get("equip").is_none());
    k.stop().await;
}

#[tokio::test]
async fn a_default_the_start_cannot_run_is_passed_over_plan_then_build_skips_the_codex_one() {
    let k = serve_defaults().await;
    let (status, got) = k.try_start(json!({ "action": "propose" }), "app").await;
    assert_eq!(status, 201, "{got}");
    assert_eq!(got["equip"]["loadout"], "docs");
    assert_eq!(
        got["equip"]["from"],
        json!({ "from": "machine", "key": "here" })
    );
    let (_, why) = resolve(&k, "id=app&action=propose").await;
    assert_eq!(
        why,
        json!({ "name": "docs", "from": "machine", "key": "here", "skipped": ["repo app: cx runs codex; plan, then build needs Claude Code"] })
    );
    k.stop().await;
}

#[tokio::test]
async fn a_repos_own_route_beats_the_machines_default_and_kit_jsons() {
    let k = serve_defaults().await;
    // the route holds canopy's tools, which a default loadout without them used to drop
    let codex = json!({ "harness": "codex", "model": "default", "effort": "default", "yolo": false, "extra": "", "canopyTools": true });
    let plain = format!("{}/plain", k.scratch);
    let mut agents = serde_json::Map::new();
    agents.insert(plain, json!({ "all": codex }));
    k.set_config(json!({ "agents": agents }));
    let (status, got) = k.try_start(json!({}), "plain").await;
    assert_eq!(status, 201, "{got}");
    assert_eq!(got["harness"], "codex");
    assert!(got.get("equip").is_none());
    assert_eq!(got["canopyTools"], true);
    let (_, why) = resolve(&k, "id=plain&action=ask").await;
    assert_eq!(
        why,
        json!({ "name": null, "from": null, "skipped": ["machine here: docs gives way to the repo's route", "default: feature gives way to the repo's route"] })
    );
    // a loadout the start names still beats the route
    let (_, named) = k.try_start(json!({ "loadout": "docs" }), "plain").await;
    assert_eq!(named["harness"], "claude", "{named}");
    assert_eq!(named["equip"]["loadout"], "docs");
    // with the route gone the machine's default is back
    k.set_config(json!({}));
    let (_, back) = resolve(&k, "id=plain").await;
    assert_eq!(back["name"], "docs");
    k.stop().await;
}

// FR-091: a chat opened in place of an agent's shell names its harness or
// profile, as the shell's own start does
#[tokio::test]
async fn a_starts_own_harness_or_profile_beats_the_route_and_the_default_loadout() {
    let k = serve_defaults().await;
    let chat = |extra: Value| {
        let mut body = json!({ "action": "chat", "note": "", "branch": null });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body
    };
    // app's default loadout runs codex
    let (status, claude) = k
        .try_start(chat(json!({ "harness": "claude" })), "app")
        .await;
    assert_eq!(status, 201, "{claude}");
    assert_eq!(claude["harness"], "claude");
    assert!(claude.get("equip").is_none());
    let (_, codex) = k
        .try_start(chat(json!({ "harness": "codex" })), "plain")
        .await;
    assert_eq!(codex["harness"], "codex", "{codex}");
    assert!(codex.get("equip").is_none());
    // a profile's own settings, its provider among them
    k.set_config(json!({ "profiles": { "offline": { "harness": "claude", "model": "big", "effort": "default", "yolo": false, "extra": "", "provider": "gw" } } }));
    let (status, offline) = k
        .try_start(
            chat(json!({ "profile": "offline", "name": "offline", "note": "hello" })),
            "app",
        )
        .await;
    assert_eq!(status, 201, "{offline}");
    assert_eq!(offline["name"], "offline");
    let (ctx, _) = k.driver_of(id_of(&offline)).await;
    assert_eq!(ctx.agent["provider"], "gw");
    // a loadout the start names as well is the one that runs
    let (_, both) = k
        .try_start(
            chat(json!({ "harness": "codex", "loadout": "docs" })),
            "app",
        )
        .await;
    assert_eq!(both["harness"], "claude", "{both}");
    assert_eq!(both["equip"]["loadout"], "docs");
    k.stop().await;
}

#[tokio::test]
async fn a_pick_the_backend_cannot_take_is_refused() {
    let k = serve_defaults().await;
    for (extra, why) in [
        (json!({ "profile": "nope" }), "unknown agent profile nope"),
        (json!({ "profile": 5 }), "profile must be a profile's name"),
        (
            json!({ "harness": "vim" }),
            "harness must be claude, codex or antigravity",
        ),
        (
            json!({ "harness": "claude", "profile": "default" }),
            "name a profile or a harness, not both",
        ),
        (
            json!({ "harness": "claude", "times": 2 }),
            "a harness or a profile starts one run; a group names its own and a coordinator takes none",
        ),
        (
            json!({ "harness": "claude", "action": "coordinate", "branch": null }),
            "a harness or a profile starts one run; a group names its own and a coordinator takes none",
        ),
        (
            json!({ "harness": "codex", "action": "propose" }),
            "plan, then build needs Claude Code",
        ),
    ] {
        let (status, got) = k.try_start(extra.clone(), "app").await;
        assert_eq!(status, 400, "{extra}: {got}");
        assert_eq!(got["error"], why, "{extra}");
    }
    k.stop().await;
}

#[tokio::test]
async fn resolve_answers_what_a_start_would_take() {
    let k = serve_defaults().await;
    assert_eq!(
        resolve(&k, "id=app").await.1,
        json!({ "name": "cx", "from": "repo", "key": "app" })
    );
    assert_eq!(
        resolve(&k, "id=tools%2Ftwo").await.1,
        json!({ "name": null, "from": "repo", "key": "tools/two" })
    );
    let (status, missing) = resolve(&k, "id=nope").await;
    assert_eq!(status, 404);
    assert_eq!(missing["error"], "no repo nope");
}

#[tokio::test]
async fn a_loadout_whose_provider_is_not_for_this_machine_refuses_a_start_that_names_it() {
    let k = serve_defaults().await;
    let (status, got) = k.try_start(json!({ "loadout": "far" }), "app").await;
    assert_eq!(status, 400, "{got}");
    assert_eq!(got["error"], "loadout far: provider farp is not for here");
}

#[tokio::test]
async fn a_group_never_inherits() {
    let k = serve_defaults().await;
    let (status, got) = k.try_start(json!({ "times": 2 }), "plain").await;
    assert!(got.get("error").is_none(), "{got}");
    assert_eq!(status, 201);
    let members: Vec<Run> =
        k.s.state
            .runs
            .runner
            .list()
            .into_iter()
            .filter(|r| r.repo_id == "plain" && r.group.is_some())
            .collect();
    assert_eq!(members.len(), 2);
    assert!(members.iter().all(|m| m.equip.is_none()));
    k.stop().await;
}

#[tokio::test]
async fn adopt_and_restore_preserve_the_hand_file_and_report_the_provider_state() {
    let k = serve_defaults().await;
    let dir = std::path::PathBuf::from(providers(&k));
    let hand = dir.join("handp.json");
    let backup = dir.join(".canopy-kit-adopted/handp.json");
    let original = std::fs::read(&hand).unwrap();
    let adopt = "/api/kit/providers/adopt";
    let restore = "/api/kit/providers/restore";
    let (status, text) = k.post(adopt, json!({"id":"handp"}), &k.cli).await;
    assert_eq!(status, 200, "{text}");
    let info = k.loadouts().await;
    let provider = info["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "handp")
        .unwrap();
    assert_eq!(provider["state"], "ok");
    assert_eq!(provider["adopted"], true);
    assert!(
        std::fs::read_to_string(&hand)
            .unwrap()
            .contains("http://kit")
    );
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    assert_eq!(k.post(adopt, json!({"id":"handp"}), &k.cli).await.0, 409);
    let (status, text) = k.post(restore, json!({"id":"handp"}), &k.cli).await;
    assert_eq!(status, 200, "{text}");
    let info = k.loadouts().await;
    assert!(
        info["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "handp" && p["state"] == "hand")
    );
    assert_eq!(std::fs::read(&hand).unwrap(), original);
    assert!(!backup.exists());
    k.stop().await;
}
