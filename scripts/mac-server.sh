#!/bin/sh
# What the Mac's launchd agent (ca.beric.canopy-server) runs, so the server's
# keys stay out of the plist. A plist is copied whole at every edit and read
# out whole by `plutil -p` and `launchctl print`, keys included. They sit in
# one 600 file instead, the credentials bundle, as a map of environment names:
#
#   "providers": { "canopy": { "env": { "CANOPY_VOICE_KEY": "...", ... } } }
#
# Every CANOPY_ name there with text for a value is exported, then canopy
# takes this process over (scripts/canopy-runtime), so launchd still watches
# the server itself. The arguments go to canopy as given
# (`ui ~/dev --port 7850 --no-open`). With no file, no jq or no map the
# server starts without the keys and says what that turns off. The log gets
# the names that were loaded, never a value.
#
# The server is the Rust port's canopy-rs unless CANOPY_RUNTIME=bun (in the
# plist's EnvironmentVariables or the keys map). Before it starts, cargo
# brings rust/target/release up to the checkout, so a pull that moved rust/
# (peer sync fast-forwards this clone without building) never starts a stale
# binary; with nothing changed that takes a second. A build that fails keeps
# the binary already there, and canopy-runtime runs Bun when there is none.
#
#   CANOPY_KEYS_FILE  the file, default ~/.claude/credentials/.credentials.json
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
KEYS=${CANOPY_KEYS_FILE:-$HOME/.claude/credentials/.credentials.json}

exports=""
if [ -r "$KEYS" ] && command -v jq >/dev/null 2>&1; then
  # @sh quotes each value for the eval below. The name test is what keeps a
  # key of the map from becoming shell words.
  exports=$(jq -r '(.providers.canopy.env // {}) | to_entries[]
    | select((.key | test("^CANOPY_[A-Z0-9_]+$")) and (.value | type == "string"))
    | "export \(.key)=\(.value | @sh)"' "$KEYS" 2>/dev/null) || exports=""
fi
if [ -n "$exports" ]; then
  eval "$exports"
  names=$(printf '%s\n' "$exports" | sed -n 's/^export \(CANOPY_[A-Z0-9_]*\)=.*/\1/p' | tr '\n' ' ')
  printf 'mac-server: from %s: %s\n' "$KEYS" "${names% }" >&2
fi

if [ "${CANOPY_RUNTIME:-rust}" = rust ]; then
  PATH="${HOME:-}/.cargo/bin:$PATH"
  if command -v cargo >/dev/null 2>&1; then
    if ! (cd "$ROOT/rust" && cargo build --release --locked --quiet -p canopy-cli) >&2; then
      printf 'mac-server: the Rust build failed; starting the binary already built, if any\n' >&2
    fi
  else
    printf 'mac-server: no cargo on PATH; starting the binary already built, if any\n' >&2
  fi
fi

# What the server starts (a run, a shell, a wake) finds `canopy` on this
# PATH. The plist lists ~/.bun/bin, home of the `bun link` copy, before
# ~/.local/bin, home of the link to canopy-runtime, so put the second first:
# a child's `canopy` is then the same CLI as the one a terminal gets.
# canopy-runtime reads CANOPY_RUNTIME as the server does.
PATH="${HOME:-}/.local/bin:$PATH"
export PATH

exec "$ROOT/scripts/canopy-runtime" "$@"
