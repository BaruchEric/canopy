//! The cases of sprout.test.ts that cover what sprout.rs ports.

use super::*;
use crate::jsjson::Unheld;
use crate::runtypes::{RunQuestion, RunQuestionOption};
use serde_json::{Map, json};

fn gh(owner: &str, name: &str) -> Option<GithubRepo> {
    Some(GithubRepo {
        owner: owner.into(),
        name: name.into(),
    })
}

// describe("urlWithoutSecret")

#[test]
fn an_http_s_url_loses_its_userinfo_an_ssh_url_its_password_only_anything_else_is_as_given() {
    assert_eq!(
        url_without_secret("https://x:tok3n@github.com/a/b.git"),
        "https://github.com/a/b.git"
    );
    assert_eq!(
        url_without_secret("HTTP://tok3n@host:8080/r?q=a@b"),
        "HTTP://host:8080/r?q=a@b"
    );
    assert_eq!(
        url_without_secret("https://a:p@ss@host/r"),
        "https://host/r"
    );
    assert_eq!(
        url_without_secret("ssh://git:secret@host/r.git"),
        "ssh://git@host/r.git"
    );
    assert_eq!(
        url_without_secret("ssh://git@host/r.git"),
        "ssh://git@host/r.git"
    );
    assert_eq!(
        url_without_secret("git@github.com:a/b.git"),
        "git@github.com:a/b.git"
    );
    assert_eq!(
        url_without_secret("https://github.com/a/b"),
        "https://github.com/a/b"
    );
}

// "a password holding a raw /, ? or # still goes"
#[test]
fn a_password_holding_a_raw_or_still_goes() {
    assert_eq!(url_without_secret("https://u:p/q@host/x"), "https://host/x");
    assert_eq!(url_without_secret("https://u:p?q@host/x"), "https://host/x");
    assert_eq!(url_without_secret("https://u:p#q@host/x"), "https://host/x");
    assert_eq!(
        url_without_secret("https://u:p/q@r@host/x"),
        "https://host/x"
    );
    assert_eq!(
        url_without_secret("https://u:p/q@host/x@y"),
        "https://host/x@y"
    );
    assert_eq!(url_without_secret("https://u:p/q@host"), "https://host");
    assert_eq!(
        url_without_secret("ssh://git:se/cret@host/r.git"),
        "ssh://git@host/r.git"
    );
}

// "an @ in the path, query or after a port is left alone, and so is the scp form"
#[test]
fn an_in_the_path_query_or_after_a_port_is_left_alone_and_so_is_the_scp_form() {
    for url in [
        "https://host/x@y",
        "https://medium.com/@user/post",
        "https://registry.npmjs.org/@scope/pkg",
        "https://host/a@b/c",
        "https://host:8080/a@b",
        "https://host:8080/r?q=a@b",
        "https://host?a=b:c@d",
        "https://host/p:q@r",
        "https://[::1]:8080/a@b",
        "https://[::1]/a@b",
        "git@host:x/y",
    ] {
        assert_eq!(url_without_secret(url), url);
    }
}

// describe("the pick")

fn pick(extra: Value) -> String {
    let mut base = json!({"kind": "new", "host": "vercel", "why": "nothing close exists"});
    for (k, v) in extra.as_object().unwrap() {
        base[k] = v.clone();
    }
    base.to_string()
}

#[test]
fn a_new_pick_on_vercel_reads_back_with_its_why_clipped_to_one_line() {
    let p = parse_pick(&pick(
        json!({"why": format!("fits\n  the stack {}", "x".repeat(600)), "extra": 1}),
    ))
    .unwrap();
    assert_eq!(p.kind, "new");
    assert_eq!(p.host, "vercel");
    assert!(p.why.starts_with("fits the stack x"));
    assert_eq!(p.why.len(), 500);
    let kept = p.to_value();
    let mut keys: Vec<&str> = kept
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["host", "kind", "why"]);
    assert_eq!((p.target, p.license), (None, None));
}

#[test]
fn not_json_not_an_object_a_kind_or_host_off_the_list_and_no_why_are_refused_with_the_reason() {
    assert_eq!(parse_pick("{nope"), Err("pick.json is not JSON".into()));
    assert_eq!(parse_pick("[]"), Err("pick.json must be an object".into()));
    assert_eq!(
        parse_pick(&pick(json!({"kind": "fork"}))),
        Err("kind must be one of new, renovate, extend".into())
    );
    assert_eq!(
        parse_pick(&pick(json!({"host": "netlify"}))),
        Err("host must be one of vercel, vercel+firebase, vercel+convex, mini".into())
    );
    assert_eq!(
        parse_pick(&pick(json!({"why": "  "}))),
        Err("why must say in a sentence why this pick".into())
    );
}

