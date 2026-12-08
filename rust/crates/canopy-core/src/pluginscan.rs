//! Reading and changing one machine's agent plugins (`src/core/pluginscan.ts`,
//! FR-064): one sh script through `on_host` for the read, and the agent's own
//! CLI (or Codex's config.toml switch) for every change.

use crate::exec::{ExecOptions, ExecResult, on_host};
use crate::kitmcp::HostRun;
use crate::pathx::js_trim;
use crate::plugins::{
    PluginAgent, PluginAgentSeen, PluginMachineSeen, json_of, parse_claude_list,
    parse_claude_markets, parse_codex_list, parse_codex_markets, parse_settings,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use regex::Regex;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

const SCAN_TIMEOUT: u64 = 60_000;
pub const OP_TIMEOUT: u64 = 5 * 60_000;
pub const CATALOG_TIMEOUT: u64 = 2 * 60_000;

pub const PLUGIN_SCAN_SCRIPT: &str = r#"
abs() { case $1 in /*) [ -x "$1" ] && printf %s "$1";; esac; }
b64() { base64 | tr -d '\n'; }
find_cli() {
  c=$(abs "$2")
  [ -n "$c" ] || c=$(abs "$(command -v "$1" 2>/dev/null)")
  [ -n "$c" ] || c=$(abs "$HOME/.local/bin/$1")
  [ -n "$c" ] || c=$(abs "$("${SHELL:-sh}" -lc "command -v $1" 2>/dev/null </dev/null)")
  printf %s "$c"
}
sec() {
  a=$1; w=$2; shift 2
  out=$("$@" </dev/null 2>/dev/null); rc=$?
  printf 'S\t%s\t%s\t%s\t%s\n' "$a" "$w" "$rc" "$(printf %s "$out" | b64)"
}
cd "$HOME" 2>/dev/null || true
ch=${KIT_CLAUDE_HOME:-$HOME}
for a in "$@"; do
  case $a in
    claude) c=$(find_cli claude "${KIT_CLAUDE:-}") ;;
    codex) c=$(find_cli codex "${KIT_CODEX:-}") ;;
    *) continue ;;
  esac
  printf 'P\t%s\t%s\n' "$a" "$c"
  [ -n "$c" ] || continue
  h=$HOME; [ "$a" = claude ] && h=$ch
  sec "$a" list env HOME="$h" "$c" plugin list --json
  sec "$a" markets env HOME="$h" "$c" plugin marketplace list --json
  if [ "$a" = claude ]; then
    f="$HOME/.claude/settings.json"
    [ -r "$f" ] && printf 'S\tclaude\tsettings\t0\t%s\n' "$(b64 < "$f")"
    t=$(git -C "$HOME/.claude" ls-files -t -- settings.json 2>/dev/null | cut -c1)
    d=0; [ -n "$(git -C "$HOME/.claude" status --porcelain -- settings.json 2>/dev/null)" ] && d=1
    u=$(git -C "$HOME/.claude" rev-list --count '@{u}..HEAD' 2>/dev/null)
    printf 'G\t%s\t%s\t%s\n' "$t" "$d" "${u:-0}"
  fi
done
"#;

pub const CLI_SCRIPT: &str = r#"cd "$HOME" 2>/dev/null || true; exec "$@""#;

pub const CODEX_SWITCH_SCRIPT: &str = r#"
f=${CODEX_HOME:-$HOME/.codex}/config.toml
b="$f.canopy-before"
case $1 in
  keep) rm -f "$b"; exit 0 ;;
  undo)
    [ -f "$b" ] || { echo "nothing to put back"; exit 3; }
    [ "$(cksum < "$f")" = "$2" ] || { rm -f "$b"; echo "config.toml changed after canopy's edit, so it stays as it is"; exit 8; }
    mv -f "$b" "$f"; exit $? ;;
  set) ;;
  *) echo "usage: set id true|false, keep, undo cksum"; exit 2 ;;
esac
[ -f "$f" ] || { echo "there is no $f"; exit 3; }
[ -L "$f" ] && { echo "$f is a link; canopy edits only a plain file"; exit 3; }
before=$(cksum < "$f")
t=$(mktemp "$f.canopy.XXXXXX") || exit 1
cp -p "$f" "$t" || { rm -f "$t"; exit 1; }
awk -v id="$2" -v v="$3" '
BEGIN { hdr = "[plugins.\"" id "\"]"; inside = 0; found = 0; done = 0; was = "" }
{
  s = $0; sub(/^[ \t]+/, "", s); sub(/[ \t]+$/, "", s)
  if (substr(s, 1, 1) == "[") { inside = (s == hdr); if (inside) found++ }
  else if (inside && !done && s ~ /^enabled[ \t]*=/) {
    was = s; sub(/^enabled[ \t]*=[ \t]*/, "", was); sub(/[ \t]*#.*$/, "", was)
    match($0, /^[ \t]*enabled[ \t]*=[ \t]*/); pre = substr($0, 1, RLENGTH); rest = substr($0, RLENGTH + 1)
    sub(/^[^ \t#]*/, "", rest)
    print pre v rest; done = 1; next
  }
  print
}
END { if (found == 0) exit 4; if (found > 1) exit 5; if (!done) exit 6; if (was == v) exit 7 }
' "$f" > "$t"
rc=$?
if [ "$rc" -ne 0 ]; then
  rm -f "$t"
  case $rc in
    4) echo "config.toml has no [plugins.\"$2\"] table" ;;
    5) echo "config.toml has two [plugins.\"$2\"] tables" ;;
    6) echo "the [plugins.\"$2\"] table in config.toml has no enabled line" ;;
    7) echo "config.toml already has enabled = $3" ;;
    *) echo "awk exited $rc" ;;
  esac
  exit "$rc"
