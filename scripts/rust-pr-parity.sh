#!/usr/bin/env bash
# Exercise the PR watch end to end through a scratch Bun server and a scratch
# canopy-server side by side. The repository's fetch URL stays GitHub-shaped
# while its pushurl points at a local bare origin. A fake gh is first on PATH,
# so auth, creation, polling, rebase, merge and close never contact GitHub.
#
# Covered steps:
#   open boundary: auth-fail, create-fail, push-fail, concurrent draft open,
#                  work link/note, landing mark, drop/repeat refusals, gh args
#   live watch:    pr view poll, POST /api/prs/set (autoFix/autoMerge),
#                  POST /api/prs/rebase (clean rebase + lease push + moved refusal),
#                  auto-merge (repo view, pr merge, remote branch delete,
#                  worktree removal, landing forget, work item close),
#                  POST /api/prs/close (close, delete remote branch, unmark),
#                  restart adoption (strips stale rebasing/checking, polls live watch,
#                  capacity + run prune with a live PR watch).
#
# Responses, refs and selected records are compared byte-for-byte after only
# scratch paths and this run's millisecond clocks are masked. Set
# CANOPY_PARITY_KEEP=1 to retain the scratch directory and leave both servers
# running for inspection.
set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
bun=$(command -v bun)
server="$here/rust/target/debug/canopy-server"

# This is a debug parity check, intentionally not a release build.
(cd "$here/rust" && cargo build -q -p canopy-server)
t0=$(($(date +%s) * 1000))
[ -f "$here/dist/web/index.html" ] || (cd "$here" && bun run build >/dev/null)

S=$(mktemp -d "${TMPDIR:-/tmp}/canopy-pr-parity.XXXXXX")
S=$(cd "$S" && pwd -P)
pids=()
stop() {
  rm -f "$S/hold-bun" "$S/hold-rs" 2>/dev/null || true
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  rm -rf "$S"
}
if [ "${CANOPY_PARITY_KEEP:-}" = 1 ]; then
  trap 'echo "kept $S; stop with: kill ${pids[*]}"' EXIT
else
  trap stop EXIT
fi

mkdir -p "$S/bin" "$S/home"

# Keep each gh invocation as a JSON array, including the multiline PR body.
cat >"$S/bin/gh" <<'SH'
#!/bin/sh
set -eu
mode=$(cat "$FAKE_GH_MODE")
python3 - "$FAKE_GH_ARGS" "$mode" "$@" <<'PY'
import json
import sys

with open(sys.argv[1], "a", encoding="utf-8") as f:
    f.write(json.dumps([sys.argv[2], *sys.argv[3:]], separators=(",", ":")) + "\n")
PY
case "${1-} ${2-}" in
  "auth status")
    if [ "$mode" = auth-fail ]; then
      echo "not logged in" >&2
      exit 1
    fi
    echo "Logged in"
    ;;
  "pr create")
    if [ "$mode" = create-fail ]; then
      echo "create refused" >&2
      exit 1
    fi
    if [ "$mode" = close-me ]; then
      echo "https://github.com/scratch/pr/pull/8"
    elif [ "$mode" = merge-me ]; then
      echo "https://github.com/scratch/pr/pull/10"
    else
      echo "https://github.com/scratch/pr/pull/7"
    fi
    ;;
  "pr view")
    while [ -e "$FAKE_GH_HOLD_VIEW" ]; do sleep 0.05; done
    num="${3-7}"
    if [ -f "$FAKE_GH_VIEW_DIR/$num.json" ]; then
      cat "$FAKE_GH_VIEW_DIR/$num.json"
    else
      printf '%s\n' "{\"number\":$num,\"url\":\"https://github.com/scratch/pr/pull/$num\",\"state\":\"OPEN\",\"isDraft\":true,\"additions\":1,\"deletions\":0,\"changedFiles\":1,\"headRefOid\":\"0000000000000000000000000000000000000000\",\"mergeable\":\"MERGEABLE\",\"mergeStateStatus\":\"CLEAN\",\"reviewDecision\":\"\",\"latestReviews\":[],\"statusCheckRollup\":[],\"updatedAt\":\"2026-01-01T00:00:00Z\"}"
    fi
    ;;
  "repo view")
    printf '%s\n' '{"squashMergeAllowed":true,"mergeCommitAllowed":false,"rebaseMergeAllowed":false}'
    ;;
  "pr merge")
    num="${3-7}"
    python3 - "$FAKE_GH_VIEW_DIR/$num.json" <<'PY'
