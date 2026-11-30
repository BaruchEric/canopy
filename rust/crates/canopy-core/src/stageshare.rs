//! What a stage may read beyond its own seed (`src/core/stageshare.ts`),
//! copied by canopy under the seeds dir's `.shared/`, which the stages
//! container mounts read-only: a sprout's inputs, a per-sprout snapshot of
//! the workspace (the Library's two indexes, `manifest.json` and
//! `references.json` from its folder under the config dir, and each listed
//! project's README), and the record its retro reads.
//! The stage never sees the launch root, its .env, or canopy's config
//! volume. Regular files only; a symlink is skipped.
//! Every build happens in a tmp folder of its own, so two stages at once
//! never share one or swap a snapshot out from under each other.

use crate::fserr::{bun_message, bun_rename_message};
use crate::jsjson;
use crate::library::library_state_dir;
use crate::pathx::{dirname, join, normalize, relative};
use crate::sprout::text_without_secrets;
use crate::store::config_dir;
use rand::Rng as _;
use serde::Serialize as _;
use serde_json::{Map, Value};
use std::path::Path;

pub const SHARED_DIR: &str = ".shared";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShareCap {
    pub files: usize,
    pub bytes: usize,
}

pub const DEFAULT_CAP: ShareCap = ShareCap {
    files: 400,
    bytes: 4_000_000,
};

/// `withoutSecrets()`: a JSON value with every url in every string, whole or
/// inside free text, passed through `url_without_secret`.
pub fn without_secrets(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(text_without_secrets(s)),
        Value::Array(arr) => Value::Array(arr.iter().map(without_secrets).collect()),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, x) in map {
                out.insert(k.clone(), without_secrets(x));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn check_id(id: &str) -> Result<(), String> {
    let ok = !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !ok {
        return Err("not a sprout id".into());
    }
    Ok(())
}

fn is_regular(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|st| st.is_file())
}

fn rm_rf_force(path: &str) -> Result<(), String> {
    let Ok(st) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    let res = if st.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match res {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(bun_message(&e, "rm", path)),
    }
}

/// a fresh scratch folder beside the shared ones, named by pid and a random suffix
fn scratch(seeds: &str) -> Result<String, String> {
    let mut bytes = [0u8; 6];
    rand::rng().fill_bytes(&mut bytes);
    let mut hex = String::with_capacity(12);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    let tmp = join(
        &join(seeds, SHARED_DIR),
        &format!(".tmp-{}-{hex}", std::process::id()),
    );
    std::fs::create_dir_all(&tmp).map_err(|e| bun_message(&e, "mkdir", &tmp))?;
    Ok(tmp)
}

fn swap_in(tmp: &str, dest: &str) -> Result<(), String> {
    let parent = dirname(dest);
    std::fs::create_dir_all(&parent).map_err(|e| bun_message(&e, "mkdir", &parent))?;
    rm_rf_force(dest)?;
    std::fs::rename(tmp, dest).map_err(|e| bun_rename_message(&e, tmp, dest))?;
    Ok(())
}

fn stringify_indent_1(v: &Value) -> Result<String, String> {
    let js = jsjson::to_js(v);
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    js.serialize(&mut ser).map_err(|e| e.to_string())?;
    String::from_utf8(buf).map_err(|e| e.to_string())
}

pub async fn share_inputs(seeds: &str, sprout_id: &str, from: &str) -> Result<String, String> {
    let seeds = seeds.to_string();
    let sprout_id = sprout_id.to_string();
    let from = from.to_string();
    tokio::task::spawn_blocking(move || share_inputs_blocking(&seeds, &sprout_id, &from))
        .await
        .map_err(|e| e.to_string())?
}

