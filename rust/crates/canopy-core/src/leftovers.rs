//! The incubator's leftovers sweep (`src/core/leftovers.ts`). canopy makes
//! folders for a sprout and takes them back when it is done with them; a
//! crash, a restart mid-step or a removal that failed leaves them behind, and
//! nothing else ever looks at them again:
//!
//! - `<root>/.canopy-making/<slug>.<id>`, a seed being cloned (`seed.rs`),
//!   and `<slug>.<id>.rework`, a renovate or extend seed being rebuilt
//!   (`seedsource.rs`)
//! - `<seeds>/.shared/.tmp-<pid>-<hex>`, a shared copy being built
//!   (`stageshare.rs`)
//! - `<seeds>/.shared/{inputs,workspace,record}/<id>`, a sprout's shared
//!   copies
//! - `<root>/.canopy-mirrors/<slug>`, the peer gate's mirror of a seed
//!   (`seedmirror.rs`)
//! - `<config>/incubator/.dismissed/<id>`, a dismissed sprout's record and
//!   inputs
//!
//! It removes only a real folder under a name canopy makes, never a link,
//! never what a sprout on the list holds, and never anything younger than its
//! safe age. A sprout's shared copies go only once this canopy dismissed it:
//! another canopy with its own config folder can keep sprouts on the same
//! launch root.

use crate::pathx::join;
use crate::scan::SEEDS_DIR;
use crate::seed::MAKING_DIR;
use crate::seedmirror::{MIRRORS_DIR, mirror_slug};
use crate::sprout::{DISMISSED_DIR, is_sprout_id};
use crate::stageshare::SHARED_DIR;
use regex::Regex;
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt as _;
use std::sync::LazyLock;

/// how old a leftover must be: a clone stops at 10 minutes and a shared
/// copy builds in seconds, so a day-old one is no live step's
pub const LEFTOVER_AGE: i64 = 24 * 3_600_000;
/// how long a dismissed sprout's record and inputs are kept
pub const DISMISSED_KEEP: i64 = 14 * 24 * 3_600_000;
/// how often the server sweeps
pub const LEFTOVER_EVERY: i64 = 6 * 3_600_000;

const SHARED_KINDS: &[&str] = &["inputs", "workspace", "record"];

/// seedWorkPath's name, the seed's slug, a dot and the sprout's id, and
/// reworkPath's, which adds `.rework`
static MAKING_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]*\.(sp_[0-9a-f]{12})(?:\.rework)?$").unwrap());

/// stageshare's scratch folder: its pid and a random suffix
static TMP_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\.tmp-\d+-[0-9a-f]+$").unwrap());

#[derive(Debug, Clone)]
pub struct LeftoverPlaces {
    /// the launch root, which holds the seeds folder, the making folder and the mirrors
    pub root: String,
    /// the incubator's store under the config folder (`incubatorDir()`)
    pub store: String,
}

#[derive(Debug, Clone)]
pub struct SproutRef {
    pub id: String,
    pub slug: String,
}

