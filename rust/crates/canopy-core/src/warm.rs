//! The warm worktree pool (`src/core/warm.ts`), the parts canopy-server's
//! `GET /api/worktrees` reads: a slot's name (`isWarmName`), the record's
//! file (`WARM_RECORD`) and whether a record holds anything, this machine's
//! count for a repo (`warmFor` and `normalizeWarm` in core/store.ts), and
//! the free bytes on the root's volume (`freeBytes` in server/warm.ts), and
//! the health check's reading of a listing (`worktreesProbe`). The refill,
//! the take and staleness are not ported yet.

use serde_json::Value;

/// `WARM_MAX`: the most prepared worktrees a repo keeps.
pub const WARM_MAX: f64 = 2.0;
/// `WARM_RECORD`: the record's name in a repo's folder under the root.
pub const WARM_RECORD: &str = "warm.json";

/// `isWarmName()`: `warm-1`, `warm-2`, ...; never `warm-0`.
pub fn is_warm_name(name: &str) -> bool {
    name.strip_prefix("warm-").is_some_and(|n| {
        n.bytes().next().is_some_and(|b| (b'1'..=b'9').contains(&b))
            && n.bytes().all(|b| b.is_ascii_digit())
    })
}

/// `warmFor(cfg, path)`: the count this machine keeps for a repo, as
/// `normalizeWarm` keeps the config's `warm` (a whole number from 1 to
/// `WARM_MAX` under a path that is not empty); 0 for any other.
pub fn warm_for(raw: &Value, path: &str) -> f64 {
    if path.is_empty() {
        return 0.0;
    }
    raw.get("warm")
        .and_then(Value::as_object)
        .and_then(|w| w.get(path))
        .and_then(Value::as_f64)
        .filter(|n| n.fract() == 0.0 && (1.0..=WARM_MAX).contains(n))
        .unwrap_or(0.0)
}

/// Whether a record's text gives no trees and no fails for certain:
/// `parseWarmRecord` reads anything that is not JSON, not an object, or
/// without both lists as the empty record, and so is one whose lists are
/// both empty. A record with entries may hold some, so it is not this.
pub fn holds_nothing(text: &str) -> bool {
    let Ok(raw) = serde_json::from_str::<Value>(text) else {
        return true;
    };
    let list = |k: &str| raw.get(k).and_then(Value::as_array);
    match (raw.as_object(), list("trees"), list("fails")) {
        (Some(_), Some(trees), Some(fails)) => {
            (trees.is_empty() && fails.is_empty())
                || trees.len() as f64 > WARM_MAX
                || fails.len() as f64 > WARM_MAX
        }
        _ => true,
    }
}

/// `freeBytes()`: the bytes free on a folder's volume, `bavail * bsize` as
/// Node's `statfs` gives them; None when the folder cannot be read.
pub fn free_bytes(dir: &str) -> Option<f64> {
    let s = rustix::fs::statfs(dir).ok()?;
    #[allow(clippy::unnecessary_cast)]
    Some(s.f_bavail as f64 * s.f_bsize as f64)
}

/// `WARM_FAILS`: refills in a row that may fail before the check says so.
pub const WARM_FAILS: f64 = 3.0;
/// `WORKTREE_DISK_MIN`: under this many free bytes no warm tree is refilled.
pub const WORKTREE_DISK_MIN: f64 = 5.0 * 1024.0 * 1024.0 * 1024.0;

