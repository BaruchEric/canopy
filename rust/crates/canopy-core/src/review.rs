//! The review rules (FR-013, `src/core/review.ts`): a repo's
//! `.canopy/review.json`, canopy's own list of sensitive paths, and the
//! sort that puts each file of a branch run's diff in a class and gives
//! the run its verdict. Read from the main checkout, never the branch, like
//! the gates, so a run cannot widen the rules it is judged by.
//!
//! Whether a JavaScript or TypeScript change is only comments or format is
//! decided as the TypeScript decides it, by Bun's own transpiler: the
//! changed file's two sides go to a `Transpile`, whose default runs `bun`
//! with macros off on all of one sort's files at once. A backend with no
//! `bun` on its PATH cannot sort such a change, and the sort fails with
//! the reason (the landing queue then says "its diff could not be
//! sorted"), rather than guessing a class.
//!
//! A rules file that is not JSON makes every run need approval with the
//! parser's words for why. Those words are JavaScriptCore's in the
//! TypeScript and serde's here, so `Rules::Error` carries `not_json` for a
//! caller that must answer as the Bun server does.

use crate::exec::{ExecOptions, GitTimeout, exec, git_with};
use crate::explain::guarded_why;
use crate::gates::LOCKFILES;
use crate::glob::Glob;
use crate::js::{keys, num, stringify};
use crate::pathx::{JS_S, js_trim, js_ws};
use crate::sprout::hand_off_flag;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::LazyLock;

/// `REVIEW_FILE`
pub const REVIEW_FILE: &str = ".canopy/review.json";
/// `AUTO_CLASSES`: the classes `autoLand` may name; logic never lands unseen.
pub const AUTO_CLASSES: &[&str] = &["docs", "comments", "format"];

/// `Rules`: a repo's rules as its main checkout holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rules {
    File {
        auto_land: Vec<String>,
        approve: Vec<String>,
    },
    None,
    /// a file that does not parse: every run then needs approval.
    /// `not_json` when the words are serde's, where Bun gives its own.
    Error {
        error: String,
        not_json: bool,
    },
}

/// Why the rules file cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RulesError {
    pub error: String,
    pub not_json: bool,
}

fn bad(error: String) -> RulesError {
    RulesError {
        error,
        not_json: false,
    }
}

/// `globFault()`: why a glob from the rules file cannot be used.
fn glob_fault(g: &str) -> Option<&'static str> {
    if js_trim(g).is_empty() {
        return Some("is empty");
    }
    if g.starts_with('/') {
        return Some("starts with /; globs are relative to the repo");
    }
    if g.split('/').any(|x| x == "..") {
        return Some("climbs out with ..");
    }
    let (mut square, mut curly) = (0i32, 0i32);
    for ch in g.chars() {
        match ch {
            '[' => square += 1,
            ']' => square -= 1,
            '{' => curly += 1,
            '}' => curly -= 1,
            _ => {}
        }
        if square < 0 || curly < 0 {
            return Some("closes a bracket it never opened");
        }
    }
    (square != 0 || curly != 0).then_some("leaves a bracket open")
}

