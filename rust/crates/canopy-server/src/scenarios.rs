//! The holdout scenarios' server half, as the landing queue uses it
//! (`src/server/scenarios.ts`): where a repo's set lives, its settings in
//! the main checkout, the copy a pass hands each line as `SCENARIO_DIR`,
//! and the pass itself (`runScenarioSet`). The `/api/scenarios` routes
//! (the set's files, adding and removing one, a pass on demand) are not
//! ported, and answer 501 in the fallback.
//!
//! A judge scenario is judged by Jev through the AI gateway in the Bun
//! server. That client is not ported: canopy-server's judge (`ScenarioJudge`
//! in landing.rs) is none where no gateway key is set, as the Bun server's
//! is, and says `NotPorted` where one is, which stops the pass with that
//! reason rather than judging differently.

use canopy_core::evidence::read_evidence;
use canopy_core::fserr::bun_message;
use canopy_core::js::num;
use canopy_core::landing::tail;
use canopy_core::pathx::join;
use canopy_core::scenario::{
    MAX_TIMEOUT, SCENARIOS_FILE, ScenarioSet, ScenarioSettings, parse_scenario_set,
    parse_scenarios_file, score_of,
};
use canopy_core::verdict::{EvidenceFile, decide_scenario, scenario_state};
use canopy_core::worktree::repo_key;
use serde_json::{Map, Value, json};
use std::future::Future;
use std::pin::Pin;

/// what a judge reached after the set's budget is spent says
pub const OUT_OF_TIME: &str = "the set's time ran out";
/// `NO_JUDGE_KEY`
pub const NO_JUDGE_KEY: &str = "no gateway key";
/// `JUDGE_OFF`
pub const JUDGE_OFF: &str = "the judge is off in .canopy/scenarios.json";

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A shell line's end (`CheckOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    /// None for a line a signal ended
    pub exit: Option<i32>,
    pub output: String,
}

impl CheckOutcome {
    /// `output || "exited <n>"`, as a red gate's tail says it
    pub fn said(&self) -> String {
        if self.output.is_empty() {
            match self.exit {
                Some(n) => format!("exited {n}"),
                None => "exited on a signal".into(),
            }
        } else {
            self.output.clone()
        }
    }
}

/// `ScenarioRunner`: one scenario line in a worktree, with the set's copy
/// as `SCENARIO_DIR`, under a timeout. Err where the TypeScript's runner
/// throws.
pub trait ScenarioRunner: Send + Sync {
    fn run<'a>(
        &'a self,
        cwd: &'a str,
        line: &'a str,
        set_dir: &'a str,
        timeout_ms: u64,
    ) -> Fut<'a, Result<CheckOutcome, String>>;
}

/// Why a judge gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JudgeError {
    /// the judge was asked and failed: "the judge did not answer"
    Failed,
    /// this backend has a judge the port cannot call
    NotPorted,
}

/// `ScenarioJudge`: the judge's answers to the state it reads.
pub trait ScenarioJudge: Send + Sync {
    fn judge<'a>(&'a self, state: &'a str) -> Fut<'a, Result<Value, JudgeError>>;
}

/// `EvidenceReader`: a judge's files out of a worktree; `read_evidence`
/// unless a test says otherwise.
pub trait EvidenceReader: Send + Sync {
    fn read<'a>(
        &'a self,
        dir: &'a str,
        paths: &'a [String],
    ) -> Fut<'a, Result<Vec<EvidenceFile>, String>>;
}

/// `scenariosRoot()`
pub fn scenarios_root(config_dir: &str) -> String {
    join(config_dir, "scenarios")
}

/// `setDirOf()`: a repo's set folder under a root.
pub fn set_dir_of(root: &str, repo_path: &str) -> String {
    join(root, &repo_key(repo_path))
}

/// `readScenarioSet()`: every `*.md` in the set folder, parsed; a missing
/// folder is an empty set, and any other failure is Bun's words for it.
pub async fn read_scenario_set(root: &str, repo_path: &str) -> Result<ScenarioSet, String> {
    let dir = set_dir_of(root, repo_path);
    tokio::task::spawn_blocking(move || {
        let names: Vec<String> = match std::fs::read_dir(&dir) {
            Ok(rd) => rd
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ScenarioSet::default()),
            Err(e) => return Err(bun_message(&e, "scandir", &dir)),
        };
        let mut files = vec![];
        for n in names.into_iter().filter(|n| n.ends_with(".md")) {
            let path = join(&dir, &n);
            let bytes = std::fs::read(&path).map_err(|e| bun_message(&e, "open", &path))?;
            files.push((n, String::from_utf8_lossy(&bytes).into_owned()));
        }
        Ok(parse_scenario_set(&files))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Why the settings cannot be read: the words, and whether they are
/// serde's where the TypeScript gives JavaScriptCore's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsFault {
    pub error: String,
    pub not_json: bool,
}

/// `readScenarioSettings()`: `.canopy/scenarios.json` in the main
/// checkout, or the defaults; a file that is there but wrong is a fault.
pub async fn read_scenario_settings(main_path: &str) -> Result<ScenarioSettings, SettingsFault> {
    let file = join(main_path, SCENARIOS_FILE);
    match tokio::fs::read(&file).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ScenarioSettings::default()),
        Err(e) => Err(SettingsFault {
            error: bun_message(&e, "open", &file),
            not_json: false,
        }),
        Ok(b) => parse_scenarios_file(&String::from_utf8_lossy(&b)).map_err(|e| SettingsFault {
            error: e.error,
            not_json: e.not_json,
        }),
    }
}

