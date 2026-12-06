#!/usr/bin/env bash
# Runs the TypeScript CLI and the Rust port (canopy-rs) side by side and
# diffs what they print. Exits 1 on the first difference.
#
# The read verbs (tree, status, the bare form, version) run on the same
# folder and only read it. The last column of the tree, how long ago the
# newest commit was, is masked: a scan of a big folder takes long enough
# for it to tick over between the two runs (treelines tests cover it).
#
# The git verbs (commit, push, pull, fr) never touch a real repo: each CLI
# gets its own copy of the same scratch repos (a bare origin and clones of
# it), built with pinned names and dates so their commit hashes match, and
# each step runs on both copies in turn, the scratch path masked. fr reads
# and reserves feature numbers in a scratch repo with its own bare origin,
# and checks a list that gives one number twice; it never runs on canopy's
# checkout. canopy health init writes its starter file into each copy.
#
# Help: every verb's --help, and help <verb>, read from the same help.ts.
#
# The backend verbs (note, awake, issues, pr, prs, scenarios, sweep, kit,
# loadouts, groups, work, land, queue, collisions, floorplan, archify,
# diagnosis, understand, capacity, costs, plugins, people, clip, clips,
# worktrees, workflow, health, run, runs, secrets, incubator, new, ranger)
# talk to a scratch Bun server this script starts on a free port with its
# own config dir and HOME, and to nothing
# else: CANOPY_API, CANOPY_TOKEN and CANOPY_BACKEND are cleared first, so a
# canopy shell's settings never point either CLI at a real backend. Before
# it starts, the script seeds that config dir and HOME with things to
# list: a scratch repo with one command scenario, health checks the server
# finds down or off, a workflow of its own and modes over the bundled ones
# and, committed in it, two diagrams, a diagnosis and a knowledge graph; a
# second scratch repo with none of those; kit.json's loadouts, two work
# items, a finished group and a ready run whose repo does not exist;
# capacity.json's kept readings, three cost ledger rows, a stand-in
# claude-history the config names and a stand-in claude plugin CLI
# (src/core/pluginfake.ts) with plugins in its own state file, so no real
# ~/.claude is read; and the CLIs' own config dir with user workflows, one
# broken and one unlisted, which workflow list and show read when no
# --repo is given (workflow check, health lint and health init read local
# files and ask no server). Only calls that change nothing outside that
# server run: notes and work notes on its own store, keep awake's status
# (never a new mode), a scenario that runs `true` in the scratch repo, a
# sweep with nothing to close, pr, land, group and capacity picks with ids
# that do not exist or a run the server cannot land, the map section's
# reads, refusals and stops, a diagram's or the diagnosis's page saved
# into each side's scratch copy, the plugins listing (never an install, an
# op or a marketplace), workflow listings, drawings and checks of scratch
# files, and health listings and refusals (never a heal, an add or a
# remove that goes through). Nothing starts a run, a flow, a coordinator,
# an incubator stage, an analysis or a plugin prepare. A note's id, which
# each side mints, is masked.
#
# people, clip and worktrees change that server (CANOPY_LOOPBACK_AUTH=1
# makes both CLIs its owner there). Each such step either answers the same
# when run twice (a role, a team, a pin set again, a tree's following
# switched again), or works on an object of its own side (@side in an
# argument is side-ts or side-rs, masked in the output), or runs after the
# TypeScript CLI cleared the way (clip clear, worktrees clean), so both
# find nothing. The TypeScript CLI seeds a team, two people, the clips to
# pin and drop, and three kept trees on the scratch repo; the people's
# ids, invite codes and times, side clips' ids and free disk are masked.
# Clips stay on the server's own store (CANOPY_TAILCHAN_URL=off), and no
# tree is made or removed outside its scratch config dir.
#
# push test and ls ask the scratch server, which has no browser to push to;
# the bare source listing reads the CLIs' scratch config dir.
#
# source add and rm and tenant register and unregister write config.json:
# each step runs on a config dir per side seeded with the same shape (none,
# empty, sources, tenants, peers, every field with junk, odd JSON, a file
# serde_json cannot hold, a locked file, a folder not made yet), and every
# file each side leaves there is compared, mode and bytes. spec sync, check
# and status run on scratch repos in each side's copy, whose files are
# compared after; spec drift asks the scratch server and a stand-in backend
# that answers with converge events, and nothing else.
#
# library runs the Library's Python adapter on a scratch workspace with a
# config dir per side, and compares the state each writes as well as what
# each prints; library sync asks the scratch server, whose sync is off, and
# only the TypeScript CLI's seed changes it. helper's refusals ask nothing;
# its pairing asks the scratch server, which refuses a wrong first code and
# is approved by curl as its loopback owner for the other, and the loop that
# follows registers there and is stopped. Each side's helper token goes to
# a config dir of its own. At the end, each side's loop runs again on a
# scratch PATH whose kitty, code and xdg-open are stand-ins that log their
# words and open nothing, and takes opens of each kind from the scratch
# server before SIGTERM ends it.
# coordinator, mcp, tenant and auth run last (their block says what each
# step touches): a new goal the scratch server refuses for want of a
# coordinator, an MCP session piped in on stdin that only reads or is
# refused, tenants kept in scratch folders, and a second scratch server
# that enforces who calls, for auth's sign-in, invite and sign-out.
# secrets, incubator, new and ranger use the same server. Its secrets
# reader keeps a key in its scratch config dir: off the Mac, the TypeScript
# CLI makes one under a scratch passphrase and both CLIs replace, unlock and
# forget it there (never a real store, and no keychain); pin writes each
# side's own config dir. recover runs at the end on scratch stores each side
# makes with keys made for the step, its files compared with what is made
# anew held to its length, and each side's recovery read by the other. The incubator takes back four seeded projects, none
# queued, and has no stages, so nothing starts: each step is a listing, a
# refusal, or a stop of a project already stopped. The ranger stays off: its
# status, and refusals only.
#
# peers runs last, on scratch machines of its own in each side's copy: a
# root of repos the CLIs run on and the roots of two peers beside it, with
# ssh a stand-in on the CLIs' PATH that reaches no host and runs that
# side's own CLI as the peer's gate. Its block says what each step compares.
#
# Both run against a scratch config dir, so nothing under ~/.config/canopy
# is read or written.
#
#   bash scripts/rust-parity.sh [folder]   (default: this checkout's parent)
#
# CANOPY_PARITY_KEEP=1 keeps the scratch dir, with each step's two outputs
# (ts.<name>, rs.<name>), and says where it is.
set -euo pipefail
unset CANOPY_API CANOPY_TOKEN CANOPY_BACKEND
here=$(cd "$(dirname "$0")/.." && pwd)
dir=${1:-$(dirname "$here")}
scratch=$(mktemp -d)
server=""
cleanup() {
  if [ -n "$server" ]; then kill "$server" 2>/dev/null || true; fi
  if [ -n "${enforcer:-}" ]; then kill "$enforcer" 2>/dev/null || true; fi
  if [ -n "${CANOPY_PARITY_KEEP:-}" ]; then
    echo "kept: $scratch"
  else
    rm -rf "$scratch"
  fi
}
trap cleanup EXIT
real=$(cd "$scratch" && pwd -P)
export CANOPY_CONFIG_DIR="$scratch/config" NO_COLOR=1

(cd "$here/rust" && cargo build -q -p canopy-cli)
rs="$here/rust/target/debug/canopy-rs"
ts="$here/bin/canopy.ts"

# same: <name> <ts.out> <rs.out> <what> - diff two outputs, the scratch
# copies' paths and the tree's last column masked
same() {
  local name=$1 a=$2 b=$3 what=$4
  sed -E -i.bak -e "s#($real|$scratch)/(ts|rs)#<root>#g" -e 's/ [0-9]+(m|h|d|mo)$/ <ago>/' "$a" "$b"
  if diff -u "$a" "$b"; then
    echo "same ($name): canopy $what ($(wc -l <"$a" | tr -d ' ') lines)"
  else
    echo "differs ($name): canopy $what" >&2
    exit 1
  fi
}

# check <name> <args...> - both CLIs, the same folder
check() {
  local name=$1
  shift
  bun "$ts" "$@" >"$scratch/ts.$name" 2>&1 || echo "exit $?" >>"$scratch/ts.$name"
  "$rs" "$@" >"$scratch/rs.$name" 2>&1 || echo "exit $?" >>"$scratch/rs.$name"
  same "$name" "$scratch/ts.$name" "$scratch/rs.$name" "$*"
}

check tree tree "$dir"
check status status "$dir"
check bare "$dir"
check version --version
check missing tree "$scratch/no-such-folder"

# ---- help, for every verb index.ts knows ----

check help help
check help-bare --help
verbs=$(awk '/export const COMMANDS = new Set\(\[/{f=1;next} f&&/\]\);/{exit} f' "$here/src/cli/index.ts" | grep -o '"[^"]*"' | tr -d '"')
for v in $verbs; do
  check "help-of-$v" "$v" --help
  check "help-for-$v" help "$v"
done

# ---- the git verbs, on scratch repos ----

export GIT_CONFIG_GLOBAL="$scratch/gitconfig" GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t.invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t.invalid
export GIT_AUTHOR_DATE="2026-01-01T00:00:00Z" GIT_COMMITTER_DATE="2026-01-01T00:00:00Z"
printf '[init]\n\tdefaultBranch = main\n[advice]\n\tdetachedHead = false\n' >"$GIT_CONFIG_GLOBAL"
mkdir "$scratch/ts" "$scratch/rs"

# both <shell> - the same change to each copy, run from its root
both() {
  local side
  for side in ts rs; do
    (cd "$scratch/$side" && eval "$1")
  done
}

# gcheck <name> <args...> - each CLI on its own copy, from its root, so the
# repo arguments read the same; stdout and stderr kept apart
gcheck() {
  local name=$1 side out
  shift
  for side in ts rs; do
    out="$scratch/$side.$name"
    if [ "$side" = ts ]; then
      (cd "$scratch/ts" && bun "$ts" "$@") >"$out.1" 2>"$out.2" && code=0 || code=$?
    else
      (cd "$scratch/rs" && "$rs" "$@") >"$out.1" 2>"$out.2" && code=0 || code=$?
    fi
    { cat "$out.1"; echo "--- stderr"; cat "$out.2"; echo "--- exit $code"; } >"$out"
  done
  same "$name" "$scratch/ts.$name" "$scratch/rs.$name" "$*"
}

both 'git init -q --bare origin.git
  git init -q seed && printf "a\nb\nc\n" >seed/f.txt && git -C seed add f.txt && git -C seed commit -q -m base
  git -C seed push -q ../origin.git main
  git clone -q origin.git work && git clone -q origin.git writer
  git init -q lonely && echo x >lonely/x && git -C lonely add x && git -C lonely commit -q -m one
  git clone -q origin.git detached && git -C detached checkout -q --detach'

gcheck commit-usage commit
gcheck commit-no-message commit work
gcheck commit-nothing-staged commit work -m "nothing yet"
gcheck commit-missing commit nosuch -m x
gcheck commit-backend commit work -m "nothing yet" --backend http://127.0.0.1:1
both 'echo g >work/g.txt'
gcheck commit-all commit work --all -m "add g"
gcheck push-ff push work
gcheck push-backend push work --backend http://127.0.0.1:1
gcheck push-usage push
gcheck push-missing push nosuch
gcheck push-no-remote push lonely
gcheck push-detached push detached
both 'git -C writer pull -q && echo w >writer/w.txt && git -C writer add w.txt && git -C writer commit -q -m "writer w" && git -C writer push -q'
both 'echo h >work/h.txt && git -C work add h.txt'
gcheck commit-push commit work -m "add h" --push
gcheck pull-usage pull
both 'git -C writer pull -q && echo w2 >>writer/w.txt && git -C writer commit -qam "writer w2" && git -C writer push -q'
gcheck pull-ff pull work
gcheck pull-backend pull work --backend
both 'git -C writer pull -q && echo w3 >>writer/w.txt && git -C writer commit -qam "writer w3" && git -C writer push -q && touch work/.git/index.lock'
gcheck pull-locked pull work
both 'rm work/.git/index.lock && git -C work pull -q'

# the atlas case (FR-048): work takes "fix nav" from mac as a peer would,
# mac amends it and pushes the amend, and work has a commit of its own after
both 'git clone -q origin.git mac && printf "a\nb\nnew line\nc\n" >mac/f.txt && git -C mac commit -qam "fix nav"
  git -C work fetch -q ../mac main && git -C work merge -q --ff-only FETCH_HEAD
  printf "a\nb\nnew line\nanother\nc\n" >mac/f.txt && git -C mac commit -qa --amend --no-edit && git -C mac push -q
  echo k >work/k.txt && git -C work add k.txt && git -C work commit -q -m "work after"'
gcheck push-stale push work
gcheck push-drop-stale push work --drop-stale

# fr: a list that gives FR-001 and FR-003, with its own bare origin for the
# reservations, and one that gives FR-002 twice
both 'git init -q --bare fr-origin.git
  git init -q fr && printf "# Feature requests\n\n## Open\n\n### FR-001 · one\n\n### FR-003 · three\n" >fr/FEATURES.md
  git -C fr add FEATURES.md && git -C fr commit -q -m list && git -C fr remote add origin ../fr-origin.git && git -C fr push -q origin main
  git init -q fr-twice && printf "### FR-002 · a\n\n### FR-002 · b\n" >fr-twice/FEATURES.md
  git -C fr-twice add FEATURES.md && git -C fr-twice commit -q -m twice && mkdir no-git'
gcheck fr-usage fr what
gcheck fr-backend fr --backend http://127.0.0.1:1
gcheck fr-no-git fr -C no-git
gcheck fr-none fr -C fr
gcheck fr-next fr next -C fr
gcheck fr-check fr check -C fr
gcheck fr-check-twice fr check -C fr-twice
gcheck fr-reserve fr reserve -m "a new thing" -C fr
gcheck fr-reserve-json fr reserve --json -C fr
gcheck fr-list fr list -C fr
gcheck fr-list-json fr list --json -C fr
both 'printf "\n### FR-004 · a new thing\n" >>fr/FEATURES.md && git -C fr commit -qam "list FR-004" && git -C fr push -q origin main'
gcheck fr-listed fr -C fr
gcheck fr-listed-all fr --all -C fr

# ---- the backend verbs, against a scratch server ----

