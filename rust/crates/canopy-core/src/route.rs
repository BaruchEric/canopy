//! Agent routing as the config holds it (`src/core/route.ts`): profiles,
//! per-role picks and repo overrides, each read field by field, and the
//! shape `GET /api/agents` answers, and the resolver (`resolveAgent`,
//! `resolveClaude`, `roleTakes`, `roleRefusal`) a run's start reads.

use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

use crate::agent::{default_agent, normalize_agent, same_agent};

/// the kinds of work canopy starts an agent for, in the TS's order
pub const AGENT_ROLES: [&str; 6] = ["shell", "chat", "job", "flow", "suggest", "coordinate"];

/// the profile that is always there
pub const DEFAULT_PROFILE: &str = "default";

static PROFILE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9_-]{0,31}$").unwrap());
static SCOPE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9_-]{0,79}$").unwrap());

/// A name every JS object already has would read the prototype's; of
/// those, only `constructor` fits the lowercase patterns.
fn inherited(name: &str) -> bool {
    name == "constructor"
}

pub fn is_profile_name(v: &str) -> bool {
    PROFILE_RE.is_match(v) && !inherited(v)
}

pub fn is_agent_scope_name(v: &str) -> bool {
    SCOPE_RE.is_match(v) && !inherited(v)
}

/// A pick: a profile by a valid name, or settings checked field by field;
/// None for anything else.
pub fn normalize_pick(v: &Value) -> Option<Value> {
    let o = v.as_object()?;
    if let Some(p) = o.get("profile") {
        return p
            .as_str()
            .filter(|p| is_profile_name(p))
            .map(|p| json!({ "profile": p }));
    }
    Some(normalize_agent(v))
}

pub fn normalize_named_picks(v: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(o) = v.as_object() {
        for (name, raw) in o {
            if !is_agent_scope_name(name) {
                continue;
            }
            if let Some(p) = normalize_pick(raw) {
                out.insert(name.clone(), p);
            }
        }
    }
    out
}

/// The per-role picks, unknown roles and bad picks left out.
pub fn normalize_roles(v: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    if v.is_object() {
        for role in AGENT_ROLES {
            if let Some(p) = v.get(role).and_then(normalize_pick) {
                out.insert(role.into(), p);
            }
        }
    }
    out
}

/// The profiles by name, bad names left out; `default` only when it
/// differs from the builtin.
pub fn normalize_profiles(v: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(o) = v.as_object() {
        for (name, raw) in o {
            if !is_profile_name(name) {
                continue;
            }
            let a = normalize_agent(raw);
            if name == DEFAULT_PROFILE && same_agent(&a, &default_agent()) {
                continue;
            }
            out.insert(name.clone(), a);
        }
    }
    out
}

/// A repo's entry: one saved before roles is plain settings and reads as
/// `{ all: entry }`; the new shape keeps each valid pick.
pub fn normalize_repo_agent(v: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(o) = v.as_object() else { return out };
    let say_off = o.get("collisionSay") == Some(&Value::Bool(false));
    if !["all", "roles", "workflows", "tasks"]
        .iter()
        .any(|k| o.contains_key(*k))
    {
        let mut legacy = o.clone();
        legacy.remove("collisionSay");
        if !legacy.is_empty() {
            out.insert("all".into(), normalize_agent(&Value::Object(legacy)));
        }
        if say_off {
            out.insert("collisionSay".into(), json!(false));
        }
        return out;
    }
    let null = Value::Null;
    let workflows = normalize_named_picks(o.get("workflows").unwrap_or(&null));
    if !workflows.is_empty() {
        out.insert("workflows".into(), Value::Object(workflows));
    }
    let tasks = normalize_named_picks(o.get("tasks").unwrap_or(&null));
    if !tasks.is_empty() {
        out.insert("tasks".into(), Value::Object(tasks));
    }
    if let Some(all) = o.get("all").and_then(normalize_pick) {
        out.insert("all".into(), all);
    }
    let roles = normalize_roles(o.get("roles").unwrap_or(&null));
    if !roles.is_empty() {
        out.insert("roles".into(), Value::Object(roles));
    }
    if say_off {
        out.insert("collisionSay".into(), json!(false));
    }
    out
}

pub fn is_empty_repo_agent(r: &Map<String, Value>) -> bool {
    let full = |k: &str| {
        r.get(k)
            .and_then(Value::as_object)
            .is_some_and(|m| !m.is_empty())
    };
    r.get("collisionSay") != Some(&Value::Bool(false))
        && !r.contains_key("all")
        && !["roles", "workflows", "tasks"].iter().any(|k| full(k))
}

/// The repo overrides, empty ones left out.
pub fn normalize_repo_agents(v: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(o) = v.as_object() {
        for (path, raw) in o {
            let r = normalize_repo_agent(raw);
            if !is_empty_repo_agent(&r) {
                out.insert(path.clone(), Value::Object(r));
            }
        }
    }
    out
}

