#!/usr/bin/env bash
# Compare Bun and Rust incubator responses byte for byte on scratch servers.
# This script holds both flows locks, so each server is a read-only viewer.
# CANOPY_PARITY_KEEP=1 leaves the scratch configs and servers for inspection.
set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
bun=$(command -v bun)
server="$here/rust/target/debug/canopy-server"

(cd "$here/rust" && cargo build -q -p canopy-server)
[ -f "$here/dist/web/index.html" ] || (cd "$here" && bun run build >/dev/null)

S=$(mktemp -d "${TMPDIR:-/tmp}/canopy-incubator-reader-parity.XXXXXX")
S=$(cd "$S" && pwd -P)
pids=()
stop() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  for p in "${pids[@]}"; do wait "$p" 2>/dev/null || true; done
  rm -rf "$S"
}
if [ "${CANOPY_PARITY_KEEP:-}" = 1 ]; then
  trap 'echo "kept $S; stop with: kill ${pids[*]}"' EXIT
else
  trap stop EXIT
fi

canonical_root="$S/root"
root="$S/root-link"
foreign_root="$S/foreign-root"
mkdir -p "$canonical_root" "$foreign_root" "$S/bin" "$S/home-bun/.claude" "$S/home-rs/.claude"
# Both servers receive the symlink; their realpath'd launch root is the value
# retained in the records, as the production store writes it.
ln -s "$canonical_root" "$root"

# A real scanned repo keeps both backends on the same normal launch-root path,
# while the record below proves that SproutFiles does not leak another root.
git init -q -b main "$canonical_root/app"
git -C "$canonical_root/app" -c user.name=scratch -c user.email=scratch@example.invalid commit -q --allow-empty -m first

cat >"$S/gitconfig" <<'EOF'
[user]
    name = scratch
    email = scratch@example.invalid
EOF