#[test]
fn a_renovate_pick_needs_an_https_target_kept_without_its_secret_a_new_pick_drops_any_target() {
    let needs = Err("a renovate pick needs target: the upstream's https url".to_string());
    assert_eq!(
        parse_pick(&pick(json!({"kind": "renovate", "license": "MIT"}))),
        needs
    );
    assert_eq!(
        parse_pick(&pick(
            json!({"kind": "renovate", "license": "MIT", "target": "/home/eric/dev/x"})
        )),
        needs
    );
    let r = parse_pick(&pick(
        json!({"kind": "renovate", "license": "MIT", "target": "https://u:tok@github.com/a/b"}),
    ))
    .unwrap();
    assert_eq!(r.target.as_deref(), Some("https://github.com/a/b"));
    let n = parse_pick(&pick(json!({"target": "https://github.com/a/b"}))).unwrap();
    assert_eq!(n.target, None);
    assert_eq!(
        parse_pick(&pick(json!({"kind": "extend"}))),
        Err("an extend pick needs target: the repo it extends".into())
    );
}

fn picked(kind: &str, host: &str, license: Option<&str>) -> Pick {
    Pick {
        kind: kind.into(),
        host: host.into(),
        why: "w".into(),
        target: Some("https://github.com/a/b".into()),
        license: license.map(String::from),
    }
}

/// `{ kind: "new", host, why: "w" }`: a new pick names no target
fn new_pick(host: &str) -> Pick {
    Pick {
        target: None,
        ..picked("new", host, None)
    }
}

#[test]
fn pickrefusal_holds_the_license_rules() {
    assert_eq!(
        pick_refusal(&picked("renovate", "vercel", None)).as_deref(),
        Some("a renovate pick needs the upstream's SPDX license")
    );
    assert_eq!(
        pick_refusal(&picked("renovate", "vercel", Some("AGPL-3.0"))).as_deref(),
        Some("AGPL-3.0 is not on the allowed license list")
    );
    assert_eq!(
        pick_refusal(&picked("renovate", "vercel", Some("MIT"))),
        None
    );
    assert_eq!(pick_refusal(&new_pick("vercel")), None);
}

#[test]
fn phaserefusal_new_and_renovate_on_vercel_or_vercel_firebase_convex_and_mini_park_extend_never_deploys()
 {
    for host in ["vercel", "vercel+firebase"] {
        assert_eq!(phase_refusal(&new_pick(host)), None);
        assert_eq!(phase_refusal(&picked("renovate", host, Some("MIT"))), None);
    }
    assert_eq!(
        phase_refusal(&new_pick("vercel+convex")).as_deref(),
        Some(
            "vercel+convex is parked: canopy cannot run a Convex deploy without handing it files outside the project; pick vercel+firebase for a database"
        )
    );
    assert_eq!(
        phase_refusal(&picked("renovate", "mini", Some("MIT"))).as_deref(),
        Some(
            "the mini host is not built yet: a stage's compose file would be root on the mini; pick vercel or vercel+firebase"
        )
    );
    // an extend is a branch, never a deploy, so whatever host scout wrote stands aside
    for host in ["vercel", "vercel+convex", "mini"] {
        let extend = Pick {
            target: Some("web-apps/clms".into()),
            ..picked("extend", host, None)
        };
        assert_eq!(phase_refusal(&extend), None);
    }
}

#[test]
fn githubrepo_reads_a_github_com_remote_in_each_form_and_nothing_else() {
    assert_eq!(
        github_repo("https://github.com/eric/clms"),
        gh("eric", "clms")
    );
    assert_eq!(
        github_repo("https://github.com/eric/clms.git"),
        gh("eric", "clms")
    );
    assert_eq!(
        github_repo("https://x:tok@github.com/eric/clms.git/"),
        gh("eric", "clms")
    );
    assert_eq!(
        github_repo("git@github.com:eric/clms.git"),
        gh("eric", "clms")
    );
    assert_eq!(
        github_repo("ssh://git@github.com/eric/clms"),
        gh("eric", "clms")
    );
    for bad in [
        "https://gitlab.com/eric/clms",
        "https://github.com/eric",
        "https://github.com/eric/clms/tree/main",
        "https://github.com.evil.io/eric/clms",
        "http://github.com/eric/clms",
        "/home/eric/dev/clms",
        "https://github.com/-x/clms",
        "https://github.com/eric/..",
        "",
    ] {
        assert_eq!(github_repo(bad), None, "{bad}");
    }
}

