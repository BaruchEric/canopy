//! Exchange the browser's WebRTC offer for the live provider's answer.
use crate::{
    clips::js_slice,
    pathx::js_trim,
    voice::{post, setting},
    voicewire::{CONTRACT, VoiceContext, context_instructions},
};
use serde_json::{Value, json};
use std::collections::HashMap;

pub struct LiveConfig {
    key: String,
    pub model: String,
    voice: String,
    backend: String,
    api: String,
}

impl LiveConfig {
    pub fn from_env(env: &HashMap<String, String>) -> Option<Self> {
        if env.get("NODE_ENV").is_some_and(|s| s == "test") {
            return None;
        }
        Some(Self {
            key: setting(env, "CANOPY_LIVE_KEY")?.into(),
            model: setting(env, "CANOPY_LIVE_MODEL")
                .unwrap_or("gpt-live-1")
                .into(),
            voice: setting(env, "CANOPY_LIVE_VOICE").unwrap_or("marin").into(),
            backend: setting(env, "CANOPY_LIVE_BACKEND")
                .unwrap_or("gpt-6-luna")
                .into(),
            api: setting(env, "CANOPY_LIVE_API")
                .unwrap_or("https://api.openai.com")
                .trim_end_matches('/')
                .into(),
        })
    }
    pub async fn open(
        &self,
        sdp: &str,
        context: Option<&VoiceContext<'_>>,
    ) -> Result<Value, String> {
        let suffix = context_instructions(context);
        let body = json!({"session":{"model":self.model,"instructions":format!("{}{suffix}", CONTRACT.live),"audio":{"output":{"voice":self.voice}},
            "delegation":{"type":"responses","responses":{"model":self.backend,"instructions":format!("{}{suffix}",CONTRACT.backend),
            "tools":CONTRACT.tools,"tool_choice":"auto","parallel_tool_calls":false,"reasoning":{"effort":"low"},"max_output_tokens":400}}},
            "transport":{"type":"webrtc","sdp":sdp}});
        let res = post(
            format!("{}/v1/live/sessions", self.api),
            ("authorization", format!("Bearer {}", self.key)),
            body,
            20_000,
        )
        .await?;
        if !res.ok() {
            let data = res.json();
            let reason = data
                .as_ref()
                .and_then(|d| d["error"]["message"].as_str())
                .unwrap_or_else(|| js_trim(&res.body));
            return Err(format!(
                "OpenAI answered {}: {}",
                res.status,
                js_slice(reason, 200)
            ));
        }
        let data = res.json().ok_or("OpenAI's answer is not JSON")?;
        let id = data["session"]["id"].as_str();
        let answer = data["transport"]["sdp"]
            .as_str()
            .filter(|s| !js_trim(s).is_empty());
        match (id, answer) {
            (Some(id), Some(sdp)) => Ok(json!({"id":id,"sdp":sdp})),
            _ => Err("OpenAI's answer has no SDP".into()),
        }
    }
}
