#!/usr/bin/env bash
# Shells on tmux, side by side: starts a scratch Bun server and a scratch
# canopy-server, each with tmux on and a config dir of its own (so each has
# its own tmux server on <config>/tmux.sock), opens one shell on each over
# the /api/term websocket with a ticket, as the page does, and drives both
# through the same steps: the list, the kept records, the pane's text and
# screen, watched and agent, image uploads, command and session listings,
# transcript lookup with a scratch record and a
# stand-in Codex process, a rename and a move, the socket leaving, the end,
# and the refusals (a task, a remote shell, a rejoin for a shell that is
# gone, a malformed name, an unknown repo, keys for no shell). Each answer is
# compared as JSON with keys sorted, millisecond clocks masked and
# canopy-server's config dir named as the Bun server's. Exits 1 when a step
# differs.
#
# Every tmux command here carries the scratch socket (-S), and the scratch
# dir sits under /tmp so the socket's path stays short. Both servers run
# under env -i with a scratch HOME, CANOPY_TAILCHAN_URL=off and loopback
# auth, so neither reads ~/.config/canopy, dials a broker or takes port 7850.
#
#   bash scripts/rust-shell-parity.sh
#
# CANOPY_PARITY_KEEP=1 keeps the scratch dir with both answers to each step
# (bun.<step>, rs.<step>) and both logs.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
bun=$(command -v bun)
tmux=$(command -v tmux || true)
if [ -z "$tmux" ]; then
  echo "no tmux on this machine: nothing to compare" >&2
  exit 0
fi
server="$here/rust/target/debug/canopy-server"
(cd "$here/rust" && cargo build -q -p canopy-server)
[ -f "$here/dist/web/index.html" ] || (cd "$here" && bun run build >/dev/null)

S=$(mktemp -d /tmp/csp.XXXXXX)
S=$(cd "$S" && pwd -P)
pids=()
stop() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  for side in bun rs; do
    [ -S "$S/config-$side/tmux.sock" ] && "$tmux" -S "$S/config-$side/tmux.sock" kill-server 2>/dev/null || true
  done
  [ "${CANOPY_PARITY_KEEP:-}" = 1 ] && echo "kept $S" || rm -rf "$S"
}
trap stop EXIT

mkdir -p "$S/root" "$S/home" "$S/seed/shells" "$S/bin"
ln -s "$tmux" "$S/bin/tmux"
# A login shell on macOS rebuilds PATH. Keep the fixture agent first and
# give the driver a prompt that survives tmux trimming trailing spaces.
cat >"$S/home/.bash_profile" <<'PROFILE'
export PATH="$HOME/../bin:/usr/bin:/bin"
PS1='CANOPY-PARITY> '
PROFILE
for r in app web; do
  git init -q -b main "$S/root/$r"
  git -C "$S/root/$r" -c user.name=t -c user.email=t@t commit -q --allow-empty -m first
done
mkdir -p "$S/root/app/.claude/commands" "$S/home/.codex/skills/unit-check"
printf '%s\n' 'Check the current branch' >"$S/root/app/.claude/commands/check-branch.md"
printf '%s\n' '---' 'description: Run the unit tests' '---' >"$S/home/.codex/skills/unit-check/SKILL.md"
echo '{"self": "scratch"}' >"$S/seed/config.json"
# Scratch Claude and Codex transcripts. The server reads the same HOME on
# both sides, so their response paths are comparable after the config-dir
# mask below. Claude's newer file is selected only because it contains a
# typed user line; the Codex rollout is selected from today's local folder.
proj=$(printf '%s' "$S/root/app" | sed 's/[^A-Za-z0-9]/-/g')
mkdir -p "$S/home/.claude/projects/$proj"
printf '%s\n' '{"type":"user","message":{"content":"older transcript"}}' \
  >"$S/home/.claude/projects/$proj/0f5e2c1a-1111-4222-8333-444455556666.jsonl"
printf '%s\n' '{"type":"user","message":{"content":"newer transcript"}}' \
  >"$S/home/.claude/projects/$proj/9a8b7c6d-aaaa-4bbb-8ccc-ddddeeeeffff.jsonl"
day=$(TZ=UTC date +%Y/%m/%d)
mkdir -p "$S/home/.codex/sessions/$day"
printf '%s\n' "{\"type\":\"session_meta\",\"payload\":{\"id\":\"12345678-0000-4000-8000-000000000000\",\"cwd\":\"$S/root/app\",\"source\":\"cli\"}}" \
  >"$S/home/.codex/sessions/$day/rollout-scratch-12345678.jsonl"