/// Every profile with `default` among them, the builtin first when unset.
pub fn with_default_profile(profiles: &Map<String, Value>) -> Map<String, Value> {
    if profiles.contains_key(DEFAULT_PROFILE) {
        return profiles.clone();
    }
    let mut out = Map::new();
    out.insert(DEFAULT_PROFILE.into(), default_agent());
    for (k, v) in profiles {
        out.insert(k.clone(), v.clone());
    }
    out
}

/// The routing a config holds, read from its raw JSON.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Routing {
    pub profiles: Map<String, Value>,
    pub roles: Map<String, Value>,
    pub repos: Map<String, Value>,
    pub workflows: Map<String, Value>,
    pub tasks: Map<String, Value>,
}

impl Routing {
    pub fn from_config(raw: &Value) -> Routing {
        let null = Value::Null;
        let at = |k: &str| raw.get(k).unwrap_or(&null);
        Routing {
            profiles: normalize_profiles(at("profiles")),
            roles: normalize_roles(at("agentRoles")),
            repos: normalize_repo_agents(at("agents")),
            workflows: normalize_named_picks(at("agentWorkflows")),
            tasks: normalize_named_picks(at("agentTasks")),
        }
    }

    /// What `GET /api/agents` answers (`agentRoutes`).
    pub fn routes(&self) -> Value {
        let mut out = Map::new();
        out.insert(
            "profiles".into(),
            Value::Object(with_default_profile(&self.profiles)),
        );
        out.insert("roles".into(), Value::Object(self.roles.clone()));
        out.insert("repos".into(), Value::Object(self.repos.clone()));
        if !self.workflows.is_empty() {
            out.insert("workflows".into(), Value::Object(self.workflows.clone()));
        }
        if !self.tasks.is_empty() {
            out.insert("tasks".into(), Value::Object(self.tasks.clone()));
        }
        Value::Object(out)
    }
}

/// `ROLE_HARNESSES`: the harnesses each role runs.
pub fn role_takes(role: &str, h: &str) -> bool {
    match role {
        "suggest" => matches!(h, "claude" | "codex"),
        "coordinate" => h == "claude",
        _ => matches!(h, "claude" | "codex" | "antigravity"),
    }
}

fn role_words(role: &str) -> &'static str {
    match role {
        "shell" => "shells and openers",
        "chat" => "chats",
        "job" => "jobs",
        "flow" => "workflow steps",
        "suggest" => "commit messages",
        _ => "coordinators",
    }
}

/// `roleRefusal`: why a role passes a harness over.
pub fn role_refusal(role: &str, h: &str) -> String {
    let takes: Vec<&str> = crate::harness::HARNESSES
        .into_iter()
        .filter(|x| role_takes(role, x))
        .collect();
    format!(
        "{h} does not run {} yet; they stay on {}",
        role_words(role),
        takes.join(" or ")
    )
}

/// `LaunchPick`: a start's own pick, a profile by name or a harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchPick {
    Profile(String),
    Harness(String),
}

/// `AgentScope`: the workflow or task a start runs, for its own routes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentScope {
    /// `"workflow" | "task"`
    pub kind: String,
    pub name: String,
}

/// `ResolvedAgent`: the settings, the layer they came from and the profile.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedAgent {
    pub settings: Value,
    pub from: String,
    pub profile: Option<String>,
    /// the layers passed over, as `{ from, why, profile? }`
    pub skipped: Vec<Value>,
}

fn harness_of(s: &Value) -> &str {
    s.get("harness").and_then(Value::as_str).unwrap_or("claude")
}

/// `settle`: what a pick names, or why it names nothing a role can use.
fn settle(
    profiles: &Map<String, Value>,
    role: &str,
    pick: &Value,
) -> Result<(Value, Option<String>), (String, Option<String>)> {
    if let Some(name) = pick.get("profile").and_then(Value::as_str) {
        let s = profiles
            .get(name)
            .cloned()
            .or_else(|| (name == DEFAULT_PROFILE).then(default_agent));
        let Some(s) = s else {
            return Err((format!("no profile named {name}"), Some(name.to_string())));
        };
        if !role_takes(role, harness_of(&s)) {
            return Err((role_refusal(role, harness_of(&s)), Some(name.to_string())));
        }
        return Ok((s, Some(name.to_string())));
    }
    if !role_takes(role, harness_of(pick)) {
        return Err((role_refusal(role, harness_of(pick)), None));
    }
    Ok((pick.clone(), None))
}

