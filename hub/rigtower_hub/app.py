"""RigTower hub HTTP app.

Endpoints:
  POST /v1/readings          probe push (reader key bound to one machine, source IP checked)
  GET  /v1/machines          list machines with live status (read key)
  GET  /v1/machines/{id}     one machine in detail (read key)
  GET  /v1/fleet             everything about every machine, for the probes to keep a copy
                             (read key, or a reader key from its own machine)
  GET  /healthz              "ok", no key
  GET  /                     owner web page (login required)
  POST /login, POST /logout  owner session
  GET  /api/live             same data as /v1/machines, for the logged-in page
  POST /api/invite           owner makes an invite code (logged in)
  POST /v1/join              a new machine trades an invite code for its own reader key
  GET  /install.sh, /dl/*    the one-line installer and probe binaries (Tailscale only)

Nothing here can change a machine. The hub never connects to any machine.
"""

from __future__ import annotations

import ipaddress
import json
import re
import threading
import time
from collections import defaultdict, deque
from pathlib import Path
from typing import Callable

from fastapi import FastAPI, Form, HTTPException, Request, Response
from fastapi.responses import FileResponse, HTMLResponse, JSONResponse, PlainTextResponse, RedirectResponse
from pydantic import ValidationError

from . import security
from .config import Machine, Settings, load_machines
from .models import SUPPORTED_SCHEMAS, Report
from .store import Ledger, Metrics

SESSION_COOKIE = "rigtower_session"
PAGE = (Path(__file__).parent / "page.html").read_text()
LOGIN_PAGE = (Path(__file__).parent / "login.html").read_text()
INSTALL_SH = (Path(__file__).parent / "install.sh.tmpl").read_text()
DIST_FILES = {"rigtower-agent-linux-x86_64", "rigtower-agent-linux-aarch64", "rigtower-agent-macos-aarch64",
              "SHA256SUMS", "VERSION", "install-linux.sh"}
HOST_RE = re.compile(r"[^a-z0-9-]")


class State:
    def __init__(self, settings: Settings, clock: Callable[[], float]):
        self.settings = settings
        self.clock = clock
        self.machines: dict[str, Machine] = load_machines(settings.machines_file) if settings.machines_file.exists() else {}
        self.ledger = Ledger(settings.ledger_db)
        for mid, name, ips, os_, arch in self.ledger.joined_machines():
            if mid not in self.machines:
                self.machines[mid] = Machine(id=mid, name=name, ips=json.loads(ips), always_on=False)
        self.join_fails: dict[str, deque] = defaultdict(deque)
        self.metrics = Metrics(settings.metrics_db, settings.raw_keep_s)
        self.secret = settings.session_secret()
        self.live: dict[str, dict] = {}  # machine_id -> {"at": hub receipt time, "r": cleaned report}
        self.live.update(self.metrics.latest())
        self.last_push: dict[int, float] = {}
        self.login_fails: deque[float] = deque()
        self.lock = threading.Lock()
        self.reject_counts: dict[str, int] = defaultdict(int)


def _clean(r: Report) -> dict:
    d = r.model_dump(by_alias=True)
    for g in d["gpus"]:
        g["name"] = security.clean_text(g["name"])
        for p in g["procs"]:
            p["name"] = security.clean_name(p["name"])
    for disk in d["disks"]:
        disk["mount"] = security.clean_text(disk["mount"])
    for t in d["temps"]:
        t["label"] = security.clean_text(t["label"], 32)
    oll = d["services"].get("ollama")
    if oll:
        for m in oll["models"]:
            m["name"] = security.clean_model(m["name"])
    for s in d["registry"]:
        s["name"] = security.clean_name(s["name"])
        s["caps"] = [security.clean_name(c) for c in s["caps"]]
        s["source"] = security.clean_name(s["source"])
        s["note"] = security.clean_text(s["note"], 200)
        for m in s["models"]:
            m["name"] = security.clean_model(m["name"])
            m["vram_from"] = security.clean_name(m["vram_from"]) if m["vram_from"] else ""
    d["hostname"] = security.clean_text(d["hostname"])
    d["agent_version"] = security.clean_text(d["agent_version"], 32)
    return d


