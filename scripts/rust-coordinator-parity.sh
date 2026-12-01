#!/usr/bin/env bash
# Drives the coordinator through a scratch Bun server and a scratch
# canopy-server side by side and diffs what each did: every answer, the run
# frames each event stream heard (run by run, in order), each run's run log,
# the landing queue's and the work ledger's files, the goals' files folders,
# and what the stand-in claude was told. Exits 1 when canopy-server did
# something other than what the Bun server did; a step it answers 501 where
# the Bun server answers otherwise is listed and passes.
#
# Each server gets a scan root of its own holding one git repo, app, made
# the same way (names and dates pinned, so both have the same commits). Its
# gates file runs .canopy/work.sh as a branch's setup, which commits by the
# branch's name: a docs file (the review file lands docs on its own), a
# script (which waits for a person) or bad.txt (which the test gate
# refuses). Each server has a coordinator runner of its own, the TypeScript
# startStageRunner on a socket of its own with a fence that holds and a
# token login, as the coordinator's container runs it, and a listener of
# its own for the coordinator's lane. Both run under env -i with a scratch
# HOME, no tmux and no broker, on free ports, under CANOPY_CALLERS=enforce
# (the script's own calls are the loopback caller's), with a PATH of a
# scratch bin folder, /usr/bin and /bin, where the scratch bin's `claude`
# runs src/core/testdata/fake-claude.ts in chat mode, writes what a
# coordinator was given to reach canopy with (its address and token) where
# the script reads it, and logs each run's argv and messages to a file of
# its own. The script checks that `which -a` finds only that claude, and no
# codex or agy, before anything starts. Neither server touches
# ~/.config/canopy or port 7850.
#
# The same steps run on the Bun server first, then on canopy-server: the
# about flag and the workflows a coordinator may name; every route's
# refusals with no coordinator going; the lane's refusals; a goal at the
# repo and the second one's refusal; what the lane lets the coordinator
# read; a plan's refusals and a plan of three cards by the coordinator, a
# fourth by a person, its edit and removal; a hold, a start under it and
# the resume; a docs card that lands on its own, a card after it that
# starts once it landed and waits for a person, a card whose gates fail; a
# follow-up on the waiting card and its landing by hand; a card whose
# workflow is one step, which runs as a branch run; the `canopy
# coordinator` verbs through canopy-rs (the list, one goal's cards, hold,
# resume, start, and a new goal from the top with a repo and a file); a
# card of that goal that lists its file; a stop of the first coordinator.
# Both servers are then stopped with the goal from the top still going and
# started again on the same config dirs, and what each took back is read;
# a goal started then runs a docs card and a card whose workflow has two
# steps, which is a flow on a branch.
# A third start runs both under CANOPY_CALLERS=log, where no coordinator
# starts, and reads each refusal. The scratch HOME holds a
# ~/.claude/manager.md, whose rules every coordinator's first message
# carries.
#
# Run ids are masked in order of their first frame, work items, commits and
# tokens in order of their first appearance in a file, clocks this run made
# are masked, and canopy-server's root, config dir, seeds, ports and fake
# logs are named as the Bun server's.
#
#   bash scripts/rust-coordinator-parity.sh
#
# CANOPY_PARITY_KEEP=1 keeps the scratch dir and leaves everything running.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
bun=$(command -v bun)
server="$here/rust/target/debug/canopy-server"
cli="$here/rust/target/debug/canopy-rs"
(cd "$here/rust" && cargo build -q -p canopy-server -p canopy-cli)
t0=$(($(date +%s) * 1000))
[ -f "$here/dist/web/index.html" ] || (cd "$here" && bun run build >/dev/null)

# The coordinator's runner listens on a Unix socket, whose path macOS caps at
# 104 bytes, so the scratch tree is not put under a long TMPDIR.
# A run's log names its worktree, and the log's redactor takes the value of
# CANOPY_RUN_NAMES (0) and of a run's CANOPY_REPO (app) out of every line,
# so the scratch dir's own name holds neither.
while :; do
  S=$(mktemp -d /tmp/ccp.XXXXXX)
  case "$S" in
    *0* | *app* | *off*) rmdir "$S" ;;
    *) break ;;
  esac
done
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
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
put() { mkdir -p "$(dirname "$1")"; printf '%b' "$2" >"$1"; }
mkdir -p "$S/home/.claude"
printf 'Land nothing on a Friday.\nAsk before a card touches billing.\n' >"$S/home/.claude/manager.md"
cat >"$S/kit.json" <<JSON
{"version":1,"machines":{"here":{"backend":"scratch"}},"targets":[{"agent":"claude","skills":"$S/store/skills","mode":"store"}],"skills":{},"loadouts":{"quick":{"model":"haiku","effort":"low","canopyTools":true}}}
JSON
for side in bun rs; do
  app="$S/$side/root/app"
  mkdir -p "$S/$side/bin" "$S/$side/tok" "$S/$side/fake" "$S/$side/seeds" "$S/config-$side"
  echo '{"self":"scratch"}' >"$S/config-$side/config.json"
  git init -q -b main "$app"
  put "$app/base.txt" 'base\n'
  put "$app/.canopy/gates.json" '{"setup": "sh .canopy/work.sh", "gates": [{"name": "test", "run": "test ! -f bad.txt"}]}\n'
  put "$app/.canopy/review.json" '{"autoLand": ["docs"]}\n'
  put "$app/.canopy/work.sh" 'br=$(git rev-parse --abbrev-ref HEAD)\ncase "$br" in\n  *code*) echo "echo ok" >"code-$(git rev-list --count HEAD).sh" ;;\n  *red*) echo bad >bad.txt ;;\n  *) echo "work" >"doc-$(git rev-list --count HEAD).md" ;;\nesac\ngit add -A\ngit commit -q -m "work"\n'
  git -C "$app" add -A
  git -C "$app" commit -q -m first
  # the stand-in claude: chat mode, a log per run, and a coordinator's
  # address and token written where the script reads them
  cat >"$S/$side/bin/claude" <<SH
