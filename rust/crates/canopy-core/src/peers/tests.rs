//! peers.test.ts, case by case, and the config reads.

use super::*;
use serde_json::json;

fn s(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|x| x.to_string()).collect()
}

fn ssh_peer(name: &str, alias: &str, root: &str) -> Peer {
    Peer {
        name: name.into(),
        alias: Some(alias.into()),
        root: root.into(),
        role: PeerRole::Git,
        repos: None,
    }
}

#[test]
fn peers_need_a_name_an_alias_and_a_root() {
    let v = json!([
        { "name": "mini", "alias": "eric@macmini-ts", "root": "/srv/dev", "role": "mirror", "repos": ["a", "", 3] },
        { "name": "mini", "alias": "x", "root": "/y" },
        { "name": "Bad", "alias": "x", "root": "/y" },
        { "name": "gpd", "alias": "@gpd", "root": "/y" },
        { "name": "nb", "alias": "gpd", "root": "/a/../b" },
        { "name": "de-soto", "alias": "desoto", "root": "~/dev", "role": "boss" },
        "x"
    ]);
    assert_eq!(
        serde_json::to_string(&normalize_peers(&v)).unwrap(),
        r#"[{"name":"mini","alias":"eric@macmini-ts","root":"/srv/dev","role":"mirror","repos":["a"]},{"name":"de-soto","alias":"desoto","root":"~/dev","role":"git"}]"#
    );
    assert_eq!(peer_sync(&json!({ "peerSync": "dry" })), "dry");
    assert_eq!(peer_sync(&json!({ "peerSync": "yes" })), "off");
    assert!(!is_ssh_alias("-x") && !is_ssh_alias("a b") && is_ssh_alias("a.b-c_d"));
}

#[test]
fn a_peer_name_is_a_lowercase_slug_that_is_not_origin() {
    assert!(is_peer_name("mini"));
    assert!(is_peer_name("de-soto2"));
    assert!(!is_peer_name("origin"));
    assert!(!is_peer_name("2mini"));
    assert!(!is_peer_name("Mini"));
    assert!(!is_peer_name(""));
    assert!(!is_peer_name(&"a".repeat(33)));
}

#[test]
fn the_settings_read_self_peers_seed_and_mode() {
    let st = peer_settings(&json!({
        "self": "mac",
        "peers": [{ "name": "mini", "alias": "mini", "root": "dev" }],
        "peerSync": "on",
        "seed": [".env", "a/b"]
    }));
    assert_eq!(st.self_name.as_deref(), Some("mac"));
    assert_eq!(st.peers, vec![ssh_peer("mini", "mini", "dev")]);
    assert_eq!(st.seed, s(&[".env"]));
    assert_eq!(st.sync, "on");
    let none = peer_settings(&json!({ "self": "Mac" }));
    assert_eq!(none.self_name, None);
    assert_eq!(none.seed, s(&DEFAULT_SEED));
    assert_eq!(none.sync, "off");
}

// describe("normalizePeers")

#[test]
fn keeps_a_well_formed_entry_and_defaults_role_to_git() {
    assert_eq!(
        normalize_peers(&json!([{ "name": "mini", "alias": "mini-peer", "root": "dev" }])),
        vec![ssh_peer("mini", "mini-peer", "dev")]
    );
}

#[test]
fn keeps_repos_globs_and_the_mirror_role() {
    let p = normalize_peers(
        &json!([{ "name": "qnap", "alias": "nas", "root": "/share/x", "role": "mirror", "repos": ["a/*"] }]),
    );
    assert_eq!(
        p,
        vec![Peer {
            name: "qnap".into(),
            alias: Some("nas".into()),
            root: "/share/x".into(),
            role: PeerRole::Mirror,
            repos: Some(s(&["a/*"])),
        }]
    );
}

