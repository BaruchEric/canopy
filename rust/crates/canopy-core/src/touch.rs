//! Who else is editing the same files (`src/core/touch.ts`): the touched
//! set of a run or a branch's sort, the overlap of two sets, and the other
//! side's name, and a tool step's written paths as the step carries them
//! (`rel_path`, `tool_touch`, which the claude fold reads). The landing
//! queue marks an entry with the first live run whose set overlaps its
//! sort (`enqueue` in landing.rs). The live collisions (canopy-server's
//! `collisions.rs`) fold a run's set against the others' (`collide`) and
//! word each pair (`collision_line`, `collision_notice`, `collision_say`).
//! A collision is the JSON the TypeScript's `Collision` is, keys in its
//! order: `{id, repoId, run, name, with, paths, at}`.

use crate::js::{field, str_at};
use crate::pathx::js_cmp;
use serde_json::Value;

/// `TOUCH_MAX`: past this many paths a set is full and matches nothing.
pub const TOUCH_MAX: usize = 500;
/// `COLLISION_RESAY`: a pair is said again after this many more paths.
pub const COLLISION_RESAY: usize = 5;
/// `PATHS_SHOWN`: how many paths a line names before "and n more".
pub const PATHS_SHOWN: usize = 5;

/// `Touched`: one run's (or one branch's) paths and folders, in the order
/// first seen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Touched {
    pub run: String,
    /// the words chips and notes name the run by (`touchName`)
    pub name: String,
    /// the branch's id for a branch run
    pub origin: Option<String>,
    /// the run's best-of-N group
    pub group: Option<String>,
    pub paths: Vec<String>,
    /// folders a command moved or removed whole
    pub dirs: Vec<String>,
    pub unknown: bool,
}

/// `addPath()`: a path, or a folder when it ends in `/` or `folder` says so.
fn add_path(t: &mut Touched, path: &str, folder: bool) {
    let is_folder = folder || path.ends_with('/');
    let value = if is_folder && path.ends_with('/') {
        &path[..path.len() - 1]
    } else {
        path
    };
    if value.is_empty() {
        return;
    }
    let full = t.paths.len() + t.dirs.len() >= TOUCH_MAX;
    let target = if is_folder { &mut t.dirs } else { &mut t.paths };
    if target.iter().any(|p| p == value) || full {
        return;
    }
    target.push(value.to_string());
}

/// `addStep()`: a tool step's paths, nothing past `TOUCH_MAX`.
pub fn add_step(t: &mut Touched, step: &Value) {
    if str_at(step, "kind") != Some("tool") {
        return;
    }
    let Some(tool) = step.get("tool").filter(|x| x.is_object()) else {
        return;
    };
    if crate::js::truthy_at(tool, "touchesUnknown") {
        t.unknown = true;
    }
    for p in crate::js::list_at(tool, "paths") {
        if let Some(p) = p.as_str() {
            add_path(t, p, false);
        }
    }
}

/// `touchName()`: a run's branch, else its verb with its name, else
/// "<verb> run <id>".
pub fn touch_name(run: &Value) -> String {
    if let Some(name) = run.get("branch").and_then(|b| b.get("name")) {
        return crate::js::template(Some(name));
    }
    if crate::js::truthy_at(run, "name") {
        return format!("{} \"{}\"", field(run, "verb"), field(run, "name"));
    }
    format!("{} run {}", field(run, "verb"), field(run, "id"))
}

/// `touchedOf()`: the set from every step of a run so far.
pub fn touched_of(run: &Value, group: Option<&str>) -> Touched {
    let mut t = Touched {
        run: field(run, "id"),
        name: touch_name(run),
        origin: run
            .get("branch")
            .and_then(|b| b.get("origin"))
            .map(|o| crate::js::template(Some(o))),
        group: group.map(str::to_string),
        ..Touched::default()
    };
    for step in crate::js::list_at(run, "steps") {
        add_step(&mut t, step);
    }
    t
}

