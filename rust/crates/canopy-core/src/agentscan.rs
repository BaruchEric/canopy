//! The agent scan (`src/core/agentscan.ts`): every Claude Code, Codex and
//! Antigravity process on this backend's machine, hooked or not, posted to
//! tailchan's broker as this node's scan cards every `SCAN_EVERY`.
//!
//! One kind it passes over: a process a test run started (`under_test`,
//! `NODE_ENV=test` in its environment).
//!
//! Linux reads `/proc` through `procs.rs`'s walk (pid, ppid, argv, and comm,
//! state and start off the one stat read), then each agent's cwd. A Mac asks
//! `ps` twice, the long columns with the args last and then the comm alone,
//! since on a Mac the comm is the executable's path, which may hold spaces,
//! and only the last column can; then `lsof` for the agents' cwds.

use crate::exec::{ExecOptions, exec, which};
use crate::js::round;
use crate::keep::argv_agent;
use crate::pathx::{js_trim, js_ws};
use crate::procs::{Proc, linux_procs, proc_cwd, proc_environ};
use crate::types::{Repo, now_ms};
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

/// how often a backend scans its machine
pub const SCAN_EVERY: u64 = 30_000;

/// the share of one core an agent's process tree uses between two scans
/// from which it reads as working
pub const BUSY_SHARE: f64 = 0.03;

/// What a process a test run started carries in its environment: `bun test`
/// sets it, as jest and vitest do, and it passes down to every shell and
/// stand-in agent the test starts.
pub const TEST_ENV: &str = "NODE_ENV=test";

/// one agent the scan found, before its folder is matched to a repo
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProc {
    pub pid: u32,
    pub ppid: u32,
    pub harness: String,
    /// "" when it could not be read (another user's process)
    pub cwd: String,
    pub started_at: i64,
    /// the CPU time used so far by it and each process under it, in ms by
    /// pid, when the table had its own
    pub tree: Option<HashMap<u32, i64>>,
}

/// A process from the table paired with its classified harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedAgent {
    pub proc: Proc,
    pub harness: &'static str,
}

/// one agent's CPU reading at a scan, kept for the next
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuSample {
    /// its tree's CPU time in ms by pid, as `tree_cpu` read it
    pub tree: HashMap<u32, i64>,
    pub at: i64,
    /// the process's start, so a reused pid is not read as the same agent
    pub started_at: i64,
}

/// What an agent's CPU says it is doing between two scans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanState {
    Working,
    Idle,
}

/// Output of [`scan_states`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanStatesOut {
    pub states: HashMap<u32, ScanState>,
    pub next: HashMap<u32, CpuSample>,
}

/// One agent process a backend's scan found, as `POST /v1/agents/scan`
/// takes it (`ScanProc` in `src/core/types.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProc {
    pub pid: u32,
    pub harness: String,
    pub cwd: String,
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ScanState>,
}

/// The scan's whole post (`ScanBody` in `src/core/types.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanBody {
    pub container: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    pub procs: Vec<ScanProc>,
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

static LSTART_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\w{3})\s+(\w{3})\s+(\d{1,2})\s+(\d{1,2}):(\d{2}):(\d{2})\s+(\d{4})").unwrap()
});

/// `ps -o lstart` ("Wed Sep 30 10:11:12 2026", in the C locale), as unix ms
/// in this machine's time zone; `None` for anything else
pub fn parse_lstart(text: &str) -> Option<i64> {
    let caps = LSTART_RE.captures(text)?;
    let month = MONTHS.iter().position(|m| *m == &caps[2])? as i8 + 1;
    let day = caps[3].parse::<i8>().ok()?;
    let hour = caps[4].parse::<i8>().ok()?;
    let minute = caps[5].parse::<i8>().ok()?;
    let second = caps[6].parse::<i8>().ok()?;
    let year = caps[7].parse::<i16>().ok()?;
    let dt = DateTime::new(year, month, day, hour, minute, second, 0).ok()?;
    let zoned = TimeZone::system()
        .to_ambiguous_zoned_datetime(dt)
        .compatible()
        .ok()?;
    Some(zoned.timestamp().as_millisecond())
}

static CPU_TIME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:(\d+)-)?(\d+(?::\d+){0,2}(?:\.\d+)?)$").unwrap());

/// `ps -o time` as ms: a Mac's `M:SS.ss` (minutes past 59 and all) or
/// procps's `[D-]HH:MM:SS`; `None` for anything else
pub fn parse_cpu_time(text: &str) -> Option<i64> {
    let caps = CPU_TIME_RE.captures(js_trim(text))?;
    let days = caps
        .get(1)
        .and_then(|m| m.as_str().parse::<f64>().ok())
        .unwrap_or(0.0);
    let mut secs = 0.0_f64;
    for part in caps[2].split(':') {
        let n = part.parse::<f64>().ok()?;
        secs = secs * 60.0 + n;
    }
    Some(round((days * 86_400.0 + secs) * 1000.0) as i64)
}

static PS_LONG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\s*(\d+)\s+(\d+)\s+(\w{3}\s+\w{3}\s+\d{1,2}\s+\d{1,2}:\d{2}:\d{2}\s+\d{4})\s+([\d:.-]+)\s*(.*)$",
    )
    .unwrap()
});

/// `ps -axww -o pid=,ppid=,lstart=,time=,args=`: one process a line, the
/// args split on spaces, which is enough for the program and script words
/// the classifier reads
pub fn parse_ps_long(text: &str) -> Vec<Proc> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        let Some(caps) = PS_LONG_RE.captures(line) else {
            continue;
        };
        let (Ok(pid), Ok(ppid)) = (caps[1].parse::<u32>(), caps[2].parse::<u32>()) else {
            continue;
        };
        let started_at = parse_lstart(&caps[3]);
        let cpu_ms = parse_cpu_time(&caps[4]);
        let argv = js_trim(&caps[5])
            .split(js_ws)
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect();
        out.push(Proc {
            pid,
            ppid,
            argv,
            comm: None,
            state: None,
            started_at,
            cpu_ms,
        });
    }
    out
}

static PS_COMM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(\d+)\s+(.*?)\s*$").unwrap());

