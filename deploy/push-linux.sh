#!/usr/bin/env bash
# From the hub machine, copy the probe to a Linux box and install it there.
# The owner runs this himself; the remote sudo password is typed by him on the remote prompt.
#
#   ./deploy/push-linux.sh <ssh-host> <machine-id> <hub-url> <binary> [--comfyui URL] [--ollama URL] [--tts ADDR]
#
# Example:
#   ./deploy/push-linux.sh gpu5090 gpu5090 http://100.64.0.1:8787 agent/target/x86_64-unknown-linux-gnu/release/rigtower-agent --comfyui http://127.0.0.1:8188
set -euo pipefail
[[ $# -ge 4 ]] || { sed -n '2,9p' "$0"; exit 2; }
host=$1 id=$2 hub=$3 bin=$4; shift 4
HERE=$(cd "$(dirname "$0")/.." && pwd)
key="$HERE/keys/$id.key"
[[ -f $key ]] || { echo "no key $key (run bootstrap-macmini.sh first)"; exit 1; }
sha=$(shasum -a 256 "$bin" | cut -d' ' -f1)
dir=/tmp/rigtower-install-$$
ssh "$host" "mkdir -m 700 $dir"
scp -q "$bin" "$HERE/deploy/linux/install.sh" "$key" "$host:$dir/"
ssh -t "$host" "sudo bash $dir/install.sh install --binary $dir/rigtower-agent --sha256 $sha --hub $hub --machine $id --key-file $dir/$(basename "$key") $*; rm -rf $dir"
