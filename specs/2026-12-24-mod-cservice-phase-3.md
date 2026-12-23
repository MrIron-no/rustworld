---
mode: delegated
complexity: complex
type: feature
playwright: false
frontend-design: false
spec-version: 1
created: 2026-12-24T07:30:00
---

# Plan: mod.cservice phase 3 — LOGIN and accounts

## Task Description

Phase 3 of the port planned in `specs/2026-12-23-mod-cservice-port.md` (its decisions and process apply unchanged).
Port GNUWorld's login chain (`authenticateUser`, `processAuthentication`, `doCommonAuth`), IP restriction, TOTP,
password and SCRAM handling, and the commands LOGIN, NEWPASS (full, D11), SUSPENDME and HELLO (behind `allow_hello`,
off by default, D13). GNUWorld reference: `/Users/erik/Code/gnuworld/mod.cservice` (`cs.cc` = `cservice.cc`).
Phases 1 and 2 are merged (main 3c3a316): crate, config, texts, dispatch, flood, the full cache, notify sync and
account binding with flags.

The research for this phase is in the session transcript; its facts are restated below with citations. Where this
spec and GNUWorld disagree without a deviation row, GNUWorld wins and the builder records the gap.

## Objective

When phase 3 is merged, a user can `/msg X2@cs.testnet LOGIN <user> <pass> [totp]` and gets exactly GNUWorld's
replies, counters, relay lines, database writes (`users_lastseen`, `user_sec_history`, `ip_restrict.last_used`, the
lazy `scram_record`, saved `notices`) and the network account (`AccountSet` with `users.id` and
`makeAccountFlags`). NEWPASS, SUSPENDME and (switched on) HELLO behave as GNUWorld. The SASL path (phase 11) can
reuse `authenticate` and `process_authentication` unchanged.

## Problem Statement

Phases 1-2 bind sessions that arrive with an account but give no way to log in. Login is the gate for phases 4-12.
The research found four things the existing code does not yet allow:

1. Handlers are synchronous (`dispatch.rs` `Handler = fn(...) -> bool`, `lib.rs` calls `on_message` without
   `.await`), but every phase 3 command writes to the database before replying.
2. The mesh snapshot carries no TLS fingerprint (ircu3 `crates/core/src/state.rs` `User`; `docs/gateway.md:418`
   "the mesh does not replicate certificate fingerprints"), so `certAuth` is always false on LOGIN.
3. `getAdminAccessLevel` (cs.cc 1868-1902, a phase 4 item) is needed by IPR, `doCommonAuth` and flood exemption;
   `Cservice::admin_level` returns 0 today.
4. ircu3's account rules (ircu3 `crates/core/src/apply_user.rs:240-275`, `rules.rs:66`): a session that already has
   an account never changes it; a name over 12 characters or outside `[A-Za-z0-9-_.[]\`^{}|]` is refused.

## Solution Approach

### Decisions taken for this phase (all recorded in `specs/cservice-deviations.md`, status as given)

- **R1 Async handlers** (technical). `Handler` becomes an async fn returning `BoxFuture<'_, bool>` (or the crate's
  equivalent); `on_message` and `lib.rs` await it. Writes are awaited before the notices that follow them, as
  GNUWorld's blocking writes are. Phase 1-2 handlers are wrapped, not rewritten.
- **R2 Login delay anchor** — deviation, to confirm. GNUWorld uses the uplink's link timestamp (cs.cc 7030-7035,
  `libircu/msg_Server.cc:88-92`). The port anchors `login_delay` (default 360 s) to the module's load time and to
  every `Resync`. `USE_LOGIN_DELAY` from `variables` still gates it.