printf '%s\n' '{"type":"event_msg","payload":{"type":"user_message","message":"review the pending changes"}}' \
  >>"$S/home/.codex/sessions/$day/rollout-scratch-12345678.jsonl"
# The newest sessions are from different harnesses, within the same
# millisecond. Keeping the ns fractions changes their merged order.
python3 - "$S/home/.claude/projects/$proj" "$S/home/.codex/sessions/$day/rollout-scratch-12345678.jsonl" <<'PYTHON'
import os, pathlib, sys, time
claude = pathlib.Path(sys.argv[1])
base = time.time_ns() // 1_000_000 * 1_000_000
for file, offset in [
    (claude / "0f5e2c1a-1111-4222-8333-444455556666.jsonl", -1_000_000_000),
    (claude / "9a8b7c6d-aaaa-4bbb-8ccc-ddddeeeeffff.jsonl", 250_000),
    (sys.argv[2], 750_000),
]:
    os.utime(file, ns=(base + offset, base + offset))
PYTHON
# A real process shape without a real agent: /bin/sleep under the name
# codex is what paneAgent's command probe sees on both platforms.
sleepbin=$(command -v sleep || true)
[ -n "$sleepbin" ] || sleepbin=/bin/sleep
ln -s "$sleepbin" "$S/bin/codex"
# two kept records: one an hour old, offered, and one a month old, expired
now=$(date +%s)000
old=$((now - 30 * 86400000))
recent=$((now - 3600000))
echo "{\"id\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"repoId\":\"app\",\"path\":\"$S/root/app\",\"place\":\"strip\",\"startedAt\":$recent,\"savedAt\":$recent,\"lines\":3,\"agent\":null,\"label\":\"kept\"}" >"$S/seed/shells/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.json"
echo "{\"id\":\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\",\"repoId\":\"web\",\"path\":\"$S/root/web\",\"place\":\"panel\",\"startedAt\":$old,\"savedAt\":$old,\"lines\":1,\"agent\":\"claude\"}" >"$S/seed/shells/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.json"
# A scratch member can read only app. Exercise the caller gate with a real
# page token so the loopback owner used for the shell cannot mask a scope bug.
python3 - "$S" <<'PYTHON'
import hashlib, json, pathlib, secrets, sys, time
scratch = pathlib.Path(sys.argv[1])
token = secrets.token_urlsafe(32)
now = int(time.time() * 1000)
team, user = "t-aaaaaaaa", "p-cccccccc"
(scratch / "member-token").write_text(token)
(scratch / "seed" / "callers.json").write_text(json.dumps([{
    "hash": hashlib.sha256(token.encode()).hexdigest(), "id": "member-page",
    "label": "scope check", "kind": "page", "created": now, "used": now, "user": user
}]))
(scratch / "seed" / "people.json").write_text(json.dumps({
    "teams": [{"id": team, "name": "App", "folders": [str(scratch / "root" / "app")], "created": now}],
    "people": [{"id": user, "name": "Member", "role": "member", "teams": [team], "created": now}]
}))
PYTHON
for side in bun rs; do cp -R "$S/seed" "$S/config-$side"; done

