#!/usr/bin/env bash
# Compares Bun and Rust servers side by side on stage-runner integration:
#   1. GET /api/incubator/stages and GET /api/health (canopy:stages,
#      canopy:stage-login) across fenced/token, unfenced/expired, runner-down,
#      unisolated and off modes against the real TS startStageRunner.
#   2. Seed git through seedGitThrough (/api/tree on _incubator/coin), seed
#      refusals (branch, canopyTools, loadout), a stage run on stand-in claude,
#      a stage workflow with a shell check inside startStageRunner and three
#      built-in checks over the seed files, and
#      the 503 refusal when stages are off.
#
# Uses only scratch config dirs, scratch HOME, free ports, and stand-in claude
# (fake-claude.ts) checked with `which -a`. Never touches ~/.config/canopy or
# port 7850.
#
#   bash scripts/rust-stage-parity.sh
#
# CANOPY_PARITY_KEEP=1 keeps the scratch dir for inspection.
set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
bun=$(command -v bun)
server="$here/rust/target/debug/canopy-server"

(cd "$here/rust" && cargo build -q -p canopy-server)
[ -f "$here/dist/web/index.html" ] || (cd "$here" && bun run build >/dev/null)

# Stage runners use a Unix socket.  macOS limits its path to 104 bytes, so do
# not put the scratch tree below an arbitrary (and sometimes long) TMPDIR.
S=$(mktemp -d /tmp/csp.XXXXXX)
S=$(cd "$S" && pwd -P)
pids=()
forget_pid() {
  local drop=$1 p
  local kept=()
  for p in "${pids[@]}"; do
    [ "$p" = "$drop" ] || kept+=("$p")
  done
  pids=("${kept[@]}")
}
stop_all() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  for p in "${pids[@]}"; do wait "$p" 2>/dev/null || true; done
  if [ "${CANOPY_PARITY_KEEP:-}" = 1 ]; then
    echo "kept $S"
  else
    rm -rf "$S"
  fi
}
trap stop_all EXIT

mkdir -p "$S/bin" "$S/home"
printf 'chat\n' >"$S/mode"
cat >"$S/bin/claude" <<SH
#!/usr/bin/env bash
export FAKE_CLAUDE_MODE=\$(cat "$S/mode")
exec "$bun" "$here/src/core/testdata/fake-claude.ts" "\$@"
SH
chmod +x "$S/bin/claude"
cat >"$S/bin/stage-sh" <<'SH'
#!/bin/sh
export STAGE_PARITY_MARKER=runner
exec /bin/sh "$@"
SH
chmod +x "$S/bin/stage-sh"

# Do not inherit package-manager directories such as /usr/local/bin: a real
# claude/codex/agy there would make the stage runner advertise a host harness
# instead of the stand-in.  lsof has an absolute /usr/sbin fallback in the
# code under test, so it need not be on this PATH either.
SAFE_PATH="$S/bin:/usr/bin:/bin"
found=$(env -i PATH="$SAFE_PATH" sh -c 'which -a claude 2>/dev/null || true')
if [ "$found" != "$S/bin/claude" ]; then
  echo "FAIL: expected only stand-in claude on SAFE_PATH, got: $found" >&2
  exit 1
fi
for other in codex agy; do
  if env -i PATH="$SAFE_PATH" sh -c "command -v $other >/dev/null 2>&1"; then
    echo "FAIL: real $other found on SAFE_PATH" >&2
    exit 1
  fi
done

cat >"$S/runner-harness.ts" <<TS
import { startStageRunner } from "${here}/src/stage/runner";

const [socket, root, mode, loginMode] = process.argv.slice(2);
const env: Record<string, string | undefined> = {
  PATH: process.env["PATH"],
  HOME: process.env["HOME"],
  CANOPY_STAGE_PARITY_SH: process.env["CANOPY_STAGE_PARITY_SH"],
  ...(mode === "no-probe" ? {} : { CANOPY_FENCE_PROBE: "http://probe.test/" }),
};
const probe = async () =>
  mode === "fenced"
    ? ({ result: "blocked" } as const)
    : ({ result: "answered", why: "HTTP 200" } as const);
