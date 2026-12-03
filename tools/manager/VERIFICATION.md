# SG acceptance

Verification performed on SG, December 3, 2026. No local deployment or test run.
No production registration, relogin, or promotion request was triggered.

- Manager: 5 integration tests passed with temporary SQLite databases.
- Offers: 19 tests passed, including mocked outbound routing and coupon scoping.
- Relogin: 28 tests passed across login, mail pool and mail resolver fixtures.
- Chromium: synthetic dashboard workflow passed with zero JavaScript errors.
  Covers authentication, campaign selection/counts, independent settings,
  account-specific credential display, clearing on close, and relogin progress.
- Release executable: launched as the `sentinel` OS user against a temporary
  database; verified authenticated account lookup and 50-account Team-only task.
  The fixture contained no access tokens; upstream request count was zero.
- New relogin history survives reopening the database; unfinished tasks become
  interrupted and are not replayed. Same-account offers and relogin share locks.
- Failed relogin preserves previous credentials. Successful writeback checks ID
  and email and preserves another account's data.
- Registration runtime logic, root Cargo manifest/lock and deployment are
  unchanged. One pre-existing source-comment email example was sanitized.

Exact private backups, production row counts and deployment paths are recorded
in the server's private acceptance directory, outside the Git repository.
The publication audit scans the Git index; it does not rewrite existing history.
