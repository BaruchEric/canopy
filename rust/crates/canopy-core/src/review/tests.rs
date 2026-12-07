//! `src/core/review.test.ts`, case by case, against real repos. The sort's
//! transpiler is Bun's own (`BunTranspile`), as the TypeScript's is.

use super::*;
use crate::pathx::{dirname, join};
use crate::worktree::tests::sh;
use std::collections::BTreeMap;

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn put(cwd: &str, files: &[(&str, Option<&str>)]) {
    for (name, body) in files {
        let p = join(cwd, name);
        match body {
            None => {
                let _ = std::fs::remove_file(&p);
            }
            Some(b) => {
                std::fs::create_dir_all(dirname(&p)).unwrap();
                std::fs::write(&p, b).unwrap();
            }
        }
    }
}

async fn commit_all(cwd: &str, msg: &str) {
    sh(cwd, &["add", "-A"]).await;
    sh(cwd, &["commit", "-q", "-m", msg]).await;
}

static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A repo whose main holds `before`, and a branch `run` off it holding
/// `after` on top, checked out on the branch.
async fn branch_with<F>(root: &str, before: &[(&str, Option<&str>)], after: F) -> String
where
    F: FnOnce(&str),
{
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = join(root, &format!("sort{n}"));
    let r = exec(
        &["git", "init", "-q", "-b", "main", &dir],
        &ExecOptions::default(),
    )
    .await;
    assert_eq!(r.code, 0);
    sh(&dir, &["config", "user.email", "t@t"]).await;
    sh(&dir, &["config", "user.name", "t"]).await;
    put(&dir, &[("seed.txt", Some("seed\n"))]);
    put(&dir, before);
    commit_all(&dir, "c").await;
    sh(&dir, &["checkout", "-q", "-b", "run"]).await;
    after(&dir);
    commit_all(&dir, "c").await;
    dir
}

fn files_of<'a>(f: &'a [(&'a str, Option<&'a str>)]) -> impl FnOnce(&str) + 'a {
    move |d: &str| put(d, f)
}

fn rules() -> Rules {
    Rules::File {
        auto_land: s(&["docs", "comments", "format"]),
        approve: s(&["scripts/**"]),
    }
}

async fn sort_of(dir: &str, rules: &Rules, has_gates: bool) -> Value {
    sort_branch(dir, "main", rules, has_gates, false, 1.0, &BunTranspile)
        .await
        .unwrap()
}

fn classes_of(r: &Value) -> BTreeMap<String, String> {
    r["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let cls = f["cls"].as_str().unwrap().to_string();
            let v = match f.get("why").and_then(Value::as_str) {
                Some(w) => format!("{cls}: {w}"),
                None => cls,
            };
            (f["path"].as_str().unwrap().to_string(), v)
        })
        .collect()
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

async fn one(
    root: &str,
    before: &[(&str, Option<&str>)],
    after: &[(&str, Option<&str>)],
) -> BTreeMap<String, String> {
    let dir = branch_with(root, before, files_of(after)).await;
    classes_of(&sort_of(&dir, &rules(), true).await)
}

const TS: &str =
    "/**\n * Adds.\n */\nexport function add(a: number, b: number): number {\n  return a + b;\n}\n";

