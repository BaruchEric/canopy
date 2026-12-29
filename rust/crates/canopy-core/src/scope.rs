//! The wall a team's folders make (`src/core/scope.ts`, FR-074 plan 2).
//!
//! A member or a viewer whose teams name folders is scoped: canopy shows them,
//! and takes from them, only the repos under those folders. Owners and admins
//! are never scoped, nor is a member on no team.
//!
//! A scoped caller reaches only the routes filed here, each with how it is
//! held (`Any`, `Own`, `Filter`, `Ids`), and hears only the events
//! `scope_event` knows how to cut. Everything else is a 403.
//!
//! The page keeps to the TypeScript file and the backend to this one. After
//! a change to both, `bun run scope-fixture` writes
//! `tests/fixtures/scope.json` from the TypeScript (routes, cuts and what a
//! scoped stream hears of every event), and `tests/scope_parity.rs` holds
//! this file to it.

use crate::people::{
    ActivityLine, OWNER_ID, PeopleFile, PeopleInfo, Person, PersonHere, Role, Team, focus_of, under,
};
use crate::types::{ScanResult, SourcePlace};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

/// The folders a person is held to, or None for someone canopy shows the whole
/// backend: an owner, an admin, and a member or viewer whose teams name no
/// folder (`scopeOf`).
pub fn scope_of(teams: &[Team], role: Role, person_teams: &[String]) -> Option<Vec<String>> {
    if matches!(role, Role::Owner | Role::Admin) {
        return None;
    }
    let folders = focus_of(teams, person_teams);
    (!folders.is_empty()).then_some(folders)
}

/// Convenience form of [`scope_of`] over a [`PeopleFile`] and [`Person`].
pub fn scope_of_person(file: &PeopleFile, person: &Person) -> Option<Vec<String>> {
    scope_of(&file.teams, person.role, &person.teams)
}

/// Whether a repo's path is inside a scope (`inScope`).
pub fn in_scope(folders: &[String], path: &str) -> bool {
    folders.iter().any(|f| under(path, f))
}

/// What a cut is made with: who the scoped person is, their folders, and
/// whether a repo (by id, or by the name the activity log keeps) is theirs
/// (`ScopeView`).
pub trait ScopeView {
    fn person(&self) -> &str;
    fn teams(&self) -> &[String];
    fn folders(&self) -> &[String];
    fn repo(&self, id: &str) -> bool;
    fn named(&self, name: &str) -> bool;
}

/* ---------- the routes a scoped caller reaches ---------- */

/// Where a filed `Ids` rule reads its ids from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeFrom {
    Query,
    Body,
}

/// How a filed route is held to the scope (`ScopeRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeRule {
    Any,
    Own,
    Filter,
    Ids {
        from: ScopeFrom,
        keys: &'static [&'static str],
        maybe: &'static [&'static str],
        self_run: bool,
        fresh: bool,
    },
    PathId {
        id: String,
    },
}

const fn query_rule(keys: &'static [&'static str]) -> ScopeRule {
    ScopeRule::Ids {
        from: ScopeFrom::Query,
        keys,
        maybe: &[],
        self_run: false,
        fresh: false,
    }
}

const fn body_rule(keys: &'static [&'static str]) -> ScopeRule {
    ScopeRule::Ids {
        from: ScopeFrom::Body,
        keys,
        maybe: &[],
        self_run: false,
        fresh: false,
    }
}

/// What a scoped caller reads out of one repo, `GET /api/repos/<action>?id=`.
pub const SCOPED_REPO_READS: &[&str] = &[
    "commit",
    "diff",
    "dir",
    "grep",
    "log",
    "ls",
    "mentions",
    "raw",
    "resumable",
    "search",
    "session",
    "sessions",
    "workflows",
];

/// What a scoped caller does to one repo, `POST /api/repos/<action>?id=`.
pub const SCOPED_REPO_WRITES: &[&str] = &[
    "agent",
    "commit",
    "dropstale",
    "favorite",
    "file",
    "flow",
    "harness",
    "pull",
    "push",
    "refresh",
    "resume",
    "run",
    "stage",
    "unlock",
];

/// Why a filed write's body reaches past what a scoped caller may ask for, or
/// None (`scopeBodyRefusal`).
pub fn scope_body_refusal(method: &str, path: &str, body: &Value) -> Option<&'static str> {
    if method == "POST"
        && path == "/api/repos/run"
        && body
            .as_object()
            .and_then(|o| o.get("action"))
            .and_then(Value::as_str)
            == Some("coordinate")
    {
        return Some(
            "a coordinator is not one of the things your teams' folders reach; an owner or an admin starts one",
        );
    }
    None
}