fn names(dir: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

/// a real folder's mtime, ms; None for a link, a file or nothing
fn folder_time(path: &str) -> Option<f64> {
    let st = std::fs::symlink_metadata(path).ok()?;
    st.is_dir()
        .then(|| st.mtime() as f64 * 1000.0 + st.mtime_nsec() as f64 / 1_000_000.0)
}

/// a real folder's ctime, ms; None for a link, a file or nothing. A rename
/// moves the ctime and leaves the mtime.
fn change_time(path: &str) -> Option<f64> {
    let st = std::fs::symlink_metadata(path).ok()?;
    st.is_dir()
        .then(|| st.ctime() as f64 * 1000.0 + st.ctime_nsec() as f64 / 1_000_000.0)
}

fn there(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Removes what is left over, by the rules above, as of `now`, and answers
/// the paths it removed. `sprouts` is every sprout on the incubator's list,
/// ended or not.
pub async fn sweep_leftovers(at: &LeftoverPlaces, sprouts: &[SproutRef], now: i64) -> Vec<String> {
    let at = at.clone();
    let sprouts = sprouts.to_vec();
    tokio::task::spawn_blocking(move || sweep_leftovers_blocking(&at, &sprouts, now))
        .await
        .unwrap_or_default()
}

fn sweep_leftovers_blocking(at: &LeftoverPlaces, sprouts: &[SproutRef], now: i64) -> Vec<String> {
    let ids: HashSet<&str> = sprouts.iter().map(|s| s.id.as_str()).collect();
    let slugs: HashSet<&str> = sprouts.iter().map(|s| s.slug.as_str()).collect();
    let seeds = join(&at.root, SEEDS_DIR);
    let shared = join(&seeds, SHARED_DIR);
    let dismissed_dir = join(&at.store, DISMISSED_DIR);
    let mut gone: Vec<String> = Vec::new();
    let now_f = now as f64;

    let mut take_old = |path: String, age: i64, also: Option<f64>| {
        let Some(t) = folder_time(&path) else {
            return;
        };
        let newest = t.max(also.unwrap_or(0.0));
        if now_f - newest <= age as f64 {
            return;
        }
        // folder_time confirmed `path` is a real directory
        if std::fs::remove_dir_all(&path).is_ok() {
            gone.push(path);
        }
    };

    let making_dir = join(&at.root, MAKING_DIR);
    for name in names(&making_dir) {
        let Some(caps) = MAKING_NAME.captures(&name) else {
            continue;
        };
        let Some(id) = caps.get(1).map(|m| m.as_str()) else {
            continue;
        };
        if ids.contains(id) {
            continue;
        }
        take_old(join(&making_dir, &name), LEFTOVER_AGE, None);
    }

    for name in names(&shared) {
        if TMP_NAME.is_match(&name) {
            take_old(join(&shared, &name), LEFTOVER_AGE, None);
        }
    }

    // only sprouts this canopy dismissed, and none on the list
    let dismissed: Vec<String> = names(&dismissed_dir)
        .into_iter()
        .filter(|id| is_sprout_id(id) && !ids.contains(id.as_str()))
        .collect();
    for kind in SHARED_KINDS {
        let kind_dir = join(&shared, kind);
        for id in &dismissed {
            take_old(join(&kind_dir, id), LEFTOVER_AGE, None);
        }
    }

    let mirrors_dir = join(&at.root, MIRRORS_DIR);
    for name in names(&mirrors_dir) {
        // a mirror is a seed's while the seed is there, or its sprout is on the list
        if mirror_slug(&name).is_none()
            || slugs.contains(name.as_str())
            || there(&join(&seeds, &name))
        {
            continue;
        }
        let mirror = join(&mirrors_dir, &name);
        // a sync writes inside .git, which moves its time and not the top folder's
        let git_time = folder_time(&join(&mirror, ".git"));
        take_old(mirror, LEFTOVER_AGE, git_time);
    }

    for id in &dismissed {
        // its shared copies first, so a sweep that could not take them tries again
        let left = SHARED_KINDS
            .iter()
            .any(|kind| there(&join(&join(&shared, kind), id)));
        // one dismissed before the store set its time kept its last save's
        // mtime, and the move set only its ctime
        let record = join(&dismissed_dir, id);
        if !left {
            let ct = change_time(&record);
            take_old(record, DISMISSED_KEEP, ct);
        }
    }
    gone
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::now_ms;
    use rustix::fs::{AtFlags, CWD, Timespec, Timestamps, utimensat};
    use std::os::unix::fs::symlink;
    use std::path::Path;

    const GONE: &str = "sp_aaaaaaaaaaaa";
    const LIVE: &str = "sp_bbbbbbbbbbbb";
    const ENDED: &str = "sp_cccccccccccc";

    struct Env {
        _tmp: tempfile::TempDir,
        scratch: String,
        root: String,
        store: String,
        seeds: String,
        now: i64,
        old: i64,
        fresh: i64,
    }

    impl Env {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let scratch = std::fs::canonicalize(tmp.path())
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let root = join(&scratch, "root");
            let store = join(&scratch, "config/incubator");
            let seeds = join(&root, "_incubator");
            std::fs::create_dir_all(&seeds).unwrap();
            std::fs::create_dir_all(&store).unwrap();
            // two weeks and an hour ahead of the real clock: utimes sets a folder's
            // ctime to the real now, and a dismissed record counts from the newer of
            // its mtime and ctime, so only a clock this far on lets a test's mtime decide
            let now = now_ms() + DISMISSED_KEEP + 3_600_000;
            let old = now - LEFTOVER_AGE - 60_000;
            let fresh = now - 60_000;
            Self {
                _tmp: tmp,
                scratch,
                root,
                store,
                seeds,
                now,
                old,
                fresh,
            }
        }

        fn places(&self) -> LeftoverPlaces {
            LeftoverPlaces {
                root: self.root.clone(),
                store: self.store.clone(),
            }
        }
    }

    fn set_utimes(path: &str, ms: i64) {
        let secs = ms.div_euclid(1000);
        let rem_ms = ms.rem_euclid(1000);
        let ts = Timespec {
            tv_sec: secs as _,
            tv_nsec: (rem_ms * 1_000_000) as _,
        };
        utimensat(
            CWD,
            path,
            &Timestamps {
                last_access: ts,
                last_modification: ts,
            },
            AtFlags::empty(),
        )
        .unwrap();
    }

    fn make_dir(path: String, at_ms: i64) -> String {
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(join(&path, "f"), "x").unwrap();
        set_utimes(&path, at_ms);
        path
    }

    fn sprouts() -> Vec<SproutRef> {
        vec![
            SproutRef {
                id: LIVE.into(),
                slug: "jar".into(),
            },
            SproutRef {
                id: ENDED.into(),
                slug: "coin".into(),
            },
        ]
    }

    #[tokio::test]
    async fn old_leftovers_no_sprout_holds_go_each_kind() {
        let env = Env::new();
        let making = make_dir(
            join(&env.root, &format!(".canopy-making/tip.{GONE}")),
            env.old,
        );
        let rework = make_dir(
            join(&env.root, &format!(".canopy-making/tip.{GONE}.rework")),
            env.old,
        );
        let tmp = make_dir(join(&env.seeds, ".shared/.tmp-123-abcdef"), env.old);
        let shared: Vec<String> = ["inputs", "workspace", "record"]
            .iter()
            .map(|k| make_dir(join(&env.seeds, &format!(".shared/{k}/{GONE}")), env.old))
            .collect();
        let dismissed = make_dir(
            join(&env.store, &format!(".dismissed/{GONE}")),
            env.now - DISMISSED_KEEP - 60_000,
        );
        make_dir(join(&env.root, ".canopy-mirrors/tip/.git"), env.old);
        let mirror = make_dir(join(&env.root, ".canopy-mirrors/tip"), env.old);

        let mut gone = sweep_leftovers(&env.places(), &sprouts(), env.now).await;
        let mut expected = vec![making, rework, tmp];
        expected.extend(shared);
        expected.push(dismissed);
        expected.push(mirror);
        for p in &expected {
            assert!(!Path::new(p).exists(), "expected {p} gone");
        }
        gone.sort();
        expected.sort();
        assert_eq!(gone, expected);
    }

    #[tokio::test]
    async fn never_what_a_sprout_on_the_list_holds() {
        let env = Env::new();
        let mut held = vec![
            make_dir(
                join(&env.root, &format!(".canopy-making/jar.{LIVE}")),
                env.old,
            ),
            make_dir(
                join(&env.root, &format!(".canopy-making/jar.{LIVE}.rework")),
                env.old,
            ),
            make_dir(join(&env.root, ".canopy-mirrors/coin"), env.old),
        ];
        for k in ["inputs", "workspace", "record"] {
            held.push(make_dir(
                join(&env.seeds, &format!(".shared/{k}/{LIVE}")),
                env.old,
            ));
            // an ended sprout still on the list: its retro reads its record
            held.push(make_dir(
                join(&env.seeds, &format!(".shared/{k}/{ENDED}")),
                env.old,
            ));
        }
        // even with a stray dismissed record under the same id
        make_dir(join(&env.store, &format!(".dismissed/{LIVE}")), env.old);

        assert!(
            sweep_leftovers(&env.places(), &sprouts(), env.now)
                .await
                .is_empty()
        );
        for p in &held {
            assert!(Path::new(p).exists(), "expected {p} kept");
        }
    }

    #[tokio::test]
    async fn never_anything_younger_than_its_safe_age() {
        let env = Env::new();
        let young = vec![
            make_dir(
                join(&env.root, &format!(".canopy-making/tip.{GONE}")),
                env.fresh,
            ),
            make_dir(join(&env.seeds, ".shared/.tmp-123-abcdef"), env.fresh),
            make_dir(
                join(&env.seeds, &format!(".shared/inputs/{GONE}")),
                env.fresh,
            ),
            make_dir(join(&env.root, ".canopy-mirrors/tip"), env.fresh),
            // a dismissed record is kept two weeks, not a day
            make_dir(join(&env.store, ".dismissed/sp_dddddddddddd"), env.old),
        ];
        make_dir(join(&env.store, &format!(".dismissed/{GONE}")), env.old);
        assert!(
            sweep_leftovers(&env.places(), &sprouts(), env.now)
                .await
                .is_empty()
        );
        for p in &young {
            assert!(Path::new(p).exists(), "expected {p} kept");
        }
    }

    #[tokio::test]
    async fn mirror_synced_lately_stays_by_dot_git_mtime() {
        let env = Env::new();
        make_dir(join(&env.root, ".canopy-mirrors/tip/.git"), env.fresh);
        let mirror = make_dir(join(&env.root, ".canopy-mirrors/tip"), env.old);
        assert!(
            sweep_leftovers(&env.places(), &sprouts(), env.now)
                .await
                .is_empty()
        );
        assert!(Path::new(&mirror).exists());
    }

    #[tokio::test]
    async fn mirror_whose_seed_exists_and_undismissed_shared_copies_stay() {
        let env = Env::new();
        let mirror = make_dir(join(&env.root, ".canopy-mirrors/tip"), env.old);
        make_dir(join(&env.seeds, "tip"), env.old);
        // another canopy's sprout on the same root: not on this list, and never dismissed here
        let theirs = make_dir(join(&env.seeds, ".shared/inputs/sp_eeeeeeeeeeee"), env.old);
        assert!(
            sweep_leftovers(&env.places(), &sprouts(), env.now)
                .await
                .is_empty()
        );
        assert!(Path::new(&mirror).exists());
        assert!(Path::new(&theirs).exists());
    }

    #[tokio::test]
    async fn dismissed_record_waits_for_its_shared_copies() {
        let env = Env::new();
        let dismissed = make_dir(
            join(&env.store, &format!(".dismissed/{GONE}")),
            env.now - DISMISSED_KEEP - 60_000,
        );
        // younger than a day: kept this time, so the record is too
        let shared = make_dir(
            join(&env.seeds, &format!(".shared/record/{GONE}")),
            env.fresh,
        );
        assert!(
            sweep_leftovers(&env.places(), &sprouts(), env.now)
                .await
                .is_empty()
        );
        assert!(Path::new(&dismissed).exists());
        assert!(Path::new(&shared).exists());
    }

    #[tokio::test]
    async fn dismissed_record_kept_two_weeks_from_ctime_not_mtime() {
        let env = Env::new();
        // saved last a month ago and moved now: utimes sets the ctime to the real now, as the rename did
        let real_now = now_ms();
        let dismissed = make_dir(
            join(&env.store, &format!(".dismissed/{GONE}")),
            real_now - 2 * DISMISSED_KEEP,
        );
        assert!(
            sweep_leftovers(&env.places(), &sprouts(), now_ms())
                .await
                .is_empty()
        );
        assert!(Path::new(&dismissed).exists());
        let gone = sweep_leftovers(
            &env.places(),
            &sprouts(),
            now_ms() + DISMISSED_KEEP + 60_000,
        )
        .await;
        assert_eq!(gone, vec![dismissed.clone()]);
        assert!(!Path::new(&dismissed).exists());
    }

    #[tokio::test]
    async fn links_and_non_canopy_names_are_left_alone() {
        let env = Env::new();
        let elsewhere = make_dir(join(&env.scratch, "elsewhere"), env.old);
        std::fs::create_dir_all(join(&env.root, ".canopy-making")).unwrap();
        symlink(
            &elsewhere,
            join(&env.root, &format!(".canopy-making/tip.{GONE}")),
        )
        .unwrap();
        std::fs::create_dir_all(join(&env.seeds, ".shared/inputs")).unwrap();
        symlink(
            &elsewhere,
            join(&env.seeds, &format!(".shared/inputs/{GONE}")),
        )
        .unwrap();
        make_dir(
            join(&env.store, &format!(".dismissed/{GONE}")),
            env.now - DISMISSED_KEEP - 60_000,
        );
        let odd = vec![
            make_dir(join(&env.root, ".canopy-making/not-a-sprout"), env.old),
            make_dir(join(&env.seeds, ".shared/inputs/../x-not-an-id"), env.old),
            make_dir(join(&env.seeds, ".shared/notes"), env.old),
        ];
        sweep_leftovers(&env.places(), &sprouts(), env.now).await;
        assert!(Path::new(&join(&elsewhere, "f")).exists());
        for p in &odd {
            assert!(Path::new(p).exists(), "expected {p} kept");
        }
    }

    #[tokio::test]
    async fn no_folders_at_all_is_nothing_to_do() {
        let env = Env::new();
        std::fs::remove_dir_all(&env.root).unwrap();
        std::fs::remove_dir_all(&env.store).unwrap();
        assert!(
            sweep_leftovers(&env.places(), &sprouts(), env.now)
                .await
                .is_empty()
        );
    }
}
