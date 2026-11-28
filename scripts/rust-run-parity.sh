#!/usr/bin/env bash
# Drives runs through a scratch Bun server and a scratch canopy-server side
# by side and diffs what each did: every answer, the run frames each event
# stream heard, the run log each wrote (run.json, the wire, index.json) and
# what the stand-in claude was told (its argv and every line on its stdin).
# Exits 1 when canopy-server did something other than what the Bun server
# did; a step it answers 501 is listed and passes.
#
# Each server gets a copy of one seeded config dir, a copy of one scan root
# (one git repo, app, copied whole so both hold the same commits) and a
# PATH of a scratch bin folder, /usr/local/bin,
# /usr/bin and /bin, where the scratch bin's `claude` runs
# src/core/testdata/fake-claude.ts under bun, in the FAKE_CLAUDE_MODE the
# file `mode` names at the moment it starts, logging to the server's own
# FAKE_CLAUDE_LOG. The script checks that `which -a` finds only that
# claude, and no codex or agy, before either server starts. Both run under
# env -i with a scratch HOME, no tmux and no broker, on free ports; neither
# touches ~/.config/canopy or port 7850. The stand-in refuses the namer's
# call (its --no-session-persistence), so no run takes a model's name.
#
# The same steps run on the Bun server first, then on canopy-server: a job
# whose permission prompt is answered (and answered again, and one it never
# asked), a chat with a second message, an interrupt of a chat's reply, a
# stop while a prompt waits, a chat named by hand before and after its first
# message, a CLI that dies, the plan's usage limit, a plan approved, a side
# question beside a chat with another model picked for it, the refusals of
# every route, a dismiss, the lists live and kept, an export, and
# canopy-rs's `runs` verbs (ls, the kept list, show, export, name, say,
# stop). Last, canopy-rs's `canopy run` starts a branch run on each server:
# its answer, its record and work item, its end, its dismissal, and each
# copy's branches and worktrees after it.
#
# Run ids, which each side mints, are masked in order of their start, and
# so are a branch's id and its work item's; clocks this run made are
# masked; canopy-server's config dir, scan root, repo key and fake log are
# named as the Bun server's. The wire's tick lines, which mark a quiet
# of 250 ms and so follow the machine's load, are left out of its diff.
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

mkdir -p "$S/root" "$S/home" "$S/seed" "$S/bin" "$S/bun" "$S/rs"
git init -q -b main "$S/root/app"
git -C "$S/root/app" -c user.name=t -c user.email=t@t commit -q --allow-empty -m first
cp -a "$S/root" "$S/root-rs"
key_of() { python3 -c 'import hashlib, os, sys; p = sys.argv[1]; print((os.path.basename(p) or "repo") + "-" + hashlib.sha1(p.encode()).hexdigest()[:8])' "$1"; }
KB=$(key_of "$S/root/app")
KR=$(key_of "$S/root-rs/app")
export KB KR
printf '{"self": "scratch"}\n' >"$S/seed/config.json"
cp -r "$S/seed" "$S/config-bun"
cp -r "$S/seed" "$S/config-rs"
echo job >"$S/mode"
cat >"$S/bin/claude" <<SH
#!/bin/sh
for a in "\$@"; do [ "\$a" = --no-session-persistence ] && exit 1; done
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
  CANOPY_TAILCHAN_URL=off CANOPY_TMUX=0
  FAKE_STEER_MS=5000 FAKE_STEER_NEXT_MS=100)
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-bun" FAKE_CLAUDE_LOG="$S/bun/fake.log" \
  "$bun" "$here/bin/canopy.ts" ui "$S/root" --port "$bp" --no-open >"$S/bun.log" 2>&1 &
pids+=($!)
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-rs" FAKE_CLAUDE_LOG="$S/rs/fake.log" \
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
import json, os, subprocess, sys, time, urllib.request, urllib.error
port, out, mode_file, cli, cli_home = sys.argv[1:6]
base = f"http://127.0.0.1:{port}"
ids = []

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

