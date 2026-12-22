#!/usr/bin/env bash
# Fetches the Firebase app's ids, google-services.json, for an Android build with push.
# The file holds no key that sends a push, and it stays out of the repository all the same,
# which is public. A build without it is the same app with no push.
#
#   bash app/scripts/firebase-config.sh <google account that owns the project>
#
# The account must be signed in to the Firebase CLI (bunx firebase-tools login:add).
set -euo pipefail

PROJECT="canopy-beric"
OUT="$(cd "$(dirname "$0")/.." && pwd)/src-tauri/gen/android/app/google-services.json"

[ $# -eq 1 ] || { sed -n '2,8s/^# \{0,1\}//p' "$0"; exit 2; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work" # the Firebase CLI leaves its log where it runs
bunx firebase-tools@latest apps:sdkconfig ANDROID --project "$PROJECT" --account "$1" --out "$work/config.json" --non-interactive
mv "$work/config.json" "$OUT"
echo "wrote $OUT"
