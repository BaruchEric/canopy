//! secrets.test.ts's breakglassIdentity and recoverFile tests, and the
//! recover command on scratch files: its refusals, the keys it writes and
//! their modes, and the checkout resealed.

use super::super::*;
use super::{STAMP, words};
use canopy_core::secretcrypt::{
    new_identity, new_signing_key, open_value, seal_value, signing_key,
};
use canopy_core::secretfile::{
    SecretEntry, SinkDef, empty_file, get, parse_secret_file, serialize_file, sign_file,
    verify_file,
};

const V: &str = "fixture-value-0x5eed";

#[test]
fn breakglass_identity_finds_the_key_line_in_an_age_identity_file() {
    assert_eq!(
        breakglass_identity("# created: today\n# public key: age1...\nAGE-SECRET-KEY-1ABC\n"),
        Some("AGE-SECRET-KEY-1ABC".into())
    );
    assert_eq!(breakglass_identity("nothing here"), None);
}

fn entry(to: &[&str], allow: &[&str], value: String) -> SecretEntry {
    SecretEntry {
        description: String::new(),
        tags: vec![],
        created: STAMP.into(),
        rotated: STAMP.into(),
        to: to.iter().map(|s| s.to_string()).collect(),
        allow: allow.iter().map(|s| s.to_string()).collect(),
        value,
    }
}

fn sink(machine: &str, path: &str) -> SinkDef {
    SinkDef {
        machine: machine.into(),
        path: path.into(),
        format: "dotenv".into(),
        keys: vec![("CF".into(), "cf_token".into())],
        restart: None,
    }
}

#[test]
fn opens_every_value_with_the_break_glass_key_reseals_to_a_new_mini_key_and_signs_with_a_new_key() {
    let (bg, bg_r) = new_identity();
    let (old_mini, old_mini_r) = new_identity();
    let (mac, mac_r) = new_identity();
    let old_signer = signing_key(&new_signing_key().0).unwrap();
    let mut f = empty_file(&[
        ("mini", &old_mini_r),
        ("mac", &mac_r),
        ("breakglass", &bg_r),
    ]);
    let sealed = seal_value(
        "cf_token",
        V,
        STAMP,
        &[bg_r.clone(), mac_r.clone(), old_mini_r.clone()],
    )
    .unwrap();
    f.secrets.push((
        "cf_token".into(),
        entry(&["breakglass", "mac", "mini"], &["sink:laptop"], sealed),
    ));
    f.sinks
        .push(("laptop".into(), sink("mac", "/Users/e/x/.env")));
    let text = serialize_file(&sign_file(&f, &old_signer, "mini"));
    let Ok(r) = recover_file(&text, &bg) else {
        panic!("the recovery stopped")
    };
    let mini = get(&r.file.keys, "mini").unwrap();
    assert_eq!(mini, &r.recipient);
    assert_ne!(mini, &old_mini_r);
    assert_eq!(get(&r.file.keys, "mac").unwrap(), &mac_r);
    assert!(verify_file(&r.file, &r.public_b64));
    assert_eq!(r.file.seq, 1);
    let e = &r.file.secrets[0].1;
    assert_eq!(
        open_value(&e.value, &r.identity, "cf_token", STAMP).unwrap(),
        V
    );
    assert_eq!(open_value(&e.value, &mac, "cf_token", STAMP).unwrap(), V);
    assert!(open_value(&e.value, &old_mini, "cf_token", STAMP).is_err());
}

#[test]
fn names_the_secret_the_break_glass_key_cannot_open_and_no_value() {
    let (bg, bg_r) = new_identity();
    let (_, other_r) = new_identity();
    let mut f = empty_file(&[("mini", &other_r), ("breakglass", &bg_r)]);
    let sealed = seal_value("cf_token", V, STAMP, std::slice::from_ref(&other_r)).unwrap();
    f.secrets.push((
        "cf_token".into(),
        entry(&["breakglass", "mini"], &[], sealed),
    ));
    let Err(RecoverError::Stopped(e)) = recover_file(&serialize_file(&f), &bg) else {
        panic!("the recovery went on")
    };
    assert!(e.contains("cf_token"), "{e}");
    assert!(!e.contains(V));
}

