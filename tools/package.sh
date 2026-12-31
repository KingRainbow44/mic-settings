#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --locked --release -j 4 -p mic-settings

version="$(cargo pkgid --locked -p mic-settings)"
version="${version##*[#@]}"
program="${CARGO_TARGET_DIR:-target}/release/mic-settings"
glibc="$(objdump -T "$program" | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -n 1)"

name="mic-settings-$version-linux-x64"
# A folder under '/mnt' gives every file the same rights, so we collect them elsewhere.
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
folder="$scratch/$name"
mkdir "$folder"
install -m755 "$program" "$folder/"
install -m644 resources/mic-settings.service src/mic-settings/assets/fonts/geist/OFL.txt \
    crates/model/WEIGHTS-LICENSE.txt NOTICE "$folder/"
install -m644 LICENSE "$folder/LICENSE.txt"
cat > "$folder/README.txt" <<README
mic-settings $version for Linux

mic-settings takes keyboard and mouse noise out of your microphone. A small program without a
window, the daemon, offers a second microphone named "Mic (clean)" through PipeWire. In your apps
you pick that one.

Files in this folder:
  mic-settings          The program, with the window and the daemon in it.
  mic-settings.service  The systemd user unit that starts the daemon.
  OFL.txt               The licence of the fonts inside the program, Geist and Geist Mono.
  LICENSE.txt           The licence of mic-settings, MIT.
  WEIGHTS-LICENSE.txt   The licence of the trained network. Not for commercial use.
  NOTICE                Who made the parts that are not ours.
  README.txt            This file.

IT NEEDS
- a 64-bit Intel or AMD PC with glibc ${glibc#GLIBC_} or newer
- PipeWire with a session manager such as WirePlumber. The oldest it was tried with is 0.3.48.
- a microphone that can run at 48000 Hz. With any other rate you get the plain microphone.
- the libraries libpipewire-0.3, libxcb, libxkbcommon and libxkbcommon-x11, for the daemon too
- for the window: a desktop, and a graphics driver with Vulkan or OpenGL

INSTALL
In this folder, as yourself and not as root:
  install -Dm755 mic-settings ~/.local/bin/mic-settings
  install -Dm644 mic-settings.service ~/.config/systemd/user/mic-settings.service
The unit starts the program from ~/.local/bin. If you put it elsewhere, change the line ExecStart
in the unit. You may delete this folder afterwards.

START
Now and at every login:
  systemctl --user enable --now mic-settings
Only now:
  systemctl --user start mic-settings

After you copied a newer version over the old one:
  systemctl --user daemon-reload
  systemctl --user restart mic-settings

PICK THE MICROPHONE
Open the window and pick it at the top. The daemon follows at once:
  ~/.local/bin/mic-settings
Until you pick one, the daemon takes the default input. A picked microphone that is unplugged
gives silence until it is back, and never the sound of another one.
Then choose "Mic (clean)" as the microphone in your apps. The window may be closed.

CHECK
  ~/.local/bin/mic-settings status
  journalctl --user -u mic-settings -n 50

REMOVE
  systemctl --user disable --now mic-settings
  rm ~/.local/bin/mic-settings ~/.config/systemd/user/mic-settings.service
  systemctl --user daemon-reload
Your settings and profiles stay in ~/.config/mic-settings. Delete that folder by hand if you do
not want them.
README

mkdir -p dist
tar -czf "dist/$name.tar.gz" -C "$scratch" --owner=0 --group=0 --numeric-owner "$name"
echo "package: $PWD/dist/$name.tar.gz"
