#!/usr/bin/env bash
# Starts a scratch Bun server and a scratch canopy-server side by side, each
# on a free port with its own copy of one seeded config dir and the same
# scan root, asks both for every route the page reads on its first load,
# and diffs the answers. All first-load reads in this fixture are ported.
# A difference or a 501 on any of them fails the check.
#
# The seed holds something for each ported route to read: backends (one of
# them not a URL), workspaces, launchers, agent profiles and roles, quick
# notes and screen layouts with good and bad records, a historyBin that is
# not there, clips (pruned, pinned, a file, a duplicate, a bad source), a
# secrets key with a pin but no remote, the ranger's settings, record and
# wakes with Claude's settings giving the Telegram plugin to every session,
# an empty worktrees root and a gates file with a warm count, the
# incubator's improvements list, the landing queue's notices, work items
# (open, closed, broken and misnamed) and kept worktrees of one repo on
# record, with an unrecorded detached one beside them, and the trigger
# engine's rules of each kind (with lines it keeps out), the events it
# takes back at its start and an old daily line. Every schedule and poll
# runs on 29 February, so none comes due during the script and no run
# starts. HOME holds no kit.json. Both servers run under env -i with a
# scratch HOME,
# CANOPY_TMUX=0 and CANOPY_TAILCHAN_URL=off, so neither reads
# ~/.config/canopy, starts a shell or dials a broker, and neither takes
# port 7850. Both have a gateway key and a stand-in gateway of their own,
# so /api/verdict answers ready and nothing reaches the real gateway.
#
# Answers are compared as JSON with keys sorted, millisecond clocks masked,
# the runtime field of /api/about masked, a volume's free bytes masked (the
# disk moves between two reads) and canopy-server's config dir named as the
# Bun server's. A few routes are asked again with a query (clips by id,
# history over 90 days). Every route and step asked of both servers also
# compares the Content-Type each answered with, counted apart: index.ts
# answers `application/json;charset=utf-8` through Response.json, and a
# feature module that builds its own Response plain `application/json`.
# A foreign page's read, write and preflight and a shell's socket asked for
# without the upgrade check the gate's own refusals the same way.
#
# Before the route diff the script waits for each server's first trigger
# tick (30 seconds after its start) and checks that both delivered the
# seeded reminder that is due: marked in notes.json and sent down the
# stream. The same tick wrote the day's line, and each server's start
# rewrote the trigger events it took back (each takes its own flows
# lock): the two triggers/events.json and digest.json files are compared
# byte for byte under the masks. The writes of the trigger engine are
# scripts/rust-trigger-parity.sh's. After it, quick notes are written to
# both the same way (adds,
# edits, done, delete and each refusal), each answer compared with the
# minted ids and the clocks of this run masked, then the two notes.json
# files byte for byte under the same masks and the notes frames each
# stream heard. Then canopy-rs's note verb runs against each server and
# must print the same.
# The empty PR watch and its route refusals are checked without seeding a PR:
# malformed bodies, bad flags, wrong methods, unknown paths, and an absent
# branch/watch on open, set, close and rebase. These focused calls compare
# statuses and bodies and fail if either server accidentally answers 501.
#
# Health and capacity (scripts/rust-health-parity.sh, sourced): both get
# seeded repo checks, canopy's layer, capacity.json, a statusline cache and
# stand-ins for codex, agy and docker first on PATH; the route diff waits
# until both list the keep pass's check, and after the notes the heal and
# repo-check routes, the capacity routes, both files, the last frames and
# canopy-rs's health and capacity verbs are compared.
#
#   bash scripts/rust-server-parity.sh
#
# CANOPY_PARITY_KEEP=1 keeps the scratch dir, with both answers to each
# route (bun.<route>, rs.<route>) and both logs, and leaves the servers
# running; it prints their ports and how to stop them.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
bun=$(command -v bun)
rs_cli="$here/rust/target/debug/canopy-rs"
(cd "$here/rust" && cargo build -q -p canopy-server -p canopy-cli)
# the clocks this run makes are masked, and nothing older
t0=$(($(date +%s) * 1000))
[ -f "$here/dist/web/index.html" ] || (cd "$here" && bun run build >/dev/null)

S=$(mktemp -d "${TMPDIR:-/tmp}/canopy-server-parity.XXXXXX")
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

mkdir -p "$S/root" "$S/home/.claude" "$S/seed"
for r in app web; do
  git init -q -b main "$S/root/$r"
  # git log prints relative age. A historical fixture keeps both servers in the same unit.
  GIT_AUTHOR_DATE=2024-01-15T12:00:00Z GIT_COMMITTER_DATE=2024-01-15T12:00:00Z \
    git -C "$S/root/$r" -c user.name=t -c user.email=t@t commit -q --allow-empty -m first
done
printf '%s\n' '{"name":"canopy"}' > "$S/root/web/package.json"
printf '<html>viewer</html>' > "$S/root/app/view.html"
cat >"$S/seed/config.json" <<JSON
{"self": "scratch", "keepShells": true, "historyBin": "$S/no/claude-history",
 "recentRoots": ["/previous", "$S/root", "/old", "$S/root"],
 "ranger": {"on": true, "telegram": true, "handle": "ranger-scratch", "profile": "Bad", "fresh": {"daily": null, "maxMb": 40.4}},
 "peers": [{"name": "mini", "alias": "eric@mini", "root": "/srv/dev", "role": "mirror", "repos": ["app", ""]}, {"name": "mini", "alias": "x", "root": "/y"}, {"name": "nb", "alias": "gpd", "root": "/a/../b"}],
 "backends": [{"name": "mini", "tailnet": "http://127.0.0.1:1"}, {"name": "bad name!"}, {"name": "pub", "public": "http://not-https.example"}],
 "workspaces": [{"name": "both", "repos": ["$S/root/app", "$S/root/web", 3], "primary": "$S/root/web", "color": "nope"}, {"name": 5}],
 "launchers": {"$S/root/app": {"app": "kitty"}},
 "profiles": {"fast": {"harness": "claude", "model": "haiku", "effort": "low", "yolo": true, "extra": " --x\u0001 "}, "Bad": {}},
 "agentRoles": {"chat": {"profile": "fast"}, "nope": {"profile": "fast"}},
 "agents": {"$S/root/app": {"model": "sonnet"}, "$S/root/web": {"roles": {"job": {"harness": "codex", "model": "gpt-5.5"}}}}}
JSON
cat >"$S/seed/notes.json" <<'JSON'
[{"doneAt": 1764300000500, "id": "n-abcdefgh", "text": "ship the port", "createdAt": 1764300000000, "repoId": "", "due": -1},
 {"id": "n-ABCDEFGH", "text": "bad id", "createdAt": 1},
 {"id": "n-abcdefg2", "text": "no time"},
 {"id": "n-abcdefg3", "text": "a reminder", "createdAt": 1764300000001.5, "repoId": "app", "due": 1764400000000},
 "not a note"]