bun=$(command -v bun)
port=$("$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);')
mkdir -p "$scratch/server/root" "$scratch/server/home"
# Something for the listing verbs to print: a repo with one commit for the
# scenarios, kit.json's loadouts, two work items (one closed, so the hub
# never moves it), and a finished best-of-N group with its member's run.
# Nothing here is live, so the server starts no run, gate or landing.
seed=$scratch/server/config
git init -q -b main "$scratch/server/root/app"
git -C "$scratch/server/root/app" commit -q --allow-empty -m first
# The map section's verbs (floorplan, archify, diagnosis, understand) read
# what app holds, committed so a remove is refused, never done: two
# diagrams (one with finalize's receipt), a diagnosis with its overview, and
# a knowledge graph made at the first commit with code lessons beside it.
# The pages' times are years ahead, so each reads "just now" on both sides.
# plain is a repo with none of it.
mapped=$scratch/server/root/app
mkdir -p "$mapped/.archify/architecture-app-20260101-090000" "$mapped/.archify/sequence-login-20260102-090000" \
  "$mapped/.archify/diagnosis/analysis" "$mapped/.ua"
printf '<!doctype html><html><head><title>App &amp; its parts — map</title></head><body>app</body></html>\n' \
  >"$mapped/.archify/architecture-app-20260101-090000/app.html"
cat >"$mapped/.archify/architecture-app-20260101-090000/app.finalize-summary.json" <<'JSON'
{"command": "finalize", "status": "skipped", "type": "architecture",
 "gates": {"deliver": "pass", "check": "pass", "browser-check": "skipped"},
 "artifact": {"path": ".archify/architecture-app-20260101-090000/app.html"}}
JSON
printf '<html><body>login, no title</body></html>\n' >"$mapped/.archify/sequence-login-20260102-090000/login.html"
printf '<html><body>the analysis</body></html>\n' >"$mapped/.archify/diagnosis/analysis/repo.analysis.html"
cat >"$mapped/.archify/diagnosis/analysis/overview.json" <<'JSON'
{"verdict": "attention", "counts": {"findings": 270, "error": 2, "warning": 104, "info": 164, "accepted": 0},
 "review": {"baseline": null, "comparison": {"comparable": true, "reasons": [], "new": ["A"], "notDetected": ["B", "C"], "fixed": [], "evidenceChanged": ["D"], "unchanged": 266}},
 "investigation": {"leads": [
   {"id": "COUP-1", "code": "coupling/cycle", "severity": "error", "message": "2 modules depend on each other at package level: src → src/components → src.", "where": "src/App.tsx:1", "symbol": null},
   {"id": "COMP-1", "code": "complexity/function", "severity": "warning", "message": "handleApi has cyclomatic complexity 982.", "where": null}]},
 "coverage": {"language": "ts", "adapter": "typescript@5.9.3", "files": {"analyzed": 263, "excludedByRole": 147}, "otherLanguages": [{"adapter": "py", "files": 26}, {"adapter": "go", "files": 0}]}}
JSON
printf '{"project": {"analyzedAt": "2030-01-01T00:00:00.000Z", "gitCommitHash": "%s"}, "nodes": [{"type": "file"}, {"type": "file"}, {"type": "function"}], "edges": [{}], "layers": [{}, {}], "tour": [{}]}\n' \
  "$(git -C "$mapped" rev-parse HEAD)" >"$mapped/.ua/knowledge-graph.json"
echo '[]' >"$mapped/.ua/code-lessons.json"
git -C "$mapped" add -A
git -C "$mapped" commit -q -m "the map section"
touch -t 203001010000 "$mapped/.archify/architecture-app-20260101-090000/app.html" "$mapped/.archify/diagnosis/analysis/repo.analysis.html"
touch -t 203001020000 "$mapped/.archify/sequence-login-20260102-090000/login.html"
git init -q -b main "$scratch/server/root/plain"
git -C "$scratch/server/root/plain" commit -q --allow-empty -m first
mkdir -p "$scratch/server/home/.claude" "$seed/work" "$seed/landing/groups" "$seed/landing/runs"
cat >"$seed/landing/runs/o-1.json" <<'JSON'
{"id": "o-1", "group": "g-0123abcd", "runId": "run-1", "repoId": "app", "repoPath": "/nowhere/app",
 "branch": "run/try-both-1", "target": "main", "base": "b0", "dir": "/nowhere/w1", "note": "try both",
 "verb": "ask", "harness": "claude", "state": "ready", "startedAt": 1764300000000,
 "review": {"verdict": "approve", "sensitiveId": "abc123", "base": "b0b0b0b0b0b0b0", "head": "h1h1h1h1h1h1h1", "at": 1,
            "files": [{"path": "README.md", "cls": "docs"}, {"path": "scripts/go.sh", "cls": "logic", "sensitive": "matches scripts/**"}]}}
JSON
cat >"$scratch/server/home/.claude/kit.json" <<'JSON'
{"version": 1, "targets": [{"agent": "claude", "skills": "~/.claude/skills", "mode": "store"}],
 "loadoutBase": {"skills": ["verify-build"]},
 "loadouts": {"docs": {"note": "quick docs", "harness": "claude", "model": "haiku", "effort": "low"},
              "deep": {"harness": "claude", "model": "opus", "effort": "high", "skills": ["a", "b"]}},
 "defaults": {"loadout": "docs", "repos": {"app": "deep"}},
 "machines": {"scratch": {"backend": "scratch"}}, "plugins": ["claude"]}
JSON
cat >"$seed/work/w-abcdefg2.json" <<'JSON'
{"id": "w-abcdefg2", "title": "Tidy the readme", "repos": ["app"], "state": "open", "from": {"kind": "note"},
 "runs": [], "branches": [], "prs": [], "events": [],
 "notes": [{"at": 1764300000000, "by": "eric", "text": "start with the install steps"}],
 "createdAt": 1764300000000, "updatedAt": 1764300000000}
JSON
cat >"$seed/work/w-hijklmn3.json" <<'JSON'
{"id": "w-hijklmn3", "title": "Fix the login", "repos": ["app", "web/api"], "state": "landed",
 "from": {"kind": "issue", "service": "github", "key": "o/app#12"},
 "runs": ["r1"], "branches": ["run/w-hijklmn3-fix-login"], "prs": [{"number": 7, "url": "https://example.com/o/app/pull/7"}],
 "events": [], "notes": [], "createdAt": 1764300000000, "updatedAt": 1764303600000, "closedAt": 1764303600000}
JSON
cat >"$seed/landing/groups/g-0123abcd.json" <<'JSON'
{"id": "g-0123abcd", "repoId": "app", "repoPath": "/nowhere/app", "action": "ask", "note": "try both",
 "expectedMembers": 2, "members": [{"run": "run-1", "origin": "o-1", "profile": "fast"}, {"run": "run-2", "origin": "o-2", "profile": null}],
 "state": "picked", "autoLand": false, "winner": "o-1", "pickedBy": "eric", "startedAt": 1764300000000, "endedAt": 1764303600000}
JSON
# For capacity, costs and plugins. capacity.json keeps a standing hit on
# claude, codex's count from a run and Antigravity's from its CLI, every
# reset a year away so the words hold still. The ledger has three rows from
# a minute ago, in the file of their local month. A stand-in claude-history
# answers with the scratch app as one project with spend today, and
# config.json names it, marks app as the harness and names this backend
# scratch, the machine kit.json reads plugins on. The stand-in claude
# plugin CLI keeps two plugins and a marketplace in its state file, and
# settings.json turns three on; KIT_CLAUDE points the kit's scan at it.
read -r ledger_at month r_hit r_five r_week < <(env -u TZ "$bun" -e '
  const at = Date.now() - 60_000, d = new Date(at), y = d.getFullYear() + 1;
  console.log(at, `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}`,
    Date.UTC(y, 0, 14, 15), Date.UTC(y, 0, 15, 15), Date.UTC(y, 0, 16, 15));')
# the path the scan reports, so the ledger's rows land on the app's card
app="$real/server/root/app"
cat >"$seed/capacity.json" <<JSON
{"hits": {"claude": {"window": "fiveHour", "at": $ledger_at, "resetsAt": $r_hit, "text": "You've hit your limit"}},
 "windows": {"codex": {"fiveHour": {"used": 0.4, "resetsAt": $r_five, "readAt": $ledger_at},
                       "weekly": {"used": 0.86, "resetsAt": $r_week, "readAt": $ledger_at}},
             "antigravity": {"source": "cli", "fiveHour": {"used": 0.04, "resetsAt": null, "readAt": $ledger_at}, "weekly": null}}}
JSON
mkdir -p "$seed/costs"
zero='{"input": 0, "cachedInput": 0, "output": 0, "reasoning": 0, "total": 0}'
cat >"$seed/costs/$month.jsonl" <<JSON
{"at": $ledger_at, "service": "claude", "provider": "anthropic", "model": "opus", "repo": "$app", "repoName": "app", "run": "r-1", "label": null, "session": "s-1", "usd": 2.5, "tokens": {"input": 100000, "cachedInput": 0, "output": 20000, "reasoning": 0, "total": 120000}, "seconds": null}
{"at": $ledger_at, "service": "codex", "provider": "openai", "model": "gpt-5", "repo": "$app", "repoName": "app", "run": "r-2", "label": null, "session": null, "usd": 1.25, "tokens": {"input": 4000, "cachedInput": 0, "output": 1000, "reasoning": 0, "total": 5000}, "seconds": null}
{"at": $ledger_at, "service": "speech", "provider": "speech", "model": "transcribe", "repo": null, "repoName": null, "run": null, "label": null, "session": null, "usd": null, "tokens": $zero, "seconds": 30}
JSON
history_bin="$scratch/server/home/dev/dev-tools/claude-history/bin/claude-history"
mkdir -p "$(dirname "$history_bin")"
cat >"$history_bin" <<SH
#!/bin/sh
case \$1 in
  projects) echo '[{"id": "p-app", "name": "app", "path": "$app", "sessions": 4, "tokens": 250000, "cost": 6.5, "first": null, "last": null, "commits": 2}]' ;;
  activity) echo "[{\\"project\\": \\"p-app\\", \\"day\\": \\"\$(date +%Y-%m-%d)\\", \\"sessions\\": 3, \\"cost\\": 4.25}]" ;;
  *) exit 2 ;;
esac
SH
chmod +x "$history_bin"
cat >"$seed/config.json" <<JSON
{"self": "scratch", "historyBin": "$history_bin", "harness": ["$scratch/server/root/app", "$app"]}
JSON
fake_claude=$("$bun" -e 'const { fakePluginCli } = await import(process.argv[1]); console.log(fakePluginCli(process.argv[2], "claude"));' \
  "$here/src/core/pluginfake.ts" "$scratch/server")
cat >"$scratch/server/home/.fake-claude-plugins.json" <<'JSON'
{"installed": {"superpowers@o": {"enabled": true, "version": "7.0.0"},
               "context-mode@cm": {"enabled": false, "version": "0.2.0", "servers": {"context-mode": "node s"}}},
 "markets": {"o": "x/o"}, "catalog": [{"id": "remember@o", "description": "memory", "installs": 5}]}
JSON
cat >"$scratch/server/home/.claude/settings.json" <<'JSON'
{"enabledPlugins": {"superpowers@o": true, "remember@o": true, "off@o": false}}
JSON
# health and workflow: checks the server finds down or off (nothing listens
# on port 1, there is no dev task, and a command check in a repo that is
# not the user's never runs), a bad entry, the repo's own workflow drawn as
# a graph, and modes over a bundled workflow with a step that is not there,
# committed so the server reads them at HEAD; a user workflow on the server
mkdir -p "$scratch/server/root/app/.canopy/workflows" "$seed/workflows"
cat >"$scratch/server/root/app/.canopy/health.json" <<'JSON'
{"checks": [
  {"name": "site", "kind": "http", "url": "http://127.0.0.1:1/health", "expect": 204},
  {"name": "db", "kind": "port", "port": 1, "every": 300},
  {"name": "dev", "kind": "task", "task": "dev", "heal": "none", "every": 300},
  {"name": "smoke", "kind": "command", "run": "true", "fix": "true", "heal": "none", "while": "dev"},
  {"name": "Bad Name", "kind": "port", "port": 2}
]}
JSON
cat >"$scratch/server/root/app/.canopy/workflows/tidy.md" <<'MD'
---
blurb: tidy the repo
---

## Sweep
tools: git-commit

sweep

## Lint
after: Sweep
tools: read
gate: verdict

lint

## Docs
after: Sweep
check: true
retries: 1
back: Sweep

docs

## Ship
after: Lint, Docs
when: verdict done, check pass
mode: manual

ship
MD
cat >"$scratch/server/root/app/.canopy/workflows.json" <<'JSON'
{"modes": {"tidy": {"Ship": "auto", "Gone": "manual"}, "*": {"Commit": "manual"}}}
JSON
printf -- '---\nblurb: served\n---\n\n## Do\n\nDo it.\n' >"$seed/workflows/served.md"
git -C "$scratch/server/root/app" add .canopy
git -C "$scratch/server/root/app" commit -q -m checks
# the CLIs' own user workflows: a graph, a broken file and an unlisted one
mkdir -p "$scratch/config/workflows" "$scratch/flows"
cp "$scratch/server/root/app/.canopy/workflows/tidy.md" "$scratch/config/workflows/fan.md"
printf -- '---\nname: broken\n---\n\n## Do\n\nx\n' >"$scratch/config/workflows/broken.md"
printf -- '---\nblurb: q\nlisted: false\n---\n\n## Q\n\nq\n' >"$scratch/config/workflows/quiet.md"
cp "$scratch/config/workflows/fan.md" "$scratch/flows/fan.md"
sed 's/when: verdict done, check pass/when: judge meets/' "$scratch/flows/fan.md" >"$scratch/flows/bad.md"
# incubator: four projects for the server to take back, none queued, so
# the queue starts nothing (and the scratch server has no stages anyway):
# one waiting on clarify's questions, one parked, one whose hand-off waits
# for a yes, and one stopped. Each record names the realpath'd root the
# server stamps its own with.
sprout() {
  mkdir -p "$seed/incubator/$1"
  cat >"$seed/incubator/$1/sprout.json"
}
sroot="$real/server/root"
sprout sp_0000000000a1 <<JSON
{"id": "sp_0000000000a1", "slug": "coins", "title": "a coin counter", "status": "clarifying", "repoId": "_incubator/coins",
 "seedPath": "$sroot/_incubator/coins", "prepared": true, "inputs": [], "clarified": false, "reclarify": false,
 "questions": [{"question": "Who counts?", "header": "who", "options": [{"label": "staff", "description": "the attendant"}, {"label": "owner", "description": ""}], "multiSelect": false},
               {"question": "Which coins?", "header": "coins", "options": [{"label": "quarters", "description": ""}, {"label": "dimes", "description": ""}], "multiSelect": true},
               {"question": "Anything else?", "header": "else", "options": [], "multiSelect": false}],
 "questionsAt": 1764300000000, "flows": [], "spent": {"runs": 1, "workMs": 90000},
 "createdAt": 1764300000000, "updatedAt": 1764300000000, "root": "$sroot"}
JSON
sprout sp_0000000000a2 <<JSON
{"id": "sp_0000000000a2", "slug": "menu", "title": "a menu board", "status": "parked", "parked": "Accept did not accept the work",
 "repoId": "_incubator/menu", "seedPath": "$sroot/_incubator/menu", "prepared": true, "inputs": [], "clarified": true, "reclarify": false,
 "pick": {"kind": "new", "host": "vercel", "why": "nothing close exists"}, "flows": [], "spent": {"runs": 4, "workMs": 1500000},
 "createdAt": 1764300001000, "updatedAt": 1764300001000, "root": "$sroot"}
JSON
sprout sp_0000000000a3 <<JSON
{"id": "sp_0000000000a3", "slug": "dark-mode", "title": "dark mode for clms", "status": "approving",
 "repoId": "_incubator/dark-mode", "seedPath": "$sroot/_incubator/dark-mode", "prepared": true, "inputs": [], "clarified": true, "reclarify": false,
 "pick": {"kind": "extend", "host": "vercel", "why": "the app exists", "target": "web-apps/clms"},
 "handOff": {"head": "0123456789abcdef0123456789abcdef01234567", "base": "fedcba9876543210fedcba9876543210fedcba98",
             "remote": "https://github.com/eric/clms.git", "branch": "new/dark-mode",
             "commits": [{"sha": "0123456789abcdef", "subject": "add the toggle"}], "moreCommits": 1,
             "files": [{"path": "src/theme.ts", "added": 30, "removed": 2}, {"path": "logo.png", "added": null, "removed": null}], "moreFiles": 0,
             "flagged": ["vercel.json: deploy config"], "at": 1764300002000},
 "flows": [], "spent": {"runs": 6, "workMs": 2400000}, "createdAt": 1764300002000, "updatedAt": 1764300002000, "root": "$sroot"}
JSON
sprout sp_0000000000a4 <<JSON
{"id": "sp_0000000000a4", "slug": "old", "title": "an old idea", "status": "stopped",
 "repoId": "_incubator/old", "seedPath": "$sroot/_incubator/old", "prepared": true, "inputs": [], "clarified": true, "reclarify": false,
 "flows": [], "spent": {"runs": 1, "workMs": 30000}, "createdAt": 1764299999000, "updatedAt": 1764299999000, "root": "$sroot"}
JSON
env -i HOME="$scratch/server/home" PATH="$(dirname "$bun"):/usr/local/bin:/usr/bin:/bin" SHELL=/bin/bash LANG=C.UTF-8 \
  CANOPY_CONFIG_DIR="$scratch/server/config" CANOPY_LOOPBACK_AUTH=1 CANOPY_PREVIEW_PORTS=0 CANOPY_NO_DESKTOP=1 \
  CANOPY_AGENT_SCAN=0 CANOPY_TAILCHAN_URL=off CANOPY_TMUX=0 KIT_CLAUDE="$fake_claude" \
  "$bun" "$ts" ui "$scratch/server/root" --port "$port" --no-open >"$scratch/server.log" 2>&1 &
server=$!
for _ in $(seq 1 60); do
  if curl -sf -o /dev/null "http://127.0.0.1:$port/api/notes"; then break; fi
  sleep 0.5
done
if ! curl -sf -o /dev/null "http://127.0.0.1:$port/api/notes"; then
  echo "the scratch server did not come up:" >&2
  tail -20 "$scratch/server.log" >&2
  exit 1
fi
export CANOPY_API="http://127.0.0.1:$port"
down="http://127.0.0.1:1"
# a reminder months away, so its words hold still between the two runs and
# the backend never delivers it mid-check
at="$(($(date +%Y) + 1))-06-01 09:00"

# hcheck <name> <args...> - both CLIs against the scratch server, stdout and
# stderr kept apart, the note ids masked. An argument @id is the id that
# side's own `hcheck note-add` printed.
hcheck() {
  local name=$1 side out a code
  shift
  for side in ts rs; do
    local args=()
    for a in "$@"; do
      if [ "$a" = @id ]; then a=$(cat "$scratch/$side.id"); fi
      args+=("$a")
    done
    out="$scratch/$side.$name"
    if [ "$side" = ts ]; then
      bun "$ts" "${args[@]}" >"$out.1" 2>"$out.2" && code=0 || code=$?
    else
      "$rs" "${args[@]}" >"$out.1" 2>"$out.2" && code=0 || code=$?
    fi
    if [ "$name" = note-add ]; then awk 'NR==1{print $1}' "$out.1" >"$scratch/$side.id"; fi
    { cat "$out.1"; echo "--- stderr"; cat "$out.2"; echo "--- exit $code"; } >"$out"
  done
  sed -E -i.bak 's/n-[a-z2-7]{8}/<note>/g' "$scratch/ts.$name" "$scratch/rs.$name"
  same "$name" "$scratch/ts.$name" "$scratch/rs.$name" "$*"
}

hcheck notes-none note list
hcheck note-add note add "pick up  the
parts"
hcheck note-add-repo note add "call the bank" --at "$at" --repo nosuch
hcheck note-add-at note add "call the bank" --at "$at"
(export TZ=Asia/Tokyo && hcheck note-add-tokyo notes add "in tokyo" --at "$at")
hcheck notes note list
hcheck note-done note done @id
hcheck notes-all note list --all
hcheck note-delete note rm @id
hcheck note-add-usage note add
hcheck note-done-usage note done
hcheck note-list-usage note list --at "in 5m"
hcheck note-unknown note done n-zzzzzzzz
hcheck note-origin note list --backend http://x/y
hcheck note-down note list --backend "$down"
hcheck note-token note list --token bogus
hcheck awake awake
hcheck awake-status awake status --token bogus
hcheck awake-usage awake sometimes
hcheck awake-down awake --backend "$down"
hcheck issues issues
hcheck issues-repo issues web/none --needs-you
hcheck issues-usage issues a b
hcheck issues-down issues --backend "$down"
hcheck prs prs
hcheck prs-repo prs tally
hcheck prs-usage prs a b
hcheck pr-usage pr
hcheck pr-unknown pr nosuch-run --draft
hcheck pr-rebase-unknown pr rebase nosuch-run
hcheck pr-rebase-usage pr rebase
hcheck pr-down pr rebase x --backend "$down"

