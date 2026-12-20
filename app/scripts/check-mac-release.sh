#!/bin/bash
# Check a universal build without installing it or contacting the release service.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1-}" in
  --build) bun install --frozen-lockfile
           bunx tauri build --target universal-apple-darwin --bundles app --no-sign ;;
  --local|--distribution) ;;
  *) echo "usage: bash app/scripts/check-mac-release.sh --build | --local | --distribution" >&2; exit 2 ;;
esac

fail() { echo "$1" >&2; exit 1; }
bundle=src-tauri/target/universal-apple-darwin/release/bundle/macos/canopy.app
plist="$bundle/Contents/Info.plist"
[ -f "$plist" ] || fail "Build the universal app first with --build."
read_plist() { /usr/libexec/PlistBuddy -c "Print :$1" "$plist"; }
[ "$(read_plist CFBundleIdentifier)" = ca.beric.canopy ] || fail "Unexpected bundle identifier."
version=$(bun -e 'console.log(require("./src-tauri/tauri.conf.json").version)')
[ "$(read_plist CFBundleShortVersionString)" = "$version" ] || fail "Bundle version differs from tauri.conf.json."
[ -n "$(read_plist NSMicrophoneUsageDescription)" ] || fail "Missing microphone prompt."
binary="$bundle/Contents/MacOS/canopy-app"
architectures=$(lipo -archs "$binary")
for arch in arm64 x86_64; do
  [[ " $architectures " == *" $arch "* ]] || fail "Missing $arch."
done
echo "canopy $version includes $architectures"
if [ "$1" != --distribution ]; then
  echo "Local check only. Signing and notarization were not checked."
  exit 0
fi
codesign --verify --deep --strict --all-architectures "$bundle"
for arch in arm64 x86_64; do
  details="$(codesign -dvv --arch "$arch" "$bundle" 2>&1)"
  grep -q '^Authority=Developer ID Application:' <<<"$details" || fail "Missing Developer ID Application signature."
  grep -q 'flags=.*(.*runtime.*)' <<<"$details" || fail "Missing hardened runtime."
done
xcrun stapler validate "$bundle"
spctl --assess --type execute "$bundle"
echo "Universal app passed distribution checks. Verify the DMG and updater separately."
