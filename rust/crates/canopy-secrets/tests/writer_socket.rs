//! Scratch-socket parity coverage for the native secrets writer.
//!
//! The service is opened with generated keys and a generated WebAuthn
//! credential.  It never binds the production socket, reaches a remote, or
//! needs root; all sink and store paths live below one temporary directory.

#[allow(dead_code)]
#[path = "fixtures/webauthn.rs"]
mod fixture;

use canopy_core::{
    secretcrypt::new_identity, secretfile::AGE_RECIPIENT, secretsclient::ask_secrets,
    secretwire::ACT_KINDS,
};
use canopy_secrets::{
    config::{DEFAULT_BREAKGLASS, ServiceEnv},
    service::Service,
    store::store_paths,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};
use tokio::{net::UnixListener, sync::oneshot, task::JoinHandle};

struct Running {
    service: Arc<Service>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
    socket: PathBuf,
}

fn env(dir: &Path) -> ServiceEnv {
    let root = dir.join("sinks");
    ServiceEnv {
        socket: dir.join("writer.sock"),
        caller_gid: 1,
        data: dir.join("data"),
        remote: None,
        origin: fixture::ORIGIN.into(),
        rp_id: fixture::RP_ID.into(),
        gate_url: format!("{}/?view=secrets", fixture::ORIGIN),
        breakglass: DEFAULT_BREAKGLASS.into(),
        sink_roots: vec![root.to_string_lossy().into_owned()],
        stacks: dir.join("stacks"),
        extra: vec![],
        restart_dir: dir.join("restart"),
        restart_host: "127.0.0.1".into(),
        restart_user: "scratch".into(),
    }
}

async fn start(env: ServiceEnv) -> Running {
    let socket = env.socket.clone();
    let service = Service::open(env, Arc::new(|_| {})).await.unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    let (stop, wait) = oneshot::channel();
    let task = tokio::spawn(service.clone().serve(listener, async move {
        let _ = wait.await;
    }));
    Running {
        service,
        stop,
        task,
        socket,
    }
}

async fn stop(running: Running) {
    let Running {
        service,
        stop,
        task,
        socket,
    } = running;
    let _ = stop.send(());
    task.await.unwrap().unwrap();
    drop(service);
    tokio::fs::remove_file(socket).await.unwrap();
}

async fn ask(socket: &Path, request: Value) -> Value {
    ask_secrets(socket, &request, Duration::from_secs(10)).await
}

async fn login(socket: &Path, counter: u32) -> String {
    let begin = ask(
        socket,
        json!({"t":"begin","kind":"login","token":null,"code":null}),
    )
    .await;
    assert_eq!(begin["ok"], true);
    let challenge = begin["data"]["challenge"].as_str().unwrap();
    let finish = ask(
        socket,
        json!({
            "t":"finish",
            "kind":"login",
            "token":null,
            "code":null,
            "response":fixture::authentication(challenge, counter),
            "label":""
        }),
    )
    .await;
    assert_eq!(finish["ok"], true, "{finish}");
    finish["data"]["token"].as_str().unwrap().to_owned()
}

fn unauthorized_actions(root: &str, recipient: &str) -> Vec<Value> {
    assert!(AGE_RECIPIENT.is_match(recipient));
    vec![
        json!({"a":"reveal","name":"api_key"}),
        json!({"a":"add","name":"api_key","value":"do-not-log-this-value","description":"","tags":[]}),
        json!({"a":"edit","name":"api_key","description":"","tags":[]}),
        json!({"a":"rotate","name":"api_key","value":"do-not-log-this-value"}),
        json!({"a":"delete","name":"api_key"}),
        json!({"a":"allow","name":"api_key","allow":[]}),
        json!({"a":"sink-set","id":"local","machine":"mini","path":format!("{root}/sink.env"),"format":"dotenv","keys":{"API_KEY":"api_key"}}),
        json!({"a":"sink-remove","id":"local"}),
        json!({"a":"sink-write","id":"local","key":"API_KEY"}),
        json!({"a":"take","id":"local","key":"API_KEY"}),
        json!({"a":"import-scan"}),
        json!({"a":"approve","proposal":"proposal","name":"api_key","description":"","tags":[],"value":null,"sink":null}),
        json!({"a":"reject","proposal":"proposal"}),
        json!({"a":"mcp-allow","server":"github","hash":"0000000000000000000000000000000000000000000000000000000000000000","def":{"command":"bunx","args":[],"url":null,"env":["TOKEN"],"headers":[]},"env":{"TOKEN":"api_key"},"headers":{},"homes":{"mini":root}}),
        json!({"a":"mcp-revoke","server":"github"}),
        json!({"a":"machine-key","machine":"mac","recipient":recipient}),
        json!({"a":"passkey-remove","id":"fixture"}),
        json!({"a":"passkey-label","id":"fixture","label":"label"}),
        json!({"a":"stack-restart","project":"fixture"}),
    ]
}