/// `fromFiles()`: a queued or ready branch's set from its sort, each file's
/// `path` and `from`.
pub fn from_files(
    run: &str,
    origin: &str,
    name: &str,
    files: &[Value],
    group: Option<&str>,
) -> Touched {
    let mut t = Touched {
        run: run.into(),
        name: name.into(),
        origin: Some(origin.into()),
        group: group.map(str::to_string),
        ..Touched::default()
    };
    for f in files {
        if let Some(p) = str_at(f, "path") {
            add_path(&mut t, p, false);
        }
        if let Some(from) = str_at(f, "from").filter(|x| !x.is_empty()) {
            add_path(&mut t, from, false);
        }
    }
    t
}

/// `fromStatus()`: the main checkout's set from its status's files.
pub fn from_status(files: &[Value]) -> Touched {
    let mut t = Touched {
        run: "checkout".into(),
        name: "your uncommitted changes".into(),
        ..Touched::default()
    };
    for f in files {
        if let Some(p) = str_at(f, "path") {
            add_path(&mut t, p, false);
        }
    }
    t
}

/// `touchedWords()`: "n files", or "500 files and more" once full.
pub fn touched_words(t: &Touched) -> String {
    let count = t.paths.len() + t.dirs.len();
    let words = if count >= TOUCH_MAX {
        "500 files and more".to_string()
    } else {
        format!("{count} {}", if count == 1 { "file" } else { "files" })
    };
    if t.unknown {
        format!("{words} and ran commands canopy could not read")
    } else {
        words
    }
}

fn outside(path: &str) -> bool {
    path.starts_with('/') || path.starts_with('~')
}

fn inside_directory(path: &str, dir: &str) -> bool {
    path == dir || path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

/// `overlap()`: the paths both hold, plus any path of one under a folder
/// of the other, sorted. Nothing for the same run, origin or group, a full
/// set on either side, or outside paths.
pub fn overlap(a: &Touched, b: &Touched) -> Vec<String> {
    if a.run == b.run
        || (a.origin.is_some() && a.origin == b.origin)
        || (a.group.is_some() && a.group == b.group)
    {
        return vec![];
    }
    if a.paths.len() + a.dirs.len() >= TOUCH_MAX || b.paths.len() + b.dirs.len() >= TOUCH_MAX {
        return vec![];
    }
    let mut matches: Vec<String> = vec![];
    let mut add = |p: String| {
        if !matches.contains(&p) {
            matches.push(p);
        }
    };
    let under = |path: &str, dirs: &[String]| {
        dirs.iter()
            .any(|d| !outside(d) && inside_directory(path, d))
    };
    for path in &a.paths {
        if outside(path) {
            continue;
        }
        if b.paths.contains(path) || under(path, &b.dirs) {
            add(path.clone());
        }
    }
    for path in &b.paths {
        if outside(path) {
            continue;
        }
        if under(path, &a.dirs) {
            add(path.clone());
        }
    }
    for left in &a.dirs {
        if outside(left) {
            continue;
        }
        for right in &b.dirs {
            if outside(right) {
                continue;
            }
            if inside_directory(left, right) {
                add(format!("{left}/"));
            } else if inside_directory(right, left) {
                add(format!("{right}/"));
            }
        }
    }
    matches.sort_by(|x, y| js_cmp(x, y));
    matches
}

/// `withName()`: the run's name, the branch's, or "your uncommitted
/// changes".
pub fn with_name(w: &Value) -> String {
    match w.get("kind").and_then(Value::as_str) {
        Some("checkout") => "your uncommitted changes".into(),
        Some("branch") => field(w, "branch"),
        _ => field(w, "name"),
    }
}

/// `Side`: one side a run is compared with: its set, and the collision's
/// `with` for it.
#[derive(Debug, Clone)]
pub struct Side {
    pub touched: Touched,
    pub with: Value,
}

/// `pairId()`: the pair's id, the same from either side: the two run ids
/// sorted, `<run>+branch:<origin>`, `<run>+checkout`.
pub fn pair_id(run: &str, w: &Value) -> String {
    match w.get("kind").and_then(Value::as_str) {
        Some("checkout") => format!("{run}+checkout"),
        Some("branch") => format!("{run}+branch:{}", field(w, "origin")),
        _ => {
            let mut two = [run.to_string(), field(w, "run")];
            two.sort_by(|a, b| js_cmp(a, b));
            two.join("+")
        }
    }
}

/// `flipped()`: the same collision from the other run's view (a run's
/// only; `verb` is that run's).
pub fn flipped(c: &Value, verb: &str) -> Value {
    let w = c.get("with").cloned().unwrap_or(Value::Null);
    if w.get("kind").and_then(Value::as_str) != Some("run") {
        return c.clone();
    }
    let mut out = c.as_object().cloned().unwrap_or_default();
    out.insert("run".into(), w.get("run").cloned().unwrap_or(Value::Null));
    out.insert("name".into(), w.get("name").cloned().unwrap_or(Value::Null));
    let mut with = serde_json::Map::new();
    with.insert("kind".into(), Value::from("run"));
    with.insert("run".into(), c.get("run").cloned().unwrap_or(Value::Null));
    with.insert("verb".into(), Value::from(verb));
    with.insert("name".into(), c.get("name").cloned().unwrap_or(Value::Null));
    if crate::js::truthy_at(&w, "shared") {
        with.insert("shared".into(), Value::Bool(true));
    }
    out.insert("with".into(), Value::Object(with));
    Value::Object(out)
}

/// What `collide` folds out: the live list, the pairs new to it, and the
/// pairs grown enough to be said again.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Collided {
    pub live: Vec<Value>,
    pub fresh: Vec<Value>,
    pub grown: Vec<Value>,
}

