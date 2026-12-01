//! A voice memo into text at intake (`src/core/transcribe.ts`), through any
//! OpenAI-compatible transcription endpoint (`CANOPY_TRANSCRIBE_URL`, a key
//! and a model name beside it). Off with no url, and always off under
//! `NODE_ENV=test`. The request is multipart/form-data with a binary file
//! part, which `shipper::HttpRequest` and its String body cannot carry, so
//! this module has a request of its own, `SpeechRequest`, and the client
//! that sends it is injected: canopy-core has no HTTP.

use crate::clips::js_slice;
use crate::pathx::js_trim;
use crate::shipper::{BoxFuture, HttpResponse};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

#[derive(Clone, PartialEq, Eq)]
pub struct TranscribeConfig {
    /// the server's origin; `/v1/audio/transcriptions` is added
    pub url: String,
    pub key: Option<String>,
    pub model: String,
}

/// The url and the model: a config in a log line or a failed assertion
/// never shows the key.
impl fmt::Debug for TranscribeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TranscribeConfig")
            .field("url", &self.url)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

/// `transcribeConfig()`: None with no url and under `NODE_ENV=test`; the
/// url's trailing slashes dropped, and the model `transcribe` unless
/// `CANOPY_TRANSCRIBE_MODEL` names one.
pub fn transcribe_config(env: &HashMap<String, String>) -> Option<TranscribeConfig> {
    if env.get("NODE_ENV").map(String::as_str) == Some("test") {
        return None;
    }
    let read = |k: &str| -> Option<String> {
        env.get(k)
            .map(|v| js_trim(v))
            .filter(|v| !v.is_empty())
            .map(String::from)
    };
    let url = read("CANOPY_TRANSCRIBE_URL")?;
    Some(TranscribeConfig {
        url: url.trim_end_matches('/').to_string(),
        key: read("CANOPY_TRANSCRIBE_KEY"),
        model: read("CANOPY_TRANSCRIBE_MODEL").unwrap_or_else(|| "transcribe".into()),
    })
}

/// a long memo takes a while; past this the audio is kept untranscribed
pub const TRANSCRIBE_TIMEOUT: u64 = 180_000;

/// What the speech model heard: the words, and the clip's length where it
/// said one (Whisper's `duration` in `verbose_json`), for the cost ledger.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    pub text: String,
    pub seconds: Option<f64>,
}

/// One multipart POST as the injected client sends it: the form's three
/// fields (`file` with its name and type, `model`, `response_format`) and
/// the headers beside it. `multipart_body` writes the body a client sends.
#[derive(Clone, PartialEq, Eq)]
pub struct SpeechRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub file_name: String,
    pub file_type: String,
    pub data: Vec<u8>,
    pub model: String,
    pub response_format: String,
    pub timeout_ms: u64,
}

/// The headers by name only, since one carries the key, and the clip by its
/// size.
impl fmt::Debug for SpeechRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("SpeechRequest")
            .field("url", &self.url)
            .field("headers", &names)
            .field("file_name", &self.file_name)
            .field("file_type", &self.file_type)
            .field("bytes", &self.data.len())
            .field("model", &self.model)
            .field("response_format", &self.response_format)
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

/// The injected client: one `SpeechRequest` out, the answer back, or the
/// words of why none came (nothing listening, the timeout passed).
pub type SpeechFetch =
    Arc<dyn Fn(SpeechRequest) -> BoxFuture<Result<HttpResponse, String>> + Send + Sync>;

/// A part's type as `new File(.., { type })` holds it and a form writes it:
/// in ASCII lower case, and `application/octet-stream` for a type that is
/// empty or has a character outside printable ASCII. The second rule is
/// also what keeps a CR or LF out of the part's header.
fn part_type(media_type: &str) -> String {
    if media_type.is_empty() || !media_type.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        "application/octet-stream".into()
    } else {
        media_type.to_ascii_lowercase()
    }
}

