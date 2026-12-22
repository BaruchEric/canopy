//! Firebase Cloud Messaging, which reaches the Android app (FR-093). Web push cannot reach
//! a web view, so a phone's subscription holds an FCM token and the backend sends through
//! Google's HTTP v1 API. Google can read what a push carries, which Eric accepted.
//!
//! The service account's key is a file under `push/` in the backend's config dir. It never
//! goes into an error, a log or an answer. Everything here is a pure function: canopy-server's
//! hub reads the file and makes the calls.

use crate::push::{PUSH_BYTES, PUSH_TTL, PushNote, push_payload};
use crate::webpush::{PushOutcome, b64url, unb64url};
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde_json::{Value, json};

/// Google's token endpoint. The key file names one too, and that is not read: a file that
/// named another host would send it a signed assertion.
pub const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
const GRANT: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
/// How long an assertion holds, in seconds. Google refuses more than an hour.
const ASSERTION_LIFE: i64 = 3600;
/// How long before its end an access token is asked for again, in milliseconds.
const TOKEN_MARGIN: i64 = 300_000;

/// What the sender needs of a service account's key file. It holds the private key, so it
/// has no Debug.
#[derive(Clone, PartialEq, Eq)]
pub struct FcmKey {
    pub project: String,
    email: String,
    pkcs8: Vec<u8>,
}

/// An access token and when to stop using it. It has no Debug either.
#[derive(Clone)]
pub struct FcmAccess {
    pub token: String,
    pub until: i64,
}

fn is_project(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Reads a service account's key file. The errors name a field and never its value.
pub fn parse_key(text: &str) -> Result<FcmKey, String> {
    let file: Value = serde_json::from_str(text).map_err(|_| "it is not JSON".to_string())?;
    let field = |name: &str| {
        file.get(name)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("it has no {name}"))
    };
    if file.get("type").and_then(Value::as_str) != Some("service_account") {
        return Err("it is not a service account's key".into());
    }
    let project = field("project_id")?;
    if !is_project(project) {
        return Err("its project_id is not a project's id".into());
    }
    let body: String = field("private_key")?
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .flat_map(str::chars)
        .filter_map(|c| match c {
            '+' => Some('-'),
            '/' => Some('_'),
            '=' => None,
            c if c.is_whitespace() => None,
            c => Some(c),
        })
        .collect();
    let bad = || "its private_key is not an RSA key".to_string();
    let pkcs8 = unb64url(&body).map_err(|_| bad())?;
    RsaKeyPair::from_pkcs8(&pkcs8).map_err(|_| bad())?;
    Ok(FcmKey {
        project: project.to_string(),
        email: field("client_email")?.to_string(),
        pkcs8,
    })
}

/// The form body that asks Google for an access token to send messages with.
pub fn token_request(key: &FcmKey, now_ms: i64) -> Result<String, String> {
    let now = now_ms / 1000;
    let part = |v: &Value| b64url(v.to_string().as_bytes());
    let signed = format!(
        "{}.{}",
        part(&json!({ "alg": "RS256", "typ": "JWT" })),
        part(&json!({
            "iss": key.email,
            "scope": SCOPE,
            "aud": TOKEN_URL,
            "iat": now,
            "exp": now + ASSERTION_LIFE,
        })),
    );
    let failed = || "the Firebase key could not sign".to_string();
    let pair = RsaKeyPair::from_pkcs8(&key.pkcs8).map_err(|_| failed())?;
    let mut signature = vec![0; pair.public().modulus_len()];
    pair.sign(
        &RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        signed.as_bytes(),
        &mut signature,
    )
    .map_err(|_| failed())?;
    let grant = crate::js::encode_uri_component(GRANT);
    Ok(format!(
        "grant_type={grant}&assertion={signed}.{}",
        b64url(&signature)
    ))
}

