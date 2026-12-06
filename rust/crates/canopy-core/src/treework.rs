//! Work in a tree (`src/core/treework.ts`), kept pure at its decision
//! boundary.  A process whose cwd is in a tree, or below one of those
//! processes, makes a tree busy when it is a named job or uses enough CPU.
//! The sampler is best effort; tests feed it isolated process tables instead
//! of inspecting the host's processes.

use crate::clips::js_slice;
use crate::exec::{ExecOptions, exec, which};
use crate::procs::{Proc, linux_procs, proc_cwd};
use indexmap::{IndexMap, IndexSet};
use regex::Regex;
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// The share of one core from which a process reads as busy.
pub const WORK_SHARE: f64 = 0.1;

/// The two process readings are this far apart by default, in milliseconds.
pub const WORK_WINDOW: i64 = 1_500;

const WORD_MAX: usize = 40;

/// The process-table platform used by the sampler. `None` in
/// [`WorkOptions`] selects the target platform; the explicit variants are the
/// deterministic equivalent of Bun's `platform` option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkPlatform {
    Linux,
    Darwin,
    Other,
}

impl WorkPlatform {
    fn target() -> Self {
        if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "macos") {
            Self::Darwin
        } else {
            Self::Other
        }
    }
}

/// A requested directory and the path the process table spells after
/// resolving symlinks (a Mac's `/tmp` is commonly `/private/tmp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkDir {
    pub requested: String,
    pub real: String,
}

impl WorkDir {
    pub fn new(requested: impl Into<String>, real: impl Into<String>) -> Self {
        Self {
            requested: requested.into(),
            real: real.into(),
        }
    }
}

/// The process with the largest CPU increment and the sum of all increments.
#[derive(Debug, Clone, PartialEq)]
pub struct Busiest {
    pub share: f64,
    pub top: Option<Proc>,
}

/// Options for [`trees_at_work`].  `own` defaults to this process's pid when
/// the sampler runs, just as the Bun implementation does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkOptions {
    pub window_ms: i64,
    pub share: f64,
    pub own: Option<u32>,
    /// Which host process implementation to use; `None` selects the target.
    pub platform: Option<WorkPlatform>,
}

impl Default for WorkOptions {
    fn default() -> Self {
        Self {
            window_ms: WORK_WINDOW,
            share: WORK_SHARE,
            own: None,
            platform: None,
        }
    }
}

/// Whether `cwd` is the folder or sits below it.
pub fn in_folder(cwd: &str, dir: &str) -> bool {
    let base = dir.strip_suffix('/').unwrap_or(dir);
    !cwd.is_empty() && (cwd == base || cwd.starts_with(&format!("{base}/")))
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The program a process runs, without its folder.
fn program(p: &Proc) -> &str {
    p.comm
        .as_deref()
        .or_else(|| p.argv.first().map(String::as_str))
        .map(base_name)
        .unwrap_or("")
}

/// The processes in `dir` and every process below them.  The backend's own
/// `git` children, and everything those git processes started, are omitted.
pub fn work_pids(
    procs: &[Proc],
    cwds: &HashMap<u32, String>,
    dir: &str,
    own: Option<u32>,
) -> IndexSet<u32> {
    let mut kids: HashMap<u32, Vec<&Proc>> = HashMap::new();
    for p in procs {
        kids.entry(p.ppid).or_default().push(p);
    }
    let under = |roots: Vec<&Proc>, skip: &IndexSet<u32>| {
        let mut out = IndexSet::new();
        let mut queue = roots;
        while let Some(p) = queue.pop() {
            if out.contains(&p.pid) || skip.contains(&p.pid) {
                continue;
            }
            out.insert(p.pid);
            if let Some(children) = kids.get(&p.pid) {
                queue.extend(children.iter().copied());
            }
        }
        out
    };
    let none = IndexSet::new();
    let mine = own
        .map(|pid| {
            under(
                kids.get(&pid)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|p| program(p) == "git")
                    .collect(),
                &none,
            )
        })
        .unwrap_or_default();
    under(
        procs
            .iter()
            .filter(|p| in_folder(cwds.get(&p.pid).map(String::as_str).unwrap_or(""), dir))
            .collect(),
        &mine,
    )
}

