#!/usr/bin/env bash
# Drives best-of-N groups end to end on a scratch Bun server and a scratch
# canopy-server side by side and compares every answer, group record on disk,
# landing state, git repo state and CLI output. Both servers run under env -i
# with a scratch HOME, scratch CANOPY_CONFIG_DIR, pinned git dates/author and
# a PATH whose only claude is the stand-in fake-claude.ts (never the real
# claude, codex or agy). Neither server touches port 7850.
#
#   bash scripts/rust-groups-parity.sh
#
# CANOPY_PARITY_KEEP=1 keeps the scratch dir for inspection.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
bun=$(command -v bun)
server="$here/rust/target/debug/canopy-server"
cli="$here/rust/target/debug/canopy-rs"
(cd "$here/rust" && cargo build -q -p canopy-server -p canopy-cli)
t0=$(($(date +%s) * 1000))
[ -f "$here/dist/web/index.html" ] || (cd "$here" && bun run build >/dev/null)

S=$(mktemp -d "${TMPDIR:-/tmp}/canopy-groups-parity.XXXXXX")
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

# Stand-in claude only; no real claude, codex or agy on PATH
mkdir -p "$S/bin" "$S/home"
echo prompt >"$S/order"
cat >"$S/bin/claude" <<SH
#!/bin/sh
for a in "\$@"; do [ "\$a" = --no-session-persistence ] && exit 1; done
FAKE_CLAUDE_MODE=compare FAKE_COMPARE_ORDER=\$(cat "$S/order") exec "$bun" "$here/src/core/testdata/fake-claude.ts" "\$@"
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

# Seed identical repos and configs for bun and rs:
# work.sh decides what to commit from the branch name (the task note's slug),
# so parallel member setup scripts never race:
#   *-try-both      -> doc.md  (auto-landable docs, green)
#   *-two-reviewers -> code.sh (non-auto-land code, green)
#   *-all-red       -> bad.txt (fails test gate, red)
seed() {
  local side=$1 app="$S/root-$1/app" cfg="$S/config-$1"
  mkdir -p "$cfg" "$S/root-$side"
  put "$cfg/config.json" '{"profiles":{"deep":{"harness":"claude","model":"opus"},"fast":{"harness":"claude","model":"sonnet"}}}\n'
  g init -q -b main "$app"
  put "$app/base.txt" 'base\n'
  put "$app/.canopy/gates.json" '{"setup": "sh .canopy/work.sh", "gates": [{"name": "test", "run": "test ! -f bad.txt"}]}\n'
  put "$app/.canopy/review.json" '{"autoLand": ["docs"]}\n'
  put "$app/.canopy/work.sh" 'br=$(git rev-parse --abbrev-ref HEAD)\ncase "$br" in\n  *-two-reviewers) echo "echo ok" >code.sh ;;\n  *-all-red) echo bad >bad.txt ;;\n  *) echo "work" >doc.md ;;\nesac\ngit add -A\ngit commit -q -m "work"\n'
  g -C "$app" add -A
  g -C "$app" commit -q -m first
}
for side in bun rs; do seed "$side"; done

