//! Sentry's issue resolution request after a trigger's fix lands.
use canopy_core::js::encode_uri_component;
use canopy_core::shipper::{HttpRequest, RedirectMode};

pub(super) async fn resolve(
    api: &str,
    org: Option<&str>,
    key: &str,
    token: &str,
) -> Result<(), String> {
    let scope = org
        .filter(|name| !name.is_empty())
        .map(|name| format!("organizations/{}/", encode_uri_component(name)))
        .unwrap_or_default();
    let response = crate::outfetch::fetch()(HttpRequest {
        url: format!("{api}/api/0/{scope}issues/{}/", encode_uri_component(key)),
        method: "PUT".into(),
        headers: vec![
            ("authorization".into(), format!("Bearer {token}")),
            ("content-type".into(), "application/json".into()),
        ],
        body: Some(r#"{"status":"resolved"}"#.into()),
        redirect: RedirectMode::Follow,
        timeout_ms: 15_000,
    })
    .await?;
    if response.ok() {
        Ok(())
    } else {
        Err(format!("Sentry answered {}", response.status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::Request, http::StatusCode, routing::put};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn resolves_through_the_organization_or_legacy_path_and_reports_http_errors() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        let (tx, mut received) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new().fallback(put(move |req: Request| {
            let tx = tx.clone();
            async move {
                let (parts, body) = req.into_parts();
                let path = parts.uri.path().to_owned();
                let status = if path.contains("organizations/") {
                    StatusCode::NO_CONTENT
                } else {
                    StatusCode::FORBIDDEN
                };
                let bytes = axum::body::to_bytes(body, 1024).await.unwrap();
                tx.send((path, parts.headers, bytes)).unwrap();
                status
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        assert_eq!(
            resolve(&api, Some("our org"), "42/3", "fixture").await,
            Ok(())
        );
        assert_eq!(
            resolve(&api, None, "42", "fixture").await,
            Err("Sentry answered 403".into())
        );
        for expected in [
            "/api/0/organizations/our%20org/issues/42%2F3/",
            "/api/0/issues/42/",
        ] {
            let (path, headers, body) = received.recv().await.unwrap();
            assert_eq!(path, expected);
            assert_eq!(headers["authorization"], "Bearer fixture");
            assert_eq!(headers["content-type"], "application/json");
            assert_eq!(body.as_ref(), br#"{"status":"resolved"}"#);
        }
        server.abort();
    }
}
