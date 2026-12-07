#!/usr/bin/env bash
# Drives runs through a scratch Bun server and a scratch canopy-server side
# by side and diffs what each did: every answer, the run frames each event
# stream heard, the run log each wrote (run.json, the wire, index.json) and
# what each stand-in harness was told (its argv and every line on its
# stdin), and each step's Content-Type apart from its answer. Exits 1 when
# canopy-server did something other than what the Bun server did; a step it
# answers 501 is listed and passes.
#
# Each server gets a copy of one seeded config dir, a copy of one scan root
# (three git repos, copied whole so both hold the same commits: app on
# claude, and cx and ag, which the config routes to codex and Antigravity)
# and a PATH of a scratch bin folder, /usr/local/bin, /usr/bin and /bin.
# The scratch bin's `claude` runs
# src/core/testdata/fake-claude.ts under bun, in the FAKE_CLAUDE_MODE the
# file `mode` names at the moment it starts; its `codex` and `agy` run
# fake-codex-app-server.ts and fake-agy-acp.ts on the scenario the files
# `codex-mode` and `agy-mode` name, and exit 1 outside a run (CANOPY_RUN
# unset), so a capacity read finds nothing. Each logs to the server's own
# FAKE_CLAUDE_LOG, FAKE_CODEX_LOG or FAKE_AGY_LOG. The script checks that
# `which -a` finds only those three before either server starts. Both run
# under env -i with a scratch HOME and CODEX_HOME, no tmux and no broker, on
# free ports; neither touches ~/.config/canopy, ~/.codex or port 7850. The
# stand-in claude refuses the namer's call (its --no-session-persistence),
# so no run takes a model's name.
#
# The same steps run on the Bun server first, then on canopy-server: a job
# whose permission prompt is answered (and answered again, and one it never
# asked), a chat with a second message, an interrupt of a chat's reply, a
# stop while a prompt waits, a chat named by hand before and after its first
# message, a CLI that dies, the plan's usage limit, a plan approved, a side
# question beside a chat with another model picked for it, the refusals of
# every route, a dismiss, the lists live and kept, an export, and
# canopy-rs's `runs` verbs (ls, the kept list, show, export, name, say,
# stop). Then on codex: a job whose command
# asks and is allowed (a file change, a warning and tokens beside it), a
# command denied and a question answered, a chat with a second message, a
# side question on a fork of a chat with another model for its next turn,
# an interrupt of a chat's reply, an interrupt with a message behind it, a
# stop mid-turn and one while a prompt waits, a server that dies, a refused
# thread, the plan's usage limit and a newer codex; and on Antigravity: a
# job with a tool call, a plan and a permission allowed, a deny whose reason
# goes on as the next message, a chat with a second message (its side
# question refused), an interrupt refused, a stop mid-turn and one while a
# prompt waits, and a signed-out agy. Each of those runs is let settle (its
# transcript kept) before the next starts. Last, canopy-rs's `canopy run`
# starts a branch run on each server: its answer, its record and work item,
# its end, its dismissal, and each copy's branches and worktrees after it.
#
# The rest of a run's start is driven too. Both servers read one kit.json
# (CANOPY_KIT) whose machine is this backend, with a server and two
# loadouts, over a repo skill and two user skills. On claude: the loadouts
# as the page reads them and as a start would take one, a chat with a
# loadout (its model and effort on argv, one settings file of its own, gone
# at its end), a loadout with a server and canopy's tools (both in the run's
# mcp.json), a chat that holds canopy's tools with no loadout and a job that
# calls one, an allow that remembers a rule, the same again for a prompt a
# subagent asks, the next job's same prompt answered by that rule, and both
# rules forgotten. The rule answers a prompt asked alone: beside a second
# prompt in the same breath, whether the allow or that prompt comes first
# follows how long the rule's check of the folder took, on either server.
# On codex and Antigravity: a
# chat that holds canopy's tools, the server on argv or in the session's
# setup. Last, forks of ended runs, each a branch run of its own: of a
# dismissed job read from its kept record at one of its steps, of a chat
# from its end with a note, of a chat onto codex by profile, of a codex
# job, and the route's refusals. The stand-ins give no session id canopy
# could resume (sess-1, thr-1), so every fork here starts from a brief of
# the steps; a cut transcript and a whole session are the Rust tests' own.
# A run's files under run-tools are read as written, less the token and the
# server's port. The canopy server they name is masked: the Bun server
# writes bun on bin/canopy-mcp.ts, canopy-server canopy-rs mcp.
#
# Run ids, which each side mints, are masked in order of their start, and
# so are a branch's id, its work item's and a remembered rule's; clocks this
# run made are
# masked; canopy-server's config dir, scan root, repo keys and fake logs
# are named as the Bun server's. The wire's tick lines, which mark a quiet
# of 250 ms and so follow the machine's load, are left out of its diff; so
# is an Antigravity turn's durationMs (canopy's own clock from prompt to
# answer) and that of a claude result that came after its turn's early one
# (the subagent runs, timed the same way), and the stand-in codex's
# thread/started is put before canopy's first turn/start, which follows how
# the pipe cut the two lines. Each copy's refs and worktrees, which git
# lists by names that hold minted ids, are sorted once those are masked.
#
#   bash scripts/rust-run-parity.sh
#
# CANOPY_PARITY_KEEP=1 keeps the scratch dir and leaves the servers running.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
bun=$(command -v bun)
server="$here/rust/target/debug/canopy-server"
rs_cli="$here/rust/target/debug/canopy-rs"
(cd "$here/rust" && cargo build -q -p canopy-server -p canopy-cli)
t0=$(($(date +%s) * 1000))
[ -f "$here/dist/web/index.html" ] || (cd "$here" && bun run build >/dev/null)

S=$(mktemp -d "${TMPDIR:-/tmp}/canopy-run-parity.XXXXXX")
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

mkdir -p "$S/root" "$S/home" "$S/seed" "$S/bin" "$S/bun" "$S/rs" "$S/codex" "$S/agy"
# app runs on claude; cx and ag are routed to codex and Antigravity
for r in app cx ag; do
  git init -q -b main "$S/root/$r"
done
# a skill of the repo's own and two of the user's, for a loadout to keep or
# turn off
mkdir -p "$S/root/app/.claude/skills/repo-skill" "$S/home/.claude/skills/zeta" "$S/home/.claude/skills/alpha"
printf -- '---\nname: repo-skill\ndescription: the repo'"'"'s own\n---\n\nDo the repo'"'"'s thing.\n' >"$S/root/app/.claude/skills/repo-skill/SKILL.md"
printf -- '---\nname: zeta\ndescription: the last one\n---\n' >"$S/home/.claude/skills/zeta/SKILL.md"
printf -- '---\nname: alpha\ndescription: the first one\n---\n' >"$S/home/.claude/skills/alpha/SKILL.md"
for r in app cx ag; do
  git -C "$S/root/$r" add -A
  git -C "$S/root/$r" -c user.name=t -c user.email=t@t commit -q --allow-empty -m first
done
# one kit for both servers: this backend is its one machine
cat >"$S/kit.json" <<JSON
{"version": 1,
 "machines": {"here": {"backend": "scratch"}},
 "targets": [{"agent": "claude", "skills": "$S/store/skills", "mode": "store"}],
 "skills": {},
 "mcp": {"probe": {"command": "true", "args": [], "machines": ["here"]}},
 "loadouts": {"docs": {"model": "haiku", "effort": "low", "skills": ["repo-skill"]},
              "helper": {"skills": ["repo-skill"], "mcp": ["probe"], "canopyTools": true}}}
JSON
cp -a "$S/root" "$S/root-rs"
key_of() { python3 -c 'import hashlib, os, sys; p = sys.argv[1]; print((os.path.basename(p) or "repo") + "-" + hashlib.sha1(p.encode()).hexdigest()[:8])' "$1"; }
# each repo key's hash on canopy-server's copy and on the Bun server's, for
# the masks
KEYS=$(for r in app cx ag; do printf '%s:%s ' "$(key_of "$S/root-rs/$r" | sed 's/.*-//')" "$(key_of "$S/root/$r" | sed 's/.*-//')"; done)
export KEYS
# the routes name each copy's folder, so both servers read one config
printf '{"self": "scratch", "profiles": {"cxp": {"harness": "codex", "model": "default", "effort": "default", "yolo": false, "extra": ""}}, "agents": {"%s": {"harness": "codex", "yolo": false}, "%s": {"harness": "codex", "yolo": false}, "%s": {"harness": "antigravity", "yolo": false}, "%s": {"harness": "antigravity", "yolo": false}}}\n' \
  "$S/root/cx" "$S/root-rs/cx" "$S/root/ag" "$S/root-rs/ag" >"$S/seed/config.json"
