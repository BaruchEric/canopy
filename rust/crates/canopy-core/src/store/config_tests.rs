//! store.test.ts, case by case where the code is ported, on a scratch
//! config dir per test (never `$CANOPY_CONFIG_DIR`), and the config shapes
//! `scripts/gen-config-fixtures.ts` had the TypeScript's own `saveConfig`
//! write, byte for byte.

use super::*;
use serde_json::json;

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn dir_of(t: &tempfile::TempDir) -> String {
    t.path().to_string_lossy().into_owned()
}

fn write(t: &tempfile::TempDir, text: &str) {
    std::fs::write(t.path().join("config.json"), text).unwrap();
}

fn read(t: &tempfile::TempDir) -> String {
    std::fs::read_to_string(t.path().join("config.json")).unwrap()
}

fn load(t: &tempfile::TempDir) -> Value {
    load_config_at(&dir_of(t)).unwrap()
}

#[test]
fn every_config_shape_saves_as_the_typescripts_save_config_wrote_it() {
    let shapes: Value = serde_json::from_str(include_str!("config-shapes.json")).unwrap();
    for (name, shape) in shapes.as_object().unwrap() {
        let t = scratch();
        if let Some(input) = shape["input"].as_str() {
            write(&t, input);
        }
        let d = dir_of(&t);
        save_config_at(&d, &load_config_at(&d).unwrap()).unwrap();
        assert_eq!(read(&t), shape["output"].as_str().unwrap(), "{name}");
    }
}

#[test]
fn defaults_when_no_file_exists() {
    let t = scratch();
    let cfg = load(&t);
    assert_eq!(cfg["port"], json!(7850));
    assert_eq!(cfg["workspaces"], json!([]));
    assert_eq!(cfg["fetch"], json!(true));
    assert_eq!(cfg["harness"], Value::Null);
    assert_eq!(cfg["warm"], json!({}));
    assert!(
        std::fs::read_dir(t.path()).unwrap().next().is_none(),
        "a read writes nothing"
    );
}

