//! A flow with a loadout (`equip`) on a real server: its record comes back
//! at a start as the Bun server brings it back (index.ts `adoptFlows`), each
//! step starts with the flow's own settings file, `mcp.json`, servers and
//! equip (`flowStepExtras`), a step that names no profile runs on the
//! loadout's model (`equipAgent`), and the files go when the flow is let go
//! (`dropFlowTools`). The TypeScript's own cases start such a flow from a
//! coordinator's card (coordrunner.test.ts), which this port does not have.

use super::*;

type Started = Arc<Mutex<Vec<(Arc<RunCtx>, String)>>>;

/// Holds each run open and keeps what it was started with.
struct Keeping {
    started: Started,
    ctx: Mutex<Option<Arc<RunCtx>>>,
}

impl RunDriver for Keeping {
    fn harness(&self) -> &'static str {
        "claude"
    }
    fn label(&self) -> &'static str {
        "test agent"
    }
    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }
    fn check(&self) -> Option<String> {
        None
    }
    fn start(&self, ctx: Arc<RunCtx>, message: String) {
        *self.ctx.lock().unwrap() = Some(ctx.clone());
        self.started.lock().unwrap().push((ctx, message));
    }
    fn say(&self, _text: String) {}
    fn stop(&self) {
        if let Some(c) = self.ctx.lock().unwrap().clone() {
            c.exited(DriveExit::default());
        }
    }
}

fn equip() -> Value {
    json!({ "loadout": "docs", "model": "haiku", "effort": "low", "skills": ["writer"], "mcp": ["notes"], "off": 0 })
}