/// `layers`: the routed layers for a repo and role, in order.
fn layers(
    r: &Routing,
    profiles: &Map<String, Value>,
    path: &str,
    role: &str,
    scope: Option<&AgentScope>,
) -> Vec<(String, Value)> {
    let repo = r.repos.get(path);
    let mut out: Vec<(String, Value)> = vec![];
    if let Some(sc) = scope
        && is_agent_scope_name(&sc.name)
        && ((sc.kind == "workflow" && (role == "flow" || role == "job"))
            || (sc.kind == "task" && role == "job"))
    {
        let key = if sc.kind == "workflow" {
            "workflows"
        } else {
            "tasks"
        };
        let local = repo
            .and_then(|x| x.get(key))
            .and_then(|x| x.get(&sc.name))
            .cloned();
        let global = if key == "workflows" {
            r.workflows.get(&sc.name)
        } else {
            r.tasks.get(&sc.name)
        }
        .cloned();
        let (local_layer, global_layer) = if sc.kind == "workflow" {
            ("repo-workflow", "workflow")
        } else {
            ("repo-task", "task")
        };
        if let Some(l) = local {
            out.push((local_layer.into(), l));
        }
        if let Some(g) = global {
            out.push((global_layer.into(), g));
        }
        if sc.kind == "workflow" && role == "job" {
            if let Some(l) = repo
                .and_then(|x| x.get("tasks"))
                .and_then(|x| x.get("ask"))
                .cloned()
            {
                out.push(("repo-task".into(), l));
            }
            if let Some(t) = r.tasks.get("ask").cloned() {
                out.push(("task".into(), t));
            }
        }
    }
    if let Some(rr) = repo
        .and_then(|x| x.get("roles"))
        .and_then(|x| x.get(role))
        .cloned()
    {
        out.push(("repo-role".into(), rr));
    }
    if let Some(all) = repo.and_then(|x| x.get("all")).cloned() {
        out.push(("repo".into(), all));
    }
    if let Some(rl) = r.roles.get(role).cloned() {
        out.push(("role".into(), rl));
    }
    if profiles.contains_key(DEFAULT_PROFILE) {
        out.push(("default".into(), json!({ "profile": DEFAULT_PROFILE })));
    }
    out
}

/// `routed`: the layers' resolution with no launch pick; with `only_claude`
/// a layer naming another harness is passed over.
fn routed(
    r: &Routing,
    profiles: &Map<String, Value>,
    path: &str,
    role: &str,
    skipped: &mut Vec<Value>,
    scope: Option<&AgentScope>,
    only_claude: Option<&str>,
) -> ResolvedAgent {
    for (from, pick) in layers(r, profiles, path, role, scope) {
        match settle(profiles, role, &pick) {
            Ok((s, profile)) if only_claude.is_none_or(|_| harness_of(&s) == "claude") => {
                return ResolvedAgent {
                    settings: s,
                    from,
                    profile,
                    skipped: vec![],
                };
            }
            Ok((s, profile)) => {
                let why = format!("runs {}; {}", harness_of(&s), only_claude.unwrap_or(""));
                let mut e = json!({ "from": from, "why": why });
                if let Some(p) = profile {
                    e["profile"] = json!(p);
                }
                skipped.push(e);
            }
            Err((why, profile)) => {
                let mut e = json!({ "from": from, "why": why });
                if let Some(p) = profile {
                    e["profile"] = json!(p);
                }
                skipped.push(e);
            }
        }
    }
    ResolvedAgent {
        settings: default_agent(),
        from: "builtin".into(),
        profile: None,
        skipped: vec![],
    }
}

/// `claudeOnlyTask`: why a task's job runs on Claude Code whatever its route.
pub fn claude_only_task(role: &str, scope: Option<&AgentScope>) -> Option<&'static str> {
    (role == "job" && scope.is_some_and(|s| s.kind == "task" && s.name == "propose"))
        .then_some("plan, then build needs Claude Code")
}

