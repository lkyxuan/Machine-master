#!/usr/bin/env bash
# Password-free half of deploy/up.sh --user. Do not run directly. Safe to run again.
set -euo pipefail
HERE=$1 BIND=$2 PY=$3 DIST=$4 MACHINES=$5
D="$HOME/Library/Application Support/RigTower/hub"
APP=$D/app
P=$HOME/Library/LaunchAgents/dev.rigtower.hub.plist
URL="http://$BIND:8787"
mkdir -p "$D/data/dist" "$HOME/Library/LaunchAgents"; chmod 700 "$D"

[[ ! -f /Library/LaunchDaemons/dev.rigtower.hub.plist ]] || { echo "总台已经装成系统服务了，用不带 --user 的 up.sh 升级"; exit 1; }

echo "== 安装总台（装在你自己的账号下）"
rm -rf "$APP.new"; cp -R "$HERE/hub" "$APP.new"; rm -rf "$APP.new/.venv" "$APP.new/tests"
rm -rf "$APP.old"; [[ ! -d $APP ]] || mv "$APP" "$APP.old"
mv "$APP.new" "$APP"
"$PY" -m venv "$APP/.venv"
"$APP/.venv/bin/python" -m pip install -q --disable-pip-version-check -r "$APP/requirements.txt"
[[ -f $D/hub.toml ]] || printf 'bind_host = "%s"\nbind_port = 8787\ndata_dir = "data"\nmachines_file = "machines.toml"\nadmin_password_hash = ""\n' "$BIND" > "$D/hub.toml"
[[ ! -f $MACHINES ]] || cp "$MACHINES" "$D/machines.toml"
[[ -f $D/machines.toml ]] || : > "$D/machines.toml"
cp "$DIST"/* "$D/data/dist/"
chmod 600 "$D/hub.toml" "$D/machines.toml"

cat > "$P" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>dev.rigtower.hub</string>
  <key>ProgramArguments</key><array><string>$APP/.venv/bin/python</string><string>-m</string><string>rigtower_hub</string><string>serve</string><string>--config</string><string>$D/hub.toml</string></array>
  <key>WorkingDirectory</key><string>$APP</string>
  <key>RunAtLoad</key><true/><key>KeepAlive</key><true/><key>ThrottleInterval</key><integer>10</integer>
  <key>StandardErrorPath</key><string>$D/hub.log</string><key>StandardOutPath</key><string>$D/hub.log</string>
</dict></plist>
EOF
launchctl bootout "gui/$(id -u)/dev.rigtower.hub" 2>/dev/null || true
for _ in 1 2 3 4 5; do launchctl bootstrap "gui/$(id -u)" "$P" 2>/dev/null && break; sleep 1; done
for _ in $(seq 1 30); do curl -fs -m 1 "$URL/healthz" >/dev/null 2>&1 && break; sleep 1; done
curl -fs -m 2 "$URL/healthz" >/dev/null || { echo "总台没起来，看日志：$D/hub.log"; exit 1; }

hub() { (cd "$APP" && .venv/bin/python -m rigtower_hub "$@"); }
echo "== 安装本机探头"
curl -fsSL "$URL/install.sh" | sh -s -- "$(hub invite --config "$D/hub.toml" --uses 1 --hours 1 --code-only)"

echo
echo "RigTower 装好了：$URL"
grep -q 'admin_password_hash = "scrypt' "$D/hub.toml" || echo "网页还没设密码，运行：$HERE/deploy/macos/set-password.sh"
echo "在其他机器的终端里粘贴这一行："
echo "  $(hub invite --config "$D/hub.toml" --uses 20 --hours 24 2>/dev/null)"
