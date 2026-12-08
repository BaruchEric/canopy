//! Reading one machine for the kit (`src/core/kitscan.ts`): one POSIX sh
//! script through `on_host`, so a local machine and an ssh one read the same
//! way.

use crate::exec::{ExecOptions, on_host};
use crate::kit::{
    KitEntry, KitEntryKind, KitManifest, KitMcpEntry, KitMcpFileSeen, KitMcpFormat, KitMcpOwned,
    KitMcpSeen, KitSeen, KitSeenTarget, KitStoreState, KitToolSeen, SKILL_NAME, TOOL_TIMEOUT_S,
    mcp_targets, source_path, targets_for,
};
use crate::kitmcp::{HostRun, OWNED_FILE, STAT_FN, codex_blocks, codex_servers};
use crate::pathx::{js_trim, locale_cmp};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

pub const KIT_FILE: &str = ".canopy-kit.json";
const SCAN_TIMEOUT: u64 = 30_000;
const FETCH_TIMEOUT: u64 = 20_000;

const EXP: &str = r#"exp() { case $1 in "~") printf %s "$HOME";; "~/"*) printf '%s/%s' "$HOME" "$(printf %s "$1" | cut -c3-)";; *) printf %s "$1";; esac; }"#;

fn fetch_script() -> String {
    format!("{EXP}\necho up\ncd \"$(exp \"$1\")\" && git fetch -q origin")
}

