#!/usr/bin/env bash
# The trigger engine's writes, on a scratch Bun server and a scratch
# canopy-server side by side, each on a free port with its own copy of one
# seeded config dir and the same scan root. Every step makes the same
# request to both and compares the status, the headers a page reads and
# the answer; after the steps, the two triggers/events.json files byte for
# byte and the triggers frames each stream heard. Exits 1 when any step
# differs.
#
# What runs: rules created, edited and deleted in triggers.json by hand
# (the only way a rule changes), each read back through GET /api/triggers;
# the hooks of every service (refusals, skips, ignored issues recorded,
# a known issue's count bumped); fires that refuse or pass every repo over;
# polls that refuse or find no repo; stop (a pause: no run to take off, a
# run and a flow neither server holds), resume, retry and dismiss with
# their refusals; the Linear app's install up to the code trade; and the
# queued event the start takes back on a repo that is gone. A second pair
# of servers starts on a config dir whose flows lock a live process holds,
# so neither keeps the records: the reads and refusals of a server
# without the lock.
#
# Nothing above starts a run, a flow or a call to an outside service:
# every step stops before the engine's start, and every schedule and poll
# runs on 29 February. Both servers run under env -i with a scratch HOME and
# a PATH whose claude, codex and agy are fakes that only exit 1, with
# CANOPY_TMUX=0 and CANOPY_TAILCHAN_URL=off; neither takes port 7850.
#
# A third pair fires through the engine's start, with `claude` on its PATH
# the stand-in src/core/testdata/fake-claude.ts in chat mode: the rules'
# problems, a fire refused for a workflow that asks, one whose step's
# profile this backend has not got, and the fires that cut a branch (a
# run, a flow, a schedule's of each, two of them opening a PR once ready),
# each event file and its frames.
#
#   bash scripts/rust-trigger-parity.sh
#
# CANOPY_PARITY_KEEP=1 keeps the scratch dir (bun.<step>, rs.<step>, logs)
# and leaves the servers running.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
bun=$(command -v bun)
server="$here/rust/target/debug/canopy-server"
(cd "$here/rust" && cargo build -q -p canopy-server)
# the clocks this run makes are masked, from a minute before it starts: a
# schedule fire's time is its minute, cut down
t0=$((($(date +%s) - 60) * 1000))
[ -f "$here/dist/web/index.html" ] || (cd "$here" && bun run build >/dev/null)

S=$(mktemp -d "${TMPDIR:-/tmp}/canopy-trigger-parity.XXXXXX")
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

# fakes for every harness a run could start, so none of the real ones answer
mkdir -p "$S/bin" "$S/home" "$S/root" "$S/seed/triggers"
for h in claude codex agy; do
  printf '#!/bin/sh\necho "%s: a fake for the trigger parity script" >&2\nexit 1\n' "$h" >"$S/bin/$h"
  chmod +x "$S/bin/$h"
done
path="$S/bin:/usr/local/bin:/usr/bin:/bin"
for h in claude codex agy; do
  found=$(env PATH="$path" which -a "$h")
  if [ "$found" != "$S/bin/$h" ]; then
    echo "a real $h is on the scratch PATH: $found" >&2
    exit 1
  fi
done

for r in app web gh-fixture fj-fixture; do
  git init -q -b main "$S/root/$r"
  git -C "$S/root/$r" -c user.name=t -c user.email=t@t commit -q --allow-empty -m first
