//! ElevenLabs client-secret minting. Only the temporary secret goes to the browser.
use crate::{
    clips::js_slice,
    outfetch,
    pathx::js_trim,
    shipper::{HttpRequest, HttpResponse, RedirectMode},
    voicewire::{CONTRACT, VOICE_MODELS, VOICE_RATE, VOICE_SOCKET},
};
use serde_json::{Value, json};
use std::collections::HashMap;

pub struct VoiceConfig {
    key: String,
    pub model: String,
    voice: String,
    api: String,
}

pub(crate) fn setting<'a>(env: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    env.get(name).map(|s| js_trim(s)).filter(|s| !s.is_empty())
}

impl VoiceConfig {
    pub fn from_env(env: &HashMap<String, String>) -> Option<Self> {
        if env.get("NODE_ENV").is_some_and(|s| s == "test") {
            return None;
        }
        let key = setting(env, "CANOPY_VOICE_KEY")?.to_owned();
        let model = setting(env, "CANOPY_VOICE_MODEL")
            .filter(|m| VOICE_MODELS.contains(m))
            .unwrap_or(VOICE_MODELS[0])
            .to_owned();
        Some(Self {
            key,
            model,
            voice: setting(env, "CANOPY_VOICE_VOICE").unwrap_or("brian").into(),
            api: setting(env, "CANOPY_VOICE_API")
                .unwrap_or("https://api.elevenlabs.io")
                .trim_end_matches('/')
                .into(),
        })
    }

    pub async fn mint(&self) -> Result<Value, String> {
        let body = json!({
            "session": {"type":"realtime","model":self.model,"instructions":CONTRACT.instructions,"output_modalities":["audio"],
                "audio":{"input":{"format":{"type":"audio/pcm","rate":VOICE_RATE},"transcription":{},"turn_detection":{"type":"semantic_vad","eagerness":"medium"}},
                         "output":{"format":{"type":"audio/pcm"},"voice":self.voice}},
                "tools":CONTRACT.tools,"tool_choice":"auto"},
            "expires_after":{"anchor":"created_at","seconds":60}
        });
        let res = post(
            format!("{}/v1/convai/realtime/client_secrets", self.api),
            ("xi-api-key", self.key.clone()),
            body,
            15_000,
        )
        .await?;
        if !res.ok() {
            return Err(format!(
                "ElevenLabs answered {}: {}",
                res.status,
                js_slice(js_trim(&res.body), 200)
            ));
        }
        let data = res.json().ok_or("ElevenLabs' answer is not JSON")?;
        if !data["value"].is_string() || !data["expires_at"].is_number() {
            return Err("ElevenLabs' answer has no client secret".into());
        }
        Ok(
            json!({"socket":VOICE_SOCKET,"model":self.model,"secret":data["value"],"expiresAt":data["expires_at"]}),
        )
    }
}

pub(crate) async fn post(
    url: String,
    auth: (&str, String),
    body: Value,
    timeout_ms: u64,
) -> Result<HttpResponse, String> {
    let req = HttpRequest {
        url,
        method: "POST".into(),
        headers: vec![
            (auth.0.into(), auth.1),
            ("content-type".into(), "application/json".into()),
        ],
        body: Some(body.to_string()),
        timeout_ms,
        redirect: RedirectMode::SameOrigin,
    };
    outfetch::request(req).await.map_err(|e| match e {
        outfetch::Failed::Head(why) | outfetch::Failed::Body { why, .. } => why,
    })
}
