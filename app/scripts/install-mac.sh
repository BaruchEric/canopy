#!/bin/bash
# Builds the Mac app, signs it and installs it as /Applications/canopy.app.
# Usage: bash app/scripts/install-mac.sh [--debug]
# CANOPY_APP_SIGN_IDENTITY picks the signing identity, and "-" means ad hoc. Without it the
# script signs with the first Apple Development identity in the keychain, or else ad hoc.
set -euo pipefail

if [ "$(uname -s)" != Darwin ]; then
  echo "install-mac.sh runs on macOS only." >&2
  exit 1
fi

case "${1-}" in
  "") debug="" ;;
  --debug) debug=--debug ;;
  *) echo "usage: bash app/scripts/install-mac.sh [--debug]" >&2; exit 2 ;;
esac

id=ca.beric.canopy
target=/Applications/canopy.app
if [ -e "$target" ]; then
  have="$(/usr/libexec/PlistBuddy -c "Print :CFBundleIdentifier" "$target/Contents/Info.plist" 2>/dev/null || true)"
  if [ "$have" != "$id" ]; then
    echo "$target is not canopy, so the script leaves it alone." >&2
    exit 1
  fi
fi

cd "$(dirname "$0")/.."
bun install
# Tauri would sign with APPLE_SIGNING_IDENTITY and print its name. The script signs instead.
env -u APPLE_SIGNING_IDENTITY bunx tauri build --bundles app ${debug:+"$debug"}
bundle="src-tauri/target/$([ -n "$debug" ] && echo debug || echo release)/bundle/macos/canopy.app"

if [ -n "${CANOPY_APP_SIGN_IDENTITY-}" ]; then
  identity="$CANOPY_APP_SIGN_IDENTITY"
  kind=chosen
else
  identity="$(security find-identity -v -p codesigning | awk '/"Apple Development/ { print $2; exit }')"
  kind=development
fi
if [ -z "$identity" ] || [ "$identity" = - ]; then
  identity=-
  kind=ad-hoc
fi
# No hardened runtime yet. Phase 2 adds it with its entitlements.
# codesign's own text can name the identity, so the script prints only its exit status.
status=0
codesign --force --sign "$identity" "$bundle" >/dev/null 2>&1 || status=$?
if [ "$status" != 0 ]; then
  echo "codesign could not sign the bundle, exit $status. Run codesign by hand to see why." >&2
  exit 1
fi
echo "signed: $kind"

# Does $1 to each running canopy: terminate, forceTerminate or count. Prints how many run.
canopy_apps() {
  osascript -l JavaScript -e "
    ObjC.import('AppKit');
    const apps = \$.NSRunningApplication.runningApplicationsWithBundleIdentifier('$id');
    if ('$1' !== 'count') for (let i = 0; i < apps.count; i++) apps.objectAtIndex(i).$1;
    apps.count;"
}
if [ "$(canopy_apps terminate)" != 0 ]; then
  for _ in $(seq 1 40); do
    [ "$(canopy_apps count)" = 0 ] && break
    sleep 0.25
  done
  [ "$(canopy_apps count)" = 0 ] || { canopy_apps forceTerminate >/dev/null; sleep 1; }
fi

rm -rf "$target"
ditto "$bundle" "$target"
echo "installed $target"