#[test]
fn repopage_reads_a_page_inside_a_github_repo_as_the_repo_to_clone_and_the_page_to_keep() {
    let repo = "https://github.com/drowzeys/Imagination-Studio";
    for rest in [
        "/blob/main/TUTORIAL.md",
        "/tree/main/docs",
        "/issues/12",
        "/pull/3/files",
        "/releases/tag/v1",
        "?tab=readme-ov-file",
        "#readme",
        "/blob/main/a%20b.md?plain=1#L3",
    ] {
        let page = format!("{repo}{rest}");
        assert_eq!(repo_page(&page), Some((repo.to_string(), page.clone())));
    }
    let p = "http://www.github.com/eric/clms.git/blob/main/README.md";
    assert_eq!(
        repo_page(p),
        Some(("https://github.com/eric/clms".into(), p.into()))
    );
    let p = "https://x:tok@github.com/eric/clms/tree/main";
    assert_eq!(
        repo_page(p),
        Some(("https://x:tok@github.com/eric/clms".into(), p.into()))
    );
    let p = "https://raw.githubusercontent.com/eric/clms/main/README.md";
    assert_eq!(
        repo_page(p),
        Some(("https://github.com/eric/clms".into(), p.into()))
    );
}

#[test]
fn repopage_leaves_a_plain_repo_url_another_host_and_github_s_own_pages_alone() {
    for plain in [
        "https://github.com/eric/clms",
        "https://github.com/eric/clms/",
        "https://github.com/eric/clms.git",
        "git@github.com:eric/clms.git",
        "https://github.com/eric",
        "https://gitlab.com/group/sub/repo/-/blob/main/x.md",
        "https://git.beric.ca/eric/canopy/src/branch/main/README.md",
        "https://github.com.evil.io/eric/clms/blob/main/x",
        "https://github.com/orgs/acme/repositories",
        "https://github.com/settings/tokens/new",
        "https://github.com/-x/clms/blob/main/x",
        "https://github.com/eric/../blob/main/x",
        "",
    ] {
        assert_eq!(repo_page(plain), None, "{plain}");
    }
}

// describe("slots and stages") and describe("the chain")

fn sprout(extra: Value) -> Value {
    let mut base = json!({
        "id": "sp_0123456789ab", "slug": "s", "title": "t", "status": "queued", "repoId": "_incubator/s",
        "seedPath": "/r/_incubator/s", "prepared": false, "inputs": [], "clarified": false, "reclarify": false,
        "flows": [], "spent": {"runs": 0, "workMs": 0}, "createdAt": 1, "updatedAt": 1
    });
    for (k, v) in extra.as_object().unwrap() {
        base[k] = v.clone();
    }
    base
}

fn done(workflow: &str, n: u32) -> Value {
    json!({"workflow": workflow, "flowId": format!("f{n}"), "outcome": "done"})
}

// "a running stage holds a slot; waiting on answers, queued, parked and ended
// do not" is in stages_tests.rs, beside holds_slot, with sproutEnded's two lines.

#[test]
fn clarify_first_again_after_new_input_then_scout() {
    assert_eq!(next_workflow(&sprout(json!({}))), "clarify");
    assert_eq!(
        next_workflow(&sprout(json!({"clarified": true, "reclarify": true}))),
        "clarify"
    );
    assert_eq!(next_workflow(&sprout(json!({"clarified": true}))), "scout");
}

fn chain(extra: Value) -> Value {
    let mut s = sprout(json!({"prepared": true, "clarified": true}));
    for (k, v) in extra.as_object().unwrap() {
        s[k] = v.clone();
    }
    s
}

#[test]
fn clarify_then_scout_then_build_new_then_canopy_s_ship() {
    let pick = json!({"kind": "new", "host": "vercel", "why": "w"});
    assert_eq!(
        next_workflow(&chain(json!({"clarified": false}))),
        "clarify"
    );
    assert_eq!(
        next_workflow(&chain(json!({"reclarify": true, "pick": pick}))),
        "clarify"
    );
    assert_eq!(
        next_workflow(&chain(json!({"flows": [done("clarify", 1)]}))),
        "scout"
    );
    assert_eq!(
        next_workflow(&chain(
            json!({"pick": pick, "flows": [done("clarify", 1), done("scout", 2)]})
        )),
        "build-new"
    );
    assert_eq!(
        next_workflow(&chain(json!({"pick": pick, "flows": [
            done("clarify", 1), done("scout", 2), done("build-new", 3)
        ]}))),
        SHIP
    );
}

