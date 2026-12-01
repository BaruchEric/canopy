//! The keeper on a real server (`src/server/incubator-run.test.ts`): the
//! incubator with autostart on and a stand-in agent. Every clarify run
//! starts with permissions asked, never bypassed, though the default route
//! says yolo, fresh and again after a restart reruns the flow, and a server
//! stopping mid-clarify parks nothing.
//!
//! Also here, beside the code that reads the tokens: `the Vercel and
//! Firebase tokens leave canopy's env once the server has read them`, out
//! of `src/server/incubator.test.ts`.

use super::testkit::{Form, Opts, post_form, scratch, serve, until_for};
use canopy_core::driver::spawn_env;
use canopy_core::term::{PRIVATE_ENV, gate_drops, stage_drops, term_env};
use serde_json::{Value, json};

/// a sprout's record as it is on disk
fn record(config: &str, id: &str) -> Value {
    let text = std::fs::read_to_string(format!("{config}/incubator/{id}/sprout.json"))
        .unwrap_or_default();
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

#[tokio::test]
async fn clarify_runs_with_yolo_off_and_no_extra_flags_fresh_and_after_a_restart_and_a_stop_parks_nothing()
 {
    let (_dir, root, config) = scratch();
    // a default profile that would bypass permissions twice over
    let profiles = json!({ "profiles": { "default": {
        "harness": "claude", "model": "default", "effort": "default",
        "yolo": true, "extra": "--dangerously-skip-permissions",
    } } });
    std::fs::write(format!("{config}/config.json"), profiles.to_string()).expect("the config");
    // the stages run here, as on a backend with CANOPY_INCUBATOR_UNISOLATED=1
    let live = || Opts {
        autostart: true,
        unisolated: true,
        ..Opts::default()
    };
    let first = serve(&root, &config, live()).await;
    let idea = Form::new().text("text", "A tally for the coin machines");
    let res = post_form(&first.addr, "/api/incubator", idea).await;
    assert_eq!(res.status, 201, "{}", res.error());
    let s = res.json();
    let (id, slug) = (
        s["id"].as_str().expect("an id").to_string(),
        s["slug"].as_str().expect("a slug").to_string(),
    );
    let seed = format!("_incubator/{slug}");
    until_for("clarify's run to start", 20, async || {
        !first.started().is_empty()
    })
    .await;
    let agent = first.started()[0].clone();
    assert_eq!(agent.yolo, json!(false));
    assert_eq!(agent.extra, json!(""));
    assert!(agent.cwd.contains(&seed), "{}", agent.cwd);
    until_for("the record to say clarifying", 20, async || {
        record(&config, &id)["status"] == "clarifying"
    })
    .await;

    // A redeploy: the flows end as the server stops, and the sprout is left
    // as it was. The TypeScript sleeps 300 ms for a park to land; here the
    // stop is awaited whole, and then whatever the incubator still writes.
    first.stop().await;
    first.state.inc_keeper.inc.idle().await;
    let after = record(&config, &id);
    assert_eq!(after["status"], "clarifying");
    assert!(after.get("parked").is_none(), "{after}");

    // the next server takes the flow back and reruns its step, still with yolo off
    let second = serve(&root, &config, live()).await;
    until_for("the restored flow's run", 20, async || {
        !second.started().is_empty()
    })
    .await;
    let agent = second.started()[0].clone();
    assert_eq!(agent.yolo, json!(false));
    assert_eq!(agent.extra, json!(""));
    assert!(agent.cwd.contains(&seed), "{}", agent.cwd);
    second.stop().await;
}

/// The TypeScript sets both tokens in `process.env`, starts a server and
/// finds them gone from it: the server deletes every secret name once its
/// configs hold the values, so nothing it starts inherits one. A Rust
/// process cannot change its own environment without `unsafe`, so the
/// names stay in this server's environment and each place that starts a
/// process leaves them out. This checks those places: a shell, the tmux
/// server, a landing gate, and a stage's run here or through the runner.
/// What it cannot check is the TypeScript's own assertion, that the
/// server's environment no longer holds them.
#[test]
fn the_vercel_and_firebase_tokens_leave_canopy_s_env_once_the_server_has_read_them() {
    let tokens = ["VERCEL_TOKEN", "FIREBASE_TOKEN"];
    let base: Vec<(String, String)> = [
        ("VERCEL_TOKEN", "tok_test"),
        ("FIREBASE_TOKEN", "1//fb_test"),
        ("HOME", "/home/someone"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let names = |env: &[(String, String)]| -> Vec<String> {
        let mut names: Vec<String> = env.iter().map(|(k, _)| k.clone()).collect();
        names.sort();
        names
    };
    let kept = |env: &[(String, String)]| {
        let names = names(env);
        assert!(names.contains(&"HOME".to_string()), "{names:?}");
        for token in tokens {
            assert!(!names.contains(&token.to_string()), "{names:?}");
        }
    };
    for token in tokens {
        assert!(PRIVATE_ENV.contains(&token));
        assert!(stage_drops(token));
        assert!(gate_drops(token));
    }
    // a shell, and the tmux server its session lives on
    kept(&term_env(&base));
    kept(&crate::terms::child_env(base.clone().into_iter()));
    // a stage's run started here, from canopy's own environment
    kept(&spawn_env(&Vec::new(), true, false, None, &base));
    // and through the stage runner, which gets the run's own names alone
    kept(&spawn_env(&base, true, true, None, &[]));
}
