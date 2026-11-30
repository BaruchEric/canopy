//! The part of GroupHub that can adopt records without running a member,
//! comparing branches, or dropping a loser's worktree.
use crate::app::AppState;
use crate::group_records::{load, public_group};
use crate::routes::not_ported;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use canopy_core::{js::list_at, jsjson};
use serde_json::{Value, json};
use std::{
    io,
    path::Path,
    sync::{Arc, RwLock},
};

#[derive(Clone)]
pub struct Snapshot {
    pub records: Option<Arc<Vec<Value>>>,
    keeping: bool,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            records: Some(Arc::default()),
            keeping: false,
        }
    }
}

#[derive(Default)]
pub struct Groups(RwLock<Snapshot>);

impl Groups {
    pub fn snapshot(&self) -> Snapshot {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn restore(&self, records: Option<Vec<Value>>, keeping: bool) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = Snapshot {
            records: records.map(Arc::new),
            keeping,
        };
    }

    pub fn member_profile(&self, branch: &Value) -> Option<String> {
        let id = branch["group"].as_str()?;
        let groups = self.snapshot().records?;
        let group = groups.iter().find(|g| g["id"] == id)?;
        let member = list_at(group, "members")
            .iter()
            .find(|m| m["origin"] == branch["id"])?;
        member["profile"]
            .as_str()
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
    }

    pub fn detach(&self) {
        self.0.write().unwrap_or_else(|e| e.into_inner()).keeping = false;
    }
}

/// A terminal group may still have scheduled cleanup. Leave the entire
/// queue to Bun if any group can change it, even if cleanup is due later.
pub fn finished(config_dir: &str) -> io::Result<Vec<Value>> {
    let records = load(&Path::new(config_dir).join("landing/groups"))?;
    records
        .iter()
        .map(|g| {
            let terminal = matches!(g["state"].as_str(), Some("landed" | "dropped"));
            let cleanup = g["keptUntil"].as_object().is_some_and(|k| !k.is_empty());
            if terminal && !cleanup {
                Ok(public_group(g))
            } else {
                Err(io::Error::other("a group still needs its keeper"))
            }
        })
        .collect()
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

async fn route(State(s): State<Arc<AppState>>, method: Method, uri: Uri, body: Bytes) -> Response {
    let path = uri.path();
    let snapshot = s.groups.snapshot();
    if method == Method::GET && path == "/api/groups" {
        return match snapshot.records {
            Some(groups) => Json(jsjson::to_js(&json!(*groups))).into_response(),
            None => not_ported(method, uri).await,
        };
    }
    if method != Method::POST
        || !matches!(
            path,
            "/api/groups/pick" | "/api/groups/review" | "/api/groups/drop"
        )
    {
        return error(StatusCode::NOT_FOUND, "not found");
    }
    let body = match jsjson::parse(&String::from_utf8_lossy(&body)) {
        Ok(Some(v)) => v,
        Ok(None) => return error(StatusCode::BAD_REQUEST, "invalid JSON body"),
        Err(_) => return not_ported(method, uri).await,
    };
    let Some(id) = body["group"].as_str().filter(|s| !s.is_empty()) else {
        return error(StatusCode::BAD_REQUEST, "group is required");
    };
    let Some(groups) = snapshot.records else {
        return not_ported(method, uri).await;
    };
    let Some(group) = groups.iter().find(|g| g["id"] == id) else {
        return error(StatusCode::NOT_FOUND, "no group by that id");
    };
    if !snapshot.keeping {
        return error(StatusCode::SERVICE_UNAVAILABLE, "group owner is not active");
    }
    let member = |id: &str| {
        list_at(group, "members")
            .iter()
            .any(|m| m["run"] == id || m["origin"] == id)
    };
    match path {
        "/api/groups/pick" => match body["run"].as_str() {
            None => error(StatusCode::BAD_REQUEST, "run is required"),
            Some(id) if !member(id) => error(StatusCode::BAD_REQUEST, "run is outside the group"),
            _ => error(
                StatusCode::CONFLICT,
                "only a green ready member may be picked",
            ),
        },
        "/api/groups/review" => error(StatusCode::CONFLICT, "group is not ready to review"),
        _ => {
            if let Some(keep) = body.get("keep") {
                let Some(ids) = keep.as_array().filter(|a| a.iter().all(Value::is_string)) else {
                    return error(StatusCode::BAD_REQUEST, "keep must be a list of member ids");
                };
                if !ids.iter().filter_map(Value::as_str).all(member) {
                    return error(
                        StatusCode::BAD_REQUEST,
                        "keep names a member outside the group",
                    );
                }
            }
            Json(jsjson::to_js(group)).into_response()
        }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/groups", any(route))
        .route("/api/groups/", any(route))
        .route("/api/groups/{*rest}", any(route))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_fix_uses_its_own_groups_recorded_member_profile() {
        let groups = Groups::default();
        groups.restore(Some(vec![
            json!({"id":"other","members":[{"origin":"a","profile":"other-profile"}]}),
            json!({"id":"group","members":[{"origin":"a","profile":"fast"},{"origin":"b","profile":null}]}),
        ]), true);
        assert_eq!(
            groups
                .member_profile(&json!({"group":"group","id":"a"}))
                .as_deref(),
            Some("fast")
        );
        for rec in [
            json!({"group":"group","id":"b"}),
            json!({"group":"unknown","id":"a"}),
            json!({"id":"a"}),
        ] {
            assert_eq!(groups.member_profile(&rec), None);
        }
        groups.detach();
        assert!(!groups.snapshot().keeping);
        assert_eq!(groups.snapshot().records.unwrap().len(), 2);
        groups.restore(Some(vec![]), true);
        assert_eq!(
            groups.member_profile(&json!({"group":"group","id":"a"})),
            None
        );
    }

    #[test]
    fn adoption_requires_every_group_to_be_terminal_and_done_with_cleanup() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("landing/groups");
        std::fs::create_dir_all(&dir).unwrap();
        let root = root.path().to_str().unwrap();
        let mut record = json!({
            "id":"g-00000001", "repoId":"app", "repoPath":"/app", "action":"ask", "note":"job",
            "expectedMembers":1, "members":[{"origin":"origin","run":"run","profile":null}],
            "autoLand":false, "startedAt":0, "state":"dropped"
        });
        let save = |g: &Value| {
            std::fs::write(
                dir.join(format!("{}.json", g["id"].as_str().unwrap())),
                g.to_string(),
            )
            .unwrap()
        };
        save(&record);
        assert_eq!(finished(root).unwrap(), [record.clone()]);
        record["id"] = json!("g-00000002");
        record["state"] = json!("landed");
        record["keptUntil"] = json!({"origin":0});
        save(&record);
        assert!(finished(root).is_err());
        record["keptUntil"] = json!({"origin":9e14});
        save(&record);
        assert!(finished(root).is_err());
        record["keptUntil"] = json!({});
        save(&record);
        assert_eq!(finished(root).unwrap().len(), 2);
        for state in ["working", "scoring", "reviewing", "picked", "needs-you"] {
            record["state"] = json!(state);
            save(&record);
            assert!(finished(root).is_err(), "{state}");
        }
    }
}