#[test]
fn normalizes_a_missing_or_malformed_harness_list_and_keeps_an_explicit_empty_list() {
    let t = scratch();
    write(&t, r#"{"favorites": ["/star"]}"#);
    assert_eq!(load(&t)["harness"], Value::Null);
    write(&t, r#"{"harness": ["/a", "", "/a", 7, "/b"]}"#);
    assert_eq!(load(&t)["harness"], json!(["/a", "/b"]));
    write(&t, r#"{"harness": []}"#);
    assert_eq!(load(&t)["harness"], json!([]));
}

#[test]
fn a_malformed_config_can_be_seeded_as_an_explicit_empty_list() {
    let t = scratch();
    write(&t, "not json");
    assert_eq!(load(&t)["harness"], Value::Null);
    let names: Vec<String> = std::fs::read_dir(t.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.iter().any(|n| n.starts_with("config.json.corrupt-")),
        "{names:?}"
    );
    assert!(!names.iter().any(|n| n == "config.json"));
    let d = dir_of(&t);
    assert!(seed_harness_at(&d, &[]).unwrap().is_empty());
    assert!(seed_harness_at(&d, &["/later".into()]).unwrap().is_empty());
    assert_eq!(load(&t)["harness"], json!([]));
}

#[test]
fn repeated_starts_move_the_root_to_the_front_and_keep_the_original_harness() {
    let t = scratch();
    let d = dir_of(&t);
    assert_eq!(
        seed_harness_at(&d, &["/app".into(), "".into(), "/app".into()]).unwrap(),
        ["/app"]
    );
    assert_eq!(seed_harness_at(&d, &["/later".into()]).unwrap(), ["/app"]);
    for n in 0..11 {
        remember_root_at(&d, &format!("/r{n}")).unwrap();
    }
    remember_root_at(&d, "/r5").unwrap();
    assert_eq!(
        load(&t)["recentRoots"],
        json!([
            "/r5", "/r10", "/r9", "/r8", "/r7", "/r6", "/r4", "/r3", "/r2", "/r1"
        ])
    );
    assert_eq!(load(&t)["harness"], json!(["/app"]));
}

#[test]
fn machine_warm_normalization_keeps_only_explicit_counts_from_1_to_2() {
    let t = scratch();
    write(
        &t,
        r#"{"warm": {"/one": 1, "/two": 2, "/zero": 0, "/large": 3, "/fraction": 1.5, "/text": "2", "": 1}}"#,
    );
    assert_eq!(load(&t)["warm"], json!({ "/one": 1, "/two": 2 }));
}

#[test]
fn fetch_is_off_only_when_the_file_says_so_in_so_many_words() {
    let t = scratch();
    write(&t, r#"{"fetch": false}"#);
    assert_eq!(load(&t)["fetch"], json!(false));
    write(&t, r#"{"fetch": "no"}"#);
    assert_eq!(load(&t)["fetch"], json!(true));
}

#[test]
fn a_failed_config_read_rejects_edits_without_erasing_settings() {
    use std::os::unix::fs::PermissionsExt as _;
    if rustix::process::getuid().is_root() {
        return; // root reads a file of mode 0 anyway
    }
    let t = scratch();
    let original = r#"{"favorites":["/original"],"recentRoots":["/original"]}"#;
    write(&t, original);
    let path = t.path().join("config.json");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let r = remember_root_at(&dir_of(&t), "/new");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        r,
        Err(format!(
            "EACCES: permission denied, open '{}'",
            path.display()
        ))
    );
    assert_eq!(read(&t), original);
}

#[test]
fn an_unreadable_config_link_rejects_edits_without_replacing_the_link() {
    let t = scratch();
    let path = t.path().join("config.json");
    std::os::unix::fs::symlink("config.json", &path).unwrap();
    let r = remember_root_at(&dir_of(&t), "/new");
    assert_eq!(
        r,
        Err(format!(
            "ELOOP: too many symbolic links encountered, open '{}'",
            path.display()
        ))
    );
    assert_eq!(
        std::fs::read_link(&path).unwrap(),
        std::path::Path::new("config.json")
    );
}

#[test]
fn labels_become_ids_unique_and_never_the_launch_roots() {
    assert_eq!(slugify("wsl:dev"), "wsl-dev");
    assert_eq!(slugify("  My Work Stuff "), "my-work-stuff");
    assert_eq!(slugify("***"), "source");
    assert_eq!(unique_id("dev", &["dev".into(), "dev-2".into()]), "dev-3");
    assert_eq!(unique_id("launch", &[]), "launch-2");
}

#[test]
fn a_default_label_is_the_folder_name_with_the_host_for_ssh() {
    let local = |p: &str| SourceInput::Local {
        path: p.into(),
        label: None,
    };
    let forge = |u: &str| SourceInput::Forgejo {
        url: u.into(),
        token_file: None,
        label: None,
    };
    assert_eq!(default_label(&local("/Users/me/work/")), "work");
    assert_eq!(
        default_label(&SourceInput::Ssh {
            host: "wsl".into(),
            path: "/home/me/dev".into(),
            label: None
        }),
        "wsl:dev"
    );
    assert_eq!(
        default_label(&forge("https://git.beric.ca")),
        "git.beric.ca"
    );
    assert_eq!(
        default_label(&forge("http://192.168.1.76:3030")),
        "192.168.1.76"
    );
    assert_eq!(default_label(&local("/")), "/");
    assert_eq!(default_label(&forge("HTTPS://:9")), "HTTPS://:9");
}

fn ids(t: &tempfile::TempDir) -> Vec<String> {
    load(t)["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn sources_persist_refuse_a_duplicate_place_and_go_away() {
    let t = scratch();
    let d = dir_of(&t);
    let a = add_source_at(
        &d,
        &SourceInput::Local {
            path: "/Users/me/work".into(),
            label: None,
        },
    )
    .unwrap();
    assert_eq!(
        a,
        json!({ "id": "work", "label": "work", "kind": "local", "path": "/Users/me/work" })
    );
    let b = add_source_at(
        &d,
        &SourceInput::Ssh {
            host: "wsl".into(),
            path: "/home/me/work".into(),
            label: Some("work".into()),
        },
    )
    .unwrap();
    assert_eq!(b["id"], "work-2");
    assert_eq!(
        add_source_at(
            &d,
            &SourceInput::Local {
                path: "/Users/me/work".into(),
                label: None
            }
        ),
        Err("already added as work".into())
    );
    // same path on a different host is a different place
    let c = add_source_at(
        &d,
        &SourceInput::Ssh {
            host: "mini".into(),
            path: "/home/me/work".into(),
            label: None,
        },
    )
    .unwrap();
    assert_eq!(c["id"], "mini-work");
    assert_eq!(ids(&t), ["work", "work-2", "mini-work"]);
    let left = remove_source_at(&d, "work-2").unwrap();
    let left: Vec<&str> = left.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(left, ["work", "mini-work"]);
}

#[test]
fn a_forge_is_stored_by_address_with_the_tokens_path_and_never_the_token() {
    let t = scratch();
    let d = dir_of(&t);
    let forge = |token: Option<&str>| SourceInput::Forgejo {
        url: "https://git.beric.ca".into(),
        token_file: token.map(String::from),
        label: None,
    };
    let f = add_source_at(&d, &forge(Some("~/secrets/forgejo.txt"))).unwrap();
    assert_eq!(
        f,
        json!({ "id": "git-beric-ca", "label": "git.beric.ca", "kind": "forgejo",
                "url": "https://git.beric.ca", "tokenFile": "~/secrets/forgejo.txt" })
    );
    assert_eq!(
        add_source_at(&d, &forge(None)),
        Err("already added as git.beric.ca".into())
    );
    // a folder and a forge are never the same place, whatever they are called
    let dir_source = add_source_at(
        &d,
        &SourceInput::Local {
            path: "/tmp/git.beric.ca".into(),
            label: None,
        },
    )
    .unwrap();
    assert_eq!(dir_source["id"], "git-beric-ca-2");
    remove_source_at(&d, "git-beric-ca").unwrap();
    remove_source_at(&d, "git-beric-ca-2").unwrap();
    assert!(ids(&t).is_empty());
}

#[test]
fn two_saves_at_once_each_land_whole_and_neither_loses_its_file() {
    let t = scratch();
    let d = dir_of(&t);
    let base = load(&t);
    let mut long = base.clone();
    let repos: Vec<String> = (0..200).map(|i| format!("repo-{i}")).collect();
    long["workspaces"] = json!([{ "name": "long", "repos": repos }]);
    let mut kept = base.clone();
    kept["keepShells"] = json!(true);
    for _ in 0..20 {
        std::thread::scope(|s| {
            s.spawn(|| save_config_at(&d, &long).unwrap());
            s.spawn(|| save_config_at(&d, &kept).unwrap());
        });
        let cfg = load(&t);
        assert!(
            cfg["keepShells"] == json!(true) || cfg["workspaces"].as_array().unwrap().len() == 1
        );
    }
    // nothing was quarantined as unreadable, and no temporary file is left
    let left: Vec<String> = std::fs::read_dir(t.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|f| f.contains(".corrupt-") || f.contains(".tmp-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn peer_fields_default_and_repair() {
    let t = scratch();
    write(
        &t,
        r#"{"self": "mac", "peers": [{"name": "mini", "alias": "mini-peer", "root": "dev"}], "peerSync": "loud", "seed": "x"}"#,
    );
    let cfg = load(&t);
    assert_eq!(cfg["self"], "mac");
    assert_eq!(
        cfg["peers"],
        json!([{ "name": "mini", "alias": "mini-peer", "root": "dev", "role": "git" }])
    );
    assert_eq!(cfg["peerSync"], "off");
    assert_eq!(cfg["seed"], json!([".env", ".env.local"]));
}

#[test]
fn extend_owners_is_empty_by_default_and_keeps_github_logins_only() {
    let t = scratch();
    write(&t, "{}");
    assert_eq!(load(&t)["extendOwners"], json!([]));
    write(
        &t,
        r#"{"extendOwners": ["acme", "", "-bad", "a/b", 7, "Side-Org", "acme"]}"#,
    );
    assert_eq!(load(&t)["extendOwners"], json!(["acme", "Side-Org"]));
}

/// task overrides: the setters wait on the server; a bad entry saved by
/// hand is dropped on load.
#[test]
fn set_replace_clear_and_bad_entries_dropped_on_load() {
    let t = scratch();
    let d = dir_of(&t);
    let mut cfg = load(&t);
    cfg["tasks"] = json!({ "/s": [{ "name": "ok", "cmd": "a" }, { "name": "Bad" }] });
    save_config_at(&d, &cfg).unwrap();
    assert_eq!(
        load(&t)["tasks"]["/s"],
        json!([{ "name": "ok", "cmd": "a" }])
    );
}

#[test]
fn an_entry_written_before_roles_reads_as_the_repos_whole_pick() {
    let t = scratch();
    write(
        &t,
        r#"{"agents": {"/old": {"model": "sonnet", "effort": "low", "yolo": false, "extra": ""}}}"#,
    );
    assert_eq!(
        load(&t)["agents"]["/old"],
        json!({ "all": { "harness": "claude", "model": "sonnet", "effort": "low", "yolo": false, "extra": "" } })
    );
}

#[test]
fn keep_awake_is_off_by_default_saved_by_name_and_a_hand_edited_junk_mode_reads_as_off() {
    let t = scratch();
    assert_eq!(load(&t)["awake"], "off");
    write(&t, r#"{"awake": "working"}"#);
    assert_eq!(load(&t)["awake"], "working");
    write(&t, r#"{"awake": "sometimes"}"#);
    assert_eq!(load(&t)["awake"], "off");
}

/// workspace look
#[test]
fn keeps_a_primary_that_is_a_member_and_a_known_color() {
    assert_eq!(
        normalize_workspace(
            &json!({ "name": "w", "repos": ["/a", "/b"], "primary": "/b", "color": "sky" })
        ),
        Some(json!({ "name": "w", "repos": ["/a", "/b"], "primary": "/b", "color": "sky" }))
    );
}

#[test]
fn drops_a_primary_that_is_not_a_member_and_a_color_not_in_the_palette() {
    assert_eq!(
        normalize_workspace(
            &json!({ "name": "w", "repos": ["/a"], "primary": "/zzz", "color": "#ff0000" })
        ),
        Some(json!({ "name": "w", "repos": ["/a"] }))
    );
}

#[test]
fn refuses_junk() {
    assert_eq!(normalize_workspace(&Value::Null), None);
    assert_eq!(
        normalize_workspace(&json!({ "name": 3, "repos": [] })),
        None
    );
    assert_eq!(
        normalize_workspace(&json!({ "name": "w", "repos": "x" })),
        None
    );
}

/// capacity.test.ts's "normalizeCapacity" as the config holds the result
/// (the struct's own cases are in capacity/tests.rs)
#[test]
fn normalize_capacity_test() {
    assert_eq!(
        capacity_json(None),
        json!({ "lowHold": 0.7, "normalHold": 0.9, "weeklyLowHold": 0.85, "observedFiveHourUsd": null })
    );
    assert_eq!(
        capacity_json(Some(
            &json!({ "lowHold": 0.5, "normalHold": 2, "weeklyLowHold": 0, "observedFiveHourUsd": 40 })
        )),
        json!({ "lowHold": 0.5, "normalHold": 0.9, "weeklyLowHold": 0.85, "observedFiveHourUsd": 40 })
    );
    assert_eq!(
        capacity_json(Some(&json!({ "observedFiveHourUsd": -1 })))["observedFiveHourUsd"],
        Value::Null
    );
    assert_eq!(
        capacity_json(Some(&json!({ "observedFiveHourUsd": "40" })))["observedFiveHourUsd"],
        Value::Null
    );
}

#[test]
fn a_file_javascript_reads_and_serde_cannot_hold_is_kept_and_refused() {
    for text in [r#"{"port": 1e400}"#, r#"{"a": "\ud800"}"#, "\"a\u{1F600}\""] {
        let t = scratch();
        write(&t, text);
        assert_eq!(
            load_config_at(&dir_of(&t)),
            Err(LoadError::Unheld),
            "{text}"
        );
        assert_eq!(read(&t), text, "never moved aside");
        assert!(with_config_at(&dir_of(&t), |_| Ok(())).is_err());
        assert_eq!(read(&t), text);
    }
}

#[test]
fn a_directory_in_its_place_is_buns_read_error() {
    let t = scratch();
    std::fs::create_dir(t.path().join("config.json")).unwrap();
    assert_eq!(
        load_config_at(&dir_of(&t)),
        Err(LoadError::Io(
            "EISDIR: illegal operation on a directory, read".into()
        ))
    );
}

#[test]
fn a_save_makes_the_folder_and_leaves_the_file_as_writefile_makes_it() {
    use std::os::unix::fs::PermissionsExt as _;
    let t = scratch();
    let d = format!("{}/a/b", dir_of(&t));
    save_config_at(&d, &json!({ "x": 1 })).unwrap();
    let path = format!("{d}/config.json");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "{\n  \"x\": 1\n}\n"
    );
    // 0666 less the umask, as Node's writeFile creates it: never executable
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode & 0o711, 0o600, "{mode:o}");
}

#[test]
fn a_config_serde_cannot_hold_says_why_and_where_one_it_can_or_no_json_says_nothing() {
    let why = |raw: &str| config_unheld_in(raw).unwrap_or_default();
    // a lone surrogate: serde stops at the escape it cannot pair
    assert_eq!(
        why(r#"{"a": "\ud800"}"#),
        "unexpected end of hex escape at line 1 column 14"
    );
    assert!(
        why(r#"{"port": 1e400}"#).starts_with("number out of range at line 1"),
        "{}",
        why(r#"{"port": 1e400}"#)
    );
    let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
    assert!(
        why(&deep).starts_with("recursion limit exceeded"),
        "{}",
        why(&deep)
    );
    assert!(why("\"caf\u{1F332}\"").contains("U+FFFF"));
    // what serde holds, and what is no JSON at all (moved aside), are not refused
    assert_eq!(config_unheld_in(r#"{"port": 7850, "a": "🌲"}"#), None);
    assert_eq!(config_unheld_in("\"cafe\""), None);
    assert_eq!(config_unheld_in("{ not json"), None);
    assert_eq!(config_unheld_in(""), None);
}