/// One clip to text. Asks for `verbose_json`, which carries the clip's
/// length; a server that refuses that format with a 400 is asked again for
/// plain `json`. A fetch that fails is the fetch's own words, as the
/// TypeScript lets the thrown error through.
pub async fn hear(
    cfg: &TranscribeConfig,
    data: &[u8],
    name: &str,
    media_type: &str,
    fetch: &SpeechFetch,
    timeout_ms: u64,
) -> Result<Heard, String> {
    let ask = |format: &str| {
        fetch(SpeechRequest {
            url: format!("{}/v1/audio/transcriptions", cfg.url),
            headers: match cfg.key.as_deref() {
                Some(key) if !key.is_empty() => {
                    vec![("authorization".into(), format!("Bearer {key}"))]
                }
                _ => Vec::new(),
            },
            file_name: if name.is_empty() { "audio" } else { name }.to_string(),
            file_type: part_type(media_type),
            data: data.to_vec(),
            model: cfg.model.clone(),
            response_format: format.to_string(),
            timeout_ms,
        })
    };
    let mut res = ask("verbose_json").await?;
    if res.status == 400 {
        res = ask("json").await?;
    }
    let text = res.body.as_str();
    if !res.ok() {
        return Err(format!(
            "the speech model answered {}: {}",
            res.status,
            js_slice(js_trim(text), 200)
        ));
    }
    // An answer JavaScript reads and serde_json cannot hold (a lone
    // surrogate escape, a number past f64) is not JSON here.
    let body: Value = serde_json::from_str(text)
        .map_err(|_| "the speech model's answer is not JSON".to_string())?;
    // an array or a bare value has no `text` either
    let Some(words) = body.get("text").and_then(Value::as_str) else {
        return Err("the speech model's answer has no text".into());
    };
    let seconds = body
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|d| d.is_finite() && *d > 0.0);
    Ok(Heard {
        text: js_trim(words).to_string(),
        seconds,
    })
}

pub async fn transcribe(
    cfg: &TranscribeConfig,
    data: &[u8],
    name: &str,
    media_type: &str,
    fetch: &SpeechFetch,
    timeout_ms: u64,
) -> Result<String, String> {
    Ok(hear(cfg, data, name, media_type, fetch, timeout_ms)
        .await?
        .text)
}

/// The speech model as the incubator calls it: a clip, its name and its
/// type in, the words out.
pub type Transcriber =
    Arc<dyn Fn(Vec<u8>, String, String) -> BoxFuture<Result<String, String>> + Send + Sync>;

/// `Transcriber` with the clip's length beside the words.
pub type Hearer =
    Arc<dyn Fn(Vec<u8>, String, String) -> BoxFuture<Result<Heard, String>> + Send + Sync>;

/// `transcriber()`: the config, key and all, stays inside the closure,
/// which has nothing to print or serialize. The TypeScript's default fetch
/// has no stand-in here, so the caller hands its client in.
pub fn transcriber(cfg: Option<TranscribeConfig>, fetch: SpeechFetch) -> Option<Transcriber> {
    let held = cfg?;
    Some(Arc::new(move |data, name, media_type| {
        let held = held.clone();
        let fetch = Arc::clone(&fetch);
        Box::pin(async move {
            transcribe(&held, &data, &name, &media_type, &fetch, TRANSCRIBE_TIMEOUT).await
        })
    }))
}

/// `hearer()`: `transcriber` with the clip's length beside the words.
pub fn hearer(cfg: Option<TranscribeConfig>, fetch: SpeechFetch) -> Option<Hearer> {
    let held = cfg?;
    Some(Arc::new(move |data, name, media_type| {
        let held = held.clone();
        let fetch = Arc::clone(&fetch);
        Box::pin(
            async move { hear(&held, &data, &name, &media_type, &fetch, TRANSCRIBE_TIMEOUT).await },
        )
    }))
}

/// A file's name inside the quotes of a part's header, as a browser (and
/// Bun) escapes it: a quote, a CR and an LF as `%22`, `%0D` and `%0A`.
fn file_name_escaped(name: &str) -> String {
    name.replace('"', "%22")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// A text field's value as a form writes it: every line break a CRLF.
fn crlf(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                out.push_str("\r\n");
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            '\n' => out.push_str("\r\n"),
            other => out.push(other),
        }
    }
    out
}