/// CPU used by `pids` between two readings, and the process that used most.
pub fn busiest(before: &[Proc], after: &[Proc], pids: &IndexSet<u32>, ms: i64) -> Busiest {
    if ms <= 0 {
        return Busiest {
            share: 0.0,
            top: None,
        };
    }
    let was: HashMap<u32, &Proc> = before.iter().map(|p| (p.pid, p)).collect();
    let mut used = 0_i64;
    let mut most = 0_i64;
    let mut top = None;
    for p in after {
        if !pids.contains(&p.pid) {
            continue;
        }
        let Some(cpu) = p.cpu_ms else {
            continue;
        };
        let base = was
            .get(&p.pid)
            .filter(|old| old.started_at == p.started_at)
            .and_then(|old| old.cpu_ms)
            .unwrap_or(0);
        let mine = (cpu - base).max(0);
        used = used.saturating_add(mine);
        if mine > most {
            most = mine;
            top = Some(p.clone());
        }
    }
    Busiest {
        share: used as f64 / ms as f64,
        top,
    }
}

static WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_@.+/-]+$").unwrap());
static SCRIPT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(test|build|lint|typecheck|check|ci|e2e|compile|bundle|verify)([:._-]|$)")
        .unwrap()
});

/// A process in a few words: its program and the first plain word after it.
pub fn work_word(p: &Proc) -> String {
    let name = program(p);
    if name.is_empty() {
        return format!("process {}", p.pid);
    }
    let mut word = None;
    for arg in p.argv.iter().skip(1) {
        if matches!(arg.as_str(), "-c" | "-e" | "--eval") {
            break;
        }
        if arg.starts_with('-') {
            continue;
        }
        if WORD_RE.is_match(arg) {
            word = Some(base_name(arg));
        }
        break;
    }
    let result = match word {
        Some(word) => format!("{name} {word}"),
        None => name.to_string(),
    };
    js_slice(&result, WORD_MAX)
}

fn tool_name(word: &str) -> String {
    let name = base_name(word);
    [".mjs", ".js", ".cjs", ".ts", ".py", ".rb"]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .unwrap_or(name)
        .to_string()
}

fn stays(word: &str) -> bool {
    matches!(word, "serve" | "dev" | "watch" | "start" | "preview" | "ui")
}

fn tools(word: &str) -> bool {
    matches!(
        word,
        "tsc"
            | "tsgo"
            | "vue-tsc"
            | "jest"
            | "mocha"
            | "ava"
            | "pytest"
            | "tox"
            | "oxlint"
            | "eslint"
            | "prettier"
            | "mypy"
            | "pyright"
            | "make"
            | "cmake"
            | "ninja"
            | "rustc"
            | "rollup"
            | "esbuild"
            | "tsup"
            | "webpack"
            | "xcodebuild"
    )
}

fn tool_verbs(tool: &str, verb: &str) -> bool {
    match tool {
        "vitest" => matches!(verb, "run" | "bench"),
        "vite" => verb == "build",
        "next" => matches!(verb, "build" | "lint" | "export"),
        "playwright" => verb == "test",
        "cypress" => verb == "run",
        "turbo" | "nx" => matches!(verb, "run" | "build" | "test" | "lint" | "typecheck"),
        "astro" => matches!(verb, "build" | "check"),
        "biome" => matches!(verb, "check" | "lint" | "format" | "ci"),
        "ruff" => matches!(verb, "check" | "format"),
        "docker" => verb == "build",
        "firebase" => verb == "deploy",
        "vercel" => matches!(verb, "build" | "deploy"),
        "convex" | "wrangler" => verb == "deploy",
        _ => false,
    }
}

fn tool_job(words: &[String]) -> Option<String> {
    let tool = words.first()?;
    let verb = words.get(1).map(String::as_str);
    if verb.is_some_and(stays) {
        return None;
    }
    if tools(tool) {
        return Some(tool.clone());
    }
    verb.filter(|v| tool_verbs(tool, v))
        .map(|v| format!("{tool} {v}"))
}

fn manager(name: &str) -> bool {
    matches!(
        name,
        "bun"
            | "npm"
            | "pnpm"
            | "yarn"
            | "deno"
            | "cargo"
            | "go"
            | "uv"
            | "pip"
            | "pip3"
            | "swift"
            | "dotnet"
            | "mix"
            | "gradle"
            | "zig"
    )
}