/// `parseRules()`: `.canopy/review.json`'s text as `(autoLand, approve)`,
/// or why it cannot be. Unknown keys are refused.
pub fn parse_rules(text: &str) -> Result<(Vec<String>, Vec<String>), RulesError> {
    let raw: Value = match crate::jsjson::parse(text) {
        Ok(Some(v)) => v,
        Ok(None) | Err(_) => {
            let why = serde_json::from_str::<Value>(text)
                .err()
                .map_or_else(String::new, |e| e.to_string());
            return Err(RulesError {
                error: format!("{REVIEW_FILE} is not JSON: {why}"),
                not_json: true,
            });
        }
    };
    let Some(obj) = raw.as_object() else {
        return Err(bad(format!("{REVIEW_FILE} must be an object")));
    };
    let extra: Vec<&String> = keys(Some(&raw))
        .into_iter()
        .filter(|k| *k != "autoLand" && *k != "approve")
        .collect();
    if !extra.is_empty() {
        let names: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
        return Err(bad(format!(
            "{REVIEW_FILE}: unknown key {}; it takes autoLand and approve",
            names.join(", ")
        )));
    }
    let mut auto_land: Vec<String> = vec![];
    let auto = obj
        .get("autoLand")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(json!([]));
    let Some(auto) = auto.as_array() else {
        return Err(bad(format!("{REVIEW_FILE}: autoLand must be a list")));
    };
    for c in auto {
        if c.as_str() == Some("logic") {
            return Err(bad(format!(
                "{REVIEW_FILE}: logic cannot land on its own; autoLand takes docs, comments and format"
            )));
        }
        match c.as_str().filter(|s| AUTO_CLASSES.contains(s)) {
            Some(s) => {
                if !auto_land.iter().any(|x| x == s) {
                    auto_land.push(s.to_string());
                }
            }
            None => {
                return Err(bad(format!(
                    "{REVIEW_FILE}: autoLand has {}; it takes docs, comments and format",
                    stringify(c)
                )));
            }
        }
    }
    let mut approve: Vec<String> = vec![];
    let globs = obj
        .get("approve")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(json!([]));
    let Some(globs) = globs.as_array() else {
        return Err(bad(format!(
            "{REVIEW_FILE}: approve must be a list of globs"
        )));
    };
    for g in globs {
        let Some(g) = g.as_str() else {
            return Err(bad(format!(
                "{REVIEW_FILE}: approve has {}, which is not a glob",
                stringify(g)
            )));
        };
        if let Some(fault) = glob_fault(g) {
            return Err(bad(format!("{REVIEW_FILE}: the glob {g} {fault}")));
        }
        approve.push(js_trim(g).to_string());
    }
    Ok((auto_land, approve))
}

/// `readRules()`: the repo's rules as its main checkout holds them now.
pub async fn read_rules(main_path: &str) -> Rules {
    let file = crate::pathx::join(main_path, REVIEW_FILE);
    let Ok(bytes) = tokio::fs::read(&file).await else {
        return Rules::None;
    };
    match parse_rules(&String::from_utf8_lossy(&bytes)) {
        Ok((auto_land, approve)) => Rules::File { auto_land, approve },
        Err(e) => Rules::Error {
            error: e.error,
            not_json: e.not_json,
        },
    }
}

/// `foldsCase()`: whether git in this checkout folds case (a Mac's
/// default); the rules' globs then match case-folded.
pub async fn folds_case(main_path: &str) -> bool {
    let r = git_with(
        main_path,
        &["config", "--bool", "core.ignorecase"],
        GitTimeout::default(),
        &[],
    )
    .await;
    r.code == 0 && r.stdout.trim() == "true"
}

/// markdown and settings agents read as instructions, by file name
const AGENT_FILES: &[&str] = &[
    "claude.md",
    "agents.md",
    "gemini.md",
    "skill.md",
    "spec.md",
    "design.md",
    ".windsurfrules",
    ".clinerules",
    "copilot-instructions.md",
];
/// folders whose files agents read as instructions
const AGENT_DIRS: &[&str] = &[".cursor", ".agents", ".clinerules"];

fn agent_why(low: &[&str]) -> Option<&'static str> {
    let base = low.last().copied().unwrap_or("");
    if AGENT_FILES.contains(&base) {
        return Some("instructions agents read");
    }
    if low[..low.len().saturating_sub(1)]
        .iter()
        .any(|x| AGENT_DIRS.contains(x))
    {
        return Some("instructions agents read");
    }
    if low.first() == Some(&".github") && low.get(1) == Some(&"instructions") {
        return Some("instructions agents read");
    }
    None
}

