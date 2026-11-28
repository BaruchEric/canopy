//! scripts/rust-parity-secrets.ts in Rust, for scripts/rust-parity.sh's
//! `secrets recover` steps: a scratch secret store made with fresh keys and
//! the same names, stamps, values and sinks as the TypeScript's, a
//! recovered store read the same way, and an identity wrapped and
//! unwrapped under the scratch passphrase. Every key here is made for the
//! step and thrown away with its folder.
//!
//!   secretstore make <dir>
//!   secretstore check <dir> <keys-dir>
//!   secretstore wrap <identity-file> <out>
//!   secretstore unwrap <identity-file> <wrapped>

use canopy_core::secretcrypt::{
    new_identity, new_signing_key, open_value, seal_value, signing_key, unwrap_identity,
    wrap_identity,
};
use canopy_core::secretfile::{
    SecretEntry, SinkDef, empty_file, file_problems, get, parse_secret_file, recipient_keys,
    recipients_for, serialize_file, sign_file, verify_file,
};
use serde_json::{Value, json};
use std::process::ExitCode;

const T1: &str = "2026-10-14T12:00:00.000Z";
const T2: &str = "2026-11-02T08:30:00.000Z";
const PASS: &str = "scratch passphrase 1";

fn values() -> Vec<(&'static str, &'static str)> {
    vec![
        ("cf_token", "scratch-cf-0x5eed"),
        ("gh_token", "scratch-gh-0x5eed"),
        ("plain.one", "scratch ünïcode ✓ \"quoted\"\n"),
    ]
}

fn line(file: &str) -> String {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .split('\n')
        .map(str::trim)
        .find(|l| l.starts_with("AGE-SECRET-KEY-1"))
        .unwrap_or_default()
        .to_string()
}

fn write(path: &str, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| format!("{path}: {e}"))
}

fn make(dir: &str) -> Result<(), String> {
    let (bg, bg_r) = new_identity();
    let (mini, mini_r) = new_identity();
    let (mac, mac_r) = new_identity();
    let (wrong, wrong_r) = new_identity();
    std::fs::create_dir_all(format!("{dir}/checkout")).map_err(|e| e.to_string())?;
    write(
        &format!("{dir}/breakglass.txt"),
        &format!("# created: 2026-10-14T12:00:00Z\n# public key: {bg_r}\n{bg}\n"),
    )?;
    write(
        &format!("{dir}/wrong.txt"),
        &format!("# public key: {wrong_r}\n{wrong}\n"),
    )?;
    write(&format!("{dir}/mac.txt"), &format!("{mac}\n"))?;
    write(&format!("{dir}/mini-old.txt"), &format!("{mini}\n"))?;
    let v: serde_json::Map<String, Value> = values()
        .iter()
        .map(|(k, v)| (k.to_string(), json!(v)))
        .collect();
    write(
        &format!("{dir}/values.json"),
        &format!("{}\n", serde_json::to_string_pretty(&v).unwrap_or_default()),
    )?;
    let mut f = empty_file(&[("mini", &mini_r), ("mac", &mac_r), ("breakglass", &bg_r)]);
    f.seq = 4;
    f.sinks.push((
        "dns".into(),
        SinkDef {
            machine: "mac".into(),
            path: "/Users/e/dns/.env".into(),
            format: "dotenv".into(),
            keys: vec![("CF_TOKEN".into(), "cf_token".into())],
            restart: Some("none".into()),
        },
    ));
    f.sinks.push((
        "pad".into(),
        SinkDef {
            machine: "gpd".into(),
            path: "/home/e/pad/settings.json".into(),
            format: "json".into(),
            keys: vec![("gh.token".into(), "gh_token".into())],
            restart: None,
        },
    ));
    let mcp = format!("mcp:github#{}", "ab".repeat(32));
    /// a secret's name, description, tags, rotation stamp and allowlist
    type Meta<'a> = (&'a str, &'a str, Vec<&'a str>, &'a str, Vec<&'a str>);
    let meta: [Meta; 3] = [
        ("cf_token", "dns edits", vec!["dns"], T1, vec!["sink:dns"]),
        ("gh_token", "", vec![], T2, vec!["sink:pad", &mcp]),
        ("plain.one", "no sink", vec!["a", "b"], T2, vec![]),
    ];
    let entry =
        |description: &str, tags: &[&str], rotated: &str, allow: &[&str], to, value| SecretEntry {
            description: description.into(),
            tags: tags.iter().map(|s| s.to_string()).collect(),
            created: T1.into(),
            rotated: rotated.into(),
            to,
            allow: allow.iter().map(|s| s.to_string()).collect(),
            value,
        };
    for (name, d, tags, rotated, allow) in &meta {
        f.secrets.push((
            name.to_string(),
            entry(d, tags, rotated, allow, vec![], String::new()),
        ));
    }
    for (i, (name, d, tags, rotated, allow)) in meta.iter().enumerate() {
        let to = recipients_for(&f, name);
        let keys = recipient_keys(&f, &to).map_err(|m| format!("no key for {}", m.join(", ")))?;
        let value = values()
            .iter()
            .find(|(k, _)| k == name)
            .map_or("", |(_, v)| v);
        let sealed = seal_value(name, value, rotated, &keys)?;
        f.secrets[i].1 = entry(d, tags, rotated, allow, to, sealed);
    }
    let (private, _) = new_signing_key();
    write(
        &format!("{dir}/checkout/secrets.json"),
        &serialize_file(&sign_file(&f, &signing_key(&private)?, "mini")),
    )
}