free() { "$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);'; }
bp=$(free)
rp=$(free)
if [ "$bp" = 7850 ] || [ "$rp" = 7850 ]; then
  echo "a free port came back as 7850" >&2
  exit 1
fi

start_servers() {
  env -i HOME="$S/home" PATH="$spath" TZ="${TZ:-UTC}" "${pin[@]}" \
    CANOPY_CONFIG_DIR="$S/config-bun" CANOPY_TMUX=0 CANOPY_CALLERS=off \
    "$bun" "$here/bin/canopy.ts" ui --port "$bp" --no-open "$S/root-bun" \
    >"$S/bun.out" 2>"$S/bun.err" &
  bpid=$!
  pids+=("$bpid")
  env -i HOME="$S/home" PATH="$spath" TZ="${TZ:-UTC}" "${pin[@]}" \
    CANOPY_CONFIG_DIR="$S/config-rs" CANOPY_TMUX=0 CANOPY_CALLERS=off \
    "$server" --port "$rp" "$S/root-rs" \
    >"$S/rs.out" 2>"$S/rs.err" &
  rpid=$!
  pids+=("$rpid")
  for port in "$bp" "$rp"; do
    for _ in $(seq 1 80); do
      curl -sf "http://127.0.0.1:$port/api/about" >/dev/null 2>&1 && break
      sleep 0.1
    done
    curl -sf "http://127.0.0.1:$port/api/about" >/dev/null
  done
}

stop_servers() {
  for p in "${bpid:-}" "${rpid:-}"; do
    [ -n "$p" ] && kill "$p" 2>/dev/null || true
  done
  for p in "${bpid:-}" "${rpid:-}"; do
    [ -n "$p" ] && wait "$p" 2>/dev/null || true
  done
}

start_servers

cat >"$S/norm.py" <<'PY'
import json, re, sys

S, t0, mode = sys.argv[1], int(sys.argv[2]), sys.argv[3]
raw = open(sys.argv[4], encoding="utf-8", errors="replace").read()

# Replace dynamic ids in order of first appearance (groups, work items, runs, commits)
def mask_w(text):
    seen = {}
    return re.sub(r"w-[a-z2-7]{8}", lambda m: seen.setdefault(m.group(0), f"w-<w{len(seen)+1}>"), text)

def mask_text(text, work=True):
    text = text.replace(S, "<S>")
    text = text.replace("/root-bun/", "/root/").replace("/root-rs/", "/root/")
    text = text.replace("/config-bun/", "/config/").replace("/config-rs/", "/config/")
    text = re.sub(r"app-[0-9a-f]{8}", "app-<key>", text)

    seen_g, seen_w, seen_r, seen_sha = {}, {}, {}, {}
    def rep_g(m):
        v = m.group(0)
        return seen_g.setdefault(v, f"g-<g{len(seen_g)+1}>")
    def rep_w(m):
        v = m.group(0)
        return seen_w.setdefault(v, f"w-<w{len(seen_w)+1}>")
    def rep_r(m):
        v = m.group(1)
        return m.group(0).replace(v, seen_r.setdefault(v, f"<run{len(seen_r)+1}>"))
    def rep_sha(m):
        v = m.group(0)
        return seen_sha.setdefault(v, f"<sha{len(seen_sha)+1}>")

    text = re.sub(r"g-[0-9a-f]{8}", rep_g, text)
    if work:
        text = re.sub(r"w-[a-z2-7]{8}", rep_w, text)
    # 8-hex run/origin ids in JSON fields or branch paths
    text = re.sub(r'"(?:id|run|origin|runId|winner|entry)":"([0-9a-f]{8})"', rep_r, text)
    text = re.sub(r'"([0-9a-f]{8})":\{', rep_r, text)
    text = re.sub(r'"([0-9a-f]{8})":[0-9]', rep_r, text)
    text = re.sub(r'"([0-9a-f]{8})"', rep_r, text)
    text = re.sub(r"/([0-9a-f]{8})(?=[\" /\\n]|$)", rep_r, text)
    text = re.sub(r"\b[0-9a-f]{40}\b", rep_sha, text)

    def clock(m):
        val = float(m.group(0))
        if t0 - 10_000 <= val <= t0 + 200_000_000:
            return "1111111111111" if mode == "json" else "<ms>"
        return m.group(0)
    text = re.sub(r"(?<![0-9.])[0-9]{13}(?:\.[0-9]+)?(?![0-9])", clock, text)
    return text

if mode == "json":
    # work ids are named once the keys are sorted, since each member's score
    # is added as its run starts and the raw order of the scores map is a
    # race; then sorted again, so a map keyed by a branch sorts by its name
    obj = json.loads(mask_text(raw, work=False))
    obj = json.loads(mask_w(json.dumps(obj, sort_keys=True)))
    out = json.dumps(obj, sort_keys=True, indent=2) + "\n"
    sys.stdout.write(out.replace("1111111111111", "<ms>"))
else:
    sys.stdout.write(mask_text(raw))
PY

nsame=0
nsteps=0
differ=()

cmp_step() {
  local name=$1 mode=${2:-json}
  nsteps=$((nsteps + 1))
  python3 "$S/norm.py" "$S" "$t0" "$mode" "$S/bun.$name" >"$S/bun.$name.n"
  python3 "$S/norm.py" "$S" "$t0" "$mode" "$S/rs.$name" >"$S/rs.$name.n"
  if diff -u "$S/bun.$name.n" "$S/rs.$name.n" >"$S/diff.$name"; then
    nsame=$((nsame + 1))
  else
    differ+=("$name")
    echo "DIFF $name:" >&2
    head -40 "$S/diff.$name" >&2
  fi
}

call_both() {
  local name=$1 want=$2 method=$3 path=$4 body=${5:-}
  for side in bun rs; do
    local port; [ "$side" = bun ] && port=$bp || port=$rp
    local code
    if [ -n "$body" ]; then
      code=$(curl -sS -o "$S/$side.$name" -w '%{http_code}' -X "$method" \
        -H 'content-type: application/json' --data-binary "$body" \
        "http://127.0.0.1:$port$path")
    else
      code=$(curl -sS -o "$S/$side.$name" -w '%{http_code}' -X "$method" \
        "http://127.0.0.1:$port$path")
    fi
    if [ "$code" != "$want" ]; then
      echo "$side $name: wanted HTTP $want, got $code: $(cat "$S/$side.$name")" >&2
      differ+=("$name-status-$side")
    fi
  done
  cmp_step "$name" json
}

wait_expr() {
  local port=$1 expr=$2 why=$3
  python3 - "$port" "$expr" "$why" <<'PY'
import json, sys, time, urllib.request
port, expr, why = sys.argv[1], sys.argv[2], sys.argv[3]
deadline = time.time() + 20
while time.time() < deadline:
    groups = json.loads(urllib.request.urlopen(f"http://127.0.0.1:{port}/api/groups").read())
    landing = json.loads(urllib.request.urlopen(f"http://127.0.0.1:{port}/api/landing").read())
    if eval(expr, {"groups": groups, "landing": landing}):
        sys.exit(0)
    time.sleep(0.1)
print(f"timed out waiting for {why} on :{port}\ngroups={groups}\nlanding={landing}", file=sys.stderr)
sys.exit(1)
PY
}

dump_state() {
  local name=$1
  for side in bun rs; do
    local port; [ "$side" = bun ] && port=$bp || port=$rp
    curl -sS "http://127.0.0.1:$port/api/groups" >"$S/$side.$name-groups"
    curl -sS "http://127.0.0.1:$port/api/landing" >"$S/$side.$name-landing"
    python3 - "$S/config-$side/landing/groups" >"$S/$side.$name-files" <<'PY'
import glob, json, os, sys
files = sorted(glob.glob(os.path.join(sys.argv[1], "g-*.json")))
records = [json.loads(open(f).read()) for f in files]
records.sort(key=lambda g: g.get("startedAt", 0))
print(json.dumps(records, indent=2))
PY
    {
      g -C "$S/root-$side/app" log --format='%s' main
      echo "---branches---"
      g -C "$S/root-$side/app" branch --list 'run/*' | sort
    } >"$S/$side.$name-git"
  done
  cmp_step "$name-groups" json
  cmp_step "$name-landing" json
  cmp_step "$name-files" json
  cmp_step "$name-git" text
}

# 1. Validation refusals
call_both val-times-0 400 POST '/api/repos/run?id=app' '{"action":"ask","note":"x","branch":true,"times":0}'
call_both val-times-4 400 POST '/api/repos/run?id=app' '{"action":"ask","note":"x","branch":true,"times":4}'
call_both val-no-branch 400 POST '/api/repos/run?id=app' '{"action":"ask","note":"x","branch":false,"times":2}'
call_both val-profiles-1 400 POST '/api/repos/run?id=app' '{"action":"ask","note":"x","branch":true,"times":1,"profiles":["fast"]}'
call_both val-reviewers-1 400 POST '/api/repos/run?id=app' '{"action":"ask","note":"x","branch":true,"times":1,"reviewers":2}'
call_both val-unknown-prof 400 POST '/api/repos/run?id=app' '{"action":"ask","note":"x","branch":true,"times":2,"profiles":["deep","nobody"]}'
call_both val-compare 400 POST '/api/repos/run?id=app' '{"action":"compare","note":"x","branch":true,"times":2}'

# 2. Auto-land best-of-2 group: scores, compares, picks winner, lands it, cleans loser
call_both start-g1 201 POST '/api/repos/run?id=app' '{"action":"ask","note":"try both","branch":true,"times":2,"autoLand":true,"profiles":["fast","deep"]}'
for port in "$bp" "$rp"; do
  wait_expr "$port" 'len(groups) == 1 and groups[0]["state"] == "landed" and len(landing["runs"]) == 0' "group 1 landed & cleaned"
done
dump_state after-g1

# 3. 2-reviewer group where reviewers disagree (FAKE_COMPARE_ORDER=prompt):
# reviewer 1 ranks [a, b], reviewer 2 (reversed prompt) ranks [b, a] -> needs-you
call_both start-g2 201 POST '/api/repos/run?id=app' '{"action":"ask","note":"two reviewers","branch":true,"times":2,"reviewers":2}'
for port in "$bp" "$rp"; do
  wait_expr "$port" 'len(groups) == 2 and groups[0]["state"] == "needs-you" and "disagree" in groups[0].get("reason", "")' "group 2 disagreement"
done
dump_state after-g2-disagree

# 4. Bulk land-all skips unpicked members, then Eric picks member 1, then land-all lands winner & drops loser
call_both land-all-unpicked 200 POST '/api/landing/land-all' '{"repo":"app"}'
for side in bun rs; do
  port=$bp; [ "$side" = rs ] && port=$rp
  gid=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["id"])' "$S/$side.start-g2")
  m0=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["members"][0]["origin"])' "$S/$side.start-g2")
  code=$(curl -sS -o "$S/$side.pick-g2" -w '%{http_code}' -X POST -H 'content-type: application/json' \
    --data-binary "{\"group\":\"$gid\",\"run\":\"$m0\"}" "http://127.0.0.1:$port/api/groups/pick")
  [ "$code" = 200 ] || differ+=("pick-g2-status-$side-$code")
