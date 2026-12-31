#!/usr/bin/env bash
# usage: private-session.sh <mic-settings program> <test program> [test arguments...]
set -euo pipefail

export MIC_SETTINGS_BIN=$1
unset DISPLAY WAYLAND_DISPLAY PULSE_SERVER PIPEWIRE_REMOTE
exec dbus-run-session -- "$2" --ignored --test-threads=1 --nocapture "${@:3}"
