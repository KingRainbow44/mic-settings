#!/usr/bin/env bash
# usage: private-session.sh <mic-settings program> <test program> [test arguments...]
set -euo pipefail

export MIC_SETTINGS_BIN=$1
unset DISPLAY WAYLAND_DISPLAY PULSE_SERVER PIPEWIRE_REMOTE PIPEWIRE_RUNTIME_DIR
# In memory, like a real runtime folder.
folder=$(mktemp -d /dev/shm/mic-settings-devices-XXXXXX)
trap 'rm -rf "$folder"' EXIT
export XDG_RUNTIME_DIR=$folder XDG_CONFIG_HOME=$folder/config XDG_STATE_HOME=$folder/state

# WirePlumber 0.4.17 ends without systemd's logind, and only its bluetooth part asks for it.
bluetooth=$XDG_CONFIG_HOME/wireplumber/bluetooth.lua.d
mkdir -p "$bluetooth"
cat > "$bluetooth/51-off.lua" <<'LUA'
bluez_monitor.enabled = false
bluez_monitor.properties["with-logind"] = false
LUA

dbus-run-session -- "$2" --ignored --test-threads=1 --nocapture "${@:3}"