/// `sensitiveWhy()`: why one path is sensitive, or None: canopy's own list
/// first, then the repo's `approve` globs.
pub fn sensitive_why(path: &str, approve: &[String], fold: bool) -> Option<String> {
    let lowered = path.to_lowercase();
    let low: Vec<&str> = lowered.split('/').collect();
    let base = path.rsplit('/').next().unwrap_or("");
    let own = agent_why(&low)
        .map(str::to_string)
        .or_else(|| guarded_why(path))
        .or_else(|| hand_off_flag(path).map(str::to_string))
        .or_else(|| LOCKFILES.contains(&base).then(|| "a lockfile".to_string()));
    if own.is_some() {
        return own;
    }
    let subject = if fold {
        lowered.clone()
    } else {
        path.to_string()
    };
    for g in approve {
        let pattern = if fold { g.to_lowercase() } else { g.clone() };
        if Glob::new(&pattern).matches(&subject) {
            return Some(format!("matches {g} in {REVIEW_FILE}"));
        }
    }
    None
}

/// `fileSensitive()`: why a file in a diff is sensitive, looking at both of
/// a rename's or a copy's paths.
pub fn file_sensitive(
    path: &str,
    from: Option<&str>,
    approve: &[String],
    fold: bool,
) -> Option<String> {
    let now = sensitive_why(path, approve, fold);
    let (None, Some(from)) = (&now, from) else {
        return now;
    };
    sensitive_why(from, approve, fold).map(|was| format!("moved from {from}: {was}"))
}

/* ---------- the sort ---------- */

/// `MAX_FILES`: past this many files a run's files are not read, only
/// their paths checked.
pub const MAX_FILES: usize = 300;
/// `MAX_BYTES`: a file bigger than this is logic without being read.
pub const MAX_BYTES: f64 = 512.0 * 1024.0;

/// `JS_LOADERS`: the extensions Bun's transpiler reads, and as what.
fn js_loader(ext: &str) -> Option<&'static str> {
    match ext {
        ".ts" | ".mts" | ".cts" => Some("ts"),
        ".tsx" => Some("tsx"),
        ".js" | ".mjs" | ".cjs" => Some("js"),
        ".jsx" => Some("jsx"),
        _ => None,
    }
}

/// prose, wherever it sits
const DOC_EXT: &[&str] = &[".md", ".markdown", ".rst", ".adoc"];
/// the names a `.txt` file outside a docs folder is prose under
const TXT_NAMES: &[&str] = &[
    "readme",
    "license",
    "licence",
    "changelog",
    "notice",
    "authors",
    "contributors",
    "copying",
];
/// extensions that sort as code even in a docs folder
const CODE_EXT: &[&str] = &[
    ".ts", ".mts", ".cts", ".tsx", ".js", ".mjs", ".cjs", ".jsx", ".sh", ".bash", ".zsh", ".fish",
    ".ps1", ".py", ".rb", ".pl", ".php", ".lua", ".go", ".rs", ".java", ".kt", ".swift", ".c",
    ".h", ".cc", ".cpp", ".cs", ".json", ".jsonc", ".json5", ".yml", ".yaml", ".toml", ".ini",
    ".cfg", ".conf", ".env", ".xml", ".html", ".htm", ".svg", ".mdx", ".vue", ".svelte", ".astro",
    ".css", ".scss", ".sass", ".less",
];

