//! The card's archive, star and harness toggles. These are path marks, so
//! they apply to a forge-only card as well as to a checkout.
use crate::{
    app::AppState,
    gate::GateCaller,
    routes::{bun_json, repo_of},
};
use axum::{
    Extension,
    body::Bytes,
    extract::State,
    http::{StatusCode, Uri},
    response::Response,
};
use canopy_core::repo_marks::Mark;
use serde_json::{Value, json};
use std::sync::{Arc, atomic::Ordering};

pub async fn write(
    State(s): State<Arc<AppState>>,
    caller: Option<Extension<GateCaller>>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let repo = match repo_of(&s, &uri, caller.as_ref()).await {
        Ok(repo) => repo,
        Err(res) => return *res,
    };
    let mark = match uri.path() {
        "/api/repos/archive" => Mark::Archived,
        "/api/repos/favorite" => Mark::Favorite,
        "/api/repos/harness" => Mark::Harness,
        _ => unreachable!("registered repo mark"),
    };
    let Some(on) = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v[mark.field()].as_bool())
    else {
        return bun_json(
            StatusCode::BAD_REQUEST,
            json!({"error":format!("{} must be true or false",mark.field())}),
        );
    };
    let state = Arc::clone(&s);
    // Complete the durable write and board update even if the browser leaves.
    // Holding the board's write guard keeps simultaneous changes in disk order.
    match tokio::spawn(async move {
        let mut board = state.result.write().await;
        let path = repo.path;
        let dir = state.config_dir.clone();
        tokio::task::spawn_blocking(move || mark.save(&dir, &path, on))
            .await
            .map_err(|e| e.to_string())??;
        state.mark_revision.fetch_add(1, Ordering::Relaxed);
        let Some(card) = board.repos.iter_mut().find(|r| r.id == repo.id) else {
            return Ok(bun_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("unknown repo: {}",repo.id)}),
            ));
        };
        mark.apply(card, on);
        let _ = state
            .events
            .send(json!({"type":"repo","repo":card}).to_string());
        Ok::<_, String>(bun_json(StatusCode::OK, json!(card)))
    })
    .await
    {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => bun_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":error})),
        Err(error) => bun_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":error.to_string()}),
        ),
    }
}
