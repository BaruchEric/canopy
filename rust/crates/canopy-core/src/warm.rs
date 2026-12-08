//! The warm worktree pool (`src/core/warm.ts`), the parts canopy-server's
//! `GET /api/worktrees` reads: a slot's name (`isWarmName`), the record's
//! file (`WARM_RECORD`) and whether a record holds anything, this machine's
//! count for a repo (`warmFor` and `normalizeWarm` in core/store.ts), and
//! the free bytes on the root's volume (`freeBytes` in server/warm.ts), and
//! the health check's reading of a listing (`worktreesProbe`). The refill,
//! the take and staleness are not ported yet.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `WARM_MAX`: the most prepared worktrees a repo keeps.
pub const WARM_MAX: f64 = 2.0;
/// `WARM_BEHIND`: commits behind default branch before a warm tree is stale.
pub const WARM_BEHIND: f64 = 20.0;
/// `WARM_AGE`: milliseconds before a warm tree is stale (24h).
pub const WARM_AGE: f64 = 24.0 * 3_600_000.0;
/// `WARM_AT_ONCE`: concurrent refills per backend.
pub const WARM_AT_ONCE: usize = 1;
/// `WARM_RETRY`: milliseconds before retrying a failed slot (10m).
pub const WARM_RETRY: f64 = 10.0 * 60_000.0;
/// `WARM_TICK`: milliseconds between pool ticks.
pub const WARM_TICK: u64 = 60_000;
/// `WARM_RECORD`: the record's name in a repo's folder under the root.
pub const WARM_RECORD: &str = "warm.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LockfileStamp {
    pub name: String,
    pub size: u64,
    pub mtime: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmTree {
    pub dir: String,
    pub base: String,
    pub lockfile: Option<LockfileStamp>,
    pub made_at: f64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WarmFail {
    pub dir: String,
    pub why: String,
    pub at: f64,
    pub fails: u64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WarmRecord {
    pub trees: Vec<WarmTree>,
    pub fails: Vec<WarmFail>,
}

/// `warmName()`: `warm-1`, `warm-2`, ...; never `warm-0`.
pub fn warm_name(n: usize) -> String {
    format!("warm-{n}")
}

fn slot_number(dir: &str) -> Option<usize> {
    let name = dir.rsplit(['/', '\\']).next().unwrap_or("");
    if !is_warm_name(name) {
        return None;
    }
    let n = name.strip_prefix("warm-")?.parse::<usize>().ok()?;
    (n > 0).then_some(n)
}

fn is_nonempty_str(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?;
    (!s.trim().is_empty()).then(|| s.to_string())
}

fn is_finite_num(v: Option<&Value>) -> Option<f64> {
    v?.as_f64().filter(|n| n.is_finite())
}

fn is_byte_count(v: Option<&Value>) -> Option<u64> {
    let n = is_finite_num(v)?;
    (n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&n)).then_some(n as u64)
}

fn parse_lockfile_stamp(v: &Value) -> Option<LockfileStamp> {
    let o = v.as_object()?;
    Some(LockfileStamp {
        name: is_nonempty_str(o.get("name"))?,
        size: is_byte_count(o.get("size"))?,
        mtime: is_finite_num(o.get("mtime"))?,
    })
}

fn parse_warm_tree(v: &Value) -> Option<WarmTree> {
    let o = v.as_object()?;
    let dir = o.get("dir")?.as_str()?;
    slot_number(dir)?;
    let base = is_nonempty_str(o.get("base"))?;
    let lockfile = match o.get("lockfile")? {
        Value::Null => None,
        other => Some(parse_lockfile_stamp(other)?),
    };
    let made_at = is_finite_num(o.get("madeAt")).filter(|n| *n >= 0.0)?;
    let size = is_byte_count(o.get("size"))?;
    Some(WarmTree {
        dir: dir.to_string(),
        base,
        lockfile,
        made_at,
        size,
    })
}

fn parse_warm_fail(v: &Value) -> Option<WarmFail> {
    let o = v.as_object()?;
    let dir = o.get("dir")?.as_str()?;
    slot_number(dir)?;
    let why = is_nonempty_str(o.get("why"))?;
    let at = is_finite_num(o.get("at")).filter(|n| *n >= 0.0)?;
    let fails = is_byte_count(o.get("fails")).filter(|n| *n > 0)?;
    Some(WarmFail {
        dir: dir.to_string(),
        why,
        at,
        fails,
    })
}

/// `parseWarmRecord()`: malformed or overlarge records are treated as empty.
pub fn parse_warm_record(text: &str) -> WarmRecord {
    let Ok(raw) = serde_json::from_str::<Value>(text) else {
        return WarmRecord::default();
    };
    let Some(obj) = raw.as_object() else {
        return WarmRecord::default();
    };
    let (Some(tree_vals), Some(fail_vals)) = (
        obj.get("trees").and_then(Value::as_array),
        obj.get("fails").and_then(Value::as_array),
    ) else {
        return WarmRecord::default();
    };
    if tree_vals.len() as f64 > WARM_MAX || fail_vals.len() as f64 > WARM_MAX {
        return WarmRecord::default();
    }
    let mut trees = Vec::with_capacity(tree_vals.len());
    for v in tree_vals {
        let Some(t) = parse_warm_tree(v) else {
            return WarmRecord::default();
        };
        trees.push(t);
    }
    let mut fails = Vec::with_capacity(fail_vals.len());
    for v in fail_vals {
        let Some(f) = parse_warm_fail(v) else {
            return WarmRecord::default();
        };
        fails.push(f);
    }
    let mut seen = std::collections::HashSet::new();
    for t in &trees {
        if !seen.insert(t.dir.as_str()) {
            return WarmRecord::default();
        }
    }
    for f in &fails {
        if !seen.insert(f.dir.as_str()) {
            return WarmRecord::default();
        }
    }
    WarmRecord { trees, fails }
}

/// `sameStamp()`: compare lockfile identities.
pub fn same_stamp(a: Option<&LockfileStamp>, b: Option<&LockfileStamp>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.name == b.name && a.size == b.size && a.mtime == b.mtime,
        _ => false,
    }
}

