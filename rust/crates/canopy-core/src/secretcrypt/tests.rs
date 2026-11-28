//! secretcrypt.test.ts, case by case, and the files the TypeScript wrote
//! (`ts-fixture.json`, made by age-encryption 0.3.1 and WebCrypto) read here.

use super::*;
use crate::secretfile::{empty_file, parse_secret_file, serialize_file, sign_file, verify_file};
use std::sync::LazyLock;

const V: &str = "fixture-value-0x5eed";
const T1: &str = "2026-10-14T12:00:00.000Z";
const T2: &str = "2026-10-15T12:00:00.000Z";

static TS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("ts-fixture.json")).expect("the fixture is JSON")
});

fn ts(path: &[&str]) -> String {
    let mut v = &*TS;
    for p in path {
        v = &v[*p];
    }
    v.as_str().expect("a string in the fixture").to_string()
}

fn ids() -> (String, String) {
    new_identity()
}

#[test]
fn each_recipient_opens_a_value_another_key_does_not() {
    let (mini, mini_r) = ids();
    let (mac, mac_r) = ids();
    let (other, _) = ids();
    let sealed = seal_value("cf_token", V, T1, &[mini_r, mac_r]).unwrap();
    assert!(sealed.starts_with("-----BEGIN AGE ENCRYPTED FILE-----"));
    assert!(!sealed.contains(V));
    assert_eq!(open_value(&sealed, &mini, "cf_token", T1).unwrap(), V);
    assert_eq!(open_value(&sealed, &mac, "cf_token", T1).unwrap(), V);
    let err = open_value(&sealed, &other, "cf_token", T1).unwrap_err();
    assert!(err.contains("does not open with this key"), "{err}");
}

#[test]
fn a_value_moved_under_another_name_does_not_open_and_the_error_holds_no_value() {
    let (mini, r) = ids();
    let sealed = seal_value("cf_token", V, T1, &[r]).unwrap();
    let err = open_value(&sealed, &mini, "github_token", T1).unwrap_err();
    assert!(err.contains("another name"), "{err}");
    assert!(!err.contains(V));
}

#[test]
fn an_older_ciphertext_put_back_after_a_rotation_does_not_open() {
    let (mini, r) = ids();
    let old = seal_value("cf_token", V, T1, &[r]).unwrap();
    let err = open_value(&old, &mini, "cf_token", T2).unwrap_err();
    assert!(err.contains("another rotation"), "{err}");
}

#[test]
fn resealing_keeps_the_value_and_stamp_and_changes_who_opens_it() {
    let (mini, mini_r) = ids();
    let (mac, mac_r) = ids();
    let sealed = seal_value("cf_token", V, T1, std::slice::from_ref(&mini_r)).unwrap();
    let again = reseal_value(&sealed, &mini, "cf_token", T1, &[mini_r, mac_r]).unwrap();
    assert_eq!(open_value(&again, &mac, "cf_token", T1).unwrap(), V);
}

#[test]
fn a_proposal_opens_only_under_its_own_source_and_key() {
    let (mini, r) = ids();
    let p = ProposalRef {
        from: "mac".into(),
        source: "~/dev/.env".into(),
        key: "CF".into(),
    };
    let sealed = seal_proposal(&p, V, &r).unwrap();
    assert_eq!(open_proposal(&sealed, &mini, &p).unwrap(), V);
    let other = ProposalRef {
        key: "OTHER".into(),
        ..p
    };
    let err = open_proposal(&sealed, &mini, &other).unwrap_err();
    assert!(err.contains("another name"), "{err}");
}

#[test]
fn a_passphrase_wrapped_identity_unwraps_with_the_passphrase_and_only_with_it() {
    let (identity, _) = ids();
    let wrapped = wrap_identity(&identity, "correct horse", 10).unwrap();
    assert!(!wrapped.contains(&identity));
    assert_eq!(
        unwrap_identity(&wrapped, "correct horse").unwrap(),
        identity
    );
    assert_eq!(
        unwrap_identity(&wrapped, "wrong horse").unwrap_err(),
        "wrong passphrase"
    );
}

