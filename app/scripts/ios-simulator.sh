#!/usr/bin/env bash
# Runs canopy's own iOS simulators with no window for Tauri iOS work on this Mac:
# canopy-check, or with CANOPY_IOS_SIMULATOR canopy-check-27 or canopy-check-duo. Every
# simctl call that acts on a device names the UDID of the one picked, so no other simulator
# and no real iPhone or iPad is ever touched. Simulator.app is never opened.
set -euo pipefail

# iOS 27.1 runs on the iPhone Duo and on no other device, so it has a simulator of its own.
case "${CANOPY_IOS_SIMULATOR:-iphone}" in
  iphone)
    DEVICE_NAME="canopy-check"
    DEVICE_TYPE="com.apple.CoreSimulator.SimDeviceType.iPhone-16"
    RUNTIME="com.apple.CoreSimulator.SimRuntime.iOS-26-5"
    ;;
  iphone27)
    DEVICE_NAME="canopy-check-27"
    DEVICE_TYPE="com.apple.CoreSimulator.SimDeviceType.iPhone-16"
    RUNTIME="com.apple.CoreSimulator.SimRuntime.iOS-27-0"
    ;;
  duo)
    DEVICE_NAME="canopy-check-duo"
    DEVICE_TYPE="com.apple.CoreSimulator.SimDeviceType.iPhone-Duo"
    RUNTIME="com.apple.CoreSimulator.SimRuntime.iOS-27-1"
    ;;
  *)
    echo "CANOPY_IOS_SIMULATOR is iphone, iphone27 or duo, not $CANOPY_IOS_SIMULATOR." >&2
    exit 2
    ;;
esac
BOOT_TIMEOUT=240

usage() {
  cat <<EOF
Usage: $(basename "$0") <command>

Commands:
  start                 Create simulator $DEVICE_NAME if it is missing, boot it with no
                        window if it is not booted, and wait until it has booted.
  stop                  Shut down $DEVICE_NAME.
  udid                  Print the UDID of $DEVICE_NAME.
  build                 Build the debug app for the arm64 simulator and print where
                        the .app is. It needs the project from
                        cd app && bunx tauri ios init --ci --skip-targets-install
  app                   Print where build puts the .app.
  approve-links         Mark canopy:// links as approved for the app, so the system
                        does not ask "Open in canopy?" when simctl openurl hands one over.
  touch "<words>"       Press or swipe on the simulator, as a finger does, and print the lines
                        the touch reports. scripts/ios-touch/Touch.swift lists the words.
                        The first touch builds that test, which takes about a minute.
  simctl <sub> [args]   Run xcrun simctl <sub> <udid> [args] on $DEVICE_NAME.
                        Options that start with a dash and come right after <sub>
                        go before the UDID, as simctl expects, for example
                        simctl launch --stdout=/tmp/out ca.beric.canopy
  help                  Show this text.

The device is $DEVICE_NAME. CANOPY_IOS_SIMULATOR picks it, for this script and for the
checks that call it: iphone (the default) is canopy-check, an iPhone 16 on iOS 26.5,
iphone27 is canopy-check-27, an iPhone 16 on iOS 27.0, and duo is canopy-check-duo, an
iPhone Duo on iOS 27.1. Run one check at a time.
EOF
}

# Prints the line simctl lists for this device, or nothing if it does not exist.
# The match is on the exact name, so canopy-check does not match canopy-check-duo.
device_lines() {
  xcrun simctl list devices | grep -E "^[[:space:]]+${DEVICE_NAME} \(" || true
}

# Prints the UDID of this device, or nothing if it does not exist.
# It stops with an error if more than one device has the name, because then
# the script cannot tell which one is meant.
find_udid() {
  local lines count
  lines="$(device_lines)"
  if [ -z "$lines" ]; then
    return 0
  fi
  count="$(printf '%s\n' "$lines" | wc -l | tr -d ' ')"
  if [ "$count" -gt 1 ]; then
    echo "More than one simulator is named $DEVICE_NAME. Delete the extra ones by UDID:" >&2
    printf '%s\n' "$lines" >&2
    exit 1
  fi
  printf '%s\n' "$lines" | sed -E 's/.*\(([0-9A-F-]{36})\).*/\1/'
}

# Prints the UDID of this device, or stops with an error if it does not exist.
require_udid() {
  local udid
  udid="$(find_udid)"
  if [ -z "$udid" ]; then
    echo "Simulator $DEVICE_NAME does not exist. Run $(basename "$0") start to create it." >&2
    exit 1
  fi
  echo "$udid"
}

# Prints the state simctl reports for the device, such as Booted or Shutdown.
device_state() {
  local udid="$1"
  xcrun simctl list devices | grep -F "($udid)" | sed -E 's/.*\(([^()]*)\)[[:space:]]*$/\1/'
}

