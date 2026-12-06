use super::*;
use serde_json::json;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tempfile::tempdir;

#[path = "../../tests/fixtures/webauthn.rs"]
mod fixture;

const NOW: i64 = 1_791_979_200_000; // 2026-10-14T12:00:00Z

fn options(path: PathBuf, now: Arc<std::sync::atomic::AtomicI64>) -> GateOptions {
    GateOptions {
        file: path,
        rp_id: fixture::RP_ID.into(),
        origin: fixture::ORIGIN.into(),
        log: Arc::new(|_| {}),
        now: Some(Arc::new(move || {
            now.load(std::sync::atomic::Ordering::Relaxed)
        })),
    }
}

fn challenge(result: &GateResult) -> &str {
    result
        .data()
        .and_then(|data| data.get("challenge"))
        .and_then(Value::as_str)
        .expect("challenge response")
}

#[test]
fn registration_restricts_algorithms_to_bun_offer() {
    assert!(registration_algorithm_allowed(
        &fixture::cose_key_with_algorithm(-7)
    ));
    assert!(registration_algorithm_allowed(
        &fixture::cose_key_with_algorithm(-48)
    ));
    assert!(!registration_algorithm_allowed(
        &fixture::cose_key_with_algorithm(-49)
    ));
}

#[tokio::test]
async fn generated_fixture_registers_and_logs_in() {
    let dir = tempdir().unwrap();
    let now = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let mut gate = Gate::open(options(dir.path().join("passkeys.json"), now))
        .await
        .unwrap();
    let code = gate
        .code
        .clone()
        .expect("first-passkey code exists in the local test");
    let registration = gate.begin(GateKind::Register, None, Some(&code)).await;
    assert_eq!(
        registration.data().unwrap()["pubKeyCredParams"],
        json!([
            {"type": "public-key", "alg": -48},
            {"type": "public-key", "alg": -8},
            {"type": "public-key", "alg": -7},
            {"type": "public-key", "alg": -257},
        ])
    );
    assert_eq!(registration.data().unwrap()["user"]["displayName"], "");
    assert_eq!(
        registration.data().unwrap()["excludeCredentials"],
        json!([])
    );
    assert_eq!(
        registration.data().unwrap()["authenticatorSelection"],
        json!({"residentKey": "preferred", "userVerification": "required", "requireResidentKey": false})
    );
    assert_eq!(
        registration.data().unwrap()["extensions"],
        json!({"credProps": true})
    );
    assert_eq!(registration.data().unwrap()["hints"], json!([]));
    let registration = fixture::registration(challenge(&registration));
    let result = gate
        .finish(GateKind::Register, None, Some(&code), registration, "phone")
        .await
        .unwrap();
    assert_eq!(result, GateResult::success(json!({"registered": true})));
    assert_eq!(gate.passkeys()[0].label, "phone");
    assert_eq!(
        gate.begin(GateKind::Register, None, Some(&code))
            .await
            .error(),
        Some("open the passkey gate first")
    );

    let login = gate.begin(GateKind::Login, None, None).await;
    assert_eq!(
        login.data().unwrap()["allowCredentials"][0],
        json!({"type": "public-key", "id": fixture::credential_id()})
    );
    let login = fixture::authentication(challenge(&login), 1);
    let result = gate
        .finish(GateKind::Login, None, None, login, "")
        .await
        .unwrap();
    assert!(result.is_ok());
    assert!(result.data().and_then(|data| data.get("token")).is_some());
    assert_eq!(
        gate.passkeys()[0].last_used.as_deref(),
        Some("2026-10-14T12:00:00.000Z")
    );
    let metadata = tokio::fs::metadata(dir.path().join("passkeys.json"))
        .await
        .unwrap();
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with(".passkeys-"))
            .count(),
        0
    );
    assert!(
        !tokio::fs::read_to_string(dir.path().join("passkeys.json"))
            .await
            .unwrap()
            .contains(result.data().unwrap()["token"].as_str().unwrap())
    );
}

