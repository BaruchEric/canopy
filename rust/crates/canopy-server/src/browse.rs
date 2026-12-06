//! The directory picker route (`GET /api/browse`).

use axum::Router;
use axum::http::Method;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use canopy_core::browse::{BrowseError, BrowseOptions, browse_local, browse_remote};
use canopy_core::host::is_ssh_host;
use serde_json::json;
use std::sync::Arc;

use crate::app::AppState;

/// Route registration is kept separate so first-load's route table stays
/// readable while the global gate still supplies caller and origin checks.
pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/browse", any(route))
}

async fn route(method: Method, uri: Uri) -> Response {
    if method == Method::GET {
        read(uri).await
    } else {
        crate::routes::not_found().await
    }
}

// Serialize the listing directly so escaped UTF-16 units from SSH survive
// on the wire. A serde_json::Value string can hold only Unicode scalars.
fn listing_response(listing: &canopy_core::browse::Listing) -> Response {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "application/json;charset=utf-8",
        )],
        serde_json::to_string(listing).expect("listing is serializable"),
    )
        .into_response()
}

/// Handle the directory picker query exactly as the Bun route does.
pub async fn read(uri: Uri) -> Response {
    let path = crate::routes::param(&uri, "path").unwrap_or_else(|| "~".into());
    let host = crate::routes::param(&uri, "host");
    let opts = BrowseOptions {
        hidden: crate::routes::param(&uri, "hidden").as_deref() == Some("1"),
    };
    let Some(host) = host.filter(|host| !host.is_empty()) else {
        return match browse_local(&path, opts).await {
            Ok(listing) => listing_response(&listing),
            Err(error) => {
                crate::routes::bun_json(StatusCode::BAD_REQUEST, json!({ "error": error }))
            }
        };
    };
    if !is_ssh_host(&host) {
        return crate::routes::bun_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "an ssh host alias is needed" }),
        );
    }
    match browse_remote(&host, &path, opts).await {
        Ok(listing) => listing_response(&listing),
        Err(BrowseError::Ssh { host, message }) => crate::routes::bun_json(
            StatusCode::BAD_GATEWAY,
            json!({ "error": format!("ssh {host}: {message}") }),
        ),
        Err(BrowseError::Request(error)) => {
            crate::routes::bun_json(StatusCode::BAD_REQUEST, json!({ "error": error }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    async fn body(response: Response) -> serde_json::Value {
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn local_route_reads_a_scratch_folder_and_maps_bad_paths() {
        let root = tempfile::tempdir().unwrap();
        tokio::fs::create_dir(root.path().join("plain"))
            .await
            .unwrap();
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("path", root.path().to_str().unwrap())
            .finish();
        let uri: Uri = format!("/api/browse?{query}").parse().unwrap();
        let response = read(uri).await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = body(response).await;
        assert_eq!(value["path"], root.path().to_str().unwrap());
        assert_eq!(value["dirs"][0], json!({ "name": "plain", "repo": false }));

        let missing: Uri = "/api/browse?path=%2Fmissing-folder".parse().unwrap();
        let response = read(missing).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            body(response).await["error"],
            "not a folder: /missing-folder"
        );
    }

    #[tokio::test]
    async fn route_rejects_invalid_ssh_alias_before_dialing() {
        let uri: Uri = "/api/browse?host=-oProxyCommand=evil&path=%2F"
            .parse()
            .unwrap();
        let response = read(uri).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body(response).await["error"], "an ssh host alias is needed");
    }

    #[tokio::test]
    async fn non_get_methods_are_not_found() {
        let uri: Uri = "/api/browse?path=%2F".parse().unwrap();
        for method in [Method::HEAD, Method::POST] {
            let response = route(method, uri.clone()).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            assert_eq!(body(response).await["error"], "not found");
        }
    }
}