fn share_inputs_blocking(seeds: &str, sprout_id: &str, from: &str) -> Result<String, String> {
    check_id(sprout_id)?;
    let dest = join(&join(&join(seeds, SHARED_DIR), "inputs"), sprout_id);
    let tmp = scratch(seeds)?;
    let res = (|| {
        if let Ok(entries) = std::fs::read_dir(from) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let src = join(from, &name);
                if is_regular(&src) {
                    let dst = join(&tmp, &name);
                    std::fs::copy(&src, &dst).map_err(|e| bun_message(&e, "copyfile", &src))?;
                }
            }
        }
        swap_in(&tmp, &dest)?;
        Ok(dest)
    })();
    let _ = rm_rf_force(&tmp);
    res
}

/// The workspace snapshot scout reads. The indexes are the Library's own
/// (`library_state_dir` of the root), which the Library rebuilds as the
/// workspace changes; devhub's copy under `<root>/_devhub` stopped changing
/// when devhub was retired on 2026-09-12, so it is never read. A root whose
/// Library has no manifest yet shares no index and no README.
pub async fn share_workspace(
    seeds: &str,
    root: &str,
    sprout_id: &str,
    cap: Option<ShareCap>,
) -> Result<String, String> {
    let cfg = config_dir();
    share_workspace_in(seeds, root, sprout_id, &cfg, cap).await
}

