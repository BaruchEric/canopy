//! Carrying out a kit plan on one machine (`src/core/kitapply.ts`): skills
//! through one sh script on `on_host`, MCP servers through `kitmcp::apply_mcp`.

use crate::exec::{ExecOptions, on_host};
use crate::kit::{
    KitAction, KitApplyFailed, KitApplyResult, KitMcpAction, KitMcpEntry, KitMcpFormat, KitMcpSeen,
    KitSeen, adopted_path,
};
use crate::kitmcp::{HostRun, McpIo, apply_mcp};
use crate::kitscan::KIT_FILE;
use crate::pathx::js_trim;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

pub const APPLY_SCRIPT: &str = r#"
store=$1; shift; i=0
while [ $# -ge 4 ]; do
  op=$1; d=$2; n=$3; l=$4; shift 4
  case $op in
    mkdir) if mkdir -p "$d" 2>/dev/null; then echo "ok $i"; else echo "err $i cannot make $d"; fi ;;
    link) if [ -e "$d/$n" ] || [ -L "$d/$n" ]; then echo "err $i exists"
          elif ln -s "$l" "$d/$n" 2>/dev/null; then echo "ok $i"; else echo "err $i ln failed"; fi ;;
    relink) if [ ! -L "$d/$n" ]; then echo "err $i not a link"
            elif rm -f "$d/$n" && ln -s "$l" "$d/$n"; then echo "ok $i"; else echo "err $i ln failed"; fi ;;
    remove) if [ ! -L "$d/$n" ]; then echo "err $i not a link"
            elif rm -f "$d/$n"; then echo "ok $i"; else echo "err $i rm failed"; fi ;;
    pull) out=$(git -C "$store" pull --ff-only --no-rebase -q 2>&1)
          if [ $? -eq 0 ]; then echo "ok $i"; else echo "err $i $(printf %s "$out" | tr '\n' ' ')"; fi ;;
    adopt) a="$(dirname "$d")/.canopy-kit-adopted"
           if [ ! -e "$d/$n" ] && [ ! -L "$d/$n" ]; then echo "err $i nothing to adopt"
           elif [ -e "$a/$n" ] || [ -L "$a/$n" ]; then echo "err $i $a/$n is taken; move it away first"
           elif ! { mkdir -p "$a" && chmod 700 "$a"; } 2>/dev/null; then echo "err $i cannot make $a"
           elif ! mv "$d/$n" "$a/$n" 2>/dev/null; then echo "err $i cannot move $d/$n aside"
           elif ln -s "$l" "$d/$n" 2>/dev/null; then echo "ok $i"
           elif mv "$a/$n" "$d/$n" 2>/dev/null; then echo "err $i ln failed; moved it back"
           else echo "err $i ln failed, and it stays at $a/$n"; fi ;;
    putback) a="$(dirname "$d")/.canopy-kit-adopted"
             if [ ! -e "$a/$n" ] && [ ! -L "$a/$n" ]; then echo "err $i $a/$n is gone"
             elif [ -L "$d/$n" ] && [ "$(readlink "$d/$n")" != "$l" ]; then echo "err $i $d/$n was pointed elsewhere by hand"
             elif [ -e "$d/$n" ] && [ ! -L "$d/$n" ]; then echo "err $i $d/$n is not the kit's link"
             elif ! rm -f "$d/$n"; then echo "err $i rm failed"
             elif mv "$a/$n" "$d/$n" 2>/dev/null; then echo "ok $i"
             else echo "err $i cannot move $a/$n back"; fi ;;
  esac
  i=$((i + 1))
done
"#;

