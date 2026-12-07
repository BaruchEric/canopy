# Health and capacity for scripts/rust-server-parity.sh, which sources this
# file and calls its three functions: health_seed before the servers start,
# health_wait before the route diff, health_steps after the note steps.
#
# health_seed gives both servers the same inputs:
# - scratch bins first on PATH: `codex` answers `app-server`'s initialize
#   and account/rateLimits/read, `agy` prints a /usage answer, `docker`
#   prints `compose ps` rows. Each logs its argv to $S/bin.log. None of the
#   real harnesses or docker is reached, and `docker compose restart` (a
#   heal) fails loudly into the log.
# - app's `.canopy/health.json`: an http and a port check on the Bun scratch
#   server, one of each on a port nothing listens on, a command, a compose
#   and a fixed check the repo's own file may not run here (app has no
#   remote, so it is not the user's), an auto heal that becomes a button,
#   and a check with a bad name.
# - canopy's layer in both config.json copies: for web a command that
#   passes, one that fails, a compose service up and one exited; for app a
#   check that replaces the file's "site" by name. Capacity settings with a
#   low hold of 0.6.
# - capacity.json in both config dirs: a standing Codex hit with a key of
#   its own, an expired Claude hit (dropped and the file rewritten at the
#   start) and a Claude count a run kept; the statusline cache in the
#   scratch HOME, newer than that count.
# No check is an auto heal that is down, so no heal runs; no step heals.
#
# health_steps then compares, through the nstep and compare helpers: the
# heal route's refusals, a repo's merged checks and the route's refusals,
# the capacity routes (a read, the refusals, every method the Bun server
# turns away), both servers' capacity.json and health-history.json, the
# last health and capacity frame each stream heard, and canopy-rs's health
# and capacity verbs against each server. A valid config write (a check
# added or removed, a capacity setting) needs saveConfig, which the port
# lacks, so it is not a step.

health_seed() {
  mkdir -p "$S/bin" "$S/home/.claude/cache"
  hp_dead=$(free)
  hp_up=$(free)
  hp_t0=$("$bun" -e 'console.log(Date.now())')
  # what the http and port checks reach, up before either server starts
  "$bun" -e "Bun.serve({ hostname: '127.0.0.1', port: $hp_up, fetch: () => new Response('up') }); await new Promise(() => {});" >/dev/null 2>&1 &
  pids+=($!)
  for _ in $(seq 1 50); do
    curl -sf -o /dev/null "http://127.0.0.1:$hp_up/up" && break
    sleep 0.1
  done
  cat >"$S/bin/codex" <<SH
#!/bin/sh
# a stand-in for codex app-server
echo "codex \$*" >>"$S/bin.log"
[ "\$1" = app-server ] || exit 0
while IFS= read -r line; do
  case "\$line" in
    *'"id":1,'*) echo '{"id":1,"result":{"userAgent":"fake"}}' ;;
    *'"id":2,'*) echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":40,"windowDurationMins":300,"resetsAt":$(((hp_t0 + 10800000) / 1000))},"secondary":{"usedPercent":12,"windowDurationMins":10080,"resetsAt":$(((hp_t0 + 259200000) / 1000))}}}}' ;;
  esac
done
SH
  cat >"$S/bin/agy" <<SH
#!/bin/sh
# a stand-in for agy -p /usage
echo "agy \$*" >>"$S/bin.log"
[ "\$2" = /usage ] || exit 0
echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"5h","remaining_fraction":0.75,"reset_time":"2030-01-01T10:00:00Z"},{"window":"weekly","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"}]}]}}}'
SH
  cat >"$S/bin/docker" <<SH
#!/bin/sh
# a stand-in for docker compose ps
echo "docker \$*" >>"$S/bin.log"
case "\$*" in
  *restart*) echo "a heal ran" >&2; exit 1 ;;
  *"ps --format json db") echo '{"State":"running","Health":"","Status":"Up 3 minutes"}' ;;
  *"ps --format json cache") echo '[{"State":"exited","Health":"","Status":"Exited (1) 2 minutes ago"}]' ;;
  *) echo "no such service" >&2; exit 1 ;;
esac
SH
  chmod +x "$S/bin/codex" "$S/bin/agy" "$S/bin/docker"
  cat >"$S/root/app/.canopy/health.json" <<JSON
{"checks": [
  {"name": "site", "kind": "http", "url": "http://127.0.0.1:$hp_up/up"},
  {"name": "about", "kind": "http", "url": "http://127.0.0.1:$hp_up/up", "expect": 204, "every": 1},
  {"name": "missing", "kind": "http", "url": "http://127.0.0.1:$hp_dead/"},
  {"name": "api", "kind": "port", "port": $hp_up},
  {"name": "closed", "kind": "port", "port": $hp_dead, "every": 600},
  {"name": "smoke", "kind": "command", "run": "echo fine"},
  {"name": "db", "kind": "compose", "service": "db"},
  {"name": "fixed", "kind": "port", "port": $hp_dead, "fix": "true"},
  {"name": "auto", "kind": "port", "port": $hp_up, "heal": "auto"},
  {"name": "Bad Name", "kind": "port", "port": 1}]}