/// `DIRECTIVE`: a changed line holding any of these turns a check off or
/// changes what a build does, though the transpiler drops it as a comment.
/// JavaScript's `i` folds ASCII only and its `\b` and `\w` are ASCII, so
/// the words sit in `(?i-u:...)`; `\s` is JavaScript's (`JS_S`).
static DIRECTIVE: LazyLock<Regex> = LazyLock::new(|| {
    let s = JS_S;
    let alts = [
        r"(?i-u:@ts-(?:nocheck|check|ignore|expect-error))".to_string(),
        r"(?i-u:\b(?:eslint|oxlint)-(?:disable|enable))".to_string(),
        r"(?i-u:biome-ignore)".to_string(),
        r"(?i-u:deno-lint-ignore)".to_string(),
        r"(?i-u:prettier-ignore)".to_string(),
        format!(r"(?i-u:\bc8){s}+(?i-u:ignore)"),
        format!(r"(?i-u:istanbul){s}+(?i-u:ignore)"),
        r"(?i-u:@jsx(?:importsource|frag|runtime)?\b)".to_string(),
        r"(?i-u:@vite-ignore)".to_string(),
        format!(r"(?i-u:\bwebpack\w*){s}*:"),
        r"(?i-u:[@#]__pure__)".to_string(),
        r"(?i-u:__no_side_effects__)".to_string(),
        r"(?i-u:sourcemappingurl)".to_string(),
        format!(r"^{s}*///{s}*(?i-u:<reference)"),
        r#"["'`](?i-u:use (?:client|server))["'`]"#.to_string(),
        r"^#!".to_string(),
    ];
    Regex::new(&alts.join("|")).unwrap()
});

/// `MACRO`: an import attribute that makes Bun run the module while
/// transpiling.
static MACRO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r#"type["'`]?{JS_S}*:{JS_S}*["'`]macro["'`]"#)).unwrap());

fn ext_of(path: &str) -> String {
    let base = path.rsplit('/').next().unwrap_or("");
    match base.rfind('.') {
        Some(dot) if dot > 0 => base[dot..].to_lowercase(),
        _ => String::new(),
    }
}

/// `stemOf()`: the file name without its last extension, lowered.
fn stem_of(path: &str) -> String {
    let base = path.rsplit('/').next().unwrap_or("");
    let stem = match base.rfind('.') {
        Some(dot) => &base[..dot],
        None => base,
    };
    stem.to_lowercase()
}

fn in_docs(path: &str) -> bool {
    let low = path.to_lowercase();
    let parts: Vec<&str> = low.split('/').collect();
    parts[..parts.len().saturating_sub(1)].contains(&"docs")
}

/// `commentLine()`: blank, or a comment from its first character.
fn comment_line(line: &str) -> bool {
    let t = js_trim(line);
    t.is_empty() || t.starts_with("//") || t.starts_with("/*") || t.starts_with('*')
}

/// `RawEntry`: one entry of `git diff --raw`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawEntry {
    pub status: String,
    pub old_mode: String,
    pub new_mode: String,
    pub old_sha: String,
    pub new_sha: String,
    pub path: String,
    pub from: Option<String>,
}

/// `parseRaw()`: `git diff --raw -z --no-abbrev`'s output as entries.
pub fn parse_raw(out: &str) -> Vec<RawEntry> {
    let parts: Vec<&str> = out.split('\0').collect();
    let mut list = vec![];
    let mut i = 0;
    while i < parts.len() {
        let head = parts[i];
        if !head.starts_with(':') {
            i += 1;
            continue;
        }
        let f: Vec<&str> = head[1..].split(' ').collect();
        let at = |n: usize| f.get(n).copied().unwrap_or("").to_string();
        let letter: String = at(4).chars().take(1).collect();
        let part = |n: usize| parts.get(n).copied().unwrap_or("").to_string();
        let mut e = RawEntry {
            status: letter.clone(),
            old_mode: at(0),
            new_mode: at(1),
            old_sha: at(2),
            new_sha: at(3),
            ..RawEntry::default()
        };
        if letter == "R" || letter == "C" {
            e.from = Some(part(i + 1));
            e.path = part(i + 2);
            i += 3;
        } else {
            e.path = part(i + 1);
            i += 2;
        }
        list.push(e);
    }
    list
}

/// What `classify` reads for one file.
#[derive(Debug, Clone, Default)]
pub struct FileSides {
    pub old: Option<String>,
    pub new: Option<String>,
    pub changed: Vec<String>,
}

/// One file's class, with why when it is logic for a reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sorted {
    pub cls: &'static str,
    pub why: Option<String>,
}

fn logic(why: Option<String>) -> Sorted {
    Sorted { cls: "logic", why }
}