import json, pathlib, sys
p = pathlib.Path(sys.argv[1])
if p.exists():
    d = json.loads(p.read_text(encoding="utf-8"))
    d["state"] = "MERGED"
    p.write_text(json.dumps(d) + "\n", encoding="utf-8")
PY
    ;;
  "pr close")
    ;;
  "api repos/scratch/pr/pulls/"*)
    printf '%s\n' '[]'
    ;;
  *)
    echo "fake gh: unsupported command: $*" >&2
    exit 1
    ;;
esac
SH
chmod +x "$S/bin/gh"

cat >"$S/bin/fake-ssh" <<'SH'
#!/bin/sh
set -eu
case "${2-}" in
  git-upload-pack*) exec git-upload-pack "$FAKE_ORIGIN" ;;
  git-receive-pack*) exec git-receive-pack "$FAKE_ORIGIN" ;;
  *) echo "fake-ssh: unsupported command: $*" >&2; exit 1 ;;
esac
SH
chmod +x "$S/bin/fake-ssh"

path="$S/bin:$(dirname "$bun"):/usr/local/bin:/usr/bin:/bin"
found=$(env -i PATH="$path" sh -c 'command -v gh')
[ "$found" = "$S/bin/gh" ] || { echo "the scratch PATH did not select fake gh: $found" >&2; exit 1; }

pin=(GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
  GIT_AUTHOR_DATE=2026-01-01T00:00:00Z GIT_COMMITTER_DATE=2026-01-01T00:00:00Z)
gx() {
  local side=$1
  shift
  env GIT_CONFIG_GLOBAL="$S/gitconfig-$side" GIT_CONFIG_NOSYSTEM=1 "${pin[@]}" git "$@"
}

key_of() {
  python3 -c 'import hashlib, os, sys; p = sys.argv[1]; print((os.path.basename(p) or "repo") + "-" + hashlib.sha1(p.encode()).hexdigest()[:8])' "$1"
}

put() {
  mkdir -p "$(dirname "$1")"
  printf '%b' "$2" >"$1"
}

make_branch() {
  local side=$1 repo=$2 cfg=$3 key=$4 id=$5 branch=$6 file=$7 subject=$8 work=${9:-}
  local dir="$cfg/worktrees/$key/$id" run_id="r-$id" base work_field=""
  if [ -n "$work" ]; then work_field=",\"work\":\"$work\""; fi
  mkdir -p "$(dirname "$dir")"
  base=$(gx "$side" -C "$repo" rev-parse main)
  gx "$side" -C "$repo" worktree add -q -b "$branch" "$dir" main
  put "$dir/$file" "$subject\n"
  if [ "$id" = success ]; then put "$dir/.canopy/prs.json" '{"autoMerge":false}\n'; fi
  gx "$side" -C "$dir" add -A
  gx "$side" -C "$dir" commit -q -m "$subject"
  cat >"$cfg/landing/runs/b-$id.json" <<EOF
{"id":"b-$id","runId":"$run_id","repoId":"app","repoPath":"$repo","branch":"$branch","target":"main","base":"$base","dir":"$dir","note":"open the pull request","verb":"propose","harness":"claude","state":"ready"$work_field,"startedAt":1764300000000,"endedAt":1764300001000}
EOF
}