#[tokio::test]
async fn first_code_rotates_after_five_wrong_attempts() {
    let dir = tempdir().unwrap();
    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let log_target = logs.clone();
    let mut gate = Gate::open(GateOptions {
        file: dir.path().join("passkeys.json"),
        rp_id: fixture::RP_ID.into(),
        origin: fixture::ORIGIN.into(),
        log: Arc::new(move |line| log_target.lock().unwrap().push(line.to_owned())),
        now: Some(Arc::new(|| NOW)),
    })
    .await
    .unwrap();
    let first = gate.code.clone().unwrap();
    for _ in 0..5 {
        assert!(
            !gate
                .begin(GateKind::Register, None, Some("0000000000"))
                .await
                .is_ok()
        );
    }
    let second = gate.code.clone().unwrap();
    assert_ne!(first, second);
    assert_eq!(logs.lock().unwrap().len(), 2);
    assert!(
        !gate
            .begin(GateKind::Register, None, Some(&first))
            .await
            .is_ok()
    );
    assert!(
        gate.begin(GateKind::Register, None, Some(&second))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn verifier_rejects_origin_rp_uv_and_counter_replay() {
    let dir = tempdir().unwrap();
    let now = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let path = dir.path().join("passkeys.json");
    tokio::fs::write(&path, format!("{}\n", fixture::persisted(1)))
        .await
        .unwrap();
    let mut gate = Gate::open(options(path, now)).await.unwrap();

    let login = gate.begin(GateKind::Login, None, None).await;
    let bad_origin = fixture::authentication_with(
        challenge(&login),
        "https://evil.test",
        fixture::RP_ID,
        2,
        true,
    );
    assert!(
        !gate
            .finish(GateKind::Login, None, None, bad_origin, "")
            .await
            .unwrap()
            .is_ok()
    );

    let login = gate.begin(GateKind::Login, None, None).await;
    let bad_rp =
        fixture::authentication_with(challenge(&login), fixture::ORIGIN, "evil.test", 2, true);
    assert!(
        !gate
            .finish(GateKind::Login, None, None, bad_rp, "")
            .await
            .unwrap()
            .is_ok()
    );

    let login = gate.begin(GateKind::Login, None, None).await;
    let no_uv =
        fixture::authentication_with(challenge(&login), fixture::ORIGIN, fixture::RP_ID, 2, false);
    let no_uv = gate
        .finish(GateKind::Login, None, None, no_uv, "")
        .await
        .unwrap();
    assert!(!no_uv.is_ok());
    assert!(gate.sessions.is_empty());

    let login = gate.begin(GateKind::Login, None, None).await;
    let replay = fixture::authentication(challenge(&login), 1);
    assert!(
        !gate
            .finish(GateKind::Login, None, None, replay, "")
            .await
            .unwrap()
            .is_ok()
    );

    let zero_path = dir.path().join("zero-counter.json");
    tokio::fs::write(&zero_path, format!("{}\n", fixture::persisted(0)))
        .await
        .unwrap();
    let mut zero_gate = Gate::open(options(
        zero_path,
        Arc::new(std::sync::atomic::AtomicI64::new(NOW)),
    ))
    .await
    .unwrap();
    let login = zero_gate.begin(GateKind::Login, None, None).await;
    let zero = fixture::authentication(challenge(&login), 0);
    assert!(
        zero_gate
            .finish(GateKind::Login, None, None, zero, "")
            .await
            .unwrap()
            .is_ok()
    );
}

#[tokio::test]
async fn ceremonies_are_single_use_and_expire_after_two_minutes() {
    let dir = tempdir().unwrap();
    let now = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let mut gate = Gate::open(options(dir.path().join("passkeys.json"), now.clone()))
        .await
        .unwrap();
    let code = gate.code.clone().unwrap();
    let registration = gate.begin(GateKind::Register, None, Some(&code)).await;
    gate.finish(
        GateKind::Register,
        None,
        Some(&code),
        fixture::registration(challenge(&registration)),
        "phone",
    )
    .await
    .unwrap();

    let login = gate.begin(GateKind::Login, None, None).await;
    let response = fixture::authentication(challenge(&login), 1);
    assert!(
        gate.finish(GateKind::Login, None, None, response.clone(), "")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        gate.finish(GateKind::Login, None, None, response, "")
            .await
            .unwrap()
            .error(),
        Some("start the passkey prompt again")
    );

    let login = gate.begin(GateKind::Login, None, None).await;
    now.store(NOW + CHALLENGE_MS + 1, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        gate.finish(
            GateKind::Login,
            None,
            None,
            fixture::authentication(challenge(&login), 2),
            "",
        )
        .await
        .unwrap()
        .error(),
        Some("start the passkey prompt again")
    );
}

#[tokio::test]
async fn malformed_existing_file_fails_closed_but_absent_bootstraps() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("passkeys.json");
    tokio::fs::write(&path, b"not-json").await.unwrap();
    assert!(
        Gate::open(options(
            path,
            Arc::new(std::sync::atomic::AtomicI64::new(NOW))
        ))
        .await
        .is_err()
    );
    let absent = dir.path().join("absent.json");
    assert!(
        Gate::open(options(
            absent,
            Arc::new(std::sync::atomic::AtomicI64::new(NOW))
        ))
        .await
        .is_ok()
    );

    let bad_key = dir.path().join("bad-key.json");
    tokio::fs::write(
        &bad_key,
        serde_json::to_vec(&json!([{
            "id": "not base64!",
            "publicKey": "AQ",
            "counter": 0,
            "transports": [],
            "label": "bad",
            "created": "2026-10-14T12:00:00.000Z",
            "lastUsed": null,
        }]))
        .unwrap(),
    )
    .await
    .unwrap();
    assert!(
        Gate::open(options(
            bad_key,
            Arc::new(std::sync::atomic::AtomicI64::new(NOW))
        ))
        .await
        .is_err()
    );
}

#[tokio::test]
async fn relabel_reload_remove_and_logout_match_bun_gate() {
    let dir = tempdir().unwrap();
    let now = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let path = dir.path().join("passkeys.json");
    let mut gate = Gate::open(options(path.clone(), now.clone()))
        .await
        .unwrap();
    let code = gate.code.clone().unwrap();
    let registration = gate.begin(GateKind::Register, None, Some(&code)).await;
    gate.finish(
        GateKind::Register,
        None,
        Some(&code),
        fixture::registration(challenge(&registration)),
        "phone",
    )
    .await
    .unwrap();
    let login = gate.begin(GateKind::Login, None, None).await;
    let result = gate
        .finish(
            GateKind::Login,
            None,
            None,
            fixture::authentication(challenge(&login), 1),
            "",
        )
        .await
        .unwrap();
    let token = result.data().unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        gate.relabel(&fixture::credential_id(), "  roboform  ")
            .await
            .unwrap()
            .data(),
        Some(&json!({"relabeled": fixture::credential_id()}))
    );
    assert_eq!(gate.passkeys()[0].label, "roboform");
    let reloaded = Gate::open(options(path, now)).await.unwrap();
    assert_eq!(reloaded.passkeys()[0].label, "roboform");
    assert_eq!(
        gate.relabel("unknown", "x").await.unwrap().error(),
        Some("no such passkey")
    );
    assert_eq!(
        gate.remove(&fixture::credential_id())
            .await
            .unwrap()
            .error(),
        Some("keep at least one passkey; register another first")
    );
    gate.logout(&token);
    assert!(gate.session(Some(&token)).is_none());
}