#[test]
fn identities_are_x25519() {
    let (identity, recipient) = ids();
    assert!(identity.starts_with("AGE-SECRET-KEY-1"));
    assert!(
        crate::secretfile::AGE_RECIPIENT.is_match(&recipient),
        "{recipient}"
    );
}

#[test]
fn a_new_key_signs_a_file_its_public_half_verifies() {
    let (private, public) = new_signing_key();
    let f = sign_file(&empty_file(&[]), &signing_key(&private).unwrap(), "mini");
    assert!(verify_file(&f, &public));
}

#[test]
fn same_value_compares_by_content() {
    assert!(same_value("abc", "abc"));
    assert!(!same_value("abc", "abd"));
    assert!(!same_value("abc", "abcd"));
}

/* ---------- the TypeScript's files, read here ---------- */

#[test]
fn a_value_the_typescript_sealed_opens_with_either_of_its_recipients() {
    let sealed = ts(&["sealed"]);
    assert_eq!(
        open_value(&sealed, &ts(&["a", "identity"]), "cf_token", T1).unwrap(),
        V
    );
    assert_eq!(
        open_value(&sealed, &ts(&["b", "identity"]), "cf_token", T1).unwrap(),
        V
    );
    let err = open_value(&sealed, &ts(&["b", "identity"]), "cf_token", T2).unwrap_err();
    assert_eq!(err, "cf_token holds a value from another rotation");
}

#[test]
fn an_identity_the_typescript_wrapped_unwraps_here() {
    let wrapped = ts(&["wrapped"]);
    assert_eq!(
        unwrap_identity(&wrapped, "correct horse").unwrap(),
        ts(&["a", "identity"])
    );
    assert_eq!(
        unwrap_identity(&wrapped, "correct").unwrap_err(),
        "wrong passphrase"
    );
}

#[test]
fn a_file_the_typescript_signed_verifies_here_and_signing_it_again_gives_the_same_bytes() {
    let text = ts(&["signed"]);
    let f = parse_secret_file(&text).unwrap();
    assert!(verify_file(&f, &ts(&["signing", "publicB64"])));
    assert!(!verify_file(&f, &new_signing_key().1));
    // ed25519 is deterministic: the same key over the same content
    let key = signing_key(&ts(&["signing", "privateB64"])).unwrap();
    let again = sign_file(&SecretFileNoSig::strip(&f), &key, "mini");
    assert_eq!(serialize_file(&again), text);
}

#[test]
fn the_typescripts_signing_key_derives_the_public_half_it_printed() {
    let der = buffer_from_base64(&ts(&["signing", "privateB64"]));
    assert_eq!(der.len(), 48);
    assert_eq!(der[..16], PKCS8_HEAD);
    let pair = signature::Ed25519KeyPair::from_seed_unchecked(&der[16..]).unwrap();
    assert_eq!(
        STANDARD.encode(pair.public_key()),
        ts(&["signing", "publicB64"])
    );
}

struct SecretFileNoSig;
impl SecretFileNoSig {
    fn strip(f: &crate::secretfile::SecretFile) -> crate::secretfile::SecretFile {
        crate::secretfile::SecretFile {
            signature: None,
            ..f.clone()
        }
    }
}

/* ---------- what this side writes is what age-encryption writes ---------- */

/// The header of an armored file, as text, up to the MAC line.
fn header_of(armored: &str) -> String {
    let bytes = dearmor(armored).expect("armor that reads");
    let end = bytes
        .windows(4)
        .position(|w| w == b"--- ")
        .expect("a MAC line");
    let line_end = bytes[end..].iter().position(|b| *b == b'\n').unwrap() + end;
    String::from_utf8(bytes[..=line_end].to_vec()).unwrap()
}

/// Every line of an armored file as its length, the base64 left out.
fn shape(armored: &str) -> Vec<usize> {
    armored.split('\n').map(str::len).collect()
}