fn class(cls: &'static str) -> Sorted {
    Sorted { cls, why: None }
}

/// `classifyEntry()`: a file's class from its raw entry alone, or None
/// when its text has to be read.
pub fn classify_entry(e: &RawEntry) -> Option<Sorted> {
    let or = |x: &Option<String>| x.clone().unwrap_or_else(|| "?".into());
    match e.status.as_str() {
        "D" => return Some(logic(Some("deleted".into()))),
        "R" => return Some(logic(Some(format!("renamed from {}", or(&e.from))))),
        "C" => return Some(logic(Some(format!("copied from {}", or(&e.from))))),
        "A" | "M" => {}
        "T" => return Some(logic(Some("its type changed".into()))),
        s => return Some(logic(Some(format!("git status {s}")))),
    }
    if e.new_mode == "120000" {
        return Some(logic(Some("a symlink".into())));
    }
    if e.new_mode == "160000" {
        return Some(logic(Some("a submodule".into())));
    }
    if e.status == "M" && e.old_mode != e.new_mode {
        return Some(logic(Some(format!(
            "mode {} to {}",
            e.old_mode, e.new_mode
        ))));
    }
    if e.status == "A" && e.new_mode == "100755" {
        return Some(logic(Some("an executable file".into())));
    }
    None
}

/// The class a file gets before the transpiler, or the loader to ask it
/// with.
enum Pre {
    Done(Sorted),
    Transpile(&'static str),
}

fn classify_pre(path: &str, sides: &FileSides) -> Pre {
    let old = sides.old.as_deref().unwrap_or("");
    let new = sides.new.as_deref().unwrap_or("");
    if old.contains('\0') || new.contains('\0') {
        return Pre::Done(logic(Some("binary".into())));
    }
    let ext = ext_of(path);
    if DOC_EXT.contains(&ext.as_str()) {
        return Pre::Done(class("docs"));
    }
    if ext == ".txt" {
        return Pre::Done(
            if in_docs(path) || TXT_NAMES.contains(&stem_of(path).as_str()) {
                class("docs")
            } else {
                logic(Some(
                    "a .txt file outside docs, which a program may read".into(),
                ))
            },
        );
    }
    let Some(loader) = js_loader(&ext) else {
        return Pre::Done(
            if in_docs(path) && !ext.is_empty() && !CODE_EXT.contains(&ext.as_str()) {
                class("docs")
            } else {
                logic(None)
            },
        );
    };
    for line in &sides.changed {
        if let Some(m) = DIRECTIVE.find(line) {
            return Pre::Done(logic(Some(format!("a directive: {}", js_trim(m.as_str())))));
        }
    }
    if MACRO.is_match(old) || MACRO.is_match(new) {
        return Pre::Done(logic(Some("a macro import".into())));
    }
    Pre::Transpile(loader)
}

/// The rest of `classify()` once the transpiler said whether the two sides
/// come out the same (None: one does not parse).
fn classify_post(sides: &FileSides, same: Option<bool>) -> Sorted {
    match same {
        None => logic(Some("does not parse".into())),
        Some(false) => logic(None),
        Some(true) => {
            let squash = |s: &str| s.chars().filter(|c| !js_ws(*c)).collect::<String>();
            if squash(sides.old.as_deref().unwrap_or(""))
                == squash(sides.new.as_deref().unwrap_or(""))
            {
                class("format")
            } else if sides.changed.iter().all(|l| comment_line(l)) {
                class("comments")
            } else {
                logic(None)
            }
        }
    }
}

/// Boxed future, for the transpiler's one method.
pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Bun's transpiler, asked whether each file's two sides transpile alike:
/// Some(same) per file, None for a side that does not parse, Err when it
/// cannot be asked at all.
pub trait Transpile: Send + Sync {
    fn same<'a>(
        &'a self,
        items: &'a [(&'static str, String, String)],
    ) -> Pending<'a, Result<Vec<Option<bool>>, String>>;
}

