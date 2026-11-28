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
}