seed_side() {
  local side=$1 root="$S/root-$1" cfg="$S/config-$1" repo="$S/root-$1/app" origin="$S/origin-$1.git" key
  mkdir -p "$root" "$cfg/landing/runs" "$cfg/work" "$cfg/worktrees" "$S/views-$side"
  git init -q --bare "$origin"
  gx "$side" init -q -b main "$repo"
  gx "$side" -C "$repo" config user.name t
  gx "$side" -C "$repo" config user.email t@t
  put "$repo/a.txt" 'base\n'
  put "$repo/.canopy/prs.json" '{"autoMerge":true}\n'
  gx "$side" -C "$repo" add -A
  gx "$side" -C "$repo" commit -q -m base
  # The remote URL stays GitHub-shaped so remote get-url parses as scratch/pr,
  # while fake-ssh routes fetch and push directly to the local bare origin.
  gx "$side" -C "$repo" remote add origin git@github.com:scratch/pr.git
  FAKE_ORIGIN="$origin" GIT_SSH_COMMAND="$S/bin/fake-ssh" gx "$side" -C "$repo" push -q origin main
  gx "$side" -C "$repo" branch --set-upstream-to=origin/main main >/dev/null
  key=$(key_of "$repo")

  # A deterministic local rejection for the push-fail branch.
  cat >"$origin/hooks/pre-receive" <<'SH'
#!/bin/sh
while read -r old new ref; do
  case "$ref" in
    refs/heads/run/push-fail) echo "push rejected" >&2; exit 1 ;;
  esac
done
exit 0
SH
  chmod +x "$origin/hooks/pre-receive"

  make_branch "$side" "$repo" "$cfg" "$key" auth-fail run/auth-fail auth.txt auth
  make_branch "$side" "$repo" "$cfg" "$key" create-fail run/create-fail create.txt create
  make_branch "$side" "$repo" "$cfg" "$key" push-fail run/push-fail push.txt push
  make_branch "$side" "$repo" "$cfg" "$key" success run/success success.txt success w-test2345
  make_branch "$side" "$repo" "$cfg" "$key" merge-me run/merge-me merge.txt merge w-merge234
  make_branch "$side" "$repo" "$cfg" "$key" close-me run/close-me close.txt close

  # Valid pre-existing work items make PR link + note + close observable.
  put "$cfg/work/w-test2345.json" '{
  "id": "w-test2345",
  "title": "the pull request work",
  "repos": ["app"],
  "state": "review",
  "from": {"kind": "note"},
  "runs": ["r-success"],
  "branches": ["b-success"],
  "prs": [],
  "events": [],
  "notes": [],
  "createdAt": 1764300000000,
  "updatedAt": 1764300000000
}
'
  put "$cfg/work/w-merge234.json" '{
  "id": "w-merge234",
  "title": "auto merge work",
  "repos": ["app"],
  "state": "review",
  "from": {"kind": "note"},
  "runs": ["r-merge-me"],
  "branches": ["b-merge-me"],
  "prs": [],
  "events": [],
  "notes": [],
  "createdAt": 1764300000000,
  "updatedAt": 1764300000000
}
'
}

for side in bun rs; do seed_side "$side"; done

# The server processes inherit only this scratch environment: no user config,
# login, tmux, broker or live backend is in scope.
common=(HOME="$S/home" PATH="$path" SHELL=/bin/sh LANG=C.UTF-8 TZ=UTC
  GIT_CONFIG_NOSYSTEM=1 GIT_ALLOW_PROTOCOL=file:ssh GIT_SSH_COMMAND="$S/bin/fake-ssh"
  CANOPY_LOOPBACK_AUTH=1 CANOPY_PREVIEW_PORTS=0
  CANOPY_NO_DESKTOP=1 CANOPY_AGENT_SCAN=0 CANOPY_TAILCHAN_URL=off CANOPY_TMUX=0
  CANOPY_RUN_NAMES=0 "${pin[@]}")
free() {
  "$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);'
}
bp=$(free)
rp=$(free)
while [ "$bp" = "$rp" ]; do rp=$(free); done
[ "$bp" != 7850 ] && [ "$rp" != 7850 ] || { echo "a free port came back as 7850" >&2; exit 1; }