/// `resolveAgent`: the settings a repo gets for a role, where they came
/// from, and what was passed over. `forSuggest` and `forCoordinate` apply.
pub fn resolve_agent(
    r: &Routing,
    path: &str,
    role: &str,
    explicit: Option<&LaunchPick>,
    scope: Option<&AgentScope>,
) -> ResolvedAgent {
    let profiles = with_default_profile(&r.profiles);
    let mut skipped: Vec<Value> = vec![];
    let done = |mut out: ResolvedAgent, skipped: Vec<Value>| -> ResolvedAgent {
        if role == "suggest" && !["explicit", "repo-role", "role"].contains(&out.from.as_str()) {
            let h = harness_of(&out.settings).to_string();
            let provider = out.settings.get("provider").cloned();
            let mut s = default_agent();
            s["harness"] = json!(h);
            if let Some(p) = provider {
                s["provider"] = p;
            }
            out.settings = s;
        } else if role == "coordinate"
            && out.settings.get("effort").and_then(Value::as_str) == Some("default")
        {
            out.settings["effort"] = json!("low");
        }
        out.skipped = skipped;
        out
    };
    match explicit {
        Some(LaunchPick::Profile(name)) => {
            match settle(&profiles, role, &json!({ "profile": name })) {
                Ok((s, _)) => {
                    return done(
                        ResolvedAgent {
                            settings: s,
                            from: "explicit".into(),
                            profile: Some(name.clone()),
                            skipped: vec![],
                        },
                        skipped,
                    );
                }
                Err((why, _)) => {
                    skipped.push(json!({ "from": "explicit", "why": why, "profile": name }))
                }
            }
        }
        Some(LaunchPick::Harness(h)) => {
            if !role_takes(role, h) {
                skipped.push(json!({ "from": "explicit", "why": role_refusal(role, h) }));
            } else {
                for (_, pick) in layers(r, &profiles, path, role, scope) {
                    if let Ok((s, profile)) = settle(&profiles, role, &pick)
                        && harness_of(&s) == h
                    {
                        return done(
                            ResolvedAgent {
                                settings: s,
                                from: "explicit".into(),
                                profile,
                                skipped: vec![],
                            },
                            skipped,
                        );
                    }
                }
                let mut first: Vec<(&String, &Value)> = profiles
                    .iter()
                    .filter(|(_, s)| harness_of(s) == h)
                    .collect();
                first.sort_by(|(a, _), (b, _)| {
                    if a.as_str() == DEFAULT_PROFILE {
                        std::cmp::Ordering::Less
                    } else if b.as_str() == DEFAULT_PROFILE {
                        std::cmp::Ordering::Greater
                    } else {
                        crate::redact::locale_cmp(a, b)
                    }
                });
                if let Some((name, s)) = first.first() {
                    return done(
                        ResolvedAgent {
                            settings: (*s).clone(),
                            from: "explicit".into(),
                            profile: Some((*name).clone()),
                            skipped: vec![],
                        },
                        skipped,
                    );
                }
                let mut s = default_agent();
                s["harness"] = json!(h);
                return done(
                    ResolvedAgent {
                        settings: s,
                        from: "explicit".into(),
                        profile: None,
                        skipped: vec![],
                    },
                    skipped,
                );
            }
        }
        None => {}
    }
    let only = claude_only_task(role, scope);
    let out = routed(r, &profiles, path, role, &mut skipped, scope, only);
    done(out, skipped)
}

/// `resolveClaude`: the route for work only Claude Code can do.
pub fn resolve_claude(
    r: &Routing,
    path: &str,
    role: &str,
    why: &str,
    scope: Option<&AgentScope>,
) -> ResolvedAgent {
    let profiles = with_default_profile(&r.profiles);
    let mut skipped: Vec<Value> = vec![];
    let mut out = routed(r, &profiles, path, role, &mut skipped, scope, Some(why));
    out.skipped = skipped;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repo_entry_from_before_roles_reads_as_its_whole_repo_pick() {
        let r = normalize_repo_agent(&json!({ "model": "sonnet", "collisionSay": false }));
        assert_eq!(r["all"]["model"], "sonnet");
        assert_eq!(r["collisionSay"], false);
        assert!(normalize_repo_agent(&json!({ "collisionSay": true })).is_empty());
    }

    #[test]
    fn the_new_shape_keeps_valid_picks_and_drops_the_rest() {
        let r = normalize_repo_agent(&json!({
            "all": { "profile": "Bad" },
            "roles": { "job": { "harness": "codex" }, "nope": { "profile": "fast" } },
            "workflows": { "ship": { "profile": "fast" }, "Bad Name": { "profile": "fast" } }
        }));
        assert!(r.get("all").is_none());
        assert_eq!(r["roles"].as_object().unwrap().len(), 1);
        assert_eq!(r["workflows"], json!({ "ship": { "profile": "fast" } }));
    }

    #[test]
    fn profiles_drop_bad_names_and_a_default_that_matches_the_builtin() {
        let p = normalize_profiles(&json!({
            "default": {}, "fast": { "model": "haiku" }, "Bad": {}, "constructor": {}
        }));
        assert_eq!(p.keys().collect::<Vec<_>>(), ["fast"]);
        let with = with_default_profile(&p);
        assert_eq!(with.keys().collect::<Vec<_>>(), ["default", "fast"]);
    }

    #[test]
    fn routes_carry_workflows_and_tasks_only_when_set() {
        let r = Routing::from_config(&json!({
            "agentRoles": { "chat": { "profile": "fast" }, "nope": {} },
            "agentTasks": { "lint": { "profile": "fast" } }
        }))
        .routes();
        assert_eq!(r["roles"], json!({ "chat": { "profile": "fast" } }));
        assert!(r.get("workflows").is_none());
        assert_eq!(r["tasks"], json!({ "lint": { "profile": "fast" } }));
        assert_eq!(r["profiles"]["default"], default_agent());
    }
}
