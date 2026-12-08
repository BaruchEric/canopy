//! The port listing used by the in-app browser.
use crate::app::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use canopy_core::ports::{
    Listening, RepoPath, TreeFolder, listening_ports, may_serve_http, repo_of_cwd, tree_of_port,
};
use canopy_core::preview::{parse_port_range, parse_preview_host, parse_preview_public};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

use crate::preview::PreviewProxy;

pub(crate) struct PreviewSettings {
    slots: Vec<u16>,
    public: Option<String>,
    host: Option<String>,
    own: AtomicU16,
    proxy: Arc<PreviewProxy>,
}

impl PreviewSettings {
    fn new(range: Option<&str>, public: Option<&str>, host: Option<&str>) -> Self {
        let slots = parse_port_range(range);
        let public = parse_preview_public(public).map(str::to_owned);
        Self {
            proxy: PreviewProxy::new(slots.clone(), public.clone()),
            slots,
            public,
            host: parse_preview_host(host).map(str::to_owned),
            own: AtomicU16::new(0),
        }
    }

    pub(crate) fn from_env() -> Self {
        Self::new(
            std::env::var("CANOPY_PREVIEW_PORTS").ok().as_deref(),
            std::env::var("CANOPY_PREVIEW_PUBLIC").ok().as_deref(),
            std::env::var("CANOPY_PREVIEW_HOST").ok().as_deref(),
        )
    }

    pub(crate) fn bound(&self, port: u16) {
        self.own.store(port, Ordering::Relaxed);
        self.proxy.bound(port);
    }

    pub(crate) fn configure(&self, bind: &str, open: bool) {
        self.proxy.configure(bind, open);
    }

    pub(crate) fn set_persist_path(&self, config_dir: &str) {
        self.proxy.set_persist_path(config_dir);
    }

    pub(crate) fn reserved(&self) -> Vec<u16> {
        self.proxy.reserved()
    }

    pub(crate) fn host(&self) -> Option<&str> {
        self.host.as_deref()
    }

    pub(crate) fn enabled(&self) -> bool {
        !self.slots.is_empty()
    }

    pub(crate) async fn serve(&self, port: u16) -> Option<u16> {
        self.proxy.serve(port).await
    }

    pub(crate) async fn restore_saved(&self) -> Vec<u16> {
        self.proxy.restore_saved().await
    }

    pub(crate) async fn reopened_line(&self, opened: &[u16]) -> String {
        self.proxy.reopened_line(opened).await
    }

    pub(crate) async fn stop(&self) {
        self.proxy.stop().await;
    }

    fn listing(&self, listeners: &[Listening], repos: &[RepoPath], trees: &[TreeFolder]) -> Value {
        let enabled = !self.slots.is_empty();
        let own = self.own.load(Ordering::Relaxed);
        let ports: Vec<_> = listeners
            .iter()
            .filter(|l| {
                !(enabled && (l.port == own || self.slots.contains(&l.port)))
                    && may_serve_http(l.command.as_deref())
            })
            .map(|l| {
                let mut row = json!({"port":l.port});
                if let Some(command) = &l.command
                    && !command.is_empty()
                {
                    row["command"] = command.as_str().into();
                }
                if let Some(repo) = repo_of_cwd(l.cwd.as_deref(), repos) {
                    row["repo"] = repo.into();
                } else if let Some(tree) = tree_of_port(l.port, l.cwd.as_deref(), trees) {
                    row["tree"] = json!({"repo":tree.repo,"name":tree.name});
                }
                row
            })
            .collect();
        let mut out = json!({"ports":ports, "slots":self.slots});
        if enabled {
            if let Some(public) = &self.public {
                out["public"] = public.as_str().into();
            }
            if let Some(host) = &self.host {
                out["host"] = host.as_str().into();
            }
        }
        out
    }
}

pub(crate) async fn get(State(s): State<Arc<AppState>>) -> Response {
    let repos: Vec<_> = s
        .result
        .read()
        .await
        .repos
        .iter()
        .filter(|r| r.host.is_none() && r.forge.is_none())
        .map(|r| RepoPath::new(&r.id, &r.path))
        .collect();
    let mut trees = s.tasks.lock().await.tree_holds();
    let landing = s.landing.info();
    for run in landing["runs"].as_array().into_iter().flatten() {
        if let (Some(repo), Some(dir), Some(branch)) = (
            run["repoId"].as_str(),
            run["dir"].as_str(),
            run["branch"].as_str(),
        ) {
            trees.push(TreeFolder::new(repo, dir, branch));
        }
    }
    crate::routes::bun_json(
        StatusCode::OK,
        s.preview.listing(&listening_ports().await, &repos, &trees),
    )
}

/// A preview refused, as index.ts's `json()` gives it.
fn refuse(status: StatusCode, error: &str) -> Response {
    crate::routes::bun_json(status, json!({ "error": error }))
}

pub(crate) async fn preview(State(s): State<Arc<AppState>>, body: axum::body::Bytes) -> Response {
    if s.preview.slots.is_empty() {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "previews are off (CANOPY_PREVIEW_PORTS)",
        );
    }
    let body = match crate::routes::object_body(&body) {
        Ok(body) => body,
        Err(_) => {
            return refuse(
                StatusCode::BAD_REQUEST,
                "a port to preview is needed (not canopy's own)",
            );
        }
    };
    let Some(port) = body
        .get("port")
        .and_then(|value| canopy_core::preview::previewable(value, &s.preview.reserved()))
    else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "a port to preview is needed (not canopy's own)",
        );
    };
    let Some(slot) = s.preview.serve(port).await else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "no preview port could be opened",
        );
    };
    crate::routes::bun_json(StatusCode::OK, json!({ "slot": slot, "port": port }))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn listener(port: u16, command: &str, cwd: &str) -> Listening {
        Listening {
            port,
            command: Some(command.into()),
            cwd: Some(cwd.into()),
            host: "127.0.0.1".into(),
            pid: Some(42),
        }
    }

    #[test]
    fn port_list_matches_local_repos_before_trees_and_hides_reserved_listeners() {
        let config = PreviewSettings::new(
            Some("7861,7863"),
            Some("https://p{slot}.example/"),
            Some("100.64.2.3"),
        );
        config.bound(8123);
        let listeners = [
            listener(3000, "bun", "/app/sub"),
            listener(3001, "node", "/outside"),
            listener(3002, "postgres", "/app"),
            listener(7861, "bun", "/outside"),
            listener(8123, "canopy", "/app"),
        ];
        let mut tree = TreeFolder::new("other", "/tree", "topic");
        tree.ports = vec![3000, 3001];
        tree.task = Some("dev".into());
        assert_eq!(
            config.listing(&listeners, &[RepoPath::new("local", "/app")], &[tree]),
            json!({
                "ports":[{"port":3000,"command":"bun","repo":"local"},{"port":3001,"command":"node","tree":{"repo":"other","name":"dev · topic"}}],
                "slots":[7861,7863],"public":"https://p{slot}.example","host":"100.64.2.3"
            })
        );
        let off = PreviewSettings::new(
            Some("off"),
            Some("https://p{slot}.example"),
            Some("100.64.2.3"),
        );
        off.bound(8123);
        assert_eq!(
            off.listing(&listeners[4..], &[], &[]),
            json!({"ports":[{"port":8123,"command":"canopy"}],"slots":[]})
        );
    }
}
