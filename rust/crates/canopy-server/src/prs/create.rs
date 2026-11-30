//! Git checks, push, and `gh pr create` for a ready branch (src/server/prs.ts).

use axum::http::StatusCode;
use canopy_core::exec::{ExecOptions, ExecResult, exec, git};
use canopy_core::js::{field, num, truthy};
use canopy_core::pathx::js_trim;
use canopy_core::pr::{parse_repo_default, pr_body, pr_number_of};
use canopy_core::remote::{is_github, parse_remote};
use canopy_core::worktree::{
    Push, dirty_files, push_branch, push_remote, rev_of, show_at_head, subjects_since,
};
use serde_json::{Map, Value, json};
use std::ffi::OsStr;
use std::path::Path;

use crate::app::AppState;

fn refusal(status: StatusCode, words: impl Into<String>) -> (StatusCode, String) {
    (status, words.into())
}

/// The last non-empty line in the same order as `lastLine()` in the Bun PR
/// hub: stderr wins when it has text, otherwise stdout does.
fn last_line(r: &ExecResult, what: &str) -> String {
    let text = if js_trim(&r.stderr).is_empty() {
        js_trim(&r.stdout)
    } else {
        js_trim(&r.stderr)
    };
    text.split('\n')
        .rfind(|line| !line.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{what} exited {}", r.code))
}

async fn gh(args: &[&str], cwd: Option<&str>) -> ExecResult {
    let mut command = vec!["gh"];
    command.extend_from_slice(args);
    exec(
        &command,
        &ExecOptions {
            cwd: cwd.map(str::to_string),
            timeout_ms: Some(60_000),
            ..ExecOptions::default()
        },
    )
    .await
}

pub(super) async fn create(
    s: &AppState,
    id: &str,
    draft: bool,
) -> Result<Value, (StatusCode, String)> {
    let Some(rec) = s.landing.record(id) else {
        return Err(refusal(StatusCode::NOT_FOUND, "no branch run by that id"));
    };

    let Some(branch_id) = rec.get("id").and_then(Value::as_str) else {
        return Err(refusal(StatusCode::BAD_REQUEST, "invalid branch id"));
    };
    if branch_id.is_empty()
        || branch_id.contains('\0')
        || Path::new(branch_id).file_name() != Some(OsStr::new(branch_id))
    {
        return Err(refusal(StatusCode::BAD_REQUEST, "invalid branch id"));
    }
    if rec.get("pr").is_some() {
        return Err(refusal(
            StatusCode::CONFLICT,
            format!("it opened PR #{} already", field(&rec, "pr")),
        ));
    }
    let run_id = field(&rec, "runId");
    if crate::branches::run_going(s, &run_id) {
        return Err(refusal(
            StatusCode::CONFLICT,
            "the run is still going; open its PR once it ends",
        ));
    }
    if rec["state"] != "ready" {
        return Err(refusal(
            StatusCode::CONFLICT,
            format!(
                "only a ready run opens a PR; this one is {}",
                field(&rec, "state")
            ),
        ));
    }
    if let Some(held) = s.landing.queue_hold(branch_id) {
        return Err(refusal(
            StatusCode::CONFLICT,
            format!("{held}; a run lands or opens a PR, never both"),
        ));
    }

    let dir = field(&rec, "dir");
    if !dirty_files(&dir).await.is_ok_and(|files| files.is_empty()) {
        return Err(refusal(
            StatusCode::CONFLICT,
            "its worktree has changes not committed",
        ));
    }

    let repo_path = field(&rec, "repoPath");
    let target = field(&rec, "target");
    let Some(remote) = push_remote(&repo_path, &target).await else {
        return Err(refusal(
            StatusCode::CONFLICT,
            "its repo has no remote to push to",
        ));
    };
    let remote_url = git(&repo_path, &["remote", "get-url", &remote]).await;
    let Some(remote_ref) = (remote_url.code == 0)
        .then(|| parse_remote(&remote_url.stdout))
        .flatten()
        .filter(|remote_ref| is_github(&remote_ref.host))
    else {
        return Err(refusal(
            StatusCode::CONFLICT,
            format!("its remote {remote} is not on GitHub"),
        ));
    };
    let slug = format!("{}/{}", remote_ref.owner, remote_ref.name).to_lowercase();

    let auth = gh(&["auth", "status"], None).await;
    if auth.code != 0 {
        return Err(refusal(
            StatusCode::CONFLICT,
            "gh is not logged in on this machine",
        ));
    }

    let Some(head) = rev_of(&dir, "HEAD").await else {
        return Err(refusal(StatusCode::CONFLICT, "its worktree is gone"));
    };
    let branch = field(&rec, "branch");
    if let Push::Rejected(why) = push_branch(&dir, &remote, &branch).await {
        return Err(refusal(
            StatusCode::CONFLICT,
            format!("the push was refused: {why}"),
        ));
    }

    let subjects = subjects_since(&dir, &target).await;
    let title = subjects
        .first()
        .map(String::as_str)
        .or_else(|| rec["note"].as_str()?.split('\n').next())
        .unwrap_or(&branch);
    let body = pr_body(&field(&rec, "note"), &subjects, rec["work"].as_str());
    let mut args = vec![
        "pr", "create", "-R", &slug, "--head", &branch, "--base", &target, "--title", title,
        "--body", &body,
    ];
    if draft {
        args.push("--draft");
    }
    let made = gh(&args, Some(&repo_path)).await;
    let Some(number) = (made.code == 0)
        .then(|| pr_number_of(&made.stdout))
        .flatten()
    else {
        return Err(refusal(
            StatusCode::BAD_GATEWAY,
            format!("gh pr create: {}", last_line(&made, "gh pr create")),
        ));
    };
    let url = js_trim(&made.stdout)
        .rsplit('\n')
        .next()
        .unwrap_or_default();
    let now = num(canopy_core::types::now_ms() as f64);
    let defaults = show_at_head(&repo_path, ".canopy/prs.json").await;
    let auto_merge = parse_repo_default(defaults.as_deref())["autoMerge"].clone();

    let mut watch = Map::new();
    for key in [
        "id", "runId", "repoId", "repoPath", "branch", "target", "dir", "note",
    ] {
        if let Some(value) = rec.get(key) {
            watch.insert(key.into(), value.clone());
        }
    }
    watch.extend([
        ("slug".into(), Value::String(slug)),
        ("remote".into(), Value::String(remote)),
        ("number".into(), num(number)),
        ("url".into(), json!(url)),
        ("autoFix".into(), Value::Bool(false)),
        ("autoMerge".into(), auto_merge),
        ("pushed".into(), Value::String(head)),
        ("attempts".into(), json!({})),
        ("seenComment".into(), num(0.0)),
        ("openedAt".into(), now.clone()),
        ("updatedAt".into(), now),
    ]);
    if let Some(work) = rec.get("work").filter(|work| truthy(Some(work))) {
        watch.insert("work".into(), work.clone());
    }
    Ok(Value::Object(watch))
}
