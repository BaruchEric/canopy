//! Either writer can create a store, verify the other's signed file and continue its history.
use canopy_core::{secretcrypt::new_identity, secretfile::verify_file};
use canopy_secrets::store::{Store, StoreOptions};
use serde_json::{Value, json};
use std::{path::Path, process::Command, sync::Arc};

fn bun_write(data: &Path, breakglass: &str) -> Value {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let code = r#"
        import {SecretStore} from "./src/secrets/store";
        import {verifyFile} from "./src/core/secretfile";
        const store=await SecretStore.open({data:process.env.TEST_DATA,remote:null,breakglass:process.env.TEST_RECIPIENT,log:()=>{}});
        if (!await verifyFile(store.file,store.publicB64)) throw new Error("invalid signature");
        const before=store.file.seq;
        const parent=store.head;
        await store.commit(store.file,"fixture from Bun");
        console.log(JSON.stringify({before,parent,seq:store.file.seq,head:store.head,publicKey:store.publicB64,recipient:store.recipient}));
    "#;
    let r = Command::new("bun")
        .current_dir(root)
        .args(["-e", code])
        .env("TEST_DATA", data)
        .env("TEST_RECIPIENT", breakglass)
        .env("HOME", data)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    serde_json::from_slice(&r.stdout).unwrap()
}

#[tokio::test]
async fn alternate_writers_on_the_same_signed_git_history() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, breakglass) = new_identity();
    for bun_first in [false, true] {
        let data = tmp.path().join(if bun_first { "bun" } else { "rust" });
        std::fs::create_dir(&data).unwrap();
        let options = || StoreOptions {
            data: data.clone(),
            remote: None,
            breakglass: breakglass.clone(),
            log: Arc::new(|_| {}),
        };
        let initial = bun_first.then(|| bun_write(&data, &breakglass));
        let mut store = Store::open(options()).await.unwrap();
        if let Some(initial) = initial {
            assert_eq!(initial["head"], json!(store.head));
            assert_eq!(initial["seq"], store.file.seq);
        }
        assert!(verify_file(&store.file, &store.public_b64));
        store
            .commit(store.file.clone(), "fixture from Rust")
            .await
            .unwrap();
        let receipt = bun_write(&data, &breakglass);
        assert_eq!(receipt["before"], store.file.seq);
        assert_eq!(receipt["parent"], json!(store.head));
        assert_eq!(receipt["recipient"], store.recipient);
        assert_eq!(receipt["publicKey"], store.public_b64);
        let next = Store::open(options()).await.unwrap();
        assert_eq!(next.file.seq, store.file.seq + 1);
        assert_eq!(receipt["head"], json!(next.head));
        assert!(verify_file(&next.file, &next.public_b64));
    }
}

#[tokio::test]
async fn bun_and_rust_resume_the_same_pending_queue_and_audit_file() {
    use canopy_secrets::{
        audit::{Audit, AuditFields},
        pending::{KeptProposal, read_pending, write_pending},
    };
    let tmp = tempfile::tempdir().unwrap();
    let queue = tmp.path().join("proposals.json");
    let audit = Audit::with_clock(tmp.path().join("audit.jsonl"), || 0);
    let item = KeptProposal {
        id: "first".into(),
        p: json!({"from":"mini","source":"/tmp/file","key":"KEY","sealed":"","merges":null,"partial":true}),
        expires: 1000.,
    };
    write_pending(&queue, std::slice::from_ref(&item))
        .await
        .unwrap();
    audit
        .add(AuditFields {
            action: "approve".into(),
            name: Some("first".into()),
            ok: true,
            by: None,
            detail: None,
        })
        .await
        .unwrap();

    let code = r#"
        import {Audit} from "./src/secrets/audit";
        import {readPending,writePending} from "./src/secrets/pending";
        const path=process.env.TEST_DATA;
        const audit=new Audit(path+"/audit.jsonl",()=>1000);
        const [line]=await audit.last(1);
        if(line.name!=="first" || line.at!=="1970-01-01T00:00:00.000Z") throw Error("audit mismatch");
        const {list,dropped}=await readPending(path+"/proposals.json");
        if(dropped || list.length!==1 || !list[0].p.partial || list[0].id!=="first") throw Error("queue mismatch");
        await writePending(path+"/proposals.json", [...list,{...list[0],id:"second"}]);
        await audit.add({action:"approve",name:"second",ok:true,by:null,detail:null});
    "#;
    let r = Command::new("bun")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."))
        .args(["-e", code])
        .env("TEST_DATA", tmp.path())
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let restored = read_pending(&queue).await;
    assert_eq!(restored.dropped, 0);
    assert_eq!(
        restored.list,
        [
            item.clone(),
            KeptProposal {
                id: "second".into(),
                ..item
            }
        ]
    );
    let latest = audit.last(2).await;
    assert_eq!(latest[0]["at"], "1970-01-01T00:00:01.000Z");
    assert_eq!(latest[0]["name"], "second");
    assert_eq!(latest[1]["name"], "first");
}