/// `ps -ax -o pid=,comm=`: each process's comm by pid, spaces and all
pub fn parse_ps_comm(text: &str) -> HashMap<u32, String> {
    let mut out = HashMap::new();
    for line in text.split('\n') {
        let Some(caps) = PS_COMM_RE.captures(line) else {
            continue;
        };
        let comm = &caps[2];
        if comm.is_empty() {
            continue;
        }
        if let Ok(pid) = caps[1].parse::<u32>() {
            out.insert(pid, comm.to_string());
        }
    }
    out
}

fn base(p: &str) -> &str {
    match p.rfind('/') {
        Some(i) => &p[i + 1..],
        None => p,
    }
}

static INTERPRETER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(node|nodejs|bun|deno)(\d+(\.\d+)*)?$").unwrap());
static VERSION_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+\.\d+\.\d+").unwrap());

const HELPER_FLAGS: [&str; 5] = [
    "--chrome-native-host",
    "--bg-pty-host",
    "bg-pty-host",
    "--bg-spare",
    "bg-spare",
];
const HELPER_VERBS: [&str; 4] = ["daemon", "app-server", "plugin", "mcp"];

fn verb_of(argv: &[String]) -> &str {
    let first = argv.first().map(String::as_str).unwrap_or("");
    let idx = if INTERPRETER_RE.is_match(&base(first).to_lowercase()) {
        2
    } else {
        1
    };
    argv.get(idx).map(String::as_str).unwrap_or("")
}

fn is_usage_probe(argv: &[String]) -> bool {
    argv.iter().enumerate().any(|(i, w)| {
        matches!(w.as_str(), "-p" | "--print" | "--prompt")
            && argv.get(i + 1).map(String::as_str) == Some("/usage")
    })
}

/// A print call given no tools answers in words and can change nothing, so
/// it is no agent: canopy's run namer is one (`claude -p … --tools ""`). A
/// Mac's `ps` drops the empty word, so there the next word is a flag; a tool
/// list never starts with `--`.
fn is_toolless(argv: &[String]) -> bool {
    argv.iter()
        .any(|w| matches!(w.as_str(), "-p" | "--print" | "--prompt"))
        && argv.iter().enumerate().any(|(i, w)| {
            w == "--tools="
                || (w == "--tools"
                    && argv
                        .get(i + 1)
                        .is_none_or(|n| n.is_empty() || n.starts_with("--")))
        })
}

fn is_helper(argv: &[String]) -> bool {
    HELPER_VERBS.contains(&verb_of(argv))
        || argv.iter().any(|w| HELPER_FLAGS.contains(&w.as_str()))
        || is_usage_probe(argv)
        || is_toolless(argv)
}

/// The harness a process is, or `None`. Measured, not assumed: Claude Code's
/// comm is `claude` on Linux, and on a Mac its executable is the version
/// file under `~/.local/share/claude/versions/`, so its comm reads as a
/// version string, taken as Claude only with `claude` in its path or argv
/// (or an argv that is its version too); a bun- or npm-installed Codex is
/// `node …/codex` over a native `codex` child. Helpers (`is_helper`) are none.
pub fn classify(comm: &str, argv: &[String]) -> Option<&'static str> {
    if is_helper(argv) {
        return None;
    }
    let name = base(comm).to_lowercase();
    if name == "claude" {
        return Some("claude");
    }
    if name == "codex" {
        return Some("codex");
    }
    if name == "agy" {
        return Some("antigravity");
    }
    let head = base(argv.first().map(String::as_str).unwrap_or("")).to_lowercase();
    if VERSION_RE.is_match(&name) {
        let has_claude = std::iter::once(comm)
            .chain(argv.iter().take(2).map(String::as_str))
            .any(|w| w.to_ascii_lowercase().contains("claude"));
        return (has_claude || VERSION_RE.is_match(&head)).then_some("claude");
    }
    let count = if INTERPRETER_RE.is_match(&head) || INTERPRETER_RE.is_match(&name) {
        2
    } else {
        1
    };
    let words = &argv[..argv.len().min(count)];
    argv_agent(words)
}

/// The agents in a process table: each process `classify` names, but not a
/// zombie, and not one whose parent is the same harness, which is Codex's
/// node wrapper over its native binary: one agent, counted by the parent.
pub fn pick_agents(procs: &[Proc]) -> Vec<PickedAgent> {
    let mut hits: HashMap<u32, PickedAgent> = HashMap::new();
    for p in procs {
        if p.state.as_deref() == Some("Z") {
            continue;
        }
        let comm = p
            .comm
            .as_deref()
            .or_else(|| p.argv.first().map(String::as_str))
            .unwrap_or("");
        if let Some(harness) = classify(comm, &p.argv) {
            hits.insert(
                p.pid,
                PickedAgent {
                    proc: p.clone(),
                    harness,
                },
            );
        }
    }
    let mut out: Vec<PickedAgent> = hits
        .values()
        .filter(|p| hits.get(&p.proc.ppid).map(|parent| parent.harness) != Some(p.harness))
        .cloned()
        .collect();
    out.sort_by_key(|p| p.proc.pid);
    out
}

/// whether a process's environment, as `NAME=value` words, says a test started it
pub fn under_test(env: &[String]) -> bool {
    env.iter().any(|w| w == TEST_ENV)
}

static PS_UNDER_TEST_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(\d+)\s+(.*)$").unwrap());

/// `ps -Eww -o pid=,command=`: the pids a test started.
pub fn ps_under_test(text: &str) -> HashSet<u32> {
    let mut out = HashSet::new();
    for line in text.split('\n') {
        let Some(caps) = PS_UNDER_TEST_RE.captures(line) else {
            continue;
        };
        let words: Vec<String> = caps[2].split(js_ws).map(String::from).collect();
        if under_test(&words)
            && let Ok(pid) = caps[1].parse::<u32>()
        {
            out.insert(pid);
        }
    }
    out
}