JSON
cat >"$S/seed/screen-layouts.json" <<'JSON'
{"profiles": [
  {"id": "p-0123456789ab", "name": " desk ", "model": "", "width": 2560, "height": 1440.0, "dpr": 2,
   "layout": {"termFont": 12.5, "sidebarWidth": 240.5, "x": 1, "sectionsHidden": ["a", "a"], "level": "advanced",
              "tabs": {"split": {"dir": "row", "at": 0.95, "a": {"pane": "x"}, "b": {"pane": "y"}}, "panel": ["x"]},
              "paneSizes": {"lede": 200.4, "nope": 1}}},
  {"id": "p-0123456789ab", "name": "again", "width": 1000, "height": 800},
  {"id": "p-bbbbbbbbbbbb", "name": "too small", "width": 100, "height": 800},
  {"id": "bad", "name": "bad", "width": 1000, "height": 800}],
 "presets": {"preset-1920x1080": {"name": "office", "device": "dell", "width": 1920, "height": 1080, "layout": {"agents": "lanes"}},
             "preset-1x1": {"name": "none", "width": 1000, "height": 800}}}
JSON
# the settings reads (settings_reads.rs): clips around now, so the prune's
# age cut lands well clear of either server's clock
now=$("$bun" -e 'console.log(Date.now())')
H=3600000
D=$((24 * H))
F=$(printf 'f%.0s' $(seq 1 64))
cat >"$S/seed/clips.json" <<JSON
[{"id": "c-aaaaaaaa", "text": "ship it", "source": "shell", "at": $((now - H)), "createdAt": $((now - 2 * H)), "count": 3, "from": " app \\n  main ", "device": {"id": "0123456789abcdef", "name": " desk ", "platform": "Mac OS"}},
 {"id": "c-bbbbbbbb", "text": "old", "source": "cli", "at": $((now - 20 * D))},
 {"id": "c-cccccccc", "text": "pinned old", "source": "page", "at": $((now - 20 * D)), "pinned": true},
 {"id": "c-dddddddd", "text": "x", "source": "clipboard", "at": $((now - 3 * H)), "cut": true, "file": {"name": "a/b.pdf", "type": "Application/PDF; q=1", "size": 3, "sha": "$F"}},
 {"id": "c-eeeeeeee", "text": "bad source", "source": "mail", "at": $now},
 {"id": "c-aaaaaaaa", "text": "again", "source": "page", "at": $now},
 {"id": "c-ffffffff", "text": "two", "source": "canopy", "at": $((now - 4 * H)), "count": 2.0, "cut": true},
 "nothing"]
JSON
# a key on disk reads locked (on a Mac canopy-server leaves it to the keychain: 501)
printf 'wrapped\n' >"$S/seed/secrets-key.age"
printf '{"pin": "%s=", "remote": null}\n' "$(printf 'A%.0s' $(seq 1 43))" >"$S/seed/secrets-config.json"
mkdir -p "$S/seed/ranger" "$S/seed/worktrees"
cat >"$S/seed/ranger/state.json" <<'JSON'
{"session": "0123abcd-0123-0123-0123-0123456789ab", "sessionAt": 1764300000000, "exitedAt": 1764300000500, "exitCode": null, "fails": 2.0, "previous": "x", "junk": true}
JSON
cat >"$S/seed/ranger/wakes.json" <<'JSON'
[{"id": "0000000a", "by": "eric", "prompt": "morning", "created": 7.0, "cron": "0 8 * * *", "next": 2.5},
 {"id": "0000000b", "by": "run", "from": "r-12", "prompt": "look", "created": 1, "run": "r-9"},
 {"id": "0000000c", "by": "ranger", "prompt": "at a time", "created": 1, "cron": "nope", "at": 5},
 {"id": "nothex!!", "by": "eric", "prompt": "x", "created": 1, "at": 5},
 {"id": "0000000d", "by": "run", "prompt": "no from", "created": 1, "run": "r-1"}]
JSON
cat >"$S/home/.claude/settings.json" <<'JSON'
{"enabledPlugins": {"telegram@claude-plugins-official": true}}
JSON
mkdir -p "$S/root/app/.canopy"
printf '{"gates": [{"name": "t", "run": " true "}], "warm": 2}\n' >"$S/root/app/.canopy/gates.json"
mkdir -p "$S/seed/incubator" "$S/seed/landing" "$S/seed/work"
cat >"$S/seed/incubator/improvements.json" <<'JSON'
{"entries": {
  "scout-reads-npm": {"key": "scout-reads-npm", "lesson": "  Scout reads\n release dates   on npm. ", "file": "lib/workflows/scout.md", "edit": "+ a line",
    "from": [{"id": "sp_1", "title": "One", "at": 1764300000000}, {"id": "sp_2", "title": "Two", "at": 1764300001000.0}, {"id": "sp_3", "at": 5}]},
  "clarify-asks-less": {"key": "clarify-asks-less", "lesson": "Ask less.", "file": "../x.md",
    "from": [{"id": "sp_1", "title": "One", "at": 1764300000000}], "decided": {"accept": false, "at": 1764300002000, "count": 1}},
  "comes-back": {"key": "comes-back", "lesson": "Back again.", "decided": {"accept": true, "at": 1, "count": 1},
    "from": [{"id": "a", "title": "A", "at": 1}, {"id": "b", "title": "B", "at": 2}, {"id": "c", "title": "C", "at": 3}, {"id": "d", "title": "D", "at": 4}]},
  "b-tie": {"key": "b-tie", "lesson": "b", "from": [{"id": "x", "title": "X", "at": 7}]},
  "a-tie": {"key": "a-tie", "lesson": "a", "from": [{"id": "x", "title": "X", "at": 7}]},
  "123": {"key": "123", "lesson": "a number", "from": []},
  "Bad Key": {"key": "Bad Key", "lesson": "l", "from": []},
  "mismatch": {"key": "other", "lesson": "l", "from": []}}}
JSON
mkdir -p "$S/seed/landing/groups"
cat >"$S/seed/landing/groups/g-abc12345.json" <<'JSON'
{"id":"g-abc12345","repoId":"app","repoPath":"/nowhere/app","action":"ask","note":"try both",
 "expectedMembers":2,"members":[{"run":"first","origin":"branch-a","profile":"fast"},{"run":"second","origin":"branch-b","profile":null}],
 "state":"landed","winner":"branch-b","autoLand":true,"startedAt":10,"endedAt":20,
 "_dispatch":{"kind":"land","status":"done","winner":"branch-b"},"keptUntil":{}}
JSON
cat >"$S/seed/landing/notices.json" <<'JSON'
[{"id": "n1", "at": 1764300000000, "repoId": "app", "text": "landed run/a on its own"},
 {"id": "n2", "at": 1764300009000.0, "repoId": "web", "text": "held back"},
 {"at": 5, "text": "no id"}, "junk"]
