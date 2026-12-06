//! age for the secret store (`src/core/secretcrypt.ts`). One value is sealed
//! alone to its machines, and the sealed record carries its name and
//! rotation stamp, so a ciphertext copied under another name, or an old one
//! restored, fails to open. A machine's identity can be wrapped by a
//! passphrase (age's scrypt). The file's signing keys are ed25519.
//!
//! Every file written here is what the TypeScript's age-encryption 0.3.1
//! writes, layout for layout: the header's stanzas in the order the
//! recipients came, each body in 64-column lines, the payload in one STREAM,
//! and the ASCII armor in 64-column lines with a newline after the footer.
//! The `age` crate reads (`Decryptor`) and makes identities, but its own
//! writer adds a random "grease" stanza to every header that is not a
//! passphrase's, which age-encryption never writes, so the header and the
//! payload are put together here from ring's X25519, HKDF-SHA256, HMAC and
//! ChaCha20-Poly1305 and the scrypt crate. A key or recipient that is not
//! bech32 is refused in @scure/base's words, as the TypeScript refuses it.
//!
//! The signing keys are what WebCrypto exports: the private half as the
//! 48-byte PKCS#8 v1 document, the public half raw, each base64. ed25519
//! signatures are deterministic, so a file signed here and one signed by
//! the TypeScript with the same key are the same bytes.
//!
//! No error here names a value: callers put these messages in routes and
//! logs. Left out: post-quantum and tag recipients (`age1pq1`, `age1tag1`),
//! which the file's key check refuses before anything is sealed to them.

use age::secrecy::{ExposeSecret as _, SecretString};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::KeyPair as _;
use ring::{aead, agreement, hkdf, hmac, signature};
use serde_json::{Value, json};
use std::io::Read as _;

pub const AGE_HEAD: &str = "-----BEGIN AGE ENCRYPTED FILE-----";
const AGE_FOOT: &str = "-----END AGE ENCRYPTED FILE-----";
const CHUNK: usize = 64 * 1024;

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    SystemRandom::new()
        .fill(&mut b)
        .expect("the system's random source answers");
    b
}

/* ---------- bech32, as @scure/base decodes it ---------- */

const BECH: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";

fn polymod_step(pre: u32) -> u32 {
    let b = pre >> 25;
    let mut chk = (pre & 0x1ff_ffff) << 5;
    for (i, g) in [
        0x3b6a_57b2u32,
        0x2650_8e6d,
        0x1ea1_19fa,
        0x3d42_33dd,
        0x2a14_62b3,
    ]
    .iter()
    .enumerate()
    {
        if (b >> i) & 1 == 1 {
            chk ^= g;
        }
    }
    chk
}

/// The six letters of bech32's checksum over a prefix and its words.
fn bech_checksum(prefix: &str, words: &[u8]) -> String {
    let mut chk = 1u32;
    for c in prefix.bytes() {
        chk = polymod_step(chk) ^ u32::from(c >> 5);
    }
    chk = polymod_step(chk);
    for c in prefix.bytes() {
        chk = polymod_step(chk) ^ u32::from(c & 0x1f);
    }
    for w in words {
        chk = polymod_step(chk) ^ u32::from(*w);
    }
    for _ in 0..6 {
        chk = polymod_step(chk);
    }
    chk ^= 1;
    (0..6)
        .map(|i| BECH[((chk >> (5 * (5 - i))) & 31) as usize] as char)
        .collect()
}

