---
mode: delegated
complexity: complex
type: feature
playwright: false
frontend-design: false
spec-version: 1
created: 2026-12-24T03:00:00
---

# Plan: mod.cservice phase 2 — full cache, notify sync and account binding

## Task Description

Phase 2 of the port planned in `specs/2026-12-23-mod-cservice-port.md` (read its decisions and process first; they
apply unchanged). Build X's in-memory copy of GNUWorld's cservice data, keep it current through PostgreSQL triggers
and LISTEN, and bind network clients to their accounts. GNUWorld reference: `/Users/erik/Code/gnuworld/mod.cservice`
(`cs.cc` = `cservice.cc`). Phase 1 (merged, main 49efb88) holds the crate, config, texts, dispatch and flood.

## Objective

When phase 2 is merged, X holds every row of the cached tables in memory, sees every insert, update and delete made
by the web, cservice-api or psql within a second (or at the latest at the 10-minute reconcile), knows which network
sessions are logged in to which user, and pushes account flags as GNUWorld's `sendAccountFlags` does. Nothing a user
sees changes yet except account flags (commands that read the cache land in phase 3 and 4).

## Problem Statement

GNUWorld preloads channels, levels and bans, loads users lazily, polls by `last_updated` every 180 s, never sees
deletions or purges, and has an empty `updateBans` (cs.cc 2622-2916). Its own `NOTIFY x_u` triggers
(doc/cservice.sql 672-703) are never consumed. Decisions 2 and 3 of the port replace all of this.

## Solution Approach

### Scope rule for this phase

Phase 2 changes **memory only**, plus account flags and `users_lastseen`. Network side effects that GNUWorld (or
the new deletion handling) would cause — joining a newly registered channel, parting a purged one, the auto-topic on
a channel update (`doAutoTopic`, cs.cc 5406-5421), logging out a deleted user — belong to the phase that owns them
(5 for presence and topics, 3 for login state). Phase 2 records each such event in the cache as a typed change
(`CacheChange`, below) so the later phase can act on it, and tests that the change is produced.

### Records (`src/cache/records.rs`)

One Rust struct per GNUWorld class with exactly the columns GNUWorld reads (`constants.h` 38-51), and the runtime
fields kept separately so a reload never resets them (GNUWorld's `sqlUser::setAllMembers` zeroes `failed_logins`,
sqlUser.cc 136-137: the port keeps runtime fields across reloads; ledger row, status "fixed, awaiting the user"):

- `User` (sqlUser.cc 118-141): id, user_name, password, url, language_id, flags, last_updated_by, last_updated,
  signup_ts, email, maxlogins, verificationdata, totp_key, scram_record. Runtime: failed_logins, failed_login_ts,
  last_used, the bound sessions.
- `Channel` (sqlChannel.cc 213-247, `setAllFlood` 312-329): the 25 columns; the flood_pro unpacking exactly as
  GNUWorld. Runtime: in_chan, last_topic, last_used, last_limit_check, flood state, join-limit state, force map.
- `Level` (sqlLevel.cc 90-105): the 13 columns. Runtime: forced_access, last_used.
- `Ban` (sqlBan.cc 51-63): id, channel_id, banmask, set_by, set_ts, level, expires, reason, last_updated.
- `Fingerprint` (fingerprint → user_id), `IpRestrict` (every column, cservice.sql 800-811), `NoReg` (every column,
  595-612), `Whitelist` and `Gline` (824-840).
- Flag constants with GNUWorld's names and values (sqlUser.h 44-59, sqlChannel.cc 56-78, sqlLevel.cc 41-46), each
  citing its line.
- NULL in any nullable column reads as GNUWorld's `atoi("")`/`""`: 0 or the empty string.
- Text columns read as bytes and decoded as in phase 1 (UTF-8 if valid, else Latin-1).
- `deleted` columns are not read, as GNUWorld (only CHANINFOCommand.cc:196 reads `channels.deleted`, phase 4).
  Ledger row and deviations entry "as GNUWorld, to ask": cservice-api soft-deletes levels with `deleted = 1`
  (cservice-api db/queries/channel.sql 67-70) and GNUWorld keeps them live.

