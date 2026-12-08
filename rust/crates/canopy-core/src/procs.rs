//! The processes under a shell's pane (`src/core/procs.ts`), for telling
//! which agent it runs when what tmux says is not enough: a bun-installed
//! codex runs as `node`, so its pane's command and title name no harness, and
//! only the argv of the process under the shell does. Linux reads `/proc`
//! (canopy shares the shells container's pid namespace on the mini, so it sees
//! their processes); a Mac asks `ps`. The parsers and the walk are pure and
//! tested; the reads are best effort and come back empty rather than fail.

use crate::js::round;
use crate::keep::agent_in;
use crate::pathx::{js_trim, js_ws};
use crate::shellname::is_shell_command;
use crate::tmux::PaneInfo;
use regex::Regex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::LazyLock;

/// One process off the table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub argv: Vec<String>,
    /// the kernel's name for it (`/proc/<pid>/stat`'s, or `ps -o comm`'s,
    /// which on a Mac is the executable's path), when it was read
    pub comm: Option<String>,
    /// the one-letter state (`Z` for a zombie), on Linux
    pub state: Option<String>,
    /// when it started, unix ms, when it could be told
    pub started_at: Option<i64>,
    /// the CPU time it has used so far, user and system, in ms, when read
    pub cpu_ms: Option<i64>,
}

/// Fields extracted from `/proc/<pid>/stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatFields {
    pub comm: String,
    pub state: String,
    pub ppid: u32,
    /// user + system CPU time in clock ticks (fields 14 and 15 added)
    pub cpu: Option<u64>,
    /// start time in clock ticks after boot (field 22)
    pub start: Option<u64>,
}

/// how many processes under a pane are looked at, at most
pub const TREE_CAP: usize = 64;

/// clock ticks a second in `/proc/<pid>/stat` (USER_HZ, 100 on every
/// Linux canopy runs on)
pub const CLOCK_TICKS: u64 = 100;

/// The ppid out of a `/proc/<pid>/stat` line: the field after the state,
/// which comes after the command in parens, and the command may itself hold
/// spaces and parens, so the split starts at the last one.
pub fn parse_stat_ppid(stat: &str) -> Option<u32> {
    let close = stat.rfind(')')?;
    let rest = stat.get(close + 2..)?;
    js_trim(rest.split(' ').nth(1)?).parse::<u32>().ok()
}

/// The `/proc/<pid>/stat` fields the process table keeps: the command
/// (in parens, and it may hold spaces and parens itself), the state letter
/// after it, the ppid, the CPU time used in clock ticks (utime and stime,
/// fields 14 and 15, added) and the start time in clock ticks after boot
/// (field 22). `None` for a line that is not one.
pub fn parse_stat(stat: &str) -> Option<StatFields> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    if close < open {
        return None;
    }
    let rest: Vec<&str> = stat.get(close + 2..)?.split(' ').collect();
    let ppid = js_trim(rest.get(1).copied()?).parse::<u32>().ok()?;
    let parse_u64 = |i: usize| -> Option<u64> {
        let s = js_trim(rest.get(i).copied()?);
        if s.is_empty() {
            return None;
        }
        s.parse::<u64>().ok()
    };
    let cpu = match (parse_u64(11), parse_u64(12)) {
        (Some(u), Some(s)) => Some(u.saturating_add(s)),
        _ => None,
    };
    let start = parse_u64(19);
    Some(StatFields {
        comm: stat[open + 1..close].to_string(),
        state: rest.first().copied().unwrap_or("").to_string(),
        ppid,
        cpu,
        start,
    })
}

static BTIME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^btime[ \t]+(\d+)[ \t\r]*$").unwrap());

/// The boot time out of `/proc/stat`, unix seconds: its `btime` line. A
/// container reads the host's, which is what its processes' start ticks
/// count from.
pub fn parse_boot_time(text: &str) -> Option<i64> {
    BTIME_RE
        .captures(text)?
        .get(1)?
        .as_str()
        .parse::<i64>()
        .ok()
}

/// a stat start time as unix ms, off the boot time (with `CLOCK_TICKS`)
pub fn tick_time(boot_secs: i64, ticks: u64) -> i64 {
    tick_time_hz(boot_secs, ticks, CLOCK_TICKS)
}

/// a stat start time as unix ms, off the boot time with a custom `hz`
pub fn tick_time_hz(boot_secs: i64, ticks: u64, hz: u64) -> i64 {
    round((boot_secs as f64) * 1000.0 + ((ticks as f64) * 1000.0) / (hz as f64)) as i64
}

