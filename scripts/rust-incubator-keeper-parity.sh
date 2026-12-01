#!/usr/bin/env bash
# Drives the incubator's keeper through a scratch Bun server and a scratch
# canopy-server side by side, one step at a time, and after each step
# compares what the two did, byte for byte once ids, clocks, ports, pids
# and scratch paths are named alike:
#   1. every HTTP answer of the step (status and body),
#   2. the frames each server sent on /api/events during the step,
#   3. the state files: everything under <config>/incubator and
#      <config>/flows, the stages' shared copies under _incubator/.shared,
#      and in each seed the tracked files, `git log --format='%an|%s'` and
#      `git status --porcelain`.
# Each step prints one `ok` line, or a FAIL with the difference, and the
# run ends at the first FAIL, since every later step stands on the one
# before it. Exits 1 when canopy-server did something other than what the
# Bun server did. The last line is `incubator keeper steps same: N of M`.
#
# The steps: the reads before any project, the intake's refusals, a project
# created, clarify run through the stage runner to its questions, answers
# and their refusals, a pick the incubator's check refuses and one it
# passes, a second project with more input, a skip, a continue past a
# failed check, a stop with its retro and the advice folded in, the advice
# routes, a hand-off answered with none waiting, a dismissal, a restart of
# both servers and a retry after it, a second server on the same config
# dir, and stages off with the queue live and held.
#
# What is left out of a compare on purpose is marked KNOWN in the driver,
# scripts/rust-incubator-keeper-parity.py, with the reason: a scan frame's
# key order, repeats and card statuses, a flow record's `before`, and a yes
# to advice, which canopy-server answers 501.
#
# Each server gets a launch root of its own (one git repo, app), a config
# dir of its own and a stage runner of its own: the TypeScript
# startStageRunner on a Unix socket, fenced, with a token login. Both run
# under env -i with a scratch HOME, the shell's TZ when it has one, no
# tmux, no broker, no gateway key, no VERCEL_TOKEN or FIREBASE_TOKEN, no
# vault token and no speech model, on free ports, with a PATH of a scratch
# bin folder, /usr/bin and /bin. Git may use the file transport only and
# every proxy variable points at a closed local port, so nothing either
# server starts can reach past 127.0.0.1. Neither touches ~/.config/canopy
# or port 7850.
#
# The scratch bin's `claude` is the stand-in src/core/testdata/fake-claude.ts
# under bun, in the mode the file `mode` names. Before a run's first turn
# it waits while the file `hold` exists, so a step can end with a stage's
# run started and not yet answered, and it copies the folder `plan` into
# the seed it runs in: that is how a stage's files (.canopy/intent.md,
# questions.json, pick.json and the rest) get written. The scratch bin's
# `gh` answers the two reads an extend pick's check makes. The script
# checks with `which -a` that the scratch PATH finds no other claude, and
# that the stand-in gh is the first it finds.
#
#   bash scripts/rust-incubator-keeper-parity.sh
#
# CANOPY_PARITY_KEEP=1 keeps the scratch dir for inspection.
set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
bun=$(command -v bun)
server="$here/rust/target/debug/canopy-server"

(cd "$here/rust" && cargo build -q -p canopy-server)
[ -f "$here/dist/web/index.html" ] || (cd "$here" && bun run build >/dev/null)

# Stage runners use a Unix socket. macOS limits its path to 104 bytes, so
# the scratch tree is short and never below an arbitrary TMPDIR.
S=$(mktemp -d /tmp/ckp.XXXXXX)
S=$(cd "$S" && pwd -P)
: >"$S/pids"
stop_all() {
  local p
  # the newest first: event streams and second servers before the servers
  # and the runners they talk to
  for p in $(sed '1!G;h;$!d' "$S/pids" 2>/dev/null); do kill "$p" 2>/dev/null || true; done
  for p in $(cat "$S/pids" 2>/dev/null); do
    for _ in $(seq 1 50); do
      kill -0 "$p" 2>/dev/null || break
      sleep 0.1
    done
    kill -9 "$p" 2>/dev/null || true
  done
  if [ "${CANOPY_PARITY_KEEP:-}" = 1 ]; then
    echo "kept $S"
  else
    rm -rf "$S"
  fi
}
trap stop_all EXIT

mkdir -p "$S/bin" "$S/home" "$S/plan"
printf 'chat\n' >"$S/mode"
cat >"$S/bin/claude" <<SH
#!/bin/sh
# Only a run reads its turns from stdin. Anything else canopy asks a claude
# (a name for a run) gets no answer.
run=0
for a in "\$@"; do
  [ "\$a" = --no-session-persistence ] && exit 1
  [ "\$a" = --input-format ] && run=1
done
if [ "\$run" = 1 ]; then
  while [ -e "$S/hold" ]; do sleep 0.05; done
  cp -R "$S/plan/." .
fi
FAKE_CLAUDE_MODE=\$(cat "$S/mode") exec "$bun" "$here/src/core/testdata/fake-claude.ts" "\$@"
SH
chmod +x "$S/bin/claude"
# gh, for the two reads an extend pick's check makes of its target and of
# the login. Everything else is refused, and nothing here calls out.
cat >"$S/bin/gh" <<'SH'
#!/bin/sh
if [ "$1" = api ] && [ "$2" = user ]; then
  printf '{"login":"scratch"}\n'
  exit 0
fi
if [ "$1" = api ] && [ "$2" = repos/scratch/app ]; then
  printf '{"name":"app","archived":false,"owner":{"login":"scratch"},"permissions":{"push":true}}\n'
  exit 0
fi
echo "the stand-in gh answers only api user and api repos/scratch/app" >&2
exit 1
SH
chmod +x "$S/bin/gh"

# Do not inherit package-manager directories such as /usr/local/bin: a real
# claude, codex or agy there would make the stage runner advertise a host
# harness instead of the stand-in.
SAFE_PATH="$S/bin:/usr/bin:/bin"
found=$(env -i PATH="$SAFE_PATH" sh -c 'which -a claude codex agy 2>/dev/null' || true)
if [ "$found" != "$S/bin/claude" ]; then
  echo "FAIL: the scratch PATH finds more than the stand-in claude: $found" >&2
  exit 1
fi
# a gh the system installed under /usr/bin is behind the stand-in, which is all it has to be
found=$(env -i PATH="$SAFE_PATH" sh -c 'command -v gh' || true)
if [ "$found" != "$S/bin/gh" ]; then
  echo "FAIL: the scratch PATH finds a gh before the stand-in: $found" >&2
  exit 1
fi

cat >"$S/runner-harness.ts" <<TS
import { startStageRunner } from "${here}/src/stage/runner";

const [socket, root] = process.argv.slice(2);
const env: Record<string, string | undefined> = {
  PATH: process.env["PATH"],
  HOME: process.env["HOME"],
  CANOPY_FENCE_PROBE: "http://probe.test/",
};
const { stop } = await startStageRunner({
  socket: socket!,
  root: root!,
  env,
  // the fence holds: the probe never gets through
  probe: async () => ({ result: "blocked" }) as const,
  fenceEvery: 60_000,
  writable: async () => false,
  login: async () => ({ how: "token" as const }),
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

export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
export GIT_AUTHOR_DATE="2026-11-01T12:00:00Z" GIT_COMMITTER_DATE="2026-11-01T12:00:00Z"

# The steps and every compare are in the driver beside this script.
python3 "$here/scripts/rust-incubator-keeper-parity.py" "$S" "$here" "$bun" "$server" "$SAFE_PATH"