# Keep the records substantial enough to exercise parseSproutRecord, list
# sorting and inputsIndex.  The root property is store metadata: both server
# responses must omit it, and the foreign record must not appear at all.
seed="$S/seed"
mkdir -p "$seed/incubator" "$seed/flows"
mkdir -p "$seed/incubator/sp_0123456789ab" "$seed/incubator/sp_abcdef012345" "$seed/incubator/sp_111111111111" "$seed/incubator/sp_deadbeefdead" "$seed/incubator/sp_badbadbadbad"
printf '{"self":"scratch"}\n' >"$seed/config.json"
cat >"$seed/incubator/sp_0123456789ab/sprout.json" <<JSON
{
  "id": "sp_0123456789ab",
  "slug": "alpha-project",
  "title": "Alpha project",
  "status": "clarifying",
  "repoId": "_incubator/alpha-project",
  "seedPath": "$canonical_root/_incubator/alpha-project",
  "prepared": true,
  "inputs": [
    {"n": 1, "kind": "text", "name": "001-text", "label": "text", "type": "text/plain", "at": 1764300000000, "via": "sheet", "bytes": 12, "summary": "Count coins", "processed": false},
    {"n": 2, "kind": "url", "name": "002-url", "label": "https://example.invalid/coins", "type": "text/uri-list", "at": 1764300000100, "via": "cli", "bytes": 0, "summary": "A coin reference", "processed": true}
  ],
  "clarified": false,
  "reclarify": false,
  "flows": [],
  "spent": {"runs": 1, "workMs": 250},
  "createdAt": 1764300000000,
  "updatedAt": 1764300005000,
  "root": "$canonical_root"
}
JSON
cat >"$seed/incubator/sp_abcdef012345/sprout.json" <<JSON
{
  "id": "sp_abcdef012345",
  "slug": "beta-project",
  "title": "Beta project",
  "root": "$canonical_root",
  "status": "parked",
  "repoId": "_incubator/beta-project",
  "seedPath": "$canonical_root/_incubator/beta-project",
  "prepared": false,
  "inputs": [
    {"n": 1, "kind": "text", "name": "001-text", "label": "text", "type": "text/plain", "at": 1764300000200, "via": "sheet", "bytes": 4, "summary": "Beta", "processed": false, "large": 1e21, "index": {"10": "ten", "2": "two", "01": "leading", "label": "name"}}
  ],
  "clarified": false,
  "reclarify": false,
  "flows": [{"workflow": "clarify", "flowId": "flow-beta", "outcome": "parked"}],
  "spent": {"runs": 0, "workMs": 0},
  "parked": "waiting for a decision",
  "parks": [{"at": 1764300003000, "reason": "waiting for a decision"}],
  "createdAt": 1764300002000,
  "updatedAt": 1764300007000
}
JSON
cat >"$seed/incubator/sp_111111111111/sprout.json" <<JSON
{
  "id": "sp_111111111111",
  "slug": "gamma-project",
  "title": "Gamma project",
  "status": "stopped",
  "repoId": "_incubator/gamma-project",
  "seedPath": "$canonical_root/_incubator/gamma-project",
  "prepared": true,
  "inputs": [],
  "clarified": true,
  "reclarify": false,
  "flows": [],
  "spent": {"runs": 2, "workMs": 1000},
  "createdAt": 1764300000000,
  "updatedAt": 1764300006000,
  "root": "$canonical_root"
}
JSON
# A valid record for another launch root is deliberately on the same disk.
# It must be ignored by both viewers, including /one for its id.
cat >"$seed/incubator/sp_deadbeefdead/sprout.json" <<JSON
{
  "id": "sp_deadbeefdead",
  "slug": "foreign-project",
  "title": "Foreign project",
  "status": "queued",
  "repoId": "_incubator/foreign-project",
  "seedPath": "$foreign_root/_incubator/foreign-project",
  "prepared": false,
  "inputs": [],
  "clarified": false,
  "reclarify": false,
  "flows": [],
  "spent": {"runs": 0, "workMs": 0},
  "createdAt": 1764300099000,
  "updatedAt": 1764300099000,
  "root": "$foreign_root"
}
JSON
# Valid-looking id, invalid record: a real store skips it rather than
# allowing a malformed object into the viewer.
printf '{\n' >"$seed/incubator/sp_badbadbadbad/sprout.json"
cat >"$seed/incubator/improvements.json" <<'JSON'
{
  "entries": {
    "zeta": {"key": "zeta", "lesson": "  zeta\nlesson  ", "from": [
      {"id": "sp_a", "title": "A", "at": 100},
      {"id": "sp_b", "title": "B", "at": 200},
      {"id": "sp_c", "title": "C", "at": 300}
    ]},
    "alpha-lesson": {"key": "alpha-lesson", "lesson": "alpha lesson", "file": "lib/workflows/scout.md", "edit": "+ a line", "from": [
      {"id": "sp_a", "title": "A", "at": 100},
      {"id": "sp_b", "title": "B", "at": 200}
    ]},
    "tie-a": {"key": "tie-a", "lesson": "tie A", "from": [{"id": "sp_a", "title": "A", "at": 500}]},
    "tie-b": {"key": "tie-b", "lesson": "tie B", "from": [{"id": "sp_b", "title": "B", "at": 500}]},
    "dismissed": {"key": "dismissed", "lesson": "not yet", "from": [{"id": "sp_a", "title": "A", "at": 100}], "decided": {"accept": false, "at": 200, "count": 1}},
    "bad key": {"key": "bad key", "lesson": "skip", "from": []},
    "mismatch": {"key": "other", "lesson": "skip", "from": []},
    "no-from": {"key": "no-from", "lesson": "skip"}
  }
}
JSON

cp -R "$seed" "$S/config-bun"
cp -R "$seed" "$S/config-rs"

# This harness itself stays alive while both servers run. Put its PID in each
# lock before either server boots: it is known live, current-mtime, and makes
# the 503/stages words byte-for-byte comparable without a helper process.
holder=$$
for side in bun rs; do
  printf '{"pid":%d,"token":"scratch-holder"}\n' "$holder" >"$S/config-$side/flows/owner.lock"
done

free_port() {
  "$bun" -e 'const s = Bun.serve({ port: 0, fetch: () => new Response() }); console.log(s.port); s.stop(true);'
}
bp=$(free_port)
rp=$(free_port)
if [ "$bp" = 7850 ] || [ "$rp" = 7850 ] || [ "$bp" = "$rp" ]; then
  echo "a free port was unusable: Bun=$bp Rust=$rp" >&2
  exit 1