#[test]
fn a_sealed_value_has_one_stanza_per_recipient_and_no_grease_as_age_encryption_writes() {
    let (_, a) = ids();
    let (_, b) = ids();
    let sealed = seal_value("cf_token", V, T1, &[a, b]).unwrap();
    let head = header_of(&sealed);
    let lines: Vec<&str> = head.split('\n').collect();
    assert_eq!(lines[0], "age-encryption.org/v1");
    for i in [1, 3] {
        assert!(lines[i].starts_with("-> X25519 "), "{head}");
        assert_eq!(lines[i].len(), "-> X25519 ".len() + 43);
        assert_eq!(lines[i + 1].len(), 43, "a 32-byte body on one line");
    }
    assert!(
        lines[5].starts_with("--- ") && lines[5].len() == 4 + 43,
        "{head}"
    );
    assert!(!head.contains("grease"));
    // the same plaintext and recipients give the same length and lines as
    // the TypeScript's file
    assert_eq!(shape(&sealed), shape(&ts(&["sealed"])));
    assert!(sealed.ends_with("-----END AGE ENCRYPTED FILE-----\n"));
}

#[test]
fn a_wrapped_identity_has_one_scrypt_stanza_with_its_work_factor() {
    let wrapped = wrap_identity(&ts(&["a", "identity"]), "correct horse", 10).unwrap();
    let head = header_of(&wrapped);
    let lines: Vec<&str> = head.split('\n').collect();
    assert!(
        lines[1].starts_with("-> scrypt ") && lines[1].ends_with(" 10"),
        "{head}"
    );
    assert_eq!(lines[1].len(), "-> scrypt ".len() + 22 + 3);
    assert_eq!(shape(&wrapped), shape(&ts(&["wrapped"])));
}

#[test]
fn an_empty_value_and_one_past_a_chunk_round_trip() {
    let (id, r) = ids();
    for v in [String::new(), "x".repeat(CHUNK + 5), "y".repeat(CHUNK - 40)] {
        let sealed = seal_value("n", &v, "", std::slice::from_ref(&r)).unwrap();
        assert_eq!(open_value(&sealed, &id, "n", "").unwrap(), v);
    }
}

#[test]
fn no_recipient_is_refused_by_name() {
    assert_eq!(
        seal_value("cf_token", V, T1, &[]).unwrap_err(),
        "cf_token needs at least one recipient"
    );
}

#[test]
fn a_key_that_is_not_bech32_is_refused_in_scure_bases_words() {
    let sealed = ts(&["sealed"]);
    let id = ts(&["a", "identity"]);
    let open = |identity: &str| open_value(&sealed, identity, "cf_token", T1).unwrap_err();
    // the words Bun printed for each (src/core/secretcrypt.ts under age-encryption 0.3.1)
    assert_eq!(open("AGE-SECRET-KEY-1"), "invalid data length");
    assert_eq!(open("AGE-SECRET-KEY-1ABC"), "invalid data length");
    let last = if id.ends_with('Q') { 'P' } else { 'Q' };
    let flipped = format!("{}{last}", &id[..id.len() - 1]);
    assert_eq!(open(&flipped), format!("Invalid checksum in {flipped}"));
    assert_eq!(open(&id.to_lowercase()), "unrecognized identity type");
    let zeros = format!("AGE-SECRET-KEY-1{}", "Q".repeat(58));
    assert_eq!(open(&zeros), format!("Invalid checksum in {zeros}"));
    assert_eq!(
        seal_value("a", "v", "t", &["age1abc".into()]).unwrap_err(),
        "invalid string length 7, expected (8..90)"
    );
    let r = ts(&["a", "recipient"]);
    let bad = format!("{}q", &r[..r.len() - 1]);
    if bad != r {
        assert_eq!(
            seal_value("a", "v", "t", std::slice::from_ref(&bad)).unwrap_err(),
            format!("Invalid checksum in {bad}")
        );
    }
}

#[test]
fn armor_that_is_not_age_does_not_open() {
    let id = ts(&["a", "identity"]);
    let sealed = ts(&["sealed"]);
    for broken in [
        sealed.replace("-----END AGE ENCRYPTED FILE-----", "-----END-----"),
        sealed.replacen('\n', "\n\n", 2),
        "plain text".to_string(),
    ] {
        assert_eq!(
            open_value(&broken, &id, "cf_token", T1).unwrap_err(),
            "cf_token does not open with this key"
        );
    }
    // CRLF and whitespace around it are taken
    let crlf = format!("  {}  ", sealed.replace('\n', "\r\n"));
    assert_eq!(open_value(&crlf, &id, "cf_token", T1).unwrap(), V);
}