JSON
  for side in bun rs; do
    python3 - "$S/config-$side/config.json" "$S/root" "$hp_up" <<'PY'
import json, sys
path, root, port = sys.argv[1], sys.argv[2], int(sys.argv[3])
cfg = json.load(open(path))
cfg["health"] = {
  f"{root}/web": [
    {"name": "cmd", "kind": "command", "run": "echo all fine"},
    {"name": "cmdbad", "kind": "command", "run": "echo stale >&2; exit 3"},
    {"name": "dc", "kind": "compose", "service": "db"},
    {"name": "dcbad", "kind": "compose", "service": "cache", "file": "c.yml"},
    {"name": "Not Good", "kind": "port"}],
  f"{root}/app": [{"name": "site", "kind": "port", "port": port}]}
cfg["capacity"] = {"lowHold": 0.6, "normalHold": 5}
json.dump(cfg, open(path, "w"), indent=1)
PY
    cat >"$S/config-$side/capacity.json" <<JSON
{"hits": {"codex": {"window": "fiveHour", "at": $((hp_t0 - 3600000)), "resetsAt": $((hp_t0 + 7200000)), "text": "You've hit your limit", "seen": 1.0},
          "claude": {"window": "weekly", "at": 1764300000000, "resetsAt": 1764300001000, "text": "old"}},
 "windows": {"claude": {"fiveHour": {"used": 0.2, "resetsAt": $((hp_t0 + 7200000)), "readAt": $((hp_t0 - 60000))}, "weekly": null},
             "gemini": {"weekly": {"used": 0.5, "resetsAt": $((hp_t0 + 7200000)), "readAt": 1}}}}
JSON
  done
  cat >"$S/home/.claude/cache/rate-limits.json" <<JSON
{"at": $hp_t0, "five_hour": {"used_percentage": 23.5, "resets_at": $(((hp_t0 + 10800000) / 1000))}, "seven_day": {"used_percentage": 18, "resets_at": $(((hp_t0 + 259200000) / 1000))}}
JSON
  # each server's own scratch bins first, then the system's
  health_path="$S/bin:$(dirname "$bun"):/usr/local/bin:/usr/bin:/bin"
  if env PATH="$health_path" sh -c 'command -v claude' >/dev/null 2>&1; then
    echo "a real claude is on the scratch PATH" >&2
    exit 1
  fi
}

# health_wait - until both servers list the keep pass's check (a minute in)
# and have probed every repo check, so the two lists hold the same checks
health_wait() {
  local ready port
  for _ in $(seq 1 90); do
    ready=0
    for port in $bp $rp; do
      if curl -s "http://127.0.0.1:$port/api/health" | python3 -c '
import json, sys
c = json.load(sys.stdin).get("checks", [])
ids = {x["id"] for x in c}
sys.exit(0 if "canopy:keep" in ids and "repo:web:cmd" in ids and all(x["state"] != "unknown" for x in c) else 1)' 2>/dev/null; then
        ready=$((ready + 1))
      fi
    done
    [ $ready = 2 ] && return 0
    sleep 1
  done
  echo "health did not settle on both servers" >&2
}

# hmask <file>: mask.py, then the free disk and the times a probe took
hmask() {
  mask "$1" | sed -E 's/[0-9]+\.[0-9] GB free/<n> GB free/g; s/([^0-9])[0-9]+ms/\1<n>ms/g'
}

# hstep <name> <method> <path> [body] - nstep with the probe times masked
hstep() {
  local name=$1 method=$2 path=$3 body=${4:-} side port code out
  for side in bun rs; do
    port=$bp
    [ $side = rs ] && port=$rp
    local args=(-s -o "$S/$side.h-$name.body" -w '%{http_code} %{content_type}' -X "$method")
    [ -n "$body" ] && args+=(-H 'Content-Type: application/json' --data-binary "$body")
    out=$(curl "${args[@]}" "http://127.0.0.1:$port$path")
    code=${out%% *}
    echo "${out#* }" >"$S/$side.h-$name.ct"
    { echo "status $code"; hmask "$S/$side.h-$name.body"; echo; } >"$S/$side.h-$name"
  done
  compare "h-$name"
  ctcompare "h-$name"
}

# lastframe <side> <type>: the last frame of a type that side's stream
# heard, keys sorted, then masked
lastframe() {
  grep "^data: {\"type\":\"$2\"" "$S/$1.events" | tail -1 | python3 -c '
import json, sys
line = sys.stdin.read().strip()
if line.startswith("data: "):
    print(json.dumps(json.loads(line[6:]), indent=1, sort_keys=True))' >"$S/$1.$2.last" || true
  hmask "$S/$1.$2.last"
}

