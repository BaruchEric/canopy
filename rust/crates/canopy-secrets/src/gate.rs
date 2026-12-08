//! The native passkey gate shared with the Bun secrets writer.
//!
//! The file format deliberately stays the same as `src/secrets/gate.ts`:
//! credential ids and COSE public keys are base64url strings, and the other
//! fields retain their camel-case JSON names.  Ceremony verification is done
//! by [`passkey_auth`], with the configured origin, RP id, user verification,
//! and signature counter checked by the library rather than by a test seam.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use canopy_core::{js::iso_string, types::now_ms};
use passkey_auth::{
    Attachment, AuthenticationResponse, AuthenticationState, CosePublicKey, CredentialId,
    PasskeyCredential, RegistrationResponse, RegistrationState, Webauthn,
};
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

const CHALLENGE_MS: i64 = 2 * 60_000;
const WRONG_CODES: u32 = 5;
const MAX_AGE_MS: i64 = 60 * 60_000;
const IDLE_MS: i64 = 15 * 60_000;
const PASSKEY: &str = "passkey";

/// The two browser ceremonies the secrets wire supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GateKind {
    /// Register a new passkey.
    Register,
    /// Authenticate with an existing passkey.
    Login,
}

/// A credential as persisted by the Bun writer and by this native writer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Passkey {
    /// The WebAuthn credential id, base64url encoded.
    pub id: String,
    /// The credential's COSE public key, base64url encoded.
    pub public_key: String,
    /// The last authenticator signature counter.
    pub counter: u32,
    /// Browser transport hints captured during registration.
    #[serde(default)]
    pub transports: Vec<String>,
    /// User-facing label.
    pub label: String,
    /// ISO timestamp of registration.
    pub created: String,
    /// ISO timestamp of the last successful authentication.
    pub last_used: Option<String>,
}

/// The public metadata shown by the secrets UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyInfo {
    /// Credential id.
    pub id: String,
    /// User-facing label.
    pub label: String,
    /// ISO registration timestamp.
    pub created: String,
    /// ISO last-use timestamp, if used.
    pub last_used: Option<String>,
}

/// A session returned by [`Gate::session`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateSession {
    /// The label of the credential that opened the session.
    pub label: String,
    /// Epoch milliseconds when the session was created.
    pub opened: i64,
    /// Epoch milliseconds of the most recent successful touch.
    pub seen: i64,
}

/// Gate options.  `now` is intended for deterministic callers and tests; it
/// is never a verification bypass.  The production service leaves it `None`.
pub struct GateOptions {
    /// The Bun-compatible passkeys JSON file.
    pub file: PathBuf,
    /// Bare WebAuthn RP id, such as `canopy.beric.ca`.
    pub rp_id: String,
    /// Exact browser origin, such as `https://canopy.beric.ca`.
    pub origin: String,
    /// Process-local logger used for the first-passkey code.
    pub log: Arc<dyn Fn(&str) + Send + Sync>,
    /// Optional clock in epoch milliseconds.
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

/// The JSON-compatible result returned by gate operations.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum GateResult {
    /// A successful wire response.
    Success { ok: bool, data: Value },
    /// A refused wire response.
    Failure {
        ok: bool,
        error: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        gate: Option<&'static str>,
    },
}

impl GateResult {
    fn success(data: Value) -> Self {
        Self::Success { ok: true, data }
    }

    fn failure(error: impl Into<String>) -> Self {
        Self::Failure {
            ok: false,
            error: error.into(),
            gate: None,
        }
    }

    fn closed() -> Self {
        Self::Failure {
            ok: false,
            error: "open the passkey gate first".into(),
            gate: Some(PASSKEY),
        }
    }

    /// Whether the wire response succeeded.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Success { .. })
    }

    /// The successful response data, if any.
    #[must_use]
    pub fn data(&self) -> Option<&Value> {
        match self {
            Self::Success { data, .. } => Some(data),
            Self::Failure { .. } => None,
        }
    }

    /// The refusal message, if this is an error response.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Success { .. } => None,
            Self::Failure { error, .. } => Some(error),
        }
    }
}

#[derive(Debug, Clone)]
struct Session {
    label: String,
    opened: i64,
    seen: i64,
}

