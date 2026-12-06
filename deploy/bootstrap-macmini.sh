#!/usr/bin/env bash
# One-time setup on the hub machine (Mac mini). The owner runs this himself:
#
#   sudo ./deploy/bootstrap-macmini.sh --bind <mac mini tailscale ip> --machines <machines.toml> \
#        --agent-bin <path to macOS rigtower-agent> --agent-sha <hex> --python <python3.11+>
#
# It: installs the hub (as hidden user _rigtower), asks you for the web-page password,
# installs the probe on this Mac, and writes one reader key per other machine plus one
# read key for your AIs into ./keys (owned by you, 0600) for the next install steps.
set -euo pipefail
die() { echo "error: $*" >&2; exit 1; }
[[ $EUID -eq 0 ]] || die "run with sudo"
OWNER=${SUDO_USER:?run via sudo from your own account}

bind="" machines="" agent_bin="" agent_sha="" py=""
while [[ $# -gt 0 ]]; do
  case $1 in
    --bind) bind=$2; shift 2;; --machines) machines=$2; shift 2;;
    --agent-bin) agent_bin=$2; shift 2;; --agent-sha) agent_sha=$2; shift 2;;
    --python) py=$2; shift 2;; *) die "unknown option $1";;
  esac
done
[[ -n $bind && -f $machines && -f $agent_bin && -n $agent_sha && -x $py ]] || die "missing options (see header)"

HERE=$(cd "$(dirname "$0")/.." && pwd)
DATA=/usr/local/var/rigtower
HUBPY=/usr/local/rigtower/hub/.venv/bin/python
CFG=$DATA/hub.toml
hub() { sudo -u _rigtower "$HUBPY" -m rigtower_hub "$@"; }

PATH="$(dirname "$py"):$PATH" "$HERE/deploy/macos/install.sh" hub --src "$HERE" --bind "$bind"
install -o _rigtower -m 0600 "$machines" $DATA/machines.toml

if ! grep -q 'admin_password_hash = "scrypt' $CFG; then
  echo "Set the password for the RigTower web page (at least 10 characters):"
  line=$("$HUBPY" -c 'import sys; sys.path.insert(0, "/usr/local/rigtower/hub"); from rigtower_hub.__main__ import main; sys.exit(main(["hash-password"]))')
  sed -i '' "s|^admin_password_hash = .*|$line|" $CFG
fi
launchctl kickstart -k system/dev.rigtower.hub

KEYS="$HERE/keys"; install -d -o "$OWNER" -m 0700 "$KEYS"
ids=$(sed -n 's/^id = "\(.*\)"/\1/p' $DATA/machines.toml)
for id in $ids; do
  [[ -f $KEYS/$id.key ]] && continue
  hub keys add --config $CFG --name "$id" --role reader --machine "$id" --out /tmp/rt-$id.key >/dev/null
  mv /tmp/rt-$id.key "$KEYS/$id.key"; chown "$OWNER" "$KEYS/$id.key"; chmod 600 "$KEYS/$id.key"
done
if [[ ! -f $KEYS/ai-read.key ]]; then
  hub keys add --config $CFG --name ai-read --role read --out /tmp/rt-ai.key >/dev/null
  mv /tmp/rt-ai.key "$KEYS/ai-read.key"; chown "$OWNER" "$KEYS/ai-read.key"; chmod 600 "$KEYS/ai-read.key"
fi

this_id=$(awk -v ip="\"$bind\"" '/^id = /{id=$3} index($0, ip){gsub(/"/,"",id); print id; exit}' $DATA/machines.toml)
[[ -n $this_id ]] || die "no machine in machines.toml has ip $bind"
"$HERE/deploy/macos/install.sh" agent --binary "$agent_bin" --sha256 "$agent_sha" \
  --hub "http://$bind:8787" --machine "$this_id" --key-file "$KEYS/$this_id.key"

sleep 8
curl -s -m 3 -H "Authorization: Bearer $(cat "$KEYS/ai-read.key")" "http://$bind:8787/v1/machines" | head -c 600; echo
echo "Done. Web page: http://$bind:8787  Keys for the other machines are in $KEYS"