start_servers() {
  env -i "${common[@]}" GIT_CONFIG_GLOBAL="$S/gitconfig-bun" CANOPY_CONFIG_DIR="$S/config-bun" \
    FAKE_GH_MODE="$S/mode-bun" FAKE_GH_ARGS="$S/gh-bun.args" FAKE_GH_HOLD_VIEW="$S/hold-bun" \
    FAKE_GH_VIEW_DIR="$S/views-bun" FAKE_ORIGIN="$S/origin-bun.git" \
    "$bun" "$here/bin/canopy.ts" ui "$S/root-bun" --port "$bp" --no-open >"$S/bun.log" 2>&1 &
  bp_pid=$!
  pids+=("$bp_pid")
  env -i "${common[@]}" GIT_CONFIG_GLOBAL="$S/gitconfig-rs" CANOPY_CONFIG_DIR="$S/config-rs" \
    FAKE_GH_MODE="$S/mode-rs" FAKE_GH_ARGS="$S/gh-rs.args" FAKE_GH_HOLD_VIEW="$S/hold-rs" \
    FAKE_GH_VIEW_DIR="$S/views-rs" FAKE_ORIGIN="$S/origin-rs.git" \
    "$server" "$S/root-rs" --port "$rp" --web "$here/dist/web" >"$S/rs.log" 2>&1 &
  rp_pid=$!
  pids+=("$rp_pid")

  local up=0
  for _ in $(seq 1 120); do
    if curl -sf -o /dev/null "http://127.0.0.1:$bp/api/about" && curl -sf -o /dev/null "http://127.0.0.1:$rp/api/about"; then
      up=1
      break
    fi
    sleep 0.25
  done
  if [ "$up" = 0 ]; then
    echo "a server did not come up; logs in $S" >&2
    tail -20 "$S/bun.log" "$S/rs.log" >&2
    exit 1
  fi
}

echo idle >"$S/mode-bun"
echo idle >"$S/mode-rs"
touch "$S/hold-bun" "$S/hold-rs"
touch "$S/gh-bun.args" "$S/gh-rs.args"
start_servers

# Wait until the same five ready records have their local review facts before
# the first response is captured.
landing_ready() {
  curl -sf "http://127.0.0.1:$1/api/landing" | python3 -c 'import json,sys; r=json.load(sys.stdin).get("runs", []); raise SystemExit(0 if len(r) == 6 and all("review" in x for x in r) else 1)'
}
ready=0
for _ in $(seq 1 80); do
  if landing_ready "$bp" && landing_ready "$rp"; then ready=1; break; fi
  sleep 0.1
done
[ "$ready" = 1 ] || { echo "landing records did not settle" >&2; exit 1; }

# Drive one server through the open boundary and live PR lifecycle.
cat >"$S/drive.py" <<'PY'
import json
import os
import pathlib
import subprocess
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor

port, side, out, config, root, origin, mode_file, gh_args, hold_file, view_dir = sys.argv[1:]
out = pathlib.Path(out)
out.mkdir(parents=True, exist_ok=True)
view_dir = pathlib.Path(view_dir)
base = f"http://127.0.0.1:{port}"
repo = pathlib.Path(root) / "app"