/// `bech32.decodeToBytes(s)` from @scure/base: the prefix and the bytes,
/// or the library's own words for what is wrong.
fn bech32_decode(s: &str) -> Result<(String, Vec<u8>), String> {
    let slen = s.encode_utf16().count();
    if !(8..=90).contains(&slen) {
        return Err(format!("invalid string length {slen}, expected (8..90)"));
    }
    let lowered = s.to_lowercase();
    if s != lowered {
        let printable = s
            .chars()
            .all(|c| matches!(c as u32, 0x21..=0x60 | 0x7b..=0x7e));
        if !printable {
            if s.chars().any(|c| !(33..=126).contains(&(c as u32))) {
                return Err("bech32.decode input: printable ASCII expected".into());
            }
            return Err("mixed-case string not allowed".into());
        }
    }
    let Some(sep) = lowered.rfind('1').filter(|i| *i > 0) else {
        return Err("invalid separator \"1\"".into());
    };
    let prefix = &lowered[..sep];
    let data = &lowered[sep + 1..];
    if data.chars().count() < 6 {
        return Err("invalid data length".into());
    }
    let mut digits = Vec::with_capacity(data.len());
    for c in data.chars() {
        match BECH.iter().position(|b| *b as char == c) {
            Some(d) => digits.push(d as u8),
            None => {
                return Err(format!(
                    "Unknown letter \"{c}\". Allowed: {}",
                    std::str::from_utf8(BECH).unwrap_or_default()
                ));
            }
        }
    }
    let words = &digits[..digits.len() - 6];
    if !data.ends_with(&bech_checksum(prefix, words)) {
        return Err(format!("Invalid checksum in {s}"));
    }
    // five bits to eight, strict: no leftover word, no set pad bit
    let mut out = Vec::with_capacity(words.len() * 5 / 8);
    let (mut carry, mut pos) = (0u32, 0u32);
    for w in words {
        carry = ((carry << 5) | u32::from(*w)) & 0xffff;
        pos += 5;
        while pos >= 8 {
            out.push(((carry >> (pos - 8)) & 0xff) as u8);
            pos -= 8;
        }
    }
    let pad = (carry << (8 - pos)) & 0xff;
    if pos >= 5 {
        return Err("Excess padding".into());
    }
    if pad > 0 {
        return Err(format!("Non-zero padding: {pad}"));
    }
    Ok((prefix.to_string(), out))
}

/// `new X25519Recipient(s)`: the recipient's public key.
fn recipient_key(s: &str) -> Result<[u8; 32], String> {
    if s.starts_with("age1pq1") || s.starts_with("age1tag1") || s.starts_with("age1tagpq1") {
        return Err("this port seals to X25519 recipients only".into());
    }
    if !s.starts_with("age1") {
        return Err("unrecognized recipient type".into());
    }
    let (prefix, bytes) = bech32_decode(s)?;
    if prefix.to_lowercase() != "age" || bytes.len() != 32 {
        return Err("invalid recipient".into());
    }
    let mut k = [0u8; 32];
    k.copy_from_slice(&bytes);
    Ok(k)
}

/// `Decrypter.addIdentity(s)` for a string: the identity, or the words the
/// TypeScript throws before it tries to open anything.
fn parse_identity(s: &str) -> Result<age::x25519::Identity, String> {
    if !s.starts_with("AGE-SECRET-KEY-1") {
        return Err(if s.starts_with("AGE-SECRET-KEY-PQ-1") {
            "this port opens with X25519 identities only".into()
        } else {
            "unrecognized identity type".into()
        });
    }
    let (prefix, bytes) = bech32_decode(s)?;
    if prefix.to_uppercase() != "AGE-SECRET-KEY-" || bytes.len() != 32 {
        return Err("invalid identity".into());
    }
    s.parse::<age::x25519::Identity>()
        .map_err(|_| "invalid identity".to_string())
}

/* ---------- the file as age-encryption writes it ---------- */

struct Len32;
impl hkdf::KeyType for Len32 {
    fn len(&self) -> usize {
        32
    }
}

fn hkdf32(salt: &[u8], label: &[u8], ikm: &[u8]) -> [u8; 32] {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
    let mut out = [0u8; 32];
    prk.expand(&[label], Len32)
        .and_then(|okm| okm.fill(&mut out))
        .expect("32 bytes is in HKDF-SHA256's range");
    out
}

fn chacha_seal(key: &[u8; 32], nonce: [u8; 12], data: &[u8]) -> Vec<u8> {
    let k = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::CHACHA20_POLY1305, key).expect("a 32-byte key"),
    );
    let mut buf = data.to_vec();
    k.seal_in_place_append_tag(
        aead::Nonce::assume_unique_for_key(nonce),
        aead::Aad::empty(),
        &mut buf,
    )
    .expect("a chunk well under the limit");
    buf
}

struct Stanza {
    args: Vec<String>,
    body: Vec<u8>,
}

/// `X25519Recipient.wrapFileKey`.
fn x25519_stanza(file_key: &[u8; 16], recipient: &[u8; 32]) -> Result<Stanza, String> {
    let rng = SystemRandom::new();
    let eph = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &rng)
        .map_err(|_| "no ephemeral key".to_string())?;
    let share = eph
        .compute_public_key()
        .map_err(|_| "no ephemeral key".to_string())?;
    let mut salt = share.as_ref().to_vec();
    salt.extend_from_slice(recipient);
    let peer = agreement::UnparsedPublicKey::new(&agreement::X25519, recipient);
    let key = agreement::agree_ephemeral(eph, &peer, |secret| {
        hkdf32(&salt, b"age-encryption.org/v1/X25519", secret)
    })
    .map_err(|_| "invalid recipient".to_string())?;
    Ok(Stanza {
        args: vec!["X25519".into(), STANDARD_NO_PAD.encode(share.as_ref())],
        body: chacha_seal(&key, [0; 12], file_key),
    })
}

