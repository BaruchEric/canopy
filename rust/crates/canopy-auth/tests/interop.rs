//! The Rust book against files the TS CallerBook wrote (the fixtures under
//! `tests/fixtures/ts-book`): it takes the TS's tokens, reads its callers
//! back, and writes the bytes the TS wrote after the same steps. The
//! fixtures are what the TypeScript produced; it is gone (2026-12-06) and
//! nothing regenerates them, nor reads a Rust book with the TS any more.

mod common;

use std::fs;

use canopy_auth::{Caller, CallerKind as K, MintOpts, token_hash};
use common::{MIN, Scratch};
use serde_json::Value;

const T0: i64 = 1_700_000_000_000;
const B64URL: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn fixture(name: &str) -> String {
    let path = format!(
        "{}/tests/fixtures/ts-book/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    fs::read_to_string(path).unwrap()
}

fn value(c: &Caller) -> Value {
    serde_json::to_value(c).unwrap()
}

/// the callers in a list, the loopback caller left out: it is never on disk,
/// so a fresh book adds it last where the TS run added it first
fn without_loopback(list: &[Value]) -> Vec<Value> {
    list.iter()
        .filter(|c| c["id"] != "loopback")
        .cloned()
        .collect()
}

/// `cnp_<kind>_` and 32 random bytes as base64url with no padding
fn token_shape(token: &str, kind: &str) -> bool {
    token
        .strip_prefix(&format!("cnp_{kind}_"))
        .is_some_and(|rest| rest.len() == 43 && rest.bytes().all(|b| B64URL.contains(&b)))
}

#[test]
fn a_ts_book_reads_back_its_tokens_check_and_a_write_gives_the_ts_bytes() {
    let tokens: Value = serde_json::from_str(&fixture("tokens.json")).unwrap();
    assert_eq!(tokens["t0"], T0);
    let s = Scratch::new();
    s.t.set(T0);
    fs::write(&s.file, fixture("callers.json")).unwrap();
    let book = s.open();
    // nothing changed, so a write gives back the TS's bytes exactly
    book.flush().unwrap();
    assert_eq!(
        fs::read_to_string(&s.file).unwrap(),
        fixture("callers.json")
    );
    let minted = tokens["minted"].as_array().unwrap();
    assert_eq!(minted.len(), 9);
    for m in minted {
        let token = m["token"].as_str().unwrap();
        let got = book
            .check(Some(token))
            .unwrap_or_else(|| panic!("{token} did not check"));
        assert_eq!(value(&got), m["caller"], "{token}");
        assert!(token_shape(token, got.kind.as_str()), "{token}");
        assert_eq!(got.id.len(), 8);
        assert!(fixture("callers.json").contains(&token_hash(token)));
        // one character off is no token
        let mut wrong = token.to_string();
        let last = wrong.pop().unwrap();
        wrong.push(if last == 'A' { 'B' } else { 'A' });
        assert!(book.check(Some(&wrong)).is_none(), "{wrong}");
    }
    // the TS's next steps: two minutes on, a check writes the bump, then a
    // revoke; each writes by itself, so no flush is needed to see them
    s.t.add(2 * MIN);
    let bumped = book.check(minted[0]["token"].as_str()).unwrap();
    assert_eq!(tokens["bumpedId"], bumped.id.as_str());
    let revoked = book.revoke(tokens["revokedId"].as_str().unwrap()).unwrap();
    assert_eq!(tokens["revoked"], revoked);
    assert_eq!(
        fs::read_to_string(&s.file).unwrap(),
        fixture("callers-after.json")
    );
    let list: Vec<Value> = book.list().iter().map(value).collect();
    assert_eq!(list, without_loopback(tokens["list"].as_array().unwrap()));
    // the revoked helper's token is gone, here and for a fresh book
    let helper = minted
        .iter()
        .find(|m| m["caller"]["kind"] == "helper")
        .unwrap()["token"]
        .as_str();
    assert!(book.check(helper).is_none());
    assert!(s.open().check(helper).is_none());
}

#[test]
fn a_messy_ts_file_is_read_as_the_ts_reads_it_and_written_as_the_ts_writes_it() {
    let expect: Value = serde_json::from_str(&fixture("messy.json.expect")).unwrap();
    let s = Scratch::new();
    s.t.set(T0);
    fs::write(&s.file, fixture("messy.json")).unwrap();
    let book = s.open();
    s.t.add(2 * MIN);
    let checked = book.check(Some("cnp_page_fixture")).unwrap();
    assert_eq!(value(&checked), expect["checked"]);
    let list: Vec<Value> = book.list().iter().map(value).collect();
    assert_eq!(list, *expect["list"].as_array().unwrap());
    // the check wrote the bump, and the file is what the TS wrote
    assert_eq!(
        fs::read_to_string(&s.file).unwrap(),
        fixture("messy-after.json")
    );
    // the entries the TS dropped are no tokens here either
    for dropped in ["cnp_admin_x", "cnp_page_y", "cnp_cli_w", "cnp_cli_v"] {
        assert!(book.check(Some(dropped)).is_none(), "{dropped}");
    }
}

#[test]
fn a_rust_minted_token_has_the_ts_shape() {
    let s = Scratch::new();
    let book = s.open();
    for kind in K::ALL.into_iter().filter(|k| *k != K::None) {
        let m = book.mint(kind, MintOpts::label("x"));
        assert!(token_shape(&m.token, kind.as_str()), "{}", m.token);
        assert_eq!(m.caller.id.len(), 8);
        assert!(m.caller.id.bytes().all(|b| B64URL.contains(&b)));
    }
}