#[test]
fn drops_entries_with_a_bad_name_alias_or_root_and_duplicates() {
    let v = json!([
        { "name": "Mini!", "alias": "a", "root": "dev" },
        { "name": "ok", "alias": "-oProxyCommand=x", "root": "dev" },
        { "name": "ok", "alias": "a", "root": "" },
        { "name": "origin", "alias": "a", "root": "dev" },
        { "name": "gpd", "alias": "gpd", "root": "dev" },
        { "name": "gpd", "alias": "other", "root": "dev" },
        "junk"
    ]);
    assert_eq!(normalize_peers(&v), vec![ssh_peer("gpd", "gpd", "dev")]);
}

#[test]
fn anything_but_an_array_is_no_peers() {
    assert_eq!(normalize_peers(&Value::Null), vec![]);
    assert_eq!(normalize_peers(&json!({ "name": "x" })), vec![]);
}

// describe("normalizeSeed")

#[test]
fn defaults_when_missing_keeps_plain_names_drops_paths() {
    assert_eq!(normalize_seed(None), s(&DEFAULT_SEED));
    assert_eq!(
        normalize_seed(Some(&json!([".env", "config/.env", "", 3, ".env.*.local"]))),
        s(&[".env", ".env.*.local"])
    );
}

// describe("urls and refspecs")

#[test]
fn ssh_peer_url_is_alias_root_id_a_local_peer_is_a_path() {
    let mini = ssh_peer("mini", "mini-peer", "dev");
    assert_eq!(
        peer_url(&mini, "dev-tools/canopy"),
        "mini-peer:dev/dev-tools/canopy"
    );
    assert_eq!(peer_url(&Peer::local("mini", "/tmp/p"), "a"), "/tmp/p/a");
}

#[test]
fn refspecs_keep_branches_and_wip_in_the_peers_namespace() {
    assert_eq!(
        peer_refspecs("mini"),
        [
            "+refs/heads/*:refs/remotes/mini/*".to_string(),
            "+refs/wip/*:refs/peer-wip/mini/*".to_string()
        ]
    );
}

// describe("globs")

#[test]
fn star_stays_inside_a_folder_double_star_crosses() {
    assert!(glob_match("dev-tools/*", "dev-tools/canopy"));
    assert!(!glob_match("dev-tools/*", "dev-tools/canopy/sub"));
    assert!(glob_match("dev-tools/**", "dev-tools/canopy/sub"));
    assert!(glob_match(".env.*.local", ".env.dev.local"));
    assert!(!glob_match("a.b", "aXb"));
}

#[test]
fn repo_wanted_no_globs_means_every_repo() {
    let mini = ssh_peer("mini", "mini-peer", "dev");
    assert!(repo_wanted(&mini, "x/y"));
    let keel = Peer {
        repos: Some(s(&["web-apps/keel"])),
        ..mini
    };
    assert!(!repo_wanted(&keel, "x/y"));
}

#[test]
fn seed_wanted_matches_the_basename() {
    assert!(seed_wanted(&s(&[".env"]), "apps/api/.env"));
    assert!(!seed_wanted(&s(&[".env"]), ".env.example"));
}

// describe("ffTarget")

fn tip(peer: &str, hash: &str, ahead: u64, behind: u64) -> Tip {
    Tip {
        peer: peer.into(),
        hash: hash.into(),
        ahead,
        behind,
    }
}

fn contains(pairs: &[&str]) -> impl Fn(&str, &str) -> bool {
    let pairs: Vec<String> = s(pairs);
    move |a, b| a == b || pairs.contains(&format!("{a}>{b}"))
}

#[test]
fn current_when_no_peer_is_ahead() {
    assert_eq!(
        ff_target("main", &[tip("mini", "a", 0, 2)], contains(&[])),
        FfDecision::default()
    );
}

#[test]
fn fast_forwards_to_the_one_peer_ahead() {
    assert_eq!(
        ff_target("main", &[tip("mini", "b", 3, 0)], contains(&[])),
        FfDecision {
            to: Some(("mini".into(), "b".into())),
            diverged: vec![]
        }
    );
}

#[test]
fn picks_the_tip_that_contains_the_others() {
    let tips = [tip("mini", "b", 1, 0), tip("gpd", "c", 2, 0)];
    assert_eq!(
        ff_target("main", &tips, contains(&["c>b"])).to,
        Some(("gpd".into(), "c".into()))
    );
}