fn placed_script() -> String {
    format!(
        r#"
while [ $# -ge 2 ]; do
  d=$1; j=$2; shift 2
  [ -d "$d" ] || continue
  printf '%s\n' "$j" > "$d/{KIT_FILE}.tmp" && mv -f "$d/{KIT_FILE}.tmp" "$d/{KIT_FILE}"
done
"#
    )
}

fn dir_of(seen: &KitSeen, agent: &str) -> String {
    seen.targets
        .iter()
        .find(|t| t.agent == agent)
        .map(|t| t.dir.clone())
        .unwrap_or_default()
}

fn store_of(seen: &KitSeen) -> String {
    let first = seen.targets.first().map(|t| t.dir.as_str()).unwrap_or("");
    let trimmed = first.trim_end_matches('/');
    trimmed.strip_suffix("/skills").unwrap_or(first).to_string()
}

pub fn apply_args(seen: &KitSeen, actions: &[KitAction]) -> Vec<String> {
    let mut args = vec![store_of(seen)];
    for a in actions {
        if KitMcpAction::try_from(a).is_ok() {
            continue;
        }
        match a {
            KitAction::Pull => {
                args.extend(["pull", "-", "-", "-"].into_iter().map(str::to_string));
            }
            KitAction::Mkdir { agent } => {
                args.extend(["mkdir".into(), dir_of(seen, agent), "-".into(), "-".into()]);
            }
            KitAction::Remove { agent, name } => {
                args.extend([
                    "remove".into(),
                    dir_of(seen, agent),
                    name.clone(),
                    "-".into(),
                ]);
            }
            KitAction::SkillAdopt { agent, name, link } => {
                args.extend([
                    "adopt".into(),
                    dir_of(seen, agent),
                    name.clone(),
                    link.clone(),
                ]);
            }
            KitAction::SkillRestore { agent, name } => {
                let placed = seen
                    .targets
                    .iter()
                    .find(|t| t.agent == *agent)
                    .and_then(|t| t.placed.get(name))
                    .cloned()
                    .unwrap_or_else(|| "-".into());
                args.extend(["putback".into(), dir_of(seen, agent), name.clone(), placed]);
            }
            KitAction::Link { agent, name, link } => {
                args.extend([
                    "link".into(),
                    dir_of(seen, agent),
                    name.clone(),
                    link.clone(),
                ]);
            }
            KitAction::Relink { agent, name, link } => {
                args.extend([
                    "relink".into(),
                    dir_of(seen, agent),
                    name.clone(),
                    link.clone(),
                ]);
            }
            _ => {}
        }
    }
    args
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KitPlaced {
    pub placed: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adopted_from: Option<BTreeMap<String, String>>,
}

type AgentPlaced = (BTreeMap<String, String>, BTreeMap<String, String>);

pub fn next_placed(seen: &KitSeen, done: &[KitAction]) -> BTreeMap<String, KitPlaced> {
    let mut working: BTreeMap<String, AgentPlaced> = BTreeMap::new();
    for a in done {
        if matches!(a, KitAction::Pull | KitAction::Mkdir { .. })
            || KitMcpAction::try_from(a).is_ok()
        {
            continue;
        }
        let agent = match a {
            KitAction::Link { agent, .. }
            | KitAction::Relink { agent, .. }
            | KitAction::Remove { agent, .. }
            | KitAction::SkillAdopt { agent, .. }
            | KitAction::SkillRestore { agent, .. } => agent,
            _ => continue,
        };
        let Some(t) = seen.targets.iter().find(|t| t.agent == *agent) else {
            continue;
        };
        let entry = working
            .entry(agent.clone())
            .or_insert_with(|| (t.placed.clone(), t.adopted_from.clone().unwrap_or_default()));
        match a {
            KitAction::Remove { name, .. } => {
                entry.0.remove(name);
            }
            KitAction::SkillRestore { name, .. } => {
                entry.0.remove(name);
                entry.1.remove(name);
            }
            KitAction::Link { name, link, .. } | KitAction::Relink { name, link, .. } => {
                entry.0.insert(name.clone(), link.clone());
            }
            KitAction::SkillAdopt { name, link, .. } => {
                entry.0.insert(name.clone(), link.clone());
                entry.1.insert(name.clone(), adopted_path(&t.dir, name));
            }
            _ => {}
        }
    }
    working
        .into_iter()
        .map(|(agent, (placed, adopted))| {
            (
                agent,
                KitPlaced {
                    placed,
                    adopted_from: (!adopted.is_empty()).then_some(adopted),
                },
            )
        })
        .collect()
}

pub struct ApplyMcpInput<'a> {
    pub seen: &'a KitMcpSeen,
    pub entries: &'a BTreeMap<String, KitMcpEntry>,
    pub formats: &'a HashMap<String, KitMcpFormat>,
}

pub async fn apply_kit(
    seen: &KitSeen,
    host: Option<&str>,
    actions: &[KitAction],
    env: &[(String, String)],
    run: Option<&HostRun>,
    mcp: Option<ApplyMcpInput<'_>>,
) -> KitApplyResult {
    let mut outcomes: Vec<Option<Option<String>>> = vec![None; actions.len()];
    let mut skill_indices = Vec::new();
    let mut skills = Vec::new();
    let mut mcp_indices = Vec::new();
    let mut servers = Vec::new();

    for (idx, a) in actions.iter().enumerate() {
        if let Ok(ma) = KitMcpAction::try_from(a) {
            mcp_indices.push(idx);
            servers.push(ma);
        } else {
            skill_indices.push(idx);
            skills.push(a.clone());
        }
    }

    if !skills.is_empty() {
        let mut cmd = vec![
            "sh".into(),
            "-c".into(),
            APPLY_SCRIPT.into(),
            "kit-apply".into(),
        ];
        cmd.extend(apply_args(seen, &skills));
        let opts = ExecOptions {
            env: env.to_vec(),
            timeout_ms: Some(120_000),
            ..Default::default()
        };
        let r = if let Some(run_fn) = run {
            run_fn(host.map(str::to_string), cmd, opts).await
        } else {
            on_host(host, &cmd, &opts).await
        };
        let lines: Vec<&str> = r.stdout.split('\n').collect();
        let mut ok_skills = Vec::new();
        for (i, &orig_idx) in skill_indices.iter().enumerate() {
            let ok_tag = format!("ok {i}");
            let err_prefix = format!("err {i} ");
            let line = lines
                .iter()
                .copied()
                .find(|l| *l == ok_tag || l.starts_with(&err_prefix));
            let res = if line == Some(ok_tag.as_str()) {
                ok_skills.push(skills[i].clone());
                None
            } else if let Some(l) = line {
                Some(l[err_prefix.len()..].to_string())
            } else {
                let err = js_trim(&r.stderr);
                Some(if err.is_empty() {
                    format!("exited {}", r.code)
                } else {
                    err.to_string()
                })
            };
            outcomes[orig_idx] = Some(res);
        }

        let placed = next_placed(seen, &ok_skills);
        let mut words = Vec::new();
        for (agent, p) in placed {
            words.push(dir_of(seen, &agent));
            words.push(serde_json::to_string(&p).unwrap_or_else(|_| "{}".into()));
        }
        if !words.is_empty() {
            let mut placed_cmd = vec![
                "sh".into(),
                "-c".into(),
                placed_script(),
                "kit-placed".into(),
            ];
            placed_cmd.extend(words);
            let opts = ExecOptions {
                env: env.to_vec(),
                timeout_ms: Some(30_000),
                ..Default::default()
            };
            if let Some(run_fn) = run {
                let _ = run_fn(host.map(str::to_string), placed_cmd, opts).await;
            } else {
                let _ = on_host(host, &placed_cmd, &opts).await;
            }
        }
    }

    if !servers.is_empty() {
        if let Some(mcp_in) = mcp {
            let io = McpIo { host, env, run };
            let (mcp_done, mcp_failed) = apply_mcp(
                mcp_in.seen,
                &seen.home,
                &servers,
                mcp_in.entries,
                mcp_in.formats,
                &io,
            )
            .await;
            for &idx in &mcp_indices {
                let action = &actions[idx];
                if mcp_done.contains(action) {
                    outcomes[idx] = Some(None);
                } else if let Some(f) = mcp_failed.iter().find(|f| &f.action == action) {
                    outcomes[idx] = Some(Some(f.why.clone()));
                }
            }
        } else {
            for &idx in &mcp_indices {
                outcomes[idx] = Some(Some("no MCP scan for this machine; rescan".into()));
            }
        }
    }

    let mut done = Vec::new();
    let mut failed = Vec::new();
    for (idx, a) in actions.iter().enumerate() {
        match &outcomes[idx] {
            Some(None) => done.push(a.clone()),
            Some(Some(why)) => failed.push(KitApplyFailed {
                action: a.clone(),
                why: why.clone(),
            }),
            None => failed.push(KitApplyFailed {
                action: a.clone(),
                why: "not carried out".into(),
            }),
        }
    }
    KitApplyResult {
        machine: seen.machine.clone(),
        done,
        failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::KitSeenTarget;

    #[test]
    fn apply_args_and_next_placed_match_bun() {
        let seen = KitSeen {
            machine: "mac".into(),
            at: 1,
            away: None,
            home: "/h".into(),
            store: None,
            targets: vec![
                KitSeenTarget {
                    agent: "claude".into(),
                    dir: "/h/.claude/skills".into(),
                    exists: true,
                    parent_exists: true,
                    entries: vec![],
                    placed: BTreeMap::new(),
                    adopted_from: None,
                },
                KitSeenTarget {
                    agent: "codex".into(),
                    dir: "/h/.codex/skills".into(),
                    exists: true,
                    parent_exists: true,
                    entries: vec![],
                    placed: BTreeMap::from([("old".into(), "../.claude/skills/old".into())]),
                    adopted_from: Some(BTreeMap::from([(
                        "old".into(),
                        "/h/.codex/.canopy-kit-adopted/old".into(),
                    )])),
                },
            ],
            sources: BTreeMap::new(),
            os: None,
            os_like: None,
            container: None,
            tools: None,
            tools_error: None,
        };
        let actions = vec![
            KitAction::Link {
                agent: "codex".into(),
                name: "fresh".into(),
                link: "../.claude/skills/fresh".into(),
            },
            KitAction::SkillRestore {
                agent: "codex".into(),
                name: "old".into(),
            },
        ];
        let args = apply_args(&seen, &actions);
        assert_eq!(args[0], "/h/.claude");
        assert_eq!(
            &args[1..5],
            &[
                "link",
                "/h/.codex/skills",
                "fresh",
                "../.claude/skills/fresh"
            ]
        );
        assert_eq!(
            &args[5..9],
            &[
                "putback",
                "/h/.codex/skills",
                "old",
                "../.claude/skills/old"
            ]
        );

        let placed = next_placed(&seen, &actions);
        let codex = &placed["codex"];
        assert_eq!(
            codex.placed.get("fresh").map(String::as_str),
            Some("../.claude/skills/fresh")
        );
        assert!(!codex.placed.contains_key("old"));
        assert!(codex.adopted_from.is_none());
    }
}
