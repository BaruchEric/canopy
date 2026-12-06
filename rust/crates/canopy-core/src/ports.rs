//! Loopback TCP listeners (the core ports module).
//!
//! The parser and ownership helpers are pure. The listening_ports function is
//! the best-effort host read: Linux reads proc tcp tables and descriptors,
//! while other platforms use lsof.

use crate::exec::{ExecOptions, exec, which_in};
use crate::pathx::js_len;
use crate::procs::{proc_comm, proc_cwd};
use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};

/// The address family of a listener as read from proc or lsof.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AddressFamily {
    V4,
    V6,
}

/// One listening socket before it is merged by port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    pub family: AddressFamily,
    pub inode: Option<String>,
    pub pid: Option<u32>,
    pub command: Option<String>,
    pub cwd: Option<String>,
}

/// One reachable port after the v4/v6 entries have been merged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listening {
    pub port: u16,
    pub host: String,
    pub pid: Option<u32>,
    pub command: Option<String>,
    pub cwd: Option<String>,
}

fn v4_loopback_bytes(bytes: &[u8]) -> bool {
    bytes.len() == 8
        && bytes[..6].iter().all(u8::is_ascii_hexdigit)
        && bytes[6..].eq_ignore_ascii_case(b"7F")
}

fn v4_loopback(addr: &str) -> bool {
    v4_loopback_bytes(addr.as_bytes())
}

fn v6_mapped(addr: &str) -> bool {
    let bytes = addr.as_bytes();
    bytes.len() == 32
        && bytes[..24].eq_ignore_ascii_case(b"0000000000000000FFFF0000")
        && (bytes[24..].eq_ignore_ascii_case(b"00000000") || v4_loopback_bytes(&bytes[24..]))
}

/// The JavaScript parseInt(text, 16) prefix used for a proc port.
fn hex_prefix(text: &str) -> Option<u32> {
    let end = text
        .char_indices()
        .take_while(|(_, c)| c.is_ascii_hexdigit())
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    u32::from_str_radix(&text[..end], 16).ok()
}

/// Parse one proc net tcp or tcp6 table, retaining listeners on loopback,
/// wildcard, and v4-mapped loopback addresses.
pub fn parse_proc_net(text: &str, family: AddressFamily) -> Vec<Listener> {
    let mut out = Vec::new();
    for line in text.split('\n').skip(1) {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if fields.len() < 10 || fields[3] != "0A" {
            continue;
        }
        let Some((addr, port_hex)) = fields[1].split_once(':') else {
            continue;
        };
        let reachable = match family {
            AddressFamily::V4 => addr == "00000000" || v4_loopback(addr),
            AddressFamily::V6 => {
                addr == "00000000000000000000000000000000"
                    || addr == "00000000000000000000000001000000"
                    || v6_mapped(addr)
            }
        };
        if !reachable {
            continue;
        }
        let Some(port) = hex_prefix(port_hex).and_then(|n| u16::try_from(n).ok()) else {
            continue;
        };
        if port == 0 {
            continue;
        }
        out.push(Listener {
            port,
            family,
            inode: Some(fields[9].to_string()),
            pid: None,
            command: None,
            cwd: None,
        });
    }
    out
}

/// Parse lsof TCP LISTEN output, keeping only loopback and wildcard
/// addresses.
pub fn parse_lsof_listen(text: &str) -> Vec<Listener> {
    let mut out = Vec::new();
    let mut pid = None;
    let mut command = None;
    for line in text.split('\n') {
        let mut chars = line.chars();
        let Some(tag) = chars.next() else {
            continue;
        };
        let value = &line[tag.len_utf8()..];
        match tag {
            'p' => {
                pid = value.parse::<u32>().ok();
                command = None;
            }
            'c' => command = Some(value.to_string()),
            'n' => {
                let Some((addr, port_text)) = value.rsplit_once(':') else {
                    continue;
                };
                let family = if addr == "*"
                    || addr == "127.0.0.1"
                    || addr.starts_with("127.")
                    || addr == "localhost"
                {
                    AddressFamily::V4
                } else if addr == "[::1]" || addr == "[::]" {
                    AddressFamily::V6
                } else {
                    continue;
                };
                let Ok(port) = port_text.parse::<u16>() else {
                    continue;
                };
                out.push(Listener {
                    port,
                    family,
                    inode: None,
                    pid,
                    command: command.clone(),
                    cwd: None,
                });
            }
            _ => {}
        }
    }
    out
}

