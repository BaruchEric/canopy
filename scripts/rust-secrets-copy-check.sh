#!/bin/sh
# rust-secrets-copy-check.sh VOLUME BUN_IMAGE RUST_IMAGE, on a compose host
# (canopy_secrets-data, canopy-secrets:latest before the switch, an image
# built with --target secrets from the commit that switches).
# Runs the Bun secrets service (BUN_IMAGE's own CMD) and the Rust one
# (RUST_IMAGE, CANOPY_RUNTIME=rust) on two copies of one snapshot of VOLUME,
# with no network, no remote and no real sink root, then compares their
# info and audit answers and the files each left. Prints paths and verdicts,
# never a value. Every copy lives in a scratch docker volume, removed at the end.
set -u
vol=$1 old=$2 new=$3
tag=sc$$
done_() {
  docker rm -f "$tag-bun" "$tag-rs" >/dev/null 2>&1
  docker volume rm "$tag-a" "$tag-b" "$tag-sa" "$tag-sb" >/dev/null 2>&1
}
trap done_ EXIT
for v in a b sa sb; do docker volume create "$tag-$v" >/dev/null; done
docker run --rm --network none -v "$vol":/src:ro -v "$tag-a":/a -v "$tag-b":/b --entrypoint sh "$old" \
  -c 'cp -a /src/. /a/ && cp -a /a/. /b/' || { echo "copy failed"; exit 1; }
common="--network none --read-only --tmpfs /tmp --init -e CANOPY_SECRETS_CALLER_GID=7851 -e CANOPY_SECRETS_REMOTE= -e CANOPY_SECRETS_SINK_ROOTS=/nowhere -e CANOPY_SECRETS_ORIGIN=https://canopy.beric.ca -e LANG=C.UTF-8"
docker run -d --name "$tag-bun" $common -v "$tag-a":/data -v "$tag-sa":/run/canopy-secrets "$old" >/dev/null
docker run -d --name "$tag-rs" $common -e CANOPY_RUNTIME=rust -v "$tag-b":/data -v "$tag-sb":/run/canopy-secrets "$new" >/dev/null
healthy() {
  i=0
  while [ $i -lt 60 ]; do
    if docker exec "$1" $2 --health >/dev/null 2>&1; then return 0; fi
    if [ "$(docker inspect -f '{{.State.Running}}' "$1")" != true ]; then break; fi
    sleep 0.5; i=$((i+1))
  done
  echo "$1 did not come up healthy; its log, last lines:"; docker logs "$1" 2>&1 | grep -vi code | tail -5 | sed 's/[A-Za-z0-9+\/=]\{24,\}/<long>/g'
  return 1
}
healthy "$tag-bun" "bun /app/secrets-service.js" || exit 1
healthy "$tag-rs" "/app/canopy-secrets" || exit 1
ask='const n=require("node:net");const s=n.connect("/run/canopy-secrets/secrets.sock");let b="";s.on("data",d=>b+=d);s.on("end",()=>process.stdout.write(b));s.on("error",e=>{process.stdout.write("ERR "+e.message)});s.write(process.argv[1]+"\n");'
for req in '{"t":"info","token":null}' '{"t":"audit","limit":30}'; do
  A=$(docker exec "$tag-bun" bun -e "$ask" "$req")
  B=$(docker exec "$tag-rs" bun -e "$ask" "$req")
  A="$A" B="$B" REQ="$req" python3 - <<'PY'
import json, os
req = os.environ["REQ"]
def load(s):
    try:
        return json.loads(s)
    except Exception:
        return {"unparsed": len(s)}
a, b = load(os.environ["A"]), load(os.environ["B"])
def walk(x, y, path, out):
    if type(x) != type(y):
        out.append(f"{path}: {type(x).__name__} vs {type(y).__name__}")
    elif isinstance(x, dict):
        for k in sorted(set(x) | set(y)):
            if k not in x or k not in y:
                out.append(f"{path}.{k}: only in {'rust' if k not in x else 'bun'}")
            else:
                walk(x[k], y[k], f"{path}.{k}", out)
    elif isinstance(x, list):
        if len(x) != len(y):
            out.append(f"{path}: {len(x)} items vs {len(y)}")
        for i, (p, q) in enumerate(zip(x, y)):
            walk(p, q, f"{path}[{i}]", out)
    elif x != y:
        out.append(f"{path}: differs")
out = []
walk(a, b, "", out)
data = a.get("data") if isinstance(a, dict) else None
summary = ""
if isinstance(data, dict):
    summary = " ".join(f"{k}={len(v)}" if isinstance(v, list) else f"{k}={v}" for k, v in data.items() if k in ("role", "lock", "firstPasskey", "secrets", "sinks", "proposals", "passkeys") )
elif isinstance(data, list):
    summary = f"{len(data)} entries"
print(f"{json.loads(req)['t']}: ok={a.get('ok')}/{b.get('ok')} {summary}")
print("  same" if not out else "  differs at:\n    " + "\n    ".join(out[:40]))
PY
done
docker stop "$tag-bun" "$tag-rs" >/dev/null
echo "files the two left that differ (names only):"
docker run --rm --network none -v "$tag-a":/a:ro -v "$tag-b":/b:ro --entrypoint sh "$old" -c 'diff -rq /a /b | sed "s#/a/#bun:#; s#/b/#rust:#" ; true'
# a JSON file that differs: the paths where it does and what kind of value
# sits there on each side (a clock is named as one), never the value
docker run --rm --network none -v "$tag-a":/a:ro -v "$tag-b":/b:ro --entrypoint bun "$old" -e '
const { readdirSync, readFileSync, statSync } = require("node:fs");
const kind = (v) => {
  if (typeof v === "number") return v > 1e12 && v < 1e13 ? "ms clock" : "number";
  if (typeof v === "string") return /^\d{4}-\d{2}-\d{2}T/.test(v) ? "iso clock" : "string";
  return v === null ? "null" : Array.isArray(v) ? "array" : typeof v;
};
const walk = (a, b, at, out) => {
  if (a !== null && b !== null && typeof a === "object" && typeof b === "object" && Array.isArray(a) === Array.isArray(b)) {
    for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) walk(a[k], b[k], at + "/" + k, out);
    if (!Array.isArray(a) && JSON.stringify(Object.keys(a)) !== JSON.stringify(Object.keys(b)) && new Set(Object.keys(a)).size === new Set([...Object.keys(a), ...Object.keys(b)]).size) out.push(at + " (key order)");
  } else if (JSON.stringify(a) !== JSON.stringify(b)) out.push(at + ": bun " + (a === undefined ? "absent" : kind(a)) + ", rust " + (b === undefined ? "absent" : kind(b)));
};
for (const name of readdirSync("/a")) {
  if (!name.endsWith(".json") || !statSync("/a/" + name).isFile()) continue;
  let ta, tb;
  try { ta = readFileSync("/a/" + name, "utf8"); tb = readFileSync("/b/" + name, "utf8"); } catch { continue; }
  if (ta === tb) continue;
  const out = [];
  try { walk(JSON.parse(ta), JSON.parse(tb), "", out); } catch { out.push("(not JSON on one side)"); }
  if (out.length === 0) out.push("(same value, other bytes: spacing or a final newline)");
  console.log(name + ":\n  " + out.slice(0, 40).join("\n  "));
}'
echo "log lines each printed (counts; a first-passkey code is never shown):"
for c in bun rs; do printf '%s %s\n' "$c" "$(docker logs "$tag-$c" 2>&1 | wc -l)"; done
