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
