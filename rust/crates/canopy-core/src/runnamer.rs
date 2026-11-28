//! The model's half of a run's name (FR-073, `src/core/runnamer.ts`): one
//! question to the user's own `claude`, on its smallest model, with no
//! tools, hooks, MCP servers or session kept, from a folder that holds no
//! CLAUDE.md. It goes through the installed binary and the user's login, as
//! every run does, never an API key. `runname.rs` is the pure half.

use crate::exec::{ExecOptions, ExecResult};
use crate::runname::{NAME_SYSTEM, name_from_model, name_prompt};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

/// how long the namer gets, in ms; a run keeps the name cut from its words
/// past it
pub const NAME_TIMEOUT: u64 = 30_000;
/// the alias of Claude's smallest model
pub const NAME_MODEL: &str = "haiku";
/// namers at once, and how many more may wait their turn; a start past
/// both keeps its words' name
pub const NAMERS_AT_ONCE: usize = 2;
pub const NAMERS_WAITING: usize = 8;

/// `nameArgs`: the `claude` argv after the binary. `--tools ""` leaves it
/// nothing to do the task with.
pub fn name_args(prompt: &str) -> Vec<String> {
    [
        "-p",
        prompt,
        "--model",
        NAME_MODEL,
        "--system-prompt",
        NAME_SYSTEM,
        "--tools",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--output-format",
        "text",
        "--settings",
        r#"{"disableAllHooks":true}"#,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// A command's run, as exec runs it; an Err is a throw.
pub type RunFn = Arc<
    dyn Fn(
            Vec<String>,
            ExecOptions,
        ) -> Pin<Box<dyn Future<Output = Result<ExecResult, String>> + Send>>
        + Send
        + Sync,
>;
/// `Bun.which`.
pub type WhichFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// `NamerOpts`: `run` and `which` stand in for exec and `Bun.which` in
/// tests; absent, the real ones.
#[derive(Default, Clone)]
pub struct NamerOpts {
    pub run: Option<RunFn>,
    pub which: Option<WhichFn>,
    pub timeout_ms: Option<u64>,
}

/// `modelName`: a name for a run's first message from the user's `claude`,
/// or None when it is not installed, fails, runs out of time or answers
/// with no name.
pub async fn model_name(text: &str, o: &NamerOpts) -> Option<String> {
    if crate::pathx::js_trim(text).is_empty() {
        return None;
    }
    let binary = crate::harness::harness("claude").map_or("claude", |h| h.binary);
    let bin = match &o.which {
        Some(w) => w(binary),
        None => crate::exec::which(binary),
    }?;
    let mut argv = vec![bin];
    argv.extend(name_args(&name_prompt(text)));
    let tmp = std::env::temp_dir()
        .to_string_lossy()
        .trim_end_matches('/')
        .to_string();
    let opts = ExecOptions {
        cwd: Some(if tmp.is_empty() { "/".into() } else { tmp }),
        timeout_ms: Some(o.timeout_ms.unwrap_or(NAME_TIMEOUT)),
        ..Default::default()
    };
    let r = match &o.run {
        Some(run) => run(argv, opts).await,
        None => Ok(crate::exec::exec(&argv, &opts).await),
    };
    match r {
        Ok(r) if r.code == 0 => name_from_model(&r.stdout),
        _ => None,
    }
}

struct Queue {
    going: usize,
    waiting: VecDeque<oneshot::Sender<()>>,
}

/// `makeNamer`: `modelName` behind a short queue, so a burst of starts
/// spawns `NAMERS_AT_ONCE` namers and not one each.
pub struct Namer {
    opts: NamerOpts,
    queue: Arc<Mutex<Queue>>,
}

/// A namer's place, handed to the next one waiting when it goes.
struct Place(Arc<Mutex<Queue>>);

impl Drop for Place {
    fn drop(&mut self) {
        let Ok(mut q) = self.0.lock() else { return };
        // woken holding the place of the namer that finished; a waiter that
        // went away meanwhile passes it on
        while let Some(next) = q.waiting.pop_front() {
            if next.send(()).is_ok() {
                return;
            }
        }
        q.going = q.going.saturating_sub(1);
    }
}

impl Namer {
    pub fn new(o: NamerOpts) -> Namer {
        Namer {
            opts: o,
            queue: Arc::new(Mutex::new(Queue {
                going: 0,
                waiting: VecDeque::new(),
            })),
        }
    }

    /// A name for a run's first message, or None: past the queue at once.
    pub async fn name(&self, text: String) -> Option<String> {
        let wait = {
            let mut q = self.queue.lock().ok()?;
            if q.going >= NAMERS_AT_ONCE {
                if q.waiting.len() >= NAMERS_WAITING {
                    return None;
                }
                let (tx, rx) = oneshot::channel();
                q.waiting.push_back(tx);
                Some(rx)
            } else {
                q.going += 1;
                None
            }
        };
        if let Some(rx) = wait {
            rx.await.ok()?;
        }
        let _place = Place(self.queue.clone());
        model_name(&text, &self.opts).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(stdout: &str) -> ExecResult {
        ExecResult {
            code: 0,
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }

    fn which() -> Option<WhichFn> {
        Some(Arc::new(|_: &str| Some("/bin/claude".to_string())))
    }

    fn run_with<F, Fut>(f: F) -> Option<RunFn>
    where
        F: Fn(Vec<String>, ExecOptions) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<ExecResult, String>> + Send + 'static,
    {
        Some(Arc::new(move |a, o| Box::pin(f(a, o))))
    }

    #[test]
    fn the_namers_line_names_the_small_model_and_leaves_it_no_tools_hooks_or_session() {
        let argv = name_args("the prompt");
        assert_eq!(&argv[..2], ["-p", "the prompt"]);
        let at = |f: &str| argv[argv.iter().position(|a| a == f).unwrap() + 1].clone();
        assert_eq!(at("--model"), NAME_MODEL);
        assert_eq!(at("--tools"), "");
        assert!(argv.contains(&"--strict-mcp-config".to_string()));
        assert!(argv.contains(&"--no-session-persistence".to_string()));
        let settings: serde_json::Value = serde_json::from_str(&at("--settings")).unwrap();
        assert_eq!(settings, serde_json::json!({"disableAllHooks": true}));
    }

    #[tokio::test]
    async fn the_models_answer_becomes_the_name_asked_away_from_any_repo() {
        let seen = Arc::new(Mutex::new(vec![]));
        let s = seen.clone();
        let o = NamerOpts {
            which: which(),
            run: run_with(move |argv, opts: ExecOptions| {
                s.lock().unwrap().push((argv, opts.cwd.clone()));
                async { Ok(ok("Fix phone top bar.\n")) }
            }),
            ..Default::default()
        };
        assert_eq!(
            model_name("Please fix the top bar on a phone", &o)
                .await
                .as_deref(),
            Some("fix phone top bar")
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].0[0], "/bin/claude");
        assert!(seen[0].0[2].contains("Task:\nPlease fix the top bar on a phone"));
        assert!(seen[0].1.is_some());
    }

    #[tokio::test]
    async fn no_claude_no_words_a_failure_or_a_throw_all_give_no_name() {
        let ran = Arc::new(Mutex::new(0));
        let r = ran.clone();
        let counting = run_with(move |_, _| {
            *r.lock().unwrap() += 1;
            async { Ok(ok("a name")) }
        });
        let none: Option<WhichFn> = Some(Arc::new(|_: &str| None));
        let o = |which: Option<WhichFn>, run: Option<RunFn>| NamerOpts {
            which,
            run,
            ..Default::default()
        };
        assert_eq!(model_name("words", &o(none, counting.clone())).await, None);
        assert_eq!(model_name("   ", &o(which(), counting)).await, None);
        assert_eq!(*ran.lock().unwrap(), 0);
        let failed = run_with(|_, _| async {
            Ok(ExecResult {
                code: 1,
                stdout: "a name".into(),
                stderr: String::new(),
            })
        });
        assert_eq!(model_name("words", &o(which(), failed)).await, None);
        let threw = run_with(|_, _| async { Err("spawn failed".to_string()) });
        assert_eq!(model_name("words", &o(which(), threw)).await, None);
        let prose = run_with(|_, _| async {
            Ok(ok(
                "This is a whole sentence about what the task might be, not a name",
            ))
        });
        assert_eq!(model_name("words", &o(which(), prose)).await, None);
    }

    #[tokio::test]
    async fn a_burst_runs_a_few_namers_at_once_queues_some_and_gives_the_rest_no_name() {
        let going = Arc::new(Mutex::new((0usize, 0usize)));
        let release: Arc<Mutex<VecDeque<oneshot::Sender<()>>>> =
            Arc::new(Mutex::new(VecDeque::new()));
        let (g, rel) = (going.clone(), release.clone());
        let namer = Arc::new(Namer::new(NamerOpts {
            which: which(),
            run: run_with(move |_, _| {
                let (g, rel) = (g.clone(), rel.clone());
                async move {
                    {
                        let mut c = g.lock().unwrap();
                        c.0 += 1;
                        c.1 = c.1.max(c.0);
                    }
                    let (tx, rx) = oneshot::channel();
                    rel.lock().unwrap().push_back(tx);
                    let _ = rx.await;
                    g.lock().unwrap().0 -= 1;
                    Ok(ok("a name"))
                }
            }),
            ..Default::default()
        }));
        let total = NAMERS_AT_ONCE + NAMERS_WAITING + 3;
        let all: Vec<_> = (0..total)
            .map(|i| {
                let n = namer.clone();
                tokio::spawn(async move { n.name(format!("task {i}")).await })
            })
            .collect();
        tokio::task::yield_now().await;
        let mut handles = all.into_iter();
        let first: Vec<_> = handles
            .by_ref()
            .take(NAMERS_AT_ONCE + NAMERS_WAITING)
            .collect();
        // the ones past the queue answer at once
        let mut late = vec![];
        for h in handles {
            late.push(h.await.unwrap());
        }
        assert_eq!(late, vec![None, None, None]);
        loop {
            let next = release.lock().unwrap().pop_front();
            let busy = going.lock().unwrap().0 > 0;
            match next {
                Some(tx) => {
                    let _ = tx.send(());
                }
                None if !busy && first.iter().all(|h| h.is_finished()) => break,
                None => {}
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        for h in first {
            assert_eq!(h.await.unwrap().as_deref(), Some("a name"));
        }
        assert_eq!(going.lock().unwrap().1, NAMERS_AT_ONCE);
    }
}