/// `staleWhy()`: why a warm tree should be cut again, or None when current.
pub fn stale_why(made_at: f64, now: f64, behind: f64) -> Option<String> {
    if behind.is_finite() && behind >= WARM_BEHIND {
        return Some(format!("{} commits behind", WARM_BEHIND as u64));
    }
    if !now.is_finite() || !made_at.is_finite() {
        return None;
    }
    let hours = ((now - made_at) / 3_600_000.0).floor();
    if hours >= WARM_AGE / 3_600_000.0 {
        Some(format!("{}h old", hours as i64))
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextRefill {
    pub n: usize,
    pub dir: String,
    pub why: String,
}

/// `nextRefill()`: next slot to cut, preferring empty slots, then due retries, then stale trees.
#[allow(clippy::too_many_arguments)]
pub fn next_refill(
    want: usize,
    record: &WarmRecord,
    now: f64,
    refilling: bool,
    busy: bool,
    free: f64,
    mut stale: impl FnMut(&WarmTree) -> Option<String>,
    mut dir_of: impl FnMut(usize) -> String,
) -> Option<NextRefill> {
    if want == 0
        || want as f64 > WARM_MAX
        || refilling
        || busy
        || !free.is_finite()
        || free < WORKTREE_DISK_MIN
    {
        return None;
    }
    let slots: Vec<(usize, String, Option<&WarmTree>, Option<&WarmFail>)> = (1..=want)
        .map(|n| {
            let dir = dir_of(n);
            let tree = record.trees.iter().find(|t| t.dir == dir);
            let fail = record.fails.iter().find(|f| f.dir == dir);
            (n, dir, tree, fail)
        })
        .collect();
    if let Some((n, dir, _, _)) = slots.iter().find(|(_, _, t, f)| t.is_none() && f.is_none()) {
        return Some(NextRefill {
            n: *n,
            dir: dir.clone(),
            why: "empty".into(),
        });
    }
    if let Some((n, dir, _, _)) = slots
        .iter()
        .find(|(_, _, t, f)| t.is_none() && f.is_some_and(|fail| now - fail.at >= WARM_RETRY))
    {
        return Some(NextRefill {
            n: *n,
            dir: dir.clone(),
            why: "retry after a failure".into(),
        });
    }
    for (n, dir, tree, _) in &slots {
        if let Some(t) = tree
            && let Some(why) = stale(t)
        {
            return Some(NextRefill {
                n: *n,
                dir: dir.clone(),
                why,
            });
        }
    }
    None
}

/// `overWant()`: trees in slots beyond `want`.
pub fn over_want(
    record: &WarmRecord,
    want: usize,
    mut dir_of: impl FnMut(usize) -> String,
) -> Vec<WarmTree> {
    if want as f64 > WARM_MAX {
        return Vec::new();
    }
    record
        .trees
        .iter()
        .filter(|t| slot_number(&t.dir).is_some_and(|n| n > want && dir_of(n) == t.dir))
        .cloned()
        .collect()
}

/// `reconcile()`: square the record with the on-disk warm folders at adopt.
pub fn reconcile(record: &WarmRecord, on_disk: &[String]) -> (WarmRecord, Vec<String>) {
    let mut disk_dirs = Vec::new();
    let mut disk = std::collections::HashSet::new();
    for dir in on_disk {
        if slot_number(dir).is_some() && disk.insert(dir.clone()) {
            disk_dirs.push(dir.clone());
        }
    }
    let recorded_trees: Vec<WarmTree> = record
        .trees
        .iter()
        .filter(|t| slot_number(&t.dir).is_some())
        .cloned()
        .collect();
    let recorded: std::collections::HashSet<String> =
        recorded_trees.iter().map(|t| t.dir.clone()).collect();
    let kept: Vec<WarmTree> = recorded_trees
        .into_iter()
        .filter(|t| disk.contains(&t.dir))
        .collect();
    let remove: Vec<String> = disk_dirs
        .into_iter()
        .filter(|d| !recorded.contains(d))
        .collect();
    (
        WarmRecord {
            trees: kept,
            fails: record.fails.clone(),
        },
        remove,
    )
}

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

    #[test]
    fn parse_warm_record_next_refill_over_want_and_reconcile() {
        let rec = parse_warm_record(
            r#"{"trees":[{"dir":"/w/r/warm-1","base":"abc","lockfile":{"name":"bun.lock","size":10,"mtime":100},"madeAt":1000,"size":42}],"fails":[]}"#,
        );
        assert_eq!(rec.trees.len(), 1);
        assert_eq!(rec.trees[0].dir, "/w/r/warm-1");
        assert!(same_stamp(
            rec.trees[0].lockfile.as_ref(),
            Some(&LockfileStamp {
                name: "bun.lock".into(),
                size: 10,
                mtime: 100.0
            })
        ));
        assert_eq!(
            stale_why(1000.0, 1000.0 + WARM_AGE, 0.0).as_deref(),
            Some("24h old")
        );
        assert_eq!(
            stale_why(1000.0, 2000.0, 20.0).as_deref(),
            Some("20 commits behind")
        );
        let dir_of = |n: usize| format!("/w/r/{}", warm_name(n));
        let next = next_refill(
            2,
            &rec,
            2000.0,
            false,
            false,
            WORKTREE_DISK_MIN,
            |_| None,
            dir_of,
        );
        assert_eq!(
            next,
            Some(NextRefill {
                n: 2,
                dir: "/w/r/warm-2".into(),
                why: "empty".into()
            })
        );
        let excess = over_want(&rec, 0, dir_of);
        assert_eq!(excess.len(), 1);
        let (reconciled, remove) = reconcile(
            &rec,
            &[
                "/w/r/warm-1".into(),
                "/w/r/warm-2".into(),
                "/w/r/other".into(),
            ],
        );
        assert_eq!(reconciled.trees.len(), 1);
        assert_eq!(remove, vec!["/w/r/warm-2"]);
    }
}
