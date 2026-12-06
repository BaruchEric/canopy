//! Read-only metadata and reach helpers for the secret file.
//!
//! These are the pure helpers from `src/core/secretfile.ts`.  They deliberately
//! never expose a secret's armored value: the metadata types below contain only
//! the fields a sink, server, or UI needs to explain a rotation.

use super::{
    NO_RESTART, STACKS_ROOT, SecretFile, SinkDef, get, mcp_sink_id, parse_mcp_allow, used_by,
};
use serde::{Deserialize, Serialize};

/// The sink format inferred from a path, or `None` when the path is not a
/// supported secret sink.  The result is static because the two format words
/// are part of the wire contract.
pub fn format_of(path: &str) -> Option<&'static str> {
    let file = path.rsplit('/').next().unwrap_or(path);
    if file == "env" || file.ends_with(".env") {
        Some("dotenv")
    } else if file.ends_with(".json") {
        Some("json")
    } else {
        None
    }
}

/// Whether `id` is the env or headers sink for `server` on `machine`.
pub fn is_server_sink(id: &str, server: &str, machine: &str) -> bool {
    id == mcp_sink_id(server, machine, false) || id == mcp_sink_id(server, machine, true)
}

/// A running compose project and the config files it was started with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretStack {
    pub name: String,
    pub files: Vec<String>,
}

/// A stack lookup supplied by a writer that knows the projects on a machine.
pub type StackLookup<'a> = dyn Fn(&str, &SinkDef) -> Option<String> + 'a;

/// The project explicitly selected on a sink, when it is enabled.
pub fn set_stack(_id: &str, sink: &SinkDef) -> Option<String> {
    sink.restart
        .as_ref()
        .filter(|project| !project.is_empty() && project.as_str() != NO_RESTART)
        .cloned()
}

fn parent_of(path: &str) -> &str {
    path.rfind('/').map(|i| &path[..i]).unwrap_or("")
}