const EXACT: &[(&str, ScopeRule)] = &[
    // the board
    ("GET /api/tree", ScopeRule::Filter),
    ("POST /api/rescan", ScopeRule::Filter),
    ("GET /api/events", ScopeRule::Filter),
    ("GET /api/runs", ScopeRule::Filter),
    ("GET /api/flows", ScopeRule::Filter),
    ("GET /api/fleets", ScopeRule::Filter),
    ("GET /api/jobs", ScopeRule::Filter),
    ("GET /api/terms", ScopeRule::Filter),
    ("GET /api/terms/kept", ScopeRule::Filter),
    ("GET /api/tasks", ScopeRule::Filter),
    ("GET /api/trees", ScopeRule::Filter),
    ("GET /api/devices", ScopeRule::Filter),
    ("GET /api/helpers", ScopeRule::Filter),
    // people
    ("GET /api/people", ScopeRule::Filter),
    ("GET /api/people/activity", ScopeRule::Filter),
    ("POST /api/people/at", ScopeRule::Own),
    ("POST /api/people/me", ScopeRule::Own),
    // browser's own
    ("GET /api/client", ScopeRule::Own),
    ("GET /api/helper", ScopeRule::Own),
    ("GET /api/push/key", ScopeRule::Any),
    ("POST /api/push/subscribe", ScopeRule::Own),
    ("DELETE /api/push/subscribe", ScopeRule::Own),
    // the person's own list
    ("GET /api/quick-replies", ScopeRule::Own),
    ("PUT /api/quick-replies", ScopeRule::Own),
    // agents & backends
    ("GET /api/agents", ScopeRule::Any),
    ("GET /api/verdict", ScopeRule::Any),
    ("GET /api/backends", ScopeRule::Any),
    // runs and their answers
    ("DELETE /api/runs", query_rule(&["id"])),
    ("POST /api/runs/answer", body_rule(&["id"])),
    ("POST /api/runs/stop", body_rule(&["id"])),
    ("POST /api/runs/fork", body_rule(&["id"])),
    ("POST /api/runs/interrupt", body_rule(&["id"])),
    ("POST /api/runs/name", body_rule(&["id"])),
    ("POST /api/runs/side", body_rule(&["id"])),
    ("POST /api/runs/model", body_rule(&["id"])),
    ("POST /api/runs/file", query_rule(&["id"])),
    ("GET /api/runs/file", query_rule(&["id"])),
    (
        "POST /api/runs/say",
        ScopeRule::Ids {
            from: ScopeFrom::Body,
            keys: &["id"],
            maybe: &[],
            self_run: true,
            fresh: false,
        },
    ),
    (
        "POST /api/runs/child",
        ScopeRule::Ids {
            from: ScopeFrom::Body,
            keys: &["parent"],
            maybe: &["repo"],
            self_run: true,
            fresh: false,
        },
    ),
    (
        "POST /api/work/note",
        ScopeRule::Ids {
            from: ScopeFrom::Body,
            keys: &[],
            maybe: &[],
            self_run: true,
            fresh: false,
        },
    ),
    (
        "POST /api/ranger/wakes",
        ScopeRule::Ids {
            from: ScopeFrom::Body,
            keys: &[],
            maybe: &["run"],
            self_run: true,
            fresh: false,
        },
    ),
    ("DELETE /api/flows", query_rule(&["id"])),
    ("POST /api/flows/resume", body_rule(&["id"])),
    ("POST /api/flows/stop", body_rule(&["id"])),
    ("POST /api/flows/pickup", body_rule(&["id"])),
    // shells
    (
        "GET /api/term",
        ScopeRule::Ids {
            from: ScopeFrom::Query,
            keys: &["id"],
            maybe: &["term"],
            self_run: false,
            fresh: false,
        },
    ),
    ("DELETE /api/terms", query_rule(&["term"])),
    ("DELETE /api/terms/kept", query_rule(&["term"])),
    (
        "GET /api/terms/agent",
        ScopeRule::Ids {
            from: ScopeFrom::Query,
            keys: &["term"],
            maybe: &[],
            self_run: false,
            fresh: true,
        },
    ),
    ("GET /api/terms/transcript", query_rule(&["term"])),
    ("GET /api/terms/text", query_rule(&["term"])),
    ("GET /api/terms/screen", query_rule(&["term"])),
    ("POST /api/terms/say", body_rule(&["term"])),
    ("POST /api/terms/keys", body_rule(&["term"])),
    ("POST /api/terms/label", body_rule(&["term"])),
    ("POST /api/terms/place", body_rule(&["term"])),
    ("POST /api/terms/paste", body_rule(&["term"])),
    ("POST /api/terms/restore", body_rule(&["term"])),
    // repo tasks
    ("GET /api/repos/tasks", query_rule(&["id"])),
    ("POST /api/repos/tasks", query_rule(&["id"])),
    ("GET /api/repos/tasks/log", query_rule(&["id"])),
    // kept worktrees
    ("POST /api/trees/add", body_rule(&["repo"])),
    ("POST /api/trees/remove", body_rule(&["repo"])),
    ("POST /api/trees/sync", body_rule(&["repo"])),
    ("POST /api/trees/merge", body_rule(&["repo"])),
    ("POST /api/trees/clean", body_rule(&["repo"])),
    ("POST /api/trees/auto", body_rule(&["repo"])),
];

/// Every exact route filed, for tests that each `Filter` has its cut (`SCOPED_ROUTES`).
pub fn scoped_routes() -> Vec<&'static str> {
    EXACT.iter().map(|(k, _)| *k).collect()
}

/// Routes a run's or coordinator's token reaches that stay closed to a scoped
/// person's agent on purpose (`SCOPE_LANE_CLOSED`). The landing queue, the
/// health report and the coordinator's plans span every repo on the backend
/// and have no cut. So do a goal's status digest and the memory lines it
/// proposes (FR-089): a standing manager names repos across folders, as a
/// coordinator does.
///
/// The routes a person calls on standing managers (`/api/managers` and
/// below) are left unfiled for the same reason, which closes them: a scoped
/// person neither lists the managers nor reads one's memory, and a scoped
/// stream never hears the `managers` frame.
pub const SCOPE_LANE_CLOSED: &[&str] = &[
    "GET /api/landing",
    "GET /api/health",
    "GET /api/loadouts",
    "GET /api/coordinator/workflows",
    "GET /api/coordinator/status",
    "POST /api/coordinator/plan",
    "POST /api/coordinator/remember",
];

/// The 403 a scoped caller gets for a route nobody filed (`SCOPE_CLOSED`).
pub const SCOPE_CLOSED: &str = "your teams' folders hold what you reach here, and this is not one of the things they reach; an owner or an admin sees it";
/// The 403 for a filed route that names something outside the folders (`SCOPE_OUTSIDE`).
pub const SCOPE_OUTSIDE: &str = "that is not in your teams' folders";

static RUN_READ_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/api/runs/([^/]+)(?:/export|/replay)?$").unwrap());
static REPO_ACTION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/api/repos/([a-z]+)$").unwrap());

fn trim_trailing_slash(path: &str) -> &str {
    if path.len() > 1 && path.ends_with('/') {
        &path[..path.len() - 1]
    } else {
        path
    }
}

/// The rule a scoped caller's request falls under; None for a route nobody
/// filed (`scopeRule`).
pub fn scope_rule(method: &str, path: &str) -> Option<ScopeRule> {
    let m = if method == "HEAD" { "GET" } else { method };
    let clean = trim_trailing_slash(path);
    let key = format!("{m} {clean}");
    if let Some((_, rule)) = EXACT.iter().find(|(k, _)| *k == key) {
        return Some(rule.clone());
    }
    if let Some(cap) = REPO_ACTION_RE.captures(clean)
        && let Some(action) = cap.get(1).map(|m| m.as_str())
    {
        let filed = match m {
            "GET" => SCOPED_REPO_READS.contains(&action),
            "POST" => SCOPED_REPO_WRITES.contains(&action),
            _ => false,
        };
        return filed.then(|| query_rule(&["id"]));
    }
    if m == "GET"
        && let Some(cap) = RUN_READ_RE.captures(clean)
        && let Some(run) = cap.get(1)
    {
        return Some(ScopeRule::PathId {
            id: run.as_str().to_string(),
        });
    }
    None
}

