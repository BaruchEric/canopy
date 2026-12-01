#!/usr/bin/env bash
# Drives the landing queue on a scratch Bun server and a scratch
# canopy-server side by side and compares what each does. Each server runs
# on a free port with its own copy of one seeded config dir and its own
# copy of the same scratch repos, built twice from one recipe with names,
# dates and the global git config pinned so both sides hold the same
# commits. Both servers run with GIT_COMMITTER_DATE pinned too, so a
# rebase on either side makes the same commit. Nothing has a remote: the
# queue never pushes.
#
# The seed: a repo `app` with gates in .canopy/gates.json (lint: true;
# test: no bad.txt) and review rules (docs, comments and format land on
# their own; secret/** needs approval), with ten branch runs on record
# (clean, two on the same line, one that turns the test gate red, docs, a
# sensitive file, two for land-all, one a restart stopped with changes left
# uncommitted, one caught mid-gate in its queue), two run worktrees no
# record names (one with a commit, one without), and two notices; and a
# repo `web` with a holdout set of a command scenario and a judge scenario
# that reads three files as evidence, and three branch runs that each add
# one of them. Both servers have a gateway key, so the judge is asked.
# Neither asks the real gateway: each has a stand-in of its own
# (src/core/testdata/fake-gateway.ts on a free port), which canopy-server
# reaches through CANOPY_GATEWAY_URL and the Bun server through the preload
# src/core/testdata/gateway-redirect.ts. A stand-in says yes unless the
# state it is sent carries a directive, which two of the runs' files do
# ([jev:no], [jev:down]), and it logs every request it gets.
#
# Steps, each sent to both servers the same way: the first read after both
# took the records back (the mid-gate entry lands on its own), the diff of
# a listed file and its refusals, land with and without the approval id,
# land a clean branch, two on one line (the second comes back with a
# conflict), one whose gate goes red, fix it's and a follow-up's refusals,
# drops, seen, land all, an orphan queued and one removed, a stopped run's
# refusal, the judge (a yes that lands, a no that sends the branch back on
# its score, and a gateway that fails three times and leaves the entry held
# for "land anyway"), and the 404s. After each step
# the script compares the answer, the record files under landing/ byte for
# byte, the git state of each copy (every commit with its refs, the
# branches, the worktrees) and the `landing` frames each stream heard, with
# the scratch paths, repo keys, notice ids and this run's clocks masked.
# It counts the steps that came out the same and exits 1 if any did not.
#
# Then branch runs on the fake claude, in a third repo `jobs` whose gates'
# setup line commits a numbered file in each new worktree (a second one
# also writes bad.txt, which the test gate refuses; a third writes a
# script, which never lands unseen): a branch run that finishes, joins the
# queue on its own and lands; one landed by hand that comes back red, its
# "fix it" run and the fix's end; a ready branch's follow-up and a resume;
# two runs in the checkout that write the same file, their collision and
# their stops; and a dismissal. Each such step waits for the runs and the
# queue to settle, and the run records are compared at the end. Run ids,
# branch ids and work ids, which each side mints, are masked in the order
# they appeared. Both servers run under env -i with a scratch HOME and a
# PATH whose only claude is the fake one, which reads its mode from a file
# and refuses the run namer's call, so no run takes a model's name.
#
#   bash scripts/rust-landing-parity.sh
#
# CANOPY_PARITY_KEEP=1 keeps the scratch dir with both sides' files for
# each step (bun.<step>.*, rs.<step>.*) and leaves the servers running.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
bun=$(command -v bun)
server="$here/rust/target/debug/canopy-server"
(cd "$here/rust" && cargo build -q -p canopy-server)
t0=$(($(date +%s) * 1000))
[ -f "$here/dist/web/index.html" ] || (cd "$here" && bun run build >/dev/null)

S=$(mktemp -d "${TMPDIR:-/tmp}/canopy-landing-parity.XXXXXX")
S=$(cd "$S" && pwd -P)
pids=()
stop() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  rm -rf "$S"
}
if [ "${CANOPY_PARITY_KEEP:-}" = 1 ]; then
  trap 'echo "kept $S; stop with: kill ${pids[*]}"' EXIT
else
  trap stop EXIT
fi

# the only claude either server finds is the fake one, and no codex or agy
mkdir -p "$S/bin" "$S/home"
echo job >"$S/mode"
cat >"$S/bin/claude" <<SH
#!/bin/sh
for a in "\$@"; do [ "\$a" = --no-session-persistence ] && exit 1; done
FAKE_CLAUDE_MODE=\$(cat "$S/mode") exec "$bun" "$here/src/core/testdata/fake-claude.ts" "\$@"
SH
chmod +x "$S/bin/claude"
spath="$S/bin:$(dirname "$bun"):/usr/local/bin:/usr/bin:/bin"
found=$(env PATH="$spath" which -a claude codex agy 2>/dev/null || true)
if [ "$found" != "$S/bin/claude" ]; then
  echo "the scratch PATH finds more than the fake claude: $found" >&2
  exit 1
