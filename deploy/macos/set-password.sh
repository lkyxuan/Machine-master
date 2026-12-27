#!/usr/bin/env bash
# Set the web page password of a hub installed with up.sh --user. Run it yourself.
set -euo pipefail
D="$HOME/Library/Application Support/RigTower/hub"
line=$(cd "$D/app" && .venv/bin/python -m rigtower_hub hash-password)
grep -v '^admin_password_hash' "$D/hub.toml" > "$D/hub.toml.new"
printf '%s\n' "$line" >> "$D/hub.toml.new"
chmod 600 "$D/hub.toml.new"; mv "$D/hub.toml.new" "$D/hub.toml"
launchctl kickstart -k "gui/$(id -u)/dev.rigtower.hub"
echo "密码设好了，打开：http://$(sed -n 's/^bind_host = "\(.*\)"/\1/p' "$D/hub.toml"):8787"