cp -r "$S/seed" "$S/config-bun"
cp -r "$S/seed" "$S/config-rs"
echo job >"$S/mode"
cat >"$S/bin/claude" <<SH
#!/bin/sh
for a in "\$@"; do [ "\$a" = --no-session-persistence ] && exit 1; done
# the servers its init says started, where a step names them
[ -f "$S/mcp" ] && export FAKE_CLAUDE_MCP="\$(cat "$S/mcp")"
FAKE_CLAUDE_MODE=\$(cat "$S/mode") exec "$bun" "$here/src/core/testdata/fake-claude.ts" "\$@"
SH
chmod +x "$S/bin/claude"
# the stand-in codex and agy answer a run alone (CANOPY_RUN set), each
# playing the scenario its mode file names; a capacity read or a version
# probe finds them and hears an exit 1
cat >"$S/bin/codex" <<SH
#!/bin/sh
[ -n "\$CANOPY_RUN" ] || exit 1
FAKE_CODEX_SCENARIO="$S/codex/\$(cat "$S/codex-mode").json" exec "$bun" "$here/src/core/testdata/fake-codex-app-server.ts" "\$@"
SH
cat >"$S/bin/agy" <<SH
#!/bin/sh
[ -n "\$CANOPY_RUN" ] || exit 1
FAKE_AGY_SCENARIO="$S/agy/\$(cat "$S/agy-mode").json" exec "$bun" "$here/src/core/testdata/fake-agy-acp.ts" "\$@"
SH
chmod +x "$S/bin/codex" "$S/bin/agy"
# a run's canopy tools are served by this machine's bun, which the Bun
# server knows as itself and canopy-server finds on its PATH
ln -s "$bun" "$S/bin/bun"
echo none >"$S/codex-mode"
echo none >"$S/agy-mode"
path="$S/bin:/usr/local/bin:/usr/bin:/bin"
found=$(env -i PATH="$path" sh -c 'which -a claude codex agy 2>/dev/null' || true)
if [ "$found" != "$(printf '%s\n' "$S/bin/claude" "$S/bin/codex" "$S/bin/agy")" ]; then
  echo "the scratch PATH finds more than the stand-ins: $found" >&2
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
  CANOPY_TAILCHAN_URL=off CANOPY_TMUX=0 CODEX_HOME="$S/home/.codex" CANOPY_KIT="$S/kit.json"
  FAKE_STEER_MS=5000 FAKE_STEER_NEXT_MS=100)
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-bun" FAKE_CLAUDE_LOG="$S/bun/fake.log" \
  FAKE_CODEX_LOG="$S/bun/codex.log" FAKE_AGY_LOG="$S/bun/agy.log" \
  "$bun" "$here/bin/canopy.ts" ui "$S/root" --port "$bp" --no-open >"$S/bun.log" 2>&1 &
pids+=($!)
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-rs" FAKE_CLAUDE_LOG="$S/rs/fake.log" \
  FAKE_CODEX_LOG="$S/rs/codex.log" FAKE_AGY_LOG="$S/rs/agy.log" \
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
for side in bun rs; do
  port=$bp
  [ $side = rs ] && port=$rp
  curl -sN "http://127.0.0.1:$port/api/events" >"$S/$side/events" 2>/dev/null &
  pids+=($!)
done
# the Bun server's first scan and its login-shell probe settle after the bind
sleep 5

# drive.py <port> <out dir> <mode file> <canopy-rs> <cli home>: every step on
# one server. Each step's answer goes to <out>/<step> as its status and body;
# the ids of the runs it started go to <out>/ids, one a line, in order.
cat >"$S/drive.py" <<'PY'
import json, os, re, subprocess, sys, time, urllib.request, urllib.error
port, out, mode_file, cli, cli_home = sys.argv[1:6]
base = f"http://127.0.0.1:{port}"
ids = []
# the Content-Type of the last answer, which step keeps beside it
last = {"type": ""}

def call(method, path, body=None, raw=None):
    data = raw.encode() if raw is not None else (json.dumps(body).encode() if body is not None else None)
    req = urllib.request.Request(base + path, data=data, method=method)
    if data is not None:
        req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            last["type"] = r.headers.get("Content-Type") or ""
            return r.status, r.read().decode()
    except urllib.error.HTTPError as e:
        last["type"] = e.headers.get("Content-Type") or ""
        return e.code, e.read().decode()

def step(name, method, path, body=None, raw=None):
    code, text = call(method, path, body, raw)
    with open(os.path.join(out, name), "w") as f:
        f.write(f"status {code}\n{text}\n")
    with open(os.path.join(out, name + ".ct"), "w") as f:
        f.write(last["type"] + "\n")
    try:
        return code, json.loads(text)
    except Exception:
        return code, None

def mode(m):
    with open(mode_file, "w") as f:
        f.write(m + "\n")

def start(name, body, m, path="/api/repos/run?id=app"):
    mode(m)
    code, run = step(name, "POST", path, body)
    if code == 201 and run:
        ids.append(run["id"])
        with open(os.path.join(out, "ids"), "a") as f:
            f.write(run["id"] + "\n")
        return run["id"]
    return None

def get(rid):
    code, text = call("GET", f"/api/runs/{rid}")
    return json.loads(text) if code == 200 else None

def wait(rid, pred, what, secs=20):
    end = time.time() + secs
    while time.time() < end:
        r = get(rid)
        if r and pred(r):
            return r
        time.sleep(0.05)
    with open(os.path.join(out, "timeouts"), "a") as f:
        f.write(f"timed out waiting for {what}\n")
    return get(rid) or {}

def done(r):
    return r["status"] in ("done", "failed", "stopped", "limited")

def said(text):
    return lambda r: any(s.get("text") == text for s in r["steps"])

def over(r):
    """ended, with its outcome in: the record gains that once the repo's status
    is read, a moment after the end"""
    return done(r) and "outcome" in r

def snap(name, rid):
    # an ended run is read once its outcome is in, however long the status
    # read took on a busy machine; its frame is out by then too, ahead of
    # the next step's
    r = get(rid)
    if r and done(r):
        wait(rid, over, f"the outcome before {name}", 10)
    step(name, "GET", f"/api/runs/{rid}")

def runs_cli(name, *args):
    env = {"HOME": cli_home, "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "TZ": os.environ.get("TZ", "UTC"),
           "CANOPY_CONFIG_DIR": os.path.join(cli_home, "config")}
    p = subprocess.run([cli, *args, "--backend", base], env=env, capture_output=True, text=True, timeout=60)
    with open(os.path.join(out, "cli-" + name), "w") as f:
        f.write(p.stdout + "--- stderr\n" + p.stderr + f"--- exit {p.returncode}\n")

def check_going(name, live_ids):
    code, body = step(name, "GET", "/api/going")
    assert code == 200 and set(body) == {"going"}, (code, body)
    assert [row["id"] for row in body["going"]] == live_ids, body
    assert all(set(row) == {"kind", "id", "repo", "doing"} for row in body["going"]), body

step("list-empty", "GET", "/api/runs")
check_going("going-empty", [])
step("kept-empty", "GET", "/api/runs?kept=1")

# A workspace on a Codex-routed primary still uses Claude and adds the
# other local member to its session. Both runners write the scope to disk.
step("workspace-create", "POST", "/api/workspaces", {"name":"pair","repos":["cx","app"]})
workspace_run = start("workspace-start", {"name":"pair","action":"chat","note":"both repos"}, "chat", "/api/workspaces/run")
assert workspace_run, "workspace chat did not start"
wait(workspace_run, lambda r: r["status"] == "idle" and r.get("result"), "workspace chat reply")
snap("workspace-idle", workspace_run)
step("workspace-stop", "POST", "/api/runs/stop", {"id":workspace_run})
wait(workspace_run, done, "workspace chat ended")

