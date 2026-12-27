# RigTower

One place that knows every machine I own: which AI services each one runs, how busy it is, and
which one suits a job. Any AI (or script, or person) can ask any machine about all of them.

- `agent/` — the probe (Rust), one small binary per device. Reads local status and services
  every 5 s, pushes them to the hub, and keeps the hub's view of all machines. Answers on
  127.0.0.1:8786 only; while the hub is down it answers with the last view and says how old it is.
- `hub/` — the hub (Python/FastAPI/SQLite) on the Mac mini, Tailscale address only.
  Receives reports, shows a live page (owner login), serves `/v1/machines` to AIs (read key).
- `deploy/` — install / upgrade / uninstall scripts.

Neither can start, stop or submit work. A queue for the 5090 is the next version; today it shows
how busy ComfyUI is and how many jobs wait.

## Ask

```sh
rigtower status                              # every machine
rigtower services --cap image                # who can make images, with which models
rigtower which --cap video --model wan2.2    # best machine now, with reasons
rigtower which --vram-gb 60                  # where would a new model fit
```

For AIs, the same three questions as a read-only MCP server (`machines`, `services`,
`which_machine`):

```sh
claude mcp add --scope user rigtower -- rigtower mcp
```

## Register a service

ComfyUI (127.0.0.1:8188) and Ollama (127.0.0.1:11434) are found by themselves, with their models.
Anything else is registered on the machine it runs on, by you or by the service's own start script:

```sh
rigtower register --name kiki-voice --cap tts --port 8790 --vram-gb 5 --note "Kiki's voice"
rigtower register --name comfyui --model Illustrious-XL-v2.0=9    # correct a memory need
rigtower unregister --name kiki-voice
```

Memory needs are `measured` (loaded now), `declared` (registered) or `estimated` (file size x 1.2).
Registering again with the same name replaces it. The probe only checks that the port answers.

## Install

On the hub Mac (needs Rust + cargo-zigbuild + `brew install python@3.13`):

```sh
git clone https://github.com/lkyxuan/Machine-master ~/rigtower && ~/rigtower/deploy/up.sh
```

Without a password, under your own account (weaker: programs running as you can read the hub's
files): `up.sh --user`, then `deploy/macos/set-password.sh` for the web page and
`deploy/macos/down-user.sh` to stop it.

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

To upgrade, run the same commands again. The page and the API show which probes are older than the
one the hub hands out (`update_available`); probes do not update themselves.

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

Reader keys are bound to one machine and only accepted from that machine's Tailscale address. They
push that machine's report and read the fleet view (`/v1/fleet`). Anything running on a machine can
ask its local probe without a key.

## Report format

`schema` 1 (see `agent/src/report.rs`, `hub/rigtower_hub/models.py`). The hub accepts the current
and previous schema and ignores unknown fields.