/// Parse lsof process working-directory output.
pub fn parse_lsof_cwd(text: &str) -> HashMap<u32, String> {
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

/// Find lsof on a supplied PATH, or on the process PATH when None, with the
/// same /usr/sbin fallback as Bun.
pub fn lsof_bin(path: Option<&str>) -> String {
    which_in("lsof", path).unwrap_or_else(|| "/usr/sbin/lsof".into())
}

/// Merge one entry per port, preferring v4 as the dial address and filling
/// missing process fields from the other family entry.
pub fn merge_listeners(listeners: &[Listener]) -> Vec<Listening> {
    let mut sorted = listeners.to_vec();
    sorted.sort_by_key(|listener| listener.family);
    let mut by = IndexMap::<u16, Listening>::new();
    for listener in sorted {
        let Some(have) = by.get_mut(&listener.port) else {
            by.insert(
                listener.port,
                Listening {
                    port: listener.port,
                    host: match listener.family {
                        AddressFamily::V4 => "127.0.0.1".into(),
                        AddressFamily::V6 => "[::1]".into(),
                    },
                    pid: listener.pid,
                    command: listener.command.filter(|value| !value.is_empty()),
                    cwd: listener.cwd.filter(|value| !value.is_empty()),
                },
            );
            continue;
        };
        if have.pid.is_none() {
            have.pid = listener.pid;
        }
        if (have.command.is_none() || have.command.as_deref() == Some(""))
            && listener.command.as_deref().is_some_and(|s| !s.is_empty())
        {
            have.command = listener.command;
        }
        if (have.cwd.is_none() || have.cwd.as_deref() == Some(""))
            && listener.cwd.as_deref().is_some_and(|s| !s.is_empty())
        {
            have.cwd = listener.cwd;
        }
    }
    let mut out = by.into_values().collect::<Vec<_>>();
    out.sort_by_key(|listener| listener.port);
    out
}

/// A light repository path used by repo_of_cwd.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoPath {
    pub id: String,
    pub path: String,
}

impl RepoPath {
    pub fn new(id: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            path: path.into(),
        }
    }
}

/// The deepest repository whose path contains cwd.
pub fn repo_of_cwd(cwd: Option<&str>, repos: &[RepoPath]) -> Option<String> {
    let cwd = cwd.filter(|cwd| !cwd.is_empty())?;
    let mut best = None;
    let mut best_len = 0;
    for repo in repos {
        let path = repo.path.trim_end_matches('/');
        let length = js_len(path);
        if (cwd == path || cwd.starts_with(&format!("{path}/")))
            && (best.is_none() || length > best_len)
        {
            best_len = length;
            best = Some(repo.id.clone());
        }
    }
    best
}

fn under(cwd: Option<&str>, dir: &str) -> bool {
    let Some(cwd) = cwd else {
        return false;
    };
    cwd == dir || cwd.starts_with(&format!("{dir}/"))
}

const NEVER_HTTP: &[&str] = &[
    "adb",
    "postgres",
    "mysqld",
    "mariadbd",
    "mongod",
    "redis-server",
    "memcached",
];

/// Whether a listener could be an HTTP server, based only on its command.
pub fn may_serve_http(command: Option<&str>) -> bool {
    command.is_none_or(|command| !NEVER_HTTP.contains(&command))
}

/// The lowest HTTP-capable port held by a process whose cwd is below dir.
pub fn port_under(listeners: &[Listening], dir: &str) -> Option<u16> {
    listeners
        .iter()
        .filter(|listener| under(listener.cwd.as_deref(), dir))
        .filter(|listener| may_serve_http(listener.command.as_deref()))
        .map(|listener| listener.port)
        .min()
}