#[derive(Debug, Clone)]
enum PendingState {
    Register(RegistrationState),
    Login(AuthenticationState),
}

#[derive(Debug, Clone)]
struct PendingChallenge {
    state: PendingState,
    until: i64,
}

/// A stateful, production WebAuthn gate.
pub struct Gate {
    opts: GateOptions,
    wa: Webauthn,
    keys: Vec<Passkey>,
    sessions: HashMap<String, Session>,
    challenges: HashMap<GateKind, PendingChallenge>,
    code: Option<String>,
    wrong: u32,
}

impl Gate {
    /// Open the Bun-compatible credential file.  Only an absent file (or a
    /// valid empty array) bootstraps a first-passkey code; an existing file
    /// that cannot be read or parsed fails closed.
    pub async fn open(opts: GateOptions) -> Result<Self, String> {
        let keys = match tokio::fs::read_to_string(&opts.file).await {
            Ok(text) => serde_json::from_str::<Vec<Passkey>>(&text).map_err(|error| {
                format!("{}: invalid passkeys file: {error}", opts.file.display())
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(format!("{}: {error}", opts.file.display())),
        };
        for key in &keys {
            let public_key_valid = decode_bun_b64(&key.public_key)
                .map(|bytes| !bytes.is_empty())
                .unwrap_or(false);
            if CredentialId::from_b64url(&key.id).is_err() || !public_key_valid {
                return Err(format!(
                    "{}: invalid passkey credential {}",
                    opts.file.display(),
                    key.id
                ));
            }
        }

        let wa = Webauthn::new(&opts.rp_id, "canopy secrets", &opts.origin)
            .authenticator_attachment(Attachment::Any)
            .strict_base64(true)
            .allow_ml_dsa(true)
            .require_user_verification(true);
        let mut gate = Self {
            opts,
            wa,
            keys,
            sessions: HashMap::new(),
            challenges: HashMap::new(),
            code: None,
            wrong: 0,
        };
        if gate.keys.is_empty() {
            gate.new_code();
        }
        Ok(gate)
    }

    /// Whether there are no registered passkeys.
    #[must_use]
    pub fn first_passkey(&self) -> bool {
        self.keys.is_empty()
    }

    /// The public passkey list, with no public key material or counters.
    #[must_use]
    pub fn passkeys(&self) -> Vec<PasskeyInfo> {
        self.keys
            .iter()
            .map(|key| PasskeyInfo {
                id: key.id.clone(),
                label: key.label.clone(),
                created: key.created.clone(),
                last_used: key.last_used.clone(),
            })
            .collect()
    }

    /// Look up and touch a live session.  The returned value is a copy so the
    /// gate can continue mutating its map while a service builds its reply.
    pub fn session(&mut self, token: Option<&str>) -> Option<GateSession> {
        let token = token.filter(|token| !token.is_empty())?;
        let t = self.now();
        let session = self.sessions.get_mut(token)?;
        if t - session.seen > IDLE_MS || t - session.opened > MAX_AGE_MS {
            self.sessions.remove(token);
            return None;
        }
        session.seen = t;
        Some(GateSession {
            label: session.label.clone(),
            opened: session.opened,
            seen: session.seen,
        })
    }

    /// Start a registration or login ceremony and return browser options.
    pub async fn begin(
        &mut self,
        kind: GateKind,
        token: Option<&str>,
        code: Option<&str>,
    ) -> GateResult {
        if kind == GateKind::Register {
            if let Some(refused) = self.may_register(token, code) {
                return refused;
            }
            let excluded: Vec<CredentialId> = self
                .keys
                .iter()
                .filter_map(|key| CredentialId::from_b64url(&key.id).ok())
                .collect();
            let (challenge, state) =
                self.wa
                    .start_registration(b"canopy-secrets", "eric", "", &excluded);
            let data = bun_registration_options(challenge);
            self.challenges.insert(
                kind,
                PendingChallenge {
                    state: PendingState::Register(state),
                    until: self.now() + CHALLENGE_MS,
                },
            );
            return GateResult::success(data);
        }

        if self.keys.is_empty() {
            return GateResult::failure(
                "no passkey yet; register the first one with the printed code",
            );
        }
        let credentials: Vec<PasskeyCredential> = self
            .keys
            .iter()
            .filter_map(|key| credential_from_passkey(key).ok())
            .collect();
        if credentials.is_empty() {
            return GateResult::failure(
                "no passkey yet; register the first one with the printed code",
            );
        }
        let ids: Vec<CredentialId> = credentials
            .iter()
            .map(|credential| credential.id.clone())
            .collect();
        let (challenge, state) = self.wa.start_authentication(&ids);
        let data = serde_json::to_value(challenge)
            .expect("passkey-auth authentication challenge is serializable");
        self.challenges.insert(
            kind,
            PendingChallenge {
                state: PendingState::Login(state),
                until: self.now() + CHALLENGE_MS,
            },
        );
        GateResult::success(data)
    }

    /// Finish a ceremony.  Verification failures are wire refusals; a file
    /// persistence error is returned separately so the caller can make it a
    /// real service error (HTTP 500), matching the Bun writer.
    pub async fn finish(
        &mut self,
        kind: GateKind,
        token: Option<&str>,
        code: Option<&str>,
        response: Value,
        label: &str,
    ) -> Result<GateResult, String> {
        let Some(challenge) = self.challenges.remove(&kind) else {
            return Ok(GateResult::failure("start the passkey prompt again"));
        };
        if challenge.until < self.now() {
            return Ok(GateResult::failure("start the passkey prompt again"));
        }

        if kind == GateKind::Register {
            if let Some(refused) = self.may_register(token, code) {
                return Ok(refused);
            }
            let PendingState::Register(state) = challenge.state else {
                return Ok(GateResult::failure("start the passkey prompt again"));
            };
            let parsed =
                match serde_json::from_value::<RegistrationResponse>(browser_fields(response)) {
                    Ok(parsed) => parsed,
                    Err(_) => return Ok(GateResult::failure("the passkey did not verify")),
                };
            let credential = match self.wa.finish_registration(&state, &parsed) {
                Ok(credential) => credential,
                Err(_) => return Ok(GateResult::failure("the passkey did not verify")),
            };
            if !registration_algorithm_allowed(credential.public_key_cose.as_bytes()) {
                return Ok(GateResult::failure("the passkey did not verify"));
            }
            let key = Passkey {
                id: credential.id.to_b64url(),
                public_key: URL_SAFE_NO_PAD.encode(credential.public_key_cose.as_bytes()),
                counter: credential.counter,
                transports: credential.transports,
                label: self.label(label, self.keys.len() + 1),
                created: self.iso_now(),
                last_used: None,
            };
            let mut next = self.keys.clone();
            next.push(key);
            self.save_keys(&next).await?;
            self.keys = next;
            self.code = None;
            return Ok(GateResult::success(json!({"registered": true})));
        }

        let PendingState::Login(state) = challenge.state else {
            return Ok(GateResult::failure("start the passkey prompt again"));
        };
        let id = response.get("id").and_then(Value::as_str);
        let Some(key_index) = id.and_then(|id| self.keys.iter().position(|key| key.id == id))
        else {
            return Ok(GateResult::failure("that passkey is not registered here"));
        };
        let parsed =
            match serde_json::from_value::<AuthenticationResponse>(browser_fields(response)) {
                Ok(parsed) => parsed,
                Err(_) => return Ok(GateResult::failure("the passkey did not verify")),
            };
        let credential = match credential_from_passkey(&self.keys[key_index]) {
            Ok(credential) => credential,
            Err(_) => return Ok(GateResult::failure("the passkey did not verify")),
        };
        let outcome = match self.wa.finish_authentication(&state, &parsed, &credential) {
            Ok(outcome) => outcome,
            Err(_) => return Ok(GateResult::failure("the passkey did not verify")),
        };
        let now = self.iso_now();
        let mut next = self.keys.clone();
        next[key_index].counter = outcome.new_counter;
        next[key_index].last_used = Some(now);
        self.save_keys(&next).await?;
        self.keys = next;
        let token = random_b64::<32>();
        let t = self.now();
        self.sessions.insert(
            token.clone(),
            Session {
                label: self.keys[key_index].label.clone(),
                opened: t,
                seen: t,
            },
        );
        Ok(GateResult::success(json!({
            "token": token,
            "maxAgeS": MAX_AGE_MS / 1000,
        })))
    }

    /// End a session, if present.
    pub fn logout(&mut self, token: &str) {
        self.sessions.remove(token);
    }

    /// Remove a passkey, retaining the Bun writer's last-key protection.
    pub async fn remove(&mut self, id: &str) -> Result<GateResult, String> {
        if !self.keys.iter().any(|key| key.id == id) {
            return Ok(GateResult::failure("no such passkey"));
        }
        if self.keys.len() == 1 {
            return Ok(GateResult::failure(
                "keep at least one passkey; register another first",
            ));
        }
        let next: Vec<_> = self
            .keys
            .iter()
            .filter(|key| key.id != id)
            .cloned()
            .collect();
        self.save_keys(&next).await?;
        self.keys = next;
        Ok(GateResult::success(json!({"removed": id})))
    }

    /// Relabel a passkey, trimming whitespace and limiting the label to 60
    /// Unicode scalar values like the JS implementation's user-facing limit.
    pub async fn relabel(&mut self, id: &str, label: &str) -> Result<GateResult, String> {
        let Some(index) = self.keys.iter().position(|key| key.id == id) else {
            return Ok(GateResult::failure("no such passkey"));
        };
        let next: String = label.trim().chars().take(60).collect();
        let mut keys = self.keys.clone();
        if !next.is_empty() {
            keys[index].label = next;
        }
        self.save_keys(&keys).await?;
        self.keys = keys;
        Ok(GateResult::success(json!({"relabeled": id})))
    }

    fn now(&self) -> i64 {
        self.opts.now.as_ref().map_or_else(now_ms, |now| now())
    }

    fn iso_now(&self) -> String {
        iso_string(self.now() as f64).unwrap_or_else(|| "Invalid Date".into())
    }

    fn label(&self, label: &str, number: usize) -> String {
        let label = label.trim();
        if label.is_empty() {
            format!("passkey {number}")
        } else {
            label.to_string()
        }
    }

    fn new_code(&mut self) {
        self.code = Some(random_hex::<5>());
        self.wrong = 0;
        if let Some(code) = self.code.as_deref() {
            (self.opts.log)(&format!(
                "secrets: no passkey yet; first passkey code {code} (enter it on the Secrets view of {})",
                self.opts.origin
            ));
        }
    }

    fn may_register(&mut self, token: Option<&str>, code: Option<&str>) -> Option<GateResult> {
        if self.session(token).is_some() {
            return None;
        }
        let Some(expected) = self.code.as_deref() else {
            return Some(GateResult::closed());
        };
        if !self.keys.is_empty() {
            return Some(GateResult::closed());
        }
        if constant_time_equal(code.unwrap_or_default().as_bytes(), expected.as_bytes()) {
            return None;
        }
        self.wrong += 1;
        if self.wrong >= WRONG_CODES {
            self.new_code();
        }
        Some(GateResult::failure("the first-passkey code does not match"))
    }

    async fn save_keys(&self, keys: &[Passkey]) -> Result<(), String> {
        let path = self.opts.file.clone();
        let bytes = format!(
            "{}\n",
            serde_json::to_string_pretty(keys).map_err(|error| error.to_string())?
        );
        tokio::task::spawn_blocking(move || {
            let dir = path.parent().unwrap_or_else(|| Path::new("."));
            let mut temp = tempfile::Builder::new()
                .prefix(".passkeys-")
                .tempfile_in(dir)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                temp.as_file()
                    .set_permissions(std::fs::Permissions::from_mode(0o600))
                    .map_err(|error| format!("{}: {error}", path.display()))?;
            }
            std::io::Write::write_all(temp.as_file_mut(), bytes.as_bytes())
                .map_err(|error| format!("{}: {error}", path.display()))?;
            std::io::Write::flush(temp.as_file_mut())
                .map_err(|error| format!("{}: {error}", path.display()))?;
            temp.as_file()
                .sync_all()
                .map_err(|error| format!("{}: {error}", path.display()))?;
            temp.persist(&path)
                .map(|_| ())
                .map_err(|error| format!("{}: {error}", path.display()))
        })
        .await
        .map_err(|error| error.to_string())?
    }
}

/// Keep the browser-visible registration options byte-for-byte compatible
/// with `generateRegistrationOptions` in the Bun writer.  `passkey-auth`
/// exposes all three ML-DSA parameter ids when PQC is enabled, while Bun's
/// current client advertises only ML-DSA-44 followed by the three classical
/// defaults.  The verifier still accepts every compiled ML-DSA credential;
/// this only narrows what a browser is invited to create.
fn bun_registration_options(challenge: passkey_auth::RegistrationChallenge) -> Value {
    let mut data = serde_json::to_value(challenge)
        .expect("passkey-auth registration challenge is serializable");
    data["user"]["displayName"] = Value::String(String::new());
    data["pubKeyCredParams"] = json!([
        {"type": "public-key", "alg": -48},
        {"type": "public-key", "alg": -8},
        {"type": "public-key", "alg": -7},
        {"type": "public-key", "alg": -257},
    ]);
    if data.get("excludeCredentials").is_none() {
        data["excludeCredentials"] = json!([]);
    }
    data["extensions"] = json!({"credProps": true});
    data["hints"] = json!([]);
    if let Some(selection) = data
        .get_mut("authenticatorSelection")
        .and_then(Value::as_object_mut)
    {
        selection.remove("authenticatorAttachment");
        selection.insert("requireResidentKey".into(), Value::Bool(false));
    }
    data
}

/// The fields `passkey-auth` reads, from the JSON the page posts. The page's
/// `startRegistration` and `startAuthentication` hand back the browser's
/// shape, the ceremony's fields under `response` beside `id`, `rawId` and
/// `type`; the crate wants them at the top. An answer already flat passes
/// through.
fn browser_fields(response: Value) -> Value {
    let Value::Object(mut outer) = response else {
        return response;
    };
    let Some(Value::Object(mut inner)) = outer.remove("response") else {
        return Value::Object(outer);
    };
    if let Some(id) = outer.remove("id") {
        inner.insert("id".into(), id);
    }
    Value::Object(inner)
}

fn credential_from_passkey(key: &Passkey) -> Result<PasskeyCredential, String> {
    let id = CredentialId::from_b64url(&key.id).map_err(|error| error.to_string())?;
    let public_key = decode_bun_b64(&key.public_key)?;
    let mut credential = PasskeyCredential::new(id, CosePublicKey(public_key), key.counter);
    credential.transports.clone_from(&key.transports);
    Ok(credential)
}

fn registration_algorithm_allowed(public_key: &[u8]) -> bool {
    let Ok(value) = ciborium::de::from_reader::<ciborium::value::Value, _>(public_key) else {
        return false;
    };
    let Some(algorithm) = value.as_map().and_then(|entries| {
        entries.iter().find_map(|(key, value)| {
            (key.as_integer()
                .and_then(|integer| i64::try_from(integer).ok())
                == Some(3))
            .then(|| {
                value
                    .as_integer()
                    .and_then(|integer| i64::try_from(integer).ok())
            })
            .flatten()
        })
    }) else {
        return false;
    };
    matches!(algorithm, -48 | -8 | -7 | -257)
}

fn decode_bun_b64(value: &str) -> Result<Vec<u8>, String> {
    for engine in [
        &URL_SAFE_NO_PAD,
        &base64::engine::general_purpose::URL_SAFE,
        &base64::engine::general_purpose::STANDARD_NO_PAD,
        &base64::engine::general_purpose::STANDARD,
    ] {
        if let Ok(bytes) = engine.decode(value) {
            return Ok(bytes);
        }
    }
    Err("invalid passkey public key".into())
}

fn random_hex<const N: usize>() -> String {
    let mut bytes = [0; N];
    rand::rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn random_b64<const N: usize>() -> String {
    let mut bytes = [0; N];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn constant_time_equal(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&left, &right) in a.iter().zip(b) {
        diff |= left ^ right;
    }
    diff == 0
}

#[cfg(test)]
mod tests;