fn temp() -> (tempfile::TempDir, String) {
    let t = tempfile::tempdir().unwrap();
    let p = std::fs::canonicalize(t.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    (t, p)
}

fn err(text: &str) -> String {
    parse_rules(text).unwrap_err().error
}

/* ---------- the rules file ---------- */

#[test]
fn a_good_file() {
    assert_eq!(
        parse_rules(
            r#"{"autoLand":["docs","format","docs"],"approve":["src/secrets/**"," Dockerfile "]}"#
        )
        .unwrap(),
        (s(&["docs", "format"]), s(&["src/secrets/**", "Dockerfile"]))
    );
    assert_eq!(parse_rules("{}").unwrap(), (vec![], vec![]));
}

#[test]
fn logic_never_lands_on_its_own() {
    assert_eq!(
        err(r#"{"autoLand":["docs","logic"]}"#),
        ".canopy/review.json: logic cannot land on its own; autoLand takes docs, comments and format"
    );
    assert_eq!(
        err(r#"{"autoLand":["prose"]}"#),
        r#".canopy/review.json: autoLand has "prose"; it takes docs, comments and format"#
    );
}

#[test]
fn a_bad_glob_is_named() {
    assert_eq!(
        err(r#"{"approve":["src/[ab/**"]}"#),
        ".canopy/review.json: the glob src/[ab/** leaves a bracket open"
    );
    assert!(err(r#"{"approve":["/etc/**"]}"#).contains("the glob /etc/** starts with /"));
    assert!(err(r#"{"approve":["../x"]}"#).contains("climbs out"));
    assert!(err(r#"{"approve":[3]}"#).contains("3, which is not a glob"));
}

#[test]
fn not_json_not_an_object_a_misspelt_key() {
    let e = parse_rules("{").unwrap_err();
    assert_eq!(
        e.error,
        ".canopy/review.json is not JSON: JSON Parse error: Expected '}'"
    );
    assert!(!e.unheld);
    assert!(parse_rules("😀").unwrap_err().unheld);
    assert_eq!(err("[]"), ".canopy/review.json must be an object");
    assert_eq!(
        err(r#"{"aprove":["x"]}"#),
        ".canopy/review.json: unknown key aprove; it takes autoLand and approve"
    );
}

#[tokio::test]
async fn read_from_the_main_checkout_the_file_no_file_a_broken_file() {
    let (_t, root) = temp();
    let repo = join(&root, "rules");
    std::fs::create_dir_all(join(&repo, ".canopy")).unwrap();
    assert_eq!(read_rules(&repo).await, Rules::None);
    std::fs::write(
        join(&repo, ".canopy/review.json"),
        r#"{"autoLand":["docs"],"approve":["x/**"]}"#,
    )
    .unwrap();
    assert_eq!(
        read_rules(&repo).await,
        Rules::File {
            auto_land: s(&["docs"]),
            approve: s(&["x/**"])
        }
    );
    std::fs::write(join(&repo, ".canopy/review.json"), "{").unwrap();
    assert!(
        matches!(read_rules(&repo).await, Rules::Error { error, unheld: false } if error.contains("is not JSON"))
    );
}

/* ---------- sensitive paths ---------- */

fn why(p: &str) -> Option<String> {
    sensitive_why(p, &[], false)
}

#[test]
fn canopys_own_list() {
    assert_eq!(
        why(".github/workflows/ci.yml").as_deref(),
        Some("GitHub Actions or repo settings")
    );
    assert_eq!(why("bun.lock").as_deref(), Some("a lockfile"));
    assert_eq!(why("web/package-lock.json").as_deref(), Some("a lockfile"));
    assert_eq!(
        why("docs/CLAUDE.md").as_deref(),
        Some("instructions agents read")
    );
    assert_eq!(
        why("pkg/Skill.md").as_deref(),
        Some("instructions agents read")
    );
    assert_eq!(
        why(".canopy/review.json").as_deref(),
        Some("under .canopy/, whose files run code")
    );
    assert_eq!(
        why(".canopy/gates.json").as_deref(),
        Some("under .canopy/, whose files run code")
    );
    assert_eq!(
        why("package.json").as_deref(),
        Some("package.json, which names programs that run")
    );
    assert_eq!(why("Dockerfile").as_deref(), Some("deploy config"));
    assert_eq!(why("README.md"), None);
    assert_eq!(why("src/a.ts"), None);
}

#[test]
fn agent_instructions_wherever_an_agent_looks_for_them() {
    for p in [
        ".cursor/rules/x.md",
        ".agents/a.md",
        ".github/copilot-instructions.md",
        ".github/instructions/ts.instructions.md",
        ".windsurfrules",
        ".clinerules",
        ".clinerules/one.md",
        ".claude/commands/x.md",
        ".codex/x.md",
    ] {
        assert!(why(p).is_some(), "{p}");
    }
    assert_eq!(
        why(".github/copilot-instructions.md").as_deref(),
        Some("instructions agents read")
    );
}

#[test]
fn canopys_own_workflow_folder_is_not_on_the_built_in_list_a_repo_names_it() {
    assert_eq!(why("lib/workflows/ship.md"), None);
    assert_eq!(
        sensitive_why("lib/workflows/ship.md", &s(&["lib/**"]), false).as_deref(),
        Some("matches lib/** in .canopy/review.json")
    );
}

#[test]
fn a_repo_glob_folded_only_when_the_checkout_folds_case() {
    let g = s(&["scripts/**"]);
    assert_eq!(
        sensitive_why("scripts/deploy.sh", &g, false).as_deref(),
        Some("matches scripts/** in .canopy/review.json")
    );
    assert_eq!(sensitive_why("Scripts/deploy.sh", &g, false), None);
    assert_eq!(
        sensitive_why("Scripts/deploy.sh", &g, true).as_deref(),
        Some("matches scripts/** in .canopy/review.json")
    );
    assert_eq!(
        sensitive_why("src/core/Secrets.ts", &s(&["src/core/secret*.ts"]), true).as_deref(),
        Some("matches src/core/secret*.ts in .canopy/review.json")
    );
}

#[test]
fn a_rename_or_copy_is_judged_by_both_its_paths() {
    let g = s(&["scripts/**"]);
    assert_eq!(
        file_sensitive("tools/deploy.sh", Some("scripts/deploy.sh"), &g, false).as_deref(),
        Some("moved from scripts/deploy.sh: matches scripts/** in .canopy/review.json")
    );
    assert_eq!(
        file_sensitive("scripts/deploy.sh", Some("tools/deploy.sh"), &g, false).as_deref(),
        Some("matches scripts/** in .canopy/review.json")
    );
    assert_eq!(
        file_sensitive("notes/review.json", Some(".canopy/review.json"), &[], false).as_deref(),
        Some("moved from .canopy/review.json: under .canopy/, whose files run code")
    );
    assert_eq!(file_sensitive("b.md", Some("a.md"), &[], false), None);
}

/* ---------- canopy's own rules ---------- */

fn here() -> String {
    crate::pathx::resolve(&format!("{}/../../..", env!("CARGO_MANIFEST_DIR")))
}

#[tokio::test]
async fn the_file_reads_and_every_glob_in_it_matches_a_file_in_the_tree() {
    let Rules::File { auto_land, approve } = read_rules(&here()).await else {
        panic!("canopy's review.json does not read");
    };
    assert_eq!(auto_land, s(&["docs", "comments", "format"]));
    let tracked = sh(&here(), &["ls-files"]).await;
    let tracked: Vec<&str> = tracked.lines().collect();
    for g in &approve {
        let glob = Glob::new(g);
        assert!(tracked.iter().any(|f| glob.matches(f)), "{g}");
    }
}

#[tokio::test]
async fn the_peer_gate_the_secret_store_lib_and_spec_need_approval_the_readme_is_docs() {
    let approve = match read_rules(&here()).await {
        Rules::File { approve, .. } => approve,
        _ => vec![],
    };
    for p in [
        "rust/crates/canopy-core/src/peersync.rs",
        "rust/crates/canopy-cli/src/main.rs",
        "src/core/secretwire.ts",
        "rust/crates/canopy-core/src/secretcrypt.rs",
        "rust/crates/canopy-core/src/secretfile/metadata.rs",
        "rust/crates/canopy-server/src/secret_writer.rs",
        "rust/crates/canopy-server/src/secret_reader/key.rs",
        "rust/crates/canopy-secrets/src/store.rs",
        "scripts/redeploy.sh",
        "lib/ranger.md",
        "lib/workflows/ship.md",
        "spec/blocks/agents.md",
        "Dockerfile",
        ".canopy/review.json",
    ] {
        assert!(sensitive_why(p, &approve, false).is_some(), "{p}");
    }
    assert_eq!(sensitive_why("README.md", &approve, false), None);
    assert_eq!(sensitive_why("docs/architecture.md", &approve, false), None);
    let sides = FileSides {
        old: Some("a\n".into()),
        new: Some("b\n".into()),
        changed: vec![],
    };
    assert_eq!(
        classify("README.md", &sides, &BunTranspile)
            .await
            .unwrap()
            .cls,
        "docs"
    );
}

/* ---------- the pieces of the sort ---------- */

#[test]
fn raw_entries_renames_included() {
    let z = ":100644 100644 aaa bbb M\0a.ts\0:100644 100644 ccc ddd R087\0old.md\0new.md\0:000000 100644 000 eee A\0n.md\0";
    let e =
        |status: &str, om: &str, nm: &str, os: &str, ns: &str, path: &str, from: Option<&str>| {
            RawEntry {
                status: status.into(),
                old_mode: om.into(),
                new_mode: nm.into(),
                old_sha: os.into(),
                new_sha: ns.into(),
                path: path.into(),
                from: from.map(str::to_string),
            }
        };
    assert_eq!(
        parse_raw(z),
        vec![
            e("M", "100644", "100644", "aaa", "bbb", "a.ts", None),
            e(
                "R",
                "100644",
                "100644",
                "ccc",
                "ddd",
                "new.md",
                Some("old.md")
            ),
            e("A", "000000", "100644", "000", "eee", "n.md", None),
        ]
    );
}

#[test]
fn changed_lines_leave_the_headers_out() {
    let d = "diff --git a/x.ts b/x.ts\nindex 1..2 100644\n--- a/x.ts\n+++ b/x.ts\n@@ -1 +1 @@\n--- a removed comment line\n+// added\n";
    assert_eq!(changed_lines(d), ["-- a removed comment line", "// added"]);
}

#[tokio::test]
async fn txt_mdx_and_a_docs_folder() {
    let sides = FileSides {
        old: Some("a\n".into()),
        new: Some("b\n".into()),
        changed: vec![],
    };
    let c = |p: &'static str| {
        let sides = sides.clone();
        async move { classify(p, &sides, &BunTranspile).await.unwrap() }
    };
    assert_eq!(
        c("requirements.txt").await,
        Sorted {
            cls: "logic",
            why: Some("a .txt file outside docs, which a program may read".into())
        }
    );
    assert_eq!(c("CMakeLists.txt").await.cls, "logic");
    assert_eq!(c("LICENSE.txt").await.cls, "docs");
    assert_eq!(c("docs/notes.txt").await.cls, "docs");
    assert_eq!(c("guide.rst").await.cls, "docs");
    assert_eq!(c("page.mdx").await.cls, "logic");
    assert_eq!(c("docs/page.mdx").await.cls, "logic");
    assert_eq!(c("docs/site.css").await.cls, "logic");
    assert_eq!(c("docs/diagram.excalidraw").await.cls, "docs");
    assert_eq!(c("docs/Makefile").await.cls, "logic");
}

#[tokio::test]
async fn every_directive_the_pattern_names() {
    let base = "export const x = 1;\n";
    for d in [
        "// @ts-nocheck",
        "// @ts-check",
        "// @ts-ignore",
        "// @ts-expect-error",
        "// eslint-disable-next-line",
        "/* eslint-enable */",
        "// oxlint-disable-next-line no-console",
        "/* oxlint-enable */",
        "// biome-ignore lint: x",
        "// deno-lint-ignore",
        "// prettier-ignore",
        "/* c8 ignore next */",
        "/* istanbul ignore next */",
        "/** @jsx h */",
        "/** @jsxImportSource preact */",
        "/* @vite-ignore */",
        "/* webpackChunkName: \"a\" */",
        "/*#__PURE__*/",
        "/* @__NO_SIDE_EFFECTS__ */",
        "//# sourceMappingURL=x.map",
        "/// <reference types=\"bun\" />",
        "#!/usr/bin/env bun",
    ] {
        let sides = FileSides {
            old: Some(base.into()),
            new: Some(format!("{d}\n{base}")),
            changed: vec![d.into()],
        };
        let got = classify("x.ts", &sides, &BunTranspile).await.unwrap();
        assert_eq!(got.cls, "logic", "{d}");
        assert!(
            got.why.unwrap_or_default().starts_with("a directive: "),
            "{d}"
        );
    }
}

/* ---------- the sort ---------- */

#[tokio::test]
async fn a_spec_md_only_diff_remains_docs_that_require_approval() {
    let (_t, root) = temp();
    let dir = branch_with(
        &root,
        &[("SPEC.md", Some("# x\n\n## Stack\n- Vite 8.3.2\n"))],
        files_of(&[("SPEC.md", Some("# x\n\n## Stack\n- Vite 8.4.0\n"))]),
    )
    .await;
    let r = sort_of(&dir, &rules(), true).await;
    assert_eq!(
        (r["verdict"].clone(), classes_of(&r)),
        (json!("approve"), map(&[("SPEC.md", "docs")]))
    );
    assert_eq!(r["files"][0]["sensitive"], "instructions agents read");
}

#[tokio::test]
async fn each_class_and_a_verdict_of_auto_when_they_all_may_land() {
    let (_t, root) = temp();
    let a_new = TS.replace("Adds.", "Adds two numbers.");
    let dir = branch_with(
        &root,
        &[
            ("README.md", Some("# x\n")),
            ("a.ts", Some(TS)),
            (
                "b.ts",
                Some("export function f(a: number, b: number) { return a + b; }\n"),
            ),
        ],
        |d: &str| {
            put(
                d,
                &[
                    ("README.md", Some("# x\n\nMore words.\n")),
                    ("a.ts", Some(&a_new)),
                    (
                        "b.ts",
                        Some("export function f(a: number, b: number) {\n  return a + b;\n}\n"),
                    ),
                    ("docs/new.md", Some("new\n")),
                ],
            )
        },
    )
    .await;
    let r = sort_of(&dir, &rules(), true).await;
    assert_eq!(
        classes_of(&r),
        map(&[
            ("README.md", "docs"),
            ("a.ts", "comments"),
            ("b.ts", "format"),
            ("docs/new.md", "docs")
        ])
    );
    assert_eq!(r["verdict"], "auto");
    assert!(r.get("sensitiveId").is_none());
    assert_eq!(
        (r["base"].clone(), r["head"].clone()),
        (
            json!(sh(&dir, &["rev-parse", "main"]).await),
            json!(sh(&dir, &["rev-parse", "HEAD"]).await)
        )
    );
    let keys: Vec<&String> = r.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["verdict", "files", "base", "head", "at"]);
}

#[tokio::test]
async fn a_code_change_is_logic_and_waits_for_land() {
    let (_t, root) = temp();
    let after = TS.replace("a + b", "a - b");
    let dir = branch_with(&root, &[("a.ts", Some(TS))], |d: &str| {
        put(d, &[("a.ts", Some(&after))])
    })
    .await;
    let r = sort_of(&dir, &rules(), true).await;
    assert_eq!(
        (r["verdict"].clone(), classes_of(&r)),
        (json!("land"), map(&[("a.ts", "logic")]))
    );
}

#[tokio::test]
async fn what_the_comment_check_sees_through() {
    let (_t, root) = temp();
    let cases: &[(&str, &str, &str)] = &[
        (
            "/*\n * note\n */\nexport const x = 1;\n",
            "/*\n */ export const y = 2; /*\n */\nexport const x = 1;\n",
            "logic",
        ),
        (
            "export const s = `a\nb`;\n",
            "export const s = `a\n// x\nb`;\n",
            "logic",
        ),
        (
            "export const a: number = 1;\n",
            "export const a: 1 = 1;\n",
            "logic",
        ),
        (
            "export const x = 1;\n",
            "export const x = 1; // the one\n",
            "logic",
        ),
        (
            "export const x = 1;\n",
            "// @ts-ignore\nexport const x = 1;\n",
            "logic: a directive: @ts-ignore",
        ),
        (
            "export const x = 1;\n",
            "// eslint-disable-next-line\nexport const x = 1;\n",
            "logic: a directive: eslint-disable",
        ),
        (
            "export const x = 1;\n",
            "// oxlint-disable-next-line no-console\nexport const x = 1;\n",
            "logic: a directive: oxlint-disable",
        ),
        (
            "export const x = 1;\n",
            "export const x = ;\n// broken\n",
            "logic: does not parse",
        ),
    ];
    for (before, after, want) in cases {
        assert_eq!(
            one(&root, &[("a.ts", Some(before))], &[("a.ts", Some(after))]).await,
            map(&[("a.ts", want)]),
            "{after}"
        );
    }
}

#[tokio::test]
async fn a_macro_import_never_runs_the_guard_catches_the_plain_form_and_the_transpiler_refuses_the_rest()
 {
    let (_t, root) = temp();
    let sentinel = join(&root, "macro-ran");
    let macro_ts = format!(
        "import {{ writeFileSync }} from \"node:fs\";\nexport function m() {{ writeFileSync({}, \"ran\"); return 1; }}\n",
        json!(sentinel)
    );
    let before = [
        ("m.ts", Some(macro_ts.as_str())),
        ("a.ts", Some("export const v = 1;\n")),
    ];
    let plain = one(
        &root,
        &before,
        &[(
            "a.ts",
            Some("import { m } from \"./m.ts\" with { type: \"macro\" };\nexport const v = m();\n"),
        )],
    )
    .await;
    assert_eq!(plain["a.ts"], "logic: a macro import");
    let quoted = one(&root, &before, &[("a.ts", Some("import { m } from \"./m.ts\" with { \"type\": \"macro\" };\nexport const v = m();\n"))]).await;
    assert_eq!(quoted["a.ts"], "logic: a macro import");
    // an escape the guard cannot read reaches the transpiler, which refuses it
    let escaped = one(&root, &before, &[("a.ts", Some("import { m } from \"./m.ts\" with { type: \"\\u006dacro\" };\nexport const v = m();\n"))]).await;
    assert_eq!(escaped["a.ts"], "logic: does not parse");
    assert!(!std::path::Path::new(&sentinel).exists());
}

#[tokio::test]
async fn a_rename_a_delete_a_mode_change_a_symlink_and_a_binary_file_are_logic() {
    let (_t, root) = temp();
    let dir = branch_with(
        &root,
        &[
            ("old.md", Some("o\n")),
            ("gone.md", Some("g\n")),
            ("run.sh", Some("echo\n")),
            ("pic.md", Some("p\n")),
        ],
        |d: &str| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::rename(join(d, "old.md"), join(d, "new.md")).unwrap();
            std::fs::remove_file(join(d, "gone.md")).unwrap();
            std::fs::set_permissions(join(d, "run.sh"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
            std::os::unix::fs::symlink("new.md", join(d, "link.md")).unwrap();
            std::fs::write(join(d, "pic.md"), [0x50u8, 0, 0x4e, 0x47]).unwrap();
        },
    )
    .await;
    assert_eq!(
        classes_of(&sort_of(&dir, &rules(), true).await),
        map(&[
            ("new.md", "logic: renamed from old.md"),
            ("gone.md", "logic: deleted"),
            ("run.sh", "logic: mode 100644 to 100755"),
            ("link.md", "logic: a symlink"),
            ("pic.md", "logic: binary"),
        ])
    );
}

#[tokio::test]
async fn a_new_markdown_file_is_docs_a_script_in_docs_is_code() {
    let (_t, root) = temp();
    assert_eq!(
        one(
            &root,
            &[],
            &[
                ("notes/new.md", Some("hi\n")),
                ("docs/build.ts", Some("export const x = 1;\n")),
                ("docs/guide.txt", Some("words\n"))
            ]
        )
        .await,
        map(&[
            ("notes/new.md", "docs"),
            ("docs/build.ts", "logic"),
            ("docs/guide.txt", "docs")
        ])
    );
}

#[tokio::test]
async fn a_sensitive_file_needs_approval_a_comment_only_change_included_with_an_id() {
    let (_t, root) = temp();
    let after = TS.replace("Adds.", "Adds them.");
    let dir = branch_with(&root, &[("scripts/go.ts", Some(TS))], |d: &str| {
        put(d, &[("scripts/go.ts", Some(&after))])
    })
    .await;
    let r = sort_of(&dir, &rules(), true).await;
    assert_eq!(r["verdict"], "approve");
    assert_eq!(
        r["files"],
        json!([{ "path": "scripts/go.ts", "cls": "comments", "sensitive": "matches scripts/** in .canopy/review.json" }])
    );
    let id = r["sensitiveId"].as_str().unwrap();
    assert!(id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()));
}

#[tokio::test]
async fn deleting_the_rules_file_or_moving_a_script_out_of_scripts_needs_approval() {
    let (_t, root) = temp();
    let del = branch_with(
        &root,
        &[(".canopy/review.json", Some("{}\n"))],
        files_of(&[(".canopy/review.json", None)]),
    )
    .await;
    let del = sort_of(&del, &rules(), true).await;
    assert_eq!(
        (del["verdict"].clone(), del["files"][0]["sensitive"].clone()),
        (
            json!("approve"),
            json!("under .canopy/, whose files run code")
        )
    );
    let moved = branch_with(
        &root,
        &[("scripts/deploy.sh", Some("echo deploy\n"))],
        |d: &str| {
            std::fs::create_dir_all(join(d, "tools")).unwrap();
            std::fs::rename(join(d, "scripts/deploy.sh"), join(d, "tools/deploy.sh")).unwrap();
        },
    )
    .await;
    let moved = sort_of(&moved, &rules(), true).await;
    assert_eq!(moved["verdict"], "approve");
    assert_eq!(moved["files"][0]["path"], "tools/deploy.sh");
    assert_eq!(moved["files"][0]["from"], "scripts/deploy.sh");
    assert_eq!(
        moved["files"][0]["sensitive"],
        "moved from scripts/deploy.sh: matches scripts/** in .canopy/review.json"
    );
    assert!(moved["sensitiveId"].as_str().is_some_and(|s| !s.is_empty()));
}

#[tokio::test]
async fn the_sensitive_id_stays_when_main_gains_lines_above_the_change_and_moves_on_a_trailing_space()
 {
    let (_t, root) = temp();
    let body: String = (0..20).map(|i| format!("line {i}\n")).collect();
    let after = body.replace("line 15", "line fifteen");
    let dir = branch_with(&root, &[("scripts/s.sh", Some(&body))], |d: &str| {
        put(d, &[("scripts/s.sh", Some(&after))])
    })
    .await;
    let first = sort_of(&dir, &rules(), true).await;
    sh(&dir, &["checkout", "-q", "main"]).await;
    put(
        &dir,
        &[("scripts/s.sh", Some(&format!("# head\n# more\n{body}")))],
    );
    commit_all(&dir, "main moves").await;
    sh(&dir, &["checkout", "-q", "run"]).await;
    sh(&dir, &["rebase", "-q", "main"]).await;
    let again = sort_of(&dir, &rules(), true).await;
    assert_ne!(again["head"], first["head"]);
    assert_eq!(again["sensitiveId"], first["sensitiveId"]);
    put(
        &dir,
        &[(
            "scripts/s.sh",
            Some(&format!(
                "# head\n# more\n{}",
                body.replace("line 15", "line fifteen ")
            )),
        )],
    );
    commit_all(&dir, "a trailing space").await;
    assert_ne!(
        sort_of(&dir, &rules(), true).await["sensitiveId"],
        first["sensitiveId"]
    );
}

#[tokio::test]
async fn no_rules_no_gates_broken_rules_and_too_many_files() {
    let (_t, root) = temp();
    let dir = branch_with(
        &root,
        &[("README.md", Some("a\n"))],
        files_of(&[("README.md", Some("b\n"))]),
    )
    .await;
    let r = sort_of(&dir, &Rules::None, true).await;
    assert_eq!(
        (r["verdict"].clone(), r["why"].clone()),
        (json!("land"), json!("no review rules"))
    );
    let r = sort_of(&dir, &rules(), false).await;
    assert_eq!(
        (r["verdict"].clone(), r["why"].clone()),
        (json!("land"), json!("no gates to run"))
    );
    let r = sort_of(
        &dir,
        &Rules::Error {
            error: "bad".into(),
            unheld: false,
        },
        true,
    )
    .await;
    assert_eq!(
        (r["verdict"].clone(), r["why"].clone()),
        (json!("approve"), json!("bad"))
    );
    assert_eq!(r["sensitiveId"].as_str().unwrap().len(), 40);
    let r = sort_of(
        &dir,
        &Rules::File {
            auto_land: s(&["comments"]),
            approve: vec![],
        },
        true,
    )
    .await;
    assert_eq!(r["verdict"], "land");
    let names: Vec<String> = (0..=MAX_FILES).map(|i| format!("n/{i}.md")).collect();
    let many_files: Vec<(&str, Option<&str>)> =
        names.iter().map(|n| (n.as_str(), Some("x\n"))).collect();
    let many = branch_with(&root, &[], files_of(&many_files)).await;
    let many = sort_of(&many, &rules(), true).await;
    assert_eq!(
        (
            many["verdict"].clone(),
            many["why"].clone(),
            many["files"].as_array().unwrap().len(),
            many["files"][0]["why"].clone()
        ),
        (
            json!("land"),
            json!(format!("over {MAX_FILES} files, not read")),
            MAX_FILES + 1,
            json!(format!("not read: over {MAX_FILES} files"))
        )
    );
}
