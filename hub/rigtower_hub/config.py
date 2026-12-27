"""Hub settings (hub.toml) and machine cards (machines.toml)."""

from __future__ import annotations

import re
import secrets
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

ID_RE = re.compile(r"^[a-z0-9-]{1,32}$")


@dataclass
class Machine:
    id: str
    name: str
    ips: list[str]
    location: str = ""
    always_on: bool = True
    dispatch: str = "readonly"  # "ok" = AI may send work, "readonly" = look only
    good_at: list[str] = field(default_factory=list)
    hardware: dict = field(default_factory=dict)


@dataclass
class Settings:
    bind_host: str
    bind_port: int
    data_dir: Path
    machines_file: Path
    admin_password_hash: str  # "scrypt$<salt hex>$<hash hex>", empty = web page disabled
    stale_after_s: int = 30
    max_body_bytes: int = 64 * 1024  # model lists make reports longer
    min_push_interval_s: float = 0.8
    raw_keep_s: int = 3600
    # Where /v1/join and /install.sh are allowed from: the Tailscale ranges.
    join_nets: tuple[str, ...] = ("100.64.0.0/10", "fd7a:115c:a1e0::/48")
    join_allow_hosts: tuple[str, ...] = ()  # extra literal hosts (tests)

    @property
    def dist_dir(self) -> Path:
        return self.data_dir / "dist"

    def dist_version(self) -> str:
        """Version of the probes this hub hands out ("" = unknown)."""
        try:
            return (self.dist_dir / "VERSION").read_text().strip()[:32]
        except OSError:
            return ""

    @property
    def hub_url(self) -> str:
        return f"http://{self.bind_host}:{self.bind_port}"

    @property
    def ledger_db(self) -> Path:
        return self.data_dir / "ledger.db"

    @property
    def metrics_db(self) -> Path:
        return self.data_dir / "metrics.db"

    def session_secret(self) -> bytes:
        p = self.data_dir / "session.secret"
        if not p.exists():
            p.write_bytes(secrets.token_bytes(32))
            p.chmod(0o600)
        return p.read_bytes()


def load_settings(path: Path) -> Settings:
    raw = tomllib.loads(path.read_text())
    base = path.parent
    s = Settings(
        bind_host=raw["bind_host"],
        bind_port=int(raw.get("bind_port", 8787)),
        data_dir=(base / raw.get("data_dir", "data")).resolve(),
        machines_file=(base / raw.get("machines_file", "machines.toml")).resolve(),
        admin_password_hash=raw.get("admin_password_hash", ""),
        stale_after_s=int(raw.get("stale_after_s", 30)),
        join_allow_hosts=tuple(raw.get("join_allow_hosts", ())),
    )
    s.data_dir.mkdir(parents=True, exist_ok=True)
    return s


def load_machines(path: Path) -> dict[str, Machine]:
    raw = tomllib.loads(path.read_text())
    out: dict[str, Machine] = {}
    for m in raw.get("machine", []):
        mid = m["id"]
        if not ID_RE.match(mid):
            raise ValueError(f"bad machine id {mid!r}: use 1-32 chars of a-z 0-9 -")
        if mid in out:
            raise ValueError(f"duplicate machine id {mid!r}")
        ips = m.get("ips") or [m["ip"]]
        out[mid] = Machine(
            id=mid,
            name=m.get("name", mid),
            ips=list(ips),
            location=m.get("location", ""),
            always_on=bool(m.get("always_on", True)),
            dispatch=m.get("dispatch", "readonly"),
            good_at=list(m.get("good_at", [])),
            hardware=dict(m.get("hardware", {})),
        )
    return out
