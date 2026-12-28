---
mode: delegated
complexity: complex
type: feature
playwright: false
frontend-design: false
spec-version: 1
branch: feat/mod-cservice-phase-6
created: 2026-12-27T21:00:00
---

# Plan: mod.cservice phase 6: access-list commands

## Task Description

This is phase 6 of the port planned in `specs/2026-12-23-mod-cservice-port.md`. That spec's decisions and process
apply unchanged. Phases 1-5 and their follow-ups are merged (main `dc0ee82`, ircu3 pin `6b852824`).

The phase ports the six commands that change channel access lists and user suspensions:

| Command | GNUWorld file | Levels (`levels.h`) |
|---|---|---|
| ADDUSER | ADDUSERCommand.cc (218 lines) | `level::adduser` 400, `adminlevel::adduser` 800 on `*` |
| REMUSER | REMUSERCommand.cc (200) | `level::remuser` 400, `adminlevel::remuser` 800 on `*` |
| MODINFO | MODINFOCommand.cc (395) | `level::modinfo` 400, `adminlevel::modinfo` 800, `level::modinfo_autoinvite` 1 |
| SUSPEND | SUSPENDCommand.cc (345) | `level::suspend` 100, `adminlevel::suspend` 600, `level::globalsuspend` 750 |
| UNSUSPEND | UNSUSPENDCommand.cc (223) | `level::unsuspend` 100, `adminlevel::unsuspend` 800, `globalsuspend` 750 |
| ADDCOMMENT | ADDCOMMENTCommand.cc (75) | `level::addcommentcmd` 600 (admin level) |

It also ports the shared helpers they need: `NoteAllAuthedClients` (cs.cc 6582-6628) with its offline `notices`
store, `NoteChannelManager` and `getChannelManager` (6630-6647, 2840-2855), `sqlLevel::commit` and
`sqlLevel::insertRecord` (sqlLevel.cc 109-154), `IsTimeSpec` and `extractTime` (libgnuworld/misc.cc 198-249), and
calls the existing `sqlUser::writeEvent` port (`store/users.rs insert_userlog`), `sendAccountFlags`
(`accounts.rs send_account_flags`) and `deopSuspendedOnChan` (`channel/enforce.rs deop_suspended_on_chan`).

GNUWorld reference: `/Users/erik/Code/gnuworld/mod.cservice` (`cs.cc` = `cservice.cc`). Where this spec and GNUWorld
disagree without a deviation row, GNUWorld wins and the builder records the gap. The builder re-reads every source
file named here before writing code; the summaries below are a map, not a substitute.

## Objective

When phase 6 is merged:
- The six commands give GNUWorld's replies, in GNUWorld's order, with its texts and response ids, its return values
  (which decide the adminlog row and the command counter) and its database writes (`levels`, `users.flags`,
  `userlog`, `notices`).
- The targets and channel managers are told as GNUWorld tells them, online by notice and offline through `notices`.
- A suspension or a removal under STRICTOP deops at once, and a global suspension pushes the account flags and
  deops in every STRICTOP channel.
- X2's cache shows each change at once (the next command sees it), and the NOTIFY echo of X2's own write changes
  nothing.
- The differential stage shows X and X2 alike, every difference explained.

## Solution Approach

### Writes and the cache

The decision "the database is the truth" holds (port spec): each command writes the row first, then updates the
cache from what it wrote, so the next command sees it without waiting for NOTIFY. The NOTIFY echo of the same row
must be idempotent (a reload of an unchanged row emits no change, or one that changes nothing X acts on). A failed
write leaves the cache as it was and answers as GNUWorld's failure branch does (`dbErrorMessage`, "Error updating
channel status.", "Failed to disable totp for %s").

