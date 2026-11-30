//! The cases of src/core/builtincheck.test.ts.
use super::*;
use std::fs::{self, write};
use tempfile::{TempDir, tempdir};

fn seed() -> TempDir {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join(".canopy")).unwrap();
    dir
}

fn put(dir: &TempDir, name: &str, text: &str) {
    write(dir.path().join(".canopy").join(name), text).unwrap();
}

async fn check(dir: &TempDir, cmd: &str, exit: i64, output: &str) {
    let got = builtin_check(cmd, dir.path(), |_| async { Ok(None) }).await;
    assert_eq!(
        got,
        CheckResult {
            exit,
            output: output.into(),
            away: false
        }
    );
}

const GOOD: &str = r#"{"kind":"new","host":"vercel","why":"nothing close"}"#;

#[tokio::test]
async fn a_line_starting_with_at_is_a_builtin_even_when_the_name_is_unknown() {
    let dir = seed();
    for command in ["@pick-check", "@anything; echo hi"] {
        assert!(is_builtin_check(command));
    }
    for command in [" @pick-check", "bun test"] {
        assert!(!is_builtin_check(command));
    }
    for command in ["@nope", "@pick-check; echo hi"] {
        check(&dir, command, 2, &format!("no built-in check {command}")).await;
    }
}

#[tokio::test]
async fn pick_check_missing_bad_refused_then_ok() {
    let dir = seed();
    check(
        &dir,
        "@pick-check",
        1,
        ".canopy/pick.json is missing: research ends by writing it",
    )
    .await;
    put(&dir, "pick.json", "{");
    check(
        &dir,
        "@pick-check",
        1,
        ".canopy/pick.json: pick.json is not JSON",
    )
    .await;
    put(
        &dir,
        "pick.json",
        r#"{"kind":"renovate","host":"vercel","why":"x","target":"https://github.com/a/b"}"#,
    );
    check(
        &dir,
        "@pick-check",
        1,
        ".canopy/pick.json: a renovate pick needs the upstream's SPDX license",
    )
    .await;
    put(&dir, "pick.json", GOOD);
    check(
        &dir,
        "@pick-check",
        1,
        ".canopy/research.md is missing: research writes it before the pick",
    )
    .await;
    put(&dir, "research.md", "");
    check(&dir, "@pick-check", 0, "pick ok: new on vercel").await;
}

#[tokio::test]
async fn a_host_this_phase_cannot_deploy_and_a_later_backend_refusal_fail_before_the_judge() {
    let dir = seed();
    put(&dir, "research.md", "# Research");
    put(&dir, "pick.json", &GOOD.replace("vercel", "vercel+convex"));
    let phase = builtin_check("@pick-check", dir.path(), |_| async {
        panic!("keeper called before phase refusal")
    })
    .await;
    assert_eq!(phase.exit, 1);
    assert_eq!(
        phase.output,
        format!(".canopy/pick.json: {}", crate::sprout::CONVEX_PARKED)
    );

    let input = r#"{"kind":"renovate","host":"vercel","why":"a maintained fork","target":"https://github.com/up/lib","license":"MIT"}"#;
    put(&dir, "pick.json", input);
    let why = "GitHub says https://github.com/up/lib is GPL-3.0, not the MIT scout read";
    let refused = builtin_check("@pick-check", dir.path(), |p| async move {
        assert_eq!(p, parse_pick(input).unwrap());
        Ok(Some(why.into()))
    })
    .await;
    assert_eq!(refused.exit, 1);
    assert_eq!(refused.output, format!(".canopy/pick.json: {why}"));
    check(&dir, "@pick-check", 0, "pick ok: renovate on vercel").await;
}

#[tokio::test]
async fn questions_requires_intent_then_a_list_canopy_can_read() {
    let dir = seed();
    check(
        &dir,
        "@questions",
        1,
        ".canopy/intent.md is missing: clarify writes it before its questions",
    )
    .await;
    put(&dir, "intent.md", "# Intent");
    check(
        &dir,
        "@questions",
        1,
        ".canopy/questions.json is missing: write [] when nothing needs asking",
    )
    .await;
    put(&dir, "questions.json", "{");
    check(
        &dir,
        "@questions",
        1,
        ".canopy/questions.json: questions.json is not JSON",
    )
    .await;
    for (text, output) in [
        ("[]", "0 questions"),
        (r#"[{"question":"who is it for?"}]"#, "1 questions"),
    ] {
        put(&dir, "questions.json", text);
        check(&dir, "@questions", 0, output).await;
    }
}

#[tokio::test]
async fn advice_requires_a_retro_then_a_list_canopy_can_read() {
    let dir = seed();
    check(
        &dir,
        "@advice",
        1,
        ".canopy/retro.md is missing: the retro writes it before its advice",
    )
    .await;
    put(&dir, "retro.md", "# Retro");
    check(
        &dir,
        "@advice",
        1,
        ".canopy/advice.json is missing: write [] when there is no advice",
    )
    .await;
    put(
        &dir,
        "advice.json",
        r#"[{"key":"Not A Slug","lesson":"x"}]"#,
    );
    let bad = builtin_check("@advice", dir.path(), |_| async { Ok(None) }).await;
    assert_eq!(bad.exit, 1);
    assert!(bad.output.starts_with(".canopy/advice.json: advice 1: key"));
    for (text, output) in [
        ("[]", "no advice"),
        (r#"[{"key":"a","lesson":"one"}]"#, "1 piece of advice"),
        (
            r#"[{"key":"a","lesson":"one"},{"key":"b","lesson":"two","file":"scout"}]"#,
            "2 pieces of advice",
        ),
    ] {
        put(&dir, "advice.json", text);
        check(&dir, "@advice", 0, output).await;
    }
}

#[tokio::test]
async fn a_seeds_bunfig_preload_never_runs() {
    let dir = seed();
    write(dir.path().join("bunfig.toml"), "preload = [\"./p.ts\"]\n").unwrap();
    write(dir.path().join("p.ts"), "await Bun.write('ran', 'x');\n").unwrap();
    put(&dir, "research.md", "");
    put(&dir, "pick.json", GOOD);
    put(&dir, "intent.md", "");
    put(&dir, "questions.json", "[]");
    check(&dir, "@pick-check", 0, "pick ok: new on vercel").await;
    check(&dir, "@questions", 0, "0 questions").await;
    assert!(!dir.path().join("ran").exists());
}

#[tokio::test]
async fn a_symlink_or_oversize_file_is_a_failed_check() {
    let dir = seed();
    put(&dir, "intent.md", "");
    std::os::unix::fs::symlink("intent.md", dir.path().join(".canopy/pick.json")).unwrap();
    check(&dir, "@pick-check", 1, "@pick-check: .canopy/pick.json goes through a symlink; canopy uses only plain files in the seed").await;
    put(&dir, "questions.json", &"x".repeat(300 * 1024));
    check(
        &dir,
        "@questions",
        1,
        "@questions: .canopy/questions.json is over 256 KB",
    )
    .await;
}
