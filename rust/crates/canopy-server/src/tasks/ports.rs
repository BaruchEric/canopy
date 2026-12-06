//! Discover the port of a running worktree task that chose its own listener.
use super::*;
use canopy_core::ports::{Listening, TreeFolder, port_under};
use futures_util::future::BoxFuture;

pub(super) type ListenerRead = Arc<dyn Fn() -> BoxFuture<'static, Vec<Listening>> + Send + Sync>;

impl TaskHub {
    pub(super) async fn listening(&self) -> Vec<Listening> {
        match &self.listeners {
            Some(read) => read().await,
            None => Vec::new(),
        }
    }

    pub(crate) fn tree_holds(&self) -> Vec<TreeFolder> {
        self.state
            .iter()
            .filter_map(|(id, rec)| {
                let tree = &rec["tree"];
                if !actions::up_record(self, id, rec) {
                    return None;
                }
                let mut folder = TreeFolder::new(
                    rec["repoId"].as_str()?,
                    tree["dir"].as_str()?,
                    tree["branch"].as_str()?,
                );
                folder.task = rec["name"].as_str().map(str::to_owned);
                folder.ports = if rec["ports"].is_array() {
                    ports_of(rec)
                } else {
                    self.read_ports.get(id).copied().into_iter().collect()
                };
                Some(folder)
            })
            .collect()
    }

    pub(super) async fn read_tree_ports(&mut self, now: u64) {
        self.read_ports.retain(|id, _| self.state.contains_key(id));
        if self.listeners.is_none() || now < self.read_ports_at {
            return;
        }
        let waiting: Vec<_> = self
            .state
            .iter()
            .filter_map(|(id, rec)| {
                (rec["ports"].is_null()
                    && !self.read_ports.contains_key(id)
                    && self.panes.get(id).is_some_and(|p| !p.dead))
                .then_some(())?;
                Some((
                    id.clone(),
                    rec["path"].as_str()?.to_owned(),
                    rec["tree"]["dir"].as_str()?.to_owned(),
                ))
            })
            .collect();
        if waiting.is_empty() {
            return;
        }
        self.read_ports_at = now.saturating_add(TASK_TIMINGS.read_back);
        let listeners = self.listening().await;
        for (id, path, dir) in waiting {
            let folder = tokio::fs::canonicalize(&dir)
                .await
                .unwrap_or_else(|_| dir.into());
            if let Some(port) = port_under(&listeners, &folder.to_string_lossy()) {
                self.read_ports.insert(id, port);
                self.changed.insert(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn discovered_worktree_port_is_throttled_and_local_to_the_live_task() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().canonicalize().unwrap();
        let tree = path.join("worktree");
        std::fs::create_dir(&tree).unwrap();
        let link = path.join("link");
        std::os::unix::fs::symlink(&tree, &link).unwrap();
        let dir = link.to_str().unwrap();
        let id = canopy_core::taskrun::task_term_id(dir, "dev");
        let mut hub = TaskHub::new(TaskHubDeps {
            config_dir: path.join("config").to_string_lossy().into_owned(),
            tmux: None,
            runner: Arc::new(RealTaskRun),
            viewers: Arc::new(|_| vec![]),
            ports: None,
        });
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let called = calls.clone();
        hub.listeners = Some(Arc::new(move || {
            let call = called.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let cwd = tree.join("ui").to_string_lossy().into_owned();
            Box::pin(async move {
                if call == 0 {
                    return vec![];
                }
                vec![Listening {
                    port: 5174,
                    host: "127.0.0.1".into(),
                    command: Some("node".into()),
                    pid: None,
                    cwd: Some(cwd),
                }]
            })
        }));
        hub.state.insert(id.clone(), json!({"name":"dev","path":"/app","repoId":"app","want":"running","tree":{"dir":dir,"branch":"feature","id":"abc"}}));
        hub.panes.insert(
            id.clone(),
            TaskPane {
                term_id: id.clone(),
                repo_id: "app".into(),
                path: "/app".into(),
                tree: Some(dir.into()),
                task: "dev".into(),
                created_at: 1,
                dead: false,
                code: None,
            },
        );
        hub.read_tree_ports(1).await;
        hub.read_tree_ports(2).await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert!(hub.tree_holds()[0].ports.is_empty());
        hub.read_tree_ports(1 + TASK_TIMINGS.read_back).await;
        assert_eq!(hub.tree_holds()[0].ports, [5174]);
        assert!(hub.changed.contains("/app"));
        assert!(hub.state[&id].get("ports").is_none());
        let repo = Repo {
            id: "app".into(),
            path: "/app".into(),
            ..Default::default()
        };
        assert_eq!(
            hub.info(
                &repo,
                &json!({"name":"dev"}),
                None,
                Some(&hub.state[&id]["tree"])
            )["port"],
            5174
        );
        hub.accept_listing(vec![], 1234).await;
        assert!(hub.tree_holds().is_empty());
        assert!(!hub.read_ports.contains_key(&id));
    }
}