`sqlLevel::commit` writes every column of the in-memory record (flags, access, suspend_expires, suspend_level,
suspend_by, suspend_reason, added, added_by, last_modif, last_modif_by, last_updated = the DB's now) keyed by
`(channel_id, user_id)`. The port writes the same columns from the cached record with the command's changes applied.
`insertRecord`/ADDUSER's own INSERT writes `channel_id, user_id, access, flags, added, added_by, last_modif,
last_modif_by, last_updated`, with `added` and `last_modif` from `bot->currentTime()` (the DB-offset clock the port
already uses).

### Decisions for this phase

All go in `specs/cservice-deviations.md` (prefix **U**) with the status given; rows kept "as GNUWorld" go in the
ledger only unless marked "to ask".

- **U1 `NoteChannelManager` formats twice** (technical deviation). GNUWorld formats the message with
  `TokenStringsParams`, then passes it as the *format* string to `NoteAllAuthedClients` (cs.cc 6645), so a `%` in a
  channel or user name is read as a conversion (undefined behaviour, garbage or a crash). The port sends the text as
  it is.
- **U2 `max_notes` returns** (as GNUWorld). The offline branch of `NoteAllAuthedClients` trims the user's `notices`
  rows to `max_notes` (cs.cc 6605-6612: deletes the oldest when the count is at least `max_notes`), then inserts
  (6614-6621). `max_notes` is currently in the "not ported" list (config.rs:55, "NOTE is not ported"): move it to a
  real key, default 7, 0 meaning 7 (cs.cc 6976-6977). `note_duration` and `note_limit` stay unported.
- **U3 Cache invalidation not ported** (technical). GNUWorld's global SUSPEND drops the target's cached level of each
  STRICTOP channel it deops in (SUSPENDCommand.cc 133-137), global UNSUSPEND reloads the user's levels
  (`updateUserLevels`, cs.cc 2724), and REMUSER drops the cached level even when the DELETE failed (REMUSERCommand.cc
  176-177). RustWorld's cache follows the database: a global suspension changes no level row, and a failed DELETE
  keeps the level cached (and in the database), so the next command still finds it. Ledger and deviation row.
- **U4 Kept as GNUWorld** (to ask, one row each):
  - UNSUSPEND by a client not logged in gets two notices: `isAuthed(theClient, true)`'s, then `no_longer_auth`
    rendered for a NULL user (English default) (UNSUSPENDCommand.cc 50-55).
  - UNSUSPEND parses and length-checks a reason (`assemble(3)`, 2-300 characters) and never stores it (184-191).
  - SUSPEND with a duration of 0 cancels the suspension (238-279): it clears expire, by and reason, keeps
    `suspend_level`, and checks the reason length although the reason is not stored.
  - MODINFO INVITE and the three MODINFO AUTOMODE branches return `false` on success (no adminlog row, as GNUWorld's
    return value decides), and AUTOMODE does not touch `last_modif` (its lines are commented out: not ported).
  - MODINFO TOTP OFF works whatever `enable_totp` says, and pushes the account flags before the commit.
  - ADDUSER to `*` sets the target's `F_INVIS` and commits the user row (ADDUSERCommand.cc 190-193).
  - REMUSER lets a user of any level remove themselves (the access check applies only to another target,
    REMUSERCommand.cc 87-95); `*` and a level-500 self-removal are refused with their texts.
  - The hard-coded English texts (SUSPEND "is already suspended, you could always try execution?", the global
    suspend and unsuspend texts, "Cannot unsuspend a user that was suspended at a higher level ...", MODINFO's TOTP
    texts, the potato and ego lines, ADDCOMMENT's "Comment Blanked for %s." and "Done. Added comment to %s").
  - UNSUSPEND's missing-level reply uses `not_registered` with the target's name ("I don't know who %s is"), not
    `doesnt_have_access` (UNSUSPENDCommand.cc 146-153).
- **U5 Output accounting** (later). `NoteAllAuthedClients` adds the text's length to each target's output total
  (`setOutputTotal`, cs.cc 6600). The output totals are phase 9's (flood); until then the call site is marked.
- **U6 `getChannelManager` from the cache** (as GNUWorld). The managers are the users with a cached level of exactly
  500 on the channel (cs.cc 2840-2855). RustWorld's level cache holds every level, so the result is the same.

### Helpers (in the crate, public for phases 7-10)

- `note_all_authed_clients(user_id, text)`: a notice from X to every session bound to the user, else the offline
  branch (U2): the trim and the insert in one transaction where GNUWorld runs two statements (the result is the same
  for one writer; the builder records the transaction in the ledger). `notices.last_updated` is the DB's now.
  Nothing is sent or written when X is not connected (`Connected && MyUplink`) or the text is empty.
- `note_channel_manager(channel_id, text)` (U1, U6).
- `store/levels.rs`: `insert_level`, `delete_level`, `commit_level` (the full-row UPDATE above), each returning
  whether the row was written; and the cache operations that follow them.
- `is_time_spec(s)` and `extract_time(s, default_units)` exactly as misc.cc 198-249: the first character a digit,
  digits and at most one of `smhd` (case-insensitive) anywhere after it; `extract_time` takes a trailing unit (`d`,
  `h`, `m`, `s`, else `default_units`, 0 meaning 1) and `atoi`s the rest (so `1h30` → `atoi("1h30")` with units 60 =
  60, as GNUWorld: the unit is only read from the last character). Tests pin GNUWorld's results for `3d`, `90`,
  `1h30`, `0`, `5x`, `d5`, `10M`.
- `assemble(n)` and `IsNumeric` already exist or are ported where the earlier phases need them; reuse them.

### Commands

The stubs in `dispatch.rs` (194-245, 315) keep their usage, flood cost and level, and move to landed. Each command
file under `crates/mod-cservice/src/commands/`. Points to get right, in each command's order:

- **ADDUSER** (`<#channel> <username> <access>`, fewer than 4 words: usage, return true): logged in (`isAuthed(…,
  true)`); channel registered (`chan_not_reg`); `effective_access_level(notify = true)` below 400, or below 800 on
  `*` → `insuf_access`; `level <= atoi(access)` → `access_higher` (before the range check); access outside 1-999 →
  `inval_access`; target unknown → `not_registered`; an existing level row with access ≠ 0 → `already_in_list`
  (user, channel, level); target `F_NOADDUSER` → `no_adduser` with its default text; flags from the channel's
  `userflags` (1 → AUTOOP, 2 → AUTOVOICE, else 0); `added_by`/`last_modif_by` `"(<account>) <nick!user@host>"`;
  insert; on success `add_success`, `acc_new` to the target's clients unless the target is the sender (in the
  target's language), the cache entry, `*` → `F_INVIS` (U4), and below level 500 the manager note "%s added %s to
  channel %s with access level %i". Failure: `dbErrorMessage`. Returns true after the insert attempt.
- **REMUSER** (`<#channel> <username>`): logged in; channel (`chan_not_reg`); target looked up *before* the access
  check; access below 400 (800 on `*`) refused only when the target exists and is not the sender; unknown target;
  no level row (`doesnt_have_access`); `*` and self → `cant_rem_higher` with "CSC has your soul! YOU CAN NEVER
  ESCAPE!"; level 500 and self → `cant_rem_owner_self`; `level <= target level` and not self → `cant_rem_higher`;
  delete; success `removed_user`, `acc_rem` to the target unless self, and the `*`-self line (unreachable after the
  earlier refusal, ported as written); failure `dbErrorMessage`; then, success or not, the cache (U3), the STRICTOP
  deop (`deop_suspended_on_chan`) if the channel exists on the network and has STRICTOP, and below level 500 the
  manager note "%s removed %s from channel %s". Returns true.