fi
[ "$(cksum < "$f")" = "$before" ] || { rm -f "$t"; echo "config.toml changed while canopy edited it"; exit 8; }
cp -p "$f" "$b" || { rm -f "$t"; exit 1; }
mv -f "$t" "$f" || { rm -f "$t" "$b"; exit 1; }
printf 'S\t%s\n' "$(cksum < "$f")"
"#;

pub const SETTINGS_READ_SCRIPT: &str = r#"
cd "$HOME/.claude" 2>/dev/null || { echo "there is no ~/.claude"; exit 3; }
git rev-parse --is-inside-work-tree >/dev/null 2>&1 || { echo "~/.claude is not a git checkout"; exit 3; }
[ -f settings.json ] || { echo "~/.claude has no settings.json"; exit 3; }
printf 'B\t%s\n' "$(git symbolic-ref -q --short HEAD)"
printf 'X\t%s\n' "$(git hash-object settings.json)"
d=0; [ -n "$(git status --porcelain -- settings.json)" ] && d=1
printf 'D\t%s\n' "$d"
printf 'H\t%s\n' "$(git show HEAD:settings.json 2>/dev/null | base64 | tr -d '\n')"
printf 'W\t%s\n' "$(base64 < settings.json | tr -d '\n')"
"#;

pub const SETTINGS_COMMIT_SCRIPT: &str = r#"
cd "$HOME/.claude" 2>/dev/null || { printf 'E\tthere is no ~/.claude\n'; exit 3; }
export GIT_TERMINAL_PROMPT=0
[ -n "$(git config core.sshCommand)" ] || export GIT_SSH_COMMAND="ssh -o BatchMode=yes -o ConnectTimeout=20"
br=$(git symbolic-ref -q --short HEAD) || { printf 'E\t~/.claude is on no branch\n'; exit 3; }
git rev-parse -q --verify '@{u}' >/dev/null || { printf 'E\t%s has no upstream to push to\n' "$br"; exit 3; }
[ "$(git hash-object settings.json)" = "$1" ] || { printf 'E\tsettings.json changed since it was shown; look at it again\n'; exit 7; }
[ -n "$(git status --porcelain -- settings.json)" ] || { printf 'E\tsettings.json has nothing to commit\n'; exit 8; }
out=$(git commit -q -m "$2" -- settings.json 2>&1 </dev/null) || { printf 'E\t%s\n' "$(printf %s "$out" | tr '\n' ' ')"; exit 9; }
printf 'C\t%s\n' "$(git rev-parse --short HEAD)"
out=$(git push -q 2>&1 </dev/null) && { printf 'P\tok\n'; exit 0; }
if [ -z "$(git status --porcelain --untracked-files=no)" ]; then
  if git pull -q --rebase --no-autostash </dev/null >/dev/null 2>&1; then
    printf 'C\t%s\n' "$(git rev-parse --short HEAD)"
    out=$(git push -q 2>&1 </dev/null) && { printf 'P\tok\n'; exit 0; }
  else
    git rebase --abort >/dev/null 2>&1
  fi
