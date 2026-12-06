//! helper.test.ts, case by case.

use super::*;
use crate::agent::default_agent;
use crate::emulators::{Emulator, EmulatorForm, EmulatorKind, emulators_param};
use crate::helperd::helper_url;

fn q(s: &str) -> Vec<(String, String)> {
    search_params(s)
}

fn with(base: Value, over: Value) -> Value {
    let mut v = base;
    for (k, x) in over.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

// describe("parseHelperQuery")

#[test]
fn reads_a_registration_off_the_query() {
    let r = parse_helper_query(
        &q("name=eric-mbp&platform=darwin&openers=kitty,terminal,code,finder,agent"),
        "100.72.29.68",
        5.0,
    );
    assert_eq!(
        r,
        Ok(json!({
            "name": "eric-mbp", "platform": "darwin",
            "openers": ["kitty", "terminal", "code", "finder", "agent"],
            "since": 5, "address": "100.72.29.68",
        }))
    );
}

#[test]
fn a_helper_with_nothing_to_open_still_registers() {
    assert_eq!(
        parse_helper_query(&q("name=box&platform=linux"), "a", 1.0),
        Ok(
            json!({ "name": "box", "platform": "linux", "openers": [], "since": 1, "address": "a" })
        )
    );
}

#[test]
fn drops_a_repeated_opener_and_blank_entries() {
    let r = parse_helper_query(
        &q("name=a&platform=linux&openers=kitty,,kitty, code "),
        "a",
        0.0,
    )
    .unwrap();
    assert_eq!(r["openers"], json!(["kitty", "code"]));
}

#[test]
fn the_harnesses_it_can_start_a_helper_older_than_harnesses_says_none_and_an_unknown_one_is_passed_over()
 {
    let reg = |extra: &str| {
        parse_helper_query(
            &q(&format!("name=a&platform=darwin&openers=agent{extra}")),
            "x",
            1.0,
        )
        .unwrap()
    };
    assert_eq!(
        reg("&harnesses=claude,codex")["harnesses"],
        json!(["claude", "codex"])
    );
    assert_eq!(
        reg("&harnesses=codex,gemini")["harnesses"],
        json!(["codex"])
    );
    assert_eq!(reg("&harnesses=")["harnesses"], json!([]));
    assert!(reg("").get("harnesses").is_none());
    // this helper says so when it dials
    let u = helper_url(
        "http://mini:7850",
        "mbp",
        "darwin",
        &["agent".to_string()],
        &HARNESSES,
        None,
    )
    .unwrap();
    let back = search_params(u.split_once('?').unwrap().1);
    assert_eq!(
        back.iter().find(|(k, _)| k == "harnesses").unwrap().1,
        "claude,codex,antigravity"
    );
}

fn phone() -> Emulator {
    Emulator {
        kind: EmulatorKind::Ios,
        id: "1A627B96-6489-42B5-B90F-8DF99F59A631".into(),
        name: "iPhone 17 · iOS 26.5".into(),
        form: EmulatorForm::Phone,
        running: None,
    }
}

#[test]
fn the_simulators_and_emulators_it_lists_absent_from_an_older_helper_and_a_bad_one_dropped() {
    let p = serde_json::to_value(phone()).unwrap();
    let list = crate::js::stringify(
        &json!([p, { "kind": "android", "id": "../x", "name": "x", "form": "phone" }]),
    );
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("name", "a")
        .append_pair("platform", "darwin")
        .append_pair("emulators", &list)
        .finish();
    assert_eq!(
        parse_helper_query(&q(&query), "x", 1.0).unwrap()["emulators"],
        json!([p])
    );
    assert!(
        parse_helper_query(&q("name=a&platform=darwin"), "x", 1.0)
            .unwrap()
            .get("emulators")
            .is_none()
    );
    let u = helper_url(
        "http://mini:7850",
        "mbp",
        "darwin",
        &[],
        &HARNESSES,
        Some(&[phone()]),
    )
    .unwrap();
    let back = search_params(u.split_once('?').unwrap().1);
    assert_eq!(
        back.iter().find(|(k, _)| k == "emulators").unwrap().1,
        emulators_param(&[phone()])
    );
    let none = helper_url("http://mini:7850", "mbp", "darwin", &[], &HARNESSES, None).unwrap();
    assert!(!none.contains("emulators"));
}

#[test]
fn refuses_a_bad_name_platform_or_opener() {
    for bad in [
        "platform=darwin".to_string(),
        "name=a%20b&platform=darwin".into(),
        format!("name={}&platform=darwin", "x".repeat(65)),
        "name=a&platform=Mac%20OS".into(),
    ] {
        assert!(parse_helper_query(&q(&bad), "a", 0.0).is_err(), "{bad}");
    }
    assert_eq!(
        parse_helper_query(&q("name=a&platform=darwin&openers=emacs"), "a", 0.0),
        Err("openers= names an opener canopy does not know: emacs".into())
    );
}

// describe("parseHelperReply")

#[test]
fn ok_and_error_frames() {
    assert_eq!(
        parse_helper_reply(r#"{"id":3,"ok":true}"#),
        Some(Reply::Ok {
            id: 3.0,
            note: None
        })
    );
    assert_eq!(
        parse_helper_reply(r#"{"id":4,"error":"no kitty"}"#),
        Some(Reply::Error {
            id: 4.0,
            error: "no kitty".into()
        })
    );
}

#[test]
fn a_success_may_carry_a_note() {
    assert_eq!(
        parse_helper_reply(r#"{"id":5,"ok":true,"note":"still booting"}"#),
        Some(Reply::Ok {
            id: 5.0,
            note: Some("still booting".into())
        })
    );
    assert_eq!(
        parse_helper_reply(r#"{"id":5,"ok":true,"note":""}"#),
        Some(Reply::Ok {
            id: 5.0,
            note: None
        })
    );
}

#[test]
fn clips_a_long_error() {
    let r = parse_helper_reply(&json!({ "id": 1, "error": "e".repeat(900) }).to_string());
    match r {
        Some(Reply::Error { error, .. }) => assert_eq!(error.len(), 500),
        other => panic!("{other:?}"),
    }
}

#[test]
fn null_for_anything_else() {
    for text in [
        "nope",
        "[]",
        r#"{"id":"3","ok":true}"#,
        r#"{"id":3}"#,
        r#"{"id":1.5,"ok":true}"#,
    ] {
        assert_eq!(parse_helper_reply(text), None, "{text}");
    }
}

// describe("parseHelperIntent")

fn intent(text: &str) -> Option<Value> {
    parse_helper_intent(text).map(|i| i.to_value())
}

#[test]
fn an_emulator_intent_with_a_device_id_of_its_kinds_shape_and_an_http_address() {
    let ok =
        json!({ "kind": "android", "device": "privatelm", "url": "http://100.68.139.95:7861/app" });
    let frame = |e: Value| json!({ "id": 2, "emulator": e }).to_string();
    assert_eq!(
        intent(&frame(ok.clone())),
        Some(json!({ "id": 2, "emulator": ok }))
    );
    let turned = with(ok.clone(), json!({ "turned": true }));
    assert_eq!(
        intent(&frame(turned.clone())),
        Some(json!({ "id": 2, "emulator": turned }))
    );
    assert_eq!(
        intent(&frame(with(ok.clone(), json!({ "turned": "yes" })))),
        Some(json!({ "id": 2, "emulator": ok }))
    );
    assert_eq!(
        intent(&frame(with(ok.clone(), json!({ "device": "-wipe-data" })))),
        None
    );
    assert_eq!(
        intent(&frame(with(ok.clone(), json!({ "kind": "ios" })))),
        None
    );
    assert_eq!(
        intent(&frame(with(ok, json!({ "url": "file:///etc/hosts" })))),
        None
    );
}

#[test]
fn open_with_the_agent_settings_normalized() {
    let text = json!({ "id": 1, "open": { "app": "kitty", "path": "ssh://mini/home/eric/dev/x", "agent": { "model": "opus", "yolo": "yes" }, "tab": true } }).to_string();
    assert_eq!(
        intent(&text),
        Some(json!({
            "id": 1,
            "open": { "app": "kitty", "path": "ssh://mini/home/eric/dev/x", "agent": with(default_agent(), json!({ "model": "opus" })), "tab": true },
        }))
    );
}

#[test]
fn open_without_settings_gets_the_defaults_and_tab_off() {
    assert_eq!(
        intent(r#"{"id":2,"open":{"app":"code","path":"/r"}}"#),
        Some(
            json!({ "id": 2, "open": { "app": "code", "path": "/r", "agent": default_agent(), "tab": false } })
        )
    );
}

#[test]
fn file_with_a_bad_line_falling_to_1() {
    assert_eq!(
        intent(r#"{"id":3,"file":{"path":"/r","file":"a.ts","line":12}}"#),
        Some(json!({ "id": 3, "file": { "path": "/r", "file": "a.ts", "line": 12 } }))
    );
    assert_eq!(
        intent(r#"{"id":3,"file":{"path":"/r","file":"a.ts","line":-1}}"#),
        Some(json!({ "id": 3, "file": { "path": "/r", "file": "a.ts", "line": 1 } }))
    );
}

#[test]
fn group_with_each_repos_settings_normalized() {
    let text = json!({
        "id": 4,
        "group": { "app": "kitty", "name": "web", "repos": ["/a", "/b"], "agents": { "/a": { "effort": "high" }, "/b": 7 } },
    })
    .to_string();
    assert_eq!(
        intent(&text),
        Some(json!({
            "id": 4,
            "group": {
                "app": "kitty", "name": "web", "repos": ["/a", "/b"],
                "agents": { "/a": with(default_agent(), json!({ "effort": "high" })), "/b": default_agent() },
            },
        }))
    );
}

#[test]
fn a_groups_primary_rides_along_when_it_is_a_member_and_drops_when_it_is_not() {
    let frame = |primary: &str| {
        json!({ "id": 5, "group": { "app": "agent", "name": "w", "repos": ["/a", "/b"], "agents": {}, "primary": primary } })
            .to_string()
    };
    match parse_helper_intent(&frame("/b")).map(|i| i.ask) {
        Some(Ask::Group { primary, .. }) => assert_eq!(primary.as_deref(), Some("/b")),
        other => panic!("{other:?}"),
    }
    match parse_helper_intent(&frame("/z")).map(|i| i.ask) {
        Some(Ask::Group { primary, .. }) => assert_eq!(primary, None),
        other => panic!("{other:?}"),
    }
}

#[test]
fn null_for_a_malformed_frame() {
    for text in [
        "{",
        r#"{"open":{"app":"kitty","path":"/r"}}"#,
        r#"{"id":1,"open":{"app":"emacs","path":"/r"}}"#,
        r#"{"id":1,"file":{"path":"/r"}}"#,
        r#"{"id":1,"group":{"app":"kitty","name":"n","repos":["/a",1]}}"#,
        r#"{"id":1,"stop":true}"#,
    ] {
        assert_eq!(parse_helper_intent(text), None, "{text}");
    }
}

// describe("helperOpeners")

#[test]
fn a_bare_mac_has_terminal_finder_and_the_agent_through_terminal() {
    assert_eq!(
        helper_openers("darwin", |_| false),
        ["terminal", "finder", "agent"]
    );
}

#[test]
fn a_full_mac_has_everything_in_the_menus_order() {
    assert_eq!(
        helper_openers("darwin", |_| true),
        ["kitty", "terminal", "code", "finder", "agent", "herdr"]
    );
}

#[test]
fn linux_needs_kitty_for_a_shell_and_the_agent_xdg_open_for_the_folder() {
    assert_eq!(
        helper_openers("linux", |n| n == "kitty"),
        ["kitty", "agent"]
    );
    assert_eq!(
        helper_openers("linux", |n| n == "code" || n == "xdg-open"),
        ["code", "finder"]
    );
    assert!(helper_openers("linux", |_| false).is_empty());
}

#[test]
fn an_unknown_platform_offers_nothing() {
    assert!(helper_openers("win32", |_| true).is_empty());
}

// describe("reachFrom")

#[test]
fn a_backend_local_repo_is_reached_over_the_backends_ssh_alias() {
    assert_eq!(
        reach_from("/home/eric/dev/x", Some("macmini-2018"), false),
        Ok("ssh://macmini-2018/home/eric/dev/x".into())
    );
}

#[test]
fn a_repo_on_another_host_keeps_its_own_locator() {
    assert_eq!(
        reach_from("ssh://qnap/share/r", Some("macmini-2018"), false),
        Ok("ssh://qnap/share/r".into())
    );
    assert_eq!(
        reach_from("ssh://qnap/share/r", None, false),
        Ok("ssh://qnap/share/r".into())
    );
}

#[test]
fn without_an_alias_a_local_repo_cannot_be_reached() {
    assert!(reach_from("/home/eric/dev/x", None, false).is_err());
    assert!(reach_from("/home/eric/dev/x", Some(""), false).is_err());
}

#[test]
fn a_helper_on_the_backends_own_machine_keeps_the_path_alias_or_not() {
    assert_eq!(
        reach_from("/home/eric/dev/x", Some("macmini-2018"), true),
        Ok("/home/eric/dev/x".into())
    );
    assert_eq!(
        reach_from("/home/eric/dev/x", None, true),
        Ok("/home/eric/dev/x".into())
    );
    assert_eq!(
        reach_from("ssh://qnap/share/r", None, true),
        Ok("ssh://qnap/share/r".into())
    );
}

// describe("parseDefaultGateway")

#[test]
fn reads_the_default_routes_gateway_out_of_proc_net_route() {
    let text = [
        "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT",
        "eth0\t00000000\t0130A8C0\t0003\t0\t0\t0\t00000000\t0\t0\t0",
        "eth0\t0030A8C0\t00000000\t0001\t0\t0\t0\t00F0FFFF\t0\t0\t0",
    ]
    .join("\n");
    assert_eq!(parse_default_gateway(&text), Some("192.168.48.1".into()));
}

#[test]
fn null_without_a_default_route_or_with_nothing_to_read() {
    assert_eq!(
        parse_default_gateway("Iface\tDestination\tGateway\neth0\t0030A8C0\t00000000\t0001"),
        None
    );
    assert_eq!(parse_default_gateway(""), None);
}

// describe("staleHelpers")

fn peers() -> Vec<(&'static str, f64)> {
    vec![("mbp", 1_000.0), ("notebook", 1_000.0 + HELPER_DEAD as f64)]
}

#[test]
fn names_the_peers_not_heard_from_inside_the_deadline() {
    let dead = HELPER_DEAD as f64;
    assert!(stale_helpers(peers(), 1_000.0 + dead, dead).is_empty());
    assert_eq!(stale_helpers(peers(), 1_001.0 + dead, dead), ["mbp"]);
    assert_eq!(
        stale_helpers(peers(), 1_001.0 + dead * 2.0, dead),
        ["mbp", "notebook"]
    );
}

#[test]
fn takes_its_own_deadline_and_nothing_is_stale_in_an_empty_list() {
    assert_eq!(stale_helpers(peers(), 1_100.0, 50.0), ["mbp"]);
    assert!(stale_helpers(Vec::<(&str, f64)>::new(), 5e12, HELPER_DEAD as f64).is_empty());
}

// describe("helperRefusal")

fn codex() -> Value {
    with(
        default_agent(),
        json!({ "harness": "codex", "extra": "--search" }),
    )
}

fn open(app: &str, agent: Value) -> Ask {
    Ask::Open {
        app: app.into(),
        path: "ssh://mini/r".into(),
        agent,
        tab: false,
    }
}

fn group(app: &str, agents: Vec<(&str, Value)>) -> Ask {
    Ask::Group {
        app: app.into(),
        name: "w".into(),
        repos: agents.iter().map(|(k, _)| k.to_string()).collect(),
        agents: agents
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        primary: None,
    }
}

#[test]
fn a_helper_older_than_harnesses_is_not_sent_a_codex_start_it_would_run_claude_with_codexs_flags() {
    assert_eq!(
        helper_refusal("mbp", None, &open("agent", codex())),
        Some("the helper on mbp is older than codex support and would start claude in its place: update canopy there and restart canopy helper".into())
    );
    assert!(
        helper_refusal("mbp", None, &open("herdr", codex()))
            .unwrap()
            .contains("older than codex support")
    );
    assert!(
        helper_refusal(
            "mbp",
            None,
            &group("agent", vec![("a", default_agent()), ("b", codex())])
        )
        .unwrap()
        .contains("older")
    );
    // claude it always ran, and an opener that starts no agent reads no harness
    assert_eq!(
        helper_refusal("mbp", None, &open("agent", default_agent())),
        None
    );
    assert_eq!(helper_refusal("mbp", None, &open("kitty", codex())), None);
    assert_eq!(
        helper_refusal("mbp", None, &group("kitty", vec![("a", codex())])),
        None
    );
    let file = Ask::File {
        path: "/r".into(),
        file: "a.ts".into(),
        line: 1,
        column: None,
    };
    assert_eq!(helper_refusal("mbp", None, &file), None);
}

#[test]
fn a_helper_that_names_the_harness_is_sent_it() {
    let both = ["claude".to_string(), "codex".to_string()];
    assert_eq!(
        helper_refusal("mbp", Some(&both), &open("agent", codex())),
        None
    );
    assert_eq!(
        helper_refusal("mbp", Some(&both[..1]), &open("agent", codex())),
        Some("the helper on mbp cannot start codex".into())
    );
}

#[test]
fn a_reply_frame_is_what_json_stringify_writes() {
    assert_eq!(
        Reply::Ok {
            id: 1.0,
            note: None
        }
        .to_json(),
        r#"{"id":1,"ok":true}"#
    );
    assert_eq!(
        Reply::Ok {
            id: 2.5,
            note: Some("n".into())
        }
        .to_json(),
        r#"{"id":2.5,"ok":true,"note":"n"}"#
    );
    assert_eq!(
        Reply::Error {
            id: 3.0,
            error: "no \"kitty\"".into()
        }
        .to_json(),
        r#"{"id":3,"error":"no \"kitty\""}"#
    );
}