fn recipient_of(identity: &str) -> String {
    identity
        .parse::<age::x25519::Identity>()
        .map(|i| i.to_public().to_string())
        .unwrap_or_default()
}

fn check(dir: &str, keys: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(format!("{dir}/checkout/secrets.json"))
        .map_err(|e| e.to_string())?;
    let f = match parse_secret_file(&text) {
        Ok(f) => f,
        Err(e) => {
            println!("does not parse: {e}");
            return Ok(());
        }
    };
    let fresh = line(&format!("{keys}/mini.age"));
    let public = std::fs::read_to_string(format!("{keys}/signing.pub")).unwrap_or_default();
    let vals: Value = serde_json::from_str(
        &std::fs::read_to_string(format!("{dir}/values.json")).unwrap_or_default(),
    )
    .unwrap_or(Value::Null);
    let who = [
        ("new mini", fresh.clone()),
        ("breakglass", line(&format!("{dir}/breakglass.txt"))),
        ("mac", line(&format!("{dir}/mac.txt"))),
        ("old mini", line(&format!("{dir}/mini-old.txt"))),
    ];
    let by = f.signature.as_ref().map_or("nobody", |s| s.by.as_str());
    println!("seq {}, signed by {by}", f.seq);
    let verifies = if verify_file(&f, public.trim()) {
        "verifies"
    } else {
        "does not verify"
    };
    println!("signature: {verifies} with signing.pub");
    let names: Vec<&str> = f.keys.iter().map(|(k, _)| k.as_str()).collect();
    println!("keys: {}", names.join(", "));
    let same = get(&f.keys, "mini").is_some_and(|m| *m == recipient_of(&fresh));
    println!(
        "the mini key is mini.age's: {}",
        if same { "yes" } else { "no" }
    );
    let problems = file_problems(&f);
    println!(
        "problems: {}",
        if problems.is_empty() {
            "none".to_string()
        } else {
            problems.join("; ")
        }
    );
    for (name, e) in &f.secrets {
        let parts: Vec<String> = who
            .iter()
            .map(
                |(label, id)| match open_value(&e.value, id, name, &e.rotated) {
                    Ok(v) => {
                        let kept = vals.get(name).and_then(Value::as_str) == Some(v.as_str());
                        let which = if kept {
                            "the value sealed"
                        } else {
                            "another value"
                        };
                        format!("{label} opens it ({which})")
                    }
                    Err(_) => format!("{label} does not"),
                },
            )
            .collect();
        println!("{name}: to {}; {}", e.to.join(", "), parts.join("; "));
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = |i: usize| args.get(i).cloned().unwrap_or_default();
    let r = match a(0).as_str() {
        "make" => make(&a(1)),
        "check" => check(&a(1), &a(2)),
        "wrap" => wrap_identity(&line(&a(1)), PASS, 10).and_then(|w| write(&a(2), &w)),
        "unwrap" => (|| {
            let text = std::fs::read_to_string(a(2)).map_err(|e| e.to_string())?;
            let id = unwrap_identity(&text, PASS)?;
            let file = a(1);
            let base = file.rsplit('/').next().unwrap_or_default();
            let same = if id == line(&file) { "yes" } else { "no" };
            println!("unwraps to the identity in {base}: {same}");
            let other = unwrap_identity(&text, "not it").map_or_else(|e| e, |_| "opened".into());
            println!("with another passphrase: {other}");
            Ok(())
        })(),
        _ => Err("usage: secretstore make|check|wrap|unwrap ...".into()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}