const login = async () => {
  if (loginMode === "token") return { how: "token" as const };
  if (loginMode === "expired") return { how: "expired" as const, until: 1793543460000 };
  if (loginMode === "none") return { how: "none" as const };
  return undefined;
};
const stageSh = env.CANOPY_STAGE_PARITY_SH;
const { stop } = await startStageRunner({
  socket: socket!,
  root: root!,
  env,
  ...(stageSh ? { programs: { sh: stageSh } } : {}),
  probe,
  fenceEvery: 60_000,
  writable: async () => false,
  login,
});
process.on("SIGTERM", async () => {
  await stop();
  process.exit(0);
});
process.on("SIGINT", async () => {
  await stop();
  process.exit(0);
});
// stay alive
setInterval(() => {}, 60_000);
TS

free_port() {
  "$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);'
}

wait_http() {
  local port=$1
  local log=$2
  for _ in $(seq 1 100); do
    if curl -sf "http://127.0.0.1:$port/api/about" >/dev/null 2>&1; then
      return 0
    fi
    sleep 0.05
  done
  echo "FAIL: server on :$port did not start (log: $log)" >&2
  cat "$log" >&2 || true
  return 1
}

wait_sock() {
  local sock=$1
  for _ in $(seq 1 100); do
    if [ -S "$sock" ]; then
      return 0
    fi
    sleep 0.05
  done
  echo "FAIL: stage runner socket $sock did not appear" >&2
  return 1
}

export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
export GIT_AUTHOR_DATE="2026-11-01T12:00:00Z" GIT_COMMITTER_DATE="2026-11-01T12:00:00Z"

pass=0
fail=0

