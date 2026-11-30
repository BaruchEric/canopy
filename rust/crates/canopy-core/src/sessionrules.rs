//! Remembered rules for agents canopy did not start (`src/core/sessionrules.ts`):
//! a Claude or Codex session in a terminal, whose tailchan hook asks this
//! machine's canopy (`POST /api/remembered/check`) before it raises an ask,
//! and whose ask a browser can answer with a remember (`POST /api/asks/answer`).
//!
//! Only a repo's scope holds for such a session, and only for the local repo
//! its folder is in: the same matching a run's prompts get (`rule_covers`,
//! then the folder and files checked on disk), fail closed. And only a
//! `keyed` rule: one kept with an answer key the broker took.

use crate::claudedrive::permission_ask;
use crate::codexrun::{runs_inside, within};
use crate::explain::{ExplainFlag, ExplainInput, explain_command, guarded_path, starts_outside};
use crate::pathx::js_len;
use crate::remember::{
    RememberedRule, RunScope, facts_of, paths_inside, remembered_for, rule_covers,
};
use crate::runtypes::PermissionAsk;
use crate::shellwords::{EDIT_TOOLS, FILE_TOOLS, RuleOffer, rule_offer};
use serde_json::{Map, Value};

/// The deepest of `roots` holding `cwd`, or `None` when none does.
pub fn repo_holding<S: AsRef<str>>(roots: &[S], cwd: &str) -> Option<String> {
    if !cwd.starts_with('/') {
        return None;
    }
    let mut best: Option<&str> = None;
    for r in roots {
        let r = r.as_ref();
        if within(cwd, r) && best.is_none_or(|b| js_len(r) > js_len(b)) {
            best = Some(r);
        }
    }
    best.map(str::to_owned)
}

/// A session's tool call as a run's permission: Claude's tool and input, in
/// the session's folder, so a command is judged where it runs.
pub fn session_ask(tool: &str, input: &Map<String, Value>, cwd: &str) -> PermissionAsk {
    let mut p = permission_ask(tool, input, cwd);
    p.cwd = Some(cwd.to_string());
    p
}

/// The remembered rule that answers a session's call, or `None`: a repo rule
/// for the local repo the session works in that covers the call by its
/// words, and whose folder and files stay inside that repo on disk.
pub async fn session_rule<S: AsRef<str>>(
    rules: &[RememberedRule],
    roots: &[S],
    tool: &str,
    input: &Map<String, Value>,
    cwd: &str,
) -> Option<String> {
    let root = repo_holding(roots, cwd)?;
    if tool.is_empty() {
        return None;
    }
    let p = session_ask(tool, input, cwd);
    let facts = facts_of(&p);
    let keyed: Vec<RememberedRule> = rules.iter().filter(|r| r.keyed).cloned().collect();
    let scope = RunScope {
        path: root.clone(),
        flow_step: None,
    };
    let hit = remembered_for(&keyed, &scope, &p, &facts, &root)?;
    let root_for_runs = root.clone();
    let runs_ok = tokio::task::spawn_blocking(move || runs_inside(&facts, &root_for_runs))
        .await
        .unwrap_or(false);
    if !runs_ok {
        return None;
    }
    let paths = p.paths.as_deref().unwrap_or(&[]);
    let guard = EDIT_TOOLS.contains(&p.tool.as_str());
    let paths_ok = paths_inside(paths, &root, guard).await;
    paths_ok.then_some(hit.rule)
}

/// The rules a remember can save for `p` in the project at `root`, or `None`
/// when none is offered (`rememberOffer` in `src/core/offer.ts`).
pub fn remember_offer(p: &PermissionAsk, root: Option<&str>) -> Option<RuleOffer> {
    if p.no_rule.as_deref().is_some_and(|s| !s.is_empty()) {
        return None;
    }
    let input = ExplainInput {
        tool: p.tool.clone(),
        title: p.title.clone(),
        command: p.command.clone(),
        paths: p.paths.clone(),
        cwd: p.cwd.clone(),
    };
    if starts_outside(&input, root) {
        return None;
    }
    if p.tool == "Bash" {
        let cmd = p.command.as_deref().filter(|s| !s.is_empty())?;
        let read = explain_command(cmd, root, p.cwd.as_deref());
        if read.flags.contains(&ExplainFlag::Outside) || read.guarded {
            return None;
        }
        let offer = rule_offer("Bash", Some(cmd))?;
        if !read.opaque {
            return Some(offer);
        }
        // code canopy cannot read: only the exact command, never a bare Bash
        if offer.chain {
            return None;
        }
        let exact = offer.rules.last()?.clone();
        return Some(RuleOffer {
            rules: vec![exact],
            pick: 0,
            chain: false,
        });
    }
    if !FILE_TOOLS.contains(&p.tool.as_str()) {
        return None;
    }
    let paths = p.paths.as_deref().filter(|xs| !xs.is_empty())?;
    if EDIT_TOOLS.contains(&p.tool.as_str())
        && paths.iter().any(|x| guarded_path(x, root, None))
    {
        return None;
    }
    rule_offer(&p.tool, None)
}

