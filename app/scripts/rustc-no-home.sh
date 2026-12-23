#!/bin/sh
# A cargo RUSTC_WRAPPER for release builds: runs the compiler with this machine's home folder
# left out of the paths it writes into the binary.
exec "$@" --remap-path-prefix="$HOME=~"
