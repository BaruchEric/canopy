//! Voice sessions and dictation use backend credentials. The page reports call time.
use crate::{app::AppState, routes::bun_json};
use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use canopy_core::{
    costledger::{append_cost_at, host_of},
    costs::{CostEntry, sane_seconds},
    js::number_of,
    pathx::{join, js_trim},
    transcribe::{TRANSCRIBE_TIMEOUT, TranscribeConfig, hear, transcribe_config},
    types::now_ms,
    voice::VoiceConfig,
    voicelive::LiveConfig,
    voicewire::{DICTATE_MAX, LIVE_OFFER_MAX, VoiceContext, dictation_name, parse_context},
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(crate) struct Voice {
    eleven: Option<VoiceConfig>,
    live: Option<LiveConfig>,
    speech: Option<TranscribeConfig>,
}

impl Voice {
    pub(crate) fn configured(enabled: bool) -> Self {
        if !enabled {
            return Self::default();
        }
        // the keys left the process's env at start (`startenv.rs`)
        let env: HashMap<_, _> = canopy_core::startenv::vars().into_iter().collect();
        Self {
            eleven: VoiceConfig::from_env(&env),
            live: LiveConfig::from_env(&env),
            speech: transcribe_config(&env),
        }
    }
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/voice", get(info).head(missing).fallback(missing))
        .route("/api/voice/session", post(session).fallback(missing))
        .route("/api/voice/live", post(live).fallback(missing))
        .route("/api/voice/ended", post(ended).fallback(missing))
        .route("/api/voice/dictate", post(dictate).fallback(missing))
}

async fn missing() -> Response {
    error(StatusCode::NOT_FOUND, "not found")
}

async fn info(State(s): State<Arc<AppState>>) -> Response {
    bun_json(
        StatusCode::OK,
        json!({"model":s.voice.eleven.as_ref().map(|c| &c.model),"live":s.voice.live.as_ref().map(|c| &c.model),"dictate":s.voice.speech.is_some()}),
    )
}

fn error(status: StatusCode, reason: &str) -> Response {
    bun_json(status, json!({"error":reason}))
}
fn provider(result: Result<Value, String>) -> Response {
    match result {
        Ok(v) => bun_json(StatusCode::OK, v),
        Err(e) => error(StatusCode::BAD_GATEWAY, &e),
    }
}

async fn session(State(s): State<Arc<AppState>>) -> Response {
    let Some(cfg) = &s.voice.eleven else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "voice is off: this backend has no CANOPY_VOICE_KEY",
        );
    };
    provider(cfg.mint().await)
}

fn json_body(bytes: &[u8]) -> Value {
    let text = String::from_utf8_lossy(bytes);
    serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).unwrap_or(Value::Null)
}

async fn live(State(s): State<Arc<AppState>>, req: Request) -> Response {
    let Some(cfg) = &s.voice.live else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "GPT-Live is off: this backend has no CANOPY_LIVE_KEY",
        );
    };
    let Ok(bytes) = to_bytes(req.into_body(), LIVE_OFFER_MAX).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "an offer over 64 KB");
    };
    let data = json_body(&bytes);
    let context = match data.get("context") {
        Some(c) => match parse_context(c) {
            Some(context) => Some(context),
            None => return error(StatusCode::BAD_REQUEST, "invalid voice context"),
        },
        None => None,
    };
    let Some(offer) = data["sdp"].as_str().filter(|s| !js_trim(s).is_empty()) else {
        return error(StatusCode::BAD_REQUEST, "an SDP offer is required");
    };
    provider(cfg.open(offer, context.as_ref()).await)
}

async fn record(
    s: &AppState,
    service: &str,
    provider: &str,
    model: Option<&str>,
    label: &str,
    seconds: Option<f64>,
    context: Option<&VoiceContext<'_>>,
) {
    let repo = context.and_then(|c| c.repo.as_ref());
    let row = CostEntry {
        at: now_ms() as f64,
        service: service.into(),
        provider: provider.into(),
        model: model.map(str::to_owned),
        repo: repo.map(|r| r.path.into()),
        repo_name: repo.map(|r| r.name.into()),
        run: context.and_then(|c| c.chat.as_ref()).map(|c| c.id.into()),
        label: Some(label.into()),
        seconds,
        group: None,
        session: None,
        agent_settings: None,
        action: None,
        flow_step: None,
        usd: None,
        tokens: None,
    };
    if let Err(e) = append_cost_at(&row, &join(&s.config_dir, "costs")).await {
        eprintln!("costs: could not write the ledger: {e}");
    }
}

async fn ended(State(s): State<Arc<AppState>>, req: Request) -> Response {
    let data = to_bytes(req.into_body(), usize::MAX)
        .await
        .map(|b| json_body(&b))
        .unwrap_or(Value::Null);
    let (engine, model) = match data["engine"].as_str() {
        Some("live") => ("openai", s.voice.live.as_ref().map(|c| c.model.as_str())),
        Some("eleven") => (
            "elevenlabs",
            s.voice.eleven.as_ref().map(|c| c.model.as_str()),
        ),
        _ => return error(StatusCode::BAD_REQUEST, "engine is eleven or live"),
    };
    let Some(seconds) = sane_seconds(&data["seconds"]) else {
        return error(StatusCode::BAD_REQUEST, "seconds is a call's length");
    };
    record(
        &s,
        "voice",
        engine,
        model,
        "voice call",
        Some(seconds),
        parse_context(&data["context"]).as_ref(),
    )
    .await;
    bun_json(StatusCode::OK, json!({"ok":true}))
}

async fn dictate(State(s): State<Arc<AppState>>, req: Request) -> Response {
    let Some(cfg) = &s.voice.speech else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "dictation is off: this backend has no CANOPY_TRANSCRIBE_URL",
        );
    };
    let (parts, body) = req.into_parts();
    let Ok(bytes) = to_bytes(body, DICTATE_MAX).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "a clip over 25 MB");
    };
    if bytes.is_empty() {
        return error(StatusCode::BAD_REQUEST, "the clip is empty");
    }
    let media = parts
        .headers
        .get("content-type")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("audio/webm");
    let seconds = form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes())
        .find(|(k, _)| k == "seconds")
        .map_or(0.0, |(_, v)| number_of(&v));
    match hear(
        cfg,
        &bytes,
        dictation_name(media),
        media,
        &canopy_core::outfetch::speech_fetch(),
        TRANSCRIBE_TIMEOUT,
    )
    .await
    {
        Ok(h) => {
            record(
                &s,
                "speech",
                &host_of(&cfg.url),
                Some(&cfg.model),
                "dictation",
                sane_seconds(&json!(seconds)),
                None,
            )
            .await;
            bun_json(StatusCode::OK, json!({"text":h.text}))
        }
        Err(e) => error(StatusCode::BAD_GATEWAY, &e),
    }
}
