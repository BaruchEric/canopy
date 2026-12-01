//! src/server/remember.test.ts: remembering on a real server with a
//! stand-in agent. An allow that remembers keeps its rule only when the
//! rule covers the prompt and the run has the scope, the rule then answers
//! the run's later matching permission without asking, a chain and a
//! question still wait, and forgetting drops the rule from the config dir.
//! An answer of the wrong kind for the prompt is refused.

use super::*;
use canopy_core::runtypes::PromptInput;

fn script() -> Vec<PromptInput> {
    let permission = |command: &str| json!({ "kind": "permission", "tool": "Bash", "title": command, "detail": command, "command": command });
    [
        permission("git status --short"),
        permission("git status"),
        permission("git status && rm x"),
        json!({ "kind": "question", "questions": [{ "question": "Which?", "header": "", "options": [{ "label": "a", "description": "" }], "multiSelect": false }] }),
        json!({ "kind": "proposal", "plan": "# Plan\n1. add it", "auto": false }),
    ]
    .into_iter()
    .map(|v| serde_json::from_value(v).unwrap())
    .collect()
}

type Answers = Arc<std::sync::Mutex<Vec<RunAnswer>>>;

/// Asks the script's prompts one after another, then holds until stopped.
struct Asking {
    answers: Answers,
    ctx: std::sync::Mutex<Option<Arc<RunCtx>>>,
}

impl RunDriver for Asking {
    fn harness(&self) -> &'static str {
        "claude"
    }
    fn label(&self) -> &'static str {
        "Claude Code"
    }
    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }
    fn check(&self) -> Option<String> {
        None
    }
    fn start(&self, ctx: Arc<RunCtx>, _message: String) {
        *self.ctx.lock().unwrap() = Some(ctx.clone());
        let answers = self.answers.clone();
        tokio::spawn(async move {
            for (i, p) in script().into_iter().enumerate() {
                let a = ctx.ask(p, &i.to_string(), None).await;
                answers.lock().unwrap().push(a);
            }
        });
    }
    fn say(&self, _text: String) {}
    fn stop(&self) {
        if let Some(c) = self.ctx.lock().unwrap().clone() {
            c.exited(DriveExit::default());
        }
    }
}

