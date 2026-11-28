//! Local run transcripts (`src/core/runlog.ts`):
//! `<runs>/<id>/{wire.jsonl,wire.jsonl.gz,run.json}` and an atomic
//! `index.json`. STUB: the interface the runner calls; the runlog port
//! replaces this file and keeps these names.

use crate::runtypes::{KeptRunHead, Run, WireDir};
use std::sync::Arc;

pub const WIRE: &str = "wire.jsonl";
pub const WIRE_GZ: &str = "wire.jsonl.gz";
pub const RUN_FILE: &str = "run.json";
pub const INDEX: &str = "index.json";

/// `RUN_ID`: `^[A-Za-z0-9_-]{1,64}$`.
pub fn is_run_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `runsDir()`: `<config dir>/runs`.
pub fn runs_dir() -> String {
    crate::pathx::join(&crate::store::config_dir(), "runs")
}

/// What a transcript says when it stops (`onError`).
pub type OnError = Arc<dyn Fn(String) + Send + Sync>;

/// `RunLogger`: opens each run's transcript.
pub trait RunLogger: Send + Sync {
    /// `open(run, argv, env, onError)`: the run's log, or None when it could
    /// not be opened (`on_error` has said why).
    fn open(
        &self,
        run: &Run,
        argv: &[String],
        env: &[(String, String)],
        on_error: OnError,
    ) -> Option<Arc<RunLog>>;
}

/// `RunLog`: one run's transcript.
pub struct RunLog {}

impl RunLog {
    /// `wire(dir, line)`: a raw line, redacted, onto the wire file.
    pub fn wire(&self, _dir: WireDir, _line: &str) {}

    /// `settle(run)`: the end line, run.json, the index and the gzip, once.
    /// Blocking: an async caller runs it under `spawn_blocking`.
    pub fn settle(&self, _run: &Run) {}
}

/// `headOf(run)`.
pub fn head_of(_run: &Run) -> Result<KeptRunHead, String> {
    Err("stub".into())
}