cmp_json() {
  local label=$1
  local a=$2
  local b=$3
  local out
  if out=$("$bun" -e '
    const [a, b] = process.argv.slice(1).map((s) => JSON.parse(s));
    const norm = (v) => {
      if (Array.isArray(v)) return v.map(norm);
      if (v && typeof v === "object") {
        const o = {};
        for (const k of Object.keys(v).sort()) o[k] = norm(v[k]);
        return o;
      }
      return v;
    };
    const sa = JSON.stringify(norm(a), null, 2);
    const sb = JSON.stringify(norm(b), null, 2);
    if (sa !== sb) {
      console.error("--- bun ---\n" + sa + "\n--- rs ---\n" + sb);
      process.exit(1);
    }
  ' "$a" "$b" 2>&1); then
    pass=$((pass + 1))
  else
    echo "FAIL [$label]:" >&2
    echo "$out" >&2
    fail=$((fail + 1))
  fi
}

cmp_status_and_json() {
  local label=$1
  local url_bun=$2
  local url_rs=$3
  local method=${4:-GET}
  local body=${5:-}
  local expected=${6:-}
  local rb rr sb sr
  if [ -n "$body" ]; then
    rb=$(curl -sS -X "$method" -H 'content-type: application/json' -d "$body" -w $'\n%{http_code}' "$url_bun")
    rr=$(curl -sS -X "$method" -H 'content-type: application/json' -d "$body" -w $'\n%{http_code}' "$url_rs")
  else
    rb=$(curl -sS -X "$method" -w $'\n%{http_code}' "$url_bun")
    rr=$(curl -sS -X "$method" -w $'\n%{http_code}' "$url_rs")
  fi
  sb="${rb##*$'\n'}"; rb="${rb%$'\n'*}"
  sr="${rr##*$'\n'}"; rr="${rr%$'\n'*}"
  if [ "$sb" != "$sr" ]; then
    echo "FAIL [$label]: status bun=$sb rs=$sr" >&2
    echo "  bun: $rb" >&2
    echo "  rs : $rr" >&2
    fail=$((fail + 1))
    return
  fi
  if [ -n "$expected" ] && [ "$sb" != "$expected" ]; then
    echo "FAIL [$label]: expected HTTP $expected, got $sb" >&2
    echo "  bun: $rb" >&2
    echo "  rs : $rr" >&2
    fail=$((fail + 1))
    return
  fi
  cmp_json "$label" "$rb" "$rr"
}

start_pair() {
  local tag=$1
  local root_bun=$2
  local root_rs=$3
  local cfg_bun=$4
  local cfg_rs=$5
  local sock_bun=$6
  local sock_rs=$7
  local uniso=$8

  PB=$(free_port)
  PR=$(free_port)
  if [ "$PB" = 7850 ] || [ "$PR" = 7850 ] || [ "$PB" = "$PR" ]; then
    echo "FAIL [$tag]: unusable free ports bun=$PB rust=$PR" >&2
    return 1
  fi
  local extra_bun=() extra_rs=()
  if [ -n "$sock_bun" ]; then
    extra_bun+=(CANOPY_STAGE_SOCKET="$sock_bun")
    extra_rs+=(CANOPY_STAGE_SOCKET="$sock_rs")
  fi
  if [ "$uniso" = "1" ]; then
    extra_bun+=(CANOPY_INCUBATOR_UNISOLATED=1)
    extra_rs+=(CANOPY_INCUBATOR_UNISOLATED=1)
  fi

  env -i PATH="$SAFE_PATH" HOME="$S/home" TZ="${TZ:-UTC}" \
    CANOPY_CONFIG_DIR="$cfg_bun" CANOPY_TMUX=0 CANOPY_RUN_NAMES=0 \
    "${extra_bun[@]}" \
    "$bun" "$here/bin/canopy.ts" ui --no-open --port "$PB" "$root_bun" \
    >"$S/$tag-bun.log" 2>&1 &
  BUN_PID=$!
  pids+=("$BUN_PID")

  env -i PATH="$SAFE_PATH" HOME="$S/home" TZ="${TZ:-UTC}" \
    CANOPY_CONFIG_DIR="$cfg_rs" CANOPY_TMUX=0 CANOPY_RUN_NAMES=0 \
    "${extra_rs[@]}" \
    "$server" --host 127.0.0.1 --port "$PR" --web "$here/dist/web" "$root_rs" \
    >"$S/$tag-rs.log" 2>&1 &
  RS_PID=$!
  pids+=("$RS_PID")

  wait_http "$PB" "$S/$tag-bun.log"
  wait_http "$PR" "$S/$tag-rs.log"
}

stop_pair() {
  local bun_pid=$BUN_PID rs_pid=$RS_PID
  kill "$bun_pid" "$rs_pid" 2>/dev/null || true
  wait "$bun_pid" "$rs_pid" 2>/dev/null || true
  forget_pid "$bun_pid"
  forget_pid "$rs_pid"
}

start_runners() {
  local tag=$1
  local root_bun=$2
  local root_rs=$3
  local mode=$4
  local login_mode=$5

  SOCK_BUN="$S/$tag-bun.sock"
  SOCK_RS="$S/$tag-rs.sock"
  mkdir -p "$root_bun/_incubator" "$root_rs/_incubator"

  env -i PATH="$SAFE_PATH" HOME="$S/home" TZ="${TZ:-UTC}" \
    CANOPY_STAGE_PARITY_SH="$S/bin/stage-sh" \
    "$bun" "$S/runner-harness.ts" "$SOCK_BUN" "$root_bun/_incubator" "$mode" "$login_mode" \
    >"$S/$tag-runner-bun.log" 2>&1 &
  RB_PID=$!
  pids+=("$RB_PID")

  env -i PATH="$SAFE_PATH" HOME="$S/home" TZ="${TZ:-UTC}" \
    CANOPY_STAGE_PARITY_SH="$S/bin/stage-sh" \
    "$bun" "$S/runner-harness.ts" "$SOCK_RS" "$root_rs/_incubator" "$mode" "$login_mode" \
    >"$S/$tag-runner-rs.log" 2>&1 &
  RR_PID=$!
  pids+=("$RR_PID")

  wait_sock "$SOCK_BUN"
  wait_sock "$SOCK_RS"
}

stop_runners() {
  local rb_pid=$RB_PID rr_pid=$RR_PID
  kill "$rb_pid" "$rr_pid" 2>/dev/null || true
  wait "$rb_pid" "$rr_pid" 2>/dev/null || true
  forget_pid "$rb_pid"
  forget_pid "$rr_pid"
}

wait_stages_field() {
  local port=$1
  local expr=$2
  for _ in $(seq 1 80); do
    local body
    body=$(curl -sf "http://127.0.0.1:$port/api/incubator/stages" 2>/dev/null || echo '{}')
    if "$bun" -e "const d = JSON.parse(process.argv[1]); process.exit(($expr) ? 0 : 1)" "$body"; then
      return 0
    fi
    sleep 0.05
  done
  echo "FAIL: stages on :$port did not satisfy ($expr); last=$body" >&2
  return 1
}

# Bun binds before it finishes reading the stage hello and adopting the
# incubator lock.  The first tree scan can therefore legitimately predate the
# runner's availability.  Wait for that startup work to settle before using
# a route whose answer depends on it; the Rust server primes the same state.
wait_stage_startup() {
  local port=$1
  local body='{}'
  for _ in $(seq 1 240); do
    body=$(curl -sf "http://127.0.0.1:$port/api/incubator/stages" 2>/dev/null || echo '{}')
    if "$bun" -e 'const d = JSON.parse(process.argv[1]); process.exit(d.notKeeping === null ? 0 : 1)' "$body"; then
      return 0
    fi
    sleep 0.05
  done
  echo "FAIL: stages on :$port did not finish startup; last=$body" >&2
  return 1
}

rescan_bun() {
  local port=$1
  local code
  code=$(curl -sS -o /dev/null -w '%{http_code}' -X POST "http://127.0.0.1:$port/api/rescan")
  if [ "$code" != 200 ]; then
    echo "FAIL: Bun rescan on :$port returned HTTP $code" >&2
    return 1
  fi
}

# The health watch reports asynchronously after the startup hello.
wait_stage_health() {
  local port=$1 expected=$2 body checks
  for _ in $(seq 1 240); do
    body=$(curl -fsS "http://127.0.0.1:$port/api/health") || return 1
    if checks=$("$bun" -e '
      const { checks } = JSON.parse(process.argv[1]);
      const rows = ["canopy:stages", "canopy:stage-login"].map(id => checks.find(c => c.id === id));
      if (!rows.every(c => c?.state === process.argv[2])) process.exit(1);
      console.log(JSON.stringify(rows.map(({ id, label, scope, heal, state, why, detail }) =>
        ({ id, label, scope, heal, state, why, detail }))));
    ' "$body" "$expected"); then
      echo "$checks"
      return 0
    fi
    sleep 0.05
  done
  echo "FAIL: stage and login checks on :$port never reported $expected" >&2
  return 1
}

# ---------- Phase 1: /api/incubator/stages & /api/health across modes ----------
for side in bun rs; do
  mkdir -p "$S/p1-$side/root/app" "$S/p1-$side/cfg/worktrees"
  git init -q -b main "$S/p1-$side/root/app"
  git -C "$S/p1-$side/root/app" commit -q --allow-empty -m first
  printf '{"self":"scratch"}\n' >"$S/p1-$side/cfg/config.json"
done

# 1a. Fenced runner with token login
start_runners p1a "$S/p1-bun/root" "$S/p1-rs/root" fenced token
start_pair p1a "$S/p1-bun/root" "$S/p1-rs/root" "$S/p1-bun/cfg" "$S/p1-rs/cfg" "$SOCK_BUN" "$SOCK_RS" 0
wait_stages_field "$PB" "d.isolated === true"
wait_stages_field "$PR" "d.isolated === true"
wait_stage_startup "$PB"
wait_stage_startup "$PR"
cmp_status_and_json "p1a stages fenced+token" "http://127.0.0.1:$PB/api/incubator/stages" "http://127.0.0.1:$PR/api/incubator/stages" GET "" 200
health_b=$(wait_stage_health "$PB" ok)
health_r=$(wait_stage_health "$PR" ok)
cmp_json "p1a health fenced+token" "$health_b" "$health_r"
stop_pair
stop_runners

# 1b. Unfenced runner with expired login
start_runners p1b "$S/p1-bun/root" "$S/p1-rs/root" answered expired
start_pair p1b "$S/p1-bun/root" "$S/p1-rs/root" "$S/p1-bun/cfg" "$S/p1-rs/cfg" "$SOCK_BUN" "$SOCK_RS" 0
wait_stages_field "$PB" "d.unfenced !== null && d.login !== null"
wait_stages_field "$PR" "d.unfenced !== null && d.login !== null"
wait_stage_startup "$PB"
wait_stage_startup "$PR"
cmp_status_and_json "p1b stages unfenced+expired" "http://127.0.0.1:$PB/api/incubator/stages" "http://127.0.0.1:$PR/api/incubator/stages" GET "" 200
health_b=$(wait_stage_health "$PB" down)
health_r=$(wait_stage_health "$PR" down)
cmp_json "p1b health unfenced+expired" "$health_b" "$health_r"
stop_pair
stop_runners

# 1c. Runner down (socket does not exist)
start_pair p1c "$S/p1-bun/root" "$S/p1-rs/root" "$S/p1-bun/cfg" "$S/p1-rs/cfg" "$S/no-bun.sock" "$S/no-rs.sock" 0
wait_stage_startup "$PB"
wait_stage_startup "$PR"
cmp_status_and_json "p1c stages runner-down" "http://127.0.0.1:$PB/api/incubator/stages" "http://127.0.0.1:$PR/api/incubator/stages" GET "" 200
stop_pair

# 1d. Unisolated mode
start_pair p1d "$S/p1-bun/root" "$S/p1-rs/root" "$S/p1-bun/cfg" "$S/p1-rs/cfg" "" "" 1
wait_stage_startup "$PB"
wait_stage_startup "$PR"
cmp_status_and_json "p1d stages unisolated" "http://127.0.0.1:$PB/api/incubator/stages" "http://127.0.0.1:$PR/api/incubator/stages" GET "" 200
stop_pair

# 1e. Off mode
start_pair p1e "$S/p1-bun/root" "$S/p1-rs/root" "$S/p1-bun/cfg" "$S/p1-rs/cfg" "" "" 0
wait_stage_startup "$PB"
wait_stage_startup "$PR"
cmp_status_and_json "p1e stages off" "http://127.0.0.1:$PB/api/incubator/stages" "http://127.0.0.1:$PR/api/incubator/stages" GET "" 200
stop_pair

# ---------- Phase 2: Seed git, refusals, runs & flows through startStageRunner ----------
for side in bun rs; do
  seed="$S/p2-$side/root/_incubator/coin"
  mkdir -p "$seed/.canopy/workflows" "$S/p2-$side/cfg"
  printf '{"self":"scratch"}\n' >"$S/p2-$side/cfg/config.json"
  git init -q -b main "$seed"
  cat >"$seed/.canopy/workflows/stagecheck.md" <<'MD'
---
blurb: stage runner flow check
---

## Work
check: test "$STAGE_PARITY_MARKER" = runner && printf '%s\\n' stage-check-ok

Do the stage work.

## Clarify
after: Work
check: @questions

## Research
after: Clarify
check: @pick-check

## Retro
after: Research
check: @advice
MD
  printf '# Intent\n' >"$seed/.canopy/intent.md"
  printf '[{"question":"Who will use it?"}]\n' >"$seed/.canopy/questions.json"
  printf '# Research\n' >"$seed/.canopy/research.md"
  printf '{"kind":"new","host":"vercel","why":"nothing close"}\n' >"$seed/.canopy/pick.json"
  printf '# Retro\n' >"$seed/.canopy/retro.md"
  printf '[{"key":"quick-check","lesson":"Run the checks first"}]\n' >"$seed/.canopy/advice.json"
  git -C "$seed" add .
  git -C "$seed" commit -q -m "seed init"
done

start_runners p2 "$S/p2-bun/root" "$S/p2-rs/root" fenced token
start_pair p2 "$S/p2-bun/root" "$S/p2-rs/root" "$S/p2-bun/cfg" "$S/p2-rs/cfg" "$SOCK_BUN" "$SOCK_RS" 0
wait_stages_field "$PB" "d.isolated === true"
wait_stages_field "$PR" "d.isolated === true"
wait_stage_startup "$PB"
wait_stage_startup "$PR"
rescan_bun "$PB"

# Seed git status through seedGitThrough.  The initial scan intentionally
# precedes the first runner hello, so a seed can be present with a null status
# until a run's fresh-status read (or Rust's scheduled refresh) catches up.
wait_seed_tree() {
  local port=$1
  local body='{}'
  for _ in $(seq 1 700); do
    body=$(curl -sf "http://127.0.0.1:$port/api/tree" 2>/dev/null || echo '{}')
    if "$bun" -e '
      const t = JSON.parse(process.argv[1]);
      const r = (t.repos || []).find((x) => x.id === "_incubator/coin");
      const s = r?.status;
      process.exit(r && s && s.branch === "main" && Array.isArray(s.files) && s.files.length === 0 && s.ahead === 0 && s.behind === 0 ? 0 : 1);
    ' "$body"; then
      "$bun" -e '
        const t = JSON.parse(process.argv[1]);
        const r = (t.repos || []).find((x) => x.id === "_incubator/coin");
        const s = r.status;
        console.log(JSON.stringify({ id: r.id, name: r.name, branch: s.branch, dirty: s.files.length > 0 || s.ahead > 0, ahead: s.ahead, behind: s.behind }));
      ' "$body"
      return 0
    fi
    sleep 0.05
  done
  echo "FAIL: seeded repo on :$port never reached a clean main status; last=$body" >&2
  return 1
}

# Seed run refusals
cmp_status_and_json "p2 seed branch refusal" \
  "http://127.0.0.1:$PB/api/repos/run?id=_incubator%2Fcoin" "http://127.0.0.1:$PR/api/repos/run?id=_incubator%2Fcoin" POST \
  '{"action":"ask","note":"hi","branch":true}' 400
cmp_status_and_json "p2 seed canopyTools refusal" \
  "http://127.0.0.1:$PB/api/repos/run?id=_incubator%2Fcoin" "http://127.0.0.1:$PR/api/repos/run?id=_incubator%2Fcoin" POST \
  '{"action":"ask","note":"hi","canopyTools":true}' 400
cmp_status_and_json "p2 seed loadout refusal" \
  "http://127.0.0.1:$PB/api/repos/run?id=_incubator%2Fcoin" "http://127.0.0.1:$PR/api/repos/run?id=_incubator%2Fcoin" POST \
  '{"action":"ask","note":"hi","loadout":"foo"}' 400

# Stage run through real startStageRunner (job mode: permission prompt + answer over stdin!)
printf 'job\n' >"$S/mode"
rb_start=$(curl -sS -X POST -H 'content-type: application/json' -w $'\n%{http_code}' \
  -d '{"action":"ask","note":"say hi"}' \
  "http://127.0.0.1:$PB/api/repos/run?id=_incubator%2Fcoin")
rr_start=$(curl -sS -X POST -H 'content-type: application/json' -w $'\n%{http_code}' \
  -d '{"action":"ask","note":"say hi"}' \
  "http://127.0.0.1:$PR/api/repos/run?id=_incubator%2Fcoin")
rb_code="${rb_start##*$'\n'}"; rb_start="${rb_start%$'\n'*}"
rr_code="${rr_start##*$'\n'}"; rr_start="${rr_start%$'\n'*}"
id_b=$("$bun" -e 'console.log(JSON.parse(process.argv[1]).id || "")' "$rb_start")
id_r=$("$bun" -e 'console.log(JSON.parse(process.argv[1]).id || "")' "$rr_start")
if [ "$rb_code" != 201 ] || [ "$rr_code" != 201 ] || [ -z "$id_b" ] || [ -z "$id_r" ]; then
  echo "FAIL [p2 stage run start]: bun=$rb_start rs=$rr_start" >&2
  fail=$((fail + 1))
else
  wait_run_prompt() {
    local port=$1 id=$2
    for _ in $(seq 1 120); do
      local body
      body=$(curl -sf "http://127.0.0.1:$port/api/runs")
      local pid
      pid=$("$bun" -e '
        const r = JSON.parse(process.argv[1]).find((x) => x.id === process.argv[2]);
        console.log(r?.status === "waiting" && r.prompt?.id ? r.prompt.id : "");
      ' "$body" "$id")
      if [ -n "$pid" ]; then
        echo "$pid"
        return 0
      fi
      sleep 0.05
    done
    echo "FAIL: run $id on :$port never asked a prompt" >&2
    return 1
  }
  pb_prompt=$(wait_run_prompt "$PB" "$id_b")
  pr_prompt=$(wait_run_prompt "$PR" "$id_r")
  curl -sf -X POST -H 'content-type: application/json' \
    -d "{\"id\":\"$id_b\",\"promptId\":\"$pb_prompt\",\"answer\":{\"kind\":\"allow\"}}" \
    "http://127.0.0.1:$PB/api/runs/answer" >/dev/null
  curl -sf -X POST -H 'content-type: application/json' \
    -d "{\"id\":\"$id_r\",\"promptId\":\"$pr_prompt\",\"answer\":{\"kind\":\"allow\"}}" \
    "http://127.0.0.1:$PR/api/runs/answer" >/dev/null

  wait_run_done() {
    local port=$1 id=$2
    for _ in $(seq 1 120); do
      local body
      body=$(curl -sf "http://127.0.0.1:$port/api/runs")
      if "$bun" -e '
        const r = JSON.parse(process.argv[1]).find((x) => x.id === process.argv[2]);
        process.exit(r?.status === "done" ? 0 : 1);
      ' "$body" "$id"; then
        return 0
      fi
      sleep 0.05
    done
    echo "FAIL: run $id on :$port did not finish; last=$body" >&2
    return 1
  }
  wait_run_done "$PB" "$id_b"
  wait_run_done "$PR" "$id_r"
  shape_run() {
    local port=$1 id=$2
    local body
    body=$(curl -sf "http://127.0.0.1:$port/api/runs")
    "$bun" -e '
      const r = JSON.parse(process.argv[1]).find((x) => x.id === process.argv[2]);
      if (!r || r.status !== "done" || typeof r.result?.text !== "string" || !r.result.text.trim()) {
        console.error("stage run did not finish successfully");
        process.exit(1);
      }
      const text = (r.result?.text ?? "").replaceAll(process.argv[2], "<RUN_ID>");
      console.log(JSON.stringify({
        repoId: r.repoId,
        action: r.action,
        status: r.status,
        harness: r.harness,
        resultText: text,
        error: r.error ?? null,
        away: r.away ?? null,
      }));
    ' "$body" "$id"
  }
  cmp_json "p2 stage run settled" "$(shape_run "$PB" "$id_b")" "$(shape_run "$PR" "$id_r")"
  seed_tree_b=$(wait_seed_tree "$PB")
  seed_tree_r=$(wait_seed_tree "$PR")
  cmp_json "p2 seed repo in /api/tree" "$seed_tree_b" "$seed_tree_r"
fi

# Stage flow with shell check through real startStageRunner
printf 'chat\n' >"$S/mode"
fb_start=$(curl -sS -X POST -H 'content-type: application/json' -w $'\n%{http_code}' \
  -d '{"workflow":"stagecheck","note":"check it"}' \
  "http://127.0.0.1:$PB/api/repos/flow?id=_incubator%2Fcoin")
fr_start=$(curl -sS -X POST -H 'content-type: application/json' -w $'\n%{http_code}' \
  -d '{"workflow":"stagecheck","note":"check it"}' \
  "http://127.0.0.1:$PR/api/repos/flow?id=_incubator%2Fcoin")
fb_code="${fb_start##*$'\n'}"; fb_start="${fb_start%$'\n'*}"
fr_code="${fr_start##*$'\n'}"; fr_start="${fr_start%$'\n'*}"
fid_b=$("$bun" -e 'console.log(JSON.parse(process.argv[1]).id || "")' "$fb_start")
fid_r=$("$bun" -e 'console.log(JSON.parse(process.argv[1]).id || "")' "$fr_start")
if [ "$fb_code" != 201 ] || [ "$fr_code" != 201 ] || [ -z "$fid_b" ] || [ -z "$fid_r" ]; then
  echo "FAIL [p2 stage flow start]: bun=$fb_start rs=$fr_start" >&2
  fail=$((fail + 1))
else
  wait_flow_done() {
    local port=$1 id=$2
    for _ in $(seq 1 120); do
      local body
      body=$(curl -sf "http://127.0.0.1:$port/api/flows")
      if "$bun" -e '
        const f = JSON.parse(process.argv[1]).find((x) => x.id === process.argv[2]);
        process.exit(f?.status === "done" ? 0 : 1);
      ' "$body" "$id"; then
        return 0
      fi
      sleep 0.05
    done
    echo "FAIL: run $id on :$port did not finish; last=$body" >&2
    return 1
  }
  wait_flow_done "$PB" "$fid_b"
  wait_flow_done "$PR" "$fid_r"
  assert_flow_success() {
    local port=$1 id=$2
    local body
    body=$(curl -sf "http://127.0.0.1:$port/api/flows")
    "$bun" -e '
      const f = JSON.parse(process.argv[1]).find((x) => x.id === process.argv[2]);
      const checked = f?.steps?.some((s) => s.status === "passed" && s.check?.exit === 0 && String(s.check?.output ?? "").includes("stage-check-ok"));
      const builtins = [["Clarify", "1 questions"], ["Research", "pick ok: new on vercel"], ["Retro", "1 piece of advice"]];
      if (!checked || f.status !== "done" || !builtins.every(([name, output]) =>
        f.steps.some((s) => s.name === name && s.status === "passed" && s.check?.exit === 0 && s.check.output === output))) {
        console.error("stage workflow checks did not pass", f?.steps);
        process.exit(1);
      }
    ' "$body" "$id"
  }
  assert_flow_success "$PB" "$fid_b"
  assert_flow_success "$PR" "$fid_r"
  shape_flow() {
    local port=$1 id=$2
    local body
    body=$(curl -sf "http://127.0.0.1:$port/api/flows")
    "$bun" -e '
      const f = JSON.parse(process.argv[1]).find((x) => x.id === process.argv[2]);
      console.log(JSON.stringify({
        repoId: f.repoId,
        workflow: f.workflow,
        status: f.status,
        steps: f.steps.map((s) => ({
          name: s.name,
          status: s.status,
          checkExit: s.check?.exit ?? null,
          checkOutput: s.check?.output ?? null,
        })),
      }));
    ' "$body" "$id"
  }
  cmp_json "p2 stage flow settled" "$(shape_flow "$PB" "$fid_b")" "$(shape_flow "$PR" "$fid_r")"
fi

stop_pair
stop_runners

# ---------- Phase 3: Stage run refused 503 when stages are off ----------
start_pair p3 "$S/p2-bun/root" "$S/p2-rs/root" "$S/p2-bun/cfg" "$S/p2-rs/cfg" "" "" 0
cmp_status_and_json "p3 seed run refused when stages off" \
  "http://127.0.0.1:$PB/api/repos/run?id=_incubator%2Fcoin" "http://127.0.0.1:$PR/api/repos/run?id=_incubator%2Fcoin" POST \
  '{"action":"ask","note":"hi"}' 503
stop_pair

echo "stage parity: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