/// `worktreesProbe()`: the worktrees check's reading of a `GET
/// /api/worktrees` listing: the counts and the free disk, down under
/// `WORKTREE_DISK_MIN` or when a repo's warm tree failed `WARM_FAILS` times.
pub fn worktrees_probe(info: &Value) -> crate::health::ProbeResult {
    use crate::health::ProbeResult;
    let empty = vec![];
    let repos = info
        .get("repos")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let count = |key: &str| -> usize {
        repos
            .iter()
            .map(|r| r.get(key).and_then(Value::as_array).map_or(0, Vec::len))
            .sum()
    };
    let (runs, warm, failures) = (count("runs"), count("warm"), count("fails"));
    let free = info.get("free").and_then(Value::as_f64).unwrap_or(0.0);
    let gb = crate::js::to_fixed(free / (1024.0 * 1024.0 * 1024.0), 1);
    let refills = match failures {
        0 => String::new(),
        1 => ", 1 refill failed".into(),
        n => format!(", {n} refills failed"),
    };
    let detail = format!("{runs} run, {warm} warm{refills}, {gb} GB free");
    if free < WORKTREE_DISK_MIN {
        let root = info.get("root").and_then(Value::as_str).unwrap_or("");
        return ProbeResult::Down {
            why: format!("{gb} GB free under {root}; warm worktrees are not refilled under 5 GB"),
            detail: Some(detail),
        };
    }
    for repo in repos {
        let fails = repo
            .get("fails")
            .and_then(Value::as_array)
            .unwrap_or(&empty);
        let failure = fails.iter().find(|f| {
            f.get("fails")
                .and_then(Value::as_f64)
                .is_some_and(|n| n >= WARM_FAILS)
        });
        if let Some(f) = failure {
            let id = repo.get("repoId").and_then(Value::as_str).unwrap_or("");
            return ProbeResult::Down {
                why: format!(
                    "{id}'s warm worktree failed to refill {} times: {}",
                    crate::js::template(f.get("fails")),
                    crate::js::template(f.get("why"))
                ),
                detail: Some(detail),
            };
        }
    }
    ProbeResult::Ok {
        detail: Some(detail),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_warm_slot_is_warm_and_a_number_from_1() {
        assert!(is_warm_name("warm-1") && is_warm_name("warm-12"));
        for bad in ["warm-0", "warm-01", "warm-", "warm-x", "run-1", "warm-1a"] {
            assert!(!is_warm_name(bad), "{bad}");
        }
    }

    #[test]
    fn only_explicit_positive_counts_survive() {
        let raw = json!({ "warm": { "/a": 2, "/b": 3, "/c": 0, "/d": 1.5, "/e": "1", "": 1 } });
        assert_eq!(warm_for(&raw, "/a"), 2.0);
        for p in ["/b", "/c", "/d", "/e", "", "/none"] {
            assert_eq!(warm_for(&raw, p), 0.0, "{p}");
        }
        assert_eq!(warm_for(&json!({ "warm": [1] }), "0"), 0.0);
    }

    #[test]
    fn a_record_holds_nothing_unless_its_lists_have_entries() {
        for empty in [
            "",
            "not json",
            "[]",
            r#"{"trees":[]}"#,
            r#"{"trees":[],"fails":[]}"#,
            r#"{"trees":[1,2,3],"fails":[]}"#,
        ] {
            assert!(holds_nothing(empty), "{empty}");
        }
        assert!(!holds_nothing(
            r#"{"trees":[],"fails":[{"dir":"/r/warm-1"}]}"#
        ));
        assert!(!holds_nothing(
            r#"{"trees":[{"dir":"/r/warm-1"}],"fails":[]}"#
        ));
    }

    #[test]
    fn a_folder_has_free_bytes_and_a_missing_one_has_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_bytes(dir.path().to_str().unwrap()).is_some_and(|n| n > 0.0));
        assert_eq!(free_bytes("/no/such/folder/anywhere"), None);
    }

    #[test]
    fn worktrees_probe_reports_disk_and_repeated_refill_failures_with_fleet_counts() {
        use crate::health::ProbeResult;
        let gb = 1024.0 * 1024.0 * 1024.0;
        let repo = |fails: Value| {
            json!({ "repoId": "a", "repoPath": "/r/a", "want": 1,
                "runs": [{ "dir": "/w/a/x", "id": "x", "runId": "r", "branch": "run/x", "state": "working" }],
                "warm": [], "refilling": null, "fails": fails, "orphans": [] })
        };
        let info = |free: f64, repos: Value| json!({ "root": "/w", "free": free, "repos": repos });
        assert_eq!(
            worktrees_probe(&info(50.0 * gb, json!([]))),
            ProbeResult::Ok {
                detail: Some("0 run, 0 warm, 50.0 GB free".into())
            }
        );
        assert_eq!(
            worktrees_probe(&info(4.0 * gb, json!([repo(json!([]))]))),
            ProbeResult::Down {
                why: "4.0 GB free under /w; warm worktrees are not refilled under 5 GB".into(),
                detail: Some("1 run, 0 warm, 4.0 GB free".into())
            }
        );
        let failed =
            json!([{ "name": "warm-1", "why": "bun install exited 1", "at": 1, "fails": 3 }]);
        assert_eq!(
            worktrees_probe(&info(50.0 * gb, json!([repo(failed)]))),
            ProbeResult::Down {
                why: "a's warm worktree failed to refill 3 times: bun install exited 1".into(),
                detail: Some("1 run, 0 warm, 1 refill failed, 50.0 GB free".into())
            }
        );
    }
}