### Cache (`src/cache/mod.rs`)

- Indexes: user by id; user by name, ASCII case-insensitive as GNUWorld's `noCaseCompare` (`strcasecmp`,
  libgnuworld misc.cc 221; not rfc1459 casemapping); channel by id; channel by name (the same rule); level by
  (user_id, channel_id); levels of a channel; levels of a user; bans of a channel (by ban id); fingerprint → user_id;
  ip_restrict rows of a user; noreg rows; whitelist by IP; glines by host (case-sensitive key, cservice.h 211).
- What is held: every `users` row; every `channels` row with `registered_ts <> 0` (cs.cc 6369-6397; a row with
  `registered_ts = 0` is a purged or unregistered channel and is not in the channel indexes, as GNUWorld); every
  `levels` and `bans` row whose channel is held (cs.cc 6402-6479); every `users_fingerprints`, `ip_restrict`,
  `noreg`, `whitelist` and `glines` row. `users_lastseen` is not cached: it is read on demand where GNUWorld reads it
  (phase 4).
- Two users whose names differ only in case (possible on a GNUWorld-only schema: `users.user_name` is not unique,
  cservice.sql 252): the lower id is kept under the name, as `map::insert` keeps the first; the other stays
  reachable by id; a warning names both ids.
- API: get/insert/replace/remove per index, and one `apply(table, key, Option<row>) -> Vec<CacheChange>` used by both
  the initial load, the notify reload and the reconcile. `CacheChange` variants: `UserAdded`, `UserChanged{flags
  before/after}`, `UserRemoved`, `ChannelRegistered`, `ChannelChanged`, `ChannelPurged` (row gone or registered_ts
  set to 0), `LevelAdded`, `LevelChanged`, `LevelRemoved`, `BanAdded`, `BanChanged`, `BanRemoved`, and one each for
  the other tables. Removing a user removes its levels from the indexes; purging a channel removes its levels and
  bans.
- The `=nick` lookup (`getUserRecord`, cs.cc 1443-1498): a name starting with `=` resolves the nick to a session
  through the snapshot, then to the user bound to that session; none if the session is not logged in.

### Triggers (`src/store/notify.rs`)

- Installed by module code at `init` (not by an sqlx migration: sqlx runs migrations with `search_path` set to the
  module schema only, crates/db/src/migrate.rs:99, and has no down path). The code discovers the schema holding
  GNUWorld's tables (as `store/schema.rs` does with `current_schemas(false)`), then in one transaction:
  `CREATE SCHEMA IF NOT EXISTS rustworld_cservice`; `CREATE OR REPLACE FUNCTION rustworld_cservice.notify()`;
  for each table `DROP TRIGGER IF EXISTS rw_cs_notify ON <schema>.<table>` then `CREATE TRIGGER rw_cs_notify AFTER
  INSERT OR UPDATE OR DELETE ON <schema>.<table> FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify()`
  (`webnotices`: AFTER INSERT only). A version number in `rustworld_cservice.meta` skips the work when current.
- Tables: users, channels, levels, bans, users_fingerprints, ip_restrict, noreg, whitelist, glines, pending,
  supporters, webnotices. GNUWorld's own triggers and channels (`t_update_*`, `users_u`, `channels_u`, `levels_u`,
  `bans_u`, `t_delete_*`) are left untouched.
- One notification channel, `rustworld_cservice`. Payload: JSON of keys only, never row data:
  `{"t":"<table>","op":"I|U|D","k":{...}}` with keys users `{id}`, channels `{id}`, levels `{channel_id,user_id}`,
  bans `{id,channel_id}`, users_fingerprints `{fingerprint,user_id}`, ip_restrict `{id,user_id}`, noreg `{id}`,
  whitelist `{id}`, glines `{id}`, pending `{channel_id}`, supporters `{channel_id,user_id}`, webnotices `{id}`. Text
  keys are cut with `left(x, 200)`. The function wraps `pg_notify` in `BEGIN … EXCEPTION WHEN OTHERS THEN NULL; END`
  so a notify failure never aborts the writer's transaction (cservice-api's, GNUWorld's or psql's).