#!/bin/sh
if [ -n "\${CANOPY_TOKEN:-}" ] && [ -n "\${CANOPY_RUN:-}" ]; then
  printf '%s\n%s\n' "\$CANOPY_API" "\$CANOPY_TOKEN" >"$S/$side/tok/\$CANOPY_RUN.tmp"
  mv "$S/$side/tok/\$CANOPY_RUN.tmp" "$S/$side/tok/\$CANOPY_RUN"
fi
export FAKE_CLAUDE_MODE=chat
export FAKE_CLAUDE_LOG="$S/$side/fake/\${CANOPY_RUN:-none}.log"
exec "$bun" "$here/src/core/testdata/fake-claude.ts" "\$@"
SH
  chmod +x "$S/$side/bin/claude"
  found=$(env -i PATH="$S/$side/bin:/usr/bin:/bin" sh -c 'which -a claude codex agy 2>/dev/null' || true)
  if [ "$found" != "$S/$side/bin/claude" ]; then
    echo "the scratch PATH finds more than the stand-in claude: $found" >&2
    exit 1
  fi
done
# a file a goal from the top brings
printf 'the notes\n' >"$S/notes.txt"

# the coordinator's runner, as its container runs it: the stage runner on a
# socket, fenced, signed in with a token
cat >"$S/runner.ts" <<TS
import { startStageRunner } from "${here}/src/stage/runner";

const [socket, root] = process.argv.slice(2);
const env: Record<string, string | undefined> = {
  PATH: process.env["PATH"],
  HOME: process.env["HOME"],
  CANOPY_FENCE_PROBE: "http://probe.test/",
  // what a coordinator's run is handed to reach canopy with
  CANOPY_STAGE_PASS_ENV: "CANOPY_API,CANOPY_TOKEN",
};
const { stop } = await startStageRunner({
  socket: socket!,
  root: root!,
  env,
  probe: async () => ({ result: "blocked" }) as const,
  fenceEvery: 60_000,
  writable: async () => false,
  login: async () => ({ how: "token" as const }),
});
const end = async (): Promise<void> => {
  await stop();
  process.exit(0);
};
process.on("SIGTERM", () => void end());
process.on("SIGINT", () => void end());
setInterval(() => {}, 60_000);
TS