fi

pin=(GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
  GIT_AUTHOR_DATE=2026-01-01T00:00:00Z GIT_COMMITTER_DATE=2026-01-01T00:00:00Z
  GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1)
g() { env "${pin[@]}" git "$@"; }
put() { mkdir -p "$(dirname "$1")"; printf '%b' "$2" >"$1"; }
key_of() { python3 -c 'import hashlib, os, sys; p = sys.argv[1]; print((os.path.basename(p) or "repo") + "-" + hashlib.sha1(p.encode()).hexdigest()[:8])' "$1"; }

# run <side> <repo> <id> <state> <file> <body> [extra json]: a branch run's
# worktree with one commit writing <file>, and its record
run() {
  local side=$1 repo=$2 id=$3 state=$4 file=$5 body=$6 extra=${7:-}
  local rp="$S/root-$side/$repo" cfg="$S/config-$side"
  local dir="$cfg/worktrees/$(key_of "$rp")/$id"
  local base
  base=$(g -C "$rp" rev-parse main)
  g -C "$rp" worktree add -q -b "run/x-$id" "$dir" main
  put "$dir/$file" "$body"
  g -C "$dir" add -A
  g -C "$dir" commit -q -m "c $file"
  put "$cfg/landing/runs/$id.json" "{\"id\": \"$id\", \"runId\": \"$id\", \"repoId\": \"$repo\", \"repoPath\": \"$rp\", \"branch\": \"run/x-$id\", \"target\": \"main\", \"base\": \"$base\", \"dir\": \"$dir\", \"note\": \"work $id\", \"verb\": \"Plan, then build\", \"harness\": \"claude\", \"state\": \"$state\", \"startedAt\": 1764300000000, \"endedAt\": 1764300001000$extra}"
}

