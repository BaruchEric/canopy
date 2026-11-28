//! The places in a project whose files run code (`src/core/explain.ts`),
//! as the review rules read them: `guardedWhy` and its two lists. The
//! command reader that explains a shell line is not ported.

/// `GUARDED_DIRS`: folders whose files run code or set what runs.
pub const GUARDED_DIRS: &[&str] = &[
    ".git",
    ".canopy",
    ".claude",
    ".codex",
    ".vscode",
    ".husky",
    ".githooks",
    ".devcontainer",
    ".idea",
];

/// `GUARDED_FILES`: files that do the same, package scripts and the
/// settings that name a program.
pub const GUARDED_FILES: &[&str] = &[
    "package.json",
    ".npmrc",
    ".yarnrc",
    ".yarnrc.yml",
    "bunfig.toml",
    ".envrc",
    ".gitmodules",
];

/// `toLowerCase()` as JavaScript lowers, for the names these lists hold:
/// Rust's `to_lowercase` agrees but for a final sigma, which no name here
/// ends in.
fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// `guardedWhy()`: why a path inside a project (relative to it) is in a
/// place code runs from, in words, or None. Case is folded.
pub fn guarded_why(rel: &str) -> Option<String> {
    for x in rel.split('/') {
        let low = lower(x);
        if GUARDED_DIRS.contains(&low.as_str()) {
            return Some(format!("under {low}/, whose files run code"));
        }
        if GUARDED_FILES.contains(&low.as_str()) {
            return Some(format!("{low}, which names programs that run"));
        }
    }
    None
}
