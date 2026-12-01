#!/usr/bin/env bash
# Drives flows through a scratch Bun server and a scratch canopy-server side
# by side and diffs what each did: every answer, the flow and run frames
# each event stream heard (each kind on its own, in order), the flow record
# files each kept, each run's run log, and what the stand-in claude was told.
# Exits 1 when canopy-server did something other than what the Bun server
# did; a step it answers 501 is listed and passes.
#
# Each server gets a scan root of its own holding one git repo, app, made
# the same way (names and dates pinned, so both have the same commits), with
# workflow files committed in .canopy/workflows/ and a modes file in
# .canopy/workflows.json that makes one step manual; a worktree of app on
# run/x-pick; and a config dir seeded with one flow record: a flow stopped
# on that branch, as a server that was shut down leaves it. Both run under
# env -i with a scratch HOME, no tmux and no broker, on free ports, with a
# PATH of a scratch bin folder, /usr/local/bin, /usr/bin and /bin, where the
# scratch bin's `claude` runs src/core/testdata/fake-claude.ts under bun in
# the FAKE_CLAUDE_MODE the file `mode` names when it starts. The script
# checks that `which -a` finds only that claude, and no codex or agy, before
# either server starts. Neither touches ~/.config/canopy or port 7850.
#
# The same steps run on the Bun server first, then on canopy-server: the
# lists and the repo's workflows, every route's refusals, a flow whose first
# step's check passes and whose second step's check fails, a flow whose
# second step the modes file holds for a go (and the go), a stop of a flow
# whose step is mid-turn, the pickup of the seeded stopped flow on its
# branch, a resume that stops a gated flow and its dismiss, and a flow whose
# step is mid-turn when both servers are stopped. Both are then started
# again on the same config dirs, and the kept flow comes back and finishes.
# While both are down, each config dir is given a gated flow with a loadout
# (`equip`), as a coordinator card's flow is kept, and the settings file and
# mcp.json its start wrote: after the restart it comes back gated, is told
# to go on, and its step's run starts with those files and the loadout's
# model, which the stand-in claude's argv shows; the files are gone once the
# flow is done.
#
# Flow ids are masked in order of their start, run ids in order of their
# first frame, clocks this run made are masked, and so are a flow's working
# milliseconds (`spent.workMs`, which follow the machine's load);
# canopy-server's root, config dir, worktree and fake log are named as the
# Bun server's.
#
#   bash scripts/rust-flow-parity.sh
#
# CANOPY_PARITY_KEEP=1 keeps the scratch dir and leaves the servers running.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
bun=$(command -v bun)
server="$here/rust/target/debug/canopy-server"
(cd "$here/rust" && cargo build -q -p canopy-server)
t0=$(($(date +%s) * 1000))
[ -f "$here/dist/web/index.html" ] || (cd "$here" && bun run build >/dev/null)

S=$(mktemp -d "${TMPDIR:-/tmp}/canopy-flow-parity.XXXXXX")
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

export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
export GIT_AUTHOR_DATE="2026-11-01T12:00:00Z" GIT_COMMITTER_DATE="2026-11-01T12:00:00Z"
mkdir -p "$S/home" "$S/bin"
for side in bun rs; do
  app="$S/$side/root/app"
  mkdir -p "$app/.canopy/workflows" "$S/config-$side/flows"
  git init -q -b main "$app"
  cat >"$app/.canopy/workflows/checks.md" <<'MD'
---
blurb: two checked steps
---

## Build
check: true

Build it.

## Test
after: Build
check: echo no tests here; false

Test it.
MD
  cat >"$app/.canopy/workflows/hold.md" <<'MD'
---
blurb: a step the repo holds
---

## First

Do the first.

## Second
after: First

Do the second.
MD
  cat >"$app/.canopy/workflows/slow.md" <<'MD'
---
blurb: one long step
---

## Wait

Wait for it.

## Then
after: Wait

Then this.
MD
  cat >"$app/.canopy/workflows/pick.md" <<'MD'
---
blurb: picked up
---

## First

Do the first.

## Second
after: First

Do the second.
MD
  cat >"$app/.canopy/workflows/asks.md" <<'MD'