seed() {
  local side=$1 app="$S/root-$1/app" web="$S/root-$1/web" cfg="$S/config-$1"
  mkdir -p "$cfg/landing" "$S/root-$side"
  g init -q -b main "$app"
  put "$app/a.txt" 'one\ntwo\nthree\n'
  put "$app/util.ts" '/** Adds. */\nexport const x = 1;\n'
  put "$app/.canopy/gates.json" '{"gates": [{"name": "lint", "run": "true"}, {"name": "test", "run": "test ! -f bad.txt"}]}\n'
  put "$app/.canopy/review.json" '{"autoLand": ["docs", "comments", "format"], "approve": ["secret/**"]}\n'
  g -C "$app" add -A
  g -C "$app" commit -q -m first
  run "$side" app r-clean ready b.txt 'b\n'
  run "$side" app r-c1 ready a.txt 'one\nTWO c1\nthree\n'
  run "$side" app r-c2 ready a.txt 'one\nTWO c2\nthree\n'
  run "$side" app r-red ready bad.txt 'bad\n'
  run "$side" app r-docs ready notes.md 'words\n'
  run "$side" app r-secret ready secret/k.txt 'k\n'
  run "$side" app r-all1 ready c.txt 'c\n'
  run "$side" app r-all2 ready util.ts '/** Adds one. */\nexport const x = 1;\n'
  run "$side" app r-mid ready d.txt 'd\n'
  # a run still working when the last server stopped, its work not committed
  run "$side" app r-stopped working e.txt 'e\n'
  put "$cfg/worktrees/$(key_of "$app")/r-stopped/half.txt" 'half\n'
  # r-mid was mid-gate when the last server stopped
  put "$cfg/landing/queue/$(key_of "$app").json" "[{\"id\": \"r-mid\", \"repoId\": \"app\", \"repoPath\": \"$app\", \"branch\": \"run/x-r-mid\", \"target\": \"main\", \"dir\": \"$cfg/worktrees/$(key_of "$app")/r-mid\", \"note\": \"work r-mid\", \"state\": \"gate\", \"gate\": \"test\", \"tries\": 0, \"queuedAt\": 1764300002000, \"updatedAt\": 1764300003000}]"
  # worktrees no record names: one with a commit, one without
  g -C "$app" worktree add -q -b run/o-1 "$cfg/worktrees/$(key_of "$app")/o-1" main
  put "$cfg/worktrees/$(key_of "$app")/o-1/o.txt" 'o\n'
  g -C "$cfg/worktrees/$(key_of "$app")/o-1" add -A
  g -C "$cfg/worktrees/$(key_of "$app")/o-1" commit -q -m "c o.txt"
  g -C "$app" worktree add -q -b run/o-2 "$cfg/worktrees/$(key_of "$app")/o-2" main
  put "$cfg/landing/notices.json" '[{"entry": "old", "repoId": "app", "branch": "run/x-old", "note": "an old one", "kind": "landed", "head": "abc", "id": "n1", "at": 1764300000000},\n {"entry": "held", "repoId": "app", "branch": "run/x-held", "note": "held", "kind": "held", "why": "needs your land", "id": "n2", "at": 1764300005000}]'
  g init -q -b main "$web"
  put "$web/a.txt" 'web\n'
  g -C "$web" add -A
  g -C "$web" commit -q -m first
  run "$side" web w-judge ready f.txt 'f\n'
  # the judge reads these as evidence: one tells the stand-in to say no,
  # the other to fail
  run "$side" web w-no ready h.txt '[jev:no] the refund never came\n'
  run "$side" web w-down ready g.txt '[jev:down]\n'
  # jobs: each branch run's setup commits a numbered file in its worktree,
  # counted in the repo's own git folder so both sides number alike
  local jobs="$S/root-$side/jobs"
  g init -q -b main "$jobs"
  put "$jobs/a.txt" 'jobs\n'
  put "$jobs/.canopy/gates.json" '{"setup": "sh .canopy/work.sh", "gates": [{"name": "test", "run": "test ! -f bad.txt"}]}\n'
  put "$jobs/.canopy/review.json" '{"autoLand": ["docs"]}\n'
  put "$jobs/.canopy/work.sh" 'c="$(git rev-parse --git-common-dir)/canopy-count"\nn=$(cat "$c" 2>/dev/null || echo 0)\nn=$((n + 1))\necho "$n" >"$c"\ncase $n in\n  2) echo bad >bad.txt; echo "work $n" >"work-$n.md" ;;\n  3) echo "echo $n" >"code-$n.sh" ;;\n  *) echo "work $n" >"work-$n.md" ;;\nesac\ngit add -A\ngit commit -q -m "work $n"\n'
  g -C "$jobs" add -A
  g -C "$jobs" commit -q -m first
  local set="$cfg/scenarios/$(key_of "$web")"
  put "$set/smoke.md" '---\nname: smoke\nkind: command\nrun: test -f a.txt\n---\n'
  put "$set/refund.md" '---\nname: refund\nkind: judge\nevidence: f.txt g.txt h.txt\n---\nA customer asks for a refund and gets it.\n'
}
for side in bun rs; do seed $side; done
kb_app=$(key_of "$S/root-bun/app")
kr_app=$(key_of "$S/root-rs/app")
kb_web=$(key_of "$S/root-bun/web")
kr_web=$(key_of "$S/root-rs/web")
KB_JOBS=$(key_of "$S/root-bun/jobs")
KR_JOBS=$(key_of "$S/root-rs/jobs")
KB_APP=$kb_app
KR_APP=$kr_app
KB_WEB=$kb_web
KR_WEB=$kr_web
export KB_JOBS KR_JOBS KB_APP KR_APP KB_WEB KR_WEB