#[test]
fn a_renovate_pick_builds_with_renovate_then_ships_an_extend_builds_with_extend_then_hands_off() {
    let flows = || vec![done("clarify", 1), done("scout", 2)];
    let with = |extra: Value| {
        let mut f = flows();
        if !extra.is_null() {
            f.push(extra);
        }
        f
    };
    let renovate = json!({"kind": "renovate", "host": "vercel", "why": "w", "target": "https://github.com/a/b", "license": "MIT"});
    let extend = json!({"kind": "extend", "host": "vercel", "why": "w", "target": "web-apps/clms"});
    assert_eq!(
        next_workflow(&chain(json!({"pick": renovate, "flows": flows()}))),
        "renovate"
    );
    assert_eq!(
        next_workflow(&chain(
            json!({"pick": renovate, "flows": with(done("renovate", 3))})
        )),
        SHIP
    );
    assert_eq!(
        next_workflow(&chain(json!({"pick": extend, "flows": flows()}))),
        "extend"
    );
    assert_eq!(
        next_workflow(&chain(
            json!({"pick": extend, "flows": with(done("extend", 3))})
        )),
        HAND_OFF
    );
    assert_eq!(
        next_workflow(&chain(
            json!({"pick": extend, "flows": with(done("build-new", 3))})
        )),
        "extend"
    );
    assert_eq!(status_for(HAND_OFF, None), "deploying");
    assert_eq!(status_for("renovate", Some("Renovate")), "building");
    assert_eq!(status_for("renovate", Some("Test")), "testing");
    assert_eq!(status_for("extend", Some("Build")), "building");
    assert_eq!(status_for("extend", Some("Accept")), "accepting");
    assert!(is_own_step(HAND_OFF) && is_own_step(SHIP) && !is_own_step("extend"));
}

#[test]
fn a_build_from_before_the_newest_scout_does_not_count() {
    let pick = json!({"kind": "new", "host": "vercel", "why": "w"});
    let flows = json!([
        done("clarify", 1),
        done("scout", 2),
        done("build-new", 3),
        done("clarify", 4),
        done("scout", 5)
    ]);
    assert_eq!(
        next_workflow(&chain(json!({"pick": pick, "flows": flows}))),
        "build-new"
    );
    assert_eq!(last_done(&chain(json!({"flows": flows})), "scout"), 4);
    assert_eq!(last_done(&chain(json!({"flows": flows})), "retro"), -1);
}

#[test]
fn the_text_puts_the_flagged_changes_first_and_escapes_what_the_agent_named() {
    let text = hand_off_text(&json!({
        "head": "h".repeat(40),
        "base": "b".repeat(40),
        "remote": "https://github.com/eric/clms.git",
        "branch": "new/s",
        "commits": [{"sha": "c".repeat(40), "subject": "add it"}],
        "moreCommits": 2,
        "files": [
            {"path": "a.ts", "added": 3, "removed": 1},
            {"path": "img.png", "added": null, "removed": null}
        ],
        "moreFiles": 0,
        "flagged": ["vercel.json: deploy config"],
        "at": 1
    }));
    let lines: Vec<&str> = text.split('\n').collect();
    assert_eq!(
        lines[0],
        "Push new/s to github.com/eric/clms, from bbbbbbbbbbbb to hhhhhhhhhhhh."
    );
    let at = |l: &str| lines.iter().position(|x| *x == l).unwrap();
    assert!(at("! vercel.json: deploy config") < at("3 commits:"));
    assert!(text.contains("  and 2 more"));
    assert!(text.contains("  +3 -1 a.ts"));
    assert!(text.contains("  bin img.png"));
    // the shipper escapes a review's paths with show_path before they reach this text
    assert_eq!(show_path("a\nb\u{7}"), "a\\u000ab\\u0007");
}

#[test]
fn isseedid_a_sprout_s_seed_on_the_launch_root_not_the_making_folder_or_a_lookalike() {
    assert!(is_seed_id("_incubator/coin"));
    assert!(!is_seed_id("_incubator/.coin.abc.making"));
    assert!(!is_seed_id("_incubator"));
    assert!(!is_seed_id("_incubator/coin/sub"));
    assert!(!is_seed_id("_incubatorx/coin"));
    assert!(!is_seed_id("src2:_incubator/coin"));
    assert!(is_seed_id("mini|_incubator/coin"));
}