#[test]
fn a_sink_on_a_machine_with_no_key_stops_the_recovery_by_name() {
    let (bg, bg_r) = new_identity();
    let (_, mini_r) = new_identity();
    let mut f = empty_file(&[("mini", &mini_r), ("breakglass", &bg_r)]);
    let sealed = seal_value("cf_token", V, STAMP, std::slice::from_ref(&bg_r)).unwrap();
    f.secrets.push((
        "cf_token".into(),
        entry(&["breakglass", "mini"], &["sink:nas"], sealed),
    ));
    f.sinks.push(("nas".into(), sink("nas", "/share/.env")));
    assert_eq!(
        recover_file(&serialize_file(&f), &bg).err(),
        Some(RecoverError::Stopped(
            "cf_token needs the nas key in the file".into()
        ))
    );
}

/// A scratch folder, gone when the test ends.
struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("canopy-recover-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Scratch(p)
    }
    fn at(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(a: &[&str]) -> (Result<(), String>, String) {
    let mut rest = words(a);
    let mut out = Out::default();
    let r = recover(&mut rest, &mut out);
    (r, out.text)
}

#[test]
fn recover_writes_the_keys_once_reseals_the_checkout_and_says_what_comes_next() {
    use std::os::unix::fs::PermissionsExt as _;
    let s = Scratch::new("cmd");
    let (bg, bg_r) = new_identity();
    let (_, mini_r) = new_identity();
    let mut f = empty_file(&[("mini", &mini_r), ("breakglass", &bg_r)]);
    let sealed = seal_value("cf_token", V, STAMP, &[bg_r.clone(), mini_r.clone()]).unwrap();
    f.secrets.push((
        "cf_token".into(),
        entry(&["breakglass", "mini"], &[], sealed),
    ));
    std::fs::create_dir_all(s.at("checkout")).unwrap();
    std::fs::write(s.at("checkout/secrets.json"), serialize_file(&f)).unwrap();
    std::fs::write(
        s.at("bg.txt"),
        format!("# created: today\n# public key: {bg_r}\n{bg}\n"),
    )
    .unwrap();
    let (checkout, bgf, keys) = (s.at("checkout"), s.at("bg.txt"), s.at("out/keys"));
    // the usage for anything missing, before any file is read
    assert_eq!(
        run(&["recover", &checkout, "--out", &keys]).0,
        Err(SECRETS_USAGE.into())
    );
    let none = s.at("none");
    assert_eq!(
        run(&["recover", &checkout, "--breakglass", &none, "--out", &keys]).0,
        Err(format!("ENOENT: no such file or directory, open '{none}'"))
    );
    let (r, text) = run(&["recover", &checkout, "--breakglass", &bgf, "--out", &keys]);
    assert_eq!(r, Ok(()));
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("new mini recipient   age1"), "{text}");
    assert!(lines[1].starts_with("new signing key      "), "{text}");
    assert_eq!(
        lines[4],
        format!(
            "  1. put {keys}/mini.age, signing.key and signing.pub in the secrets-data volume's keys/ folder, replacing the old ones"
        )
    );
    let mode = |p: &str| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&format!("{keys}/mini.age")), 0o400);
    assert_eq!(mode(&format!("{keys}/signing.key")), 0o400);
    assert_eq!(mode(&format!("{keys}/signing.pub")), 0o444);
    assert_eq!(mode(&keys) & 0o077, 0, "the folder is the owner's alone");
    let identity = std::fs::read_to_string(format!("{keys}/mini.age")).unwrap();
    let public = std::fs::read_to_string(format!("{keys}/signing.pub")).unwrap();
    let back = parse_secret_file(&std::fs::read_to_string(s.at("checkout/secrets.json")).unwrap())
        .unwrap();
    assert!(verify_file(&back, public.trim_end()));
    assert_eq!(
        open_value(
            &back.secrets[0].1.value,
            identity.trim_end(),
            "cf_token",
            STAMP
        )
        .unwrap(),
        V
    );
    // a second recovery into the same folder makes no key over the first
    let (r, _) = run(&["recover", &checkout, "--breakglass", &bgf, "--out", &keys]);
    assert_eq!(
        r,
        Err(format!(
            "EEXIST: file already exists, open '{keys}/mini.age'"
        ))
    );
    let plain = s.at("plain.txt");
    std::fs::write(&plain, "nothing\n").unwrap();
    assert_eq!(
        run(&["recover", &checkout, "--breakglass", &plain, "--out", &keys]).0,
        Err(format!("{plain} holds no AGE-SECRET-KEY line"))
    );
    std::fs::write(s.at("checkout/secrets.json"), "{").unwrap();
    assert_eq!(
        run(&[
            "recover",
            &checkout,
            "--breakglass",
            &bgf,
            "--out",
            &s.at("o2")
        ])
        .0,
        Err("recovery stopped: secrets.json is not JSON".into())
    );
}
