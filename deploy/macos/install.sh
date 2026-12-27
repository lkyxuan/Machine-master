#!/usr/bin/env bash
# Install/upgrade/uninstall RigTower on macOS. Run with sudo.
#
#   sudo ./install.sh hub   --src <repo dir> --bind 100.64.0.1 [--python /path/to/python3.11+]
#   sudo ./install.sh agent --binary ./rigtower-agent --sha256 <hex> --hub http://100.64.0.1:8787 \
#        --machine macmini --key-file ./macmini.key
#   sudo ./install.sh upgrade-agent --binary ./rigtower-agent --sha256 <hex>
#   sudo ./install.sh uninstall
#
# Everything runs as the hidden role account _rigtower (created here). Its files are readable
# only by it, so AIs running under your own account cannot read the ledger, keys or password hash.
# Also turns off system sleep so the hub stays up. Opens no port except the hub on the
# Tailscale address; changes no firewall.
set -euo pipefail

ACCT=_rigtower
ROOT=/usr/local/rigtower          # code (root-owned, read-only to _rigtower)
DATA=/usr/local/var/rigtower      # hub data + configs (_rigtower only)
BIN=$ROOT/bin/rigtower-agent
LD=/Library/LaunchDaemons

die() { echo "error: $*" >&2; exit 1; }
[[ $EUID -eq 0 ]] || die "run with sudo"

cmd=${1:-}; shift || true
src="" bind="" py="python3" binary="" sha="" hub="" machine="" keyfile=""
while [[ $# -gt 0 ]]; do
  case $1 in
    --src) src=$2; shift 2;; --bind) bind=$2; shift 2;; --python) py=$2; shift 2;;
    --binary) binary=$2; shift 2;; --sha256) sha=$2; shift 2;;
    --hub) hub=$2; shift 2;; --machine) machine=$2; shift 2;; --key-file) keyfile=$2; shift 2;;
    *) die "unknown option $1";;
  esac
done

ensure_account() {
  if ! id -u $ACCT >/dev/null 2>&1; then
    # macOS role accounts need a name starting with _ and a UID in 450-499; pick the first free one.
    local uid="" u
    for u in $(seq 450 499); do
      dscl . -list /Users UniqueID | awk -v u="$u" '$2 == u { f = 1 } END { exit !f }' || { uid=$u; break; }
    done
    [[ -n $uid ]] || die "no free role-account UID in 450-499"
    # sysadminctl can exit 0 even when it fails, so check the account afterwards.
    sysadminctl -addUser $ACCT -fullName "RigTower service" -UID "$uid" -GID 20 \
      -shell /usr/bin/false -home /var/empty -roleAccount || true
    id -u $ACCT >/dev/null 2>&1 || die "could not create $ACCT (sysadminctl -addUser failed)"
  fi
  install -d -o root -g wheel -m 0755 $ROOT $ROOT/bin
  install -d -o $ACCT -g staff -m 0700 $DATA
}

plist() { # label program-args...
  local label=$1; shift
  local args=""
  for a in "$@"; do args+="    <string>$a</string>"$'\n'; done
  cat > $LD/$label.plist <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>$label</string>
  <key>UserName</key><string>$ACCT</string>
  <key>ProgramArguments</key><array>
$args  </array>
  <key>WorkingDirectory</key><string>$ROOT/hub</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>10</integer>
  <key>StandardErrorPath</key><string>$DATA/$label.log</string>
  <key>StandardOutPath</key><string>$DATA/$label.log</string>
</dict></plist>
EOF
  chown root:wheel $LD/$label.plist; chmod 0644 $LD/$label.plist
  launchctl bootout system/$label 2>/dev/null || true
  launchctl bootstrap system $LD/$label.plist
}

put_binary() {
  [[ -f $binary && -n $sha ]] || die "need --binary and --sha256"
  echo "$sha  $binary" | shasum -a 256 -c --quiet - || die "sha256 mismatch"
  install -o root -g wheel -m 0755 "$binary" "$BIN.new"
  codesign -v "$BIN.new" 2>/dev/null || codesign -s - -f "$BIN.new"
  "$BIN.new" --version >/dev/null || die "binary does not run"
  mv -f "$BIN.new" "$BIN"
  install -d -m 0755 /usr/local/bin
  ln -sfn "$BIN" /usr/local/bin/rigtower
}

case $cmd in
  hub)
    [[ -d $src/hub/rigtower_hub && -n $bind ]] || die "need --src <repo> and --bind <tailscale ip>"
    command -v "$py" >/dev/null || die "$py not found"
    "$py" -c 'import sys; sys.exit(sys.version_info < (3, 11))' || die "need python 3.11+ (pass --python)"
    ensure_account
    pmset -a sleep 0 disksleep 0
    rm -rf $ROOT/hub.new; cp -R "$src/hub" $ROOT/hub.new; rm -rf $ROOT/hub.new/.venv $ROOT/hub.new/tests
    "$py" -m venv $ROOT/hub.new/.venv
    $ROOT/hub.new/.venv/bin/pip install -q --upgrade pip
    $ROOT/hub.new/.venv/bin/pip install -q -r $ROOT/hub.new/requirements.txt
    rm -rf $ROOT/hub; mv $ROOT/hub.new $ROOT/hub; chown -R root:wheel $ROOT/hub
    if [[ ! -f $DATA/hub.toml ]]; then
      printf 'bind_host = "%s"\nbind_port = 8787\ndata_dir = "data"\nmachines_file = "machines.toml"\nadmin_password_hash = ""\n' "$bind" > $DATA/hub.toml
    fi
    chown -R $ACCT $DATA; chmod -R go-rwx $DATA
    plist dev.rigtower.hub $ROOT/hub/.venv/bin/python -m rigtower_hub serve --config $DATA/hub.toml
    echo "hub installed. Config: $DATA/hub.toml  Machines: $DATA/machines.toml"
    ;;
  agent)
    [[ -n $hub && -n $machine && -f $keyfile ]] || die "need --hub, --machine, --key-file"
    ensure_account
    put_binary
    install -o $ACCT -m 0600 "$keyfile" $DATA/agent.key
    printf 'hub_url = "%s"\nmachine_id = "%s"\nkey_file = "%s/agent.key"\ninterval_s = 5\nstate_dir = "%s/state"\n' "$hub" "$machine" "$DATA" "$DATA" > $DATA/agent.toml
    install -d -o $ACCT -g staff -m 0700 $DATA/state
    chown $ACCT $DATA/agent.toml; chmod 0600 $DATA/agent.toml
    plist dev.rigtower.agent $BIN --config $DATA/agent.toml
    echo "agent installed."
    ;;
  upgrade-agent)
    put_binary
    launchctl kickstart -k system/dev.rigtower.agent
    ;;
  uninstall)
    for l in dev.rigtower.agent dev.rigtower.hub; do launchctl bootout system/$l 2>/dev/null || true; rm -f $LD/$l.plist; done
    rm -rf $ROOT; rm -f /usr/local/bin/rigtower
    echo "removed programs. Data kept in $DATA (delete it yourself if you want). Revoke keys on the hub."
    ;;
  *) die "usage: install.sh hub|agent|upgrade-agent|uninstall ...";;
esac