# a job: two prompts at once, the second taken back; the first answered
job = start("job-start", {"action": "ask", "note": "do the thing"}, "job")
wait(job, lambda r: r["status"] == "waiting", "the prompt")
wait(job, said("denied: rm x"), "the withdrawn prompt's note")
snap("job-waiting", job)
check_going("going-waiting", [job])
step("job-answer", "POST", "/api/runs/answer", {"id": job, "promptId": "p1", "answer": {"kind": "allow"}})
wait(job, done, "the job's end")
step("job-answer-again", "POST", "/api/runs/answer", {"id": job, "promptId": "p1", "answer": {"kind": "allow"}})
step("job-answer-never", "POST", "/api/runs/answer", {"id": job, "promptId": "p9", "answer": {"kind": "allow"}})
step("job-answer-norun", "POST", "/api/runs/answer", {"id": "nope", "promptId": "p1", "answer": {"kind": "allow"}})
step("job-answer-bad", "POST", "/api/runs/answer", {"id": job, "promptId": "p1", "answer": {"kind": "maybe"}})
time.sleep(0.5)
snap("job-done", job)

# a chat with a second message, then its polite end
chat = start("chat-start", {"action": "chat", "note": "hello"}, "chat")
wait(chat, lambda r: r["status"] == "idle" and r.get("result"), "the first reply")
step("chat-say", "POST", "/api/runs/say", {"id": chat, "text": "  again "})
wait(chat, lambda r: r["status"] == "idle" and r.get("result", {}).get("text") == "reply 2", "the second reply")
snap("chat-idle", chat)
check_going("going-idle", [])
step("chat-stop", "POST", "/api/runs/stop", {"id": chat})
wait(chat, done, "the chat's end")
time.sleep(0.5)
snap("chat-done", chat)

# an interrupt of a chat's reply; the chat waits again
steer = start("int-start", {"action": "chat", "note": "hello"}, "steer")
wait(steer, lambda r: any((x.get("text") or "").startswith("working on:") for x in r["steps"]), "the reply")
check_going("going-working", [steer])
step("int", "POST", "/api/runs/interrupt", {"id": steer})
wait(steer, lambda r: r["status"] == "idle", "the stop")
step("int-again", "POST", "/api/runs/interrupt", {"id": steer})
step("int-stop", "POST", "/api/runs/stop", {"id": steer})
wait(steer, done, "the end")
time.sleep(0.5)
snap("int-done", steer)

# a stop while a prompt waits
st = start("stop-start", {"action": "ask", "note": "stop me"}, "job")
wait(st, lambda r: r["status"] == "waiting", "the prompt")
step("stop", "POST", "/api/runs/stop", {"id": st})
wait(st, done, "the stop")
time.sleep(0.5)
snap("stop-done", st)

# a chat opened with nothing to say, named by hand, then begun
named = start("name-start", {"action": "chat", "note": ""}, "chat")
step("name", "POST", "/api/runs/name", {"id": named, "name": "  my   chat. "})
step("name-empty", "POST", "/api/runs/name", {"id": named, "name": " ** "})
step("name-say", "POST", "/api/runs/say", {"id": named, "text": "hi there"})
wait(named, lambda r: r["status"] == "idle" and r.get("result"), "the reply")
step("name-stop", "POST", "/api/runs/stop", {"id": named})
wait(named, done, "the end")
step("name-ended", "POST", "/api/runs/name", {"id": named, "name": "late"})
time.sleep(0.5)
snap("name-done", named)

# a CLI that dies before its result, and the plan's usage limit
die = start("die-start", {"action": "ask", "note": "die now"}, "die")
wait(die, done, "the failure")
time.sleep(0.5)
snap("die-done", die)
lim = start("limit-start", {"action": "ask", "note": "spend it"}, "limited")
wait(lim, done, "the limit")
time.sleep(0.5)
snap("limit-done", lim)

# a plan in the checkout, approved
plan = start("plan-start", {"action": "propose", "note": "build it", "branch": False}, "propose")
wait(plan, lambda r: (r.get("prompt") or {}).get("kind") == "proposal", "the proposal")
snap("plan-waiting", plan)
pid = get(plan)["prompt"]["id"]
step("plan-misfit", "POST", "/api/runs/answer", {"id": plan, "promptId": pid, "answer": {"kind": "allow-all"}})
step("plan-approve", "POST", "/api/runs/answer", {"id": plan, "promptId": pid, "answer": {"kind": "approve", "auto": False}})
wait(plan, done, "the build")
time.sleep(0.5)
snap("plan-done", plan)

# a side question beside a chat, with another model for it
host = start("side-host", {"action": "chat", "note": "hello"}, "chat")
wait(host, lambda r: r["status"] == "idle" and r.get("session"), "the host's reply")
code, side = step("side", "POST", "/api/runs/side", {"id": host, "text": "  what is the port?  "})
if code == 201 and side:
    ids.append(side["id"])
    with open(os.path.join(out, "ids"), "a") as f:
        f.write(side["id"] + "\n")
    sid = side["id"]
    wait(sid, lambda r: r["status"] == "idle" and r.get("result"), "the side reply")
    step("side-model", "POST", "/api/runs/model", {"id": sid, "model": "sonnet"})
    step("side-model-same", "POST", "/api/runs/model", {"id": sid, "model": "sonnet"})
    step("side-model-bad", "POST", "/api/runs/model", {"id": sid, "model": "gpt-5.5"})
    step("side-of-side", "POST", "/api/runs/side", {"id": sid, "text": "again"})
    step("side-stop", "POST", "/api/runs/stop", {"id": sid})
    wait(sid, done, "the side's end")
    time.sleep(0.5)
    snap("side-done", sid)
step("side-empty", "POST", "/api/runs/side", {"id": host, "text": "  "})
step("side-badid", "POST", "/api/runs/side", {"id": "no/pe", "text": "x"})
step("side-norun", "POST", "/api/runs/side", {"id": "nope", "text": "x"})
step("model-notside", "POST", "/api/runs/model", {"id": host, "model": "sonnet"})
step("host-stop", "POST", "/api/runs/stop", {"id": host})
wait(host, done, "the host's end")
step("side-ended", "POST", "/api/runs/side", {"id": host, "text": "late"})

# every route's refusals
step("start-norepo", "POST", "/api/repos/run?id=nope", {"action": "ask", "note": "x"})
step("start-badaction", "POST", "/api/repos/run?id=app", {"action": "compare", "note": "x"})
step("start-notjson", "POST", "/api/repos/run?id=app", raw="not json")
step("start-branch", "POST", "/api/repos/run?id=app", {"action": "ask", "note": "x", "branch": "yes"})
step("start-priority", "POST", "/api/repos/run?id=app", {"action": "ask", "note": "x", "priority": "high"})
step("start-name", "POST", "/api/repos/run?id=app", {"action": "ask", "note": "x", "name": 5})
step("start-times", "POST", "/api/repos/run?id=app", {"action": "ask", "note": "x", "branch": True, "times": 4})
step("start-group", "POST", "/api/repos/run?id=app", {"action": "ask", "note": "x", "times": 2})
step("start-pr", "POST", "/api/repos/run?id=app", {"action": "ask", "note": "x", "pr": True, "branch": False})
step("start-empty", "POST", "/api/repos/run?id=app", {"action": "ask", "note": "   "})
step("start-coord-branch", "POST", "/api/repos/run?id=app", {"action": "coordinate", "note": "x", "branch": True})
step("stop-noid", "POST", "/api/runs/stop", {})
step("stop-unknown", "POST", "/api/runs/stop", {"id": "nope"})
step("stop-notjson", "POST", "/api/runs/stop", raw="[1]")
step("stop-ended", "POST", "/api/runs/stop", {"id": job})
step("say-ended-job", "POST", "/api/runs/say", {"id": job, "text": "x"})
step("say-ended-chat", "POST", "/api/runs/say", {"id": chat, "text": "x"})
step("say-unknown", "POST", "/api/runs/say", {"id": "nope", "text": "x"})
step("say-noid", "POST", "/api/runs/say", {"text": "x"})
step("int-ended", "POST", "/api/runs/interrupt", {"id": job})
step("int-badtext", "POST", "/api/runs/interrupt", {"id": job, "text": 5})
step("int-unknown", "POST", "/api/runs/interrupt", {"id": "nope"})
step("name-noid", "POST", "/api/runs/name", {"name": "x"})
step("name-unknown", "POST", "/api/runs/name", {"id": "nope", "name": "x"})
step("model-noid", "POST", "/api/runs/model", {"model": "x"})
step("model-unknown", "POST", "/api/runs/model", {"id": "nope", "model": "x"})
step("answer-malformed", "POST", "/api/runs/answer", {"id": job})
step("child-noparent", "POST", "/api/runs/child", {"note": "x"})
step("child-unknown", "POST", "/api/runs/child", {"parent": "nope", "note": "x"})
step("child-ended", "POST", "/api/runs/child", {"parent": job, "note": "x"})
step("child-action", "POST", "/api/runs/child", {"parent": job, "note": "x", "action": "chat"})
step("child-nonote", "POST", "/api/runs/child", {"parent": job, "note": " "})
step("child-repo", "POST", "/api/runs/child", {"parent": job, "note": "x", "repo": "web"})
step("one-unknown", "GET", "/api/runs/nope")
step("one-badid", "GET", "/api/runs/no.pe")
step("export-unknown", "GET", "/api/runs/nope/export")