/// The access token in Google's answer, or why there is none. Google's error is a word such
/// as `invalid_grant`, and nothing else of its answer is repeated.
pub fn token_answer(status: u16, body: &str, now_ms: i64) -> Result<FcmAccess, String> {
    let answer: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if let Some(token) = answer.get("access_token").and_then(Value::as_str)
        && status == 200
    {
        let life = answer
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, ASSERTION_LIFE);
        return Ok(FcmAccess {
            token: token.to_string(),
            until: now_ms + life * 1000 - TOKEN_MARGIN,
        });
    }
    let word = answer
        .get("error")
        .and_then(Value::as_str)
        .filter(|w| w.len() < 40 && w.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
        .unwrap_or("no reason given");
    Err(format!("Google refused the Firebase key: {status}, {word}"))
}

/// Where a message to the project's apps goes.
pub fn send_url(key: &FcmKey) -> String {
    format!(
        "https://fcm.googleapis.com/v1/projects/{}/messages:send",
        key.project
    )
}

/// One push as an FCM message. It carries data and no `notification`: the app draws the
/// notice itself, after it checks that the backend is still one of its own and that nobody
/// is looking at canopy. `page` is the id the phone gave the backend's page. High priority
/// is what wakes a phone that sleeps, and every one of these shows a notice.
pub fn message(token: &str, page: &str, note: &PushNote, count: usize) -> Value {
    let payload: Value =
        serde_json::from_str(&push_payload(note, count, PUSH_BYTES)).unwrap_or(Value::Null);
    let text = |name: &str| payload.get(name).and_then(Value::as_str).unwrap_or("");
    json!({ "message": {
        "token": token,
        "android": { "priority": "HIGH", "ttl": format!("{PUSH_TTL}s") },
        "data": {
            "page": page,
            "key": text("key"),
            "title": text("title"),
            "body": text("body"),
            "url": text("url"),
        },
    }})
}