/// The script `BunTranspile` hands `bun -e`: macros off, nothing trimmed,
/// one transpiler per loader, as core/review.ts makes them.
const TRANSPILE_JS: &str = r#"const items = JSON.parse(await Bun.stdin.text()); const ts = new Map(); const tr = (loader, code) => { let t = ts.get(loader); if (!t) { t = new Bun.Transpiler({ loader, macro: false, deadCodeElimination: false, trimUnusedImports: false }); ts.set(loader, t); } return t.transformSync(code); }; process.stdout.write(JSON.stringify(items.map((it) => { try { return tr(it.loader, it.old) === tr(it.loader, it.new) ? "same" : "differ"; } catch { return "error"; } })));"#;

/// Runs `bun` from PATH on a sort's files at once.
pub struct BunTranspile;

impl Transpile for BunTranspile {
    fn same<'a>(
        &'a self,
        items: &'a [(&'static str, String, String)],
    ) -> Pending<'a, Result<Vec<Option<bool>>, String>> {
        Box::pin(async move {
            if items.is_empty() {
                return Ok(vec![]);
            }
            let Some(bun) = crate::exec::which("bun") else {
                return Err("bun is not on this backend's PATH, so a script's change cannot be told from its comments".into());
            };
            let input: Vec<Value> = items
                .iter()
                .map(|(loader, old, new)| json!({ "loader": loader, "old": old, "new": new }))
                .collect();
            let r = exec(
                &[bun.as_str(), "-e", TRANSPILE_JS],
                &ExecOptions {
                    cwd: Some("/".into()),
                    timeout_ms: Some(60_000),
                    input: Some(Value::Array(input).to_string()),
                    ..Default::default()
                },
            )
            .await;
            if r.code != 0 {
                return Err(format!(
                    "bun's transpiler: {}",
                    crate::exec::first_line(&r.stderr)
                ));
            }
            let words: Vec<String> =
                serde_json::from_str(&r.stdout).map_err(|e| format!("bun's transpiler: {e}"))?;
            if words.len() != items.len() {
                return Err("bun's transpiler answered for the wrong number of files".into());
            }
            Ok(words
                .iter()
                .map(|w| match w.as_str() {
                    "same" => Some(true),
                    "differ" => Some(false),
                    _ => None,
                })
                .collect())
        })
    }
}

/// `classify()`: the class of one file whose text was read.
pub async fn classify(path: &str, sides: &FileSides, tr: &dyn Transpile) -> Result<Sorted, String> {
    match classify_pre(path, sides) {
        Pre::Done(s) => Ok(s),
        Pre::Transpile(loader) => {
            let items = [(
                loader,
                sides.old.clone().unwrap_or_default(),
                sides.new.clone().unwrap_or_default(),
            )];
            let same = tr.same(&items).await?;
            Ok(classify_post(sides, same.first().copied().flatten()))
        }
    }
}

/// `changedLines()`: the changed lines of a `-U0` diff, headers left out.
pub fn changed_lines(diff: &str) -> Vec<String> {
    let mut out = vec![];
    let mut in_hunk = false;
    for line in diff.split('\n') {
        if line.starts_with("@@") {
            in_hunk = true;
        } else if line.starts_with("diff --git ") {
            in_hunk = false;
        } else if in_hunk && (line.starts_with('+') || line.starts_with('-')) {
            out.push(line[1..].to_string());
        }
    }
    out
}

async fn git(dir: &str, args: &[&str], ms: u64) -> crate::exec::ExecResult {
    git_with(dir, args, GitTimeout::from(ms), &[]).await
}

