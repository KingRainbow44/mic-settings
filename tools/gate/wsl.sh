#!/usr/bin/env bash
set -euo pipefail

mirror="$HOME/mic-settings-gate"
headers="$HOME/mic-settings-pipewire"

rsync -rlt --delete \
    --exclude=/.git/ \
    --exclude=/dist/ \
    --exclude=/recordings/ \
    --exclude=/target/ \
    --exclude=/tools/onnxruntime/ \
    --exclude=/train/.venv/ \
    --exclude=/train/data/ \
    --exclude=/train/runs/ \
    ./ "$mirror/"
cd "$mirror"
# 'rsync' keeps old times, and cargo would run the gate another worktree left here.
touch tools/gate/src/main.rs

if ! command -v cargo-deny >/dev/null; then
    cargo install cargo-deny@0.22.3 --locked -j 4
fi

# 'libspa' 0.10.1 doesn't build against Jammy's 0.3.48 headers, so we use Noble's.
if [ ! -d "$headers" ]; then
    unpacked="$(mktemp -d)"
    cd "$unpacked"
    pool=http://archive.ubuntu.com/ubuntu/pool/main/p/pipewire
    curl -fsSL --remote-name-all \
        "$pool/libpipewire-0.3-dev_1.0.5-1_amd64.deb" \
        "$pool/libspa-0.2-dev_1.0.5-1_amd64.deb"
    sha256sum --check --strict - <<'SUMS'
c0b34ed6a34391a94c0711966dbea9b6b5a98758d88813824c05d6662e0b60c9  libpipewire-0.3-dev_1.0.5-1_amd64.deb
6c99d162e23e13cacf8bc3edc312c60545281078398e52e34dc5ebb4209649dc  libspa-0.2-dev_1.0.5-1_amd64.deb
SUMS
    for package in *.deb; do
        dpkg-deb -x "$package" root
    done
    sed -i "s|^prefix=.*|prefix=$headers/usr|" root/usr/lib/x86_64-linux-gnu/pkgconfig/*.pc
    mv root "$headers"
    cd "$mirror"
    rm -r "$unpacked"
fi

export PKG_CONFIG_PATH="$headers/usr/lib/x86_64-linux-gnu/pkgconfig"
export CARGO_TARGET_DIR="$HOME/mic-settings-target"
exec cargo run --locked -p mic-settings-gate