/* ---------- cutting an answer ---------- */

fn whole_fleet(fleet: &Value, view: &dyn ScopeView) -> bool {
    let Some(repos) = fleet
        .as_object()
        .and_then(|o| o.get("repos"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    !repos.is_empty()
        && repos.iter().all(|r| {
            r.as_object()
                .and_then(|o| o.get("repoId"))
                .and_then(Value::as_str)
                .is_some_and(|id| view.repo(id))
        })
}

fn by_repo(list: &Value, view: &dyn ScopeView) -> Vec<Value> {
    let Some(arr) = list.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter(|x| {
            let Some(o) = x.as_object() else {
                return false;
            };
            let id = o
                .get("repoId")
                .and_then(Value::as_str)
                .or_else(|| o.get("repo").and_then(Value::as_str));
            id.is_some_and(|id| view.repo(id))
        })
        .cloned()
        .collect()
}

/// A typed scan as a scoped person gets it (`cutScan`).
pub fn cut_scan(result: &ScanResult, view: &dyn ScopeView) -> ScanResult {
    let repos: Vec<_> = result
        .repos
        .iter()
        .filter(|r| in_scope(view.folders(), &r.path))
        .cloned()
        .collect();
    let sources: Vec<_> = result
        .sources
        .iter()
        .filter_map(|s| {
            let SourcePlace::Local { path } = &s.source.place else {
                return None;
            };
            let matches = view
                .folders()
                .iter()
                .any(|f| under(f, path) || under(path, f));
            if !matches {
                return None;
            }
            let count = repos.iter().filter(|r| under(&r.path, path)).count();
            let mut next = s.clone();
            next.repos = count;
            Some(next)
        })
        .collect();
    ScanResult {
        repos,
        sources,
        ..result.clone()
    }
}

/// JSON-level `cutScan` that preserves arbitrary extra fields on the scan and
/// its source objects.
pub fn cut_scan_value(v: &Value, view: &dyn ScopeView) -> Option<Value> {
    let o = v.as_object()?;
    let raw_repos = o.get("repos")?.as_array()?;
    let raw_sources = o.get("sources")?.as_array()?;
    let repos: Vec<Value> = raw_repos
        .iter()
        .filter(|r| {
            r.as_object()
                .and_then(|ro| ro.get("path"))
                .and_then(Value::as_str)
                .is_some_and(|p| in_scope(view.folders(), p))
        })
        .cloned()
        .collect();
    let sources: Vec<Value> = raw_sources
        .iter()
        .filter_map(|s| {
            let so = s.as_object()?;
            if so.get("kind").and_then(Value::as_str) != Some("local") {
                return None;
            }
            let path = so.get("path").and_then(Value::as_str)?;
            let matches = view
                .folders()
                .iter()
                .any(|f| under(f, path) || under(path, f));
            if !matches {
                return None;
            }
            let count = repos
                .iter()
                .filter(|r| {
                    r.as_object()
                        .and_then(|ro| ro.get("path"))
                        .and_then(Value::as_str)
                        .is_some_and(|rp| under(rp, path))
                })
                .count();
            let mut next = so.clone();
            next.insert("repos".into(), json!(count));
            Some(Value::Object(next))
        })
        .collect();
    let mut next = o.clone();
    next.insert("repos".into(), Value::Array(repos));
    next.insert("sources".into(), Value::Array(sources));
    Some(Value::Object(next))
}

/// The roster as a scoped person gets it (`cutPeople`).
pub fn cut_people(info: &PeopleInfo, view: &dyn ScopeView) -> PeopleInfo {
    let people = info
        .people
        .iter()
        .map(|p| PersonHere {
            person: Person {
                teams: p
                    .person
                    .teams
                    .iter()
                    .filter(|t| view.teams().contains(t))
                    .cloned()
                    .collect(),
                ..p.person.clone()
            },
            devices: p.devices.clone(),
            at: p.at.iter().filter(|id| view.repo(id)).cloned().collect(),
            invited: if p.person.id == view.person() {
                p.invited
            } else {
                0
            },
        })
        .collect();
    let teams = info
        .teams
        .iter()
        .filter(|t| view.teams().contains(&t.id))
        .cloned()
        .collect();
    PeopleInfo { people, teams }
}

fn cut_people_value(v: &Value, view: &dyn ScopeView) -> Option<Map<String, Value>> {
    let o = v.as_object()?;
    let raw_people = o.get("people")?.as_array()?;
    let raw_teams = o.get("teams")?.as_array()?;
    let people: Vec<Value> = raw_people
        .iter()
        .map(|p| {
            let Some(po) = p.as_object() else {
                return p.clone();
            };
            let mut next = po.clone();
            let at: Vec<Value> = po
                .get("at")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|id| id.as_str().is_some_and(|s| view.repo(s)))
                .cloned()
                .collect();
            let teams: Vec<Value> = po
                .get("teams")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|t| {
                    t.as_str()
                        .is_some_and(|s| view.teams().iter().any(|vt| vt == s))
                })
                .cloned()
                .collect();
            let pid = po.get("id").and_then(Value::as_str).unwrap_or("");
            let invited = if pid == view.person() {
                po.get("invited").cloned().unwrap_or(json!(0))
            } else {
                json!(0)
            };
            next.insert("at".into(), Value::Array(at));
            next.insert("teams".into(), Value::Array(teams));
            next.insert("invited".into(), invited);
            Value::Object(next)
        })
        .collect();
    let teams: Vec<Value> = raw_teams
        .iter()
        .filter(|t| {
            t.as_object()
                .and_then(|to| to.get("id"))
                .and_then(Value::as_str)
                .is_some_and(|id| view.teams().iter().any(|vt| vt == id))
        })
        .cloned()
        .collect();
    let mut out = Map::new();
    out.insert("people".into(), Value::Array(people));
    out.insert("teams".into(), Value::Array(teams));
    Some(out)
}

/// Who did what, for a scoped person (`cutActivity`).
pub fn cut_activity(lines: &[ActivityLine], view: &dyn ScopeView) -> Vec<ActivityLine> {
    lines
        .iter()
        .filter(|l| {
            l.person == view.person()
                || match &l.repo_id {
                    Some(id) => view.repo(id),
                    None => l.repo.as_deref().is_some_and(|name| view.named(name)),
                }
        })
        .cloned()
        .collect()
}

