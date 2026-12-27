#!/usr/bin/env bash
set -euo pipefail

binary=$1
shift
destination=/data/local/tmp/$(basename "$binary")
adb push "$binary" "$destination" > /dev/null
adb shell chmod 755 "$destination"
adb shell "$destination" "$@"