/// `ScryptRecipient.wrapFileKey`.
fn scrypt_stanza(file_key: &[u8; 16], passphrase: &str, log_n: u8) -> Result<Stanza, String> {
    let salt: [u8; 16] = random();
    let mut label = b"age-encryption.org/v1/scrypt".to_vec();
    label.extend_from_slice(&salt);
    let params = scrypt::Params::new(log_n, 8, 1, 32).map_err(|e| e.to_string())?;
    let mut key = [0u8; 32];
    scrypt::scrypt(passphrase.as_bytes(), &label, &params, &mut key).map_err(|e| e.to_string())?;
    Ok(Stanza {
        args: vec![
            "scrypt".into(),
            STANDARD_NO_PAD.encode(salt),
            log_n.to_string(),
        ],
        body: chacha_seal(&key, [0; 12], file_key),
    })
}

/// `encodeHeaderNoMAC`: each body in lines of 48 bytes, and an empty line
/// after a body whose length is a multiple of 48.
fn header_no_mac(stanzas: &[Stanza]) -> Vec<u8> {
    let mut s = String::from("age-encryption.org/v1\n");
    for st in stanzas {
        s.push_str(&format!("-> {}\n", st.args.join(" ")));
        for chunk in st.body.chunks(48) {
            s.push_str(&STANDARD_NO_PAD.encode(chunk));
            s.push('\n');
        }
        if st.body.len().is_multiple_of(48) {
            s.push('\n');
        }
    }
    s.push_str("---");
    s.into_bytes()
}

/// `Encrypter.encrypt`: the header, its MAC, the nonce and the payload.
fn encrypt(file_key: &[u8; 16], stanzas: &[Stanza], plaintext: &[u8]) -> Vec<u8> {
    let mac_key = hkdf32(&[], b"header", file_key);
    let mut out = header_no_mac(stanzas);
    let mac = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &mac_key), &out);
    out.extend_from_slice(format!(" {}\n", STANDARD_NO_PAD.encode(mac.as_ref())).as_bytes());
    let nonce: [u8; 16] = random();
    out.extend_from_slice(&nonce);
    let key = hkdf32(&nonce, b"payload", file_key);
    let chunks: Vec<&[u8]> = if plaintext.is_empty() {
        vec![&[]]
    } else {
        plaintext.chunks(CHUNK).collect()
    };
    let mut counter = [0u8; 12];
    for (i, chunk) in chunks.iter().enumerate() {
        if i + 1 == chunks.len() {
            counter[11] = 1;
        }
        out.extend(chacha_seal(&key, counter, chunk));
        for b in counter[..11].iter_mut().rev() {
            *b = b.wrapping_add(1);
            if *b != 0 {
                break;
            }
        }
    }
    out
}

/// `armor.encode`: the header line, base64 in lines of 48 bytes, the footer
/// line, each ended by a newline.
fn armor(file: &[u8]) -> String {
    let mut s = format!("{AGE_HEAD}\n");
    for chunk in file.chunks(48) {
        s.push_str(&STANDARD.encode(chunk));
        s.push('\n');
    }
    s.push_str(AGE_FOOT);
    s.push('\n');
    s
}

/// `armor.decode`, as strict as age-encryption's: whitespace around it, LF
/// or CRLF, lines of 64 but the last, padded base64.
fn dearmor(text: &str) -> Option<Vec<u8>> {
    let trimmed = crate::pathx::js_trim(text).replace("\r\n", "\n");
    let mut lines: Vec<&str> = trimmed.split('\n').collect();
    if lines.first() != Some(&AGE_HEAD) {
        return None;
    }
    lines.remove(0);
    if lines.pop() != Some(AGE_FOOT) {
        return None;
    }
    let n = lines.len();
    let lengths_ok = lines.iter().enumerate().all(|(i, l)| {
        if i + 1 == n {
            !l.is_empty() && l.len() <= 64 && l.len().is_multiple_of(4)
        } else {
            l.len() == 64
        }
    });
    let alphabet_ok = lines.iter().all(|l| {
        !l.is_empty()
            && l.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
    });
    if !lengths_ok || !alphabet_ok {
        return None;
    }
    STANDARD.decode(lines.concat()).ok()
}