fn cut_activity_values(lines: &[Value], view: &dyn ScopeView) -> Vec<Value> {
    lines
        .iter()
        .filter(|l| {
            let Some(o) = l.as_object() else {
                return false;
            };
            let (Some(person), Some(_what)) = (
                o.get("person").and_then(Value::as_str),
                o.get("what").and_then(Value::as_str),
            ) else {
                return false;
            };
            if person == view.person() {
                return true;
            }
            if let Some(repo_id) = o.get("repoId").filter(|v| !v.is_null()) {
                return repo_id.as_str().is_some_and(|id| view.repo(id));
            }
            o.get("repo")
                .and_then(Value::as_str)
                .is_some_and(|name| view.named(name))
        })
        .cloned()
        .collect()
}

fn devices_of(list: &Value, view: &dyn ScopeView) -> Vec<Value> {
    let Some(arr) = list.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter(|d| {
            let Some(o) = d.as_object() else {
                return false;
            };
            let who = o.get("person").and_then(Value::as_str).unwrap_or(OWNER_ID);
            who == view.person()
        })
        .cloned()
        .collect()
}

const CUT_PATHS: &[&str] = &[
    "/api/tree",
    "/api/rescan",
    "/api/runs",
    "/api/flows",
    "/api/fleets",
    "/api/jobs",
    "/api/helpers",
    "/api/terms",
    "/api/tasks",
    "/api/terms/kept",
    "/api/trees",
    "/api/devices",
    "/api/people",
    "/api/people/activity",
];

/// Whether a `Filter` route's JSON answer has a cut (`hasCut`).
pub fn has_cut(path: &str) -> bool {
    path == "/api/events" || CUT_PATHS.contains(&path)
}

/// A `Filter` route's JSON answer cut to the scope (`scopeAnswer`).
/// A route with no cut returns `Value::Null`: nothing is passed whole by default.
pub fn scope_answer(path: &str, value: &Value, view: &dyn ScopeView) -> Value {
    let clean = trim_trailing_slash(path);
    match clean {
        "/api/tree" | "/api/rescan" => cut_scan_value(value, view).unwrap_or(Value::Null),
        "/api/runs" | "/api/flows" | "/api/jobs" | "/api/terms" | "/api/tasks" => {
            Value::Array(by_repo(value, view))
        }
        "/api/fleets" => Value::Array(
            value
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter(|f| whole_fleet(f, view))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
        ),
        "/api/helpers" => Value::Array(Vec::new()),
        "/api/terms/kept" => {
            if let Some(o) = value.as_object() {
                let mut next = o.clone();
                let kept = by_repo(o.get("kept").unwrap_or(&Value::Null), view);
                next.insert("kept".into(), Value::Array(kept));
                Value::Object(next)
            } else {
                json!({ "kept": [] })
            }
        }
        "/api/trees" => {
            if let Some(o) = value.as_object() {
                let mut next = o.clone();
                let repos = by_repo(o.get("repos").unwrap_or(&Value::Null), view);
                next.insert("repos".into(), Value::Array(repos));
                Value::Object(next)
            } else {
                json!({ "repos": [] })
            }
        }
        "/api/devices" => Value::Array(devices_of(value, view)),
        "/api/people" => {
            if let Some(mut cut) = cut_people_value(value, view) {
                cut.insert("invites".into(), json!([]));
                Value::Object(cut)
            } else {
                json!({ "people": [], "teams": [], "invites": [] })
            }
        }
        "/api/people/activity" => {
            let lines = value
                .as_object()
                .and_then(|o| o.get("lines"))
                .and_then(Value::as_array)
                .map(|arr| cut_activity_values(arr, view))
                .unwrap_or_default();
            json!({ "lines": lines })
        }
        _ => Value::Null,
    }
}

/* ---------- cutting the event stream ---------- */