#[test]
fn sprout_ids_are_lowercase_sp_followed_by_twelve_hex_digits() {
    for id in ["sp_0123456789ab", "sp_000000000000", "sp_ffffffffffff"] {
        assert!(is_sprout_id(id), "{id}");
    }
    for id in [
        "sp_0123456789a",   // eleven digits
        "sp_0123456789abc", // thirteen digits
        "sp_0123456789AB",  // uppercase is not accepted
        "sprout_0123456789ab",
        "sp_0123456789g",
    ] {
        assert!(!is_sprout_id(id), "{id}");
    }
}

#[test]
fn a_record_parser_keeps_unknown_fields_and_rejects_broken_nested_parts() {
    let mut record = sprout(json!({
        "root": "/root",
        "futureField": {"kept": [true, 3]},
        "questions": [{"question": "Who?", "header": "", "options": [{"label": "staff", "description": ""}], "multiSelect": false}],
        "pick": {"kind": "new", "host": "vercel", "why": "w"},
        "parks": [{"at": 2, "reason": "later"}],
        "retro": {"for": "park", "state": "done", "at": 2, "flowsSeen": 1, "tries": 1, "advice": [{"key": "k", "lesson": "l"}]},
        "flows": [{"workflow": "clarify", "flowId": "f1", "outcome": "done", "digest": {"status": "done", "startedAt": 1, "steps": [], "rewinds": ["opaque"]}}]
    }));
    assert_eq!(
        parse_sprout_record(&record.to_string()),
        Ok(Some(record.clone()))
    );
    assert_eq!(
        parse_sprout_record("{\"id\":\"sp_0123456789ab\"}"),
        Ok(None)
    );
    assert_eq!(
        parse_sprout_record("{\"id\":\"sp_0123456789ab\",\"inputs\":[null]}"),
        Ok(None)
    );
    assert_eq!(parse_sprout_record("{nope"), Ok(None));
    assert_eq!(parse_sprout_record(r#"{"future":"\ud800"}"#), Err(Unheld));

    record["status"] = json!("growing");
    assert_eq!(parse_sprout_record(&record.to_string()), Ok(None));
}

fn full_parser_record() -> Value {
    sprout(json!({
        "status": "clarifying",
        "repo": "https://github.com/a/b",
        "inputs": [{
            "n": 1,
            "kind": "audio",
            "name": "001-voice.webm",
            "label": "voice.webm",
            "type": "audio/webm",
            "at": 1,
            "via": "sheet",
            "bytes": 3,
            "summary": "",
            "processed": true,
            "note": "x"
        }],
        "clarified": true,
        "questions": [{
            "question": "Who counts?",
            "header": "",
            "options": [{"label": "staff", "description": ""}],
            "multiSelect": false
        }],
        "questionsAt": 5,
        "flows": [{"workflow": "clarify", "flowId": "abcd1234", "outcome": "done"}],
        "spent": {"runs": 1, "workMs": 60_000},
        "parked": "why",
        "noteRev": "7",
        "pick": {"kind": "new", "host": "vercel", "why": "w"},
        "privateRepo": "eric/s",
        "url": "https://s.vercel.app",
        "shipAsked": {"repo": "eric/coins", "project": "coins"},
        "parkedAt": 9,
        "parks": [{"at": 9, "reason": "why"}],
        "retro": {"for": "park", "state": "done", "at": 10, "flowsSeen": 1, "tries": 1, "advice": [{"key": "k", "lesson": "l"}]},
        "work": {"kind": "extend", "from": "https://github.com/eric/clms.git", "base": "abc", "target": "web-apps/clms", "remote": "https://github.com/eric/clms.git", "branch": "new/s", "at": 1},
        "branch": "https://github.com/eric/clms/tree/new/s",
        "firebase": {"project": "p-1", "database": true, "app": "1:2:web:3"}
    }))
}

#[test]
fn parser_accepts_optional_work_ship_asked_and_firebase_records() {
    let record = full_parser_record();
    assert_eq!(
        parse_sprout_record(&record.to_string()),
        Ok(Some(record.clone()))
    );

    let mut partial_ship = record.clone();
    partial_ship["shipAsked"] = json!({"repo": "eric/coins"});
    assert_eq!(
        parse_sprout_record(&partial_ship.to_string()),
        Ok(Some(partial_ship))
    );

    let mut renovate = record;
    renovate["work"] =
        json!({"kind": "renovate", "from": "https://github.com/a/b", "base": "abc", "at": 1});
    assert_eq!(
        parse_sprout_record(&renovate.to_string()),
        Ok(Some(renovate))
    );
}

#[test]
fn parser_rejects_named_malformed_optional_and_nested_parts() {
    let base = full_parser_record();
    let input = base["inputs"][0].clone();
    let mut input_n = input.clone();
    input_n["n"] = json!("1");
    let mut input_kind = input.clone();
    input_kind["kind"] = json!("video");
    let mut input_via = input.clone();
    input_via["via"] = json!("mail");
    let mut input_processed = input.clone();
    input_processed["processed"] = json!("yes");
    let mut input_from = input;
    input_from["from"] = json!("1");

    let flow = base["flows"][0].clone();
    let mut flow_no_id = flow.clone();
    flow_no_id.as_object_mut().unwrap().remove("flowId");
    let mut flow_bad_outcome = flow;
    flow_bad_outcome["outcome"] = json!(3);

    let question = base["questions"][0].clone();
    let mut question_no_options = question.clone();
    question_no_options
        .as_object_mut()
        .unwrap()
        .remove("options");
    let mut question_bad_options = question;
    question_bad_options["options"] = json!(["staff"]);

    let retro = base["retro"].clone();
    let mut retro_bad_state = retro.clone();
    retro_bad_state["state"] = json!("later");
    let mut retro_bad_for = retro.clone();
    retro_bad_for["for"] = json!("fun");
    let mut retro_bad_advice = retro;
    retro_bad_advice["advice"] = json!([{"key": 1}]);

    let mut work_missing_branch = base["work"].clone();
    work_missing_branch
        .as_object_mut()
        .unwrap()
        .remove("branch");
    let mut work_bad_kind = base["work"].clone();
    work_bad_kind["kind"] = json!("fork");
    let mut firebase_missing_project = base["firebase"].clone();
    firebase_missing_project
        .as_object_mut()
        .unwrap()
        .remove("project");
    let mut pick_bad_host = base["pick"].clone();
    pick_bad_host["host"] = json!("aws");

    let cases = [
        ("inputs null", json!({"inputs": [null]})),
        ("input n string", json!({"inputs": [input_n]})),
        ("input kind", json!({"inputs": [input_kind]})),
        ("input via", json!({"inputs": [input_via]})),
        ("input processed", json!({"inputs": [input_processed]})),
        ("input from", json!({"inputs": [input_from]})),
        ("flows string", json!({"flows": ["abcd1234"]})),
        ("flow id missing", json!({"flows": [flow_no_id]})),
        ("flow outcome number", json!({"flows": [flow_bad_outcome]})),
        ("spent null", json!({"spent": null})),
        ("spent work missing", json!({"spent": {"runs": 1}})),
        ("prepared string", json!({"prepared": "true"})),
        ("clarified number", json!({"clarified": 1})),
        ("reclarify null", json!({"reclarify": null})),
        ("updatedAt string", json!({"updatedAt": "now"})),
        ("questions object", json!({"questions": {}})),
        (
            "question options missing",
            json!({"questions": [question_no_options]}),
        ),
        (
            "question options string",
            json!({"questions": [question_bad_options]}),
        ),
        ("questionsAt string", json!({"questionsAt": "5"})),
        ("parked number", json!({"parked": 1})),
        ("noteRev number", json!({"noteRev": 7})),
        ("repo boolean", json!({"repo": false})),
        ("retro state", json!({"retro": retro_bad_state})),
        ("retro for", json!({"retro": retro_bad_for})),
        ("retro advice", json!({"retro": retro_bad_advice})),
        ("parks at", json!({"parks": [{"at": "x", "reason": "why"}]})),
        ("parkedAt string", json!({"parkedAt": "x"})),
        ("shipAsked string", json!({"shipAsked": "eric/coins"})),
        ("shipAsked repo number", json!({"shipAsked": {"repo": 1}})),
        ("pick host", json!({"pick": pick_bad_host})),
        ("url number", json!({"url": 7})),
        ("work branch missing", json!({"work": work_missing_branch})),
        ("work kind", json!({"work": work_bad_kind})),
        ("branch number", json!({"branch": 3})),
        (
            "firebase project missing",
            json!({"firebase": firebase_missing_project}),
        ),
    ];

    for (name, patch) in cases {
        let mut bad = base.clone();
        for (key, value) in patch.as_object().expect("object patch") {
            bad[key] = value.clone();
        }
        assert_eq!(parse_sprout_record(&bad.to_string()), Ok(None), "{name}");
    }
}

#[test]
fn inputs_index_matches_the_sprout_size_and_summary_rules() {
    let entries = vec![
        json!({"n": 1, "kind": "text", "name": "001-text.md", "label": "001-text.md", "type": "text/plain", "at": 1, "via": "sheet", "bytes": 2048, "summary": "a change counter", "processed": true}),
        json!({"n": 2, "kind": "url", "name": "002-link.url", "label": "  \n  ", "type": "text/plain", "at": 1, "via": "coordinator", "bytes": 10 * 1024 * 1024, "summary": "", "note": "not transcribed: no speech model", "processed": false}),
    ];
    let index = inputs_index(&entries).unwrap();
    assert!(index.contains("- [1] text 001-text.md: a change counter"));
    assert!(index.contains("- [2] url 002-link.url: not transcribed: no speech model"));
    assert!(index.contains("10.0 MB, from a coordinator's card"));
    assert!(!index.contains(", ,"), "{index}");

    let mut split = "a".repeat(199);
    split.push('😀');
    let mut bad = entries[0].clone();
    bad["summary"] = json!(split);
    assert_eq!(inputs_index(&[bad]), Err(Unheld));

    let mut invalid_date = entries[0].clone();
    invalid_date["at"] = json!(9_000_000_000_000_000i64);
    assert!(
        inputs_index(&[invalid_date])
            .unwrap()
            .contains("NaN-NaN-NaN NaN:NaN")
    );

    let mut unrepresentable_date = entries[0].clone();
    unrepresentable_date["at"] = json!(8_000_000_000_000_000i64);
    assert_eq!(inputs_index(&[unrepresentable_date]), Err(Unheld));
}

// describe("parseQuestions")

// "a list, or {questions}, at most four, options as strings or objects"
#[test]
fn a_list_or_questions_at_most_four_options_as_strings_or_objects() {
    let five: Vec<Value> = (0..5)
        .map(|i| json!({"question": format!("q{i}?"), "options": ["a", {"label": "b", "description": "bee"}]}))
        .collect();
    let questions = parse_questions(&Value::Array(five).to_string()).unwrap();
    assert_eq!(questions.len(), 4);
    assert_eq!(
        questions[0],
        RunQuestion {
            question: "q0?".into(),
            header: String::new(),
            options: vec![
                RunQuestionOption {
                    label: "a".into(),
                    description: String::new(),
                },
                RunQuestionOption {
                    label: "b".into(),
                    description: "bee".into(),
                },
            ],
            multi_select: false,
        }
    );
    let wrapped = parse_questions(
        &json!({"questions": [{"question": "who?", "header": "audience and more", "multiSelect": true}]}).to_string(),
    )
    .unwrap();
    assert_eq!(wrapped[0].header, "audience and");
    assert!(wrapped[0].multi_select);
}

#[test]
fn an_empty_list_is_no_questions_duplicates_drop() {
    assert_eq!(parse_questions("[]"), Ok(Vec::<RunQuestion>::new()));
    let duplicate =
        parse_questions(&json!([{"question": "x?"}, {"question": "x?"}]).to_string()).unwrap();
    assert_eq!(duplicate.len(), 1);
}

#[test]
fn what_is_not_a_list_of_questions_is_an_error() {
    assert_eq!(
        parse_questions("{").unwrap_err(),
        "questions.json is not JSON"
    );
    assert_eq!(
        parse_questions(r#"{"a":1}"#).unwrap_err(),
        "questions.json must be a list of questions"
    );
    assert_eq!(
        parse_questions(r#"[{"options":["a"]}]"#).unwrap_err(),
        "every question needs its question text"
    );
}

#[test]
fn list_records_is_private_to_a_root_and_keeps_every_other_field() {
    let config = tempfile::tempdir().unwrap();
    let incubator = config.path().join("incubator");
    std::fs::create_dir_all(&incubator).unwrap();
    let write_record = |id: &str, root: Option<&str>, extra: Value| {
        let folder = incubator.join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let mut value = sprout(extra);
        value["id"] = json!(id);
        if let Some(root) = root {
            value["root"] = json!(root);
        }
        std::fs::write(folder.join("sprout.json"), value.to_string()).unwrap();
    };
    let middle = "sp_00000000000b";
    let middle_folder = incubator.join(middle);
    std::fs::create_dir_all(&middle_folder).unwrap();
    let mut middle_value = sprout(json!({"future": {"v": 1}}));
    middle_value["id"] = json!(middle);
    let source = middle_value.as_object().unwrap().clone();
    let mut ordered = Map::new();
    ordered.insert("before".into(), json!(1));
    for (key, value) in source {
        ordered.insert(key.clone(), value);
        if key == "slug" {
            ordered.insert("root".into(), json!("/root"));
        }
    }
    ordered.insert("after".into(), json!(2));
    let expected_keys: Vec<String> = ordered
        .keys()
        .filter(|key| key.as_str() != "root")
        .cloned()
        .collect();
    std::fs::write(
        middle_folder.join("sprout.json"),
        Value::Object(ordered).to_string(),
    )
    .unwrap();
    write_record("sp_00000000000a", Some("/other"), json!({}));
    write_record("sp_00000000000c", None, json!({}));
    let broken = incubator.join("sp_00000000000d");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(broken.join("sprout.json"), "{nope").unwrap();

    let listed = list_records(config.path().to_str().unwrap(), "/root").unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|record| record["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["sp_00000000000b"]
    );
    assert_eq!(listed[0]["future"], json!({"v": 1}));
    assert!(listed[0].get("root").is_none());
    assert_eq!(
        listed[0]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        expected_keys
    );
}

// describe("inputType"); "the kind follows the type" is in stages_tests.rs,
// beside input_kind_of

#[test]
fn parameters_drop_and_the_kinds_canopy_takes_pass() {
    assert_eq!(
        input_type("audio/webm;codecs=opus", "voice.webm").as_deref(),
        Some("audio/webm")
    );
    assert_eq!(
        input_type("audio/mp4", "voice.m4a").as_deref(),
        Some("audio/mp4")
    );
    assert_eq!(
        input_type("image/png", "shot.png").as_deref(),
        Some("image/png")
    );
    assert_eq!(
        input_type("application/pdf", "a.pdf").as_deref(),
        Some("application/pdf")
    );
    assert_eq!(
        input_type("text/plain", "a.txt").as_deref(),
        Some("text/plain")
    );
}

#[test]
fn an_empty_or_generic_type_is_read_off_the_extension() {
    assert_eq!(input_type("", "notes.md").as_deref(), Some("text/markdown"));
    assert_eq!(
        input_type("application/octet-stream", "notes.md").as_deref(),
        Some("text/markdown")
    );
    assert_eq!(
        input_type("text/x-markdown", "notes.markdown").as_deref(),
        Some("text/markdown")
    );
}

#[test]
fn anything_else_is_refused() {
    assert_eq!(input_type("application/zip", "a.zip"), None);
    assert_eq!(input_type("", "run.sh"), None);
}

/// What Bun 1.4.5 printed for the edges those three cases leave out. A name
/// ending in `.constructor` is where the two part: the TypeScript looks the
/// extension up on a plain object and answers with the `Object` function,
/// and this answers None.
#[test]
fn an_upload_s_type_reads_the_edges_as_bun_reads_them() {
    assert_eq!(
        input_type("AUDIO/WEBM ; x", "a").as_deref(),
        Some("audio/webm")
    );
    assert_eq!(input_type("image/", "a.png").as_deref(), Some("image/png"));
    assert_eq!(
        input_type("image/svg+xml", "a").as_deref(),
        Some("image/svg+xml")
    );
    assert_eq!(
        input_type("text/plain;", ".md").as_deref(),
        Some("text/plain")
    );
    assert_eq!(input_type("", ".md").as_deref(), Some("text/markdown"));
    assert_eq!(input_type("", "a.b.MD").as_deref(), Some("text/markdown"));
    assert_eq!(input_type("", "a.md "), None);
    assert_eq!(input_type("", "a."), None);
    assert_eq!(input_type("", "x.toString"), None);
    assert_eq!(input_type("", "x.valueof"), None);
    assert_eq!(input_type("", "x.constructor"), None);
    assert_eq!(input_type("", "x.CONSTRUCTOR"), None);
}

#[test]
fn input_type_reads_mime_or_extension() {
    assert_eq!(
        input_type("audio/webm; codecs=opus", "clip"),
        Some("audio/webm".into())
    );
    assert_eq!(input_type("IMAGE/PNG", "x"), Some("image/png".into()));
    assert_eq!(
        input_type("application/pdf", "doc"),
        Some("application/pdf".into())
    );
    assert_eq!(
        input_type("text/plain; charset=utf-8", "x"),
        Some("text/plain".into())
    );
    assert_eq!(
        input_type("text/markdown", "x"),
        Some("text/markdown".into())
    );
    assert_eq!(
        input_type("application/octet-stream", "notes.MD"),
        Some("text/markdown".into())
    );
    assert_eq!(input_type("", "logo.png"), Some("image/png".into()));
    assert_eq!(input_type("", "memo.m4a"), Some("audio/mp4".into()));
    assert_eq!(input_type("", "data.json"), None);
    assert_eq!(input_type("application/json", "data.json"), None);
    assert_eq!(input_type("", "noext"), None);
}
