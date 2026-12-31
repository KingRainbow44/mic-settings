#!/usr/bin/env bash
# usage: bash tools/check-package.sh <tarball>
set -euo pipefail

package="$(realpath "$1")"
name="$(basename "$package" .tar.gz)"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
mkdir "$scratch/package" "$scratch/home"
tar -xzf "$package" -C "$scratch/package"
cd "$scratch/package/$name"

named="$(sed -n "/^Files in this folder:/,/^\$/s|^  \([^ ]*\) .*|./$name/\1|p" README.txt | sort)"
found="$(cd "$scratch/package" && find . ! -type d | sort)"
if [ "$named" != "$found" ]; then
    echo "check: the README names other files than the package has" >&2
    diff <(echo "$named") <(echo "$found") >&2 || true
    exit 1
fi
echo "check: $(wc -l <<< "$found") files, the same as in the README"

# Only a home of our own changes: these are the README's commands that copy the files.
grep '^  install ' README.txt | HOME="$scratch/home" bash -ex
unit="$scratch/home/.config/systemd/user/mic-settings.service"
started="$(sed -n 's|^ExecStart=%h/\([^ ]*\) daemon$|\1|p' "$unit")"
program="$scratch/home/$started"
[ -n "$started" ] && [ -x "$program" ] || {
    echo "check: the unit starts another program than the README installs" >&2
    exit 1
}
echo "check: the unit starts ~/$started, where the README puts the program"

echo "check: mic-settings --help, then bench"
"$program" --help
"$program" bench --frames 100

echo "check: passed"
