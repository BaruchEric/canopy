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
# gone, a malformed name, an unknown repo, keys for no shell). Then the rest
# of a shell's life: words said into one and what holds them back, the keep
# pass with the record and history it writes, a kept shell restored, a kept
# record deleted, an agent start that types the stand-in claude, and a shell
# in a kept worktree with the count /api/trees gives it. A second pair of
# servers runs with CANOPY_TMUX=0 for a shell on a plain pty: its list, its
# refusals, an agent start, its exit frame and close code. Each answer is
# compared as JSON with keys sorted, millisecond clocks masked and
# canopy-server's config dir named as the Bun server's. Files a step leaves
# on disk are compared as their bytes with only the clocks masked. Each HTTP
# step's Content-Type is compared apart from its answer. Exits 1 when a step
# differs.
#
# Each side keeps one worktree of app of its own (feat-bun, feat-rs), since
# one branch checks out in one place; the names are masked to match.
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
# The harness list and the recent roots are what `canopy ui` writes as it
# starts. Seeded, the first write of either config is the keep switch's, and
# the two files are compared as their bytes.
echo "{\"self\": \"scratch\", \"harness\": [], \"recentRoots\": [\"$S/root\"]}" >"$S/seed/config.json"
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
# The stand-in claude an agent start types: it prints what it was given and
# leaves, so the pane shows the line each server typed.
printf '%s\n' '#!/bin/sh' "printf 'stand-in-claude:%s\\n' \"\$*\"" >"$S/bin/claude"
chmod +x "$S/bin/claude"
# three kept records: one an hour old with a history, offered and restored,
# one two hours old, deleted by hand, and one a month old, expired
now=$(date +%s)000
old=$((now - 30 * 86400000))
recent=$((now - 3600000))
older=$((now - 7200000))
printf '%s\n' 'kept line one' 'kept line two' 'kept line three' >"$S/seed/shells/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.txt"
echo "{\"id\":\"cccccccccccccccccccccccccccccccc\",\"repoId\":\"web\",\"path\":\"$S/root/web\",\"place\":\"panel\",\"startedAt\":$older,\"savedAt\":$older,\"lines\":0,\"agent\":null}" >"$S/seed/shells/cccccccccccccccccccccccccccccccc.json"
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
detachable = secrets.token_urlsafe(32)
(scratch / "detach-token").write_text(detachable)
(scratch / "member-token").write_text(token)
(scratch / "seed" / "callers.json").write_text(json.dumps([{
    "hash": hashlib.sha256(token.encode()).hexdigest(), "id": "member-page",
    "label": "scope check", "kind": "page", "created": now, "used": now, "user": user
}, {
    "hash": hashlib.sha256(detachable.encode()).hexdigest(), "id": "detach-page",
    "label": "revocable second view", "kind": "page", "created": now, "used": now
}]))
(scratch / "seed" / "people.json").write_text(json.dumps({
    "teams": [{"id": team, "name": "App", "folders": [str(scratch / "root" / "app")], "created": now}],
    "people": [{"id": user, "name": "Member", "role": "member", "teams": [team], "created": now}]
}))
PYTHON
for side in bun rs; do
  cp -R "$S/seed" "$S/config-$side"
  cp -R "$S/seed" "$S/config-$side-pty"
done
# One kept worktree of app on each side, made by hand with the record the
# keeper would have written: its adopt changes nothing in it.
key=$(python3 -c 'import hashlib, os, sys; p = sys.argv[1]; print(os.path.basename(p) + "-" + hashlib.sha1(p.encode()).hexdigest()[:8])' "$S/root/app")
for side in bun rs; do
  mkdir -p "$S/config-$side/trees/$key"
  git -C "$S/root/app" worktree add -q -b "feat/$side" "$S/config-$side/trees/$key/feat-$side" main
  printf '%s' "{\"trees\":[{\"slug\":\"feat-$side\",\"branch\":\"feat/$side\",\"base\":\"main\",\"port\":7907,\"madeAt\":5,\"caches\":false,\"state\":\"ready\",\"sync\":false}]}" \
    >"$S/config-$side/trees/$key/trees.json"
done