- If the database user lacks the privilege to create the triggers: the module still loads, logs one error naming
  the missing privilege and the SQL to run as the table owner (`docs/mod/cservice-triggers.sql`), and syncs by the
  reconcile alone. Deviations entry "deviation, to confirm".
- Uninstall: `docs/mod/cservice-uninstall.sql` drops the triggers and the schema, leaving GNUWorld's tables as they
  were. `docs/mod/cservice-triggers.sql` is the same install as SQL for a DBA. A test checks both scripts against
  the install code (installing with the script, uninstalling, then the schema check passes and no `rw_cs_notify`
  trigger remains).

### Sync (`src/sync.rs`)

- Start order: `ctx.listen(pool, "rustworld_cservice")`; the full load; a second reconcile 5 s later (the listener's
  first LISTEN has no acknowledgement); then the reconcile timer every 600 s.
- A notification: parse the payload; reload that row by key (one SELECT with GNUWorld's columns); `cache.apply`.
  A malformed payload is logged at warn and ignored. `__reconnected__` (`RECONNECTED_PAYLOAD`, crates/db/src/
  notify.rs:38, sent once per channel) schedules one reconcile within 1 s (debounced).
- Reconcile: reload every cached table in full, diff against the cache and `apply` each difference, so deletions
  and missed notifications are found. Also after a `Resync` event. Re-measures `db_offset` (GNUWorld re-measures it
  at every poll, cs.cc 2665, 2796, 2877; ledger row T10 becomes "same").
- Webnotices: on a `webnotices` insert and at each reconcile, run GNUWorld's relay (cs.cc 3039-3074): `SELECT
  created_ts, contents FROM webnotices WHERE created_ts <= <db now> ORDER BY created_ts`, send each to the relay
  channel as `logAdminMessage` does (texts as GNUWorld), then `DELETE FROM webnotices WHERE created_ts <= <last>`. A
  row with a future `created_ts` is relayed at the reconcile after it falls due. At attach, empty the table as
  GNUWorld does (cs.cc ~140-146). (Ported now, since it needs no other phase.)
- The `update_interval` timer is not armed in phase 2 (it drives the judge and chanfix in phase 12).

### Accounts (`src/accounts.rs`)

- A session is bound to the user whose name equals the session's account (ASCII case-insensitive): at init and on
  `Resync`, for every user in the snapshot with an account; on `UserConnected` with an account; on `AccountChange`
  to an account. Unbound on `UserQuit` and `UserKilled`, and when the user row is removed (`UserRemoved`: the binding
  is dropped, the session keeps its network account; telling the session is phase 3).
- Bind only: phase 2 does none of `doCommonAuth`'s login side (notices, `user_sec_history`, ban checks). GNUWorld
  runs `doCommonAuth` for a live +r connect (cs.cc 4437-4473) and binds silently on burst and `OnAccount`
  (4393-4408); which RustWorld event counts as "live" is decided in phase 3. Ledger row "later".
- `sendAccountFlags` (cs.cc 9082-9125): map the user flags with `flagMap` (cservice.h 391-398; iClient.h 104-110:
  TOTP_ENABLED→0x001, TOTP_REQ_IPR→0x002, GLOBAL_SUSPEND→0x004, FRAUD→0x008, CERTONLY→0x010, CERT_DISABLE_TOTP→0x020,
  WEB_DISABLE_TOTP→0x040); if different from the session's `account_meta.flags` in the snapshot, send
  `Action::AccountSet { target, account, id, flags }` with the session's account name and the user's id. Sent on
  binding (as `OnNick`, cs.cc 4466) and on every `UserChanged` for each bound session (as `updateUsers`, 2886). Scope
  `account.set` added to the manifest and the grant.
- An account name invalid for the mesh (`valid_account`, crates/util/src/irc.rs 47-53; GNUWorld names may be longer
  than 12) can never be a session's account, so it is never bound; nothing special is needed.
- `users_lastseen`: the 24-hour refresh of `cacheExpireUsers` (cs.cc 2373-2438) for users bound for more than 24 h:
  ensure a row (`INSERT INTO users_lastseen (user_id,last_seen,last_updated) VALUES (id,now,now)` if missing), then
  `UPDATE users_lastseen SET last_seen=<now>,last_updated=<now> WHERE user_id=`, on the `cache_interval` timer
  (default 3600). The idle eviction of `cacheExpireUsers` is gone (D1). `cache_interval` becomes a kept key again
  (it was refused in phase 1): update P1.

### Schema check

`store/schema.rs` `NEEDED` gains every table and column the records read (section above), plus `users_lastseen`
(user_id, last_seen, last_hostmask, last_ip, last_updated) and `webnotices` (id, created_ts, contents).

## Relevant Files

- `specs/2026-12-23-mod-cservice-port.md`, `specs/cservice-deviations.md`, `specs/cservice-parity-ledger.md`.
- `crates/mod-cservice/src/{lib.rs,store/mod.rs,store/schema.rs,store/texts.rs,store/testdb.rs,testkit.rs}`.
- GNUWorld: `cservice.cc` (1419-1640, 2373-2480, 2622-2916, 3039-3074, 4393-4473, 6369-6530, 9082-9125),
  `sqlUser.cc`, `sqlChannel.cc`, `sqlLevel.cc`, `sqlBan.cc`, `csGline.cc`, `constants.h`, `cservice.h`,
  `doc/cservice.sql`.
- RustWorld core: `crates/core/src/ctx/db.rs` (listen), `crates/db/src/notify.rs`, `crates/core/src/derive.rs`
  (AccountChange), `crates/mesh/src/types.rs` (AccountSet), `docs/modules.md`.
- `/Users/erik/Code/cservice-api/db/queries/*.sql`: the web's writes (fixtures should cover its write shapes).

### New Files

- `crates/mod-cservice/src/cache/mod.rs`, `cache/records.rs`, `cache/load.rs` (SELECTs), `cache/tests.rs`
- `crates/mod-cservice/src/store/notify.rs`, `crates/mod-cservice/src/sync.rs`, `crates/mod-cservice/src/accounts.rs`
- `docs/mod/cservice-triggers.sql`, `docs/mod/cservice-uninstall.sql`

## Implementation Phases

### Phase 1: Foundation
Records, loads and the cache with `apply` and `CacheChange`.

### Phase 2: Core Implementation
Triggers, LISTEN, notify reloads, reconcile, webnotices; account binding and flags; `users_lastseen` refresh.

### Phase 3: Integration & Polish
Docs, ledger, deviations, the differential run (phase 1 cases again as a regression, plus account flags observed
through the gateway) and a milestone stage for the web-to-X sync.

## Team Members

- Phase Builder
  - **Role**: builds the phase 2 tasks in a worktree, TDD with GNUWorld citations; ledger and deviations rows
  - **Agent Type**: builder
- Parity Auditor
  - **Role**: independent read-only audit against GNUWorld and this spec
  - **Agent Type**: reviewer
- Differential Tester
  - **Role**: extends and runs the differential harness and the sync stage against irc-up
  - **Agent Type**: tester
- Final Validator
  - **Role**: runs every check and acceptance criterion
  - **Agent Type**: validator

## Review Policy

- **Review After**: each phase (the whole of phase 2 is audited as one, as phase 1 was, then re-audited after fixes)
- **Fix Loop Trigger**: Critical and Important
- **Max Retries**: 3
- **Skip Review For**: researcher, validator

## Step by Step Tasks

The build environment and conventions are those of the port spec ("Step by Step Tasks" preamble). Every builder
task ends with fmt, clippy `-D warnings`, rustdoc `-D warnings` and nextest passing. Database tests use the phase 1
fixture (`store/testdb.rs`) with GNUWorld's schema plus `doc/cservice.addme.sql` and `tools/cservice-diff/seed.sql`.

### 1. Records and loads
- **Task ID**: cs2-records
- **Depends On**: none
- **Description**: `cache/records.rs` and `cache/load.rs` as in "Records"; the schema check extended.
- **Files**:
  - creates: crates/mod-cservice/src/cache/records.rs
  - creates: crates/mod-cservice/src/cache/load.rs
  - modifies: crates/mod-cservice/src/store/schema.rs
- **Tests**: `cache/tests.rs` (records part): each record loads every column from a row written by GNUWorld's
  INSERT shape and by cservice-api's (`CreateUser`, `CreateChannelForInstantRegistration`, `AddChannelOwner`);
  NULLs read as 0/""; flood_pro unpacking against `setAllFlood` (312-329) for three packed values; Latin-1 text;
  the schema check names a missing `levels.suspend_reason`.
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 2. Cache and changes
- **Task ID**: cs2-cache
- **Depends On**: cs2-records
- **Description**: `cache/mod.rs` as in "Cache", including the `=nick` resolver and runtime-field preservation.
- **Files**:
  - creates: crates/mod-cservice/src/cache/mod.rs
  - creates: crates/mod-cservice/src/cache/tests.rs
  - modifies: crates/mod-cservice/src/lib.rs
- **Tests**: every index; ASCII case rule (`#Foo` = `#foo`, `#a[` ≠ `#a{`); a level of an unheld channel is dropped;
  `registered_ts = 0` gives `ChannelPurged` and removes levels and bans; user removal removes its levels; runtime
  fields survive a reload; duplicate case-folded user names keep the lower id with a warning; each `CacheChange`.
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 3. Triggers
- **Task ID**: cs2-triggers
- **Depends On**: cs2-cache
- **Description**: `store/notify.rs` and the two SQL scripts as in "Triggers".
- **Files**:
  - creates: crates/mod-cservice/src/store/notify.rs
  - creates: docs/mod/cservice-triggers.sql
  - creates: docs/mod/cservice-uninstall.sql
- **Tests**: install is idempotent; each table's insert, update and delete delivers the right payload (a test
  connection LISTENs); a payload never contains row data; a failing `pg_notify` does not abort the writer (test by
  a payload over 8000 bytes forced through a test-only long key, or by a function override in the throwaway
  database); a user without TRIGGER privilege loads with the error logged; the uninstall script leaves no trigger and
  the schema check passes.
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 4. Sync, reconcile and webnotices
- **Task ID**: cs2-sync
- **Depends On**: cs2-triggers
- **Description**: `sync.rs` as in "Sync".
- **Files**:
  - creates: crates/mod-cservice/src/sync.rs
  - modifies: crates/mod-cservice/src/lib.rs
- **Tests**: a web-shaped insert, update and delete of each table reaches the cache through the module's event
  handler; a missed notification is found by the reconcile; `__reconnected__` schedules one reconcile; a malformed
  payload is ignored; webnotices are relayed with GNUWorld's text and deleted, a future row waits; `db_offset` is
  re-measured.
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 5. Accounts and flags
- **Task ID**: cs2-accounts
- **Depends On**: cs2-sync
- **Description**: `accounts.rs` as in "Accounts"; `account.set` in the manifest, grant and docs; `cache_interval`
  kept again.
- **Files**:
  - creates: crates/mod-cservice/src/accounts.rs
  - modifies: crates/mod-cservice/src/lib.rs
  - modifies: crates/mod-cservice/src/config.rs
- **Tests**: binding at init, on connect, on account change; unbinding on quit, kill and user removal; flags sent
  only when different, with GNUWorld's mapping for every mapped flag and none for unmapped ones; a web change of
  `flags` pushes new flags to every bound session; the 24 h `users_lastseen` refresh inserts a missing row and
  updates an existing one; the `=nick` lookup.
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 6. Docs, ledger and deviations
- **Task ID**: cs2-docs
- **Depends On**: cs2-accounts
- **Description**: `docs/mod/cservice.md` (the cache, the triggers and their privilege, the scripts, accounts and
  flags, the grant with `account.set`); the ledger's phase 2 section with a tally; deviations for this phase
  (runtime fields kept, `deleted` ignored as GNUWorld, triggers without privilege, deletions and purges now seen,
  web bans now seen, the empty-fingerprint-table skip of `updateFingerprints` 2899-2913 gone, webnotices relayed on
  notify, `cache_interval` kept with a narrower meaning).
- **Files**:
  - modifies: docs/mod/cservice.md
  - modifies: specs/cservice-parity-ledger.md
  - modifies: specs/cservice-deviations.md
- **Tests**: the grant block in the docs matches `rustworld grant` (existing test).
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 7. Review: phase 2
- **Task ID**: review-cs2
- **Depends On**: cs2-docs
- **Description**: Independent audit of tasks 1-6 against GNUWorld and this spec.
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer
- **Background**: false

### 8. Differential and sync stage
- **Task ID**: cs2-diff
- **Depends On**: review-cs2
- **Description**: Re-run the phase 1 cases (regression). Add a sync stage to `tools/cservice-diff`: change rows in
  copy B the way the web does (psql: a user's flags, a level, a ban, a new channel, a purge, a deleted user) and check
  X2's cache through its log lines or its account flags as seen on the gateway's P10 side (`AC` lines); log in
  alice through ircu3 (account set by the harness) and compare the `AC` flags X and X2 send. Record results in
  `specs/cservice-diff-phase-2.md`.
- **Files**:
  - modifies: tools/cservice-diff/diff.py
  - modifies: tools/cservice-diff/README.md
- **Tests**: the run itself.
- **Assigned To**: Differential Tester
- **Agent Type**: tester
- **Background**: false

### 9. Code Review
- **Task ID**: review-all
- **Depends On**: cs2-records, cs2-cache, cs2-triggers, cs2-sync, cs2-accounts, cs2-docs, cs2-diff
- **Description**: Re-audit after fixes; report by severity.
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer

### 10. Final Validation
- **Task ID**: validate-all
- **Depends On**: review-all
- **Description**: Run all validation commands, verify every acceptance criterion is met.
- **Assigned To**: Final Validator
- **Agent Type**: validator

## Documentation Requirements

- `docs/mod/cservice.md`: the cache and sync, the triggers (privilege, scripts), accounts and flags, the grant.
- `docs/mod/cservice-triggers.sql`, `docs/mod/cservice-uninstall.sql`.
- Ledger phase 2 section; deviations updated; `specs/cservice-diff-phase-2.md`.

## Acceptance Criteria

- Every row of the cached tables is in memory after load; every insert, update and delete by another writer reaches
  the cache through NOTIFY, or at the latest the reconcile.
- The triggers are installed idempotently, carry keys only, never abort a writer, and the uninstall script removes
  them cleanly; without the privilege the module loads and syncs by reconcile.
- Sessions are bound and unbound as specified; account flags match GNUWorld's mapping and are sent only on change.
- `users_lastseen` refreshes as `cacheExpireUsers` does for long-bound users.
- The phase 1 differential cases still pass; the phase 2 sync stage passes.
- The audit is clean; ledger and deviations complete; fmt, clippy, rustdoc and nextest pass.

## Validation Commands

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`
- `cargo nextest run --workspace` (with `RUSTWORLD_TEST_PG`)
- `python3 -I tools/cservice-diff/diff.py` against the irc-up cservice run

## Cleanup

- Remove the phase 2 worktrees and merged branches.
- Confirm no temporary test databases are left on the test server.
- Stop the X2 daemon started for the differential run (by its pid).

## Notes

- Decisions this phase does not take (each listed for the user): `deleted = 1` handling; what a web purge, a new
  web registration and a deleted user do on the network (phases 3 and 5); the burst/live account rule (phase 3);
  the gline table wipe at start (`loadGlines`, cs.cc 8963-8970, phase 8); `hasFP` always true (cs.cc 1700-1712,
  phase 3).