# the lists, an export and a dismiss
time.sleep(1)
step("list", "GET", "/api/runs")
step("kept", "GET", "/api/runs?kept=1")
step("export", "GET", f"/api/runs/{chat}/export")
step("dismiss", "DELETE", f"/api/runs?id={job}")
step("dismiss-again", "DELETE", f"/api/runs?id={job}")
step("one-dismissed", "GET", f"/api/runs/{job}")
step("list-after", "GET", "/api/runs")

# canopy-rs's run verbs on the runs
runs_cli("kept", "run")
runs_cli("ls", "run", "ls")
runs_cli("show", "run", "show", chat)
runs_cli("export", "run", "export", chat)
cli_chat = start("cli-start", {"action": "chat", "note": ""}, "chat")
runs_cli("name", "run", "name", cli_chat, "from", "the", "cli")
runs_cli("say", "run", "say", cli_chat, "hello", "there")
wait(cli_chat, lambda r: r["status"] == "idle" and r.get("result"), "the reply")
runs_cli("ls-live", "run", "ls")
runs_cli("side", "run", "side", cli_chat, "what", "is", "it")
code, live = call("GET", "/api/runs")
for r in json.loads(live):
    if (r.get("sideOf") or {}).get("run") == cli_chat:
        ids.append(r["id"])
        with open(os.path.join(out, "ids"), "a") as f:
            f.write(r["id"] + "\n")
        wait(r["id"], lambda x: x["status"] == "idle" and x.get("result"), "the CLI's side reply")
        runs_cli("model", "run", "model", r["id"], "sonnet")
        runs_cli("stop-side", "run", "stop", r["id"])
        wait(r["id"], done, "the CLI's side end")
runs_cli("stop", "run", "stop", cli_chat)
wait(cli_chat, done, "the end")
runs_cli("stop-ended", "run", "stop", cli_chat)
runs_cli("name-unknown", "run", "name", "nope", "x")
time.sleep(1)
snap("cli-done", cli_chat)

# ---------- the rest of a start: a loadout, canopy's tools, remembered rules ----------

base_dir = os.path.dirname(mode_file)
side = os.path.basename(out)
cfg = os.path.join(base_dir, "config-" + side)
root = os.path.join(base_dir, "root" if side == "bun" else "root-rs")

def held(name, rid):
    """the files a run holds under run-tools, as written, less the token and the port"""
    parts = []
    for kind in ("settings", "mcp"):
        path = os.path.join(cfg, "run-tools", f"{rid}.{kind}.json")
        try:
            perms = oct(os.stat(path).st_mode & 0o777)
            text = open(path).read()
        except FileNotFoundError:
            parts.append(f"== {kind}: none")
            continue
        text = re.sub(r'("CANOPY_TOKEN": ?")[^"]+', r"\1<token>", text)
        parts.append(f"== {kind} {perms}\n" + text.replace(f":{port}", ":<port>"))
    with open(os.path.join(out, name), "w") as f:
        f.write("\n".join(parts) + "\n")

def replied(r):
    return r["status"] == "idle" and r.get("result")

def chat_with(name, body, what):
    """a chat started with what the body adds, its files while it waits and after its end"""
    rid = start(f"{name}-start", {"action": "chat", "note": "hello", **body}, "chat")
    if not rid:
        return
    wait(rid, replied, f"{what}'s reply")
    held(f"{name}-files", rid)
    step(f"{name}-stop", "POST", "/api/runs/stop", {"id": rid})
    wait(rid, done, f"{what}'s end")
    time.sleep(0.5)
    snap(f"{name}-done", rid)
    held(f"{name}-files-after", rid)

step("loadouts", "GET", "/api/loadouts")
step("load-resolve", "GET", "/api/loadouts/resolve?id=app&action=ask")
step("load-resolve-norepo", "GET", "/api/loadouts/resolve?id=nope&action=ask")
step("load-unknown", "POST", "/api/repos/run?id=app", {"action": "ask", "note": "x", "loadout": "nope"})
step("load-badname", "POST", "/api/repos/run?id=app", {"action": "ask", "note": "x", "loadout": 5})
# a loadout's model, effort and settings file; then one with a server and
# canopy's tools; then canopy's tools alone
chat_with("load", {"loadout": "docs"}, "the loadout chat")
# claude's init names the servers that started: a loadout's server that is
# not among them ends the run, so the stand-in says both are up
up = os.path.join(base_dir, "mcp")
with open(up, "w") as f:
    json.dump([{"name": "probe", "status": "connected"}, {"name": "canopy", "status": "connected"}], f)
chat_with("helper", {"loadout": "helper"}, "the helper chat")
os.remove(up)
chat_with("tools", {"canopyTools": True}, "the tools chat")
step("tools-bad", "POST", "/api/repos/run?id=app", {"action": "ask", "note": "x", "canopyTools": "yes"})
# a job that calls one of canopy's tools and ends
tj = start("tools-job-start", {"action": "ask", "note": "read the board", "canopyTools": True}, "canopytool")
if tj:
    wait(tj, done, "the tools job's end")
    time.sleep(0.5)
    snap("tools-job-done", tj)
    held("tools-job-files-after", tj)

# an allow that remembers a rule, and the next run's same prompt answered by it
step("rem-empty", "GET", "/api/remembered")
rm = start("rem-start", {"action": "ask", "note": "push it"}, "job")
wait(rm, lambda r: r["status"] == "waiting", "the prompt to remember")
step("rem-bad", "POST", "/api/runs/answer", {"id": rm, "promptId": "p1", "answer": {"kind": "allow", "remember": {"rule": "Bash(", "scope": "repo"}}})
step("rem-allow", "POST", "/api/runs/answer", {"id": rm, "promptId": "p1", "answer": {"kind": "allow", "remember": {"rule": "Bash(git push:*)", "scope": "repo"}}})
wait(rm, done, "the remembering job's end")
time.sleep(0.5)
snap("rem-done", rm)
# the same for the one prompt a subagent asks, which the next run's rule
# then answers with no one there
def timed(rid):
    """a run whose result waits on a subagent: its durationMs is canopy's own clock"""
    if rid:
        with open(os.path.join(out, "timed"), "a") as f:
            f.write(rid + "\n")

ra = start("rema-start", {"action": "ask", "note": "read the log"}, "async")
timed(ra)
waiting = wait(ra, lambda r: r["status"] == "waiting" and r.get("prompt"), "the subagent's prompt")
snap("rema-waiting", ra)
asked = (waiting.get("prompt") or {}).get("id", "p1")
step("rema-allow", "POST", "/api/runs/answer", {"id": ra, "promptId": asked, "answer": {"kind": "allow", "remember": {"rule": "Bash(git log:*)", "scope": "repo"}}})
wait(ra, done, "the second remembering job's end")
time.sleep(0.5)
snap("rema-done", ra)
code, kept_rules = step("rem-list", "GET", "/api/remembered")
kept_rules = kept_rules if isinstance(kept_rules, list) else (kept_rules or {}).get("rules", [])
with open(os.path.join(out, "rules"), "a") as f:
    for rule in kept_rules:
        f.write(rule["id"] + "\n")
step("rem-check", "POST", "/api/remembered/check", {"tool": "Bash", "input": {"command": "git push origin"}, "cwd": os.path.join(root, "app")})
step("rem-check-noinput", "POST", "/api/remembered/check", {"tool": "Bash", "cwd": os.path.join(root, "app")})
r2 = start("rem2-start", {"action": "ask", "note": "read the log again"}, "async")
timed(r2)
# over, not done: the stop answers the run whole, and both servers set
# its outcome a git status read after the end
wait(r2, over, "the job the rule answers")
step("rem2-stop", "POST", "/api/runs/stop", {"id": r2})
time.sleep(0.5)
snap("rem2-done", r2)
for n, rule in enumerate(kept_rules, 1):
    step(f"rem-forget-{n}", "POST", "/api/remembered/forget", {"id": rule["id"]})
    step(f"rem-forget-{n}-again", "POST", "/api/remembered/forget", {"id": rule["id"]})
step("rem-list-after", "GET", "/api/remembered")