- **MODINFO** (`<#channel> <ACCESS|AUTOMODE|INVITE|TOTP> …`): fewer than 4 words → usage; an unknown subcommand →
  usage; ACCESS and AUTOMODE need 5 words; logged in.
  - TOTP (`MODINFO <username> TOTP OFF`, word 1 is the user): admin level below 800 → `insuf_access`; unknown user →
    "I can't find %s anywhere"; self → "Sorry, you can not disable your own TOTP setting"; OFF with TOTP on: clear
    `F_TOTP_ENABLED`, push the flags, commit (failure "Failed to disable totp for %s", false), "TOTP Authentication
    disabled for %s" (true); OFF with TOTP off: "already disabled" (false); ON: "Cannot enable TOTP for other users";
    other: "Unknown option %s , valid option is OFF". The `%s` is word 1 as typed.
  - Then the channel (`chan_not_reg`); the required level (800 on `*`, else 400; INVITE 1); `effective_access_level`.
  - INVITE: a forced user without a level row (`getAccessLevel == 0`) → `insuf_access`; `*` → the potato line; ON or
    OFF sets or clears the sender's own `F_AUTOINVITE`, commits, `automode_invite` with "ON"/"OFF" (false); other →
    usage (false).
  - Target (word 3) unknown → `not_registered`; `getAccessLevel(target) == 0` → `doesnt_have_access`.
  - ACCESS: `level <= target level` refused (`mod_access_higher`) unless the sender is forced on the channel
    (`is_forced`); new access outside 1-999 → `inval_access`; `level <= new` → `cant_give_higher`; apply: access,
    `last_modif`, `last_modif_by`; clear `suspend_reason` when `suspend_expires == 0` and the reason is set; drop
    AUTOVOICE below `level::voice` and AUTOOP below `level::op`; add AUTOVOICE (userflags 2, new ≥ voice) or AUTOOP
    (userflags 1, new ≥ op) when missing; commit; `mod_access_to`; `acc_modif` (old, new) to the target unless self;
    below 500 the manager note "%s modified %s's access on channel %s from %i to %i". Falls through to `return true`.
  - AUTOMODE: `*` → the ego line; `level < target` or (equal and not self) → `mod_access_higher`; OP / VOICE / NONE
    set the flags as written, commit, `automode_op` / `automode_voice` / `automode_none` (false); other → usage
    (true).