#[tokio::test]
async fn a_flow_with_a_loadout_comes_back_and_its_step_starts_with_the_flows_files_and_the_loadouts_model()
 {
    let scratch = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let root = base.join("root").to_string_lossy().into_owned();
    let config = base.join("config").to_string_lossy().into_owned();
    let flows = format!("{config}/flows");
    let tools = format!("{config}/run-tools");
    std::fs::create_dir_all(&flows).unwrap();
    std::fs::create_dir_all(&tools).unwrap();
    let dir = format!("{root}/app");
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q"]).await;
    // a route on another harness, which a card's flow passes over
    std::fs::write(
        format!("{config}/config.json"),
        json!({ "agents": { "job": { "harness": "claude", "model": "opus", "effort": "high" } } })
            .to_string(),
    )
    .unwrap();
    let mut gated = rec("e0000001", &root, "app", "gated", None);
    gated["flow"]["equip"] = equip();
    gated["flow"]["who"] = json!("eric");
    std::fs::write(format!("{flows}/e0000001.json"), gated.to_string()).unwrap();
    // the files the flow's start wrote, which a restart's sweep leaves
    let settings = format!("{tools}/flow-e0000001.settings.json");
    let mcp = format!("{tools}/flow-e0000001.mcp.json");
    std::fs::write(&settings, "{}\n").unwrap();
    std::fs::write(&mcp, "{\"mcpServers\":{}}\n").unwrap();
    crate::runtools::sweep_mcp_configs(&tools);

    let s = serve_on(&root, &config, Play::Holds).await;
    let started: Started = Arc::default();
    let made = started.clone();
    *s.state.runs.driver.lock().unwrap() = Some(Arc::new(move |_h: &str| -> Arc<dyn RunDriver> {
        Arc::new(Keeping {
            started: made.clone(),
            ctx: Mutex::new(None),
        })
    }));

    // the record is taken back: the list answers, with the flow as it was
    assert!(!s.state.flows.leaves_records());
    let list = flow_list(&s).await;
    let back = find(&list, "e0000001").unwrap();
    assert_eq!(back["status"], "gated");
    assert_eq!(back["equip"], equip());

    let (status, went) = call(
        &s.addr,
        "POST",
        "/api/flows/resume",
        r#"{"id":"e0000001","choice":"continue"}"#,
    )
    .await;
    assert_eq!(status, 200, "{went}");
    until("the second step's run", async || {
        !started.lock().unwrap().is_empty()
    })
    .await;
    let (ctx, _) = started.lock().unwrap()[0].clone();
    assert_eq!(ctx.spec.settings.as_deref(), Some(settings.as_str()));
    assert_eq!(ctx.spec.mcp_config.as_deref(), Some(mcp.as_str()));
    assert_eq!(ctx.spec.servers, Some(vec!["notes".to_string()]));
    assert!(!ctx.spec.canopy);
    assert_eq!(ctx.agent["harness"], "claude");
    assert_eq!(ctx.agent["model"], "haiku");
    assert_eq!(ctx.agent["effort"], "low");
    let run = serde_json::to_value(ctx.run()).unwrap();
    assert_eq!(run["equip"], equip());
    assert_eq!(run["who"], "eric");

    // a stopped flow may be picked up, so its files stay; letting it go takes them
    let (status, stopped) = call(&s.addr, "POST", "/api/flows/stop", r#"{"id":"e0000001"}"#).await;
    assert_eq!(status, 200, "{stopped}");
    until("the flow to stop", async || {
        find(&flow_list(&s).await, "e0000001").is_some_and(|f| f["status"] == "stopped")
    })
    .await;
    assert!(std::path::Path::new(&settings).exists());
    let (status, _) = call(&s.addr, "DELETE", "/api/flows?id=e0000001", "").await;
    assert_eq!(status, 200);
    until("the flow's files to go", async || {
        !std::path::Path::new(&settings).exists() && !std::path::Path::new(&mcp).exists()
    })
    .await;
    s.state.flows.detach().await;
}

#[test]
fn a_steps_extras_are_the_flows_files_and_equip_and_a_profiled_steps_equip_reads_its_agent() {
    let flow = json!({ "id": "abc12345", "who": "eric", "equip": equip() });
    let flow = flow.as_object().unwrap();
    let agent = json!({ "harness": "claude", "model": "opus", "effort": "high" });
    let plain = flow_step_extras(
        "/t",
        flow,
        json!({ "name": "One" }).as_object().unwrap(),
        &agent,
    )
    .unwrap();
    assert_eq!(
        Value::Object(plain),
        json!({
            "who": "eric",
            "settings": "/t/flow-abc12345.settings.json",
            "equip": equip(),
            "mcpConfig": "/t/flow-abc12345.mcp.json",
            "servers": ["notes"],
        })
    );
    let profiled = flow_step_extras(
        "/t",
        flow,
        json!({ "name": "One", "profile": "deep" })
            .as_object()
            .unwrap(),
        &agent,
    )
    .unwrap();
    assert_eq!(profiled["equip"]["model"], "opus");
    assert_eq!(profiled["equip"]["effort"], "high");
    assert_eq!(profiled["equip"]["loadout"], "docs");

    // no servers: no mcp.json; no loadout: the starter alone, or nothing
    let mut bare = equip();
    bare["mcp"] = json!([]);
    let flow = json!({ "id": "abc12345", "equip": bare });
    let got = flow_step_extras("/t", flow.as_object().unwrap(), &Map::new(), &agent).unwrap();
    assert!(
        got.get("mcpConfig").is_none() && got.get("servers").is_none() && got.get("who").is_none()
    );
    let who = json!({ "id": "x", "who": "eric" });
    assert_eq!(
        flow_step_extras("/t", who.as_object().unwrap(), &Map::new(), &agent).map(Value::Object),
        Some(json!({ "who": "eric" }))
    );
    assert!(
        flow_step_extras(
            "/t",
            json!({ "id": "x" }).as_object().unwrap(),
            &Map::new(),
            &agent
        )
        .is_none()
    );
}

#[test]
fn a_loadouts_agent_keeps_a_claude_routes_flags_and_drops_another_harnesss() {
    let e = json!({ "loadout": "docs", "model": "haiku", "effort": "low", "provider": "local" });
    let claude = json!({ "harness": "claude", "model": "opus", "effort": "high", "extra": "--verbose", "provider": "work", "yolo": true });
    assert_eq!(
        equip_agent(&claude, &e),
        json!({ "harness": "claude", "model": "haiku", "effort": "low", "extra": "--verbose", "provider": "local", "yolo": true })
    );
    // a Claude route's own provider stays when the loadout names none
    let mut plain = e.clone();
    plain.as_object_mut().unwrap().remove("provider");
    assert_eq!(equip_agent(&claude, &plain)["provider"], "work");
    let codex = json!({ "harness": "codex", "model": "gpt-5", "effort": "medium", "extra": "-c x=1", "provider": "work" });
    assert_eq!(
        equip_agent(&codex, &plain),
        json!({ "harness": "claude", "model": "haiku", "effort": "low", "extra": "" })
    );
}

#[test]
fn a_cards_flow_is_one_a_live_coordinators_task_names() {
    let run = |action: &str, tasks: Value| -> canopy_core::runtypes::Run {
        let mut r: canopy_core::runtypes::Run = serde_json::from_value(json!({
            "id": "r1", "repoId": "app", "action": action, "verb": "v", "progress": "p", "expectsChange": false,
            "chat": false, "harness": "claude", "note": "", "status": "working", "startedAt": 0, "steps": [],
            "prompt": null,
        }))
        .unwrap();
        r.tasks = tasks.as_array().cloned();
        r
    };
    let named = json!([{ "id": "t1", "flow": "abc12345" }]);
    assert!(card_flow(&[run("coordinate", named.clone())], "abc12345"));
    assert!(!card_flow(&[run("coordinate", named.clone())], "other000"));
    // a task list on anything but a coordinator is not a card's
    assert!(!card_flow(&[run("ask", named)], "abc12345"));
    // no coordinator is live at a start, so no record is a card's then
    assert!(!card_flow(&[], "abc12345"));
}