---
blurb: asks first
---

## First
gate: ask

Do the first.

## Second
after: First

Do the second.
MD
  printf '{"modes": {"hold": {"Second": "manual"}}}\n' >"$app/.canopy/workflows.json"
  git -C "$app" add -A
  git -C "$app" commit -q -m first
  git -C "$app" worktree add -q -b run/x-pick "$S/$side/tree" main
  printf '{"self": "scratch"}\n' >"$S/config-$side/config.json"
  python3 - "$S" "$side" "$here" <<'PY'
import json, os, subprocess, sys
S, side, here = sys.argv[1:4]
root = f"{S}/{side}/root"
base = subprocess.run(["git", "-C", f"{root}/app", "rev-parse", "main"], capture_output=True, text=True).stdout.strip()
wf = json.loads(subprocess.run(["bun", "-e", f"""
import {{ parseWorkflow }} from "{here}/src/core/workflow.ts";
import {{ readFileSync }} from "node:fs";
const e = parseWorkflow(readFileSync("{root}/app/.canopy/workflows/pick.md", "utf8"), {{ name: "pick", source: "repo", file: "{root}/app/.canopy/workflows/pick.md" }});
console.log(JSON.stringify(e.ok ? e.workflow : null));
"""], capture_output=True, text=True).stdout)
with open(f"{S}/pick-{side}.json", "w") as f:
    f.write(json.dumps(wf))
rec = {"v": 1, "before": "", "savedAt": 1764300000000, "workflow": wf, "repoPath": f"{root}/app", "root": root,
       "flow": {"id": "abcdef07", "repoId": "app", "workflow": "pick", "verb": wf["verb"], "note": "pick it up", "status": "stopped",
                "steps": [{"name": "First", "status": "failed", "reason": "stopped"}, {"name": "Second", "status": "pending"}],
                "current": 0, "startedAt": 1764300000000, "endedAt": 1764300001000,
                "spent": {"runs": 0, "workMs": 0},
                "branch": {"name": "run/x-pick", "target": "main", "base": base, "dir": f"{S}/{side}/tree", "state": "stopped", "origin": "x1"}}}
with open(f"{S}/config-{side}/flows/abcdef07.json", "w") as f:
    f.write(json.dumps(rec))
PY
done
echo chat >"$S/mode"
cat >"$S/bin/claude" <<SH
#!/bin/sh
for a in "\$@"; do [ "\$a" = --no-session-persistence ] && exit 1; done
[ -f "$S/delay" ] && sleep "\$(cat "$S/delay")"
FAKE_CLAUDE_MODE=\$(cat "$S/mode") exec "$bun" "$here/src/core/testdata/fake-claude.ts" "\$@"
SH
chmod +x "$S/bin/claude"
path="$S/bin:/usr/local/bin:/usr/bin:/bin"
found=$(env -i PATH="$path" sh -c 'which -a claude codex agy 2>/dev/null' || true)
if [ "$found" != "$S/bin/claude" ]; then
  echo "the scratch PATH finds more than the stand-in claude: $found" >&2
  exit 1
fi