# scenarios: the one command scenario the TypeScript CLI files first, run
# against the scratch repo (a judge would ask a model, so there is none)
bun "$ts" scenarios app add checkout --run true >/dev/null
hcheck scenarios-usage scenarios
hcheck scenarios-list scenarios app
hcheck scenarios-none scenarios nosuch
hcheck scenarios-run scenarios app run
hcheck scenarios-bad scenarios app what
hcheck scenarios-run-flag scenarios app add n --run
hcheck scenarios-down scenarios app --backend "$down"
hcheck sweep sweep
hcheck sweep-yes sweep --yes --kind shell,chat
hcheck sweep-kind sweep --kind shell,nope
hcheck sweep-usage sweep extra
hcheck sweep-origin sweep --backend http://x/y
hcheck kit kit
hcheck kit-dry kit apply --dry-run
hcheck kit-usage kit what
hcheck kit-down kit --backend "$down"
hcheck loadouts loadouts
hcheck loadouts-json loadouts --json
hcheck loadouts-resolve loadouts resolve app
hcheck loadouts-resolve-json loadouts resolve app --action ask --json
hcheck loadouts-resolve-space loadouts resolve "my app"
hcheck loadouts-on loadouts --on nosuch
hcheck loadouts-either loadouts --backend "$CANOPY_API" --on x
hcheck loadouts-action loadouts --action ask
hcheck loadouts-adopt loadouts adopt nosuch
hcheck loadouts-down loadouts --backend "$down"
hcheck groups groups
hcheck groups-repo groups app
hcheck groups-other groups nosuch
hcheck groups-pick-unknown groups pick g-99999999 run-1
hcheck groups-pick-usage groups pick g-0123abcd
hcheck groups-on groups --on nosuch
hcheck groups-needs groups --backend
hcheck groups-down groups --backend "$down"
hcheck work work
hcheck work-open work list --state open --repo app
hcheck work-state work list --state lost
hcheck work-show work show w-hijklmn3
hcheck work-show-usage work show nope
hcheck work-unknown work show w-zzzzzzz2
hcheck work-export work export w-abcdefg2
hcheck work-note-branch work note "no id here"
hcheck work-note work note w-abcdefg2 "both CLIs wrote this"
hcheck work-close-usage work close w-abcdefg2
hcheck work-down work --backend "$down"
hcheck queue queue
hcheck queue-repo queue app
hcheck collisions collisions
hcheck collisions-repo collisions app
hcheck queue-usage queue a b
hcheck land-usage land
hcheck land-unknown land nosuch-run
hcheck land-all land --all nosuch
hcheck land-followup-usage land followup
hcheck land-down land x --backend "$down"
hcheck land-approve land run-1

# ---- the map section: floorplan, archify, diagnosis, understand ----
# Reads, refusals and stops only: a make, update, rebuild or revise starts
# a run, diagnosis run starts an analysis, and understand open or prepare
# installs a plugin, so none of them runs here. A save writes the page into
# each side's own scratch copy, and the two copies must match the repo's.

# samepage <name> <saved> <source> - both sides' saved page, byte for byte
samepage() {
  local name=$1 saved=$2 source=$3
  if cmp "$scratch/ts/$saved" "$source" && cmp "$scratch/rs/$saved" "$source"; then
    echo "same ($name): the saved $saved ($(wc -c <"$source" | tr -d ' ') bytes)"
  else
    echo "differs ($name): the saved $saved" >&2
    exit 1
  fi
}

hcheck floorplan floorplan app
hcheck floorplan-json floorplan app status --json
hcheck floorplan-path floorplan "$scratch/server/root/app"
hcheck floorplan-no-folder floorplan ./no-such-folder
hcheck floorplan-not-scanned floorplan "$scratch"
hcheck floorplan-open floorplan app open
hcheck floorplan-stop floorplan app stop
hcheck floorplan-note floorplan app open -m hi
hcheck floorplan-usage floorplan
hcheck floorplan-bad floorplan app draw
hcheck floorplan-unknown floorplan nosuch
hcheck floorplan-on floorplan app --on nosuch
hcheck floorplan-either floorplan app --backend "$CANOPY_API" --on x
hcheck floorplan-origin floorplan app --backend http://x/y
hcheck floorplan-down floorplan app --backend "$down"
hcheck archify archify app
hcheck archify-json archify app list --json
hcheck archify-none archify plain
hcheck archify-usage archify
hcheck archify-type archify app make --type mindmap
hcheck archify-type-rm archify app rm x --type erd
hcheck archify-note-rm archify app rm x -m why
hcheck archify-revise-note archify app revise architecture-app-20260101-090000
hcheck archify-rm-tracked archify app rm architecture-app-20260101-090000
hcheck archify-rm-unknown archify app rm nosuch
hcheck archify-rm-none archify plain rm nosuch
hcheck archify-rm-name archify app rm ../x
hcheck archify-save-unknown archify app save nosuch
hcheck archify-save-there archify app save architecture-app-20260101-090000 "$scratch/server.log"
gcheck archify-save archify app save architecture-app-20260101-090000
samepage archify-saved app.html "$mapped/.archify/architecture-app-20260101-090000/app.html"
gcheck archify-save-to archify app save sequence-login-20260102-090000 pages/login.html
samepage archify-saved-to pages/login.html "$mapped/.archify/sequence-login-20260102-090000/login.html"
gcheck archify-save-again archify app save architecture-app-20260101-090000
hcheck archify-unknown archify nosuch
hcheck archify-down archify app --backend "$down"
hcheck diagnosis diagnosis app
hcheck diagnosis-json diagnosis app status --json
hcheck diagnosis-none diagnosis plain
hcheck diagnosis-usage diagnosis
hcheck diagnosis-language diagnosis app run --language cobol
hcheck diagnosis-no-wait diagnosis app --no-wait
hcheck diagnosis-rm-tracked diagnosis app rm
hcheck diagnosis-rm-none diagnosis plain rm
hcheck diagnosis-save-none diagnosis plain save
gcheck diagnosis-save diagnosis app save
samepage diagnosis-saved repo.analysis.html "$mapped/.archify/diagnosis/analysis/repo.analysis.html"
gcheck diagnosis-save-again diagnosis app save
hcheck diagnosis-unknown diagnosis nosuch
hcheck diagnosis-down diagnosis app --backend "$down"
hcheck understand understand app
hcheck understand-json understand app status --json
hcheck understand-none understand plain
hcheck understand-stop understand app stop
hcheck understand-note understand app open -m hi
hcheck understand-usage understand
hcheck understand-bad understand app draw
hcheck understand-unknown understand nosuch
hcheck understand-on understand app --on nosuch
hcheck understand-down understand app --backend "$down"
# capacity: the kept readings, a held start that does not exist, the usages
# and a down backend; read and set, which run the CLI readers, only as
# usages and against the down one
hcheck capacity capacity
hcheck capacity-list capacity list
(export TZ=Asia/Tokyo && hcheck capacity-tokyo capacity)
hcheck capacity-json capacity --json
hcheck capacity-on capacity --on nosuch
hcheck capacity-on-self capacity --on scratch --json
hcheck capacity-release-unknown capacity release flow:nope
hcheck capacity-release-usage capacity release
hcheck capacity-usage capacity what
hcheck capacity-list-extra capacity list extra
hcheck capacity-set-usage capacity set
hcheck capacity-set-hold capacity set --normal 2
hcheck capacity-set-usd capacity set --usd -1
hcheck capacity-needs capacity --backend
hcheck capacity-down capacity --backend "$down"
hcheck capacity-json-down capacity --json --backend "$down"
hcheck capacity-read-down capacity read --backend "$down"
hcheck capacity-set-down capacity set --low 60% --backend "$down"
# costs: the ledger and the stand-in archive over each window, the share
hcheck costs costs
hcheck costs-today costs --days 1
hcheck costs-month-share costs --days 30 --share
hcheck costs-share costs --share
hcheck costs-days-usage costs --days 5
hcheck costs-days-missing costs --days
hcheck costs-stray costs --share stray
hcheck costs-on costs --on nosuch
hcheck costs-on-self costs --on scratch --days 30
hcheck costs-origin costs --backend http://x/y
hcheck costs-down costs --backend "$down"
# plugins: only the listing reads; no install, op or marketplace runs
hcheck plugins plugins
hcheck plugins-status plugins status
hcheck plugins-claude plugins list --agent claude
hcheck plugins-codex plugins list --agent codex
hcheck plugins-machine plugins list --machine nosuch
hcheck plugins-machine-self plugins list --machine scratch --agent claude
hcheck plugins-agent-bad plugins --agent hermes
hcheck plugins-usage plugins frob x
hcheck plugins-op-usage plugins enable
hcheck plugins-market-usage plugins marketplace frob x
hcheck plugins-search-usage plugins search memory
hcheck plugins-search-nosuch plugins search memory --machine nosuch
hcheck plugins-down plugins --backend "$down"
hcheck plugins-commit-down plugins commit --backend "$down"
# ---- people, clip and worktrees: steps that change the scratch server ----

# scheck <name> <args...> - hcheck for a step that changes something on the
# scratch server. An argument's @side becomes side-ts or side-rs, so each
# CLI makes and drops an object of its own, and that name is masked in the
# output; @clip is the clip id seeded for that side. stdin is $IN, else
# /dev/null, and $MASK, a sed expression, masks what each side mints.
scheck() {
  local name=$1 side out a code
  shift
  for side in ts rs; do
    local args=()
    for a in "$@"; do
      a=${a//@side/side-$side}
      if [ "$a" = @clip ]; then a=$(cat "$scratch/$side.clip"); fi
      args+=("$a")
    done
    out="$scratch/$side.$name"
    if [ "$side" = ts ]; then
      bun "$ts" "${args[@]}" <"${IN:-/dev/null}" >"$out.1" 2>"$out.2" && code=0 || code=$?
    else
      "$rs" "${args[@]}" <"${IN:-/dev/null}" >"$out.1" 2>"$out.2" && code=0 || code=$?
    fi
    { cat "$out.1"; echo "--- stderr"; cat "$out.2"; echo "--- exit $code"; } >"$out"
  done
  local masks=(-e 's/side-(ts|rs)/side-<x>/g')
  if [ -n "${MASK:-}" ]; then masks+=(-e "$MASK"); fi
  sed -E -i.bak "${masks[@]}" "$scratch/ts.$name" "$scratch/rs.$name"
  same "$name" "$scratch/ts.$name" "$scratch/rs.$name" "$*"
}

# people: the loopback caller is the owner. The TypeScript CLI files a team
# and two people first; a step run twice gives the same answer (a role, a
# team, off and on set again), or works on a person of its own side. An
# invite's code and time and a minted id are masked.
bun "$ts" people teams add Rio --folder "$scratch/server/root" >/dev/null
bun "$ts" people add Avery --team rio --no-invite >/dev/null
bun "$ts" people add Guest --role viewer --no-invite >/dev/null
ids='s/(p|t)-[a-z2-7]{8}/<id>/g'
hcheck people people
hcheck people-list people list
hcheck people-teams people teams
hcheck people-me people me
hcheck people-activity people activity --limit 5
hcheck people-role people role avery admin
hcheck people-role-back people role avery member
hcheck people-team people team avery none
hcheck people-team-back people team avery rio
hcheck people-rename people rename guest Guest
hcheck people-off people off guest
hcheck people-on people on guest
hcheck people-uninvite people uninvite guest
MASK='s/cnv_[A-Za-z0-9_-]+/<code>/g; s/until .*:$/until <when>:/' scheck people-invite people invite guest --hours 2
MASK=$ids scheck people-add people add Pat-@side --role viewer --no-invite
MASK="$ids; s/cnv_[A-Za-z0-9_-]+/<code>/g; s/until .*:$/until <when>:/" scheck people-add-invite people add Sam-@side --team Rio
scheck people-remove people remove Pat-@side
scheck people-remove-sam people rm Sam-@side
MASK=$ids scheck people-teams-add people teams add Crew-@side --folder /srv/crew
MASK=$ids scheck people-teams-set people teams set Crew-@side --folder /srv/a --folder /srv/b
scheck people-teams-rm people teams remove Crew-@side
hcheck people-usage people what
hcheck people-add-usage people add
hcheck people-add-role people add x --role boss
hcheck people-add-hours people add x --hours 0
hcheck people-add-team people add x --team nosuch
hcheck people-role-bad people role avery boss
hcheck people-nobody people role nobody viewer
hcheck people-teams-usage people teams set
hcheck people-activity-usage people activity x
hcheck people-origin people --backend http://x/y
hcheck people-down people --backend "$down"

# clip: the scratch server's own clipboard (CANOPY_TAILCHAN_URL=off keeps
# it there). The same text or file put twice is one clip moved to the top,
# so both sides print the same id; a clip to drop is seeded for each side,
# and clear runs once the TypeScript CLI has cleared, so both find nothing.
printf 'piped  text\nline two\n' >"$scratch/clip.txt"
printf '\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR' >"$scratch/clip.png"
printf '\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDRshot' >"$scratch/shot.png"
hcheck clip-none clip list
pin=$(bun "$ts" clip put "pin me" | awk '{print $1}')
hcheck clip-put clip put "first  text"
hcheck clip-words clip git log -n 5 --json
hcheck clip-link clip put https://example.com/a
IN=$scratch/clip.txt scheck clip-stdin clip
IN=$scratch/clip.png scheck clip-stdin-file clip put
hcheck clip-file clip --file "$scratch/shot.png"
hcheck clip-file-missing clip --file "$scratch/nosuch.png"
hcheck clip-file-dir clip -f "$scratch/server"
hcheck clip-file-usage clip list --file "$scratch/shot.png"
hcheck clip-secret clip put ghp_abcdefghijklmnopqrstuvwxyz0123456789
hcheck clip-blank clip put "  "
hcheck clips clips list
hcheck clip-list clip list -n 3
hcheck clip-json clip ls -n 2 --json
hcheck clip-get clip get 4
hcheck clip-get-id clip get "$pin"
hcheck clip-get-file-o clip get 1 -o "$scratch/got/clip.png"
hcheck clip-get-text-o clip get 3 -o "$scratch/got/text.txt"
# a file's bytes to stdout as they are, compared with cmp, since sed reads text
bun "$ts" clip get 1 <"/dev/null" >"$scratch/ts.clip-raw"
"$rs" clip get 1 <"/dev/null" >"$scratch/rs.clip-raw"
if cmp "$scratch/ts.clip-raw" "$scratch/rs.clip-raw" && cmp "$scratch/ts.clip-raw" "$scratch/shot.png"; then
  echo "same (clip-get-raw): canopy clip get 1 ($(wc -c <"$scratch/ts.clip-raw" | tr -d ' ') bytes)"
else
  echo "differs (clip-get-raw): canopy clip get 1" >&2
  exit 1
fi
hcheck clip-get-none clip get 99
hcheck clip-get-usage clip get 1 2
hcheck clip-pin clip pin "$pin"
hcheck clip-unpin clip unpin "$pin"
hcheck clip-pin-again clip pin "$pin"
bun "$ts" clip put "drop side-ts" | awk '{print $1}' >"$scratch/ts.clip"
bun "$ts" clip put "drop side-rs" | awk '{print $1}' >"$scratch/rs.clip"
MASK='s/c-[a-z2-7]{8}/<clip>/g' scheck clip-rm clip rm @clip
hcheck clip-rm-unknown clip delete c-zzzzzzzz
hcheck clip-pin-usage clip pin
hcheck clip-n clip list -n 1.5
hcheck clip-on clip list --on nosuch
hcheck clip-origin clip --backend http://x/y
hcheck clip-down clip list --backend "$down"
hcheck clip-put-down clip put x --backend "$down"
hcheck clip-pin-down clip pin c-zzzzzzzz --backend "$down"
hcheck clip-file-down clip --file "$scratch/shot.png" --backend "$down"
# unpinned first, so the list after shows no row whose age could tick over
bun "$ts" clip unpin "$pin" >/dev/null
bun "$ts" clip clear >/dev/null
hcheck clip-clear clip clear
hcheck clip-clear-usage clip clear x
hcheck clip-after clip list

# worktrees: kept trees on the scratch repo only. The TypeScript CLI makes
# one to keep and one for each side to remove, and waits for them to be
# ready; clean runs last, once the TypeScript CLI has cleaned, so both find
# nothing. Free disk and the ports of the side trees are masked.
bun "$ts" worktrees add app feat/kept --no-caches >/dev/null
bun "$ts" worktrees add app feat/side-ts --no-caches >/dev/null
bun "$ts" worktrees add app feat/side-rs --no-caches >/dev/null
for _ in $(seq 1 60); do
  trees=$(bun "$ts" worktrees app)
  case $trees in *preparing*) sleep 0.5 ;; *) break ;; esac
