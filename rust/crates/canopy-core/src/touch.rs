//! Who else is editing the same files (`src/core/touch.ts`). Only the
//! other side's name is here; the overlap scan stays in the TypeScript.

use crate::js::field;
use serde_json::Value;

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

    /// The relPath and toolTouch half of "a branch's sort and the
    /// checkout's status as sets; relPath and toolTouch".
    #[test]
    fn a_branchs_sort_and_the_checkouts_status_as_sets_rel_path_and_tool_touch() {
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
}