def machine_view(st: State, m: Machine, now: float, detail: bool = False) -> dict:
    entry = st.live.get(m.id)
    view = {
        "id": m.id,
        "name": m.name,
        "address": m.ips[0] if m.ips else None,
        "location": m.location,
        "dispatch": m.dispatch,
        "good_at": m.good_at,
        "always_on": m.always_on,
        "hardware": m.hardware,
    }
    if not entry:
        view.update(status="never", last_seen_s=None)
        return view
    age = now - entry["at"]
    r = entry["r"]
    view.update(
        status="online" if age <= st.settings.stale_after_s else "unknown",
        last_seen_s=round(age, 1),
        agent_version=r["agent_version"],
        os=r["os"],
        arch=r["arch"],
        uptime_s=r["uptime_s"],
        cpu_pct=round(r["cpu"]["usage_pct"], 1),
        cores=r["cpu"]["cores"],
        mem_total_b=r["mem"]["total_b"],
        mem_available_b=r["mem"]["available_b"],
        disks=r["disks"],
        gpus=r["gpus"],
        services=r["services"],
        registry=r.get("registry", []),
        update_available=security.older(r["agent_version"], st.settings.dist_version()),
    )
    if detail:
        view.update(net=r["net"], temps=r["temps"], load1=r["cpu"]["load1"], swap_used_b=r["mem"]["swap_used_b"], hostname=r["hostname"])
    return view