/// `TextDecoder().decode`: lossy UTF-8 with a leading byte-order mark dropped.
fn text_of(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    s.strip_prefix('\u{feff}').unwrap_or(&s).to_string()
}

fn decrypt_with(bytes: &[u8], identity: &dyn age::Identity) -> Option<Vec<u8>> {
    let d = age::Decryptor::new(bytes).ok()?;
    let mut r = d.decrypt(std::iter::once(identity)).ok()?;
    let mut out = vec![];
    r.read_to_end(&mut out).ok()?;
    Some(out)
}

/* ---------- what the store calls ---------- */

/// `newIdentity()`: a fresh X25519 identity and its recipient.
pub fn new_identity() -> (String, String) {
    let id = age::x25519::Identity::generate();
    let identity = id.to_string().expose_secret().to_string();
    (identity, id.to_public().to_string())
}

/// `sealValue()`: the value with its name and stamp, sealed to every
/// recipient, armored.
pub fn seal_value(
    name: &str,
    value: &str,
    rotated: &str,
    recipients: &[String],
) -> Result<String, String> {
    if recipients.is_empty() {
        return Err(format!("{name} needs at least one recipient"));
    }
    let keys = recipients
        .iter()
        .map(|r| recipient_key(r))
        .collect::<Result<Vec<_>, _>>()?;
    let file_key: [u8; 16] = random();
    let stanzas = keys
        .iter()
        .map(|k| x25519_stanza(&file_key, k))
        .collect::<Result<Vec<_>, _>>()?;
    let inner = json!({ "name": name, "value": value, "rotated": rotated });
    let text = serde_json::to_string(&inner).map_err(|e| e.to_string())?;
    Ok(armor(&encrypt(&file_key, &stanzas, text.as_bytes())))
}

/// `openValue()`: the value, when this identity opens it and the record
/// inside carries the name and stamp expected.
pub fn open_value(
    armored: &str,
    identity: &str,
    name: &str,
    rotated: &str,
) -> Result<String, String> {
    let id = parse_identity(identity)?;
    let text = dearmor(armored)
        .and_then(|b| decrypt_with(&b, &id))
        .map(|b| text_of(&b))
        .ok_or_else(|| format!("{name} does not open with this key"))?;
    let inner = match crate::jsjson::parse(&text) {
        Ok(Some(v)) => v,
        Ok(None) => return Err(format!("{name} holds no sealed record")),
        Err(_) => return Err(format!("{name} holds a record this port cannot read")),
    };
    let s = |k: &str| inner.get(k).and_then(Value::as_str);
    let (Some(n), Some(v), Some(r)) = (s("name"), s("value"), s("rotated")) else {
        return Err(format!("{name} holds no sealed record"));
    };
    if n != name {
        return Err(format!("{name} holds a value sealed under another name"));
    }
    if r != rotated {
        return Err(format!("{name} holds a value from another rotation"));
    }
    Ok(v.to_string())
}

/// `resealValue()`: the same value and stamp, sealed to a new set of
/// recipients.
pub fn reseal_value(
    armored: &str,
    identity: &str,
    name: &str,
    rotated: &str,
    recipients: &[String],
) -> Result<String, String> {
    let value = open_value(armored, identity, name, rotated)?;
    seal_value(name, &value, rotated, recipients)
}

/// `wrapIdentity()`: an identity under a passphrase. `log_n` is scrypt's
/// work factor: 18 for real keys (about a second), lower only in tests.
pub fn wrap_identity(identity: &str, passphrase: &str, log_n: u8) -> Result<String, String> {
    let file_key: [u8; 16] = random();
    let stanza = scrypt_stanza(&file_key, passphrase, log_n)?;
    Ok(armor(&encrypt(&file_key, &[stanza], identity.as_bytes())))
}

/// `unwrapIdentity()`.
pub fn unwrap_identity(armored: &str, passphrase: &str) -> Result<String, String> {
    let mut id = age::scrypt::Identity::new(SecretString::from(passphrase.to_string()));
    // age-encryption refuses a work factor over 20
    id.set_max_work_factor(20);
    let identity = dearmor(armored)
        .and_then(|b| decrypt_with(&b, &id))
        .map(|b| text_of(&b))
        .ok_or_else(|| "wrong passphrase".to_string())?;
    if !identity.starts_with("AGE-SECRET-KEY-1") {
        return Err("the wrapped file holds no age identity".into());
    }
    Ok(identity)
}