/// A branch tree used by tree_of_port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeFolder {
    pub repo_id: String,
    pub dir: String,
    pub branch: String,
    pub task: Option<String>,
    pub ports: Vec<u16>,
}

impl TreeFolder {
    pub fn new(
        repo_id: impl Into<String>,
        dir: impl Into<String>,
        branch: impl Into<String>,
    ) -> Self {
        Self {
            repo_id: repo_id.into(),
            dir: dir.into(),
            branch: branch.into(),
            task: None,
            ports: Vec::new(),
        }
    }
}

/// The tree a port belongs to, if it is held or its process cwd is below it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortTree {
    pub repo: String,
    pub name: String,
}

pub fn tree_of_port(port: u16, cwd: Option<&str>, trees: &[TreeFolder]) -> Option<PortTree> {
    let tree = trees
        .iter()
        .find(|tree| tree.ports.contains(&port))
        .or_else(|| trees.iter().find(|tree| under(cwd, &tree.dir)))?;
    Some(PortTree {
        repo: tree.repo_id.clone(),
        name: match tree.task.as_deref() {
            Some(task) => format!("{task} · {}", tree.branch),
            None => tree.branch.clone(),
        },
    })
}

fn whole_lines(text: &str) -> &str {
    text.get(..text.rfind('\n').map_or(0, |i| i + 1))
        .unwrap_or("")
}

async fn proc_listeners() -> Vec<Listener> {
    let mut listeners = Vec::new();
    for (file, family) in [
        ("/proc/net/tcp", AddressFamily::V4),
        ("/proc/net/tcp6", AddressFamily::V6),
    ] {
        if let Ok(text) = tokio::fs::read_to_string(file).await {
            listeners.extend(parse_proc_net(&text, family));
        }
    }
    if listeners.is_empty() {
        return listeners;
    }
    // Like the TypeScript Map, the last listener with a repeated inode wins.
    let want = listeners
        .iter()
        .enumerate()
        .filter_map(|(index, listener)| {
            let inode = listener.inode.as_deref()?;
            (inode != "0").then_some((format!("socket:[{inode}]"), index))
        })
        .collect::<HashMap<_, _>>();
    let Ok(mut pids) = tokio::fs::read_dir("/proc").await else {
        return listeners;
    };
    while let Ok(Some(entry)) = pids.next_entry().await {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(mut fds) = tokio::fs::read_dir(format!("/proc/{pid}/fd")).await else {
            continue;
        };
        let mut mine = Vec::new();
        while let Ok(Some(fd)) = fds.next_entry().await {
            let Ok(target) = tokio::fs::read_link(fd.path()).await else {
                continue;
            };
            if let Some(index) = want.get(target.to_string_lossy().as_ref()) {
                mine.push(*index);
            }
        }
        if mine.is_empty() {
            continue;
        }
        let (cwd, command) = tokio::task::spawn_blocking(move || (proc_cwd(pid), proc_comm(pid)))
            .await
            .unwrap_or((None, None));
        for index in mine {
            let listener = &mut listeners[index];
            listener.pid = Some(pid);
            if command
                .as_deref()
                .is_some_and(|command| !command.is_empty())
            {
                listener.command = command.clone();
            }
            if cwd.is_some() {
                listener.cwd = cwd.clone();
            }
        }
    }
    listeners
}

async fn lsof_listeners() -> Vec<Listener> {
    let bin = lsof_bin(None);
    async fn run_lsof(bin: &str, args: &[&str]) -> String {
        let mut command = Vec::with_capacity(args.len() + 1);
        command.push(bin);
        command.extend(args);
        let result = exec(
            &command,
            &ExecOptions {
                timeout_ms: Some(2_000),
                ..ExecOptions::default()
            },
        )
        .await;
        whole_lines(&result.stdout).to_string()
    }
    let text = run_lsof(&bin, &["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpcn"]).await;
    let mut listeners = parse_lsof_listen(&text);
    let mut pids = Vec::new();
    let mut seen = HashSet::new();
    for listener in &listeners {
        if let Some(pid) = listener.pid
            && seen.insert(pid)
        {
            pids.push(pid);
        }
    }
    if !pids.is_empty() {
        let joined = pids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let cwd_text = run_lsof(&bin, &["-a", "-d", "cwd", "-p", &joined, "-Fpn"]).await;
        let cwds = parse_lsof_cwd(&cwd_text);
        for listener in &mut listeners {
            if let Some(pid) = listener.pid {
                listener.cwd = cwds.get(&pid).cloned();
            }
        }
    }
    listeners
}

