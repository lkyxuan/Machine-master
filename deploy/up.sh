#!/usr/bin/env bash
# The one command on the hub Mac (Mac mini). Run from your own account:
#
#   ~/rigtower/deploy/up.sh                 (builds the probes here; needs Rust + cargo-zigbuild)
#   ~/rigtower/deploy/up.sh --dist <dir>    (uses probes built elsewhere by deploy/build-dist.sh)
#
# Builds (or takes) the probes, then asks for your Mac password once to install/upgrade the hub and this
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

if [[ ${1:-} == --dist ]]; then
  DIST=$(cd "${2:?--dist needs a folder}" && pwd)
  (cd "$DIST" && shasum -a 256 -c --quiet SHA256SUMS) || { echo "探头文件校验不对，重新编一次"; exit 1; }
  cp deploy/linux/install.sh "$DIST/install-linux.sh"
else
  echo "== 编译探头（三种机器）"
  DIST=$(mktemp -d)
  trap 'rm -rf "$DIST"' EXIT
  ./deploy/build-dist.sh "$DIST" >/dev/null
fi

echo "== 安装总台和本机探头（输一次这台 Mac 的开机密码）"
sudo "$HERE/deploy/macos/up-root.sh" "$HERE" "$BIND" "$PY" "$DIST" "$MACHINES"
