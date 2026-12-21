#!/usr/bin/env bash
# Runs the canopy-check Android emulator headless for Tauri Android work on this Mac.
# Every adb call names emulator-5584, so a phone attached to this Mac is never touched.
set -euo pipefail

AVD_NAME="canopy-check"
PORT=5584
SERIAL="emulator-${PORT}"
BOOT_TIMEOUT=240
STOP_TIMEOUT=60

ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
ADB="$ANDROID_HOME/platform-tools/adb"
EMULATOR="$ANDROID_HOME/emulator/emulator"
LOG_FILE="${TMPDIR:-/tmp}"
LOG_FILE="${LOG_FILE%/}/canopy-android-emulator.log"

usage() {
  cat <<EOF
Usage: $(basename "$0") <command>

Commands:
  env           Print export lines for ANDROID_HOME, NDK_HOME and JAVA_HOME (use with eval).
  start         Boot AVD $AVD_NAME headless as $SERIAL and wait until it has booted.
  stop          Shut down $SERIAL and wait until the emulator process is gone.
  adb <args>    Run adb -s $SERIAL <args>.
  serial        Print $SERIAL.
  help          Show this text.
EOF
}

adb_emu() {
  "$ADB" -s "$SERIAL" "$@"
}

# The emulator process for this AVD and port, if any.
emulator_pids() {
  pgrep -f -- "-avd ${AVD_NAME} .*-port ${PORT}" || true
}

is_booted() {
  [ "$(adb_emu shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" = "1" ]
}

cmd_env() {
  local ndk java
  ndk="$(ls -d "$ANDROID_HOME"/ndk/*/ 2>/dev/null | sort -V | tail -n 1)"
  ndk="${ndk%/}"
  if [ -z "$ndk" ]; then
    echo "No NDK found under $ANDROID_HOME/ndk." >&2
    exit 1
  fi
  java="$(/usr/libexec/java_home -v 17)"
  echo "export ANDROID_HOME=\"$ANDROID_HOME\""
  echo "export NDK_HOME=\"$ndk\""
  echo "export JAVA_HOME=\"$java\""
}

cmd_start() {
  if is_booted; then
    echo "$SERIAL is already up and booted."
    return 0
  fi

  if [ -z "$(emulator_pids)" ]; then
    echo "Starting AVD $AVD_NAME on port $PORT. Log: $LOG_FILE"
    # nohup keeps the emulator alive after this script exits.
    nohup "$EMULATOR" -avd "$AVD_NAME" -port "$PORT" \
      -no-window -no-audio -no-boot-anim \
      >"$LOG_FILE" 2>&1 </dev/null &
    disown || true
  else
    echo "Emulator for $AVD_NAME is running but not booted yet. Waiting."
  fi

  local start elapsed
  start=$(date +%s)
  while true; do
    elapsed=$(( $(date +%s) - start ))
    if is_booted; then
      echo "$SERIAL booted in ${elapsed}s."
      return 0
    fi
    if [ -z "$(emulator_pids)" ]; then
      echo "The emulator process exited before boot finished. Last log lines:" >&2
      tail -n 20 "$LOG_FILE" >&2 || true
      exit 1
    fi
    if [ "$elapsed" -ge "$BOOT_TIMEOUT" ]; then
      echo "$SERIAL did not finish booting within ${BOOT_TIMEOUT}s. See $LOG_FILE." >&2
      exit 1
    fi
    sleep 2
  done
}

cmd_stop() {
  if [ -z "$(emulator_pids)" ]; then
    echo "$SERIAL is not running."
    return 0
  fi
  adb_emu emu kill >/dev/null 2>&1 || true
  local waited=0
  while [ -n "$(emulator_pids)" ]; do
    if [ "$waited" -ge "$STOP_TIMEOUT" ]; then
      echo "Emulator did not exit within ${STOP_TIMEOUT}s. Sending SIGTERM." >&2
      # shellcheck disable=SC2046
      kill $(emulator_pids) 2>/dev/null || true
      sleep 5
      if [ -n "$(emulator_pids)" ]; then
        echo "Emulator is still running." >&2
        exit 1
      fi
      break
    fi
    sleep 1
    waited=$((waited + 1))
  done
  echo "$SERIAL stopped."
}

case "${1:-help}" in
  env) cmd_env ;;
  start) cmd_start ;;
  stop) cmd_stop ;;
  adb) shift; adb_emu "$@" ;;
  serial) echo "$SERIAL" ;;
  help | -h | --help) usage ;;
  *) usage >&2; exit 2 ;;
esac
