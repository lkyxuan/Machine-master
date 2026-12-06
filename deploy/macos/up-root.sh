#!/usr/bin/env bash
# Root half of deploy/up.sh. Do not run directly.
set -euo pipefail
[[ $EUID -eq 0 ]] || { echo "run via deploy/up.sh"; exit 1; }
HERE=$1 BIND=$2 PY=$3 DIST=$4 MACHINES=$5
DATA=/usr/local/var/rigtower
HUBDIR=/usr/local/rigtower/hub
CFG=$DATA/hub.toml
URL="http://$BIND:8787"
hub() { (cd $HUBDIR && sudo -u _rigtower $HUBDIR/.venv/bin/python -m rigtower_hub "$@"); }

"$HERE/deploy/macos/install.sh" hub --src "$HERE" --bind "$BIND" --python "$PY"

[[ -f $MACHINES ]] && install -o _rigtower -m 0600 "$MACHINES" $DATA/machines.toml
[[ -f $DATA/machines.toml ]] || : > $DATA/machines.toml && chown _rigtower $DATA/machines.toml

if ! grep -q 'admin_password_hash = "scrypt' $CFG; then
  echo "设一个 RigTower 网页的登录密码（至少 10 位）:"
  line=$(cd $HUBDIR && $HUBDIR/.venv/bin/python -m rigtower_hub hash-password)
  sed -i '' "s|^admin_password_hash = .*|$line|" $CFG
fi

install -d -o _rigtower -m 0700 $DATA/data/dist
install -o _rigtower -m 0644 "$DIST"/* $DATA/data/dist/
launchctl kickstart -k system/dev.rigtower.hub
for _ in $(seq 1 30); do curl -fs -m 1 "$URL/healthz" >/dev/null 2>&1 && break; sleep 1; done
curl -fs -m 2 "$URL/healthz" >/dev/null || { echo "总台没起来，看日志：sudo tail $DATA/dev.rigtower.hub.log"; exit 1; }

# This Mac's own probe: join with a one-use code, run as _rigtower (LaunchDaemon).
code=$(hub invite --config $CFG --uses 1 --hours 1 --code-only)
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
host=$(hostname -s | tr -cd 'A-Za-z0-9.-')
curl -fsS -X POST "$URL/v1/join?format=text" -H 'content-type: application/json' \
  --data "{\"code\":\"$code\",\"hostname\":\"$host\",\"os\":\"Darwin\",\"arch\":\"arm64\"}" -o "$tmp/join"
id=$(sed -n 1p "$tmp/join"); sed -n 2p "$tmp/join" > "$tmp/key"
bin=$DATA/data/dist/rigtower-agent-macos-aarch64
"$HERE/deploy/macos/install.sh" agent --binary "$bin" --sha256 "$(shasum -a 256 "$bin" | cut -d' ' -f1)" \
  --hub "$URL" --machine "$id" --key-file "$tmp/key"

line=$(hub invite --config $CFG --uses 20 --hours 24)
cat <<EOF

========================================================
 RigTower 装好了。网页：$URL
 在每台其他机器的终端里粘贴这一行（24 小时内有效，可装 20 台）：

   $line

 以后要新的邀请码：登录网页点「加机器」。
========================================================
EOF
