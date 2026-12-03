# Sentinel Manager

Unified account dashboard for offer eligibility, relogin, and viewing a selected
account's saved password and TOTP secret. Registration remains in the existing
root `sentinel-rs` package; its executable logic, build configuration and launcher are unchanged. One existing
email example in a registration source comment is sanitized.

The authoritative source repository is `bang-bang-liu/sentinel-rs`.
The manager links the offers and relogin libraries under `tools/`; the older
standalone launchers remain available for rollback. New dashboard work belongs here.
The latest offers code was imported from `sentinel-rs-offers` commit `985c5a6`.

## Architecture

- `backend`: one Axum listener, admin authentication, account operations and UI.
- `crates/accounts`: parameterized SQLite reads and credential updates, shared by
  offers and relogin. Per-account locks coordinate these modules in one process.
- `frontend`: the common account list, campaign selection, relogin progress/history,
  independent proxy settings and credential dialog.
- `deploy`: migration, service template, rollback and sanitized configuration.

The manager has its own Cargo workspace and lockfile so the registration build
and its release profile remain unchanged.

## Data

The existing account database and `offers.db` stay at their original paths.
The new manager database contains `relogin_tasks` and `manager_settings`.
Queries only read the account database. A successful relogin updates Token,
cookies and optional TOTP on the same account ID **and** email.

`POST /api/accounts/{id}/credentials/reveal` requires the same admin token as the
dashboard and returns only ID, email, saved password and TOTP secret. Lists and
task histories never include these secrets. Responses are `no-store`, dialog
fields are masked until revealed, and values are cleared on close/lock.
The endpoint reads saved values; it does not attempt a login.

Relogin history persists in SQLite. The UI shows the most recent 100 tasks;
older rows remain stored. A running task found at startup becomes interrupted
and is never automatically replayed. Migration can import the old service's
latest task; older in-memory history is not available through its API.

Team remains the default campaign. Each offer task contains the selected
coupons explicitly. Historical results for other campaigns are preserved.
`offline` is shown as unconfirmed, without asserting global campaign availability.

## Build and verification (on SG only)

From the repository root:

```sh
cargo test --manifest-path tools/manager/Cargo.toml --locked
cargo test --manifest-path tools/offers/Cargo.toml --locked
cargo test --manifest-path tools/relogin/Cargo.toml --locked
cargo build --manifest-path tools/manager/Cargo.toml --release --locked
```

Tests use temporary SQLite databases and mock authentication/offer responses.
The browser test accepts only synthetic data:

```sh
OFFERS_TEST_PLAYWRIGHT=/path/to/playwright \
PLAYWRIGHT_BROWSERS_PATH=/path/to/browser-cache \
node tools/manager/frontend/tests/ui-smoke.cjs --mock
```

Do not use `cargo fmt --all` here to format dependency packages: format only
modified management files with `rustfmt --config skip_children=true`.

## Migration

Back up the installations and databases. Wait for active jobs to finish.
Run `deploy/migrate.py --backup /private/path/new-backup-directory` as root;
this prepares state/config only, copies the existing offers admin token and
retains module-specific settings without printing them. Install a tested binary
under `/opt/sentinel-manager/releases/<release>/bin/sentinel-manager`, and point
`/opt/sentinel-manager/current` at that release.

Install `deploy/sentinel-manager.service`, run `systemctl daemon-reload`, stop and
disable the old offers/relogin services, then enable and start sentinel-manager.
Check `/health`, account counts and saved result counts. The existing offers
SSH tunnel on port 8787 and its admin token continue to work.

The old installations are retained. `deploy/rollback.sh` restores their services
without restoring older databases or discarding subsequent account updates.
The manager's additional relogin history remains on disk during rollback.

Never commit live `.env` files, databases, admin tokens, account credentials,
proxy credentials, mail mappings, logs, bundles or deployment backups.