- **R3 Live +r connect** — as GNUWorld, to confirm (the open "burst-vs-live" question). A `UserConnected` with an
  account, whose `connected_ms` is later than the module's load and that is not part of a `Resync`, runs
  `do_common_auth` with `LoC = true` (no AccountSet), as `OnNick` does (cs.cc 4470-4473). Sessions present at load
  or in a `Resync` are bound silently (phase 2, unchanged). Behind one function so the rule is easy to change.
  (Superseded while building: the rule is the core's `ConnectKind`, see specs/cservice-deviations.md R3.)
- **R4 Fingerprints** — deviation, to confirm. LOGIN by command has no fingerprint, so `certAuth` is false:
  CERTONLY users get "Password login disabled and fingerprint mismatch" and the passwordless `LOGIN user [totp]`
  is not possible. The fingerprint path is kept in `authenticate` for SASL EXTERNAL (phase 11).
- **R5 Accounts the network will not take** — deviation, to confirm. Before any check that writes, if the session
  already has a network account, or the user name is not a valid mesh account name, LOGIN answers
  `AUTHENTICATION FAILED as %s due to an error. Please contact a CService representative` (GNUWorld's AUTH_ERROR
  text) and counts nothing. The cache binds at once (as GNUWorld sets `currentUser`), and the `AccountSet` is sent
  with `submit_with_outcome`; a refused outcome unbinds the session and logs a WARN.
- **R6 AccountSet id** — parity. `id = users.id`, `flags = account_flags(user.flags)` (server.cc 2583-2604,
  cs.cc 9104-9112). Phase 2's `send_account_flags` re-sends the snapshot's id, which is now `users.id` after login.
- **R7 Column-wise writes, no F_LOGGEDIN in the database** — fixed, awaiting the user. GNUWorld's
  `sqlUser::commit` writes the whole row and persists `F_LOGGEDIN` (0x02), which cservice-api reads as a channel
  limit tier (`db/queries/user.sql` `GetUserChannelLimit`). The port UPDATEs only the columns it changes
  (`password`, `scram_record`, `flags`, `last_updated`, `last_updated_by`) and never writes 0x02. The cache is
  updated by the same reload path after a successful write (and again, harmlessly, by NOTIFY).
- **R8 `ipr_ts` initialised to 0** — fixed, awaiting the user (cs.cc 7026, 7217: uninitialised in GNUWorld).
- **R9 Secrets in the MSG-FLOOD relay line** — fixed, awaiting the user. `flood.rs` prints the first two words of
  the line (cs.cc 600-607); for NEWPASS and SUSPENDME that is (part of) the password. The port prints only the
  command word for LOGIN, NEWPASS and SUSPENDME.
- **R10 Missing channel `*`** — deviation, to confirm. GNUWorld `::exit(0)`s (cs.cc 1838-1842, 1886-1890). The
  port logs an ERROR once and treats everyone as non-admin.
- **R11 TOTP switch** — as GNUWorld (port decision 6). With `enable_totp` off, TOTP-enabled users log in with the
  password alone; the module logs one WARN at load if any cached user has `F_TOTP_ENABLED` while the switch is off.
  An empty `totp_key` on a TOTP-enabled user is AUTH_ERROR (cservice-api refuses it too).
- **R12 HELLO defects** — fixed, awaiting the user: the password alphabet index that can reach the NUL terminator
  (about 12.6 % of generated passwords lock the user out) and never yields `a`; the e-mail duplicate check compares
  `lower(email)` with an un-lowered input; double SQL escaping (gone with bind parameters). Generated passwords use
  a CSPRNG over GNUWorld's alphabets (also NEWPASS's and `CryptPass`'s salts). `F_INVIS` set in memory but written
  as 0 stays as GNUWorld (to ask). HELLO stays usable on the plain path, as GNUWorld.
- **Kept as GNUWorld, to ask** (rows in the deviations file): expired-only `ip_restrict` rows bypass
  `IPR_DEFAULT_REJECT` (cs.cc 1745-1798; cservice-api does the same); SUSPENDME's identical "Self-suspension
  failed." for every refusal and its two-session minimum; `F_FRAUD` does not stop login; the stale SCRAM record
  after a web password change (written only when empty, cs.cc 7141-7158); the alert firing on the 52nd failure
  (`>` before the increment); the per-client counter never reset on success; the priv relay line's stray `)` and the
  "prileved" WARN typo; `noticeAllAuthedClients`' 511-byte cut; `LOGIN =nick`.
- **Deferred**: AUTOHIDE `+x` at login (cs.cc 8537-8538) needs scope `user.opmode` in the grant; ledger "later",
  question for the user. `adminlog` inserts (cs.cc 866-880) go to phase 4 with the command table's admin flag.
  `doCommonAuth` steps 13 (bans on join, phase 8), 14 (auto-op/voice/invite, phase 5) and 15 (supporter notices,
  phase 12) are hooks with ledger rows.

### Crypto (`src/auth/crypto.rs`)

- `password_matches(stored, typed)`: GNUWorld's only format (cs.cc 6654-6710): 8 salt characters + 32 lowercase hex
  of MD5(salt + typed); stored shorter than 9 is false. cservice-api writes the same (`password_md5.go`); its bcrypt
  read path is not GNUWorld's and is not ported. Constant-time comparison (no visible change).
- `make_password(plain)`: 8-character salt from `[a-zA-Z0-9.$*_]`, as `CryptPass` (cs.cc 8888-8925), CSPRNG.
- `make_scram_record(plain)`: `SCRAM-SHA-256$4096:<b64 salt16>$<b64 StoredKey>:<b64 ServerKey>`
  (cservice_crypt.cc 223-268), PBKDF2-HMAC-SHA256 over the raw bytes, no SASLprep. Also `parse_scram_record` for
  phase 11's use and for tests.
- `totp_valid(base32_key, token, unix_now)`: RFC 6238 HMAC-SHA1, step 30, window ±1, digits = token length (6-8),
  as `oath_totp_validate(key,len,time,30,0,1,token)` (cs.cc 7161-7174); no replay protection, as GNUWorld.
- Dependencies: prefer crates already in the workspace (check `Cargo.lock` for md-5, sha1, sha2, hmac, pbkdf2,
  base32/data-encoding, base64, rand); add only what is missing, workspace-pinned.

### IP restriction and admin level (`src/auth/ipr.rs`, `src/access.rs`)

- `admin_level(user)`: `getAdminAccessLevel` (cs.cc 1868-1902) over the cached `*` channel levels, with the
  `verify` variant. Wire `Cservice::admin_level` (dispatch, flood exemption cs.cc 597-600, 726-730) to it.
  `getEffectiveAccessLevel`, the coder tiers and FORCE stay in phase 4.
- `need_ipr_check(user)` (cs.cc 1833-1863) and `check_ipr(ip, user) -> (bool, ipr_ts)` (cs.cc 1730-1799) over
  `Cache::user_ip_restricts`, with `IPR_DEFAULT_REJECT` on (cservice_config.h:83). Matching as ircu's
  `ipmask_parse`/`ipmask_check` (libgnuworld/match.cc 32-57, 96-110): a bare address is /32 or /128, IPv4 compares
  as IPv4-mapped, CIDR values work. `ip` is the session's full numeric IP (no /64 fold). On a match:
  `UPDATE ip_restrict SET last_used = <epoch> WHERE user_id = $1 AND value = $2` (cs.cc 1653-1663).
- Per-session runtime (new, beside `flood::ClientData`, dropped in `forget`/on quit): `failed_logins`, `ipr_ts`.
- Pre-command IPR re-check (cs.cc 845-860): for an authed session whose user `need_ipr_check` and whose `ipr_ts`
  is 0, run `check_ipr` before any command other than LOGIN; on failure reply "Insufficient access for this command.
  (IPR)" and run nothing. After flood points are charged, as GNUWorld.

### Authentication (`src/auth/mod.rs`)

`AuthRequest { kind: Login | Sasl(mech), username, password, ident, ip, fingerprint, session: Option<SessionId> }`
and `AuthResult` with GNUWorld's variants. `authenticate` follows cs.cc 7025-7220 in this order:

1. login delay (not for SASL) → TOO_EARLY; 2. per-session `failed_logins >= MAX_FAILED_LOGINS` (variables, >0) →
FAIL_EXCEEDED; 3. `Cache::user_record` (with `=nick`) → UNKNOWN_USER; 4. `F_GLOBAL_SUSPEND` → SUSPENDED_USER;
5. fingerprint → `certAuth` (EXTERNAL without it → INVALID_FINGERPRINT); 6. `F_CERTONLY` without `certAuth` →
CERTONLY; 7. TOTP token position (cs.cc 7094-7114) → NO_TOKEN; 8. IPR → FAILED_IPR; 9. password over the
space-joined words before the token → INVALID_PASS; 9b. lazy SCRAM record when empty (before 10 and 12, as
GNUWorld; `last_updated_by` = `nick!ident@host` displayed); 10. TOTP → AUTH_ERROR (bad key) or INVALID_TOKEN;
12. MAXLOGINS (cs.cc 7177-7213, including `maxlogins = 0` always failing and the `LOGINS_FROM_SAME_IP[_AND_IDENT]`
exception; "the first session" is the oldest binding, so `UserRuntime.sessions` needs bind order) → ML_EXCEEDED;
then store `ipr_ts` on the session and succeed.

`process_authentication` (cs.cc 7223-7428) produces every result's text exactly as GNUWorld (table in the research:
TOO_EARLY with the remaining seconds; UNKNOWN_USER via response 73 in language 1; INVALID_PASS 17; INVALID_TOKEN
179; FAIL_EXCEEDED 177 with its in-code default; ML_EXCEEDED sends "Current Sessions: a, b" **before** the failure
line; the default "(due to an error)"). Failure texts always use language 1 (`getResponse(NULL, ...)`). It
increments per-session and per-user counters for the same set as GNUWorld (not TOO_EARLY, AUTH_ERROR, default),
and runs the failed-login alert to `priv_relay_channel` (cs.cc 7275-7307, 7335-7342) with its checksum (sum mod 256
of MD5(first 8 chars of stored + raw typed string), 0 if stored is under 9 chars) and `FAILED_LOGINS`,
`FAILED_LOGINS_RATE` (900; rate 0 → 900 only for INVALID_PASS). FAILED_IPR also sends
`logAdminMessage("%s (%s) failed IPR check.")` with the real `nick!ident@host`. Add `log_priv_admin_message`.