free() { "$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);'; }
bp=$(free)
rp=$(free)
bl=$(free)
rl=$(free)
for p in "$bp" "$rp" "$bl" "$rl"; do
  if [ "$p" = 7850 ]; then
    echo "a free port came back as 7850" >&2
    exit 1
  fi
done
port_of() { if [ "$1" = bun ]; then echo "$bp"; else echo "$rp"; fi; }
lane_of() { if [ "$1" = bun ]; then echo "$bl"; else echo "$rl"; fi; }

pin=(GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
  GIT_AUTHOR_DATE=2026-11-01T12:00:00Z GIT_COMMITTER_DATE=2026-11-01T12:00:00Z
  GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1)
side_env() {
  local side=$1
  printf '%s\n' HOME="$S/home" PATH="$S/$side/bin:/usr/bin:/bin" SHELL=/bin/sh LANG=C.UTF-8 TZ="${TZ:-UTC}" \
    "${pin[@]}" CANOPY_LOOPBACK_AUTH=1 CANOPY_PREVIEW_PORTS=0 CANOPY_NO_DESKTOP=1 CANOPY_AGENT_SCAN=0 \
    CANOPY_TAILCHAN_URL=off CANOPY_KIT="$S/kit.json" CANOPY_INCUBATOR_AUTOSTART=0 CANOPY_TMUX=0 CANOPY_RUN_NAMES=0 CANOPY_CALLERS="$callers" \
    CANOPY_CONFIG_DIR="$S/config-$side" CANOPY_COORD_SOCKET="$S/$side.sock" CANOPY_COORD_ROOT="$S/$side/seeds" \
    CANOPY_COORD_PORT="$(lane_of "$side")" CANOPY_COORD_API="http://127.0.0.1:$(lane_of "$side")"
}
envs() {
  local line
  senv=()
  while IFS= read -r line; do senv+=("$line"); done < <(side_env "$1")
}

# the runners outlive a server's restart, as the coordinator's container does
for side in bun rs; do
  env -i HOME="$S/home" PATH="$S/$side/bin:/usr/bin:/bin" "$bun" "$S/runner.ts" "$S/$side.sock" "$S/$side/seeds" \
    >>"$S/$side.runner.log" 2>&1 &
  pids+=($!)
done
for side in bun rs; do
  for _ in $(seq 1 100); do
    [ -S "$S/$side.sock" ] && break
    sleep 0.1
  done
  if [ ! -S "$S/$side.sock" ]; then
    echo "the $side coordinator runner did not come up" >&2
    cat "$S/$side.runner.log" >&2
    exit 1
  fi
done

bun_pid=""
rs_pid=""
streams=()
callers=enforce
# start <round>: both servers on their own config dir and root, each stream
# read into <side>/events.<round>
start() {
  envs bun
  env -i "${senv[@]}" "$bun" "$here/bin/canopy.ts" ui "$S/bun/root" --port "$bp" --no-open >>"$S/bun.log" 2>&1 &
  bun_pid=$!
  pids+=($!)
  envs rs
  env -i "${senv[@]}" "$server" "$S/rs/root" --port "$rp" --web "$here/dist/web" >>"$S/rs.log" 2>&1 &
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
  # the coordinator's runner has said hello and its listener is up
  for port in "$bp" "$rp"; do
    [ "$callers" = enforce ] || break
    up=0
    for _ in $(seq 1 120); do
      if curl -s "http://127.0.0.1:$port/api/about" | grep -q '"coordinator":true'; then
        up=1
        break
      fi
      sleep 0.25
    done
    if [ $up = 0 ]; then
      echo "the server on :$port runs no coordinator; logs in $S" >&2
      tail -5 "$S/bun.log" "$S/rs.log" >&2
      exit 1
    fi
  done
  for side in bun rs; do
    curl -sN "http://127.0.0.1:$(port_of $side)/api/events" >"$S/$side/events.$1" 2>/dev/null &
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
  for _ in $(seq 1 150); do
    if ! kill -0 "$bun_pid" 2>/dev/null && ! kill -0 "$rs_pid" 2>/dev/null; then
      return 0
    fi
    sleep 0.1
  done
  echo "a server did not stop" >&2
  exit 1
}

# drive.py <round> <side> <port> <lane port>: one round's steps on one
# server. Each step's answer goes to <side>/a-<nn>-<step> as its status and
# body; a wait that ran out is noted in <side>/timeouts.
cat >"$S/drive.py" <<'PY'
import json, os, subprocess, sys, time, urllib.request, urllib.error
round_, side, port, lane = sys.argv[1:5]
S, cli, notes = os.environ["PARITY_S"], os.environ["PARITY_CLI"], os.environ["PARITY_S"] + "/notes.txt"
out = f"{S}/{side}"
base, laneb = f"http://127.0.0.1:{port}", f"http://127.0.0.1:{lane}"
count = [{"one": 100, "two": 500, "three": 800}[round_]]

def call(method, url, body=None, raw=None, headers=None):
    data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
    if isinstance(data, str):
        data = data.encode()
    req = urllib.request.Request(url, data=data, method=method)
    if data is not None and not (headers and "Content-Type" in headers):
        req.add_header("Content-Type", "application/json")
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            return r.status, r.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()
    except OSError:
        # nothing listens there
        return 0, "no answer"

def note(name, text):
    count[0] += 1
    with open(f"{out}/a-{count[0]}-{name}", "w") as f:
        f.write(text)

def step(name, method, path, body=None, raw=None, on_lane=False, token=None, headers=None, pick=None):
    h = dict(headers or {})
    if token:
        h["X-Canopy-Token"] = token
    code, text = call(method, (laneb if on_lane else base) + path, body, raw, h)
    shown = text
    if pick is not None:
        try:
            shown = json.dumps(pick(json.loads(text)))
        except Exception:
            pass
    note(name, f"status {code}\n{shown}")
    try:
        return json.loads(text)
    except Exception:
        return None

def get(path):
    return json.loads(call("GET", base + path)[1])

def coord_of(rid):
    return next((r for r in get("/api/runs") if r.get("id") == rid), None)

def cards(rid):
    c = coord_of(rid) or {}
    return {t["id"]: t for t in c.get("tasks") or []}

def wait(why, pred, seconds=60):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if pred():
                return True
        except Exception:
            pass
        time.sleep(0.1)
    with open(f"{out}/timeouts", "a") as f:
        f.write(why + "\n")
    return False

def ended(rid, why):
    wait(why, lambda: (coord_of(rid) or {}).get("status") in ("done", "failed", "stopped"))
    time.sleep(0.6)

def quiet(rid):
    """the coordinator has answered what it was told and nothing is queued"""
    def calm():
        c = coord_of(rid)
        return c is not None and c.get("status") in ("idle", "done", "failed", "stopped") and not c.get("queued")
    wait(f"{rid} is quiet", calm)
    time.sleep(0.6)

def token_of(rid):
    path = f"{out}/tok/{rid}"
    wait(f"the token of {rid}", lambda: os.path.exists(path))
    try:
        return open(path).read().split("\n")[1]
    except Exception:
        return ""

def snap(name, rid):
    """the goal's cards, the landing queue, the work ledger and what is held"""
    c = coord_of(rid) or {}
    note(f"{name}-cards", "status 200\n" + json.dumps({k: c.get(k) for k in ("status", "held", "tasks", "nextCard", "action", "repoId")}))
    step(f"{name}-landing", "GET", "/api/landing")
    step(f"{name}-work", "GET", "/api/work")

def form(fields, boundary="xxPARITYxx"):
    parts = []
    for name, value in fields:
        if isinstance(value, tuple):
            parts.append(f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"; filename="{value[0]}"\r\nContent-Type: application/octet-stream\r\n\r\n{value[1]}\r\n')
        else:
            parts.append(f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n')
    return "".join(parts) + f"--{boundary}--\r\n", {"Content-Type": f"multipart/form-data; boundary={boundary}"}

def canopy(name, *args):
    env = {"HOME": f"{S}/home", "PATH": f"{S}/{side}/bin:/usr/bin:/bin", "TZ": os.environ.get("TZ", "UTC"), "NO_COLOR": "1",
           "LANG": "C.UTF-8", "CANOPY_CONFIG_DIR": f"{S}/cli-{side}", "CANOPY_API": base}
    r = subprocess.run([cli, "coordinator", *args], env=env, capture_output=True, text=True, timeout=120)
    shown = r.stdout
    if "--json" in args:
        # a run's keys stand in the order each server's runner holds them
        try:
            shown = json.dumps(json.loads(shown), indent=1, sort_keys=True) + "\n"
        except Exception:
            pass
    note(name, f"exit {r.returncode}\n{shown}--- stderr\n{r.stderr}")
    return r.stdout

card = lambda title, note_, **more: {"title": title, "repo": "app", "action": "ask", "note": note_, **more}

if round_ == "one":
    step("about", "GET", "/api/about", pick=lambda a: {"coordinator": a.get("coordinator")})
    step("workflows", "GET", "/api/coordinator/workflows")
    # with no coordinator going
    step("plan-no-run", "POST", "/api/coordinator/plan", {"tasks": []})
    step("plan-unknown", "POST", "/api/coordinator/plan", {"run": "nope", "tasks": []})
    step("plan-malformed", "POST", "/api/coordinator/plan", raw="not json")
    step("plan-a-list", "POST", "/api/coordinator/plan", raw="[]")
    step("plan-no-body", "POST", "/api/coordinator/plan")
    step("plan-too-big", "POST", "/api/coordinator/plan", raw='{"x":"' + "y" * (300 * 1024) + '"}')
    step("tasks-unknown", "POST", "/api/coordinator/tasks", {"run": "nope", "id": "t1"})
    step("start-unknown", "POST", "/api/coordinator/start", {"run": "nope"})
    step("hold-unknown", "POST", "/api/coordinator/hold", {"run": "nope", "held": True})
    step("followup-unknown", "POST", "/api/coordinator/followup", {"run": "nope", "id": "t1", "text": "x"})
    step("goal-empty", "POST", "/api/repos/run?id=app", {"action": "coordinate", "note": "  "})
    step("goal-branch", "POST", "/api/repos/run?id=app", {"action": "coordinate", "note": "x", "branch": True})
    step("goal-tools", "POST", "/api/repos/run?id=app", {"action": "coordinate", "note": "x", "canopyTools": True})
    step("goal-times", "POST", "/api/repos/run?id=app", {"action": "coordinate", "note": "x", "branch": True, "times": 2})
    step("goal-no-repo", "POST", "/api/repos/run?id=nope", {"action": "coordinate", "note": "x"})
    step("new-json", "POST", "/api/coordinator/new", {"goal": "x"})
    body, h = form([("model", "opus")])
    step("new-no-goal", "POST", "/api/coordinator/new", raw=body, headers=h)
    body, h = form([("goal", "x"), ("repos[]", "nope")])
    step("new-no-such-repo", "POST", "/api/coordinator/new", raw=body, headers=h)
    body, h = form([("goal", "x"), ("model", "gpt-9")])
    step("new-bad-model", "POST", "/api/coordinator/new", raw=body, headers=h)
    body, h = form([("goal", "x"), ("effort", "extreme")])
    step("new-bad-effort", "POST", "/api/coordinator/new", raw=body, headers=h)
    body, h = form([("goal", "x")])
    step("new-cut-short", "POST", "/api/coordinator/new", raw=body[:-12], headers=h)
    # the lane lets nobody but a coordinator in
    step("lane-no-token", "GET", "/api/about", on_lane=True)
    step("lane-bad-token", "GET", "/api/about", on_lane=True, token="nope")
    step("lane-nothing-there", "GET", "/nope", on_lane=True)

    # a goal at the repo
    goal = step("goal", "POST", "/api/repos/run?id=app", {"action": "coordinate", "note": "Ship the docs and the code"}) or {}
    g = goal.get("id", "")
    with open(f"{out}/goal", "w") as f:
        f.write(g)
    quiet(g)
    tok = token_of(g)
    step("goal-twice", "POST", "/api/repos/run?id=app", {"action": "coordinate", "note": "again"})
    # what the lane lets a coordinator do
    step("lane-about", "GET", "/api/about", on_lane=True, token=tok, pick=lambda a: {"coordinator": a.get("coordinator")})
    step("lane-tree", "GET", "/api/tree", on_lane=True, token=tok, pick=lambda t: [r.get("id") for r in t.get("repos", [])])
    step("lane-runs", "GET", "/api/runs", on_lane=True, token=tok, pick=lambda rs: [[r.get("id"), r.get("action")] for r in rs])
    step("lane-landing", "GET", "/api/landing", on_lane=True, token=tok)
    step("lane-workflows", "GET", "/api/coordinator/workflows", on_lane=True, token=tok)
    step("lane-loadouts", "GET", "/api/loadouts", on_lane=True, token=tok)
    step("lane-health", "GET", "/api/health", on_lane=True, token=tok)
    step("lane-start", "POST", "/api/coordinator/start", {}, on_lane=True, token=tok)
    step("lane-tasks", "POST", "/api/coordinator/tasks", {"id": "t1", "title": "x"}, on_lane=True, token=tok)
    step("lane-hold", "POST", "/api/coordinator/hold", {"held": True}, on_lane=True, token=tok)
    step("lane-run", "POST", "/api/repos/run?id=app", {"action": "ask", "note": "x"}, on_lane=True, token=tok)
    # the origin gate: the coordinator's own address on its listener, a
    # neighbour of it, and each on the main listener
    own, near = {"Origin": f"http://127.0.0.1:{lane}"}, {"Origin": f"http://127.0.0.9:{lane}"}
    flag = lambda a: {"coordinator": a.get("coordinator")}
    step("lane-own-origin", "GET", "/api/about", on_lane=True, token=tok, headers=own, pick=flag)
    step("lane-near-origin", "GET", "/api/about", on_lane=True, token=tok, headers=near, pick=flag)
    step("lane-far-origin", "GET", "/api/about", on_lane=True, token=tok, headers={"Origin": "http://evil.test"}, pick=flag)
    step("lane-far-origin-plan", "POST", "/api/coordinator/plan", {"tasks": []}, on_lane=True, token=tok, headers={"Origin": "http://evil.test"})
    step("main-own-origin", "POST", "/api/coordinator/plan", {"run": "nope", "tasks": []}, headers=own)
    step("main-near-origin", "POST", "/api/coordinator/plan", {"run": "nope", "tasks": []}, headers=near)
    step("main-health-as-coordinator", "GET", "/api/health", token=tok)
    # a plan's refusals, as the coordinator
    plan = lambda name, tasks, **kw: step(name, "POST", "/api/coordinator/plan", {"tasks": tasks}, on_lane=True, token=tok, **kw)
    plan("plan-empty", [])
    plan("plan-not-a-list", {"title": "x"})
    plan("plan-nine", [card(f"c{i}", "n") for i in range(9)])
    plan("plan-no-title", [{"repo": "app", "action": "ask", "note": "n"}])
    plan("plan-no-such-repo", [{"title": "x", "repo": "nope", "action": "ask", "note": "n"}])
    plan("plan-bad-action", [{"title": "x", "repo": "app", "action": "fix", "note": "n"}])
    plan("plan-no-such-loadout", [card("x", "n", equip={"loadout": "nope"})])
    plan("plan-equip-fields", [card("x", "n", equip={"loadout": "none", "model": "opus"})])
    plan("plan-after-unknown", [card("x", "n", after=["t9"])])
    plan("plan-after-loop", [card("x", "n", after=["t2"]), card("y", "n", after=["t1"])])
    plan("plan-bad-times", [card("x", "n", times=4)])
    plan("plan-no-such-workflow", [card("x", "n", workflow="nope")])
    plan("plan-files-at-a-repo", [card("x", "n", files=["a.txt"])])
    step("plan-for-another", "POST", "/api/coordinator/plan", {"run": "nope", "tasks": [card("x", "n")]}, on_lane=True, token=tok)
    # the plan: docs, code once the docs landed, and a branch the gates refuse
    plan("plan", [card("Docs", "write the docs"), card("Code", "write the code", after=["t1"]), card("Red", "go red")])
    quiet(g)
    # a person adds a card, changes it and takes it away
    step("plan-by-hand", "POST", "/api/coordinator/plan", {"run": g, "tasks": [card("Extra", "one more", equip={"loadout": "none"})]})
    step("edit", "POST", "/api/coordinator/tasks", {"run": g, "id": "t4", "title": "Renamed", "note": "another"})
    step("edit-bad-field", "POST", "/api/coordinator/tasks", {"run": g, "id": "t4", "repo": "nope"})
    step("edit-no-such-card", "POST", "/api/coordinator/tasks", {"run": g, "id": "t9", "title": "x"})
    step("edit-no-id", "POST", "/api/coordinator/tasks", {"run": g})
    step("edit-after", "POST", "/api/coordinator/tasks", {"run": g, "id": "t4", "after": ["t3"]})
    snap("planned", g)
    step("remove", "POST", "/api/coordinator/tasks", {"run": g, "id": "t4", "remove": True})
    step("remove-again", "POST", "/api/coordinator/tasks", {"run": g, "id": "t4", "remove": True})
    quiet(g)
    # a hold, a start under it, the resume
    step("hold-bad", "POST", "/api/coordinator/hold", {"run": g, "held": "yes"})
    step("hold", "POST", "/api/coordinator/hold", {"run": g, "held": True})
    step("hold-again", "POST", "/api/coordinator/hold", {"run": g, "held": True})
    step("start-bad-ids", "POST", "/api/coordinator/start", {"run": g, "ids": "t1"})
    step("start-no-such-card", "POST", "/api/coordinator/start", {"run": g, "ids": ["t9"]})
    step("start-held", "POST", "/api/coordinator/start", {"run": g, "ids": ["t1"]})
    time.sleep(1)
    snap("held", g)
    step("capacity-held", "GET", "/api/capacity", pick=lambda c: c.get("held"))
    step("resume", "POST", "/api/coordinator/hold", {"run": g, "held": False})
    # the card can read landed a moment before the landing queue lets its
    # branch go, so the queue is waited on too
    wait("t1 landed", lambda: cards(g)["t1"]["state"] == "done" and cards(g)["t1"].get("outcome") == "landed"
         and not get("/api/landing").get("runs"))
    quiet(g)
    snap("docs-landed", g)
    step("start-started", "POST", "/api/coordinator/start", {"run": g, "ids": ["t1"]})
    # the rest: the code card's wait is over, the red card's gates fail
    step("start-rest", "POST", "/api/coordinator/start", {"run": g})
    step("start-none-left", "POST", "/api/coordinator/start", {"run": g})
    wait("t2 and t3 settled", lambda: all(cards(g)[t]["state"] in ("done", "failed") for t in ("t2", "t3")), 90)
    quiet(g)
    snap("settled", g)
    # a follow-up on the card that waits for a person, then its landing
    step("followup-no-text", "POST", "/api/coordinator/followup", {"run": g, "id": "t2"})
    step("followup-no-such-card", "POST", "/api/coordinator/followup", {"run": g, "id": "t9", "text": "x"})
    step("followup-landed", "POST", "/api/coordinator/followup", {"run": g, "id": "t1", "text": "more docs"})
    step("followup", "POST", "/api/coordinator/followup", {"run": g, "id": "t2", "text": "add a test too"})
    time.sleep(1)
    wait("t2 settled again", lambda: cards(g)["t2"]["state"] in ("done", "failed"), 90)
    quiet(g)
    snap("followed", g)
    branch = cards(g).get("t2", {}).get("branch", "")
    step("land", "POST", "/api/landing/land", {"run": branch})
    wait("t2 landed", lambda: cards(g)["t2"].get("outcome") == "landed", 60)
    quiet(g)
    snap("landed", g)
    # a card that runs a workflow
    step("plan-flow", "POST", "/api/coordinator/plan", {"run": g, "tasks": [card("Flow", "commit what is there", workflow="commit")]})
    step("start-flow", "POST", "/api/coordinator/start", {"run": g, "ids": ["t5"]})
    wait("the workflow card settled", lambda: cards(g)["t5"]["state"] in ("done", "failed"), 90)
    quiet(g)
    snap("flowed", g)
    step("flows", "GET", "/api/flows")
    # the CLI, through canopy-rs
    canopy("cli-list")
    canopy("cli-list-json", "--json")
    canopy("cli-cards", g)
    canopy("cli-no-such", "nope")
    canopy("cli-hold", "hold", g)
    canopy("cli-list-held")
    canopy("cli-resume", "resume", g)
    canopy("cli-start-none", "start", g)
    canopy("cli-start-no-such", "start", g, "t9")
    canopy("cli-new-no-goal", "new")
    canopy("cli-new-no-such-repo", "new", "x", "--repo", "nope")
    canopy("cli-new", "new", "Tidy", "the", "notes", "--repo", "app", "--file", notes)
    tops = [r for r in get("/api/runs") if r.get("action") == "coordinate" and r.get("id") != g]
    top = tops[0]["id"] if tops else ""
    with open(f"{out}/top", "w") as f:
        f.write(top)
    quiet(top)
    ttok = token_of(top)
    # a card of the goal from the top that lists the goal's file
    step("top-plan-no-such-file", "POST", "/api/coordinator/plan", {"tasks": [card("x", "n", files=["nope.txt"])]}, on_lane=True, token=ttok)
    step("top-plan", "POST", "/api/coordinator/plan", {"tasks": [card("Notes", "read the notes", files=["notes.txt"], equip={"loadout": "quick"})]}, on_lane=True, token=ttok)
    canopy("cli-top-cards", top)
    canopy("cli-start", "start", top, "t1")
    wait("the top goal's card landed", lambda: cards(top)["t1"].get("outcome") == "landed", 60)
    quiet(top)
    snap("top-landed", top)
    canopy("cli-top-cards-after", top)
    child_id = cards(top)["t1"]["run"]
    with open(f"{S}/config-{side}/runs/{child_id}/run.json") as file:
        child = json.load(file)
    assert child.get("equip", {}).get("loadout") == "quick", child
    # A kept-tree card reuses its tree on follow-up. A project card creates a queued sprout.
    step("top-tree-plan", "POST", "/api/coordinator/plan", {"run": top, "tasks": [card("Tree", "read the notes", tree="feat/notes", files=["notes.txt"])]})
    step("top-tree-start", "POST", "/api/coordinator/start", {"run": top, "ids": ["t2"]})
    wait("tree card finished", lambda: cards(top)["t2"].get("outcome") == "done in tree feat/notes")
    tree_repo = cards(top)["t2"]["treeRepo"]
    step("top-tree-followup", "POST", "/api/coordinator/followup", {"run": top, "id": "t2", "text": "check the notes again"})
    wait("follow-up finished in the same tree", lambda: cards(top)["t2"].get("outcome") == "done in tree feat/notes" and cards(top)["t2"].get("treeRepo") == tree_repo)
    project = {"title": "Workshop", "action": "project", "note": "build a workshop", "files": ["notes.txt"]}
    step("top-project-plan", "POST", "/api/coordinator/plan", {"run": top, "tasks": [project]})
    step("top-project-start", "POST", "/api/coordinator/start", {"run": top, "ids": ["t3"]})
    wait("queued project", lambda: cards(top)["t3"].get("outcome") == "in the incubator: queued")
    sprout = cards(top)["t3"]["sprout"]
    step("top-project-stop", "POST", "/api/incubator/stop?id=" + sprout, {})
    wait("stopped project settled its card", lambda: cards(top)["t3"].get("outcome") == "the project was stopped")
    quiet(top)
    snap("top-project-stopped", top)
    # the first coordinator stopped with a card still proposed
    step("plan-last", "POST", "/api/coordinator/plan", {"run": g, "tasks": [card("Later", "never starts")]})
    quiet(g)
    step("stop", "POST", "/api/runs/stop", {"id": g})
    ended(g, "the first coordinator ended")
    snap("stopped", g)
    step("plan-after-stop", "POST", "/api/coordinator/plan", {"run": g, "tasks": [card("x", "n")]})
    step("start-after-stop", "POST", "/api/coordinator/start", {"run": g})
    step("hold-after-stop", "POST", "/api/coordinator/hold", {"run": g, "held": True})
    step("goal-again", "POST", "/api/repos/run?id=app", {"action": "coordinate", "note": "A second goal here"})
    again = [r for r in get("/api/runs") if r.get("action") == "coordinate" and r.get("id") not in (g, top)]
    if again:
        quiet(again[0]["id"])
        step("stop-again", "POST", "/api/runs/stop", {"id": again[0]["id"]})
        ended(again[0]["id"], "the second goal at the repo ended")
    step("runs-at-stop", "GET", "/api/runs")
elif round_ == "two":
    g, top = open(f"{out}/goal").read(), open(f"{out}/top").read()
    step("about", "GET", "/api/about", pick=lambda a: {"coordinator": a.get("coordinator")})
    step("runs-back", "GET", "/api/runs")
    snap("back", top)
    step("landing-back", "GET", "/api/landing")
    canopy("cli-list-back")
    canopy("cli-cards-back", top)
    canopy("cli-first-back", g)
    step("plan-back", "POST", "/api/coordinator/plan", {"run": top, "tasks": [card("x", "n")]})
    step("start-back", "POST", "/api/coordinator/start", {"run": top})
    step("followup-back", "POST", "/api/coordinator/followup", {"run": top, "id": "t1", "text": "x"})
    # a goal after the restart starts as any other
    fresh = step("goal-after", "POST", "/api/repos/run?id=app", {"action": "coordinate", "note": "After the restart"}) or {}
    f = fresh.get("id", "")
    quiet(f)
    step("plan-after", "POST", "/api/coordinator/plan", {"tasks": [card("Docs again", "write more docs")]}, on_lane=True, token=token_of(f))
    step("start-after", "POST", "/api/coordinator/start", {"run": f})
    wait("the card after the restart landed", lambda: cards(f)["t1"].get("outcome") == "landed", 60)
    quiet(f)
    snap("after", f)
    # a card whose workflow has two steps runs as a flow on a branch
    step("plan-flow", "POST", "/api/coordinator/plan", {"run": f, "tasks": [card("Converge", "check and fix", workflow="spec-converge")]})
    step("start-flow", "POST", "/api/coordinator/start", {"run": f, "ids": ["t2"]})
    wait("the flow card settled", lambda: cards(f)["t2"]["state"] in ("done", "failed"), 120)
    quiet(f)
    snap("flow-settled", f)
    step("flows", "GET", "/api/flows")
    step("stop-after", "POST", "/api/runs/stop", {"id": f})
    ended(f, "the goal after the restart ended")
    step("runs-end", "GET", "/api/runs")
else:
    # under CANOPY_CALLERS=log no coordinator starts, whatever its runner says
    top = open(f"{out}/top").read()
    step("about", "GET", "/api/about", pick=lambda a: {"coordinator": a.get("coordinator")})
    step("goal", "POST", "/api/repos/run?id=app", {"action": "coordinate", "note": "Not under log"})
    body, h = form([("goal", "x"), ("repos[]", "app")])
    step("new", "POST", "/api/coordinator/new", raw=body, headers=h)
    step("new-not-a-form", "POST", "/api/coordinator/new", raw="not a form", headers={"Content-Type": "multipart/form-data; boundary=x"})
    step("plan", "POST", "/api/coordinator/plan", {"run": top, "tasks": [card("x", "n")]})
    step("workflows", "GET", "/api/coordinator/workflows")
    step("runs", "GET", "/api/runs")
    step("lane-about", "GET", "/api/about", on_lane=True)
PY

run_round() {
  for side in bun rs; do
    PARITY_S="$S" PARITY_CLI="$cli" python3 "$S/drive.py" "$1" "$side" "$(port_of $side)" "$(lane_of $side)"
  done
}

start one
run_round one
sleep 1
halt
for side in bun rs; do
  mkdir -p "$S/$side/at-stop"
  cp -R "$S/config-$side/landing" "$S/$side/at-stop/landing" 2>/dev/null || true
  (cd "$S/$side/seeds" && find . | LC_ALL=C sort) >"$S/$side/at-stop/seeds"
done
start two
run_round two
sleep 1
halt
callers=log
start three
run_round three
sleep 1

# the ids each side made, in the order its event stream first named them:
# the runs by their first frame, then every other id of eight hex digits a
# frame holds as a whole string (a branch record's, a notice's) and every
# work item
cat >"$S/ids.py" <<'PY'
import json, re, sys
out = sys.argv[1]
runs, ids, works = [], [], []
HEX = re.compile(r"^[0-9a-f]{8}$")
WORK = re.compile(r"\bw-[a-z2-7]{8}\b")
def walk(v):
    if isinstance(v, dict):
        for k in sorted(v):
            walk(k)
            walk(v[k])
    elif isinstance(v, list):
        for x in v:
            walk(x)
    elif isinstance(v, str):
        if HEX.match(v) and v not in ids:
            ids.append(v)
        for w in WORK.findall(v):
            if w not in works:
                works.append(w)
for line in sys.stdin:
    try:
        f = json.loads(line)
    except Exception:
        continue
    if f.get("type") == "run" and f["run"]["id"] not in runs:
        runs.append(f["run"]["id"])
    walk(f)
for name, got in (("runs", runs), ("ids", [i for i in ids if i not in runs]), ("works", works)):
    with open(f"{out}/{name}", "w") as fh:
        fh.write("".join(i + "\n" for i in got))
PY
for side in bun rs; do
  cat "$S/$side"/events.one "$S/$side"/events.two "$S/$side"/events.three | grep '^data: {' | sed 's/^data: //' | python3 "$S/ids.py" "$S/$side"
done

# mask.py <side> <file>: run ids, the other ids and work items by their
# order on the stream, commits by theirs in the file, clocks this run made,
# and the paths and ports of canopy-server's side named as the Bun server's;
# an answer's JSON body pretty-printed with its keys sorted
cat >"$S/mask.py" <<'PY'
import json, re, sys
t0 = int(sys.argv[1]); side = sys.argv[2]; S = sys.argv[3]; path = sys.argv[4]
ports = dict(zip(("main", "lane"), sys.argv[5:7]))
def lines(f):
    try:
        return [l.strip() for l in open(f) if l.strip()]
    except FileNotFoundError:
        return []
text = open(path, encoding="utf-8", errors="replace").read()
if text.startswith("status "):
    head, _, body = text.partition("\n")
    try:
        text = head + "\n" + json.dumps(json.loads(body), indent=1, sort_keys=True, ensure_ascii=False) + "\n"
    except Exception:
        pass
text = text.replace("/config-rs", "/config-bun").replace("/cli-rs", "/cli-bun").replace(f"{S}/rs/", f"{S}/bun/").replace(f"{S}/rs.", f"{S}/bun.")
for name, port in ports.items():
    text = text.replace(f":{port}", f":<{name}>")
def ordered(pattern, label, text):
    seen = {}
    def rep(m):
        return seen.setdefault(m.group(0), f"<{label}{len(seen) + 1}>")
    return re.sub(pattern, rep, text)
text = ordered(r"\b[0-9a-f]{40}\b", "sha", text)
text = ordered(r"sp_[0-9a-f]{12}", "sprout", text)
# a run's log has every 0 taken out (the module header says why), an id's too
ZERO = "<redacted:CANOPY_RUN_NAMES>"
for label in ("run", "id", "work"):
    for n, i in enumerate(lines(f"{S}/{side}/{label}s"), 1):
        text = text.replace(i, f"<{label}{n}>").replace(i.replace("0", ZERO), f"<{label}{n}>")
# a repo's folder of worktrees is named for a hash of the repo's path
text = re.sub(r"((?:\bapp)|<redacted:CANOPY_REPO>)-(?:[0-9a-f]|" + re.escape(ZERO) + r"){8}", r"\1-<hash>", text)
def clock(m):
    return "<ms>" if t0 - 10_000 <= float(m.group(0)) <= t0 + 7_200_000 else m.group(0)
text = re.sub(r"(?<![0-9.])[0-9]{13}(?:\.[0-9]+)?(?![0-9])", clock, text)
text = re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z", "<iso>", text)
# the milliseconds a flow's steps worked follow the machine's load
text = re.sub(r'("workMs": ?)[0-9.]+', r"\1<n>", text)
sys.stdout.write(text)
PY
mask() { python3 "$S/mask.py" "$t0" "$1" "$S" "$2" "$(port_of "$1")" "$(lane_of "$1")"; }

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
for f in $(ls "$S/bun" | grep '^a-'); do
  if [ ! -f "$S/rs/$f" ]; then
    differ+=("$f (canopy-server never got to it)")
    continue
  fi
  if [ "$(head -1 "$S/rs/$f")" = "status 501" ] && [ "$(head -1 "$S/bun/$f")" != "status 501" ]; then
    unported+=("$f")
    continue
  fi
  for side in bun rs; do
    mask $side "$S/$side/$f" >"$S/$side.$f"
  done
  compare "$f"
done

# the run frames each stream heard, run by run, since two runs' frames
# interleave as their processes go
for side in bun rs; do
  cat "$S/$side"/events.one "$S/$side"/events.two "$S/$side"/events.three \
    | grep -E '^data: \{"type":"run(-gone)?"' | sed 's/^data: //' >"$S/$side/run.raw" || true
  python3 - "$S/$side/run.raw" >"$S/$side/run.json" <<'PY'
import json, sys
frames = [json.loads(line) for line in open(sys.argv[1])]
order = []
for f in frames:
    rid = f.get("run", {}).get("id") or f.get("id")
    if rid not in order:
        order.append(rid)
for rid in order:
    for f in frames:
        if (f.get("run", {}).get("id") or f.get("id")) == rid:
            print(json.dumps(f, sort_keys=True))
PY
  mask $side "$S/$side/run.json" >"$S/$side.frames-run"
done
compare frames-run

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
  n=0
  : >"$S/$side.fake.raw"
  while read -r id; do
    n=$((n + 1))
    echo "== run $n" >>"$S/$side.fake.raw"
    cat "$S/$side/fake/$id.log" >>"$S/$side.fake.raw" 2>/dev/null || echo "(never started)" >>"$S/$side.fake.raw"
  done <"$S/$side/runs"
  mask $side "$S/$side.fake.raw" >"$S/$side.fake"
done
compare fake

# the files each server kept: the landing queue's and the work ledger's as
# they stood at the stop and at the end, and the seeds with the goals' files
tree_of() {
  local dir=$1 f
  [ -d "$dir" ] || { echo "(no $dir)"; return 0; }
  for f in $(cd "$dir" && find . -type f | LC_ALL=C sort); do
    echo "== $f"
    case "$f" in
      *.json) python3 -c 'import json, sys; print(json.dumps(json.loads(open(sys.argv[1]).read()), indent=1, sort_keys=True))' "$dir/$f" 2>/dev/null || cat "$dir/$f" ;;
      *) cat "$dir/$f" ;;
    esac
  done
}
for side in bun rs; do
  tree_of "$S/$side/at-stop/landing" >"$S/$side.landing-at-stop.raw"
  tree_of "$S/config-$side/landing" >"$S/$side.landing-end.raw"
  tree_of "$S/config-$side/work" >"$S/$side.work-end.raw"
  cp "$S/$side/at-stop/seeds" "$S/$side.seeds-at-stop.raw"
  (cd "$S/$side/seeds" && find . | LC_ALL=C sort) >"$S/$side.seeds-end.raw"
  tree_of "$S/$side/seeds/goal-files" >"$S/$side.goal-files.raw"
  for what in landing-at-stop landing-end work-end seeds-at-stop seeds-end goal-files; do
    mask $side "$S/$side.$what.raw" >"$S/$side.$what"
  done
  # the records in the order of their masked names
  for what in landing-at-stop landing-end work-end goal-files; do
    python3 - "$S/$side.$what" <<'PY'
import sys
path = sys.argv[1]
text = open(path).read()
if text.startswith("== "):
    parts = text.split("== ")[1:]
    open(path, "w").write("".join("== " + p for p in sorted(parts)))
PY
  done
  for what in seeds-at-stop seeds-end; do
    LC_ALL=C sort -o "$S/$side.$what" "$S/$side.$what"
  done
done
for what in landing-at-stop landing-end work-end seeds-at-stop seeds-end goal-files; do
  compare "$what"
done

for side in bun rs; do
  if [ -s "$S/$side/timeouts" ]; then
    echo "$side timed out:" >&2
    cat "$S/$side/timeouts" >&2
    differ+=("$side timed out")
  fi
done
echo "coordinator steps same: $same of $steps"
echo "not ported (501): ${#unported[@]} (${unported[*]:-})"
if [ ${#differ[@]} -gt 0 ]; then
  echo "DIFFERS: ${differ[*]}" >&2
  exit 1
fi
[ "${CANOPY_PARITY_KEEP:-}" = 1 ] && echo "bun on :$bp, canopy-server on :$rp"
exit 0
