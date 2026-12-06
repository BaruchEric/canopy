use super::*;
use crate::{
    config::DEFAULT_BREAKGLASS,
    store::{StoreOptions, store_paths},
};
use canopy_core::secretfile::verify_file;
use std::path::Path;

async fn scratch(dir: &Path) -> Writer {
    let data = dir.join("data");
    let roots = vec![dir.join("sinks").display().to_string()];
    std::fs::create_dir_all(&roots[0]).unwrap();
    let paths = store_paths(&data);
    let store = Store::open(StoreOptions {
        data,
        remote: None,
        breakglass: DEFAULT_BREAKGLASS.into(),
        log: Arc::new(|_| {}),
    })
    .await
    .unwrap();
    Writer {
        store,
        roots,
        machine: "mini".into(),
        applied: paths.applied,
        states: BTreeMap::new(),
        sinks_at: None,
        audit: Arc::new(Audit::new(paths.audit)),
    }
}

fn add(value: &str) -> Value {
    json!({"a":"add","name":"example","value":value,"description":"synthetic","tags":["fixture"]})
}

#[tokio::test]
async fn edits_follow_rotations_and_leave_unmanaged_values_intact() {
    let temp = tempfile::tempdir().unwrap();
    let mut w = scratch(temp.path()).await;
    let path = temp.path().join("sinks/config.env");
    std::fs::write(&path, "# fixture\nUNMANAGED=local\n").unwrap();
    w.action(&add("fixture-a")).await.unwrap();
    let set = json!({"a":"sink-set","id":"app","machine":"mini","format":"dotenv","path":path,"keys":{"MANAGED":"example"}});
    w.action(&set).await.unwrap();
    assert_eq!(w.states["app"].state["MANAGED"], "same");
    let lines = std::fs::read_to_string(&path).unwrap();
    assert!(lines.starts_with("# fixture\nUNMANAGED=local\n"));
    assert!(lines.contains("fixture-a"));
    std::fs::write(&path, lines.replace("fixture-a", "fixture-b")).unwrap();
    w.sync().await.unwrap();
    assert_eq!(w.states["app"].state["MANAGED"], "drift");
    w.action(&json!({"a":"take","id":"app","key":"MANAGED"}))
        .await
        .unwrap();
    assert_eq!(
        w.action(&json!({"a":"reveal","name":"example"}))
            .await
            .unwrap()["value"],
        "fixture-b"
    );
    w.action(&json!({"a":"rotate","name":"example","value":"fixture-c"}))
        .await
        .unwrap();
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("fixture-c")
    );
    let log = json!(w.audit.last(200).await).to_string();
    for v in ["fixture-a", "fixture-b", "fixture-c"] {
        assert!(!log.contains(v));
    }
    assert!(verify_file(&w.store.file, &w.store.public_b64));
    assert_eq!(w.sinks_at, w.store.head);
}

#[tokio::test]
async fn failed_mutations_leave_the_signed_checkout_and_sink_file_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let mut w = scratch(temp.path()).await;
    w.action(&add("sample")).await.unwrap();
    let signed = w.store.file.clone();
    let path = temp.path().join("outside.env");
    let set = json!({"a":"sink-set","id":"app","machine":"mini","format":"dotenv","path":path,"keys":{"KEY":"example"}});
    assert!(w.action(&set).await.unwrap_err().contains("outside"));
    assert!(
        w.action(&add("second"))
            .await
            .unwrap_err()
            .contains("exists")
    );
    assert_eq!(w.store.file, signed);
    assert!(!path.exists());
}

#[tokio::test]
async fn a_signed_sink_with_live_references_protects_the_secret_until_removed() {
    let temp = tempfile::tempdir().unwrap();
    let mut w = scratch(temp.path()).await;
    w.action(&add("sample")).await.unwrap();
    let path = temp.path().join("sinks/first.env");
    let set = json!({"a":"sink-set","id":"first","machine":"mini","format":"dotenv","path":path,"keys":{"KEY":"example"}});
    w.action(&set).await.unwrap();
    let mut clash = set.clone();
    clash["id"] = "second".into();
    assert!(
        w.action(&clash)
            .await
            .unwrap_err()
            .contains("already writes")
    );
    assert!(
        w.action(&json!({"a":"allow","name":"example","allow":[]}))
            .await
            .unwrap_err()
            .contains("sink:first")
    );
    let delete = json!({"a":"delete","name":"example"});
    assert!(w.action(&delete).await.unwrap_err().contains("first"));
    w.action(&json!({"a":"sink-remove","id":"first"}))
        .await
        .unwrap();
    w.action(&delete).await.unwrap();
    assert!(w.store.file.secrets.is_empty());
}