async fn until<F, Fut>(what: &str, mut pred: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    while !pred().await {
        assert!(Instant::now() < deadline, "gave up waiting for {what}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn post(s: &Served, path: &str, body: Value) -> (u16, String) {
    call(&s.addr, "POST", path, &body.to_string()).await
}

async fn run_of(s: &Served, id: &str) -> Value {
    let (_, text) = call(&s.addr, "GET", "/api/runs", "").await;
    json_of(&text)
        .as_array()
        .and_then(|runs| runs.iter().find(|r| r["id"] == id).cloned())
        .unwrap_or(Value::Null)
}

async fn rules_of(s: &Served) -> Value {
    let (_, text) = call(&s.addr, "GET", "/api/remembered", "").await;
    json_of(&text)["rules"].clone()
}

fn names(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| r["rule"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn remember_keeps_a_covering_rule_answers_the_next_match_with_it_and_forget_drops_it() {
    let s = serve().await;
    let answers: Answers = Arc::default();
    let given = answers.clone();
    *s.state.runs.driver.lock().unwrap() = Some(Arc::new(move |_h: &str| -> Arc<dyn RunDriver> {
        Arc::new(Asking {
            answers: given.clone(),
            ctx: std::sync::Mutex::new(None),
        })
    }));
    let started = start(&s, "app", json!({ "action": "ask", "note": "look around" })).await;
    let id = started["id"].as_str().unwrap().to_string();
    until("the first prompt", || async {
        run_of(&s, &id).await["prompt"]["id"] == "p1"
    })
    .await;
    let remember = |rule: &'static str, scope: &'static str| {
        post(
            &s,
            "/api/runs/answer",
            json!({ "id": id, "promptId": "p1", "answer": { "kind": "allow", "remember": { "rule": rule, "scope": scope } } }),
        )
    };

    // a rule that would not have answered this prompt is refused, and nothing is answered
    assert_eq!(remember("Bash(rm:*)", "repo").await.0, 409);
    // a plain run has no step or workflow to remember for
    assert_eq!(remember("Bash(git status:*)", "step").await.0, 400);
    assert_eq!(remember("Edit(src/**)", "repo").await.0, 409);
    // a rule that covers the prompt but that the page never offers: git:*
    // would also cover git -c alias.x=...
    let unoffered = remember("Bash(git:*)", "repo").await;
    assert_eq!(unoffered.0, 409);
    assert!(
        json_of(&unoffered.1)["error"]
            .as_str()
            .unwrap()
            .contains("does not offer")
    );
    // a save against a prompt id this run never asked is refused before any rule is kept
    let stale = post(
        &s,
        "/api/runs/answer",
        json!({ "id": id, "promptId": "p9", "answer": { "kind": "allow", "remember": { "rule": "Bash(git status:*)", "scope": "repo" } } }),
    )
    .await;
    assert_eq!(stale.0, 404);
    assert_eq!(run_of(&s, &id).await["prompt"]["id"], "p1");
    assert_eq!(rules_of(&s).await, json!([]));

    assert_eq!(remember("Bash(git status:*)", "repo").await.0, 200);
    let file = format!("{}/remembered.json", s.state.config_dir);
    let saved = json_of(&std::fs::read_to_string(&file).unwrap());
    // the repo's folder as the server scanned it (main.rs hands the server
    // its root's real path; this scratch server took the temp dir's own)
    let proj = {
        let result = s.state.result.read().await;
        let repo = result.repos.iter().find(|r| r.id == "app").unwrap();
        repo.path.clone()
    };
    let kept = saved["rules"].as_array().unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["rule"], "Bash(git status:*)");
    assert_eq!(kept[0]["scope"], json!({ "kind": "repo", "path": proj }));
    assert_eq!(kept[0]["from"], "git status --short");

    // a terminal session's hook asks after the same rules for its own call;
    // this one was kept with no answer key, as any shell could have kept it
    // through the loopback, so it answers runs only
    assert!(kept[0].get("keyed").is_none());
    let checked = post(
        &s,
        "/api/remembered/check",
        json!({ "tool": "Bash", "input": { "command": "git status -s" }, "cwd": proj }),
    )
    .await;
    assert_eq!(checked.0, 200);
    assert_eq!(json_of(&checked.1), json!({ "rule": null }));
    let no_input = post(
        &s,
        "/api/remembered/check",
        json!({ "tool": "Bash", "cwd": proj }),
    )
    .await;
    assert_eq!(no_input.0, 400);

    // the second prompt matches and is let through; the chain waits
    until("the chain's prompt", || async {
        run_of(&s, &id).await["prompt"]["id"] == "p2"
    })
    .await;
    assert_eq!(
        serde_json::to_value(&*answers.lock().unwrap()).unwrap(),
        json!([
            { "kind": "allow", "remember": { "rule": "Bash(git status:*)", "scope": "repo" } },
            { "kind": "allow" }
        ])
    );
    let now = run_of(&s, &id).await;
    let notes: Vec<&str> = now["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|st| st["kind"] == "note")
        .filter_map(|st| st["text"].as_str())
        .collect();
    assert_eq!(
        notes,
        [
            "allowed, and remembered Bash(git status:*): git status --short",
            "allowed by a remembered rule (Bash(git status:*)): git status"
        ]
    );
    assert_eq!(now["prompt"]["kind"], "permission");
    assert_eq!(now["prompt"]["command"], "git status && rm x");

    // a bare Bash answers the chain; the question after it still waits
    let bare = post(
        &s,
        "/api/runs/answer",
        json!({ "id": id, "promptId": "p2", "answer": { "kind": "allow", "remember": { "rule": "Bash", "scope": "repo" } } }),
    )
    .await;
    assert_eq!(bare.0, 200, "{}", bare.1);
    until("the question", || async {
        run_of(&s, &id).await["prompt"]["kind"] == "question"
    })
    .await;

    let list = rules_of(&s).await;
    assert_eq!(names(&list), ["Bash(git status:*)", "Bash"]);
    let second = list[1]["id"].clone();
    let forgot = post(&s, "/api/remembered/forget", json!({ "id": second })).await;
    assert_eq!(forgot.0, 200);
    assert_eq!(names(&json_of(&forgot.1)["rules"]), ["Bash(git status:*)"]);
    let again = post(&s, "/api/remembered/forget", json!({ "id": second })).await;
    assert_eq!(again.0, 404);
    let after = json_of(&std::fs::read_to_string(&file).unwrap());
    assert_eq!(names(&after["rules"]), ["Bash(git status:*)"]);

    // an answer must fit the prompt it answers: approve is for a plan alone
    let question = run_of(&s, &id).await["prompt"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let approve_q = post(
        &s,
        "/api/runs/answer",
        json!({ "id": id, "promptId": question, "answer": { "kind": "approve", "auto": false } }),
    )
    .await;
    assert_eq!(approve_q.0, 400);
    assert_eq!(json_of(&approve_q.1)["error"], "only a plan is approved");
    assert_eq!(run_of(&s, &id).await["prompt"]["id"], question.as_str());
    let answered = post(
        &s,
        "/api/runs/answer",
        json!({ "id": id, "promptId": question, "answer": { "kind": "answers", "answers": { "Which?": "a" } } }),
    )
    .await;
    assert_eq!(answered.0, 200);
    until("the plan", || async {
        run_of(&s, &id).await["prompt"]["kind"] == "proposal"
    })
    .await;
    let plan = run_of(&s, &id).await["prompt"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    // a plan takes approve or deny: allow-all, answers, or an allow that
    // would keep a rule are refused, and nothing is kept
    for answer in [
        json!({ "kind": "allow-all" }),
        json!({ "kind": "answers", "answers": { "x": "y" } }),
        json!({ "kind": "allow" }),
        json!({ "kind": "allow", "remember": { "rule": "Bash", "scope": "repo" } }),
    ] {
        let refused = post(
            &s,
            "/api/runs/answer",
            json!({ "id": id, "promptId": plan, "answer": answer }),
        )
        .await;
        assert_eq!(refused.0, 400, "{}", refused.1);
    }
    assert_eq!(run_of(&s, &id).await["prompt"]["id"], plan.as_str());
    assert_eq!(names(&rules_of(&s).await), ["Bash(git status:*)"]);
    let approved = post(
        &s,
        "/api/runs/answer",
        json!({ "id": id, "promptId": plan, "answer": { "kind": "approve", "auto": true } }),
    )
    .await;
    assert_eq!(approved.0, 200);
    // auto was never offered here, so the approval asks before commands
    until("the plan's answer", || async {
        answers.lock().unwrap().len() == 5
    })
    .await;
    assert_eq!(
        serde_json::to_value(answers.lock().unwrap().last().unwrap()).unwrap(),
        json!({ "kind": "approve", "auto": false })
    );
    stop_all(&s).await;
}