# hcli <name> <args...> - canopy-rs against each server, ages and times masked
hcli() {
  local name=$1 side port code out
  shift
  for side in bun rs; do
    port=$bp
    [ $side = rs ] && port=$rp
    out="$S/$side.hc-$name"
    env -i "${cli[@]}" "$rs_cli" "$@" --backend "http://127.0.0.1:$port" >"$out.1" 2>"$out.2" && code=0 || code=$?
    { cat "$out.1"; echo "--- stderr"; cat "$out.2"; echo "--- exit $code"; } >"$out.raw"
    hmask "$out.raw" | sed -E 's/[0-9]+(s|m|h|d) ago/<t> ago/g; s/(for|since) [0-9]+(s|m|h|d)/\1 <t>/g; s#[0-9]+/[0-9]+/[0-9]{4}, [0-9]+:[0-9]{2}:[0-9]{2} (AM|PM)#<date>#g' >"$out"
  done
  compare "hc-$name"
}

health_steps() {
  hstep heal-none POST '/api/health/heal?id=nope'
  hstep heal-empty POST '/api/health/heal'
  hstep heal-tmux POST '/api/health/heal?id=canopy:tmux'
  hstep heal-callers POST '/api/health/heal?id=canopy:callers'
  hstep heal-gone POST '/api/health/heal?id=canopy:gone'
  hstep heal-blocked POST '/api/health/heal?id=repo:app:smoke'
  hstep heal-plain POST '/api/health/heal?id=repo:web:cmd'
  hstep repo-app GET '/api/repos/health?id=app'
  hstep repo-web GET '/api/repos/health?id=web'
  hstep repo-none GET '/api/repos/health?id=nope'
  hstep repo-post-none POST '/api/repos/health?id=nope' '{"name": "x", "kind": "port", "port": 1}'
  hstep repo-bad POST '/api/repos/health?id=app' '{"name": "x", "kind": "port"}'
  hstep repo-badname POST '/api/repos/health?id=app' '{"name": "No Good", "kind": "port", "port": 1}'
  hstep repo-notjson POST '/api/repos/health?id=app' 'not json'
  hstep repo-put PUT '/api/repos/health?id=app'
  hstep cap-read POST /api/capacity/read
  hstep cap-read-notjson POST /api/capacity/read 'not json'
  hstep cap-badhold POST /api/capacity '{"lowHold": 2}'
  hstep cap-badusd POST /api/capacity '{"observedFiveHourUsd": -3}'
  hstep cap-array POST /api/capacity '[1]'
  hstep cap-notjson POST /api/capacity 'not json'
  hstep cap-release-noid POST /api/capacity/release '{}'
  hstep cap-release-none POST /api/capacity/release '{"id": "flow:nope"}'
  hstep cap-release-notjson POST /api/capacity/release 'nope'
  hstep cap-get-read GET /api/capacity/read
  hstep cap-get-release GET /api/capacity/release
  hstep cap-put PUT /api/capacity
  hstep cap-delete DELETE /api/capacity/release
  hstep health-again GET /api/health
  hstep capacity-again GET /api/capacity
  for side in bun rs; do
    hmask "$S/config-$side/capacity.json" >"$S/$side.cap-file"
    python3 -c 'import os, sys; print("mode", oct(os.stat(sys.argv[1]).st_mode & 0o777))' "$S/config-$side/capacity.json" >>"$S/$side.cap-file"
    hmask "$S/config-$side/health-history.json" >"$S/$side.health-file"
    python3 -c 'import os, sys; print("mode", oct(os.stat(sys.argv[1]).st_mode & 0o777))' "$S/config-$side/health-history.json" >>"$S/$side.health-file"
    (cd "$S/config-$side" && ls -a | grep -E '^\.?(health|capacity)' || true) >>"$S/$side.health-file"
    lastframe $side health >"$S/$side.health-frame"
    lastframe $side capacity >"$S/$side.capacity-frame"
  done
  compare cap-file
  compare health-file
  compare health-frame
  compare capacity-frame
  hcli health-list health
  hcli health-bad health --bad
  hcli health-repo health --repo web
  hcli health-canopy health --canopy
  hcli health-json health --json
  hcli health-show health show canopy:tmux
  hcli health-show-repo health show repo:web:cmdbad
  hcli health-show-none health show nope
  hcli health-checks health checks web
  hcli health-checks-app health checks app --json
  hcli health-heal-tmux health heal canopy:tmux
  hcli health-heal-none health heal nope
  hcli health-add-bad health add web x --port 0
  hcli capacity capacity
  hcli capacity-json capacity --json
  hcli capacity-read capacity read
  hcli capacity-release capacity release flow:nope
  hcli capacity-set-bad capacity set --low 3
  if grep -q 'a heal ran' "$S/bin.log" 2>/dev/null || grep -q restart "$S/bin.log" 2>/dev/null; then
    echo "a heal ran in a parity step" >&2
    differ+=("heal-ran")
  fi
}