/// `blob()`: a blob's size and text, the text left out past `MAX_BYTES`.
async fn blob(dir: &str, sha: &str) -> (f64, Option<String>) {
    if !sha.is_empty() && sha.bytes().all(|b| b == b'0') {
        return (0.0, None);
    }
    let size = crate::js::number_of(
        git(dir, &["cat-file", "-s", sha], 30_000)
            .await
            .stdout
            .trim(),
    );
    let size = if size.is_nan() { 0.0 } else { size };
    if size > MAX_BYTES {
        return (size, None);
    }
    let r = git(dir, &["cat-file", "blob", sha], 30_000).await;
    (size, (r.code == 0).then_some(r.stdout))
}

/// `sensitivePatchId()`: `git patch-id --verbatim` over the sensitive
/// files' diff, else SHA-256 over the diff with the hunk headers' line
/// numbers taken out.
pub async fn sensitive_patch_id(dir: &str, base: &str, head: &str, paths: &[String]) -> String {
    let mut args: Vec<&str> = vec![
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--binary",
        base,
        head,
        "--",
    ];
    args.extend(paths.iter().map(String::as_str));
    let d = git(dir, &args, 60_000).await;
    let p = exec(
        &["git", "-C", dir, "patch-id", "--verbatim"],
        &ExecOptions {
            input: Some(d.stdout.clone()),
            timeout_ms: Some(30_000),
            ..Default::default()
        },
    )
    .await;
    let id = if p.code == 0 {
        p.stdout
            .split(js_ws)
            .find(|w| !w.is_empty())
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };
    if !id.is_empty() {
        return id;
    }
    static HUNK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^@@ -[0-9]+(?:,[0-9]+)? \+[0-9]+(?:,[0-9]+)? @@").unwrap()
    });
    use sha2::Digest as _;
    let plain = HUNK.replace_all(&d.stdout, "@@");
    let hash = sha2::Sha256::digest(plain.as_bytes());
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

