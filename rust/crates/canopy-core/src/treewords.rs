//! Kept worktree display, ownership and removal checks from `src/core/treewords.ts`.

use crate::js::{field, num_at, str_at, truthy_at};
use crate::pathx::{js_len, js_ws};
use serde_json::Value;

pub const TREES_SOURCE: &str = "trees";

pub fn is_tree_card(source: &str) -> bool {
    source.rsplit(crate::backendid::SEP).next() == Some(TREES_SOURCE)
}

pub fn remove_refusal(files: u64, ahead: u64, shells: u64) -> Option<String> {
    let parts = [
        (files, "changed file", ""),
        (ahead, "commit", " its base lacks"),
        (shells, "shell", " open in it"),
    ]
    .into_iter()
    .filter(|(n, _, _)| *n > 0)
    .map(|(n, what, suffix)| format!("{n} {what}{}{suffix}", if n == 1 { "" } else { "s" }))
    .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| {
        format!(
            "the tree holds {}; remove it with force to lose that",
            parts.join(", ")
        )
    })
}

pub fn cleanable(state: &str, files: u64, ahead: u64, shells: u64) -> bool {
    state == "ready" && files == 0 && ahead == 0 && shells == 0
}

/// Find the first active run in each checkout using the scanned repo paths.
pub fn runs_in_trees<'a>(
    dirs: &[&str],
    runs: &[crate::runtypes::Run],
    path_of: impl Fn(&str) -> Option<&'a str>,
) -> indexmap::IndexMap<String, String> {
    let mut out = indexmap::IndexMap::new();
    for &dir in dirs {
        if let Some(run) = runs.iter().find(|run| {
            run.active()
                && run.branch.is_none()
                && run.action != "coordinate"
                && path_of(&run.repo_id) == Some(dir)
        }) {
            out.insert(dir.to_owned(), format!("run {} ({})", run.id, run.verb));
        }
    }
    out
}

