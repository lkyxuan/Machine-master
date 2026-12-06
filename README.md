# RigTower

Status and (soon) a unified GPU queue for every machine I own, for all my AIs.

- `agent/` — the probe (Rust). One small binary per device. Reads local status every 5 s and
  pushes it to the hub. Read-only, push-only, never listens on a port, never runs anything,
  reports program names only, keeps nothing on disk, drops samples while the hub is down.
- `hub/` — the hub (Python/FastAPI/SQLite) on the Mac mini, Tailscale address only.
  Receives reports, shows a live page (owner login), serves `/v1/machines` to AIs (read key).
- `deploy/` — install / upgrade / uninstall scripts (run with sudo by the owner).

## Install

On the hub Mac (needs Rust + cargo-zigbuild + `brew install python@3.13`):

```sh
git clone https://github.com/lkyxuan/rigtower ~/rigtower && ~/rigtower/deploy/up.sh
```

It builds the probes, asks for the Mac password once, installs the hub and this Mac's probe,
and prints one line for every other machine:

```sh
curl -fsSL http://<hub tailscale ip>:8787/install.sh | sh -s -- rt-XXXX-XXXX-XXXX
```

Linux asks for its sudo password once (system service); macOS installs under your account with
no password. New invite codes: the "加机器" button on the web page. The hub serves the installer
and binaries over Tailscale only; codes are single-purpose (24 h, 20 machines) and a machine that
joins gets its own reader key, bound to its Tailscale address. Optional
`~/rigtower-local/machines.toml` (never committed) names known machines; see
`hub/machines.example.toml`.

The probe finds ComfyUI (127.0.0.1:8188) and Ollama (127.0.0.1:11434) by itself.

## Build the probe (on the Mac mini, owner account)

```sh
cd agent
cargo build --release --locked                        # macOS arm64
cargo zigbuild --release --locked --target x86_64-unknown-linux-gnu.2.31     # gpu5090
cargo zigbuild --release --locked --target aarch64-unknown-linux-gnu.2.31    # Spark
shasum -a 256 target/*/release/rigtower-agent target/release/rigtower-agent
```

Linux builds are glibc-dynamic so NVML (`libnvidia-ml.so`) can be loaded at run time; no driver
means no GPU section, not an error. On DGX Spark the driver reports no framebuffer memory, so
`mem_total_b` is null and free memory comes from system memory.

## Keys

```sh
python -m rigtower_hub keys add --config hub.toml --name gpu5090 --role reader --machine gpu5090 --out gpu5090.key
python -m rigtower_hub keys add --config hub.toml --name claude-code --role read
python -m rigtower_hub keys revoke --config hub.toml --id 3
python -m rigtower_hub hash-password     # paste the line into hub.toml to enable the web page
```

Reader keys are bound to one machine and only accepted from that machine's Tailscale address.

## Report format

`schema` 1 (see `agent/src/report.rs`, `hub/rigtower_hub/models.py`). The hub accepts the current
and previous schema and ignores unknown fields.