/// `collide()`: `me` folded against each side into the live list, each
/// pair kept in its first orientation and said again only after
/// `COLLISION_RESAY` more paths than were said.
pub fn collide(
    live: &[Value],
    me: &Touched,
    sides: &[Side],
    repo_id: &str,
    now: f64,
    said_at: &std::collections::HashMap<String, usize>,
) -> Collided {
    let involves_me = |c: &Value| {
        str_at(c, "run") == Some(me.run.as_str())
            || (c
                .get("with")
                .and_then(|w| w.get("kind"))
                .and_then(Value::as_str)
                == Some("run")
                && c.get("with").and_then(|w| str_at(w, "run")) == Some(me.run.as_str()))
    };
    let mut out = Collided {
        live: live.iter().filter(|c| !involves_me(c)).cloned().collect(),
        ..Collided::default()
    };
    let mut seen: Vec<String> = vec![];
    for side in sides {
        let paths = overlap(me, &side.touched);
        if paths.is_empty() {
            continue;
        }
        let id = pair_id(&me.run, &side.with);
        if seen.contains(&id) {
            continue;
        }
        seen.push(id.clone());
        let previous = live.iter().find(|c| str_at(c, "id") == Some(id.as_str()));
        let collision = match previous {
            Some(p) => {
                let mut m = p.as_object().cloned().unwrap_or_default();
                m.insert("paths".into(), serde_json::json!(paths));
                Value::Object(m)
            }
            None => serde_json::json!({
                "id": id, "repoId": repo_id, "run": me.run, "name": me.name,
                "with": side.with, "paths": paths, "at": crate::js::num(now),
            }),
        };
        out.live.push(collision.clone());
        if previous.is_none() {
            out.fresh.push(collision);
        } else if let Some(said) = said_at.get(&id)
            && paths.len() >= said + COLLISION_RESAY
        {
            out.grown.push(collision);
        }
    }
    out
}

fn paths_of(c: &Value) -> Vec<String> {
    crate::js::list_at(c, "paths")
        .iter()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect()
}

