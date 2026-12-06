//! Apply a verified snapshot to the sinks owned by this backend.
use canopy_core::{
    applied::{read_applied, write_applied},
    kit::parse_kit,
    secretfile::SecretFile,
    sinks::repo_refusal,
    sinkssh::{RemoteSinks, ssh_sinks},
    sinksync::{FileIo, Pruned, SinkState, SinkSync, mcp_env_keep, prune_mcp_env, waiting_state},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Default)]
pub(super) struct SinkPass {
    pub at: Option<String>,
    pub states: BTreeMap<String, SinkState>,
    pub retry: bool,
    pub machines: BTreeSet<String>,
    seen: BTreeSet<String>,
}

pub(super) async fn remotes(backend: &str) -> Vec<RemoteSinks> {
    let Some(manifest) = tokio::fs::read(crate::settings_reads::kit_path())
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .and_then(|raw| parse_kit(&raw).ok())
    else {
        return vec![];
    };
    manifest
        .machines
        .into_iter()
        .filter(|m| {
            m.backend.as_deref() != Some(backend)
                && m.via.as_deref() == Some(backend)
                && m.dev.is_some()
        })
        .filter_map(|m| Some(ssh_sinks(&m.name, &m.ssh?)))
        .collect()
}

pub(super) struct Context<'a> {
    pub machine: &'a str,
    pub roots: &'a [String],
    pub applied_path: &'a Path,
    pub mcp_dir: Option<&'a str>,
    pub remotes: &'a [RemoteSinks],
}

impl SinkPass {
    pub async fn apply(
        &mut self,
        file: &SecretFile,
        head: Option<&str>,
        identity: Option<&str>,
        ctx: Context<'_>,
    ) -> Result<(), String> {
        let mut applied = read_applied(ctx.applied_path).await;
        let mut states = BTreeMap::new();
        for (id, sink) in file
            .sinks
            .iter()
            .filter(|(_, sink)| sink.machine == ctx.machine)
        {
            let state = match identity {
                None => waiting_state(sink),
                Some(identity) => {
                    SinkSync {
                        file,
                        id,
                        sink,
                        identity,
                        refusal: repo_refusal(&sink.path, ctx.roots).await.as_deref(),
                        notes: true,
                    }
                    .sync(&mut applied, &FileIo)
                    .await
                }
            };
            states.insert(id.clone(), state);
        }
        let mut prunes = vec![];
        let mut retry = false;
        for remote in ctx.remotes {
            let sinks: Vec<_> = file
                .sinks
                .iter()
                .filter(|(_, s)| s.machine == remote.machine)
                .collect();
            if sinks.is_empty() && !self.seen.contains(&remote.machine) {
                continue;
            }
            let Some(identity) = identity else {
                for (id, sink) in sinks {
                    states.insert(id.clone(), waiting_state(sink));
                }
                continue;
            };
            match remote.probe().await {
                Err(why) => {
                    retry = true;
                    for (id, _) in sinks {
                        states.insert(
                            id.clone(),
                            SinkState {
                                error: Some(format!("{} is away: {why}", remote.machine)),
                                ..Default::default()
                            },
                        );
                    }
                }
                Ok(home) => {
                    self.seen.insert(remote.machine.clone());
                    for (id, sink) in sinks {
                        let state = SinkSync {
                            file,
                            id,
                            sink,
                            identity,
                            refusal: remote.refusal(&sink.path).await.as_deref(),
                            notes: true,
                        }
                        .sync(&mut applied, &remote.io)
                        .await;
                        states.insert(id.clone(), state);
                    }
                    prunes.push((
                        remote,
                        format!("{}/.claude/mcp-env", home.trim_end_matches('/')),
                    ));
                }
            }
        }
        if identity.is_some() {
            applied.retain(|id, _| states.contains_key(id));
            write_applied(ctx.applied_path, &applied)
                .await
                .map_err(|e| e.to_string())?;
        }
        self.at = head.map(str::to_owned);
        self.states = states;
        self.retry = retry;
        self.machines = ctx.remotes.iter().map(|r| r.machine.clone()).collect();
        if let Some(dir) = ctx.mcp_dir {
            report(
                dir,
                "",
                prune_mcp_env(dir, &mcp_env_keep(file, ctx.machine, dir)).await,
            );
        }
        for (remote, dir) in prunes {
            let result = remote
                .prune(&dir, &mcp_env_keep(file, &remote.machine, &dir))
                .await;
            report(&dir, &format!(" on {}", remote.machine), result);
        }
        Ok(())
    }
}