/// `/proc/<pid>/cmdline`: NUL-separated words, none for a kernel thread.
pub fn parse_cmdline(raw: &str) -> Vec<String> {
    raw.split('\0')
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

static PS_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(\d+)\s+(\d+)\s+(.*)$").unwrap());

/// `ps -axo pid=,ppid=,args=`: one process a line. The args are split on
/// spaces, which is enough for the program and script words read here.
pub fn parse_ps(text: &str) -> Vec<Proc> {
    let mut out = vec![];
    for line in text.split('\n') {
        let Some(caps) = PS_LINE_RE.captures(line) else {
            continue;
        };
        let (Ok(pid), Ok(ppid)) = (caps[1].parse::<u32>(), caps[2].parse::<u32>()) else {
            continue;
        };
        let args = js_trim(&caps[3]);
        let argv = args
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
            started_at: None,
            cpu_ms: None,
        });
    }
    out
}

/// The processes under `root`, root first, each before its children, at
/// most `cap` of them. A root that has gone still has its children walked.
pub fn descendants(procs: &[Proc], root: u32, cap: usize) -> Vec<Proc> {
    let mut kids: HashMap<u32, Vec<&Proc>> = HashMap::new();
    for p in procs {
        kids.entry(p.ppid).or_default().push(p);
    }
    let mut queue: VecDeque<&Proc> = match procs.iter().find(|p| p.pid == root) {
        Some(p) => VecDeque::from([p]),
        None => kids.get(&root).cloned().unwrap_or_default().into(),
    };
    let mut out = vec![];
    let mut seen = HashSet::new();
    while out.len() < cap {
        let Some(p) = queue.pop_front() else { break };
        if !seen.insert(p.pid) {
            continue;
        }
        out.push(p.clone());
        for k in kids.get(&p.pid).into_iter().flatten() {
            queue.push_back(k);
        }
    }
    out
}

/// Every process `/proc` shows: pid, ppid, argv, and off the same stat read
/// its comm, state, CPU time and start (as unix ms when the boot time reads).
pub fn linux_procs() -> Vec<Proc> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return vec![];
    };
    let boot = std::fs::read_to_string("/proc/stat")
        .ok()
        .and_then(|s| parse_boot_time(&s));
    dir.flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let f = parse_stat(&stat)?;
            let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            Some(Proc {
                pid,
                ppid: f.ppid,
                argv: parse_cmdline(&String::from_utf8_lossy(&cmd)),
                comm: Some(f.comm),
                state: Some(f.state),
                started_at: boot.zip(f.start).map(|(b, s)| tick_time(b, s)),
                cpu_ms: f
                    .cpu
                    .map(|c| ((c as f64) * 1000.0 / (CLOCK_TICKS as f64)) as i64),
            })
        })
        .collect()
}

/// A process's working folder off `/proc`, `None` when it cannot be read
/// (another user's, or gone). Shared by the ports list and the scan.
pub fn proc_cwd(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

/// A process's environment off `/proc`, as `NAME=value` words; none when it
/// cannot be read (another user's, or gone).
pub fn proc_environ(pid: u32) -> Vec<String> {
    std::fs::read(format!("/proc/{pid}/environ"))
        .ok()
        .map(|b| parse_cmdline(&String::from_utf8_lossy(&b)))
        .unwrap_or_default()
}

/// a process's comm off `/proc`, trimmed
pub fn proc_comm(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| js_trim(&s).to_string())
}