/// An event as a scoped stream hears it, or None for one it does not
/// (`scopeEvent`).
pub fn scope_event(ev: &Value, view: &dyn ScopeView) -> Option<Value> {
    let o = ev.as_object()?;
    let ev_type = o.get("type").and_then(Value::as_str)?;
    match ev_type {
        "repo" => {
            let path = o
                .get("repo")
                .and_then(Value::as_object)
                .and_then(|r| r.get("path"))
                .and_then(Value::as_str)?;
            in_scope(view.folders(), path).then(|| ev.clone())
        }
        "scan" => {
            let result = cut_scan_value(o.get("result")?, view)?;
            Some(json!({ "type": "scan", "result": result }))
        }
        "run" => {
            let id = o
                .get("run")
                .and_then(Value::as_object)
                .and_then(|r| r.get("repoId"))
                .and_then(Value::as_str)?;
            view.repo(id).then(|| ev.clone())
        }
        "flow" => {
            let id = o
                .get("flow")
                .and_then(Value::as_object)
                .and_then(|f| f.get("repoId"))
                .and_then(Value::as_str)?;
            view.repo(id).then(|| ev.clone())
        }
        "fleet" => whole_fleet(o.get("fleet")?, view).then(|| ev.clone()),
        "job" => {
            let id = o
                .get("job")
                .and_then(Value::as_object)
                .and_then(|j| j.get("repoId"))
                .and_then(Value::as_str)?;
            view.repo(id).then(|| ev.clone())
        }
        "run-gone" | "flow-gone" | "fleet-gone" | "job-gone" => Some(ev.clone()),
        "terms" => {
            let terms: Vec<Value> = o
                .get("terms")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|t| {
                            t.as_object()
                                .and_then(|to| to.get("repoId"))
                                .and_then(Value::as_str)
                                .is_some_and(|id| view.repo(id))
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            Some(json!({ "type": "terms", "terms": terms }))
        }
        "kept" => {
            let kept: Vec<Value> = o
                .get("kept")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|k| {
                            k.as_object()
                                .and_then(|ko| ko.get("repoId"))
                                .and_then(Value::as_str)
                                .is_some_and(|id| view.repo(id))
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            Some(json!({ "type": "kept", "kept": kept }))
        }
        "tasks" => {
            let id = o.get("repoId").and_then(Value::as_str)?;
            view.repo(id).then(|| ev.clone())
        }
        "trees" => {
            let trees = o.get("trees").and_then(Value::as_object)?;
            let repos: Vec<Value> = trees
                .get("repos")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|r| {
                            r.as_object()
                                .and_then(|ro| ro.get("repoId"))
                                .and_then(Value::as_str)
                                .is_some_and(|id| view.repo(id))
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let mut next_trees = trees.clone();
            next_trees.insert("repos".into(), Value::Array(repos));
            Some(json!({ "type": "trees", "trees": Value::Object(next_trees) }))
        }
        "people" => {
            let cut = cut_people_value(ev, view)?;
            let mut out = Map::new();
            out.insert("type".into(), json!("people"));
            for (k, v) in cut {
                out.insert(k, v);
            }
            Some(Value::Object(out))
        }
        "devices" => {
            let devices = devices_of(o.get("devices").unwrap_or(&Value::Null), view);
            Some(json!({ "type": "devices", "devices": devices }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::people::PersonDevice;
    use crate::types::{Repo, Source, SourceState};

    fn rio() -> Team {
        Team {
            id: "t-rioriori".into(),
            name: "Rio".into(),
            folders: vec!["/srv/rio".into()],
            created: 1,
        }
    }

    fn lab() -> Team {
        Team {
            id: "t-lablabla".into(),
            name: "Lab".into(),
            folders: vec!["/srv/lab".into()],
            created: 1,
        }
    }

    fn bare() -> Team {
        Team {
            id: "t-barebare".into(),
            name: "Bare".into(),
            folders: vec![],
            created: 1,
        }
    }

    struct TestView {
        person: String,
        teams: Vec<String>,
        folders: Vec<String>,
    }

    impl ScopeView for TestView {
        fn person(&self) -> &str {
            &self.person
        }
        fn teams(&self) -> &[String] {
            &self.teams
        }
        fn folders(&self) -> &[String] {
            &self.folders
        }
        fn repo(&self, id: &str) -> bool {
            id == "app" || id == "site"
        }
        fn named(&self, name: &str) -> bool {
            name == "app" || name == "site"
        }
    }

    fn test_view() -> TestView {
        TestView {
            person: "p-averyave".into(),
            teams: vec![rio().id],
            folders: rio().folders,
        }
    }

    fn repo(id: &str, path: &str) -> Repo {
        Repo {
            id: id.into(),
            name: id.into(),
            path: path.into(),
            ..Default::default()
        }
    }

    fn sample_repos() -> Vec<Repo> {
        vec![
            repo("app", "/srv/rio/app"),
            repo("site", "/srv/rio/web/site"),
            repo("tool", "/srv/lab/tool"),
            repo("riot", "/srv/riot"),
        ]
    }

    /* ---------- who is scoped (scope.test.ts) ---------- */

    #[test]
    fn a_member_or_viewer_on_a_team_with_folders_is_held_to_them() {
        let teams = vec![rio(), lab(), bare()];
        assert_eq!(
            scope_of(&teams, Role::Member, &[rio().id]),
            Some(vec!["/srv/rio".into()])
        );
        assert_eq!(
            scope_of(&teams, Role::Viewer, &[rio().id, lab().id]),
            Some(vec!["/srv/rio".into(), "/srv/lab".into()])
        );
    }

    #[test]
    fn an_owner_and_an_admin_never_are_whatever_their_teams() {
        let teams = vec![rio(), lab(), bare()];
        assert_eq!(scope_of(&teams, Role::Owner, &[rio().id]), None);
        assert_eq!(scope_of(&teams, Role::Admin, &[rio().id]), None);
    }

    #[test]
    fn nor_is_a_member_on_no_team_or_on_teams_that_name_no_folder() {
        let teams = vec![rio(), lab(), bare()];
        assert_eq!(scope_of(&teams, Role::Member, &[]), None);
        assert_eq!(scope_of(&teams, Role::Viewer, &[bare().id]), None);
        assert_eq!(scope_of(&teams, Role::Member, &["t-nosuchte".into()]), None);
    }

    #[test]
    fn a_folder_holds_itself_and_below_never_a_sibling_that_starts_the_same() {
        let rio_folders = vec!["/srv/rio".into()];
        assert!(in_scope(&rio_folders, "/srv/rio"));
        assert!(in_scope(&rio_folders, "/srv/rio/app"));
        assert!(!in_scope(&rio_folders, "/srv/riot"));
        assert!(!in_scope(&rio_folders, "ssh://box/srv/rio/app"));
        assert!(!in_scope(&[], "/srv/rio"));
    }

    /* ---------- the routes a scoped caller reaches (scope.test.ts) ---------- */

    #[test]
    fn a_route_nobody_filed_is_closed() {
        for (m, p) in [
            ("GET", "/api/landing"),
            ("GET", "/api/notes"),
            ("GET", "/api/clips"),
            ("GET", "/api/kit"),
            ("GET", "/api/secrets"),
            ("GET", "/api/health"),
            ("GET", "/api/sources"),
            ("GET", "/api/work"),
            ("GET", "/api/sweep"),
            ("GET", "/api/browse"),
            ("POST", "/api/grep"),
            ("POST", "/api/coordinator/new"),
            ("POST", "/api/incubator"),
            ("POST", "/api/tailchan/send"),
            ("POST", "/api/people/add"),
            ("GET", "/library/manifest"),
            ("GET", "/api/library"),
            ("PUT", "/api/tree"),
        ] {
            assert_eq!(scope_rule(m, p), None, "{m} {p}");
        }
    }

    #[test]
    fn a_persons_quick_replies_are_their_own() {
        for m in ["GET", "PUT"] {
            assert_eq!(scope_rule(m, "/api/quick-replies"), Some(ScopeRule::Own));
        }
        assert_eq!(scope_rule("POST", "/api/quick-replies"), None);
    }

    #[test]
    fn the_boards_lists_are_filters_and_each_has_a_cut() {
        assert_eq!(scope_rule("POST", "/api/rescan"), Some(ScopeRule::Filter));
        for p in [
            "/api/tree",
            "/api/runs",
            "/api/flows",
            "/api/fleets",
            "/api/jobs",
            "/api/terms",
            "/api/terms/kept",
            "/api/tasks",
            "/api/trees",
            "/api/people",
            "/api/people/activity",
            "/api/devices",
            "/api/helpers",
            "/api/events",
        ] {
            assert_eq!(scope_rule("GET", p), Some(ScopeRule::Filter), "{p}");
            assert!(has_cut(p), "{p}");
        }
        for key in scoped_routes() {
            let (m, p) = key.split_once(' ').unwrap();
            if scope_rule(m, p) == Some(ScopeRule::Filter) {
                assert!(has_cut(p), "{key}");
            }
        }
    }

    #[test]
    fn a_head_is_its_get_and_a_trailing_slash_changes_nothing() {
        assert_eq!(scope_rule("HEAD", "/api/tree"), Some(ScopeRule::Filter));
        assert_eq!(scope_rule("GET", "/api/tree/"), Some(ScopeRule::Filter));
    }

    #[test]
    fn a_repos_reads_and_writes_name_it_in_the_query_and_only_filed_actions_pass() {
        let held = Some(query_rule(&["id"]));
        assert_eq!(scope_rule("GET", "/api/repos/diff"), held);
        assert_eq!(scope_rule("POST", "/api/repos/commit"), held);
        assert_eq!(scope_rule("POST", "/api/repos/diff"), None);
        assert_eq!(scope_rule("GET", "/api/repos/archive"), None);
        for a in [
            "archive",
            "movein",
            "elsewhere",
            "coordinate",
            "open",
            "openfile",
            "note",
            "launch",
            "install",
            "access",
            "understand",
        ] {
            assert_eq!(scope_rule("POST", &format!("/api/repos/{a}")), None, "{a}");
        }
    }

    #[test]
    fn a_run_read_by_its_id_carries_the_id_in_the_path() {
        assert_eq!(
            scope_rule("GET", "/api/runs/r123"),
            Some(ScopeRule::PathId { id: "r123".into() })
        );
        assert_eq!(
            scope_rule("GET", "/api/runs/r123/export"),
            Some(ScopeRule::PathId { id: "r123".into() })
        );
        assert_eq!(
            scope_rule("GET", "/api/runs/r123/replay"),
            Some(ScopeRule::PathId { id: "r123".into() })
        );
        assert_eq!(scope_rule("POST", "/api/runs/r123"), None);
        assert_eq!(scope_rule("GET", "/api/runs/r123/else"), None);
    }

    #[test]
    fn a_shells_socket_names_its_repo_and_a_shell_it_joins_only_when_canopy_knows_it() {
        assert_eq!(
            scope_rule("GET", "/api/term"),
            Some(ScopeRule::Ids {
                from: ScopeFrom::Query,
                keys: &["id"],
                maybe: &["term"],
                self_run: false,
                fresh: false,
            })
        );
        assert_eq!(
            scope_rule("GET", "/api/terms/agent"),
            Some(ScopeRule::Ids {
                from: ScopeFrom::Query,
                keys: &["term"],
                maybe: &[],
                self_run: false,
                fresh: true,
            })
        );
    }

    #[test]
    fn a_run_that_coordinates_others_is_refused_by_its_body() {
        assert!(
            scope_body_refusal("POST", "/api/repos/run", &json!({ "action": "coordinate" }))
                .unwrap()
                .contains("coordinator")
        );
        assert_eq!(
            scope_body_refusal("POST", "/api/repos/run", &json!({ "action": "fix" })),
            None
        );
        assert_eq!(
            scope_body_refusal(
                "POST",
                "/api/repos/flow",
                &json!({ "action": "coordinate" })
            ),
            None
        );
        assert_eq!(
            scope_body_refusal("POST", "/api/repos/run", &Value::Null),
            None
        );
    }

    #[test]
    fn a_runs_writes_name_the_run_in_the_body() {
        for p in [
            "/api/runs/answer",
            "/api/runs/stop",
            "/api/runs/name",
            "/api/runs/side",
            "/api/runs/model",
        ] {
            assert_eq!(scope_rule("POST", p), Some(body_rule(&["id"])), "{p}");
        }
    }

    #[test]
    fn a_runs_token_names_its_own_run_without_saying_it() {
        assert_eq!(
            scope_rule("POST", "/api/runs/say"),
            Some(ScopeRule::Ids {
                from: ScopeFrom::Body,
                keys: &["id"],
                maybe: &[],
                self_run: true,
                fresh: false,
            })
        );
        assert_eq!(
            scope_rule("POST", "/api/runs/child"),
            Some(ScopeRule::Ids {
                from: ScopeFrom::Body,
                keys: &["parent"],
                maybe: &["repo"],
                self_run: true,
                fresh: false,
            })
        );
    }

    /* ---------- cutting an answer (scope.test.ts) ---------- */

    #[test]
    fn a_scan_keeps_the_scopes_repos_and_the_sources_they_sit_in() {
        let view = test_view();
        let scan = ScanResult {
            root: "/srv".into(),
            scanned_at: 1,
            backend: json!({}),
            repos: sample_repos(),
            sources: vec![
                SourceState {
                    source: Source {
                        id: "launch".into(),
                        place: SourcePlace::Local {
                            path: "/srv".into(),
                        },
                        label: "srv".into(),
                        launch: true,
                    },
                    repos: 4,
                    scanned_at: 1,
                    error: None,
                },
                SourceState {
                    source: Source {
                        id: "web".into(),
                        place: SourcePlace::Local {
                            path: "/srv/rio/web".into(),
                        },
                        label: "web".into(),
                        launch: false,
                    },
                    repos: 1,
                    scanned_at: 1,
                    error: None,
                },
                SourceState {
                    source: Source {
                        id: "lab".into(),
                        place: SourcePlace::Local {
                            path: "/srv/lab".into(),
                        },
                        label: "lab".into(),
                        launch: false,
                    },
                    repos: 1,
                    scanned_at: 1,
                    error: None,
                },
                SourceState {
                    source: Source {
                        id: "box".into(),
                        place: SourcePlace::Ssh {
                            host: "box".into(),
                            path: "/srv/rio".into(),
                        },
                        label: "box".into(),
                        launch: false,
                    },
                    repos: 3,
                    scanned_at: 1,
                    error: None,
                },
            ],
        };
        let cut = cut_scan(&scan, &view);
        assert_eq!(
            cut.repos.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["app", "site"]
        );
        assert_eq!(
            cut.sources
                .iter()
                .map(|s| (s.source.id.as_str(), s.repos))
                .collect::<Vec<_>>(),
            [("launch", 2), ("web", 1)]
        );
    }

    #[test]
    fn a_list_keeps_the_records_that_name_a_repo_of_the_scope() {
        let view = test_view();
        let list = json!([
            { "id": "r1", "repoId": "app" },
            { "id": "r2", "repoId": "tool" },
            { "id": "k1", "repo": "site" },
            { "id": "x" },
            "junk",
            null
        ]);
        assert_eq!(
            scope_answer("/api/runs", &list, &view),
            json!([{ "id": "r1", "repoId": "app" }, { "id": "k1", "repo": "site" }])
        );
        assert_eq!(
            scope_answer("/api/flows", &json!({ "not": "a list" }), &view),
            json!([])
        );
        let fleets = json!([
            { "id": "f1", "repos": [{ "repoId": "app" }, { "repoId": "site" }] },
            { "id": "f2", "repos": [{ "repoId": "app" }, { "repoId": "tool" }] },
            { "id": "f3", "repos": [] }
        ]);
        assert_eq!(
            scope_answer("/api/fleets", &fleets, &view),
            json!([fleets[0]])
        );
        assert_eq!(
            scope_answer(
                "/api/jobs",
                &json!([{ "id": "j1", "repoId": "tool" }, { "id": "j2", "repoId": "site" }]),
                &view
            ),
            json!([{ "id": "j2", "repoId": "site" }])
        );
        assert_eq!(
            scope_answer(
                "/api/helpers",
                &json!([{ "name": "mac", "platform": "darwin", "openers": [] }]),
                &view
            ),
            json!([])
        );
        let rescan = scope_answer(
            "/api/rescan",
            &json!({ "root": "/srv", "repos": sample_repos(), "sources": [] }),
            &view,
        );
        assert_eq!(
            rescan["repos"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["app", "site"]
        );
        assert_eq!(
            scope_answer(
                "/api/terms/kept",
                &json!({ "keeping": true, "kept": [{ "id": "a", "repoId": "tool" }, { "id": "b", "repoId": "app" }] }),
                &view
            ),
            json!({ "keeping": true, "kept": [{ "id": "b", "repoId": "app" }] })
        );
        assert_eq!(
            scope_answer(
                "/api/trees",
                &json!({ "root": "/t", "ports": "", "repos": [{ "repoId": "tool", "trees": [] }, { "repoId": "site", "trees": [] }] }),
                &view
            ),
            json!({ "root": "/t", "ports": "", "repos": [{ "repoId": "site", "trees": [] }] })
        );
    }

    #[test]
    fn an_answer_of_the_wrong_shape_comes_back_empty_or_closed_never_whole() {
        let view = test_view();
        assert_eq!(
            scope_answer("/api/tree", &json!({ "repos": "all of them" }), &view),
            Value::Null
        );
        assert_eq!(
            scope_answer("/api/people", &json!("x"), &view),
            json!({ "people": [], "teams": [], "invites": [] })
        );
        assert_eq!(
            scope_answer("/api/people/activity", &json!([]), &view),
            json!({ "lines": [] })
        );
        assert_eq!(
            scope_answer("/api/landing", &json!({ "queue": [1] }), &view),
            Value::Null
        );
    }

    #[test]
    fn the_roster_keeps_everyones_name_and_only_the_scopes_places_and_teams() {
        let view = test_view();
        let info = PeopleInfo {
            people: vec![
                PersonHere {
                    person: Person {
                        id: "owner".into(),
                        name: "Eric".into(),
                        role: Role::Owner,
                        teams: vec![],
                        created: 0,
                        color: None,
                        off: false,
                    },
                    devices: vec![PersonDevice {
                        id: "d1".into(),
                        name: "Mac".into(),
                        platform: "mac".into(),
                    }],
                    at: vec!["tool".into(), "app".into()],
                    invited: 0,
                },
                PersonHere {
                    person: Person {
                        id: "p-averyave".into(),
                        name: "Avery".into(),
                        role: Role::Member,
                        teams: vec![rio().id],
                        created: 1,
                        color: None,
                        off: false,
                    },
                    devices: vec![],
                    at: vec!["site".into()],
                    invited: 1,
                },
                PersonHere {
                    person: Person {
                        id: "p-emmaemma".into(),
                        name: "Emma".into(),
                        role: Role::Member,
                        teams: vec![lab().id, rio().id],
                        created: 1,
                        color: None,
                        off: false,
                    },
                    devices: vec![],
                    at: vec!["tool".into()],
                    invited: 2,
                },
            ],
            teams: vec![rio(), lab()],
        };

        let cut = cut_people(&info, &view);
        assert_eq!(cut.teams, vec![rio()]);
        assert_eq!(
            cut.people
                .iter()
                .map(|p| (
                    p.person.name.as_str(),
                    p.at.clone(),
                    p.person.teams.clone(),
                    p.invited
                ))
                .collect::<Vec<_>>(),
            vec![
                ("Eric", vec!["app".into()], vec![], 0),
                ("Avery", vec!["site".into()], vec![rio().id], 1),
                ("Emma", vec![], vec![rio().id], 0),
            ]
        );
        let mut with_invites = serde_json::to_value(&info).unwrap();
        with_invites["invites"] = json!([{ "person": "p-emmaemma" }]);
        let mut expected = serde_json::to_value(&cut).unwrap();
        expected["invites"] = json!([]);
        assert_eq!(scope_answer("/api/people", &with_invites, &view), expected);
    }

    #[test]
    fn who_did_what_keeps_the_callers_own_lines_and_those_in_their_repos() {
        let view = test_view();
        let lines = vec![
            ActivityLine {
                at: 1,
                person: "owner".into(),
                kind: "page".into(),
                what: "pushed".into(),
                repo: Some("tool".into()),
                repo_id: None,
            },
            ActivityLine {
                at: 2,
                person: "owner".into(),
                kind: "page".into(),
                what: "pushed".into(),
                repo: Some("app".into()),
                repo_id: None,
            },
            ActivityLine {
                at: 3,
                person: "p-averyave".into(),
                kind: "cli".into(),
                what: "changed a setting".into(),
                repo: None,
                repo_id: None,
            },
            ActivityLine {
                at: 4,
                person: "owner".into(),
                kind: "page".into(),
                what: "added a person".into(),
                repo: None,
                repo_id: None,
            },
            ActivityLine {
                at: 5,
                person: "owner".into(),
                kind: "page".into(),
                what: "pushed".into(),
                repo: Some("app".into()),
                repo_id: Some("app-lab".into()),
            },
            ActivityLine {
                at: 6,
                person: "owner".into(),
                kind: "page".into(),
                what: "pushed".into(),
                repo: Some("app".into()),
                repo_id: Some("app".into()),
            },
        ];
        assert_eq!(
            cut_activity(&lines, &view)
                .iter()
                .map(|l| l.at)
                .collect::<Vec<_>>(),
            [2, 3, 6]
        );
        assert_eq!(
            scope_answer("/api/people/activity", &json!({ "lines": lines }), &view),
            json!({ "lines": [lines[1], lines[2], lines[5]] })
        );
    }

    /* ---------- cutting the event stream (scope.test.ts) ---------- */

    #[test]
    fn repo_run_flow_and_task_events_pass_only_for_a_repo_of_the_scope() {
        let view = test_view();
        let repos = sample_repos();
        assert!(scope_event(&json!({ "type": "repo", "repo": repos[0] }), &view).is_some());
        assert!(scope_event(&json!({ "type": "repo", "repo": repos[2] }), &view).is_none());
        assert!(
            scope_event(
                &json!({ "type": "run", "run": { "id": "r", "repoId": "site" } }),
                &view
            )
            .is_some()
        );
        assert!(
            scope_event(
                &json!({ "type": "run", "run": { "id": "r", "repoId": "tool" } }),
                &view
            )
            .is_none()
        );
        assert!(
            scope_event(
                &json!({ "type": "flow", "flow": { "id": "f", "repoId": "tool" } }),
                &view
            )
            .is_none()
        );
        assert!(
            scope_event(
                &json!({ "type": "tasks", "repoId": "tool", "tasks": [] }),
                &view
            )
            .is_none()
        );
        assert!(
            scope_event(
                &json!({ "type": "tasks", "repoId": "app", "tasks": [] }),
                &view
            )
            .is_some()
        );
        assert_eq!(
            scope_event(&json!({ "type": "run-gone", "id": "r" }), &view),
            Some(json!({ "type": "run-gone", "id": "r" }))
        );
        assert!(
            scope_event(
                &json!({ "type": "job", "job": { "id": "j", "repoId": "tool" } }),
                &view
            )
            .is_none()
        );
        assert!(
            scope_event(
                &json!({ "type": "job", "job": { "id": "j", "repoId": "app" } }),
                &view
            )
            .is_some()
        );
        assert!(
            scope_event(
                &json!({ "type": "fleet", "fleet": { "id": "f", "repos": [{ "repoId": "app" }, { "repoId": "tool" }] } }),
                &view
            )
            .is_none()
        );
        assert!(
            scope_event(
                &json!({ "type": "fleet", "fleet": { "id": "f", "repos": [{ "repoId": "app" }] } }),
                &view
            )
            .is_some()
        );
    }

    #[test]
    fn a_whole_list_event_is_cut_down() {
        let view = test_view();
        let repos = sample_repos();
        assert_eq!(
            scope_event(
                &json!({ "type": "terms", "terms": [{ "id": "a", "repoId": "tool" }, { "id": "b", "repoId": "app" }] }),
                &view
            ),
            Some(json!({ "type": "terms", "terms": [{ "id": "b", "repoId": "app" }] }))
        );
        assert_eq!(
            scope_event(
                &json!({ "type": "kept", "kept": [{ "id": "a", "repoId": "tool" }] }),
                &view
            ),
            Some(json!({ "type": "kept", "kept": [] }))
        );
        assert_eq!(
            scope_event(
                &json!({ "type": "trees", "trees": { "root": "/t", "ports": "", "repos": [{ "repoId": "tool" }, { "repoId": "app" }] } }),
                &view
            ),
            Some(
                json!({ "type": "trees", "trees": { "root": "/t", "ports": "", "repos": [{ "repoId": "app" }] } })
            )
        );
        assert_eq!(
            scope_event(
                &json!({ "type": "devices", "devices": [{ "id": "d1" }, { "id": "d2", "person": "p-averyave" }, { "id": "d3", "person": "p-emmaemma" }] }),
                &view
            ),
            Some(json!({ "type": "devices", "devices": [{ "id": "d2", "person": "p-averyave" }] }))
        );
        let scanned = scope_event(
            &json!({ "type": "scan", "result": { "root": "/srv", "repos": repos, "sources": [] } }),
            &view,
        )
        .unwrap();
        assert_eq!(
            scanned["result"]["repos"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["app", "site"]
        );
        let people = scope_event(
            &json!({ "type": "people", "people": [], "teams": [rio(), lab()] }),
            &view,
        )
        .unwrap();
        assert_eq!(people["teams"], json!([rio()]));
    }

    #[test]
    fn every_other_event_is_closed_to_a_scoped_stream() {
        let view = test_view();
        for ev_type in [
            "workspaces",
            "agents",
            "incubator",
            "advice",
            "landing",
            "worktrees",
            "prs",
            "scenarios",
            "work",
            "notes",
            "clips",
            "triggers",
            "auth",
            "stages",
            "builds",
            "launchers",
            "remembered",
            "helpers",
            "peers",
            "chan",
            "registry",
            "asks",
            "ranger",
            "sweep",
            "health",
            "capacity",
            "kit",
            "secrets",
            "awake",
            "pulse",
            "managers",
        ] {
            assert_eq!(
                scope_event(&json!({ "type": ev_type }), &view),
                None,
                "{ev_type}"
            );
        }
    }

    #[test]
    fn the_managers_frame_with_its_list_is_closed_to_a_scoped_stream() {
        let view = test_view();
        let frame = json!({
            "type": "managers",
            "managers": [{ "id": "m-aaaaaaaa", "name": "shop", "repos": ["rio/app"] }]
        });
        assert_eq!(scope_event(&frame, &view), None);
    }

    #[test]
    fn a_goals_status_digest_and_its_memory_lines_span_every_folder_so_stay_closed() {
        for key in [
            "GET /api/coordinator/status",
            "POST /api/coordinator/remember",
        ] {
            assert!(SCOPE_LANE_CLOSED.contains(&key), "{key}");
            let (m, p) = key.split_once(' ').unwrap();
            assert_eq!(scope_rule(m, p), None, "{key}");
        }
    }

    #[test]
    fn every_route_on_standing_managers_is_closed_to_a_scoped_person() {
        for (m, p) in [
            ("GET", "/api/managers"),
            ("POST", "/api/managers"),
            ("PATCH", "/api/managers"),
            ("DELETE", "/api/managers"),
            ("GET", "/api/managers/status"),
            ("GET", "/api/managers/memory"),
            ("PUT", "/api/managers/memory"),
            ("POST", "/api/managers/memory/undo"),
            ("POST", "/api/managers/memory/restore"),
            ("POST", "/api/managers/proposed"),
            ("HEAD", "/api/managers"),
            ("GET", "/api/managers/"),
        ] {
            assert_eq!(scope_rule(m, p), None, "{m} {p}");
        }
        assert!(scoped_routes().iter().all(|k| {
            !k.split(' ')
                .nth(1)
                .unwrap_or("")
                .starts_with("/api/managers")
        }));
    }
}