def call(method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(base + path, data=data, method=method)
    if data is not None:
        req.add_header("content-type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            return r.status, r.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()

def step(name, method, path, body=None):
    code, text = call(method, path, body)
    (out / name).write_text(f"status {code}\n{text}\n", encoding="utf-8")
    return code, text

def mode(value):
    pathlib.Path(mode_file).write_text(value + "\n", encoding="utf-8")

def write_view(num, *, state="OPEN", draft=False, head="", merge_state="CLEAN", checks=None):
    d = {
        "number": num,
        "url": f"https://github.com/scratch/pr/pull/{num}",
        "state": state,
        "isDraft": draft,
        "additions": 1,
        "deletions": 0,
        "changedFiles": 1,
        "headRefOid": head,
        "mergeable": "MERGEABLE",
        "mergeStateStatus": merge_state,
        "reviewDecision": "",
        "latestReviews": [],
        "statusCheckRollup": checks or [],
        "updatedAt": "2026-01-01T00:00:00Z",
    }
    (view_dir / f"{num}.json").write_text(json.dumps(d) + "\n", encoding="utf-8")

def ref(branch):
    p = subprocess.run(["git", "--git-dir", origin, "rev-parse", "--verify", f"refs/heads/{branch}"], text=True, capture_output=True)
    return p.stdout.strip() if p.returncode == 0 else "-"

def git_env():
    e = dict(os.environ)
    e.update({
        "GIT_CONFIG_GLOBAL": str(pathlib.Path(config).parent / f"gitconfig-{side}"),
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_ALLOW_PROTOCOL": "file:ssh",
        "GIT_SSH_COMMAND": str(pathlib.Path(config).parent / "bin" / "fake-ssh"),
        "FAKE_ORIGIN": origin,
        "GIT_AUTHOR_NAME": "t",
        "GIT_AUTHOR_EMAIL": "t@t",
        "GIT_COMMITTER_NAME": "t",
        "GIT_COMMITTER_EMAIL": "t@t",
        "GIT_AUTHOR_DATE": "2026-01-01T00:00:00Z",
        "GIT_COMMITTER_DATE": "2026-01-01T00:00:00Z",
    })
    return e

def wait_for(pred, label, timeout=12):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        res = pred()
        if res is not None:
            return res
        time.sleep(0.05)
    raise RuntimeError(f"{side}: timed out waiting for {label}")

def prs_list():
    code, text = call("GET", "/api/prs")
    assert code == 200, (code, text)
    return json.loads(text)

def check_refs(watch):
    refs = {name: ref(f"run/{name}") for name in ("auth-fail", "create-fail", "push-fail", "success")}
    assert refs["auth-fail"] == refs["push-fail"] == "-", refs
    assert refs["create-fail"] != "-" and refs["success"] == watch["pushed"], refs
    (out / "refs").write_text(json.dumps(refs) + "\n", encoding="utf-8")

def wait_for_work():
    path = pathlib.Path(config) / "work" / "w-test2345.json"
    pr_path = pathlib.Path(config) / "prs" / "b-success.json"
    def ready():
        try:
            item = json.loads(path.read_text(encoding="utf-8"))
            watch = json.loads(pr_path.read_text(encoding="utf-8"))
            if item.get("prs") and item.get("notes") and watch.get("number") == 7:
                return True
        except (FileNotFoundError, json.JSONDecodeError):
            pass
        return None
    wait_for(ready, "linked work item")

# --- 1. Open boundary ---
step("baseline", "GET", "/api/landing")
mode("auth-fail")
code, _ = step("auth", "POST", "/api/prs/open", {"run": "b-auth-fail"})
assert code == 409, code
mode("create-fail")
code, _ = step("create", "POST", "/api/prs/open", {"run": "r-create-fail"})
assert code == 502, code
mode("push-fail")
code, _ = step("push", "POST", "/api/prs/open", {"run": "b-push-fail"})
assert code == 409, code
mode("success")

def concurrent(alias):
    return call("POST", "/api/prs/open", {"run": alias, "draft": True})

with ThreadPoolExecutor(max_workers=2) as pool:
    futures = [pool.submit(concurrent, alias) for alias in ("b-success", "r-success")]
    watch_path = pathlib.Path(config) / "prs" / "b-success.json"
    wait_for(lambda: watch_path.read_bytes() if watch_path.exists() else None, "initial watch")
    (out / "initial-watch").write_bytes(watch_path.read_bytes())
    answers = [future.result() for future in futures]
answers.sort(key=lambda x: (x[0], x[1]))
(out / "concurrent").write_text("".join(f"status {code}\n{text}\n" for code, text in answers), encoding="utf-8")
assert [code for code, _ in answers] == [201, 409], answers
watch = json.loads(answers[0][1])
assert watch["autoMerge"] is True, watch
wait_for_work()
code, _ = step("drop", "POST", "/api/landing/drop", {"id": "b-success"})
assert code == 409, code
code, _ = step("repeat", "POST", "/api/prs/open", {"run": "r-success", "draft": True})
assert code == 409, code
check_refs(watch)
step("landing", "GET", "/api/landing")
step("work", "GET", "/api/work/one?id=w-test2345")

# Snapshot initial records before live polling mutates b-success.json
init_rec = []
for subdir in ("landing/runs", "prs", "work"):
    p = pathlib.Path(config) / subdir
    if p.is_dir():
        for f in sorted(p.glob("*.json")):
            rel = f.relative_to(config).as_posix()
            content = (out / "initial-watch").read_text("utf-8") if rel == "prs/b-success.json" else f.read_text("utf-8")
            init_rec.append(f"--- {rel}\n{content}\n")
(out / "records").write_text("".join(init_rec), encoding="utf-8")

calls = [json.loads(line) for line in pathlib.Path(gh_args).read_text(encoding="utf-8").splitlines()]
creates = [c for c in calls if c[1:3] == ["pr", "create"]]
assert len(creates) == 2, creates
assert "--draft" not in creates[0] and "--draft" in creates[1], creates
for create, branch, title in zip(creates, ("run/create-fail", "run/success"), ("create", "success")):
    assert create[1:11] == ["pr", "create", "-R", "scratch/pr", "--head", branch, "--base", "main", "--title", title], create
    body = create[create.index("--body") + 1]
    assert "open the pull request" in body and "Opened by canopy from a branch run." in body, body
assert "Canopy-Work: w-test2345" in creates[1][creates[1].index("--body") + 1]
(out / "gh-args").write_text("\n".join(json.dumps(c, separators=(",", ":")) for c in creates) + "\n", encoding="utf-8")
auth = [c for c in calls if c[1:] == ["auth", "status"]]
assert len(auth) == 4, auth
(out / "gh-checks").write_text(json.dumps(auth) + "\n", encoding="utf-8")

# --- 2. Live polling, set, rebase, auto-merge ---
# Advance main on the bare origin so b-success is BEHIND, and configure fake gh
# to report BEHIND on the opened head (draft=true so autoMerge waits).
(repo / "upstream.txt").write_text("upstream\n", encoding="utf-8")
subprocess.run(["git", "-C", str(repo), "add", "-A"], check=True, env=git_env())
subprocess.run(["git", "-C", str(repo), "commit", "-q", "-m", "upstream"], check=True, env=git_env())
subprocess.run(["git", "-C", str(repo), "push", "-q", "origin", "main"], check=True, env=git_env())

write_view(7, state="OPEN", draft=True, head=watch["pushed"], merge_state="BEHIND")
pathlib.Path(hold_file).unlink(missing_ok=True)

# Turn autoMerge off while toggling so only manual rebase moves it; set() triggers an immediate tick.
code, text = step("set-off", "POST", "/api/prs/set", {"run": "b-success", "autoMerge": False})
assert code == 200, (code, text)

polled = wait_for(
    lambda: next((w for w in prs_list() if w["id"] == "b-success" and w.get("state", {}).get("mergeState") == "BEHIND"), None),
    "first live poll (BEHIND)",
)
step("prs-after-poll", "GET", "/api/prs")

# Rebase by hand: fetches origin/main, rebases, pushes with lease.
code, text = step("rebase-ok", "POST", "/api/prs/rebase", {"run": "b-success"})
assert code == 200, (code, text)
rebased = json.loads(text)
assert rebased["pushed"] != watch["pushed"], rebased
assert ref("run/success") == rebased["pushed"]
# Calling rebase again while GitHub still reports the old head is refused (409).
code, _ = step("rebase-moved", "POST", "/api/prs/rebase", {"run": "b-success"})
assert code == 409, code

# Now GitHub sees the rebased head, non-draft, CLEAN, passing check.
# Because b-success touches .canopy/prs.json, auto-merge's screen() holds it for approval!
write_view(
    7,
    state="OPEN",
    draft=False,
    head=rebased["pushed"],
    merge_state="CLEAN",
    checks=[{"__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS"}],
)
code, text = step("set-merge-screen", "POST", "/api/prs/set", {"run": "b-success", "autoMerge": True})
assert code == 200, (code, text)
wait_for(
    lambda: next((w for w in prs_list() if w["id"] == "b-success" and w.get("approve", {}).get("head") == rebased["pushed"]), None),
    "screen hold on sensitive file",
)
step("prs-after-screen", "GET", "/api/prs")

# Open a clean branch (b-merge-me, touching only merge.txt): autoMerge starts true
# from main's .canopy/prs.json, so once polled CLEAN with passing checks it merges!
mode("merge-me")
code, text = step("open-merge-me", "POST", "/api/prs/open", {"run": "b-merge-me"})
assert code == 201, (code, text)
merge_watch = json.loads(text)
write_view(
    10,
    state="OPEN",
    draft=False,
    head=merge_watch["pushed"],
    merge_state="CLEAN",
    checks=[{"__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS"}],
)
# Trigger an immediate tick via set
code, text = step("set-merge", "POST", "/api/prs/set", {"run": "b-merge-me", "autoMerge": True})
assert code == 200, (code, text)

wait_for(
    lambda: next((w for w in prs_list() if w["id"] == "b-merge-me" and w.get("state", {}).get("status") == "merged"), None),
    "auto-merge",
)
# Wait for work item to close as landed and landing record to be forgotten.
wait_for(
    lambda: True
    if not pathlib.Path(merge_watch["dir"]).exists()
    and not (pathlib.Path(config) / "landing" / "runs" / "b-merge-me.json").exists()
    and json.loads(call("GET", "/api/work/one?id=w-merge234")[1]).get("state") == "landed"
    else None,
    "post-merge cleanup",
)
step("prs-after-merge", "GET", "/api/prs")
step("work-after-merge", "GET", "/api/work/one?id=w-merge234")
step("landing-after-merge", "GET", "/api/landing")
assert ref("run/merge-me") == "-", "merged remote branch should be deleted"
assert not pathlib.Path(merge_watch["dir"]).exists(), "merged worktree should be removed"

# --- 3. Open + close a second PR ---
mode("close-me")
code, text = step("open-close-me", "POST", "/api/prs/open", {"run": "b-close-me"})
assert code == 201, (code, text)
close_watch = json.loads(text)
write_view(8, state="OPEN", draft=False, head=close_watch["pushed"], merge_state="CLEAN")
# Trigger poll via set(autoFix: true) which also exercises the comments read.
code, text = step("set-autofix", "POST", "/api/prs/set", {"run": "b-close-me", "autoFix": True})
assert code == 200, (code, text)
wait_for(
    lambda: next((w for w in prs_list() if w["id"] == "b-close-me" and w.get("state", {}).get("number") == 8), None),
    "close-me poll",
)
step("prs-before-close", "GET", "/api/prs")
step("capacity-with-live-pr", "GET", "/api/capacity")
step("prune-with-live-pr", "POST", "/api/runs/prune")

code, text = step("close-pr", "POST", "/api/prs/close", {"run": "b-close-me"})
assert code == 200, (code, text)
assert ref("run/close-me") == "-", "closed remote branch should be deleted"
assert pathlib.Path(close_watch["dir"]).exists(), "closed PR keeps worktree"
step("prs-after-close", "GET", "/api/prs")
step("landing-after-close", "GET", "/api/landing")
PY

for side in bun rs; do
  port=$bp
  [ "$side" = rs ] && port=$rp
  python3 "$S/drive.py" "$port" "$side" "$S/$side" "$S/config-$side" "$S/root-$side" "$S/origin-$side.git" "$S/mode-$side" "$S/gh-$side.args" "$S/hold-$side" "$S/views-$side"
done

# --- 4. Restart adoption with a live watch + stale rebasing marker ---
kill "$bp_pid" "$rp_pid" 2>/dev/null || true
wait "$bp_pid" "$rp_pid" 2>/dev/null || true
pids=()

for side in bun rs; do
  cfg="$S/config-$side"
  repo="$S/root-$side/app"
  head=$(gx "$side" -C "$repo" rev-parse main)
  cat >"$S/views-$side/9.json" <<EOF
{"number":9,"url":"https://github.com/scratch/pr/pull/9","state":"OPEN","isDraft":false,"additions":1,"deletions":0,"changedFiles":1,"headRefOid":"$head","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","reviewDecision":"","latestReviews":[],"statusCheckRollup":[],"updatedAt":"2026-01-01T00:00:00Z"}
EOF
  cat >"$cfg/prs/b-adopted.json" <<EOF
{"id":"b-adopted","runId":"r-adopted","repoId":"app","repoPath":"$repo","branch":"run/adopted","target":"main","dir":"$cfg/worktrees/adopted","note":"adopted watch","slug":"scratch/pr","remote":"origin","number":9,"url":"https://github.com/scratch/pr/pull/9","autoFix":false,"autoMerge":false,"pushed":"$head","attempts":{},"seenComment":0,"openedAt":1764300009000,"updatedAt":1764300009000,"rebasing":{"from":"$head"}}
EOF
done

start_servers

cat >"$S/drive_restart.py" <<'PY'
import json
import pathlib
import sys
import time
import urllib.request

port, side, out = sys.argv[1:]
out = pathlib.Path(out)
base = f"http://127.0.0.1:{port}"

def get(path):
    with urllib.request.urlopen(base + path, timeout=20) as r:
        return r.status, r.read().decode()

# Wait for the 5-second poll loop to read the adopted live watch (PR #9).
deadline = time.monotonic() + 15
while time.monotonic() < deadline:
    code, text = get("/api/prs")
    if code == 200:
        watches = json.loads(text)
        adopted = next((w for w in watches if w["id"] == "b-adopted"), None)
        if adopted and adopted.get("state", {}).get("number") == 9 and "rebasing" not in adopted:
            (out / "prs-after-restart").write_text(f"status {code}\n{text}\n", encoding="utf-8")
            break
    time.sleep(0.1)
else:
    raise RuntimeError(f"{side}: adopted PR #9 was not polled after restart")
PY

for side in bun rs; do
  port=$bp
  [ "$side" = rs ] && port=$rp
  python3 "$S/drive_restart.py" "$port" "$side" "$S/$side"
done

cat >"$S/mask.py" <<'PY'
import os
import re
import sys

_, t0, path = sys.argv[1:]
text = open(path, encoding="utf-8", errors="replace").read()
scratch = os.environ["PARITY_S"]
for token in ("root", "config", "origin"):
    text = text.replace(f"{scratch}/{token}-rs", f"{scratch}/{token}-bun")
text = text.replace(os.environ["PARITY_KEY_RS"], os.environ["PARITY_KEY_BUN"])

def clock(m):
    n = int(float(m.group(0)))
    return "<ms>" if int(t0) <= n <= int(t0) + 7_200_000 else m.group(0)

text = re.sub(r"(?<![0-9.])[0-9]{13}(?:\.[0-9]+)?(?![0-9])", clock, text)
sys.stdout.write(text)
PY
export PARITY_S="$S"
export PARITY_KEY_BUN="$(key_of "$S/root-bun/app")"
export PARITY_KEY_RS="$(key_of "$S/root-rs/app")"
mask() { python3 "$S/mask.py" "$1" "$t0" "$2"; }

same=0
different=()
compare() {
  local name=$1
  mask bun "$S/bun/$name" >"$S/bun.$name.masked"
  mask rs "$S/rs/$name" >"$S/rs.$name.masked"
  if diff -q "$S/bun.$name.masked" "$S/rs.$name.masked" >/dev/null; then
    same=$((same + 1))
  else
    different+=("$name")
    echo "--- $name differs ---" >&2
    diff -u "$S/bun.$name.masked" "$S/rs.$name.masked" | head -80 >&2 || true
  fi
}
steps=(
  baseline auth create push concurrent drop repeat landing work refs records gh-checks gh-args
  set-off prs-after-poll rebase-ok rebase-moved set-merge-screen prs-after-screen
  open-merge-me set-merge prs-after-merge work-after-merge landing-after-merge
  open-close-me set-autofix prs-before-close capacity-with-live-pr
  prune-with-live-pr close-pr prs-after-close landing-after-close prs-after-restart
)
for name in "${steps[@]}"; do
  compare "$name"
done

if [ "${#different[@]}" -gt 0 ]; then
  echo "PR parity differs in: ${different[*]}" >&2
  echo "scratch: $S" >&2
  exit 1
fi
echo "pr steps same: $same of ${#steps[@]}"
