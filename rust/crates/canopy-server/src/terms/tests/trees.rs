//! A shell in a kept worktree (FR-051): where it lands, what its
//! environment names, and the shells `GET /api/trees` counts in a tree. The
//! Bun server's own tests of this are in src/server/branchtrees.test.ts
//! ("the port is the branch's hashed one unless taken, and shells are
//! counted"); the keeper those drive is not ported, so the tree here is
//! made by hand with its record beside it.

use super::*;
use canopy_core::branchtrees::TREES_RECORD;
use canopy_core::worktree::repo_key;

fn git_in(root: &Root, dir: &str, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", root.path("home"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A worktree of `app` on the branch `feat`, kept under the config dir's
/// trees with a record that names it and its port; its folder.
fn kept_tree(root: &Root, state: &str) -> String {
    let app = root.path("root/app");
    std::fs::write(format!("{app}/a.txt"), "one\n").unwrap();
    git_in(root, &app, &["checkout", "-q", "-b", "main"]);
    git_in(root, &app, &["add", "-A"]);
    git_in(root, &app, &["commit", "-q", "-m", "one"]);
    let repo_dir = format!("{}/trees/{}", root.path("config"), repo_key(&app));
    let tree = format!("{repo_dir}/feat-x");
    git_in(
        root,
        &app,
        &["worktree", "add", "-q", "-b", "feat/x", &tree, "main"],
    );
    let record = json!({ "trees": [{ "slug": "feat-x", "branch": "feat/x", "base": "main", "port": 7907, "madeAt": 5, "caches": false, "state": state, "sync": false }] });
    std::fs::write(format!("{repo_dir}/{TREES_RECORD}"), record.to_string()).unwrap();
    tree
}

async fn trees_on(addr: &str) -> (u16, Value) {
    let (status, body) = http(addr, "GET", "/api/trees", "").await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_shell_lands_in_the_tree_tree_names_with_its_name_and_port_and_is_counted() {
    let root = Root::new();
    let tree = kept_tree(&root, "ready");
    let s = serve(&root, None);
    let id = "7000000000000000000000000000000a";
    // by its branch, then a second shell by its slug
    let c = connect(&s.addr, &[("term", id), ("tree", "feat/x")]).await;
    let real = std::fs::canonicalize(&tree).unwrap();
    type_until(
        &c,
        "echo \"at=$(pwd -P) tree=$CANOPY_TREE port=$PORT/$CANOPY_TREE_PORT repo=$CANOPY_REPO\"",
        &format!(
            "at={} tree=feat-x port=7907/7907 repo=app",
            real.to_str().unwrap()
        ),
    )
    .await;
    let list = terms_on(&s.addr).await;
    assert_eq!(find(&list, id)["path"], json!(tree));
    assert_eq!(find(&list, id)["repoId"], "app");
    let (status, body) = trees_on(&s.addr).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["repos"][0]["trees"][0]["dir"], json!(tree));
    assert_eq!(body["repos"][0]["trees"][0]["shells"], 1);

    let other = "7000000000000000000000000000000b";
    let d = connect(&s.addr, &[("term", other), ("tree", "feat-x")]).await;
    type_until(&d, "echo \"tree=$CANOPY_TREE\"", "tree=feat-x").await;
    assert_eq!(s.terms.shells_in(&tree).await, 2);
    assert_eq!(
        trees_on(&s.addr).await.1["repos"][0]["trees"][0]["shells"],
        2
    );

    // the tree card's own shell carries the tree's name and port too
    let card = s
        .state
        .result
        .read()
        .await
        .repos
        .iter()
        .find(|r| r.path == tree)
        .map(|r| r.id.clone())
        .expect("the trees source's card");
    let third = "7000000000000000000000000000000c";
    let query = [("id", card.as_str()), ("term", third)];
    let e = connect_with(&s.addr, &query).await;
    type_until(&e, "echo \"card=$CANOPY_TREE/$PORT\"", "card=feat-x/7907").await;
    assert_eq!(s.terms.shells_in(&tree).await, 3);

    // an empty tree= is no tree, and a shell in the checkout names none
    let plain = "7000000000000000000000000000000d";
    let f = connect(&s.addr, &[("term", plain), ("tree", "")]).await;
    type_until(&f, "echo \"none=[$CANOPY_TREE]\"", "none=[]").await;
    assert_eq!(
        find(&terms_on(&s.addr).await, plain)["path"],
        json!(root.path("root/app"))
    );
    for c in [c, d, e, f] {
        c.close();
    }
}

#[tokio::test]
async fn a_name_the_repo_keeps_no_tree_under_is_a_404_and_a_record_the_adopt_would_change_a_503() {
    let root = Root::new();
    let tree = kept_tree(&root, "ready");
    let s = serve(&root, None);
    let path = format!("/api/term?id=app&term={ID}&tree=nope");
    let (status, body) = http(&s.addr, "GET", &path, "").await;
    assert_eq!(
        (status, body.as_str()),
        (404, r#"{"error":"app keeps no worktree named nope"}"#)
    );
    drop(s);

    // a tree caught preparing fails at the keeper's start, which this test
    // does not run: where it would land is not known yet
    let repo_dir = Path::new(&tree)
        .parent()
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let record = json!({ "trees": [{ "slug": "feat-x", "branch": "feat/x", "base": "main", "port": 7907, "madeAt": 5, "caches": false, "state": "preparing", "sync": false }] });
    std::fs::write(format!("{repo_dir}/{TREES_RECORD}"), record.to_string()).unwrap();
    let s = serve(&root, None);
    let unsure = r#"{"error":"a shell cannot land in a kept worktree: the kept trees are still being taken back"}"#;
    let path = format!("/api/term?id=app&term={ID}&tree=feat-x");
    let (status, body) = http(&s.addr, "GET", &path, "").await;
    assert_eq!((status, body.as_str()), (503, unsure));
    assert_eq!(trees_on(&s.addr).await.0, 503);
    // a shell in the checkout itself needs no record
    let c = connect(&s.addr, &[("term", ID)]).await;
    type_until(&c, "echo plain-$((40 + 2))", "plain-42").await;
    c.close();
}

#[tokio::test]
async fn a_shell_restored_into_a_tree_gets_the_trees_name_and_port_again() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let tree = kept_tree(&root, "ready");
    let s = serve(&root, Some(&tmux));
    let id = "7000000000000000000000000000000e";
    let rec = json!({ "id": id, "repoId": "app", "path": tree, "place": "panel", "startedAt": 1, "savedAt": now_ms(), "lines": 1, "agent": null, "label": "in the tree" });
    canopy_core::keep::write_kept(&root.path("config"), &rec, "what it had\n").unwrap();
    let body = json!({ "term": id }).to_string();
    let (status, info) = http(&s.addr, "POST", "/api/terms/restore", &body).await;
    assert_eq!(status, 200, "{info}");
    let info: Value = serde_json::from_str(&info).unwrap();
    assert_eq!(
        (&info["path"], &info["place"], &info["label"]),
        (&json!(tree), &json!("panel"), &json!("in the tree"))
    );
    let c = connect(&s.addr, &[("term", id), ("attach", "1")]).await;
    until_text(&c, "what it had").await;
    type_until(
        &c,
        "echo \"back=$CANOPY_TREE/$CANOPY_TREE_PORT term=$CANOPY_TERM\"",
        &format!("back=feat-x/7907 term={id}"),
    )
    .await;
    // tmux holds shells in it now, and the list counts this one
    let (status, body) = trees_on(&s.addr).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["repos"][0]["trees"][0]["shells"], 1);
    c.close();
}
