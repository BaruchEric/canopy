//! Where the tests find the stand-in harnesses (`src/core/testdata/`) and
//! the bun that runs them: on this process's PATH (the mini's host has bun
//! under mise), else /usr/local/bin, /usr/bin or /bin. A child the tests
//! start gets a clean env with that PATH and HOME, never the shell's
//! CANOPY_* names.

use crate::runtypes::Env;

/// The absolute path of a file under src/core/testdata.
pub fn testdata(name: &str) -> String {
    format!(
        "{}/../../../src/core/testdata/{name}",
        env!("CARGO_MANIFEST_DIR")
    )
}

/// `fake-claude.ts`.
pub fn fake_claude() -> String {
    testdata("fake-claude.ts")
}

/// bun, by absolute path.
pub fn bun() -> String {
    if let Some(p) = crate::exec::which("bun") {
        return p;
    }
    for d in ["/usr/local/bin", "/usr/bin", "/bin"] {
        let p = format!("{d}/bun");
        if std::path::Path::new(&p).exists() {
            return p;
        }
    }
    "bun".into()
}

/// bun's own executable, past a version manager's shim (mise's needs the
/// real HOME), so a stand-in can run under a scratch HOME.
pub fn bun_binary() -> String {
    static REAL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    REAL.get_or_init(|| {
        let mut cmd = std::process::Command::new(bun());
        cmd.args(["-e", "process.stdout.write(process.execPath)"])
            .env_clear();
        for (k, v) in clean_env() {
            cmd.env(k, v);
        }
        cmd.output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(bun)
    })
    .clone()
}

/// The env a test's child starts from.
pub fn clean_env() -> Env {
    vec![
        ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
        ("HOME".into(), std::env::var("HOME").unwrap_or_default()),
    ]
}

/// A driver's `drained` for its tests: each call sleeps a moment, then
/// notes how many lines the run's wire had heard from the harness by then
/// (`outs`, which the test's wire tap counts through `tap`). A read loop
/// that waits on each call before it taps the next line leaves 1, 2, 3
/// and so on in `seen`, one for each line.
#[derive(Clone, Default)]
pub struct DrainProbe {
    outs: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    seen: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
}

impl DrainProbe {
    pub fn drained(&self) -> crate::driver::DrainFn {
        let me = self.clone();
        std::sync::Arc::new(move || -> crate::driver::BoxFut<()> {
            let me = me.clone();
            Box::pin(async move {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                let n = me.outs.load(std::sync::atomic::Ordering::SeqCst);
                me.seen.lock().unwrap().push(n);
            })
        })
    }

    /// The wire tap's half: counts a line that came from the harness.
    pub fn tap(&self, dir: crate::runtypes::WireDir) {
        if dir == crate::runtypes::WireDir::Out {
            self.outs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Once the last line's wait is over (up to five seconds), that every
    /// line had its own wait before the next was tapped.
    pub async fn waited_after_each_line(&self) {
        let outs = || self.outs.load(std::sync::atomic::Ordering::SeqCst);
        for _ in 0..500 {
            if self.seen.lock().unwrap().len() >= outs() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let seen = self.seen.lock().unwrap().clone();
        assert!(outs() > 0, "the harness said nothing");
        assert_eq!(seen, (1..=outs()).collect::<Vec<_>>());
    }
}