/// `pathList()`: the first `PATHS_SHOWN` paths, "and n more" after.
pub fn path_list(paths: &[String]) -> String {
    let shown = paths
        .iter()
        .take(PATHS_SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if paths.len() > PATHS_SHOWN {
        format!("{shown} and {} more", paths.len() - PATHS_SHOWN)
    } else {
        shown
    }
}

/// `noteLine()`: "also being edited by <verb> run <id>: <paths>".
pub fn note_line(verb: &str, run: &str, paths: &[String]) -> String {
    format!(
        "also being edited by {verb} run {run}: {}",
        path_list(paths)
    )
}

/// `collisionLine()`: the note on the touching run's timeline.
pub fn collision_line(c: &Value) -> String {
    let w = c.get("with").cloned().unwrap_or(Value::Null);
    let paths = paths_of(c);
    match w.get("kind").and_then(Value::as_str) {
        Some("run") if crate::js::truthy_at(&w, "shared") => format!(
            "also being edited in this checkout by {}: {}",
            field(&w, "name"),
            path_list(&paths)
        ),
        Some("run") => note_line(&field(&w, "verb"), &field(&w, "run"), &paths),
        Some("branch") => format!(
            "also in queued branch {}: {}",
            field(&w, "branch"),
            path_list(&paths)
        ),
        _ => format!(
            "also changed in the main checkout, uncommitted: {}",
            path_list(&paths)
        ),
    }
}

/// `collisionNotice()`: the inbox's line.
pub fn collision_notice(c: &Value) -> String {
    let w = c.get("with").cloned().unwrap_or(Value::Null);
    let paths = paths_of(c);
    if w.get("kind").and_then(Value::as_str) == Some("checkout") {
        return format!(
            "your uncommitted changes to {} overlap {}; the landing will wait for them",
            path_list(&paths),
            field(c, "name")
        );
    }
    format!(
        "{} and {} both edit {}",
        field(c, "name"),
        with_name(&w),
        path_list(&paths)
    )
}

/// `collisionSay()`: what an idle chat is told; `when` is "3m ago".
pub fn collision_say(c: &Value, when: &str) -> String {
    let w = c.get("with").cloned().unwrap_or(Value::Null);
    let paths = paths_of(c).join(", ");
    match w.get("kind").and_then(Value::as_str) {
        Some("checkout") => format!(
            "canopy: the main checkout has uncommitted changes to these files: <<< {paths} >>>. Carry on; the landing waits for them."
        ),
        Some("run") if crate::js::truthy_at(&w, "shared") => format!(
            "canopy: another run in this checkout ({}, started {when}) has edited these files: <<< {paths} >>>. Read a file again before you change it, and leave the other run's changes in place.",
            field(&w, "name")
        ),
        kind => {
            let other = if kind == Some("branch") {
                format!("a queued branch ({})", field(&w, "branch"))
            } else {
                format!("another run ({}, started {when})", field(&w, "verb"))
            };
            format!(
                "canopy: {other} has edited these files since you started: <<< {paths} >>>. Carry on; the queue rebases when you land."
            )
        }
    }
}

/// `childrenSay()`: what a coordinator is told about two of its children.
pub fn children_say(a: &str, b: &str, paths: &[String]) -> String {
    format!(
        "canopy: two of your runs ({a} and {b}) edit the same files: <<< {} >>>. Carry on or re-plan; nothing is held.",
        paths.join(", ")
    )
}

/// `normalizeAbsolute`: `.` and `..` folded out of an absolute path.
pub fn normalize_absolute(path: &str) -> String {
    let mut parts: Vec<&str> = vec![];
    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    format!("/{}", parts.join("/"))
}

/// `relPath()`: `p` from `root`, the path under it, else `p` as given.
pub fn rel_path(p: &str, root: &str) -> String {
    if !p.starts_with('/') {
        return p.to_string();
    }
    let abs = normalize_absolute(p);
    let base = normalize_absolute(root);
    if abs == base {
        return ".".into();
    }
    let prefix = if base == "/" {
        "/".to_string()
    } else {
        format!("{base}/")
    };
    match abs.strip_prefix(&prefix) {
        Some(rest) => rest.to_string(),
        None => p.to_string(),
    }
}

/// `toolTouch()`: a Bash line's written paths as a step carries them, the
/// folders with a trailing `/`: (`paths`, `touchesUnknown`).
pub fn tool_touch(w: &crate::explain::WrittenPaths) -> (Option<Vec<String>>, bool) {
    let mut paths = w.paths.clone();
    paths.extend(w.dirs.iter().map(|d| {
        if d.ends_with('/') {
            d.clone()
        } else {
            format!("{d}/")
        }
    }));
    ((!paths.is_empty()).then_some(paths), w.unknown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(id: &str, paths: Option<&[&str]>, unknown: bool) -> Value {
        let mut t = json!({ "name": "Edit", "title": "edit", "status": "ok" });
        if let Some(p) = paths {
            t["paths"] = json!(p);
        }
        if unknown {
            t["touchesUnknown"] = json!(true);
        }
        json!({ "id": id, "at": 1, "kind": "tool", "tool": t })
    }

    fn run(id: &str, steps: Vec<Value>) -> Value {
        json!({ "id": id, "verb": "Plan, then build", "steps": steps, "branch": { "name": format!("run/x-{id}"), "target": "main", "base": "b0", "dir": format!("/w/{id}"), "state": "working", "origin": id } })
    }

    fn edits(id: &str, paths: &[&str]) -> Touched {
        touched_of(&run(id, vec![tool("1", Some(paths), false)]), None)
    }

    #[test]
    fn touched_of_folds_tool_steps_files_folders_unknown_lines_an_outside_path_kept_and_never_matched()
     {
        let t = touched_of(
            &run(
                "a",
                vec![
                    tool("1", Some(&["src/a.ts"]), false),
                    json!({ "id": "2", "at": 1, "kind": "text", "text": "hi" }),
                    tool("3", Some(&["docs/x.md", "src/old/", "/etc/hosts"]), false),
                    tool("4", None, true),
                    tool("5", None, false),
                ],
            ),
            None,
        );
        assert_eq!(
            (
                t.run.as_str(),
                t.name.as_str(),
                t.origin.as_deref(),
                t.group.as_deref(),
                t.unknown
            ),
            ("a", "run/x-a", Some("a"), None, true)
        );
        assert_eq!(t.paths, ["src/a.ts", "docs/x.md", "/etc/hosts"]);
        assert_eq!(t.dirs, ["src/old"]);
        assert_eq!(
            touched_words(&t),
            "4 files and ran commands canopy could not read"
        );
        assert!(overlap(&t, &edits("b", &["/etc/hosts"])).is_empty());
        let mut k = run("k", vec![]);
        k.as_object_mut().unwrap().shift_remove("branch");
        assert_eq!(touched_of(&k, None).name, "Plan, then build run k");
        assert_eq!(
            touch_name(&json!({ "id": "k", "verb": "chat", "name": "peer sync" })),
            "chat \"peer sync\""
        );
        assert_eq!(
            touch_name(
                &json!({ "id": "k", "verb": "propose", "name": "peer sync", "branch": { "name": "run/x-k", "origin": "k" } })
            ),
            "run/x-k"
        );
        assert_eq!(
            touched_of(&run("g", vec![]), Some("g-1")).group.as_deref(),
            Some("g-1")
        );
        let mut c = edits("c", &["x.ts"]);
        add_step(&mut c, &tool("2", Some(&["y.ts"]), false));
        assert_eq!(c.paths, ["x.ts", "y.ts"]);
    }

    #[test]
    fn touch_max_past_500_distinct_paths_the_set_is_full_says_so_and_matches_nothing() {
        let names: Vec<String> = (0..600).map(|i| format!("f{i}.ts")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let t = edits("a", &refs);
        assert_eq!(t.paths.len(), TOUCH_MAX);
        assert_eq!(touched_words(&t), "500 files and more");
        assert_eq!(touched_words(&edits("b", &["x"])), "1 file");
        assert!(overlap(&t, &edits("b", &["f1.ts"])).is_empty());
    }

    #[test]
    fn overlap_shared_paths_a_path_under_the_others_folder_a_folder_under_a_folder_sorted_either_way_round()
     {
        let a = edits("a", &["src/a.ts", "src/b.ts", "docs/old/x.md", "lib/"]);
        let b = edits("b", &["src/b.ts", "src/c.ts", "docs/old/", "lib/util/"]);
        assert_eq!(overlap(&a, &b), ["docs/old/x.md", "lib/util/", "src/b.ts"]);
        assert_eq!(overlap(&b, &a), overlap(&a, &b));
        assert!(overlap(&a, &edits("c", &["q.ts"])).is_empty());
    }

    #[test]
    fn home_shorthand_is_outside_and_never_overlaps_for_files_or_folders() {
        assert!(overlap(&edits("a", &["~/shared.ts"]), &edits("b", &["~/shared.ts"])).is_empty());
        assert!(
            overlap(
                &edits("a", &["~alice/shared.ts"]),
                &edits("b", &["~alice/shared.ts"])
            )
            .is_empty()
        );
        assert!(
            overlap(
                &edits("a", &["~/shared/"]),
                &edits("b", &["~/shared/file.ts"])
            )
            .is_empty()
        );
        assert!(
            overlap(
                &edits("a", &["~alice/shared/"]),
                &edits("b", &["~alice/shared/file.ts"])
            )
            .is_empty()
        );
    }

    #[test]
    fn the_same_run_origin_or_group_never_overlaps() {
        let a = edits("a", &["x.ts"]);
        let mut fix = run("f1", vec![tool("1", Some(&["x.ts"]), false)]);
        fix["branch"]["origin"] = json!("a");
        assert!(overlap(&a, &touched_of(&fix, None)).is_empty());
        assert!(overlap(&a, &a).is_empty());
        let g = |id: &str, group: &str| {
            touched_of(
                &run(id, vec![tool("1", Some(&["x.ts"]), false)]),
                Some(group),
            )
        };
        assert!(overlap(&g("g1", "g-1"), &g("g2", "g-1")).is_empty());
        assert_eq!(overlap(&g("g1", "g-1"), &g("g3", "g-2")), ["x.ts"]);
    }

    #[test]
    fn a_branchs_sort_and_the_checkouts_status_as_sets_rel_path_and_tool_touch() {
        let q = from_files(
            "r-q",
            "q",
            "run/x-q",
            &[
                json!({ "path": "b.ts", "from": "a.ts" }),
                json!({ "path": "c.ts" }),
            ],
            None,
        );
        assert_eq!(
            (q.run.as_str(), q.origin.as_deref(), q.name.as_str()),
            ("r-q", Some("q"), "run/x-q")
        );
        assert_eq!(q.paths, ["b.ts", "a.ts", "c.ts"]);
        // relPath and toolTouch
        assert_eq!(
            [
                rel_path("/r/src/a.ts", "/r"),
                rel_path("/etc/hosts", "/r"),
                rel_path("/r", "/r")
            ],
            ["src/a.ts", "/etc/hosts", "."]
        );
        assert_eq!(rel_path("rel/x", "/r"), "rel/x");
        assert_eq!(rel_path("/r/a/../b", "/r/"), "b");
        assert_eq!(rel_path("/x", "/"), "x");
        let w = |paths: &[&str], dirs: &[&str], unknown: bool| crate::explain::WrittenPaths {
            paths: paths.iter().map(|s| s.to_string()).collect(),
            dirs: dirs.iter().map(|s| s.to_string()).collect(),
            unknown,
        };
        assert_eq!(
            tool_touch(&w(&["x.ts"], &["src/a"], false)),
            (Some(vec!["x.ts".to_string(), "src/a/".to_string()]), false)
        );
        assert_eq!(tool_touch(&w(&[], &[], true)), (None, true));
        assert_eq!(tool_touch(&w(&[], &[], false)), (None, false));
    }

    #[test]
    fn the_checkouts_status_as_a_set() {
        let k = from_status(&[json!({ "path": "x.ts" })]);
        assert_eq!(
            (k.run.as_str(), k.name.as_str()),
            ("checkout", "your uncommitted changes")
        );
        assert_eq!(k.paths, ["x.ts"]);
    }

    fn side(t: Touched) -> Side {
        let with =
            json!({ "kind": "run", "run": t.run, "verb": "Plan, then build", "name": t.name });
        Side { touched: t, with }
    }

    #[test]
    fn one_collision_per_pair_kept_from_either_side_grown_said_again_after_collision_resay_more_paths_gone_with_its_overlap()
     {
        let none = std::collections::HashMap::new();
        let me = edits("a", &["x.ts", "y.ts"]);
        let first = collide(
            &[],
            &me,
            &[side(edits("b", &["x.ts"]))],
            "canopy",
            5.0,
            &none,
        );
        assert_eq!(
            first.fresh,
            vec![
                json!({ "id": "a+b", "repoId": "canopy", "run": "a", "name": "run/x-a", "with": { "kind": "run", "run": "b", "verb": "Plan, then build", "name": "run/x-b" }, "paths": ["x.ts"], "at": 5 })
            ]
        );
        assert_eq!(first.live, first.fresh);
        assert!(first.grown.is_empty());
        let said: std::collections::HashMap<String, usize> = [("a+b".to_string(), 1)].into();
        let second = collide(
            &first.live,
            &me,
            &[side(edits("b", &["x.ts", "y.ts", "z.ts"]))],
            "canopy",
            6.0,
            &said,
        );
        assert!(second.fresh.is_empty() && second.grown.is_empty());
        assert_eq!(second.live[0]["paths"], json!(["x.ts", "y.ts"]));
        assert_eq!(second.live[0]["at"], json!(5));
        assert_eq!(second.live[0]["run"], json!("a"));
        let six = ["x.ts", "y.ts", "p1", "p2", "p3", "p4"];
        let third = collide(
            &second.live,
            &edits("a", &six),
            &[side(edits("b", &six))],
            "canopy",
            7.0,
            &said,
        );
        assert_eq!(third.grown.len(), 1);
        assert_eq!(third.grown[0]["paths"].as_array().unwrap().len(), 6);
        assert!(
            collide(
                &third.live,
                &me,
                &[side(edits("b", &["q.ts"]))],
                "canopy",
                8.0,
                &said
            )
            .live
            .is_empty()
        );
        let from_b = collide(
            &first.live,
            &edits("b", &["x.ts", "y.ts"]),
            &[side(me.clone())],
            "canopy",
            9.0,
            &said,
        );
        assert!(from_b.fresh.is_empty());
        assert_eq!(from_b.live[0]["run"], json!("a"));
        assert_eq!(from_b.live[0]["paths"], json!(["x.ts", "y.ts"]));
        assert_eq!(pair_id("b", &json!({ "kind": "run", "run": "a" })), "a+b");
        assert_eq!(
            pair_id("a", &json!({ "kind": "branch", "origin": "q" })),
            "a+branch:q"
        );
        assert_eq!(pair_id("a", &json!({ "kind": "checkout" })), "a+checkout");
    }

    #[test]
    fn a_pair_not_involving_me_is_left_alone() {
        let other = json!({ "id": "c+d", "repoId": "canopy", "run": "c", "name": "run/x-c", "with": { "kind": "checkout" }, "paths": ["z.ts"], "at": 1 });
        let out = collide(
            std::slice::from_ref(&other),
            &edits("a", &["x.ts"]),
            &[],
            "canopy",
            2.0,
            &std::collections::HashMap::new(),
        );
        assert_eq!(out.live, vec![other]);
    }

    #[test]
    fn the_words() {
        let c = json!({ "id": "a+b", "repoId": "canopy", "run": "a", "name": "run/x-a", "with": { "kind": "run", "run": "b", "verb": "Plan, then build", "name": "run/x-b" }, "paths": ["a.ts", "b.ts", "c.ts", "d.ts", "e.ts", "f.ts", "g.ts"], "at": 1 });
        assert_eq!(
            path_list(&paths_of(&c)),
            "a.ts, b.ts, c.ts, d.ts, e.ts and 2 more"
        );
        assert_eq!(path_list(&["a.ts".to_string()]), "a.ts");
        assert_eq!(
            note_line("Ask", "1a2b3c4d", &["x.ts".to_string()]),
            "also being edited by Ask run 1a2b3c4d: x.ts"
        );
        assert_eq!(
            collision_line(&c),
            "also being edited by Plan, then build run b: a.ts, b.ts, c.ts, d.ts, e.ts and 2 more"
        );
        assert_eq!(
            collision_notice(&c),
            "run/x-a and run/x-b both edit a.ts, b.ts, c.ts, d.ts, e.ts and 2 more"
        );
        assert_eq!(
            collision_say(&c, "3m ago"),
            "canopy: another run (Plan, then build, started 3m ago) has edited these files since you started: <<< a.ts, b.ts, c.ts, d.ts, e.ts, f.ts, g.ts >>>. Carry on; the queue rebases when you land."
        );
        let f = flipped(&c, "Ask");
        assert_eq!(f["id"], json!("a+b"));
        assert_eq!(f["run"], json!("b"));
        assert_eq!(f["name"], json!("run/x-b"));
        assert_eq!(
            f["with"],
            json!({ "kind": "run", "run": "a", "verb": "Ask", "name": "run/x-a" })
        );
        assert_eq!(f["paths"], c["paths"]);
        let mut s = c.clone();
        s["name"] = json!("chat \"peer sync\"");
        s["with"] = json!({ "kind": "run", "run": "b", "verb": "ask", "name": "ask \"slow build\"", "shared": true });
        s["paths"] = json!(["a.ts"]);
        assert_eq!(
            collision_line(&s),
            "also being edited in this checkout by ask \"slow build\": a.ts"
        );
        assert_eq!(
            collision_say(&s, "3m"),
            "canopy: another run in this checkout (ask \"slow build\", started 3m) has edited these files: <<< a.ts >>>. Read a file again before you change it, and leave the other run's changes in place."
        );
        assert_eq!(
            collision_notice(&s),
            "chat \"peer sync\" and ask \"slow build\" both edit a.ts"
        );
        assert_eq!(
            flipped(&s, "chat")["with"],
            json!({ "kind": "run", "run": "a", "verb": "chat", "name": "chat \"peer sync\"", "shared": true })
        );
        let mut q = c.clone();
        q["with"] = json!({ "kind": "branch", "origin": "q", "branch": "run/x-q" });
        q["paths"] = json!(["a.ts"]);
        assert_eq!(collision_line(&q), "also in queued branch run/x-q: a.ts");
        assert_eq!(collision_notice(&q), "run/x-a and run/x-q both edit a.ts");
        assert_eq!(
            collision_say(&q, ""),
            "canopy: a queued branch (run/x-q) has edited these files since you started: <<< a.ts >>>. Carry on; the queue rebases when you land."
        );
        let mut k = c.clone();
        k["with"] = json!({ "kind": "checkout" });
        k["paths"] = json!(["a.ts"]);
        assert_eq!(
            collision_line(&k),
            "also changed in the main checkout, uncommitted: a.ts"
        );
        assert_eq!(
            collision_notice(&k),
            "your uncommitted changes to a.ts overlap run/x-a; the landing will wait for them"
        );
        assert_eq!(
            collision_say(&k, ""),
            "canopy: the main checkout has uncommitted changes to these files: <<< a.ts >>>. Carry on; the landing waits for them."
        );
        assert_eq!(
            children_say("run/x-a", "run/x-b", &["a.ts".to_string()]),
            "canopy: two of your runs (run/x-a and run/x-b) edit the same files: <<< a.ts >>>. Carry on or re-plan; nothing is held."
        );
        assert_eq!(COLLISION_RESAY, 5);
    }

    #[test]
    fn the_other_side_by_name() {
        assert_eq!(
            with_name(&json!({"kind": "checkout"})),
            "your uncommitted changes"
        );
        assert_eq!(
            with_name(&json!({"kind": "branch", "branch": "run/x"})),
            "run/x"
        );
        assert_eq!(with_name(&json!({"kind": "run", "name": "fox"})), "fox");
    }
}
