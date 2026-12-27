"""Report schema v1 from the probe. Unknown fields are ignored; sizes are capped."""

from __future__ import annotations

from typing import Optional

from pydantic import BaseModel, ConfigDict, Field

SUPPORTED_SCHEMAS = {1}  # current and previous; add N when bumping


class _M(BaseModel):
    model_config = ConfigDict(extra="ignore")


U64 = Field(ge=0, le=2**63)


class Cpu(_M):
    usage_pct: float = Field(ge=0, le=100.5)
    cores: int = Field(ge=0, le=4096)
    load1: float = Field(ge=0, le=1e6)


class Mem(_M):
    total_b: int = U64
    available_b: int = U64
    swap_total_b: int = U64
    swap_used_b: int = U64


class Disk(_M):
    mount: str = Field(max_length=64)
    total_b: int = U64
    available_b: int = U64


class Net(_M):
    rx_bps: int = U64
    tx_bps: int = U64


class Temp(_M):
    label: str = Field(max_length=64)
    c: float = Field(ge=-100, le=250)


class GpuProc(_M):
    name: str = Field(max_length=64)
    mem_b: Optional[int] = Field(default=None, ge=0, le=2**63)


class Gpu(_M):
    index: int = Field(ge=0, le=64)
    name: str = Field(max_length=64)
    util_pct: Optional[int] = Field(default=None, ge=0, le=100)
    mem_total_b: Optional[int] = Field(default=None, ge=0, le=2**63)
    mem_used_b: Optional[int] = Field(default=None, ge=0, le=2**63)
    temp_c: Optional[int] = Field(default=None, ge=0, le=250)
    power_w: Optional[float] = Field(default=None, ge=0, le=5000)
    procs: list[GpuProc] = Field(default_factory=list, max_length=32)


class ComfyUi(_M):
    ok: bool
    running: int = Field(ge=0, le=100000)
    pending: int = Field(ge=0, le=100000)


class OllamaModel(_M):
    name: str = Field(max_length=64)
    vram_b: int = U64


class Ollama(_M):
    ok: bool
    models: list[OllamaModel] = Field(default_factory=list, max_length=16)


class Up(_M):
    ok: bool


class Services(_M):
    comfyui: Optional[ComfyUi] = None
    ollama: Optional[Ollama] = None
    tts: Optional[Up] = None


class ModelEntry(_M):
    name: str = Field(max_length=64)
    vram_b: Optional[int] = Field(default=None, ge=0, le=2**63)
    vram_from: str = Field(default="", max_length=16)
    loaded: bool = False


class ServiceEntry(_M):
    """One AI service, found by the probe or registered on the machine."""

    name: str = Field(max_length=32)
    source: str = Field(default="", max_length=16)
    caps: list[str] = Field(default_factory=list, max_length=16)
    port: Optional[int] = Field(default=None, ge=1, le=65535)
    ok: Optional[bool] = None
    on_tailnet: bool = False
    running: Optional[int] = Field(default=None, ge=0, le=100000)
    pending: Optional[int] = Field(default=None, ge=0, le=100000)
    vram_b: Optional[int] = Field(default=None, ge=0, le=2**63)
    models: list[ModelEntry] = Field(default_factory=list, max_length=128)
    note: str = Field(default="", max_length=200)


class Report(_M):
    schema_: int = Field(alias="schema")
    agent_version: str = Field(max_length=32)
    machine_id: str = Field(pattern=r"^[a-z0-9-]{1,32}$")
    os: str = Field(max_length=16)
    arch: str = Field(max_length=16)
    hostname: str = Field(max_length=64)
    uptime_s: int = U64
    cpu: Cpu
    mem: Mem
    disks: list[Disk] = Field(default_factory=list, max_length=16)
    net: Net
    temps: list[Temp] = Field(default_factory=list, max_length=16)
    gpus: list[Gpu] = Field(default_factory=list, max_length=16)
    services: Services = Field(default_factory=Services)
    registry: list[ServiceEntry] = Field(default_factory=list, max_length=32)
