#!/usr/bin/env bash
# Builds the Android app and signs it with canopy's own release key.
#
#   bash app/scripts/release-android.sh          build, sign and check the APK
#   bash app/scripts/release-android.sh key      make the key, once; never over one that is there
#   bash app/scripts/release-android.sh backup FILE...   write the key, sealed, to each file
#
# Android refuses an update signed by another key, so losing this one means every installed
# copy has to be removed before a new one goes on. The key and its password are in
# ~/.config/canopy/signing/android on the Mac that builds, and never in the repository. The
# certificate's fingerprint is public: app/android-release-cert.sha256 holds it, and a build
# signed by anything else stops here. docs/deploy.md, "A signed Android release", has the rest.
set -euo pipefail
cd "$(dirname "$0")/.."

KEYS="$HOME/.config/canopy/signing/android"
KEY="$KEYS/release.p12"
PASS="$KEYS/password"
PIN="$PWD/android-release-cert.sha256"
# The homelab's age recipient. Its private half is offline, with Eric.
RECIPIENT="age1xtc4cftnu55fn3enurt9jexnrenmru3w0xl93uz5q20e34mefs6stg2vra"

fail() { echo "$1" >&2; exit 1; }
eval "$(bash scripts/android-emulator.sh env)"
TOOLS="$(ls -d "$ANDROID_HOME"/build-tools/*/ | sort -V | tail -n 1)"

fingerprint() {
  "$JAVA_HOME/bin/keytool" -exportcert -keystore "$1" -storepass:file "$2" -alias canopy | shasum -a 256 | cut -d' ' -f1
}

make_key() {
  [ ! -e "$KEY" ] || fail "There is a key at $KEY already."
  [ ! -s "$PIN" ] || fail "$PIN names a key. Restore that one from its backup instead of making another."
  umask 077
  mkdir -p "$KEYS"
  openssl rand -hex 32 > "$PASS"
  "$JAVA_HOME/bin/keytool" -genkeypair -storetype PKCS12 -keystore "$KEY" -storepass:file "$PASS" \
    -alias canopy -keyalg RSA -keysize 4096 -validity 36500 -dname "CN=canopy" 2>/dev/null
  fingerprint "$KEY" "$PASS" > "$PIN"
  chmod 644 "$PIN"
  echo "made $KEY, certificate $(cat "$PIN")"
  echo "back it up now: bash app/scripts/release-android.sh backup FILE"
}

# Seals the key to the offline recipient, and to an identity made here for the length of this
# command, which opens the file again to prove it holds the key.
backup() {
  [ $# -gt 0 ] || fail "name a file to write"
  [ -f "$KEY" ] || fail "There is no key at $KEY."
  local own
  work="$(mktemp -d)"  # not local: the trap runs after this function is over
  trap 'rm -rf "$work"' EXIT
  age-keygen -pq=false -o "$work/identity" 2>/dev/null  # the recipient is of the classic kind, and age mixes no kinds
  own="$(age-keygen -y "$work/identity")"
  tar -C "$KEYS" -cf - release.p12 password | age -r "$RECIPIENT" -r "$own" -o "$work/sealed"
  mkdir "$work/back"
  age -d -i "$work/identity" "$work/sealed" | tar -C "$work/back" -xf -
  [ "$(fingerprint "$work/back/release.p12" "$work/back/password")" = "$(cat "$PIN")" ] || fail "The backup does not open to the pinned key."
  for out in "$@"; do
    mkdir -p "$(dirname "$out")"
    [ ! -e "$out" ] || fail "$out is there already."
    cp "$work/sealed" "$out"
    chmod 600 "$out"
    echo "sealed to $out"
  done
}

build() {
  [ -f "$KEY" ] || fail "There is no key at $KEY. Restore it from its backup (docs/deploy.md), or make the first one with: release-android.sh key"
  [ -f src-tauri/gen/android/app/google-services.json ] || fail "No google-services.json, so this build would have no push: bash app/scripts/firebase-config.sh <account>"
  local version out unsigned signer
  version="$(bun -e 'console.log(require("./src-tauri/tauri.conf.json").version)')"
  if git rev-parse -q --verify "refs/tags/app-v$version" >/dev/null; then
    fail "app-v$version is out. Raise the version in app/src-tauri/tauri.conf.json: Android puts an update on only when its number goes up."
  fi
  bun install --frozen-lockfile
  # Left alone, cargo can miss that the Firebase file has come back since the last build.
  touch src-tauri/gen/android/app/google-services.json
  # The app is public, so its binary must not name this Mac's home folder. Rust writes the path
  # of every source file into it, and the Tauri CLI sets the compiler's flags itself, so the
  # flag that shortens those paths goes in through a wrapper.
  RUSTC_WRAPPER="$PWD/scripts/rustc-no-home.sh" bunx tauri android build --target aarch64 --apk --ci
  unsigned=src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release-unsigned.apk
  out="$PWD/src-tauri/target/release-android/canopy-$version-arm64.apk"
  mkdir -p "$(dirname "$out")"
  rm -f "$out"
  # Not grep -q: it would end unzip early, and pipefail would read that as nothing found.
  if unzip -p "$unsigned" 'lib/*' | grep -aF "$HOME/" >/dev/null; then
    fail "The build names $HOME: it reused parts of a build made without the wrapper. Remove src-tauri/target/aarch64-linux-android/release and run this again."
  fi
  "$TOOLS/zipalign" -f -p 4 "$unsigned" "$out"
  "$TOOLS/apksigner" sign --ks "$KEY" --ks-pass "file:$PASS" --ks-key-alias canopy "$out"
  signer="$("$TOOLS/apksigner" verify --print-certs "$out" | sed -n 's/^.*certificate SHA-256 digest: //p')"
  [ "$signer" = "$(cat "$PIN")" ] || fail "The APK is not signed by the pinned key."
  rm -f "$out.idsig"
  echo "signed $out"
  "$TOOLS/aapt2" dump badging "$out" | sed -n "s/^package: //p"
  echo "check it: python3 app/scripts/check-android-release.py --apk $out"
}

case "${1-}" in
  "") build ;;
  key) make_key ;;
  backup) shift; backup "$@" ;;
  *) sed -n '4,6p' "$0" | sed 's/^# *//' >&2; exit 2 ;;
esac
