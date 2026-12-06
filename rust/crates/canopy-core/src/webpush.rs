//! Web Push as RFC 8030, 8291 and 8292 describe it (`src/core/webpush.ts`,
//! FR-042): VAPID P-256 key pair and ES256 JWT token, `aes128gcm` payload
//! encryption, and the signed HTTP request.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement;
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{
    ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair,
    UnparsedPublicKey,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// A JSON Web Key as Web Crypto exports and imports it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Jwk {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kty: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crv: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_ops: Option<Vec<String>>,
}

/// The VAPID key pair as `vapid.json` keeps it: two JWKs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VapidPair {
    pub public_key: Jwk,
    pub private_key: Jwk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VapidClaims {
    pub aud: String,
    pub sub: String,
    pub exp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    pub private_key: Jwk,
    pub public_key: Vec<u8>,
    pub salt: [u8; 16],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PushUrgency {
    High,
    Normal,
}

impl PushUrgency {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Normal => "normal",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PushOutcome {
    Sent,
    Gone,
    Retry,
    TooBig,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushRequest {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

/// A VAPID token's life, 12 hours; push services allow 24.
pub const VAPID_LIFE: i64 = 12 * 3600;

/// The record size named in the aes128gcm header.
const RECORD_SIZE: u32 = 4096;

pub fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn unb64url(s: &str) -> Result<Vec<u8>, String> {
    let trimmed = s.trim_end_matches('=');
    URL_SAFE_NO_PAD
        .decode(trimmed)
        .map_err(|e| format!("invalid base64url: {e}"))
}

/// Extract the 32-byte P-256 scalar from ring's PKCS#8 v2 DER output.
fn extract_p256_scalar_from_pkcs8(der: &[u8]) -> Result<[u8; 32], String> {
    // Look for ECPrivateKey SEQUENCE header containing version INTEGER(1) and
    // OCTET STRING of length 32: `02 01 01 04 20 <32 bytes>`.
    let needle = [0x02, 0x01, 0x01, 0x04, 0x20];
    let pos = der
        .windows(needle.len())
        .position(|w| w == needle)
        .ok_or("could not parse generated P-256 PKCS#8 scalar")?;
    let start = pos + needle.len();
    let slice = der
        .get(start..start + 32)
        .ok_or("truncated P-256 PKCS#8 scalar")?;
    let mut out = [0u8; 32];
    out.copy_from_slice(slice);
    Ok(out)
}

/// Generate a fresh P-256 VAPID key pair in Web Crypto JWK layout.
pub fn generate_vapid() -> Result<VapidPair, String> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
        .map_err(|_| "failed to generate P-256 VAPID key pair".to_string())?;
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
        .map_err(|_| "failed to parse generated P-256 VAPID key pair".to_string())?;
    let pub_raw = kp.public_key().as_ref();
    let d_bytes = extract_p256_scalar_from_pkcs8(pkcs8.as_ref())?;
    let mut public_key = point_jwk(pub_raw, None)?;
    public_key.ext = Some(true);
    public_key.key_ops = Some(vec!["verify".into()]);
    let mut private_key = point_jwk(pub_raw, Some(&b64url(&d_bytes)))?;
    private_key.ext = Some(true);
    private_key.key_ops = Some(vec!["sign".into()]);
    Ok(VapidPair {
        public_key,
        private_key,
    })
}

/// The 65-byte uncompressed P-256 point (`0x04 || x || y`).
pub fn raw_public_key(jwk: &Jwk) -> Result<Vec<u8>, String> {
    let (Some(x), Some(y)) = (jwk.x.as_deref(), jwk.y.as_deref()) else {
        return Err("the VAPID key has no public point".into());
    };
    let xb = unb64url(x)?;
    let yb = unb64url(y)?;
    let mut out = Vec::with_capacity(1 + xb.len() + yb.len());
    out.push(0x04);
    out.extend_from_slice(&xb);
    out.extend_from_slice(&yb);
    Ok(out)
}

/// Turn a 65-byte uncompressed P-256 point into a JWK.
pub fn point_jwk(raw: &[u8], d: Option<&str>) -> Result<Jwk, String> {
    if raw.len() != 65 || raw[0] != 0x04 {
        return Err("a P-256 public key is 65 bytes, uncompressed".into());
    }
    Ok(Jwk {
        kty: Some("EC".into()),
        crv: Some("P-256".into()),
        x: Some(b64url(&raw[1..33])),
        y: Some(b64url(&raw[33..65])),
        d: d.map(str::to_string),
        ext: None,
        key_ops: None,
    })
}

/// The push service's origin (`new URL(endpoint).origin`).
pub fn vapid_audience(endpoint: &str) -> Result<String, String> {
    let url = url::Url::parse(endpoint).map_err(|e| format!("invalid push endpoint: {e}"))?;
    Ok(url.origin().ascii_serialization())
}

/// Sign an ES256 VAPID JWT (raw `r || s`, 64 bytes) with the private JWK.
pub fn vapid_token(private_key: &Jwk, claims: &VapidClaims) -> Result<String, String> {
    let pub_raw = raw_public_key(private_key)?;
    let d_b64 = private_key
        .d
        .as_deref()
        .ok_or("the VAPID private key has no d scalar")?;
    let d_raw = unb64url(d_b64)?;
    let rng = SystemRandom::new();
    let kp = EcdsaKeyPair::from_private_key_and_public_key(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        &d_raw,
        &pub_raw,
        &rng,
    )
    .map_err(|_| "invalid VAPID private key".to_string())?;
    let head = b64url(
        json!({ "typ": "JWT", "alg": "ES256" })
            .to_string()
            .as_bytes(),
    );
    let body = b64url(
        json!({ "aud": claims.aud, "sub": claims.sub, "exp": claims.exp })
            .to_string()
            .as_bytes(),
    );
    let signed = format!("{head}.{body}");
    let sig = kp
        .sign(&rng, signed.as_bytes())
        .map_err(|_| "VAPID signing failed".to_string())?;
    Ok(format!("{signed}.{}", b64url(sig.as_ref())))
}

/// Verify an ES256 VAPID JWT against the public JWK.
pub fn verify_vapid_token(public_key: &Jwk, token: &str) -> Option<VapidClaims> {
    let mut parts = token.split('.');
    let head = parts.next()?;
    let body = parts.next()?;
    let sig = parts.next()?;
    if parts.next().is_some() || head.is_empty() || body.is_empty() || sig.is_empty() {
        return None;
    }
    let pub_raw = raw_public_key(public_key).ok()?;
    let sig_raw = unb64url(sig).ok()?;
    let signed = format!("{head}.{body}");
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &pub_raw)
        .verify(signed.as_bytes(), &sig_raw)
        .ok()?;
    let claims: Value = serde_json::from_slice(&unb64url(body).ok()?).ok()?;
    let obj = claims.as_object()?;
    let aud = obj.get("aud")?.as_str()?.to_string();
    let sub = obj.get("sub")?.as_str()?.to_string();
    let exp = obj.get("exp")?.as_i64()?;
    Some(VapidClaims { aud, sub, exp })
}

struct ExactLen(usize);

impl KeyType for ExactLen {
    fn len(&self) -> usize {
        self.0
    }
}

fn hkdf_derive(ikm: &[u8], salt: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>, String> {
    let prk = Salt::new(HKDF_SHA256, salt).extract(ikm);
    let infos = [info];
    let okm = prk
        .expand(&infos, ExactLen(len))
        .map_err(|_| "HKDF expand failed".to_string())?;
    let mut out = vec![0u8; len];
    okm.fill(&mut out)
        .map_err(|_| "HKDF fill failed".to_string())?;
    Ok(out)
}

/// RFC 8291: encrypt `plaintext` as one `aes128gcm` record.
/// When `sender` is `None`, uses `ring` ephemeral P-256 ECDH and random salt.
/// When `sender` is `Some`, uses deterministic P-256 ECDH with the caller's
/// fixed sender (for RFC 8291 test vectors).
pub fn encrypt_payload(
    plaintext: &[u8],
    p256dh: &str,
    auth: &str,
    sender: Option<&Sender>,
) -> Result<Vec<u8>, String> {
    let ua_public = unb64url(p256dh)?;
    let auth_bytes = unb64url(auth)?;
    if ua_public.len() != 65 {
        return Err("the subscription's p256dh is not a P-256 point".into());
    }
    if auth_bytes.len() != 16 {
        return Err("the subscription's auth secret is not 16 bytes".into());
    }

    let (ecdh, as_public, salt) = match sender {
        None => {
            let rng = SystemRandom::new();
            let private = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)
                .map_err(|_| "failed to generate ECDH sender key".to_string())?;
            let as_pub = private
                .compute_public_key()
                .map_err(|_| "failed to compute sender public key".to_string())?
                .as_ref()
                .to_vec();
            let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, &ua_public);
            let secret = agreement::agree_ephemeral(private, &peer, |shared| shared.to_vec())
                .map_err(|_| "ECDH agreement failed".to_string())?;
            let mut salt = [0u8; 16];
            rng.fill(&mut salt)
                .map_err(|_| "failed to generate salt".to_string())?;
            (secret, as_pub, salt)
        }
        Some(s) => {
            let d_b64 = s
                .private_key
                .d
                .as_deref()
                .ok_or("sender private key missing d")?;
            let d_bytes = unb64url(d_b64)?;
            let secret = p256_ecdh_static(&d_bytes, &ua_public)?;
            (secret, s.public_key.clone(), s.salt)
        }
    };

    let mut webpush_info = Vec::with_capacity(14 + ua_public.len() + as_public.len());
    webpush_info.extend_from_slice(b"WebPush: info\0");
    webpush_info.extend_from_slice(&ua_public);
    webpush_info.extend_from_slice(&as_public);

    let ikm = hkdf_derive(&ecdh, &auth_bytes, &webpush_info, 32)?;
    let cek = hkdf_derive(&ikm, &salt, b"Content-Encoding: aes128gcm\0", 16)?;
    let nonce_bytes = hkdf_derive(&ikm, &salt, b"Content-Encoding: nonce\0", 12)?;

    let unbound = UnboundKey::new(&AES_128_GCM, &cek)
        .map_err(|_| "failed to create AES-128-GCM key".to_string())?;
    let key = LessSafeKey::new(unbound);
    let nonce = Nonce::try_assume_unique_for_key(&nonce_bytes)
        .map_err(|_| "invalid AES-128-GCM nonce".to_string())?;

    let mut in_out = Vec::with_capacity(plaintext.len() + 1 + 16);
    in_out.extend_from_slice(plaintext);
    in_out.push(0x02);
    key.seal_in_place_append_tag(nonce, Aad::empty(), &mut in_out)
        .map_err(|_| "AES-128-GCM encryption failed".to_string())?;

    let mut out = Vec::with_capacity(16 + 4 + 1 + as_public.len() + in_out.len());
    out.extend_from_slice(&salt);
    out.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    out.push(as_public.len() as u8);
    out.extend_from_slice(&as_public);
    out.extend_from_slice(&in_out);
    Ok(out)
}

/// Map an HTTP status code from a push service to a `PushOutcome`.
pub fn outcome_of(status: u16) -> PushOutcome {
    if (200..300).contains(&status) {
        PushOutcome::Sent
    } else if status == 404 || status == 410 {
        PushOutcome::Gone
    } else if status == 429 {
        PushOutcome::Retry
    } else if status == 413 {
        PushOutcome::TooBig
    } else {
        PushOutcome::Failed
    }
}

/// Build one signed and encrypted Web Push POST request.
#[allow(clippy::too_many_arguments)]
pub fn build_push(
    endpoint: &str,
    p256dh: &str,
    auth: &str,
    payload: &str,
    vapid: &VapidPair,
    subject: &str,
    ttl: u64,
    urgency: PushUrgency,
    now_ms: i64,
    sender: Option<&Sender>,
) -> Result<PushRequest, String> {
    let claims = VapidClaims {
        aud: vapid_audience(endpoint)?,
        sub: subject.to_string(),
        exp: now_ms.div_euclid(1000) + VAPID_LIFE,
    };
    let token = vapid_token(&vapid.private_key, &claims)?;
    let pub_raw = raw_public_key(&vapid.public_key)?;
    let body = encrypt_payload(payload.as_bytes(), p256dh, auth, sender)?;
    let mut headers = BTreeMap::new();
    headers.insert(
        "authorization".into(),
        format!("vapid t={token}, k={}", b64url(&pub_raw)),
    );
    headers.insert("content-encoding".into(), "aes128gcm".into());
    headers.insert("content-type".into(), "application/octet-stream".into());
    headers.insert("content-length".into(), body.len().to_string());
    headers.insert("ttl".into(), ttl.to_string());
    headers.insert("urgency".into(), urgency.as_str().into());
    Ok(PushRequest {
        url: endpoint.to_string(),
        headers,
        body,
    })
}

// ---------- Minimal pure-Rust P-256 ECDH for deterministic RFC 8291 Sender ----------
// Field prime p = 2^256 - 2^224 + 2^192 + 2^96 - 1 (NIST P-256)
// Little-endian 4x64-bit limbs.

const P: [u64; 4] = [
    0xFFFF_FFFF_FFFF_FFFF,
    0x0000_0000_FFFF_FFFF,
    0x0000_0000_0000_0000,
    0xFFFF_FFFF_0000_0001,
];

fn from_be32(b: &[u8]) -> Result<[u64; 4], String> {
    if b.len() != 32 {
        return Err("expected 32 bytes for P-256 field element".into());
    }
    Ok([
        u64::from_be_bytes(b[24..32].try_into().unwrap()),
        u64::from_be_bytes(b[16..24].try_into().unwrap()),
        u64::from_be_bytes(b[8..16].try_into().unwrap()),
        u64::from_be_bytes(b[0..8].try_into().unwrap()),
    ])
}

fn to_be32(a: [u64; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    for limb in a.iter().rev() {
        out.extend_from_slice(&limb.to_be_bytes());
    }
    out
}

fn ge(a: [u64; 4], b: [u64; 4]) -> bool {
    for i in (0..4).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

fn sub_raw(a: [u64; 4], b: [u64; 4]) -> ([u64; 4], bool) {
    let mut out = [0u64; 4];
    let mut borrow = 0u128;
    for i in 0..4 {
        let ai = a[i] as u128;
        let bi = b[i] as u128 + borrow;
        if ai >= bi {
            out[i] = (ai - bi) as u64;
            borrow = 0;
        } else {
            out[i] = ((1u128 << 64) + ai - bi) as u64;
            borrow = 1;
        }
    }
    (out, borrow != 0)
}

fn add_raw(a: [u64; 4], b: [u64; 4]) -> ([u64; 4], bool) {
    let mut out = [0u64; 4];
    let mut carry = 0u128;
    for i in 0..4 {
        let sum = a[i] as u128 + b[i] as u128 + carry;
        out[i] = sum as u64;
        carry = sum >> 64;
    }
    (out, carry != 0)
}

fn fadd(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    let (s, c) = add_raw(a, b);
    if c || ge(s, P) { sub_raw(s, P).0 } else { s }
}

fn fsub(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    let (d, borrow) = sub_raw(a, b);
    if borrow { add_raw(d, P).0 } else { d }
}

fn fmul(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    // 512-bit product in 32-bit limbs for simple, exact NIST P-256 reduction.
    let mut t = [0u64; 8];
    for i in 0..4 {
        let mut carry = 0u128;
        for j in 0..4 {
            let prod = (a[i] as u128) * (b[j] as u128) + (t[i + j] as u128) + carry;
            t[i + j] = prod as u64;
            carry = prod >> 64;
        }
        t[i + 4] = carry as u64;
    }
    // Extract 16 32-bit words c0..c15 (little-endian).
    let mut c = [0i128; 16];
    for i in 0..8 {
        c[2 * i] = (t[i] & 0xFFFF_FFFF) as i128;
        c[2 * i + 1] = (t[i] >> 32) as i128;
    }
    // NIST FIPS 186-4 P-256 fast reduction:
    // s1 = (c7, c6, c5, c4, c3, c2, c1, c0)
    // s2 = (c15, c14, c13, c12, c11, 0, 0, 0)
    // s3 = (0, c15, c14, c13, c12, 0, 0, 0)
    // s4 = (c15, c14, 0, 0, 0, c10, c9, c8)
    // s5 = (c8, c13, c15, c14, c13, c11, c10, c9)
    // s6 = (c10, c8, 0, 0, 0, c13, c12, c11)
    // s7 = (c11, c9, 0, 0, c15, c14, c13, c12)
    // s8 = (c12, 0, c10, c9, c8, c15, c14, c13)
    // s9 = (c13, 0, c11, c10, c9, 0, c15, c14)
    // r = s1 + 2*s2 + 2*s3 + s4 + s5 - s6 - s7 - s8 - s9 (mod p)
    let mut w = [0i128; 8];
    w[0] = c[0] + c[8] + c[9] - c[11] - c[12] - c[13] - c[14];
    w[1] = c[1] + c[9] + c[10] - c[12] - c[13] - c[14] - c[15];
    w[2] = c[2] + c[10] + c[11] - c[13] - c[14] - c[15];
    w[3] = c[3] + 2 * c[11] + 2 * c[12] + c[13] - c[15] - c[8] - c[9];
    w[4] = c[4] + 2 * c[12] + 2 * c[13] + c[14] - c[9] - c[10];
    w[5] = c[5] + 2 * c[13] + 2 * c[14] + c[15] - c[10] - c[11];
    w[6] = c[6] + 2 * c[14] + 2 * c[15] + c[14] + c[13] - c[8] - c[9];
    w[7] = c[7] + 2 * c[15] + c[15] + c[8] - c[10] - c[11] - c[12] - c[13];

    // Propagate signed carries across 32-bit limbs, folding top carry using
    // 2^256 ≡ 2^224 - 2^192 - 2^96 + 1 (mod p).
    for _ in 0..4 {
        let mut carry = 0i128;
        for wi in &mut w {
            let v = *wi + carry;
            *wi = v & 0xFFFF_FFFF;
            carry = v >> 32;
        }
        if carry == 0 {
            break;
        }
        w[0] += carry;
        w[3] -= carry;
        w[6] -= carry;
        w[7] += carry;
    }
    let mut out = [
        (w[0] as u64) | ((w[1] as u64) << 32),
        (w[2] as u64) | ((w[3] as u64) << 32),
        (w[4] as u64) | ((w[5] as u64) << 32),
        (w[6] as u64) | ((w[7] as u64) << 32),
    ];
    while ge(out, P) {
        out = sub_raw(out, P).0;
    }
    out
}

fn fsq(a: [u64; 4]) -> [u64; 4] {
    fmul(a, a)
}

fn finv(a: [u64; 4]) -> [u64; 4] {
    // a^(p-2) mod p
    let exp = sub_raw(P, [2, 0, 0, 0]).0;
    let mut res = [1, 0, 0, 0];
    let mut base = a;
    for limb in exp {
        for bit in 0..64 {
            if (limb >> bit) & 1 == 1 {
                res = fmul(res, base);
            }
            base = fsq(base);
        }
    }
    res
}

#[derive(Clone, Copy)]
struct Jac {
    x: [u64; 4],
    y: [u64; 4],
    z: [u64; 4],
}

impl Jac {
    const INF: Self = Self {
        x: [0; 4],
        y: [1, 0, 0, 0],
        z: [0; 4],
    };
    fn is_inf(&self) -> bool {
        self.z == [0; 4]
    }
}

fn jac_double(p: Jac) -> Jac {
    if p.is_inf() || p.y == [0; 4] {
        return Jac::INF;
    }
    // For P-256, a = -3, so M = 3*(X - Z^2)*(X + Z^2)
    let z2 = fsq(p.z);
    let m1 = fsub(p.x, z2);
    let m2 = fadd(p.x, z2);
    let prod = fmul(m1, m2);
    let m = fadd(fadd(prod, prod), prod);
    let y2 = fsq(p.y);
    let xy2 = fmul(p.x, y2);
    let s = fadd(fadd(xy2, xy2), fadd(xy2, xy2));
    let x3 = fsub(fsq(m), fadd(s, s));
    let y4 = fsq(y2);
    let y4_2 = fadd(y4, y4);
    let y4_4 = fadd(y4_2, y4_2);
    let y4_8 = fadd(y4_4, y4_4);
    let y3 = fsub(fmul(m, fsub(s, x3)), y4_8);
    let yz = fmul(p.y, p.z);
    let z3 = fadd(yz, yz);
    Jac {
        x: x3,
        y: y3,
        z: z3,
    }
}

fn jac_add(p: Jac, q: Jac) -> Jac {
    if p.is_inf() {
        return q;
    }
    if q.is_inf() {
        return p;
    }
    let z1z1 = fsq(p.z);
    let z2z2 = fsq(q.z);
    let u1 = fmul(p.x, z2z2);
    let u2 = fmul(q.x, z1z1);
    let s1 = fmul(p.y, fmul(q.z, z2z2));
    let s2 = fmul(q.y, fmul(p.z, z1z1));
    if u1 == u2 {
        return if s1 == s2 { jac_double(p) } else { Jac::INF };
    }
    let h = fsub(u2, u1);
    let r = fsub(s2, s1);
    let h2 = fsq(h);
    let h3 = fmul(h, h2);
    let u1h2 = fmul(u1, h2);
    let x3 = fsub(fsub(fsq(r), h3), fadd(u1h2, u1h2));
    let y3 = fsub(fmul(r, fsub(u1h2, x3)), fmul(s1, h3));
    let z3 = fmul(fmul(p.z, q.z), h);
    Jac {
        x: x3,
        y: y3,
        z: z3,
    }
}

fn p256_ecdh_static(d: &[u8], peer_uncompressed: &[u8]) -> Result<Vec<u8>, String> {
    if peer_uncompressed.len() != 65 || peer_uncompressed[0] != 0x04 {
        return Err("peer public key is not an uncompressed P-256 point".into());
    }
    let scalar = from_be32(d)?;
    let px = from_be32(&peer_uncompressed[1..33])?;
    let py = from_be32(&peer_uncompressed[33..65])?;
    let base = Jac {
        x: px,
        y: py,
        z: [1, 0, 0, 0],
    };
    let mut acc = Jac::INF;
    let mut cur = base;
    for limb in scalar {
        for bit in 0..64 {
            if (limb >> bit) & 1 == 1 {
                acc = jac_add(acc, cur);
            }
            cur = jac_double(cur);
        }
    }
    if acc.is_inf() {
        return Err("ECDH produced point at infinity".into());
    }
    let z_inv = finv(acc.z);
    let x_aff = fmul(acc.x, fsq(z_inv));
    Ok(to_be32(x_aff))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RFC_PLAINTEXT: &str = "When I grow up, I want to be a watermelon";
    const RFC_UA_PUBLIC: &str =
        "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
    const RFC_AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
    const RFC_AS_PUBLIC: &str =
        "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8";
    const RFC_AS_PRIVATE: &str = "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw";
    const RFC_SALT: &str = "DGv6ra1nlYgDCS1FRnbzlw";
    const RFC_BODY: &str = "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN";

    fn rfc_sender() -> Sender {
        let public_key = unb64url(RFC_AS_PUBLIC).unwrap();
        let salt_vec = unb64url(RFC_SALT).unwrap();
        let mut salt = [0u8; 16];
        salt.copy_from_slice(&salt_vec);
        Sender {
            private_key: point_jwk(&public_key, Some(RFC_AS_PRIVATE)).unwrap(),
            public_key,
            salt,
        }
    }

    #[test]
    fn base64url_round_trips_without_padding() {
        let bytes = [0u8, 1, 2, 250, 251, 252, 253, 254, 255];
        let s = b64url(&bytes);
        assert!(!s.contains('='));
        assert!(!s.contains('+') && !s.contains('/'));
        assert_eq!(unb64url(&s).unwrap(), bytes);
    }

    #[test]
    fn rfc_8291_example_encrypts_to_published_body() {
        let body = encrypt_payload(
            RFC_PLAINTEXT.as_bytes(),
            RFC_UA_PUBLIC,
            RFC_AUTH,
            Some(&rfc_sender()),
        )
        .unwrap();
        assert_eq!(body.len(), 144);
        assert_eq!(b64url(&body), RFC_BODY);
    }

    #[test]
    fn fresh_sender_encrypts_and_bad_keys_are_refused() {
        let a = encrypt_payload(b"hi", RFC_UA_PUBLIC, RFC_AUTH, None).unwrap();
        let b = encrypt_payload(b"hi", RFC_UA_PUBLIC, RFC_AUTH, None).unwrap();
        assert_ne!(b64url(&a), b64url(&b));
        // salt(16) + rs(4) + idlen(1) + key(65) + plaintext(2) + delim(1) + tag(16)
        assert_eq!(a.len(), 16 + 4 + 1 + 65 + 3 + 16);
        assert_eq!(&a[16..21], &[0, 0, 16, 0, 65]);

        assert!(
            encrypt_payload(&[0], "AAAA", RFC_AUTH, None)
                .unwrap_err()
                .contains("p256dh")
        );
        assert!(
            encrypt_payload(&[0], RFC_UA_PUBLIC, "AAAA", None)
                .unwrap_err()
                .contains("auth")
        );
    }

    #[test]
    fn vapid_pair_signs_verifies_and_builds_push() {
        let pair = generate_vapid().unwrap();
        let claims = VapidClaims {
            aud: "https://fcm.googleapis.com".into(),
            sub: "mailto:canopy@localhost".into(),
            exp: 1_800_000_000,
        };
        let token = vapid_token(&pair.private_key, &claims).unwrap();
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        let head: Value = serde_json::from_slice(&unb64url(parts[0]).unwrap()).unwrap();
        assert_eq!(head, json!({ "typ": "JWT", "alg": "ES256" }));
        assert_eq!(unb64url(parts[2]).unwrap().len(), 64);
        assert_eq!(verify_vapid_token(&pair.public_key, &token), Some(claims));
        let other = generate_vapid().unwrap();
        assert_eq!(verify_vapid_token(&other.public_key, &token), None);

        let raw = raw_public_key(&pair.public_key).unwrap();
        assert_eq!(raw.len(), 65);
        assert_eq!(raw[0], 4);
        let back = point_jwk(&raw, None).unwrap();
        assert_eq!(back.x, pair.public_key.x);
        assert_eq!(back.y, pair.public_key.y);
        assert_eq!(
            vapid_audience("https://fcm.googleapis.com/fcm/send/abc:def").unwrap(),
            "https://fcm.googleapis.com"
        );

        let req = build_push(
            "https://push.example.net/push/abc",
            RFC_UA_PUBLIC,
            RFC_AUTH,
            r#"{"key":"x"}"#,
            &pair,
            "mailto:a@b",
            3600,
            PushUrgency::High,
            1_700_000_000_000,
            Some(&rfc_sender()),
        )
        .unwrap();
        assert_eq!(req.url, "https://push.example.net/push/abc");
        assert_eq!(req.headers["content-encoding"], "aes128gcm");
        assert_eq!(req.headers["content-type"], "application/octet-stream");
        assert_eq!(req.headers["ttl"], "3600");
        assert_eq!(req.headers["urgency"], "high");
        assert_eq!(req.headers["content-length"], req.body.len().to_string());
        assert!(!req.headers.contains_key("crypto-key"));
        let auth = &req.headers["authorization"];
        let rest = auth.strip_prefix("vapid t=").unwrap();
        let (tok, k) = rest.split_once(", k=").unwrap();
        assert_eq!(k, b64url(&raw));
        let verified = verify_vapid_token(&pair.public_key, tok).unwrap();
        assert_eq!(verified.aud, "https://push.example.net");
        assert_eq!(verified.sub, "mailto:a@b");
        assert_eq!(verified.exp, 1_700_000_000 + 12 * 3600);
    }

    #[test]
    fn outcome_of_maps_statuses() {
        assert_eq!(outcome_of(201), PushOutcome::Sent);
        assert_eq!(outcome_of(200), PushOutcome::Sent);
        assert_eq!(outcome_of(404), PushOutcome::Gone);
        assert_eq!(outcome_of(410), PushOutcome::Gone);
        assert_eq!(outcome_of(429), PushOutcome::Retry);
        assert_eq!(outcome_of(413), PushOutcome::TooBig);
        assert_eq!(outcome_of(500), PushOutcome::Failed);
        assert_eq!(outcome_of(400), PushOutcome::Failed);
    }
}