/// The CPU time a process and each one under it has used, in ms by pid,
/// or `None` when the table did not read the process's own. It stops at
/// the harnesses' helpers (`is_helper`).
pub fn tree_cpu(procs: &[Proc], pid: u32) -> Option<HashMap<u32, i64>> {
    let mut kids: HashMap<u32, Vec<&Proc>> = HashMap::new();
    let mut self_proc: Option<&Proc> = None;
    for p in procs {
        if p.pid == pid {
            self_proc = Some(p);
        } else {
            kids.entry(p.ppid).or_default().push(p);
        }
    }
    let self_proc = self_proc?;
    self_proc.cpu_ms?;
    let mut tree = HashMap::new();
    let mut stack = vec![self_proc];
    while let Some(p) = stack.pop() {
        if tree.contains_key(&p.pid) {
            continue;
        }
        tree.insert(p.pid, p.cpu_ms.unwrap_or(0));
        if let Some(children) = kids.get(&p.pid) {
            for k in children {
                if !is_helper(&k.argv) {
                    stack.push(k);
                }
            }
        }
    }
    Some(tree)
}

/// Each agent's state off two scans' CPU readings: working when its tree
/// used `BUSY_SHARE` of a core or more between them, idle otherwise, and
/// idle on its first scan; none without a reading, which the broker takes
/// as idle. Antigravity's live state stays unknown without transcript evidence.
pub fn scan_states(prev: &HashMap<u32, CpuSample>, procs: &[AgentProc], now: i64) -> ScanStatesOut {
    let mut states = HashMap::new();
    let mut next = HashMap::new();
    for p in procs {
        if p.harness == "antigravity" {
            continue;
        }
        let Some(ref tree) = p.tree else {
            continue;
        };
        next.insert(
            p.pid,
            CpuSample {
                tree: tree.clone(),
                at: now,
                started_at: p.started_at,
            },
        );
        let before = prev.get(&p.pid);
        let span = match before {
            Some(b) if b.started_at == p.started_at => now - b.at,
            _ => 0,
        };
        let mut used: i64 = 0;
        if let Some(b) = before
            && span > 0
        {
            for (&pid, &ms) in tree {
                let prev_ms = b.tree.get(&pid).copied().unwrap_or(0);
                used += (ms - prev_ms).max(0);
            }
        }
        let state = if span > 0 && (used as f64) / (span as f64) >= BUSY_SHARE {
            ScanState::Working
        } else {
            ScanState::Idle
        };
        states.insert(p.pid, state);
    }
    ScanStatesOut { states, next }
}

/// Matches `repoOfCwd` in `src/core/ports.ts`.
fn repo_of_cwd<'a>(cwd: Option<&str>, repos: &'a [&Repo]) -> Option<&'a Repo> {
    let cwd = cwd.filter(|c| !c.is_empty())?;
    let mut best: Option<(&Repo, usize)> = None;
    for r in repos {
        let p = r.path.trim_end_matches('/');
        let matches =
            cwd == p || (cwd.starts_with(p) && cwd.as_bytes().get(p.len()) == Some(&b'/'));
        if matches && best.is_none_or(|(_, len)| p.len() > len) {
            best = Some((*r, p.len()));
        }
    }
    best.map(|(r, _)| r)
}

/// What the broker's scan route takes: each agent with its repo (the
/// remote as a web url, the key cards join repo cards on) and branch when
/// its folder is inside a scanned repo on this machine, the deepest one
/// when repos nest, and its state when `states` has one.
pub fn scan_body(
    procs: &[AgentProc],
    repos: &[Repo],
    container: bool,
    os: &str,
    states: &HashMap<u32, ScanState>,
) -> ScanBody {
    let local: Vec<&Repo> = repos
        .iter()
        .filter(|r| r.host.is_none() && r.forge.is_none())
        .collect();
    let scan_procs = procs
        .iter()
        .map(|p| {
            let cwd_opt = (!p.cwd.is_empty()).then_some(p.cwd.as_str());
            let repo = repo_of_cwd(cwd_opt, &local);
            let branch = repo
                .and_then(|r| r.status.as_ref())
                .map(|s| s.branch.as_str())
                .filter(|b| !b.is_empty())
                .map(String::from);
            let state = if p.harness == "antigravity" {
                None
            } else {
                states.get(&p.pid).copied()
            };
            ScanProc {
                pid: p.pid,
                harness: p.harness.clone(),
                cwd: p.cwd.clone(),
                started_at: p.started_at,
                repo: repo
                    .and_then(|r| r.link.as_deref())
                    .filter(|l| !l.is_empty())
                    .map(String::from),
                branch,
                state,
            }
        })
        .collect();
    ScanBody {
        container,
        os: Some(os.to_string()),
        procs: scan_procs,
    }
}

/// whether this process runs in a container, which is the pid namespace a
/// scan names: docker's `/.dockerenv` or podman's `/run/.containerenv`
pub fn in_container() -> bool {
    in_container_with(|p| Path::new(p).exists())
}

/// Testable form of [`in_container`].
pub fn in_container_with(exists: impl Fn(&str) -> bool) -> bool {
    exists("/.dockerenv") || exists("/run/.containerenv")
}

/// the tail of a timed-out command's output cut back to whole lines, so a
/// half line never reads as a different pid or folder
fn whole(text: &str) -> &str {
    match text.rfind('\n') {
        Some(i) => &text[..=i],
        None => "",
    }
}

fn lsof_bin() -> String {
    which("lsof").unwrap_or_else(|| "/usr/sbin/lsof".into())
}

fn parse_lsof_cwd(text: &str) -> HashMap<u32, String> {
    let mut out = HashMap::new();
    let mut pid: Option<u32> = None;
    for line in text.split('\n') {
        if let Some(rest) = line.strip_prefix('p') {
            pid = rest.parse::<u32>().ok();
        } else if let Some(rest) = line.strip_prefix('n')
            && let Some(p) = pid
        {
            out.insert(p, rest.to_string());
        }
    }
    out
}

/// every process a Mac's `ps` shows, with its start, CPU time and comm
pub async fn mac_procs() -> Vec<Proc> {
    let env = vec![("LC_ALL".into(), "C".into()), ("LANG".into(), "C".into())];
    let opts = ExecOptions {
        timeout_ms: Some(5_000),
        env,
        ..ExecOptions::default()
    };
    let (long, comm) = tokio::join!(
        exec(
            &["ps", "-axww", "-o", "pid=,ppid=,lstart=,time=,args="],
            &opts
        ),
        exec(&["ps", "-ax", "-o", "pid=,comm="], &opts),
    );
    let comms = parse_ps_comm(whole(&comm.stdout));
    parse_ps_long(whole(&long.stdout))
        .into_iter()
        .map(|mut p| {
            if let Some(c) = comms.get(&p.pid) {
                p.comm = Some(c.clone());
            }
            p
        })
        .collect()
}