# ---------- codex (repo cx) and Antigravity (repo ag) ----------

def harness_mode(kind, name, scenario):
    with open(os.path.join(base_dir, kind, name + ".json"), "w") as f:
        json.dump(scenario, f)
    with open(os.path.join(base_dir, kind + "-mode"), "w") as f:
        f.write(name + "\n")

def keep_id(rid):
    ids.append(rid)
    with open(os.path.join(out, "ids"), "a") as f:
        f.write(rid + "\n")

def start_on(repo, name, body, kind, scen_name, scenario):
    harness_mode(kind, scen_name, scenario)
    code, run = step(name, "POST", f"/api/repos/run?id={repo}", body)
    if code == 201 and run:
        keep_id(run["id"])
        return run["id"]
    return None

def settled(rid, what, secs=20):
    """the run's end read whole: its process gone and its transcript kept"""
    end = time.time() + secs
    while time.time() < end:
        code, text = call("GET", "/api/runs?kept=1")
        if code == 200 and any(h.get("id") == rid for h in json.loads(text)):
            # the end's status read lands a moment after the transcript
            time.sleep(0.5)
            return
        time.sleep(0.05)
    with open(os.path.join(out, "timeouts"), "a") as f:
        f.write(f"timed out waiting for {what} to settle\n")

def idle_with(text):
    return lambda r: r["status"] == "idle" and (r.get("result") or {}).get("text") == text

def tool_running(r):
    return any((s.get("tool") or {}).get("status") == "running" for s in r["steps"])

def prompt_kind(kind):
    return lambda r: r["status"] == "waiting" and (r.get("prompt") or {}).get("kind") == kind

def cmsg(mid, text, phase="final_answer"):
    return {"notify": "item/completed", "params": {"threadId": "$THREAD", "turnId": "$TURN",
            "item": {"type": "agentMessage", "id": mid, "text": text, "phase": phase}}}

def ccmd(method, iid, script, **extra):
    started = method == "item/started"
    item = {"type": "commandExecution", "id": iid, "command": f"/bin/sh -lc '{script}'",
            "status": "inProgress" if started else "completed", "aggregatedOutput": None,
            "exitCode": None if started else 0}
    item.update(extra)
    return {"notify": method, "params": {"threadId": "$THREAD", "turnId": "$TURN", "item": item}}

def capproval(iid, script, **extra):
    params = {"kind": "command", "threadId": "$THREAD", "turnId": "$TURN", "itemId": iid,
              "startedAtMs": 1, "environmentId": "local", "command": f"/bin/sh -lc '{script}'"}
    params.update(extra)
    return {"request": "item/commandExecution/requestApproval", "params": params}

turn_done = {"complete": "completed"}
asleep = [ccmd("item/started", "c1", "sleep 100"), {"waitInterrupt": True}, {"complete": "interrupted"}]
# each server edits its own copy of cx
cx_file = os.path.join(base_dir, "root-rs" if os.path.basename(out) == "rs" else "root", "cx", "a.ts")

# a codex job: a command asks and is allowed, a file changes, a warning, tokens
cj = start_on("cx", "cx-job-start", {"action": "ask", "note": "push it"}, "codex", "job", {"turns": [[
    cmsg("m1", "Looking first.", "commentary"),
    ccmd("item/started", "c1", "git push"),
    capproval("c1", "git push"),
    ccmd("item/completed", "c1", "git push", aggregatedOutput="pushed\n"),
    {"notify": "item/completed", "params": {"threadId": "$THREAD", "turnId": "$TURN", "item": {
        "type": "fileChange", "id": "f1", "status": "completed",
        "changes": [{"path": cx_file, "kind": {"type": "update", "move_path": None}, "diff": "@@\n-a\n+b"}]}}},
    {"notify": "warning", "params": {"threadId": "$THREAD", "message": "slow down"}},
    cmsg("m2", "Pushed and edited."),
    {"notify": "thread/tokenUsage/updated", "params": {"threadId": "$THREAD", "turnId": "$TURN", "tokenUsage": {
        "total": {"totalTokens": 120, "inputTokens": 100, "cachedInputTokens": 40, "outputTokens": 20, "reasoningOutputTokens": 5}}}},
    {"complete": "completed", "durationMs": 42},
]]})
wait(cj, lambda r: r["status"] == "waiting", "codex's prompt")
snap("cx-job-waiting", cj)
step("cx-job-answer", "POST", "/api/runs/answer", {"id": cj, "promptId": "p1", "answer": {"kind": "allow"}})
wait(cj, done, "codex's job end")
settled(cj, "codex's job")
snap("cx-job-done", cj)

# a command denied, then a question answered
ca = start_on("cx", "cx-ask-start", {"action": "ask", "note": "ask me"}, "codex", "ask", {"turns": [[
    capproval("c1", "rm x"),
    ccmd("item/completed", "c1", "rm x", status="declined", exitCode=None),
    {"request": "item/tool/requestUserInput", "params": {"threadId": "$THREAD", "turnId": "$TURN", "itemId": "q",
        "questions": [{"id": "color", "header": "Color", "question": "Which color?", "isOther": True, "isSecret": False,
                       "options": [{"label": "red", "description": "warm"}, {"label": "blue", "description": "cool"}]}]}},
    cmsg("m", "blue it is"),
    turn_done,
]]})
wait(ca, lambda r: r["status"] == "waiting", "codex's permission")
step("cx-ask-deny", "POST", "/api/runs/answer", {"id": ca, "promptId": "p1", "answer": {"kind": "deny"}})
wait(ca, prompt_kind("question"), "codex's question")
snap("cx-ask-question", ca)
step("cx-ask-answer", "POST", "/api/runs/answer", {"id": ca, "promptId": "p2", "answer": {"kind": "answers", "answers": {"Which color?": "blue"}}})
wait(ca, done, "the asked job's end")
settled(ca, "the asked job")
snap("cx-ask-done", ca)

# a codex chat with a second message, then its polite end
cc = start_on("cx", "cx-chat-start", {"action": "chat", "note": "hello"}, "codex", "chat",
              {"turns": [[cmsg("m1", "hello there"), turn_done], [cmsg("m2", "again"), turn_done]]})
wait(cc, idle_with("hello there"), "codex's first reply")
step("cx-chat-say", "POST", "/api/runs/say", {"id": cc, "text": "  again "})
wait(cc, idle_with("again"), "codex's second reply")
snap("cx-chat-idle", cc)
step("cx-chat-stop", "POST", "/api/runs/stop", {"id": cc})
wait(cc, done, "codex's chat end")
settled(cc, "codex's chat")
snap("cx-chat-done", cc)

# a side question beside a codex chat: thread/fork, and another model for it
ch = start_on("cx", "cx-host-start", {"action": "chat", "note": "hello"}, "codex", "host",
              {"turns": [[cmsg("m1", "host reply"), turn_done]]})
wait(ch, lambda r: idle_with("host reply")(r) and r.get("session"), "codex's host reply")
harness_mode("codex", "side", {"turns": [[cmsg("s1", "side answer"), turn_done], [cmsg("s2", "side again"), turn_done]]})
code, side = step("cx-side", "POST", "/api/runs/side", {"id": ch, "text": "  what is it?  "})
if code == 201 and side:
    keep_id(side["id"])
    sid = side["id"]
    wait(sid, idle_with("side answer"), "codex's side reply")
    step("cx-side-model", "POST", "/api/runs/model", {"id": sid, "model": "gpt-6-luna"})
    step("cx-side-say", "POST", "/api/runs/say", {"id": sid, "text": "more"})
    wait(sid, idle_with("side again"), "codex's second side reply")
    step("cx-side-stop", "POST", "/api/runs/stop", {"id": sid})
    wait(sid, done, "codex's side end")
    settled(sid, "codex's side")
    snap("cx-side-done", sid)
step("cx-host-stop", "POST", "/api/runs/stop", {"id": ch})
wait(ch, done, "codex's host end")
settled(ch, "codex's host")
snap("cx-host-done", ch)

# an interrupt of a codex chat's reply; the chat waits again
ci = start_on("cx", "cx-int-start", {"action": "chat", "note": "hello"}, "codex", "int", {"turns": [asleep]})
wait(ci, tool_running, "codex's command")
step("cx-int", "POST", "/api/runs/interrupt", {"id": ci})
wait(ci, lambda r: r["status"] == "idle", "codex's stop")
step("cx-int-again", "POST", "/api/runs/interrupt", {"id": ci})
step("cx-int-stop", "POST", "/api/runs/stop", {"id": ci})
wait(ci, done, "codex's interrupted chat end")
settled(ci, "codex's interrupted chat")
snap("cx-int-done", ci)