free() { "$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);'; }
bp=$(free)
rp=$(free)
if [ "$bp" = 7850 ] || [ "$rp" = 7850 ]; then
  echo "a free port came back as 7850" >&2
  exit 1
fi
common=(HOME="$S/home" PATH="$path" SHELL=/bin/sh LANG=C.UTF-8 TZ="${TZ:-UTC}"
  CANOPY_LOOPBACK_AUTH=1 CANOPY_PREVIEW_PORTS=0 CANOPY_NO_DESKTOP=1 CANOPY_AGENT_SCAN=0
  CANOPY_TAILCHAN_URL=off CANOPY_TMUX=0 CANOPY_RUN_NAMES=0)
bun_pid=""
rs_pid=""
streams=()
# start <round>: both servers on their own config dir and root, each stream
# read into <side>/events.<round>
start() {
  env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-bun" FAKE_CLAUDE_LOG="$S/bun/fake.log" \
    "$bun" "$here/bin/canopy.ts" ui "$S/bun/root" --port "$bp" --no-open >>"$S/bun.log" 2>&1 &
  bun_pid=$!
  pids+=($!)
  env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-rs" FAKE_CLAUDE_LOG="$S/rs/fake.log" \
    "$server" "$S/rs/root" --port "$rp" --web "$here/dist/web" >>"$S/rs.log" 2>&1 &
  rs_pid=$!
  pids+=($!)
  local up=0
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
  for side in bun rs; do
    local port=$bp
    [ $side = rs ] && port=$rp
    curl -sN "http://127.0.0.1:$port/api/events" >"$S/$side/events.$1" 2>/dev/null &
    pids+=($!)
    streams+=($!)
  done
  # the Bun server's first scan and its login-shell probe settle after the bind
  sleep 5
}
# halt: the streams closed first (what a server says on its way down
# reaches a stream or not as the race goes), then SIGTERM to both, and wait
# for each to be gone
halt() {
  for p in "${streams[@]}"; do kill "$p" 2>/dev/null || true; done
  streams=()
  kill -TERM "$bun_pid" "$rs_pid" 2>/dev/null || true
  for _ in $(seq 1 100); do
    if ! kill -0 "$bun_pid" 2>/dev/null && ! kill -0 "$rs_pid" 2>/dev/null; then
      return 0
    fi
    sleep 0.1
  done
  echo "a server did not stop" >&2
  exit 1
}

# drive.py <round> <port> <out dir> <mode file>: one round's steps on one
# server. Each step's answer goes to <out>/<step> as its status and body; the
# ids of the flows it started go to <out>/flows, one a line, in order.
cat >"$S/drive.py" <<'PY'
import json, os, sys, time, urllib.request, urllib.error
round_, port, out, mode_file = sys.argv[1:5]
base = f"http://127.0.0.1:{port}"

def call(method, path, body=None, raw=None):
    data = raw.encode() if raw is not None else (json.dumps(body).encode() if body is not None else None)
    req = urllib.request.Request(base + path, data=data, method=method)
    if data is not None:
        req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status, r.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()

def step(name, method, path, body=None, raw=None):
    code, text = call(method, path, body, raw)
    with open(os.path.join(out, name), "w") as f:
        f.write(f"status {code}\n{text}\n")
    try:
        return code, json.loads(text)
    except Exception:
        return code, None

def mode(m):
    with open(mode_file, "w") as f:
        f.write(m + "\n")

def flows():
    code, text = call("GET", "/api/flows")
    return json.loads(text) if code == 200 else []

def flow(fid):
    return next((f for f in flows() if f["id"] == fid), None)

def run(rid):
    code, text = call("GET", f"/api/runs/{rid}")
    return json.loads(text) if code == 200 else None

def wait(pred, what, secs=30):
    end = time.time() + secs
    while time.time() < end:
        got = pred()
        if got:
            return got
        time.sleep(0.05)
    with open(os.path.join(out, "timeouts"), "a") as f:
        f.write(f"timed out waiting for {what}\n")
    return None

def start(name, body, m):
    mode(m)
    code, f = step(name, "POST", "/api/repos/flow?id=app", body)
    if code == 201 and f:
        with open(os.path.join(out, "flows"), "a") as fh:
            fh.write(f["id"] + "\n")
        return f["id"]
    return None

def ended(fid):
    f = flow(fid)
    return f if f and f["status"] in ("done", "failed", "stopped") else None

def snap(name, fid):
    f = flow(fid)
    with open(os.path.join(out, name), "w") as fh:
        fh.write("status 200\n" + json.dumps(f) + "\n")

def step_run(fid, i):
    f = flow(fid)
    return (f or {}).get("steps", [{}] * (i + 1))[i].get("runId")

def said(fid, i):
    rid = step_run(fid, i)
    r = run(rid) if rid else None
    return r if r and any(s.get("text") == "looking" for s in r.get("steps", [])) else None

ids = [l.strip() for l in open(os.path.join(out, "flows"))] if os.path.exists(os.path.join(out, "flows")) else []

if round_ == "one":
    step("list-first", "GET", "/api/flows")
    step("fleets-first", "GET", "/api/fleets")
    step("workflows", "GET", "/api/repos/workflows?id=app")
    step("workflows-norepo", "GET", "/api/repos/workflows?id=nope")
    # every route's refusals
    step("start-norepo", "POST", "/api/repos/flow?id=nope", {"workflow": "checks"})
    step("start-noworkflow", "POST", "/api/repos/flow?id=app", {"note": "x"})
    step("start-unknown", "POST", "/api/repos/flow?id=app", {"workflow": "nope"})
    step("start-priority", "POST", "/api/repos/flow?id=app", {"workflow": "checks", "priority": "high"})
    step("start-request", "POST", "/api/repos/flow?id=app", {"workflow": "checks", "request": "abc"})
    step("start-notjson", "POST", "/api/repos/flow?id=app", raw="not json")
    step("resume-missing", "POST", "/api/flows/resume", {"id": "abcdef07"})
    step("resume-unknown", "POST", "/api/flows/resume", {"id": "nope0000", "choice": "continue"})
    step("resume-stopped", "POST", "/api/flows/resume", {"id": "abcdef07", "choice": "continue"})
    step("stop-missing", "POST", "/api/flows/stop", {})
    step("stop-unknown", "POST", "/api/flows/stop", {"id": "nope0000"})
    step("stop-stopped", "POST", "/api/flows/stop", {"id": "abcdef07"})
    step("pickup-unknown", "POST", "/api/flows/pickup", {"id": "nope0000"})
    step("pickup-noid", "POST", "/api/flows/pickup", {"id": 7})
    step("pickup-null", "POST", "/api/flows/pickup", raw="null")
    step("dismiss-unknown", "DELETE", "/api/flows?id=nope0000")
    step("fleet-missing", "POST", "/api/fleet", {"workflow": "checks"})
    step("fleet-norepos", "POST", "/api/fleet", {"workflow": "checks", "ids": ["nope"]})
    step("fleet-stop-unknown", "POST", "/api/fleet/stop", {"id": "nope"})

    # a check that passes, then one that fails
    checks = start("checks-start", {"workflow": "checks", "note": "check things"}, "chat")
    wait(lambda: ended(checks) or ((flow(checks) or {}).get("status") == "gated" and flow(checks)), "the checks flow to settle")
    time.sleep(0.5)
    snap("checks-settled", checks)

    # the modes file holds the second step for a go
    hold = start("hold-start", {"workflow": "hold", "note": "hold on"}, "chat")
    wait(lambda: (flow(hold) or {}).get("status") == "gated", "the held step")
    snap("hold-gated", hold)
    step("hold-go", "POST", "/api/flows/resume", {"id": hold, "choice": "continue"})
    wait(lambda: ended(hold), "the held flow's end")
    time.sleep(0.5)
    snap("hold-done", hold)

    # a stop while the step is mid-turn
    slow = start("slow-start", {"workflow": "slow", "note": "take your time"}, "hang")
    wait(lambda: said(slow, 0), "the slow step's first word")
    step("slow-stop", "POST", "/api/flows/stop", {"id": slow})
    wait(lambda: ended(slow), "the stopped flow")
    time.sleep(0.5)
    snap("slow-stopped", slow)
    step("slow-pickup", "POST", "/api/flows/pickup", {"id": slow})

    # the seeded flow stopped on its branch, picked up where it stopped
    mode("chat")
    step("pick", "POST", "/api/flows/pickup", {"id": "abcdef07"})
    step("pick-again", "POST", "/api/flows/pickup", {"id": "abcdef07"})
    wait(lambda: ended("abcdef07"), "the picked-up flow's end")
    time.sleep(0.5)
    snap("pick-done", "abcdef07")

    # a gated flow stopped by its resume, then dismissed
    asks = start("asks-start", {"workflow": "asks", "note": "ask me"}, "chat")
    wait(lambda: (flow(asks) or {}).get("status") == "gated", "the asking gate")
    snap("asks-gated", asks)
    step("asks-stop", "POST", "/api/flows/resume", {"id": asks, "choice": "stop"})
    step("asks-dismiss", "DELETE", f"/api/flows?id={asks}")
    step("asks-dismiss-again", "DELETE", f"/api/flows?id={asks}")
    step("dismiss-working", "DELETE", f"/api/flows?id={checks}")

    # a flow mid-turn when the server stops
    kept = start("kept-start", {"workflow": "slow", "note": "outlive it"}, "hang")
    wait(lambda: said(kept, 0), "the kept step's first word")
    time.sleep(0.5)
    step("list-before-stop", "GET", "/api/flows")
else:
    mode("chat")
    kept = ids[-1] if ids else ""
    wait(lambda: ended(kept), "the kept flow to come back and finish", 60)
    time.sleep(0.5)
    snap("kept-done", kept)
    # the flow with a loadout seeded while the servers were down: back as it
    # was kept, then told to go on
    snap("equip-back", "abcdef08")
    step("equip-go", "POST", "/api/flows/resume", {"id": "abcdef08", "choice": "continue"})
    wait(lambda: ended("abcdef08"), "the flow with a loadout to finish", 60)
    time.sleep(0.5)
    snap("equip-done", "abcdef08")
    step("list-after", "GET", "/api/flows")
PY

run_round() {
  for side in bun rs; do
    local port=$bp
    [ $side = rs ] && port=$rp
    env TZ="${TZ:-UTC}" python3 "$S/drive.py" "$1" "$port" "$S/$side" "$S/mode"
  done
}

start one
run_round one
sleep 1
halt
for side in bun rs; do cp -R "$S/config-$side/flows" "$S/$side/flows-at-stop"; done
# a gated flow with a loadout in each config dir, with the files its start
# wrote, which a server's start sweep leaves
for side in bun rs; do
  mkdir -p "$S/config-$side/run-tools"
  printf '{}\n' >"$S/config-$side/run-tools/flow-abcdef08.settings.json"
  printf '{"mcpServers":{"notes":{"command":"true","args":[]}}}\n' >"$S/config-$side/run-tools/flow-abcdef08.mcp.json"
  python3 - "$S" "$side" <<'PY'
import json, sys
S, side = sys.argv[1:3]
root = f"{S}/{side}/root"
wf = json.load(open(f"{S}/pick-{side}.json"))
rec = {"v": 1, "before": "", "savedAt": 1764300000000, "workflow": wf, "repoPath": f"{root}/app", "root": root,
       "flow": {"id": "abcdef08", "repoId": "app", "workflow": "pick", "verb": wf["verb"], "note": "with a loadout", "status": "gated",
                "steps": [{"name": "First", "status": "gated", "reason": "this step asks before the next one starts"},
                          {"name": "Second", "status": "pending"}],
                "current": 0, "startedAt": 1764300000000, "spent": {"runs": 0, "workMs": 0},
                "equip": {"loadout": "docs", "model": "haiku", "effort": "low", "skills": [], "mcp": ["notes"], "off": 0}}}
with open(f"{S}/config-{side}/flows/abcdef08.json", "w") as f:
    f.write(json.dumps(rec))
PY
done
# the kept step runs again the moment each server takes its records back;
# its claude waits before it speaks, so the step is still going on both
# servers when their streams open, however long either took to come up
echo chat >"$S/mode"
echo 12 >"$S/delay"
start two
rm -f "$S/delay"
run_round two
sleep 1

# the run ids each side made, in order of their first frame
for side in bun rs; do
  cat "$S/$side/events.one" "$S/$side/events.two" | grep -E '^data: \{"type":"run"' | sed 's/^data: //' \
    | python3 -c '
import json, sys
seen = []
for line in sys.stdin:
    rid = json.loads(line)["run"]["id"]
    if rid not in seen:
        seen.append(rid)
print("\n".join(seen))' >"$S/$side/runs"
  # a run whose first frame came before a stream opened (the kept step's,
  # started as the server took its records back), in the order the
  # answers name it
  cat "$S/$side/kept-done" "$S/$side/list-after" | python3 -c '
import re, sys
seen = [l.strip() for l in open(sys.argv[1]) if l.strip()]
for rid in re.findall(r"\"runId\": ?\"([0-9a-f]{8})\"", sys.stdin.read()):
    if rid not in seen:
        seen.append(rid)
print("\n".join(seen))' "$S/$side/runs" >"$S/$side/runs.all"
  mv "$S/$side/runs.all" "$S/$side/runs"
done

# mask.py <side> <file>: flow ids by their order, run ids by theirs, clocks
# this run made, working milliseconds, and the paths of canopy-server's side
# named as the Bun server's; an answer's JSON body pretty-printed with its
# keys sorted
cat >"$S/mask.py" <<'PY'
import json, re, sys
t0 = int(sys.argv[1]); side = sys.argv[2]; S = sys.argv[3]; path = sys.argv[4]
def lines(f):
    try:
        return [l.strip() for l in open(f) if l.strip()]
    except FileNotFoundError:
        return []
flows = lines(f"{S}/{side}/flows")
runs = lines(f"{S}/{side}/runs")
text = open(path, encoding="utf-8", errors="replace").read()
if text.startswith("status "):
    head, _, body = text.partition("\n")
    try:
        text = head + "\n" + json.dumps(json.loads(body), indent=1, sort_keys=True, ensure_ascii=False) + "\n"
    except Exception:
        pass
text = text.replace("/config-rs", "/config-bun").replace(f"{S}/rs/", f"{S}/bun/")
# a kept record redacts the repo's name and the value of CANOPY_RUN_NAMES
# wherever it reads them, the scratch dir's path included (a Mac's TMPDIR
# holds zeros): the same renaming on the path as a record spells it
kept = S.replace("app", "<redacted:CANOPY_REPO>").replace("0", "<redacted:CANOPY_RUN_NAMES>")
text = text.replace(f"{kept}/rs/", f"{kept}/bun/")
for n, i in enumerate(flows, 1):
    text = text.replace(i, f"<flow{n}>")
for n, i in enumerate(runs, 1):
    text = text.replace(i, f"<run{n}>")
def clock(m):
    return "<ms>" if t0 <= float(m.group(0)) <= t0 + 7_200_000 else m.group(0)
text = re.sub(r"(?<![0-9.])[0-9]{13}(?:\.[0-9]+)?(?![0-9])", clock, text)
text = re.sub(r'("workMs": ?)[0-9.]+', r"\1<n>", text)
text = re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z", "<iso>", text)
# the list a server took back from disk is in the order of the record files'
# names, which are the minted ids: sorted by the masked flow
if path.endswith("/list-after") and text.startswith("status "):
    head, _, body = text.partition("\n")
    try:
        items = json.loads(re.sub(r'<(n|ms)>', r'"<\1>"', body))
        items.sort(key=lambda f: f.get("id", ""))
        text = head + "\n" + json.dumps(items, indent=1, sort_keys=True, ensure_ascii=False) + "\n"
    except Exception:
        pass
sys.stdout.write(text)
PY
mask() { python3 "$S/mask.py" "$t0" "$1" "$S" "$2"; }

same=0
steps=0
unported=()
differ=()
compare() {
  steps=$((steps + 1))
  if diff -q "$S/bun.$1" "$S/rs.$1" >/dev/null; then
    same=$((same + 1))
  else
    differ+=("$1")
    diff "$S/bun.$1" "$S/rs.$1" | head -40 || true
  fi
}

# each step's answer
for f in $(ls "$S/bun" | grep -v -e '^flows$' -e '^runs$' -e '^events' -e '^fake.log$' -e '^root$' -e '^tree$' -e '^flows-at-stop$' -e '^timeouts$'); do
  if [ ! -f "$S/rs/$f" ]; then
    differ+=("$f (canopy-server never got to it)")
    continue
  fi
  if [ "$(head -1 "$S/rs/$f")" = "status 501" ] && [ "$(head -1 "$S/bun/$f")" != "status 501" ]; then
    unported+=("$f")
    continue
  fi
  for side in bun rs; do
    mask $side "$S/$side/$f" >"$S/$side.a-$f"
  done
  compare "a-$f"
done

# the flow frames and the run frames each stream heard, each kind in order;
# run frames run by run, since two runs' frames interleave as their
# processes go
for kind in flow run; do
  for side in bun rs; do
    cat "$S/$side/events.one" "$S/$side/events.two" \
      | grep -E "^data: \\{\"type\":\"$kind(-gone)?\"" | sed 's/^data: //' >"$S/$side/$kind.raw" || true
    python3 - "$S/$side/$kind.raw" "$kind" >"$S/$side/$kind.json" <<'PY'
import json, sys
frames = [json.loads(line) for line in open(sys.argv[1])]
if sys.argv[2] == "run":
    order = []
    for f in frames:
        rid = f.get("run", {}).get("id") or f.get("id")
        if rid not in order:
            order.append(rid)
    frames = [f for rid in order for f in frames if (f.get("run", {}).get("id") or f.get("id")) == rid]
for f in frames:
    print(json.dumps(f, sort_keys=True))
PY
    mask $side "$S/$side/$kind.json" >"$S/$side.frames-$kind"
  done
  compare "frames-$kind"
done

# the flow records, as each server left them at its stop and at the end
for when in flows-at-stop flows-end; do
  for side in bun rs; do
    dir="$S/$side/flows-at-stop"
    [ $when = flows-end ] && dir="$S/config-$side/flows"
    : >"$S/$side/$when.raw"
    for f in $(ls "$dir" | grep '\.json$' | sort); do
      echo "== $f" >>"$S/$side/$when.raw"
      python3 -c 'import json, sys; print(json.dumps(json.loads(open(sys.argv[1]).read()), indent=1, sort_keys=True))' "$dir/$f" >>"$S/$side/$when.raw"
    done
    mask $side "$S/$side/$when.raw" >"$S/$side.$when"
    # the records in the order of their masked names
    python3 - "$S/$side.$when" <<'PY'
import sys
path = sys.argv[1]
parts = open(path).read().split("== ")[1:]
open(path, "w").write("".join("== " + p for p in sorted(parts)))
PY
  done
  compare "$when"
done

# a flow's loadout files, which go once it is done
for side in bun rs; do
  (cd "$S/config-$side" && { find run-tools -type f 2>/dev/null || true; } | LC_ALL=C sort) >"$S/$side.tools-end"
done
compare tools-end

# each run's run log: run.json and the wire less its ticks
for side in bun rs; do
  n=0
  : >"$S/$side.runlog.raw"
  while read -r id; do
    n=$((n + 1))
    dir="$S/config-$side/runs/$id"
    {
      echo "== run $n"
      if [ -f "$dir/run.json" ]; then python3 -c 'import json, sys; print(json.dumps(json.loads(open(sys.argv[1]).read()), indent=1, sort_keys=True))' "$dir/run.json"; else echo "(no run.json)"; fi
      echo "== wire $n"
      if [ -f "$dir/wire.jsonl.gz" ]; then gzip -dc "$dir/wire.jsonl.gz" | grep -v '^{"canopy":"tick"' || true
      elif [ -f "$dir/wire.jsonl" ]; then echo "(wire not settled)"; grep -v '^{"canopy":"tick"' "$dir/wire.jsonl" || true
      else echo "(no wire)"; fi
    } >>"$S/$side.runlog.raw"
  done <"$S/$side/runs"
  mask $side "$S/$side.runlog.raw" >"$S/$side.runlog"
done
compare runlog

# what the stand-in claude was told: argv and stdin, run by run
for side in bun rs; do
  mask $side "$S/$side/fake.log" >"$S/$side.fake"
done
compare fake

for side in bun rs; do
  if [ -s "$S/$side/timeouts" ]; then
    echo "$side timed out:" >&2
    cat "$S/$side/timeouts" >&2
  fi
done
echo "flow steps same: $same of $steps"
echo "not ported (501): ${#unported[@]} (${unported[*]})"
if [ ${#differ[@]} -gt 0 ]; then
  echo "DIFFERS: ${differ[*]}" >&2
  exit 1
fi
[ "${CANOPY_PARITY_KEEP:-}" = 1 ] && echo "bun on :$bp, canopy-server on :$rp"
exit 0