pub fn scan_script() -> String {
    format!(
        r#"{EXP}
list() {{
  for p in "$2"/*; do
    [ -e "$p" ] || [ -L "$p" ] || continue
    n=$(basename "$p")
    if [ -L "$p" ]; then printf 'E\t%s\t%s\tlink\t%s\n' "$1" "$n" "$(readlink "$p")"
    elif [ -d "$p" ]; then printf 'E\t%s\t%s\tdir\t\n' "$1" "$n"
    else printf 'E\t%s\t%s\tfile\t\n' "$1" "$n"; fi
  done
}}
placed() {{ [ -f "$2/{KIT_FILE}" ] && printf 'P\t%s\t%s\n' "$1" "$(tr -d '\n' < "$2/{KIT_FILE}")"; return 0; }}
store=$(exp "$1"); shift
printf 'H\t%s\n' "$HOME"
gitq() {{ out=$(git -C "$store" "$@" 2>/dev/null) && return 0; printf 'X\t%s\n' "$(git -C "$store" "$@" 2>&1 >/dev/null | grep -v '^$' | head -n 1)"; return 1; }}
if [ -d "$store/.git" ]; then
  if gitq ls-files -- skills; then
    k=$out
    if gitq status --porcelain=v2 --branch; then
      printf '%s\n' "$k" | cut -d/ -f2 | sort -u | while IFS= read -r l; do [ -n "$l" ] && printf 'K\t%s\n' "$l"; done
      printf '%s\n' "$out" | while IFS= read -r l; do [ -n "$l" ] && printf 'G\t%s\n' "$l"; done
    fi
  fi
else
  printf 'N\n'
fi
while [ $# -gt 0 ]; do
  case $1 in
    t) a=$2; d=$(exp "$3"); shift 3
       pe=0; [ -d "$(dirname "$d")" ] && pe=1
       if [ -d "$d" ]; then printf 'D\t%s\t%s\t1\t%s\n' "$a" "$d" "$pe"; list "$a" "$d"; placed "$a" "$d"
       else printf 'D\t%s\t%s\t0\t%s\n' "$a" "$d" "$pe"; fi ;;
    s) if [ -e "$3" ]; then printf 'R\t%s\t1\n' "$2"; else printf 'R\t%s\t0\n' "$2"; fi; shift 3 ;;
    *) shift ;;
  esac
done
"#
    )
}

fn store_dir(skills: &str) -> String {
    let trimmed = skills.trim_end_matches('/');
    trimmed
        .strip_suffix("/skills")
        .unwrap_or(skills)
        .to_string()
}

pub fn scan_args(kit: &KitManifest, machine: &str, dev: &str) -> Vec<String> {
    let ts = targets_for(kit, machine);
    let mut args = vec![store_dir(&ts[0].skills)];
    for t in &ts {
        args.push("t".into());
        args.push(t.agent.clone());
        args.push(t.skills.clone());
    }
    for (name, o) in &kit.only {
        if let Some(src) = o.source.as_deref()
            && let Some(p) = source_path(src, dev)
        {
            args.push("s".into());
            args.push(name.clone());
            args.push(p);
        }
    }
    args
}

static BRANCH_AB_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\+(\d+) -(\d+)").unwrap());
static UP_LINE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^up$").unwrap());

pub fn parse_scan(machine: &str, stdout: &str, at: i64) -> KitSeen {
    let mut home = String::new();
    let mut tracked = Vec::new();
    let mut branch: Option<String> = None;
    let mut ahead = 0i64;
    let mut behind = 0i64;
    let mut dirty = 0i64;
    let mut checkout = true;
    let mut git_error: Option<String> = None;
    let mut targets: Vec<KitSeenTarget> = Vec::new();
    let mut sources: BTreeMap<String, bool> = BTreeMap::new();

    for line in stdout.split('\n') {
        let f: Vec<&str> = line.split('\t').collect();
        match f.first().copied().unwrap_or("") {
            "H" => home = f.get(1).copied().unwrap_or("").to_string(),
            "N" => checkout = false,
            "X" => {
                let joined = f[1..].join("\t");
                let msg = js_trim(&joined);
                git_error = Some(if msg.is_empty() {
                    "git failed".into()
                } else {
                    msg.to_string()
                });
            }
            "K" => {
                let name = f.get(1).copied().unwrap_or("");
                if SKILL_NAME.is_match(name) {
                    tracked.push(name.to_string());
                }
            }
            "G" => {
                let g = f[1..].join("\t");
                if let Some(b) = g.strip_prefix("# branch.head ") {
                    branch = Some(b.to_string());
                } else if g.starts_with("# branch.ab ") {
                    if let Some(caps) = BRANCH_AB_RE.captures(&g) {
                        ahead = caps
                            .get(1)
                            .and_then(|m| m.as_str().parse().ok())
                            .unwrap_or(0);
                        behind = caps
                            .get(2)
                            .and_then(|m| m.as_str().parse().ok())
                            .unwrap_or(0);
                    }
                } else if !g.starts_with('#') && !js_trim(&g).is_empty() {
                    dirty += 1;
                }
            }
            "D" if f.len() >= 5 => {
                targets.push(KitSeenTarget {
                    agent: f[1].to_string(),
                    dir: f[2].to_string(),
                    exists: f[3] == "1",
                    parent_exists: f[4] == "1",
                    entries: Vec::new(),
                    placed: BTreeMap::new(),
                    adopted_from: None,
                });
            }
            "E" if f.len() >= 4 => {
                let agent = f[1];
                let name = f[2];
                if let Some(kind) = KitEntryKind::parse(f[3])
                    && SKILL_NAME.is_match(name)
                    && let Some(t) = targets.iter_mut().find(|t| t.agent == agent)
                {
                    t.entries.push(KitEntry {
                        name: name.to_string(),
                        kind,
                        link: (kind == KitEntryKind::Link)
                            .then(|| f.get(4).copied().unwrap_or("").to_string()),
                    });
                }
            }
            "P" if f.len() >= 3 => {
                let agent = f[1];
                if let Some(t) = targets.iter_mut().find(|t| t.agent == agent)
                    && let Ok(Value::Object(j)) = serde_json::from_str::<Value>(&f[2..].join("\t"))
                {
                    if let Some(Value::Object(placed)) = j.get("placed") {
                        t.placed = placed
                            .iter()
                            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                            .collect();
                    }
                    if let Some(Value::Object(adopted)) = j.get("adoptedFrom") {
                        t.adopted_from = Some(
                            adopted
                                .iter()
                                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                                .collect(),
                        );
                    }
                }
            }
            "R" if f.len() >= 3 => {
                sources.insert(f[1].to_string(), f[2] == "1");
            }
            _ => {}
        }
    }

    for t in &mut targets {
        t.entries.sort_by(|a, b| locale_cmp(&a.name, &b.name));
    }
    if let Some(err) = git_error {
        return KitSeen {
            machine: machine.to_string(),
            at,
            away: Some(format!("store: {err}")),
            home,
            store: None,
            targets,
            sources,
            os: None,
            os_like: None,
            container: None,
            tools: None,
            tools_error: None,
        };
    }
    let store = checkout.then_some(KitStoreState {
        tracked,
        branch,
        ahead,
        behind,
        dirty,
        fetch_failed: false,
    });
    KitSeen {
        machine: machine.to_string(),
        at,
        away: None,
        home,
        store,
        targets,
        sources,
        os: None,
        os_like: None,
        container: None,
        tools: None,
        tools_error: None,
    }
}

fn reason(stderr: &str, code: i32) -> String {
    stderr
        .split('\n')
        .map(|l| {
            let trimmed = l.strip_prefix('#').map(str::trim_start).unwrap_or(l);
            js_trim(trimmed)
        })
        .find(|l| !l.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("exited {code}"))
}

pub async fn see_kit(
    kit: &KitManifest,
    machine: &str,
    host: Option<&str>,
    dev: &str,
    env: &[(String, String)],
    run: Option<&HostRun>,
    at: i64,
) -> KitSeen {
    let ts = targets_for(kit, machine);
    let store = store_dir(&ts[0].skills);
    let fetch_cmd = vec![
        "sh".into(),
        "-c".into(),
        fetch_script(),
        "kit-fetch".into(),
        store,
    ];
    let fetch_opts = ExecOptions {
        env: env.to_vec(),
        timeout_ms: Some(FETCH_TIMEOUT),
        ..Default::default()
    };
    let fetched = if let Some(r) = run {
        r(host.map(str::to_string), fetch_cmd, fetch_opts).await
    } else {
        on_host(host, &fetch_cmd, &fetch_opts).await
    };
    if let Some(h) = host
        && !UP_LINE_RE.is_match(&fetched.stdout)
    {
        let why = if !js_trim(&fetched.stderr).is_empty() {
            reason(&fetched.stderr, fetched.code)
        } else {
            format!("no answer from {h} within {} s", FETCH_TIMEOUT / 1000)
        };
        return KitSeen {
            machine: machine.to_string(),
            at,
            away: Some(why),
            home: String::new(),
            store: None,
            targets: Vec::new(),
            sources: BTreeMap::new(),
            os: None,
            os_like: None,
            container: None,
            tools: None,
            tools_error: None,
        };
    }

    let mut scan_cmd = vec!["sh".into(), "-c".into(), scan_script(), "kit-scan".into()];
    scan_cmd.extend(scan_args(kit, machine, dev));
    let scan_opts = ExecOptions {
        env: env.to_vec(),
        timeout_ms: Some(SCAN_TIMEOUT),
        ..Default::default()
    };
    let r = if let Some(run_fn) = run {
        run_fn(host.map(str::to_string), scan_cmd, scan_opts).await
    } else {
        on_host(host, &scan_cmd, &scan_opts).await
    };
    if r.code != 0 {
        return KitSeen {
            machine: machine.to_string(),
            at,
            away: Some(reason(&r.stderr, r.code)),
            home: String::new(),
            store: None,
            targets: Vec::new(),
            sources: BTreeMap::new(),
            os: None,
            os_like: None,
            container: None,
            tools: None,
            tools_error: None,
        };
    }
    let mut seen = parse_scan(machine, &r.stdout, at);
    if let Some(st) = &mut seen.store
        && fetched.code != 0
    {
        st.fetch_failed = true;
    }
    seen
}

pub fn mcp_scan_script() -> String {
    format!(
        r#"{EXP}
{STAT_FN}
b64() {{ base64 < "$1" | tr -d '\n'; }}
abs() {{ case $1 in /*) [ -x "$1" ] && printf %s "$1";; esac; }}
c=$(abs "${{KIT_CLAUDE:-}}")
[ -n "$c" ] || c=$(abs "$(command -v claude 2>/dev/null)")
[ -n "$c" ] || c=$(abs "$HOME/.local/bin/claude")
[ -n "$c" ] || c=$(abs "$("${{SHELL:-sh}}" -lc 'command -v claude' 2>/dev/null </dev/null)")
printf 'C\t%s\n' "$c"
i=0; git -C "$HOME/.claude" check-ignore -q mcp-env/probe.env 2>/dev/null && i=1
printf 'I\t%s\n' "$i"
j=0; git -C "$HOME/.claude" check-ignore -q {OWNED_FILE} 2>/dev/null && j=1
printf 'J\t%s\n' "$j"
w=0; [ -x "$HOME/.claude/bin/canopy-mcp-env" ] && w=1
printf 'W\t%s\n' "$w"
o="$HOME/.claude/{OWNED_FILE}"
if [ -f "$o" ]; then
  if [ -r "$o" ]; then printf 'O\t%s\n' "$(b64 "$o")"; else printf 'O\t?\n'; fi
fi
while [ $# -ge 3 ]; do
  a=$2; p=$(exp "$3"); shift 3
  if [ -f "$p" ]; then printf 'M\t%s\t%s\t%s\t%s\n' "$a" "$p" "$(st "$p")" "$(b64 "$p")"
  else printf 'M\t%s\t%s\t\t\n' "$a" "$p"; fi
done
"#
    )
}

pub fn mcp_scan_args(kit: &KitManifest, machine: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (t, mcp) in mcp_targets(kit, machine) {
        out.push("m".into());
        out.push(t.agent.clone());
        out.push(mcp.file.clone());
    }
    out
}

pub const OWNED_ERROR: &str = "~/.claude/.canopy-kit-mcp.json cannot be read or does not parse; fix or remove it by hand, since a write would lose what it records";

fn unb64(s: &str) -> String {
    STANDARD
        .decode(s)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

fn owned_of(text: &str) -> Option<KitMcpOwned> {
    let Value::Object(j) = serde_json::from_str::<Value>(text).ok()? else {
        return None;
    };
    let mut placed = BTreeMap::new();
    if let Some(Value::Object(map)) = j.get("placed") {
        for (k, v) in map {
            if let Value::Array(arr) = v {
                placed.insert(
                    k.clone(),
                    arr.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect(),
                );
            }
        }
    }
    let mut adopted_from = BTreeMap::new();
    if let Some(Value::Object(map)) = j.get("adoptedFrom") {
        for (agent, v) in map {
            if let Value::Object(entries) = v {
                let mut inner = BTreeMap::new();
                for (name, ev) in entries {
                    if let Value::Object(obj) = ev {
                        inner.insert(name.clone(), obj.clone());
                    }
                }
                adopted_from.insert(agent.clone(), inner);
            }
        }
    }
    Some(KitMcpOwned {
        placed,
        adopted_from,
    })
}

fn entries_of(text: &str, format: KitMcpFormat) -> Option<BTreeMap<String, KitMcpEntry>> {
    if format == KitMcpFormat::CodexToml {
        return codex_servers(text);
    }
    let j: Value = serde_json::from_str(text).ok()?;
    let Some(Value::Object(servers)) = j.as_object().and_then(|o| o.get("mcpServers")) else {
        return Some(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for (k, v) in servers {
        if let Value::Object(obj) = v {
            out.insert(k.clone(), obj.clone());
        }
    }
    Some(out)
}

pub fn parse_mcp_scan(stdout: &str, formats: &HashMap<String, KitMcpFormat>) -> KitMcpSeen {
    let mut seen = KitMcpSeen::default();
    for line in stdout.split('\n') {
        let f: Vec<&str> = line.split('\t').collect();
        match f.first().copied().unwrap_or("") {
            "C" => {
                seen.claude = f
                    .get(1)
                    .copied()
                    .filter(|s| s.starts_with('/'))
                    .map(str::to_string);
            }
            "I" => seen.ignored = f.get(1).copied() == Some("1"),
            "W" => seen.wrapper = f.get(1).copied() == Some("1"),
            "J" => seen.owned_ignored = Some(f.get(1).copied() == Some("1")),
            "O" => {
                let raw = f.get(1).copied().unwrap_or("");
                let parsed = if raw == "?" {
                    None
                } else {
                    owned_of(&unb64(raw))
                };
                if let Some(o) = parsed {
                    seen.owned = o;
                } else {
                    seen.owned_error = Some(OWNED_ERROR.into());
                }
            }
            "M" => {
                let agent = f.get(1).copied().unwrap_or("");
                let Some(&format) = formats.get(agent) else {
                    continue;
                };
                let stamp = f.get(3).copied().unwrap_or("");
                let exists = !stamp.is_empty();
                let text = if exists {
                    unb64(f.get(4).copied().unwrap_or(""))
                } else {
                    String::new()
                };
                let entries = if exists {
                    entries_of(&text, format)
                } else {
                    Some(BTreeMap::new())
                };
                let error = entries.is_none().then(|| {
                    format!(
                        "{} does not parse",
                        if format == KitMcpFormat::ClaudeJson {
                            "~/.claude.json"
                        } else {
                            "config.toml"
                        }
                    )
                });
                seen.files.push(KitMcpFileSeen {
                    agent: agent.to_string(),
                    path: f.get(2).copied().unwrap_or("").to_string(),
                    stamp: stamp.to_string(),
                    exists,
                    text,
                    entries,
                    error,
                });
            }
            _ => {}
        }
    }

    for f in &seen.files {
        if formats.get(&f.agent) != Some(&KitMcpFormat::CodexToml) {
            continue;
        }
        let Some(entries) = &f.entries else {
            continue;
        };
        let marked: Vec<String> = codex_blocks(&f.text)
            .into_iter()
            .map(|b| b.name)
            .filter(|n| entries.contains_key(n))
            .collect();
        let existing = seen.owned.placed.get(&f.agent).cloned().unwrap_or_default();
        if marked.iter().any(|n| !existing.contains(n)) {
            let set: BTreeSet<String> = existing.into_iter().chain(marked).collect();
            seen.owned
                .placed
                .insert(f.agent.clone(), set.into_iter().collect());
        }
    }
    seen
}

pub async fn see_mcp(
    kit: &KitManifest,
    machine: &str,
    host: Option<&str>,
    env: &[(String, String)],
    run: Option<&HostRun>,
) -> Result<Option<KitMcpSeen>, String> {
    let ts = mcp_targets(kit, machine);
    if ts.is_empty() {
        return Ok(None);
    }
    let mut cmd = vec![
        "sh".into(),
        "-c".into(),
        mcp_scan_script(),
        "kit-mcp-scan".into(),
    ];
    cmd.extend(mcp_scan_args(kit, machine));
    let opts = ExecOptions {
        env: env.to_vec(),
        timeout_ms: Some(SCAN_TIMEOUT),
        ..Default::default()
    };
    let r = if let Some(run_fn) = run {
        run_fn(host.map(str::to_string), cmd, opts).await
    } else {
        on_host(host, &cmd, &opts).await
    };
    if r.code != 0 {
        return Err(format!(
            "the MCP scan failed: {}",
            reason(&r.stderr, r.code)
        ));
    }
    let formats: HashMap<String, KitMcpFormat> = ts
        .into_iter()
        .map(|(t, mcp)| (t.agent.clone(), mcp.format))
        .collect();
    Ok(Some(parse_mcp_scan(&r.stdout, &formats)))
}

pub fn tools_script() -> String {
    format!(
        r#"
if [ "$(uname -s)" = Darwin ]; then os=darwin; like=
else
  os=$(sed -n 's/^ID=//p' /etc/os-release 2>/dev/null | tr -d '"' | head -n 1)
  like=$(sed -n 's/^ID_LIKE=//p' /etc/os-release 2>/dev/null | tr -d '"' | head -n 1)
fi
ct=$KIT_CONTAINER
[ -n "$ct" ] || {{ ct=0; {{ [ -e /.dockerenv ] || [ -e /run/.containerenv ]; }} && ct=1; }}
printf 'O\t%s\t%s\t%s\n' "$os" "$like" "$ct"
ls=$SHELL; [ -n "$ls" ] || ls=sh
p=$("$ls" -lc 'printf "\n%s\n" "kit-path:$PATH"' 2>/dev/null </dev/null | sed -n 's/^kit-path://p' | tail -n 1)
[ -n "$p" ] && PATH=$p && export PATH
t=$(mktemp) || exit 1
while [ $# -ge 2 ]; do
  n=$1; c=$2; shift 2
  rm -f "$t.to"
  sh -c "$c" </dev/null >/dev/null 2>"$t" &
  pid=$!
  ( sleep {TOOL_TIMEOUT_S}; kill -0 $pid 2>/dev/null && {{ : > "$t.to"; kill -9 $pid; }} ) </dev/null >/dev/null 2>&1 &
  k=$!
  wait $pid; code=$?
  kill $k 2>/dev/null
  [ -f "$t.to" ] && code=t
  printf 'T\t%s\t%s\t%s\n' "$n" "$code" "$(grep -v '^$' "$t" | head -n 1 | tr '\t' ' ' | cut -c1-200)"
done
rm -f "$t" "$t.to"
"#
    )
}

pub fn tools_args(kit: &KitManifest) -> Vec<String> {
    let mut out = Vec::with_capacity(kit.tools.len() * 2);
    for t in &kit.tools {
        out.push(t.name.clone());
        out.push(t.check.clone());
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolsScan {
    pub os: String,
    pub os_like: Vec<String>,
    pub container: bool,
    pub tools: Vec<KitToolSeen>,
}

pub fn parse_tools(stdout: &str) -> ToolsScan {
    let mut os = String::new();
    let mut os_like = Vec::new();
    let mut container = false;
    let mut tools = Vec::new();
    for line in stdout.split('\n') {
        let f: Vec<&str> = line.split('\t').collect();
        if f.first().copied() == Some("O") {
            os = f.get(1).copied().unwrap_or("").to_string();
            os_like = f
                .get(2)
                .copied()
                .unwrap_or("")
                .split_whitespace()
                .map(str::to_string)
                .collect();
            container = f.get(3).copied() == Some("1");
        } else if f.first().copied() == Some("T")
            && let Some(&name) = f.get(1)
            && SKILL_NAME.is_match(name)
        {
            let code_str = f.get(2).copied().unwrap_or("");
            let code = if code_str == "t" {
                Some(None)
            } else {
                code_str.parse::<i32>().ok().map(Some)
            };
            if let Some(code) = code {
                tools.push(KitToolSeen {
                    name: name.to_string(),
                    code,
                    err: js_trim(&f[3..].join("\t")).to_string(),
                });
            }
        }
    }
    ToolsScan {
        os,
        os_like,
        container,
        tools,
    }
}

pub async fn see_tools(
    kit: &KitManifest,
    host: Option<&str>,
    env: &[(String, String)],
    run: Option<&HostRun>,
) -> Result<ToolsScan, String> {
    let mut cmd = vec!["sh".into(), "-c".into(), tools_script(), "kit-tools".into()];
    cmd.extend(tools_args(kit));
    let timeout = 15_000 + TOOL_TIMEOUT_S * 1000 * (kit.tools.len() as u64);
    let opts = ExecOptions {
        env: env.to_vec(),
        timeout_ms: Some(timeout),
        ..Default::default()
    };
    let r = if let Some(run_fn) = run {
        run_fn(host.map(str::to_string), cmd, opts).await
    } else {
        on_host(host, &cmd, &opts).await
    };
    if r.code != 0 {
        return Err(format!(
            "the tools check failed: {}",
            reason(&r.stderr, r.code)
        ));
    }
    Ok(parse_tools(&r.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_scan_reads_store_targets_entries_placed_and_sources() {
        let out = [
            "H\t/Users/eric",
            "K\tcanopy",
            "K\tBAD NAME",
            "G\t# branch.head main",
            "G\t# branch.ab +2 -1",
            "G\t1 .M N... 100644 100644 100644 a b skills/x",
            "D\tclaude\t/Users/eric/.claude/skills\t1\t1",
            "E\tclaude\tzeta\tdir\t",
            "E\tclaude\talpha\tlink\t../store/alpha",
            "P\tclaude\t{\"placed\":{\"alpha\":\"../store/alpha\"},\"adoptedFrom\":{\"beta\":\"/adopted/beta\"}}",
            "R\tlocal-skill\t1",
        ]
        .join("\n");
        let seen = parse_scan("mac", &out, 100);
        assert_eq!(seen.home, "/Users/eric");
        assert!(seen.away.is_none());
        let st = seen.store.unwrap();
        assert_eq!(st.tracked, vec!["canopy"]);
        assert_eq!(st.branch.as_deref(), Some("main"));
        assert_eq!(st.ahead, 2);
        assert_eq!(st.behind, 1);
        assert_eq!(st.dirty, 1);
        assert_eq!(seen.targets.len(), 1);
        assert_eq!(seen.targets[0].entries[0].name, "alpha");
        assert_eq!(seen.targets[0].entries[1].name, "zeta");
        assert_eq!(
            seen.targets[0].placed.get("alpha").map(String::as_str),
            Some("../store/alpha")
        );
        assert_eq!(seen.sources.get("local-skill"), Some(&true));
    }

    #[test]
    fn parse_mcp_scan_recovers_codex_markers_and_handles_owned_error() {
        let toml = "# canopy-kit: managed\n[mcp_servers.gh]\ncommand = \"gh\"\n";
        let out = format!(
            "C\t/usr/local/bin/claude\nI\t1\nJ\t1\nW\t1\nO\t?\nM\tcodex\t/h/.codex/config.toml\t123 50 999\t{}\n",
            STANDARD.encode(toml)
        );
        let mut formats = HashMap::new();
        formats.insert("codex".into(), KitMcpFormat::CodexToml);
        let seen = parse_mcp_scan(&out, &formats);
        assert_eq!(seen.claude.as_deref(), Some("/usr/local/bin/claude"));
        assert!(seen.ignored);
        assert!(seen.wrapper);
        assert_eq!(seen.owned_ignored, Some(true));
        assert!(seen.owned_error.is_some());
        assert_eq!(seen.owned.placed.get("codex"), Some(&vec!["gh".into()]));
    }

    #[test]
    fn parse_tools_reads_os_container_and_timeout() {
        let out = "O\tdebian\tubuntu linux\t1\nT\tripgrep\t0\t\nT\tslow\tt\ttimed out\n";
        let t = parse_tools(out);
        assert_eq!(t.os, "debian");
        assert_eq!(t.os_like, vec!["ubuntu", "linux"]);
        assert!(t.container);
        assert_eq!(t.tools.len(), 2);
        assert_eq!(t.tools[0].code, Some(0));
        assert_eq!(t.tools[1].code, None);
    }
}
