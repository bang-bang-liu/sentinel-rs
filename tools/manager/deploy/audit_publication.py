#!/usr/bin/env python3
"""Audit the Git index against server-local secrets without printing their values."""
import argparse
import json
import pathlib
import re
import sqlite3
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--account-db", type=pathlib.Path)
    parser.add_argument("--env-file", type=pathlib.Path, action="append", default=[])
    parser.add_argument("--secret-file", type=pathlib.Path, action="append", default=[])
    args = parser.parse_args()
    root = pathlib.Path(__file__).resolve().parents[3]
    secrets = []
    if args.account_db:
        with sqlite3.connect(args.account_db.resolve().as_uri() + "?mode=ro", uri=True) as conn:
            for row in conn.execute("SELECT email,password,access_token,totp_secret,cookies FROM accounts"):
                for value in row:
                    if isinstance(value, str) and len(value) >= 8:
                        secrets.append(value.encode())
    for path in args.env_file:
        for line in path.read_text().splitlines():
            if "=" not in line or line.lstrip().startswith("#"):
                continue
            key, value = line.split("=", 1)
            value = value.strip().strip("\"'")
            if (len(value) >= 12 and not key.endswith(("_FILE", "_PATH", "_DB"))
                    and any(word in key for word in ["TOKEN", "PROXY", "SECRET", "PASSWORD"])):
                secrets.append(value.encode())
    for path in args.secret_file:
        value = path.read_bytes().strip()
        if value:
            secrets.append(value)
    issues = []
    names = subprocess.check_output(["git", "ls-files", "-z"], cwd=root).decode().split("\0")
    for name in filter(None, names):
        data = subprocess.check_output(["git", "show", ":" + name], cwd=root)
        if any(value in data for value in secrets):
            issues.append({"file": name, "reason": "server_secret_match"})
        p = pathlib.PurePosixPath(name)
        if (p.name in {".env", "admin.token"} or p.suffix in {".db", ".sqlite", ".sqlite3", ".log", ".bundle"}
                or any(part in {"node_modules", "target", "private", "backups"} for part in p.parts)):
            issues.append({"file": name, "reason": "runtime_artifact"})
        if re.search(rb"-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----", data):
            issues.append({"file": name, "reason": "private_key"})
    print(json.dumps({"files_scanned": len(names) - 1, "passed": not issues, "issues": issues}))
    return int(bool(issues))


if __name__ == "__main__":
    raise SystemExit(main())
