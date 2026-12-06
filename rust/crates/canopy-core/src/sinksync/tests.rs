use super::*;
use crate::{
    secretcrypt::{new_identity, seal_value},
    secretfile::{SecretEntry, empty_file},
};
use std::fs;

#[tokio::test]
async fn prune_removes_only_abandoned_regular_mcp_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["chat.env", "chat.headers.json", "keep.env", "plain.txt"] {
        fs::write(root.join(name), "").unwrap();
    }
    fs::create_dir(root.join("folder.env")).unwrap();
    std::os::unix::fs::symlink(root.join("plain.txt"), root.join("link.env")).unwrap();
    let result = prune_mcp_env(
        root.to_str().unwrap(),
        &[root.join("keep.env").to_str().unwrap().into()],
    )
    .await;
    assert_eq!(result.removed, ["chat.env", "chat.headers.json"]);
    assert!(result.failed.is_empty());
    for name in ["keep.env", "link.env", "folder.env", "plain.txt"] {
        assert!(root.join(name).exists());
    }
}

#[tokio::test]
async fn sync_writes_missing_rotates_applied_and_preserves_drift() {
    let dir = tempfile::tempdir().unwrap();
    let (identity, recipient) = new_identity();
    let mut file = empty_file(&[]);
    let entry = SecretEntry {
        description: String::new(),
        tags: vec![],
        created: "1".into(),
        rotated: "1".into(),
        to: vec![],
        allow: vec![],
        value: seal_value("token", "first", "1", std::slice::from_ref(&recipient)).unwrap(),
    };
    file.secrets.push(("token".into(), entry));
    let path = dir.path().join(".env");
    let sink = SinkDef {
        machine: "mini".into(),
        path: path.to_str().unwrap().into(),
        format: "dotenv".into(),
        keys: vec![("KEY".into(), "token".into())],
        restart: None,
    };
    let mut applied = Applied::new();
    async fn run(file: &SecretFile, sink: &SinkDef, id: &str, applied: &mut Applied) -> SinkState {
        SinkSync {
            file,
            id: "sample",
            sink,
            identity: id,
            refusal: None,
            notes: false,
        }
        .sync(applied, &FileIo)
        .await
    }
    let first = run(&file, &sink, &identity, &mut applied).await;
    assert_eq!(first.state["KEY"], "same");
    assert!(first.writes[0].ok);
    assert_eq!(applied["sample"]["KEY"], "1");
    fs::write(&path, "KEY=manual\n").unwrap();
    let drift = run(&file, &sink, &identity, &mut applied).await;
    assert_eq!(drift.state["KEY"], "drift");
    assert!(drift.writes.is_empty());
    assert_eq!(fs::read_to_string(&path).unwrap(), "KEY=manual\n");
    file.secrets[0].1.rotated = "2".into();
    file.secrets[0].1.value = seal_value("token", "second", "2", &[recipient]).unwrap();
    let rotated = run(&file, &sink, &identity, &mut applied).await;
    assert_eq!(rotated.state["KEY"], "same");
    assert_eq!(applied["sample"]["KEY"], "2");
    assert_eq!(fs::read_to_string(&path).unwrap(), "KEY=second\n");
    let (other, _) = new_identity();
    let wrong = run(&file, &sink, &other, &mut applied).await;
    assert_eq!(wrong.state["KEY"], "unknown");
    assert!(wrong.error.is_some());
    assert!(wrong.writes.is_empty());
}
