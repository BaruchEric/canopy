//! secretfile.test.ts, for what is ported: canonical, the signature,
//! parseSecretFile, and recipients and problems. The reach tests wait on
//! `impactOf` and `stackFor`.

use super::*;
use crate::secretcrypt::{new_signing_key, signing_key};
use serde_json::json;

// a real recipient's shape (the break-glass key from the spec); the file
// check reads shape only, so one string serves every machine here
const R: &str = "age1xtc4cftnu55fn3enurt9jexnrenmru3w0xl93uz5q20e34mefs6stg2vra";
const SEALED: &str =
    "-----BEGIN AGE ENCRYPTED FILE-----\nnot really sealed\n-----END AGE ENCRYPTED FILE-----\n";
const STAMP_1: &str = "2026-10-14T12:00:00.000Z";

fn fixture() -> SecretFile {
    let mut f = empty_file(&[("mini", R), ("mac", R), ("breakglass", R)]);
    f.secrets.push((
        "cloudflare_token".into(),
        SecretEntry {
            description: "dns edits".into(),
            tags: vec!["cloudflare".into()],
            created: STAMP_1.into(),
            rotated: STAMP_1.into(),
            to: vec!["breakglass".into(), "mini".into()],
            allow: vec![],
            value: SEALED.into(),
        },
    ));
    f
}

fn key_pair() -> (SigningKey, String) {
    let (private, public) = new_signing_key();
    (signing_key(&private).unwrap(), public)
}

fn sink(machine: &str, path: &str, keys: &[(&str, &str)]) -> SinkDef {
    SinkDef {
        machine: machine.into(),
        path: path.into(),
        format: "dotenv".into(),
        keys: keys
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        restart: None,
    }
}

#[test]
fn sorts_keys_at_every_depth_keeps_array_order_writes_no_whitespace() {
    assert_eq!(
        canonical(&json!({ "b": 1, "a": { "d": [3, 1], "c": "x y" } })),
        r#"{"a":{"c":"x y","d":[3,1]},"b":1}"#
    );
}