cmd_start() {
  local udid state start elapsed waiter
  udid="$(find_udid)"
  if [ -z "$udid" ]; then
    echo "Creating simulator $DEVICE_NAME ($DEVICE_TYPE on $RUNTIME)."
    udid="$(xcrun simctl create "$DEVICE_NAME" "$DEVICE_TYPE" "$RUNTIME")"
    echo "Created $DEVICE_NAME with UDID $udid."
    echo "iOS goes on setting itself up for some minutes after this first boot. The app's questions about notifications can wait past their time then, and the checks on them fail."
  fi

  start=$(date +%s)
  state="$(device_state "$udid")"
  case "$state" in
    Booted)
      ;;
    Shutdown)
      echo "Booting $DEVICE_NAME ($udid) with no window."
      xcrun simctl boot "$udid"
      ;;
    *)
      echo "$DEVICE_NAME ($udid) is in state $state. Waiting for it to boot."
      ;;
  esac

  # bootstatus waits until the device has finished booting. It has no timeout of
  # its own, so it runs in the background and is stopped if it takes too long.
  xcrun simctl bootstatus "$udid" >/dev/null 2>&1 &
  waiter=$!
  while kill -0 "$waiter" 2>/dev/null; do
    elapsed=$(( $(date +%s) - start ))
    if [ "$elapsed" -ge "$BOOT_TIMEOUT" ]; then
      kill "$waiter" 2>/dev/null || true
      echo "$DEVICE_NAME ($udid) did not finish booting within ${BOOT_TIMEOUT}s." >&2
      exit 1
    fi
    sleep 1
  done
  if ! wait "$waiter"; then
    echo "xcrun simctl bootstatus failed for $DEVICE_NAME ($udid)." >&2
    exit 1
  fi

  elapsed=$(( $(date +%s) - start ))
  if [ "$state" = "Booted" ]; then
    echo "$DEVICE_NAME ($udid) is already booted."
  else
    echo "$DEVICE_NAME ($udid) booted in ${elapsed}s."
  fi
}

cmd_stop() {
  local udid state
  udid="$(find_udid)"
  if [ -z "$udid" ]; then
    echo "Simulator $DEVICE_NAME does not exist."
    return 0
  fi
  state="$(device_state "$udid")"
  if [ "$state" = "Shutdown" ]; then
    echo "$DEVICE_NAME ($udid) is not running."
    return 0
  fi
  xcrun simctl shutdown "$udid"
  echo "$DEVICE_NAME ($udid) stopped."
}

APP_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APPLE_DIR="$APP_DIR/src-tauri/gen/apple"
BUILT_APP="$APPLE_DIR/build/arm64-sim/canopy.app"