done
cmp_step pick-g2 json
call_both land-all-picked 200 POST '/api/landing/land-all' '{"repo":"app"}'
for port in "$bp" "$rp"; do
  wait_expr "$port" 'groups[0]["state"] == "landed" and len(landing["runs"]) == 0' "group 2 picked winner landed"
done
dump_state after-g2-landed

# 5. Group where every member fails test gate (bad.txt): needs-you without reviewer, then drop with keep
call_both start-g3 201 POST '/api/repos/run?id=app' '{"action":"ask","note":"all red","branch":true,"times":2}'
for port in "$bp" "$rp"; do
  wait_expr "$port" 'len(groups) == 3 and groups[0]["state"] == "needs-you" and groups[0].get("reason") == "no member passed the gates"' "group 3 red gates"
done
dump_state after-g3-red

for side in bun rs; do
  port=$bp; [ "$side" = rs ] && port=$rp
  gid=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["id"])' "$S/$side.start-g3")
  m0=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["members"][0]["origin"])' "$S/$side.start-g3")
  code=$(curl -sS -o "$S/$side.drop-g3" -w '%{http_code}' -X POST -H 'content-type: application/json' \
    --data-binary "{\"group\":\"$gid\",\"keep\":[\"$m0\"]}" "http://127.0.0.1:$port/api/groups/drop")
  [ "$code" = 200 ] || differ+=("drop-g3-status-$side-$code")
done
cmp_step drop-g3 json
dump_state after-g3-dropped

# 6. Restart both servers and compare adopted groups + canopy-rs groups CLI output
stop_servers
start_servers
dump_state after-restart

for side in bun rs; do
  port=$bp; [ "$side" = rs ] && port=$rp
  env -i HOME="$S/home" PATH="$spath" TZ="${TZ:-UTC}" NO_COLOR=1 \
    CANOPY_CONFIG_DIR="$S/config-$side" CANOPY_API="http://127.0.0.1:$port" \
    "$cli" groups >"$S/$side.cli-groups" 2>&1 || true
done
cmp_step cli-groups text

echo "group parity steps same: $nsame of $nsteps"
if [ ${#differ[@]} -gt 0 ]; then
  echo "DIFFERS: ${differ[*]}" >&2
  exit 1
fi
