---
mode: delegated
complexity: complex
type: feature
playwright: false
frontend-design: false
spec-version: 1
created: 2026-12-23T12:00:00
---

# Plan: port GNUWorld mod.cservice (the channel service X) to RustWorld

## Task Description

Port GNUWorld's `mod.cservice`, the channel service "X" (about 27,500 lines: `cservice.cc` 9,131, about 62 commands
of which SET is 2,034, the `sql*` classes, `cservice_crypt.cc`, `csGline`, `banMatcher`), to RustWorld as a new module
crate `crates/mod-cservice`, at full GNUWorld parity, with every command and feature tested as it is built.

The reference is `/Users/erik/Code/gnuworld/mod.cservice` (newer than `/Users/erik/Code/gnuworld-master`, which only
differs by its older event and logging style; the newer tree wins). The schema is GNUWorld's `doc/cservice.sql`
(plus `cservice.languages.sql`, `cservice.translations.sql`, `cservice.help.sql`, `cservice.config.sql`,
`cservice.update.sql`); the config is `bin/cservice.example.conf` with the keys of
`mod.cservice/cservice_confvars.h`; the compile switches are `mod.cservice/cservice_config.h`. The web/API side that
shares the database is `/Users/erik/Code/cservice-api`.

This spec holds the whole port (decisions, phases, process) and the detailed tasks of **phase 1**. Each later phase
gets its own spec (`specs/YYYY-MM-DD-mod-cservice-phase-<n>.md`) when it is reached, written after a close read of its
GNUWorld code, so its tasks and texts are exact.

## Objective

RustWorld runs X: a pseudo-user on the mesh answering every GNUWorld X command and running every GNUWorld X feature
(logins by command and by SASL, access lists, channel presence and enforcement, bans and G-lines, flood protection,
floating and join limits, staff commands, the judge and channel applications, chanfix's OPLIST, the web-notice
relay, expiry), against GNUWorld's own database, so that GNUWorld's X can be switched off and RustWorld's started on
the same database with no change for users, the web or cservice-api. Every deviation from GNUWorld is decided by the
user and recorded in one file.

## Problem Statement

GNUWorld's X is the last large GNUWorld module the network depends on. Its logic is spread across a 9,000-line
`cservice.cc` with lazy user lookups, partial caches, polling of the database every 180 s that never sees deletions
(and an empty `updateBans` stub), and many compiled-out or dead features. The port must keep every user-visible
behaviour and every database effect identical, because the web and cservice-api share the same tables, while
fixing the sync gaps.

## Solution Approach

### Decisions agreed with the user (2026-12-23)

1. **Schema**: GNUWorld's existing cservice schema, unchanged. RustWorld never creates or alters GNUWorld's tables or
   columns, except `channels.channel_mode`, widened to `VARCHAR(52)` (specs/cservice-deviations.md V10, the user's
   decision of 2026-12-29). Its own additions are new objects in a schema `rustworld_cservice` (the notify triggers and their
   functions), with a migration that drops them again. At load the module checks that every table and column it uses
   exists and refuses to load naming the first missing one.
2. **Cache everything** in memory (about 10,000 users): users, channels, levels, bans, fingerprints, `ip_restrict`,
   `noreg`, `whitelist`, glines, translations, help, `variables`. The database stays the truth: a write goes to the
   database first and updates the cache only on success.
3. **Web sync by LISTEN/NOTIFY**: triggers on insert, update and delete of the cached tables (`users`, `channels`,
   `levels`, `bans`, `users_fingerprints`, `ip_restrict`, `noreg`, `whitelist`, `glines`, `pending`, `supporters`) and
   on insert into `webnotices` call `pg_notify` with the table, the operation and the row's key; X listens (the core's
   `DbNotify`) and reloads the row. A full reconcile runs at start, after every database reconnect and every 10
   minutes. This replaces GNUWorld's 180 s `last_updated` polling (cservice.cc 2622-2870) and the 10 s webnotices poll
   (3039-3074), and covers deletions and web ban changes, which GNUWorld never sees.