free() { "$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);'; }
bp=$(free)
rp=$(free)
gbp=$(free)
grp=$(free)
for p in "$bp" "$rp" "$gbp" "$grp"; do
  if [ "$p" = 7850 ]; then
    echo "a free port came back as 7850" >&2
    exit 1
  fi
done
# each server's stand-in gateway; its log is what that server asked it
for side in bun rs; do
  port=$gbp
  [ $side = rs ] && port=$grp
  : >"$S/$side.gateway"
  env -i HOME="$S/home" PATH="$spath" FAKE_GATEWAY_PORT="$port" FAKE_GATEWAY_LOG="$S/$side.gateway" \
    "$bun" "$here/src/core/testdata/fake-gateway.ts" >"$S/gateway-$side.out" 2>&1 &
  pids+=($!)
done
for _ in $(seq 1 100); do
  [ -s "$S/gateway-bun.out" ] && [ -s "$S/gateway-rs.out" ] && break
  sleep 0.1
done
if [ "$(head -1 "$S/gateway-bun.out")" != "http://127.0.0.1:$gbp/v4/ai" ] || [ "$(head -1 "$S/gateway-rs.out")" != "http://127.0.0.1:$grp/v4/ai" ]; then
  echo "a stand-in gateway did not come up" >&2
  cat "$S/gateway-bun.out" "$S/gateway-rs.out" >&2
  exit 1
fi
common=(HOME="$S/home" PATH="$spath" SHELL=/bin/sh LANG=C.UTF-8 TZ="${TZ:-UTC}"
  CANOPY_LOOPBACK_AUTH=1 CANOPY_PREVIEW_PORTS=0 CANOPY_NO_DESKTOP=1 CANOPY_AGENT_SCAN=0 CANOPY_TAILCHAN_URL=off CANOPY_TMUX=0
  AI_GATEWAY_API_KEY=parity-key "${pin[@]}")
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-bun" CANOPY_GATEWAY_URL="http://127.0.0.1:$gbp/v4/ai" \
  "$bun" --preload "$here/src/core/testdata/gateway-redirect.ts" \
  "$here/bin/canopy.ts" ui "$S/root-bun" --port "$bp" --no-open >"$S/bun.log" 2>&1 &
pids+=($!)
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-rs" CANOPY_GATEWAY_URL="http://127.0.0.1:$grp/v4/ai" \
  "$server" "$S/root-rs" --port "$rp" --web "$here/dist/web" >"$S/rs.log" 2>&1 &
pids+=($!)
up=0
for _ in $(seq 1 120); do
  if curl -sf -o /dev/null "http://127.0.0.1:$bp/api/about" && curl -sf -o /dev/null "http://127.0.0.1:$rp/api/about"; then
    up=1
    break
  fi
  sleep 0.5
done
if [ $up = 0 ]; then
  echo "a server did not come up; logs in $S" >&2
  tail -5 "$S/bun.log" "$S/rs.log" >&2
  exit 1
fi

# mask.py <side> <file>: rs's paths and repo keys as bun's, the scratch
# folder as <S>, a notice's minted id as <id>, this run's clocks as <ms>
cat >"$S/mask.py" <<'PY'
import os, re, sys
S, t0, kb_app, kr_app, kb_web, kr_web = sys.argv[1:7]
path = sys.argv[7]
text = open(path, encoding="utf-8", errors="replace").read()
for a, b in (("/root-rs/", "/root-bun/"), ("/root-rs\"", "/root-bun\""), ("/config-rs/", "/config-bun/"), (kr_app, kb_app), (kr_web, kb_web), (os.environ["KR_JOBS"], os.environ["KB_JOBS"])):
    text = text.replace(a, b)
# the runs and branches each side minted, in the order they appeared
side = "rs" if os.path.basename(path).startswith("rs.") else "bun"
for kind, word in (("runs", "run"), ("branches", "br")):
    f = f"{S}/{side}.{kind}"
    if os.path.exists(f):
        for n, i in enumerate([l.strip() for l in open(f) if l.strip()], 1):
            text = text.replace(i, f"<{word}{n}>")
text = re.sub(r"(?<![a-z0-9])w-[a-z2-7]{8}(?![a-z0-9])", "<work>", text)
# a pair's id sorts its two run ids, which each side mints at random
text = re.sub(r"<run(\d+)>\+<run(\d+)>", lambda m: "+".join(f"<run{n}>" for n in sorted((m.group(1), m.group(2)), key=int)), text)
# a kept run's record redacts the repo's name, so a key's hash goes on its own
for k in ("APP", "WEB", "JOBS"):
    text = text.replace(os.environ[f"KR_{k}"].rsplit("-", 1)[1], os.environ[f"KB_{k}"].rsplit("-", 1)[1])
text = text.replace(S, "<S>")
text = re.sub(r'("id": ?)"[0-9a-f]{8}"', r'\1"<id>"', text)
t0 = int(t0)
def clock(m):
    return "<ms>" if t0 <= float(m.group(0)) <= t0 + 7_200_000 else m.group(0)
sys.stdout.write(re.sub(r"(?<![0-9.])[0-9]{13}(?:\.[0-9]+)?(?![0-9])", clock, text))
PY
mask() { python3 "$S/mask.py" "$S" "$t0" "$kb_app" "$kr_app" "$kb_web" "$kr_web" "$1"; }
# pretty.py: an answer's JSON with keys sorted, so a diff reads well; the
# record files are compared as they are
cat >"$S/pretty.py" <<'PY'
import json, sys
raw = open(sys.argv[1]).read()
try: print(json.dumps(json.loads(raw), indent=1, sort_keys=True))
except Exception: print(raw)
PY

# settled <port>: the queue is idle, no entry mid-turn, and two reads a
# moment apart agree
settled() {
  local a b
  a=$(curl -s "http://127.0.0.1:$1/api/landing")
  python3 -c '
import json, sys
info = json.loads(sys.argv[1])
working = {"rebasing", "setup", "gate", "scenarios", "landing"}
sys.exit(1 if any(e.get("state") in working for e in info.get("entries", [])) else 0)' "$a" || return 1
  sleep 0.4
  b=$(curl -s "http://127.0.0.1:$1/api/landing")
  [ "$a" = "$b" ]
}
settle() {
  for _ in $(seq 1 120); do
    if settled "$bp" && settled "$rp"; then
      sleep 0.3
      return 0
    fi
    sleep 0.25
  done
  echo "the queue did not settle" >&2
}

# state <side>: the record files as written, each copy's git, and the
# worktrees on disk
state() {
  python3 "$S/state.py" "$S" "$1"
}

# state.py <S> <side>: the record files under landing/ and the work items
# as written, each copy's git (every commit with its refs, the branches,
# the worktrees, the status) and the worktrees on disk. Whatever is listed
# in an order its names decide is ordered by the names as masked, so a
# branch or work id each side mints alike sorts alike; work items tie on
# their names and go by when they were made.
cat >"$S/state.py" <<'PY'
import json, os, re, subprocess, sys
S, side = sys.argv[1:3]
cfg = f"{S}/config-{side}"
ids = []
for kind, word in (("runs", "run"), ("branches", "br")):
    f = f"{S}/{side}.{kind}"
    if os.path.exists(f):
        ids += [(i, f"<{word}{n}>") for n, i in enumerate([l.strip() for l in open(f) if l.strip()], 1)]
keys = [(os.environ[f"KR_{k}"], os.environ[f"KB_{k}"]) for k in ("APP", "WEB", "JOBS")]
def masked(t):
    t = t.replace("/root-rs/", "/root-bun/").replace("/config-rs/", "/config-bun/")
    for a, b in keys + ids:
        t = t.replace(a, b)
    return re.sub(r"(?<![a-z0-9])w-[a-z2-7]{8}(?![a-z0-9])", "<work>", t)
def made(path):
    try:
        v = json.load(open(path))
        return v.get("createdAt") or v.get("startedAt") or 0 if isinstance(v, dict) else 0
    except Exception:
        return 0
def files(base, shown):
    out = []
    for dirpath, _, names in os.walk(base):
        for n in names:
            full = os.path.join(dirpath, n)
            out.append((shown + os.path.relpath(full, base), full))
    out.sort(key=lambda x: (masked(x[0]), made(x[1])))
    for name, full in out:
        print(f"== {name}")
        print(open(full, encoding="utf-8", errors="replace").read())
def git(rp, *args):
    return subprocess.run(["git", "-C", rp, *args], capture_output=True, text=True).stdout
files(f"{cfg}/landing", "./")
files(f"{cfg}/work", "work/")
for repo in ("app", "web", "jobs"):
    rp = f"{S}/root-{side}/{repo}"
    print(f"== git {repo}")
    for line in sorted(git(rp, "log", "--all", "--format=%H %P %s%d").splitlines()):
        print(line)
    for line in sorted(git(rp, "branch", "--format=%(refname:short) %(objectname)").splitlines(), key=masked):
        print(line)
    blocks = [b for b in git(rp, "worktree", "list", "--porcelain").split("\n\n") if b.strip()]
    for b in blocks[:1] + sorted(blocks[1:], key=masked):
        print(b.strip())
    print(f"== status {repo}")
    sys.stdout.write(git(rp, "status", "--porcelain=v1", "-uall"))
print("== worktrees")
# folders only: the Bun server's warm pool keeps a warm.json beside them
tw = f"{cfg}/worktrees"
dirs = []
if os.path.isdir(tw):
    for k in os.listdir(tw):
        if os.path.isdir(f"{tw}/{k}"):
            dirs += [f"./{k}/{d}" for d in os.listdir(f"{tw}/{k}") if os.path.isdir(f"{tw}/{k}/{d}")]
for d in sorted(dirs, key=masked):
    print(d)
PY

# frames <side>: the landing frames that side's stream heard since the last step
# (two plain counters, not an associative array: a Mac's bash is 3.2)
seen_bun=0
seen_rs=0
frames() {
  local side=$1 n prev
  n=$(wc -l <"$S/$side.events" | tr -d ' ')
  if [ "$side" = bun ]; then
    prev=$seen_bun
    seen_bun=$n
  else
    prev=$seen_rs
    seen_rs=$n
  fi
  [ "$n" -gt "$prev" ] || return 0
  sed -n "$((prev + 1)),${n}p" "$S/$side.events" | grep '^data: {"type":"landing"' || true
}

# collect.py <answer> <side>: the run an answer carries (a start's run, or
# a follow-up's {run}), its id and its branch's id added to that side's
# lists, each once
cat >"$S/collect.py" <<'PY'
import json, sys
body, side = sys.argv[1:3]
try:
    v = json.load(open(body))
except Exception:
    sys.exit(0)
run = v.get("run") if isinstance(v, dict) and isinstance(v.get("run"), dict) else v
if not isinstance(run, dict) or not isinstance(run.get("id"), str) or not all(k in run for k in ("repoId", "action", "steps")):
    sys.exit(0)
def add(kind, value):
    f = f"{side}.{kind}"
    try:
        have = [l.strip() for l in open(f)]
    except FileNotFoundError:
        have = []
    if value and value not in have:
        open(f, "a").write(value + "\n")
add("runs", run["id"])
add("branches", (run.get("branch") or {}).get("origin"))
PY
# sub.py <side> <text>: @RUNn and @BRn as that side's nth run and branch
cat >"$S/sub.py" <<'PY'
import re, sys
side, text = sys.argv[1:3]
def nth(kind, n):
    try:
        return [l.strip() for l in open(f"{side}.{kind}") if l.strip()][int(n) - 1]
    except (FileNotFoundError, IndexError):
        return "none"
text = re.sub(r"@RUN(\d+)", lambda m: nth("runs", m.group(1)), text)
text = re.sub(r"@BR(\d+)", lambda m: nth("branches", m.group(1)), text)
sys.stdout.write(text)
PY
# until.py <port> <side> <expr>: whether the expression holds over that
# server's landing info, runs and work items, @RUNn and @BRn substituted
cat >"$S/until.py" <<'PY'
import json, re, subprocess, sys, urllib.request
port, side, expr = sys.argv[1:4]
expr = subprocess.run([sys.executable, sys.argv[0].replace("until.py", "sub.py"), side, expr], capture_output=True, text=True).stdout
get = lambda p: json.load(urllib.request.urlopen(f"http://127.0.0.1:{port}{p}", timeout=10))
info, runs, work = get("/api/landing"), get("/api/runs"), get("/api/work")
quiet = lambda: not any(r["status"] == "working" or (r.get("branch") or {}).get("state") == "working" for r in runs)
entry = lambda i: next((e for e in info["entries"] if e["id"] == i), {})
rec = lambda i: next((r for r in info["runs"] if r["id"] == i), {})
run = lambda i: next((r for r in runs if r["id"] == i), {})
def notes(i):
    w = rec(i).get("work")
    item = next((x for x in work["items"] if x["id"] == w), {})
    return [n["text"] for n in item.get("notes", [])]
sys.exit(0 if eval(expr) else 1)
PY
until_both() {
  local _
  for _ in $(seq 1 240); do
    if python3 "$S/until.py" "$bp" "$S/bun" "$1" && python3 "$S/until.py" "$rp" "$S/rs" "$1"; then
      return 0
    fi
    sleep 0.25
  done
  echo "timed out waiting for: $1" >&2
}

nsame=0
nsteps=0
differ=()
# step <name> <method> <path> [body]: the same call to both servers, then,
# once the queue settled, the answer, the files, git and the frames. @WT in
# the body is that side's own worktrees folder for app.
step() {
  local name=$1 method=$2 path=$3 body=${4:-} side port code b
  for side in bun rs; do
    port=$bp
    [ $side = rs ] && port=$rp
    b=${body//@WT/$S/config-$side/worktrees/$(key_of "$S/root-$side/app")}
    b=$(python3 "$S/sub.py" "$S/$side" "$b")
    local p
    p=$(python3 "$S/sub.py" "$S/$side" "$path")
    local args=(-s -o "$S/$side.$name.body" -w '%{http_code}' -X "$method")
    [ -n "$b" ] && args+=(-H 'Content-Type: application/json' --data-binary "$b")
    code=$(curl "${args[@]}" "http://127.0.0.1:$port$p")
    python3 "$S/collect.py" "$S/$side.$name.body" "$S/$side"
    { echo "status $code"; python3 "$S/pretty.py" "$S/$side.$name.body"; } >"$S/$side.$name.raw-answer"
  done
  [ -n "${UNTIL:-}" ] && until_both "$UNTIL"
  settle
  for side in bun rs; do
    mask "$S/$side.$name.raw-answer" >"$S/$side.$name.answer"
    state $side >"$S/$side.$name.raw-state"
    mask "$S/$side.$name.raw-state" >"$S/$side.$name.state"
    frames $side >"$S/$side.$name.raw-frames"
    mask "$S/$side.$name.raw-frames" >"$S/$side.$name.frames"
  done
  nsteps=$((nsteps + 1))
  local bad=0 part
  for part in answer state frames; do
    if ! diff -q "$S/bun.$name.$part" "$S/rs.$name.$part" >/dev/null; then
      bad=1
      echo "-- $name: the $part differs"
      diff "$S/bun.$name.$part" "$S/rs.$name.$part" | head -30 || true
    fi
  done
  if [ $bad = 0 ]; then
    nsame=$((nsame + 1))
  else
    differ+=("$name")
  fi
}

# Each server takes the records back once its port is bound, and lands the
# mid-gate entry then: those frames race the stream's connect on either
# side, so the streams open once the start has settled.
settle
for side in bun rs; do
  port=$bp
  [ $side = rs ] && port=$rp
  curl -sN "http://127.0.0.1:$port/api/events" >"$S/$side.events" 2>/dev/null &
  pids+=($!)
done
sleep 1
step first GET /api/landing
secret=$(python3 -c '
import json, sys
info = json.load(open(sys.argv[1]))
print(next(r["review"]["sensitiveId"] for r in info["runs"] if r["id"] == "r-secret"))' "$S/bun.first.body")
step diff GET '/api/landing/diff?id=r-secret&path=secret/k.txt'
step diff-unlisted GET '/api/landing/diff?id=r-secret&path=a.txt'
step diff-climbs GET '/api/landing/diff?id=r-secret&path=../../etc/passwd'
step diff-no-path GET '/api/landing/diff?id=r-secret'
step diff-unknown GET '/api/landing/diff?id=nope&path=a.txt'
step land-unapproved POST /api/landing/land '{"run": "r-secret"}'
step land-stale POST /api/landing/land '{"run": "r-secret", "approve": "stale"}'
step land-bad-approve POST /api/landing/land '{"run": "r-secret", "approve": 3}'
step land-secret POST /api/landing/land "{\"run\": \"r-secret\", \"approve\": \"$secret\"}"
step land-clean POST /api/landing/land '{"run": "r-clean"}'
step land-again POST /api/landing/land '{"run": "r-clean"}'
step land-unknown POST /api/landing/land '{"run": "nope"}'
step land-no-run POST /api/landing/land '{}'
step land-bad-skip POST /api/landing/land '{"run": "r-c1", "skipJudge": "yes"}'
step land-c1 POST /api/landing/land '{"run": "r-c1"}'
step land-c2 POST /api/landing/land '{"run": "r-c2"}'
step land-red POST /api/landing/land '{"run": "r-red"}'
step fix-unknown POST /api/landing/fix '{"id": "nope"}'
step fix-landed POST /api/landing/fix '{"id": "r-clean"}'
step fix-no-id POST /api/landing/fix '{}'
step followup-sent-back POST /api/landing/followup '{"id": "r-c2", "note": "try again"}'
step followup-landed POST /api/landing/followup '{"id": "r-clean"}'
step followup-unknown POST /api/landing/followup '{"id": "nope"}'
step followup-no-id POST /api/landing/followup '{"note": "x"}'
step followup-bad-note POST /api/landing/followup '{"id": "r-docs", "note": 3}'
step followup-malformed POST /api/landing/followup 'not json'
step drop-red POST /api/landing/drop '{"id": "r-red"}'
step drop-c2 POST /api/landing/drop '{"id": "r-c2"}'
step drop-unknown POST /api/landing/drop '{"id": "nope"}'
step seen POST /api/landing/seen '{"ids": ["n1"]}'
step seen-bad POST /api/landing/seen '{"ids": "n2"}'
step land-all POST /api/landing/land-all '{"repo": "app"}'
step land-all-none POST /api/landing/land-all '{}'
step orphan-bad POST /api/landing/orphan '{"dir": "/x", "action": "eat"}'
step orphan-unknown POST /api/landing/orphan '{"dir": "/nowhere", "action": "remove"}'
step orphan-queue POST /api/landing/orphan '{"dir": "@WT/o-1", "action": "queue"}'
step orphan-remove POST /api/landing/orphan '{"dir": "@WT/o-2", "action": "remove"}'
step orphan-gone POST /api/landing/orphan '{"dir": "@WT/o-2", "action": "queue"}'
step after-orphans GET /api/landing
step land-stopped POST /api/landing/land '{"run": "r-stopped"}'
# the judge says yes and the branch lands; it says no and the branch is sent
# back on its score; the gateway fails three times and the entry is held
# for a person, whose "land anyway" skips the judge
step land-judge POST /api/landing/land '{"run": "w-judge"}'
step land-judge-no POST /api/landing/land '{"run": "w-no"}'
step land-judge-down POST /api/landing/land '{"run": "w-down"}'
step land-anyway POST /api/landing/land '{"run": "w-down", "skipJudge": true}'
step land-anyway-again POST /api/landing/land '{"run": "w-down", "skipJudge": true}'
step drop-judge-no POST /api/landing/drop '{"id": "w-no"}'
step drop-stopped POST /api/landing/drop '{"id": "r-stopped"}'
step not-found GET /api/landing/nope
step put PUT /api/landing
step post-nowhere POST /api/landing/nowhere '{}'
step malformed POST /api/landing/drop 'not json'
step last GET /api/landing

# branch runs on the fake claude in `jobs`: one that finishes, joins the
# queue on its own (its file is docs) and lands
echo chat >"$S/mode"
UNTIL='quiet() and entry("@BR1").get("state") == "landed"' \
  step job-start POST '/api/repos/run?id=jobs' '{"action": "ask", "note": "add work", "branch": true}'
# one whose bad.txt waits for a person, landed by hand, and sent back red
UNTIL='quiet() and any(n.startswith("branch ready") for n in notes("@BR2"))' \
  step job-red-start POST '/api/repos/run?id=jobs' '{"action": "ask", "note": "add more", "branch": true}'
UNTIL='entry("@BR2").get("state") == "red"' \
  step land-red-job POST /api/landing/land '{"run": "@RUN2"}'
# "fix it": a run that resumes the branch's session, ends, and is weighed again
UNTIL='quiet() and not entry("@BR2").get("fixing") and any(n.startswith("fix ready") for n in notes("@BR2"))' \
  step fix-job POST /api/landing/fix '{"id": "@BR2"}'
UNTIL='quiet()' step after-fix GET /api/landing
# a ready branch outside the queue (a script never lands unseen): a
# follow-up with words, then one with none, each a later run on the branch
UNTIL='quiet() and any(n.startswith("branch ready") for n in notes("@BR3"))' \
  step job-third-start POST '/api/repos/run?id=jobs' '{"action": "ask", "note": "a third", "branch": true}'
UNTIL='quiet() and len([n for n in notes("@BR3") if n.startswith("branch ready")]) >= 2' \
  step followup-job POST /api/landing/followup '{"id": "@BR3", "note": "  one more thing  "}'
UNTIL='quiet() and len([n for n in notes("@BR3") if n.startswith("branch ready")]) >= 3' \
  step resume-job POST /api/landing/followup '{"id": "@BR3"}'
step followup-landed-job POST /api/landing/followup '{"id": "@BR1", "note": "again"}'
# two runs in the checkout that write the same file: the collision on both
# timelines, the queue's notice and its list, then their stops
echo job >"$S/mode"
UNTIL='run("@RUN7").get("status") == "waiting"' \
  step collide-a POST '/api/repos/run?id=jobs' '{"action": "ask", "note": "edit it one way"}'
UNTIL='run("@RUN8").get("status") == "waiting" and len(info["collisions"]) == 1' \
  step collide-b POST '/api/repos/run?id=jobs' '{"action": "ask", "note": "edit it another way"}'
UNTIL='run("@RUN7").get("status") == "stopped"' \
  step collide-stop-a POST /api/runs/stop '{"id": "@RUN7"}'
UNTIL='quiet() and not info["collisions"]' \
  step collide-stop-b POST /api/runs/stop '{"id": "@RUN8"}'
# a dismissal of an ended branch run: its record and tree stay
step dismiss-job DELETE '/api/runs?id=@RUN3'
step last-jobs GET /api/landing

# the run records the jobs steps made, each as written
for side in bun rs; do
  {
    while read -r id; do
      echo "== run"
      cat "$S/config-$side/runs/$id/run.json" 2>/dev/null || echo "(no run.json)"
      echo
    done <"$S/$side.runs"
  } >"$S/$side.runs-raw"
  mask "$S/$side.runs-raw" >"$S/$side.run-records"
done
nsteps=$((nsteps + 1))
if diff -q "$S/bun.run-records" "$S/rs.run-records" >/dev/null; then
  nsame=$((nsame + 1))
else
  differ+=("run-records")
  diff "$S/bun.run-records" "$S/rs.run-records" | head -30 || true
fi

# what each server asked its stand-in gateway: every request's method, path,
# headers and body, as logged, with no mask
nsteps=$((nsteps + 1))
if [ -s "$S/bun.gateway" ] && diff -q "$S/bun.gateway" "$S/rs.gateway" >/dev/null; then
  nsame=$((nsame + 1))
else
  differ+=("gateway")
  diff "$S/bun.gateway" "$S/rs.gateway" | cut -c1-600 | head -30 || true
fi

echo "landing steps same: $nsame of $nsteps"
if [ ${#differ[@]} -gt 0 ]; then
  echo "DIFFERS: ${differ[*]}" >&2
  exit 1
fi
[ "${CANOPY_PARITY_KEEP:-}" = 1 ] && echo "bun on :$bp, canopy-server on :$rp"
exit 0
