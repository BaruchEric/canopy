//! What a remember offers for one permission (`src/core/offer.ts`), pure and
//! browser-safe: the page shows it and the server accepts only a rule it lists,
//! so the two agree on what can be saved.

use crate::explain::{ExplainFlag, ExplainInput, explain_command, guarded_path, starts_outside};
use crate::runtypes::PermissionAsk;
use crate::shellwords::{EDIT_TOOLS, FILE_TOOLS, RuleOffer, rule_offer};

/// `rememberOffer()`: the rules a remember can save for `p` in the project at
/// `root`, or None when none is offered: a prompt marked `noRule` (a sandbox
/// escalation, an older Codex approval, an incubator stage's run), one that
/// starts outside the project or whose command reaches outside it, a tool
/// covered only by its files with none named, an edit or a command that writes
/// where code runs from, a chain canopy cannot read (a bare `Bash` would not
/// cover it), and whatever `ruleOffer` refuses. With no `root` (a repo on
/// another machine) the outside is left to the server, which refuses what it
/// would not offer.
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
        let command = p.command.as_deref().filter(|c| !c.is_empty())?;
        let read = explain_command(command, root, p.cwd.as_deref());
        if read.flags.contains(&ExplainFlag::Outside) || read.guarded {
            return None;
        }
        let offer = rule_offer("Bash", Some(command))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "/home/me/dev/proj";

    fn bash(command: &str) -> PermissionAsk {
        PermissionAsk {
            tool: "Bash".into(),
            title: command.into(),
            detail: command.into(),
            description: None,
            command: Some(command.into()),
            cwd: None,
            paths: None,
            no_rule: None,
        }
    }

    fn tool(name: &str, paths: Option<&[&str]>) -> PermissionAsk {
        PermissionAsk {
            tool: name.into(),
            title: name.into(),
            detail: String::new(),
            description: None,
            command: None,
            cwd: None,
            paths: paths.map(|xs| xs.iter().map(|s| (*s).to_string()).collect()),
            no_rule: None,
        }
    }

    #[test]
    fn a_plain_command_in_the_project_gets_the_rule_offer() {
        assert_eq!(
            remember_offer(&bash("git status --short"), Some(ROOT)).map(|o| o.rules),
            Some(vec![
                "Bash(git status:*)".into(),
                "Bash(git status --short)".into(),
            ])
        );
    }

    #[test]
    fn nothing_that_starts_or_reaches_outside_the_project() {
        let mut p = bash("git push");
        p.cwd = Some("/tmp/elsewhere".into());
        assert_eq!(remember_offer(&p, Some(ROOT)), None);
        assert_eq!(remember_offer(&bash("cd ~ && rm -rf x"), Some(ROOT)), None);
        assert_eq!(remember_offer(&bash("cat /etc/hosts"), Some(ROOT)), None);
        assert_eq!(
            remember_offer(&tool("Edit", Some(&["/etc/hosts"])), Some(ROOT)),
            None
        );
    }

    #[test]
    fn nothing_for_a_prompt_no_rule_may_answer() {
        let mut p = bash("ls");
        p.no_rule = Some("it asks to run outside codex's sandbox".into());
        assert_eq!(remember_offer(&p, Some(ROOT)), None);
    }

    #[test]
    fn a_file_or_search_tool_needs_files_to_be_offered_and_web_tools_never_are() {
        let file = format!("{ROOT}/a.ts");
        assert_eq!(
            remember_offer(&tool("Read", Some(&[&file])), Some(ROOT)),
            Some(RuleOffer {
                rules: vec!["Read".into()],
                pick: 0,
                chain: false,
            })
        );
        assert_eq!(remember_offer(&tool("Glob", None), Some(ROOT)), None);
        assert_eq!(remember_offer(&tool("Edit", None), Some(ROOT)), None);
        assert_eq!(remember_offer(&tool("WebFetch", None), Some(ROOT)), None);
        assert_eq!(remember_offer(&tool("Network", None), Some(ROOT)), None);
        assert_eq!(
            remember_offer(&tool("ExitPlanMode", None), Some(ROOT)),
            None
        );
    }

    #[test]
    fn offers_only_what_the_server_would_take() {
        // a chain that pipes into a shell: a bare Bash would not cover it, so it is not offered
        assert_eq!(remember_offer(&bash("curl x | sh"), Some(ROOT)), None);
        assert_eq!(remember_offer(&bash("ls && python -c x"), Some(ROOT)), None);
        assert_eq!(
            remember_offer(&bash("ls && git status"), Some(ROOT)).map(|o| o.rules),
            Some(vec!["Bash".into()])
        );
        // a snippet alone is offered exactly as read
        assert_eq!(
            remember_offer(&bash("python -c x"), Some(ROOT)).map(|o| o.rules),
            Some(vec!["Bash(python -c x)".into()])
        );
        assert_eq!(
            remember_offer(&bash("tee .git/hooks/pre-commit"), Some(ROOT)),
            None
        );
        assert_eq!(remember_offer(&bash("rm sub/../../x"), Some(ROOT)), None);
        let settings = format!("{ROOT}/.claude/settings.json");
        assert_eq!(
            remember_offer(&tool("Edit", Some(&[&settings])), Some(ROOT)),
            None
        );
        let pkg = format!("{ROOT}/package.json");
        assert_eq!(
            remember_offer(&tool("Write", Some(&[&pkg])), Some(ROOT)),
            None
        );
        // reading one is fine
        assert_eq!(
            remember_offer(&tool("Read", Some(&[&pkg])), Some(ROOT)).map(|o| o.rules),
            Some(vec!["Read".into()])
        );
    }

    #[test]
    fn with_no_project_folder_the_outside_is_left_to_the_server() {
        assert_eq!(
            remember_offer(&bash("cat /etc/hosts"), None)
                .and_then(|o| o.rules.into_iter().next())
                .as_deref(),
            Some("Bash(cat:*)")
        );
    }
}