def create_app(settings: Settings, clock: Callable[[], float] = time.time) -> FastAPI:
    st = State(settings, clock)
    app = FastAPI(title="RigTower hub", docs_url=None, redoc_url=None, openapi_url=None)
    app.state.rigtower = st

    def bearer(request: Request):
        h = request.headers.get("authorization", "")
        if not h.startswith("Bearer "):
            raise HTTPException(401, "missing key")
        row = st.ledger.lookup(security.hash_key(h[7:].strip()))
        if row is None or row.revoked:
            raise HTTPException(401, "bad key")
        return row

    def require_read(request: Request):
        row = bearer(request)
        if row.role not in ("read", "queue"):
            raise HTTPException(403, "key cannot read")
        return row

    def logged_in(request: Request) -> bool:
        return bool(settings.admin_password_hash) and security.check_session(st.secret, request.cookies.get(SESSION_COOKIE))

    @app.get("/healthz", response_class=PlainTextResponse)
    def healthz():
        return "ok"

    @app.post("/v1/readings")
    async def readings(request: Request):
        cl = request.headers.get("content-length")
        if cl is None or not cl.isdigit() or int(cl) > settings.max_body_bytes:
            raise HTTPException(413, "body too large or no length")
        row = bearer(request)
        if row.role != "reader" or not row.machine_id:
            raise HTTPException(403, "not a reader key")
        m = st.machines.get(row.machine_id)
        if m is None:
            raise HTTPException(403, "machine not in machines.toml")
        src = request.client.host if request.client else ""
        if src not in m.ips:
            st.reject_counts[f"ip:{m.id}"] += 1
            raise HTTPException(403, "source address does not match this machine")
        now = st.clock()
        with st.lock:
            last = st.last_push.get(row.id, 0.0)
            if now - last < settings.min_push_interval_s:
                raise HTTPException(429, "too fast")
            st.last_push[row.id] = now
        body = await request.body()
        if len(body) > settings.max_body_bytes:
            raise HTTPException(413, "body too large")
        try:
            rep = Report.model_validate_json(body)
        except ValidationError as e:
            raise HTTPException(422, f"bad report: {e.error_count()} errors")
        if rep.schema_ not in SUPPORTED_SCHEMAS:
            raise HTTPException(422, f"probe too old or too new: schema {rep.schema_}")
        if rep.machine_id != m.id:
            raise HTTPException(403, "machine_id does not match key")
        data = _clean(rep)
        with st.lock:
            st.live[m.id] = {"at": now, "r": data}
        st.metrics.add(m.id, now, data)
        return Response(status_code=204)

    @app.get("/v1/machines")
    def list_machines(request: Request):
        require_read(request)
        now = st.clock()
        return {"machines": [machine_view(st, m, now) for m in st.machines.values()]}

    @app.get("/v1/machines/{mid}")
    def get_machine(mid: str, request: Request):
        require_read(request)
        m = st.machines.get(mid)
        if m is None:
            raise HTTPException(404, "no such machine")
        return machine_view(st, m, st.clock(), detail=True)

    @app.get("/v1/fleet")
    def fleet(request: Request):
        row = bearer(request)
        if row.role == "reader":
            m = st.machines.get(row.machine_id or "")
            if m is None or not request.client or request.client.host not in m.ips:
                raise HTTPException(403, "source address does not match this machine")
        elif row.role not in ("read", "queue"):
            raise HTTPException(403, "key cannot read")
        now = st.clock()
        return {"machines": [machine_view(st, m, now, detail=True) for m in list(st.machines.values())]}

    # ---- owner web page ----

    @app.get("/", response_class=HTMLResponse)
    def page(request: Request):
        if not logged_in(request):
            return HTMLResponse(LOGIN_PAGE, headers=_page_headers())
        return HTMLResponse(PAGE, headers=_page_headers())

    @app.get("/api/live")
    def api_live(request: Request):
        if not logged_in(request):
            raise HTTPException(401, "login required")
        now = st.clock()
        return {"now": now, "machines": [machine_view(st, m, now) for m in st.machines.values()]}

    def tailnet_only(request: Request) -> str:
        src = request.client.host if request.client else ""
        if src in settings.join_allow_hosts:
            return src
        try:
            ip = ipaddress.ip_address(src)
        except ValueError:
            raise HTTPException(403, "Tailscale only")
        if not any(ip in ipaddress.ip_network(n) for n in settings.join_nets):
            raise HTTPException(403, "Tailscale only")
        return src

    @app.get("/install.sh", response_class=PlainTextResponse)
    def install_sh(request: Request):
        tailnet_only(request)
        return PlainTextResponse(INSTALL_SH.replace("__HUB__", settings.hub_url), media_type="text/x-shellscript")

    @app.get("/dl/{name}")
    def download(name: str, request: Request):
        tailnet_only(request)
        if name not in DIST_FILES or not (settings.dist_dir / name).is_file():
            raise HTTPException(404, "not found")
        return FileResponse(settings.dist_dir / name, media_type="application/octet-stream")

    @app.post("/v1/join")
    async def join(request: Request):
        src = tailnet_only(request)
        now = st.clock()
        fails = st.join_fails[src]
        while fails and now - fails[0] > 600:
            fails.popleft()
        if len(fails) >= 10:
            raise HTTPException(429, "too many bad codes, wait 10 minutes")
        body = await request.body()
        if len(body) > 2048:
            raise HTTPException(413, "too large")
        try:
            d = json.loads(body)
            code, host = str(d["code"]), str(d.get("hostname", ""))
            os_, arch = security.clean_text(str(d.get("os", "")), 16), security.clean_text(str(d.get("arch", "")), 16)
        except (ValueError, KeyError, TypeError):
            raise HTTPException(422, "need code and hostname")
        if not st.ledger.use_invite(security.hash_key(security.norm_invite(code)), now):
            fails.append(now)
            st.ledger.event("join", "join.bad_code", src)
            raise HTTPException(403, "invite code wrong, used up or expired")
        with st.lock:
            existing = next((m for m in st.machines.values() if src in m.ips), None)
            if existing:
                mid = existing.id
            else:
                base = HOST_RE.sub("-", host.lower()).strip("-")[:24] or "machine"
                mid, n = base, 2
                while mid in st.machines:
                    mid, n = f"{base}-{n}", n + 1
                st.machines[mid] = Machine(id=mid, name=security.clean_text(host, 32) or mid, ips=[src], always_on=False)
            m = st.machines[mid]
        st.ledger.save_machine(mid, m.name, m.ips, os_, arch)
        old = st.ledger.revoke_machine_readers(mid)
        key = security.new_key()
        st.ledger.add_key(mid, "reader", mid, security.hash_key(key))
        st.ledger.event("join", "machine.join", f"id={mid} src={src} replaced_keys={old}")
        if request.query_params.get("format") == "text":
            return PlainTextResponse(f"{mid}\n{key}\n")
        return {"machine_id": mid, "key": key}

    @app.post("/api/invite")
    def api_invite(request: Request):
        if not logged_in(request):
            raise HTTPException(401, "login required")
        if request.headers.get("x-rigtower") != "1":
            raise HTTPException(403, "bad request origin")
        code = security.new_invite()
        st.ledger.add_invite(security.hash_key(code), st.clock() + 24 * 3600, 20)
        return {"code": code, "command": f"curl -fsSL {settings.hub_url}/install.sh | sh -s -- {code}", "expires_h": 24, "uses": 20}

    @app.post("/login")
    def login(request: Request, password: str = Form(...)):
        if not settings.admin_password_hash:
            raise HTTPException(403, "web login disabled: set admin_password_hash")
        now = time.time()
        while st.login_fails and now - st.login_fails[0] > 300:
            st.login_fails.popleft()
        if len(st.login_fails) >= 5:
            raise HTTPException(429, "too many attempts, wait 5 minutes")
        if not security.check_password(password, settings.admin_password_hash):
            st.login_fails.append(now)
            st.ledger.event("web", "login.fail", request.client.host if request.client else "")
            return RedirectResponse("/?bad=1", status_code=303)
        st.ledger.event("web", "login.ok", request.client.host if request.client else "")
        resp = RedirectResponse("/", status_code=303)
        resp.set_cookie(SESSION_COOKIE, security.make_session(st.secret), httponly=True, samesite="strict", max_age=7 * 86400)
        return resp

    @app.post("/logout")
    def logout():
        resp = RedirectResponse("/", status_code=303)
        resp.delete_cookie(SESSION_COOKIE)
        return resp

    @app.exception_handler(HTTPException)
    async def http_err(request: Request, exc: HTTPException):
        return JSONResponse({"error": exc.detail}, status_code=exc.status_code)

    return app


def _page_headers() -> dict:
    return {
        "Content-Security-Policy": "default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'",
        "X-Content-Type-Options": "nosniff",
        "Referrer-Policy": "no-referrer",
        "Cache-Control": "no-store",
    }
