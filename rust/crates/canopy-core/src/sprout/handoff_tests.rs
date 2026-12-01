//! The cases of `src/core/sprout.test.ts` on a hand-off's review, its one
//! push and the notes canopy keeps, each under its TypeScript title, then
//! what Bun 1.4.5 printed for the edges those cases leave out.

use super::*;
use crate::retro::RETRO_FILES;

const REMOTE: &str = "https://github.com/eric/clms.git";
const SLUG: &str = "dark-mode";
const BAD: &str = "does not parse as a package.json, so its scripts cannot be checked";

// describe("the chain")

#[test]
fn the_hand_off_pushes_one_branch_refused_in_code_for_any_other_ref_or_remote() {
    let refusal =
        |remote: &str, push_ref: &str| branch_push_refusal(remote, push_ref, REMOTE, SLUG);
    assert_eq!(extend_branch("dark-mode"), "new/dark-mode");
    assert_eq!(refusal(REMOTE, "refs/heads/new/dark-mode"), None);
    assert_eq!(
        refusal(REMOTE, "refs/heads/main").as_deref(),
        Some("canopy pushes only refs/heads/new/dark-mode, not refs/heads/main")
    );
    assert_eq!(
        refusal(REMOTE, "+refs/heads/new/dark-mode").as_deref(),
        Some("canopy pushes only refs/heads/new/dark-mode, not +refs/heads/new/dark-mode")
    );
    assert_eq!(
        refusal(REMOTE, "refs/heads/new/other").as_deref(),
        Some("canopy pushes only refs/heads/new/dark-mode, not refs/heads/new/other")
    );
    assert_eq!(
        refusal(REMOTE, "new/dark-mode").as_deref(),
        Some("canopy pushes only refs/heads/new/dark-mode, not new/dark-mode")
    );
    assert_eq!(
        refusal(
            "https://github.com/eric/other.git",
            "refs/heads/new/dark-mode"
        )
        .as_deref(),
        Some(
            "canopy pushes only to https://github.com/eric/clms.git, the extend target's own remote"
        )
    );
    assert_eq!(
        branch_push_refusal(
            REMOTE,
            "refs/heads/new/dark-mode",
            "https://gitlab.com/eric/clms.git",
            SLUG
        )
        .as_deref(),
        Some("https://gitlab.com/eric/clms.git is not a github.com repo")
    );
}

// "NOTE_FILES holds every note canopy or a stage writes under .canopy/"
#[test]
fn note_files_holds_every_note_canopy_or_a_stage_writes_under_canopy() {
    let listed = [
        ".canopy/questions.json",
        ".canopy/research.md",
        ".canopy/pick.json",
        ".canopy/eval.md",
        ".canopy/smoke.md",
        ".canopy/accept.md",
    ];
    for f in SEED_FILES.iter().chain(&listed).chain(RETRO_FILES) {
        assert!(NOTE_FILES.contains(f), "{f}");
    }
}

// describe("the hand-off's review"); "the text puts the flagged changes first
// and escapes what the agent named" is in tests.rs, beside hand_off_text

// "CI, deploy config and hook config are flagged at any depth and in any case;
// plain code is not"
#[test]
fn ci_deploy_config_and_hook_config_are_flagged_at_any_depth_and_in_any_case_plain_code_is_not() {
    assert_eq!(
        hand_off_flag(".GITHUB/workflows/x.yml"),
        Some("GitHub Actions or repo settings")
    );
    assert_eq!(hand_off_flag("apps/web/vercel.json"), Some("deploy config"));
    assert_eq!(hand_off_flag("Netlify.toml"), Some("deploy config"));
    assert_eq!(
        hand_off_flag("docker/Dockerfile.dev"),
        Some("deploy config")
    );
    assert_eq!(hand_off_flag("compose.prod.yaml"), Some("deploy config"));
    assert_eq!(hand_off_flag(".circleci/config.yml"), Some("CI config"));
    assert_eq!(
        hand_off_flag(".husky/pre-commit"),
        Some("package manager or git hook config")
    );
    assert_eq!(hand_off_flag("src/github.ts"), None);
    assert_eq!(hand_off_flag("docs/.github-notes.md"), None);
}