async fn mac_cwds(pids: &[u32]) -> HashMap<u32, String> {
    if pids.is_empty() {
        return HashMap::new();
    }
    let joined = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let bin = lsof_bin();
    let opts = ExecOptions {
        timeout_ms: Some(2_000),
        ..ExecOptions::default()
    };
    let r = exec(
        &[bin.as_str(), "-a", "-d", "cwd", "-p", &joined, "-Fpn"],
        &opts,
    )
    .await;
    parse_lsof_cwd(whole(&r.stdout))
}

async fn mac_under_test(pids: &[u32]) -> HashSet<u32> {
    if pids.is_empty() {
        return HashSet::new();
    }
    let joined = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let opts = ExecOptions {
        timeout_ms: Some(2_000),
        env: vec![("LC_ALL".into(), "C".into()), ("LANG".into(), "C".into())],
        ..ExecOptions::default()
    };
    let r = exec(&["ps", "-Eww", "-o", "pid=,command=", "-p", &joined], &opts).await;
    ps_under_test(whole(&r.stdout))
}

/// Every agent on this machine but the ones a test started, best effort:
/// an unreadable table is none, and an agent whose environment cannot be
/// read counts.
pub async fn scan_procs() -> Vec<AgentProc> {
    let platform = if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        std::env::consts::OS
    };
    scan_procs_on(platform).await
}