#[test]
fn peers_that_disagree_with_each_other_nothing_moves_both_listed() {
    let tips = [tip("mini", "b", 1, 0), tip("gpd", "c", 1, 0)];
    let d = ff_target("main", &tips, contains(&[]));
    assert_eq!(d.to, None);
    let mut peers: Vec<&str> = d.diverged.iter().map(|x| x.peer.as_str()).collect();
    peers.sort();
    assert_eq!(peers, ["gpd", "mini"]);
}

#[test]
fn a_peer_diverged_from_us_is_reported_another_may_still_fast_forward() {
    let tips = [tip("mini", "b", 2, 1), tip("gpd", "c", 1, 0)];
    let d = ff_target("feat/x", &tips, contains(&[]));
    assert_eq!(d.to, Some(("gpd".into(), "c".into())));
    assert_eq!(
        d.diverged,
        vec![PeerBranch {
            branch: "feat/x".into(),
            peer: "mini".into(),
            ahead: 2,
            behind: 1
        }]
    );
}

// describe("parsers")

fn rl(r: &str, hash: &str) -> RefLine {
    RefLine {
        r#ref: r.into(),
        hash: hash.into(),
    }
}

#[test]
fn ref_lines() {
    assert_eq!(
        parse_ref_lines("aaa refs/heads/main\nbbb refs/heads/feat/x\n"),
        vec![rl("refs/heads/main", "aaa"), rl("refs/heads/feat/x", "bbb")]
    );
}

#[test]
fn ref_lines_skips_lines_with_no_space() {
    assert_eq!(
        parse_ref_lines("aaa refs/heads/main\nmalformed\nccc refs/heads/other\n"),
        vec![rl("refs/heads/main", "aaa"), rl("refs/heads/other", "ccc")]
    );
}

#[test]
fn wip_lines_strip_the_peer_namespace_and_keep_slashes_in_the_branch() {
    assert_eq!(
        parse_wip_lines("h1 1790000000 p1 refs/peer-wip/mini/feat/x\n", "mini"),
        vec![PeerWip {
            peer: "mini".into(),
            branch: "feat/x".into(),
            at: 1_790_000_000_000,
            parent: "p1".into(),
            hash: "h1".into(),
            files: 0,
            paths: None,
        }]
    );
}

fn wp(status: &str, path: &str) -> PeerWipPath {
    PeerWipPath {
        status: status.into(),
        path: path.into(),
    }
}

#[test]
fn name_status_pairs_with_the_list_capped_and_the_count_kept() {
    let out = "M\0a.txt\0A\0dir/with space.md\0D\0gone\0";
    assert_eq!(
        parse_name_status(out, WIP_PATHS),
        (
            3,
            vec![
                wp("M", "a.txt"),
                wp("A", "dir/with space.md"),
                wp("D", "gone")
            ]
        )
    );
    assert_eq!(parse_name_status(out, 1), (3, vec![wp("M", "a.txt")]));
    assert_eq!(parse_name_status("", WIP_PATHS), (0, vec![]));
}

#[test]
fn missing_vs_unreachable() {
    assert!(peer_missing(
        "fatal: '/x' does not appear to be a git repository"
    ));
    assert!(peer_missing("canopy-peer: not a repo: x"));
    // a seed the peer's incubator has since ended: its clone here is an orphan
    assert!(peer_missing(
        "canopy-peer: there is no such seed\nfatal: Could not read from remote repository."
    ));
    assert!(peer_unreachable(
        "ssh: connect to host mac-peer port 22: Operation timed out"
    ));
    assert!(peer_unreachable("ssh: Could not resolve hostname mac-peer"));
    assert!(peer_unreachable("Connection closed by 100.1.2.3 port 22"));
    assert!(!peer_unreachable("fatal: bad object"));
    assert_eq!(
        unreachable_line(
            "Connection closed by 100.1.2.3 port 22\r\nfatal: Could not read from remote repository.\n"
        ),
        "Connection closed by 100.1.2.3 port 22"
    );
    assert_eq!(unreachable_line("fatal: bad object"), "");
    // JavaScript's `i` without `u` folds ASCII alone
    assert!(!peer_unreachable("ſsh: Could not resolve"));
    assert!(peer_unreachable("SSH: COULD NOT RESOLVE"));
}

