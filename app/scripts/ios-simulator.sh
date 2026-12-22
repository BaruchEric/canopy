#!/usr/bin/env bash
# Runs the canopy-check iOS simulator with no window for Tauri iOS work on this Mac.
# Every simctl call that acts on a device names the canopy-check UDID, so no other
# simulator and no real iPhone or iPad is ever touched. Simulator.app is never opened.
set -euo pipefail

DEVICE_NAME="canopy-check"
DEVICE_TYPE="com.apple.CoreSimulator.SimDeviceType.iPhone-16"
RUNTIME="com.apple.CoreSimulator.SimRuntime.iOS-26-5"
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

The device is an iPhone 16 on iOS 26.5. Change DEVICE_TYPE and RUNTIME at the top
of this script to use another one; xcrun simctl list runtimes shows what is installed.
EOF
}

# Prints the line simctl lists for this device, or nothing if it does not exist.
# The match is on the exact name, so a device called canopy-check-2 does not count.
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
DERIVED="$APPLE_DIR/build"
BUILT_APP="$DERIVED/Build/Products/debug-iphonesimulator/canopy.app"

# Builds the debug app for the arm64 simulator without tauri ios build. The Tauri CLI
# refuses a simulator build unless the simulator runtime of Xcode's own SDK version is
# installed (iOS 27.1 for Xcode 27.1), and this Mac holds older runtimes. Xcode itself
# builds for any installed runtime, so this does the CLI's two steps by hand: cargo
# builds the Rust library, and xcodebuild links it into the app.
cmd_build() {
  local udid shim
  udid="$(require_udid)"
  if [ ! -d "$APPLE_DIR/canopy-app.xcodeproj" ]; then
    echo "There is no iOS project. Run: cd app && bunx tauri ios init --ci --skip-targets-install" >&2
    exit 1
  fi
  # The deep-link plugin's build script writes the canopy:// scheme into the project's
  # Info.plist, but only when it is handed the plugin's settings from tauri.conf.json
  # and two variables that name the project, as the Tauri CLI does. Cargo does not run
  # that script again just because the project variables appear, so when the scheme
  # is missing the plugin's build output for this target is cleaned first.
  local plist="$APPLE_DIR/canopy-app_iOS/Info.plist" deep_link
  deep_link="$(plutil -extract plugins.deep-link json -o - "$APP_DIR/src-tauri/tauri.conf.json")"
  if ! /usr/libexec/PlistBuddy -c "Print :CFBundleURLTypes" "$plist" >/dev/null 2>&1; then
    (cd "$APP_DIR/src-tauri" && cargo clean -p tauri-plugin-deep-link --target aarch64-apple-ios-sim)
  fi
  # The project is made with Tauri's own icon. canopy's are in icons/ios, made with
  # bunx tauri icon ../ui/public/icons/canopy-maskable.svg -o <folder> --ios-color '#fafbf8'
  cp "$APP_DIR"/src-tauri/icons/ios/*.png "$APPLE_DIR/Assets.xcassets/AppIcon.appiconset/"
  # The app's own pages go into the binary only with this feature, which tauri build
  # turns on. Without it the app asks a dev server for them.
  (cd "$APP_DIR/src-tauri" && TAURI_IOS_PROJECT_PATH="$APPLE_DIR" TAURI_IOS_APP_NAME="canopy-app" \
    TAURI_DEEP_LINK_PLUGIN_CONFIG="$deep_link" \
    cargo build --lib --target aarch64-apple-ios-sim --features tauri/custom-protocol)
  if ! /usr/libexec/PlistBuddy -c "Print :CFBundleURLTypes" "$plist" >/dev/null 2>&1; then
    echo "The build left no URL scheme in $plist, so canopy:// links will not reach the app." >&2
    exit 1
  fi
  mkdir -p "$APPLE_DIR/Externals/arm64/debug"
  cp "$APP_DIR/src-tauri/target/aarch64-apple-ios-sim/debug/libcanopy_app_lib.a" "$APPLE_DIR/Externals/arm64/debug/libapp.a"
  # The project's "Build Rust Code" phase runs bun tauri ios xcode-script, which only
  # works under the Tauri CLI. The library is built already, so a stand-in bun skips
  # that one call and passes every other one on.
  shim="$(mktemp -d)"
  cat > "$shim/bun" <<SHIM
#!/usr/bin/env bash
if [ "\${1:-}" = "tauri" ] && [ "\${2:-}" = "ios" ] && [ "\${3:-}" = "xcode-script" ]; then
  exit 0
fi
exec "$(command -v bun)" "\$@"
SHIM
  chmod 755 "$shim/bun"
  (cd "$APPLE_DIR" && PATH="$shim:$PATH" xcodebuild -project canopy-app.xcodeproj \
    -scheme canopy-app_iOS -configuration debug -sdk iphonesimulator \
    -destination "platform=iOS Simulator,id=$udid" -derivedDataPath "$DERIVED" \
    CODE_SIGNING_ALLOWED=NO build)
  rm -rf "$shim"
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
TOUCH_DIR="$APP_DIR/src-tauri/target/ios-touch"

# simctl can start and stop an app and press nothing. A UI test can press the system's own
# prompt and notices, so the touch is a test of its own, built when its source is newer.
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