/// Whether `rule` may be remembered for a session's call in the repo at
/// `root`: one the page offers for it and that covers it, as a run's
/// remember is checked. The `Err` says why not.
pub fn session_remember(rule: &str, p: &PermissionAsk, root: &str) -> Result<(), String> {
    let offered = remember_offer(p, Some(root))
        .is_some_and(|offer| offer.rules.iter().any(|r| r == rule));
    if !offered {
        return Err(format!("canopy does not offer {rule} for this request"));
    }
    if !rule_covers(rule, p, &facts_of(p), root) {
        return Err(format!(
            "{rule} does not cover this request, so remembering it would not stop it asking"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pathx::join;
    use crate::remember::{RememberExtra, RememberScope, RememberedRules};
    use serde_json::json;

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    fn rule(r: &str, path: &str) -> RememberedRule {
        RememberedRule {
            id: r.into(),
            rule: r.into(),
            scope: RememberScope::Repo { path: path.into() },
            at: 0.0,
            by: None,
            from: None,
            keyed: true,
        }
    }

    struct Scratch {
        _dir: tempfile::TempDir,
        root: String,
        proj: String,
    }

    impl Scratch {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path())
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let proj = join(&root, "proj");
            std::fs::create_dir_all(join(&proj, "src")).unwrap();
            std::fs::create_dir_all(join(&root, "elsewhere")).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(join(&root, "elsewhere"), join(&proj, "out")).unwrap();
            Self {
                _dir: dir,
                root,
                proj,
            }
        }
    }

    // repoHolding
    #[test]
    fn the_deepest_repo_holding_the_folder_or_none() {
        assert_eq!(
            repo_holding(&["/a", "/a/b", "/c"], "/a/b/x").as_deref(),
            Some("/a/b")
        );
        assert_eq!(repo_holding(&["/a", "/a/b"], "/a/bc").as_deref(), Some("/a"));
        assert_eq!(repo_holding(&["/a"], "/a").as_deref(), Some("/a"));
        assert_eq!(repo_holding(&["/a"], "/z"), None);
        assert_eq!(repo_holding(&["/a"], "a/b"), None);
    }

    // sessionRule
    #[tokio::test]
    async fn a_repo_rule_covers_a_sessions_command_in_that_repo_and_only_there() {
        let s = Scratch::new();
        let rules = vec![rule("Bash(git status:*)", &s.proj)];
        let roots = [s.proj.as_str()];
        assert_eq!(
            session_rule(
                &rules,
                &roots,
                "Bash",
                &map(json!({ "command": "git status -s" })),
                &s.proj
            )
            .await
            .as_deref(),
            Some("Bash(git status:*)")
        );
        assert_eq!(
            session_rule(
                &rules,
                &roots,
                "Bash",
                &map(json!({ "command": "git status" })),
                &join(&s.proj, "src")
            )
            .await
            .as_deref(),
            Some("Bash(git status:*)")
        );
        assert_eq!(
            session_rule(
                &rules,
                &roots,
                "Bash",
                &map(json!({ "command": "git push" })),
                &s.proj
            )
            .await,
            None
        );
        // a folder in no repo on this machine, or a rule kept for another repo
        assert_eq!(
            session_rule(
                &rules,
                &roots,
                "Bash",
                &map(json!({ "command": "git status" })),
                &join(&s.root, "elsewhere")
            )
            .await,
            None
        );
        assert_eq!(
            session_rule(
                &[rule("Bash(git status:*)", "/other")],
                &roots,
                "Bash",
                &map(json!({ "command": "git status" })),
                &s.proj
            )
            .await,
            None
        );
    }

    #[tokio::test]
    async fn a_rule_kept_without_an_answer_key_answers_no_session() {
        let s = Scratch::new();
        let mut plain = rule("Bash", &s.proj);
        plain.keyed = false;
        assert_eq!(
            session_rule(
                &[plain],
                &[s.proj.as_str()],
                "Bash",
                &map(json!({ "command": "ls" })),
                &s.proj
            )
            .await,
            None
        );
    }

    #[tokio::test]
    async fn a_keyed_keep_of_a_rule_held_unkeyed_marks_it_keyed() {
        let s = Scratch::new();
        let file = join(&s.root, "remembered.json");
        let kept = RememberedRules::new(&file);
        let first = kept
            .add(
                "Bash(ls)",
                RememberScope::Repo {
                    path: s.proj.clone(),
                },
                RememberExtra::default(),
            )
            .await
            .unwrap();
        assert!(!first.keyed);
        let second = kept
            .add(
                "Bash(ls)",
                RememberScope::Repo {
                    path: s.proj.clone(),
                },
                RememberExtra {
                    keyed: true,
                    ..RememberExtra::default()
                },
            )
            .await
            .unwrap();
        assert!(second.keyed);
        let pairs: Vec<(String, bool)> = kept
            .list()
            .into_iter()
            .map(|r| (r.id, r.keyed))
            .collect();
        assert_eq!(pairs, vec![(first.id, true)]);
        // and kept so on disk
        assert!(RememberedRules::new(&file).list()[0].keyed);
    }

    #[tokio::test]
    async fn a_bare_bash_stops_at_the_projects_edge_by_its_words_and_on_disk() {
        let s = Scratch::new();
        let rules = vec![rule("Bash", &s.proj)];
        let roots = [s.proj.as_str()];
        assert_eq!(
            session_rule(
                &rules,
                &roots,
                "Bash",
                &map(json!({ "command": "ls src && wc -l src/a.ts" })),
                &s.proj
            )
            .await
            .as_deref(),
            Some("Bash")
        );
        assert_eq!(
            session_rule(
                &rules,
                &roots,
                "Bash",
                &map(json!({ "command": "cat /etc/hosts" })),
                &s.proj
            )
            .await,
            None
        );
        // the session sits in a link that leads out
        assert_eq!(
            session_rule(
                &rules,
                &roots,
                "Bash",
                &map(json!({ "command": "ls" })),
                &join(&s.proj, "out")
            )
            .await,
            None
        );
    }

    #[tokio::test]
    async fn an_edit_inside_the_project_never_through_a_link_out_of_it() {
        let s = Scratch::new();
        let rules = vec![rule("Edit", &s.proj)];
        let roots = [s.proj.as_str()];
        let edit = |file: String| map(json!({ "file_path": file, "old_string": "a", "new_string": "b" }));
        assert_eq!(
            session_rule(
                &rules,
                &roots,
                "Edit",
                &edit(join(&s.proj, "src/a.ts")),
                &s.proj
            )
            .await
            .as_deref(),
            Some("Edit")
        );
        assert_eq!(
            session_rule(&rules, &roots, "Edit", &edit("src/a.ts".into()), &s.proj)
                .await
                .as_deref(),
            Some("Edit")
        );
        assert_eq!(
            session_rule(
                &rules,
                &roots,
                "Edit",
                &edit(join(&s.proj, "out/a.ts")),
                &s.proj
            )
            .await,
            None
        );
        assert_eq!(
            session_rule(
                &rules,
                &roots,
                "Edit",
                &edit(join(&s.proj, ".git/hooks/pre-commit")),
                &s.proj
            )
            .await,
            None
        );
    }

    // sessionRemember
    #[test]
    fn only_a_rule_canopy_offers_for_the_call_and_that_covers_it() {
        let s = Scratch::new();
        let p = session_ask("Bash", &map(json!({ "command": "git status --short" })), &s.proj);
        assert_eq!(session_remember("Bash(git status:*)", &p, &s.proj), Ok(()));
        assert_eq!(
            session_remember("Bash(git:*)", &p, &s.proj),
            Err("canopy does not offer Bash(git:*) for this request".into())
        );
        let out = session_ask("Bash", &map(json!({ "command": "cat /etc/hosts" })), &s.proj);
        assert!(session_remember("Bash(cat:*)", &out, &s.proj).is_err());
    }
}
