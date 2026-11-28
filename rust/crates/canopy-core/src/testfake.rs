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

/// The env a test's child starts from.
pub fn clean_env() -> Env {
    vec![
        ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
        ("HOME".into(), std::env::var("HOME").unwrap_or_default()),
    ]
}