/// Platform-parameterized form of [`scan_procs`].
pub async fn scan_procs_on(platform: &str) -> Vec<AgentProc> {
    let now = now_ms();
    let make_agent = |table: &[Proc], p: &PickedAgent, cwd: String| AgentProc {
        pid: p.proc.pid,
        ppid: p.proc.ppid,
        harness: p.harness.to_string(),
        cwd,
        started_at: p.proc.started_at.unwrap_or(now),
        tree: tree_cpu(table, p.proc.pid),
    };
    if platform == "linux" {
        let table = tokio::task::spawn_blocking(linux_procs)
            .await
            .unwrap_or_default();
        let hits = pick_agents(&table);
        let mut out = Vec::new();
        for p in hits {
            let pid = p.proc.pid;
            let (cwd, env) =
                tokio::task::spawn_blocking(move || (proc_cwd(pid), proc_environ(pid)))
                    .await
                    .unwrap_or((None, vec![]));
            if !under_test(&env) {
                out.push(make_agent(&table, &p, cwd.unwrap_or_default()));
            }
        }
        return out;
    }
    if platform == "darwin" {
        let table = mac_procs().await;
        let hits = pick_agents(&table);
        let pids: Vec<u32> = hits.iter().map(|p| p.proc.pid).collect();
        let (cwds, tested) = tokio::join!(mac_cwds(&pids), mac_under_test(&pids));
        return hits
            .iter()
            .filter(|p| !tested.contains(&p.proc.pid))
            .map(|p| {
                let cwd = cwds.get(&p.proc.pid).cloned().unwrap_or_default();
                make_agent(&table, p, cwd)
            })
            .collect();
    }
    vec![]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::{parse_boot_time, parse_cmdline, parse_stat, tick_time};
    use crate::types::RepoStatus;

    fn sv(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    fn local_ms(year: i16, month: i8, day: i8, hour: i8, min: i8, sec: i8) -> i64 {
        let dt = DateTime::new(year, month, day, hour, min, sec, 0).unwrap();
        TimeZone::system()
            .to_ambiguous_zoned_datetime(dt)
            .compatible()
            .unwrap()
            .timestamp()
            .as_millisecond()
    }

    fn linux_table() -> Vec<Proc> {
        const PROC_STAT: &str = "cpu  1 2 3 4\nintr 99\nctxt 12\nbtime 1790000000\nprocesses 900\n";
        let boot = parse_boot_time(PROC_STAT).unwrap();
        let rows: [(u32, &str, &str); 9] = [
            (
                1,
                "1 (tini) S 0 1 1 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 1500 2000000 100 18446744073709551615",
                "/sbin/tini\0--\0tmux\0",
            ),
            (
                40,
                "40 (bash) S 1 40 40 34816 40 4194304 0 0 0 0 0 0 0 0 20 0 1 0 2000 9000000 900 18446744073709551615",
                "-bash\0",
            ),
            (
                41,
                "41 (claude) S 40 41 40 34816 41 4194304 0 0 0 0 0 0 0 0 20 0 12 0 360000 900000000 90000 18446744073709551615",
                "claude\0--dangerously-skip-permissions\0",
            ),
            (
                50,
                "50 (node) S 40 50 40 34817 50 4194304 0 0 0 0 0 0 0 0 20 0 11 0 400000 900000000 9000 18446744073709551615",
                "node\0/home/bun/.bun/bin/codex\0--no-daemon\0",
            ),
            (
                51,
                "51 (codex) S 50 50 40 34817 50 4194304 0 0 0 0 0 0 0 0 20 0 9 0 400100 900000000 9000 18446744073709551615",
                "/home/bun/.bun/install/global/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/codex/codex\0--no-daemon\0",
            ),
            (
                60,
                "60 (claude) Z 40 60 40 34816 60 4194304 0 0 0 0 0 0 0 0 20 0 1 0 500000 0 0 18446744073709551615",
                "",
            ),
            (
                70,
                "70 (vim) S 40 70 40 34816 70 4194304 0 0 0 0 0 0 0 0 20 0 1 0 600000 9000000 900 18446744073709551615",
                "vim\0/home/bun/dev/codex/notes.md\0",
            ),
            (
                71,
                "71 (which) S 40 71 40 34816 71 4194304 0 0 0 0 0 0 0 0 20 0 1 0 600100 9000000 900 18446744073709551615",
                "which\0claude\0",
            ),
            (
                72,
                "72 (claude-history) S 40 72 40 34816 72 4194304 0 0 0 0 0 0 0 0 20 0 1 0 600200 9000000 900 18446744073709551615",
                "claude-history\0--json\0",
            ),
        ];
        rows.into_iter()
            .map(|(pid, stat, cmd)| {
                let f = parse_stat(stat).unwrap();
                Proc {
                    pid,
                    ppid: f.ppid,
                    argv: parse_cmdline(cmd),
                    comm: Some(f.comm),
                    state: Some(f.state),
                    started_at: Some(tick_time(boot, f.start.unwrap())),
                    cpu_ms: None,
                }
            })
            .collect()
    }

    // /proc
    #[test]
    fn the_agents_in_the_table_claude_and_codex_once_by_its_node_wrapper() {
        let hits = pick_agents(&linux_table());
        let summary: Vec<(u32, &str)> = hits.iter().map(|h| (h.proc.pid, h.harness)).collect();
        assert_eq!(summary, [(41, "claude"), (50, "codex")]);
        assert_eq!(hits[0].proc.started_at, Some(1_790_000_000_000 + 3_600_000));
        assert_eq!(
            classify(
                "agy",
                &sv(&["agy", "-p", "/usage", "--output-format", "json"])
            ),
            None
        );
        assert_eq!(
            classify("agy", &sv(&["agy", "--model", "gemini-4-neon"])),
            Some("antigravity")
        );
    }

    #[test]
    fn a_print_call_given_no_tools_the_run_namers_is_no_agent_one_with_tools_is() {
        let namer = [
            "claude",
            "-p",
            "Name the task below",
            "--model",
            "haiku",
            "--tools",
            "",
            "--strict-mcp-config",
            "--no-session-persistence",
        ];
        assert_eq!(classify("claude", &sv(&namer)), None);
        // a Mac's ps: the args split on spaces, the empty word gone
        let mac = "/Users/e/.local/bin/claude -p Name the task below --model haiku --tools  --strict-mcp-config --no-session-persistence";
        let words: Vec<&str> = mac.split_whitespace().collect();
        assert_eq!(classify("claude", &sv(&words)), None);
        assert_eq!(
            classify("claude", &sv(&["claude", "--print", "hi", "--tools="])),
            None
        );
        assert_eq!(
            classify("claude", &sv(&["claude", "-p", "hi", "--tools"])),
            None
        );
        assert_eq!(
            classify(
                "claude",
                &sv(&["claude", "-p", "fix the build", "--tools", "Bash,Edit"])
            ),
            Some("claude")
        );
        assert_eq!(
            classify("claude", &sv(&["claude", "-p", "fix the build"])),
            Some("claude")
        );
        // no tools, but a session someone sits at
        assert_eq!(
            classify("claude", &sv(&["claude", "--tools", ""])),
            Some("claude")
        );
    }

    // a Mac's ps and lsof
    #[test]
    fn cpu_time_in_a_macs_and_procpss_forms() {
        assert_eq!(parse_cpu_time("1:19.24"), Some(79_240));
        assert_eq!(parse_cpu_time("102:42.63"), Some(6_162_630));
        assert_eq!(parse_cpu_time("01:02:03"), Some(3_723_000));
        assert_eq!(parse_cpu_time("2-00:00:01"), Some(172_801_000));
        assert_eq!(parse_cpu_time("soon"), None);
    }

    #[test]
    fn lstart_is_local_time() {
        assert_eq!(
            parse_lstart("Wed Sep 30 10:11:12 2026"),
            Some(local_ms(2026, 9, 30, 10, 11, 12))
        );
        assert_eq!(
            parse_lstart("Wed Sep  3 09:05:00 2026"),
            Some(local_ms(2026, 9, 3, 9, 5, 0))
        );
        assert_eq!(parse_lstart("Wed Foo 30 10:11:12 2026"), None);
    }

    #[test]
    fn the_long_lines_and_the_comms_joined_by_pid() {
        let long = [
            "    1     0 Tue Sep 29 08:00:01 2026   102:42.63 /sbin/launchd",
            "  880   870 Wed Sep 30 10:11:12 2026     1:19.24 claude --model opus",
            "  990   870 Wed Sep  3 09:05:00 2026     0:00.50 node /opt/homebrew/bin/codex",
            "  991   990 Wed Sep  3 09:05:01 2026     0:03.25 /opt/homebrew/lib/node_modules/@openai/codex/vendor/aarch64-apple-darwin/codex/codex",
            "  995   870 Wed Sep 30 11:00:00 2026     0:00.00 /Applications/Visual Studio Code.app/Contents/MacOS/Electron --type=renderer",
            "not a line",
        ]
        .join("\n");
        let comm = [
            "    1 /sbin/launchd",
            "  880 /Users/eric/.local/share/claude/versions/2.1.286",
            "  990 node",
            "  991 /opt/homebrew/lib/node_modules/@openai/codex/vendor/aarch64-apple-darwin/codex/codex",
            "  995 /Applications/Visual Studio Code.app/Contents/MacOS/Electron",
        ]
        .join("\n");
        let procs = parse_ps_long(&long);
        let head: Vec<(u32, u32, &str)> = procs
            .iter()
            .map(|p| (p.pid, p.ppid, p.argv[0].as_str()))
            .collect();
        assert_eq!(
            head,
            [
                (1, 0, "/sbin/launchd"),
                (880, 870, "claude"),
                (990, 870, "node"),
                (
                    991,
                    990,
                    "/opt/homebrew/lib/node_modules/@openai/codex/vendor/aarch64-apple-darwin/codex/codex"
                ),
                (995, 870, "/Applications/Visual"),
            ]
        );
        let cpus: Vec<Option<i64>> = procs.iter().map(|p| p.cpu_ms).collect();
        assert_eq!(
            cpus,
            [
                Some(6_162_630),
                Some(79_240),
                Some(500),
                Some(3_250),
                Some(0)
            ]
        );
        let comms = parse_ps_comm(&comm);
        assert_eq!(
            comms.get(&995).map(String::as_str),
            Some("/Applications/Visual Studio Code.app/Contents/MacOS/Electron")
        );
        let joined: Vec<Proc> = procs
            .into_iter()
            .map(|mut p| {
                p.comm = comms.get(&p.pid).cloned();
                p
            })
            .collect();
        let hits = pick_agents(&joined);
        let got: Vec<(u32, &str, Option<i64>)> = hits
            .iter()
            .map(|h| (h.proc.pid, h.harness, h.proc.started_at))
            .collect();
        assert_eq!(
            got,
            [
                (880, "claude", Some(local_ms(2026, 9, 30, 10, 11, 12))),
                (990, "codex", Some(local_ms(2026, 9, 3, 9, 5, 0))),
            ]
        );
    }

    // classify
    #[test]
    fn by_comm_by_version_file_by_an_interpreters_script_and_nothing_else() {
        assert_eq!(classify("claude", &sv(&["claude"])), Some("claude"));
        assert_eq!(
            classify(
                "/Users/e/.local/share/claude/versions/2.1.286",
                &sv(&["claude"])
            ),
            Some("claude")
        );
        assert_eq!(classify("2.1.286", &sv(&["2.1.286"])), Some("claude"));
        assert_eq!(classify("2.1.286", &sv(&["ruby", "x"])), None);
        assert_eq!(classify("codex", &sv(&["/x/codex"])), Some("codex"));
        assert_eq!(classify("agy", &sv(&["agy"])), Some("antigravity"));
        assert_eq!(
            classify("node", &sv(&["node", "/x/@openai/codex/bin/codex.js"])),
            Some("codex")
        );
        assert_eq!(
            classify("node", &sv(&["node", "/x/agy"])),
            Some("antigravity")
        );
        assert_eq!(
            classify(
                "bun",
                &sv(&["bun", "/x/node_modules/@anthropic-ai/claude-code/cli.js"])
            ),
            Some("claude")
        );
        assert_eq!(classify("which", &sv(&["which", "claude"])), None);
        assert_eq!(classify("vim", &sv(&["vim", "/tmp/codex"])), None);
        assert_eq!(classify("claude-history", &sv(&["claude-history"])), None);
    }

    #[test]
    fn claudes_helpers_are_no_agent_and_a_pty_hosts_session_counts_once() {
        assert_eq!(
            classify(
                "/Users/e/.local/bin/claude",
                &sv(&["/Users/e/.local/bin/claude", "--chrome-native-host"])
            ),
            None
        );
        assert_eq!(
            classify(
                "/Users/e/.local/bin/claude",
                &sv(&[
                    "/Users/e/.local/bin/claude",
                    "daemon",
                    "run",
                    "--origin",
                    "transient"
                ])
            ),
            None
        );
        assert_eq!(
            classify(
                "claude bg-pty-host",
                &sv(&["claude", "bg-pty-host", "--bg-pty-host", "/tmp/x.sock"])
            ),
            None
        );
        assert_eq!(
            classify(
                "claude bg-spare",
                &sv(&["claude", "bg-spare", "--bg-spare", "/tmp/x.sock"])
            ),
            None
        );
        assert_eq!(
            classify(
                "codex",
                &sv(&[
                    "/Users/e/.codex/packages/app-server-daemon/releases/0.160.0/bin/codex",
                    "app-server"
                ])
            ),
            None
        );
        assert_eq!(classify("codex", &sv(&["codex"])), Some("codex"));
        assert_eq!(
            classify(
                "node",
                &sv(&["node", "/home/bun/.bun/bin/codex", "app-server"])
            ),
            None
        );
        let ver = "/Users/e/.local/share/claude/versions/2.1.290";
        let procs = vec![
            Proc {
                pid: 10,
                ppid: 1,
                comm: Some("/Users/e/.local/bin/claude".into()),
                argv: sv(&["/Users/e/.local/bin/claude", "daemon", "run"]),
                state: Some("S".into()),
                ..Proc::default()
            },
            Proc {
                pid: 11,
                ppid: 10,
                comm: Some("/x/ClaudeCode.app/Contents/MacOS/claude".into()),
                argv: sv(&["/x/claude", "--bg-pty-host", "/tmp/a.sock", "--", ver]),
                state: Some("S".into()),
                ..Proc::default()
            },
            Proc {
                pid: 12,
                ppid: 11,
                comm: Some(ver.into()),
                argv: sv(&[ver, "--session-id", "s"]),
                state: Some("S".into()),
                ..Proc::default()
            },
            Proc {
                pid: 13,
                ppid: 10,
                comm: Some("claude bg-spare".into()),
                argv: sv(&["claude", "bg-spare", "--bg-spare", "/tmp/b.sock"]),
                state: Some("S".into()),
                ..Proc::default()
            },
        ];
        let pids: Vec<u32> = pick_agents(&procs)
            .into_iter()
            .map(|p| p.proc.pid)
            .collect();
        assert_eq!(pids, [12]);
    }

    #[test]
    fn a_plugin_or_mcp_command_is_no_session() {
        assert_eq!(
            classify(
                "codex",
                &sv(&["/opt/homebrew/bin/codex", "plugin", "list", "--json"])
            ),
            None
        );
        assert_eq!(
            classify(
                "codex",
                &sv(&["codex", "plugin", "marketplace", "list", "--json"])
            ),
            None
        );
        assert_eq!(
            classify(
                "node",
                &sv(&[
                    "node",
                    "/home/bun/.bun/bin/codex",
                    "plugin",
                    "list",
                    "--json"
                ])
            ),
            None
        );
        assert_eq!(
            classify("claude", &sv(&["claude", "plugin", "list", "--json"])),
            None
        );
        assert_eq!(
            classify(
                "2.1.290",
                &sv(&[
                    "/Users/e/.local/share/claude/versions/2.1.290",
                    "plugin",
                    "list"
                ])
            ),
            None
        );
        assert_eq!(classify("claude", &sv(&["claude", "mcp", "list"])), None);
        assert_eq!(
            classify("codex", &sv(&["codex", "fix", "the", "plugin"])),
            Some("codex")
        );
        assert_eq!(
            classify("claude", &sv(&["claude", "--model", "opus", "plugin"])),
            Some("claude")
        );
    }

    // an agent a test started
    #[test]
    fn under_test_reads_node_env_test_and_nothing_near_it() {
        assert!(under_test(&sv(&[
            "HOME=/home/bun",
            "NODE_ENV=test",
            "TZ=Etc/UTC"
        ])));
        assert!(!under_test(&sv(&["HOME=/home/bun", "NODE_ENV=production"])));
        assert!(!under_test(&sv(&[
            "NODE_ENV=testing",
            "MY_NODE_ENV=test",
            "NODE_ENV="
        ])));
        assert!(!under_test(&[]));
        assert!(under_test(&parse_cmdline(
            "HOME=/home/bun\0NODE_ENV=test\0"
        )));
        assert!(!under_test(&parse_cmdline("")));
    }

    #[test]
    fn ps_under_test_finds_pids_carrying_node_env_test() {
        let text = [
            "  880 claude --model opus HOME=/Users/eric TERM=xterm-256color",
            "  881 claude --dangerously-skip-permissions --continue HOME=/Users/eric NODE_ENV=test TZ=Etc/UTC",
            "  882 /Users/eric/.bun/bin/bun /private/var/folders/s5/x/T/canopy-keepsweep-a1/bin/claude 300 TZ=Etc/UTC NODE_ENV=test",
            "  883 node /opt/homebrew/bin/codex NODE_ENV=testing",
            "  884 /bin/sh -i",
            "not a line NODE_ENV=test",
            "",
        ]
        .join("\n");
        let mut got: Vec<u32> = ps_under_test(&text).into_iter().collect();
        got.sort_unstable();
        assert_eq!(got, [881, 882]);
        assert!(ps_under_test("").is_empty());
    }

    #[tokio::test]
    async fn the_scan_passes_over_a_stand_in_claude_started_with_node_env_test() {
        if !(cfg!(target_os = "macos") || cfg!(target_os = "linux")) {
            return;
        }
        let Some(runtime) = which("bun").or_else(|| which("node")) else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("claude");
        std::fs::write(&fake, "setTimeout(() => {}, 60_000);\n").unwrap();
        let mut child = tokio::process::Command::new(&runtime)
            .arg(&fake)
            .current_dir(dir.path())
            .env("NODE_ENV", "test")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        let mut seen = false;
        for _ in 0..50 {
            let table = if cfg!(target_os = "linux") {
                tokio::task::spawn_blocking(linux_procs)
                    .await
                    .unwrap_or_default()
            } else {
                mac_procs().await
            };
            if pick_agents(&table)
                .iter()
                .any(|p| p.proc.pid == pid && p.harness == "claude")
            {
                seen = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let scanned = scan_procs().await;
        let _ = child.kill().await;
        let _ = child.wait().await;
        assert!(seen);
        assert!(!scanned.iter().any(|p| p.pid == pid));
    }

    // the post
    #[test]
    fn each_agent_with_the_deepest_local_repo_its_folder_is_in() {
        let repos = vec![
            Repo {
                id: "app".into(),
                name: "app".into(),
                path: "/dev/app".into(),
                source: "root".into(),
                link: Some("https://github.com/me/app".into()),
                status: Some(RepoStatus {
                    branch: "main".into(),
                    upstream: None,
                    ahead: 0,
                    behind: 0,
                    files: vec![],
                    last_commit: None,
                    user: None,
                    tip: None,
                    elsewhere: None,
                    lines: None,
                }),
                ..Repo::default()
            },
            Repo {
                id: "app/sub".into(),
                name: "sub".into(),
                path: "/dev/app/sub".into(),
                source: "root".into(),
                link: Some("https://github.com/me/sub".into()),
                ..Repo::default()
            },
            Repo {
                id: "far".into(),
                name: "far".into(),
                path: "ssh://mini/dev/far".into(),
                source: "root".into(),
                host: Some("mini".into()),
                link: Some("https://github.com/me/far".into()),
                ..Repo::default()
            },
        ];
        let procs = vec![
            AgentProc {
                pid: 41,
                ppid: 40,
                harness: "claude".into(),
                cwd: "/dev/app/src".into(),
                started_at: 5,
                tree: None,
            },
            AgentProc {
                pid: 42,
                ppid: 40,
                harness: "codex".into(),
                cwd: "/dev/app/sub".into(),
                started_at: 6,
                tree: None,
            },
            AgentProc {
                pid: 43,
                ppid: 40,
                harness: "claude".into(),
                cwd: "/dev/far".into(),
                started_at: 7,
                tree: None,
            },
            AgentProc {
                pid: 44,
                ppid: 40,
                harness: "claude".into(),
                cwd: "".into(),
                started_at: 8,
                tree: None,
            },
        ];
        assert_eq!(
            scan_body(&procs, &repos, true, "linux", &HashMap::new()),
            ScanBody {
                container: true,
                os: Some("linux".into()),
                procs: vec![
                    ScanProc {
                        pid: 41,
                        harness: "claude".into(),
                        cwd: "/dev/app/src".into(),
                        started_at: 5,
                        repo: Some("https://github.com/me/app".into()),
                        branch: Some("main".into()),
                        state: None,
                    },
                    ScanProc {
                        pid: 42,
                        harness: "codex".into(),
                        cwd: "/dev/app/sub".into(),
                        started_at: 6,
                        repo: Some("https://github.com/me/sub".into()),
                        branch: None,
                        state: None,
                    },
                    ScanProc {
                        pid: 43,
                        harness: "claude".into(),
                        cwd: "/dev/far".into(),
                        started_at: 7,
                        repo: None,
                        branch: None,
                        state: None,
                    },
                    ScanProc {
                        pid: 44,
                        harness: "claude".into(),
                        cwd: "".into(),
                        started_at: 8,
                        repo: None,
                        branch: None,
                        state: None,
                    },
                ],
            }
        );
    }

    #[test]
    fn a_container_is_told_by_dockers_or_podmans_marker() {
        assert!(in_container_with(|p| p == "/.dockerenv"));
        assert!(in_container_with(|p| p == "/run/.containerenv"));
        assert!(!in_container_with(|_| false));
    }

    // working or idle, off the CPU
    fn proc_cpu(pid: u32, ppid: u32, cpu_ms: Option<i64>) -> Proc {
        Proc {
            pid,
            ppid,
            argv: sv(&["x"]),
            cpu_ms,
            ..Proc::default()
        }
    }

    #[test]
    fn an_agents_tree_itself_its_tools_and_their_children() {
        let table = vec![
            proc_cpu(1, 0, Some(900)),
            proc_cpu(10, 1, Some(100)),
            proc_cpu(11, 10, Some(20)),
            proc_cpu(12, 11, Some(5)),
            proc_cpu(13, 1, Some(7)),
            proc_cpu(14, 10, None),
        ];
        assert_eq!(
            tree_cpu(&table, 10),
            Some(HashMap::from([(10, 100), (11, 20), (12, 5), (14, 0)]))
        );
        assert_eq!(tree_cpu(&table, 14), None);
        assert_eq!(tree_cpu(&table, 12), Some(HashMap::from([(12, 5)])));
        assert_eq!(tree_cpu(&table, 99), None);
    }

    #[test]
    fn a_sessions_tree_stops_at_the_daemon_it_started() {
        let table = vec![
            Proc {
                pid: 20,
                ppid: 1,
                argv: sv(&["claude"]),
                cpu_ms: Some(1_000),
                ..Proc::default()
            },
            Proc {
                pid: 21,
                ppid: 20,
                argv: sv(&["node", "mcp.js"]),
                cpu_ms: Some(50),
                ..Proc::default()
            },
            Proc {
                pid: 22,
                ppid: 20,
                argv: sv(&["/x/claude", "daemon", "run"]),
                cpu_ms: Some(300),
                ..Proc::default()
            },
            Proc {
                pid: 23,
                ppid: 22,
                argv: sv(&["/x/claude", "--bg-pty-host", "/tmp/a.sock"]),
                cpu_ms: Some(40),
                ..Proc::default()
            },
            Proc {
                pid: 24,
                ppid: 23,
                argv: sv(&["/x/versions/2.1.290", "--session-id", "s"]),
                cpu_ms: Some(9_000),
                ..Proc::default()
            },
        ];
        assert_eq!(
            tree_cpu(&table, 20),
            Some(HashMap::from([(20, 1_000), (21, 50)]))
        );
        assert_eq!(tree_cpu(&table, 24), Some(HashMap::from([(24, 9_000)])));
    }

    #[test]
    fn busy_between_two_scans_is_working_first_scan_or_reused_pid_is_idle() {
        let at = |pid: u32, cpu_ms: Option<i64>, started_at: i64| AgentProc {
            pid,
            ppid: 1,
            harness: "claude".into(),
            cwd: "".into(),
            started_at,
            tree: cpu_ms.map(|ms| HashMap::from([(pid, ms)])),
        };
        let first = scan_states(
            &HashMap::new(),
            &[
                at(41, Some(1_000), 5),
                at(42, Some(1_000), 5),
                at(43, Some(1_000), 5),
                at(44, None, 5),
            ],
            0,
        );
        assert_eq!(
            first.states,
            HashMap::from([
                (41, ScanState::Idle),
                (42, ScanState::Idle),
                (43, ScanState::Idle)
            ])
        );
        assert!(!first.next.contains_key(&44));
        let busy = (30_000.0 * BUSY_SHARE) as i64;
        let second = scan_states(
            &first.next,
            &[
                at(41, Some(1_000 + busy), 5),
                at(42, Some(1_000 + busy - 1), 5),
                at(43, Some(9_000), 6),
                at(44, None, 5),
            ],
            30_000,
        );
        assert_eq!(
            second.states,
            HashMap::from([
                (41, ScanState::Working),
                (42, ScanState::Idle),
                (43, ScanState::Idle)
            ])
        );
        assert_eq!(
            second.next.get(&43),
            Some(&CpuSample {
                tree: HashMap::from([(43, 9_000)]),
                at: 30_000,
                started_at: 6,
            })
        );
    }

    #[test]
    fn antigravitys_live_state_stays_unknown_without_transcript_evidence() {
        let p = AgentProc {
            pid: 99,
            ppid: 1,
            harness: "antigravity".into(),
            cwd: "".into(),
            started_at: 5,
            tree: Some(HashMap::from([(99, 10_000)])),
        };
        let first = scan_states(&HashMap::new(), std::slice::from_ref(&p), 0);
        let p2 = AgentProc {
            tree: Some(HashMap::from([(99, 100_000)])),
            ..p.clone()
        };
        let second = scan_states(&first.next, &[p2], 30_000);
        assert!(!second.states.contains_key(&99));
        assert!(!second.next.contains_key(&99));
        let body = scan_body(
            &[p],
            &[],
            false,
            "darwin",
            &HashMap::from([(99, ScanState::Working)]),
        );
        assert_eq!(body.procs[0].state, None);
    }

    #[test]
    fn a_child_that_ends_gives_no_cpu_back_and_one_new_counts_whole() {
        let agent = |entries: &[(u32, i64)]| AgentProc {
            pid: 41,
            ppid: 1,
            harness: "claude".into(),
            cwd: "".into(),
            started_at: 5,
            tree: Some(entries.iter().copied().collect()),
        };
        let first = scan_states(&HashMap::new(), &[agent(&[(41, 1_000), (50, 60_000)])], 0);
        let quiet = scan_states(&first.next, &[agent(&[(41, 1_100)])], 30_000);
        assert_eq!(quiet.states.get(&41), Some(&ScanState::Idle));
        let busy = scan_states(&quiet.next, &[agent(&[(41, 1_150), (60, 2_000)])], 60_000);
        assert_eq!(busy.states.get(&41), Some(&ScanState::Working));
    }

    #[test]
    fn the_post_carries_each_state_it_was_given() {
        let procs = vec![
            AgentProc {
                pid: 41,
                ppid: 1,
                harness: "claude".into(),
                cwd: "".into(),
                started_at: 5,
                tree: None,
            },
            AgentProc {
                pid: 42,
                ppid: 1,
                harness: "claude".into(),
                cwd: "".into(),
                started_at: 5,
                tree: None,
            },
        ];
        let body = scan_body(
            &procs,
            &[],
            false,
            "darwin",
            &HashMap::from([(41, ScanState::Working)]),
        );
        let states: Vec<Option<ScanState>> = body.procs.into_iter().map(|x| x.state).collect();
        assert_eq!(states, [Some(ScanState::Working), None]);
    }
}
