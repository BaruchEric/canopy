//! Who else is editing the same files (`src/core/touch.ts`): the touched
//! set of a run or a branch's sort, the overlap of two sets, and the other
//! side's name, and a tool step's written paths as the step carries them
//! (`rel_path`, `tool_touch`, which the claude fold reads). The landing
//! queue marks an entry with the first live run whose set overlaps its
//! sort (`enqueue` in landing.rs). The collision
//! pairs (`collide`) and their words stay in the TypeScript until the live
//! collisions are ported.

use crate::js::{field, str_at};
use crate::pathx::js_cmp;
use serde_json::Value;

/// `TOUCH_MAX`: past this many paths a set is full and matches nothing.
pub const TOUCH_MAX: usize = 500;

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