done
free='s/^free [0-9.,]+ (GB|MB) under/free <n> under/; s/"free": [0-9.e+]+/"free": <n>/'
MASK=$free scheck worktrees worktrees
MASK=$free scheck worktrees-repo worktrees app
MASK=$free scheck worktrees-path-form worktrees "$scratch/server/root/app"
MASK=$free scheck worktrees-json worktrees --json
hcheck worktrees-path worktrees path app feat/kept
hcheck worktrees-path-none worktrees path app nope
hcheck worktrees-auto-off worktrees auto app feat/kept off
hcheck worktrees-auto-on worktrees auto app feat/kept on
hcheck worktrees-sync worktrees sync app feat/kept
hcheck worktrees-add-twin worktrees add app feat/kept --no-caches
hcheck worktrees-add-none worktrees add nosuch feat/x
scheck worktrees-rm worktrees rm app feat/@side --delete-branch
hcheck worktrees-rm-none worktrees rm app nosuch
hcheck worktrees-merge-none worktrees merge app nosuch --no-squash
hcheck worktrees-warm worktrees warm app
hcheck worktrees-warm-0 worktrees warm app 0
hcheck worktrees-warm-bad worktrees warm app 3
hcheck worktrees-prune worktrees prune
hcheck worktrees-prune-repo worktrees prune app
hcheck worktrees-start worktrees start app nosuch
hcheck worktrees-stop worktrees stop app nosuch dev
hcheck worktrees-start-usage worktrees start app x --json
hcheck worktrees-shell-init worktrees shell-init
hcheck worktrees-shell-init-usage worktrees shell-init x
hcheck worktrees-usage worktrees app extra
hcheck worktrees-backend worktrees --backend
hcheck worktrees-origin worktrees --backend http://x/y
hcheck worktrees-down worktrees --backend "$down"
bun "$ts" worktrees clean >/dev/null
hcheck worktrees-clean worktrees clean
hcheck worktrees-clean-repo worktrees clean app
MASK=$free scheck worktrees-after worktrees
# workflow: this machine's bundled and user files, a scratch file checked,
# and the server's list for the scratch repo with its modes
hcheck workflow-usage workflow
hcheck workflow-bad workflow draw
hcheck workflow-list workflow list
hcheck workflow-show workflow show ship
hcheck workflow-show-dot workflow show ship --dot
hcheck workflow-show-user workflow show fan
hcheck workflow-show-broken workflow show broken
hcheck workflow-show-unlisted workflow show quiet
hcheck workflow-show-none workflow show nope
hcheck workflow-show-usage workflow show
hcheck workflow-check workflow check "$scratch/flows/fan.md"
hcheck workflow-check-bad workflow check "$scratch/flows/bad.md"
hcheck workflow-check-none workflow check "$scratch/flows/none.md"
hcheck workflow-check-usage workflow check a b
hcheck workflow-check-repo workflow check x --repo app
hcheck workflow-repo workflow list --repo app
hcheck workflow-repo-show workflow show tidy --repo app
hcheck workflow-repo-dot workflow show tidy --repo app --dot
hcheck workflow-repo-ship workflow show ship --repo app
hcheck workflow-repo-path workflow list --repo "$scratch/server/root/app"
hcheck workflow-repo-folder workflow list --repo "$scratch/no-such-folder"
hcheck workflow-repo-none workflow list --repo nosuch
hcheck workflow-repo-needs workflow list --repo
hcheck workflow-down workflow list --repo app --backend "$down"

# health: the scratch repo's checks, which the server found down or off
# long before now, so their states hold still; canopy's own pieces are left
# out, since a disk's free space moves between the two runs
hcheck health-repo health --repo app
hcheck health-repo-json health list --repo app --json
hcheck health-repo-bad health --repo app --bad
hcheck health-repo-none health --repo nosuch
hcheck health-nothing-down health --repo nosuch --bad
hcheck health-show health show repo:app:site
hcheck health-show-json health show repo:app:db --json
hcheck health-show-off health show repo:app:smoke
hcheck health-show-none health show nope
hcheck health-show-usage health show
hcheck health-heal-none health heal nope
hcheck health-heal-usage health heal
hcheck health-checks health checks app
hcheck health-checks-json health checks app --json
hcheck health-checks-path health checks "$scratch/server/root/app"
hcheck health-checks-none health checks nosuch
hcheck health-checks-usage health checks
hcheck health-rm-repo health rm app site
hcheck health-rm-none health rm app nope
hcheck health-rm-usage health rm app
hcheck health-add-kind health add app web
hcheck health-add-value health add app web --port
hcheck health-add-flag health add app web --port 80 --nope
hcheck health-add-name health add app "Bad Name" --port 80
hcheck health-add-port health add app web --port 70000
hcheck health-add-usage health add app
hcheck health-usage health what
hcheck health-extra health list extra
hcheck health-on health --on nosuch
hcheck health-origin health --backend http://x/y
hcheck health-down health --backend "$down"
hcheck health-down-json health --json --backend "$down"
hcheck health-watch-down health watch --backend "$down"
hcheck health-lint health lint "$scratch/server/root/app"
hcheck health-lint-none health lint "$scratch/no-such-folder"
both 'mkdir starter && printf "{\"scripts\": {\"dev\": \"vite\"}}\n" >starter/package.json'
gcheck health-init health init starter
gcheck health-init-again health init starter
gcheck health-lint-starter health lint starter
gcheck health-init-empty health init empty

# ---- run and runs: kept transcripts, refusals and reads ----
# No step starts a run, a fork, a side question, a child or a flow. The
# scratch server starts none, so its live list is always empty: ls says no
# runs going, and name, stop, say, interrupt, side and model on an id find
# no run. Every start names a repo the server does not scan (nosuch), so
# even one a CLI failed to refuse would be refused by the server before
# anything starts; a child names a parent that is not there, a pickup a
# flow that is not there, and the rest go to a port nothing listens on or
# are refused before the backend is asked. A fork asks only for a run that
# does not exist; the kept runs work in gone/app, which the server does not
# scan, so a fork of one would be refused too. The run log is seeded in
# its own format, <config>/runs/<id>/run.json and wire.jsonl.gz, gzipped so
# the server's recovery of open transcripts leaves it be: a finished run
# with a name, a branch, a cost and a wire with an ask in it; a failed side
# question that kept no steps, only tokens and a wire cut at its limit; and
# a wire with no record, which the listing shows and show cannot find.
# Each ended days ago, well inside the thirty days a transcript is kept, so
# the ages hold still and prune removes nothing.
runs="$seed/runs"
mkdir -p "$runs/k1aaaaaa" "$runs/k2bbbbbb" "$runs/k3cccccc"
now_s=$(date +%s)
t0=$(((now_s - 216000) * 1000))
t1=$(((now_s - 475200) * 1000))
t2=$(((now_s - 1814400) * 1000))
cat >"$runs/k1aaaaaa/run.json" <<JSON
{"id": "k1aaaaaa", "repoId": "gone/app", "action": "ask", "verb": "ask", "progress": "", "expectsChange": true,
 "chat": false, "harness": "claude", "note": "tidy the readme\nand the docs", "status": "done",
 "startedAt": $t0, "endedAt": $((t0 + 125000)), "name": "tidy readme",
 "branch": {"name": "run/tidy-k1aaaaaa", "target": "main", "base": "b0", "dir": "/nowhere/w", "origin": "o-k1", "state": "ready"},
 "steps": [
  {"id": "1", "at": $((t0 + 1500)), "kind": "note", "text": "on branch run/tidy-k1aaaaaa"},
  {"id": "2", "at": $((t0 + 2000)), "kind": "text", "text": "Looking at the readme."},
  {"id": "3", "at": $((t0 + 3000)), "kind": "tool", "tool": {"name": "Bash", "title": "git status", "status": "ok"}},
  {"id": "4", "at": $((t0 + 3500)), "kind": "text", "text": "a subagent's word", "parent": "3"},
  {"id": "5", "at": $((t0 + 6000)), "kind": "text", "text": "Done."}],
 "prompt": null, "result": {"text": "ok", "durationMs": 125000, "turns": 3, "costUsd": 0.4251, "model": "opus"}}
JSON
cat >"$runs/k1aaaaaa/wire.jsonl" <<JSON
{"canopy":"start","at":$t0,"run":"k1aaaaaa","repo":"gone/app","action":"ask","harness":"claude","argv":["claude","-p"]}
{"canopy":"in","at":$((t0 + 1000)),"line":"{\"type\":\"user\",\"message\":{\"content\":\"tidy the readme\"}}"}
{"canopy":"tick","at":$((t0 + 2000))}
{"type":"assistant","message":{"content":[{"type":"text","text":"Looking at the readme."}]}}
{"canopy":"tick","at":$((t0 + 3000))}
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"git status"}}]}}
{"canopy":"tick","at":$((t0 + 4000))}
{"type":"control_request","request_id":"q1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"git status"}}}
{"canopy":"in","at":$((t0 + 5000)),"line":"{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"q1\",\"response\":{\"behavior\":\"allow\"}}}"}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"clean"}]}}
{"canopy":"tick","at":$((t0 + 6000))}
{"type":"assistant","message":{"content":[{"type":"text","text":"Done."}]}}
{"canopy":"end","at":$((t0 + 125000)),"status":"done"}
JSON
cat >"$runs/k2bbbbbb/run.json" <<JSON
{"id": "k2bbbbbb", "repoId": "gone/app", "action": "chat", "verb": "chat", "progress": "", "expectsChange": false,
 "chat": true, "harness": "claude", "note": "", "status": "failed", "startedAt": $t1, "endedAt": $((t1 + 3000)),
 "name": "retry default", "sideOf": {"run": "k1aaaaaa", "title": "tidy readme"}, "steps": [], "prompt": null,
 "result": {"text": "", "durationMs": 3000, "turns": 1, "model": "sonnet",
            "tokens": {"input": 12000, "cachedInput": 0, "output": 345, "reasoning": 0, "total": 12345}}}
JSON
cat >"$runs/k2bbbbbb/wire.jsonl" <<JSON
{"canopy":"start","at":$t1,"run":"k2bbbbbb","repo":"gone/app","action":"chat","harness":"claude","argv":[]}
{"canopy":"tick","at":$((t1 + 1000))}
{"type":"assistant","message":{"content":[{"type":"text","text":"The default is three tries."}]}}
{"canopy":"tick","at":$((t1 + 2000))}
{"type":"assistant","message":{"content":[{"type":"text","text":"Each waits twice as long."}]}}
{"canopy":"cut","at":$((t1 + 3000)),"bytes":4096}
JSON
printf '{"canopy":"start","at":%s,"run":"k3cccccc","repo":"gone/old","action":"propose","harness":"codex","argv":[]}\n' \
  "$t2" >"$runs/k3cccccc/wire.jsonl"
for id in k1aaaaaa k2bbbbbb k3cccccc; do gzip -n "$runs/$id/wire.jsonl"; done
# touch -d @seconds is GNU only; BSD touch on a Mac refuses it
python3 -c 'import os, sys; t = int(sys.argv[1]); os.utime(sys.argv[2], (t, t))' "$((t2 / 1000 + 43200))" "$runs/k3cccccc/wire.jsonl.gz"
hcheck run-kept run
hcheck run-kept-slash run --backend "$CANOPY_API/"
hcheck run-show run show k1aaaaaa
hcheck run-show-wire run show k1aaaaaa --wire
hcheck run-show-side run show k2bbbbbb
hcheck run-show-side-wire run show --wire k2bbbbbb
hcheck run-show-head run show k3cccccc
hcheck run-show-none run show nosuch
hcheck run-show-bad run show x/y
hcheck run-show-usage run show
hcheck run-show-out run show k1aaaaaa --out f.md
hcheck run-export run export k1aaaaaa
hcheck run-export-side run export k2bbbbbb
gcheck run-export-out run export k1aaaaaa --out run.md
if cmp "$scratch/ts/run.md" "$scratch/rs/run.md"; then
  echo "same (run-export-file): canopy run export k1aaaaaa --out run.md ($(wc -c <"$scratch/ts/run.md" | tr -d ' ') bytes)"
else
  echo "differs (run-export-file): canopy run export k1aaaaaa --out run.md" >&2
  exit 1
fi
hcheck run-export-nodir run export k1aaaaaa --out "$scratch/nodir/run.md"
hcheck run-export-dir run export k1aaaaaa --out "$scratch"
hcheck run-export-flag run export k1aaaaaa --out --bad
hcheck run-export-none run export nosuch
hcheck run-export-usage run export
hcheck run-ls run ls
hcheck run-ls-token run ls --token bogus
hcheck run-ls-usage run ls extra
hcheck run-name-none run name nosuch slow build
hcheck run-name-usage run name nosuch
hcheck run-stop-none run stop nosuch
hcheck run-stop-usage run stop nosuch extra
hcheck run-say-none run say nosuch use bun here
hcheck run-say-usage run say nosuch
hcheck run-interrupt-none run interrupt nosuch do this instead
hcheck run-side-none run side nosuch what does it default to
hcheck run-side-model run side nosuch hi --model
hcheck run-side-usage run side nosuch
hcheck run-model-none run model nosuch sonnet
hcheck run-model-usage run model nosuch
hcheck run-fork-none run fork nosuch
hcheck run-fork-at run fork k1aaaaaa --at 0
hcheck run-fork-profile run fork k1aaaaaa --profile
hcheck run-fork-note run fork k1aaaaaa -m
hcheck run-fork-extra run fork k1aaaaaa extra
hcheck run-fork-bad run fork x/y
hcheck run-fork-usage run fork
hcheck run-prune run prune
hcheck run-prune-usage run prune extra
hcheck run-bad-sub run --wire
hcheck run-out-word run --out f
hcheck run-origin run --backend http://x/y
hcheck run-needs run --backend
hcheck run-down run --backend "$down"
hcheck run-show-down run show k1aaaaaa --backend "$down"
hcheck run-export-down run export k1aaaaaa --backend "$down"
hcheck run-ls-down run ls --backend "$down"
# a start, refused before the backend is asked, or by a repo, a folder or
# a backend that is not there
hcheck run-usage run nosuch
hcheck run-extra run nosuch ask more
hcheck run-action run nosuch build
hcheck run-times run nosuch ask --times 4
hcheck run-times-word run nosuch ask --times two
hcheck run-times-needs run nosuch ask --times
hcheck run-auto-land run nosuch ask --auto-land
hcheck run-tools run nosuch ask --tools --no-tools
hcheck run-priority run nosuch ask --priority urgent
hcheck run-reviewers run nosuch ask --times 2 --reviewers 3
hcheck run-reviewers-one run nosuch ask --reviewers 2
hcheck run-profiles run nosuch ask --times 2 --profiles a,b,c
hcheck run-profiles-one run nosuch ask --profiles a
hcheck run-name-blank run nosuch ask --name "  "
hcheck run-name-group run nosuch ask --name x --times 2
hcheck run-name-coord run nosuch coordinate --name x
hcheck run-loadout-needs run nosuch ask --loadout
hcheck run-loadout-group run nosuch ask --loadout docs --times 2
hcheck run-note-needs run nosuch ask -m
hcheck run-either run nosuch ask --backend "$CANOPY_API" --on x
hcheck run-start-origin run nosuch ask --backend http://x/y
hcheck run-on-none run nosuch ask --on nosuch
hcheck run-repo-none run nosuch ask -m "look"
hcheck run-repo-none-on run nosuch ask --on scratch
hcheck run-repo-none-group run nosuch propose --times 2 --profiles ,fast --reviewers 2 --auto-land --pr
hcheck run-repo-none-loadout run nosuch ask --loadout docs --priority low --no-tools --name "slow build"
hcheck run-folder-none run "$scratch/no-such-folder" ask
hcheck run-folder-unscanned run "$scratch/server" ask
gcheck run-folder-dot run . ask
hcheck run-start-down run nosuch ask --backend "$down"
hcheck run-loadout-down run nosuch ask --loadout docs --backend "$down"
hcheck run-pickup-none run pickup f-nosuch
hcheck run-pickup-usage run pickup
hcheck run-pickup-extra run pickup f-1 f-2
hcheck run-pickup-on run pickup f-1 --on nosuch
hcheck run-pickup-either run pickup f-1 --backend "$CANOPY_API" --on x
hcheck run-pickup-down run pickup f-1 --backend "$down"
hcheck runs-usage runs
hcheck runs-child-usage runs child nosuch --note x
hcheck runs-child-blank runs child nosuch --note " " --parent p
hcheck runs-child-none runs child nosuch --note "a part" --parent nosuch --action propose
hcheck runs-child-folder runs child "$scratch/no-such-folder" --note x --parent p
hcheck runs-child-either runs child nosuch --note x --parent p --backend "$CANOPY_API" --on x
hcheck runs-child-origin runs child nosuch --note x --parent p --backend http://x/y
hcheck runs-child-on runs child nosuch --note x --parent p --on nosuch
hcheck runs-child-down runs child nosuch --note x --parent p --backend "$down"
# ---- library and helper ----

# library: the Library's Python adapter on a scratch workspace (two repos
# with a commit and one with none, at its root, which the adapter files as
# projects), never ~/dev. Each CLI gets a config dir of
# its own under its side's folder, so the state each adapter writes is
# compared too, file by file with its mode and its clock masked. Steps run
# from the workspace's root, so a bare `library tags` reads it as "."; no
# python3 on PATH is tried with PATH holding only bun's folder.
libroot=$scratch/libroot
mkdir -p "$libroot"
for n in alpha beta; do
  git init -q -b main "$libroot/$n"
  printf '# %s\n\nA fixture.\n' "$n" >"$libroot/$n/README.md"
  git -C "$libroot/$n" add -A && git -C "$libroot/$n" commit -q -m first
done
git init -q -b main "$libroot/lonely"
echo x >"$libroot/lonely/x"

# lcheck <name> <args...> - both CLIs from the workspace's root, each with
# its own config dir; LPATH, when set, is the PATH both run with
lcheck() {
  local name=$1 side out code pre=()
  shift
  if [ -n "${LPATH:-}" ]; then pre=(env PATH="$LPATH"); fi
  for side in ts rs; do
    out="$scratch/$side.$name"
    if [ "$side" = ts ]; then
      (cd "$libroot" && CANOPY_CONFIG_DIR="$scratch/ts/libcfg" ${pre[@]+"${pre[@]}"} "$bun" "$ts" "$@") >"$out.1" 2>"$out.2" && code=0 || code=$?
    else
      (cd "$libroot" && CANOPY_CONFIG_DIR="$scratch/rs/libcfg" ${pre[@]+"${pre[@]}"} "$rs" "$@") >"$out.1" 2>"$out.2" && code=0 || code=$?
    fi
    { cat "$out.1"; echo "--- stderr"; cat "$out.2"; echo "--- exit $code"; } >"$out"
  done
  same "$name" "$scratch/ts.$name" "$scratch/rs.$name" "$*"
}