free() { "$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);'; }
bp=$(free)
rp=$(free)
bpp=$(free)
rpp=$(free)
for p in $bp $rp $bpp $rpp; do
  if [ "$p" = 7850 ]; then
    echo "a free port came back as 7850" >&2
    exit 1
  fi
done
common=(HOME="$S/home" PATH="$S/bin:$(dirname "$bun"):/usr/local/bin:/usr/bin:/bin" SHELL=/bin/bash LANG=C.UTF-8 TZ=UTC
  CANOPY_LOOPBACK_AUTH=1 CANOPY_PREVIEW_PORTS=0 CANOPY_NO_DESKTOP=1 CANOPY_AGENT_SCAN=0 CANOPY_TAILCHAN_URL=off)
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-bun" \
  "$bun" "$here/bin/canopy.ts" ui "$S/root" --port "$bp" --no-open >"$S/bun.log" 2>&1 &
pids+=($!)
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-rs" \
  "$server" "$S/root" --port "$rp" --web "$here/dist/web" >"$S/rs.log" 2>&1 &
pids+=($!)
# the same pair with tmux off: a shell is a plain pty there
env -i "${common[@]}" CANOPY_TMUX=0 CANOPY_CONFIG_DIR="$S/config-bun-pty" \
  "$bun" "$here/bin/canopy.ts" ui "$S/root" --port "$bpp" --no-open >"$S/bun-pty.log" 2>&1 &
pids+=($!)
env -i "${common[@]}" CANOPY_TMUX=0 CANOPY_CONFIG_DIR="$S/config-rs-pty" \
  "$server" "$S/root" --port "$rpp" --web "$here/dist/web" >"$S/rs-pty.log" 2>&1 &
pids+=($!)
up=0
for _ in $(seq 1 120); do
  up=1
  for p in $bp $rp $bpp $rpp; do
    curl -sf -o /dev/null "http://127.0.0.1:$p/api/about" || up=0
  done
  [ $up = 1 ] && break
  sleep 0.5
done
if [ $up = 0 ]; then
  echo "a server did not come up; logs in $S" >&2
  tail -5 "$S/bun.log" "$S/rs.log" "$S/bun-pty.log" "$S/rs-pty.log" >&2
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
import { mkdir, readdir, stat, utimes } from "node:fs/promises";
import { join } from "node:path";
const [port, out, config, side, mode] = process.argv.slice(2);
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
  // the Content-Type goes beside the answer, compared apart from it
  await Bun.write(`${out}.${step}.ct`, `${res.headers.get("content-type") ?? ""}\n`);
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
const enc = (s: string) => new TextEncoder().encode(s);
const KEPT = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/** a file a step left on disk, as its bytes */
async function file(step: string, path: string) {
  const f = Bun.file(path);
  await save(step, 0, (await f.exists()) ? await f.text() : "<no file>");
}

// Revoke a second viewer of a live shell. Its connection closes and the
// first viewer stays on the same shell. Each backend has its own callers book.
async function revokeViewer(term: string, prefix: string) {
  const token = await Bun.file(join(config, "..", "detach-token")).text();
  const init = post({ for: "term" });
  const headers = new Headers(init.headers);
  headers.set("x-canopy-token", token);
  const res = await fetch(base + "/api/auth/ticket", { ...init, headers });
  assert.equal(res.status, 200);
  const viewer = open({ id: "app", term, attach: "1", cols: "100", rows: "30", ticket: (await res.json()).ticket });
  await until(() => viewer.text().includes("CANOPY-PARITY>"), "the second viewer's prompt");
  const signedOut = await fetch(base + "/api/auth/signout", { ...post({}), headers });
  assert.equal(signedOut.status, 200);
  await until(() => viewer.closed() !== null, "revoked viewer to disconnect");
  assert.equal(viewer.closed()?.code, 1008);
  await save(prefix + "-revoked", viewer.closed()!.code, viewer.closed()!.reason);
}

// A shell on a plain pty, on the pair of servers that run with tmux off.
if (mode === "pty") {
  const P = "5555555555555555555555555555555e";
  const sh = open({ id: "app", term: P, place: "panel", cols: "100", rows: "30", label: " plain ", ticket: await ticket() });
  await until(() => sh.text().includes("CANOPY-PARITY>"), "the plain shell's prompt");
  sh.ws.send(enc("printf 'plain-%s\\n' ok\n"));
  await until(() => sh.text().includes("plain-ok"), "the plain shell's line");
  await revokeViewer(P, "pty");
  await Bun.sleep(300);
  await call("pty-terms", "/api/terms", undefined, 200);
  await call("pty-kept", "/api/terms/kept", undefined, 200);
  await call("pty-say", "/api/terms/say", post({ term: P, text: "go on" }), 400);
  await call("pty-keys", "/api/terms/keys", post({ term: P, key: "escape" }), 400);
  await call("pty-restore", "/api/terms/restore", post({ term: KEPT }), 400);
  await call("pty-text", `/api/terms/text?term=${P}`);
  await call("pty-agent-none", `/api/terms/agent?term=${P}`);
  await call("pty-label", "/api/terms/label", post({ term: P, label: "renamed" }));
  await call("pty-place", "/api/terms/place", post({ term: P, place: "strip" }));
  await call("pty-terms-after", "/api/terms", undefined, 200);
  // an agent start types the settings' agent into the new shell
  const A = "6666666666666666666666666666666f";
  const agent = open({ id: "app", term: A, place: "panel", start: "agent", cols: "200", rows: "30", ticket: await ticket() });
  await until(() => agent.text().includes("stand-in-claude:"), "the agent's line to run");
  await save("pty-agent", 0, /stand-in-claude:[^\r\n]*/.exec(agent.text())?.[0] ?? "");
  await call("pty-agent-terms", "/api/terms", undefined, 200);
  await call("pty-agent-delete", `/api/terms?term=${A}`, { method: "DELETE" });
  await until(() => agent.closed() !== null, "the agent shell's exit");
  await save("pty-agent-exit", agent.closed()?.code ?? 0, JSON.stringify(agent.frames));
  // a second socket joins the shell, and both hear its end
  const second = open({ id: "app", term: P, attach: "1", cols: "100", rows: "30", ticket: await ticket() });
  await Bun.sleep(500);
  await call("pty-terms-joined", "/api/terms", undefined, 200);
  await call("pty-delete", `/api/terms?term=${P}`, { method: "DELETE" });
  await until(() => sh.closed() !== null && second.closed() !== null, "the plain shell's exit");
  await save("pty-exit", sh.closed()?.code ?? 0, JSON.stringify(sh.frames));
  await save("pty-exit-second", second.closed()?.code ?? 0, JSON.stringify(second.frames));
  await call("pty-terms-ended", "/api/terms", undefined, 200);
  await call("pty-delete-again", `/api/terms?term=${P}`, { method: "DELETE" });
  const gone = open({ id: "app", term: P, attach: "1", ticket: await ticket() });
  await until(() => gone.closed() !== null, "the refusal");
  await save("pty-rejoin-gone", gone.closed()?.code ?? 0, gone.closed()?.reason ?? "");
  // a shell whose own program leaves says so with its exit code
  const Q = "7777777777777777777777777777777a";
  const quits = open({ id: "web", term: Q, cols: "100", rows: "30", ticket: await ticket() });
  await until(() => quits.text().includes("CANOPY-PARITY>"), "the quitting shell's prompt");
  quits.ws.send(enc("exit 3\n"));
  await until(() => quits.closed() !== null, "the quitting shell's exit");
  await save("pty-quit", quits.closed()?.code ?? 0, JSON.stringify(quits.frames));
  await call("pty-terms-quit", "/api/terms", undefined, 200);
  process.exit(0);
}

const shell = open({ id: "app", term: ID, place: "panel", cols: "100", rows: "30", client: "0123456789abcdef", label: " parity ", ticket: await ticket() });
// typed once the prompt is up: a line sent while the shell starts is echoed
// early, and the Bun server counts no keystroke before the shell is held
await until(() => shell.text().includes("CANOPY-PARITY>"), "the prompt");
shell.ws.send(new TextEncoder().encode("printf 'parity-%s\\n' ok\n"));
await until(() => shell.text().includes("parity-ok"), "the shell's line");
await Bun.sleep(500);
await revokeViewer(ID, "tmux");
await call("terms", "/api/terms");
await call("kept", "/api/terms/kept");
await call("text", `/api/terms/text?term=${ID}`);
await call("screen", `/api/terms/screen?term=${ID}`);
await call("watched", `/api/terms/watched?term=${ID}`);
await call("agent", `/api/terms/agent?term=${ID}`);
const shellFile = "/api/repos/openshellfile?id=app";
await call("shell-file-relative", shellFile, post({ term: ID, file: ".claude/commands/check-branch.md", line: 5, column: 3, helper: "absent" }), 200);
await call("shell-file-wrong-repo", "/api/repos/openshellfile?id=web", post({ term: ID, file: "some.txt" }), 404);
await call("shell-file-ended", shellFile, post({ term: GONE, file: "some.txt" }), 404);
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

// A person's words typed into a shell and sent, and what holds them back.
const SAY = "1111111111111111111111111111111a";
const said = open({ id: "app", term: SAY, place: "strip", cols: "100", rows: "30", ticket: await ticket() });
await until(() => said.text().includes("CANOPY-PARITY>"), "the say shell's prompt");
await call("say-blank", "/api/terms/say", post({ term: SAY, text: "   " }), 400);
await call("say-no-text", "/api/terms/say", post({ term: SAY }), 400);
await call("say-array", "/api/terms/say", post([]), 400);
await call("say-gone", "/api/terms/say", post({ term: GONE, text: "go on" }), 404);
await call("say-task-gone", "/api/terms/say", post({ term: "t1", text: "go on" }), 404);
await call("say", "/api/terms/say", post({ term: SAY, text: "  printf 'said-%s\\n' ok  " }), 200);
await until(() => said.text().includes("said-ok"), "what the said words printed");
await Bun.sleep(300);
await call("say-text", `/api/terms/text?term=${SAY}`);
said.ws.send(enc("printf '\\033[2J\\033[H'; printf '%s\\n' 'Do you want to proceed?' '> 1. Yes' '  2. N''o'; cat\n"));
await until(() => said.text().includes("  2. No"), "the choice on the screen");
await Bun.sleep(300);
await call("say-choice", "/api/terms/say", post({ term: SAY, text: "never typed" }), 409);
await call("say-escape", "/api/terms/keys", post({ term: SAY, key: "escape" }), 200);
await call("say-delete", `/api/terms?term=${SAY}`, { method: "DELETE" });
await until(() => said.closed() !== null, "the say shell's exit");

// The keep pass: turned on, it writes each shell tmux holds into the keep
// folder, and the files are compared as they are on disk.
const KEEP = "2222222222222222222222222222222b";
const OLD = "cccccccccccccccccccccccccccccccc";
const keepDir = join(config, "shells");
const listing = async (step: string) => save(step, 0, (await readdir(keepDir)).sort().join("\n"));
const keeper = open({ id: "web", term: KEEP, place: "panel", cols: "100", rows: "30", label: "keep me", ticket: await ticket() });
await until(() => keeper.text().includes("CANOPY-PARITY>"), "the keep shell's prompt");
keeper.ws.send(enc("printf 'keep-%s\\n' me\n"));
await until(() => keeper.text().includes("keep-me"), "the keep shell's line");
keeper.ws.close();
await until(() => keeper.closed() !== null, "the keep shell's socket to close");
await Bun.sleep(500);
await call("keep-bad", "/api/keep", post({ on: "yes" }), 400);
await call("keep-on", "/api/keep", post({ on: true }), 200);
await file("keep-config", join(config, "config.json"));
await file("keep-record", join(keepDir, `${KEEP}.json`));
await file("keep-history", join(keepDir, `${KEEP}.txt`));
await listing("keep-files");
await call("keep-kept", "/api/terms/kept", undefined, 200);
// a shell that still runs is not offered, so there is nothing to restore
await call("restore-held", "/api/terms/restore", post({ term: KEEP }), 404);
await call("keep-off", "/api/keep", post({ on: false }), 200);
await file("keep-config-off", join(config, "config.json"));
// the machine going down under the kept shell: its session goes, its
// record stays and is offered
const down = Bun.spawnSync(["tmux", "-S", join(config, "tmux.sock"), "kill-session", "-t", `canopy-${KEEP}`]);
assert.equal(down.exitCode, 0, down.stderr.toString());
await call("kept-lost", "/api/terms/kept", undefined, 200);
// a session of an offered shell's name that came up behind the list
const tmuxDo = (...args: string[]) => Bun.spawnSync(["tmux", "-S", join(config, "tmux.sock"), ...args]);
assert.equal(tmuxDo("new-session", "-d", "-s", `canopy-${OLD}`, "sleep 600").exitCode, 0);
await call("restore-running", "/api/terms/restore", post({ term: OLD }), 409);
assert.equal(tmuxDo("kill-session", "-t", `canopy-${OLD}`).exitCode, 0);

// A kept shell restored: its own name, its history ahead of a new shell.
await call("restore-bad", "/api/terms/restore", post({ term: 5 }), 400);
await call("restore-none", "/api/terms/restore", post({ term: GONE }), 404);
await call("restore", "/api/terms/restore", post({ term: KEPT, cols: 100, rows: 30 }), 200);
const back = open({ id: "app", term: KEPT, attach: "1", cols: "100", rows: "30", ticket: await ticket() });
await until(() => back.text().includes("kept line three") && back.text().includes("CANOPY-PARITY>"), "the restored shell's history and prompt");
await Bun.sleep(500);
await call("restore-text", `/api/terms/text?term=${KEPT}`);
await call("restore-terms", "/api/terms", undefined, 200);
await call("restore-kept", "/api/terms/kept", undefined, 200);
await call("restore-again", "/api/terms/restore", post({ term: KEPT }), 404);
await listing("restore-files");
await call("restore-own", "/api/terms/restore", post({ term: KEEP }), 200);
await call("restore-own-terms", "/api/terms", undefined, 200);
await call("restore-delete", `/api/terms?term=${KEPT}`, { method: "DELETE" });
await call("restore-own-delete", `/api/terms?term=${KEEP}`, { method: "DELETE" });
await until(() => back.closed() !== null, "the restored shell's exit");

// A kept record deleted by hand, and one that was never there.
await call("forget", `/api/terms/kept?term=${OLD}`, { method: "DELETE" }, 200);
await call("forget-again", `/api/terms/kept?term=${OLD}`, { method: "DELETE" }, 404);
await call("forget-expired", "/api/terms/kept?term=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", { method: "DELETE" }, 404);
await call("forget-kept", "/api/terms/kept", undefined, 200);
await listing("forget-files");

// An agent start: the shell route's agent typed into a new shell.
const AGENT = "3333333333333333333333333333333c";
const agent = open({ id: "app", term: AGENT, place: "panel", start: "agent", cols: "200", rows: "30", ticket: await ticket() });
await until(() => agent.text().includes("stand-in-claude:"), "the agent's line to run");
await Bun.sleep(500);
await call("agent-start-text", `/api/terms/text?term=${AGENT}`);
await call("agent-start-terms", "/api/terms", undefined, 200);
await call("agent-start-delete", `/api/terms?term=${AGENT}`, { method: "DELETE" });
await until(() => agent.closed() !== null, "the agent shell's exit");

// A shell in a kept worktree: where it lands, what its environment names,
// and the shells /api/trees counts in the tree.
const TREE = "4444444444444444444444444444444d";
const tree = open({ id: "app", term: TREE, tree: `feat/${side}`, place: "panel", cols: "200", rows: "30", ticket: await ticket() });
await until(() => tree.text().includes("CANOPY-PARITY>"), "the tree shell's prompt");
tree.ws.send(enc("printf 'tree=%s port=%s/%s at=%s\\n' \"$CANOPY_TREE\" \"$PORT\" \"$CANOPY_TREE_PORT\" \"$(pwd -P)\"\n"));
await until(() => tree.text().includes(`tree=feat-${side} port=7907/7907`), "the tree shell's line");
await Bun.sleep(500);
await call("tree-text", `/api/terms/text?term=${TREE}`);
await call("tree-terms", "/api/terms", undefined, 200);
await call("trees", "/api/trees");
await call("tree-none", `/api/term?id=app&term=${GONE}&tree=nope`, undefined, 404);
await call("tree-delete", `/api/terms?term=${TREE}`, { method: "DELETE" });
await until(() => tree.closed() !== null, "the tree shell's exit");
await call("trees-after", "/api/trees");
await call("terms-last", "/api/terms", undefined, 200);
process.exit(0);
TS
for side in bun rs; do
  port=$bp
  [ $side = rs ] && port=$rp
  if ! env -i HOME="$S/home" PATH="$S/bin:$(dirname "$bun"):/usr/bin:/bin" "$bun" "$S/drive.ts" "$port" "$S/raw-$side" "$S/config-$side" "$side" tmux >"$S/drive-$side.log" 2>&1; then
    echo "the $side steps failed:" >&2
    cat "$S/drive-$side.log" >&2
    exit 1
  fi
  port=$bpp
  [ $side = rs ] && port=$rpp
  if ! env -i HOME="$S/home" PATH="$S/bin:$(dirname "$bun"):/usr/bin:/bin" "$bun" "$S/drive.ts" "$port" "$S/raw-$side" "$S/config-$side-pty" "$side" pty >"$S/drive-$side-pty.log" 2>&1; then
    echo "the $side steps on a plain pty failed:" >&2
    cat "$S/drive-$side-pty.log" >&2
    exit 1
  fi
done

steps="tmux-revoked pty-revoked shell-file-relative shell-file-wrong-repo shell-file-ended member-mentions member-resumable-outside member-duplicate-id member-clip member-paste mentions resumable resumable-empty shell-paste design-clip paste-missing paste-type clip-type clip-empty clip-large clip-cleanup-directory terms kept text screen watched agent transcript-fallback agent-codex transcript-pane transcript-no-agent transcript-task transcript-remote label place terms-after terms-left terms-rejoined delete exit
  terms-ended kept-ended delete-again text-gone keys-gone label-bad bad-name bad-repo rejoin-gone start-kept
  say-blank say-no-text say-array say-gone say-task-gone say say-text say-choice say-escape say-delete
  keep-bad keep-on keep-config keep-record keep-history keep-files keep-kept restore-held keep-off keep-config-off kept-lost restore-running
  restore-bad restore-none restore restore-text restore-terms restore-kept restore-again restore-files restore-own restore-own-terms restore-delete restore-own-delete
  forget forget-again forget-expired forget-kept forget-files
  agent-start-text agent-start-terms agent-start-delete
  tree-text tree-terms trees tree-none tree-delete trees-after terms-last
  pty-terms pty-kept pty-say pty-keys pty-restore pty-text pty-agent-none pty-label pty-place pty-terms-after pty-agent pty-agent-terms pty-agent-delete pty-agent-exit
  pty-terms-joined pty-delete pty-exit pty-exit-second pty-terms-ended pty-delete-again pty-rejoin-gone pty-quit pty-terms-quit"
same=0
differ=()
for step in $steps; do
  for side in bun rs; do
    python3 - "$S/raw-$side.$step" "$step" >"$S/$side.$step" <<'PY'
import json, re, sys
# canopy-server's config dir and its own kept worktree, named as the Bun server's
text = open(sys.argv[1]).read().replace("/config-rs", "/config-bun").replace("feat-rs", "feat-bun").replace("feat/rs", "feat/bun")
status, _, raw = text.partition("\n")
# what a step left on disk: its bytes, with only the clocks masked
FILES = {"keep-config", "keep-record", "keep-history", "keep-files", "keep-config-off", "restore-files", "forget-files"}
def mask(v):
    if isinstance(v, dict): return {k: mask(x) for k, x in v.items()}
    if isinstance(v, list): return [mask(x) for x in v]
    if isinstance(v, (int, float)) and not isinstance(v, bool) and sys.argv[2] != "resumable" and 1_000_000_000_000 <= v < 10_000_000_000_000: return "<ms>"
    return v
print(status)
if sys.argv[2] in FILES:
    print(re.sub(r"\b1\d{12}\b", "<ms>", raw))
    sys.exit(0)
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
# the Content-Type of every step that was an HTTP call, apart from its answer
ct_checked=0
ct_differ=()
for f in $(cd "$S" && ls | grep '^raw-bun\..*\.ct$'); do
  rs_f=raw-rs.${f#raw-bun.}
  ct_checked=$((ct_checked + 1))
  if ! cmp -s "$S/$f" "$S/$rs_f" 2>/dev/null; then
    ct_differ+=("${f#raw-bun.} (bun: $(cat "$S/$f"), rs: $(cat "$S/$rs_f" 2>/dev/null))")
  fi
done
echo "same: $same of $(echo $steps | wc -w)"
echo "content types same: $((ct_checked - ${#ct_differ[@]})) of $ct_checked"
if [ ${#ct_differ[@]} -gt 0 ]; then
  printf 'CONTENT TYPE DIFFERS: %s\n' "${ct_differ[@]}" >&2
fi
if [ ${#differ[@]} -gt 0 ]; then
  echo "DIFFERS: ${differ[*]}" >&2
  exit 1
fi
[ ${#ct_differ[@]} -eq 0 ] || exit 1
exit 0
