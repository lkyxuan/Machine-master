"""SQLite storage: ledger.db (keys + append-only events, backed up) and
metrics.db (raw readings, short retention; history charts come in step 1b)."""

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
            self.c.execute("INSERT INTO raw(machine_id, ts, data) VALUES (?,?,?)", (machine_id, ts, json.dumps(data, separators=(",", ":"))))
            if ts - self._last_prune > 60:
                self.c.execute("DELETE FROM raw WHERE ts < ?", (ts - self.keep_s,))
                self._last_prune = ts
