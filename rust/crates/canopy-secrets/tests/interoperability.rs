//! Stores, a pending queue and an audit file the Bun writer left, which the
//! Rust one opens, verifies and continues.
//!
//! The fixtures are what the TypeScript produced on 2026-12-06; the
//! TypeScript is gone and nothing regenerates them.
//! - `fixtures/interop-stores.tar.gz` holds two stores' `keys/` and `repo/`:
//!   `bun-made`, which Bun made from nothing and committed on once, and
//!   `rust-made`, which Rust made and committed on once and Bun then opened,
//!   verified and committed on. Their keys are test keys made for the
//!   fixture and nothing else.
//! - `fixtures/interop-receipts.json` holds the breakglass recipient both
//!   stores were made for, what Rust's commit left, and what Bun said after
//!   each of its commits.
//! - `fixtures/interop-queue/` holds a pending queue and an audit file that
//!   Rust wrote (`first`) and Bun read back and added to (`second`).
//!
//! Until the TypeScript went, these tests also had Bun read, in the same
//! run, what the Rust had just written. That direction is dropped: no Bun
//! reads these files any more.
use canopy_core::secretfile::verify_file;
use canopy_secrets::store::{Store, StoreOptions};
use serde_json::{Value, json};
use std::{path::Path, process::Command, sync::Arc};

fn fixtures() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn receipts() -> Value {
    serde_json::from_str(include_str!("fixtures/interop-receipts.json")).unwrap()
}

/// The commit before HEAD in a store's repo, in full.
fn parent_of_head(repo: &Path) -> String {
    let r = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "HEAD^"])
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    String::from_utf8(r.stdout).unwrap().trim().to_string()
}

#[tokio::test]
async fn rust_opens_verifies_and_continues_the_stores_bun_wrote() {
    let tmp = tempfile::tempdir().unwrap();
    let untar = Command::new("tar")
        .arg("-xzf")
        .arg(fixtures().join("interop-stores.tar.gz"))
        .arg("-C")
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(
        untar.status.success(),
        "{}",
        String::from_utf8_lossy(&untar.stderr)
    );
    let receipts = receipts();
    let breakglass = receipts["breakglass"].as_str().unwrap().to_string();
    // Rust's own commit is the one Bun's in rust-made went on from
    assert_eq!(
        receipts["bunContinued"]["parent"],
        receipts["rustMade"]["head"]
    );
    assert_eq!(
        receipts["bunContinued"]["before"],
        receipts["rustMade"]["seq"]
    );
    for (name, bun) in [
        ("bun-made", &receipts["bunMade"]),
        ("rust-made", &receipts["bunContinued"]),
    ] {
        let data = tmp.path().join(name);
        let options = || StoreOptions {
            data: data.clone(),
            remote: None,
            breakglass: breakglass.clone(),
            log: Arc::new(|_| {}),
        };
        let mut store = Store::open(options()).await.unwrap();
        assert_eq!(bun["head"], json!(store.head), "{name}");
        assert_eq!(bun["seq"], store.file.seq, "{name}");
        assert_eq!(bun["publicKey"], store.public_b64, "{name}");
        assert_eq!(bun["recipient"], store.recipient, "{name}");
        assert!(verify_file(&store.file, &store.public_b64), "{name}");
        store
            .commit(store.file.clone(), "fixture from Rust")
            .await
            .unwrap();
        let next = Store::open(options()).await.unwrap();
        assert_eq!(next.file.seq, bun["seq"].as_u64().unwrap() + 1, "{name}");
        assert_eq!(next.head, store.head, "{name}");
        assert!(verify_file(&next.file, &next.public_b64), "{name}");
        let parent = parent_of_head(&data.join("repo"));
        assert!(
            parent.starts_with(bun["head"].as_str().unwrap()),
            "{name}: {parent} after {}",
            bun["head"]
        );
    }
}

#[tokio::test]
async fn rust_resumes_the_pending_queue_and_audit_file_bun_wrote() {
    use canopy_secrets::{
        audit::{Audit, AuditFields},
        pending::{KeptProposal, read_pending, write_pending},
    };
    let tmp = tempfile::tempdir().unwrap();
    let queue = tmp.path().join("proposals.json");
    for file in ["proposals.json", "audit.jsonl"] {
        std::fs::copy(
            fixtures().join("interop-queue").join(file),
            tmp.path().join(file),
        )
        .unwrap();
    }
    let audit = Audit::with_clock(tmp.path().join("audit.jsonl"), || 2000);
    let first = KeptProposal {
        id: "first".into(),
        p: json!({"from":"mini","source":"/tmp/file","key":"KEY","sealed":"","merges":null,"partial":true}),
        expires: 1000.,
    };
    let second = KeptProposal {
        id: "second".into(),
        ..first.clone()
    };
    let restored = read_pending(&queue).await;
    assert_eq!(restored.dropped, 0);
    assert_eq!(restored.list, [first.clone(), second.clone()]);
    let latest = audit.last(2).await;
    assert_eq!(latest[0]["at"], "1970-01-01T00:00:01.000Z");
    assert_eq!(latest[0]["name"], "second");
    assert_eq!(latest[1]["at"], "1970-01-01T00:00:00.000Z");
    assert_eq!(latest[1]["name"], "first");

    // and goes on from there
    let third = KeptProposal {
        id: "third".into(),
        ..first.clone()
    };
    let mut list = restored.list;
    list.push(third.clone());
    write_pending(&queue, &list).await.unwrap();
    audit
        .add(AuditFields {
            action: "approve".into(),
            name: Some("third".into()),
            ok: true,
            by: None,
            detail: None,
        })
        .await
        .unwrap();
    let again = read_pending(&queue).await;
    assert_eq!(again.dropped, 0);
    assert_eq!(again.list, [first, second, third]);
    let latest = audit.last(3).await;
    assert_eq!(latest[0]["at"], "1970-01-01T00:00:02.000Z");
    let names: Vec<&Value> = latest.iter().map(|line| &line["name"]).collect();
    assert_eq!(names, [&json!("third"), &json!("second"), &json!("first")]);
}