fn manager_verb(word: &str) -> bool {
    matches!(
        word,
        "test"
            | "build"
            | "check"
            | "clippy"
            | "vet"
            | "install"
            | "ci"
            | "sync"
            | "lint"
            | "typecheck"
            | "bench"
            | "compile"
            | "fmt"
    )
}

fn runtime(name: &str) -> bool {
    matches!(
        name,
        "node" | "bun" | "deno" | "python" | "python3" | "ruby" | "tsx" | "ts-node"
    )
}

fn runner(name: &str) -> bool {
    matches!(name, "bunx" | "npx" | "pnpx" | "uvx" | "pipx")
}

/// The job a process is, or `None` for a watcher, server, shell or agent.
pub fn job_word(p: &Proc) -> Option<String> {
    if p.argv.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--watch" | "-w" | "--watchAll" | "--watch-all"
        )
    }) {
        return None;
    }
    let name = program(p);
    let words: Vec<String> = p
        .argv
        .iter()
        .skip(1)
        .filter(|arg| !arg.starts_with('-'))
        .cloned()
        .collect();
    let tools: Vec<String> = words.iter().map(|word| tool_name(word)).collect();
    if runner(name) {
        return tool_job(&tools);
    }
    if manager(name) {
        let verb = words.first().map(String::as_str)?;
        if matches!(verb, "run" | "run-script") {
            if let Some(script) = words.get(1)
                && SCRIPT_RE.is_match(script)
            {
                return Some(format!("{name} run {script}"));
            }
            return tool_job(&tools[1..]);
        }
        if matches!(verb, "x" | "exec" | "dlx") {
            return tool_job(&tools[1..]);
        }
        if manager_verb(verb) || SCRIPT_RE.is_match(verb) {
            return Some(format!("{name} {verb}"));
        }
    }
    if runtime(name) {
        return tool_job(&tools);
    }
    if manager(name) {
        return None;
    }
    let mut all = Vec::with_capacity(tools.len() + 1);
    all.push(name.to_string());
    all.extend(tools);
    tool_job(&all)
}

/// Deterministic form of [`trees_at_work`].  `dirs` carries both the caller's
/// spelling and the resolved spelling; `after` is omitted when no second
/// process table is needed.  This is the test and embedding seam, so it does
/// not read `/proc`, `ps`, `lsof`, or any user process.
pub fn trees_at_work_from(
    dirs: &[WorkDir],
    before: &[Proc],
    before_cwds: &HashMap<u32, String>,
    after: Option<(&[Proc], &HashMap<u32, String>)>,
    own: Option<u32>,
    window_ms: i64,
    share: f64,
) -> IndexMap<String, String> {
    let mut found = IndexMap::new();
    if dirs.is_empty() {
        return found;
    }
    let mut sitting = Vec::new();
    for dir in dirs {
        let pids = work_pids(before, before_cwds, &dir.real, own);
        if pids.is_empty() {
            continue;
        }
        let job = before
            .iter()
            .filter(|p| pids.contains(&p.pid))
            .find_map(job_word);
        if let Some(job) = job {
            found.insert(dir.requested.clone(), job);
        } else {
            sitting.push(dir);
        }
    }
    let Some((after, _after_cwds)) = after else {
        return found;
    };
    for dir in sitting {
        // Bun intentionally keeps the first cwd map for the second table:
        // a process that moved after the first reading is still part of the
        // tree through the process relationship captured at the first read.
        let pids = work_pids(after, before_cwds, &dir.real, own);
        let Busiest { share: used, top } = busiest(before, after, &pids, window_ms);
        if let Some(top) = top
            && used >= share
        {
            found.insert(dir.requested.clone(), work_word(&top));
        }
    }
    found
}

async fn process_table(platform: WorkPlatform) -> Vec<Proc> {
    match platform {
        WorkPlatform::Linux => tokio::task::spawn_blocking(linux_procs)
            .await
            .unwrap_or_default(),
        WorkPlatform::Darwin => crate::agentscan::mac_procs().await,
        WorkPlatform::Other => Vec::new(),
    }
}

fn whole_lines(text: &str) -> &str {
    match text.rfind('\n') {
        Some(i) => &text[..=i],
        None => "",
    }
}

fn parse_lsof_cwd(text: &str) -> HashMap<u32, String> {
    let mut out = HashMap::new();
    let mut pid = None;
    for line in text.split('\n') {
        if let Some(rest) = line.strip_prefix('p') {
            pid = rest.parse::<u32>().ok();
        } else if let Some(rest) = line.strip_prefix('n')
            && let Some(pid) = pid
        {
            out.insert(pid, rest.to_string());
        }
    }
    out
}

