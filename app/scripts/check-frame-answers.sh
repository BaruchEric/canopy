#!/bin/bash
# Builds app/src-tauri/src/frame.m with the fixture in check-frame-answers.m and runs it.
# Usage: bash app/scripts/check-frame-answers.sh
# It needs a Mac with clang. It contacts no network, uses no Keychain and starts no Tauri.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/check-frame-answers.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

clang -fobjc-arc -fmodules -framework Cocoa -framework WebKit \
  "$root/app/src-tauri/src/frame.m" "$root/app/scripts/check-frame-answers.m" \
  -o "$tmp/check-frame-answers"

status=0
"$tmp/check-frame-answers" || status=$?
exit "$status"