/// Same as `share_workspace`, with an explicit `config_dir` (for callers and
/// tests that do not read `CANOPY_CONFIG_DIR` from the process environment).
pub async fn share_workspace_in(
    seeds: &str,
    root: &str,
    sprout_id: &str,
    cfg_dir: &str,
    cap: Option<ShareCap>,
) -> Result<String, String> {
    let seeds = seeds.to_string();
    let root = root.to_string();
    let sprout_id = sprout_id.to_string();
    let cfg_dir = cfg_dir.to_string();
    tokio::task::spawn_blocking(move || {
        share_workspace_blocking(&seeds, &root, &sprout_id, &cfg_dir, cap)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn share_workspace_blocking(
    seeds: &str,
    root: &str,
    sprout_id: &str,
    cfg_dir: &str,
    cap: Option<ShareCap>,
) -> Result<String, String> {
    check_id(sprout_id)?;
    let cap = cap.unwrap_or(DEFAULT_CAP);
    let dest = join(&join(&join(seeds, SHARED_DIR), "workspace"), sprout_id);
    let tmp = scratch(seeds)?;
    let res = (|| {
        let readmes_dir = join(&tmp, "READMEs");
        std::fs::create_dir_all(&readmes_dir).map_err(|e| bun_message(&e, "mkdir", &readmes_dir))?;
        let real_root = std::fs::canonicalize(root)
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        let hub = real_root
            .as_deref()
            .map(|canonical| library_state_dir(cfg_dir, canonical));
        // the indexes carry each project's remote, which may hold a password or
        // token: every url in them goes in without its userinfo, and an index that
        // does not parse stays out rather than go in as it is
        for f in ["manifest.json", "references.json"] {
            let Some(ref hub_dir) = hub else { continue };
            let src = join(hub_dir, f);
            if !is_regular(&src) {
                continue;
            }
            let parsed = jsjson::read_text(&src)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok());
            if let Some(parsed) = parsed {
                let text = stringify_indent_1(&without_secrets(&parsed))?;
                let out = join(&tmp, f);
                std::fs::write(&out, text).map_err(|e| bun_message(&e, "write", &out))?;
            }
        }
        let manifest: Option<Value> = hub.as_deref().and_then(|hub_dir| {
            let src = join(hub_dir, "manifest.json");
            jsjson::read_text(&src)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        });
        let cats = manifest.as_ref().and_then(|m| m.get("categories"));
        let mut projects: Vec<&Value> = Vec::new();
        match cats {
            Some(Value::Object(map)) => {
                for c in map.values() {
                    if let Some(arr) = c.get("projects").and_then(Value::as_array) {
                        projects.extend(arr.iter());
                    }
                }
            }
            Some(Value::Array(arr)) => {
                for c in arr {
                    if let Some(list) = c.get("projects").and_then(Value::as_array) {
                        projects.extend(list.iter());
                    }
                }
            }
            _ => {}
        }
        let mut files = 0usize;
        let mut bytes = 0usize;
        for p in projects {
            let rel = p.get("path").and_then(Value::as_str);
            let (Some(rel), Some(real_root_str)) = (rel, real_root.as_deref()) else {
                continue;
            };
            if rel.is_empty() {
                continue;
            }
            let abs = normalize(&join(&join(root, rel), "README.md"));
            if relative(root, &abs).starts_with("..") {
                continue;
            }
            if !is_regular(&abs) {
                continue;
            }
            // a project folder that is itself a symlink out of the root lands outside it
            let Some(real) = std::fs::canonicalize(&abs)
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
            else {
                continue;
            };
            let prefix = format!("{real_root_str}{}", std::path::MAIN_SEPARATOR);
            if !real.starts_with(&prefix) {
                continue;
            }
            let text = std::fs::read(&abs).map_err(|e| bun_message(&e, "read", &abs))?;
            if files >= cap.files || bytes + text.len() > cap.bytes {
                break;
            }
            let out = join(&readmes_dir, &format!("{}.md", rel.replace('/', "__")));
            std::fs::write(&out, &text).map_err(|e| bun_message(&e, "write", &out))?;
            files += 1;
            bytes += text.len();
        }
        swap_in(&tmp, &dest)?;
        Ok(dest)
    })();
    let _ = rm_rf_force(&tmp);
    res
}

/// The record a sprout's retro reads (`retroRecord`, built by the
/// Incubator), as `record/<id>/record.json`, swapped in whole. Answers the
/// file's path.
pub async fn share_record(seeds: &str, sprout_id: &str, json: &str) -> Result<String, String> {
    let seeds = seeds.to_string();
    let sprout_id = sprout_id.to_string();
    let json = json.to_string();
    tokio::task::spawn_blocking(move || share_record_blocking(&seeds, &sprout_id, &json))
        .await
        .map_err(|e| e.to_string())?
}

fn share_record_blocking(seeds: &str, sprout_id: &str, json: &str) -> Result<String, String> {
    check_id(sprout_id)?;
    let dest = join(&join(&join(seeds, SHARED_DIR), "record"), sprout_id);
    let tmp = scratch(seeds)?;
    let res = (|| {
        let rec = join(&tmp, "record.json");
        std::fs::write(&rec, json).map_err(|e| bun_message(&e, "write", &rec))?;
        swap_in(&tmp, &dest)?;
        Ok(join(&dest, "record.json"))
    })();
    let _ = rm_rf_force(&tmp);
    res
}

/// a dismissed sprout's copies go with it
pub async fn unshare(seeds: &str, sprout_id: &str) -> Result<(), String> {
    let seeds = seeds.to_string();
    let sprout_id = sprout_id.to_string();
    tokio::task::spawn_blocking(move || {
        check_id(&sprout_id)?;
        for kind in ["inputs", "workspace", "record"] {
            let p = join(&join(&join(&seeds, SHARED_DIR), kind), &sprout_id);
            rm_rf_force(&p)?;
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Helper for tests and callers needing a canonical path string.
#[allow(dead_code)]
fn canonical_str(p: &Path) -> Option<String> {
    std::fs::canonicalize(p)
        .ok()
        .map(|c| c.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::symlink;

    struct Fixture {
        _root_tmp: tempfile::TempDir,
        _outside_tmp: tempfile::TempDir,
        _config_tmp: tempfile::TempDir,
        root: String,
        config: String,
        seeds: String,
    }

    impl Fixture {
        fn new() -> Self {
            let root_tmp = tempfile::tempdir().unwrap();
            let outside_tmp = tempfile::tempdir().unwrap();
            let config_tmp = tempfile::tempdir().unwrap();
            let root = root_tmp.path().to_string_lossy().into_owned();
            let outside = outside_tmp.path().to_string_lossy().into_owned();
            let config = config_tmp.path().to_string_lossy().into_owned();
            let lib = library_state_dir(&config, &canonical_str(root_tmp.path()).unwrap());
            std::fs::create_dir_all(&lib).unwrap();

            // devhub's copy, retired on 2026-09-12: a stage never reads it
            std::fs::create_dir_all(join(&root, "_devhub")).unwrap();
            std::fs::write(
                join(&root, "_devhub/manifest.json"),
                json!({
                    "categories": {
                        "old": { "projects": [{ "name": "gone", "path": "web-apps/gone" }] }
                    }
                })
                .to_string(),
            )
            .unwrap();
            std::fs::create_dir_all(join(&root, "web-apps/gone")).unwrap();
            std::fs::write(join(&root, "web-apps/gone/README.md"), "# gone\n").unwrap();

            std::fs::create_dir_all(join(&root, "web-apps/tally")).unwrap();
            std::fs::create_dir_all(join(&root, "dev-tools/canopy")).unwrap();
            std::fs::write(join(&root, ".env"), "GH_TOKEN=secret\n").unwrap();
            std::fs::write(join(&root, "web-apps/tally/README.md"), "# tally\n").unwrap();
            std::fs::write(join(&root, "dev-tools/canopy/README.md"), "# canopy\n").unwrap();
            symlink(join(&root, ".env"), join(&root, "web-apps/tally/LINK.md")).unwrap();
            std::fs::write(join(&outside, "README.md"), "# outside GH_TOKEN\n").unwrap();
            symlink(&outside, join(&root, "web-apps/escape")).unwrap();

            std::fs::write(
                join(&lib, "manifest.json"),
                json!({
                    "categories": {
                        "web-apps": {
                            "projects": [
                                { "name": "tally", "path": "web-apps/tally" },
                                { "name": "x", "path": "../../etc" },
                                { "name": "escape", "path": "web-apps/escape" },
                            ]
                        },
                        "dev-tools": {
                            "projects": [{ "name": "canopy", "path": "dev-tools/canopy" }]
                        }
                    }
                })
                .to_string(),
            )
            .unwrap();
            std::fs::write(join(&lib, "references.json"), "{}").unwrap();
            let seeds = join(&root, "_incubator");
            Self {
                _root_tmp: root_tmp,
                _outside_tmp: outside_tmp,
                _config_tmp: config_tmp,
                root,
                config,
                seeds,
            }
        }
    }

    fn ls_sorted(dir: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn workspace_snapshot_holds_indexes_and_listed_readmes_nothing_else() {
        let f = Fixture::new();
        let dir = share_workspace_in(&f.seeds, &f.root, "sp_a", &f.config, None)
            .await
            .unwrap();
        assert_eq!(dir, join(&f.seeds, ".shared/workspace/sp_a"));
        assert_eq!(
            ls_sorted(&dir),
            vec!["READMEs", "manifest.json", "references.json"]
        );
        assert_eq!(
            ls_sorted(&join(&dir, "READMEs")),
            vec!["dev-tools__canopy.md", "web-apps__tally.md"]
        );
    }

    #[tokio::test]
    async fn indexes_are_librarys_own_never_devhubs_retired_copy() {
        let f = Fixture::new();
        let dir = share_workspace_in(&f.seeds, &f.root, "sp_a", &f.config, None)
            .await
            .unwrap();
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(join(&dir, "manifest.json")).unwrap())
                .unwrap();
        let mut cats: Vec<String> = manifest["categories"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        cats.sort();
        assert_eq!(cats, vec!["dev-tools", "web-apps"]);
        assert!(!ls_sorted(&join(&dir, "READMEs")).contains(&"web-apps__gone.md".to_string()));
    }

    #[tokio::test]
    async fn workspace_without_library_manifest_shares_no_index_and_no_readme() {
        let ws = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let root = ws.path().to_string_lossy().into_owned();
        let config = cfg.path().to_string_lossy().into_owned();
        std::fs::create_dir_all(join(&root, "_devhub")).unwrap();
        std::fs::create_dir_all(join(&root, "web-apps/x")).unwrap();
        std::fs::write(join(&root, "web-apps/x/README.md"), "# x\n").unwrap();
        std::fs::write(
            join(&root, "_devhub/manifest.json"),
            json!({ "categories": { "a": { "projects": [{ "name": "x", "path": "web-apps/x" }] } } })
                .to_string(),
        )
        .unwrap();
        let dest = share_workspace_in(&join(&root, "_incubator"), &root, "sp_nolib", &config, None)
            .await
            .unwrap();
        assert_eq!(ls_sorted(&dest), vec!["READMEs"]);
        assert!(ls_sorted(&join(&dest, "READMEs")).is_empty());
    }

    #[tokio::test]
    async fn symlink_readme_path_outside_root_and_env_never_land() {
        let f = Fixture::new();
        let dir = share_workspace_in(&f.seeds, &f.root, "sp_a", &f.config, None)
            .await
            .unwrap();
        let all = ls_sorted(&join(&dir, "READMEs"));
        assert!(!all.contains(&"web-apps__escape.md".to_string()));
        for name in all {
            let text = std::fs::read_to_string(join(&join(&dir, "READMEs"), &name)).unwrap();
            assert!(!text.contains("GH_TOKEN"));
        }
    }

    #[tokio::test]
    async fn the_cap_holds() {
        let f = Fixture::new();
        let dir = share_workspace_in(
            &f.seeds,
            &f.root,
            "sp_a",
            &f.config,
            Some(ShareCap {
                files: 1,
                bytes: 1_000_000,
            }),
        )
        .await
        .unwrap();
        assert_eq!(ls_sorted(&join(&dir, "READMEs")).len(), 1);
    }

    #[tokio::test]
    async fn two_concurrent_shares_both_finish_whole_with_no_scratch_left() {
        let f = Fixture::new();
        let (a, b) = tokio::join!(
            share_workspace_in(&f.seeds, &f.root, "sp_b", &f.config, None),
            share_workspace_in(&f.seeds, &f.root, "sp_c", &f.config, None)
        );
        let a = a.unwrap();
        let b = b.unwrap();
        assert_ne!(a, b);
        for d in [&a, &b] {
            assert_eq!(
                ls_sorted(d),
                vec!["READMEs", "manifest.json", "references.json"]
            );
            assert_eq!(ls_sorted(&join(d, "READMEs")).len(), 2);
        }
        let tmps: Vec<String> = ls_sorted(&join(&f.seeds, ".shared"))
            .into_iter()
            .filter(|n| n.starts_with(".tmp"))
            .collect();
        assert!(tmps.is_empty());
    }

    #[tokio::test]
    async fn inputs_copied_replaced_and_never_follow_symlink() {
        let f = Fixture::new();
        let from = join(&f.root, "inputs-src");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(join(&from, "1.txt"), "an idea").unwrap();
        symlink(join(&f.root, ".env"), join(&from, "2.txt")).unwrap();
        let to = share_inputs(&f.seeds, "abc123", &from).await.unwrap();
        assert_eq!(ls_sorted(&to), vec!["1.txt"]);
        std::fs::write(join(&from, "3.txt"), "more").unwrap();
        let to2 = share_inputs(&f.seeds, "abc123", &from).await.unwrap();
        assert_eq!(ls_sorted(&to2), vec!["1.txt", "3.txt"]);
    }

    #[tokio::test]
    async fn record_written_whole_replaced_validated_and_unshared() {
        let f = Fixture::new();
        let file = share_record(&f.seeds, "sp_r", r#"{"n": 1}"#)
            .await
            .unwrap();
        assert_eq!(file, join(&f.seeds, ".shared/record/sp_r/record.json"));
        share_record(&f.seeds, "sp_r", r#"{"n": 2}"#).await.unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"n": 2}"#);
        assert_eq!(
            ls_sorted(&join(&f.seeds, ".shared/record/sp_r")),
            vec!["record.json"]
        );
        assert_eq!(
            share_record(&f.seeds, "../x", "{}").await.unwrap_err(),
            "not a sprout id"
        );
        unshare(&f.seeds, "sp_r").await.unwrap();
        assert!(!ls_sorted(&join(&f.seeds, ".shared/record")).contains(&"sp_r".to_string()));
    }

    #[tokio::test]
    async fn unshare_removes_one_sprout_and_leaves_another() {
        let f = Fixture::new();
        share_workspace_in(&f.seeds, &f.root, "sp_x", &f.config, None)
            .await
            .unwrap();
        share_workspace_in(&f.seeds, &f.root, "sp_y", &f.config, None)
            .await
            .unwrap();
        unshare(&f.seeds, "sp_x").await.unwrap();
        let ws = ls_sorted(&join(&f.seeds, ".shared/workspace"));
        assert!(!ws.contains(&"sp_x".to_string()));
        assert!(ws.contains(&"sp_y".to_string()));
    }

    #[tokio::test]
    async fn indexes_hold_no_userinfo_in_remotes_urls_or_free_text() {
        let ws = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let root = ws.path().to_string_lossy().into_owned();
        let config = cfg.path().to_string_lossy().into_owned();
        let lib = library_state_dir(&config, &canonical_str(ws.path()).unwrap());
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(
            join(&lib, "manifest.json"),
            json!({
                "categories": {
                    "web-apps": {
                        "projects": [
                            {
                                "name": "x",
                                "path": "web-apps/x",
                                "remote": "https://eric:ghp_SECRET1@github.com/eric/x.git",
                                "related": [{ "url": "https://bot:SECRET2@forge.example/eric/y" }],
                                "description": "mirrors https://ci:SECRET3@builds.example/x nightly",
                                "dev": "http://localhost:5173",
                            },
                            { "name": "ssh", "path": "web-apps/ssh", "remote": "git@github.com:eric/ssh.git" },
                        ]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            join(&lib, "references.json"),
            json!([{ "url": "https://u:SECRET4@ref.example/doc" }]).to_string(),
        )
        .unwrap();

        let dest = share_workspace_in(
            &join(&root, "_incubator"),
            &root,
            "sp_secret0000",
            &config,
            None,
        )
        .await
        .unwrap();
        let manifest = std::fs::read_to_string(join(&dest, "manifest.json")).unwrap();
        let refs = std::fs::read_to_string(join(&dest, "references.json")).unwrap();
        let both = format!("{manifest}{refs}");
        for secret in ["SECRET1", "SECRET2", "SECRET3", "SECRET4", "ghp_"] {
            assert!(!both.contains(secret), "leaked {secret}");
        }
        let m: Value = serde_json::from_str(&manifest).unwrap();
        let projs = m["categories"]["web-apps"]["projects"].as_array().unwrap();
        assert_eq!(projs[0]["remote"], "https://github.com/eric/x.git");
        assert_eq!(
            projs[0]["description"],
            "mirrors https://builds.example/x nightly"
        );
        assert_eq!(projs[0]["dev"], "http://localhost:5173");
        assert_eq!(projs[1]["remote"], "git@github.com:eric/ssh.git");
        let parsed_refs: Value = serde_json::from_str(&refs).unwrap();
        assert_eq!(parsed_refs, json!([{ "url": "https://ref.example/doc" }]));
    }

    #[tokio::test]
    async fn unparseable_index_is_left_out_rather_than_copied_as_is() {
        let ws = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let root = ws.path().to_string_lossy().into_owned();
        let config = cfg.path().to_string_lossy().into_owned();
        let lib = library_state_dir(&config, &canonical_str(ws.path()).unwrap());
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(
            join(&lib, "manifest.json"),
            r#"{"remote": "https://e:SECRET5@github.com/x" "#,
        )
        .unwrap();
        let dest = share_workspace_in(
            &join(&root, "_incubator"),
            &root,
            "sp_secret0001",
            &config,
            None,
        )
        .await
        .unwrap();
        assert!(!ls_sorted(&dest).contains(&"manifest.json".to_string()));
    }
}
