#!/usr/bin/env bash
# The box the Linux app is built and checked in: a container on a Linux machine with Docker,
# with its own copy of this checkout, desktop, session bus, keyring and home. It touches
# neither that machine's canopy checkout nor the desktop someone is using there, and takes 8
# processors at most, since that machine serves canopy too.
#
#   bash app/scripts/linux-box.sh build          the debug app and the scratch server
#   bash app/scripts/linux-box.sh appimage       the release AppImage, checked and copied to app/linux/out
#   bash app/scripts/linux-box.sh test           cargo fmt, test and clippy on Linux
#   bash app/scripts/linux-box.sh check          app/scripts/check-linux.py
#   bash app/scripts/linux-box.sh run <command>  any command in /src
#   bash app/scripts/linux-box.sh rm             the copy, the build output and the image
#
# CANOPY_LINUX_HOST names the machine for ssh (macmini-ts by default), or `here` for this one.
set -euo pipefail

HOST="${CANOPY_LINUX_HOST:-macmini-ts}"
REPO="$(cd "$(dirname "$0")/../.." && pwd)"
IMAGE=canopy-linux-box
# in that machine's home
DIR=.cache/canopy-linux-box

on() {
  if [ "$HOST" = here ]; then (cd ~ && bash -c "$1"); else ssh -o BatchMode=yes "$HOST" "$1"; fi
}
at() { if [ "$HOST" = here ]; then echo "$HOME/$DIR/$1"; else echo "$HOST:$DIR/$1"; fi; }

sync() {
  # What git would take, and the built page. The files keep their times, so cargo builds only
  # what changed.
  (cd "$REPO" && { git ls-files -coz --exclude-standard | while IFS= read -r -d '' f; do [ -f "$f" ] && printf '%s\0' "$f"; done
    [ ! -d dist/web ] || find dist/web -type f -print0; } | COPYFILE_DISABLE=1 tar --null -T - -czf -) \
    | on "mkdir -p $DIR/target $DIR/cargo $DIR/out && rm -rf $DIR/src && mkdir $DIR/src && tar -xzf - -C $DIR/src 2>/dev/null"
  on "docker build -t $IMAGE - < $DIR/src/app/linux/Dockerfile 2>&1 | tail -n 3"
}

box() {
  on "docker run --rm --init --name canopy-linux-box-\$\$ --shm-size=1g --cpus=8 \
    $(for n in a b c d x; do printf -- '--add-host %s.canopy.test:127.0.0.1 ' $n; done) \
    -v \$HOME/$DIR/src:/src -v \$HOME/$DIR/target:/target -v \$HOME/$DIR/cargo:/cargo -v \$HOME/$DIR/out:/out \
    $IMAGE bash -c $(printf '%q' "$1")"
}

case "${1:-}" in
  build)
    sync
    # Two builds in two folders, side by side.
    box '(cd app/src-tauri && cargo build) & app=$!; (cd rust && CARGO_TARGET_DIR=/target/server cargo build --release -p canopy-cli) & wait $! && wait $app'
    ;;
  appimage)
    sync
    box 'cd app && bun install --frozen-lockfile && bash scripts/release-linux.sh /out'
    # The file itself, under X and under Wayland, side by side.
    box 'f=$(ls /out/*.AppImage); for k in x11 wayland; do python3 app/scripts/check-linux-appimage.py "$f" $k > /tmp/$k.txt 2>&1 & done; wait; cat /tmp/x11.txt /tmp/wayland.txt; [ "$(cat /tmp/*.txt | grep -c "^GOOD")" = 2 ]'
    mkdir -p "$REPO/app/linux/out"
    rsync -a --delete "$(at out/)" "$REPO/app/linux/out/"
    ls -l "$REPO/app/linux/out"
    ;;
  test)
    sync
    box 'cd app/src-tauri && cargo fmt --check && cargo test && cargo clippy --all-targets -- -D warnings'
    ;;
  check)
    sync
    # A failed check leaves pictures and the app's output in shots/ of the box's folder.
    box "(cd app/src-tauri && cargo build) && CANOPY_CHECK_SHOTS=/target/shots python3 app/scripts/check-linux.py"
    ;;
  run)
    shift
    sync
    box "$*"
    ;;
  rm)
    on "docker rmi -f $IMAGE; rm -rf $DIR"
    ;;
  *)
    sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