4. **Logins**: `/msg X LOGIN` as GNUWorld (salted MD5, the lazily written SCRAM record, TOTP, IP restriction, failed-
   login limits, `user_sec_history`). **SASL included**: PLAIN, EXTERNAL and SCRAM-SHA-256, on two paths: mesh
   clients through ircu3's `[sasl] backend = "service"` (needs a new module-agnostic `sasl.answer` capability in
   RustWorld's core), and ircu2 clients through a gateway relay of `XQ … sasl:` to the member (an ircu3 change,
   requested in phase 11, with SCRAM in the service backend). **Login-on-connect (XQ LOGIN/LOGIN2, `loc_message`) is
   not ported.**
5. **The judge** runs internally (GNUWorld's `USE_INTERNAL_THE_JUDGE`, cservice_config.h:95, the shipped default;
   cservice-api has no judge). Ported in full, with chanfix's `XQ OPLIST` exchange and `pending_chanfix_scores`
   (inert while `chanfix_servername` is unset).
6. **Ported behind their own config switches, off by default as in GNUWorld's build**: TOTP (`enable_totp`), HELLO
   (`ALLOW_HELLO`), SET MAXLOGINS (`USE_SETMAXLOGINS`, key `allow_set_maxlogins`), SET TOTP (the commented-out option, SETCommand.cc
   349-435, key `allow_irc_totp`, which also needs `enable_totp`; phase 1 named it `allow_set_totp`, renamed on the
   user's decision of 2026-12-29, D15).
   **Ported unconditionally**: NEWPASS as the full command (the `USE_NEWPASS` body), VERIFY's coder-role answers
   (the commented-out block VERIFYCommand.cc 157-200).
7. **Not ported**: W / The Return (`THERETURN_ENABLED`), SEARCH and SET KEYWORDS (both dropped), NOTE/NOTES with SET
   NONOTES and the notes count at login, OPERJOIN/OPERPART, RANDOM, QUOTE, the NOVOICE flag, the per-channel SET
   WELCOME (`welcome_newchan_message` is ported), `GLINE_ON_FLOODPRO`, AI.cc, the file-based admin and command logs,
   config keys nothing reads, login-on-connect.
8. **Bugs**: a clear GNUWorld bug (the code shows a different intent: a wrong query, a stub, a crash, a leak) is fixed
   and logged as "fixed, awaiting the user" in the deviations file and the ledger, and listed to the user at each
   phase end, who may reverse it. A behaviour that only looks odd but may be relied on is ported as GNUWorld has it
   and listed the same way. Known so far: `checkReviews`' uncorrelated `NOT EXISTS` (cservice.cc ~3999); deletions
   not seen by the sync and the empty `updateBans` (fixed by decision 3).
9. **Every deviation from GNUWorld goes in `specs/cservice-deviations.md`**: GNUWorld file:line, what RustWorld does,
   why, and its status (agreed by the user with the date, or fixed awaiting the user), kept current at the end of
   every phase. The parity ledger keeps its rows as well.

### Process for every phase (as for ccontrol, dronescan and ddd)

1. The phase's spec is written after a close read of its GNUWorld code.
2. A builder builds it in a worktree (branch `feat/cservice-phase-<n>`), TDD, citing GNUWorld lines in tests and
   adding the phase's rows to `specs/cservice-parity-ledger.md` (GNUWorld file:line, behaviour, port, test, status).
3. An independent read-only reviewer audits the phase against GNUWorld line by line: texts, levels, arithmetic,
   database effects. Findings go back to the builder.
4. **Testing, three layers**:
   - unit tests with GNUWorld citations, run against PostgreSQL loaded with GNUWorld's real schema and its
     languages, translations and help data;
   - a scripted **differential run** on irc-up: GNUWorld's X on the P10 side, RustWorld's X under the nick `X2` on
     the mesh, each on its own copy of one seeded database; the script sends both the same commands as users at
     several access levels and compares the replies, the network effects (modes, kicks, bans, G-lines) and the
     database rows changed. Each phase adds its commands and features to the script;
   - **milestone** stages against irc-up for the network-facing behaviour.
5. The phase merges to RustWorld's main only when all three layers pass and the audit is clean. Its deviations and
   bug fixes are listed to the user.

### Architecture

- `crates/mod-cservice`, kind `cservice`, registered in `crates/rustworld/src/modules.rs` (the built-in registry);
  pseudo-user `X` (configurable nick, ident, host, real name, user modes). It may share a RustWorld instance with
  other modules; it answers no registration checks.
- Its database: its own `[core.database]` pool to GNUWorld's cservice database. Migrations only in schema
  `rustworld_cservice` (phase 2 on), never touching GNUWorld's tables.
- Core additions (module-agnostic): `sasl.answer` (phase 11). Everything else X needs the core already offers:
  `account.set`, burst joins and modes, G-lines, LISTEN (`DbNotify`), `query.answer`, `account_id`.
- Time: GNUWorld takes timestamps from the database server's clock through an offset (`dbTimeOffset`); the port does
  the same.
- Passwords: GNUWorld's salted MD5 (`CryptPass`, cservice.cc ~8888; `isPasswordRight` ~6654) and SCRAM-SHA-256
  (`cservice_crypt.cc`, iterations 4096, salt 16), byte for byte, tested against hashes written by GNUWorld and by
  cservice-api.

### Risks

- Two writers on one database (X and the web): the database is the truth; the triggers and the reconcile keep the
  cache current; in the differential runs each X has its own database copy.
- Cutover: RustWorld's and GNUWorld's X cannot both be on the network (same nick and channels). The phase 13 cutover
  guide: stop GNUWorld's X; switch ircu3 servers' SASL backend to `service` one by one; start RustWorld's X on the
  same database. Rollback is the reverse. Until then, testing runs only on irc-up and the dev network.
- Size: SET and `getEffectiveAccessLevel` are the hardest parts and get their own phases; a phase too big to audit
  well is split.

## Relevant Files

- `/Users/erik/Code/gnuworld/mod.cservice/` — the reference source (see Task Description).
- `/Users/erik/Code/gnuworld/bin/cservice.example.conf` — config keys and example values.
- `/Users/erik/Code/gnuworld/doc/cservice*.sql` — the schema and its data (languages, translations, help, config).
- `/Users/erik/Code/cservice-api/` — the web/API sharing the database (`db/queries/*.sql`, `internal/irc/`).
- `crates/mod-ccontrol/`, `crates/mod-dronescan/` — RustWorld's modules to follow for structure: config, store, command
  framework (`Tokens`, gate, flood points, audit), log channels, metrics, `save_state`.
- `docs/modules.md`, `docs/config.md`, `docs/logging.md` — the module API, `[core.database]`, `[core.log]`.
- `specs/2026-12-19-dronescan-parity.md` — the parity process this port follows.
- `crates/rustworld/src/modules.rs` — the built-in registry.

### New Files

- `crates/mod-cservice/` — the module crate.
- `specs/cservice-deviations.md` — every deviation from GNUWorld (created by this spec, kept current).
- `specs/cservice-parity-ledger.md` — the parity ledger, one section per phase.
- `docs/mod/cservice.md` — the module's documentation.
- `examples/modules/cservice.toml` — the example config.
- `tools/cservice-diff/` — the differential run's script and its seed data.

## Implementation Phases

Each phase below gets its own spec when reached; phase 1's tasks are detailed in this spec.

### Phase 1: crate, config, texts and command dispatch
The crate skeleton and its registration; the config (every GNUWorld key that is kept, with GNUWorld's defaults); the
database pool and the load-time schema check; `variables`, `languages`, `translations` and `help` loaded into
memory with GNUWorld's lookup (`getResponse`, cservice.cc 2064-2105, `loadTranslationTable` 2106, `loadHelpTable`
2049); the pseudo-user; command dispatch as `OnPrivateMessage` (761 on): the command table with GNUWorld's flood
costs, secure-only commands, input and output flood points, ignores (504-760), the "unknown command" answer; HELP,
MOTD (`rehashMOTD` 2137), SHOWCOMMANDS (level 0 view; the per-level view in phase 4) and SHOWIGNORE; the deviations
file, the ledger and the differential harness's first stage.

### Phase 2: cache, sync and accounts
The full in-memory cache of users, channels, levels, bans, fingerprints, `ip_restrict`, `noreg`, `whitelist`,
glines; the `rustworld_cservice` migration with the notify triggers and its drop migration; LISTEN and row reloads;
the reconcile (start, reconnect, every 10 minutes); network clients bound to their accounts (OnNick/OnAccount/exit,
the `=nick` lookup); account flags pushed (`sendAccountFlags`, cservice.cc 9082-9125); `users_lastseen`.

### Phase 3: LOGIN and accounts
LOGIN (`authenticateUser` 7025, `processAuthentication` 7223, `doCommonAuth` 8379): login delay, failed-login caps,
global suspend, fingerprints and CERTONLY, TOTP (switch), passwords and the lazy SCRAM record, IP restriction
(1640-1870, `IPR_DEFAULT_REJECT`), `user_sec_history`, the multi-login warning; NEWPASS (full), SUSPENDME, HELLO
(switch).

### Phase 4: access computation and read commands
`getEffectiveAccessLevel` (1936) with the admin tiers (`getAdminAccessLevel` 1868, `getCoderAccessLevel` 1907),
FORCE/UNFORCE; SHOWCOMMANDS per level; ACCESS, CHANINFO/INFO, STATUS, ISREG, VERIFY (with the coder-role answers).

### Phase 5: channel presence and op commands
`BurstChannels` (414), `doTheRightThing` (4739), the reop timer, `handleChannelJoin` (4804: auto-op and auto-voice,
welcome), mode enforcement (`OnChannelModeO` 4180, `OnChannelModeV` 4120), idle parting; OP, DEOP, VOICE, DEVOICE,
INVITE, TOPIC, MODE, KICK, CLEARMODE, JOIN, PART.

### Phase 6: access-list commands
ADDUSER, REMUSER, MODINFO, SUSPEND, UNSUSPEND, ADDCOMMENT.

### Phase 7: SET
SET's channel and user options (SETCommand.cc), split into sub-tasks by option group; MAXLOGINS and TOTP behind their
switches; the flood, take and limit options in phase 9; KEYWORDS, NONOTES, NOVOICE and WELCOME not ported.

### Phase 8: bans, G-lines and the whitelist
BAN, UNBAN, BANLIST, LBANLIST; `banMatcher`; enforcement on join and on burst; `expireBans`, `expireSuspends`; G-lines
(`csGline`, `doInternalGline`, OnGline/OnRemGline mirroring, `expireGlines`); WHITELIST.

### Phase 9: flood protection and limits
Channel flood protection (messages, notices, CTCPs, parts: cservice.cc 1068-1304), MASSDEOPPRO, NOTAKE, the floating
limit (`updateLimits` 5171) and the join limit (5225-5400 with its lift timer), with their SET options, moved from
phase 7: FLOODPRO, FLOODPROGLINE, MSGFLOOD (MESSAGEFLOOD, PRIVMSGFLOOD), NOTICEFLOOD, CTCPFLOOD, FLOODPERIOD
(FLOODPRD), REPEATFLOOD (REPFLOOD), MASSDEOPPRO, NOTAKE, TAKEREVENGE, JOINLIM, JOINMAX, JOINMODE, JOINPERIOD, FLOATLIM,
FLOATMARGIN, FLOATPERIOD, FLOATGRACE, FLOATMAX (SETCommand.cc 998-1303, 1431-1457, 1661-2027; until then answered as
an unknown option, V2).

### Phase 10: staff commands and logs
REGISTER (`sqlRegisterChannel` 3398), PURGE, REMOVEALL, SCANHOST, SCANUNAME, SCANEMAIL, REMIGNORE, SAY, DO,
SERVNOTICE, REHASH, SHUTDOWN, STATS; CERT; `adminlog` and `channellog` writers. QUOTE not ported.

### Phase 11: SASL and XQ
The core's `sasl.answer` capability; PLAIN, EXTERNAL and SCRAM-SHA-256 (`doXQSASL` 7467, `cservice_crypt.cc`) on the
mesh service backend and on the P10 relay; XQ ISUSER and ISCHAN (7963); the ircu3 requests (P10 `XQ sasl:` relay to
the member, SCRAM in the service backend).

### Phase 12: the judge and channel applications
SUPPORT; `checkIncomings`, `checkValidUsersAndChannelsState`, `checkNewIncomings`, `loadPendingChannelList`,
`checkTrafficPass`, `checkObjections`, `checkAccepts`, `checkReviews`, `cleanUpReviews`, `cleanUpPendings`
(3624-4100, 6019-6330); join traffic counting; the pending notification timer; chanfix's `XQ OPLIST`; the webnotices
relay (by NOTIFY); `ExpireUsers` and `wipeUser` (2525-2579).

### Phase 13: operations, docs and cutover
Metrics (as the other modules), cache upkeep, `save_state` across hot upgrades, the full docs, the cutover and rollback
guide, a final differential run over every command and a milestone over every network feature.

## Team Members

- Phase Builder
  - **Role**: builds each phase-1 task in a worktree, TDD, citing GNUWorld lines; adds ledger and deviations rows
  - **Agent Type**: builder
- Parity Auditor
  - **Role**: independent read-only review of each task and of the whole phase against GNUWorld's source, line by line
  - **Agent Type**: reviewer
- Differential Tester
  - **Role**: builds the differential harness's first stage and runs it against GNUWorld's X on irc-up
  - **Agent Type**: tester
- Final Validator
  - **Role**: runs every check and verifies every acceptance criterion of phase 1
  - **Agent Type**: validator

## Review Policy

- **Review After**: each task
- **Fix Loop Trigger**: Critical and Important
- **Max Retries**: 3
- **Skip Review For**: researcher, validator

## Step by Step Tasks

Build environment for every task (the shared target directory and the shared test database):
`CARGO_TARGET_DIR=/Users/erik/Code/rustworld/target CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 RUSTWORLD_TEST_PG=postgres://rw:rw@127.0.0.1:55432/rw`;
run `touch Cargo.toml crates/rustworld/build.rs crates/*/src/lib.rs` before each build. Conventions: no
unwrap/expect outside tests; clippy.toml forbids HashMap, HashSet, Instant::now and SystemTime::now; files under
about 800 lines; GNUWorld's texts word for word. Commits: `git -c user.name=MrIron -c user.email=mriron@undernet.org
commit`, plain messages, no attribution trailer, never a link to a Claude session. Every task is checked with
`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` and `cargo nextest run --workspace`.

### 1. Crate skeleton and config
- **Task ID**: cs-config
- **Depends On**: none
- **Description**:
  - Create `crates/mod-cservice` (package `rustworld-mod-cservice`, kind `"cservice"`), add it to the workspace and
    register its factory in `crates/rustworld/src/modules.rs` (built-in registry), following `crates/mod-ccontrol`.
  - Config (`src/config.rs`, `deny_unknown_fields`): every key of `mod.cservice/cservice_confvars.h` that a kept
    feature reads, with the example's values of `bin/cservice.example.conf` as defaults where GNUWorld has no in-code
    default, durations as strings; the pseudo-user (`nick` default `"X"`, `ident`, `host`, `realname`, `umodes`); the
    compile switches decided as config keys, off by default: `enable_totp`, `allow_hello`, `allow_set_maxlogins`,
    `allow_set_totp` (renamed `allow_irc_totp` in phase 7, D15). Keys of features not ported (`w_server`, `w_nick`,
    `loc_message`, `max_notes`, `note_duration`, `note_limit`, `admin_logfile`, `command_logfile`) are refused as
    unknown keys. Each key's doc comment cites its GNUWorld key and line.
  - The `[core.database]` pool is required: the module fails to load without it, naming the key.
- **Files**:
  - creates: crates/mod-cservice/Cargo.toml
  - creates: crates/mod-cservice/src/lib.rs
  - creates: crates/mod-cservice/src/config.rs
  - modifies: Cargo.toml
  - modifies: crates/rustworld/Cargo.toml
  - modifies: crates/rustworld/src/modules.rs
- **Tests**: `crates/mod-cservice/src/config/tests.rs` (or `#[cfg(test)]` in config.rs): defaults equal the example
  config's values; each switch defaults off; an unported key is refused naming it; a missing `[core.database]` fails
  the load naming `core.database`; the factory is registered (`rustworld::modules` registry test lists `cservice`).
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 2. Review: crate skeleton and config
- **Task ID**: review-cs-config
- **Depends On**: cs-config
- **Description**: Audit the config against `cservice_confvars.h`, `cservice.example.conf` and the decisions (kept,
  switched, refused keys); check the registration and conventions.
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer
- **Background**: false

### 3. Schema check and texts store
- **Task ID**: cs-texts
- **Depends On**: review-cs-config
- **Description**:
  - `src/store/schema.rs`: at load, check that the tables and columns phase 1 uses exist (`variables`, `languages`,
    `translations`, `help`; later phases extend the list) in the pool's database; refuse to load naming the first
    missing table or column. Never create or alter them.
  - `src/store/texts.rs`: load `variables`, `languages`, `translations` and `help` into memory, as
    `loadTranslationTable` (cservice.cc 2106) and `loadHelpTable` (2049) do; `response(user_language, id, default)`
    as `getResponse` (2064-2105), including its fallback to English and to the given default text, and its `%s`
    handling; reload on REHASH (later phase) through one function.
  - Test fixture: a helper that creates a temporary database and loads GNUWorld's `doc/cservice.sql`,
    `cservice.languages.sql`, `cservice.translations.sql` and `cservice.help.sql` (read from
    `/Users/erik/Code/gnuworld/doc` through an env var `CSERVICE_SQL_DIR`, default that path; tests needing it are
    skipped with a note when the files or `RUSTWORLD_TEST_PG` are missing).
- **Files**:
  - creates: crates/mod-cservice/src/store/mod.rs
  - creates: crates/mod-cservice/src/store/schema.rs
  - creates: crates/mod-cservice/src/store/texts.rs
- **Tests**: `crates/mod-cservice/src/store/tests.rs`: the schema check passes on GNUWorld's schema and names a
  dropped column; translations load with GNUWorld's counts; `response` for an existing id in a user's language, a
  missing translation (English fallback), a missing id (the default text), as getResponse does (cite 2064-2105);
  help lookup by topic and language.
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 4. Review: schema check and texts store
- **Task ID**: review-cs-texts
- **Depends On**: cs-texts
- **Description**: Audit against cservice.cc 2049-2137 and the schema; confirm nothing writes or alters GNUWorld's
  tables.
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer
- **Background**: false

### 5. Command dispatch, flood and ignores
- **Task ID**: cs-dispatch
- **Depends On**: review-cs-texts
- **Description**:
  - `src/dispatch.rs`: the command table as GNUWorld's registration (cservice.cc 181-296) for the commands this port
    keeps, each with its flood cost and its secure-only flag; dispatch as `OnPrivateMessage` (761 on): the tokenizer,
    the command word case-insensitively, secure-only commands refused on a non-secure path with GNUWorld's text, an
    unknown command costing GNUWorld's points and answered with its text; commands of later phases answered as
    GNUWorld answers an unknown command until their phase lands.
  - `src/flood.rs`: input flood points per client and per IP and the ignore state (cservice.cc 504-760:
    `isIgnored` 560, `setIgnored` 571, the IP flood map), output flood by bytes (`output_flood`), `flood_duration`,
    the admin exemption (left to phase 4's access computation: a hook returning level 0 until then), with GNUWorld's
    texts and timings.
- **Files**:
  - creates: crates/mod-cservice/src/dispatch.rs
  - creates: crates/mod-cservice/src/flood.rs
  - modifies: crates/mod-cservice/src/lib.rs
- **Tests**: `crates/mod-cservice/src/dispatch/tests.rs` and `src/flood/tests.rs`: each kept command's flood cost
  (table test against cservice.cc 181-296); secure-only refusal; unknown command text and cost; a client over
  `input_flood` ignored for `flood_duration` with GNUWorld's notice, then let through after; per-IP flood; output
  flood by bytes.
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 6. Review: dispatch, flood and ignores
- **Task ID**: review-cs-dispatch
- **Depends On**: cs-dispatch
- **Description**: Audit against cservice.cc 504-900 and the registration table: costs, texts, timings, order of
  checks.
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer
- **Background**: false

### 7. HELP, MOTD, SHOWCOMMANDS, SHOWIGNORE
- **Task ID**: cs-info-commands
- **Depends On**: review-cs-dispatch
- **Description**:
  - HELP (HELPCommand.cc), MOTD (MOTDCommand.cc, `rehashMOTD` cservice.cc 2137: the MOTD from the file GNUWorld
    reads, its config key), SHOWCOMMANDS (SHOWCOMMANDSCommand.cc; the level-0 view, the per-level and per-channel
    view lands in phase 4; without NOTE, OPERJOIN, OPERPART, RANDOM, SEARCH, QUOTE and W in its lists),
    SHOWIGNORE (SHOWIGNORECommand.cc), each with GNUWorld's texts through the translations.
- **Files**:
  - creates: crates/mod-cservice/src/commands/mod.rs
  - creates: crates/mod-cservice/src/commands/info.rs
- **Tests**: `crates/mod-cservice/src/commands/tests.rs`: each command's replies word for word against the loaded
  translations and help (cite the command file lines); SHOWCOMMANDS' level-0 list without the dropped commands;
  SHOWIGNORE with and without ignored clients; MOTD from a file and when missing.
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 8. Review: info commands
- **Task ID**: review-cs-info-commands
- **Depends On**: cs-info-commands
- **Description**: Audit HELP, MOTD, SHOWCOMMANDS and SHOWIGNORE against their GNUWorld sources.
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer
- **Background**: false

### 9. Pseudo-user, grant, example config and docs skeleton
- **Task ID**: cs-presence-docs
- **Depends On**: review-cs-info-commands
- **Description**:
  - The manifest: pseudo-user presence, scopes for phase 1 (`pseudo`), `NetworkNeeds` notes; `rustworld grant`
    prints the block. `examples/modules/cservice.toml` (every key, commented as the other examples) and a disabled
    `[[module]]` entry in `examples/rustworld.toml`.
  - `docs/mod/cservice.md`: setup, the database (GNUWorld's schema, unchanged), the config, the commands of phase 1,
    and a link to `specs/cservice-deviations.md`.
  - `specs/cservice-parity-ledger.md`: the phase 1 section with a row per ported behaviour of tasks 1-7 (GNUWorld
    file:line, behaviour, port, test, status) and a tally.
- **Files**:
  - modifies: crates/mod-cservice/src/lib.rs
  - creates: examples/modules/cservice.toml
  - modifies: examples/rustworld.toml
  - creates: docs/mod/cservice.md
  - creates: specs/cservice-parity-ledger.md
- **Tests**: the grant block in `docs/mod/cservice.md` checked against `rustworld grant` output (as the dronescan docs
  test does); the example config parses (`check-config`).
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 10. Review: presence, grant and docs
- **Task ID**: review-cs-presence-docs
- **Depends On**: cs-presence-docs
- **Description**: Audit the manifest, the grant, the example config and the ledger rows against the code and
  GNUWorld.
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer
- **Background**: false

### 11. Differential harness, first stage
- **Task ID**: cs-diff-harness
- **Depends On**: review-cs-presence-docs
- **Description**:
  - `tools/cservice-diff/`: a script (Python 3, no packages, as `rustworld-ddd/tools/differential`) that connects
    clients to irc-up, logs in users at several access levels where the phase allows (phase 1: none, an IRC
    operator), sends the same commands to `X` (GNUWorld, on the P10 side) and `X2` (RustWorld), normalises nicks and
    compares the replies line by line; a seed SQL (accounts admin, alice, bob, carol; a few channels and levels) and a
    README with how to load it into two database copies. Phase 1's cases: HELP (all topics), MOTD, SHOWCOMMANDS,
    SHOWIGNORE, an unknown command, a secure-only command on a plain path, input flood to the ignore and back.
  - Running it needs irc-up with GNUWorld's cservice on the P10 side and RustWorld's X2 linked: the orchestrator asks
    the ircu3 session (cross-session message to "Ircu2 Docker mesh test harness") for that run and its connection
    details before this task runs.
  - Record the run's results in `specs/cservice-diff-phase-1.md` (cases, same/different, each difference explained:
    a bug, or a deviation in `specs/cservice-deviations.md`).
- **Files**:
  - creates: tools/cservice-diff/diff.py
  - creates: tools/cservice-diff/seed.sql
  - creates: tools/cservice-diff/README.md
- **Tests**: the run itself (every phase 1 case same, or each difference listed and explained in
  `specs/cservice-diff-phase-1.md`).
- **Assigned To**: Differential Tester
- **Agent Type**: tester
- **Background**: false

### 12. Code Review
- **Task ID**: review-all
- **Depends On**: cs-config, cs-texts, cs-dispatch, cs-info-commands, cs-presence-docs, cs-diff-harness
- **Description**: Independent audit of the whole of phase 1 against GNUWorld's source and the decisions: parity of
  texts, costs and timings; nothing writes or alters GNUWorld's tables; conventions; the ledger and the deviations
  file complete. Report issues by severity (Critical, Important, Minor).
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer

### 13. Final Validation
- **Task ID**: validate-all
- **Depends On**: review-all
- **Description**: Run all validation commands, verify every acceptance criterion is met.
- **Assigned To**: Final Validator
- **Agent Type**: validator

## Documentation Requirements

- `docs/mod/cservice.md`: setup (the pool to GNUWorld's database, the schema left unchanged), the config table with
  every key (GNUWorld key, default, meaning), the switches, the phase 1 commands, the grant block, a link to the
  deviations file.
- `examples/modules/cservice.toml` and the `[[module]]` entry in `examples/rustworld.toml`.
- `specs/cservice-parity-ledger.md` phase 1 section; `specs/cservice-deviations.md` updated with every deviation phase
  1 introduces.
- `tools/cservice-diff/README.md`; `specs/cservice-diff-phase-1.md` with the run's results.
- README's module list mentions mod.cservice (in progress).

## Acceptance Criteria

- The module loads against a database with GNUWorld's schema and refuses to load, naming the item, when a needed
  table or column is missing or `[core.database]` is not set; it never creates or alters GNUWorld's tables.
- Config: every kept key with GNUWorld's defaults; the four switches off by default; unported keys refused.
- Translations, help and variables load; `response()` behaves as `getResponse` in every case tested.
- Dispatch: GNUWorld's flood costs for every kept command, secure-only refusals, the unknown-command answer, input and
  output flood and ignores, with GNUWorld's texts and timings.
- HELP, MOTD, SHOWCOMMANDS (level 0) and SHOWIGNORE answer word for word as GNUWorld.
- The differential run's phase 1 cases are all the same as GNUWorld's X, or each difference is explained and listed.
- `specs/cservice-deviations.md` and `specs/cservice-parity-ledger.md` cover phase 1 completely; the audit is clean.
- fmt, clippy `-D warnings`, rustdoc `-D warnings` and nextest pass.

## Validation Commands

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`
- `cargo nextest run --workspace` (with `RUSTWORLD_TEST_PG` set)
- `cargo nextest run -p rustworld-mod-cservice`
- `target/debug/rustworld check-config --config examples/rustworld.toml` with the cservice entry enabled against a
  test database
- `python3 -I tools/cservice-diff/diff.py --phase 1` against the irc-up run (needs the ircu3 session's run)

## Cleanup

- Remove the worktrees and merged branches of phase 1 (`git worktree remove`, `git branch -d`).
- `cargo clean --profile dev` in RustWorld after the merge if the disk is under 20 GB free (the user's floor).
- Drop the temporary test databases the fixtures create (they are dropped by their guards; check none are left).
- Ask the ircu3 session to tear down the irc-up run used for the differential test once the phase is merged.

## Notes

- Later phases each get a spec in `specs/` before they start; their tasks follow the same build, review, differential
  and milestone pattern.
- The judge's example timings compress a day to an hour (`judge_day_seconds = 3600` in the example); tests use the
  config value, never a hard-coded day.
- cservice-api's README says it is a work in progress; the port must not depend on it for anything X itself does.
- The decisions of this spec were made by the user on 2026-12-23 during planning; any change to them goes through the
  user and is recorded in the deviations file.
