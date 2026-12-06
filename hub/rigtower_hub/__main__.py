"""rigtower-hub command line.

  python -m rigtower_hub serve --config hub.toml
  python -m rigtower_hub keys add --config hub.toml --name gpu5090 --role reader --machine gpu5090
  python -m rigtower_hub keys list --config hub.toml
  python -m rigtower_hub keys revoke --config hub.toml --id 3
  python -m rigtower_hub hash-password            (prints a line to paste into hub.toml)
  python -m rigtower_hub invite --config hub.toml  (prints the one-line install command)
"""

from __future__ import annotations

import argparse
import getpass
import sys
from pathlib import Path

from . import security
from .config import load_machines, load_settings
from .store import Ledger


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog="rigtower-hub")
    sub = ap.add_subparsers(dest="cmd", required=True)

    s = sub.add_parser("serve")
    s.add_argument("--config", type=Path, required=True)

    k = sub.add_parser("keys")
    ksub = k.add_subparsers(dest="kcmd", required=True)
    ka = ksub.add_parser("add")
    ka.add_argument("--config", type=Path, required=True)
    ka.add_argument("--name", required=True)
    ka.add_argument("--role", choices=security.ROLES, required=True)
    ka.add_argument("--machine")
    ka.add_argument("--out", type=Path, help="write the key to this file (0600) instead of printing it")
    kl = ksub.add_parser("list")
    kl.add_argument("--config", type=Path, required=True)
    kr = ksub.add_parser("revoke")
    kr.add_argument("--config", type=Path, required=True)
    kr.add_argument("--id", type=int, required=True)

    sub.add_parser("hash-password")

    iv = sub.add_parser("invite")
    iv.add_argument("--config", type=Path, required=True)
    iv.add_argument("--uses", type=int, default=20)
    iv.add_argument("--hours", type=float, default=24)
    iv.add_argument("--code-only", action="store_true")

    a = ap.parse_args(argv)

    if a.cmd == "hash-password":
        pw = getpass.getpass("新密码: ")
        if len(pw) < 10:
            print("至少 10 位", file=sys.stderr)
            return 1
        if getpass.getpass("再输一次: ") != pw:
            print("两次不一样", file=sys.stderr)
            return 1
        print(f'admin_password_hash = "{security.hash_password(pw)}"')
        return 0

    settings = load_settings(a.config)

    if a.cmd == "serve":
        import uvicorn

        from .app import create_app

        uvicorn.run(create_app(settings), host=settings.bind_host, port=settings.bind_port,
                    proxy_headers=False, server_header=False, log_level="info", access_log=False)
        return 0

    ledger = Ledger(settings.ledger_db)
    if a.cmd == "invite":
        import time as _t
        code = security.new_invite()
        ledger.add_invite(security.hash_key(code), _t.time() + a.hours * 3600, a.uses)
        if a.code_only:
            print(code)
        else:
            print(f"curl -fsSL {settings.hub_url}/install.sh | sh -s -- {code}")
            print(f"(valid {a.hours:g} h, {a.uses} machines)", file=sys.stderr)
        return 0
    if a.kcmd == "add":
        if a.role == "reader":
            machines = load_machines(settings.machines_file)
            if not a.machine or a.machine not in machines:
                print("reader keys need --machine with an id from machines.toml", file=sys.stderr)
                return 1
        key = security.new_key()
        kid = ledger.add_key(a.name, a.role, a.machine, security.hash_key(key))
        if a.out:
            a.out.write_text(key + "\n")
            a.out.chmod(0o600)
            print(f"key id {kid} written to {a.out}")
        else:
            print(f"key id {kid}: {key}")
            print("(shown once; only its hash is stored)", file=sys.stderr)
    elif a.kcmd == "list":
        for row in ledger.list_keys():
            print("\t".join(str(x) for x in row))
    elif a.kcmd == "revoke":
        print("revoked" if ledger.revoke_key(a.id) else "no such active key")
    return 0


if __name__ == "__main__":
    sys.exit(main())