/// The compose project a sink restarts.  An explicit `restart` wins; without
/// one, exactly one project's first config file must sit directly in the
/// sink's `/opt/stacks/<project>/` directory.
pub fn stack_for(sink: &SinkDef, machine: &str, projects: &[SecretStack]) -> Option<String> {
    if let Some(restart) = sink.restart.as_deref() {
        return (restart != NO_RESTART).then(|| restart.to_string());
    }
    if sink.machine != machine {
        return None;
    }

    let rest = sink.path.strip_prefix(STACKS_ROOT)?.strip_prefix('/')?;
    let (dir_name, _) = rest.split_once('/')?;
    if dir_name.is_empty() {
        return None;
    }
    let dir = format!("{STACKS_ROOT}/{dir_name}");
    let hits: Vec<&SecretStack> = projects
        .iter()
        .filter(|project| {
            project
                .files
                .first()
                .is_some_and(|file| parent_of(file) == dir)
        })
        .collect();
    (hits.len() == 1).then(|| hits[0].name.clone())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretImpactSink {
    pub id: String,
    pub machine: String,
    pub path: String,
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretImpactServer {
    pub server: String,
    pub hash: String,
    pub machines: Vec<String>,
}

/// Every sink, MCP server, and compose stack reached by a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretImpact {
    pub sinks: Vec<SecretImpactSink>,
    pub servers: Vec<SecretImpactServer>,
    pub stacks: Vec<String>,
}

fn impact_using(f: &SecretFile, name: &str, stack_of: &StackLookup<'_>) -> SecretImpact {
    let sinks: Vec<SecretImpactSink> = used_by(f, name)
        .into_iter()
        .filter_map(|id| {
            let sink = get(&f.sinks, &id)?;
            let mut keys: Vec<String> = sink
                .keys
                .iter()
                .filter(|(_, mapped)| mapped == name)
                .map(|(key, _)| key.clone())
                .collect();
            keys.sort_by(|a, b| crate::pathx::js_cmp(a, b));
            Some(SecretImpactSink {
                id,
                machine: sink.machine.clone(),
                path: sink.path.clone(),
                keys,
            })
        })
        .collect();

    let servers = get(&f.secrets, name)
        .map(|entry| {
            entry
                .allow
                .iter()
                .filter_map(|allow| parse_mcp_allow(allow))
                .map(|parsed| {
                    let mut machines = Vec::new();
                    for (id, sink) in &f.sinks {
                        if is_server_sink(id, &parsed.server, &sink.machine)
                            && !machines.contains(&sink.machine)
                        {
                            machines.push(sink.machine.clone());
                        }
                    }
                    machines.sort_by(|a, b| crate::pathx::js_cmp(a, b));
                    SecretImpactServer {
                        server: parsed.server,
                        hash: parsed.hash,
                        machines,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let mut stacks = Vec::new();
    for sink in &sinks {
        let Some(def) = get(&f.sinks, &sink.id) else {
            continue;
        };
        if let Some(stack) = stack_of(&sink.id, def)
            && !stack.is_empty()
            && !stacks.contains(&stack)
        {
            stacks.push(stack);
        }
    }
    stacks.sort_by(|a, b| crate::pathx::js_cmp(a, b));

    SecretImpact {
        sinks,
        servers,
        stacks,
    }
}

/// `impactOf` using the sink's explicit `restart` setting for stack reach.
pub fn impact_of(f: &SecretFile, name: &str) -> SecretImpact {
    impact_using(f, name, &set_stack)
}

/// `impactOf` with a project lookup supplied by a writer.
pub fn impact_of_with(
    f: &SecretFile,
    name: &str,
    stack_of: impl Fn(&str, &SinkDef) -> Option<String>,
) -> SecretImpact {
    impact_using(f, name, &stack_of)
}

/// Reach names in the order used in refusal messages: sinks, then MCP servers.
pub fn reach_list(impact: &SecretImpact) -> Vec<String> {
    impact
        .sinks
        .iter()
        .map(|sink| sink.id.clone())
        .chain(
            impact
                .servers
                .iter()
                .map(|server| format!("the MCP server {}", server.server)),
        )
        .collect()
}

/// Join names as JavaScript's refusal text does: commas, then `and`.
pub fn join_list(parts: &[String]) -> String {
    match parts.len() {
        0 => String::new(),
        1 => parts[0].clone(),
        _ => format!(
            "{} and {}",
            parts[..parts.len() - 1].join(", "),
            parts[parts.len() - 1]
        ),
    }
}

/// One-line explanation of what reaches a secret.
pub fn reach_text(name: &str, impact: &SecretImpact) -> String {
    let names = reach_list(impact);
    if names.is_empty() {
        format!("{name} is used by nothing")
    } else {
        format!("{name} is used by {}", join_list(&names))
    }
}

/// Explanation used when refusing to remove a still-used secret.
pub fn reach_refusal(name: &str, impact: &SecretImpact) -> String {
    format!("{}; take it out of those first", reach_text(name, impact))
}

/// A secret without its armored value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretMeta {
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub created: String,
    pub rotated: String,
    pub to: Vec<String>,
    pub allow: Vec<String>,
    pub used_by: Vec<String>,
    pub impact: SecretImpact,
}

fn meta_using(f: &SecretFile, name: &str, stack_of: &StackLookup<'_>) -> Option<SecretMeta> {
    let entry = get(&f.secrets, name)?;
    Some(SecretMeta {
        name: name.to_string(),
        description: entry.description.clone(),
        tags: entry.tags.clone(),
        created: entry.created.clone(),
        rotated: entry.rotated.clone(),
        to: entry.to.clone(),
        allow: entry.allow.clone(),
        used_by: used_by(f, name),
        impact: impact_using(f, name, stack_of),
    })
}

/// Metadata for one secret, including its current reach.
pub fn meta_of(f: &SecretFile, name: &str) -> Option<SecretMeta> {
    meta_using(f, name, &set_stack)
}

/// Metadata for one secret with a writer-provided project lookup.
pub fn meta_of_with(
    f: &SecretFile,
    name: &str,
    stack_of: impl Fn(&str, &SinkDef) -> Option<String>,
) -> Option<SecretMeta> {
    meta_using(f, name, &stack_of)
}

/// All secret metadata, sorted by secret name.
pub fn meta_list(f: &SecretFile) -> Vec<SecretMeta> {
    meta_list_using(f, &set_stack)
}

/// All secret metadata with a writer-provided project lookup.
pub fn meta_list_with(
    f: &SecretFile,
    stack_of: impl Fn(&str, &SinkDef) -> Option<String>,
) -> Vec<SecretMeta> {
    meta_list_using(f, &stack_of)
}

fn meta_list_using(f: &SecretFile, stack_of: &StackLookup<'_>) -> Vec<SecretMeta> {
    let mut names: Vec<&str> = f.secrets.iter().map(|(name, _)| name.as_str()).collect();
    names.sort_by(|a, b| crate::pathx::js_cmp(a, b));
    names
        .into_iter()
        .filter_map(|name| meta_using(f, name, stack_of))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secretcrypt::AGE_HEAD;
    use crate::secretfile::{Obj, SecretEntry, empty_file, mcp_env_path};

    const R: &str = "age1xtc4cftnu55fn3enurt9jexnrenmru3w0xl93uz5q20e34mefs6stg2vra";
    const SEALED: &str =
        "-----BEGIN AGE ENCRYPTED FILE-----\nnot really sealed\n-----END AGE ENCRYPTED FILE-----\n";
    const STAMP: &str = "2026-10-14T12:00:00.000Z";

    fn sink(machine: &str, path: &str, keys: &[(&str, &str)]) -> SinkDef {
        SinkDef {
            machine: machine.into(),
            path: path.into(),
            format: "dotenv".into(),
            keys: keys
                .iter()
                .map(|(key, name)| ((*key).into(), (*name).into()))
                .collect(),
            restart: None,
        }
    }

    fn reach_fixture() -> SecretFile {
        let mut file = empty_file(&[("mini", R), ("mac", R), ("breakglass", R)]);
        file.secrets.push((
            "cloudflare_token".into(),
            SecretEntry {
                description: "dns edits".into(),
                tags: vec!["cloudflare".into()],
                created: STAMP.into(),
                rotated: STAMP.into(),
                to: vec!["breakglass".into(), "mini".into()],
                allow: vec![],
                value: SEALED.into(),
            },
        ));
        let hash = "a".repeat(64);
        file.secrets.push((
            "gh_token".into(),
            SecretEntry {
                description: String::new(),
                tags: vec![],
                created: STAMP.into(),
                rotated: STAMP.into(),
                to: vec!["breakglass".into(), "mac".into(), "mini".into()],
                allow: vec![
                    format!("mcp:github#{hash}"),
                    "sink:dev-env".into(),
                    "sink:mcp-github-mac".into(),
                    "sink:mcp-github-mini".into(),
                ],
                value: SEALED.into(),
            },
        ));
        file.sinks.push((
            "dev-env".into(),
            SinkDef {
                restart: Some("dev".into()),
                ..sink(
                    "mini",
                    "/opt/stacks/dev/.env",
                    &[("GH_TOKEN", "gh_token"), ("OTHER", "cloudflare_token")],
                )
            },
        ));
        file.sinks.push((
            "mcp-github-mac".into(),
            sink(
                "mac",
                &mcp_env_path("/Users/e", "github", false),
                &[("GITHUB_PERSONAL_ACCESS_TOKEN", "gh_token")],
            ),
        ));
        file.sinks.push((
            "mcp-github-mini".into(),
            sink(
                "mini",
                &mcp_env_path("/home/eric", "github", false),
                &[("GITHUB_PERSONAL_ACCESS_TOKEN", "gh_token")],
            ),
        ));
        file
    }

    #[test]
    fn infers_sink_formats_and_server_sink_ids() {
        assert_eq!(format_of("/x/env"), Some("dotenv"));
        assert_eq!(format_of("/x/prod.env"), Some("dotenv"));
        assert_eq!(format_of("/x/headers.json"), Some("json"));
        assert_eq!(format_of("/x/.env.backup"), None);
        assert!(is_server_sink("mcp-github-mini", "github", "mini"));
        assert!(is_server_sink("mcp-github-mini-headers", "github", "mini"));
        assert!(!is_server_sink("mcp-github-mac", "github", "mini"));
    }

    #[test]
    fn finds_explicit_or_folder_stack() {
        let projects = vec![
            SecretStack {
                name: "buzz-prod".into(),
                files: vec![
                    "/opt/stacks/buzz/compose.yml".into(),
                    "/opt/stacks/buzz/compose.mini.yml".into(),
                ],
            },
            SecretStack {
                name: "music-assistant".into(),
                files: vec!["/opt/stacks/music-assistant/compose.yaml".into()],
            },
            SecretStack {
                name: "music-assistant-alexa".into(),
                files: vec!["/opt/stacks/music-assistant/alexa/compose.yaml".into()],
            },
            SecretStack {
                name: "twin-a".into(),
                files: vec!["/opt/stacks/twin/a.yml".into()],
            },
            SecretStack {
                name: "twin-b".into(),
                files: vec!["/opt/stacks/twin/b.yml".into()],
            },
        ];
        assert_eq!(
            stack_for(
                &sink("mini", "/opt/stacks/buzz/.env", &[]),
                "mini",
                &projects
            ),
            Some("buzz-prod".into())
        );
        assert_eq!(
            stack_for(
                &sink("mini", "/opt/stacks/music-assistant/.env", &[]),
                "mini",
                &projects,
            ),
            Some("music-assistant".into())
        );
        assert_eq!(
            stack_for(
                &sink("mini", "/opt/stacks/twin/.env", &[]),
                "mini",
                &projects
            ),
            None
        );
        assert_eq!(
            stack_for(
                &SinkDef {
                    restart: Some("none".into()),
                    ..sink("mini", "/opt/stacks/buzz/.env", &[])
                },
                "mini",
                &projects,
            ),
            None
        );
        assert_eq!(
            stack_for(
                &SinkDef {
                    restart: Some("buzz-dev".into()),
                    ..sink("mini", "/opt/stacks/buzz/.env", &[])
                },
                "mini",
                &projects,
            ),
            Some("buzz-dev".into())
        );
    }

    #[test]
    fn computes_impact_words_and_metadata_without_value() {
        let file = reach_fixture();
        let impact = impact_of(&file, "gh_token");
        assert_eq!(impact.sinks[0].id, "dev-env");
        assert_eq!(impact.sinks[0].keys, vec!["GH_TOKEN"]);
        assert_eq!(impact.servers[0].machines, vec!["mac", "mini"]);
        assert_eq!(impact.stacks, vec!["dev"]);
        assert_eq!(
            reach_text("gh_token", &impact),
            "gh_token is used by dev-env, mcp-github-mac, mcp-github-mini and the MCP server github"
        );
        assert_eq!(
            reach_refusal("gh_token", &impact),
            "gh_token is used by dev-env, mcp-github-mac, mcp-github-mini and the MCP server github; take it out of those first"
        );
        assert_eq!(
            reach_text("gone", &impact_of(&file, "gone")),
            "gone is used by nothing"
        );

        let meta = meta_of(&file, "gh_token").expect("metadata");
        assert_eq!(
            meta.used_by,
            vec!["dev-env", "mcp-github-mac", "mcp-github-mini"]
        );
        assert_eq!(meta.impact, impact);
        assert!(!serde_json::to_string(&meta).unwrap().contains(AGE_HEAD));
        assert_eq!(meta_list(&file)[0].name, "cloudflare_token");
    }

    #[test]
    fn writer_lookup_adds_folder_stack_reach() {
        let mut file = reach_fixture();
        get_mut(&mut file.sinks, "dev-env").unwrap().restart = None;
        let projects = vec![SecretStack {
            name: "dev-prod".into(),
            files: vec!["/opt/stacks/dev/compose.yml".into()],
        }];
        let impact = impact_of_with(&file, "gh_token", |_, sink| {
            stack_for(sink, "mini", &projects)
        });
        assert_eq!(impact.stacks, vec!["dev-prod"]);
    }

    fn get_mut<'a, T>(entries: &'a mut Obj<T>, key: &str) -> Option<&'a mut T> {
        entries
            .iter_mut()
            .find(|(entry_key, _)| entry_key == key)
            .map(|(_, value)| value)
    }
}