- **SUSPEND** (`<#channel|username> …`): fewer than 3 words → usage; logged in.
  - Global (word 1 starts with neither `#` nor `*`): admin level 0 → usage (true); below 750 → `insuf_access`
    (true); unknown → `not_registered` (true); target admin level ≥ the sender's → `suspend_access_higher` (false);
    already `F_GLOBAL_SUSPEND` → the execution line (true); set the flag, push the flags, commit the user, the
    "has been globally suspended…" reply, `userlog` `EV_SUSPEND` with `assemble(2)`, then for each of the target's
    sessions: for each channel it is in, registered, STRICTOP and the session opped → `deop_suspended_on_chan`
    (U3); "Your user account has been globally suspended." to the session; then the admin log line "%s (%s) has
    globally suspended %s's user account." (nick, account, target). True.
  - Channel: fewer than 4 words → usage; channel (`chan_not_reg`, false); level below 100 (600 on `*`) →
    `insuf_access`; target unknown (true); `getAccessLevel == 0` → `doesnt_have_access` (true); `level <= target` →
    `suspend_access_higher` (false). Duration and reason parsing exactly as SUSPENDCommand.cc 195-216 (no time spec:
    the reason is `assemble(3)` and the duration 3 hours; a time spec: `extract_time(word3, 60)`; word 4 numeric is
    the suspend level else the reason; word 5 on is the reason); duration above 32140800 or negative →
    `inval_suspend_dur` (true); empty reason → "No reason supplied.". Duration 0: U4's cancel branch (suspend level
    above the sender's → the hard-coded refusal; reason length; commit failure "Error updating channel status." with
    an ERROR log; `susp_cancelled`; `acc_unsusp` and the manager note "%s unsuspended %s's access on channel %s" when
    not self). Otherwise: already suspended (`suspend_expires > now`) → `already_susp` (false); reason length 2-300 →
    `reason_must` (false); suspend level outside 1..min(level, 500) → the sender's level; set expire `now +
    duration`, by (the sender's `nick!user@host`), level, reason, `last_modif(_by)`; commit; the STRICTOP deop;
    `susp_set` with `prettyDuration(now - duration)`; `acc_susp` and the manager note "%s suspended %s's access on
    channel %s" when not self. True.
- **UNSUSPEND** (`<#channel|username> …`): fewer than 2 words → usage; logged in (U4's double notice).
  - Global: admin level below 750 → usage (true); unknown (true); not suspended → "%s isn't suspended." (true);
    clear the flag, commit, push the flags, "%s has been unsuspended.", (U3: no reload), "Your user account's global
    suspension has been cancelled." to all the target's clients (offline: `notices`), `userlog` `EV_UNSUSPEND` with an
    empty message, the admin log line "%s (%s) has unsuspended %s's user account.". True.
  - Channel: fewer than 3 words → usage; channel; level below 100 (800 on `*`); target unknown → "I don't know who
    %s is" (hard-coded, true); no level row (U4, true); not suspended (`suspend_expires == 0`) → `isnt_suspended`
    (false); target access ≥ level → the hard-coded refusal (false); suspend level above the sender's → the
    hard-coded refusal (false); reason (U4); clear expire, by, reason; `last_modif(_by)`; commit (failure as
    SUSPEND's); `susp_cancelled`; `acc_unsusp` and the manager note when not self. True.
- **ADDCOMMENT** (`<username> <comment>`): fewer than 2 words → usage; logged in, no notice (`isAuthed(…, false)`);
  admin level below 600 → return false, silently; unknown → `not_registered`; `userlog` `EV_COMMENT` with
  `assemble(2)` (empty when only the name was given); "Comment Blanked for %s." or "Done. Added comment to %s".
  True.

The admin log (`logAdminMessage`) and the relay channels are as the earlier phases port them. `writeEvent` appends
` (By <account>)` to the message (sqlUser.cc 285-300): reuse `insert_userlog`, checking it does.

## Relevant Files

- `specs/2026-12-23-mod-cservice-port.md`, `specs/2026-12-23-mod-cservice-phase-5.md`, `specs/cservice-deviations.md`,
  `specs/cservice-parity-ledger.md`.
- `crates/mod-cservice/src/`: `dispatch.rs` (command table 194-245, 315), `access.rs` (`admin_access_level`,
  `is_forced`, `effective_access_level`), `accounts.rs` (`send_account_flags`), `channel/enforce.rs`
  (`deop_suspended_on_chan`), `cache/{records.rs,change.rs,mod.rs}`, `store/{users.rs,reads.rs}`, `config.rs` (55),
  `text.rs` (`pretty_duration`), `commands/common.rs`, `sync/` (the NOTIFY echo).
- GNUWorld: the six command files; `cservice.cc` 1401 (`isForced`), 2724-2790, 2840-2855, 4670-4705, 6582-6647,
  6976-6977, 9082-9100; `sqlLevel.cc` 109-154; `sqlUser.cc` 285-300; `levels.h`; `responses.h`;
  `libgnuworld/misc.cc` 198-249.

### New Files

- `crates/mod-cservice/src/commands/{adduser.rs,remuser.rs,modinfo.rs,suspend.rs,addcomment.rs}` (UNSUSPEND with
  SUSPEND), with test modules beside them as the earlier commands have.
- `crates/mod-cservice/src/store/levels.rs`, `crates/mod-cservice/src/notes.rs` (or within an existing module if it
  fits the 800-line rule).

## Team Members

- Phase Builder: **Agent Type**: builder.
- Parity Auditor: **Agent Type**: reviewer.
- Differential Tester: **Agent Type**: tester.
- Final Validator: **Agent Type**: validator.

## Review Policy

- **Review After**: the whole phase (Parity Auditor), then a re-audit after fixes
- **Fix Loop Trigger**: Critical and Important
- **Max Retries**: 3
- **Skip Review For**: researcher, validator

## Step by Step Tasks

The build environment and conventions are as in the port spec. Every builder task ends with fmt, clippy `-D
warnings`, rustdoc `-D warnings` and nextest (with `RUSTWORLD_TEST_PG`) passing, and no test database or role left
behind. Unit tests use `seeded_database`; phase 6 fixtures go in the test code. Tests cite GNUWorld lines.

### 1. Helpers and storage
- **Task ID**: cs6-helpers
- **Assigned To**: Phase Builder
- **Description**: `store/levels.rs` (insert, delete, commit as above) and the cache updates after each write;
  `note_all_authed_clients` and `note_channel_manager` (U1, U2, U5, U6); `max_notes` (U2) in config and docs;
  `is_time_spec` and `extract_time`; the NOTIFY echo of a level insert, update and delete made by X2 changes nothing.
- **Tests**: each store function against PG; the cache after each write; the echo; online notices to every bound
  session in the user's language, offline insert with the trim at `max_notes` (7 rows → oldest deleted) and `0 → 7`;
  managers are exactly the level-500 users; a `%` in a name is sent as is; `is_time_spec`/`extract_time` table.

### 2. ADDUSER, REMUSER, ADDCOMMENT
- **Task ID**: cs6-add-rem
- **Depends On**: cs6-helpers
- **Assigned To**: Phase Builder
- **Tests**: every branch and text in order; the 400/800 boundaries (399, 400; 799, 800 on `*`); `access_higher`
  before `inval_access` (access 0 and 1000 at level 450 and 1000); userflags 0/1/2; `F_NOADDUSER`; `*` sets
  `F_INVIS`; the manager note below 500 and not at 500; target notices online and offline; REMUSER self at level 1,
  `*` self, owner self, equal level, the STRICTOP deop, a failed delete (U3); ADDCOMMENT's silent refusal, the
  blank and the comment, the `userlog` row; the return values and adminlog rows.

### 3. MODINFO
- **Task ID**: cs6-modinfo
- **Depends On**: cs6-add-rem
- **Assigned To**: Phase Builder
- **Tests**: usage for each short form and unknown subcommand; TOTP each branch, the flag push and the commit;
  INVITE forced without a row, `*`, ON, OFF, other; ACCESS forced sender, the range, `cant_give_higher`, each
  auto-flag rule at the `voice`/`op` boundaries with userflags 1 and 2, the cleared suspend reason, the notes; AUTOMODE
  `*`, equal level self and other, OP/VOICE/NONE/other; return values.

### 4. SUSPEND and UNSUSPEND
- **Task ID**: cs6-suspend
- **Depends On**: cs6-modinfo
- **Assigned To**: Phase Builder
- **Tests**: global: each refusal, the flag push, the deop only in STRICTOP channels where the session is opped, the
  per-session notice, `userlog`, the admin log line, the target's next command sees level 0; global unsuspend each
  branch and the offline note; channel: the parsing table (`3d reason`, `reason only`, `1h 300 reason`, `1h abc def`,
  `0 reason`, `400d`), the suspend level clamp, already suspended, reason 1 and 301 characters, the STRICTOP deop,
  `susp_set`'s duration text, the cancel branch with a higher suspend level, the notes; channel unsuspend each branch.

### 5. Docs, ledger, deviations
- **Task ID**: cs6-docs
- **Depends On**: cs6-suspend
- **Assigned To**: Phase Builder
- **Description**: `docs/mod/cservice.md` (the six commands, `max_notes`); the ledger's phase 6 section with a
  tally; deviation rows U1-U6; the port spec's phase list unchanged.

### 6. Review: phase 6
- **Task ID**: review-cs6
- **Depends On**: cs6-docs
- **Assigned To**: Parity Auditor
- **Description**: line by line against the six files and the helpers: texts, ids, levels, branch order, return
  values, every column written, the cache and the echo.

### 7. Differential stage
- **Task ID**: cs6-diff
- **Depends On**: review-cs6
- **Assigned To**: Differential Tester
- **Description**: re-run stages 1, 3, 4 and 5 as a regression; add an access-list stage (`--acl`) to
  `tools/cservice-diff`, played one side after the other as stage 3 (the two services share the network): each
  command's branches from users at several levels (seed users added by `seedgen.py` as needed), comparing the
  sender's notices, the target's and the managers' notices (online and offline: the `notices` rows), the `levels`,
  `users.flags`, `userlog` and `adminlog` rows, and the deops under STRICTOP seen by a plain observer. Record the
  results in `specs/cservice-diff-phase-6.md`.

### 8. Code Review and 9. Final Validation
- Re-audit after fixes (Parity Auditor), then every validation command (Final Validator).

## Acceptance Criteria

- The six commands answer, write and notify as GNUWorld does, except where a U row says otherwise.
- The cache shows each change at once and the echo is idempotent.
- The differential stage shows no unexplained difference.
- The audit is clean, and fmt, clippy, rustdoc and nextest pass.

## Validation Commands

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`
- `cargo nextest run --workspace` (with `RUSTWORLD_TEST_PG`)
- `python3 -I tools/cservice-diff/diff.py --acl-only` against the irc-up cservice run

## Notes

For the user: U4's rows are "as GNUWorld, to ask". U1, U3 and U6 are technical; U2 brings back a config key GNUWorld
reads; U5 waits for phase 9.
