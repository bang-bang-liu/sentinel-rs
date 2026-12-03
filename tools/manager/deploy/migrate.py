#!/usr/bin/env python3
"""Prepare manager state from existing installations; never print secret values.

Does not stop/start services. Run as root on the server after making backups.
Uses SQLite online backups, and preserves the account and offers database paths.
"""
import argparse
import json
import os
import pathlib
import pwd
import shutil
import sqlite3
import urllib.request


def read_api(port, token_path, path):
    token = pathlib.Path(token_path).read_text().strip()
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        headers={"Authorization": f"Bearer {token}"},
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        return json.load(response)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--destination", type=pathlib.Path, default=pathlib.Path("/opt/sentinel-manager"))
    parser.add_argument("--state", type=pathlib.Path, default=pathlib.Path("/var/lib/sentinel-manager"))
    parser.add_argument("--backup", type=pathlib.Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    config = args.destination / ".env"
    history = args.state / "manager.db"
    if config.exists() or history.exists():
        raise SystemExit("Manager config/state already exists; refusing to overwrite.")
    # Only GET existing task metadata. Never trigger registration, login or offers.
    offers = read_api(8787, "/var/lib/sentinel-offers/admin.token", "/api/tasks")
    login = read_api(8788, "/var/lib/sentinel-relogin/admin.token", "/api/relogin/current").get("task")
    if any(t["status"] in ("queued", "running") for t in offers) or (login and login["status"] == "running"):
        raise SystemExit("An existing task is active; wait before migration.")
    args.backup.mkdir(parents=True, exist_ok=False)
    for source in ["/var/lib/sentinel-rs/sentinel-rs.db", "/var/lib/sentinel-offers/offers.db"]:
        with sqlite3.connect(f"file:{source}?mode=ro", uri=True) as src:
            with sqlite3.connect(args.backup / pathlib.Path(source).name) as dst:
                src.backup(dst)
                if dst.execute("PRAGMA integrity_check").fetchone()[0] != "ok":
                    raise SystemExit("Backup integrity check failed.")
    args.destination.mkdir(parents=True, exist_ok=True)
    args.state.mkdir(parents=True, exist_ok=True)
    # Preserve dotenv values verbatim, including quoting. No secrets enter Git.
    preserved = []
    for source, prefix in [("/opt/sentinel-offers/.env", "OFFERS_"), ("/opt/sentinel-relogin/.env", "LOGIN_")]:
        for line in pathlib.Path(source).read_text().splitlines():
            key = line.split("=", 1)[0].strip()
            if "=" in line and key.startswith(prefix):
                preserved.append(line)
    lines = [
        "MANAGER_ACCOUNT_DB=/var/lib/sentinel-rs/sentinel-rs.db",
        "MANAGER_RESULTS_DB=/var/lib/sentinel-offers/offers.db",
        f"MANAGER_STATE_DB={history}",
        f"MANAGER_ADMIN_TOKEN_FILE={args.state / 'admin.token'}",
        "MANAGER_LISTEN=127.0.0.1:8787",
        *preserved,
    ]
    config.write_text("\n".join(lines) + "\n")
    shutil.copyfile("/var/lib/sentinel-offers/admin.token", args.state / "admin.token")
    with sqlite3.connect(history) as conn:
        conn.execute("PRAGMA journal_mode=WAL")
        conn.execute("CREATE TABLE relogin_tasks(task_id TEXT PRIMARY KEY,started_at INTEGER NOT NULL,payload TEXT NOT NULL)")
        conn.execute("CREATE TABLE manager_settings(key TEXT PRIMARY KEY,value TEXT NOT NULL)")
        if login:
            conn.execute("INSERT INTO relogin_tasks VALUES(?,?,?)", (login["task_id"], login["started_at"], json.dumps(login)))
    identity = pwd.getpwnam("sentinel")
    for path in [args.destination, args.state, config, history, args.state / "admin.token"]:
        os.chown(path, identity.pw_uid, identity.pw_gid)
        os.chmod(path, 0o700 if path.is_dir() else 0o600)
    print(json.dumps({"prepared": True, "imported_latest_relogin_task": bool(login), "backup": str(args.backup)}))


if __name__ == "__main__":
    main()
