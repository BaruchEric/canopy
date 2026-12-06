//! HTTP key controls for a reader. The key itself stays in memory.
use crate::{
    app::AppState,
    secret_reads::{reader_elsewhere, reply},
};
use axum::{
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use canopy_auth::Req;
use serde_json::{Value, json};

fn scan_refusal(body: &Value) -> Option<&'static str> {
    let terms = &body["match"];
    if !terms.is_null()
        && !terms.as_array().is_some_and(|terms| {
            terms.len() <= 32
                && terms.iter().all(|v| {
                    v.as_str()
                        .is_some_and(|s| !s.is_empty() && canopy_core::pathx::js_len(s) <= 256)
                })
        })
    {
        return Some("match is a list of up to 32 texts");
    }
    let offset = &body["offset"];
    if !offset.is_null()
        && !offset
            .as_f64()
            .is_some_and(|n| n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&n))
    {
        return Some("offset is a whole number, 0 or more");
    }
    None
}

fn same_origin(headers: &HeaderMap) -> bool {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|v| v != "same-origin" && v != "none")
    {
        return false;
    }
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Ok(request) = Req::from_target("POST", host, "/") else {
        return false;
    };
    match headers.get(header::ORIGIN) {
        None => matches!(request.hostname(), "localhost" | "127.0.0.1" | "[::1]"),
        Some(origin) => origin
            .to_str()
            .ok()
            .and_then(|v| Req::new("POST", v).ok())
            .is_some_and(|origin| !origin.host().is_empty() && origin.host() == request.host()),
    }
}

pub(crate) async fn handle(
    s: &AppState,
    path: &str,
    headers: &HeaderMap,
    body: &Value,
    origin: &str,
) -> Response {
    let reader = &s.secret_reader;
    if path == "/api/secrets/pull" {
        reader.pull().await;
        return reply(StatusCode::OK, reader.announce(origin, &s.events).await);
    }
    if path == "/api/secrets/scan" {
        if let Some(error) = scan_refusal(body) {
            return reply(StatusCode::BAD_REQUEST, json!({"error":error}));
        }
        let match_terms: Vec<String> = body["match"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let offset = body["offset"].as_u64().unwrap_or(0) as usize;
        return match reader.proposals(&match_terms, offset, &s.root).await {
            Ok(out) => reply(StatusCode::OK, out),
            Err(error) => reply(StatusCode::CONFLICT, json!({"error":error})),
        };
    }
    if path == "/api/secrets/take" {
        let field = |key: &str| body[key].as_str().filter(|v| !v.is_empty());
        let (Some(id), Some(key)) = (field("id"), field("key")) else {
            return reply(
                StatusCode::BAD_REQUEST,
                json!({"error":"take needs a sink id and a key"}),
            );
        };
        return match reader.take(id, key).await {
            Ok(proposal) => reply(StatusCode::OK, proposal),
            Err(error) => reply(StatusCode::BAD_REQUEST, json!({"error":error})),
        };
    }
    if !matches!(
        path,
        "/api/secrets/lock" | "/api/secrets/unlock" | "/api/secrets/key" | "/api/secrets/forget"
    ) {
        return reader_elsewhere(origin);
    }
    if !same_origin(headers) {
        return reply(
            StatusCode::FORBIDDEN,
            json!({"error":"this machine's key answers only its own page or its own terminal"}),
        );
    }
    let result = reader.key_action(path, body).await;
    reader.announce(origin, &s.events).await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_controls_check_the_page_or_loopback_terminal() {
        let mut h = HeaderMap::new();
        assert!(!same_origin(&h));
        for addr in ["localhost:3456", "127.0.0.1", "[::1]:443"] {
            h.insert(header::HOST, addr.parse().unwrap());
            assert!(same_origin(&h));
        }
        h.insert(header::HOST, "mini.test".parse().unwrap());
        assert!(!same_origin(&h));
        h.insert(header::ORIGIN, "https://mini.test".parse().unwrap());
        assert!(same_origin(&h));
        h.insert("sec-fetch-site", "cross-site".parse().unwrap());
        assert!(!same_origin(&h));
        h.remove("sec-fetch-site");
        h.insert(header::ORIGIN, "https://mini.test:999".parse().unwrap());
        assert!(!same_origin(&h));
    }
}