fi
printf 'P\tfailed\t%s\n' "$(printf '%s\n' "$out" | grep -v -e '^hint:' -e '^To ' | tr '\n' ' ')"
"#;

static ANSI_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").unwrap());

pub fn plain(s: &str) -> String {
    ANSI_RE.replace_all(s, "").into_owned()
}

fn unb64(s: &str) -> String {
    STANDARD
        .decode(s)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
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

fn empty_agent(agent: PluginAgent, path: Option<String>, error: Option<String>) -> PluginAgentSeen {
    PluginAgentSeen {
        agent,
        path,
        error,
        plugins: Vec::new(),
        markets: Vec::new(),
        declared: BTreeMap::new(),
        declared_markets: BTreeMap::new(),
    }
}

pub fn parse_plugin_scan(
    machine: &str,
    at: i64,
    text: &str,
    agents: &[PluginAgent],
    commits: bool,
) -> PluginMachineSeen {
    let mut seen = PluginMachineSeen {
        machine: machine.to_string(),
        at,
        away: None,
        shared: false,
        settings_dirty: false,
        unpushed: None,
        commits,
        agents: Vec::new(),
    };
    let mut by: HashMap<PluginAgent, PluginAgentSeen> = HashMap::new();

    for line in text.split('\n') {
        let f: Vec<&str> = line.split('\t').collect();
        let kind = f.first().copied().unwrap_or("");
        let agent = f
            .get(1)
            .and_then(|s| PluginAgent::parse(s))
            .filter(|a| agents.contains(a));
        if kind == "P"
            && let Some(agent) = agent
        {
            let path = f
                .get(2)
                .copied()
                .filter(|s| s.starts_with('/'))
                .map(str::to_string);
            let error = path
                .is_none()
                .then(|| format!("{agent} is not installed here"));
            by.insert(agent, empty_agent(agent, path, error));
        } else if kind == "S"
            && let Some(agent) = agent
            && let Some(a) = by.get_mut(&agent)
        {
            let what = f.get(2).copied().unwrap_or("");
            let code = f.get(3).and_then(|s| s.parse::<i32>().ok()).unwrap_or(-1);
            let body = unb64(f.get(4).copied().unwrap_or(""));
            if what == "settings" {
                let parsed = parse_settings(&body);
                a.declared = parsed.declared;
                a.declared_markets = parsed.declared_markets;
                continue;
            }
            let v = json_of(&body);
            if what == "list" {
                let list = v.as_ref().and_then(|val| match agent {
                    PluginAgent::Claude => parse_claude_list(val),
                    PluginAgent::Codex => parse_codex_list(val),
                });
                if let Some(list) = list {
                    a.plugins = list;
                } else {
                    a.error = Some(format!(
                        "{agent} plugin list {}",
                        if code == 0 {
                            "printed no list".into()
                        } else {
                            format!("exited {code}")
                        }
                    ));
                }
            } else if what == "markets" {
                a.markets = v
                    .as_ref()
                    .and_then(|val| match agent {
                        PluginAgent::Claude => parse_claude_markets(val),
                        PluginAgent::Codex => parse_codex_markets(val),
                    })
                    .unwrap_or_default();
            }
        } else if kind == "G" {
            seen.shared = f.get(1).copied() == Some("H");
            seen.settings_dirty = f.get(2).copied() == Some("1");
            if let Some(u) = f.get(3).and_then(|s| s.parse::<u64>().ok())
                && u > 0
            {
                seen.unpushed = Some(u);
            }
        }
    }

    seen.agents = agents.iter().filter_map(|a| by.remove(a)).collect();
    seen
}

async fn run_host(
    host: Option<&str>,
    cmd: Vec<String>,
    env: &[(String, String)],
    timeout_ms: u64,
    run: Option<&HostRun>,
) -> ExecResult {
    let opts = ExecOptions {
        env: env.to_vec(),
        timeout_ms: Some(timeout_ms),
        ..Default::default()
    };
    if let Some(run_fn) = run {
        run_fn(host.map(str::to_string), cmd, opts).await
    } else {
        on_host(host, &cmd, &opts).await
    }
}

pub async fn see_plugins(
    machine: &str,
    host: Option<&str>,
    agents: &[PluginAgent],
    commits: bool,
    env: &[(String, String)],
    run: Option<&HostRun>,
    at: i64,
) -> PluginMachineSeen {
    let mut cmd = vec![
        "sh".into(),
        "-c".into(),
        PLUGIN_SCAN_SCRIPT.into(),
        "kit-plugins".into(),
    ];
    cmd.extend(agents.iter().map(|a| a.as_str().to_string()));
    let r = run_host(host, cmd, env, SCAN_TIMEOUT, run).await;
    if r.code != 0 {
        return PluginMachineSeen {
            machine: machine.to_string(),
            at,
            away: Some(format!(
                "the plugin scan failed: {}",
                reason(&r.stderr, r.code)
            )),
            shared: false,
            settings_dirty: false,
            unpushed: None,
            commits,
            agents: Vec::new(),
        };
    }
    parse_plugin_scan(machine, at, &r.stdout, agents, commits)
}

pub async fn run_cli(
    host: Option<&str>,
    path: &str,
    args: &[String],
    env: &[(String, String)],
    timeout_ms: u64,
    run: Option<&HostRun>,
) -> ExecResult {
    let mut cmd = vec![
        "sh".into(),
        "-c".into(),
        CLI_SCRIPT.into(),
        "kit-plugin".into(),
        path.into(),
    ];
    cmd.extend(args.iter().cloned());
    run_host(host, cmd, env, timeout_ms, run).await
}

pub async fn codex_switch(
    host: Option<&str>,
    args: &[String],
    env: &[(String, String)],
    run: Option<&HostRun>,
) -> ExecResult {
    let mut cmd = vec![
        "sh".into(),
        "-c".into(),
        CODEX_SWITCH_SCRIPT.into(),
        "kit-codex-switch".into(),
    ];
    cmd.extend(args.iter().cloned());
    run_host(host, cmd, env, SCAN_TIMEOUT, run).await
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsGit {
    pub branch: String,
    pub sha: String,
    pub dirty: bool,
    pub head: String,
    pub work: String,
}

pub fn parse_settings_read(text: &str) -> SettingsGit {
    let mut out = SettingsGit::default();
    for line in text.split('\n') {
        let mut parts = line.splitn(2, '\t');
        let k = parts.next().unwrap_or("");
        let v = parts.next().unwrap_or("");
        match k {
            "B" => out.branch = v.to_string(),
            "X" => out.sha = v.to_string(),
            "D" => out.dirty = v == "1",
            "H" => out.head = unb64(v),
            "W" => out.work = unb64(v),
            _ => {}
        }
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitRun {
    pub error: Option<String>,
    pub commit: Option<String>,
    pub pushed: bool,
    pub push_error: String,
}

pub fn parse_commit_run(text: &str) -> CommitRun {
    let mut out = CommitRun::default();
    for line in text.split('\n') {
        let f: Vec<&str> = line.split('\t').collect();
        match f.first().copied().unwrap_or("") {
            "E" => out.error = Some(js_trim(&f[1..].join("\t")).to_string()),
            "C" => out.commit = f.get(1).map(|s| (*s).to_string()),
            "P" => {
                out.pushed = f.get(1).copied() == Some("ok");
                if !out.pushed {
                    out.push_error = js_trim(&f[2..].join("\t")).to_string();
                }
            }
            _ => {}
        }
    }
    out
}

pub async fn read_settings_git(
    host: Option<&str>,
    env: &[(String, String)],
    run: Option<&HostRun>,
) -> ExecResult {
    run_host(
        host,
        vec![
            "sh".into(),
            "-c".into(),
            SETTINGS_READ_SCRIPT.into(),
            "kit-settings-read".into(),
        ],
        env,
        SCAN_TIMEOUT,
        run,
    )
    .await
}

pub async fn commit_settings_git(
    host: Option<&str>,
    sha: &str,
    message: &str,
    env: &[(String, String)],
    run: Option<&HostRun>,
) -> ExecResult {
    run_host(
        host,
        vec![
            "sh".into(),
            "-c".into(),
            SETTINGS_COMMIT_SCRIPT.into(),
            "kit-settings-commit".into(),
            sha.into(),
            message.into(),
        ],
        env,
        2 * 60_000,
        run,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_strips_ansi_and_parsers_handle_scan_and_commit_output() {
        assert_eq!(plain("\x1b[1mfoo@bar\x1b[0m 1.0.0"), "foo@bar 1.0.0");

        let list_json = r#"[{"id":"a@m","version":"1.0","scope":"user","enabled":true}]"#;
        let markets_json = r#"[{"name":"m","source":"github","repo":"o/r"}]"#;
        let settings_json = r#"{"enabledPlugins":{"a@m":true}}"#;
        let out = format!(
            "P\tclaude\t/usr/local/bin/claude\nS\tclaude\tlist\t0\t{}\nS\tclaude\tmarkets\t0\t{}\nS\tclaude\tsettings\t0\t{}\nG\tH\t1\t2\n",
            STANDARD.encode(list_json),
            STANDARD.encode(markets_json),
            STANDARD.encode(settings_json),
        );
        let seen = parse_plugin_scan("mac", 10, &out, &[PluginAgent::Claude], true);
        assert!(seen.shared);
        assert!(seen.settings_dirty);
        assert_eq!(seen.unpushed, Some(2));
        assert_eq!(seen.agents.len(), 1);
        assert_eq!(seen.agents[0].plugins.len(), 1);
        assert_eq!(seen.agents[0].plugins[0].id, "a@m");
        assert_eq!(seen.agents[0].markets[0].name, "m");
        assert_eq!(seen.agents[0].declared.get("a@m"), Some(&true));

        let read = parse_settings_read(&format!(
            "B\tmain\nX\tabc\nD\t1\nH\t{}\nW\t{}\n",
            STANDARD.encode("{}"),
            STANDARD.encode("{\"a\":1}"),
        ));
        assert_eq!(read.branch, "main");
        assert_eq!(read.sha, "abc");
        assert!(read.dirty);
        assert_eq!(read.head, "{}");
        assert_eq!(read.work, "{\"a\":1}");

        let cr = parse_commit_run("C\tdeadbee\nP\tok\n");
        assert_eq!(cr.commit.as_deref(), Some("deadbee"));
        assert!(cr.pushed);
        let fail = parse_commit_run("C\tdeadbee\nP\tfailed\trejected\n");
        assert!(!fail.pushed);
        assert_eq!(fail.push_error, "rejected");
    }
}
