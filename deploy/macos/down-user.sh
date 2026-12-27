#!/usr/bin/env bash
# Stop a hub and probe installed with up.sh --user. Their data stays where it is.
set -euo pipefail
for l in dev.rigtower.agent dev.rigtower.hub; do
  launchctl bootout "gui/$(id -u)/$l" 2>/dev/null || true
  rm -f "$HOME/Library/LaunchAgents/$l.plist"
done
echo "停掉了。数据还在：$HOME/Library/Application Support/RigTower"