fi

scratch_path="$S/bin:/usr/bin:/bin"
found=$(env -i PATH="$scratch_path" sh -c 'command -v claude; command -v codex; command -v agy' 2>/dev/null || true)
if [ -n "$found" ]; then
  echo "the scratch PATH unexpectedly finds a real agent: $found" >&2
  exit 1
fi
common=(PATH="$scratch_path" SHELL=/bin/bash LANG=C.UTF-8 TZ=UTC
  GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL="$S/gitconfig"
  CANOPY_LOOPBACK_AUTH=1 CANOPY_CALLERS=off CANOPY_PREVIEW_PORTS=0 CANOPY_NO_DESKTOP=1
  CANOPY_AGENT_SCAN=0 CANOPY_TAILCHAN_URL=off CANOPY_TMUX=0)
env -i "${common[@]}" HOME="$S/home-bun" CANOPY_CONFIG_DIR="$S/config-bun" \
  "$bun" "$here/bin/canopy.ts" ui "$root" --port "$bp" --no-open >"$S/bun.log" 2>&1 &
pids+=("$!")
env -i "${common[@]}" HOME="$S/home-rs" CANOPY_CONFIG_DIR="$S/config-rs" \
  "$server" "$root" --port "$rp" --web "$here/dist/web" >"$S/rs.log" 2>&1 &
pids+=("$!")

# A bound socket can still be restoring. Wait for the lock decision.
routes_ready=0
for _ in $(seq 1 160); do
  bcode=$(curl -sf -o "$S/bun.ready" -w '%{http_code}' "http://127.0.0.1:$bp/api/incubator/stages" || true)
  rcode=$(curl -sf -o "$S/rs.ready" -w '%{http_code}' "http://127.0.0.1:$rp/api/incubator/stages" || true)
  if [ "$bcode" = 200 ] && [ "$rcode" = 200 ] \
    && grep -q "canopy pid $holder keeps it for this config folder" "$S/bun.ready" \
    && grep -q "canopy pid $holder keeps it for this config folder" "$S/rs.ready"; then
    routes_ready=1
    break
  fi
  sleep 0.25
done
if [ "$routes_ready" = 0 ]; then
  echo "incubator routes did not become ready; logs in $S" >&2
  tail -20 "$S/bun.log" "$S/rs.log" >&2 || true
  exit 1
fi

same=0
steps=0
differ=()
request() {
  local name=$1 method=$2 path=$3 body=${4:-} expected=$5
  local side port code
  for side in bun rs; do
    port=$bp
    [ "$side" = rs ] && port=$rp
    local args=(-sS -o "$S/$side.$name.body" -w '%{http_code}' -X "$method")
    if [ -n "$body" ]; then
      args+=(-H 'Content-Type: application/json' --data-binary "$body")
    fi
    code=$(curl "${args[@]}" "http://127.0.0.1:$port$path")
    echo "$code" >"$S/$side.$name.status"
  done
  steps=$((steps + 1))
  if [ "$(cat "$S/bun.$name.status")" != "$expected" ]; then
    echo "Bun $name returned $(cat "$S/bun.$name.status"), expected $expected" >&2
    differ+=("bun:$name")
  fi
  if [ "$(cat "$S/rs.$name.status")" != "$expected" ]; then
    echo "Rust $name returned $(cat "$S/rs.$name.status"), expected $expected" >&2
    differ+=("rs:$name")
  fi
  if cmp -s "$S/bun.$name.body" "$S/rs.$name.body"; then
    same=$((same + 1))
  else
    differ+=("$name")
    diff -u "$S/bun.$name.body" "$S/rs.$name.body" | head -80 || true
  fi
}

request list GET /api/incubator "" 200
request stages GET /api/incubator/stages "" 200
request advice GET /api/incubator/advice "" 200