free() { "$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);'; }
bp=$(free)
rp=$(free)
if [ "$bp" = 7850 ] || [ "$rp" = 7850 ]; then
  echo "a free port came back as 7850" >&2
  exit 1
fi
common=(HOME="$S/home" PATH="$S/bin:$(dirname "$bun"):/usr/local/bin:/usr/bin:/bin" SHELL=/bin/bash LANG=C.UTF-8 TZ=UTC
  CANOPY_LOOPBACK_AUTH=1 CANOPY_PREVIEW_PORTS=0 CANOPY_NO_DESKTOP=1 CANOPY_AGENT_SCAN=0 CANOPY_TAILCHAN_URL=off)
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-bun" \
  "$bun" "$here/bin/canopy.ts" ui "$S/root" --port "$bp" --no-open >"$S/bun.log" 2>&1 &
pids+=($!)
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-rs" \
  "$server" "$S/root" --port "$rp" --web "$here/dist/web" >"$S/rs.log" 2>&1 &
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
# Two tmux records exercise the route's early task and remote refusals. They
# are made after both servers bind so each side's own scratch socket holds
# them, and the shell list omits the task just as Bun does.
TASK=eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee
REMOTE=dddddddddddddddddddddddddddddddd
for side in bun rs; do
  sock="$S/config-$side/tmux.sock"
  env -i "${common[@]}" "$tmux" -S "$sock" -f "$here/lib/tmux.conf" new-session -d -s "canopy-$TASK" -c "$S/root/app" 'sleep 600'
  "$tmux" -S "$sock" -f "$here/lib/tmux.conf" set-option -t "canopy-$TASK" @canopy_repo app
  "$tmux" -S "$sock" -f "$here/lib/tmux.conf" set-option -t "canopy-$TASK" @canopy_path "$S/root/app"
  "$tmux" -S "$sock" -f "$here/lib/tmux.conf" set-option -t "canopy-$TASK" @canopy_task dev
  env -i "${common[@]}" "$tmux" -S "$sock" -f "$here/lib/tmux.conf" new-session -d -s "canopy-$REMOTE" 'sleep 600'
  "$tmux" -S "$sock" -f "$here/lib/tmux.conf" set-option -t "canopy-$REMOTE" @canopy_repo app
  "$tmux" -S "$sock" -f "$here/lib/tmux.conf" set-option -t "canopy-$REMOTE" @canopy_path ssh://other/srv/dev/app
done
# a page's stream on each, so the shell's socket has a device to name
for port in $bp $rp; do
  curl -sN "http://127.0.0.1:$port/api/events?client=0123456789abcdef&name=desk&platform=mac" >/dev/null 2>&1 &
  pids+=($!)
done
sleep 2

cat >"$S/drive.ts" <<'TS'
// One server through the steps, each answer saved as "status N\n<body>".
import assert from "node:assert/strict";
import { mkdir, stat, utimes } from "node:fs/promises";
import { join } from "node:path";
const [port, out, config] = process.argv.slice(2);
const base = `http://127.0.0.1:${port}`;
const ID = "0123456789abcdef0123456789abcdef";
const GONE = "ffffffffffffffffffffffffffffffff";
const TASK = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const REMOTE = "dddddddddddddddddddddddddddddddd";
const save = (step: string, status: number, body: string) => Bun.write(`${out}.${step}`, `status ${status}\n${body}`);
function checkJson(res: Response, status: number) {
  assert.equal(res.status, status, res.url);
  assert.equal(res.headers.get("content-type"), "application/json;charset=utf-8", res.url);
}
async function call(step: string, path: string, init?: RequestInit, status?: number) {
  const res = await fetch(base + path, init);
  if (status !== undefined) checkJson(res, status);
  await save(step, res.status, await res.text());
}
const post = (body: unknown): RequestInit => ({ method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
async function ticket(): Promise<string> {
  const res = await fetch(`${base}/api/auth/ticket`, post({ for: "term" }));
  return ((await res.json()) as { ticket: string }).ticket;
}
async function until(pred: () => boolean, what: string) {
  for (let i = 0; i < 300 && !pred(); i++) await Bun.sleep(50);
  if (!pred()) throw new Error(`gave up waiting for ${what}`);
}
async function waitAgent(want: string) {
  let last = "";
  for (let i = 0; i < 300; i++) {
    const res = await fetch(`${base}/api/terms/agent?term=${ID}`);
    last = await res.text();
    if (last === want) return;
    await Bun.sleep(50);
  }
  throw new Error(`gave up waiting for agent ${want}: ${last}`);
}
function open(q: Record<string, string>) {
  const ws = new WebSocket(`ws://127.0.0.1:${port}/api/term?${new URLSearchParams(q)}`);
  ws.binaryType = "arraybuffer";
  let text = "";
  const frames: string[] = [];
  let closed: { code: number; reason: string } | null = null;
  ws.onmessage = (e: MessageEvent<ArrayBuffer | string>) => {
    if (typeof e.data === "string") frames.push(e.data);
    else text += new TextDecoder().decode(new Uint8Array(e.data));
  };
  ws.onclose = (e) => (closed = { code: e.code, reason: e.reason });
  return { ws, text: () => text, frames, closed: () => closed };
}

const shell = open({ id: "app", term: ID, place: "panel", cols: "100", rows: "30", client: "0123456789abcdef", label: " parity ", ticket: await ticket() });
// typed once the prompt is up: a line sent while the shell starts is echoed
// early, and the Bun server counts no keystroke before the shell is held
await until(() => shell.text().includes("CANOPY-PARITY>"), "the prompt");
shell.ws.send(new TextEncoder().encode("printf 'parity-%s\\n' ok\n"));
await until(() => shell.text().includes("parity-ok"), "the shell's line");
await Bun.sleep(500);
await call("terms", "/api/terms");
await call("kept", "/api/terms/kept");
await call("text", `/api/terms/text?term=${ID}`);
await call("screen", `/api/terms/screen?term=${ID}`);
await call("watched", `/api/terms/watched?term=${ID}`);
await call("agent", `/api/terms/agent?term=${ID}`);
const mentions = await fetch(base + "/api/repos/mentions?id=app");
checkJson(mentions, 200);
const words = await mentions.json();
assert.ok(words.some((w) => w.name === "check-branch" && w.harness === "claude"));
assert.ok(words.some((w) => w.name === "unit-check" && w.harness === "codex"));
await save("mentions", mentions.status, JSON.stringify(words));
const resumable = await fetch(base + "/api/repos/resumable?id=app");
checkJson(resumable, 200);
const sessions = await resumable.json();
assert.deepEqual(sessions.map((s) => s.prompt), ["review the pending changes", "newer transcript", "older transcript"]);
await save("resumable", resumable.status, JSON.stringify(sessions));
await call("resumable-empty", "/api/repos/resumable?id=web", undefined, 200);
const paste = `/api/terms/paste?term=${ID}`;
const clip = "/api/repos/clip?id=app";
const bytes = Uint8Array.of(0x89, 0x50, 0x4e, 0x47, 0, 0xff);
const upload = (type: string, body = bytes): RequestInit => ({ method: "POST", headers: { "content-type": type }, body });
async function picture(step: string, route: string, prefix: string) {
  const res = await fetch(base + route, upload("image/png"));
  const result = await res.json();
  checkJson(res, 201);
  const match = new RegExp(`^${prefix}-(\\d{13})\\.png$`).exec(result.path.split("/").pop());
  assert.ok(match, result.path);
  assert.equal(result.path, join(config, "pastes", match[0]));
  assert.deepEqual(new Uint8Array(await Bun.file(result.path).arrayBuffer()), bytes);
  assert.equal((await stat(result.path)).mode & 0o777, 0o600);
  assert.equal(result.text, result.path); // The scratch path has only shell-safe characters.
  await save(step, res.status, JSON.stringify({ ...result, path: result.path.replace(match[1], "<ms>"), text: result.text.replace(match[1], "<ms>") }));
}
await picture("shell-paste", paste, ID.slice(0, 8));
await picture("design-clip", clip, "design");
await call("paste-missing", `/api/terms/paste?term=${GONE}`, upload("text/plain"), 404);
await call("paste-type", paste, upload("text/plain"), 415);
await call("clip-type", clip, upload("text/plain"), 415);
await call("clip-empty", clip, upload("image/gif", new Uint8Array()), 400);
await call("clip-large", clip, upload("image/webp", new Uint8Array(20 * 1024 * 1024 + 1)), 413);
const member = await Bun.file(join(config, "..", "member-token")).text();
async function asMember(step: string, path: string, status: number, init?: RequestInit) {
  const headers = new Headers(init?.headers);
  headers.set("x-canopy-token", member);
  const res = await fetch(base + path, { ...init, headers });
  const body = await res.text();
  checkJson(res, status);
  await save(step, res.status, body);
}
await asMember("member-mentions", "/api/repos/mentions?id=app", 200);
await asMember("member-resumable-outside", "/api/repos/resumable?id=web", 403);
await asMember("member-duplicate-id", "/api/repos/mentions?id=app&id=web", 403);
await asMember("member-clip", clip, 403, upload("image/png"));
await asMember("member-paste", paste, 403, upload("image/png"));
const folder = join(config, "pastes", "older-folder");
await mkdir(folder);
await Bun.write(join(folder, "keep"), "keep me");
await utimes(folder, 0, 0);
await call("clip-cleanup-directory", clip, upload("image/png"), 500);
assert.equal(await Bun.file(join(folder, "keep")).text(), "keep me");
await call("transcript-fallback", `/api/terms/transcript?term=${ID}&harness=claude`);
shell.ws.send(new TextEncoder().encode("codex 60\n"));
await waitAgent('{"agent":"codex"}');
await call("agent-codex", `/api/terms/agent?term=${ID}`);
await call("transcript-pane", `/api/terms/transcript?term=${ID}&harness=claude`);
shell.ws.send(new TextEncoder().encode("\u0003"));
await waitAgent('{"agent":null}');
await call("transcript-no-agent", `/api/terms/transcript?term=${ID}&harness=antigravity`);
await call("transcript-task", `/api/terms/transcript?term=${TASK}&harness=claude`);
await call("transcript-remote", `/api/terms/transcript?term=${REMOTE}&harness=claude`);
await call("label", "/api/terms/label", post({ term: ID, label: "renamed" }));
await call("place", "/api/terms/place", post({ term: ID, place: "strip" }));
await call("terms-after", "/api/terms");
shell.ws.close();
await until(() => shell.closed() !== null, "the socket to close");
await Bun.sleep(300);
await call("terms-left", "/api/terms");
const rejoin = open({ id: "app", term: ID, attach: "1", cols: "100", rows: "30", ticket: await ticket() });
await until(() => rejoin.text().includes("parity-ok"), "the rejoin's screen");
await call("terms-rejoined", "/api/terms");
await call("delete", `/api/terms?term=${ID}`, { method: "DELETE" });
await until(() => rejoin.closed() !== null, "the exit");
await save("exit", rejoin.closed()?.code ?? 0, JSON.stringify(rejoin.frames));
await call("terms-ended", "/api/terms");
await call("kept-ended", "/api/terms/kept");
await call("delete-again", `/api/terms?term=${ID}`, { method: "DELETE" });
await call("text-gone", `/api/terms/text?term=${GONE}`);
await call("keys-gone", "/api/terms/keys", post({ term: GONE, key: "escape" }));
await call("label-bad", "/api/terms/label", post({ term: ID }));
await call("bad-name", "/api/term?id=app&term=t1");
await call("bad-repo", `/api/term?id=nope&term=${ID}`);
const gone = open({ id: "app", term: GONE, attach: "1", ticket: await ticket() });
await until(() => gone.closed() !== null, "the refusal");
await save("rejoin-gone", gone.closed()?.code ?? 0, gone.closed()?.reason ?? "");
const kept = open({ id: "app", term: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", ticket: await ticket() });
await until(() => kept.closed() !== null, "the refusal");
await save("start-kept", kept.closed()?.code ?? 0, kept.closed()?.reason ?? "");
process.exit(0);
TS
for side in bun rs; do
  port=$bp
  [ $side = rs ] && port=$rp
  if ! env -i HOME="$S/home" PATH="$S/bin:$(dirname "$bun"):/usr/bin:/bin" "$bun" "$S/drive.ts" "$port" "$S/raw-$side" "$S/config-$side" >"$S/drive-$side.log" 2>&1; then
    echo "the $side steps failed:" >&2
    cat "$S/drive-$side.log" >&2
    exit 1
  fi
done

steps="member-mentions member-resumable-outside member-duplicate-id member-clip member-paste mentions resumable resumable-empty shell-paste design-clip paste-missing paste-type clip-type clip-empty clip-large clip-cleanup-directory terms kept text screen watched agent transcript-fallback agent-codex transcript-pane transcript-no-agent transcript-task transcript-remote label place terms-after terms-left terms-rejoined delete exit
  terms-ended kept-ended delete-again text-gone keys-gone label-bad bad-name bad-repo rejoin-gone start-kept"
same=0
differ=()
for step in $steps; do
  for side in bun rs; do
    python3 - "$S/raw-$side.$step" "$step" >"$S/$side.$step" <<'PY'
import json, sys
status, _, raw = open(sys.argv[1]).read().replace("/config-rs", "/config-bun").partition("\n")
def mask(v):
    if isinstance(v, dict): return {k: mask(x) for k, x in v.items()}
    if isinstance(v, list): return [mask(x) for x in v]
    if isinstance(v, (int, float)) and not isinstance(v, bool) and sys.argv[2] != "resumable" and 1_000_000_000_000 <= v < 10_000_000_000_000: return "<ms>"
    return v
print(status)
try: print(json.dumps(mask(json.loads(raw)), indent=1, sort_keys=True))
except Exception: print(raw)
PY
  done
  if diff -q "$S/bun.$step" "$S/rs.$step" >/dev/null; then
    same=$((same + 1))
  else
    differ+=("$step")
    diff "$S/bun.$step" "$S/rs.$step" | head -20 || true
  fi
done
echo "same: $same of $(echo $steps | wc -w)"
if [ ${#differ[@]} -gt 0 ]; then
  echo "DIFFERS: ${differ[*]}" >&2
  exit 1
fi
exit 0