#[tokio::test]
async fn scratch_socket_covers_gate_redaction_values_sinks_and_restart() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("sinks");
    tokio::fs::create_dir_all(&root).await.unwrap();
    tokio::fs::create_dir_all(scratch.path().join("stacks"))
        .await
        .unwrap();
    let configured = env(scratch.path());
    tokio::fs::create_dir_all(&configured.data).await.unwrap();
    let paths = store_paths(&configured.data);
    tokio::fs::create_dir_all(&paths.keys).await.unwrap();
    tokio::fs::write(&paths.passkeys, format!("{}\n", fixture::persisted(0)))
        .await
        .unwrap();

    let (_, machine_recipient) = new_identity();
    let running = start(configured).await;

    let unauthorized = unauthorized_actions(&root.to_string_lossy(), &machine_recipient);
    assert_eq!(unauthorized.len(), ACT_KINDS.len());
    let mut unauthenticated_replies = Vec::with_capacity(unauthorized.len());
    for act in &unauthorized {
        let reply = ask(&running.socket, json!({"t":"act","token":null,"act":act})).await;
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["error"], "open the passkey gate first");
        assert_eq!(reply["gate"], "passkey");
        unauthenticated_replies.push(json!({
            "ok": reply["ok"],
            "error": reply["error"],
            "gate": reply["gate"],
        }));
    }
    let audit = ask(&running.socket, json!({"t":"audit","limit":100})).await;
    assert_eq!(audit["ok"], true);
    let audit_text = audit.to_string();
    assert!(!audit_text.contains("do-not-log-this-value"));
    assert!(
        audit["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| { entry["ok"] == false && entry["by"].is_null() })
    );

    let token = login(&running.socket, 1).await;
    let added = ask(
        &running.socket,
        json!({"t":"act","token":token,"act":{"a":"add","name":"api_key","value":"value-hidden-0x5eed","description":"scratch","tags":["test"]}}),
    )
    .await;
    assert_eq!(added["ok"], true, "{added}");
    let info = ask(&running.socket, json!({"t":"info","token":token})).await;
    assert_eq!(info["ok"], true);
    let secret = info["data"]["secrets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "api_key")
        .unwrap();
    assert_eq!(secret["description"], "scratch");
    assert_eq!(secret["tags"], json!(["test"]));
    assert!(!info.to_string().contains("value-hidden-0x5eed"));
    let revealed = ask(
        &running.socket,
        json!({"t":"act","token":token,"act":{"a":"reveal","name":"api_key"}}),
    )
    .await;
    assert_eq!(revealed["data"]["value"], "value-hidden-0x5eed");

    let sink = root.join("sink.env");
    let sink_text = sink.to_string_lossy();
    let set_sink = ask(
        &running.socket,
        json!({"t":"act","token":token,"act":{"a":"sink-set","id":"local","machine":"mini","path":sink_text,"format":"dotenv","keys":{"API_KEY":"api_key"}}}),
    )
    .await;
    assert_eq!(set_sink["ok"], true, "{set_sink}");
    let sink_after_set = tokio::fs::read_to_string(&sink).await.unwrap();
    assert_eq!(sink_after_set, "API_KEY=value-hidden-0x5eed\n");

    tokio::fs::write(&sink, "API_KEY=hand\n").await.unwrap();
    let taken = ask(
        &running.socket,
        json!({"t":"act","token":token,"act":{"a":"take","id":"local","key":"API_KEY"}}),
    )
    .await;
    assert_eq!(taken["ok"], true, "{taken}");
    let hand = ask(
        &running.socket,
        json!({"t":"act","token":token,"act":{"a":"reveal","name":"api_key"}}),
    )
    .await;
    assert_eq!(hand["data"]["value"], "hand");

    let rotated = ask(
        &running.socket,
        json!({"t":"act","token":token,"act":{"a":"rotate","name":"api_key","value":"second"}}),
    )
    .await;
    assert_eq!(rotated["ok"], true, "{rotated}");
    let sink_after_rotate = tokio::fs::read_to_string(&sink).await.unwrap();
    assert_eq!(sink_after_rotate, "API_KEY=second\n");

    let proposed = ask(
        &running.socket,
        json!({"t":"propose","items":[{"from":"mac","source":"/tmp/import.env","key":"TOKEN","sealed":"","merges":null}]}),
    )
    .await;
    assert_eq!(proposed["ok"], true, "{proposed}");
    stop(running).await;

    let mut restarted_env = env(scratch.path());
    restarted_env.socket = scratch.path().join("writer-2.sock");
    let restarted = start(restarted_env).await;
    let restarted_token = login(&restarted.socket, 2).await;
    let restored = ask(
        &restarted.socket,
        json!({"t":"info","token":restarted_token}),
    )
    .await;
    assert_eq!(restored["ok"], true);
    assert!(
        restored["data"]["proposals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|proposal| proposal["key"] == "TOKEN")
    );
    let restored_secret = restored["data"]["secrets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "api_key")
        .unwrap();
    assert_eq!(restored_secret["description"], "scratch");
    let restored_value = ask(
        &restarted.socket,
        json!({"t":"act","token":restarted_token,"act":{"a":"reveal","name":"api_key"}}),
    )
    .await;
    assert_eq!(restored_value["data"]["value"], "second");
    stop(restarted).await;

    let native = json!({
        "unauthenticated": unauthenticated_replies,
        "auditRedacted": true,
        "add": {"ok": added["ok"]},
        "info": {
            "ok": info["ok"],
            "metadata": {
                "description": secret["description"],
                "tags": secret["tags"],
            },
            "hidden": !info.to_string().contains("value-hidden-0x5eed"),
        },
        "reveal": revealed["data"]["value"],
        "setSink": {"ok": set_sink["ok"], "text": sink_after_set},
        "take": {"ok": taken["ok"], "value": hand["data"]["value"]},
        "rotate": {"ok": rotated["ok"], "text": sink_after_rotate},
        "proposal": {"ok": proposed["ok"]},
    });

    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let bun_root = tempfile::tempdir_in("/tmp").unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/writer-parity.ts")
        .canonicalize()
        .unwrap();
    let bun = Command::new("bun")
        .arg(fixture)
        .arg(bun_root.path())
        .current_dir(repo)
        .output()
        .expect("Bun is required for writer parity");
    assert!(
        bun.status.success(),
        "Bun writer parity fixture failed: {}",
        String::from_utf8_lossy(&bun.stderr)
    );
    let bun: Value = serde_json::from_slice(&bun.stdout).unwrap_or_else(|error| {
        panic!(
            "Bun writer parity fixture did not emit JSON: {error}; stdout={}",
            String::from_utf8_lossy(&bun.stdout)
        )
    });
    let bun_normalized = json!({
        "unauthenticated": bun["unauthenticated"],
        "auditRedacted": bun["auditRedacted"],
        "add": bun["add"],
        "info": {
            "ok": bun["info"]["ok"],
            "metadata": {
                "description": bun["info"]["metadata"]["description"],
                "tags": bun["info"]["metadata"]["tags"],
            },
            "hidden": bun["info"]["hidden"],
        },
        "reveal": bun["reveal"],
        "setSink": bun["setSink"],
        "take": bun["take"],
        "rotate": bun["rotate"],
        "proposal": bun["proposal"],
    });
    assert_eq!(native, bun_normalized, "native/Bun writer parity mismatch");

    let _ = scratch;
}