/// Every loopback-reachable listener, best effort, with process metadata when
/// the current user can read it.
pub async fn listening_ports() -> Vec<Listening> {
    let listeners = if cfg!(target_os = "linux") {
        proc_listeners().await
    } else {
        lsof_listeners().await
    };
    merge_listeners(&listeners)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    const HEAD: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode";

    fn row(addr: &str, state: &str, inode: &str) -> String {
        format!(
            "   0: {addr} 00000000:0000 {state} 00000000:00000000 00:00000000 00000000  1000        0 {inode} 1 0000000000000000 100 0 0 10 0"
        )
    }

    #[test]
    fn proc_net_keeps_loopback_and_wildcard_listeners() {
        let rows = [
            HEAD.to_string(),
            row("0100007F:1435", "0A", "111"),
            row("00000000:0BB8", "0A", "222"),
            row("0A00000A:1F90", "0A", "333"),
            row("0100007F:1436", "01", "444"),
        ];
        let text = rows.join("\n");
        assert_eq!(
            parse_proc_net(&text, AddressFamily::V4)
                .into_iter()
                .map(|listener| listener.port)
                .collect::<Vec<_>>(),
            [5173, 3000]
        );
    }

    #[test]
    fn proc_net_reads_v6_loopback_wildcard_and_mapped_loopback() {
        let rows = [
            HEAD.to_string(),
            row("00000000000000000000000001000000:1435", "0A", "1"),
            row("00000000000000000000000000000000:0050", "0A", "2"),
            row("0000000000000000FFFF00000100007F:1F90", "0A", "3"),
            row("B80D0120000000000000000001000000:1F91", "0A", "4"),
        ];
        let text = rows.join("\n");
        assert_eq!(
            parse_proc_net(&text, AddressFamily::V6)
                .into_iter()
                .map(|listener| listener.port)
                .collect::<Vec<_>>(),
            [5173, 80, 8080]
        );
    }

    #[test]
    fn lsof_listeners_keeps_processes_and_loopback_addresses() {
        let text =
            "p501\ncnode\nn127.0.0.1:5173\nn[::1]:5173\nn192.168.1.4:9\np77\ncbun\nn*:3000\n";
        let got = parse_lsof_listen(text);
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].port, 5173);
        assert_eq!(got[0].family, AddressFamily::V4);
        assert_eq!(got[0].pid, Some(501));
        assert_eq!(got[0].command.as_deref(), Some("node"));
        assert_eq!(got[1].family, AddressFamily::V6);
        assert_eq!(got[2].port, 3000);
        assert_eq!(got[2].pid, Some(77));
    }

    #[test]
    fn lsof_cwd_reads_pids() {
        assert_eq!(
            parse_lsof_cwd("p501\nfcwd\nn/Users/e/dev/app\np77\nfcwd\nn/tmp\n"),
            HashMap::from([(501, "/Users/e/dev/app".into()), (77, "/tmp".into())])
        );
    }

    #[test]
    fn lsof_bin_uses_path_or_usr_sbin_fallback() {
        let root = std::env::temp_dir().join(format!("canopy-lsof-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("lsof");
        fs::write(&path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let path_text = path.to_string_lossy().into_owned();
        assert_eq!(
            lsof_bin(Some(&format!("/nowhere-at-all:{}", root.display()))),
            path_text
        );
        assert_eq!(lsof_bin(Some("/nowhere-at-all")), "/usr/sbin/lsof");
        assert_eq!(lsof_bin(Some("")), "/usr/sbin/lsof");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn merge_listeners_is_v4_first_and_fills_fields() {
        let merged = merge_listeners(&[
            Listener {
                port: 5173,
                family: AddressFamily::V6,
                inode: None,
                pid: Some(9),
                command: Some("node".into()),
                cwd: Some("/r".into()),
            },
            Listener {
                port: 5173,
                family: AddressFamily::V4,
                inode: None,
                pid: None,
                command: None,
                cwd: None,
            },
            Listener {
                port: 80,
                family: AddressFamily::V6,
                inode: None,
                pid: None,
                command: None,
                cwd: None,
            },
        ]);
        assert_eq!(merged[0].port, 80);
        assert_eq!(merged[0].host, "[::1]");
        assert_eq!(merged[1].port, 5173);
        assert_eq!(merged[1].host, "127.0.0.1");
        assert_eq!(merged[1].pid, Some(9));
        assert_eq!(merged[1].command.as_deref(), Some("node"));
        assert_eq!(merged[1].cwd.as_deref(), Some("/r"));
    }

    #[test]
    fn repo_of_cwd_chooses_deepest_path() {
        let repos = vec![
            RepoPath::new("app", "/dev/app"),
            RepoPath::new("app/sub", "/dev/app/sub"),
            RepoPath::new("apple", "/dev/apple"),
        ];
        assert_eq!(repo_of_cwd(Some("/dev/app"), &repos), Some("app".into()));
        assert_eq!(
            repo_of_cwd(Some("/dev/app/web"), &repos),
            Some("app".into())
        );
        assert_eq!(
            repo_of_cwd(Some("/dev/app/sub/x"), &repos),
            Some("app/sub".into())
        );
        assert_eq!(repo_of_cwd(Some("/dev/apple2"), &repos), None);
        assert_eq!(repo_of_cwd(None, &repos), None);
    }

    #[test]
    fn may_serve_http_excludes_known_non_http_daemons() {
        assert!(!may_serve_http(Some("adb")));
        assert!(!may_serve_http(Some("postgres")));
        assert!(!may_serve_http(Some("redis-server")));
        assert!(may_serve_http(Some("bun")));
        assert!(may_serve_http(Some("node")));
        assert!(may_serve_http(None));
    }

    fn listening(port: u16, cwd: &str, command: &str) -> Listening {
        Listening {
            port,
            host: "127.0.0.1".into(),
            pid: None,
            command: Some(command.into()),
            cwd: Some(cwd.into()),
        }
    }

    #[test]
    fn port_under_chooses_lowest_http_port_under_folder() {
        let listeners = vec![
            listening(3000, "/w/a-other", "node"),
            listening(5174, "/w/a/ui", "node"),
            listening(5173, "/w/a", "node"),
            listening(5037, "/w/a", "adb"),
        ];
        assert_eq!(port_under(&listeners, "/w/a"), Some(5173));
        assert_eq!(port_under(&listeners, "/w/none"), None);
    }

    #[test]
    fn tree_of_port_prefers_held_port_then_cwd() {
        let mut first = TreeFolder::new("r", "/w/a", "run/a");
        first.task = Some("dev".into());
        first.ports = vec![7901];
        let trees = vec![first, TreeFolder::new("r", "/w/b", "run/b")];
        assert_eq!(
            tree_of_port(7901, None, &trees),
            Some(PortTree {
                repo: "r".into(),
                name: "dev · run/a".into()
            })
        );
        assert_eq!(
            tree_of_port(5173, Some("/w/a/ui"), &trees),
            Some(PortTree {
                repo: "r".into(),
                name: "dev · run/a".into()
            })
        );
        assert_eq!(
            tree_of_port(5173, Some("/w/b"), &trees),
            Some(PortTree {
                repo: "r".into(),
                name: "run/b".into()
            })
        );
        assert_eq!(tree_of_port(5173, Some("/w/bb"), &trees), None);
        assert_eq!(tree_of_port(22, None, &trees), None);
    }
}