#[tokio::test]
async fn sessions_expire_idle_and_at_max_age() {
    let dir = tempdir().unwrap();
    let now = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let mut gate = Gate::open(options(dir.path().join("passkeys.json"), now.clone()))
        .await
        .unwrap();
    let code = gate.code.clone().unwrap();
    let registration = gate.begin(GateKind::Register, None, Some(&code)).await;
    gate.finish(
        GateKind::Register,
        None,
        Some(&code),
        fixture::registration(challenge(&registration)),
        "phone",
    )
    .await
    .unwrap();
    let login = gate.begin(GateKind::Login, None, None).await;
    let result = gate
        .finish(
            GateKind::Login,
            None,
            None,
            fixture::authentication(challenge(&login), 1),
            "",
        )
        .await
        .unwrap();
    let token = result.data().unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    now.store(NOW + IDLE_MS - 1, std::sync::atomic::Ordering::Relaxed);
    assert!(gate.session(Some(&token)).is_some());
    now.store(NOW + 2 * IDLE_MS + 1, std::sync::atomic::Ordering::Relaxed);
    assert!(gate.session(Some(&token)).is_none());

    now.store(NOW, std::sync::atomic::Ordering::Relaxed);
    let mut max_gate = Gate::open(options(dir.path().join("max.json"), now.clone()))
        .await
        .unwrap();
    let code = max_gate.code.clone().unwrap();
    let registration = max_gate.begin(GateKind::Register, None, Some(&code)).await;
    max_gate
        .finish(
            GateKind::Register,
            None,
            Some(&code),
            fixture::registration(challenge(&registration)),
            "phone",
        )
        .await
        .unwrap();
    let login = max_gate.begin(GateKind::Login, None, None).await;
    let result = max_gate
        .finish(
            GateKind::Login,
            None,
            None,
            fixture::authentication(challenge(&login), 1),
            "",
        )
        .await
        .unwrap();
    let token = result.data().unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    now.store(NOW + MAX_AGE_MS + 1, std::sync::atomic::Ordering::Relaxed);
    assert!(max_gate.session(Some(&token)).is_none());
}

#[tokio::test]
async fn failed_registration_persistence_does_not_publish_key() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("missing").join("passkeys.json");
    let now = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let mut gate = Gate::open(options(path, now)).await.unwrap();
    let code = gate.code.clone().unwrap();
    let registration = gate.begin(GateKind::Register, None, Some(&code)).await;
    let result = gate
        .finish(
            GateKind::Register,
            None,
            Some(&code),
            fixture::registration(challenge(&registration)),
            "phone",
        )
        .await;
    assert!(result.is_err());
    assert!(gate.first_passkey());
}