#[test]
fn drops_undefined_and_refuses_what_json_cannot_hold() {
    // serde_json has no undefined, NaN or function: a field left out is the
    // dropped one, and the rest cannot be built
    assert_eq!(canonical(&json!({ "b": null })), r#"{"b":null}"#);
    assert_eq!(
        canonical(&json!({ "n": 1.5, "m": 2.0 })),
        r#"{"m":2,"n":1.5}"#
    );
}

#[test]
fn a_file_signed_by_the_pinned_key_verifies_after_a_round_trip() {
    let (private, public) = key_pair();
    let signed = sign_file(&fixture(), &private, "mini");
    let back = parse_secret_file(&serialize_file(&signed)).unwrap();
    assert!(verify_file(&back, &public));
}

#[test]
fn a_file_with_its_keys_reordered_still_verifies() {
    let (private, public) = key_pair();
    let signed = sign_file(&fixture(), &private, "mini");
    let r: Value = serde_json::from_str(&serialize_file(&signed)).unwrap();
    let shuffled = json!({
        "signature": r["signature"], "sinks": r["sinks"], "secrets": r["secrets"],
        "keys": r["keys"], "seq": r["seq"], "version": 1,
    });
    let text = serde_json::to_string_pretty(&shuffled).unwrap();
    let back = parse_secret_file(&text).unwrap();
    assert!(verify_file(&back, &public));
}

#[test]
fn one_changed_byte_of_metadata_fails() {
    let (private, public) = key_pair();
    let signed = sign_file(&fixture(), &private, "mini");
    let text = serialize_file(&signed).replace("dns edits", "dns edit!");
    let back = parse_secret_file(&text).unwrap();
    assert!(!verify_file(&back, &public));
}

#[test]
fn the_sequence_number_is_signed_a_file_with_its_seq_changed_fails() {
    let (private, public) = key_pair();
    let signed = sign_file(
        &SecretFile {
            seq: 7,
            ..fixture()
        },
        &private,
        "mini",
    );
    assert!(verify_file(&signed, &public));
    assert!(!verify_file(&SecretFile { seq: 8, ..signed }, &public));
}

#[test]
fn another_keys_signature_a_missing_one_or_a_broken_public_key_fails() {
    let (a, _) = key_pair();
    let (_, b_pub) = key_pair();
    let (_, a_pub) = {
        let (private, public) = new_signing_key();
        (signing_key(&private).unwrap(), public)
    };
    let signed = sign_file(&fixture(), &a, "mini");
    assert!(!verify_file(&signed, &b_pub));
    assert!(!verify_file(
        &SecretFile {
            signature: None,
            ..signed.clone()
        },
        &a_pub
    ));
    assert!(!verify_file(&signed, "not base64!"));
}

#[test]
fn takes_a_good_file() {
    assert!(parse_secret_file(&serialize_file(&fixture())).is_ok());
}

fn good() -> Value {
    serde_json::from_str(&serialize_file(&fixture())).unwrap()
}

fn refuses(mutate: impl FnOnce(&mut Value), words: &str) {
    let mut f = good();
    mutate(&mut f);
    let r = parse_secret_file(&serde_json::to_string(&f).unwrap());
    let said = r.err().unwrap_or_else(|| "parsed".into());
    assert!(said.contains(words), "{said} does not say {words}");
}

#[test]
fn refuses_each_broken_part_by_name() {
    assert!(parse_secret_file("{").is_err());
    refuses(|f| f["version"] = json!(2), "version");
    refuses(
        |f| {
            f.as_object_mut().unwrap().remove("seq");
        },
        "seq",
    );
    refuses(|f| f["seq"] = json!(-1), "seq");
    refuses(
        |f| {
            f["keys"].as_object_mut().unwrap().remove("breakglass");
        },
        "breakglass",
    );
    refuses(|f| f["keys"]["mac"] = json!("age1short"), "key mac");
    refuses(|f| f["secrets"]["9bad"] = json!({}), "9bad");
    refuses(
        |f| f["secrets"]["cloudflare_token"]["value"] = json!("plain text"),
        "not an age file",
    );
    refuses(
        |f| f["secrets"]["cloudflare_token"]["allow"] = json!(["everyone"]),
        "everyone",
    );
    refuses(
        |f| f["secrets"]["cloudflare_token"]["to"] = json!(["mini", "nas"]),
        "no key",
    );
    let sink_with = |s: Value| move |f: &mut Value| f["sinks"]["dns"] = s;
    refuses(
        sink_with(
            json!({ "machine": "mini", "path": "/opt/stacks/../etc/x", "format": "dotenv", "keys": {} }),
        ),
        "absolute",
    );
    refuses(
        sink_with(
            json!({ "machine": "mini", "path": "/opt/stacks/dns/.env", "format": "yaml", "keys": {} }),
        ),
        "format",
    );
    refuses(
        sink_with(
            json!({ "machine": "mini", "path": "/opt/stacks/dns/.env", "format": "dotenv", "keys": { "CF": "missing_one" } }),
        ),
        "missing_one",
    );
    refuses(
        sink_with(
            json!({ "machine": "mini", "path": "/opt/stacks/dns/.env", "format": "dotenv", "keys": { "a.b": "cloudflare_token" } }),
        ),
        "a.b",
    );
    refuses(
        sink_with(json!({ "machine": "breakglass", "path": "/x", "format": "dotenv", "keys": {} })),
        "machine",
    );
}

#[test]
fn an_integer_like_name_is_refused_first_as_javascript_orders_it() {
    // "9bad" is not an index, so the file's own order holds; "7" is, and
    // JavaScript walks it before every other secret
    let mut f = good();
    f["secrets"]["zeta"] = json!({});
    f["secrets"]["7"] = json!({});
    let said = parse_secret_file(&serde_json::to_string(&f).unwrap()).unwrap_err();
    assert!(said.starts_with("secret name 7 "), "{said}");
}

#[test]
fn the_mini_and_the_break_glass_key_always_and_each_sinks_machine_gpds_sinks_add_the_mac() {
    let mut f = fixture();
    assert_eq!(
        recipients_for(&f, "cloudflare_token"),
        ["breakglass", "mini"]
    );
    f.sinks.push((
        "laptop".into(),
        sink("mac", "/Users/e/x/.env", &[("CF", "cloudflare_token")]),
    ));
    f.sinks.push((
        "pad".into(),
        sink("gpd", "/home/eric/x/.env", &[("CF", "cloudflare_token")]),
    ));
    assert_eq!(
        recipients_for(&f, "cloudflare_token"),
        ["breakglass", "mac", "mini"]
    );
}

#[test]
fn names_a_sink_missing_from_the_allowlist_and_a_value_sealed_to_the_wrong_machines() {
    let mut f = fixture();
    assert!(file_problems(&f).is_empty());
    f.sinks.push((
        "laptop".into(),
        sink("mac", "/Users/e/x/.env", &[("CF", "cloudflare_token")]),
    ));
    let p = file_problems(&f);
    assert!(p.iter().any(|l| l.contains("sink:laptop")), "{p:?}");
    assert!(
        p.iter().any(|l| l.contains("not breakglass, mac, mini")),
        "{p:?}"
    );
}

#[test]
fn recipient_keys_name_the_machines_with_no_key() {
    let f = fixture();
    assert_eq!(
        recipient_keys(&f, &["breakglass".into(), "mini".into()]),
        Ok(vec![R.to_string(), R.to_string()])
    );
    assert_eq!(
        recipient_keys(&f, &["mini".into(), "nas".into(), "box".into()]),
        Err(vec!["nas".to_string(), "box".to_string()])
    );
}

#[test]
fn the_file_on_disk_is_sorted_two_space_json_with_a_newline() {
    let mut f = fixture();
    f.sinks.push((
        "laptop".into(),
        SinkDef {
            restart: Some("none".into()),
            ..sink(
                "mac",
                "/Users/e/x/.env",
                &[("Z", "cloudflare_token"), ("A", "cloudflare_token")],
            )
        },
    ));
    let text = serialize_file(&f);
    assert!(text.ends_with("}\n"));
    assert!(
        text.starts_with("{\n  \"keys\": {\n    \"breakglass\": "),
        "{text}"
    );
    assert!(text.contains("\"keys\": {\n        \"A\": \"cloudflare_token\",\n        \"Z\""));
    assert!(text.contains("  \"signature\": null,\n  \"sinks\""));
    assert!(text.contains("\"tags\": [\n        \"cloudflare\"\n      ],"));
    assert!(text.contains("\"allow\": [],"));
    assert_eq!(serialize_file(&parse_secret_file(&text).unwrap()), text);
}
