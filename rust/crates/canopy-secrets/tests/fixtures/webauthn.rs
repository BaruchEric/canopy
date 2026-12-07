//! A generated, local WebAuthn fixture for gate and service integration tests.
//!
//! It uses a deterministic P-256 key and constructs the JSON the Secrets view
//! posts: `@simplewebauthn/browser`'s nested shape, the ceremony's fields
//! under `response`.  It never reaches an authenticator or network;
//! the production gate still verifies every byte with `passkey-auth`.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ciborium::value::Value as Cbor;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const RP_ID: &str = "canopy.beric.ca";
pub const ORIGIN: &str = "https://canopy.beric.ca";

const CREDENTIAL_ID: &[u8] = b"local-passkey-fixture";

fn key() -> SigningKey {
    SigningKey::from_bytes(&[7u8; 32].into()).expect("fixture scalar is valid")
}

fn cose_key() -> Vec<u8> {
    cose_key_with_algorithm(-7)
}

pub fn cose_key_with_algorithm(algorithm: i64) -> Vec<u8> {
    let point = key().verifying_key().to_sec1_point(false);
    let x = point.x().expect("P-256 x").to_vec();
    let y = point.y().expect("P-256 y").to_vec();
    let map = Cbor::Map(vec![
        (Cbor::Integer(1.into()), Cbor::Integer(2.into())),
        (Cbor::Integer(3.into()), Cbor::Integer(algorithm.into())),
        (Cbor::Integer((-1).into()), Cbor::Integer(1.into())),
        (Cbor::Integer((-2).into()), Cbor::Bytes(x)),
        (Cbor::Integer((-3).into()), Cbor::Bytes(y)),
    ]);
    let mut bytes = Vec::new();
    ciborium::ser::into_writer(&map, &mut bytes).expect("COSE key encodes");
    bytes
}

fn client_data(kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "type": kind,
        "challenge": challenge,
        "origin": origin,
    }))
    .expect("client data serializes")
}

fn rp_hash(rp_id: &str) -> [u8; 32] {
    Sha256::digest(rp_id.as_bytes()).into()
}

fn attestation_object(auth_data: Vec<u8>) -> String {
    let object = Cbor::Map(vec![
        (Cbor::Text("fmt".into()), Cbor::Text("none".into())),
        (Cbor::Text("attStmt".into()), Cbor::Map(Vec::new())),
        (Cbor::Text("authData".into()), Cbor::Bytes(auth_data)),
    ]);
    let mut bytes = Vec::new();
    ciborium::ser::into_writer(&object, &mut bytes).expect("attestation encodes");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The credential id in Bun's persisted representation.
#[must_use]
pub fn credential_id() -> String {
    URL_SAFE_NO_PAD.encode(CREDENTIAL_ID)
}

/// The COSE public key in Bun's persisted representation.
#[must_use]
pub fn public_key() -> String {
    URL_SAFE_NO_PAD.encode(cose_key())
}

/// A complete Bun-compatible passkeys file containing this local fixture.
#[must_use]
pub fn persisted(counter: u32) -> Value {
    json!([{
        "id": credential_id(),
        "publicKey": public_key(),
        "counter": counter,
        "transports": ["internal"],
        "label": "fixture",
        "created": "2026-10-14T12:00:00.000Z",
        "lastUsed": null,
    }])
}

/// Build a browser registration response for a gate registration challenge.
#[must_use]
pub fn registration(challenge: &str) -> Value {
    registration_with(challenge, ORIGIN, RP_ID)
}

/// Build a registration response with caller-selected origin and RP id.  The
/// latter changes the authenticator-data hash; this is useful for refusal tests.
#[must_use]
pub fn registration_with(challenge: &str, origin: &str, rp_id: &str) -> Value {
    let client = client_data("webauthn.create", challenge, origin);
    let mut auth = Vec::new();
    auth.extend_from_slice(&rp_hash(rp_id));
    auth.extend_from_slice(&[0x45, 0, 0, 0, 0]); // UP + UV + AT, counter 0
    auth.extend_from_slice(&[0u8; 16]); // AAGUID
    auth.extend_from_slice(&(CREDENTIAL_ID.len() as u16).to_be_bytes());
    auth.extend_from_slice(CREDENTIAL_ID);
    auth.extend_from_slice(&cose_key());
    browser(json!({
        "attestationObject": attestation_object(auth),
        "clientDataJSON": URL_SAFE_NO_PAD.encode(client),
        "transports": ["internal"],
    }))
}

/// The page's `startRegistration` and `startAuthentication` post the
/// browser's shape: the ceremony's own fields under `response`, beside the
/// credential's id, raw id, type and extension results.
fn browser(response: Value) -> Value {
    json!({
        "id": credential_id(),
        "rawId": credential_id(),
        "response": response,
        "type": "public-key",
        "clientExtensionResults": {},
        "authenticatorAttachment": "platform",
    })
}

/// Build a browser authentication response for a login challenge and counter.
#[must_use]
pub fn authentication(challenge: &str, counter: u32) -> Value {
    authentication_with(challenge, ORIGIN, RP_ID, counter, true)
}

/// Build an authentication response with selectable origin, RP id, counter,
/// and UV flag.
#[must_use]
pub fn authentication_with(
    challenge: &str,
    origin: &str,
    rp_id: &str,
    counter: u32,
    user_verified: bool,
) -> Value {
    let client = client_data("webauthn.get", challenge, origin);
    let mut auth = Vec::new();
    auth.extend_from_slice(&rp_hash(rp_id));
    auth.push(if user_verified { 0x05 } else { 0x01 }); // UP (+ UV)
    auth.extend_from_slice(&counter.to_be_bytes());
    let mut signed = auth.clone();
    signed.extend_from_slice(&Sha256::digest(&client));
    let signature: Signature = key().sign(&signed);
    browser(json!({
        "authenticatorData": URL_SAFE_NO_PAD.encode(auth),
        "clientDataJSON": URL_SAFE_NO_PAD.encode(client),
        "signature": URL_SAFE_NO_PAD.encode(signature.to_der().as_bytes()),
        "userHandle": URL_SAFE_NO_PAD.encode(b"fixture-user"),
    }))
}