# lstate <name> - the Library state each side's adapter wrote
lstate() {
  local name=$1 side dir f
  for side in ts rs; do
    for dir in "$scratch/$side"/libcfg/library/*; do
      echo "== $(basename "$dir")"
      (cd "$dir" && for f in $(ls -A | LC_ALL=C sort); do
        if [ -f "$f" ]; then
          echo "== $f $(stat -c %a "$f" 2>/dev/null || stat -f %Lp "$f")"
          sed -E 's/[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}[-+][0-9]{2}:[0-9]{2}/<time>/g' "$f"
          echo
        else
          echo "== $f/"
        fi
      done)
    done >"$scratch/$side.$name"
  done
  same "$name" "$scratch/ts.$name" "$scratch/rs.$name" "library state"
}

lcheck lib-index library --root "$libroot" index
lcheck lib-doctor library --root "$libroot" doctor
lstate lib-state
lcheck lib-relate library --root "$libroot" relate alpha beta
lcheck lib-tag library --token bogus --root "$libroot" tag alpha fixture
lcheck lib-cwd library tags
lstate lib-state-after
lcheck lib-bogus library --root "$libroot" bogus
lcheck lib-bare library --root "$libroot"
lcheck lib-help library --root "$libroot" --help
lcheck lib-serve library --root "$libroot" serve
lcheck lib-root-last library tags --root
lcheck lib-missing library --root "$scratch/no-such-folder" index
lcheck lib-file library --root "$libroot/alpha/README.md" index
LPATH=$(dirname "$bun") lcheck lib-no-python library --root "$libroot" index

# library sync on the scratch server, whose librarySync is off: the status,
# the refusals a pull, an adopt and an accept get there, the usages, and a
# backend that does not answer. The TypeScript CLI seeds first, so both
# CLIs then find it joined.
hcheck libsync-status library sync --status
hcheck libsync-pull library sync
hcheck libsync-adopt library sync --adopt nosuch
hcheck libsync-accept library sync --accept nosuch
bun "$ts" library sync --seed >/dev/null
hcheck libsync-seed library sync --seed
hcheck libsync-joined library --root /nowhere sync --status --token bogus
hcheck libsync-usage library sync --seed --status
hcheck libsync-word library sync now
hcheck libsync-empty library sync --adopt ""
hcheck libsync-help library sync --help
hcheck libsync-down library sync --status --backend "$down"
hcheck libsync-name library sync --status --backend http://x/y

# helper: its refusals, a pair the scratch server refuses (a wrong first
# code) and one it approves, after which the loop registers with the
# scratch server and is stopped. Each side keeps its
# helper token in a config dir of its own; the time, the pair code and the
# token are masked, and its file's mode and line count printed.
hcheck helper-scheme helper --backend ftp://x
hcheck helper-url helper --backend http://
hcheck helper-openers helper --openers kitty,,emacs --backend "$down"
hcheck helper-down helper --pair --backend "$down"
hcheck helper-dns helper --pair --backend http://nosuch.invalid
stamp='s/^[0-9]{1,2}:[0-9]{2}:[0-9]{2} [AP]M/<time>/; s/pair code [A-Z0-9]+/pair code <code>/'
MASK=$stamp scheck helper-code helper --pair --code WRONG1 --backend "$CANOPY_API"
for side in ts rs; do
  out="$scratch/$side.helper-pair"
  if [ "$side" = ts ]; then cli=("$bun" "$ts"); else cli=("$rs"); fi
  CANOPY_CONFIG_DIR="$scratch/$side/helpercfg" "${cli[@]}" helper --pair --backend "$CANOPY_API" \
    --name parity --openers "" --no-emulators >"$out.1" 2>"$out.2" &
  helper=$!
  for _ in $(seq 1 40); do grep -q "pair code" "$out.1" && break; sleep 0.25; done
  pending=$(curl -s "$CANOPY_API/api/auth" | "$bun" -e '
    const a = await Bun.stdin.json();
    console.log((a.pending ?? []).filter((p) => p.kind === "helper").at(-1)?.id ?? "")')
  curl -s -o /dev/null -X POST -H 'content-type: application/json' -d "{\"id\": \"$pending\"}" "$CANOPY_API/api/auth/approve"
  for _ in $(seq 1 60); do grep -q "registered" "$out.1" && break; sleep 0.25; done
  kill -TERM "$helper"
  wait "$helper" && code=0 || code=$?
  for f in "$scratch/$side/helpercfg"/token-helper-*; do
    echo "$(basename "$f") $(stat -c %a "$f" 2>/dev/null || stat -f %Lp "$f") $(wc -l <"$f" | tr -d ' ') line"
    sed -E 's/^cnp_helper_[A-Za-z0-9_-]+$/cnp_helper_<token>/' "$f"
  done >"$out.3"
  { cat "$out.1"; echo "--- stderr"; cat "$out.2"; echo "--- exit $code"; echo "--- token"; cat "$out.3"; } >"$out"
done
sed -E -i.bak "$stamp" "$scratch/ts.helper-pair" "$scratch/rs.helper-pair"
same helper-pair "$scratch/ts.helper-pair" "$scratch/rs.helper-pair" "helper --pair, approved, then the loop"

# push test and ls (web push) on the scratch server, which made its key and
# has no browser to send to
hcheck push-ls push ls
hcheck push-test push test
hcheck push-usage push ls extra
hcheck push-down push test --backend "$down"
hcheck push-name push ls --backend http://x/y

# source: the bare listing of the CLIs' own config, empty and then with a
# local, an ssh and a forge folder the TypeScript CLI adds (the block after
# this one compares add and rm themselves)
hcheck sources-none source
bun "$ts" source add "$scratch/server/root" --label Scratch >/dev/null
bun "$ts" source add /home/x/dev --host mini >/dev/null
bun "$ts" source add --forgejo https://git.example --label Forge >/dev/null
hcheck sources sources
hcheck source source

# ---- source add|rm, tenant register|unregister, spec and spec drift ----

# The config writers run on a config dir of their own per side and step,
# seeded with the same config.json or none: no file, an empty one, sources,
# tenants, peers, every field with junk in it (the shapes canopy-core's
# store tests read, written by the TypeScript's own saveConfig), a valid
# array, string and number, a file that is not JSON, one JavaScript reads
# and serde_json cannot hold (canopy-rs hands that run to the TypeScript),
# a locked file and a folder that does not exist yet. Each step compares
# stdout, stderr, the exit code and every file left in that folder: names,
# modes and bytes. A local folder is added by a relative path from one
# shared folder, so both sides store the same absolute path.
shapes=$scratch/shapes
mkdir -p "$shapes" "$scratch/cwd"
"$bun" -e '
  const [from, to] = process.argv.slice(1);
  const f = JSON.parse(require("fs").readFileSync(from, "utf8"));
  for (const [name, s] of Object.entries(f)) if (s.input !== null) require("fs").writeFileSync(`${to}/${name}`, s.input);
' "$here/rust/crates/canopy-core/src/store/config-shapes.json" "$shapes"
printf '{"port": 1e400, "sources": []}' >"$shapes/unheld"
cp "$shapes/empty" "$shapes/locked"

# ccheck <name> <shape|none|deep> <args...> - both CLIs, each on its own copy
# of the shape, from the shared folder
ccheck() {
  local name=$1 shape=$2 side out code d c f
  shift 2
  for side in ts rs; do
    d=$scratch/cfg/$side/$name
    c=$d
    mkdir -p "$d"
    case $shape in
      none) ;;
      deep) c=$d/a/b ;;
      *) cp "$shapes/$shape" "$d/config.json" ;;
    esac
    if [ "$shape" = locked ]; then chmod 000 "$d/config.json"; fi
    out="$scratch/$side.$name"
    if [ "$side" = ts ]; then
      (cd "$scratch/cwd" && CANOPY_CONFIG_DIR="$c" bun "$ts" "$@") >"$out.1" 2>"$out.2" && code=0 || code=$?
    else
      (cd "$scratch/cwd" && CANOPY_CONFIG_DIR="$c" "$rs" "$@") >"$out.1" 2>"$out.2" && code=0 || code=$?
    fi
    if [ "$shape" = locked ]; then chmod 600 "$d/config.json"; fi
    {
      cat "$out.1"; echo "--- stderr"; cat "$out.2"; echo "--- exit $code"; echo "--- files"
      (cd "$d" && find . -type f | LC_ALL=C sort | while read -r f; do
        printf '%s %s\n' "$(ls -l "$f" | cut -c1-10)" "$f"
        cat "$f"
        echo "<eof>"
      done)
    } >"$out"
  done
  sed -E -i.bak -e "s#($real|$scratch)/cfg/(ts|rs)/#<cfg>/#g" -e 's/corrupt-[0-9]+/corrupt-<ms>/g' "$scratch/ts.$name" "$scratch/rs.$name"
  same "$name" "$scratch/ts.$name" "$scratch/rs.$name" "$* (on $shape)"
}

for shape in none empty sources tenants peers kitchen array string number corrupt unheld locked deep; do
  ccheck "source-add-$shape" "$shape" source add work --label "My Work"
done
printf '{"workspaces":[{"name":"both","repos":["/a","/b","/a"],"color":"sky","primary":"/a"}]}' >"$shapes/workspace"
ccheck ws-empty none ws
ccheck ws-list workspace ws
ccheck ws-create none ws create both a b a
ccheck ws-add workspace ws add both /a /c
ccheck ws-rm-member workspace ws rm both /a
ccheck ws-rm workspace ws rm both
ccheck ws-empty-members empty ws create both
ccheck ws-missing workspace ws open missing
ccheck ws-bad-opener workspace ws open both --app unknown
ccheck launch-usage none launch
ccheck launch-settings none launch work --build "bun run build" --asset "*.zip"
ccheck launch-reset empty launch work --run ""
ccheck open-usage empty open
ccheck open-bad-app empty open --app unknown
ccheck source-add-ssh empty source add /home/x/dev --host mini
ccheck source-add-ssh-user peers source add /srv/a --host eric@gpd
ccheck source-add-forge sources source add --forgejo https://git.other.example --token /t/forgejo --label Other
ccheck source-add-forge-plain none source add --forgejo http://192.168.1.76:3030
ccheck source-add-dup sources source add /w
ccheck source-add-dup-forge sources source add --forgejo https://git.example
ccheck source-add-dup-ssh sources source add /home/e/dev --host mini
ccheck source-add-other-host sources source add /home/e/dev --host gpd
ccheck source-add-taken-id sources source add elsewhere --label work
ccheck source-add-launch-id none source add elsewhere --label launch
ccheck source-add-blank-label none source add /srv/My_Repos/ --label "  "
ccheck source-add-slug none source add x --label "***"
ccheck source-add-bad-host empty source add /x --host "bad host"
ccheck source-add-usage empty source add
ccheck source-add-flag-left none source add --label
ccheck source-add-token-flag none source add work --token t
ccheck source-rm sources source rm mini
ccheck source-rm-none sources source rm nosuch
ccheck source-rm-kitchen kitchen source rm nosuch
ccheck source-rm-no-file none source rm x
ccheck source-rm-usage empty source rm
ccheck source-unknown empty source frob
ccheck source-token empty source --token t
ccheck sources-kitchen kitchen sources
ccheck sources-corrupt corrupt source
ccheck sources-unheld unheld source

# tenant register and unregister: the registry write alone, on each shape
for shape in none empty sources tenants peers kitchen corrupt unheld locked deep; do
  ccheck "tenant-register-$shape" "$shape" tenant register acme http://127.0.0.1:7880
done
ccheck tenant-register-again tenants tenant register acme http://127.0.0.1:7881
ccheck tenant-register-own tenants tenant register mac http://127.0.0.1:7880
ccheck tenant-register-off-range empty tenant register newt http://127.0.0.1:7850
ccheck tenant-register-no-port empty tenant register newt http://127.0.0.1
ccheck tenant-register-url empty tenant register newt http://x/y
ccheck tenant-register-usage empty tenant register newt
for shape in tenants none kitchen; do
  ccheck "tenant-unregister-$shape" "$shape" tenant unregister acme
done
ccheck tenant-unregister-own tenants tenant unregister mac
ccheck tenant-unregister-public tenants tenant unregister pub
ccheck tenant-unregister-usage empty tenant unregister

# spec: sync, check and status on scratch repos in each side's own copy
# (a fresh one, one that will drift, one behind, one whose record holds a
# half spec.ts does not know, and one never adopted), then the trees
# compared file by file
both 'mkdir specs && for r in fresh drifting behind odd plain; do git init -q specs/$r; done
  printf "# CLAUDE.md\n\nown rules\n" >specs/drifting/CLAUDE.md'
gcheck spec-sync-usage spec sync
gcheck spec-sync-both spec sync specs/fresh --visual --doc
gcheck spec-sync-fresh spec sync specs/fresh
gcheck spec-sync-again spec sync specs/fresh
gcheck spec-sync-visual spec sync specs/fresh --visual
gcheck spec-sync-doc spec sync specs/fresh --doc
gcheck spec-sync-claude spec sync specs/drifting
gcheck spec-sync-behind spec sync specs/behind --visual
both 'sed -i.bak "s/\"version\": \"[^\"]*\"/\"version\": \"0.0.1\"/" specs/behind/.canopy/spec.json && rm specs/behind/.canopy/spec.json.bak
  printf "hand made\n" >>specs/drifting/CLAUDE.md
  mkdir specs/odd/.canopy && printf "{\"version\": \"0.9.0\", \"halves\": [\"doc\", \"later\", 2], \"blocks\": []}" >specs/odd/.canopy/spec.json'
gcheck spec-check-fresh spec check specs/fresh
gcheck spec-check-drifted spec check specs/drifting
gcheck spec-check-behind spec check specs/behind
gcheck spec-check-plain spec check specs/plain
gcheck spec-check-missing spec check specs/nope
gcheck spec-status spec status specs
gcheck spec-bare-status spec
gcheck spec-sync-odd spec sync specs/odd
gcheck spec-sync-upgrade spec sync specs/behind
gcheck spec-sync-missing spec sync specs/nope
gcheck spec-usage spec frob
gcheck spec-status-after spec status specs
if diff -r -x .git "$scratch/ts/specs" "$scratch/rs/specs"; then
  echo "same (spec-files): the files spec sync wrote ($(find "$scratch/ts/specs" -path '*/.git' -prune -o -type f -print | wc -l | tr -d ' ') files)"
else
  echo "differs (spec-files): the files spec sync wrote" >&2
  exit 1
fi

# spec drift: the scratch server keeps no converge report, a port nothing
# listens on, the usage, then a stand-in backend that answers
# /api/backends with itself under a second name and /api/triggers with
# four converge events (stale, fixed, clean, one still checking) and one
# that is not a converge event, so both CLIs list two backends' lines
hcheck spec-drift spec drift
hcheck spec-drift-all spec drift --all
hcheck spec-drift-repo spec drift app --all
hcheck spec-drift-usage spec drift a b
hcheck spec-drift-down spec drift --backend "$down"
hcheck spec-drift-token spec drift --token bogus
drift_port=$("$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);')
drift_now=$("$bun" -e 'console.log(Date.now())')
"$bun" -e '
  const [port, now] = process.argv.slice(1).map(Number);
  const H = 3_600_000;
  const ev = (o) => ({ id: "e", rule: "spec-weekly", source: "schedule", service: "schedule", key: "k", title: "t", note: "",
    repoId: "web/shop", workflow: "spec-converge", land: "queue", status: "ready", count: 1, firstAt: now - 2 * H, lastAt: now - H, ...o });
  const events = [
    ev({ id: "a", summary: "drift: 2\n- stack: SPEC.md says Vite 8.3.2, bun.lock has 8.4.0\n- commands: no lint:fix" }),
    ev({ id: "b", repoId: "web/api", status: "no-fix", summary: "drift: none", firstAt: now - 3 * H }),
    ev({ id: "c", repoId: "Ai/bot", status: "merged", summary: "Here it is.\nDRIFT: 1\n- scope: a telemetry folder", firstAt: now - 26 * H }),
    ev({ id: "d", repoId: "web_x/app", status: "review", pr: { number: 7, url: "u" }, summary: "drift: 3", firstAt: now - 50 * H }),
    ev({ id: "e", repoId: "web/shop", status: "working", firstAt: now }),
    ev({ id: "f", repoId: "web/z", workflow: "sentry-triage-fix", summary: "drift: 9" }),
  ];
  Bun.serve({ port, hostname: "127.0.0.1", fetch(req) {
    const path = new URL(req.url).pathname;
    if (path === "/api/backends") return Response.json({ self: "home", backends: [{ name: "home", tailnet: `http://127.0.0.1:${port}` }, { name: "mini", tailnet: `http://127.0.0.1:${port}` }] });
    if (path === "/api/triggers") return Response.json({ rules: [], problems: [], keeping: true, events });
    return new Response("{}", { status: 404 });
  } });
' "$drift_port" "$drift_now" >/dev/null 2>&1 &
drift_server=$!
for _ in $(seq 1 40); do
  if curl -sf -o /dev/null "http://127.0.0.1:$drift_port/api/backends"; then break; fi
  sleep 0.25
done
(
  trap 'kill $drift_server 2>/dev/null || true' EXIT
  export CANOPY_API="http://127.0.0.1:$drift_port"
  hcheck spec-drift-two spec drift
  hcheck spec-drift-two-all spec drift --all
  hcheck spec-drift-shop spec drift shop
  hcheck spec-drift-api spec drift web/api --all
  hcheck spec-drift-api-clean spec drift web/api
  hcheck spec-drift-one spec drift --all --backend "http://127.0.0.1:$drift_port/"
)

# ---- coordinator, mcp, tenant and auth ----

# coordinator: the scratch server runs no coordinator, so a new goal is
# refused before its form is read (409), and hold, resume and start name a
# run that does not exist. Nothing starts or stops a coordinator.
printf 'goal notes\n' >"$scratch/goal.md"
hcheck coord coordinator
hcheck coord-json coordinator --json
hcheck coord-run coordinator c0ffee12
hcheck coord-run-json coordinator c0ffee12 --json
hcheck coord-hold coordinator hold c0ffee12
hcheck coord-resume coordinator resume c0ffee12
hcheck coord-start coordinator start c0ffee12
hcheck coord-start-ids coordinator start c0ffee12 t1 t2
hcheck coord-new coordinator new ship the cart --repo app --file "$scratch/goal.md" --model sonnet
hcheck coord-new-named coordinator new ship it --backend "$CANOPY_API"
hcheck coord-new-on coordinator new ship it --on scratch
hcheck coord-new-nofile coordinator new ship it --file "$scratch/nosuch.md"
hcheck coord-new-dir coordinator new ship it --file "$scratch"
hcheck coord-new-usage coordinator new
hcheck coord-new-flag coordinator new goal --wat x
hcheck coord-new-value coordinator new goal --repo
hcheck coord-usage coordinator hold
hcheck coord-start-usage coordinator start
hcheck coord-extra coordinator c1 c2
hcheck coord-backend coordinator --backend
hcheck coord-on-value coordinator --on
hcheck coord-both coordinator --on x --backend http://a:1
hcheck coord-on coordinator --on nosuch
hcheck coord-on-self coordinator --on scratch
hcheck coord-down coordinator --backend "$down"
hcheck coord-hold-down coordinator hold c1 --backend "$down"
hcheck coord-new-down coordinator new x --backend "$down"

# mcp: the tools the loopback caller holds, a run's config file, and the
# server on stdin with requests that only read or that the server refuses:
# no wake is set, no run starts, nothing lands and no PR opens. Health is
# left out, since a disk's free space moves between the two runs.
printf '{}' >"$scratch/mcp-empty.json"
printf '{"mcpServers":{"canopy":{"env":{"CANOPY_API":"%s","CANOPY_TOKEN":"bogus","CANOPY_RUN":"abcd1234"}}}}' "$CANOPY_API" >"$scratch/mcp-run.json"
hcheck mcp-tools mcp tools
hcheck mcp-usage mcp serve
hcheck mcp-usage-extra mcp tools x
hcheck mcp-backend mcp --backend
hcheck mcp-run-config-value mcp --run-config
hcheck mcp-down mcp tools --backend "$down"
hcheck mcp-run-config-none mcp tools --run-config "$scratch/nosuch.json"
hcheck mcp-run-config-dir mcp tools --run-config "$scratch"
hcheck mcp-run-config-empty mcp tools --run-config "$scratch/mcp-empty.json"
hcheck mcp-run-config mcp tools --run-config "$scratch/mcp-run.json"
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' 'log chatter' ''
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"canopy_status","arguments":{}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"canopy_runs","arguments":{}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"canopy_runs","arguments":{"json":true}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"canopy_runs","arguments":{"id":"nosuch"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"canopy_queue","arguments":{}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"canopy_queue","arguments":{"repo":"app","json":true}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"canopy_say","arguments":{"id":"nosuch","text":"hi"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"canopy_land","arguments":{"run":"nosuch"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"canopy_pr","arguments":{"run":"nosuch"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"canopy_work_note","arguments":{"text":"x","id":"w-nosuch"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"canopy_wake","arguments":{}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"canopy_run_start","arguments":{}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"canopy_rm","arguments":{}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":16,"method":"tools/call","params":{}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":"s","method":"ping"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":17,"method":"resources/list"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":18,"method":"initialize","params":{"protocolVersion":"2099-01-01"}}'
  printf '%s' '{"jsonrpc":"2.0","id":19,"method":"ping"}'
} >"$scratch/mcp-in.jsonl"
IN=$scratch/mcp-in.jsonl scheck mcp-serve mcp
IN=$scratch/mcp-in.jsonl scheck mcp-serve-run-config mcp --run-config "$scratch/mcp-run.json"

# tenant: inside canopy's container add, up and remove stop at the host
# check after their usage; on a host, the steps below stop at a refusal or
# a dry run before anything is written or started. list reads tenants kept
# in the CLIs' config dir and a scratch HOME, two that the scratch server
# answers for (one served over https, asked on loopback) and one it does
# not. register and unregister write the CLIs' scratch config here, one
# side after the other; the source block compares what each writes.
th=$scratch/thome
mkdir -p "$th/.local/share/canopy-tenants/rio" "$th/.local/share/canopy-tenants/gone" \
  "$scratch/config/tenants/acme" "$scratch/config/tenants/junk" "$scratch/config/tenants/empty" "$scratch/troot"
printf '{\n  "name": "acme",\n  "root": "/srv/acme",\n  "port": %s,\n  "host": "launchd",\n  "url": "http://127.0.0.1:%s",\n  "created": 1\n}\n' "$port" "$port" >"$scratch/config/tenants/acme/tenant.json"
printf '{\n  "name": "rio",\n  "root": "/srv/rio",\n  "port": %s,\n  "host": "compose",\n  "url": "https://mini.example.ts.net:7881",\n  "created": 1\n}\n' "$port" >"$th/.local/share/canopy-tenants/rio/tenant.json"
printf '{\n  "name": "gone",\n  "root": "/srv/gone",\n  "port": 7882,\n  "host": "compose",\n  "url": "http://127.0.0.1:1",\n  "created": 1\n}\n' >"$th/.local/share/canopy-tenants/gone/tenant.json"
printf '{' >"$scratch/config/tenants/junk/tenant.json"
# tenant-add-taken must stop at the name: on a Mac a tenant add that gets
# past it loads a launchd job. Earlier steps may have written config.json,
# so "mac" goes into whatever backends it already has.
python3 - "$scratch/config/config.json" <<'PY'
import json, os, sys
p = sys.argv[1]
cfg = json.load(open(p)) if os.path.exists(p) else {}
backends = cfg.setdefault("backends", [])
if not any(b.get("name") == "mac" for b in backends):
    backends.append({"name": "mac", "tailnet": "http://mac.example:7850"})
    open(p, "w").write(json.dumps(cfg) + "\n")
PY
(
  export HOME="$th"
  hcheck tenant tenant
  hcheck tenant-list tenant list
  hcheck tenants-list tenants list
  hcheck tenant-usage tenant frob
  hcheck tenant-add-usage tenant add acme
  hcheck tenant-add-root-usage tenant add --root "$scratch/troot"
  hcheck tenant-add-extra tenant add acme extra --root "$scratch/troot"
  hcheck tenant-add-dry tenant add newt --root "$scratch/troot" --dry-run
  hcheck tenant-add-name tenant add Newt --root "$scratch/troot"
  hcheck tenant-add-taken tenant add mac --root "$scratch/troot"
  hcheck tenant-add-folder tenant add newt --root "$scratch/no-such-folder"
  hcheck tenant-add-port tenant add newt --root "$scratch/troot" --port 7000
  # every add above must stop at a refusal: one that made a tenant has a
  # launchd job running on a Mac, so stop it and fail
  for d in "$scratch/config/tenants"/*/; do
    made=$(basename "$d")
    case $made in acme | junk | empty) continue ;; esac
    launchctl bootout "gui/$(id -u)/canopy.tenant.$made" 2>/dev/null || true
    echo "tenant add $made was not refused and made a tenant; stopped it" >&2
    exit 1
  done
  hcheck tenant-up-usage tenant up
  hcheck tenant-up-none tenant up nosuch
  hcheck tenant-remove-usage tenant remove a b
  hcheck tenant-remove-none tenant remove nosuch --purge
  hcheck tenant-register-usage tenant register acme
  hcheck tenant-register-url tenant register acme http://x/y
  hcheck tenant-register-port tenant register newt http://127.0.0.1:7850
  hcheck tenant-register tenant register newt http://127.0.0.1:7899
  hcheck tenant-unregister tenant unregister newt
  hcheck tenant-unregister-own tenant unregister mac
  hcheck tenant-unregister-usage tenant unregister
)

# auth: a second scratch server that enforces who calls and signs in no
# loopback caller, with a config dir and a port of its own. Each side tells
# the whole story in turn: nobody signed in, a wrong first code, a sign-in
# with the first code the server printed last, the token's view, an invite
# the TypeScript CLI mints for that side traded for a member's token in a
# config dir of its own, the spent invite, and the owner signing out, which
# makes the server print a new first code for the other side. Both sides'
# token files land at the same paths. The pair code each sign-in shows,
# the refused count (which the two sides add to in turn) and the side's
# member are masked.
eport=$("$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);')
mkdir -p "$scratch/enforce/config" "$scratch/enforce/home" "$scratch/enforce/root" "$scratch/joiner"
env -i HOME="$scratch/enforce/home" PATH="$(dirname "$bun"):/usr/local/bin:/usr/bin:/bin" SHELL=/bin/bash LANG=C.UTF-8 \
  CANOPY_CONFIG_DIR="$scratch/enforce/config" CANOPY_CALLERS=enforce CANOPY_PREVIEW_PORTS=0 CANOPY_NO_DESKTOP=1 \
  CANOPY_AGENT_SCAN=0 CANOPY_TAILCHAN_URL=off CANOPY_TMUX=0 \
  "$bun" "$ts" ui "$scratch/enforce/root" --port "$eport" --no-open >"$scratch/enforce.log" 2>&1 &
enforcer=$!
E="http://127.0.0.1:$eport"
for _ in $(seq 1 60); do
  if curl -sf -o /dev/null "$E/api/auth"; then break; fi
  sleep 0.5
done
if ! curl -sf -o /dev/null "$E/api/auth"; then
  echo "the enforcing scratch server did not come up:" >&2
  tail -20 "$scratch/enforce.log" >&2
  exit 1
fi
firstcode() { grep -o 'first sign-in code [^ ]*' "$scratch/enforce.log" | tail -1 | awk '{print $4}'; }
# arun <side> <step> <args...> - one CLI's step, kept as <side>.<step>
arun() {
  local side=$1 name=$2 out code
  shift 2
  out="$scratch/$side.$name"
  if [ "$side" = ts ]; then
    bun "$ts" "$@" </dev/null >"$out.1" 2>"$out.2" && code=0 || code=$?
  else
    "$rs" "$@" </dev/null >"$out.1" 2>"$out.2" && code=0 || code=$?
  fi
  { cat "$out.1"; echo "--- stderr"; cat "$out.2"; echo "--- exit $code"; } >"$out"
}
auth_side() {
  local side=$1 invite
  arun "$side" auth-none auth status --backend "$E"
  arun "$side" auth-logout-none auth logout --backend "$E"
  arun "$side" auth-mcp-none mcp tools --backend "$E"
  arun "$side" auth-login-wrong auth login --backend "$E" --code WRONG-CODE
  arun "$side" auth-login auth login --backend "$E" --code "$(firstcode)"
  arun "$side" auth-status auth status --backend "$E"
  arun "$side" auth-mcp mcp tools --backend "$E"
  arun "$side" auth-coord coordinator --backend "$E"
  invite=$(bun "$ts" people add "Sam-$side" --backend "$E" </dev/null | grep -o 'cnv_[A-Za-z0-9_-]*' | head -1)
  CANOPY_CONFIG_DIR="$scratch/joiner" arun "$side" auth-join auth join "$invite" --backend "$E"
  CANOPY_CONFIG_DIR="$scratch/joiner" arun "$side" auth-join-status auth status --backend "$E"
  CANOPY_CONFIG_DIR="$scratch/joiner" arun "$side" auth-join-logout auth logout --backend "$E"
  CANOPY_CONFIG_DIR="$scratch/joiner" arun "$side" auth-join-spent auth join "$invite" --backend "$E"
  bun "$ts" people remove "Sam-$side" --backend "$E" </dev/null >/dev/null
  arun "$side" auth-logout auth logout --backend "$E"
  arun "$side" auth-after auth status --backend "$E"
}
auth_side ts
auth_side rs
for step in auth-none auth-logout-none auth-mcp-none auth-login-wrong auth-login auth-status auth-mcp auth-coord \
  auth-join auth-join-status auth-join-logout auth-join-spent auth-logout auth-after; do
  sed -E -i.bak -e 's/pair code [^:]+:/pair code <code>:/' -e 's/refused [0-9]+/refused <n>/' -e 's/Sam-(ts|rs)/Sam-<x>/g' \
    "$scratch/ts.$step" "$scratch/rs.$step"
  same "$step" "$scratch/ts.$step" "$scratch/rs.$step" "$step against an enforcing server"
done
hcheck auth-usage auth
hcheck auth-usage-sub auth frob
hcheck auth-join-usage auth join
hcheck auth-join-extra auth join a b
hcheck auth-status-scratch auth status
hcheck auth-status-down auth status --backend "$down"
hcheck auth-logout-down auth logout --backend "$down"
hcheck auth-login-down auth login --backend "$down"
hcheck auth-join-down auth join cnv_x --backend "$down"
hcheck auth-logout-url auth logout --backend notaurl
# ---- secrets, incubator, new and ranger ----
# secrets: the scratch server runs a reader of its own (no secrets service
# socket), with no pinned key, so its list says why it has nothing and a
# propose stops before any file is scanned. Its key store is the scratch
# config dir: off the Mac (whose server would keep a passphrase in the login
# Keychain), the TypeScript CLI makes a key there with a scratch
# passphrase, both CLIs replace it in turn (the random recipient masked),
# then refuse a second key, take a wrong passphrase, unlock and forget. pin
# writes each side's own config dir, compared byte for byte; recover has a
# block of its own at the end.
printf 'scratch passphrase 1\nscratch passphrase 1\n' >"$scratch/pass.txt"
printf 'scratch passphrase 1\nscratch passphrase 2\n' >"$scratch/pass-differ.txt"
printf 'short\nshort\n' >"$scratch/pass-short.txt"
printf 'not the passphrase\n' >"$scratch/pass-wrong.txt"
hcheck secrets secrets
hcheck secrets-list-json secrets list --json
hcheck secrets-status secrets status
hcheck secrets-status-json secrets --json status
hcheck secrets-usage secrets what
hcheck secrets-backend secrets --backend "$down"
(export CANOPY_API=$down && hcheck secrets-down secrets status)
scheck secrets-unlock-none secrets unlock
hcheck secrets-unlock-flag secrets unlock --what
hcheck secrets-key-flag secrets key --what
IN=$scratch/pass-differ.txt scheck secrets-key-differ secrets key
IN=$scratch/pass-short.txt scheck secrets-key-short secrets key
hcheck secrets-propose-usage secrets propose
hcheck secrets-propose-offset secrets propose --all --offset -1
hcheck secrets-propose-match secrets propose --match
hcheck secrets-propose-all secrets propose --all
hcheck secrets-propose-dry secrets propose --match x --dry-run --json
hcheck secrets-pin-usage secrets pin
hcheck secrets-pin-short secrets pin short
hcheck secrets-recover secrets recover
if [ "$(uname)" != Darwin ]; then
  bun "$ts" secrets key <"$scratch/pass.txt" >/dev/null
  IN=$scratch/pass.txt scheck secrets-key-has secrets key
  IN=$scratch/pass.txt MASK='s/age1[a-z0-9]+/<age>/' scheck secrets-key-replace secrets key --replace
  IN=$scratch/pass-wrong.txt scheck secrets-unlock-wrong secrets unlock
  IN=$scratch/pass.txt scheck secrets-unlock secrets unlock
  IN=$scratch/pass.txt scheck secrets-unlock-keep secrets unlock --keep
  hcheck secrets-status-open secrets status
  hcheck secrets-forget secrets forget
fi
# pincheck <name> <args...> - each CLI with a config dir of its own, then
# the secrets-config.json each wrote, its bytes and its mode
pincheck() {
  local name=$1 side out code
  shift
  for side in ts rs; do
    mkdir -p "$scratch/pin-$side"
    out="$scratch/$side.$name"
    if [ "$side" = ts ]; then
      CANOPY_CONFIG_DIR="$scratch/pin-$side" bun "$ts" "$@" >"$out.1" 2>"$out.2" && code=0 || code=$?
    else
      CANOPY_CONFIG_DIR="$scratch/pin-$side" "$rs" "$@" >"$out.1" 2>"$out.2" && code=0 || code=$?
    fi
    { cat "$out.1"; echo "--- stderr"; cat "$out.2"; echo "--- exit $code"; ls -l "$scratch/pin-$side/secrets-config.json" | cut -c1-10; } >"$out"
  done
  same "$name" "$scratch/ts.$name" "$scratch/rs.$name" "$*"
  if cmp "$scratch/pin-ts/secrets-config.json" "$scratch/pin-rs/secrets-config.json"; then
    echo "same ($name-file): secrets-config.json ($(wc -c <"$scratch/pin-ts/secrets-config.json" | tr -d ' ') bytes)"
  else
    echo "differs ($name-file): secrets-config.json" >&2
    exit 1
  fi
}
pincheck secrets-pin secrets pin AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= --remote "$scratch/nosuch/secrets.git"
pincheck secrets-pin-again secrets pin BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=

# incubator: the four seeded projects listed, shown and refused; nothing
# here answers clarify, resumes, stops a live project, says yes to a
# hand-off or adds input that goes in. add's form is parsed by the server
# before it refuses the stopped and the approving project. pick-check reads
# a seed's .canopy/ in each side's own copy. new stops at where stages run,
# since the scratch server has none.
printf 'count the quarters\n' >"$scratch/memo.md"
hcheck incubator incubator
hcheck incubator-json incubator list --json
hcheck incubator-show-questions incubator show sp_0000000000a1
hcheck incubator-show-parked incubator show sp_0000000000a2
hcheck incubator-show-handoff incubator show sp_0000000000a3
hcheck incubator-show-ended incubator show sp_0000000000a4
hcheck incubator-show-json incubator show sp_0000000000a3 --json
hcheck incubator-show-none incubator show sp_000000000fff
hcheck incubator-show-usage incubator show
hcheck incubator-answer-count incubator answer sp_0000000000a1 1 2 3 4
hcheck incubator-answer-quiet incubator answer sp_0000000000a2 1
hcheck incubator-answer-usage incubator answer sp_0000000000a1
hcheck incubator-answer-flag incubator answer sp_0000000000a1 --skp
hcheck incubator-answer-both incubator answer sp_0000000000a1 x --skip
hcheck incubator-resume-live incubator resume sp_0000000000a1
hcheck incubator-stop-ended incubator stop sp_0000000000a4
hcheck incubator-dismiss-live incubator dismiss sp_0000000000a1
hcheck incubator-handoff-head incubator handoff sp_0000000000a3 --yes zz
hcheck incubator-handoff-usage incubator handoff sp_0000000000a3
hcheck incubator-handoff-none incubator handoff sp_0000000000a1 --yes 0123456
hcheck incubator-add-ended incubator add sp_0000000000a4 also --url https://example.com/x --file "$scratch/memo.md"
hcheck incubator-add-approving incubator add sp_0000000000a3 words
hcheck incubator-add-none incubator add sp_000000000fff words
hcheck incubator-add-usage incubator add sp_0000000000a1
hcheck incubator-add-missing incubator add sp_0000000000a1 --file "$scratch/nosuch.md"
hcheck incubator-usage incubator what
hcheck incubator-list-extra incubator list extra
hcheck incubator-needs incubator --backend
hcheck incubator-origin incubator --backend http://x/y
hcheck incubator-down incubator --backend "$down"
gcheck incubator-pick-missing incubator pick-check
both 'mkdir .canopy && printf "{\"kind\": \"new\", \"host\": \"mini\", \"why\": \"small\"}\n" >.canopy/pick.json'
gcheck incubator-pick-parked incubator pick-check
both 'printf "{\"kind\": \"renovate\", \"host\": \"vercel\", \"why\": \"w\", \"target\": \"https://github.com/a/b\", \"license\": \"AGPL-3.0\"}\n" >.canopy/pick.json'
gcheck incubator-pick-license incubator pick-check
both 'printf "{nope\n" >.canopy/pick.json'
gcheck incubator-pick-broken incubator pick-check
both 'printf "{\"kind\": \"new\", \"host\": \"vercel\", \"why\": \"nothing close exists\"}\n" >.canopy/pick.json'
gcheck incubator-pick-research incubator pick-check
both 'printf "# research\n" >.canopy/research.md'
gcheck incubator-pick-ok incubator pick-check
both 'rm -r .canopy'
hcheck new-usage new
hcheck new-stages-off new "a coin counter" --file "$scratch/memo.md"
hcheck new-repo new https://github.com/a/b
hcheck new-flag new x --fiel y
hcheck new-file-missing new x --file "$scratch/nosuch.md"
hcheck new-origin new x --backend mini
hcheck new-down new x --backend "$down"

# ranger: its state, and only what refuses: restart and fresh while it is
# off, a wake that is not there, and the usages. Nothing turns it on, sends
# it a message or sets a wake.
hcheck ranger ranger
hcheck ranger-status ranger status
hcheck ranger-restart ranger restart
hcheck ranger-fresh ranger fresh
hcheck ranger-unwake-none ranger unwake nosuch
hcheck ranger-unwake-usage ranger unwake
hcheck ranger-say-usage ranger say "  "
hcheck ranger-wake-usage ranger wake
hcheck ranger-wake-time ranger wake in 30m
hcheck ranger-wake-cron ranger wake --cron "0 8 * * *"
hcheck ranger-usage ranger what
hcheck ranger-backend ranger --backend
hcheck ranger-origin ranger --backend http://x/y
hcheck ranger-down ranger --backend "$down"

# ---- secrets recover: the break-glass recovery, on scratch stores ----
# Every store here is made for the step, with keys made for it, in the
# scratch dir: never a real store or key. The TypeScript
# (scripts/rust-parity-secrets.ts) and Rust (canopy-core's example
# secretstore) each make one with the same names, stamps, values and sinks;
# each is compared with what is made anew held to its length (the
# recipients, the signature, every armored value's base64), so the layout
# is what is compared. Then every refusal, on the TypeScript's store, and a
# full recovery of each store by each CLI on a copy of its own: the words,
# the new keys' files and modes, and secrets.json held the same way. Each
# side's recovery is then read by the other side's code and by its own
# (the signature against the new signing.pub, every value opened with the
# new mini key, the break-glass key and the Mac's, and not with the old
# mini key), and an identity wrapped under the scratch passphrase by each
# side is unwrapped by the other.
(cd "$here/rust" && cargo build -q -p canopy-core --example secretstore)
store_rs="$here/rust/target/debug/examples/secretstore"
store_ts=("$bun" "$here/scripts/rust-parity-secrets.ts")
rec=$scratch/recover
mkdir -p "$rec"
"${store_ts[@]}" make "$rec/made-ts"
"$store_rs" make "$rec/made-rs"
for m in ts rs; do
  "${store_ts[@]}" mask "$rec/made-$m/checkout/secrets.json" | sed -E 's/age1[02-9ac-hj-np-z]{58}/<age>/g' >"$scratch/$m.recover-made"
done
same recover-made "$scratch/ts.recover-made" "$scratch/rs.recover-made" "secrets recover's scratch store, made by each side"
R=$rec/made-ts
# broken copies of the TypeScript's store, one fault each
bad() {
  local name=$1 js=$2
  mkdir -p "$rec/$name"
  "$bun" -e "
    const f = JSON.parse(await Bun.file('$R/checkout/secrets.json').text());
    $js
    await Bun.write('$rec/$name/secrets.json', JSON.stringify(f, null, 2) + '\n');"
}
bad no-breakglass 'delete f.keys.breakglass;'
bad version-2 'f.version = 2;'
bad nas-sink 'f.sinks.nas = { machine: "nas", path: "/share/.env", format: "dotenv", keys: { CF: "cf_token" } };'
# a key of the right shape whose checksum is wrong: it parses, and sealing to it throws
bad mac-checksum 'const k = f.keys.mac; f.keys.mac = k.slice(0, -1) + (k.endsWith("q") ? "p" : "q");'
mkdir -p "$rec/not-json" "$rec/taken"
printf '{\n' >"$rec/not-json/secrets.json"
: >"$rec/taken/mini.age"
idline=$(grep '^AGE-SECRET-KEY-1' "$R/breakglass.txt")
last=${idline: -1}
if [ "$last" = Q ]; then flip=P; else flip=Q; fi
printf '%s%s\n' "${idline%?}" "$flip" >"$rec/checksum.txt"
hcheck recover-usage-out secrets recover "$R/checkout" --breakglass "$R/breakglass.txt"
hcheck recover-usage-bg secrets recover "$R/checkout" --out "$rec/o" --breakglass
hcheck recover-usage-empty secrets recover "" --breakglass "$R/breakglass.txt" --out "$rec/o"
hcheck recover-checkout-flag secrets recover --breakglass "$R/breakglass.txt" --out "$rec/o"
hcheck recover-bg-missing secrets recover "$R/checkout" --breakglass "$rec/nosuch.txt" --out "$rec/o"
hcheck recover-bg-dir secrets recover "$R/checkout" --breakglass "$R" --out "$rec/o"
hcheck recover-bg-none secrets recover "$R/checkout" --breakglass "$R/values.json" --out "$rec/o"
hcheck recover-no-store secrets recover "$rec" --breakglass "$R/breakglass.txt" --out "$rec/o"
hcheck recover-not-json secrets recover "$rec/not-json" --breakglass "$R/breakglass.txt" --out "$rec/o"
hcheck recover-version secrets recover "$rec/version-2" --breakglass "$R/breakglass.txt" --out "$rec/o"
hcheck recover-no-breakglass secrets recover "$rec/no-breakglass" --breakglass "$R/breakglass.txt" --out "$rec/o"
hcheck recover-wrong-key secrets recover "$R/checkout" --breakglass "$R/wrong.txt" --out "$rec/o"
hcheck recover-bad-identity secrets recover "$R/checkout" --breakglass "$rec/checksum.txt" --out "$rec/o"
hcheck recover-no-key secrets recover "$rec/nas-sink" --breakglass "$R/breakglass.txt" --out "$rec/o"
hcheck recover-key-checksum secrets recover "$rec/mac-checksum" --breakglass "$R/breakglass.txt" --out "$rec/o"
hcheck recover-out-file secrets recover "$R/checkout" --breakglass "$R/breakglass.txt" --out "$R/values.json"
hcheck recover-out-under-file secrets recover "$R/checkout" --breakglass "$R/breakglass.txt" --out "$R/values.json/keys"
hcheck recover-out-taken secrets recover "$R/checkout" --breakglass "$R/breakglass.txt" --out "$rec/taken"
hcheck recover-json-flag secrets --json recover "$R/checkout" --breakglass "$R/breakglass.txt" --out "$rec/taken"
if [ -e "$rec/o" ]; then
  echo "differs (recover-refusals): a refused recovery made $rec/o" >&2
  exit 1
fi
# modes <dir>: each entry's mode and size, the dir's own first
modes() {
  local f
  for f in "$1" "$1"/*; do
    echo "$(stat -c '%a %s' "$f" 2>/dev/null || stat -f '%Lp %z' "$f") ${f#"$1"}"
  done
}
for m in ts rs; do
  for side in ts rs; do
    d=$scratch/$side/rec-$m
    mkdir -p "$scratch/$side"
    cp -R "$rec/made-$m" "$d"
    out="$scratch/$side.recover-$m"
    if [ "$side" = ts ]; then cli=("$bun" "$ts"); else cli=("$rs"); fi
    "${cli[@]}" secrets recover "$d/checkout" --breakglass "$d/breakglass.txt" --out "$d/keys/new" >"$out.1" 2>"$out.2" && code=0 || code=$?
    {
      cat "$out.1"
      echo "--- stderr"
      cat "$out.2"
      echo "--- exit $code"
      echo "--- keys"
      modes "$d/keys/new"
      echo "--- mini.age"
      sed -E 's/^(AGE-SECRET-KEY-1)[0-9A-Z]{58}$/\1<58>/' "$d/keys/new/mini.age"
      echo "--- signing.key"
      sed -E 's#^(MC4CAQAwBQYDK2VwBCIEI)[A-Za-z0-9+/]{43}$#\1<43>#' "$d/keys/new/signing.key"
      echo "--- signing.pub"
      sed -E 's#^[A-Za-z0-9+/]{43}=$#<44>#' "$d/keys/new/signing.pub"
      echo "--- secrets.json"
      "${store_ts[@]}" mask "$d/checkout/secrets.json"
    } >"$out"
  done
  sed -E -i.bak -e 's/^(new mini recipient +)age1[02-9ac-hj-np-z]{58}$/\1<age>/' \
    -e 's#^(new signing key +)[A-Za-z0-9+/]{43}=$#\1<pub>#' -e 's#(canopy secrets pin )[A-Za-z0-9+/]{43}=$#\1<pub>#' \
    "$scratch/ts.recover-$m" "$scratch/rs.recover-$m"
  same "recover-$m" "$scratch/ts.recover-$m" "$scratch/rs.recover-$m" "secrets recover on the store the $m side made: words, keys and secrets.json"
  for side in ts rs; do
    d=$scratch/$side/rec-$m
    "${store_ts[@]}" check "$d" "$d/keys/new" >"$scratch/$side.recover-$m-read-ts" 2>&1
    "$store_rs" check "$d" "$d/keys/new" >"$scratch/$side.recover-$m-read-rs" 2>&1
    for reader in ts rs; do
      if ! grep -q '^signature: verifies' "$scratch/$side.recover-$m-read-$reader" ||
        ! grep -q "^the mini key is mini.age's: yes" "$scratch/$side.recover-$m-read-$reader" ||
        grep -q 'another value\|^problems: [^n]' "$scratch/$side.recover-$m-read-$reader"; then
        echo "differs (recover-$m-read): the $side side's recovery does not read back in $reader:" >&2
        cat "$scratch/$side.recover-$m-read-$reader" >&2
        exit 1
      fi
    done
  done
  same "recover-$m-cross" "$scratch/ts.recover-$m-read-rs" "$scratch/rs.recover-$m-read-ts" "secrets recover ($m store): the TypeScript's recovery read in Rust, and Rust's read in the TypeScript"
  same "recover-$m-own" "$scratch/ts.recover-$m-read-ts" "$scratch/rs.recover-$m-read-rs" "secrets recover ($m store): each side's recovery read by its own code"
done
"${store_ts[@]}" wrap "$R/mac.txt" "$scratch/ts.recover-wrapped"
"$store_rs" wrap "$R/mac.txt" "$scratch/rs.recover-wrapped"
"$store_rs" unwrap "$R/mac.txt" "$scratch/ts.recover-wrapped" >"$scratch/ts.recover-unwrap" 2>&1
"${store_ts[@]}" unwrap "$R/mac.txt" "$scratch/rs.recover-wrapped" >"$scratch/rs.recover-unwrap" 2>&1
same recover-unwrap "$scratch/ts.recover-unwrap" "$scratch/rs.recover-unwrap" "an identity the TypeScript wrapped unwrapped in Rust, and Rust's in the TypeScript"
for side in ts rs; do
  awk '/^-----/ { print; next } { gsub(/./, "x"); print }' "$scratch/$side.recover-wrapped" >"$scratch/$side.recover-wrapped-shape"
done
same recover-wrapped "$scratch/ts.recover-wrapped-shape" "$scratch/rs.recover-wrapped-shape" "an identity wrapped by each side, its base64 held to its length"

# ---- the helper's loop, against the scratch server ----
# Each CLI's loop in turn, under the same name, on a scratch PATH whose
# kitty, code and xdg-open are stand-ins that log their words and open
# nothing (a marker file makes them fail, for the error path); claude,
# codex and agy are not on that PATH, and the agent's opener only hands its
# line to the stand-in kitty. The scratch server has no desktop, so each
# open below becomes an intent on the helper's socket: it registers (the
# server's list read back, its time masked), takes opens of each kind,
# a file, two workspaces and a failing opener, writes the workspace files
# into its own scratch config dir, and ends on SIGTERM; the server's list
# is empty again before the next side starts. What each request answered,
# the loop's lines (the time masked), the stand-ins' log and the workspace
# files are compared.
fakebin=$scratch/fake-openers
mkdir -p "$fakebin"
# on a Mac the openers are open, osascript and kitty.app's kitten, and the
# simulators come from xcrun: each real one opens windows or boots a device
stand_ins=(kitty code xdg-open)
[ "$(uname -s)" = Darwin ] && stand_ins+=(open osascript kitten)
for b in "${stand_ins[@]}"; do
  cat >"$fakebin/$b" <<'EOF'
#!/bin/sh
# a stand-in desktop opener: it logs its words and opens nothing
if [ -e "$FAKE_OPEN_FAIL" ]; then
  echo "$(basename "$0"): no display here" >&2
  exit 3
fi
{
  printf '%s' "$(basename "$0")"
  for a in "$@"; do printf ' [%s]' "$a"; done
  echo
} >>"$FAKE_OPEN_LOG"
EOF
  chmod +x "$fakebin/$b"
done
# no simulator or emulator lists here: each answers as a machine without one
for b in xcrun adb emulator; do
  printf '#!/bin/sh\necho "%s: not on this scratch PATH" >&2\nexit 1\n' "$b" >"$fakebin/$b"
  chmod +x "$fakebin/$b"
done
stand_ins+=(xcrun adb emulator)
hpath="$fakebin:$(dirname "$bun"):/usr/local/bin:/usr/bin:/bin"
for b in "${stand_ins[@]}"; do
  if [ "$(env PATH="$hpath" sh -c "command -v $b")" != "$fakebin/$b" ]; then
    echo "differs (helper-loop): $b on the scratch PATH is not the stand-in" >&2
    exit 1
  fi
done
if env PATH="$hpath" sh -c 'command -v claude || command -v codex || command -v agy' >/dev/null; then
  echo "differs (helper-loop): a real harness is on the scratch PATH" >&2
  exit 1
fi
helpers() {
  curl -s "$CANOPY_API/api/helpers" | sed -E 's/"since":[0-9]+/"since":<since>/g'
}
# hreq <label> <path> [body]: one request, its status and its answer
hreq() {
  local status
  if [ -n "${3:-}" ]; then
    status=$(curl -s -o "$scratch/hreq.out" -w '%{http_code}' -X POST -H 'content-type: application/json' -d "$3" "$CANOPY_API$2")
  else
    status=$(curl -s -o "$scratch/hreq.out" -w '%{http_code}' "$CANOPY_API$2")
  fi
  echo "$1: $status $(cat "$scratch/hreq.out")"
}
for side in ts rs; do
  cfg=$scratch/$side/loopcfg
  out=$scratch/$side.helper-loop
  mkdir -p "$cfg" "$scratch/$side/loophome"
  : >"$scratch/$side.opened"
  if [ "$side" = ts ]; then cli=("$bun" "$ts"); else cli=("$rs"); fi
  env -i HOME="$scratch/$side/loophome" PATH="$hpath" SHELL=/bin/bash LANG=C.UTF-8 NO_COLOR=1 \
    CANOPY_CONFIG_DIR="$cfg" FAKE_OPEN_LOG="$scratch/$side.opened" FAKE_OPEN_FAIL="$scratch/open-fails" \
    "${cli[@]}" helper --backend "$CANOPY_API" --name parity-loop >"$out.1" 2>"$out.2" &
  helper=$!
  for _ in $(seq 1 60); do grep -q "registered" "$out.1" && break; sleep 0.25; done
  for _ in $(seq 1 40); do helpers | grep -q parity-loop && break; sleep 0.25; done
  {
    echo "helpers: $(helpers)"
    hreq finder '/api/repos/open?id=app' '{"app": "finder", "helper": "parity-loop"}'
    hreq code '/api/repos/open?id=app' '{"app": "code", "helper": "parity-loop"}'
    hreq kitty '/api/repos/open?id=plain' '{"app": "kitty", "helper": "parity-loop"}'
    hreq agent '/api/repos/open?id=app' '{"app": "agent", "helper": "parity-loop"}'
    hreq file '/api/repos/openfile?id=app' '{"file": "src/a.ts", "line": 7, "helper": "parity-loop"}'
    hreq workspace '/api/workspaces' '{"name": "parity ws", "repos": ["app", "plain"]}'
    hreq group-code '/api/workspaces/open' '{"name": "parity ws", "app": "code", "helper": "parity-loop"}'
    hreq group-kitty '/api/workspaces/open' '{"name": "parity ws", "app": "kitty", "helper": "parity-loop"}'
    hreq group-agent '/api/workspaces/open' '{"name": "parity ws", "app": "agent", "helper": "parity-loop"}'
    hreq terminal '/api/repos/open?id=app' '{"app": "terminal", "helper": "parity-loop"}'
    hreq herdr '/api/repos/open?id=app' '{"app": "herdr", "helper": "parity-loop"}'
    hreq emulator '/api/repos/emulator?id=app' '{"kind": "ios", "device": "1A627B96-6489-42B5-B90F-8DF99F59A631", "port": 5173, "path": "/", "helper": "parity-loop"}'
    : >"$scratch/open-fails"
    hreq fails '/api/repos/open?id=app' '{"app": "finder", "helper": "parity-loop"}'
    rm -f "$scratch/open-fails"
  } >"$out.3"
  kill -TERM "$helper"
  wait "$helper" && code=0 || code=$?
  for _ in $(seq 1 40); do [ "$(helpers)" = "[]" ] && break; sleep 0.25; done
  {
    cat "$out.1"
    echo "--- stderr"
    cat "$out.2"
    echo "--- exit $code"
    echo "--- requests"
    cat "$out.3"
    echo "helpers after: $(helpers)"
    echo "--- opened"
    cat "$scratch/$side.opened"
    for f in "$cfg/workspaces"/*; do
      echo "--- ${f#"$cfg"/}"
      cat "$f"
    done
  } >"$out"
done
sed -E -i.bak "$stamp" "$scratch/ts.helper-loop" "$scratch/rs.helper-loop"
same helper-loop "$scratch/ts.helper-loop" "$scratch/rs.helper-loop" "helper's loop: registered, opens of each kind through stand-in openers, then SIGTERM"
# ---- peers, on scratch machines ----

# canopy peers runs on "mac", a scratch root of repos in each side's own
# copy (<root>/peers), with four peers: mini and gpd (git peers whose roots
# are scratch repos beside it; gpd takes only proj and gpd*), nas (a
# mirror, never asked) and gone (a name nothing answers to). ssh is a
# stand-in first on the CLIs' PATH: it reaches no host, and runs that
# side's own CLI as the peer's gate (canopy peers gate --root <peer>) as
# sshd's forced command would, or says what ssh says of a name that will
# not resolve. So each step runs one CLI on both halves of peer sync. mini
# holds a repo mac is behind on, one each has diverged on, its own WIP
# snapshot, an ignored .env, a repo mac lacks (with a forge origin), a
# folder that is no repo, a repo named like a flag, and a seed with
# canopy's mirror of it; gpd holds a repo only it has. mac holds a dirty
# repo, a repo only it has and a linked worktree. gone comes before gpd in
# the config: every pass asks mini, then gone, then gpd when gpd takes the
# repo, so the order the peers are first seen in is the same on every run
# however the passes interleave. Each step compares stdout,
# stderr and the exit code, then every repo's HEAD, refs, local config,
# status and files with their modes, on mac and the peers, and what mac's
# config dir holds. mac's own WIP snapshot names the time it was made in
# its message, so a refs/wip/* ref is compared by its tree and parent. A
# whole-root sync prints each repo's lines when its pass ends, which is
# not the same order twice on either side, so the dry one, where two repos
# print, compares its lines sorted. The root is asked of the scratch server (named scratch, so
# refused), of a port nothing listens on, and of a stand-in per side that
# answers /api/peers with that side's root. Nothing is pushed, and no step
# reaches a real host.
psetup() {
  local P=$1 cli=$2
  mkdir -p "$P/mac" "$P/mini" "$P/gpd" "$P/cfg" "$P/mini-cfg" "$P/gpd-cfg" "$P/bad-cfg" "$P/home" "$P/bin"
  cat >"$P/bin/ssh" <<SH
#!/bin/sh
# a stand-in for ssh: no host is reached; a peer's gate runs here
while [ \$# -gt 0 ]; do
  case "\$1" in
    -o|-p|-l|-i|-F) shift 2 ;;
    --) shift; break ;;
    -*) shift ;;
    *) break ;;
  esac
done
host=\$1
shift
case "\$host" in
  scratch-mini.invalid) peer=mini ;;
  scratch-gpd.invalid) peer=gpd ;;
  *) echo "ssh: Could not resolve hostname \$host: Name or service not known" >&2; exit 255 ;;
esac
SSH_ORIGINAL_COMMAND="\$*" HOME="$P/home" CANOPY_CONFIG_DIR="$P/\$peer-cfg" exec $cli peers gate --root "$P/\$peer"
SH
  chmod +x "$P/bin/ssh"
  printf '{ nope\n' >"$P/bad-cfg/config.json"
  (
    cd "$P"
    git init -q mini/proj && printf 'one\n' >mini/proj/a.txt && printf '.env\nsecret\n' >mini/proj/.gitignore
    git -C mini/proj add -A && git -C mini/proj commit -q -m one
    printf 'T=1\n' >mini/proj/.env && printf 's\n' >mini/proj/secret
    git clone -q mini/proj mac/proj
    printf 'two\n' >>mini/proj/a.txt && git -C mini/proj commit -qam two && git -C mini/proj branch peer-only
    git clone -q mini/proj gpd/proj
    # mini's own WIP of main, as its pass would have made it
    printf 'wip\n' >mini/proj/b.txt && git -C mini/proj add b.txt
    tree=$(git -C mini/proj write-tree) && git -C mini/proj reset -q && rm mini/proj/b.txt
    git -C mini/proj update-ref refs/wip/main "$(git -C mini/proj commit-tree "$tree" -p HEAD -m 'wip mini 2026-01-01T00:00:00.000Z')"
    git init -q mini/div && printf 'd\n' >mini/div/d.txt && git -C mini/div add -A && git -C mini/div commit -q -m d
    git clone -q mini/div mac/div
    printf 'm\n' >mini/div/m.txt && git -C mini/div add -A && git -C mini/div commit -q -m mini-side
    printf 'c\n' >mac/div/c.txt && git -C mac/div add -A && git -C mac/div commit -q -m mac-side
    printf 'dirty\n' >mac/div/dirty.txt
    git init -q mini/newbie && printf '.env\n' >mini/newbie/.gitignore && git -C mini/newbie add -A && git -C mini/newbie commit -q -m n
    git -C mini/newbie remote add origin https://github.com/x/newbie.git && printf 'N=1\n' >mini/newbie/.env
    mkdir -p mini/bad/.git
    git init -q mini/-evil && git -C mini/-evil commit -q --allow-empty -m e
    git init -q mini/_incubator/coin && printf 'coin\n' >mini/_incubator/coin/c.txt
    git -C mini/_incubator/coin add -A && git -C mini/_incubator/coin commit -q -m coin
    git init -q --bare mini/.canopy-mirrors/coin/.git
    git -C mini/.canopy-mirrors/coin/.git fetch -q --no-tags -- "$P/mini/_incubator/coin" '+refs/*:refs/*'
    git -C mini/.canopy-mirrors/coin/.git update-ref --no-deref HEAD "$(git -C mini/_incubator/coin rev-parse HEAD)"
    git init -q gpd/gpdonly && git -C gpd/gpdonly commit -q --allow-empty -m g
    git init -q mac/lonely && git -C mac/lonely commit -q --allow-empty -m l
    git -C mac/proj worktree add -q ../wt -b wtb
  )
}
psetup "$scratch/ts/peers" "$bun $ts"
psetup "$scratch/rs/peers" "$rs"

# pconf <peerSync> - mac's config on both sides
pconf() {
  local side P
  for side in ts rs; do
    P=$scratch/$side/peers
    printf '{"self": "mac", "peerSync": "%s", "peers": [{"name": "mini", "alias": "scratch-mini.invalid", "root": "%s/mini"}, {"name": "gone", "alias": "scratch-gone.invalid", "root": "dev"}, {"name": "gpd", "alias": "scratch-gpd.invalid", "root": "%s/gpd", "repos": ["proj", "gpd*"]}, {"name": "nas", "alias": "scratch-nas.invalid", "root": "/share", "role": "mirror"}]}\n' "$1" "$P" "$P" >"$P/cfg/config.json"
  done
}

# pstate <P> - what mac's config dir holds, and each repo's HEAD, refs
# (a refs/wip/* ref by its tree and parent), local config, status and files
pstate() {
  local P=$1 g r f
  echo "--- state"
  ls -A "$P/cfg"
  (cd "$P" && find mac mini gpd -mindepth 2 -maxdepth 3 -name .git -prune -print | sort) | while read -r g; do
    r=$P/${g%/.git}
    echo "== ${g%/.git}"
    git -C "$r" symbolic-ref -q HEAD 2>&1 || git -C "$r" rev-parse -q --verify HEAD 2>&1 || echo "(no HEAD)"
    git -C "$r" for-each-ref --format='%(refname) %(objectname)' 2>&1 | grep -v '^refs/wip/' || true
    git -C "$r" for-each-ref --format='%(refname) tree %(tree) parent %(parent)' refs/wip/ 2>&1 || true
    git -C "$r" config --local --list 2>&1 || true
    git -C "$r" status --porcelain -uall --ignored 2>&1 || true
    (cd "$r" && find . -path ./.git -prune -o \( -type f -o -type l \) -print | sort | while read -r f; do
      printf '%s %s %s\n' "$(ls -ld "$f" | cut -c1-10)" "$(cksum <"$f" | cut -d' ' -f1)" "$f"
    done)
  done
}

# pcheck <name> <args...> - both CLIs from their own mac root, their own
# ssh stand-in first on PATH; @root is that side's mac and @backend that
# side's stand-in backend. SORT=1 sorts stdout first.
pcheck() {
  local name=$1 side P out code a
  shift
  for side in ts rs; do
    P=$scratch/$side/peers
    local args=()
    for a in "$@"; do
      case $a in
        @root) a=$P/mac ;;
        @backend) a=$(cat "$scratch/pback-$side.url") ;;
      esac
      args+=("$a")
    done
    out=$scratch/$side.$name
    if [ "$side" = ts ]; then
      (cd "$P/mac" && PATH="$P/bin:$PATH" CANOPY_CONFIG_DIR="$P/cfg" bun "$ts" "${args[@]}") >"$out.1" 2>"$out.2" && code=0 || code=$?
    else
      (cd "$P/mac" && PATH="$P/bin:$PATH" CANOPY_CONFIG_DIR="$P/cfg" "$rs" "${args[@]}") >"$out.1" 2>"$out.2" && code=0 || code=$?
    fi
    if [ -n "${SORT:-}" ]; then sort -o "$out.1" "$out.1"; fi
    { cat "$out.1"; echo "--- stderr"; cat "$out.2"; echo "--- exit $code"; pstate "$P"; } >"$out"
  done
  same "$name" "$scratch/ts.$name" "$scratch/rs.$name" "$*"
}

# pgate <name> <peer> <forced command> - each CLI as that peer's gate, @P
# in the command being that side's peers folder; PCFG names another config
# dir for the peer
pgate() {
  local name=$1 peer=$2 side P out code cfg cmd
  for side in ts rs; do
    P=$scratch/$side/peers
    cmd=${3//@P/$P}
    cfg=$P/${PCFG:-$peer-cfg}
    out=$scratch/$side.$name
    if [ "$side" = ts ]; then
      (cd "$P" && SSH_ORIGINAL_COMMAND=$cmd HOME="$P/home" CANOPY_CONFIG_DIR="$cfg" bun "$ts" peers gate --root "$P/$peer" </dev/null) >"$out.1" 2>"$out.2" && code=0 || code=$?
    else
      (cd "$P" && SSH_ORIGINAL_COMMAND=$cmd HOME="$P/home" CANOPY_CONFIG_DIR="$cfg" "$rs" peers gate --root "$P/$peer" </dev/null) >"$out.1" 2>"$out.2" && code=0 || code=$?
    fi
    { cat "$out.1"; echo "--- stderr"; cat "$out.2"; echo "--- exit $code"; pstate "$P"; } >"$out"
  done
  same "$name" "$scratch/ts.$name" "$scratch/rs.$name" "peers gate $peer: $3"
}

# a stand-in backend per side, answering /api/peers as this machine with
# that side's root
for side in ts rs; do
  PEERS_ROOT="$scratch/$side/peers/mac" "$bun" -e '
    const root = process.env.PEERS_ROOT;
    const s = Bun.serve({ port: 0, fetch: (req) => new URL(req.url).pathname === "/api/peers"
      ? Response.json({ self: "mac", peers: [], seen: [], sync: "on", root })
      : Response.json({ error: "not found" }, { status: 404 }) });
    console.log(`http://127.0.0.1:${s.port}`);' >"$scratch/pback-$side.url" &
  eval "pback_$side=\$!"
done
trap 'kill "${pback_ts:-0}" "${pback_rs:-0}" 2>/dev/null || true; cleanup' EXIT
for side in ts rs; do
  for _ in $(seq 1 40); do
    if [ -s "$scratch/pback-$side.url" ]; then break; fi
    sleep 0.25
  done
done

pgate peers-gate-list mini "'canopy-peer' 'list'"
pgate peers-gate-gpd-list gpd "'canopy-peer' 'list'"
pgate peers-gate-seeds mini "'canopy-peer' 'seeds' 'proj'"
pgate peers-gate-seed mini "'canopy-peer' 'seed' 'proj' '.env'"
pgate peers-gate-unseedable mini "'canopy-peer' 'seed' 'proj' 'secret'"
pgate peers-gate-no-repo mini "'canopy-peer' 'seeds' 'nosuch'"
pgate peers-gate-seed-files mini "'canopy-peer' 'seeds' '_incubator/coin'"
pgate peers-gate-shell mini "sh -c id"
pgate peers-gate-empty mini ""
pgate peers-gate-outside mini "git-upload-pack '/etc'"
pgate peers-gate-receive mini "git-receive-pack '@P/mini/proj'"
pgate peers-gate-seeds-dir mini "git-upload-pack '@P/mini/_incubator'"
pgate peers-gate-mirror mini "git-upload-pack '@P/mini/.canopy-mirrors/coin'"
pgate peers-gate-ended-seed mini "git-upload-pack '@P/mini/_incubator/ended'"
pgate peers-gate-upload mini "git-upload-pack '@P/mini/proj'"
pgate peers-gate-worktree mac "git-upload-pack '@P/mac/wt'"
PCFG=bad-cfg pgate peers-gate-bad-config mini "'canopy-peer' 'list'"
PCFG=bad-cfg pgate peers-gate-bad-config-refused mini "sh -c id"

pconf off
pcheck peers-status-off peers status
pcheck peers-off peers sync
pcheck peers-off-bare peers
pcheck peers-off-init peers init --root @root
for side in ts rs; do printf '{"peerSync": "on", "peers": [{"name": "mini", "alias": "m", "root": "dev"}]}\n' >"$scratch/$side/peers/cfg/config.json"; done
pcheck peers-no-self peers status
pconf dry
pcheck peers-status peers status
pcheck peers-dry-init peers init --root @root
pcheck peers-dry-sync-proj peers sync proj --root @root
SORT=1 pcheck peers-dry-sync peers sync --root @root
pcheck peers-dry-seed peers seed proj --root @root
pconf on
pcheck peers-usage peers bogus --root @root
pcheck peers-none peers --root @root
pcheck peers-root-missing peers sync --root "$scratch/no-such-root"
pcheck peers-other-machine peers sync
pcheck peers-down peers init --backend "$down"
pcheck peers-backend-init peers init --backend @backend
pcheck peers-init-again peers init --root @root
pcheck peers-sync-proj peers sync proj --root @root
pcheck peers-sync peers sync --root @root
pcheck peers-sync-worktree peers sync wt --root @root
pcheck peers-sync-missing peers sync nosuch --root @root
pcheck peers-take-usage peers take proj --root @root
pcheck peers-take-files peers take proj mini --root @root
pcheck peers-take-branch peers take proj mini --root @root
pcheck peers-take-none peers take proj mini nope --root @root
pcheck peers-take-bad-peer peers take proj Bad main --root @root
pcheck peers-track peers track proj mini peer-only --root @root
pcheck peers-track-again peers track proj mini peer-only --root @root
pcheck peers-track-usage peers track proj mini --root @root
pcheck peers-track-dash peers track proj mini -D --root @root
pcheck peers-track-at peers track proj mini '@{-1}' --root @root
pcheck peers-track-unknown peers track proj mini nope --root @root
pcheck peers-seed-proj peers seed proj --root @root
pcheck peers-seed-again peers seed proj --root @root
pcheck peers-seed-cloned peers seed newbie --root @root
pcheck peers-seed-usage peers seed --root @root
kill "$pback_ts" "$pback_rs" 2>/dev/null || true
trap cleanup EXIT