# an interrupt of a codex job with a message behind it: the message runs next
cs = start_on("cx", "cx-steer-start", {"action": "ask", "note": "do it"}, "codex", "steer",
              {"turns": [asleep, [cmsg("m2", "did the other thing"), turn_done]]})
wait(cs, tool_running, "codex's command")
step("cx-steer", "POST", "/api/runs/interrupt", {"id": cs, "text": "do the other thing"})
wait(cs, done, "the steered job's end")
settled(cs, "the steered job")
snap("cx-steer-done", cs)

# a stop while a codex turn runs, and one while its prompt waits
ct = start_on("cx", "cx-stop-start", {"action": "ask", "note": "stop me"}, "codex", "stop", {"turns": [asleep]})
wait(ct, tool_running, "codex's command")
step("cx-stop", "POST", "/api/runs/stop", {"id": ct})
wait(ct, done, "codex's stop")
settled(ct, "codex's stopped job")
snap("cx-stop-done", ct)
cw = start_on("cx", "cx-stopask-start", {"action": "ask", "note": "stop me too"}, "codex", "stopask",
              {"turns": [[capproval("c1", "git push"), {"waitInterrupt": True}, {"complete": "interrupted"}]]})
wait(cw, lambda r: r["status"] == "waiting", "codex's prompt")
step("cx-stopask", "POST", "/api/runs/stop", {"id": cw})
wait(cw, done, "codex's stop on a prompt")
settled(cw, "codex's job stopped on a prompt")
snap("cx-stopask-done", cw)

# codex's failure modes: a server that dies, a refused thread, the plan's
# usage limit, and a version canopy was not measured against
for name, scenario in [
    ("die", {"turns": [[cmsg("m", "working on it", "commentary"), {"sleep": 50}, {"exit": 3, "stderr": "fatal: boom\n"}]]}),
    ("refused", {"threadStartError": {"code": -32600, "message": "model gpt-9 is not available"}}),
    ("limited", {"turns": [[{"complete": "failed", "error": {"message": "usage limit reached", "codexErrorInfo": None, "additionalDetails": "try later"}}]]}),
    ("newer", {"userAgent": "canopy/0.170.2 (Fake; x86_64) fake (canopy; 0)"}),
]:
    rid = start_on("cx", f"cx-{name}-start", {"action": "ask", "note": f"go {name}"}, "codex", name, scenario)
    wait(rid, done, f"codex's {name}")
    settled(rid, f"codex's {name}")
    snap(f"cx-{name}-done", rid)

def atext(t):
    return {"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": t}}}

