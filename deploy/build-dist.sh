#!/usr/bin/env bash
# Build the three probes and package them for a hub, on a Mac that has Rust + cargo-zigbuild.
#   ./deploy/build-dist.sh [out-dir]      (default ~/rigtower-dist)
# Then on the hub Mac: ./deploy/up.sh --dist <that dir>
set -euo pipefail
HERE=$(cd "$(dirname "$0")/.." && pwd)
OUT=${1:-$HOME/rigtower-dist}
cd "$HERE/agent"
T=${CARGO_TARGET_DIR:-target}
cargo build --release --locked -q
cargo zigbuild --release --locked -q --target x86_64-unknown-linux-gnu.2.31
cargo zigbuild --release --locked -q --target aarch64-unknown-linux-gnu.2.31
rm -rf "$OUT"; mkdir -p "$OUT"
cp $T/release/rigtower-agent "$OUT/rigtower-agent-macos-aarch64"
codesign -v "$OUT/rigtower-agent-macos-aarch64" 2>/dev/null || codesign -s - -f "$OUT/rigtower-agent-macos-aarch64"
cp $T/x86_64-unknown-linux-gnu/release/rigtower-agent "$OUT/rigtower-agent-linux-x86_64"
cp $T/aarch64-unknown-linux-gnu/release/rigtower-agent "$OUT/rigtower-agent-linux-aarch64"
cp "$HERE/deploy/linux/install.sh" "$OUT/install-linux.sh"
sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1 > "$OUT/VERSION"
(cd "$OUT" && shasum -a 256 rigtower-agent-* > SHA256SUMS)
echo "built into $OUT:"; ls -l "$OUT"