/// `copySet()`: the set folder copied to a fresh temp dir.
async fn copy_set(dir: &str) -> Result<String, String> {
    let dir = dir.to_string();
    tokio::task::spawn_blocking(move || {
        let base = std::env::temp_dir();
        let copy = loop {
            use rand::Rng as _;
            let name: String = (0..6)
                .map(|_| {
                    let n = rand::rng().next_u32() % 36;
                    char::from_digit(n, 36).unwrap_or('x')
                })
                .collect();
            let p = base.join(format!("canopy-scenarios-{name}"));
            match std::fs::create_dir(&p) {
                Ok(()) => break p,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            }
        };
        fn cp(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
            for e in std::fs::read_dir(from)? {
                let e = e?;
                let t = e.file_type()?;
                let dest = to.join(e.file_name());
                if t.is_dir() {
                    std::fs::create_dir_all(&dest)?;
                    cp(&e.path(), &dest)?;
                } else if t.is_symlink() {
                    std::os::unix::fs::symlink(std::fs::read_link(e.path())?, &dest)?;
                } else {
                    std::fs::copy(e.path(), &dest)?;
                }
            }
            Ok(())
        }
        if let Err(e) = cp(std::path::Path::new(&dir), &copy) {
            let _ = std::fs::remove_dir_all(&copy);
            return Err(e.to_string());
        }
        Ok(copy.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// One pass's inputs (`ScenarioPass`).
pub struct ScenarioPass<'a> {
    /// the worktree the lines run in
    pub dir: &'a str,
    /// the set folder on disk, copied before the first line runs
    pub set_dir: &'a str,
    pub set: &'a ScenarioSet,
    pub settings: &'a ScenarioSettings,
    pub run: &'a dyn ScenarioRunner,
    pub judge: Option<&'a dyn ScenarioJudge>,
    pub evidence: Option<&'a dyn EvidenceReader>,
    pub skip_judge: bool,
    pub head: &'a str,
    pub now: f64,
    /// the clock the set's budget reads, in ms
    pub clock: &'a (dyn Fn() -> f64 + Send + Sync),
}

fn result(name: &str, kind: &str, ok: bool) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("name".into(), json!(name));
    m.insert("kind".into(), json!(kind));
    m.insert("ok".into(), json!(ok));
    m
}

/// `runScenarioSet()`: command scenarios, then judge scenarios, stopping
/// on a red command. A file in `errors` is a red result named by the file,
/// listed first, and nothing runs after it. The whole set runs under
/// `MAX_TIMEOUT` seconds. `on_done` hears each result with the next
/// scenario's name. Err where the TypeScript's pass throws (a runner that
/// throws, a copy that fails), or with `JudgeError::NotPorted`'s reason.
pub async fn run_scenario_set(
    p: ScenarioPass<'_>,
    on_done: &mut (dyn FnMut(&Value, Option<&str>) + Send),
) -> Result<Value, String> {
    let commands: Vec<_> = p
        .set
        .scenarios
        .iter()
        .filter(|s| s.kind == "command")
        .collect();
    let judges: Vec<_> = p
        .set
        .scenarios
        .iter()
        .filter(|s| s.kind == "judge")
        .collect();
    let skipped: Vec<String> = if p.skip_judge {
        judges.iter().map(|s| s.name.clone()).collect()
    } else {
        vec![]
    };
    let active: Vec<_> = if p.skip_judge { vec![] } else { judges.clone() };
    let mut results: Vec<Value> = p
        .set
        .errors
        .iter()
        .map(|(file, error)| {
            let mut r = result(file, "command", false);
            r.insert("tail".into(), json!(error));
            Value::Object(r)
        })
        .collect();
    let total = p.set.errors.len() + commands.len() + active.len();
    let mut passed = 0usize;
    let finish = |results: &[Value], passed: usize| -> Value {
        let mut m = Map::new();
        m.insert("head".into(), json!(p.head));
        m.insert("at".into(), num(p.now));
        m.insert("total".into(), json!(total));
        m.insert("passed".into(), json!(passed));
        m.insert("score".into(), num(score_of(results, total)));
        m.insert("results".into(), Value::Array(results.to_vec()));
        if !skipped.is_empty() {
            m.insert("skipped".into(), json!(skipped));
        }
        Value::Object(m)
    };
    if !results.is_empty() || total == 0 {
        return Ok(finish(&results, passed));
    }
    let deadline = (p.clock)() + MAX_TIMEOUT * 1000.0;
    let copy = copy_set(p.set_dir).await?;
    let out = async {
        for (i, s) in commands.iter().enumerate() {
            let left = deadline - (p.clock)();
            let r = if left <= 0.0 {
                let mut r = result(&s.name, "command", false);
                r.insert("tail".into(), json!(OUT_OF_TIME));
                r
            } else {
                let line = s.run.as_deref().unwrap_or(&p.settings.run);
                let ms = (p.settings.timeout * 1000.0).min(left);
                let o = p.run.run(p.dir, line, &copy, ms.max(0.0) as u64).await?;
                let mut r = result(&s.name, "command", o.exit == Some(0));
                r.insert("tail".into(), json!(tail(&o.said())));
                r
            };
            let ok = r["ok"] == json!(true);
            let r = Value::Object(r);
            results.push(r.clone());
            if ok {
                passed += 1;
            }
            let next = commands
                .get(i + 1)
                .map(|x| x.name.as_str())
                .or_else(|| active.first().map(|x| x.name.as_str()));
            on_done(&r, next);
            if !ok {
                break;
            }
        }
        if results.iter().any(|r| r["ok"] != json!(true)) {
            return Ok::<(), String>(());
        }
        for (i, s) in active.iter().enumerate() {
            let left = deadline - (p.clock)();
            let mut output: Option<String> = None;
            if let Some(line) = s.run.as_deref().filter(|_| left > 0.0) {
                let ms = (p.settings.timeout * 1000.0).min(left);
                let o = p.run.run(p.dir, line, &copy, ms.max(0.0) as u64).await?;
                output = Some(o.said());
            }
            let observed = output.as_ref().map(|o| tail(o));
            let why = if deadline <= (p.clock)() {
                Some(OUT_OF_TIME)
            } else if p.settings.judge == "off" {
                Some(JUDGE_OFF)
            } else if p.judge.is_none() {
                Some(NO_JUDGE_KEY)
            } else {
                None
            };
            let mut r = result(&s.name, "judge", false);
            match (why, p.judge) {
                (None, Some(judge)) => {
                    let files = match p.evidence {
                        Some(e) => e.read(p.dir, &s.evidence).await,
                        None => read_evidence(p.dir, &s.evidence).await,
                    };
                    let left = (deadline - (p.clock)()).max(0.0);
                    let answer = match files {
                        Err(_) => Err(JudgeError::Failed),
                        Ok(_) if (p.clock)() >= deadline => Err(JudgeError::Failed),
                        Ok(files) => {
                            let state = scenario_state(&s.body, output.as_deref(), &files);
                            match tokio::time::timeout(
                                std::time::Duration::from_millis(left as u64),
                                judge.judge(&state),
                            )
                            .await
                            {
                                Ok(a) => a,
                                Err(_) => Err(JudgeError::Failed),
                            }
                        }
                    };
                    let out_of_time = (p.clock)() >= deadline;
                    match answer {
                        Err(JudgeError::NotPorted) => {
                            return Err("the judge is not in the Rust port yet".into());
                        }
                        Ok(a) if !out_of_time => {
                            let j = decide_scenario(&a);
                            r.insert("ok".into(), json!(j.ok));
                            r.insert("p".into(), num(j.p));
                            if let Some(w) = j.reason {
                                r.insert("why".into(), json!(w));
                            }
                        }
                        _ => {
                            let words = if out_of_time {
                                OUT_OF_TIME
                            } else {
                                "the judge did not answer"
                            };
                            r.insert("unjudged".into(), json!(words));
                        }
                    }
                }
                (w, _) => {
                    r.insert("unjudged".into(), json!(w.unwrap_or(NO_JUDGE_KEY)));
                }
            }
            if let Some(t) = observed {
                r.insert("tail".into(), json!(t));
            }
            let ok = r["ok"] == json!(true);
            let r = Value::Object(r);
            results.push(r.clone());
            if ok {
                passed += 1;
            }
            on_done(&r, active.get(i + 1).map(|x| x.name.as_str()));
        }
        Ok(())
    }
    .await;
    let gone = copy.clone();
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(gone)).await;
    out?;
    Ok(finish(&results, passed))
}