#[test]
fn busy_markers_cover_every_in_progress_operation() {
    assert_eq!(
        BUSY_MARKERS,
        [
            "MERGE_HEAD",
            "rebase-merge",
            "rebase-apply",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "BISECT_LOG",
            "index.lock"
        ]
    );
}

// describe("parseQuotedWords")

#[test]
fn reads_what_git_and_remote_command_send() {
    assert_eq!(
        parse_quoted_words("git-upload-pack 'dev/São Paulo'"),
        Some(s(&["git-upload-pack", "dev/São Paulo"]))
    );
    assert_eq!(
        parse_quoted_words("'canopy-peer' 'seed' 'a b' '.env'"),
        Some(s(&["canopy-peer", "seed", "a b", ".env"]))
    );
    assert_eq!(parse_quoted_words("'it'\\''s'"), Some(s(&["it's"])));
}

#[test]
fn handles_backslash_escaping_for_any_character_like_git_sq_quote() {
    assert_eq!(
        parse_quoted_words("git-upload-pack 'dev/a'\\!'b'"),
        Some(s(&["git-upload-pack", "dev/a!b"]))
    );
    assert_eq!(parse_quoted_words("a\\;b"), Some(s(&["a;b"])));
}

#[test]
fn refuses_anything_a_shell_would_expand_or_chain() {
    for bad in [
        "a; rm -rf ~",
        "a | b",
        "$(x)",
        "`x`",
        "a && b",
        "\"$HOME\"",
        "a > f",
        "'unterminated",
    ] {
        assert_eq!(parse_quoted_words(bad), None, "{bad}");
    }
}

#[test]
fn refuses_a_trailing_lone_backslash_or_backslash_newline() {
    assert_eq!(parse_quoted_words("a\\"), None);
    assert_eq!(parse_quoted_words("a\\\n"), None);
    // half of a pair after the backslash, as the TypeScript reads it
    assert_eq!(parse_quoted_words("a\\😀"), None);
}

// describe("isSafeRel")

#[test]
fn accepts_a_plain_relative_id_or_file_name_nested_paths_included() {
    for ok in ["proj", "dev-tools/canopy", ".env", "a/b/c"] {
        assert!(is_safe_rel(ok), "{ok}");
    }
}

#[test]
fn rejects_traversal_empty_segments_and_absolute_paths() {
    for bad in [
        "../evil",
        "../../x",
        "a/../b",
        "a/./b",
        "a//b",
        "a/",
        "",
        ".",
        "..",
        "/etc/passwd",
    ] {
        assert!(!is_safe_rel(bad), "{bad}");
    }
}

#[test]
fn rejects_a_leading_dash_on_the_whole_name_and_nul_or_newline() {
    assert!(!is_safe_rel("-rf"));
    assert!(!is_safe_rel("--upload-pack=x"));
    assert!(!is_safe_rel("a\0b"));
    assert!(!is_safe_rel("a\nb"));
    // a dash mid-path is not a leading dash on the whole name
    assert!(is_safe_rel("web-apps/-foo"));
}

// describe("linkPeers")

#[test]
fn attaches_state_by_id_and_keeps_untouched_repos_identical() {
    use crate::types::Repo;
    let a = Repo {
        id: "a".into(),
        ..Default::default()
    };
    let b = Repo {
        id: "b".into(),
        ..Default::default()
    };
    let st = PeerState {
        at: 1,
        ..Default::default()
    };
    let out = link_peers(
        vec![a.clone(), b.clone()],
        &HashMap::from([("a".to_string(), st.clone())]),
    );
    assert_eq!(
        out[0],
        Repo {
            peers: Some(serde_json::to_value(&st).unwrap()),
            ..a
        }
    );
    assert_eq!(out[1], b);
}