/// The request's body as multipart/form-data: the fields `file` (with its
/// file name and content type), `model` and `response_format`, in that
/// order, byte for byte what Bun's `fetch` writes for the TypeScript's
/// `FormData`. Answers the content-type header's value, boundary included,
/// and the body. The caller picks a boundary the clip cannot hold, a long
/// random one.
pub fn multipart_body(req: &SpeechRequest, boundary: &str) -> (String, Vec<u8>) {
    let mut body = Vec::with_capacity(req.data.len() + 512);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
            file_name_escaped(&req.file_name),
            part_type(&req.file_type)
        )
        .as_bytes(),
    );
    body.extend_from_slice(&req.data);
    body.extend_from_slice(b"\r\n");
    for (name, value) in [
        ("model", &req.model),
        ("response_format", &req.response_format),
    ] {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{}\r\n",
                crlf(value)
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    /// a stand-in speech server: every request kept in order, each answered by `answer`
    struct Stand {
        seen: Arc<Mutex<Vec<SpeechRequest>>>,
        fetch: SpeechFetch,
    }

    impl Stand {
        /// the response_format of every request, in order
        fn formats(&self) -> Vec<String> {
            self.seen
                .lock()
                .unwrap()
                .iter()
                .map(|r| r.response_format.clone())
                .collect()
        }

        fn last(&self) -> SpeechRequest {
            self.seen.lock().unwrap().last().cloned().unwrap()
        }
    }

    fn stand<A>(answer: A) -> Stand
    where
        A: Fn(&SpeechRequest) -> Result<HttpResponse, String> + Send + Sync + 'static,
    {
        let seen: Arc<Mutex<Vec<SpeechRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let answer = Arc::new(answer);
        let fetch: SpeechFetch = Arc::new({
            let seen = Arc::clone(&seen);
            move |req| {
                let seen = Arc::clone(&seen);
                let answer = Arc::clone(&answer);
                Box::pin(async move {
                    let res = answer(&req);
                    seen.lock().unwrap().push(req);
                    res
                })
            }
        });
        Stand { seen, fetch }
    }

    fn answer_json(v: Value) -> Result<HttpResponse, String> {
        plain(200, &v.to_string())
    }

    fn plain(status: u16, body: &str) -> Result<HttpResponse, String> {
        Ok(HttpResponse {
            status,
            headers: Vec::new(),
            body: body.into(),
        })
    }

    fn cfg() -> TranscribeConfig {
        TranscribeConfig {
            url: "http://speech.test".into(),
            key: Some("k".into()),
            model: "transcribe".into(),
        }
    }

    const AUDIO: [u8; 4] = [1, 2, 3, 4];

    async fn transcribed(s: &Stand, cfg: &TranscribeConfig) -> Result<String, String> {
        transcribe(
            cfg,
            &AUDIO,
            "v.webm",
            "audio/webm",
            &s.fetch,
            TRANSCRIBE_TIMEOUT,
        )
        .await
    }

    async fn heard(s: &Stand) -> Result<Heard, String> {
        hear(
            &cfg(),
            &AUDIO,
            "v.webm",
            "audio/webm",
            &s.fetch,
            TRANSCRIBE_TIMEOUT,
        )
        .await
    }

    #[tokio::test]
    async fn posts_the_file_and_the_model_answers_the_text_trimmed() {
        let s = stand(|_| answer_json(json!({ "text": " hello there " })));
        let text = transcribe(
            &cfg(),
            &AUDIO,
            "voice.webm",
            "audio/webm",
            &s.fetch,
            TRANSCRIBE_TIMEOUT,
        )
        .await;
        assert_eq!(text.as_deref(), Ok("hello there"));
        let sent = s.last();
        assert_eq!(
            sent,
            SpeechRequest {
                url: "http://speech.test/v1/audio/transcriptions".into(),
                headers: vec![("authorization".into(), "Bearer k".into())],
                file_name: "voice.webm".into(),
                file_type: "audio/webm".into(),
                data: vec![1, 2, 3, 4],
                model: "transcribe".into(),
                response_format: "verbose_json".into(),
                timeout_ms: 180_000,
            }
        );
        // the type the client sends, off the raw part header
        let (_, body) = multipart_body(&sent, "b");
        let raw = String::from_utf8_lossy(&body).into_owned();
        assert!(raw.contains("filename=\"voice.webm\"\r\nContent-Type: audio/webm\r\n\r\n"));
    }

    #[tokio::test]
    async fn an_error_status_an_answer_that_is_not_json_or_one_with_no_text_all_throw() {
        let s = stand(|_| plain(404, "model not found"));
        assert_eq!(
            transcribed(&s, &cfg()).await,
            Err("the speech model answered 404: model not found".into())
        );
        let s = stand(|_| plain(200, "<html>"));
        assert_eq!(
            transcribed(&s, &cfg()).await,
            Err("the speech model's answer is not JSON".into())
        );
        let s = stand(|_| answer_json(json!({ "words": [] })));
        assert_eq!(
            transcribed(&s, &cfg()).await,
            Err("the speech model's answer has no text".into())
        );
        // a text that is no string, and JSON that is no object
        for body in [
            r#"{"text":5}"#,
            r#"{"text":null}"#,
            r#"["text"]"#,
            "null",
            "7",
        ] {
            let s = stand(move |_| plain(200, body));
            assert_eq!(
                transcribed(&s, &cfg()).await,
                Err("the speech model's answer has no text".into()),
                "{body}"
            );
        }
        let s = stand(|_| answer_json(json!({ "text": "ok" })));
        assert_eq!(transcribed(&s, &cfg()).await, Ok("ok".into()));
    }

    #[tokio::test]
    async fn the_key_never_shows_in_an_error_message() {
        let secret = "sk-secret-key-123";
        let with_key = TranscribeConfig {
            key: Some(secret.into()),
            ..cfg()
        };
        let s = stand(|_| plain(500, "bad"));
        let err = transcribed(&s, &with_key).await.unwrap_err();
        assert_eq!(err, "the speech model answered 500: bad");
        assert!(!err.contains(secret));
        // the key went out, in its header and nowhere else
        assert_eq!(
            s.last().headers,
            [("authorization".to_string(), format!("Bearer {secret}"))]
        );
        // nothing listening: the client's own words, and nothing added to them
        let down =
            stand(|_| Err("Unable to connect. Is the computer able to access the url?".into()));
        let err2 = transcribed(&down, &with_key).await.unwrap_err();
        assert_eq!(
            err2,
            "Unable to connect. Is the computer able to access the url?"
        );
        assert!(!err2.contains(secret));
    }

    #[tokio::test]
    async fn the_transcriber_never_shows_its_key_when_printed_or_serialized() {
        // A Rust closure has nothing to print or serialize. What can be
        // printed is the config it was made from and the request it sends,
        // and neither shows the key.
        let secret = "sk-secret-key-456";
        let with_key = TranscribeConfig {
            key: Some(secret.into()),
            ..cfg()
        };
        assert!(!format!("{with_key:?}").contains(secret));
        assert!(!format!("{with_key:#?}").contains(secret));
        let s = stand(|_| answer_json(json!({ "text": " hi ", "duration": 1.5 })));
        let t = transcriber(Some(with_key.clone()), Arc::clone(&s.fetch)).unwrap();
        assert_eq!(
            t(AUDIO.to_vec(), "v.webm".into(), "audio/webm".into()).await,
            Ok("hi".into())
        );
        let h = hearer(Some(with_key), Arc::clone(&s.fetch)).unwrap();
        assert_eq!(
            h(AUDIO.to_vec(), "v.webm".into(), "audio/webm".into()).await,
            Ok(Heard {
                text: "hi".into(),
                seconds: Some(1.5)
            })
        );
        let sent = s.last();
        assert_eq!(
            sent.headers,
            [("authorization".to_string(), format!("Bearer {secret}"))]
        );
        assert_eq!(sent.timeout_ms, TRANSCRIBE_TIMEOUT);
        assert!(!format!("{sent:?}").contains(secret));
        assert!(!format!("{sent:#?}").contains(secret));
        // no config, no transcriber
        assert!(transcriber(None, Arc::clone(&s.fetch)).is_none());
        assert!(hearer(None, Arc::clone(&s.fetch)).is_none());
    }

    #[tokio::test]
    async fn asks_for_verbose_json_and_keeps_the_clips_length() {
        let s = stand(|_| answer_json(json!({ "text": " hi ", "duration": 2.71, "segments": [] })));
        assert_eq!(
            heard(&s).await,
            Ok(Heard {
                text: "hi".into(),
                seconds: Some(2.71)
            })
        );
        assert_eq!(s.formats(), ["verbose_json"]);
    }

    #[tokio::test]
    async fn a_server_that_refuses_verbose_json_is_asked_again_for_json_and_its_length_is_unknown()
    {
        let s = stand(|req| {
            if req.response_format == "verbose_json" {
                plain(400, "response_format not supported")
            } else {
                answer_json(json!({ "text": "hi" }))
            }
        });
        assert_eq!(
            heard(&s).await,
            Ok(Heard {
                text: "hi".into(),
                seconds: None
            })
        );
        assert_eq!(s.formats(), ["verbose_json", "json"]);
        // a server that refuses both is the second answer's error
        let s = stand(|req| plain(400, &format!("no {}", req.response_format)));
        assert_eq!(
            heard(&s).await,
            Err("the speech model answered 400: no json".into())
        );
        assert_eq!(s.formats(), ["verbose_json", "json"]);
    }

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn off_without_a_url_and_under_bun_test_the_model_defaults_to_transcribe() {
        assert_eq!(transcribe_config(&env(&[])), None);
        assert_eq!(
            transcribe_config(&env(&[
                ("CANOPY_TRANSCRIBE_URL", "http://x:4000"),
                ("NODE_ENV", "test")
            ])),
            None
        );
        assert_eq!(
            transcribe_config(&env(&[("CANOPY_TRANSCRIBE_URL", "http://x:4000/")])),
            Some(TranscribeConfig {
                url: "http://x:4000".into(),
                key: None,
                model: "transcribe".into()
            })
        );
        assert_eq!(
            transcribe_config(&env(&[
                ("CANOPY_TRANSCRIBE_URL", "http://x:4000"),
                ("CANOPY_TRANSCRIBE_KEY", "k"),
                ("CANOPY_TRANSCRIBE_MODEL", "whisper")
            ])),
            Some(TranscribeConfig {
                url: "http://x:4000".into(),
                key: Some("k".into()),
                model: "whisper".into()
            })
        );
        // a key or a model of spaces only is none
        assert_eq!(
            transcribe_config(&env(&[
                ("CANOPY_TRANSCRIBE_URL", " http://x:4000// "),
                ("CANOPY_TRANSCRIBE_KEY", "  "),
                ("CANOPY_TRANSCRIBE_MODEL", " ")
            ])),
            Some(TranscribeConfig {
                url: "http://x:4000".into(),
                key: None,
                model: "transcribe".into()
            })
        );
    }

    // Below: what the TypeScript's tests get from `fetch`, `File` and a real
    // server, and a Rust port has to pin by hand.

    #[tokio::test]
    async fn an_error_answer_is_trimmed_and_cut_at_200_utf16_units() {
        let long = format!("  \n{}\n ", "x".repeat(300));
        let s = stand(move |_| plain(500, &long));
        assert_eq!(
            heard(&s).await,
            Err(format!(
                "the speech model answered 500: {}",
                "x".repeat(200)
            ))
        );
        // a cut through a pair leaves the half Bun prints as U+FFFD
        let pair = format!("{}😀tail", "x".repeat(199));
        let s = stand(move |_| plain(502, &pair));
        assert_eq!(
            heard(&s).await,
            Err(format!(
                "the speech model answered 502: {}\u{fffd}",
                "x".repeat(199)
            ))
        );
        let s = stand(|_| plain(503, ""));
        assert_eq!(
            heard(&s).await,
            Err("the speech model answered 503: ".into())
        );
    }

    #[tokio::test]
    async fn a_length_counts_only_as_a_finite_number_above_0() {
        for (duration, seconds) in [
            (json!(12), Some(12.0)),
            (json!(0.25), Some(0.25)),
            (json!(0), None),
            (json!(-3.5), None),
            (json!("2.71"), None),
            (json!(null), None),
            (json!(true), None),
        ] {
            let body = json!({ "text": "hi", "duration": duration });
            let s = stand(move |_| answer_json(body.clone()));
            assert_eq!(
                heard(&s).await,
                Ok(Heard {
                    text: "hi".into(),
                    seconds
                }),
                "{duration}"
            );
        }
    }

    #[tokio::test]
    async fn a_clip_with_no_name_type_or_key_goes_out_as_audio_an_octet_stream_and_no_header() {
        let s = stand(|_| answer_json(json!({ "text": "ok" })));
        let no_key = TranscribeConfig { key: None, ..cfg() };
        let said = hear(&no_key, &AUDIO, "", "", &s.fetch, 5_000).await;
        assert_eq!(
            said,
            Ok(Heard {
                text: "ok".into(),
                seconds: None
            })
        );
        let sent = s.last();
        assert_eq!(sent.file_name, "audio");
        assert_eq!(sent.file_type, "application/octet-stream");
        assert!(sent.headers.is_empty());
        assert_eq!(sent.timeout_ms, 5_000);
        // an empty key is no key, as it is falsy in the TypeScript
        let empty_key = TranscribeConfig {
            key: Some(String::new()),
            ..cfg()
        };
        // a type goes out as `File` holds it: lower case, and none at all
        // when a character of it is outside printable ASCII
        hear(
            &empty_key,
            &AUDIO,
            "a.webm",
            "Audio/WebM; codecs=Opus",
            &s.fetch,
            5_000,
        )
        .await
        .unwrap();
        assert!(s.last().headers.is_empty());
        assert_eq!(s.last().file_type, "audio/webm; codecs=opus");
        hear(&cfg(), &AUDIO, "a.webm", "audio/w\u{e9}bm", &s.fetch, 5_000)
            .await
            .unwrap();
        assert_eq!(s.last().file_type, "application/octet-stream");
        hear(
            &cfg(),
            &AUDIO,
            "a.webm",
            "text/plain\r\nX-Evil: 1",
            &s.fetch,
            5_000,
        )
        .await
        .unwrap();
        assert_eq!(s.last().file_type, "application/octet-stream");
    }

    fn request(name: &str, media_type: &str, model: &str) -> SpeechRequest {
        SpeechRequest {
            url: "http://speech.test/v1/audio/transcriptions".into(),
            headers: Vec::new(),
            file_name: name.into(),
            file_type: media_type.into(),
            data: vec![1, 2, 3, 4],
            model: model.into(),
            response_format: "verbose_json".into(),
            timeout_ms: TRANSCRIBE_TIMEOUT,
        }
    }

    #[test]
    fn multipart_body_writes_the_form_byte_for_byte() {
        // the bytes Bun's fetch wrote for this form, its boundary swapped for `XX`
        let (content_type, body) =
            multipart_body(&request("voice.webm", "audio/webm", "transcribe"), "XX");
        assert_eq!(content_type, "multipart/form-data; boundary=XX");
        let wanted: &[u8] = b"--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"voice.webm\"\r\nContent-Type: audio/webm\r\n\r\n\x01\x02\x03\x04\r\n--XX\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ntranscribe\r\n--XX\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\nverbose_json\r\n--XX--\r\n";
        assert_eq!(body, wanted);
        // bytes that are no UTF-8 pass through untouched
        let mut raw = request("v.webm", "audio/webm", "m");
        raw.data = vec![0xff, 0x00, b'\r', b'\n', 0x80];
        let (_, body) = multipart_body(&raw, "XX");
        let head = b"--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"v.webm\"\r\nContent-Type: audio/webm\r\n\r\n";
        assert_eq!(&body[..head.len()], head);
        assert_eq!(
            &body[head.len()..head.len() + 7],
            [0xff, 0x00, b'\r', b'\n', 0x80, b'\r', b'\n']
        );
    }

    #[test]
    fn multipart_body_escapes_the_file_name_and_keeps_a_header_out_of_the_type() {
        // each of these checked against what Bun's fetch wrote
        let part = |req: &SpeechRequest| {
            let (_, body) = multipart_body(req, "XX");
            String::from_utf8(body).unwrap()
        };
        let odd = part(&request(
            "a\"b\r\nc.webm",
            "Audio/WebM; codecs=Opus",
            "line1\nline2\rline3\r\nend",
        ));
        assert!(odd.starts_with(
            "--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a%22b%0D%0Ac.webm\"\r\nContent-Type: audio/webm; codecs=opus\r\n\r\n"
        ));
        // a text field's line breaks all go out as CRLF
        assert!(odd.contains("name=\"model\"\r\n\r\nline1\r\nline2\r\nline3\r\nend\r\n--XX\r\n"));
        // a backslash and a percent stay, and so does a name outside ASCII, as UTF-8
        let kept = part(&request(
            "x\\y%22 m\u{e9}mo \u{1f399}.m4a",
            "audio/mp4",
            "wh\"isper",
        ));
        assert!(kept.contains(
            "filename=\"x\\y%22 m\u{e9}mo \u{1f399}.m4a\"\r\nContent-Type: audio/mp4\r\n"
        ));
        assert!(kept.contains("name=\"model\"\r\n\r\nwh\"isper\r\n"));
        // no type, one outside ASCII, and one carrying a header of its own
        for bad in ["", "audio/w\u{e9}bm", "text/plain\r\nX-Evil: 1"] {
            let text = part(&request("x.bin", bad, "m"));
            assert!(
                text.contains(
                    "filename=\"x.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n"
                ),
                "{bad:?}"
            );
            assert!(!text.contains("X-Evil"), "{bad:?}");
        }
    }
}