def aperm():
    return {"permission": {
        "toolCall": {"toolCallId": "c1", "name": "run_command", "kind": "execute", "status": "pending",
                     "title": "git push", "rawInput": {"CommandLine": "git push"}},
        "options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "deny", "name": "Deny", "kind": "reject_once"}]}}

end_turn = {"stop": "end_turn"}

# an Antigravity job: a tool call, a plan, a permission allowed, tokens
aj = start_on("ag", "ag-job-start", {"action": "ask", "note": "push it"}, "agy", "job", {"turns": [[
    {"update": {"sessionUpdate": "tool_call", "toolCallId": "t1", "name": "run_command", "kind": "execute",
                "title": "git status", "status": "pending", "rawInput": {"CommandLine": "git status"}}},
    {"update": {"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
                "content": [{"type": "text", "text": "M a.ts"}]}},
    {"update": {"sessionUpdate": "plan", "entries": [{"content": "read", "status": "completed"},
                                                      {"content": "push", "status": "in_progress"}]}},
    aperm(),
    atext("Push"), atext("ed."),
    {"stop": "end_turn", "usage": {"inputTokens": 100, "outputTokens": 20, "thoughtTokens": 5, "totalTokens": 120}},
]]})
wait(aj, lambda r: r["status"] == "waiting", "agy's prompt")
snap("ag-job-waiting", aj)
step("ag-job-answer", "POST", "/api/runs/answer", {"id": aj, "promptId": "p1", "answer": {"kind": "allow"}})
wait(aj, done, "agy's job end")
settled(aj, "agy's job")
snap("ag-job-done", aj)

# a deny with a reason, which agy hears as the next message
ar = start_on("ag", "ag-reason-start", {"action": "ask", "note": "push it"}, "agy", "reason",
              {"turns": [[aperm(), end_turn], [atext("fine, just hi"), end_turn]]})
wait(ar, lambda r: r["status"] == "waiting", "agy's prompt")
step("ag-reason-deny", "POST", "/api/runs/answer", {"id": ar, "promptId": "p1", "answer": {"kind": "deny", "message": "No pushing; just say hi."}})
wait(ar, done, "agy's reasoned job end")
settled(ar, "agy's reasoned job")
snap("ag-reason-done", ar)

# an Antigravity chat with a second message; a side question is refused
ac = start_on("ag", "ag-chat-start", {"action": "chat", "note": "hello"}, "agy", "chat",
              {"turns": [[atext("one"), end_turn], [atext("two"), end_turn]]})
wait(ac, idle_with("one"), "agy's first reply")
step("ag-side", "POST", "/api/runs/side", {"id": ac, "text": "what?"})
step("ag-chat-say", "POST", "/api/runs/say", {"id": ac, "text": "again"})
wait(ac, idle_with("two"), "agy's second reply")
snap("ag-chat-idle", ac)
step("ag-chat-stop", "POST", "/api/runs/stop", {"id": ac})
wait(ac, done, "agy's chat end")
settled(ac, "agy's chat")
snap("ag-chat-done", ac)

# an interrupt of an Antigravity chat's reply is refused (the runner asks
# for a harness that takes a message mid-turn); a stop ends it
ai = start_on("ag", "ag-int-start", {"action": "chat", "note": "hello"}, "agy", "int", {"turns": [[atext("working"), {"waitCancel": True}]]})
wait(ai, said("working"), "agy's reply")
step("ag-int", "POST", "/api/runs/interrupt", {"id": ai})
step("ag-int-stop", "POST", "/api/runs/stop", {"id": ai})
wait(ai, done, "agy's interrupted chat end")
settled(ai, "agy's interrupted chat")
snap("ag-int-done", ai)

# a stop while an Antigravity turn runs, and one while its prompt waits
at = start_on("ag", "ag-stop-start", {"action": "ask", "note": "stop me"}, "agy", "stop", {"turns": [[atext("working"), {"waitCancel": True}]]})
wait(at, said("working"), "agy's turn")
step("ag-stop", "POST", "/api/runs/stop", {"id": at})
wait(at, done, "agy's stop")
settled(at, "agy's stopped job")
snap("ag-stop-done", at)
aw = start_on("ag", "ag-stopask-start", {"action": "ask", "note": "stop me too"}, "agy", "stopask", {"turns": [[aperm(), end_turn]]})
wait(aw, lambda r: r["status"] == "waiting", "agy's prompt")
step("ag-stopask", "POST", "/api/runs/stop", {"id": aw})
wait(aw, done, "agy's stop on a prompt")
settled(aw, "agy's job stopped on a prompt")
snap("ag-stopask-done", aw)

# signed out: the run says how to sign in
aa = start_on("ag", "ag-auth-start", {"action": "ask", "note": "go"}, "agy", "auth", {"auth": False})
wait(aa, done, "agy's sign-in failure")
settled(aa, "agy's sign-in failure")
snap("ag-auth-done", aa)

# canopy's tools on codex and on Antigravity: the server on argv or in the
# session's setup, the token in the run's file
def tools_on(repo, name, kind, scenario, reply, what):
    rid = start_on(repo, f"{name}-start", {"action": "chat", "note": "hello", "canopyTools": True}, kind, "tools", scenario)
    if not rid:
        return
    wait(rid, idle_with(reply), f"{what}'s reply with canopy's tools")
    held(f"{name}-files", rid)
    step(f"{name}-stop", "POST", "/api/runs/stop", {"id": rid})
    wait(rid, done, f"{what}'s chat with canopy's tools to end")
    settled(rid, f"{what}'s chat with canopy's tools")
    snap(f"{name}-done", rid)
    held(f"{name}-files-after", rid)

tools_on("cx", "cx-tools", "codex", {"turns": [[cmsg("m1", "hi"), turn_done]]}, "hi", "codex")
tools_on("ag", "ag-tools", "agy", {"turns": [[atext("one"), end_turn]]}, "one", "agy")

# canopy-rs's `canopy run`: a branch run on the stand-in, in a worktree of
# its own with a work item, its end (nothing committed), its record in the
# landing queue, and its dismissal, which leaves the tree
mode("chat")
runs_cli("run-branch", "run", "app", "ask", "-m", "work on a branch")
code, live = call("GET", "/api/runs")
br = next((r for r in json.loads(live) if (r.get("branch") or {}).get("work") and r["id"] not in ids), None)
if br:
    ids.append(br["id"])
    with open(os.path.join(out, "ids"), "a") as f:
        f.write(br["id"] + "\n")
    with open(os.path.join(out, "origins"), "a") as f:
        f.write(br["branch"]["origin"] + "\n")
    wait(br["id"], lambda r: done(r) and (r.get("branch") or {}).get("state") != "working", "the branch run's end")
    time.sleep(1)
    snap("branch-done", br["id"])
    step("branch-landing", "GET", "/api/landing")
    step("branch-work", "GET", "/api/work")
    step("branch-work-one", "GET", f"/api/work/one?id={br['branch']['work']}")
    runs_cli("run-ls-branch", "run", "ls")
    step("branch-dismiss", "DELETE", f"/api/runs?id={br['id']}")
    step("branch-one-dismissed", "GET", f"/api/runs/{br['id']}")
    step("branch-list", "GET", "/api/runs")
    step("branch-landing-after", "GET", "/api/landing")
else:
    with open(os.path.join(out, "timeouts"), "a") as f:
        f.write("canopy run started no branch run\n")

# ---------- forks of ended runs, each a branch run of its own ----------

def fork(name, body, what):
    code, run = step(name, "POST", "/api/runs/fork", body)
    if code != 201 or not run:
        return
    keep_id(run["id"])
    with open(os.path.join(out, "origins"), "a") as f:
        f.write(run["branch"]["origin"] + "\n")
    wait(run["id"], lambda r: done(r) and (r.get("branch") or {}).get("state") != "working", f"{what}'s end")
    settled(run["id"], what)
    time.sleep(0.5)
    snap(f"{name}-done", run["id"])

mode("chat")
# the dismissed job, read from its kept record and its wire, at its second step
fork("fork-kept", {"run": job, "step": 2}, "the fork of a kept run")
# a chat from its end, with a note
fork("fork-end", {"run": chat, "note": "  go on with it "}, "the fork from the end")
# onto codex by profile, and a codex job on codex
harness_mode("codex", "fork", {"turns": [[cmsg("f1", "forked"), turn_done]]})
fork("fork-profile", {"run": chat, "profile": "cxp"}, "the fork onto codex")
fork("fork-cx", {"run": cj, "step": 1}, "the fork of a codex job")
step("fork-norun", "POST", "/api/runs/fork", {"run": "00000000"})
step("fork-badid", "POST", "/api/runs/fork", {"run": "../x"})
step("fork-noid", "POST", "/api/runs/fork", {})
step("fork-past", "POST", "/api/runs/fork", {"run": chat, "step": 99})
step("fork-zero", "POST", "/api/runs/fork", {"run": chat, "step": 0})
step("fork-half", "POST", "/api/runs/fork", {"run": chat, "step": 1.5})
step("fork-named", "POST", "/api/runs/fork", {"run": chat, "step": "nope"})
step("fork-steptype", "POST", "/api/runs/fork", {"run": chat, "step": True})
step("fork-noprofile", "POST", "/api/runs/fork", {"run": chat, "profile": "none"})
step("fork-profiletype", "POST", "/api/runs/fork", {"run": chat, "profile": 7})
step("fork-notjson", "POST", "/api/runs/fork", raw="[1]")
going = start("fork-going-start", {"action": "chat", "note": "hello"}, "chat")
if going:
    wait(going, replied, "the chat that is still going")
    step("fork-going", "POST", "/api/runs/fork", {"run": going})
    step("fork-going-stop", "POST", "/api/runs/stop", {"id": going})
    wait(going, over, "the going chat's end")
time.sleep(1)
step("fork-work", "GET", "/api/work")
step("fork-landing", "GET", "/api/landing")
step("fork-list", "GET", "/api/runs")
PY

mkdir -p "$S/cli-home/config"
for side in bun rs; do
  port=$bp
  [ $side = rs ] && port=$rp
  : >"$S/$side/ids"
  env TZ="${TZ:-UTC}" python3 "$S/drive.py" "$port" "$S/$side" "$S/mode" "$rs_cli" "$S/cli-home"
done
sleep 1

# mask.py <side> <file>: run ids by their order, clocks this run made, the
# config dir and the fake log named as the Bun server's, a CLI listing's
# ages and clock times, an export's times, and an answer's JSON body
# pretty-printed with its keys sorted (a run's keys follow the order its
# fields were set in, which is the runtime's; run.json is compared as it is)
cat >"$S/mask.py" <<'PY'
import json, os, re, sys
t0 = int(sys.argv[1]); side = sys.argv[2]; S = sys.argv[3]; path = sys.argv[4]
ids = [l.strip() for l in open(f"{S}/{side}/ids") if l.strip()]
text = open(path, encoding="utf-8", errors="replace").read()
timed = [l.strip() for l in open(f"{S}/{side}/timed") if l.strip()] if os.path.exists(f"{S}/{side}/timed") else []
# an Antigravity turn's durationMs is canopy's own clock from its prompt to
# the answer, which follows the machine's load; so is that of a claude
# result that outran its turn's early one
def calm(v):
    if isinstance(v, dict):
        if (v.get("harness") == "antigravity" or v.get("id") in timed) and isinstance(v.get("result"), dict) and "durationMs" in v["result"]:
            v["result"]["durationMs"] = "<dur>"
        for x in v.values():
            calm(x)
    elif isinstance(v, list):
        for x in v:
            calm(x)
if text.startswith("status "):
    head, _, body = text.partition("\n")
    try:
        parsed = json.loads(body)
        calm(parsed)
        text = head + "\n" + json.dumps(parsed, indent=1, sort_keys=True, ensure_ascii=False) + "\n"
    except Exception:
        pass
else:
    lines = [
        re.sub(r'("durationMs": ?)\d+(?:\.\d+)?', r'\1"<dur>"', line)
        if re.search(r'"harness": ?"antigravity"', line) or any(t in line for t in timed) else line
        for line in text.split("\n")]
    # the stand-in codex writes thread/start's answer and thread/started
    # back to back: whether canopy's turn/start goes out between them
    # follows how the pipe cut them, on either server, so the pair is put
    # in one order
    for i in range(len(lines) - 1):
        if (lines[i].startswith('{"canopy":"in"') and '\\"method\\":\\"turn/start\\"' in lines[i]
                and lines[i + 1].startswith('{"method":"thread/started"')):
            lines[i], lines[i + 1] = lines[i + 1], lines[i]
    text = "\n".join(lines)
# the canopy MCP server a run starts: bun on bin/canopy-mcp.ts from the Bun
# server, which keeps it as the rollback, and canopy-rs mcp from the Rust one
# (docs/rust-port.md), quoted at whatever depth of escaping it sits
text = re.sub(r'(\\*")[^"\\]*/bin/canopy-mcp\.ts\1,\s*', "", text)
text = re.sub(r'(\\*")[^"\\]*(?:/rust/target/release/canopy-rs|/bun)\1', r"\1<canopy mcp>\1", text)
text = text.replace("/config-rs", "/config-bun").replace(f"{S}/rs/", f"{S}/bun/")
# a kept record redacts the repo's name, so the key's hash goes on its own
text = text.replace("/root-rs/", "/root/").replace(f"{S}/root-rs", f"{S}/root")
for pair in os.environ["KEYS"].split():
    kr, kb = pair.split(":")
    text = text.replace(kr, kb)
for n, i in enumerate(ids, 1):
    text = text.replace(i, f"<run{n}>")
rules = [l.strip() for l in open(f"{S}/{side}/rules") if l.strip()] if os.path.exists(f"{S}/{side}/rules") else []
for n, i in enumerate(rules, 1):
    text = text.replace(i, f"<rule{n}>")
origins = [l.strip() for l in open(f"{S}/{side}/origins") if l.strip()] if os.path.exists(f"{S}/{side}/origins") else []
for n, i in enumerate(origins, 1):
    text = text.replace(i, f"<branch{n}>")
text = re.sub(r"(?<![a-z0-9])w-[a-z2-7]{8}(?![a-z0-9])", "<work>", text)
def clock(m):
    return "<ms>" if t0 <= float(m.group(0)) <= t0 + 7_200_000 else m.group(0)
text = re.sub(r"(?<![0-9.])[0-9]{13}(?:\.[0-9]+)?(?![0-9])", clock, text)
text = re.sub(r"\b\d+(?:\.\d+)?(?:s|m|h|d) ago\b", "<ago>", text)
text = re.sub(r"(<run\d+>  )\d+[smhd] *", r"\1<age> ", text)
text = re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z", "<iso>", text)
text = re.sub(r"(<iso>, )\d+:\d\d(?::\d\d)?", r"\1<dur>", text)
text = re.sub(r"\b\d\d:\d\d:\d\d\b", "<hms>", text)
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
    diff "$S/bun.$1" "$S/rs.$1" | head -30 || true
  fi
}

# each step's Content-Type, counted apart from the answers. ct_pending names
# the steps whose difference is known and waits on a later change; they are
# listed and pass, and one that has come to match fails the run so its name
# leaves this list. None waits now.
ct_pending=" "
ct_checked=0
ct_differ=()
ct_known=()
for f in $(ls "$S/bun" | grep '\.ct$'); do
  [ -f "$S/rs/$f" ] || continue
  ct_checked=$((ct_checked + 1))
  name=${f%.ct}
  if cmp -s "$S/bun/$f" "$S/rs/$f"; then
    case "$ct_pending" in
      *" $name "*) ct_differ+=("$name matches now: take it out of ct_pending") ;;
    esac
  else
    case "$ct_pending" in
      *" $name "*) ct_known+=("$name") ;;
      *) ct_differ+=("$name (bun: $(cat "$S/bun/$f"), rs: $(cat "$S/rs/$f"))") ;;
    esac
  fi