# Replace one record through a same-directory temp file while both readers
# remain live. A reader must see either the old complete JSON or this new
# complete JSON, never an intermediate/truncated record. The replacement is
# intentionally still the same valid root-owned sprout, so list sorting and
# detail inputs remain meaningful after it.
atomic_replace() {
  local file="$1/incubator/sp_abcdef012345/sprout.json"
  local tmp="$file.tmp.$$"
  sed 's/"title": "Beta project"/"title": "Beta project replaced"/; s/1764300007000/1764300017000/' "$file" >"$tmp"
  mv "$tmp" "$file"
}
atomic_replace "$S/config-bun"
atomic_replace "$S/config-rs"
cmp "$S/config-bun/incubator/sp_abcdef012345/sprout.json" "$S/config-rs/incubator/sp_abcdef012345/sprout.json"
request list-replaced GET /api/incubator "" 200
request detail-replaced GET /api/incubator/one?id=sp_abcdef012345 "" 200
request missing GET /api/incubator/one?id=sp_ffffffffffff "" 404
request foreign GET /api/incubator/one?id=sp_deadbeefdead "" 404
request invalid GET /api/incubator/one?id=not-an-id "" 404
request no-id GET /api/incubator/one "" 404
request unknown GET /api/incubator/nope "" 404
request slash GET /api/incubator/ "" 404

record=incubator/sp_abcdef012345/sprout.json
cp "$S/config-bun/$record" "$S/before-writes.json"

# Read-only means every incubator write is refused before its body is parsed.
request create POST /api/incubator '{}' 503
request dismiss DELETE /api/incubator?id=sp_abcdef012345 "" 503
request input POST /api/incubator/input?id=sp_abcdef012345 '{}' 503
request answer POST /api/incubator/answer?id=sp_abcdef012345 '{}' 503
request stop POST /api/incubator/stop?id=sp_abcdef012345 '{}' 503
request resume POST /api/incubator/resume?id=sp_abcdef012345 '{}' 503
request handoff POST /api/incubator/handoff?id=sp_abcdef012345 '{}' 503
request advice-write POST /api/incubator/advice '{}' 503

for side in bun rs; do
  cmp "$S/before-writes.json" "$S/config-$side/$record"
done
request detail-intact GET /api/incubator/one?id=sp_abcdef012345 "" 200

# Fixture-level assertions make the intended cases explicit in addition to
# the cross-server diff.  They fail if a route returns a shared empty answer.
python3 - "$S/bun.list-replaced.body" "$S/bun.detail-replaced.body" "$S/bun.stages.body" "$S/bun.advice.body" "$S/bun.detail-intact.body" "$holder" <<'PY'
import json, sys
listing, detail, stages, advice, intact = [json.load(open(p, encoding="utf-8")) for p in sys.argv[1:6]]
holder = int(sys.argv[6])
ids = [x["id"] for x in listing]
assert ids == ["sp_abcdef012345", "sp_0123456789ab", "sp_111111111111"], ids
assert "sp_deadbeefdead" not in ids
assert detail["sprout"]["id"] == "sp_abcdef012345"
assert detail["sprout"]["title"] == "Beta project replaced"
assert "root" not in detail["sprout"]
assert detail["sprout"]["inputs"][0]["large"] == 1e21
assert list(detail["sprout"]["inputs"][0]["index"]) == ["2", "10", "01", "label"]
assert detail["inputsIndex"] == "# Inputs\n\nEvery input given for this project, in order. The raw files stay on the canopy backend; this index and its one-line summaries are what is kept here.\n\n- [1] text 001-text: Beta\n  4 B, from the page, 2025-11-28 03:20\n"
assert intact["sprout"]["title"] == "Beta project replaced"
assert stages["mode"] == "off" and stages["waiting"] is None
assert stages["notKeeping"].endswith(f"canopy pid {holder} keeps it for this config folder"), stages
assert [x["key"] for x in advice] == ["zeta", "alpha-lesson", "tie-a", "tie-b"], advice
PY

echo "same: $same/$steps"
echo "holder pid: $holder (live at both server boots)"
if [ "${#differ[@]}" -gt 0 ]; then
  echo "DIFFERS: ${differ[*]}" >&2
  exit 1
fi
if [ "${CANOPY_PARITY_KEEP:-}" = 1 ]; then
  echo "bun on :$bp, canopy-server on :$rp"
fi