// "package.json scripts are compared by name and value; a file that does not
// parse is flagged"
#[test]
fn package_json_scripts_are_compared_by_name_and_value_a_file_that_does_not_parse_is_flagged() {
    assert_eq!(
        scripts_flag(
            Some(r#"{"scripts":{"build":"vite"}}"#),
            Some(r#"{"scripts":{"build":"vite"},"dependencies":{"a":"1"}}"#)
        ),
        None
    );
    assert_eq!(
        scripts_flag(None, Some(r#"{"scripts":{"postinstall":"sh x"}}"#)).as_deref(),
        Some("scripts changed: postinstall")
    );
    assert_eq!(
        scripts_flag(
            Some(r#"{"scripts":{"a":"1","b":"2"}}"#),
            Some(r#"{"scripts":{"a":"1"}}"#)
        )
        .as_deref(),
        Some("scripts changed: b")
    );
    assert!(
        scripts_flag(Some(r#"{"scripts":{}}"#), Some("{ nope"))
            .unwrap()
            .contains("does not parse")
    );
}

// what Bun 1.4.5 printed for the edges the cases above leave out

#[test]
fn a_path_s_edges_are_flagged_as_bun_flags_them() {
    const CI: Option<&str> = Some("CI config");
    const DEPLOY: Option<&str> = Some("deploy config");
    const HOOKS: Option<&str> = Some("package manager or git hook config");
    const GITHUB: Option<&str> = Some("GitHub Actions or repo settings");
    let rows: &[(&str, Option<&str>)] = &[
        // .github and .husky count at the root only, the CI and deploy folders at any depth
        (".github", GITHUB),
        (".github/x", GITHUB),
        ("a/.github/workflows/x.yml", None),
        (".husky", HOOKS),
        ("a/.husky", None),
        ("a/.husky/pre-commit", None),
        ("A/.CircleCI/config.yml", CI),
        ("x/.gitlab/ci.yml", CI),
        (".vercel/project.json", DEPLOY),
        ("a/.netlify/state.json", DEPLOY),
        // a file by its whole name
        (".gitlab-ci.yml", CI),
        ("sub/Jenkinsfile", CI),
        ("sub/jenkinsfile.groovy", None),
        ("Procfile", DEPLOY),
        ("wrangler.jsonc", DEPLOY),
        ("VERCEL.JSON", DEPLOY),
        (".npmrc", HOOKS),
        ("x/bunfig.toml", HOOKS),
        ("package.json", None),
        // a Dockerfile by how its name starts, a compose file with one word at most before its ending
        ("dockerfile", DEPLOY),
        ("Dockerfile.prod", DEPLOY),
        ("docker-compose.yml", DEPLOY),
        ("docker-compose.override.yaml", DEPLOY),
        ("compose.yml", DEPLOY),
        ("compose.a.b.yml", None),
        ("compose.yml\n", None),
        ("xcompose.yml", None),
        ("", None),
        ("/", None),
        // a dotted capital I lower-cases to an i and a mark, in a folder's name and a file's
        ("\u{130}/vercel.json", DEPLOY),
        ("DOCKERF\u{130}LE", None),
    ];
    for (path, want) in rows {
        assert_eq!(hand_off_flag(path), *want, "{path:?}");
    }
}

#[test]
fn scripts_are_named_and_compared_as_javascript_holds_them() {
    let many = |n: usize| {
        let scripts: Vec<String> = (0..n).map(|i| format!("\"s{i}\":\"x\"")).collect();
        format!("{{\"scripts\":{{{}}}}}", scripts.join(","))
    };
    let first_ten = "scripts changed: s0, s1, s2, s3, s4, s5, s6, s7, s8, s9";
    assert_eq!(
        scripts_flag(None, Some(&many(10))).as_deref(),
        Some(first_ten)
    );
    assert_eq!(
        scripts_flag(None, Some(&many(11))),
        Some(format!("{first_ten} and 1 more"))
    );
    assert_eq!(
        scripts_flag(None, Some(&many(12))),
        Some(format!("{first_ten} and 2 more"))
    );
    let rows: &[(Option<&str>, Option<&str>, Option<&str>)] = &[
        (None, None, None),
        // an object's names come whole-number keys first and in order, as Object.keys gives them
        (
            Some(r#"{"scripts":{"b":"1","2":"x","a":"y","10":"z"}}"#),
            Some(r#"{"scripts":{}}"#),
            Some("scripts changed: 2, 10, b, a"),
        ),
        (
            Some(r#"{"scripts":{"z":"1"}}"#),
            Some(r#"{"scripts":{"1":"a","z":"1","b":"c"}}"#),
            Some("scripts changed: 1, b"),
        ),
        (
            Some(r#"{"scripts":{"01":"x","1":"y","4294967295":"z","4294967294":"w","-1":"v"}}"#),
            None,
            Some("scripts changed: 1, 4294967294, 01, 4294967295, -1"),
        ),
        // a name is shown as one line
        (
            Some("{}"),
            Some(r#"{"scripts":{"a\nb":"x","c\u007fd":"y"}}"#),
            Some("scripts changed: a\\u000ab, c\\u007fd"),
        ),
        // values are compared as JSON.stringify prints what JSON.parse read
        (
            Some(r#"{"scripts":{"a":"1"}}"#),
            Some(r#"{"scripts":{"a":"2"}}"#),
            Some("scripts changed: a"),
        ),
        (
            Some(r#"{"scripts":{"a":1}}"#),
            Some(r#"{"scripts":{"a":1.0}}"#),
            None,
        ),
        (
            Some(r#"{"scripts":{"a":1e2}}"#),
            Some(r#"{"scripts":{"a":100}}"#),
            None,
        ),
        (
            Some(r#"{"scripts":{"a":-0}}"#),
            Some(r#"{"scripts":{"a":0}}"#),
            None,
        ),
        (
            Some(r#"{"scripts":{"a":0.1}}"#),
            Some(r#"{"scripts":{"a":0.10}}"#),
            None,
        ),
        (
            Some(r#"{"scripts":{"a":9007199254740993}}"#),
            Some(r#"{"scripts":{"a":9007199254740992}}"#),
            None,
        ),
        (
            Some(r#"{"scripts":{"a":{"x":1,"1":2}}}"#),
            Some(r#"{"scripts":{"a":{"1":2,"x":1}}}"#),
            None,
        ),
        (
            Some(r#"{"scripts":{"a":[1,{"2":1,"b":2}]}}"#),
            Some(r#"{"scripts":{"a":[1.0,{"b":2,"2":1}]}}"#),
            None,
        ),
        (
            Some(r#"{"scripts":{"a":"é"}}"#),
            Some("{\"scripts\":{\"a\":\"\u{e9}\"}}"),
            None,
        ),
        // a name given twice keeps its last value
        (
            Some(r#"{"scripts":{"a":"1","a":"2"}}"#),
            Some(r#"{"scripts":{"a":"2"}}"#),
            None,
        ),
        (
            Some(r#"{"scripts":{"a":"x"},"scripts":{"a":"y"}}"#),
            Some(r#"{"scripts":{"a":"y"}}"#),
            None,
        ),
        // what is not an object with scripts that are an object
        (Some("[]"), None, Some(BAD)),
        (Some(r#"{"scripts":[]}"#), None, Some(BAD)),
        (Some(r#"{"scripts":null}"#), None, Some(BAD)),
        (Some(r#""str""#), None, Some(BAD)),
        (Some("null"), None, Some(BAD)),
        (Some(""), None, Some(BAD)),
        // spaces around the file are fine, a byte order mark is not
        (
            Some(r#" {"scripts":{"a":"1"}} "#),
            Some("\u{feff}{\"scripts\":{\"a\":\"1\"}}"),
            Some(BAD),
        ),
        // a name every object has is a script like any other
        (
            None,
            Some(r#"{"scripts":{"constructor":"x","toString":"y"}}"#),
            Some("scripts changed: constructor, toString"),
        ),
        // except `__proto__`: where one side has no such script the TypeScript
        // reads Object.prototype in its place, which prints as "{}", so an
        // empty object under that name comes and goes unflagged
        (None, Some(r#"{"scripts":{"__proto__":{}}}"#), None),
        (
            Some(r#"{"scripts":{"__proto__":{}}}"#),
            Some(r#"{"scripts":{}}"#),
            None,
        ),
        (
            Some(r#"{"scripts":{"__proto__":{}}}"#),
            Some(r#"{"scripts":{"__proto__":{}}}"#),
            None,
        ),
        (
            None,
            Some(r#"{"scripts":{"__proto__":"x"}}"#),
            Some("scripts changed: __proto__"),
        ),
        (
            Some(r#"{"scripts":{"__proto__":{"a":1}}}"#),
            None,
            Some("scripts changed: __proto__"),
        ),
        (
            None,
            Some(r#"{"scripts":{"__proto__":[]}}"#),
            Some("scripts changed: __proto__"),
        ),
    ];
    for (before, after, want) in rows {
        assert_eq!(
            scripts_flag(*before, *after).as_deref(),
            *want,
            "{before:?} to {after:?}"
        );
    }
}

/// Three files Bun reads and serde_json does not: a string holding half a
/// surrogate pair, a number past f64 and nesting past 128 levels. Bun compares
/// their scripts, and answers null for the first pair here and "scripts
/// changed: a" for the other two. This port flags each as a file that does
/// not parse, which puts it in front of the person all the same.
#[test]
fn a_package_json_serde_json_cannot_hold_is_flagged_where_bun_compares_its_scripts() {
    let half_pair = r#"{"scripts":{"a":"\ud800"}}"#;
    assert_eq!(
        scripts_flag(Some(half_pair), Some(half_pair)).as_deref(),
        Some(BAD)
    );
    assert_eq!(
        scripts_flag(Some(r#"{"scripts":{"a":1e400}}"#), None).as_deref(),
        Some(BAD)
    );
    let deep = format!(
        "{{\"scripts\":{{\"a\":{}{}}}}}",
        "[".repeat(200),
        "]".repeat(200)
    );
    assert_eq!(scripts_flag(Some(&deep), None).as_deref(), Some(BAD));
}

#[test]
fn a_name_s_control_characters_are_escaped_as_bun_escapes_them() {
    assert_eq!(
        show_path("\u{0}\u{1f}\u{7f}\u{80} \u{e9}\u{1f600}"),
        "\\u0000\\u001f\\u007f\u{80} \u{e9}\u{1f600}"
    );
    assert_eq!(show_path("plain"), "plain");
    assert_eq!(show_path(""), "");
}

#[test]
fn a_push_s_edges_are_refused_as_bun_refuses_them() {
    let pushed = "refs/heads/new/dark-mode";
    // the remote is compared as text, so the same repo without its `.git` is another remote
    assert_eq!(
        branch_push_refusal("https://github.com/eric/clms", pushed, REMOTE, SLUG).as_deref(),
        Some(
            "canopy pushes only to https://github.com/eric/clms.git, the extend target's own remote"
        )
    );
    let scp = "git@github.com:eric/clms.git";
    assert_eq!(branch_push_refusal(scp, pushed, scp, SLUG), None);
    assert_eq!(
        branch_push_refusal("x", "y", "/home/eric/clms", "s").as_deref(),
        Some("/home/eric/clms is not a github.com repo")
    );
    // the slug is taken as it comes
    assert_eq!(
        branch_push_refusal(REMOTE, "refs/heads/new/", REMOTE, ""),
        None
    );
    assert_eq!(
        branch_push_refusal(REMOTE, "refs/heads/new/a/b", REMOTE, "a/b"),
        None
    );
}