### Common auth (`src/auth/common.rs`)

`do_common_auth(session, user, loc)` follows cs.cc 8379-8817 steps 1-12 and 16:
multi-login warning to every other bound session (the long hard-coded text, displayed host, X's nick and
`member_name()`, cut at 511 bytes, counted toward their output flood); `users_lastseen` select/insert/update with
the real hostmask and IP; bind; `user_sec_history` INSERT (`LOGIN`, upper-cased); "AUTHENTICATION SUCCESSFUL as %s"
(2, user's language); the failed-attempts notice (176 default) when `ALERT_FAILED_LOGINS = 1` and reset of the
per-user counters; the "following clients" listing (180-182 from the database); the admin relay line
(`logAdminMessage` below 900, `logPrivAdminMessage` with the stray `)` at 900+, "with TOTP " when `F_TOTP_ENABLED`)
or the greeting 9998 for non-admins; `AccountSet` unless `loc`; the global-suspend notice (reachable only from R3);
saved notices (`SELECT message FROM notices WHERE user_id = $1 ORDER BY last_updated`, each as a notice, then
DELETE). Hooks (empty, ledger "later") for steps 13-15. `Request.language` is filled from the bound user from now on.

### Commands (`src/commands/login.rs`, `src/commands/account.rs`)

- **LOGIN** (LOGINCommand.cc 40-77): fewer than two words → usage; already bound → "Sorry, You are already
  authenticated as %s" with the bound user's name and return false; R5's pre-check; then authenticate and process;
  returns true (its command log carries no arguments, phase 1).
- **NEWPASS** (NEWPASSCommand.cc 40-159, the `#else` body): as researched — first word equal to the user or nick
  (case-insensitive) → 82; length over 50 / under 6 bytes (space-collapsed) with the hard-coded texts; new salted
  MD5 and SCRAM record (on SCRAM failure the old record stays and an ERROR is logged, as GNUWorld); UPDATE; 83 and
  `user_sec_history` `NEWPASS`, or "NEWPASS: Unable to commit to database"; returns true. No old-password check, no
  notice to other sessions, no AC change.
- **SUSPENDME** (SUSPENDMECommand.cc 34-82): usage; not authed; wrong password, fewer than two bound sessions, or
  already suspended → "Self-suspension failed."; set `F_GLOBAL_SUSPEND`, push flags to every bound session, UPDATE
  `flags`, the notice, `userlog` (event 1, "Self-Suspension (By <name>)"), `logAdminMessage("%s (%s) has globally
  suspended their own account.")`, `user_sec_history` `SUSPENDME`; returns false. Sessions stay logged in.
- **HELLO** (HELLOCommand.cc, `allow_hello`): the order and texts researched (block list keyed by the /64-folded
  IP, memory only, `hello_block_period`; name 2-12 `[a-zA-Z0-9]`; e-mail checks; INSERT with GNUWorld's columns,
  `post_forms = now + 432000`, `signup_ts = now`, flags 0, `last_updated_by = "HELLO used by: <nick!user@host>"`);
  the three notices; R12's fixes. The new row reaches the cache by NOTIFY or a direct reload.

### Schema check and texts

Add to `store/schema.rs NEEDED`: `user_sec_history` (user_id, user_name, command, ip, hostmask, ident, timestamp),
`userlog` (ts, user_id, event, message, last_updated), `notices` (user_id, message, last_updated), the `users`
columns HELLO inserts (`post_forms`, `signup_ts`, `email`), `ip_restrict.last_used`. `variables` read through
`Texts::variable_int` (missing → 0): USE_LOGIN_DELAY, MAX_FAILED_LOGINS, FAILED_LOGINS, FAILED_LOGINS_RATE,
ALERT_FAILED_LOGINS, LOGINS_FROM_SAME_IP, LOGINS_FROM_SAME_IP_AND_IDENT.

## Relevant Files

- `specs/2026-12-23-mod-cservice-port.md`, `specs/2026-12-24-mod-cservice-phase-2.md`, `specs/cservice-deviations.md`,
  `specs/cservice-parity-ledger.md`, `specs/cservice-diff-phase-2.md`.
- `crates/mod-cservice/src/{lib.rs,dispatch.rs,flood.rs,accounts.rs,config.rs,store/schema.rs,store/texts.rs,
  cache/mod.rs,cache/records.rs,cache/records/lists.rs,commands/mod.rs}`.
- GNUWorld: `cservice.cc` 845-905, 1419-1498, 1640-1902, 3164-3208, 4389-4473, 6540-6563, 6654-6710, 7025-7428,
  8379-8817, 8888-8925, 9053-9125; `LOGINCommand.cc`, `NEWPASSCommand.cc`, `SUSPENDMECommand.cc`,
  `HELLOCommand.cc`, `sqlUser.cc`, `cservice_crypt.cc`, `cservice_config.h`, `responses.h`, `src/server.cc`
  2583-2604, `libgnuworld/match.cc`, `doc/cservice.sql`, `doc/cservice.config.sql`, `doc/languages/*`.
- cservice-api: `internal/irc/auth.go`, `internal/auth/password/*.go`, `internal/auth/oath/*`,
  `db/queries/user.sql` (the web's hashes and TOTP for cross-checks).
- RustWorld core: `crates/core/src/ctx/submit.rs` (`submit_with_outcome`), `crates/mesh/src/types.rs` (AccountSet),
  ircu3 `apply_user.rs`, `rules.rs`.

### New Files

- `crates/mod-cservice/src/auth/{mod.rs,crypto.rs,ipr.rs,common.rs,tests.rs}`, `src/access.rs`,
  `src/store/users.rs` (column-wise writes, history, userlog, notices), `src/commands/{login.rs,account.rs}`.

## Implementation Phases

### Phase 1: Foundation
Async handlers; crypto with vectors; admin level and IPR; per-session runtime.

### Phase 2: Core Implementation
`authenticate`, `process_authentication`, `do_common_auth`; LOGIN, NEWPASS, SUSPENDME, HELLO; R3's live connect.

### Phase 3: Integration & Polish
Docs, ledger, deviations; differential login stage on irc-up.

## Team Members

- Phase Builder — **Agent Type**: builder; builds tasks 1-6 in a worktree, TDD with GNUWorld citations.
- Parity Auditor — **Agent Type**: reviewer; independent audit against GNUWorld and this spec.
- Security Auditor — **Agent Type**: security-reviewer; passwords, TOTP, SCRAM, IPR, secrets in logs.
- Differential Tester — **Agent Type**: tester; login stage on irc-up.
- Final Validator — **Agent Type**: validator.

## Review Policy

- **Review After**: the whole phase (parity and security audits in parallel), then a re-audit after fixes
- **Fix Loop Trigger**: Critical and Important
- **Max Retries**: 3
- **Skip Review For**: researcher, validator

## Step by Step Tasks

Build environment and conventions as in the port spec. Every builder task ends with fmt, clippy `-D warnings`,
rustdoc `-D warnings` and nextest passing; no test database or role is left behind.

### 1. Async handlers and per-session runtime
- **Task ID**: cs3-async
- **Depends On**: none
- **Description**: R1; the per-session `failed_logins`/`ipr_ts`; bind order in `UserRuntime`; `Request.language`;
  R9 in `flood.rs`.
- **Files**: modifies `dispatch.rs`, `lib.rs`, `flood.rs`, `cache/records.rs`, `accounts.rs`, `commands/*`.
- **Tests**: phase 1-2 tests unchanged and passing; the flood relay line for `SUSPENDME secret` carries no
  `secret`; the oldest session is first.
- **Assigned To**: Phase Builder

### 2. Crypto
- **Task ID**: cs3-crypto
- **Depends On**: cs3-async
- **Description**: "Crypto".
- **Files**: creates `auth/crypto.rs`.
- **Tests**: a hash made by GNUWorld's `CryptPass` shape and one made by cservice-api's `password_md5.go` verify;
  under-9-character stored values fail; SCRAM record round-trip and a fixed vector (salt given) matching
  `make_scram_sha256_record`'s output computed independently (Python `hashlib.pbkdf2_hmac` in the test comment);
  RFC 6238 SHA-1 vectors, window ±1, 6 and 8 digits; salts only from the alphabet.
- **Assigned To**: Phase Builder

### 3. Admin level and IPR
- **Task ID**: cs3-ipr
- **Depends On**: cs3-crypto
- **Description**: "IP restriction and admin level", R8, R10.
- **Files**: creates `access.rs`, `auth/ipr.rs`; modifies `dispatch.rs`.
- **Tests**: every branch of `need_ipr_check`; `check_ipr` with expired, permanent, mixed and expired-only rows,
  IPv4, IPv6, CIDR, IPv4-mapped; admin with no rows rejected; `last_used` written for every row with the value;
  the pre-command re-check; missing `*` logs once.
- **Assigned To**: Phase Builder

### 4. Authenticate and process
- **Task ID**: cs3-auth
- **Depends On**: cs3-ipr
- **Description**: "Authentication".
- **Files**: creates `auth/mod.rs`, `auth/tests.rs`, `store/users.rs`; modifies `store/schema.rs`.
- **Tests**: each `AuthResult` and its exact text; step order (a suspended user with a wrong password gets
  "(Suspended)"); TOO_EARLY counts nothing and shows the remaining seconds; the alert fires once on the 52nd
  failure in 900 s with the right checksum; FAIL_EXCEEDED after 20 session failures; the lazy SCRAM record written
  before a TOTP failure; `enable_totp` off ignores the token; ML_EXCEEDED's "Current Sessions" first; the
  same-IP exception; R11's WARN.
- **Assigned To**: Phase Builder

### 5. Common auth and LOGIN
- **Task ID**: cs3-login
- **Depends On**: cs3-auth
- **Description**: "Common auth", LOGIN, R3, R5, R6, R7.
- **Files**: creates `auth/common.rs`, `commands/login.rs`; modifies `accounts.rs`, `lib.rs`, `dispatch.rs`.
- **Tests**: success path texts and order; `users_lastseen` and `user_sec_history` rows; the multi-login warning
  and listing; admin relay lines at 1, 899 and 900; greeting for level 0; saved notices sent and deleted;
  `AccountSet` with `users.id` and flags; a refused outcome unbinds; a session with an account or an invalid name
  refused by R5; already-bound refusal names the bound user; a live +r connect runs common auth without AccountSet,
  a burst one binds silently.
- **Assigned To**: Phase Builder

### 6. NEWPASS, SUSPENDME, HELLO; docs, ledger, deviations
- **Task ID**: cs3-account
- **Depends On**: cs3-login
- **Description**: the three commands; `docs/mod/cservice.md` (login, TOTP switch, IPR, HELLO switch, what LOGIN
  cannot do without fingerprints); ledger phase 3 section with tally; deviations R2-R12 and the "kept, to ask" list.
- **Files**: creates `commands/account.rs`; modifies docs, ledger, deviations.
- **Tests**: every branch and text of the three commands; NEWPASS leaves `flags` untouched and never sets 0x02;
  SUSPENDME pushes 0x004 to every session and writes `userlog`; HELLO's insert columns, block list, and a generated
  password that always logs in (1,000 iterations).
- **Assigned To**: Phase Builder

### 7. Review: phase 3
- **Task ID**: review-cs3
- **Depends On**: cs3-account
- **Description**: parity audit and security audit in parallel, independent of each other.
- **Assigned To**: Parity Auditor, Security Auditor

### 8. Differential login stage
- **Task ID**: cs3-diff
- **Depends On**: review-cs3
- **Description**: re-run phases 1-2 as a regression (warm up one message per server first: ircu3's stream-start
  delay). Add a login stage: on plain (non-SASL) clients, LOGIN to X and to X2 for users at levels 0, 1, 899, 900+,
  with wrong passwords (to the alert), a suspended user, CERTONLY, maxlogins 1 with a second session, TOTP on and
  off, IPR allow and deny, an unknown user, `=nick`, `LOGIN` while logged in; NEWPASS and SUSPENDME on both copies.
  Compare notices, relay lines, the mesh account (name, id, flags) and the rows written (`users_lastseen`,
  `user_sec_history`, `ip_restrict.last_used`, `scram_record` form, `userlog`). Record in
  `specs/cservice-diff-phase-3.md`.
- **Files**: modifies `tools/cservice-diff/{diff.py,seed.sql,README.md}`.
- **Assigned To**: Differential Tester

### 9. Code Review
- **Task ID**: review-all
- **Depends On**: cs3-diff
- **Description**: re-audit after fixes.
- **Assigned To**: Parity Auditor

### 10. Final Validation
- **Task ID**: validate-all
- **Depends On**: review-all
- **Assigned To**: Final Validator

## Documentation Requirements

- `docs/mod/cservice.md`: login, TOTP, IPR, NEWPASS, SUSPENDME, HELLO, the fingerprint gap, R2 and R5.
- Ledger phase 3; deviations R2-R12 and the "kept, to ask" rows; `specs/cservice-diff-phase-3.md`.

## Acceptance Criteria

- LOGIN, NEWPASS, SUSPENDME and HELLO match GNUWorld's texts, order, counters and writes except the recorded
  deviations; the differential stage shows no unexplained difference.
- The network account after login is (`user_name`, `users.id`, `makeAccountFlags`).
- No password, token or hash appears in any log or relay line.
- `authenticate` and `process_authentication` take an optional session, ready for SASL.
- Both audits clean; fmt, clippy, rustdoc and nextest pass.

## Validation Commands

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`
- `cargo nextest run --workspace` (with `RUSTWORLD_TEST_PG`)
- `python3 -I tools/cservice-diff/diff.py` against the irc-up cservice run

## Cleanup

- Remove the phase 3 worktrees and merged branches; no test databases left; stop X2 by its pid.

## Notes

Questions for the user from this phase: R2-R5 and R10 to confirm; R7-R9, R12 fixed awaiting; the "kept as
GNUWorld, to ask" list; AUTOHIDE and scope `user.opmode`; `hasFP` (always 1; phases 7 and 10); refreshing a stale
SCRAM record on a successful password login (phase 11 relevance); whether ircu3 could carry TLS fingerprints.