def start(name, body, m):
    mode(m)
    code, run = step(name, "POST", "/api/repos/run?id=app", body)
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

def snap(name, rid):
    step(name, "GET", f"/api/runs/{rid}")

def runs_cli(name, *args):
    env = {"HOME": cli_home, "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "TZ": os.environ.get("TZ", "UTC"),
           "CANOPY_CONFIG_DIR": os.path.join(cli_home, "config")}
    p = subprocess.run([cli, *args, "--backend", base], env=env, capture_output=True, text=True, timeout=60)
    with open(os.path.join(out, "cli-" + name), "w") as f:
        f.write(p.stdout + "--- stderr\n" + p.stderr + f"--- exit {p.returncode}\n")

step("list-empty", "GET", "/api/runs")
step("kept-empty", "GET", "/api/runs?kept=1")

# a job: two prompts at once, the second taken back; the first answered
job = start("job-start", {"action": "ask", "note": "do the thing"}, "job")
wait(job, lambda r: r["status"] == "waiting", "the prompt")
wait(job, said("denied: rm x"), "the withdrawn prompt's note")
snap("job-waiting", job)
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
step("chat-stop", "POST", "/api/runs/stop", {"id": chat})
wait(chat, done, "the chat's end")
time.sleep(0.5)
snap("chat-done", chat)

# an interrupt of a chat's reply; the chat waits again
steer = start("int-start", {"action": "chat", "note": "hello"}, "steer")
wait(steer, lambda r: any((x.get("text") or "").startswith("working on:") for x in r["steps"]), "the reply")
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
if text.startswith("status "):
    head, _, body = text.partition("\n")
    try:
        text = head + "\n" + json.dumps(json.loads(body), indent=1, sort_keys=True, ensure_ascii=False) + "\n"
    except Exception:
        pass
text = text.replace("/config-rs", "/config-bun").replace(f"{S}/rs/", f"{S}/bun/")
# a kept record redacts the repo's name, so the key's hash goes on its own
kb, kr = os.environ["KB"].rsplit("-", 1)[1], os.environ["KR"].rsplit("-", 1)[1]
text = text.replace("/root-rs/", "/root/").replace(f"{S}/root-rs", f"{S}/root").replace(kr, kb)
for n, i in enumerate(ids, 1):
    text = text.replace(i, f"<run{n}>")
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

# each step's answer
for f in $(ls "$S/bun" | grep -v -e '^ids$' -e '^origins$' -e '^events$' -e '^fake.log$'); do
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
      stat -c '%a %n' "$dir" "$dir"/* 2>/dev/null | sed "s#$dir#.#" || true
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

# the branch run's work item and landing record as written, and each
# copy's commits, branches and worktrees
for side in bun rs; do
  root="$S/root"
  [ $side = rs ] && root="$S/root-rs"
  {
    for f in "$S/config-$side"/work/*.json "$S/config-$side"/landing/runs/*.json; do
      [ -f "$f" ] || continue
      echo "== ${f#$S/config-$side/}"
      cat "$f"
      echo
    done
    echo "== git"
    git -C "$root/app" log --all --format='%H %P %s%d' | LC_ALL=C sort
    git -C "$root/app" branch --format='%(refname:short) %(objectname)' | LC_ALL=C sort
    git -C "$root/app" worktree list --porcelain | grep -v '^$'
    echo "== worktrees"
    (cd "$S/config-$side" && { find worktrees -maxdepth 2 -mindepth 2 -type d 2>/dev/null || true; } | LC_ALL=C sort)
  } >"$S/$side.branchstate.raw"
  mask $side "$S/$side.branchstate.raw" >"$S/$side.branchstate"
done
compare branchstate

echo "run steps same: $same of $steps"
echo "not ported (501): ${#unported[@]} (${unported[*]})"
if [ ${#differ[@]} -gt 0 ]; then
  echo "DIFFERS: ${differ[*]}" >&2
  exit 1
fi
[ "${CANOPY_PARITY_KEEP:-}" = 1 ] && echo "bun on :$bp, canopy-server on :$rp"
exit 0