done

# each step's answer
for f in $(ls "$S/bun" | grep -v -e '^ids$' -e '^origins$' -e '^rules$' -e '^timed$' -e '^events$' -e '^fake.log$' -e '^codex.log$' -e '^agy.log$' -e '\.ct$'); do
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

# the run frames each stream heard, in order
for side in bun rs; do
  grep -E '^data: \{"type":"run(-gone)?"' "$S/$side/events" | sed 's/^data: //' >"$S/$side/frames.raw" || true
  python3 - "$S/$side/frames.raw" >"$S/$side/frames.json" <<'PY'
import json, sys
for line in open(sys.argv[1]):
    print(json.dumps(json.loads(line), sort_keys=True))
PY
  mask $side "$S/$side/frames.json" >"$S/$side.frames"
done
compare frames

# the run log: each run's run.json byte for byte, its wire less its ticks,
# and the index with its heads sorted by their masked id
for side in bun rs; do
  n=0
  : >"$S/$side.runlog.raw"
  while read -r id; do
    n=$((n + 1))
    dir="$S/config-$side/runs/$id"
    {
      echo "== run $n"
      if [ -f "$dir/run.json" ]; then cat "$dir/run.json"; else echo "(no run.json)"; fi
      echo "== wire $n"
      if [ -f "$dir/wire.jsonl.gz" ]; then gzip -dc "$dir/wire.jsonl.gz" | grep -v '^{"canopy":"tick"' || true
      elif [ -f "$dir/wire.jsonl" ]; then echo "(wire not settled)"; grep -v '^{"canopy":"tick"' "$dir/wire.jsonl" || true
      else echo "(no wire)"; fi
      echo "== modes $n"
      { stat -c '%a %n' "$dir" "$dir"/* 2>/dev/null || stat -f '%Lp %N' "$dir" "$dir"/* 2>/dev/null; } | sed "s#$dir#.#" || true
    } >>"$S/$side.runlog.raw"
  done <"$S/$side/ids"
  mask $side "$S/$side.runlog.raw" >"$S/$side.runlog"
  python3 - "$S/config-$side/runs/index.json" >"$S/$side/index.raw" <<'PY'
import json, sys
raw = open(sys.argv[1]).read()
print("ends with ]\\n" if raw.endswith("]\n") else "ends otherwise")
for h in json.loads(raw):
    print(json.dumps(h))
PY
  mask $side "$S/$side/index.raw" | sort >"$S/$side.index"
done
compare runlog
compare index

# what the stand-in claude was told: argv and stdin, run by run
for side in bun rs; do
  mask $side "$S/$side/fake.log" >"$S/$side.fake"
done
compare fake

# what the stand-in codex and agy were told: argv and every JSON-RPC line
for side in bun rs; do
  mask $side "$S/$side/codex.log" >"$S/$side.codexfake"
  mask $side "$S/$side/agy.log" >"$S/$side.agyfake"
done
compare codexfake
compare agyfake

# the branch run's work item and landing record as written, and each
# copy's commits, branches and worktrees
for side in bun rs; do
  root="$S/root"
  [ $side = rs ] && root="$S/root-rs"
  {
    # a work item and a landing record are filed under ids each side mints:
    # read in the order their branches started
    python3 -c '
import glob, os, sys
cfg, origins = sys.argv[1:3]
order = [l.strip() for l in open(origins) if l.strip()] if os.path.exists(origins) else []
def place(path):
    text = os.path.basename(path) + open(path).read()
    return (min([n for n, o in enumerate(order) if o in text], default=len(order)), path)
for kind in ("work/*.json", "landing/runs/*.json"):
    for f in sorted(glob.glob(os.path.join(cfg, kind)), key=place):
        print(f)' "$S/config-$side" "$S/$side/origins" >"$S/$side.branchfiles"
    while read -r f; do
      [ -f "$f" ] || continue
      echo "== ${f#$S/config-$side/}"
      cat "$f"
      echo
    done <"$S/$side.branchfiles"
    echo "== git"
    git -C "$root/app" log --all --format='%H %P %s%d' | LC_ALL=C sort
    git -C "$root/app" branch --format='%(refname:short) %(objectname)' | LC_ALL=C sort
    git -C "$root/app" worktree list --porcelain | grep -v '^$'
    echo "== worktrees"
    (cd "$S/config-$side" && { find worktrees -maxdepth 2 -mindepth 2 -type d 2>/dev/null || true; } | LC_ALL=C sort)
  } >"$S/$side.branchstate.raw"
  mask $side "$S/$side.branchstate.raw" | python3 -c '
import re, sys
# git lists refs and worktrees by name, and the names hold ids each side
# mints: each list sorted now that the ids are masked, a commit line with
# its refs sorted too, a worktree kept whole
head, cut, rest = sys.stdin.read().partition("== git\n")
git, cut2, trees = rest.partition("== worktrees\n")
def blocks(text):
    out = []
    for line in text.split("\n"):
        if not line:
            continue
        line = re.sub(r"\(([^()]*)\)$", lambda m: "(" + ", ".join(sorted(m.group(1).split(", "))) + ")", line)
        if out and out[-1][0].startswith("worktree ") and re.match(r"(HEAD |branch |detached|bare|locked|prunable)", line):
            out[-1].append(line)
        else:
            out.append([line])
    return "".join("\n".join(b) + "\n" for b in sorted(out))
sys.stdout.write(head + cut + blocks(git) + cut2 + blocks(trees))' >"$S/$side.branchstate"
done
compare branchstate

# what the runs left under run-tools: nothing, on either server
for side in bun rs; do
  (cd "$S/config-$side" && { find run-tools -type f 2>/dev/null || true; } | LC_ALL=C sort) >"$S/$side.tools-end"
done
compare tools-end

# a wait that ran out on both servers compares the same and proves nothing
for side in bun rs; do
  if [ -s "$S/$side/timeouts" ]; then
    differ+=("timeouts on $side ($(tr '\n' ';' <"$S/$side/timeouts"))")
  fi
done

echo "run steps same: $same of $steps"
echo "not ported (501): ${#unported[@]} (${unported[*]})"
echo "content types same: $((ct_checked - ${#ct_differ[@]} - ${#ct_known[@]})) of $ct_checked"
echo "content types known to differ: ${#ct_known[@]} (${ct_known[*]-})"
if [ ${#ct_differ[@]} -gt 0 ]; then
  printf 'CONTENT TYPE DIFFERS: %s\n' "${ct_differ[@]}" >&2
fi
if [ ${#differ[@]} -gt 0 ]; then
  echo "DIFFERS: ${differ[*]}" >&2
  exit 1
fi
[ ${#ct_differ[@]} -eq 0 ] || exit 1
[ "${CANOPY_PARITY_KEEP:-}" = 1 ] && echo "bun on :$bp, canopy-server on :$rp"
exit 0
