#!/usr/bin/env bash
# Builds the Linux app as an AppImage and checks what is in it. It runs inside the box:
#
#   bash app/scripts/linux-box.sh appimage
#
# The one argument is the folder the AppImage and its SHA-256 go to. It publishes nothing.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT="${1:?name a folder for the AppImage}"
fail() { echo "$1" >&2; exit 1; }

# The bundler downloads linuxdeploy and its plugins once.
export XDG_CACHE_HOME=/cargo/cache
version="$(bun -e 'console.log(require("./src-tauri/tauri.conf.json").version)')"
bunx tauri build --ci
built="$CARGO_TARGET_DIR/release/bundle/appimage/canopy_${version}_amd64.AppImage"
[ -f "$built" ] || fail "no AppImage at $built"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
(cd "$work" && "$built" --appimage-extract >/dev/null)
root="$work/squashfs-root"
grep -q '^MimeType=.*x-scheme-handler/canopy' "$root"/*.desktop || fail "its desktop file takes no canopy:// links"
# The tray library is loaded by name at run time, so nothing else says it is missing.
[ -n "$(find "$root" -name 'libayatana-appindicator3.so*' -print -quit)" ] || fail "the tray library is not in it"
# The microphone and every sound go through GStreamer's plugins.
[ -n "$(find "$root" -name 'libgstpulseaudio.so' -print -quit)" ] || fail "GStreamer's sound plugins are not in it"
# The app is public, so its binary must not hold the hooks a debug build has.
! grep -q -a 'CANOPY_APP_ASK_FILE' "$root/usr/bin/canopy-app" || fail "it is a debug build"
grep -a -o 'GLIBC_2\.[0-9]*' "$root/usr/bin/canopy-app" | sort -t. -k2 -n | tail -n 1 | sed 's/^/newest glibc it asks for: /'

rm -f "$OUT"/*
cp "$built" "$OUT/"
(cd "$OUT" && sha256sum ./*.AppImage | tee SHA256SUMS)