#[tokio::test]
async fn mcp_grants_check_the_definition_and_keys_before_writing_and_prune_on_revoke() {
    let temp = tempfile::tempdir().unwrap();
    let mut w = scratch(temp.path()).await;
    let home = temp.path().join("home");
    let env_dir = home.join(".claude/mcp-env");
    std::fs::create_dir_all(&env_dir).unwrap();
    w.roots.push(env_dir.to_str().unwrap().into());
    w.action(&add("fixture-value")).await.unwrap();
    let def = KitMcpDef {
        command: Some("fixture".into()),
        args: vec![],
        url: None,
        env: vec!["KEY".into()],
        headers: vec![],
    };
    let hash = mcp_hash(&def);
    let mut grant = json!({"a":"mcp-allow","server":"example","hash":"0".repeat(64),"def":def,"env":{"KEY":"example"},"headers":{},"homes":{"mini":home,"mac":"/fixture/mac"}});
    let head = w.store.head.clone();
    assert!(
        w.action(&grant)
            .await
            .unwrap_err()
            .contains("hash does not match")
    );
    grant["hash"] = hash.into();
    assert!(w.action(&grant).await.unwrap_err().contains("mac"));
    assert_eq!(w.store.head, head);
    let (mac, recipient) = canopy_core::secretcrypt::new_identity();
    w.action(&json!({"a":"machine-key","machine":"mac","recipient":recipient}))
        .await
        .unwrap();
    w.action(&grant).await.unwrap();
    let e = get(&w.store.file.secrets, "example").unwrap();
    assert_eq!(
        open_value(&e.value, &mac, "example", &e.rotated).unwrap(),
        "fixture-value"
    );
    let managed = env_dir.join("example.env");
    assert!(
        std::fs::read_to_string(&managed)
            .unwrap()
            .contains("fixture-value")
    );
    let unrelated = env_dir.join("notes.txt");
    std::fs::write(&unrelated, "keep").unwrap();
    w.action(&json!({"a":"mcp-revoke","server":"example"}))
        .await
        .unwrap();
    assert!(!managed.exists());
    assert_eq!(std::fs::read_to_string(unrelated).unwrap(), "keep");
    let log = w.audit.last(10).await;
    assert!(log.iter().any(|v| v["action"] == "sink-prune"));
}

#[tokio::test]
async fn restart_waits_for_a_local_sink_to_write_and_uses_its_configured_project() {
    use crate::service::projects::Projects;
    let temp = tempfile::tempdir().unwrap();
    let mut w = scratch(temp.path()).await;
    let path = temp.path().join("sinks/project.env");
    let projects = vec![SecretStack {
        name: "project".into(),
        files: vec!["/opt/stacks/project/compose.yml".into()],
    }];
    assert_eq!(
        Projects::ready(&w, "project", &projects).unwrap_err(),
        "no sink restarts project"
    );
    w.action(&add("sample")).await.unwrap();
    w.action(&json!({"a":"sink-set","id":"app","machine":"mini","format":"dotenv","path":path,"keys":{"KEY":"example"},"restart":"project"})).await.unwrap();
    Projects::ready(&w, "project", &projects).unwrap();
    w.states
        .get_mut("app")
        .unwrap()
        .state
        .insert("KEY".into(), "waiting");
    assert!(
        Projects::ready(&w, "project", &projects)
            .unwrap_err()
            .contains("has not written KEY")
    );
    w.states.get_mut("app").unwrap().error = Some("unavailable".into());
    assert_eq!(
        Projects::ready(&w, "project", &projects).unwrap_err(),
        "sink app: unavailable"
    );
    w.states.clear();
    assert!(
        Projects::ready(&w, "project", &projects)
            .unwrap_err()
            .contains("has not been written yet")
    );
}