fn report(dir: &str, suffix: &str, result: Pruned) {
    for name in result.removed {
        eprintln!("secrets: removed {dir}/{name}{suffix}, which no sink names");
    }
    for name in result.failed {
        eprintln!("secrets: could not remove {dir}/{name}{suffix}, which no sink names");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::{
        secretcrypt::{new_identity, seal_value},
        secretfile::{SecretEntry, SinkDef, empty_file},
    };
    use std::fs;

    #[tokio::test]
    async fn lock_preserves_sink_contents_and_a_revoke_prunes_only_managed_files() {
        let dir = tempfile::tempdir().unwrap();
        let (identity, recipient) = new_identity();
        let mut file = empty_file(&[("mac", &recipient)]);
        let stamp = "2026-12-01T12:00:00.000Z";
        file.secrets.push((
            "example".into(),
            SecretEntry {
                description: String::new(),
                tags: vec![],
                created: stamp.into(),
                rotated: stamp.into(),
                to: vec![],
                allow: vec![],
                value: seal_value("example", "fixture", stamp, &[recipient]).unwrap(),
            },
        ));
        let mcp = dir.path().join("mcp-env");
        fs::create_dir(&mcp).unwrap();
        let sink = mcp.join("sample.env");
        file.sinks.push((
            "sample".into(),
            SinkDef {
                path: sink.to_str().unwrap().into(),
                machine: "mac".into(),
                format: "dotenv".into(),
                keys: vec![("KEY".into(), "example".into())],
                restart: None,
            },
        ));
        let applied = dir.path().join("applied.json");
        let ctx = || Context {
            machine: "mac",
            roots: &[],
            applied_path: &applied,
            mcp_dir: mcp.to_str(),
            remotes: &[],
        };
        let mut pass = SinkPass::default();
        pass.apply(&file, Some("one"), None, ctx()).await.unwrap();
        assert_eq!(pass.states["sample"].state["KEY"], "waiting");
        assert!(!applied.exists() && !sink.exists());
        pass.apply(&file, Some("one"), Some(&identity), ctx())
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(&sink).unwrap(), "KEY=fixture\n");
        fs::write(&sink, "KEY=hand\n").unwrap();
        pass.apply(&file, Some("two"), None, ctx()).await.unwrap();
        assert_eq!(fs::read_to_string(&sink).unwrap(), "KEY=hand\n");
        assert_eq!(pass.at.as_deref(), Some("two"));
        file.sinks.clear();
        fs::write(mcp.join("notes.txt"), "keep").unwrap();
        pass.apply(&file, Some("three"), None, ctx()).await.unwrap();
        assert!(!sink.exists());
        assert_eq!(fs::read_to_string(mcp.join("notes.txt")).unwrap(), "keep");
    }

    #[tokio::test]
    async fn a_locked_remote_waits_without_connecting_and_an_away_remote_is_retried() {
        use canopy_core::{exec::ExecResult, sinkssh::ssh_sinks_with};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("applied.json");
        let mut file = empty_file(&[]);
        file.sinks.push((
            "remote".into(),
            SinkDef {
                machine: "fixture".into(),
                path: "/fixture/a.env".into(),
                format: "dotenv".into(),
                keys: vec![("EXAMPLE".into(), "sample".into())],
                restart: None,
            },
        ));
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let remote = ssh_sinks_with("fixture", "unused", move |_, _, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            async {
                ExecResult {
                    code: 1,
                    stdout: String::new(),
                    stderr: "offline".into(),
                }
            }
        });
        let remotes = [remote];
        let ctx = || Context {
            machine: "mac",
            roots: &[],
            applied_path: &path,
            mcp_dir: None,
            remotes: &remotes,
        };
        let mut pass = SinkPass::default();
        pass.apply(&file, Some("one"), None, ctx()).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(pass.states["remote"].state["EXAMPLE"], "waiting");
        pass.apply(&file, Some("one"), Some(&new_identity().0), ctx())
            .await
            .unwrap();
        assert!(pass.retry);
        assert!(
            pass.states["remote"]
                .error
                .as_ref()
                .unwrap()
                .contains("fixture is away")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