# Builds the debug app for the arm64 simulator with the Tauri CLI. The CLI refuses a
# simulator build unless the simulator runtime of Xcode's own SDK version is installed
# (iOS 27.1 for Xcode 27.1), whatever runtime the simulator itself is on, so a new Xcode
# needs its runtime first: xcodebuild -downloadPlatform iOS. --no-sign keeps the build
# away from the Apple identities in the keychain, which a simulator does not ask for.
cmd_build() {
  if [ ! -d "$APPLE_DIR/canopy-app.xcodeproj" ]; then
    echo "There is no iOS project. Run: cd app && bunx tauri ios init --ci --skip-targets-install" >&2
    exit 1
  fi
  # The deep-link plugin's build script writes the canopy:// scheme into the project's
  # Info.plist. Cargo does not run that script again for a new project, so when the
  # scheme is missing the plugin's build output for this target is cleaned first.
  local scheme="Print :CFBundleURLTypes:0:CFBundleURLSchemes:0"
  if ! /usr/libexec/PlistBuddy -c "$scheme" "$APPLE_DIR/canopy-app_iOS/Info.plist" >/dev/null 2>&1; then
    (cd "$APP_DIR/src-tauri" && cargo clean -p tauri-plugin-deep-link --target aarch64-apple-ios-sim)
  fi
  # The project is made with Tauri's own icon. canopy's are in icons/ios, made with
  # bunx tauri icon ../ui/public/icons/canopy-maskable.svg -o <folder> --ios-color '#fafbf8'
  cp "$APP_DIR"/src-tauri/icons/ios/*.png "$APPLE_DIR/Assets.xcassets/AppIcon.appiconset/"
  (cd "$APP_DIR" && bunx tauri ios build --debug --target aarch64-sim --no-sign --ci)
  if [ "$(/usr/libexec/PlistBuddy -c "$scheme" "$BUILT_APP/Info.plist" 2>/dev/null)" != "canopy" ]; then
    echo "The built app has no canopy:// scheme, so links will not reach it: $BUILT_APP" >&2
    exit 1
  fi
  echo "$BUILT_APP"
}

# The simulator remembers which app a scheme opened from simctl openurl is approved for
# in a preferences file of the device. Writing that entry ahead of time means no dialog
# asks about it. When the entry is new and the device is running, the device is shut down
# and booted again, because only then is the entry read: restarting launch services in
# the device was not enough while a dialog was already showing.
cmd_approve_links() {
  local udid plist key="com.apple.CoreSimulator.CoreSimulatorBridge-->canopy"
  udid="$(require_udid)"
  plist="$HOME/Library/Developer/CoreSimulator/Devices/$udid/data/Library/Preferences/com.apple.launchservices.schemeapproval.plist"
  if [ "$(/usr/libexec/PlistBuddy -c "Print :$key" "$plist" 2>/dev/null)" = "ca.beric.canopy" ]; then
    echo "canopy:// links are already approved on $DEVICE_NAME ($udid)."
    return 0
  fi
  mkdir -p "$(dirname "$plist")"
  [ -f "$plist" ] || plutil -create xml1 "$plist"
  /usr/libexec/PlistBuddy -c "Delete :$key" "$plist" >/dev/null 2>&1 || true
  /usr/libexec/PlistBuddy -c "Add :$key string ca.beric.canopy" "$plist"
  echo "canopy:// links are approved on $DEVICE_NAME ($udid)."
  if [ "$(device_state "$udid")" != "Shutdown" ]; then
    cmd_stop
    cmd_start
  fi
}

TOUCH_SRC="$APP_DIR/scripts/ios-touch"
TOUCH_DIR="$APP_DIR/src-tauri/target/ios-touch/$DEVICE_NAME"

# simctl can start and stop an app and press nothing. A UI test can press the system's own
# prompt and notices, so the touch is a test of its own, built for each device when its
# source is newer. The first run after a build once ran the test from before it, so the
# device's copy is removed first.
cmd_touch() {
  if [ $# -ne 1 ]; then
    echo 'Name one touch in quotes, for example: '"$(basename "$0")"' touch "alert Allow"' >&2
    exit 2
  fi
  local udid built="$TOUCH_DIR/built" log
  udid="$(require_udid)"
  mkdir -p "$TOUCH_DIR"
  log="$TOUCH_DIR/touch.log"
  if [ ! -e "$built" ] || [ "$TOUCH_SRC/Touch.swift" -nt "$built" ] || [ "$TOUCH_SRC/project.yml" -nt "$built" ]; then
    cp "$TOUCH_SRC/Touch.swift" "$TOUCH_SRC/project.yml" "$TOUCH_DIR/"
    if ! (cd "$TOUCH_DIR" && xcodegen generate --quiet && xcodebuild build-for-testing -project "$TOUCH_DIR/canopy-touch.xcodeproj" -scheme Touch \
        -destination "platform=iOS Simulator,id=$udid" -derivedDataPath "$TOUCH_DIR/derived") >"$log" 2>&1; then
      grep -E "error:" "$log" | cut -c1-300 | sort -u | head -5 >&2
      echo "The touch test did not build. The whole log is $log" >&2
      exit 1
    fi
    xcrun simctl uninstall "$udid" ca.beric.canopy.touch.xctrunner
    touch "$built"
  fi
  if ! TEST_RUNNER_TOUCH="$1" xcodebuild test-without-building -project "$TOUCH_DIR/canopy-touch.xcodeproj" \
    -scheme Touch -destination "platform=iOS Simulator,id=$udid" -derivedDataPath "$TOUCH_DIR/derived" \
    -collect-test-diagnostics never >"$log" 2>&1; then
    grep -E "error:|TOUCH" "$log" | head -5 >&2
    echo "The touch \"$1\" did not go through. The whole log is $log" >&2
    exit 1
  fi
  grep -oE "TOUCH-.*" "$log" || true
}

cmd_simctl() {
  if [ $# -lt 1 ]; then
    echo "Name a simctl subcommand, for example: $(basename "$0") simctl io screenshot shot.png" >&2
    exit 2
  fi
  local sub="$1"
  shift
  local udid
  udid="$(require_udid)"
  # Options right after the subcommand belong before the UDID, as in
  # xcrun simctl launch --stdout=FILE <udid> <bundle id>.
  local opts=()
  while [ $# -gt 0 ] && [ "${1#-}" != "$1" ]; do
    opts+=("$1")
    shift
  done
  xcrun simctl "$sub" ${opts[@]+"${opts[@]}"} "$udid" "$@"
}

case "${1:-help}" in
  start) cmd_start ;;
  stop) cmd_stop ;;
  udid) require_udid ;;
  build) cmd_build ;;
  app) echo "$BUILT_APP" ;;
  approve-links) cmd_approve_links ;;
  touch) shift; cmd_touch "$@" ;;
  simctl) shift; cmd_simctl "$@" ;;
  help | -h | --help) usage ;;
  *) usage >&2; exit 2 ;;
esac
