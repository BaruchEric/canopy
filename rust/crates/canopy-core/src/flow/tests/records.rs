//! The Rust engine against the TypeScript's records: each scenario the
//! TypeScript's `scripts/flow-records.ts` ran runs here on the same fake
//! runner, clock and flow id, and the record it leaves must be the one the
//! TypeScript left in `testdata/flows`, byte for byte, but for the two
//! `Date.now()` stamps (startedAt, endedAt), which are masked on both sides.
//! The script went with the TypeScript (2026-12-06), so nothing regenerates
//! those records.

use super::*;
use crate::flowstore::record_text;
use regex::Regex;

const NOW: i64 = 1_790_000_000_000;

fn testdata(file: &str) -> String {
    crate::pathx::join(
        env!("CARGO_MANIFEST_DIR"),
        &format!("testdata/flows/{file}"),
    )
}

fn masked(text: &str) -> String {
    let stamps = Regex::new(r#""(startedAt|endedAt)":\d+"#).unwrap();
    stamps.replace_all(text, r#""$1":0"#).into_owned()
}

#[derive(Default)]
struct Opts {
    check: Option<CheckResult>,
    evaluator: Option<Value>,
    judge: Option<Value>,
    branch_state: Option<&'static str>,
    status: bool,
}

fn engine(opts: Opts) -> S {
    let check = opts.check.map(|c| answer(move |_| c.clone()));
    setup_with(check, move |h| {
        h.now = Some(Box::new(|| NOW));
        if let Some(e) = opts.evaluator {
            h.evaluator = Some(evaluator_of(e));
        }
        if let Some(j) = opts.judge {
            h.judge = Some(evaluator_of(j));
        }
        if let Some(state) = opts.branch_state {
            h.branch_state = Some(Box::new(move |_| {
                Box::pin(async move { Ok(state.to_string()) })
            }));
        }
        if opts.status {
            h.status = Some(Box::new(|_| {
                Box::pin(async { Ok(Some(status(0, Some("o/main"), vec![]))) })
            }));
        }
    })
}

fn at(id: &str) -> StartOpts {
    StartOpts {
        id: Some(id.into()),
        ..StartOpts::default()
    }
}

fn wf_of(text: &str) -> Value {
    wf(text)
}

fn automatic() -> Value {
    let mut w = two();
    for s in w["steps"].as_array_mut().unwrap() {
        s["gate"] = json!("continue");
    }
    w
}

async fn scenario(id: &str) -> S {
    let fan_text = super::part3::FAN_TEXT;
    match id {
        "a0000001" => {
            let s = engine(Opts::default());
            s.start_opts(repo(), two(), "note", at(id));
            s.end("run1", "done", "first done");
            flush().await;
            s
        }
        "a0000002" => {
            let s = engine(Opts::default());
            s.start_opts(repo(), two(), "", at(id));
            s.session("run1", "s1");
            s
        }
        "a0000003" => {
            let s = engine(Opts {
                branch_state: Some("uncommitted"),
                ..Opts::default()
            });
            let branch = json!({ "name": "run/fix-b1", "target": "main", "base": "abc", "dir": "/cfg/worktrees/r-b1", "state": "working", "origin": "b1", "openPr": true });
            let equip = json!({ "loadout": "quick", "model": "haiku", "effort": "low", "skills": [], "mcp": ["s"], "off": 0 });
            let checked = "---\nname: checked\nverb: fix\nblurb: b\nexpects-change: true\n---\n\n## Triage\n\nLook first.\n\n## Fix\ncheck: bun test\nretries: 1\n\nFix it.\n";
            let opts = StartOpts {
                id: Some(id.into()),
                branch: Some(BranchStart {
                    branch: branch.as_object().unwrap().clone(),
                    ..BranchStart::default()
                }),
                equip: Some(equip),
                request: Some("a".repeat(32)),
                who: Some("eric".into()),
                priority: Some("low".into()),
                ..StartOpts::default()
            };
            s.start_opts(repo(), wf_of(checked), "an issue", opts);
            s.end("run1", "done", "triaged");
            flush().await;
            s.session("run2", "sess-fix");
            s.flows.stop(id).unwrap();
            flush().await;
            flush().await;
            s
        }
        "a0000004" => {
            let s = engine(Opts {
                check: Some(r(1, "2 fail")),
                ..Opts::default()
            });
            s.start_opts(repo(), wf_of(super::part2::CHECKED_RETRY), "", at(id));
            s.end("run1", "done", "built");
            flush().await;
            s
        }
        "a0000005" => {
            let partial = json!({ "outcome": { "choice": "partial", "probabilities": { "partial": 0.8, "done": 0.15 } }, "needsYou": { "probability": 0.05 }, "offScope": { "probability": 0.1 } });
            let s = engine(Opts {
                evaluator: Some(partial),
                ..Opts::default()
            });
            s.start_opts(
                repo(),
                wf_of("---\nblurb: b\n---\n\n## One\ngate: verdict\n\nx\n\n## Two\n\ny\n"),
                "",
                at(id),
            );
            s.end("run1", "done", "half of it");
            flush().await;
            s
        }
        "a0000006" => {
            let partly = json!({ "fit": { "choice": "partly", "probabilities": { "partly": 0.9 } }, "evidence": { "probability": 0.9 }, "rules": { "probability": 0 } });
            let s = engine(Opts {
                judge: Some(partly),
                ..Opts::default()
            });
            s.start_opts(repo(), wf_of("---\nblurb: b\n---\n\n## Build\n\nBuild.\n\n## Accept\ngate: judge\nretries: 1\nback: Build\n\nJudge.\n"), "", at(id));
            for (run, said) in [
                ("run1", "built"),
                ("run2", "no export"),
                ("run3", "built again"),
                ("run4", "still\nno export"),
            ] {
                s.end(run, "done", said);
                flush().await;
            }
            s
        }
        "a0000007" => {
            let s = engine(Opts::default());
            s.start_opts(repo(), super::part3::fan_asks(), "", at(id));
            s.end("run1", "done", "built");
            flush().await;
            s.end("run3", "limited", "");
            flush().await;
            s.end("run2", "done", "linted");
            flush().await;
            s
        }
        "a0000008" => {
            let s = engine(Opts::default());
            s.runner.st().stop_keeps = true;
            s.start_opts(repo(), wf_of(fan_text), "", at(id));
            s.end("run1", "done", "built");
            flush().await;
            s.flows.stop(id).unwrap();
            s
        }
        "a0000009" => {
            let s = engine(Opts::default());
            s.start_opts(repo(), wf_of("---\nblurb: b\nbudget: 1 run, 9h\n---\n\n## A\n\na\n\n## B\n\nb\n\n## C\n\nc\n"), "", at(id));
            s.end("run1", "done", "a");
            flush().await;
            s
        }
        "a000000a" => {
            let a = engine(Opts::default());
            let flow = a.flows.start(repo(), two(), "", dflt(), at(id)).unwrap();
            let mut old = two();
            for st in old["steps"].as_array_mut().unwrap() {
                let o = st.as_object_mut().unwrap();
                o.shift_remove("after");
                o.shift_remove("when");
                o.shift_remove("mode");
            }
            let rec = json!({ "v": 1, "flow": flow, "repoPath": "/tmp/r", "workflow": old, "before": "", "savedAt": 0 });
            let b = engine(Opts::default());
            b.flows.restore(vec![rec], &|_| Some(repo()), &same_agent);
            b
        }
        "a000000b" => {
            let s = engine(Opts::default());
            s.start_opts(seed(), wf_of("---\nblurb: b\n---\n\n## Build\n\nBuild.\n\n## Test\n\nTest.\n\n## Wrap\n\nWrap.\n"), "", at(id));
            s.end("run1", "done", "built");
            flush().await;
            s.end_err("run2", "failed", "", "API Error: 529 overloaded");
            flush().await;
            s
        }
        "a000000c" => {
            let s = engine(Opts {
                check: Some(away(STAGE_AWAY)),
                ..Opts::default()
            });
            s.start_opts(seed(), wf_of("---\nblurb: b\n---\n\n## Build\ncheck: bun test\nretries: 1\n\nBuild it.\n\n## Ship\n\nShip it.\n"), "", at(id));
            s.end("run1", "done", "built it");
            flush().await;
            s
        }
        "a000000d" => {
            let s = engine(Opts {
                status: true,
                ..Opts::default()
            });
            s.start_opts(repo(), automatic(), "", at(id));
            s.end("run1", "done", "first");
            flush().await;
            s.end("run2", "done", "second");
            flush().await;
            flush().await;
            s
        }
        "a000000e" => {
            let s = engine(Opts::default());
            s.runner.st().away = true;
            s.start_opts(seed(), two(), "", at(id));
            s
        }
        other => panic!("no scenario {other}"),
    }
}

#[tokio::test]
async fn every_scenario_leaves_the_record_the_typescript_engine_leaves() {
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(testdata("scenarios.json")).unwrap())
            .unwrap();
    for (id, name) in manifest.as_object().unwrap() {
        let s = scenario(id).await;
        let rec = s.last_record(id);
        let ours = masked(&record_text(&rec, "/work"));
        let theirs = masked(&std::fs::read_to_string(testdata(&format!("{id}.json"))).unwrap());
        assert_eq!(ours, theirs, "{id}: {name}");
    }
}