/// FCM's own code for an error, such as `UNREGISTERED`, else the API's status word.
pub fn error_code(body: &str) -> Option<String> {
    let answer: Value = serde_json::from_str(body).ok()?;
    let error = answer.get("error")?;
    error
        .get("details")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find_map(|d| d.get("errorCode").and_then(Value::as_str))
        .or_else(|| error.get("status").and_then(Value::as_str))
        .filter(|c| c.len() < 60 && c.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'))
        .map(str::to_string)
}

/// What FCM's answer means for the phone's entry. Only `UNREGISTERED` says the app has gone
/// or dropped its token: a 404 for a project that is wrong or switched off says nothing about
/// the phone, and must not remove it.
pub fn outcome_of(status: u16, body: &str) -> PushOutcome {
    match status {
        200..300 => PushOutcome::Sent,
        404 if error_code(body).as_deref() == Some("UNREGISTERED") => PushOutcome::Gone,
        429 | 500 | 503 => PushOutcome::Retry,
        _ => PushOutcome::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webpush::PushUrgency;
    use ring::signature::{KeyPair, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};

    /// Made for these tests with `openssl genpkey` and used nowhere else. Its PEM lines are
    /// left out, so no scanner takes it for a key that opens something.
    const TEST_KEY: &str = include_str!("testdata/fcm-test-key.b64");

    fn file(change: impl FnOnce(&mut Value)) -> String {
        let mut v = json!({
            "type": "service_account",
            "project_id": "canopy-test",
            "client_email": "push@canopy-test.iam.gserviceaccount.com",
            "private_key": TEST_KEY,
            "token_uri": "https://elsewhere.example/token",
        });
        change(&mut v);
        v.to_string()
    }

    #[test]
    fn a_key_file_reads_or_says_which_field_is_wrong() {
        let key = parse_key(&file(|_| {})).ok().unwrap();
        assert_eq!(key.project, "canopy-test");
        let why = |change: fn(&mut Value)| parse_key(&file(change)).err().unwrap();
        assert_eq!(
            why(|v| v["type"] = json!("user")),
            "it is not a service account's key"
        );
        assert_eq!(
            why(|v| v["project_id"] = json!("a/b")),
            "its project_id is not a project's id"
        );
        assert_eq!(
            why(|v| v["client_email"] = json!("")),
            "it has no client_email"
        );
        let bad = why(|v| v["private_key"] = json!("SENTINEL"));
        assert_eq!(bad, "its private_key is not an RSA key");
        assert_eq!(parse_key("{").err().unwrap(), "it is not JSON");
    }

    #[test]
    fn a_token_request_is_signed_for_googles_own_endpoint() {
        let key = parse_key(&file(|_| {})).ok().unwrap();
        let body = token_request(&key, 1_700_000_000_000).unwrap();
        let jwt = body
            .strip_prefix(
                "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion=",
            )
            .unwrap();
        let (signed, signature) = jwt.rsplit_once('.').unwrap();
        let public = RsaKeyPair::from_pkcs8(&key.pkcs8).unwrap();
        UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, public.public_key().as_ref())
            .verify(signed.as_bytes(), &unb64url(signature).unwrap())
            .unwrap();
        let claims: Value =
            serde_json::from_slice(&unb64url(signed.split_once('.').unwrap().1).unwrap()).unwrap();
        assert_eq!(claims["aud"], TOKEN_URL);
        assert_eq!(claims["scope"], SCOPE);
        assert_eq!(
            claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(),
            3600
        );
    }

    #[test]
    fn a_token_answer_gives_a_token_or_googles_word() {
        let ok = token_answer(200, r#"{"access_token":"t","expires_in":3599}"#, 1000)
            .ok()
            .unwrap();
        assert_eq!(
            (ok.token.as_str(), ok.until),
            ("t", 1000 + 3_599_000 - 300_000)
        );
        let no = |status, body| token_answer(status, body, 0).err().unwrap();
        assert_eq!(
            no(
                400,
                r#"{"error":"invalid_grant","error_description":"SENTINEL"}"#
            ),
            "Google refused the Firebase key: 400, invalid_grant"
        );
        assert!(!no(500, "SENTINEL").contains("SENTINEL"));
    }

    #[test]
    fn a_message_carries_strings_and_draws_nothing_itself() {
        let note = PushNote {
            key: "inbox:ask:1".into(),
            title: "Waiting on you".into(),
            body: "é".repeat(4000),
            url: "/?ask=1".into(),
            urgency: PushUrgency::Normal,
            until: None,
        };
        let m = message("tok", "p1", &note, 2);
        assert!(m["message"].get("notification").is_none());
        let data = m["message"]["data"].as_object().unwrap();
        assert!(data.values().all(Value::is_string));
        assert_eq!(data["page"], "p1");
        assert_eq!(data["url"], "/?ask=1");
        // FCM takes 4096 bytes of data.
        assert!(m["message"]["data"].to_string().len() < 4096);
        assert_eq!(m["message"]["android"]["priority"], "HIGH");
    }

    #[test]
    fn only_unregistered_removes_a_phone() {
        let gone = r#"{"error":{"code":404,"status":"NOT_FOUND","details":[{"@type":"x","errorCode":"UNREGISTERED"}]}}"#;
        assert_eq!(outcome_of(404, gone), PushOutcome::Gone);
        assert_eq!(
            outcome_of(404, r#"{"error":{"status":"NOT_FOUND"}}"#),
            PushOutcome::Failed
        );
        assert_eq!(
            outcome_of(403, r#"{"error":{"status":"PERMISSION_DENIED"}}"#),
            PushOutcome::Failed
        );
        assert_eq!(outcome_of(503, ""), PushOutcome::Retry);
        assert_eq!(outcome_of(200, "{}"), PushOutcome::Sent);
        assert_eq!(error_code(r#"{"error":{"status":"a b"}}"#), None);
    }
}
