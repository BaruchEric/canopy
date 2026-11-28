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
# and one branch run. No gateway key is set, so the judge holds that entry.
#
# Steps, each sent to both servers the same way: the first read after both
# took the records back (the mid-gate entry lands on its own), the diff of
# a listed file and its refusals, land with and without the approval id,
# land a clean branch, two on one line (the second comes back with a
# conflict), one whose gate goes red, fix it's and a follow-up's refusals,
# drops, seen, land all, an orphan queued and one removed, a stopped run's
# refusal, the judge hold and "land anyway", and the 404s. After each step
# the script compares the answer, the record files under landing/ byte for
# byte, the git state of each copy (every commit with its refs, the
# branches, the worktrees) and the `landing` frames each stream heard, with
# the scratch paths, repo keys, notice ids and this run's clocks masked.
# It counts the steps that came out the same and exits 1 if any did not.
#
# No step starts a run: "fix it" and a follow-up are asked only where the
# Bun server refuses them, since canopy-server answers 501 where the Bun
# server would start one. Both servers run under env -i with a scratch
# HOME and a PATH whose only claude is the fake one.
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
printf '#!/bin/sh\nexec %s %s "$@"\n' "$bun" "$here/src/core/testdata/fake-claude.ts" >"$S/bin/claude"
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
  local set="$cfg/scenarios/$(key_of "$web")"
  put "$set/smoke.md" '---\nname: smoke\nkind: command\nrun: test -f a.txt\n---\n'
  put "$set/refund.md" '---\nname: refund\nkind: judge\n---\nA customer asks for a refund and gets it.\n'
}
for side in bun rs; do seed $side; done
kb_app=$(key_of "$S/root-bun/app")
kr_app=$(key_of "$S/root-rs/app")
kb_web=$(key_of "$S/root-bun/web")
kr_web=$(key_of "$S/root-rs/web")

free() { "$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);'; }
bp=$(free)
rp=$(free)
if [ "$bp" = 7850 ] || [ "$rp" = 7850 ]; then
  echo "a free port came back as 7850" >&2
  exit 1
fi
common=(HOME="$S/home" PATH="$spath" SHELL=/bin/sh LANG=C.UTF-8 TZ="${TZ:-UTC}"
  CANOPY_LOOPBACK_AUTH=1 CANOPY_PREVIEW_PORTS=0 CANOPY_NO_DESKTOP=1 CANOPY_AGENT_SCAN=0 CANOPY_TAILCHAN_URL=off CANOPY_TMUX=0
  "${pin[@]}")
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-bun" \
  "$bun" "$here/bin/canopy.ts" ui "$S/root-bun" --port "$bp" --no-open >"$S/bun.log" 2>&1 &
pids+=($!)
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-rs" \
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
import re, sys
S, t0, kb_app, kr_app, kb_web, kr_web = sys.argv[1:7]
text = open(sys.argv[7], encoding="utf-8", errors="replace").read()
for a, b in (("/root-rs/", "/root-bun/"), ("/root-rs\"", "/root-bun\""), ("/config-rs/", "/config-bun/"), (kr_app, kb_app), (kr_web, kb_web)):
    text = text.replace(a, b)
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
  local side=$1 cfg="$S/config-$1"
  (
    cd "$cfg/landing" 2>/dev/null || exit 0
    find . -type f | LC_ALL=C sort | while read -r f; do
      echo "== $f"
      cat "$f"
      echo
    done
  )
  for repo in app web; do
    local rp="$S/root-$side/$repo"
    echo "== git $repo"
    git -C "$rp" log --all --format='%H %P %s%d' | LC_ALL=C sort
    git -C "$rp" branch --format='%(refname:short) %(objectname)'
    git -C "$rp" worktree list --porcelain | grep -v '^$'
    echo "== status $repo"
    git -C "$rp" status --porcelain=v1 -uall
  done
  echo "== worktrees"
  # folders only: the Bun server's warm pool keeps a warm.json beside them
  (cd "$cfg/worktrees" && find . -maxdepth 2 -mindepth 2 -type d | LC_ALL=C sort)
}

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
    local args=(-s -o "$S/$side.$name.body" -w '%{http_code}' -X "$method")
    [ -n "$b" ] && args+=(-H 'Content-Type: application/json' --data-binary "$b")
    code=$(curl "${args[@]}" "http://127.0.0.1:$port$path")
    { echo "status $code"; python3 "$S/pretty.py" "$S/$side.$name.body"; } >"$S/$side.$name.raw-answer"
  done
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
step land-judge POST /api/landing/land '{"run": "w-judge"}'
step land-anyway POST /api/landing/land '{"run": "w-judge", "skipJudge": true}'
step land-anyway-again POST /api/landing/land '{"run": "w-judge", "skipJudge": true}'
step drop-stopped POST /api/landing/drop '{"id": "r-stopped"}'
step not-found GET /api/landing/nope
step put PUT /api/landing
step post-nowhere POST /api/landing/nowhere '{}'
step malformed POST /api/landing/drop 'not json'
step last GET /api/landing

echo "landing steps same: $nsame of $nsteps"
if [ ${#differ[@]} -gt 0 ]; then
  echo "DIFFERS: ${differ[*]}" >&2
  exit 1
fi
[ "${CANOPY_PARITY_KEEP:-}" = 1 ] && echo "bun on :$bp, canopy-server on :$rp"
exit 0