JSON
cat >"$S/seed/work/w-testaaaa.json" <<'JSON'
{"id": "w-testaaaa", "title": "open on app", "repos": ["app"], "state": "open", "from": {"kind": "note"}, "runs": ["r-gone"], "branches": ["b-gone"], "prs": [], "events": [], "notes": [], "createdAt": 1764300000000, "updatedAt": 1764300000000}
JSON
cat >"$S/seed/work/w-testbbbb.json" <<'JSON'
{"id": "w-testbbbb", "title": "dropped on web", "repos": ["web"], "state": "dropped", "from": {"kind": "issue", "service": "linear", "key": "K-1"}, "runs": [], "branches": [], "prs": [{"number": 4, "url": "https://example.com/pr/4"}], "events": ["e1"], "notes": [{"at": 1764300009000, "by": "eric", "text": "not worth it"}], "createdAt": 1764300000000, "updatedAt": 1764300009000, "closedAt": 1764300009000, "reason": "not worth it"}
JSON
cat >"$S/seed/work/w-testcccc.json" <<'JSON'
{"id": "w-testcccc", "title": "open on both", "7": "an index key", "repos": ["app", "web"], "state": "open", "from": {"kind": "trigger", "event": "e2"}, "runs": [], "branches": [], "prs": [], "events": [], "notes": [], "createdAt": 1764300000000.0, "updatedAt": 1764300005000, "extra": {"b": 2.50, "a": 1.0}}
JSON
echo '{' >"$S/seed/work/broken.json"
sed 's/w-testcccc/w-testeeee/' "$S/seed/work/w-testcccc.json" >"$S/seed/work/w-testdddd.json"
# the trigger engine (triggers.rs): a rule of each kind and lines it keeps
# out, events it takes back at its start (a run and a flow a restart took,
# a queued event on a repo that is gone, which its first pump fails, a
# schedule event on app that is still in review, so the catch-up fire of
# the nightly rule passes app over), and a daily line from long ago, so the
# first tick writes the next. Every schedule and poll runs on 29 February,
# so none comes due while the script runs, and nothing starts a run.
mkdir -p "$S/seed/triggers"
cat >"$S/seed/triggers.json" <<'JSON'
{"rules": [
 {"name": "shop", "repo": "app", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET", "ignore": ["ResizeObserver loop"], "levels": ["Error", "fatal"]},
 {"name": "lin", "source": "linear", "repo": "web", "secretEnv": "CANOPY_TRIGGER_LIN_SECRET", "clientId": "cid-1", "clientSecretEnv": "CANOPY_TRIGGER_LIN_APP", "tokenEnv": "CANOPY_TRIGGER_LIN_TOKEN", "organization": "org-1"},
 {"name": "gh", "source": "github", "repo": "app", "poll": "0 0 29 2 *", "labels": ["Canopy"], "write": false},
 {"name": "fj", "source": "forgejo", "repo": "web", "api": "https://git.example.com/", "secretEnv": "CANOPY_TRIGGER_FJ_SECRET"},
 {"name": "nightly", "source": "schedule", "repo": "app", "cron": "0 0 29 2 *"},
 {"name": "every", "source": "schedule", "repo": "*", "cron": "0 0 29 2 *", "only": ["clean"], "land": "pr"},
 {"name": "badflow", "repo": "app", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET", "workflow": "nope-flow"},
 {"name": "norepo", "repo": "nope", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET"},
 {"name": "Bad Name", "repo": "app"},
 {"name": "shop", "repo": "web", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET"},
 {"name": "sch2", "source": "schedule", "repo": "app", "cron": "0 3 * * *", "secretEnv": "CANOPY_TRIGGER_X"},
 {"name": "leak", "repo": "app", "secretEnv": "SHOP_SECRET"},
 "junk"]}
JSON
cat >"$S/seed/triggers/events.json" <<'JSON'
{"events": [
 {"id": "seed-rev1", "rule": "shop", "source": "sentry", "service": "sentry", "key": "4242", "short": "SHOP-1A", "title": "TypeError: boom", "level": "error", "project": "shop-web", "note": "n", "repoId": "app", "workflow": "sentry-fix", "land": "pr", "status": "review", "count": 2.0, "firstAt": 1764300000000, "lastAt": 1764300005000.0, "runId": "r-old1", "branch": "br-old1", "pr": {"number": 12, "url": "https://example.com/pr/12"}, "extra": {"b": 1.50, "a": [1.0, 2]}},
 {"id": "seed-work", "rule": "shop", "source": "sentry", "service": "sentry", "key": "77", "title": "a working one", "note": "n", "repoId": "app", "workflow": "sentry-fix", "status": "working", "runId": "r-gone", "count": 1, "firstAt": 1764300001000, "lastAt": 1764300006000},
 {"id": "seed-wait", "rule": "lin", "source": "linear", "service": "linear", "key": "L-1", "short": "ENG-1", "title": "a flow", "note": "n", "repoId": "web", "workflow": "linear-issue", "status": "waiting", "flowId": "f-gone01", "step": "Do", "count": 1, "firstAt": 1764300002000, "lastAt": 1764300004000},
 {"id": "seed-queuegone", "rule": "shop", "source": "manual", "service": "sentry", "key": "manual-x", "title": "queued on a repo that is gone", "note": "n", "repoId": "gone", "workflow": "sentry-fix", "status": "queued", "count": 1, "firstAt": 1764300003000, "lastAt": 1764300003500},
 {"id": "seed-sched", "rule": "nightly", "source": "schedule", "service": "schedule", "key": "app@2023-06-01T00:00:00.000Z", "short": "2023-06-01", "title": "spec-converge on app, 2023-06-01", "note": "n", "repoId": "app", "workflow": "spec-converge", "land": "queue", "status": "review", "count": 1, "firstAt": 1685577600000, "lastAt": 1764300007000, "branch": "br-s", "pr": {"number": 3, "url": "https://example.com/pr/3"}},
 {"id": "seed-gh7", "rule": "gh", "source": "github", "service": "github", "key": "7", "short": "#7", "title": "an issue", "note": "n", "repoId": "app", "workflow": "issue-fix", "land": "pr", "status": "ready", "branch": "br-gh7", "count": 1, "firstAt": 1764300000500, "lastAt": 1764300001500, "needsYou": "a review comment by ann, who has no write access, waits for you"},
 {"id": "seed-merged", "rule": "fj", "source": "forgejo", "service": "forgejo", "key": "9", "short": "#9", "title": "merged", "note": "n", "repoId": "web", "workflow": "issue-fix", "status": "merged", "count": 1, "firstAt": 1764200000000, "lastAt": 1764200000000, "endedAt": 1764200000000},
 {"no": "id"},
 "junk"]}
JSON
cat >"$S/seed/triggers/digest.json" <<'JSON'
{"digested": 1700000000000, "digest": {"at": 1700000000000, "text": "an old line", "ids": ["seed-gone"]}}
JSON
for side in bun rs; do cp -R "$S/seed" "$S/config-$side"; done
# kept worktrees of app in each side's own trees folder: one on record, one
# on record as failed that follows main and is synced to it, and a detached
# one with no record; a branch is checked out once per side, hence -f
key=$(python3 -c 'import hashlib, os, sys; p = sys.argv[1]; print((os.path.basename(p) or "repo") + "-" + hashlib.sha1(p.encode()).hexdigest()[:8])' "$S/root/app")
main_rev=$(git -C "$S/root/app" rev-parse main)
git -C "$S/root/app" branch feat/x
git -C "$S/root/app" branch fix
for side in bun rs; do
  trees="$S/config-$side/trees/$key"
  git -C "$S/root/app" worktree add -q -f "$trees/feat-x" feat/x
  git -C "$S/root/app" worktree add -q -f "$trees/fix" fix
  git -C "$S/root/app" worktree add -q --detach "$trees/scratch" main
  echo dirty >"$trees/fix/new.txt"
  # The tree response includes this file's mtime in whole seconds.
  touch -t 202511280900 "$trees/fix/new.txt"
  cat >"$trees/trees.json" <<JSON
{"trees": [{"slug": "feat-x", "branch": "feat/x", "base": "main", "port": 7901, "madeAt": 1764300000000, "caches": false, "state": "ready", "sync": false},
  {"slug": "fix", "branch": "fix", "base": "main", "port": 7.5, "madeAt": 1764300000000.0, "state": "failed", "why": "setup exited 1", "stopped": "", "sync": true, "syncedTo": "$main_rev", "extra": 1},
  {"slug": "nameless"}]}
JSON
done

free() { "$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);'; }
bp=$(free)
rp=$(free)
if [ "$bp" = 7850 ] || [ "$rp" = 7850 ]; then
  echo "a free port came back as 7850" >&2
  exit 1
fi
# health's and capacity's inputs, and the scratch bins the servers run on
. "$here/scripts/rust-health-parity.sh"
health_seed
# A time typed for a reminder is read in TZ. Tokyo keeps no summer time
# and is not UTC, so a server that ignored TZ would show. Bun reads the
# zone's rules from ICU and Rust from the zone files; the canopy shell
# containers' Etc/UTC file holds Los Angeles's rules, so TZ=UTC there
# would part the two for no fault of either.
zone=Asia/Tokyo
# Both servers have a gateway key, so /api/verdict says the flows have an
# evaluator. Neither can reach the real gateway: each has a stand-in of its
# own (src/core/testdata/fake-gateway.ts), canopy-server through
# CANOPY_GATEWAY_URL and the Bun server through the preload
# gateway-redirect.ts. Nothing in this script has a gate to ask, so both
# stand-ins' logs stay empty, and they are compared at the end.
gbp=$(free)
grp=$(free)
for side in bun rs; do
  port=$gbp
  [ $side = rs ] && port=$grp
  : >"$S/$side.gateway"
  env -i HOME="$S/home" PATH="$health_path" FAKE_GATEWAY_PORT="$port" FAKE_GATEWAY_LOG="$S/$side.gateway" \
    "$bun" "$here/src/core/testdata/fake-gateway.ts" >"$S/gateway-$side.out" 2>&1 &
  pids+=($!)
done
for _ in $(seq 1 100); do
  [ -s "$S/gateway-bun.out" ] && [ -s "$S/gateway-rs.out" ] && break
  sleep 0.1
done
if [ "$(head -1 "$S/gateway-bun.out")" != "http://127.0.0.1:$gbp/v4/ai" ] || [ "$(head -1 "$S/gateway-rs.out")" != "http://127.0.0.1:$grp/v4/ai" ]; then
  echo "a stand-in gateway did not come up" >&2
  cat "$S/gateway-bun.out" "$S/gateway-rs.out" >&2
  exit 1
fi
common=(HOME="$S/home" PATH="$health_path" SHELL=/bin/bash LANG=C.UTF-8 TZ=$zone
  CANOPY_LOOPBACK_AUTH=1 CANOPY_PREVIEW_PORTS=0 CANOPY_NO_DESKTOP=1 CANOPY_AGENT_SCAN=0 CANOPY_TAILCHAN_URL=off CANOPY_TMUX=0
  CANOPY_TRIGGER_SHOP_SECRET=s3cret CANOPY_TRIGGER_FJ_SECRET=" " AI_GATEWAY_API_KEY=parity-key)
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-bun" CANOPY_GATEWAY_URL="http://127.0.0.1:$gbp/v4/ai" \
  "$bun" --preload "$here/src/core/testdata/gateway-redirect.ts" \
  "$here/bin/canopy.ts" ui "$S/root" --port "$bp" --no-open >"$S/bun.log" 2>&1 &
pids+=($!)
env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-rs" CANOPY_GATEWAY_URL="http://127.0.0.1:$grp/v4/ai" \
  "$rs_cli" ui "$S/root" --port "$rp" --no-open >"$S/rs.log" 2>&1 &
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
# Exercise the native CLI entry point. Both print the same startup banner;
# the runtime on /api/about proves the Rust CLI stayed native.
curl -fsS "http://127.0.0.1:$rp/api/about" | python3 -c 'import json,sys; assert json.load(sys.stdin)["bun"].startswith("rust ")'
for side in bun rs; do
  port=$bp
  [ "$side" = rs ] && port=$rp
  grep -F "canopy → http://127.0.0.1:$port (root: $S/root, " "$S/$side.log" | \
    sed "s/127.0.0.1:$port/127.0.0.1:<port>/" > "$S/$side.ui-banner"
done
cmp "$S/bun.ui-banner" "$S/rs.ui-banner"
# a page's stream on each, so the devices list and the people have a
# browser on, and the repos that browser says it has open; what each
# stream hears is kept for the notes frames
for side in bun rs; do
  port=$bp
  [ $side = rs ] && port=$rp
  curl -sN "http://127.0.0.1:$port/api/events?client=0123456789abcdef&name=%20desk%20&platform=mac" >"$S/$side.events" 2>/dev/null &
  pids+=($!)
done
sleep 1
for port in $bp $rp; do
  curl -s -o /dev/null -X POST -H 'Content-Type: application/json' \
    -d '{"client":"0123456789abcdef","repos":["app","app","web"]}' "http://127.0.0.1:$port/api/people/at"
done
# the Bun server's first scan and its login-shell probe settle after the bind
sleep 5

routes="backends tree auth runs flows fleets agents helpers verdict jobs terms client devices terms/kept
  workspaces launchers tasks tailchan history peers registry asks incubator/stages incubator/advice incubator
  ranger ranger/wakes agents/pulse health capacity kit landing trees prs triggers people work clips notes secrets secrets/audit layouts
  about worktrees voice sources work?repo=app work?state=dropped work?state=nope work?repo=nope
  clips?ids=c-dddddddd,c-bbbbbbbb,nope history?window=90d&refresh=1"
same=0
unported=()
differ=()

# mask.py <file>: the text as it is, with each note id as <note>, each
# clock this run made (t0 to two hours on) as <ms>, and canopy-server's
# config dir named as the Bun server's. Formatting, key order and every
# older or later number are left to compare.
cat >"$S/mask.py" <<'PY'
import re, sys
t0 = int(sys.argv[1])
text = open(sys.argv[2], encoding="utf-8", errors="replace").read().replace("/config-rs", "/config-bun")
text = re.sub(r"n-[a-z2-7]{8}", "<note>", text)
def clock(m):
    return "<ms>" if t0 <= float(m.group(0)) <= t0 + 7_200_000 else m.group(0)
sys.stdout.write(re.sub(r"(?<![0-9.])[0-9]{13}(?:\.[0-9]+)?(?![0-9])", clock, text))
PY
mask() { python3 "$S/mask.py" "$t0" "$1"; }
# compare <name> - bun.<name> against rs.<name>, counted in nsame or differ
nsame=0
nsteps=0
compare() {
  nsteps=$((nsteps + 1))
  if diff -q "$S/bun.$1" "$S/rs.$1" >/dev/null; then
    nsame=$((nsame + 1))
  else
    differ+=("$1")
    diff "$S/bun.$1" "$S/rs.$1" | head -20 || true
  fi
}
# ctcompare <name> - the Content-Type each server answered <name> with
# (bun.<name>.ct, rs.<name>.ct), counted apart from the answers
ct_checked=0
ct_differ=()
ctcompare() {
  ct_checked=$((ct_checked + 1))
  if ! cmp -s "$S/bun.$1.ct" "$S/rs.$1.ct"; then
    ct_differ+=("$1 (bun: $(cat "$S/bun.$1.ct"), rs: $(cat "$S/rs.$1.ct"))")
  fi
}
# A first launch remembers the root and seeds the harness from package.json.
for side in bun rs; do
  cp "$S/config-$side/config.json" "$S/$side.startup-config"
done
compare startup-config
# notesframes <side>: the notes frames that side's stream heard, masked
notesframes() {
  grep '^data: {"type":"notes"' "$S/$1.events" >"$S/$1.frames.raw" || true
  mask "$S/$1.frames.raw"
}
# notesfile <side>: notes.json masked, its mode, and the notes files in the
# config dir, which a temp file left behind would show
notesfile() {
  mask "$S/config-$1/notes.json"
  python3 -c 'import os, sys; print("mode", oct(os.stat(sys.argv[1]).st_mode & 0o777))' "$S/config-$1/notes.json"
  (cd "$S/config-$1" && ls -a | grep '^notes' || true)
}

# The seeded reminder n-abcdefg3 has been due since 2025. Each server's
# trigger tick, 30 seconds after its start, delivers it: wait for both, so
# the route diff below reads the notes after it.
delivered() {
  curl -s "http://127.0.0.1:$1/api/notes" | python3 -c '
import json, sys
n = [x for x in json.load(sys.stdin).get("notes", []) if x.get("id") == "n-abcdefg3"]
sys.exit(0 if n and "remindedAt" in n[0] else 1)'
}
for _ in $(seq 1 90); do
  if delivered "$bp" && delivered "$rp"; then break; fi
  sleep 1
done
for side in bun rs; do
  port=$bp
  [ $side = rs ] && port=$rp
  if delivered "$port"; then echo "delivered"; else echo "not delivered"; fi >"$S/$side.remind"
  notesframes $side >"$S/$side.remind-frames"
  notesfile $side >"$S/$side.remind-file"
done
compare remind
compare remind-frames
compare remind-file
# the same tick wrote the day's line, and the start rewrote the events it
# took back: the files byte for byte under the masks, and what the
# triggers folder holds (a temp file left behind would show)
for side in bun rs; do
  for f in events digest; do
    mask "$S/config-$side/triggers/$f.json" >"$S/$side.trig-$f"
  done
  (cd "$S/config-$side/triggers" && ls -a) >"$S/$side.trig-dir"
done
compare trig-events
compare trig-digest
compare trig-dir

# every check on both lists, the keep pass's a minute in
health_wait
# a query's ? must not glob
set -f
for p in $routes; do
  f=$(echo "$p" | tr '/?=,&' '_____')
  for side in bun rs; do
    port=$bp
    [ $side = rs ] && port=$rp
    out=$(curl -s -o "$S/$side.$f.body" -w '%{http_code} %{content_type}' "http://127.0.0.1:$port/api/$p")
    code=${out%% *}
    echo "${out#* }" >"$S/$side.$f.ct"
    {
      echo "status $code"
      python3 - "$S/$side.$f.body" <<'PY'
import json, re, sys
raw = open(sys.argv[1]).read().replace("/config-rs", "/config-bun")
def mask(v):
    if isinstance(v, str): return re.sub(r"(?<![0-9])[0-9]+ms", "<n>ms", re.sub(r"[0-9]+\.[0-9] GB free", "<n> GB free", v))
    if isinstance(v, dict): return {k: ("<runtime>" if k == "bun" else "<free>" if k == "free" and isinstance(x, (int, float)) and x > 0 else mask(x)) for k, x in v.items()}
    if isinstance(v, list): return [mask(x) for x in v]
    if isinstance(v, (int, float)) and not isinstance(v, bool) and 1_000_000_000_000 <= v < 10_000_000_000_000: return "<ms>"
    return v
try: print(json.dumps(mask(json.loads(raw)), indent=1, sort_keys=True))
except Exception: print(raw)
PY
    } >"$S/$side.$f"
  done
  ctcompare "$f"
  if [ "$(head -1 "$S/rs.$f")" = "status 501" ]; then
    unported+=("$p")
  elif diff -q "$S/bun.$f" "$S/rs.$f" >/dev/null; then
    same=$((same + 1))
  else
    differ+=("$p")
    diff "$S/bun.$f" "$S/rs.$f" | head -20 || true
  fi
done
set +f
# a gateway key is set, so both say the flows have an evaluator to ask; a
# shared "not ready" must not pass
for side in bun rs; do
  if ! grep -q '"ready": true' "$S/$side.verdict"; then
    differ+=("verdict ($side is not ready with a gateway key set)")
  fi
done

# nstep <name> <method> <path> [body] [slot] - the same call to both
# servers, the status and the answer compared under mask.py, and the
# Content-Type apart. @A to @D in the path or the body are the ids each
# side's own adds minted; a slot letter keeps the id this call's answer
# carries. While nstep_args is set, every call takes those curl arguments.
nstep_args=()
nstep() {
  local name=$1 method=$2 path=$3 body=${4:-} slot=${5:-} side port p b k code out
  for side in bun rs; do
    port=$bp
    [ $side = rs ] && port=$rp
    p=$path
    b=$body
    for k in A B C D; do
      [ -f "$S/$side.id$k" ] || continue
      p=${p//@$k/$(cat "$S/$side.id$k")}
      b=${b//@$k/$(cat "$S/$side.id$k")}
    done
    local args=(-s -o "$S/$side.n-$name.body" -w '%{http_code} %{content_type}' -X "$method")
    [ -n "$b" ] && args+=(-H 'Content-Type: application/json' --data-binary "$b")
    args+=(${nstep_args[@]+"${nstep_args[@]}"})
    out=$(curl "${args[@]}" "http://127.0.0.1:$port$p")
    code=${out%% *}
    echo "${out#* }" >"$S/$side.n-$name.ct"
    if [ -n "$slot" ]; then
      python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["id"])' "$S/$side.n-$name.body" >"$S/$side.id$slot"
    fi
    { echo "status $code"; mask "$S/$side.n-$name.body"; echo; } >"$S/$side.n-$name"
  done
  compare "n-$name"
  ctcompare "n-$name"
}

# Compare both responses with the reference server and require the expected
# status, so a shared empty list or error cannot hide a missed route.
expectstep() {
  local expected=$1 name=$2
  shift
  nstep "$@"
  if [ "$(head -1 "$S/rs.n-$name")" != "status $expected" ]; then
    differ+=("$name-status")
  fi
}
# Start the Library worker through the same HTTP routes the page uses.
expectstep 200 library-ready GET /api/library
expectstep 200 library-state GET /library/api/dev/state
expectstep 405 library-method DELETE /library/
# Both Library workers have migrated their files. Give the seed passes the
# same file values and mtimes, then compare sync.json with only the join
# time masked. Each config tree still belongs to its own scratch backend.
expectstep 200 sync-not-ready GET /api/library/sync
expectstep 200 sync-status GET /api/library/sync/status
expectstep 400 sync-invalid POST /api/library/sync '{"action":"accept"}'
expectstep 409 sync-pull-off POST /api/library/sync '{"action":"pull"}'
expectstep 404 sync-no-backend POST /api/library/sync '{"action":"adopt","backend":"absent"}'
libroot=$(python3 -c 'import hashlib,sys;print(hashlib.sha256(sys.argv[1].encode()).hexdigest()[:24])' "$S/root")
python3 - "$S" "$libroot" <<'FIXTURE'
import json, os, pathlib, sys
for side in ("bun", "rs"):
    state = pathlib.Path(sys.argv[1], "config-" + side, "library", sys.argv[2])
    (state / "tags.json").write_text(json.dumps({"app":["alpha","kept"]}) + "\n")
    for file in state.glob("*.json"):
        os.utime(file, (1590000000, 1590000000))
FIXTURE
expectstep 200 sync-seed POST /api/library/sync '{"action":"seed"}'
expectstep 200 sync-seeded-doc GET /api/library/sync
expectstep 409 sync-seed-again POST /api/library/sync '{"action":"seed"}'
for side in bun rs; do
  mask "$S/config-$side/library/$libroot/sync.json" > "$S/$side.library-sync-file"
done
compare library-sync-file
hash=$(git -C "$S/root/app" rev-parse HEAD)
expectstep 200 git-log GET '/api/repos/log?id=app'
expectstep 200 git-commit GET "/api/repos/commit?id=app&hash=$hash"
expectstep 400 git-invalid-hash GET '/api/repos/commit?id=app&hash=a!'
expectstep 404 git-unknown-commit GET '/api/repos/commit?id=app&hash=1234567'
expectstep 200 git-diff GET '/api/repos/diff?id=app&untracked=1&file=view.html'
expectstep 404 git-diff-worktree GET '/api/repos/diff?id=app&worktree=/tmp&file=view.html'
expectstep 400 git-elsewhere GET '/api/repos/elsewhere?id=app'
expectstep 404 git-elsewhere-branch GET '/api/repos/elsewhere?id=app&branch=absent'
expectstep 200 file-list GET '/api/repos/ls?id=app'
expectstep 200 file-dir GET '/api/repos/dir?id=app'
expectstep 400 file-bad-dir GET '/api/repos/dir?id=app&path=../other'
expectstep 413 file-cap GET '/api/repos/raw?id=app&path=view.html&max=1'
expectstep 404 file-missing GET '/api/repos/raw?id=app&path=missing'
for side in bun rs; do
  port=$bp
  [ "$side" = rs ] && port=$rp
  curl -fsS -D "$S/$side.raw-headers" "http://127.0.0.1:$port/api/repos/raw?id=app&path=view.html" > "$S/$side.raw-file"
  awk 'BEGIN{IGNORECASE=1} {line=tolower($0); if(line ~ /^(content-type|content-length|content-disposition|content-security-policy|cache-control|x-content-type-options|last-modified):/) print line}' "$S/$side.raw-headers" | LC_ALL=C sort > "$S/$side.file-headers"
done
compare raw-file
compare file-headers

expectstep 200 launcher-save POST '/api/repos/launcher?id=app' '{"build":"  bun run build\r\n","run":3,"asset":"*.zip"}'
expectstep 200 launcher-second POST '/api/repos/launcher?id=web' '{"launch":"open {file}"}'
expectstep 200 launcher-clear POST '/api/repos/launcher?id=app' 'null'
expectstep 404 launcher-missing POST '/api/repos/launcher?id=unknown' '{}'
expectstep 200 launchers-saved GET /api/launchers
for side in bun rs; do
  cp "$S/config-$side/config.json" "$S/$side.launcher-config"
  grep '^data: {"type":"launchers"' "$S/$side.events" > "$S/$side.launcher-frames"
  [ "$(wc -l < "$S/$side.launcher-frames")" -eq 3 ]
done
compare launcher-config
compare launcher-frames

for pair in archive:archived favorite:favorite harness:harness; do
  action=${pair%:*}
  field=${pair#*:}
  expectstep 400 "bad-$action" POST "/api/repos/$action?id=app" '{}'
  for on in true false; do
    expectstep 200 "$action-$on" POST "/api/repos/$action?id=app" "{\"$field\":$on}"
  done
done
expectstep 200 ws-create POST /api/workspaces '{"name":"pair","repos":["web","app","web"]}'
expectstep 400 ws-bad-look PATCH /api/workspaces '{"name":"pair","color":"blue"}'
expectstep 200 ws-primary PATCH /api/workspaces '{"name":"pair","primary":"app","color":"rust"}'
expectstep 404 ws-no-member POST /api/workspaces '{"name":"pair","repos":["missing"]}'
expectstep 404 ws-no-workspace PATCH /api/workspaces '{"name":"missing"}'
expectstep 200 ws-rm-primary DELETE /api/workspaces '{"name":"pair","repo":"app"}'
expectstep 400 ws-nonmember PATCH /api/workspaces '{"name":"pair","primary":"app"}'
expectstep 200 ws-clear-color PATCH /api/workspaces '{"name":"pair","color":null}'
expectstep 200 ws-list GET /api/workspaces
expectstep 200 ws-delete DELETE /api/workspaces '{"name":"pair"}'
expectstep 500 ws-null POST /api/workspaces 'null'
expectstep 500 ws-malformed-members POST /api/workspaces '{"name":"pair","repos":5}'
expectstep 200 empty-watch GET /api/prs
expectstep 400 bad-body POST /api/prs/open 'not json'
expectstep 400 missing-run POST /api/prs/open '{}'
expectstep 400 bad-draft POST /api/prs/open '{"run":"missing-branch","draft":"yes"}'
expectstep 400 bad-auto-fix POST /api/prs/set '{"run":"missing-watch","autoFix":"yes"}'
expectstep 400 bad-auto-merge POST /api/prs/set '{"run":"missing-watch","autoMerge":1}'
expectstep 404 wrong-method GET /api/prs/open
expectstep 404 wrong-method-put PUT /api/prs
expectstep 404 unknown-path GET /api/prs/nope
expectstep 404 unknown-post POST /api/prs/nope '{"run":"missing-watch"}'
expectstep 404 unknown-prefix POST /api/prsomething '{"run":"missing-watch"}'
expectstep 404 open-absent POST /api/prs/open '{"run":"missing-branch"}'
expectstep 404 set-absent POST /api/prs/set '{"run":"missing-watch"}'
expectstep 404 close-absent POST /api/prs/close '{"run":"missing-watch"}'
expectstep 404 rebase-absent POST /api/prs/rebase '{"run":"missing-watch"}'

# The gate's own refusals: a read, a write and a preflight from a page on
# another origin, and a shell's socket asked for without the upgrade.
nstep_args=(-H 'Origin: https://elsewhere.example')
expectstep 403 gate-foreign GET /api/tree
expectstep 403 gate-foreign-post POST /api/notes '{"text":"x"}'
expectstep 403 gate-foreign-preflight OPTIONS /api/runs
nstep_args=()
nstep gate-no-upgrade GET '/api/term?repo=app'
nstep gate-no-upgrade-bare GET /api/term

# A finished group stays on disk with its private dispatch journal. The
# public reads and an idempotent drop return only the public projection.
expectstep 200 group-list GET /api/groups
expectstep 200 group-landing GET /api/landing
expectstep 200 group-drop POST /api/groups/drop '{"group":"g-abc12345","keep":["first","branch-b"]}'
expectstep 409 group-pick POST /api/groups/pick '{"group":"g-abc12345","run":"first"}'
expectstep 409 group-review POST /api/groups/review '{"group":"g-abc12345"}'
expectstep 400 group-invalid POST /api/groups/drop 'not json'
expectstep 400 group-required POST /api/groups/review 'null'
expectstep 400 group-keep POST /api/groups/drop '{"group":"g-abc12345","keep":[1]}'
expectstep 400 group-outsider POST /api/groups/drop '{"group":"g-abc12345","keep":["missing"]}'
expectstep 404 group-unknown POST /api/groups/pick '{"group":"missing"}'
expectstep 404 group-method PUT /api/groups
for side in bun rs; do
  cmp "$S/seed/landing/groups/g-abc12345.json" "$S/config-$side/landing/groups/g-abc12345.json" || differ+=("$side-group-file")
done

# a reminder months away, so its words hold still between the two runs
at="$(($(date +%Y) + 1))-06-01 09:00"
at2="$(($(date +%Y) + 1))-06-02 10:00"
# unix ms ten days on, with a fraction, as JSON.stringify writes it back
at_ms="$((t0 + 864000000)).5"
nstep add POST /api/notes '{"text": "  ask about the port ", "repo": "app", "at": "in 30m"}' A
nstep add-plain POST /api/notes '{"text": "a thought\nwith a second line"}' B
nstep add-ms POST /api/notes "{\"text\": \"by the clock\", \"at\": $at_ms, \"repo\": \"$S/root/web\"}" C
nstep add-iso POST /api/notes "{\"text\": \"on the day\", \"at\": \"$at\"}"
nstep add-clock POST /api/notes '{"text": "at a clock time", "at": "at 23:59"}' D
# gone again, since its words in a list would tick by the minute
nstep delete-clock DELETE '/api/notes?id=@D'
nstep add-empty POST /api/notes '{"text": "   "}'
nstep add-norepo POST /api/notes '{"text": "x", "repo": "/nowhere"}'
nstep add-badrepo POST /api/notes '{"text": "x", "repo": 3}'
nstep add-sometime POST /api/notes '{"text": "x", "at": "someday"}'
nstep add-badat POST /api/notes '{"text": "x", "at": true}'
nstep add-past POST /api/notes '{"text": "x", "at": 1}'
nstep add-gone POST /api/notes '{"text": "x", "at": "2020-01-01 09:00"}'
nstep add-baddate POST /api/notes '{"text": "x", "at": "2026-13-01 09:00"}'
nstep add-zero POST /api/notes '{"text": "x", "at": "in 0m"}'
nstep add-notjson POST /api/notes 'not json'
nstep edit POST /api/notes/edit "{\"id\": \"@A\", \"text\": \"ask about the Rust port\", \"repo\": \"web\", \"at\": \"$at2\"}"
nstep edit-clear POST /api/notes/edit '{"id": "@C", "repo": null, "at": null}'
nstep edit-same POST /api/notes/edit "{\"id\": \"@A\", \"at\": \"$at2\"}"
nstep edit-empty POST /api/notes/edit '{"id": "@A", "text": ""}'
nstep edit-nulltext POST /api/notes/edit '{"id": "@A", "text": null}'
nstep edit-unknown POST /api/notes/edit '{"id": "n-zzzzzzzz", "text": "x"}'
nstep edit-badid POST /api/notes/edit '{"id": 5}'
nstep done POST /api/notes/done '{"id": "@B"}'
nstep done-again POST /api/notes/done '{"id": "@B"}'
nstep done-bad POST /api/notes/done '{"id": "w-wrongkind"}'
nstep delete DELETE '/api/notes?id=@C'
nstep delete-again DELETE '/api/notes?id=@C'
nstep delete-bad DELETE '/api/notes?id=x'
nstep delete-none DELETE /api/notes
nstep other GET /api/notes/other
nstep slash GET /api/notes/
nstep put PUT /api/notes
nstep list GET /api/notes
for side in bun rs; do
  notesfile $side >"$S/$side.notes-file"
  notesframes $side >"$S/$side.notes-frames"
done
compare notes-file
compare notes-frames

# ccheck <name> <args...> - canopy-rs's note verb against the Bun server and
# against canopy-server, stdout, stderr and exit code, ids masked. @id is
# the id that side's own `ccheck add` printed.
mkdir -p "$S/cli-home" "$S/cli-config"
cli=(HOME="$S/cli-home" PATH="/usr/bin:/bin" LANG=C.UTF-8 TZ=$zone CANOPY_CONFIG_DIR="$S/cli-config")
ccheck() {
  local name=$1 side port a code out
  shift
  for side in bun rs; do
    port=$bp
    [ $side = rs ] && port=$rp
    local args=()
    for a in "$@"; do
      if [ "$a" = @id ]; then a=$(cat "$S/$side.cid"); fi
      args+=("$a")
    done
    out="$S/$side.c-$name"
    env -i "${cli[@]}" "$rs_cli" "${args[@]}" --backend "http://127.0.0.1:$port" >"$out.1" 2>"$out.2" && code=0 || code=$?
    if [ "$name" = add ]; then awk 'NR==1{print $1}' "$out.1" >"$S/$side.cid"; fi
    { cat "$out.1"; echo "--- stderr"; cat "$out.2"; echo "--- exit $code"; } >"$out.raw"
    mask "$out.raw" >"$out"
  done
  compare "c-$name"
}
ccheck list note list
ccheck add note add "pick up  the
parts" --repo app --at "$at"
ccheck list-open note list
ccheck done note done @id
ccheck list-all note list --all
ccheck delete note delete @id
ccheck unknown note done n-zzzzzzzz
ccheck norepo note add "x" --repo nosuch
ccheck sometime note add "x" --at someday

# Sync is disabled in this fixture. A requested pass still returns immediately.
expectstep 202 peer-background-pass POST /api/peers/sync '{}'
expectstep 409 peer-sync-disabled POST '/api/repos/peer?id=web' '{"action":"sync"}'
expectstep 400 peer-array-action POST '/api/repos/peer?id=web' '{"action":["sync"]}'
expectstep 404 peer-unknown-repo POST '/api/repos/peer?id=missing' '{"action":"sync"}'

# Headless servers refuse desktop builds and launches before parsing the body.
expectstep 400 launcher-build-headless POST '/api/repos/build?id=web' '{}'
expectstep 400 launcher-run-headless POST '/api/repos/launch?id=web' '{}'
expectstep 400 launcher-halt-no-key POST '/api/repos/halt?id=web' '{}'
expectstep 200 launcher-halt-idle POST '/api/repos/halt?id=web' '{"build":"local"}'
expectstep 400 launcher-keep-checkout POST '/api/repos/uninstall?id=web' '{"build":"local"}'
expectstep 400 launcher-uninstall-no-key POST '/api/repos/uninstall?id=web' '{}'
expectstep 400 launcher-stop-no-id POST /api/jobs/stop '{}'
expectstep 404 launcher-stop-unknown POST /api/jobs/stop '{"id":"absent"}'
expectstep 200 launcher-dismiss-unknown DELETE '/api/jobs?id=absent'

# Run launcher reads against a stand-in gh. Git's rewrite keeps fetches on
# a local bare repo even if a background refresh runs during this fixture.
expectstep 400 releases-no-remote GET '/api/repos/releases?id=web'
expectstep 400 pulls-no-remote GET '/api/repos/pulls?id=web'

# These checks compare health for checkouts with no remotes. Run them
# before the launcher gives web an upstream that a periodic rescan can see.
before_health_same=$nsame
before_health_steps=$nsteps
health_steps
health_same=$((nsame - before_health_same))
health_count=$((nsteps - before_health_steps))

git init --bare -q "$S/forge.git"
git -C "$S/root/web" config "url.file://$S/forge.git.insteadOf" https://github.com/fixture/web.git
git -C "$S/root/web" remote add origin https://github.com/fixture/web.git
cat > "$S/bin/gh" <<'GH'
#!/bin/sh
case "$1 $2" in
  'api repos/fixture/web/releases?per_page=30') echo '[{"tag_name":"v1","name":"First","published_at":"2024-01-01T00:00:00Z","assets":[{"name":"web.zip","size":123,"browser_download_url":"https://example.invalid/web.zip"}]},{"tag_name":"draft","draft":true}]' ;;
  'api repos/fixture/web/pulls?state=open&per_page=50') echo '[{"number":7,"title":"Work","head":{"ref":"topic"},"user":{"login":"fixture"},"updated_at":"2024-02-02T10:30:00Z"}]' ;;
  *) exit 1 ;;
esac
GH
chmod +x "$S/bin/gh"
for side in bun rs; do
  dir="$S/config-$side/builds/fixture/web"
  mkdir -p "$dir/release/v1" "$dir/pr/7"
  echo '{"builds":{"pr:7":{"at":3,"head":"abc"},"release:v1":{"at":1,"target":{"kind":"app","name":"My App.app"}},"release:missing":{"at":4}},"launches":{"release:v1":{"count":2,"last":5}}}' > "$dir/state.json"
done
expectstep 200 launcher-releases GET '/api/repos/releases?id=web'
expectstep 200 launcher-pulls GET '/api/repos/pulls?id=web'
expectstep 200 launcher-builds GET '/api/repos/builds?id=web'
for side in bun rs; do
  runner=("$bun" "$here/bin/canopy.ts")
  [ "$side" = rs ] && runner=("$rs_cli")
  env -i "${common[@]}" CANOPY_CONFIG_DIR="$S/config-$side" CANOPY_TS_CLI="$S/no-fallback.ts" \
    "${runner[@]}" launch "$S/root/web" > "$S/$side.launch-list.raw"
  mask "$S/$side.launch-list.raw" > "$S/$side.launch-list"
done
compare launch-list

# what each server asked its stand-in gateway, as logged: nothing here has
# a gate to ask, and neither log may hold a request the other lacks
compare gateway

echo "same: $same"
echo "reminder, trigger file, PR, group and notes steps same: $((nsame - health_same)) of $((nsteps - health_count))"
echo "health and capacity steps same: $health_same of $health_count"
echo "not ported (501): ${#unported[@]} (${unported[*]})"
echo "content types same: $((ct_checked - ${#ct_differ[@]})) of $ct_checked"
if [ ${#ct_differ[@]} -gt 0 ]; then
  printf 'CONTENT TYPE DIFFERS: %s\n' "${ct_differ[@]}" >&2
fi
if [ ${#differ[@]} -gt 0 ]; then
  echo "DIFFERS: ${differ[*]}" >&2
  exit 1
fi
[ ${#ct_differ[@]} -eq 0 ] || exit 1
[ ${#unported[@]} -eq 0 ] || exit 1
[ "${CANOPY_PARITY_KEEP:-}" = 1 ] && echo "bun on :$bp, canopy-server on :$rp"
exit 0
