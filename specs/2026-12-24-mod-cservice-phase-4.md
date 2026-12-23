---
mode: delegated
complexity: complex
type: feature
playwright: false
frontend-design: false
spec-version: 1
created: 2026-12-24T12:00:00
---

# Plan: mod.cservice phase 4 — access computation and read commands

## Task Description

Phase 4 of the port planned in `specs/2026-12-23-mod-cservice-port.md` (its decisions and process apply unchanged).
Port GNUWorld's access computation (`getEffectiveAccessLevel`, `getCoderAccessLevel`, FORCE) and the read commands
ACCESS, CHANINFO/INFO, STATUS (with `STATUS *`), ISREG, VERIFY (with the coder-role answers, D16), SHOWCOMMANDS per
level, and the `adminlog` write that phase 3 deferred. GNUWorld reference: `/Users/erik/Code/gnuworld/mod.cservice`
(`cs.cc` = `cservice.cc`). Phases 1-3 are merged (main 72c9f32).

The research for this phase is in the session transcript. Its facts are restated below with citations. Where this
spec and GNUWorld disagree without a deviation row, GNUWorld wins and the builder records the gap.

## Objective

When phase 4 is merged, a logged-in user sees exactly GNUWorld's replies to the commands above for any channel and
user in the cache. The access level used by every later phase (`effective_access_level`) is correct, including
FORCE, suspensions and the `*` rules. Every successful command of an admin writes an `adminlog` row.

## Solution Approach

### Decisions taken for this phase (all in `specs/cservice-deviations.md`, status as given)