async fn process_cwds(procs: &[Proc], platform: WorkPlatform) -> HashMap<u32, String> {
    match platform {
        WorkPlatform::Other => HashMap::new(),
        WorkPlatform::Darwin => {
            if procs.is_empty() {
                return HashMap::new();
            }
            let pids = procs
                .iter()
                .map(|p| p.pid.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let bin = which("lsof").unwrap_or_else(|| "/usr/sbin/lsof".into());
            let opts = ExecOptions {
                timeout_ms: Some(5_000),
                ..ExecOptions::default()
            };
            let args = [bin.as_str(), "-a", "-d", "cwd", "-p", pids.as_str(), "-Fpn"];
            parse_lsof_cwd(whole_lines(&exec(&args, &opts).await.stdout))
        }
        WorkPlatform::Linux => {
            let pids = procs.iter().map(|p| p.pid).collect::<Vec<_>>();
            tokio::task::spawn_blocking(move || {
                pids.into_iter()
                    .filter_map(|pid| proc_cwd(pid).map(|cwd| (pid, cwd)))
                    .collect()
            })
            .await
            .unwrap_or_default()
        }
    }
}

/// Read the host's process table and find work in each requested tree.  The
/// lower-level process reads are best effort and return an empty map on
/// inaccessible or vanished processes.
pub async fn trees_at_work(dirs: &[String], opts: WorkOptions) -> IndexMap<String, String> {
    if dirs.is_empty() {
        return IndexMap::new();
    }
    let started = Instant::now();
    let platform = opts.platform.unwrap_or_else(WorkPlatform::target);
    let before = process_table(platform).await;
    let before_cwds = process_cwds(&before, platform).await;
    let real = dirs
        .iter()
        .map(|dir| WorkDir::new(dir.clone(), real_dir(dir)))
        .collect::<Vec<_>>();
    let own = Some(opts.own.unwrap_or_else(std::process::id));
    let mut sitting = Vec::new();
    let mut found = IndexMap::new();
    for dir in &real {
        let pids = work_pids(&before, &before_cwds, &dir.real, own);
        if let Some(job) = before
            .iter()
            .filter(|p| pids.contains(&p.pid))
            .find_map(job_word)
        {
            found.insert(dir.requested.clone(), job);
        } else if !pids.is_empty() {
            sitting.push(dir.clone());
        }
    }
    if sitting.is_empty() {
        return found;
    }
    let elapsed = started.elapsed().as_millis() as i64;
    let remaining = opts.window_ms.saturating_sub(elapsed).max(0) as u64;
    if remaining > 0 {
        tokio::time::sleep(Duration::from_millis(remaining)).await;
    }
    let after = process_table(platform).await;
    for dir in sitting {
        // Keep the first cwd snapshot, matching the Bun implementation. The
        // second process table is used for CPU and PID continuity only.
        let pids = work_pids(&after, &before_cwds, &dir.real, own);
        let Busiest { share, top } =
            busiest(&before, &after, &pids, started.elapsed().as_millis() as i64);
        if let Some(top) = top
            && share >= opts.share
        {
            found.insert(dir.requested, work_word(&top));
        }
    }
    found
}

fn real_dir(dir: &str) -> String {
    std::fs::canonicalize(Path::new(dir))
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, ppid: u32, argv: &[&str], cpu_ms: Option<i64>, started_at: i64) -> Proc {
        Proc {
            pid,
            ppid,
            argv: argv.iter().map(|s| (*s).into()).collect(),
            comm: None,
            state: None,
            started_at: Some(started_at),
            cpu_ms,
        }
    }

    fn cwds(items: &[(u32, &str)]) -> HashMap<u32, String> {
        items
            .iter()
            .map(|(pid, cwd)| (*pid, (*cwd).into()))
            .collect()
    }

    #[test]
    fn a_folder_holds_itself_and_children_but_not_siblings() {
        assert!(in_folder("/t/feat", "/t/feat"));
        assert!(in_folder("/t/feat/ui/src", "/t/feat"));
        assert!(in_folder("/t/feat/ui", "/t/feat/"));
        assert!(!in_folder("/t/feat-two", "/t/feat"));
        assert!(!in_folder("/t", "/t/feat"));
        assert!(!in_folder("", "/t/feat"));
    }

    #[test]
    fn work_pids_are_processes_in_a_folder_and_their_descendants() {
        let procs = vec![
            proc(1, 0, &["launchd"], None, 1_000),
            proc(10, 1, &["claude"], None, 1_000),
            proc(11, 10, &["/bin/zsh", "-c", "cd", "/t/feat"], None, 1_000),
            proc(12, 11, &["bun", "test"], None, 1_000),
            proc(13, 12, &["git", "status"], None, 1_000),
            proc(20, 1, &["vite"], None, 1_000),
            proc(30, 1, &["sleep", "9"], None, 1_000),
        ];
        let cwd = cwds(&[
            (10, "/repo"),
            (11, "/t/feat"),
            (12, "/t/feat"),
            (13, "/tmp/x"),
            (20, "/t/other"),
            (30, "/t/feat/ui"),
        ]);
        let mut got = work_pids(&procs, &cwd, "/t/feat", None)
            .into_iter()
            .collect::<Vec<_>>();
        got.sort_unstable();
        assert_eq!(got, vec![11, 12, 13, 30]);
        assert_eq!(
            work_pids(&procs, &cwd, "/t/other", None),
            IndexSet::from([20])
        );
        assert!(work_pids(&procs, &cwd, "/t/none", None).is_empty());
    }

    #[test]
    fn own_git_and_its_children_are_excluded() {
        let procs = vec![
            proc(50, 1, &["bun", "bin/canopy.ts", "ui"], None, 1_000),
            proc(
                51,
                50,
                &["/usr/bin/git", "status", "--porcelain=v2"],
                None,
                1_000,
            ),
            proc(52, 51, &["git-remote-https", "origin"], None, 1_000),
            proc(53, 50, &["claude", "-p"], None, 1_000),
            proc(54, 53, &["bun", "test"], None, 1_000),
        ];
        let cwd = cwds(&[
            (51, "/t/feat"),
            (52, "/t/feat"),
            (53, "/t/feat"),
            (54, "/t/feat"),
        ]);
        let mut got = work_pids(&procs, &cwd, "/t/feat", Some(50))
            .into_iter()
            .collect::<Vec<_>>();
        got.sort_unstable();
        assert_eq!(got, vec![53, 54]);
        assert!(work_pids(&procs, &cwd, "/t/feat", Some(999)).contains(&51));
    }

    #[test]
    fn busiest_sums_cpu_and_keeps_the_top_process() {
        let before = vec![
            proc(1, 0, &["zsh"], Some(500), 1_000),
            proc(2, 1, &["bun", "test"], Some(1_000), 1_000),
            proc(3, 1, &["vite"], Some(9_000), 1_000),
            proc(9, 0, &["elsewhere"], Some(100), 1_000),
        ];
        let after = vec![
            proc(1, 0, &["zsh"], Some(510), 1_000),
            proc(2, 1, &["bun", "test"], Some(1_800), 1_000),
            proc(3, 1, &["vite"], Some(9_000), 1_000),
            proc(9, 0, &["elsewhere"], Some(5_000), 1_000),
        ];
        let r = busiest(&before, &after, &IndexSet::from([1, 2, 3]), 1_000);
        assert!((r.share - 0.81).abs() < 1e-9);
        assert_eq!(r.top.as_ref().map(|p| p.pid), Some(2));
    }

    #[test]
    fn new_or_reused_processes_count_from_zero_and_missing_readings_do_not() {
        let before = vec![proc(2, 1, &["old"], Some(4_000), 1_000)];
        let after = vec![
            proc(2, 1, &["bun", "test"], Some(300), 5_000),
            proc(4, 2, &["tsc"], Some(200), 1_000),
            proc(5, 2, &["sleep", "1"], None, 1_000),
        ];
        let r = busiest(&before, &after, &IndexSet::from([2, 4, 5]), 1_000);
        assert!((r.share - 0.5).abs() < 1e-9);
        assert_eq!(r.top.as_ref().map(|p| p.pid), Some(2));
        assert_eq!(
            busiest(&before, &[], &IndexSet::from([2]), 1_000),
            Busiest {
                share: 0.0,
                top: None
            }
        );
        assert_eq!(
            busiest(&before, &after, &IndexSet::from([2]), 0),
            Busiest {
                share: 0.0,
                top: None
            }
        );
    }

    #[test]
    fn work_word_uses_the_program_and_first_plain_word() {
        assert_eq!(
            work_word(&proc(1, 0, &["/Users/e/.bun/bin/bun", "test"], None, 1_000)),
            "bun test"
        );
        assert_eq!(
            work_word(&proc(
                1,
                0,
                &["node", "/repo/node_modules/.bin/vitest", "run"],
                None,
                1_000
            )),
            "node vitest"
        );
        assert_eq!(
            work_word(&proc(1, 0, &["cargo", "--quiet", "test"], None, 1_000)),
            "cargo test"
        );
        assert_eq!(work_word(&proc(1, 0, &["tsc"], None, 1_000)), "tsc");
        let mut p = proc(1, 0, &["bun", "run", "build"], None, 1_000);
        p.comm = Some("/opt/homebrew/bin/bun".into());
        assert_eq!(work_word(&p), "bun run");
        assert_eq!(work_word(&proc(7, 0, &[], None, 1_000)), "process 7");
        let long = format!("{}.py", "x".repeat(80));
        assert!(work_word(&proc(1, 0, &["python3", long.as_str()], None, 1_000)).len() <= 40);
    }

    #[test]
    fn job_word_finds_named_jobs_through_runtimes_runners_and_managers() {
        let job = |argv: &[&str]| job_word(&proc(1, 0, argv, None, 1_000));
        assert_eq!(job(&["bun", "test"]), Some("bun test".into()));
        assert_eq!(
            job(&["/Users/e/.bun/bin/bun", "test", "src/core"]),
            Some("bun test".into())
        );
        let mut bun = proc(1, 0, &["bun", "test"], None, 1_000);
        bun.comm = Some("/Users/e/.bun/bin/bun".into());
        assert_eq!(job_word(&bun), Some("bun test".into()));
        assert_eq!(job(&["bun", "run", "build"]), Some("bun run build".into()));
        assert_eq!(
            job(&["bun", "run", "test:e2e"]),
            Some("bun run test:e2e".into())
        );
        assert_eq!(job(&["bun", "typecheck"]), Some("bun typecheck".into()));
        assert_eq!(
            job(&["npm", "run", "typecheck"]),
            Some("npm run typecheck".into())
        );
        assert_eq!(job(&["bun", "install"]), Some("bun install".into()));
        assert_eq!(
            job(&["cargo", "--quiet", "test"]),
            Some("cargo test".into())
        );
        assert_eq!(job(&["cargo", "clippy"]), Some("cargo clippy".into()));
        assert_eq!(job(&["go", "test", "./..."]), Some("go test".into()));
        assert_eq!(
            job(&["node", "/repo/node_modules/.bin/vitest", "run"]),
            Some("vitest run".into())
        );
        assert_eq!(
            job(&[
                "node",
                "/repo/node_modules/typescript/bin/tsc",
                "--noEmit",
                "-p",
                "tsconfig.json"
            ]),
            Some("tsc".into())
        );
        assert_eq!(job(&["bunx", "oxlint", "src"]), Some("oxlint".into()));
        assert_eq!(job(&["bun", "x", "jest"]), Some("jest".into()));
        assert_eq!(
            job(&["python3", "-m", "pytest", "-q"]),
            Some("pytest".into())
        );
        assert_eq!(job(&["uv", "run", "pytest"]), Some("pytest".into()));
        assert_eq!(job(&["vite", "build"]), Some("vite build".into()));
        assert_eq!(job(&["playwright", "test"]), Some("playwright test".into()));
        assert_eq!(job(&["make", "-j8", "all"]), Some("make".into()));
        assert_eq!(job(&["firebase", "build"]), None);
        assert_eq!(job(&["firebase", "deploy"]), Some("firebase deploy".into()));
        assert_eq!(job(&["bun", "test.ts"]), Some("bun test.ts".into()));
        assert_eq!(
            job(&["npm", "run", "test.ts"]),
            Some("npm run test.ts".into())
        );
        assert_eq!(
            job(&["bun", "run", "test:e2e.ts"]),
            Some("bun run test:e2e.ts".into())
        );
    }

    #[test]
    fn watchers_servers_shells_agents_and_git_are_not_jobs() {
        let job = |argv: &[&str]| job_word(&proc(1, 0, argv, None, 1_000));
        for argv in [
            &["bun", "--watch", "test"][..],
            &["bun", "test", "--watch"][..],
            &["tsc", "-w"][..],
            &["npx", "jest", "--watchAll"][..],
            &["bun", "run", "dev"][..],
            &["bun", "--watch", "bin/canopy.ts", "ui", "."][..],
            &["bun", "bin/canopy.ts", "ui"][..],
            &["node", "/repo/node_modules/.bin/vitest"][..],
            &["vite"][..],
            &["next", "dev"][..],
            &["webpack", "serve"][..],
            &["cargo", "run"][..],
            &["cargo", "watch", "-x", "test"][..],
            &["claude"][..],
            &["/bin/zsh", "-il"][..],
            &["sh", "-c", "bun", "test"][..],
            &["git", "status"][..],
            &["sleep", "30"][..],
            &[][..],
        ] {
            assert_eq!(job(argv), None, "{argv:?}");
        }
    }

    #[test]
    fn deterministic_sampler_finds_named_jobs_without_host_reads() {
        let dirs = vec![
            WorkDir::new("/t/feat", "/t/feat"),
            WorkDir::new("/t/none", "/t/none"),
        ];
        let before = vec![
            proc(1, 0, &["sh", "-c", "while"], Some(0), 1_000),
            proc(2, 1, &["bun", "test"], Some(0), 1_000),
        ];
        let before_cwd = cwds(&[(1, "/t/feat"), (2, "/t/feat")]);
        let found = trees_at_work_from(&dirs, &before, &before_cwd, None, None, 1_000, 0.1);
        assert_eq!(found.get("/t/feat").map(String::as_str), Some("bun test"));
        assert!(!found.contains_key("/t/none"));
    }

    #[test]
    fn process_set_and_result_map_keep_bun_insertion_order() {
        let roots = vec![
            proc(10, 0, &["bun", "test"], None, 1_000),
            proc(20, 0, &["cargo", "test"], None, 1_000),
        ];
        let got = work_pids(
            &roots,
            &cwds(&[(10, "/t/feat"), (20, "/t/feat")]),
            "/t/feat",
            None,
        )
        .into_iter()
        .collect::<Vec<_>>();
        assert_eq!(got, [20, 10]);

        let cwd = cwds(&[(10, "/t/feat"), (20, "/t/other")]);
        let dirs = vec![
            WorkDir::new("/t/feat", "/t/feat"),
            WorkDir::new("/t/other", "/t/other"),
        ];
        let found = trees_at_work_from(&dirs, &roots, &cwd, None, None, 1_000, 0.1);
        assert_eq!(
            found.keys().cloned().collect::<Vec<_>>(),
            ["/t/feat", "/t/other"]
        );
    }

    #[tokio::test]
    async fn unsupported_platform_has_no_host_work() {
        let found = trees_at_work(
            &["/t/feat".into()],
            WorkOptions {
                platform: Some(WorkPlatform::Other),
                ..WorkOptions::default()
            },
        )
        .await;
        assert!(found.is_empty());
    }

    #[test]
    fn deterministic_sampler_does_not_report_idle_trees_without_host_reads() {
        let idle = vec![proc(1, 0, &["sh"], Some(0), 1_000)];
        let after = vec![proc(1, 0, &["sh"], Some(0), 1_000)];
        let idle_cwd = cwds(&[(1, "/t/feat")]);
        let found = trees_at_work_from(
            &[WorkDir::new("/t/feat", "/t/feat")],
            &idle,
            &idle_cwd,
            Some((&after, &idle_cwd)),
            None,
            1_000,
            0.1,
        );
        assert!(found.is_empty());
    }

    #[test]
    fn deterministic_sampler_reports_cpu_busy_trees_without_host_reads() {
        let idle = vec![proc(1, 0, &["sh"], Some(0), 1_000)];
        let busy = vec![proc(1, 0, &["sh"], Some(600), 1_000)];
        let idle_cwd = cwds(&[(1, "/t/feat")]);
        let found = trees_at_work_from(
            &[WorkDir::new("/t/feat", "/t/feat")],
            &idle,
            &idle_cwd,
            Some((&busy, &idle_cwd)),
            None,
            1_000,
            0.1,
        );
        assert_eq!(found.get("/t/feat").map(String::as_str), Some("sh"));
    }
}
