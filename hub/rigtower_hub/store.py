"""SQLite storage: ledger.db (keys + append-only events, backed up) and
metrics.db (raw readings, short retention, and the last report of each machine; history charts come in step 1b)."""

from __future__ import annotations

import json
import sqlite3
import threading
import time
from dataclasses import dataclass
from pathlib import Path

LEDGER_SCHEMA = """
CREATE TABLE IF NOT EXISTS keys (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  role TEXT NOT NULL,
  machine_id TEXT,
  key_hash TEXT NOT NULL UNIQUE,
  created_at REAL NOT NULL,
  revoked_at REAL
);
CREATE TABLE IF NOT EXISTS events (
  id INTEGER PRIMARY KEY,
  ts REAL NOT NULL,
  actor TEXT NOT NULL,
  action TEXT NOT NULL,
  detail TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS machines (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  ips TEXT NOT NULL,
  os TEXT NOT NULL DEFAULT '',
  arch TEXT NOT NULL DEFAULT '',
  added_at REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS invites (
  code_hash TEXT PRIMARY KEY,
  expires_at REAL NOT NULL,
  uses_left INTEGER NOT NULL,
  created_at REAL NOT NULL
);
CREATE TRIGGER IF NOT EXISTS events_no_update BEFORE UPDATE ON events
  BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
CREATE TRIGGER IF NOT EXISTS events_no_delete BEFORE DELETE ON events
  BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
"""

METRICS_SCHEMA = """
CREATE TABLE IF NOT EXISTS raw (
  machine_id TEXT NOT NULL,
  ts REAL NOT NULL,
  data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS raw_m_ts ON raw(machine_id, ts);
CREATE TABLE IF NOT EXISTS latest (
  machine_id TEXT PRIMARY KEY,
  ts REAL NOT NULL,
  data TEXT NOT NULL
);
"""


@dataclass
class KeyRow:
    id: int
    name: str
    role: str
    machine_id: str | None
    revoked: bool


def _connect(path: Path) -> sqlite3.Connection:
    c = sqlite3.connect(path, check_same_thread=False, isolation_level=None)
    c.execute("PRAGMA journal_mode=WAL")
    c.execute("PRAGMA synchronous=NORMAL")
    c.execute("PRAGMA busy_timeout=5000")
    return c


class Ledger:
    def __init__(self, path: Path):
        self.c = _connect(path)
        self.c.executescript(LEDGER_SCHEMA)
        self.lock = threading.Lock()
        try:
            path.chmod(0o600)
        except OSError:
            pass

    def add_key(self, name: str, role: str, machine_id: str | None, key_hash: str) -> int:
        with self.lock:
            cur = self.c.execute(
                "INSERT INTO keys(name, role, machine_id, key_hash, created_at) VALUES (?,?,?,?,?)",
                (name, role, machine_id, key_hash, time.time()),
            )
            kid = cur.lastrowid
            self._event("admin", "key.add", f"id={kid} name={name} role={role} machine={machine_id or '-'}")
            return kid

    def revoke_key(self, kid: int) -> bool:
        with self.lock:
            cur = self.c.execute("UPDATE keys SET revoked_at=? WHERE id=? AND revoked_at IS NULL", (time.time(), kid))
            if cur.rowcount:
                self._event("admin", "key.revoke", f"id={kid}")
            return bool(cur.rowcount)

    def lookup(self, key_hash: str) -> KeyRow | None:
        row = self.c.execute(
            "SELECT id, name, role, machine_id, revoked_at FROM keys WHERE key_hash=?", (key_hash,)
        ).fetchone()
        if not row:
            return None
        return KeyRow(row[0], row[1], row[2], row[3], row[4] is not None)

    def list_keys(self) -> list[tuple]:
        return self.c.execute(
            "SELECT id, name, role, coalesce(machine_id,'-'), datetime(created_at,'unixepoch'), "
            "CASE WHEN revoked_at IS NULL THEN 'active' ELSE 'revoked' END FROM keys ORDER BY id"
        ).fetchall()

    # ---- invites + machines that joined with one ----

    def add_invite(self, code_hash: str, expires_at: float, uses: int) -> None:
        with self.lock:
            self.c.execute("INSERT INTO invites(code_hash, expires_at, uses_left, created_at) VALUES (?,?,?,?)",
                           (code_hash, expires_at, uses, time.time()))
            self._event("admin", "invite.add", f"uses={uses} expires={int(expires_at)}")

    def use_invite(self, code_hash: str, now: float) -> bool:
        with self.lock:
            cur = self.c.execute(
                "UPDATE invites SET uses_left = uses_left - 1 WHERE code_hash=? AND uses_left > 0 AND expires_at > ?",
                (code_hash, now))
            return bool(cur.rowcount)

    def joined_machines(self) -> list[tuple]:
        return self.c.execute("SELECT id, name, ips, os, arch FROM machines ORDER BY added_at").fetchall()

    def save_machine(self, mid: str, name: str, ips: list[str], os_: str, arch: str) -> None:
        with self.lock:
            self.c.execute(
                "INSERT INTO machines(id, name, ips, os, arch, added_at) VALUES (?,?,?,?,?,?) "
                "ON CONFLICT(id) DO UPDATE SET ips=excluded.ips, os=excluded.os, arch=excluded.arch",
                (mid, name, json.dumps(ips), os_, arch, time.time()))

    def revoke_machine_readers(self, mid: str) -> int:
        with self.lock:
            cur = self.c.execute("UPDATE keys SET revoked_at=? WHERE machine_id=? AND role='reader' AND revoked_at IS NULL",
                                 (time.time(), mid))
            return cur.rowcount

    def event(self, actor: str, action: str, detail: str = "") -> None:
        with self.lock:
            self._event(actor, action, detail)

    def _event(self, actor: str, action: str, detail: str) -> None:
        self.c.execute("INSERT INTO events(ts, actor, action, detail) VALUES (?,?,?,?)", (time.time(), actor, action, detail))


class Metrics:
    def __init__(self, path: Path, keep_s: int):
        self.c = _connect(path)
        self.c.executescript(METRICS_SCHEMA)
        self.keep_s = keep_s
        self.lock = threading.Lock()
        self._last_prune = 0.0

    def add(self, machine_id: str, ts: float, data: dict) -> None:
        with self.lock:
            # The service list is long and rarely changes: only the latest one is kept.
            raw = {k: v for k, v in data.items() if k != "registry"}
            self.c.execute("INSERT INTO raw(machine_id, ts, data) VALUES (?,?,?)", (machine_id, ts, json.dumps(raw, separators=(",", ":"))))
            self.c.execute("INSERT INTO latest(machine_id, ts, data) VALUES (?,?,?) "
                           "ON CONFLICT(machine_id) DO UPDATE SET ts=excluded.ts, data=excluded.data",
                           (machine_id, ts, json.dumps(data, separators=(",", ":"))))
            if ts - self._last_prune > 60:
                self.c.execute("DELETE FROM raw WHERE ts < ?", (ts - self.keep_s,))
                self._last_prune = ts

    def latest(self) -> dict[str, dict]:
        """Last report of every machine, so a hub restart does not forget machines that are off."""
        rows = self.c.execute("SELECT machine_id, ts, data FROM latest").fetchall()
        return {mid: {"at": ts, "r": json.loads(data)} for mid, ts, data in rows}