/// `isBranchName()`: git's own rules for a branch name (`check-ref-format
/// --branch`), the ones worth refusing before git does: no spaces or control
/// characters, none of `~ ^ : ? * [ \`, no `..` or `@{`, no leading dash, no
/// component that starts with a dot or ends in `.lock`, no empty component,
/// no trailing dot or slash, and not `@` alone.
pub fn is_branch_name(name: &str) -> bool {
    if name.is_empty() || name == "@" || js_len(name) > 200 {
        return false;
    }
    if name.chars().any(|c| {
        js_ws(c)
            || matches!(
                c,
                '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '\u{0000}'..='\u{001f}' | '\u{007f}'
            )
    }) {
        return false;
    }
    if name.contains("..") || name.contains("@{") || name.starts_with('-') {
        return false;
    }
    if name.ends_with('.') || name.ends_with('/') {
        return false;
    }
    name.split('/')
        .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

/// `treeWords()`: the tree's standing against its base, its changed files,
/// its port, its state, what stopped its merge or sync (the first line),
/// what its following waits on, whether it stopped following its base, and
/// its shells.
pub fn tree_words(t: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    let state = str_at(t, "state");
    let n = |k: &str| num_at(t, k);
    if state == Some("preparing") {
        parts.push("preparing".into());
    }
    if state == Some("merging") {
        parts.push("merging".into());
    }
    if state == Some("failed") {
        let why = if truthy_at(t, "why") {
            let w = field(t, "why");
            let last = w.split('\n').rfind(|l| !l.is_empty()).unwrap_or("");
            format!(": {last}")
        } else {
            String::new()
        };
        parts.push(format!("setup failed{why}"));
    }
    let stopped = truthy_at(t, "stopped");
    if stopped {
        let s = field(t, "stopped");
        parts.push(
            s.split('\n')
                .find(|l| !l.is_empty())
                .unwrap_or("")
                .to_string(),
        );
    }
    if truthy_at(t, "waiting") {
        parts.push(format!("sync waits on {}", field(t, "waiting")));
    }
    let above = |k: &str| n(k).is_some_and(|x| x > 0.0);
    let zero = |k: &str| n(k) == Some(0.0);
    if above("ahead") {
        parts.push(format!("↑{}", field(t, "ahead")));
    }
    if above("behind") {
        parts.push(format!("↓{}", field(t, "behind")));
    }
    if above("files") {
        parts.push(format!("●{}", field(t, "files")));
    }
    if zero("ahead") && zero("behind") && zero("files") && state == Some("ready") && !stopped {
        parts.push("clean".into());
    }
    if t.get("port") != Some(&Value::Null) {
        parts.push(format!(":{}", field(t, "port")));
    }
    if t.get("sync") == Some(&Value::Bool(false)) {
        parts.push("sync off".into());
    }
    if above("shells") {
        let one = n("shells") == Some(1.0);
        parts.push(format!(
            "{} shell{}",
            field(t, "shells"),
            if one { "" } else { "s" }
        ));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tree(over: Value) -> Value {
        let mut t = json!({"slug": "feat-x", "dir": "/t/canopy-abc/feat-x", "branch": "feat/x", "base": "main",
            "port": 7912, "madeAt": 0, "caches": true, "state": "ready", "sync": true, "head": "abc1234",
            "ahead": 0, "behind": 0, "files": 0, "shells": 0});
        if let (Some(m), Value::Object(o)) = (t.as_object_mut(), over) {
            m.extend(o);
        }
        t
    }

    #[test]
    fn a_trees_row_in_words() {
        assert_eq!(tree_words(&tree(json!({}))), "clean :7912");
        assert_eq!(
            tree_words(&tree(json!({"ahead": 2, "files": 1, "shells": 1}))),
            "↑2 ●1 :7912 1 shell"
        );
        assert_eq!(
            tree_words(&tree(json!({"state": "preparing", "port": null}))),
            "preparing"
        );
        assert_eq!(
            tree_words(&tree(
                json!({"state": "failed", "why": "a\nbun install exited 1\n", "port": null, "behind": 3, "sync": false, "shells": 2})
            )),
            "setup failed: bun install exited 1 ↓3 sync off 2 shells"
        );
        assert_eq!(
            tree_words(&tree(
                json!({"stopped": "\nmerge stopped: gate test exited 1\nmore", "waiting": "a run"})
            )),
            "merge stopped: gate test exited 1 sync waits on a run :7912"
        );
        assert_eq!(
            tree_words(&tree(json!({"state": "merging"}))),
            "merging :7912"
        );
    }

    #[test]
    fn refuses_to_remove_changes_commits_and_shells() {
        assert_eq!(remove_refusal(0, 0, 0), None);
        assert_eq!(
            remove_refusal(2, 1, 1).as_deref(),
            Some(
                "the tree holds 2 changed files, 1 commit its base lacks, 1 shell open in it; remove it with force to lose that"
            )
        );
        assert!(cleanable("ready", 0, 0, 0));
        for (state, files, ahead, shells) in [
            ("preparing", 0, 0, 0),
            ("ready", 1, 0, 0),
            ("ready", 0, 1, 0),
            ("ready", 0, 0, 1),
        ] {
            assert!(!cleanable(state, files, ahead, shells));
        }
    }

    #[test]
    fn cards_and_in_place_work_use_the_checkout() {
        for source in ["trees", "mini|trees"] {
            assert!(is_tree_card(source));
        }
        for source in ["", "home", "mini|home", "mytrees"] {
            assert!(!is_tree_card(source));
        }
        let run = |id: &str, repo: &str, action: &str, status: &str| {
            serde_json::from_value(json!({"id":id,"repoId":repo,"action":action,"verb":action,
                "progress":"","expectsChange":false,"chat":false,"harness":"claude","note":"",
                "status":status,"startedAt":1,"steps":[],"prompt":null}))
            .unwrap()
        };
        let runs = [
            run("k", "work", "coordinate", "working"),
            run("d", "work", "ask", "done"),
            run("e", "elsewhere", "ask", "working"),
            run("w", "work", "ask", "waiting"),
            run("a", "work", "ask", "working"),
        ];
        let found = runs_in_trees(&["/repo", "/empty"], &runs, |repo| {
            (repo == "work").then_some("/repo")
        });
        assert_eq!(found.len(), 1);
        assert_eq!(found["/repo"], "run w (ask)");
    }

    #[test]
    fn branch_name_checks_follow_git_rules() {
        assert!(is_branch_name("feat/login"));
        assert!(is_branch_name("fix-1"));
        assert!(!is_branch_name(""));
        assert!(!is_branch_name("@"));
        assert!(!is_branch_name(&"a".repeat(201)));
        assert!(is_branch_name(&"a".repeat(200)));
        assert!(!is_branch_name("has space"));
        assert!(!is_branch_name("a~b"));
        assert!(!is_branch_name("a..b"));
        assert!(!is_branch_name("a@{b"));
        assert!(!is_branch_name("-bad"));
        assert!(!is_branch_name("a."));
        assert!(!is_branch_name("a/"));
        assert!(!is_branch_name("a//b"));
        assert!(!is_branch_name("a/.hidden"));
        assert!(!is_branch_name("a/b.lock"));
    }
}