done
cat >"$S/seed/triggers.json" <<'JSON'
{"rules": [
 {"name": "shop", "repo": "app", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET", "ignore": ["ResizeObserver loop"]},
 {"name": "lin", "source": "linear", "repo": "web", "secretEnv": "CANOPY_TRIGGER_LIN_SECRET", "clientId": "cid-1", "clientSecretEnv": "CANOPY_TRIGGER_LIN_APP"},
 {"name": "linorg", "source": "linear", "repo": "web", "secretEnv": "CANOPY_TRIGGER_LIN_SECRET", "organization": "org-1"},
 {"name": "gh", "source": "github", "repo": "app", "secretEnv": "CANOPY_TRIGGER_GH_SECRET", "labels": ["Canopy"]},
 {"name": "fj", "source": "forgejo", "repo": "web", "api": "https://git.example.com", "secretEnv": "CANOPY_TRIGGER_FJ_SECRET"},
 {"name": "fjgone", "source": "forgejo", "repo": "nope", "api": "https://git.example.com", "poll": "0 0 29 2 *"},
 {"name": "nightly", "source": "schedule", "repo": "app", "cron": "0 0 29 2 *"},
 {"name": "weekly", "source": "schedule", "repo": "web", "cron": "0 0 29 2 *", "workflow": "nope-flow"},
 {"name": "badflow", "repo": "app", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET", "workflow": "nope-flow"},
 {"name": "norepo", "repo": "nope", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET"},
 {"name": "unset", "repo": "app", "secretEnv": "CANOPY_TRIGGER_UNSET"}]}
JSON
ev() { printf '{"rule": "%s", "source": "%s", "service": "%s", "note": "n", "count": 1, %s}' "$1" "$2" "$2" "$3"; }
{
  echo '{"events": ['
  ev shop sentry '"id": "seed-rev", "key": "4242", "short": "SHOP-1A", "title": "TypeError: boom", "repoId": "app", "workflow": "sentry-fix", "land": "pr", "status": "review", "runId": "r-old", "branch": "br-old", "pr": {"number": 12, "url": "https://example.com/pr/12"}, "firstAt": 1764300000000, "lastAt": 1764300009000'
  echo ','
  ev shop sentry '"id": "seed-reb", "key": "5555", "title": "rebasing", "repoId": "app", "workflow": "sentry-fix", "status": "rebasing", "runId": "r-reb", "branch": "br-reb", "pr": {"number": 13, "url": "https://example.com/pr/13"}, "firstAt": 1764300000000, "lastAt": 1764300008000'
  echo ','
  ev shop sentry '"id": "seed-reb2", "key": "5556", "title": "rebasing, no run", "repoId": "app", "workflow": "sentry-fix", "status": "rebasing", "branch": "br-reb2", "firstAt": 1764300000000, "lastAt": 1764300007000'
  echo ','
  ev lin linear '"id": "seed-conf", "key": "L-2", "short": "ENG-2", "title": "a conflict", "repoId": "web", "workflow": "linear-issue", "status": "conflict", "flowId": "f-conf01", "branch": "br-conf", "firstAt": 1764300000000, "lastAt": 1764300006000'
  echo ','
  ev nightly schedule '"id": "seed-sched", "key": "app@2023-06-01T00:00:00.000Z", "short": "2023-06-01", "title": "spec-converge on app, 2023-06-01", "repoId": "app", "workflow": "spec-converge", "land": "queue", "status": "review", "branch": "br-s", "pr": {"number": 3, "url": "https://example.com/pr/3"}, "firstAt": 1685577600000, "lastAt": 1764300005000'
  echo ','
  ev gh github '"id": "seed-gh7", "key": "7", "short": "#7", "title": "an issue", "repoId": "app", "workflow": "issue-fix", "land": "pr", "status": "ready", "branch": "br-gh7", "firstAt": 1764300000000, "lastAt": 1764300004000'
  echo ','
  ev fj forgejo '"id": "seed-fj9", "key": "9", "short": "#9", "title": "a failed one", "repoId": "web", "workflow": "issue-fix", "status": "failed", "reason": "the run failed", "endedAt": 1764300003000, "firstAt": 1764300000000, "lastAt": 1764300003000'
  echo ','
  ev fj forgejo '"id": "seed-merged", "key": "10", "short": "#10", "title": "merged", "repoId": "web", "workflow": "issue-fix", "status": "merged", "endedAt": 1764200000000, "firstAt": 1764200000000, "lastAt": 1764200000000'
  echo ','
  ev shop sentry '"id": "seed-failgone", "key": "66", "title": "failed on a repo that is gone", "repoId": "gone", "workflow": "sentry-fix", "status": "failed", "reason": "x", "endedAt": 1764300002000, "firstAt": 1764300000000, "lastAt": 1764300002000'
  echo ','
  ev shop sentry '"id": "seed-stopped", "key": "67", "title": "stopped with no branch", "repoId": "app", "workflow": "sentry-fix", "status": "stopped", "reason": "stopped before it finished", "firstAt": 1764300000000, "lastAt": 1764300001500'
  echo ','
  ev shop manual '"id": "seed-queuegone", "key": "manual-x", "title": "queued on a repo that is gone", "repoId": "gone", "workflow": "sentry-fix", "status": "queued", "firstAt": 1764300000000, "lastAt": 1764300001000, "count": 2.0'
  echo ']}'
} >"$S/seed/triggers/events.json"
# Complete an install through a local token and GraphQL server. A request
# with any other credentials, code or operation fails the comparison.
cat >"$S/linear-fixture.js" <<'JS'
import { appendFileSync } from "node:fs";
const fixture = Bun.serve({
  hostname: "127.0.0.1", port: 0,
  async fetch(req) {
    const path = new URL(req.url).pathname;
    const broker = /^\/(bun|rs)\/v1\/(.*)$/.exec(path);
    if (broker) {
      if (req.method === "POST" && broker[2] === "messages") {
        const body = await req.json();
        const capture = body.body?.startsWith("[digest]") ? "ranger-dm"
          : body.body?.startsWith("[wake ") ? "ranger-wake" : null;
        if (capture) {
          appendFileSync(process.argv[4] + "/" + broker[1] + "." + capture,
            JSON.stringify({ as: req.headers.get("x-tailchan-as"), ...body }) + "\n");
        }
        return Response.json({ id: 1, channel: "@guide", handle: "canopy", node: "fixture", kind: "text", body: body.body, ts: 1 });
      }
      return Response.json(req.method === "GET" ? [] : {});
    }
    if (req.method === "GET" && path === "/api/v1/repos/demo/fj-fixture/issues"
      && new URL(req.url).searchParams.get("labels") === "fixture" && req.headers.get("authorization") === "token local-token") {
      appendFileSync(process.argv[3], "list\n");
      return Response.json([]);
    }
    if (req.method === "POST" && path === "/oauth/token") {
      const form = new URLSearchParams(await req.text());
      if (form.get("grant_type") === "authorization_code" && form.get("client_id") === "local-client"
        && form.get("client_secret") === "local-secret" && form.get("code") === "local-code") {
        return Response.json({ access_token: "local-grant" });
      }
    }
    if (req.method === "POST" && path === "/graphql" && req.headers.get("authorization") === "Bearer local-grant"
      && (await req.json()).query === "query { viewer { id name } organization { id name urlKey } }") {
      return Response.json({ data: { viewer: { id: "viewer", name: "Fixture App" }, organization: { id: "local-org", name: "Fixture Workspace" } } });
    }
    return new Response(null, { status: 400 });
  }
});
await Bun.write(process.argv[2], String(fixture.port));
JS
"$bun" "$S/linear-fixture.js" "$S/linear-port" "$S/fj-calls" "$S" >"$S/linear-fixture.log" 2>&1 &
pids+=($!)
for _ in $(seq 1 100); do [ ! -s "$S/linear-port" ] || break; sleep 0.05; done
git -C "$S/root/gh-fixture" config protocol.allow never
git -C "$S/root/gh-fixture" remote add origin https://github.com/demo/gh-fixture.git
git -C "$S/root/fj-fixture" config protocol.allow never
git -C "$S/root/fj-fixture" remote add origin "http://127.0.0.1:$(cat "$S/linear-port")/demo/fj-fixture.git"
cat >"$S/bin/gh" <<'SH'
#!/bin/sh
case "$*" in
  "issue list -R demo/gh-fixture --label fixture --state open --search sort:created-asc --limit 500 --json number,title,body,url,labels,createdAt")
    echo list >>"$HOME/gh-calls"
    echo '[]'
    ;;
  *) exit 1 ;;
esac
SH
chmod +x "$S/bin/gh"
python3 - "$S/seed/triggers.json" "$S/linear-port" <<'PYTHON'
import json, pathlib, sys
rules = pathlib.Path(sys.argv[1])
config = json.loads(rules.read_text())
port = int(pathlib.Path(sys.argv[2]).read_text())
config["rules"].append({"name":"local-linear","repo":"web","source":"linear","secretEnv":"CANOPY_TRIGGER_LIN_SECRET",
                        "clientId":"local-client","clientSecretEnv":"CANOPY_TRIGGER_LOCAL_APP","api":f"http://127.0.0.1:{port}"})
config["rules"].extend([
    {"name":"local-github","repo":"gh-fixture","source":"github","secretEnv":"CANOPY_TRIGGER_GH_SECRET","labels":["fixture"]},
    {"name":"local-forgejo","repo":"fj-fixture","source":"forgejo","secretEnv":"CANOPY_TRIGGER_FJ_SECRET","labels":["fixture"],
     "tokenEnv":"CANOPY_TRIGGER_LOCAL_FORGE","api":f"http://127.0.0.1:{port}"}
])
rules.write_text(json.dumps(config))
PYTHON
for side in bun rs; do cp -R "$S/seed" "$S/config-$side"; done

free() { "$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);'; }
zone=Asia/Tokyo
common=(HOME="$S/home" PATH="$path" GIT_ALLOW_PROTOCOL=file CANOPY_TRIGGER_LOCAL_FORGE=local-token SHELL=/bin/bash LANG=C.UTF-8 TZ=$zone
  CANOPY_LOOPBACK_AUTH=1 CANOPY_PREVIEW_PORTS=0 CANOPY_NO_DESKTOP=1 CANOPY_AGENT_SCAN=0 CANOPY_TAILCHAN_URL=off CANOPY_TMUX=0
  CANOPY_TRIGGER_LOCAL_APP=local-secret CANOPY_TRIGGER_SHOP_SECRET=s3cret CANOPY_TRIGGER_LIN_SECRET=l1n CANOPY_TRIGGER_GH_SECRET=g1t CANOPY_TRIGGER_FJ_SECRET=fj0)
# start <tag>: a Bun server and a canopy-server on config-bun<tag> and
# config-rs<tag>; their ports land in bp and rp
start() {
  local bun_broker=off rs_broker=off tmux=0
  if [ -n "${2:-}" ]; then
    bun_broker="$2/bun"
    rs_broker="$2/rs"
    tmux=1
  fi
  bp=$(free)
  rp=$(free)
  if [ "$bp" = 7850 ] || [ "$rp" = 7850 ]; then
    echo "a free port came back as 7850" >&2
    exit 1
  fi
  env -i "${common[@]}" CANOPY_TMUX="$tmux" CANOPY_TAILCHAN_URL="$bun_broker" CANOPY_CONFIG_DIR="$S/config-bun$1" \
    "$bun" "$here/bin/canopy.ts" ui "$S/root" --port "$bp" --no-open >"$S/bun$1.log" 2>&1 &
  pids+=($!)
  env -i "${common[@]}" CANOPY_TMUX="$tmux" CANOPY_TAILCHAN_URL="$rs_broker" CANOPY_CONFIG_DIR="$S/config-rs$1" \
    "$server" "$S/root" --port "$rp" --web "$here/dist/web" >"$S/rs$1.log" 2>&1 &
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
    tail -5 "$S/bun$1.log" "$S/rs$1.log" >&2
    exit 1
  fi
}
start ""
for side in bun rs; do
  port=$bp
  [ $side = rs ] && port=$rp
  curl -sN "http://127.0.0.1:$port/api/events" >"$S/$side.events" 2>/dev/null &
  pids+=($!)
done
# the first scan, the start's pump and its write settle; frames before
# this mark are the start's, which a stream may or may not have caught
sleep 5
for side in bun rs; do wc -l <"$S/$side.events" >"$S/$side.mark"; done

# mask.py <file>: the text with each random event id (8 hex digits, quoted)
# as <id>, each work item's id as <work1>, <work2> and on in the order the
# file names them, a branch run's worktree folder as <tree>, each install
# state as <state>, the port in an install's way back, each clock this run
# made as <ms>, a flow's time at work as <dur>, and canopy-server's config
# dir named as the Bun server's.
cat >"$S/mask.py" <<'PY'
import re, sys
t0 = int(sys.argv[1])
text = open(sys.argv[2], encoding="utf-8", errors="replace").read().replace("/config-rs", "/config-bun")
text = re.sub(r'"[0-9a-f]{8}"', '"<id>"', text)
works = []
def work(m):
    if m.group(0) not in works:
        works.append(m.group(0))
    return f"<work{works.index(m.group(0)) + 1}>"
text = re.sub(r"(?<![a-z0-9])w-[a-z2-7]{8}(?![a-z0-9])", work, text)
text = re.sub(r"(/worktrees/[^/\"\s]+/)[0-9a-f]{8}\b", r"\1<tree>", text)
# a flow's time at work follows the machine's load
text = re.sub(r'"workMs":[0-9.]+', '"workMs":"<dur>"', text)
text = re.sub(r"state=[A-Za-z0-9_-]{32}", "state=<state>", text)
# a fire by hand keys its event by its time, in base 36
text = re.sub(r"manual-[a-z0-9]{8}\b", "manual-<key>", text)
# an install's way back names the server's own port
text = re.sub(r"127\.0\.0\.1%3A[0-9]+", "127.0.0.1%3A<port>", text)
def clock(m):
    return "<ms>" if t0 <= float(m.group(0)) <= t0 + 7_200_000 else m.group(0)
sys.stdout.write(re.sub(r"(?<![0-9.])[0-9]{13}(?:\.[0-9]+)?(?![0-9])", clock, text))
PY
mask() { python3 "$S/mask.py" "$t0" "$1"; }
same=0
steps=0
differ=()
compare() {
  steps=$((steps + 1))
  if diff -q "$S/bun.$1" "$S/rs.$1" >/dev/null; then
    same=$((same + 1))
  else
    differ+=("$1")
    diff "$S/bun.$1" "$S/rs.$1" | head -20 || true
  fi
}

# sign <secret> <file>: the hex HMAC-SHA256 of the file under the secret
sign() { python3 -c 'import hmac, hashlib, sys; print(hmac.new(sys.argv[1].encode(), open(sys.argv[2], "rb").read(), hashlib.sha256).hexdigest())' "$1" "$2"; }

# step <name> <method> <path> [body] [header...] - the same call to both
# servers; the status, content type, cache-control and location compared,
# and the answer under mask.py. @A to @C in the path or body are the event
# ids each side's own earlier steps kept (`keep <slot> <name>`).
step() {
  local name=$1 method=$2 path=$3 body=${4:-} side port p b k
  shift 4 || shift $#
  for side in bun rs; do
    port=$bp
    [ $side = rs ] && port=$rp
    p=$path
    b=$body
    for k in A B C; do
      [ -f "$S/$side.id$k" ] || continue
      p=${p//@$k/$(cat "$S/$side.id$k")}
      b=${b//@$k/$(cat "$S/$side.id$k")}
    done
    local args=(-s -o "$S/$side.$name.body" -D "$S/$side.$name.head" -X "$method")
    # a body that starts with @ is read from that file
    [ -n "$b" ] && args+=(--data-binary "$b")
    for h in "$@"; do args+=(-H "$h"); done
    curl "${args[@]}" "http://127.0.0.1:$port$p" >/dev/null
    {
      # the last status line: a large body is sent after a 100 Continue
      grep '^HTTP/' "$S/$side.$name.head" | tail -1 | awk '{print "status", $2}'
      grep -i '^\(content-type\|cache-control\|location\):' "$S/$side.$name.head" | tr -d '\r' | awk '{ i = index($0, ":"); print tolower(substr($0, 1, i)) substr($0, i + 1) }' | sort
      echo
      cat "$S/$side.$name.body"
      echo
    } >"$S/$side.$name.raw"
    mask "$S/$side.$name.raw" >"$S/$side.$name"
  done
  compare "$name"
}
# keep <slot> <name> [field] - each side's id from that step's answer
keep() {
  for side in bun rs; do
    python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$S/$side.$2.body" "${3:-event}" >"$S/$side.id$1"
  done
}
# hook <name> <service path> <secret> <header name> <file> [header...] -
# a delivery signed with the secret in the service's header
hook() {
  local name=$1 at=$2 secret=$3 sighead=$4 file=$5 sig
  shift 5
  sig=$(sign "$secret" "$file")
  step "$name" POST "$at" "@$file" "$sighead: $sig" "$@"
}
# the GET of the rules as the page reads it, sorted, so a new rule or an
# edit shows as itself
rules() { step "$1" GET /api/triggers; }
# rules <edit>: triggers.json rewritten the same way on both sides
edit_rules() {
  for side in bun rs; do
    python3 - "$S/config-$side/triggers.json" "$1" <<'PY'
import json, sys
path, how = sys.argv[1], sys.argv[2]
d = json.load(open(path))
added = {"name": "added", "repo": "web", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET", "ignore": ["noise"]}
if how == "create": d["rules"].append(added)
if how == "edit":
    for r in d["rules"]:
        if r["name"] == "added":
            r.pop("ignore")
            r["projects"] = ["other"]
            r["levels"] = ["warning", "error"]
if how == "delete": d["rules"] = [r for r in d["rules"] if r["name"] != "added"]
open(path, "w").write(json.dumps(d, indent=2))
PY
  done
}
D="$S/bodies"
mkdir -p "$D"
body() { printf '%s' "$2" >"$D/$1"; }

rules get-start
edit_rules create
rules get-created

# the hooks
body sentry-new '{"action": "created", "data": {"issue": {"id": "8888", "shortId": "SHOP-2B", "title": "TypeError: x", "level": "warning", "project": {"slug": "shop-web"}}}}'
body sentry-resize '{"action": "created", "data": {"issue": {"id": "8889", "title": "ResizeObserver loop limit exceeded", "level": "error"}}}'
body sentry-known '{"action": "unresolved", "data": {"issue": {"id": "4242", "shortId": "SHOP-1A", "title": "TypeError: boom", "level": "error"}}}'
body sentry-noise '{"action": "created", "data": {"issue": {"id": "9001", "title": "noise in the logs", "level": "error", "project": {"slug": "shop-web"}}}}'
body sentry-project '{"action": "created", "data": {"issue": {"id": "9002", "title": "a warning", "level": "warning", "project": {"slug": "shop-web"}}}}'
body sentry-install '{"action": "created", "data": {"installation": {"uuid": "x"}}}'
body notjson 'nope'
step hook-unknown POST /api/hooks/sentry/none '{}'
step hook-wrong-source POST /api/hooks/linear/shop '{}'
step hook-no-secret POST /api/hooks/sentry/unset '{}'
step hook-bad-sig POST /api/hooks/sentry/shop "@$D/sentry-new" "sentry-hook-signature: 00ff" "sentry-hook-resource: issue"
hook hook-not-json /api/hooks/sentry/shop s3cret sentry-hook-signature "$D/notjson" "sentry-hook-resource: issue"
hook hook-resource /api/hooks/sentry/shop s3cret sentry-hook-signature "$D/sentry-install" "sentry-hook-resource: installation"
hook hook-level /api/hooks/sentry/shop s3cret sentry-hook-signature "$D/sentry-new" "sentry-hook-resource: issue"
keep A hook-level
hook hook-title /api/hooks/sentry/shop s3cret sentry-hook-signature "$D/sentry-resize" "sentry-hook-resource: issue"
keep B hook-title
hook hook-known /api/hooks/sentry/shop s3cret sentry-hook-signature "$D/sentry-known" "sentry-hook-resource: issue"
hook hook-added /api/hooks/sentry/added s3cret sentry-hook-signature "$D/sentry-noise" "sentry-hook-resource: issue"
python3 -c 'import sys; sys.stdout.write("{\"pad\": \"" + "x" * (1024 * 1024) + "\"}")' >"$D/big"
hook hook-too-large /api/hooks/sentry/shop s3cret sentry-hook-signature "$D/big" "sentry-hook-resource: issue"
now_ms() { "$bun" -e 'console.log(Date.now())'; }
body linear-stale '{"type": "Issue", "action": "create", "webhookTimestamp": 1000, "data": {"id": "lin-1"}}'
body linear-org "{\"type\": \"Issue\", \"action\": \"create\", \"webhookTimestamp\": $(now_ms), \"organizationId\": \"org-2\", \"data\": {\"id\": \"lin-2\"}}"
body linear-nolabel "{\"type\": \"Issue\", \"action\": \"update\", \"webhookTimestamp\": $(now_ms), \"data\": {\"id\": \"lin-3\", \"labelIds\": [\"l1\"], \"labels\": [{\"id\": \"l1\", \"name\": \"canopy\"}]}, \"updatedFrom\": {\"labelIds\": [\"l1\"]}}"
body linear-done "{\"type\": \"Issue\", \"action\": \"create\", \"webhookTimestamp\": $(now_ms), \"url\": \"https://linear.app/x/issue/ENG-9\", \"data\": {\"id\": \"lin-9\", \"identifier\": \"ENG-9\", \"title\": \"Show the sync time\", \"description\": \"a  long\\nbody\", \"priorityLabel\": \"High\", \"labels\": [{\"id\": \"l1\", \"name\": \"Canopy\"}], \"team\": {\"key\": \"ENG\"}, \"state\": {\"name\": \"Done\", \"type\": \"completed\"}}}"
body linear-agent "{\"type\": \"AgentSessionEvent\", \"action\": \"created\", \"webhookTimestamp\": $(now_ms), \"organizationId\": \"org-1\", \"agentSession\": {\"id\": \"s-1\", \"issue\": {\"id\": \"lin-10\", \"title\": \"t\"}}}"
hook hook-linear-stale /api/hooks/linear/lin l1n linear-signature "$D/linear-stale"
hook hook-linear-org /api/hooks/linear/linorg l1n linear-signature "$D/linear-org"
hook hook-linear-nolabel /api/hooks/linear/lin l1n linear-signature "$D/linear-nolabel"
hook hook-linear-done /api/hooks/linear/lin l1n linear-signature "$D/linear-done"
keep C hook-linear-done
hook hook-linear-agent-off /api/hooks/linear/linorg l1n linear-signature "$D/linear-agent"
body gh-known '{"action": "labeled", "label": {"name": "canopy"}, "issue": {"number": 7, "title": "an issue", "state": "open", "body": "b", "html_url": "https://github.com/o/r/issues/7", "labels": [{"name": "canopy"}]}}'
body gh-other '{"action": "labeled", "label": {"name": "bug"}, "issue": {"number": 8, "title": "x", "state": "open", "labels": [{"name": "canopy"}, {"name": "bug"}]}}'
body gh-pr '{"action": "labeled", "label": {"name": "canopy"}, "issue": {"number": 9, "title": "x", "state": "open", "pull_request": {"url": "u"}}}'
body fj-known '{"action": "label_updated", "issue": {"number": 9, "title": "a failed one", "state": "open", "body": "", "html_url": "https://git.example.com/o/r/issues/9", "labels": [{"name": "canopy"}], "pull_request": null}}'
body fj-closed '{"action": "label_updated", "issue": {"number": 11, "title": "x", "state": "closed", "labels": [{"name": "canopy"}]}}'
hook hook-gh-ping /api/hooks/github/gh g1t x-hub-signature-256 "$D/gh-known" "x-github-event: ping"
step hook-gh-bad-prefix POST /api/hooks/github/gh "@$D/gh-known" "x-hub-signature-256: $(sign g1t "$D/gh-known")" "x-github-event: issues"
gh_sign() { echo "sha256=$(sign g1t "$1")"; }
step hook-gh-known POST /api/hooks/github/gh "@$D/gh-known" "x-hub-signature-256: $(gh_sign "$D/gh-known")" "x-github-event: issues"
step hook-gh-other POST /api/hooks/github/gh "@$D/gh-other" "x-hub-signature-256: $(gh_sign "$D/gh-other")" "x-github-event: issues"
step hook-gh-pr POST /api/hooks/github/gh "@$D/gh-pr" "x-hub-signature-256: $(gh_sign "$D/gh-pr")" "x-github-event: issues"
hook hook-fj-known /api/hooks/forgejo/fj fj0 x-gitea-signature "$D/fj-known" "x-gitea-event: issues"
hook hook-fj-again /api/hooks/forgejo/fj fj0 x-forgejo-signature "$D/fj-known" "x-forgejo-event: issues"
hook hook-fj-closed /api/hooks/forgejo/fj fj0 x-forgejo-signature "$D/fj-closed" "x-forgejo-event: issues"

# a rule edited and deleted, by hand as always
edit_rules edit
rules get-edited
hook hook-added-project /api/hooks/sentry/added s3cret sentry-hook-signature "$D/sentry-project" "sentry-hook-resource: issue"
edit_rules delete
rules get-deleted
hook hook-added-gone /api/hooks/sentry/added s3cret sentry-hook-signature "$D/sentry-noise" "sentry-hook-resource: issue"

# fires that stop before a start
step fire-no-rule POST /api/triggers/fire '{}'
step fire-not-json POST /api/triggers/fire 'not json'
step fire-unknown POST /api/triggers/fire '{"rule": "nope"}'
step fire-bad-workflow POST /api/triggers/fire '{"rule": "badflow", "title": "x"}'
step fire-no-repo POST /api/triggers/fire '{"rule": "norepo"}'
step fire-schedule-busy POST /api/triggers/fire '{"rule": "nightly"}'
step fire-schedule-again POST /api/triggers/fire '{"rule": "nightly", "repo": "app"}'
step fire-schedule-nope POST /api/triggers/fire '{"rule": "nightly", "repo": "nope"}'
step fire-schedule-workflow POST /api/triggers/fire '{"rule": "weekly"}'

# polls that refuse or find no repo
step poll-no-rule POST /api/triggers/poll '{}'
step poll-unknown POST /api/triggers/poll '{"rule": "nope"}'
step poll-github-local POST /api/triggers/poll '{"rule":"local-github"}'
step poll-forgejo-local POST /api/triggers/poll '{"rule":"local-forgejo"}'
for calls in "$S/home/gh-calls" "$S/fj-calls"; do
  if [ ! -f "$calls" ] || [ "$(wc -l <"$calls")" -ne 2 ]; then echo "expected one listing from each backend in $calls" >&2; exit 1; fi
done
step poll-sentry POST /api/triggers/poll '{"rule": "shop"}'
step poll-schedule POST /api/triggers/poll '{"rule": "nightly"}'
step poll-no-repo POST /api/triggers/poll '{"rule": "fjgone"}'

# stop (the pause), resume, retry and dismiss
step stop-no-id POST /api/triggers/stop '{}'
step stop-unknown POST /api/triggers/stop '{"id": "nope"}'
step stop-no-run POST /api/triggers/stop '{"id": "seed-reb2"}'
step stop-ended POST /api/triggers/stop '{"id": "seed-rev"}'
step stop-run POST /api/triggers/stop '{"id": "seed-reb"}'
step stop-flow POST /api/triggers/stop '{"id": "seed-conf"}'
step resume-unknown POST /api/triggers/resume '{"id": "nope"}'
step resume-not POST /api/triggers/resume '{"id": "seed-stopped"}'
step resume-review POST /api/triggers/resume '{"id": "seed-rev"}'
step retry-unknown POST /api/triggers/retry '{"id": "nope"}'
step retry-not POST /api/triggers/retry '{"id": "seed-rev"}'
step retry-gone POST /api/triggers/retry '{"id": "seed-failgone"}'
step retry-queued-gone POST /api/triggers/retry '{"id": "seed-queuegone"}'
step dismiss-live DELETE '/api/triggers/events?id=seed-reb' ''
step dismiss-ended DELETE '/api/triggers/events?id=seed-merged' ''
step dismiss-unknown DELETE '/api/triggers/events?id=nope' ''
step dismiss-ignored DELETE '/api/triggers/events?id=@A' ''
step dismiss-linear DELETE '/api/triggers/events?id=@C' ''
step dismiss-slash DELETE '/api/triggers/events/?id=@B' ''

# the Linear app's install, up to the code trade
step install-unknown GET '/api/linear/install?rule=nope' ''
step install-not-linear GET '/api/linear/install?rule=shop' ''
step callback-spent GET '/api/linear/callback?state=bogus&code=x' ''
# state <side>: the state that side's last install handed out
state_of() { grep -io 'state=[A-Za-z0-9_-]*' "$S/$1.$2.head" | head -1 | cut -d= -f2; }
for slot in A B C; do
  step "install-$slot" GET '/api/linear/install?rule=lin' ''
  for side in bun rs; do state_of $side "install-$slot" >"$S/$side.id$slot"; done
done
step callback-refused GET '/api/linear/callback?state=@A&error=access_denied&error_description=%3Cb%3Eno%3C%2Fb%3E' ''
step callback-again GET '/api/linear/callback?state=@A&code=x' ''
step callback-no-code GET '/api/linear/callback?state=@B' ''
step callback-no-secret GET '/api/linear/callback?state=@C&code=c0de' ''
step install-local GET '/api/linear/install?rule=local-linear' ''
for side in bun rs; do state_of "$side" install-local >"$S/$side.idA"; done
step callback-local GET '/api/linear/callback?state=@A&code=local-code' ''
for side in bun rs; do grep -q 'Fixture Workspace' "$S/$side.callback-local"; done

rules get-end
for side in bun rs; do
  mask "$S/config-$side/triggers/events.json" >"$S/$side.events-file"
  (cd "$S/config-$side/triggers" && ls -a) >"$S/$side.events-dir"
  tail -n +"$(($(cat "$S/$side.mark") + 1))" "$S/$side.events" | grep '^data: {"type":"triggers"' >"$S/$side.frames.raw" || true
  mask "$S/$side.frames.raw" >"$S/$side.frames"
done
compare events-file
compare events-dir
compare frames
if [ "$(wc -l <"$S/rs.frames")" -lt 5 ]; then
  echo "too few triggers frames heard: $(wc -l <"$S/rs.frames")" >&2
  differ+=(frames-count)
fi

# a second pair on a config dir whose flows lock a live process holds (pid
# 1, which refuses a signal and so reads alive): neither keeps the records
for side in bun rs; do
  cp -R "$S/seed" "$S/config-$side-held"
  mkdir -p "$S/config-$side-held/flows"
  printf '{"pid":1,"token":"theirs"}' >"$S/config-$side-held/flows/owner.lock"
done
start "-held"
step held-get GET /api/triggers ''
hook held-hook /api/hooks/sentry/shop s3cret sentry-hook-signature "$D/sentry-new" "sentry-hook-resource: issue"
step held-gh POST /api/hooks/github/gh "@$D/gh-known" "x-hub-signature-256: $(gh_sign "$D/gh-known")" "x-github-event: issues"
step held-fire POST /api/triggers/fire '{"rule": "shop"}'
step held-fire-schedule POST /api/triggers/fire '{"rule": "nightly"}'
step held-poll POST /api/triggers/poll '{"rule": "fjgone"}'
step held-stop POST /api/triggers/stop '{"id": "seed-rev"}'
step held-dismiss DELETE '/api/triggers/events?id=seed-merged' ''
for side in bun rs; do
  (cd "$S/config-$side-held" && cat flows/owner.lock && echo && cat triggers/events.json | python3 -c 'import sys, hashlib; print(hashlib.sha1(sys.stdin.buffer.read()).hexdigest())') >"$S/$side.held-files"
done
compare held-files

# A third pair where a fire gets past every check: `claude` on its PATH is
# src/core/testdata/fake-claude.ts in chat mode (codex and agy still exit
# 1), and its workflows are a config dir's own. A fire that the profile
# check refuses fails the same on both. A fire that reaches its branch (a
# one-step workflow's run, a longer one's flow, a schedule's of each) cuts
# a branch and starts there on both.
mkdir -p "$S/fire-bin"
cat >"$S/fire-bin/claude" <<SH
#!/bin/sh
for a in "\$@"; do [ "\$a" = --no-session-persistence ] && exit 1; done
FAKE_CLAUDE_MODE=chat exec "$bun" "$here/src/core/testdata/fake-claude.ts" "\$@"
SH
cp "$S/bin/codex" "$S/bin/agy" "$S/fire-bin/"
chmod +x "$S/fire-bin/claude"
fire_path="$S/fire-bin:/usr/local/bin:/usr/bin:/bin"
found=$(env -i PATH="$fire_path" sh -c 'which -a claude' || true)
if [ "$found" != "$S/fire-bin/claude" ]; then
  echo "the firing pair's PATH finds more than the stand-in claude: $found" >&2
  exit 1
fi
for side in bun rs; do
  c="$S/config-$side-fire"
  mkdir -p "$c/workflows" "$c/triggers"
  printf -- '---\nblurb: fix it\n---\n\n## Work\nmode: auto\ntools: read\n\nFix the issue.\n' >"$c/workflows/fix-it.md"
  printf -- '---\nblurb: two steps\n---\n\n## Look\nmode: auto\ntools: read\n\nLook.\n\n## Fix\nafter: Look\nmode: auto\ntools: read\n\nFix.\n' >"$c/workflows/two-step.md"
  printf -- '---\nblurb: a ghost profile\n---\n\n## Work\nmode: auto\nagent: ghostprofile\ntools: read\n\nWork.\n' >"$c/workflows/ghost.md"
  printf -- '---\nblurb: asks\n---\n\n## Work\ngate: ask\ntools: read\n\nWork.\n' >"$c/workflows/asks.md"
  cat >"$c/triggers.json" <<'JSON'
{"rules": [
 {"name": "fix", "repo": "app", "workflow": "fix-it", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET"},
 {"name": "two", "repo": "app", "workflow": "two-step", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET", "land": "queue"},
 {"name": "ghost", "repo": "app", "workflow": "ghost", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET"},
 {"name": "asks", "repo": "app", "workflow": "asks", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET"},
 {"name": "sched", "source": "schedule", "repo": "app", "cron": "0 0 29 2 *", "workflow": "fix-it"},
 {"name": "schedflow", "source": "schedule", "repo": "*", "cron": "0 0 29 2 *", "workflow": "two-step", "land": "pr"}]}
JSON
done
start_fire() {
  bp=$(free)
  rp=$(free)
  if [ "$bp" = 7850 ] || [ "$rp" = 7850 ]; then
    echo "a free port came back as 7850" >&2
    exit 1
  fi
  local fire=("${common[@]}" PATH="$fire_path" CANOPY_RUN_NAMES=0)
  env -i "${fire[@]}" CANOPY_CONFIG_DIR="$S/config-bun-fire" FAKE_CLAUDE_LOG="$S/bun-fire.fake" \
    "$bun" "$here/bin/canopy.ts" ui "$S/root" --port "$bp" --no-open >"$S/bun-fire.log" 2>&1 &
  pids+=($!)
  env -i "${fire[@]}" CANOPY_CONFIG_DIR="$S/config-rs-fire" FAKE_CLAUDE_LOG="$S/rs-fire.fake" \
    "$server" "$S/root" --port "$rp" --web "$here/dist/web" >"$S/rs-fire.log" 2>&1 &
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
    echo "a firing server did not come up; logs in $S" >&2
    tail -5 "$S/bun-fire.log" "$S/rs-fire.log" >&2
    exit 1
  fi
  for side in bun rs; do
    local port=$bp
    [ $side = rs ] && port=$rp
    curl -sN "http://127.0.0.1:$port/api/events" >"$S/$side-fire.events" 2>/dev/null &
    pids+=($!)
  done
  # the login shell's harness probe and the first scan settle
  sleep 5
}
# settled: every event on both firing servers is past queued and working
settled() {
  for _ in $(seq 1 200); do
    local busy=0 port
    for port in $bp $rp; do
      if curl -s "http://127.0.0.1:$port/api/triggers" | python3 -c 'import json, sys; d = json.load(sys.stdin); sys.exit(0 if any(e.get("status") in ("queued", "working", "waiting") for e in d.get("events", [])) else 1)' 2>/dev/null; then
        busy=1
      fi
    done
    [ $busy = 0 ] && return 0
    sleep 0.1
  done
}
start_fire
step fire-rules GET /api/triggers ''
step fire-asks POST /api/triggers/fire '{"rule": "asks", "title": "No one answers it"}'
step fire-ghost POST /api/triggers/fire '{"rule": "ghost", "title": "A profile this backend has not got"}'
settled
step fire-ghost-after GET /api/triggers ''
step fire-run POST /api/triggers/fire '{"rule": "fix", "title": "Fix the badge colour"}'
settled
step fire-run-after GET /api/triggers ''
step fire-flow POST /api/triggers/fire '{"rule": "two", "title": "Look, then fix"}'
settled
step fire-flow-after GET /api/triggers ''
step fire-schedule-run POST /api/triggers/fire '{"rule": "sched", "repo": "app"}'
settled
step fire-schedule-flow POST /api/triggers/fire '{"rule": "schedflow"}'
settled
step fire-schedule-after GET /api/triggers ''
step fire-flows GET /api/flows ''
for side in bun rs; do
  mask "$S/config-$side-fire/triggers/events.json" >"$S/$side.fire-events-file"
  grep '^data: {"type":"triggers"' "$S/$side-fire.events" >"$S/$side.fire-frames.raw" || true
  # each event's own path through the frames, and the daily line's: the
  # schedule's flows on app and web run at once, so how their frames
  # interleave follows the machine, not canopy
  python3 - "$S/$side.fire-frames.raw" >"$S/$side.fire-paths.raw" <<'PY'
import json, sys
paths = {}
for line in open(sys.argv[1], encoding="utf-8"):
    frame = json.loads(line[len("data: "):])
    for e in frame["events"]:
        key = json.dumps([e.get("rule"), e.get("repoId"), e.get("title")])
        state = json.dumps(e, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
        path = paths.setdefault(key, [])
        if not path or path[-1] != state:
            path.append(state)
    digest = json.dumps(frame.get("digest"), sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    path = paths.setdefault("digest", [])
    if not path or path[-1] != digest:
        path.append(digest)
for key in sorted(paths):
    print("== " + key)
    for state in paths[key]:
        print(state)
PY
  mask "$S/$side.fire-paths.raw" >"$S/$side.fire-frames"
done
compare fire-events-file
compare fire-frames

# Let both servers adopt a marked, already-running ranger pane. Its daily
# line is due on the first tick. Only the loopback broker sees the post.
ranger_term=$(python3 -c 'import hashlib; print(hashlib.sha256(b"ranger\x00fixture").hexdigest()[:32])')
cat >"$S/bin/tmux" <<SH
#!/bin/sh
case "\$*" in
  *'@canopy_ranger'*'pane_dead_status'*) printf '%s\t1\t0\t\t1\t1\n' 'canopy-$ranger_term' ;;
  *capture-pane*) echo ready ;;
  *list-sessions*) exit 0 ;;
  *) exit 1 ;;
esac
SH
chmod +x "$S/bin/tmux"
for side in bun rs; do
  dir="$S/config-$side-digest"
  mkdir -p "$dir/triggers" "$dir/ranger"
  echo '[{"id":"1777aaaa","by":"eric","prompt":"read the report","created":1,"at":2,"next":2}]' >"$dir/ranger/wakes.json"
  echo '{"self":"fixture","ranger":{"on":true,"handle":"guide"}}' >"$dir/config.json"
  printf '{"digested":%s}\n' "$((t0 - 3 * 86400000))" >"$dir/triggers/digest.json"
  printf '{"events":[{"id":"stopped","rule":"local","source":"github","service":"github","key":"22","short":"#22","repoId":"local","note":"test","title":"a fixture","workflow":"issue-fix","status":"stopped","firstAt":%s,"lastAt":%s,"count":1}]}\n' "$t0" "$t0" >"$dir/triggers/events.json"
done
start "-digest" "http://127.0.0.1:$(cat "$S/linear-port")"
for _ in $(seq 1 140); do
  if [ -s "$S/bun.ranger-dm" ] && [ -s "$S/rs.ranger-dm" ]; then break; fi
  sleep 0.5
done
python3 - "$S" <<'PYTHON'
import json, pathlib, sys
base = pathlib.Path(sys.argv[1])
line = "1 issue needs you: #22 stopped; none merged yesterday"
for side in ("bun", "rs"):
    file = base / f"{side}.ranger-dm"
    posts = [json.loads(post) for post in file.read_text().splitlines()]
    assert posts == [{"as":"canopy", "to":"guide", "kind":"text", "body":"[digest] canopy's daily line on trigger issues: " + line, "meta":{}}], posts
    saved = json.loads((base / f"config-{side}-digest/triggers/digest.json").read_text())
    assert saved["digest"]["text"] == line and saved["digest"]["ids"] == ["stopped"], saved
PYTHON
compare ranger-dm

# The same marked pane receives a due wake from the saved queue. Exercise
# HTTP creation, deletion and the restart-loaded wake on the actual clock.
python3 - "$S" "$bp" "$rp" <<'PYTHON'
import json, pathlib, re, sys, time
from urllib.error import HTTPError
from urllib.request import Request, ProxyHandler, build_opener

base = pathlib.Path(sys.argv[1])
http = build_opener(ProxyHandler({}))
def ask(port, path, method="GET", body=None, status=200):
    try:
        response = http.open(Request(f"http://127.0.0.1:{port}/api/ranger{path}", method=method,
            data=json.dumps(body).encode() if body is not None else None,
            headers={"content-type":"application/json"}), timeout=10)
    except HTTPError as exc:
        response = exc
    with response:
        data = json.loads(response.read())
        assert response.status == status, (method, path, status, response.status, data)
        return data

for side, port in zip(("bun","rs"),sys.argv[2:]):
    info = ask(port, "")
    assert info["state"] == "running" and info["handle"] == "guide", info
    assert ask(port, "/wakes", "POST", {}, 400)["error"] == "a wake needs a prompt"
    after = int(time.time()*1000) + 3600000
    created = ask(port, "/wakes", "POST", {"prompt":"  check later  ","at":after,"by":"eric"}, 201)
    assert re.fullmatch("[0-9a-f]{8}",created["id"]) and created["by"]=="eric" and created["prompt"]=="check later", created
    assert created in ask(port,"/wakes")
    deleted = ask(port, "/wakes?id="+created["id"], "DELETE")
    assert deleted["state"] == "running" and created not in deleted["wakes"], deleted
    assert ask(port,"/wakes?id="+created["id"],"DELETE", status=404)["error"] == "no wake "+created["id"]
    end = time.monotonic()+25
    path = base / f"{side}.ranger-wake"
    while not path.exists() or any(w["id"]=="1777aaaa" for w in ask(port,"/wakes")):
        if time.monotonic() > end: raise AssertionError(f"{side} did not deliver the scheduled wake")
        time.sleep(.1)
    posts = [json.loads(line) for line in path.read_text().splitlines()]
    assert posts == [{"as":"canopy","to":"guide","kind":"text","body":"[wake 1777aaaa] read the report","meta":{}}], posts
    assert json.loads((base / f"config-{side}-digest/ranger/wakes.json").read_text()) == []
PYTHON
compare ranger-wake

echo "trigger steps same: $same of $steps"
if [ ${#differ[@]} -gt 0 ]; then
  echo "DIFFERS: ${differ[*]}" >&2
  exit 1
fi
exit 0