/// The public half of an X25519 identity, in the age recipient spelling used
/// by the secrets file.  Readers need this after a passkeeper opens their
/// local key, but never need to retain or expose the private identity.
pub fn identity_recipient(identity: &str) -> Result<String, String> {
    parse_identity(identity).map(|id| id.to_public().to_string())
}

/// The PKCS#8 v1 head WebCrypto writes before an ed25519 seed.
const PKCS8_HEAD: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

/// `newSigningKey()`: the PKCS#8 private half and the raw public half,
/// base64, as WebCrypto exports them.
pub fn new_signing_key() -> (String, String) {
    let seed: [u8; 32] = random();
    let mut der = PKCS8_HEAD.to_vec();
    der.extend_from_slice(&seed);
    let pair = signature::Ed25519KeyPair::from_seed_unchecked(&seed)
        .expect("any 32 bytes are an ed25519 seed");
    (STANDARD.encode(der), STANDARD.encode(pair.public_key()))
}

/// A private signing key, ready to sign.
pub struct SigningKey(signature::Ed25519KeyPair);

impl SigningKey {
    pub fn sign(&self, bytes: &[u8]) -> Vec<u8> {
        self.0.sign(bytes).as_ref().to_vec()
    }
}

/// `Buffer.from(s, "base64")`: lenient, the URL-safe letters taken too,
/// anything else skipped, stopping at the padding.
pub fn buffer_from_base64(s: &str) -> Vec<u8> {
    let letters: String = s
        .chars()
        .take_while(|c| *c != '=')
        .filter_map(|c| match c {
            '-' => Some('+'),
            '_' => Some('/'),
            c if c.is_ascii_alphanumeric() || c == '+' || c == '/' => Some(c),
            _ => None,
        })
        .collect();
    let keep = if letters.len() % 4 == 1 {
        letters.len() - 1
    } else {
        letters.len()
    };
    let lenient = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    lenient.decode(&letters[..keep]).unwrap_or_default()
}

/// `atob(s)` as bytes: forgiving base64, None where atob throws.
pub fn atob(s: &str) -> Option<Vec<u8>> {
    let mut t: String = s
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' '))
        .collect();
    if t.len().is_multiple_of(4) {
        if t.ends_with("==") {
            t.truncate(t.len() - 2);
        } else if t.ends_with('=') {
            t.truncate(t.len() - 1);
        }
    }
    if t.len() % 4 == 1
        || !t
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    {
        return None;
    }
    let forgiving = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::RequireNone),
    );
    forgiving.decode(t).ok()
}

/// `signingKey()`: the private half imported, as WebCrypto imports PKCS#8.
pub fn signing_key(private_b64: &str) -> Result<SigningKey, String> {
    signature::Ed25519KeyPair::from_pkcs8_maybe_unchecked(&buffer_from_base64(private_b64))
        .map(SigningKey)
        .map_err(|_| "Invalid keyData".to_string())
}

/// `verify` with a raw public key: true only when it signed these bytes.
pub fn verify(public: &[u8], bytes: &[u8], sig: &[u8]) -> bool {
    signature::UnparsedPublicKey::new(&signature::ED25519, public)
        .verify(bytes, sig)
        .is_ok()
}

/// `sameValue()`: equal values, compared without an early exit. The store
/// never writes or reports a digest of a value.
pub fn same_value(a: &str, b: &str) -> bool {
    let (x, y) = (a.as_bytes(), b.as_bytes());
    x.len() == y.len() && x.iter().zip(y).fold(0u8, |acc, (p, q)| acc | (p ^ q)) == 0
}

/// A proposal's place: who sent it, from which file, under which key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalRef {
    pub from: String,
    pub source: String,
    pub key: String,
}

/// `proposalName()`: the name a proposal's value is sealed under, so it
/// opens only as itself.
pub fn proposal_name(p: &ProposalRef) -> String {
    format!("proposal:{}:{}#{}", p.from, p.source, p.key)
}

pub fn seal_proposal(p: &ProposalRef, value: &str, mini_recipient: &str) -> Result<String, String> {
    seal_value(&proposal_name(p), value, "", &[mini_recipient.to_string()])
}

pub fn open_proposal(sealed: &str, identity: &str, p: &ProposalRef) -> Result<String, String> {
    open_value(sealed, identity, &proposal_name(p), "")
}

#[cfg(test)]
mod tests;
