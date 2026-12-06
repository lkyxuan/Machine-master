#!/usr/bin/env bash
# The one command on the hub Mac (Mac mini). Run from your own account:
#
#   ~/rigtower/deploy/up.sh
#
# Builds the probes, then asks for your Mac password once to install/upgrade the hub and this
# Mac's probe, and prints the one line to paste on every other machine. Safe to run again.
set -euo pipefail
HERE=$(cd "$(dirname "$0")/.." && pwd)
cd "$HERE"
git pull -q 2>/dev/null || true

TS=$(command -v tailscale || echo /Applications/Tailscale.app/Contents/MacOS/Tailscale)
BIND=${RIGTOWER_BIND:-$("$TS" ip -4 2>/dev/null | head -1)}
[[ -n $BIND ]] || { echo "找不到这台 Mac 的 Tailscale 地址，Tailscale 开着吗？"; exit 1; }
PY=${RIGTOWER_PYTHON:-$(brew --prefix python@3.13 2>/dev/null)/libexec/bin/python3}
[[ -x $PY ]] || { echo "需要 Python 3.11+：brew install python@3.13"; exit 1; }
MACHINES=${RIGTOWER_MACHINES:-$HOME/rigtower-local/machines.toml}

echo "== 编译探头（三种机器）"
(
  cd agent
  cargo build --release --locked -q
  cargo zigbuild --release --locked -q --target x86_64-unknown-linux-gnu.2.31
  cargo zigbuild --release --locked -q --target aarch64-unknown-linux-gnu.2.31
)
DIST=$(mktemp -d)
trap 'rm -rf "$DIST"' EXIT
cp agent/target/release/rigtower-agent "$DIST/rigtower-agent-macos-aarch64"
codesign -v "$DIST/rigtower-agent-macos-aarch64" 2>/dev/null || codesign -s - -f "$DIST/rigtower-agent-macos-aarch64"
cp agent/target/x86_64-unknown-linux-gnu/release/rigtower-agent "$DIST/rigtower-agent-linux-x86_64"
cp agent/target/aarch64-unknown-linux-gnu/release/rigtower-agent "$DIST/rigtower-agent-linux-aarch64"
cp deploy/linux/install.sh "$DIST/install-linux.sh"
(cd "$DIST" && shasum -a 256 rigtower-agent-* > SHA256SUMS)

echo "== 安装总台和本机探头（输一次这台 Mac 的开机密码）"
sudo "$HERE/deploy/macos/up-root.sh" "$HERE" "$BIND" "$PY" "$DIST" "$MACHINES"