- **S1 Soft-deleted levels** — as GNUWorld (this is phase 2's open Q2): `levels.deleted` is not read, except where
  GNUWorld reads it (INFO's auto-invite query, `deleted = 0`).
- **S2 The "L" in ACCESS** (`userStatusFlags`, cs.cc 4104-4118, "in GNUWorld's user cache") — deviation, to confirm.
  Under D1 every user is cached, so the port prints "L" for a user who is logged in now (has a bound session), the
  nearest meaning left.
- **S3 FORCE lifetime** — as GNUWorld. Memory only. `on_cache_timer` clears every channel's force map each
  `cache_interval` (cs.cc 2440-2480, with the DEBUG line). Kept across row reloads (Q1). Not saved over a hot reload
  until phase 13.
- **S4 VERIFY coder roles** (D16; the block VERIFYCommand.cc 157-200 is commented out and dead because of line
  102's `cLevel = 0`) — deviation, to confirm. Ported with the levels.h constants as thresholds:
  - Coder-Com Representative: 1-199.
  - Contributer (sic, as the data): 200-399.
  - Developer: 400-498.
  - Senior: 499 and above.

  The level is `effective_access_level(user, coder channel, notify = false)`, as the commented code does. Admin
  answers come first and return, as written. The commented conditions (an unreachable contributor band, 499 unused)
  are recorded as the GNUWorld bug behind this choice.
- **S5 Missing coder channel** — as R10: log an ERROR once, level 0 (GNUWorld exits).
- **S6 adminlog** — as GNUWorld: every command whose handler returns true, from a session bound before the call,
  whose user has `admin_access_level(verify = false) > 0` after it. LOGIN, NEWPASS and SUSPENDME are excluded. The
  row is (user_id, upper-cased command, the args joined by single spaces, `now_db`, real `nick!ident@host`). It is
  independent of `log_commands`. Args or issue_by over 255 bytes are cut at a character boundary — fixed, awaiting
  the user (GNUWorld's INSERT fails and the row is lost).
- **S7 STATUS `*`** (`doCoderStats`, cs.cc 6712-6893) — deviation, to confirm. Ported line by line with RustWorld
  equivalents. The user-cache hit-rate and memory lines are dropped (no equivalent). Percentages with a zero
  denominator print 0.00%. The `variables` dump is sorted by name.
- **S8 CHANINFO's application branch** (pending/supporters/objections, CHANINFOCommand.cc 468-684) — later, phase 12
  with the judge. Until then an unregistered channel gets id 7 and, for admins, the purge-history lines.
- **S9 Format-string passthrough** — fixed, awaiting the user. The purge history, the supporter list and the
  USERFLAGS line are sent as written (GNUWorld passes them as printf formats). The welcome line prints
  "WELCOME for <channel> is: <text>", which is id 207's evident intent. GNUWorld passes one argument to two `%s`.
- **S10 Time** —
  - (a) ACCESS's "Expires in" is computed exactly: fixed, awaiting the user. GNUWorld is off by the DB clock offset.
  - (b) `ctime` lines are in UTC: deviation, to confirm.
  - (c) Users with no `users_lastseen` row stay omitted from ACCESS and CHANINFO's owner list: as GNUWorld, to ask.
  - (d) INFO's suspension time with no userlog row prints "Never": fixed, awaiting the user (GNUWorld prints an
    uninitialised value).
  - `prettyDuration` uses the local clock and `now_db` is used for suspension tests, as GNUWorld.
- **S11 Order** — technical. Equal access levels are ordered by user name (GNUWorld leaves ties unordered).
- **S12 Kept as GNUWorld** (rows, to ask):
  - ACCESS prints "more than 15" at exactly 15;
  - `ACCESS #chan` alone is a usage error;
  - only `st[2]` is the pattern;
  - STATUS prints NOVOICE (D17) and the unclosed NOTAKE parenthesis;
  - SHOWCOMMANDS lists GNUWorld's commands whole, including unported ones;
  - FORCE keeps the first entry on a second FORCE;
  - UNFORCE reports the current admin level, not the stored one;
  - channellog uses the displayed host;
  - "LAST SEEN: Never ago.".

### Helpers (`src/access.rs`, `src/text.rs` or similar)

- `coder_access_level(user)` (cs.cc 1907-1927) and `is_forced(chan, user)` (1401-1411).
- `effective_access_level(user, chan, notify, now_db)` (cs.cc 1936-2008), in this exact order:
  1. global suspend: notice all sessions "Your account has been suspended." if notify, 0;
  2. forced level;
  3. no level row: 0;
  4. suspended channel: notice "The channel %s has been suspended by a cservice administrator.", 0;
  5. suspended level: notice "Your access on %s has been suspended.", 0;
  6. on `*`, `admin_access_level`;
  7. otherwise `access`.

  The notices are hard-coded English, go to every bound session through `notice_all_authed`, and are sent on every
  notify call.
- `pretty_duration(ts, now)` (libgnuworld/misc.cc 521-537): 0 is "Never", otherwise `%i day%s, %02d:%02d:%02d`
  counted from the timestamp, negative values as GNUWorld.
- The ircu `match` for ACCESS patterns (libgnuworld/match.cc): check `rustworld_util::glob_match`'s casemapping
  against rfc1459 (`[\]^` ↔ `{|}~`) and the IP-block case. Add a variant if it differs.
- `output_channel_accesses(user, min)` (cs.cc 8836-8883): auto-invite levels in bold, flushed at 450, always one
  final line.
- A channel mode-string renderer as `Channel::getModeString` (src/Channel.cc 467-526): letter order, key in clear,
  limit, A/U.
- `write_channel_log(chan, session, event, message)` (cs.cc 5888-5906), `last_channel_event` (5911-5935),
  `user_last_event` (sqlUser.cc 302-322), `users_lastseen` reads on demand (sqlUser.cc 207-285).
- Core: a hidden-host formatter that gives `<account>.<hidden_host>` for a client that is not +x. INFO needs it
  (CHANINFOCommand.cc ~290). Put it beside `rustworld_core::query::displayed_host`.

### Commands

Port each exactly as in GNUWorld (FORCECommand.cc, UNFORCECommand.cc, ACCESSCommand.cc, CHANINFOCommand.cc,
STATUSCommand.cc, ISREGCommand.cc, VERIFYCommand.cc, SHOWCOMMANDSCommand.cc). Use the response ids, usage texts,
return values (they decide the adminlog row) and branch order. The research's sections 2-9 list them; the builder
re-reads the sources.

Points to get right:
- **ACCESS**
  - The option scan covers every word, and options 3-6 never reset the scan type.
  - `-all` is for admins only.
  - The min and max values are compared as unsigned against 1000.
  - `=nick` is resolved to the account.
  - The history search reads `channels` and `levels` from the DB directly for admins, including purged channels.
  - The VOICE/OP/None filter rules.
  - The cut at 15 and the end lines.
- **CHANINFO and INFO**
  - The handler is shared, and the branch is taken by whether `#` appears anywhere in the argument.
  - The user branch: the flags line and its gating, the invisible user, the id 1 and 42 lines, the session masks
    with hidden hosts below 800, the admin comments (userlog event 5, limit 3), the fraud line, the suspension and
    unsuspension reasons with the "[Web]: " rewrite, e-mail, last hostmask and IP, channel accesses (500 for opers),
    and `get_linked_users()` at 800+. A missing function is skipped silently.
  - The channel branch: the owners at 500, SPECIAL stops non-admins, the description, the suspension reason from
    channellog event 19, comments, keywords, URL, welcome (S9) and TEMP.
- **STATUS**
  - The `*` path (S7).
  - The level test.
  - The member and op counts.
  - The mode line at 200+.
  - The flags in GNUWorld's order and gating.
  - FLOODPRO, FLOATLIM, JOINLIM and the active join mode.
  - USERFLAGS.
  - The Auth list flushed at 400.
  - The force list for admins.
- **VERIFY**
  - No login is needed.
  - `+k` gives the service-bot answer.
  - The IRC operator texts.
  - The admin bands 1-500, 501-949 and 950-1000, plus alumni.
  - Then S4.
- **SHOWCOMMANDS**: the level lines in GNUWorld's order and wording, then the level-0 line without `motd` (D19), and
  the oper line.
- **FORCE and UNFORCE**: admin level 1 or more; `#` checked by FORCE only; NOFORCE below 1000; the relay line; the
  `EV_FORCE` channellog row.

### Schema check

Add `adminlog` (user_id, cmd, args, timestamp, issue_by) and `channellog` (ts, channelid, event, message,
last_updated). Warn, without failing, when the `get_linked_users` function is missing.

## Relevant Files

- The port spec, `specs/2026-12-24-mod-cservice-phase-3.md`, deviations, ledger.
- `crates/mod-cservice/src/{access.rs,dispatch.rs,lib.rs,commands/info.rs,auth/common.rs,cache/*,store/*}`.
- GNUWorld: `cservice.cc` 761-909, 1401-2022, 2440-2480, 2955-2960, 4104-4118, 5888-5935, 6555-6580, 6712-6893,
  8836-8883; the eight command files; `levels.h`, `responses.h`, `cservice_config.h`, `sqlUser.cc`, `sqlChannel.cc`;
  `libgnuworld/misc.cc`, `libgnuworld/match.cc`, `src/Channel.cc`; `doc/cservice.translations.sql`,
  `doc/cservice.sql`, `doc/cservice.update.sql`.
- Core: `crates/core/src/query.rs` (displayed_host).

### New Files

- `crates/mod-cservice/src/commands/{access.rs,chaninfo.rs,status.rs,verify.rs,force.rs}` (split as the 800-line
  rule needs), `src/text/` helpers if needed, `src/store/logs.rs` (adminlog, channellog, userlog reads).

## Team Members

- Phase Builder — **Agent Type**: builder.
- Parity Auditor — **Agent Type**: reviewer.
- Differential Tester — **Agent Type**: tester.
- Final Validator — **Agent Type**: validator.

## Review Policy

- **Review After**: the whole phase, then a re-audit after fixes
- **Fix Loop Trigger**: Critical and Important
- **Max Retries**: 3
- **Skip Review For**: researcher, validator

## Step by Step Tasks

Build environment and conventions as in the port spec. Every builder task ends with fmt, clippy `-D warnings`,
rustdoc `-D warnings` and nextest passing with `RUSTWORLD_TEST_PG` set. No test database or role is left behind.
Unit tests use `seeded_database`, which stops at the login block of `seed.sql`; add phase 4 fixtures in the test
code, not in `seed.sql`.

### 1. Access and helpers
- **Task ID**: cs4-access
- **Description**: `coder_access_level`, `is_forced`, `effective_access_level`, `pretty_duration`, `match`, the
  mode-string renderer, `output_channel_accesses`, the log helpers, the core hidden-host formatter, the schema check.
- **Tests**:
  - every step of `effective_access_level` and its order: a forced admin on a suspended channel; a globally
    suspended admin gets nothing from FORCE; the notices go to every session;
  - `pretty_duration` against GNUWorld's format (1 day, 2 days, 0, negative);
  - `match` with rfc1459 case folding;
  - the mode string for each flag and its arguments;
  - the 450-byte flush.

### 2. FORCE, UNFORCE, adminlog
- **Task ID**: cs4-force
- **Depends On**: cs4-access
- **Description**: the two commands, clearing on the cache timer, the adminlog write in `on_message` (S6).
- **Tests**:
  - each branch and text;
  - a second FORCE keeps the first;
  - the relay line and the channellog row;
  - the timer clears every map;
  - adminlog rows for an admin's HELP and FORCE, none for LOGIN, NEWPASS or SUSPENDME, none for a non-admin, none
    for a command that returns false;
  - the 255-byte cut.

### 3. ACCESS, ISREG, VERIFY, SHOWCOMMANDS
- **Task ID**: cs4-read1
- **Depends On**: cs4-force
- **Tests**:
  - ACCESS: every option, the filter matrix, the cut at 15 (and at exactly 15), the history search of a purged
    channel, `=nick`, the suspended and unsuspended lines, `-modif`, the omission without `users_lastseen`, S2;
  - ISREG: both answers;
  - VERIFY: every answer, including S4's bands and `+k`;
  - SHOWCOMMANDS: at levels 0, 1, 25, 42, 50, 75, 100, 200, 400, 450, 500, 600, 750, 800, 900 and 1000, and as an
    admin.

### 4. CHANINFO/INFO and STATUS
- **Task ID**: cs4-read2
- **Depends On**: cs4-read1
- **Tests**:
  - INFO as self, as another user, as an oper, as an admin below 800 and at 800+, and for an invisible target;
  - the flags line;
  - session masks with hidden hosts;
  - admin comments;
  - the suspension and unsuspension texts with "[Web]: ";
  - CHANINFO for a registered channel, a SPECIAL channel, a suspended one, an unregistered one with purge history,
    and a welcome;
  - STATUS: the flags as admin and non-admin, the floodpro, floatlim and joinlim lines, the Auth flush, the force
    list, `STATUS *` for an admin and for a coder.

### 5. Docs, ledger, deviations
- **Task ID**: cs4-docs
- **Depends On**: cs4-read2
- **Description**: `docs/mod/cservice.md` (the commands, FORCE, adminlog); the ledger's phase 4 section with a
  tally, closing F16, F22, H6 and A11 where this phase lands them; deviations S1-S12.

### 6. Review: phase 4
- **Task ID**: review-cs4
- **Depends On**: cs4-docs
- **Assigned To**: Parity Auditor

### 7. Differential stage
- **Task ID**: cs4-diff
- **Depends On**: review-cs4
- **Description**:
  - re-run phases 1-3 as a regression;
  - add a read stage: ACCESS (every option), CHANINFO and INFO (as self, another user, an oper, and admins at
    levels 1 and 800), STATUS (a channel, `*`), ISREG, VERIFY (for each band in the seed) and SHOWCOMMANDS per level,
    on both X and X2, after LOGIN;
  - normalise times and tie order;
  - record the results in `specs/cservice-diff-phase-4.md`.
- **Assigned To**: Differential Tester

### 8. Code Review and 9. Final Validation
- Re-audit after fixes (Parity Auditor); then run every validation command (Final Validator).

## Acceptance Criteria

- The listed commands match GNUWorld's texts, order, gating and return values, except where a deviation row says
  otherwise. The differential stage shows no unexplained difference.
- `effective_access_level` follows cs.cc 1936-2008 exactly and is the one function later phases use.
- adminlog rows match GNUWorld's rule. FORCE is memory only and is cleared on the cache timer.
- The audit is clean. fmt, clippy, rustdoc and nextest pass.

## Validation Commands

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`
- `cargo nextest run --workspace` (with `RUSTWORLD_TEST_PG`)
- `python3 -I tools/cservice-diff/diff.py` against the irc-up cservice run

## Notes

Questions for the user from this phase:
- S2, S4, S7 and S10(b), to confirm;
- S6's cut, S9 and S10(a, d), fixed and awaiting the user;
- S1 (phase 2's Q2), S10(c) and S12, as GNUWorld, to ask;
- S8, later (phase 12).
