"""Keys, password hashing, session cookies, and text cleaning."""

from __future__ import annotations

import hashlib
import hmac
import re
import secrets
import time

ROLES = ("reader", "read", "queue")

_NAME_RE = re.compile(r"[^A-Za-z0-9._+\-]")
_MODEL_RE = re.compile(r"[^A-Za-z0-9._+\-:/]")
_TEXT_RE = re.compile(r"[\x00-\x1f\x7f]")


def new_key() -> str:
    return "rtk_" + secrets.token_urlsafe(32)


def new_invite() -> str:
    """Easy to read aloud and type: rt-XXXX-XXXX-XXXX (no 0/O/1/I)."""
    alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"
    groups = ["".join(secrets.choice(alphabet) for _ in range(4)) for _ in range(3)]
    return "rt-" + "-".join(groups)


def norm_invite(code: str) -> str:
    return code.strip().upper().replace("RT-", "rt-", 1)


def hash_key(key: str) -> str:
    return hashlib.sha256(key.encode()).hexdigest()


def hash_password(pw: str) -> str:
    salt = secrets.token_bytes(16)
    h = hashlib.scrypt(pw.encode(), salt=salt, n=2**15, r=8, p=1, maxmem=64 * 1024 * 1024)
    return f"scrypt${salt.hex()}${h.hex()}"


def check_password(pw: str, stored: str) -> bool:
    try:
        algo, salt_hex, h_hex = stored.split("$")
    except ValueError:
        return False
    if algo != "scrypt":
        return False
    h = hashlib.scrypt(pw.encode(), salt=bytes.fromhex(salt_hex), n=2**15, r=8, p=1, maxmem=64 * 1024 * 1024)
    return hmac.compare_digest(h.hex(), h_hex)


def make_session(secret: bytes, ttl_s: int = 7 * 86400) -> str:
    exp = str(int(time.time()) + ttl_s)
    sig = hmac.new(secret, b"admin|" + exp.encode(), hashlib.sha256).hexdigest()
    return f"{exp}.{sig}"


def check_session(secret: bytes, cookie: str | None) -> bool:
    if not cookie or "." not in cookie:
        return False
    exp, sig = cookie.split(".", 1)
    if not exp.isdigit() or int(exp) < time.time():
        return False
    want = hmac.new(secret, b"admin|" + exp.encode(), hashlib.sha256).hexdigest()
    return hmac.compare_digest(sig, want)


def csrf_token(secret: bytes, session: str) -> str:
    return hmac.new(secret, b"csrf|" + session.encode(), hashlib.sha256).hexdigest()[:32]


def clean_name(s: str) -> str:
    """Program names reach AIs through the API: keep them short and inert."""
    s = s.rsplit("/", 1)[-1]
    s = _NAME_RE.sub("", s)[:32]
    return s or "?"


def clean_model(s: str) -> str:
    return _MODEL_RE.sub("", s)[:64] or "?"


def clean_text(s: str, n: int = 64) -> str:
    return _TEXT_RE.sub("", s)[:n]


def older(a: str, b: str) -> bool:
    """Is version a older than b? x.y.z only, like app-foundation's compareVersions."""
    def parts(v: str) -> list[int]:
        nums = [int(m.group()) if (m := re.match(r"\d+", p)) else 0 for p in v.split("-")[0].split(".")]
        return (nums + [0, 0, 0])[:3]
    return bool(a and b) and parts(a) < parts(b)
