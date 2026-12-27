#!/usr/bin/env bash
# Install, upgrade or uninstall the RigTower probe on Linux (systemd). Run with sudo.
#
#   sudo ./install.sh install --binary ./rigtower-agent --sha256 <hex> --hub http://100.64.0.1:8787 \
#        --machine gpu5090 --key-file ./gpu5090.key [--comfyui http://127.0.0.1:8188] \
#        [--ollama http://127.0.0.1:11434] [--tts 127.0.0.1:8790]
#   sudo ./install.sh upgrade --binary ./rigtower-agent --sha256 <hex>
#   sudo ./install.sh uninstall        (then revoke the key on the hub)
#
# What it does: creates system user "rigtower" (no shell, no home), puts the binary at
# /usr/local/bin/rigtower-agent, config + key in /etc/rigtower (only rigtower can read the key),
# and a hardened systemd service. Listens on 127.0.0.1:8786 only, changes no firewall, touches no other service.
set -euo pipefail

BIN=/usr/local/bin/rigtower-agent
ETC=/etc/rigtower
UNIT=/etc/systemd/system/rigtower-agent.service
USER_NAME=rigtower

die() { echo "error: $*" >&2; exit 1; }
[[ $EUID -eq 0 ]] || die "run with sudo"

cmd=${1:-}; shift || true
binary="" sha="" hub="" machine="" keyfile="" comfy="" ollama="" tts=""
while [[ $# -gt 0 ]]; do
  case $1 in
    --binary) binary=$2; shift 2;;
    --sha256) sha=$2; shift 2;;
    --hub) hub=$2; shift 2;;
    --machine) machine=$2; shift 2;;
    --key-file) keyfile=$2; shift 2;;
    --comfyui) comfy=$2; shift 2;;
    --ollama) ollama=$2; shift 2;;
    --tts) tts=$2; shift 2;;
    *) die "unknown option $1";;
  esac
done

put_binary() {
  [[ -f $binary ]] || die "--binary missing"
  [[ -n $sha ]] || die "--sha256 required"
  echo "$sha  $binary" | sha256sum -c --quiet - || die "sha256 mismatch"
  install -o root -g root -m 0755 "$binary" "$BIN.new"
  "$BIN.new" --version >/dev/null || die "binary does not run on this machine"
  mv -f "$BIN.new" "$BIN"
  ln -sfn "$BIN" /usr/local/bin/rigtower
}

case $cmd in
  install)
    [[ -n $hub && -n $machine && -f $keyfile ]] || die "need --hub, --machine, --key-file"
    [[ $machine =~ ^[a-z0-9-]{1,32}$ ]] || die "bad --machine"
    id -u $USER_NAME >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin $USER_NAME
    put_binary
    install -d -o root -g $USER_NAME -m 0750 $ETC
    install -o $USER_NAME -g $USER_NAME -m 0600 "$keyfile" $ETC/agent.key
    {
      echo "hub_url = \"$hub\""
      echo "machine_id = \"$machine\""
      echo "key_file = \"$ETC/agent.key\""
      echo "interval_s = 5"
      echo "state_dir = \"/var/lib/rigtower\""
      echo "[services]"
      [[ -n $comfy ]] && echo "comfyui_url = \"$comfy\""
      [[ -n $ollama ]] && echo "ollama_url = \"$ollama\""
      [[ -n $tts ]] && echo "tts_addr = \"$tts\""
      true
    } > $ETC/agent.toml
    chown root:$USER_NAME $ETC/agent.toml; chmod 0640 $ETC/agent.toml
    cat > $UNIT <<EOF
[Unit]
Description=RigTower probe
After=network-online.target tailscaled.service
Wants=network-online.target

[Service]
User=$USER_NAME
Group=$USER_NAME
ExecStart=$BIN --config $ETC/agent.toml
Restart=always
RestartSec=10
StateDirectory=rigtower
StateDirectoryMode=0700
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictSUIDSGID=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK
CapabilityBoundingSet=
AmbientCapabilities=
MemoryMax=64M

[Install]
WantedBy=multi-user.target
EOF
    systemctl daemon-reload
    systemctl enable rigtower-agent
    systemctl restart rigtower-agent
    sleep 2; systemctl --no-pager --lines=5 status rigtower-agent || true
    ;;
  upgrade)
    put_binary
    systemctl restart rigtower-agent
    sleep 2; systemctl --no-pager --lines=5 status rigtower-agent || true
    ;;
  uninstall)
    systemctl disable --now rigtower-agent 2>/dev/null || true
    rm -f $UNIT $BIN /usr/local/bin/rigtower
    rm -rf /var/lib/rigtower
    rm -rf $ETC
    systemctl daemon-reload
    id -u $USER_NAME >/dev/null 2>&1 && userdel $USER_NAME || true
    echo "removed. Now revoke this machine's key on the hub: rigtower-hub keys revoke --id <id>"
    ;;
  *) die "usage: install.sh install|upgrade|uninstall ...";;
esac