/// `sortBranch()`: a branch run's diff against its target, every file's
/// class and sensitivity, and the verdict, as the record's `review`.
/// `approve` when any file is sensitive or the rules are broken; `auto`
/// when the repo has a rules file and gates and every class is in
/// `autoLand`; else `land`.
pub async fn sort_branch(
    dir: &str,
    target: &str,
    rules: &Rules,
    has_gates: bool,
    fold: bool,
    now: f64,
    tr: &dyn Transpile,
) -> Result<Value, String> {
    let head = git(dir, &["rev-parse", "HEAD"], 30_000)
        .await
        .stdout
        .trim()
        .to_string();
    let mb = git(dir, &["merge-base", target, "HEAD"], 30_000).await;
    let base = match mb.stdout.trim() {
        "" => target.to_string(),
        b => b.to_string(),
    };
    let raw = git(
        dir,
        &[
            "diff",
            "--raw",
            "-z",
            "--no-abbrev",
            "--find-renames",
            "--no-ext-diff",
            "--no-textconv",
            &base,
            "HEAD",
        ],
        60_000,
    )
    .await;
    if raw.code != 0 {
        let last = raw
            .stderr
            .trim()
            .rsplit('\n')
            .next()
            .unwrap_or("")
            .to_string();
        return Err(format!("git diff: {last}"));
    }
    let entries = parse_raw(&raw.stdout);
    let approve: Vec<String> = match rules {
        Rules::File { approve, .. } => approve.clone(),
        _ => vec![],
    };
    let many = entries.len() > MAX_FILES;
    // each file's class, or the sides waiting on the transpiler
    let mut classes: Vec<Option<Sorted>> = vec![];
    let mut waiting: Vec<(usize, FileSides)> = vec![];
    let mut asks: Vec<(&'static str, String, String)> = vec![];
    for (i, e) in entries.iter().enumerate() {
        let early = if many {
            Some(logic(Some(format!("not read: over {MAX_FILES} files"))))
        } else {
            classify_entry(e)
        };
        if let Some(c) = early {
            classes.push(Some(c));
            continue;
        }
        let ((sa, ta), (sb, tb)) = tokio::join!(blob(dir, &e.old_sha), blob(dir, &e.new_sha));
        if sa > MAX_BYTES || sb > MAX_BYTES {
            classes.push(Some(logic(Some("over 512 KB".into()))));
            continue;
        }
        let changed = if js_loader(&ext_of(&e.path)).is_some() {
            changed_lines(
                &git(
                    dir,
                    &[
                        "diff",
                        "-U0",
                        "--no-ext-diff",
                        "--no-textconv",
                        &base,
                        "HEAD",
                        "--",
                        &e.path,
                    ],
                    30_000,
                )
                .await
                .stdout,
            )
        } else {
            vec![]
        };
        let sides = FileSides {
            old: ta,
            new: tb,
            changed,
        };
        match classify_pre(&e.path, &sides) {
            Pre::Done(c) => classes.push(Some(c)),
            Pre::Transpile(loader) => {
                asks.push((
                    loader,
                    sides.old.clone().unwrap_or_default(),
                    sides.new.clone().unwrap_or_default(),
                ));
                waiting.push((i, sides));
                classes.push(None);
            }
        }
    }
    if !asks.is_empty() {
        let answers = tr.same(&asks).await?;
        for ((i, sides), same) in waiting.iter().zip(answers) {
            classes[*i] = Some(classify_post(sides, same));
        }
    }
    let mut files: Vec<Value> = vec![];
    for (e, c) in entries.iter().zip(classes) {
        let c = c.unwrap_or_else(|| logic(None));
        let mut f = Map::new();
        f.insert("path".into(), json!(e.path));
        if let Some(from) = &e.from {
            f.insert("from".into(), json!(from));
        }
        f.insert("cls".into(), json!(c.cls));
        if let Some(w) = c.why {
            f.insert("why".into(), json!(w));
        }
        if let Some(s) = file_sensitive(&e.path, e.from.as_deref(), &approve, fold) {
            f.insert("sensitive".into(), json!(s));
        }
        files.push(Value::Object(f));
    }
    let touchy: Vec<&Value> = files
        .iter()
        .filter(|f| f.get("sensitive").is_some())
        .collect();
    let cls_of = |f: &Value| f["cls"].as_str().unwrap_or("").to_string();
    let (verdict, why): (&str, Option<String>) = match rules {
        Rules::Error { error, .. } => ("approve", Some(error.clone())),
        _ if !touchy.is_empty() => ("approve", None),
        _ if many => ("land", Some(format!("over {MAX_FILES} files, not read"))),
        _ if files.is_empty() => ("land", Some(format!("no change against {target}"))),
        Rules::None => ("land", Some("no review rules".into())),
        Rules::File { auto_land, .. } => {
            if files.iter().all(|f| auto_land.contains(&cls_of(f))) {
                if has_gates {
                    ("auto", None)
                } else {
                    ("land", Some("no gates to run".into()))
                }
            } else {
                ("land", None)
            }
        }
    };
    let mut review = Map::new();
    review.insert("verdict".into(), json!(verdict));
    if let Some(w) = why {
        review.insert("why".into(), json!(w));
    }
    let bound: Vec<&Value> = if !touchy.is_empty() {
        touchy
    } else if matches!(rules, Rules::Error { .. }) {
        files.iter().collect()
    } else {
        vec![]
    };
    let mut paths: Vec<String> = vec![];
    for f in &bound {
        if let Some(from) = f.get("from").and_then(Value::as_str)
            && !paths.iter().any(|p| p == from)
        {
            paths.push(from.to_string());
        }
        let p = f["path"].as_str().unwrap_or("").to_string();
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    let sensitive_id = if bound.is_empty() {
        None
    } else {
        Some(sensitive_patch_id(dir, &base, &head, &paths).await)
    };
    review.insert("files".into(), Value::Array(files));
    review.insert("base".into(), json!(base));
    review.insert("head".into(), json!(head));
    review.insert("at".into(), num(now));
    if let Some(id) = sensitive_id {
        review.insert("sensitiveId".into(), json!(id));
    }
    Ok(Value::Object(review))
}

#[cfg(test)]
mod tests;