fn ps_procs() -> Vec<Proc> {
    std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,args="])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| parse_ps(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}

/// every process on this machine: `/proc` on Linux, `ps` elsewhere
pub fn all_procs() -> Vec<Proc> {
    if cfg!(target_os = "linux") {
        linux_procs()
    } else {
        ps_procs()
    }
}

/// the argv of every process under `root` on this machine
pub fn process_tree(root: u32) -> Vec<Vec<String>> {
    descendants(&all_procs(), root, TREE_CAP)
        .into_iter()
        .map(|p| p.argv)
        .collect()
}

/// The agent a pane runs: what tmux says, and when that names nothing and
/// the pane is not at a shell prompt, the argv under it.
pub async fn pane_agent(pane: &PaneInfo) -> Option<&'static str> {
    let quick = agent_in(&pane.command, &pane.title, &[]);
    if quick.is_some() || is_shell_command(&pane.command) {
        return quick;
    }
    let Some(pid) = pane.pid else {
        return quick;
    };
    let tree = tokio::task::spawn_blocking(move || process_tree(pid))
        .await
        .unwrap_or_default();
    agent_in(&pane.command, &pane.title, &tree)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, ppid: u32, argv: &[&str]) -> Proc {
        Proc {
            pid,
            ppid,
            argv: argv.iter().map(|s| s.to_string()).collect(),
            ..Proc::default()
        }
    }

    // reading the process table
    #[test]
    fn a_stat_lines_ppid_whatever_the_commands_name_holds() {
        assert_eq!(
            parse_stat_ppid("4242 (node) S 4200 4242 4200 34816 4242 4194304 0 0"),
            Some(4200)
        );
        assert_eq!(
            parse_stat_ppid("77 (my (odd) name) R 1 77 77 0 -1"),
            Some(1)
        );
        assert_eq!(parse_stat_ppid("garbage"), None);
        assert_eq!(parse_stat_ppid("5 (x) S notanumber"), None);
    }

    #[test]
    fn a_stat_lines_comm_state_ppid_cpu_and_start_whatever_the_comm_holds() {
        assert_eq!(
            parse_stat(
                "41 (claude) S 40 41 40 34816 41 4194304 0 0 0 0 0 0 0 0 20 0 12 0 360000 900000000 90000 18446744073709551615"
            ),
            Some(StatFields {
                comm: "claude".into(),
                state: "S".into(),
                ppid: 40,
                cpu: Some(0),
                start: Some(360_000),
            })
        );
        assert_eq!(
            parse_stat("77 (my (odd) name) R 1 77 77 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 42 0 0"),
            Some(StatFields {
                comm: "my (odd) name".into(),
                state: "R".into(),
                ppid: 1,
                cpu: Some(0),
                start: Some(42),
            })
        );
        assert_eq!(
            parse_stat("9 (busy) R 1 9 9 0 -1 0 0 0 0 0 150 25 0 0 20 0 1 0 42 0 0")
                .and_then(|s| s.cpu),
            Some(175)
        );
        assert_eq!(parse_stat("5 (short) S 1 5").and_then(|s| s.start), None);
        assert_eq!(parse_stat("5 (short) S 1 5").and_then(|s| s.cpu), None);
        assert_eq!(parse_stat("garbage"), None);
    }

    #[test]
    fn the_boot_time_and_a_start_in_ticks_as_unix_ms() {
        let proc_stat = "cpu  1 2 3 4\nintr 99\nctxt 12\nbtime 1790000000\nprocesses 900\n";
        assert_eq!(parse_boot_time(proc_stat), Some(1_790_000_000));
        assert_eq!(parse_boot_time("cpu 1 2\n"), None);
        assert_eq!(
            tick_time(1_790_000_000, 360_000),
            1_790_000_000_000 + 3_600_000
        );
    }

    #[test]
    fn a_cmdlines_words_and_none_for_a_kernel_thread() {
        assert_eq!(
            parse_cmdline("node\0/x/@openai/codex/bin/codex.js\0--no-daemon\0"),
            ["node", "/x/@openai/codex/bin/codex.js", "--no-daemon"]
        );
        assert_eq!(parse_cmdline(""), Vec::<String>::new());
    }

    #[test]
    fn ps_lines_on_a_mac() {
        assert_eq!(
            parse_ps(
                "  101     1 /bin/zsh -l\n  202   101 node /usr/local/lib/node_modules/@openai/codex/bin/codex.js\nbad line\n"
            ),
            [
                proc(101, 1, &["/bin/zsh", "-l"]),
                proc(
                    202,
                    101,
                    &[
                        "node",
                        "/usr/local/lib/node_modules/@openai/codex/bin/codex.js"
                    ]
                ),
            ]
        );
    }

    fn table() -> Vec<Proc> {
        vec![
            proc(1, 0, &["init"]),
            proc(10, 1, &["-bash"]),
            proc(11, 10, &["node", "codex.js"]),
            proc(12, 11, &["codex-native"]),
            proc(20, 1, &["other"]),
        ]
    }

    fn pids(ps: Vec<Proc>) -> Vec<u32> {
        ps.into_iter().map(|p| p.pid).collect()
    }

    // the processes under a pane
    #[test]
    fn the_root_first_then_each_before_its_children_nothing_from_beside_it() {
        assert_eq!(pids(descendants(&table(), 10, TREE_CAP)), [10, 11, 12]);
        assert_eq!(pids(descendants(&table(), 20, TREE_CAP)), [20]);
    }

    #[test]
    fn a_root_that_has_gone_still_has_its_children_looked_at_and_the_walk_is_capped() {
        let gone: Vec<Proc> = table().into_iter().filter(|p| p.pid != 10).collect();
        assert_eq!(pids(descendants(&gone, 10, TREE_CAP)), [11, 12]);
        assert_eq!(pids(descendants(&table(), 1, 2)), [1, 10]);
        assert_eq!(
            pids(descendants(&table(), 999, TREE_CAP)),
            Vec::<u32>::new()
        );
    }

    #[test]
    fn this_process_is_on_the_table_with_its_own_argv() {
        let me = std::process::id();
        let all = all_procs();
        assert!(all.iter().any(|p| p.pid == me && !p.argv.is_empty()));
    }

    #[tokio::test]
    async fn pane_agent_reads_command_and_skips_shells() {
        let claude = PaneInfo {
            command: "claude".into(),
            title: "".into(),
            fullscreen: true,
            pid: None,
        };
        assert_eq!(pane_agent(&claude).await, Some("claude"));
        let shell = PaneInfo {
            command: "zsh".into(),
            title: "claude".into(),
            fullscreen: false,
            pid: Some(std::process::id()),
        };
        assert_eq!(pane_agent(&shell).await, None);
    }
}
