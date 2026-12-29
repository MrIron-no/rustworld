---
mode: delegated
complexity: complex
type: feature
playwright: false
frontend-design: false
spec-version: 1
branch: feat/mod-cservice-phase-7
created: 2026-12-29T12:00:00
---

# Plan: mod.cservice phase 7: SET

## Task Description

This is phase 7 of the port planned in `specs/2026-12-23-mod-cservice-port.md`. That spec's decisions and process
apply unchanged. Phases 1-6 and their follow-ups are merged (main `d801d8c`, ircu3 pin `6b852824`).

The phase ports SET (`SETCommand.cc`, 2034 lines; registered at cservice.cc 213-216, 6 points, syntax `[#channel]
<variable> <value> or, SET <invisible> <ON|OFF> or, SET LANG <language> or, SET MAXLOGINS <max-logins>.`), without
the options that phase 9 takes:

| Group | Options | Gate |
|---|---|---|
| User options (no `#`) | INVISIBLE, NOADDUSER, AUTOHIDE, CERTONLY, DISABLEAUTH, NOPURGE, LANG; MAXLOGINS behind `allow_set_maxlogins`; TOTP ON / CONFIRM behind `allow_irc_totp` and `enable_totp` | logged in; DISABLEAUTH ON and NOPURGE an admin level above 0; TOTP any logged-in user, on its own account (V13d) |
| Admin channel flags | LOCKED (checked first), CAUTION, NOREG, SPECIAL, NEVERREG, NOPURGE, SUSPEND, TEMPMAN, VACATION, NOFORCE, MIA; COMMENT | admin level (`levels.h` 109-145): locked 600, caution 501, noreg 750, special 750, neverreg 750, nopurge 501, suspend 600, tempman 501, vacation 501, noforce 1000, mia 800, comment 600 |
| Channel manager options | NOOP, STRICTOP, OPLOG, AUTOTOPIC, AUTOJOIN, USERFLAGS, MODE, DESCRIPTION/DESC, URL | effective level (`getEffectiveAccessLevel(…, false)`): noop 500, strictop 500, oplog 500, autojoin 500, autotopic 450, userflag 450, mode 450, desc 450, url 450 |
| Phase 9 (answered as an unknown channel option until then) | FLOODPRO, FLOODPROGLINE, MSGFLOOD / MESSAGEFLOOD / PRIVMSGFLOOD, NOTICEFLOOD, CTCPFLOOD, FLOODPERIOD / FLOODPRD, REPEATFLOOD / REPFLOOD, MASSDEOPPRO, NOTAKE, TAKEREVENGE, JOINLIM, JOINMAX, JOINMODE, JOINPERIOD, FLOATLIM, FLOATMARGIN, FLOATPERIOD, FLOATGRACE, FLOATMAX | (V2) |
| Not ported | KEYWORDS (D6), NONOTES (D7), NOVOICE and WELCOME (D17) | |

GNUWorld reference: `/Users/erik/Code/gnuworld/mod.cservice` (`cs.cc` = `cservice.cc`). Where this spec and GNUWorld
disagree without a deviation row, GNUWorld wins and the builder records the gap. The builder re-reads every source
range named here before writing code; the summaries below are a map, not a substitute.

## Objective

When phase 7 is merged:
- SET answers every ported option with GNUWorld's replies, in GNUWorld's order, with its texts and response ids, its
  return values (which decide the adminlog row and the command counter) and its database writes (`users`,
  `channels`, `channellog`), except where a V row says otherwise.
- Its network effects are GNUWorld's: the deops of NOOP, STRICTOP and SUSPEND, the auto-topic of AUTOTOPIC,
  DESCRIPTION and URL, AUTOJOIN's join and part, the relay lines, NOFORCE's notices to the forced users.
- X's cache shows each change at once (the next command sees it), the NOTIFY echo of X's own write changes nothing,
  and X's own channel write never sets a second auto-topic.
- SET TOTP and SET MAXLOGINS work behind their switches and answer as GNUWorld's build (an invalid option) with the
  switches off.
- The differential stage 7 shows X and X2 alike, every difference explained; stages 1-6 still pass.

## Problem Statement

SET is GNUWorld's largest command: one function of 2034 lines, about 60 options on two paths (user and channel), each
with its own gate, reply and side effect, and every write an unchecked whole-row commit of the cached record. Its
live code has bugs (an iterator erased inside its loop, a description longer than its column, join counts that drift,
account flags never pushed) and its TOTP option is commented out with a guessable key. The port must keep every
visible behaviour and database effect while following the module's write-first rule, and must leave the flood and
limit options to phase 9, which brings their enforcement.

## Solution Approach

### Standing rules (every task)

- **Never port commented-out or unused GNUWorld code without asking the user.** SET TOTP (SETCommand.cc 349-435) is
  the user-approved exception (D15, updated by this phase). Nothing else commented out or under an `#undef` is ported.
- **Every deviation goes in `specs/cservice-deviations.md`** (this phase's rows: prefix **V**, a "Phase 7
  (2026-12-29)" section). Rows kept "as GNUWorld" go in the ledger only, unless marked "to ask".
- **Every GNUWorld bug found goes in `docs/gnuworld-bugs.md` in the same commit** that finds it or ports its fix
  (CS section, the Counts table updated). The ids CS-67 to CS-74 are reserved for the bugs this spec lists, each by
  the task named; the table stays in id order, so an entry is inserted at its id's place even when a later task
  adds a lower id. A bug a task finds that this spec does not list takes the next free id after CS-74.
- **Commits**: `git -c user.name=MrIron -c user.email=mriron@undernet.org commit`, plain messages, no
  `Co-Authored-By`, no "Generated with" line, no `Claude-Session` trailer, never a link to a Claude session.
- **One shared target dir; disk is tight.** Every build uses the environment below; never a second target dir, never
  `cargo clean` without asking.
- **Ask before building any Docker image.**
- **Branch**: `feat/mod-cservice-phase-7` (builders' worktrees branch from it and merge back into it).

Build environment for every task:
`CARGO_TARGET_DIR=/Users/erik/Code/rustworld/target CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 RUSTWORLD_TEST_PG=postgres://rw:rw@127.0.0.1:55432/rw`;
run `touch Cargo.toml crates/rustworld/build.rs crates/*/src/lib.rs` before each build. Conventions: no
unwrap/expect outside tests; clippy.toml forbids HashMap, HashSet, Instant::now and SystemTime::now; files under
about 800 lines; GNUWorld's texts word for word. Every builder task ends with `cargo fmt --all --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`
and `cargo nextest run --workspace` passing, and no test database or role left behind (the check in Validation
Commands). Unit tests use `seeded_database` (it stops at the login block; phase 7 fixtures go in the test code) and
the existing kits (`commands/acltest.rs`, `commands/chantest.rs`). Tests cite GNUWorld lines.

### Writes and the cache (V1)

"Write first, the cache follows the database" (port decision 2, U3) holds for every SET write:

- GNUWorld sets the cached record, then commits the whole row (`sqlUser::commit`, sqlUser.cc 150-175: flags,
  password, language_id, maxlogins, last_updated, last_updated_by, totp_key, scram_record; `sqlChannel::commit`,
  sqlChannel.cc 252-292: every column) and ignores the result. The port writes only the columns the option changes,
  as R7 and T36 do: flags as `flags | $set` or `flags & ~$clear` in SQL (`F_LOGGEDIN` never written, R7), so a web
  change made since the cache read the row is kept; a text or number column by itself; `last_updated` the database's
  time; for `users` also `last_updated_by`, the sender's `nick!ident@host` as ircu shows it (`commit(theClient)` uses
  `getNickUserHost()`).
- After a successful write the row is read back into the cache through the reload path with a new origin,
  `Origin::Own` (X's own write): `on_changes` runs for it as for a notified batch (the account flags pushed for a
  user change, U8; `last_used`) but **not** `web_auto_topics` (T4), so SET's own auto-topic is the only one. The
  NOTIFY echo of the same row then finds the cache unchanged and reports nothing (no second topic, no second push).
- A failed write (or no database) is logged at ERROR; the cache keeps the row it held. The reply and the network
  effects are GNUWorld's whether or not the write succeeded, as U3 decided for unchecked commits: the reply shows the
  value GNUWorld's in-memory record would show (computed from the intended row, not re-read), and an effect that
  reads the cached row (`do_auto_topic`'s AUTOTOPIC test) sees the row as it is.
- Effects that GNUWorld runs before its commit (NOOP's and STRICTOP's deop, AUTOTOPIC's topic, AUTOJOIN's join) run
  after the port's write: the database is not on the wire, so the order on the wire is the same.

### Decisions for this phase

All go in `specs/cservice-deviations.md` with the status given (`cs` is cservice.cc, `SET` is SETCommand.cc).

- **V1 Writes and the cache** (technical): above. Extends R7, T36, U3 and U8; `docs/gnuworld-bugs.md` CS-60's
  **Where** gains "SETCommand.cc (every `commit`)" and its **Ledger** `V1`.
- **V2 Phase 9's options** (later): the options of the "Phase 9" row of the table above (SET 998-1303, 1431-1457,
  1661-2027) are answered as an unknown channel option (`mode_invalid`, 117, "ERROR: Invalid channel setting.",
  true) until phase 9 ports them with their enforcement. Their names are not matched by phase 7's code at all, so
  they reach the same answer as any unknown word, after the LOCKED and the locked-channel checks, as GNUWorld's
  unknown option does. The port spec's phase 9 text names them (task cs7-docs).
- **V3 SET TOTP** (agreed, the user's decision of 2026-12-29): ported from the commented-out block (SET 349-435)
  behind `allow_irc_totp` (the phase 1 key `allow_set_totp` renamed; D15 updated), off by default, which also needs
  `enable_totp`: with either off, `SET TOTP …` is answered `invalid_option` as GNUWorld's build answers it. With
  `allow_irc_totp` on and `enable_totp` off, the module logs one WARN at load ("allow_irc_totp is on but enable_totp
  is off: SET TOTP is not available"). Changes from the commented-out code, each listed for the auditor: the key
  (V4); the QR line from the new key `totp_qr_url` and left out when it is unset; the texts as response ids
  1043-1056 with GNUWorld's English as the fallback (U4h's rule), their typos corrected ("representitive" and
  "represetitive" → "representative", "youre" → "your", "type  /msg" → "type /msg"; the texts were wrapped by a
  reformat inside the comment: each is the pieces joined by one space); the decode error logged at ERROR without the
  token (GNUWorld's `elog` prints `st[st.size()-1]`, the token, as the key it failed to decode); the account flags
  pushed when TOTP is enabled (V6); the gate dropped, so every logged-in user may enable TOTP on its own account
  (V13d). Kept as written: the token checked before the `-force` warning, the `false` returns of the decode error and
  the failed token (V13e).
- **V4 The TOTP key** (fixed, the user's decision of 2026-12-29; bug **CS-67**): GNUWorld's block seeds `rand()` with
  `clock()*745+time(NULL)` and takes 20 printable bytes (`rand() % 95 + 32`, SET 360-367), a key guessable from the
  time and of about 131 bits. The port takes 20 bytes from the operating system's random source
  (`auth::crypto::random_bytes(20)`), base32-encodes them (RFC 4648, upper case, no padding: 32 characters, what
  `oath_base32_encode` gives for 20 bytes) and shows the hex of the same bytes (40 lower-case hex digits, `%02x`).
- **V5 CERTONLY counts the fingerprints** (fixed, the user's decision of 2026-12-29; bug CS-65): `hasFP` (cs:1702-1712)
  returns the row count of `SELECT COUNT(*)`, always 1, so SET CERTONLY ON is accepted with no fingerprint. The port
  counts the user's fingerprints in the cache (D1: `users_fingerprints` is cached) and refuses with
  `no_fingerprints_registered` (225) when there are none. CS-65's **RustWorld** column becomes "fixed (SET
  CERTONLY; CERT comes in phase 10)" and its **Ledger** `V5`.
- **V6 SET pushes the account flags** (fixed, awaiting the user; bug **CS-68**): SET CERTONLY ON/OFF (SET 163-189)
  changes `F_CERTONLY`, which maps to the account flag `X_CERTONLY` (cs.h 391-398), and never calls
  `sendAccountFlags`, so the network keeps the old flag until the user's next login. The commented-out TOTP CONFIRM
  (SET 421-428) has the same gap for `F_TOTP_ENABLED`. The port pushes them: the reload of the written row (V1, U8)
  sends them to every session bound to the user.
- **V7 NOFORCE ON's removal** (fixed, awaiting the user; bug **CS-69**): GNUWorld's loop (SET 825-850) erases the
  current `forceMap` entry by key and then increments the erased iterator (undefined behaviour), and dereferences
  `getUserRecord(<name>)` unchecked (a forced user since renamed or deleted crashes X). The port walks the channel's
  forced entries in user-id order (GNUWorld's `std::map` order) and removes the ones below 1000 after their notices;
  an entry whose user is gone is removed without notices.
- **V8 AUTOJOIN's join count** (fixed, awaiting the user; bug **CS-70**): SET AUTOJOIN ON counts a join even when X is
  in the channel already, and OFF counts a part and sends a PART when X is not in it (SET 1339-1360), so the count
  STATUS `*` shows drifts (as CS-54). The port counts a join only when X was not in the channel (`join_registered_
  channel` already does, T37), and on OFF parts and counts down only when X is in it (`in_chan`); the reply is the
  same either way.
- **V9 DESCRIPTION's length** (fixed, awaiting the user; bug **CS-71**): GNUWorld allows 380 bytes (SET 1466) but
  `channels.description` is `VARCHAR(300)` (doc/cservice.sql), so a description of 301-380 characters fails the
  unchecked commit: X answers "DESCRIPTION for %s is: …", keeps it in memory (its auto-topic shows it) until a
  restart, and the database keeps the old one. The port refuses a description of more than 300 characters
  (`chars().count()`) with `desc_max_len` (106) and `%i` = 300; the 380-byte check stays in front of it, with `%i`
  = 380, so a text over 380 bytes is answered as GNUWorld answers it.
- **V10 `channels.channel_mode` widened** (changed, the user's decision of 2026-12-29: "allow the longest mode possible
  in ircu2"; bug **CS-72**): SET MODE stores the network channel's whole mode string, a key and a limit included (SET
  1618-1622), and `channels.channel_mode` is `VARCHAR(26)` (doc/cservice.sql 159): `+ntkl <23-character key> 100`
  does not fit, GNUWorld's commit fails unchecked and it answers with the new modes, which it keeps in memory until a
  restart. RustWorld widens the column to **`VARCHAR(52)`**, the longest string SET MODE can store from ircu2
  2.10.12 (`/Users/erik/Code/ircu2`), computed from what `getModeString` writes (src/Channel.cc 467-526; RustWorld's
  `text::mode_string`): `+`, the 14 letters without an argument that ircu2 has and `getModeString` writes,
  `tnspmirRDcCuMZ` (include/channel.h 94-119: `+z` is set by the server only and `getModeString` never writes it),
  `k` and `l` (17 characters), a space, the key at `KEYLEN` 23 (include/channel.h 47) and its space (24), the limit at
  its most digits, 10 (`unsigned int`, include/channel.h 247; `strtoul`, ircd/channel.c 2429): 17 + 1 + 24 + 10 = 52.
  `A` and `U` (Apass, Upass) are left out: ircu2 has them only with `FEAT_OPLEVELS`, off by default
  (ircd/ircd_features.c 333), and the mesh has none, so `mode_string` never writes them. With the column wide enough,
  X2 stores every mode string it can make; the write is V1's otherwise (a failure is logged and the reply is
  GNUWorld's). This is the one exception to the port's decision 1 ("RustWorld never creates or alters GNUWorld's
  tables or columns"); the port spec says so (task cs7-docs). How it is shipped: "The column widening" below.
- **V11 SET's other hard-coded English texts** (changed, the user's decision of 2026-12-29: new response ids, falling
  back to the English text, as U4h): DISABLEAUTH's, the user NOPURGE's, MAXLOGINS',
  LANG's error, the locked-channel refusal, SET SUSPEND's missing reason and COMMENT's texts get response ids
  1030-1042, looked up in the sender's language, then English, GNUWorld's text the default (English output
  unchanged); `docs/mod/cservice-responses.sql` adds the English rows. The relay-channel lines stay English.
- **V12 SET MAXLOGINS** (agreed, D14): the `USE_SETMAXLOGINS` body (SET 315-329) behind `allow_set_maxlogins` (the
  phase 1 key), off by default: off, `SET MAXLOGINS …` falls through to `invalid_option`, as GNUWorld's build.
  Its texts are 1035 and 1036 (V11).
- **V13 The user's decisions of 2026-12-29 on GNUWorld's odd behaviours** (one row each; a, b, c, e, f and h "as
  GNUWorld (the user's decision of 2026-12-29)", d and g "changed (the user's decision of 2026-12-29)"):
  - a. The user NOPURGE (SET 267-313) is open to any admin level above 0 and sets or clears `F_NOPURGE` of any user,
    with no comparison of levels; `SET NOPURGE <user>` with no value is the hard-coded syntax line and returns false.
  - b. SET SUSPEND (SET 671-721) wants a reason for OFF too, keeps it only in the `channellog` row ("suspend reason:"
    / "unsuspend reason:"), leaves X in the channel, and deops everyone only on ON.
  - c. SET MODE takes no argument: it stores the channel's current modes, its key included, and shows them in the
    reply (SET 1602-1630); a FLOATLIM channel's `l` (and its argument) is stripped first.
  - d. Changed. GNUWorld's commented-out SET TOTP (SET 353-355) is open only to an admin (admin level above 0), a
    user with `F_OPER` or an IRC operator. RustWorld drops the gate: with `allow_irc_totp` and `enable_totp` on, every
    logged-in user may SET TOTP ON and CONFIRM on its own account (SET TOTP never names another user). A value other
    than ON and CONFIRM still gets `invalid_option`.
  - e. SET TOTP CONFIRM checks the token before the `-force` warning (so a user confirms with two tokens), and its
    decode error and failed token return false (no adminlog row, not counted) while its other refusals return true.
  - f. A too-low admin gets the usage line for an admin option (SET 480-484 and the like: "No need to tell users about
    admin commands"); NOFORCE answers an admin of 1-999 `insuf_access` and returns false (SET 789-801).
  - g. Changed (bug **CS-74**). GNUWorld decides the adminlog row after the command (cs:866-868), with the admin
    level the command left: DISABLEAUTH ON has just made it 0, so an admin turning its own access off is never
    logged. RustWorld writes the row for a DISABLEAUTH ON that succeeded, as the admin it was before the command (the
    dispatch's `admin_log_anyway` flag, task cs7-helpers). As GNUWorld: DISABLEAUTH ON by a non-admin and DISABLEAUTH
    OFF when it is not set answer "Invalid option." (SET 234-238, 251-255).
  - h. SET AUTOJOIN ON joins a suspended channel (reachable only by a user forced on it: a suspended channel gives
    every level 0, cs:1966-1974, after the forced level, 1954-1957), as JOIN does (JOINCommand.cc 69-92).
    Not a GNUWorld bug (checked 2026-12-29 with the user): X stays in a suspended channel to enforce the suspension. Burst joins AUTOJOIN channels without a suspension check (cs:414-481), every member's effective access is 0 (cs:1965-1972), `doTheRightThing` deops everyone (cs:4783), login auto-op skips the channel (cs:8608), and SET SUSPEND ON never parts. JOIN has no suspension check either.

### The SET command (`commands/set.rs`)

Words are split as the earlier phases split them (`req.words`, GNUWorld's `StringTokenizer`); `assemble(n)` is
`words[n..].join(" ")`; "upper" is ASCII upper case, as `string_upper` in the earlier phases. In GNUWorld's order:

1. Fewer than 3 words: the usage (`req.command.usage()`), true (SET 61-64).
2. `isAuthed(theClient, true)` (`authed_or_tell`): not logged in, the not-logged-in notice, false (68-71).
3. Word 1 not starting with `#`: the user options (77-440), with `option = upper(word 1)`, `value = upper(word 2)`;
   a name no user option takes is answered `invalid_option` (158, "Invalid option."), true (437-439). A `*` is not a
   channel here: `SET * …` is a user option, an invalid one.
4. Else the channel options (442-2031): the network channel (`tmpChan`, 442); the registered channel by word 1, else
   `chan_not_reg` (7) with word 1 as typed, false (446-454); `level` = `effective_access_level(user, channel, notify
   = false)` (458); `option = upper(word 2)`; `value = upper(word 3)` or empty with fewer than 4 words; `reason =
   assemble(4)` or empty with fewer than 5 (459-471).
5. LOCKED first (477-505, admin task), so an admin can always turn it off.
6. The locked-channel check (511-520): the channel has `F_LOCKED` and the sender's admin level is below 600: "The
   channel settings for %s have been locked by a cservice administrator and cannot be changed." (1038, the channel's
   registered name), true.
7. The option by name, to the admin or the manager module; any other name (phase 9's, KEYWORDS, NOVOICE, WELCOME,
   anything) `mode_invalid` (117), true (2029-2031).

The shared replies (helpers task): `syntax_on_off(option)` = `set_cmd_syntax_on_off` (99, "value of %s must be ON or
OFF") with the option upper; `set_status(option, channel, on)` = `set_cmd_status` (98, "%s for %s is %s") with the
option upper, the channel's registered name and `ON`/`OFF`; `on_off(value) -> Option<bool>` (`ON` → true, `OFF` →
false, else none). Every reply is in the sender's language (`getResponse(theUser, …)`), except LANG's (the new one)
and NOFORCE's notices to the forced users (theirs).

### User options (task cs7-user; SET 77-440)

Every branch returns true unless stated. "Write `F_X`" means V1's flag write on the sender's row; on ON it sets, on
OFF it clears.

- **INVISIBLE** (82-107), **NOADDUSER** (109-134), **AUTOHIDE** (136-161): ON or OFF writes `F_INVIS` (0x04),
  `F_NOADDUSER` (0x200), `F_AUTOHIDE` (0x8000) and answers `invis_on`/`invis_off` (96/97), `noadduser_on`/`_off`
  (174/175), `autohide_on`/`_off` (197/198); another value: `syntax_on_off`. AUTOHIDE changes nothing on the network
  now (it is read at login, R21).
- **CERTONLY** (163-197): ON with no fingerprint (V5) → `no_fingerprints_registered` (225); ON writes `F_CERTONLY`
  (0x1000), `certonly_on` (195); OFF clears it, `certonly_off` (196); another value `syntax_on_off`. The account
  flags follow (V6).
- **DISABLEAUTH** (223-265): ON: admin level (`admin_access_level`, verify false) above 0 → write `F_NOADMIN` (0x40),
  "You have lost the force :(" (1030), the relay line `%s (%s) set DISABLEAUTH on!` (nick, user name); else
  `invalid_option`. OFF: `F_NOADMIN` set → clear it, "Welcome back, brave Jedi." (1031), relay `%s (%s) set
  DISABLEAUTH off!`; else `invalid_option`. Another value `syntax_on_off`. A DISABLEAUTH ON that wrote its flag sets
  `admin_log_anyway`, so the dispatch writes its adminlog row although the admin level is now 0 (V13g).
- **NOPURGE** (267-313): admin level 0 → `invalid_option`. The target is the sender; when the value is neither ON nor
  OFF the target is `user_record(word 2)` (`=nick` allowed, as `getUserRecord`): unknown → `not_registered` (73) with
  word 2 as typed, true; fewer than 4 words → "SYNTAX: SET NOPURGE user ON|OFF" (1032), **false**; else the value is
  `upper(word 3)`. ON writes the target's `F_NOPURGE` (0x20), "NOPURGE setting for %s is now ON" (1033, the target's
  name); OFF clears it, "… is now OFF" (1034); another value `syntax_on_off` with `NOPURGE`. `last_updated_by` is the
  sender's mask. (V13a.)
- **MAXLOGINS** (315-329; only with `allow_set_maxlogins`, V12): `n = atoi(value)` as an `unsigned int` (the store's
  `atoi` as ADDUSER uses it, then converted as C converts to unsigned: `-1` is huge); `n > 3 || n == 0` → "Max Logins
  cannot be greater than 3 or less than 1" (1035), **false**; else write `maxlogins`, "Max Logins now set to %i"
  (1036), true.
- **LANG** (331-347): the language whose code is `value` (`languages.code`, case-sensitive as stored: the codes are
  upper case, so `fr` matches `FR`): write `language_id`, then `lang_set_to` (114, "Language is set to %s.") with the
  language's name, **in the new language** (GNUWorld sets it before `getResponse`); none → "ERROR: Invalid language
  selection." (1037).
- **TOTP** (349-435; only with `allow_irc_totp` and `enable_totp`, V3; `commands/set/totp.rs`): any logged-in user,
  on its own account (no admin, `F_OPER` or operator gate: V13d); a value other than ON and CONFIRM leaves the branch
  and `invalid_option` answers.
  - ON: `F_TOTP_ENABLED` (0x400) set → "TOTP is already enabled for your account" (1043). Else the key (V4); write
    `totp_key` (with `last_updated`, `last_updated_by`); failure → "Failed to enable TOTP authentication, please
    contact a cservice representative" (1044). Success, in order: "TOTP key set.  Your base 32 encoded secret key
    is: %s" (1045), "Your key in hex string: %s" (1046), only when `totp_qr_url` is set "For QR representation of
    your key, visit : %s" (1047) with the URL (`totp_qr_url`, its `%s` replaced by the base32 key), "Please note,
    this key will never be presented to you again.  NEVER GIVE YOUR KEY TO ANYONE!" (1048), "To confirm TOTP
    activation please configure your device with the above key and type /msg %s set TOTP confirm <token>" (1049, X's
    nick). The key is never logged. All true.
  - CONFIRM: TOTP enabled → 1043 (true); exactly 3 words → "Usage: /msg %s set totp CONFIRM <token>" (1050, X's nick,
    true); no stored key → "Before confirming TOTP it must be enabled using /msg %s set TOTP on" (1051, true); the
    token is word 3 as typed, checked with `auth::crypto::totp_valid(&user.totp_key, token, req.now)` (the check
    LOGIN uses, auth/mod.rs 312-318, at the local clock as `time(NULL)`): `Err` → "TOTP key validation failed due to
    an error, please contact CService representative" (1052) and an ERROR log naming the user (not the token),
    **false**; `Ok(false)` → "TOTP validation failed, invalid key, please make sure your device is configured
    properly with the correct key" (1053), **false**; exactly 4 words → "WARNING:  This will enable time-based OTP
    (one time passwords).  Once enabled, in order to login you will require a device to generate the OTP token which
    has the stored secret key.  If you are sure, type: /msg %s set totp CONFIRM <token> -force" (1054, X's nick,
    true); `upper(word 4) == "-FORCE"` → write `F_TOTP_ENABLED`; failure → 1044 (true); success → "TOTP
    Authentication is ENABLED" (1055, true; the account flags follow, V6); else "Invalid option %s" (1056, word 4 as
    typed, true).
- Any other name (NONOTES included, D7): `invalid_option`.

### Admin channel flags (task cs7-admin; SET 477-883, 1632-1659)

Each checks the sender's admin level (`admin_access_level`, verify false) against its level in the table; below it,
the usage line, true (V13f). Then ON/OFF (`value`); another value (empty included) `syntax_on_off`, true. Then V1's
flag write on the channel row and `set_status(option, channel, <the flag after>)`, true.

- **LOCKED** (477-505) `F_LOCKED` 0x100, level 600; runs before the locked-channel check.
- **CAUTION** (522-550) `F_CAUTION` 0x40, 501. **NOREG** (552-580) `F_NOREG` 0x04, 750. **SPECIAL** (582-610)
  `F_SPECIAL` 0x02, 750. **NEVERREG** (612-640) `F_NEVREG` 0x08, 750. **NOPURGE** (642-669) `F_NOPURGE` 0x01, 501
  (the channel's: a `#` word 1; the user's is the user option). **TEMPMAN** (723-751) `F_TEMP` 0x20, 501.
  **VACATION** (753-780) `F_VACATION` 0x80, 501. **MIA** (856-883) `F_MIA` 0x400, 800.
- **SUSPEND** (671-721) `F_SUSPEND` 0x10, 600: after the level, an empty `reason` → "No reason given!  You must
  specify a reason after ON/OFF" (1039, two spaces as written), true, before the value is looked at. Then the write;
  then the `channellog` row (`write_channel_log`) of event 19 (`EV_SUSPEND`) with "suspend reason: <reason>" on ON,
  20 (`EV_UNSUSPEND`) with "unsuspend reason: <reason>" on OFF; the relay line "%s (%s) has suspended %s" or "%s (%s)
  has unsuspended %s" (nick, user name, channel name); on ON `deop_all_on_chan` (it does nothing unless the channel is
  on the network, X in it and opped); then the status reply. (V13b.)
- **NOFORCE** (786-854) `F_NOFORCE` 0x400000: admin level 0 → usage, true; below 1000 → `insuf_access` (3),
  **false**; then as the others (write, status). On ON, after the status reply (V7): for each forced entry of the
  channel (`rt.force`, user-id order) with a level below 1000 (`immune::noforce`): to every session of that user
  (`notice_all_authed`, online only) `set_status("NOFORCE", channel, ON)` in its language, the entry removed, then
  `rem_temp_access` (144, "Removed your temporary access of %i from channel %s") with the level and the channel's
  name. No `channellog` row (GNUWorld's is a TODO comment, 821-822).
- **COMMENT** (1632-1659), level 600 (usage below): `comment = assemble(3)`; over 200 bytes → "The COMMENT can be a
  maximum of 200 chars!" (1040), true; write `comment`; empty → "COMMENT for %s is cleared." (1041), else "COMMENT for
  %s is: %s" (1042). True.

### Channel manager options (task cs7-manager; SET 885-997, 1304-1630)

Each checks `level` (step 4) against its level; below it `insuf_access` (3), true unless stated. ON/OFF as above.

- **OPLOG** (885-910) `F_OPLOG` 0x08000000, 500: write, status.
- **NOOP** (912-939) `F_NOOP` 0x40000, 500: ON → write, `deop_all_on_chan`; OFF → write; status.
- **STRICTOP** (970-997) `F_STRICTOP` 0x20000, 500: ON → write, `deop_all_unauthed_on_chan`; OFF → write; status.
- **AUTOTOPIC** (1304-1330) `F_AUTOTOPIC` 0x80000, 450: ON → write, `do_auto_topic`; OFF → write; status.
- **AUTOJOIN** (1332-1371) `F_AUTOJOIN` 0x200000, 500: ON → write, `join_registered_channel` (in_chan, the burst
  join with `+R` and the channel TS, the count only when X was out, V8), then the status; OFF → write, the status,
  then, only when X is in it (`in_chan`, V8), `part_registered_channel` with no reason. (V13h.)
- **USERFLAGS** (1373-1429), 450, the refusal returns **false**: an empty value shows the current `userflags`; else
  `NONE` 0, `OP` 1, `VOICE` 2, a numeric value (`is_numeric`) its `atoi`, anything else 3; outside 0-2 →
  `userflags_syntax` (100), **false**; else write `userflags`. Reply `userflags_status` (101, "USERFLAGS for %s is
  %s") with `NONE`/`OP`/`VOICE`, true.
- **DESCRIPTION / DESC** (1459-1496), 450: `desc = assemble(3)` (as typed); the level; over 380 bytes →
  `desc_max_len` (106) with 380; over 300 characters → the same with 300 (V9); write `description`; empty →
  `desc_cleared` (107), else `desc_status` (108) with the name and the text; then, with `F_AUTOTOPIC`,
  `do_auto_topic`. True.
- **URL** (1498-1535), 450: `url = assemble(3)`; over 128 bytes → `url_max_len` (109) with 128 (`url` is
  `VARCHAR(128)`); write `url`; `url_cleared` (110) / `url_status` (111); with `F_AUTOTOPIC`, `do_auto_topic`. True.
- **MODE** (1602-1630), 450: the channel not on the network → `no_such_chan` (116) with word 1 as typed, **false**;
  the network channel's modes (`text::mode_string`, GNUWorld's `getModeString`), with `F_FLOATLIM` (0x200) passed
  through `channel::strip_modes(…, "l")` (`stripModes`); write `channel_mode` (V10); `set_status("MODE", channel,
  <the modes>)` with the modes in place of ON/OFF. True. (V13c.)

### Response ids of RustWorld's own (helpers task, all at once)

Added to `commands/responses.rs` (`ALL` grows to 50) and `docs/mod/cservice-responses.sql` (regenerated from
`english_rows_script`; the existing test checks they agree): 1030 "You have lost the force :(", 1031 "Welcome back,
brave Jedi.", 1032 "SYNTAX: SET NOPURGE user ON|OFF", 1033 "NOPURGE setting for %s is now ON", 1034 "NOPURGE setting
for %s is now OFF", 1035 "Max Logins cannot be greater than 3 or less than 1", 1036 "Max Logins now set to %i", 1037
"ERROR: Invalid language selection.", 1038 "The channel settings for %s have been locked by a cservice administrator
and cannot be changed.", 1039 "No reason given!  You must specify a reason after ON/OFF", 1040 "The COMMENT can be a
maximum of 200 chars!", 1041 "COMMENT for %s is cleared.", 1042 "COMMENT for %s is: %s", and the TOTP texts 1043-1056
exactly as quoted in "User options". Each constant's doc comment cites its SETCommand.cc line.

### Config (helpers task)

- `allow_set_totp` renamed `allow_irc_totp` (config.rs, its tests, `examples/modules/cservice.toml`,
  `docs/mod/cservice.md`): "SET TOTP ON and CONFIRM (commented out in GNUWorld, SETCommand.cc 349-435); needs
  `enable_totp`".
- New `totp_qr_url` (string, default unset; `""` is unset): the QR line's URL; must contain exactly one `%s` and no
  other `%` (else a config error naming the key). The example shows GNUWorld's URL commented out:
  `# totp_qr_url = "https://cservice.undernet.org/genqr.php?code=%s&name=UnderNet"`.
- `allow_set_maxlogins` is unchanged (phase 1).

### The column widening (task cs7-manager; V10)

RustWorld already changes GNUWorld's database in one place: the notify triggers. They are installed at the module's
load by `store/notify.rs` `install`, not by a core migration: the core runs a module's migrations with `search_path`
set to the module's own schema only, and they have no down path (notify.rs module doc). The install runs in one
transaction with `lock_timeout` 5 s and an advisory lock. It records its version in `rustworld_cservice.meta`, and its
DBA script `docs/mod/cservice-triggers.sql` is generated by `install_script` (a test checks they agree). The widening
goes through the same install:

- A new step in `steps`: when `channels.channel_mode`'s `character_maximum_length` (`information_schema.columns`,
  for the schema that holds GNUWorld's `channels`) is below 52, `ALTER TABLE <schema>.channels ALTER COLUMN
  channel_mode TYPE VARCHAR(52)`. The privilege is "ownership of table <schema>.channels". The column is never
  narrowed: 52 or wider, or `text`, means no step. The meta row needs no new name: the column itself is checked at
  every load. In PostgreSQL, raising a `varchar` limit changes only the catalog, with no table rewrite, under a brief
  ACCESS EXCLUSIVE lock that the 5 s `lock_timeout` bounds.
- A database user without the ownership gets `Install::NoPrivilege` for this step, as for a trigger, and the module
  still loads. Its WARN names the column and says that a SET MODE string over 26 characters will fail to be stored
  until `docs/mod/cservice-triggers.sql` is run by the table's owner.
- `install_script` adds the `ALTER TABLE channels ALTER COLUMN channel_mode TYPE VARCHAR(52)` statement. The script's
  header says "the notify triggers and the `channels.channel_mode` widening".
- `uninstall_script` leaves the column wide and says so in its header. Narrowing it again could fail on stored rows.
  GNUWorld reads the column into a `std::string` and writes it back whole, so it runs on the wider column unchanged,
  and its own long SET MODE commits then succeed too.
- The load's schema check (`store/schema.rs`) accepts `channel_mode` of any width.
- **cservice-api** (`/Users/erik/Code/cservice-api`, shares the database; not changed by this phase). Its base
  migration creates `channel_mode VARCHAR(26)` (db/migrations/20221228134327_cservice_schema.up.sql 41). So a
  database it creates gets the widening from X's first load with ownership, or from the script. Its model is
  `pgtype.Text` (models/models.go 82), and its queries write only `''` (db/queries/channel.sql 159, 184), so no code
  needs the width. What it needs, documented in `docs/mod/cservice.md` "Database" for its maintainers: a migration
  `ALTER TABLE channels ALTER COLUMN channel_mode TYPE VARCHAR(52)`, so that its fresh databases and its tests match
  production. Its down migration should leave the column as it is, for the reason above.

## Decisions of 2026-12-29

The user decided every question this spec raised, so none is left for the build:

1. SET MODE's width: `channels.channel_mode` widened to `VARCHAR(52)`, logged as GNUWorld bug CS-72 (V10).
2. SET's other hard-coded English texts: response ids 1030-1042 with the English fallback, as U4h (V11).
3. `allow_set_totp` is renamed `allow_irc_totp`, with no alias (V3, D15).
4. SET TOTP's gate is dropped: every logged-in user may enable TOTP on its own account (V13d).
5. V13 a, b, c, e, f and h stay as GNUWorld. V13g is changed: DISABLEAUTH ON writes its adminlog row.

## Relevant Files

- `specs/2026-12-23-mod-cservice-port.md` (decisions, phases 7 and 9), `specs/2026-12-27-mod-cservice-phase-6.md`,
  `specs/cservice-deviations.md` (D6, D7, D14, D15, D17, D18, R7, R21, T4, T6, T36, T37, T38, U3, U4h, U8),
  `specs/cservice-parity-ledger.md`, `docs/mod/cservice.md`, `docs/gnuworld-bugs.md` (CS-54, CS-60, CS-65).
- `crates/mod-cservice/src/`: `dispatch.rs` (SET at 220-226: to `landed`; `Request`; `admin_log_user`),
  `commands/common.rs` (`authed_or_tell`, `write_channel_log`, `nick_user_host`, `is_oper`),
  `commands/responses.rs`, `commands/chaninfo.rs` (`EV_CHANNEL_SUSPEND` 19), `commands/force.rs`
  (`REM_TEMP_ACCESS`), `access.rs` (`admin_access_level`, `effective_access_level`, `is_forced`),
  `channel/enforce.rs` (`deop_all_on_chan`, `deop_all_unauthed_on_chan`, `do_auto_topic`), `channel/mod.rs`
  (`join_registered_channel`, `part_registered_channel`, `strip_modes`), `text.rs` (`is_numeric`, `mode_string`),
  `store/texts.rs` (`atoi`, the language by code), `store/users.rs` (`set_flags`), `store/channels.rs`
  (`clear_flags`), `levels.rs` (the phase 6 write-then-cache pattern), `sync.rs` (`reload`, `on_changes`,
  `web_auto_topics`), `cache/change.rs` (`Origin`), `cache/mod.rs` (`user_record`, the fingerprints),
  `cache/records/flags.rs`, `auth/crypto.rs` (`random_bytes`, `base32_decode`, `totp_valid`), `auth/mod.rs` (LOGIN's
  TOTP check 312-318), `auth/common.rs` (`notice_all_authed`), `accounts.rs` (`FLAG_MAP`), `config.rs`.
- GNUWorld: `SETCommand.cc` (all); `cservice.cc` 213-216, 866-880, 1443-1500, 1702-1712, 1868-1902, 1936-2008,
  2106-2118, 4556-4668, 5406-5421, 5888-5906, 6555-6580, 9082-9125; `cservice.h` 391-398; `sqlUser.cc` 143-175;
  `sqlChannel.cc` 101-102, 252-292; `levels.h` 109-152; `responses.h`; `cservice_config.h`; `doc/cservice.sql`
  (`users`, `channels`); `JOINCommand.cc` 55-92.
- `crates/mod-cservice/src/store/notify.rs` (`install`, `steps`, `install_script`, `uninstall_script`: the
  mechanism V10's widening joins), `store/schema.rs`; `docs/mod/cservice-triggers.sql`, `cservice-uninstall.sql`.
- ircu2 (`/Users/erik/Code/ircu2`): include/channel.h 47, 94-120, 247; ircd/channel.c 2415-2440;
  ircd/ircd_features.c 333. GNUWorld src/Channel.cc 467-526 (`getModeString`).
- cservice-api (`/Users/erik/Code/cservice-api`, read only): db/migrations/20221228134327_cservice_schema.up.sql 41,
  models/models.go 82, db/queries/channel.sql 159, 184.
- `tools/cservice-diff/` (`README.md`, `diff.py`, `aclstage.py`, `readstage.py`, `presence.py`, `seedgen.py`,
  `seed.sql`).

### New Files

- `crates/mod-cservice/src/commands/set.rs` (entry, steps 1-7, shared replies) with `set/tests.rs`.
- `crates/mod-cservice/src/commands/set/user.rs`, `set/totp.rs`, `set/admin.rs`, `set/manager.rs`, each with a
  `tests.rs` beside it (`set/user/tests.rs` and so on).
- `crates/mod-cservice/src/writes.rs` with `writes/tests.rs`: the user and channel writes followed by the cache (V1).
- `tools/cservice-diff/setstage.py`; `specs/cservice-diff-phase-7.md`.

## Implementation Phases

### Phase 1: Foundation
The helpers task: the SET entry and routing, the shared replies, the store writes and the cache follow-up with
`Origin::Own`, every response id, the config keys. The option modules exist as stubs.

### Phase 2: Core Implementation
Three builder tasks, one per option group, each in its own files, each reviewed.

### Phase 3: Integration & Polish
Docs, ledger and deviations; the parity audit; the differential stage 7 and the rerun of stages 1-6; the final
review and validation.

## Team Members

- Phase Builder
  - **Role**: builds each builder task in a worktree off `feat/mod-cservice-phase-7`, TDD, citing GNUWorld lines;
    adds the bug-log entries its task ports; the docs, ledger and deviations task
  - **Agent Type**: builder
- Parity Auditor
  - **Role**: read-only review of each builder task, then the whole phase, against SETCommand.cc line by line
  - **Agent Type**: reviewer
- Differential Tester
  - **Role**: adds stage 7 to `tools/cservice-diff`, runs it and stages 1-6 on the csdiff mesh, records the results
  - **Agent Type**: tester
- Final Validator
  - **Role**: runs every validation command and checks every acceptance criterion
  - **Agent Type**: validator

## Review Policy

- **Review After**: each task (the helpers and each builder task), then the whole phase (parity audit), then a final
  re-audit after the differential run's fixes
- **Fix Loop Trigger**: Critical and Important
- **Max Retries**: 3
- **Skip Review For**: researcher, validator

## Step by Step Tasks

The builder tasks run one after the other (Background false): their source files are disjoint, but each may append
to `docs/gnuworld-bugs.md` in its own commit (the same-commit rule, with the reserved ids), and they share
the one target directory.

### 1. Helpers: dispatch, parsing, gating, writes, ids, config
- **Task ID**: cs7-helpers
- **Depends On**: none
- **Description**:
  - `commands/set.rs`: steps 1-7 of "The SET command"; `on_off`, `syntax_on_off`, `set_status`; two gates:
    `admin_gate(m, ctx, req, user, needed) -> bool` (the usage line when the admin level is below `needed`) and
    `level_gate(m, ctx, req, level, needed) -> bool` (`insuf_access` when below); routing by option name to
    `user::run`, `totp::run`, `admin::locked`, `admin::run`, `manager::run`. The four option modules are created as
    stubs: every user option answered `invalid_option`, LOCKED a no-op that falls through to step 6, every admin and
    manager option `mode_invalid`; tasks 3, 5 and 7 replace their bodies without touching `set.rs` (the routing
    table lists every option name of the phase: a name moves from stub to real only inside its module).
  - `dispatch.rs`: SET to `landed` with `async_handler!(set::set)` (points 6, phase 7, the syntax unchanged). A
    field `admin_log_anyway: bool` on `Cservice` (V13g): cleared before each command runs. When a command that
    returned true has set it, the dispatch writes the adminlog row for the user the client was bound to before the
    command, whatever that user's admin level is now. Otherwise `admin_log_user` decides, as before.
  - `store/users.rs`: `update_flags(pool, id, set, clear, by) -> Result<Option<u32>>` (`flags = (flags | $set) &
    ~$clear`, never `F_LOGGEDIN` set, `last_updated`, `last_updated_by`, `RETURNING flags`; `None`: no row),
    `set_language(pool, id, language_id, by)`, `set_maxlogins(pool, id, n, by)`, `set_totp_key(pool, id, key, by)`.
    `store/channels.rs`: `update_flags(pool, id, set, clear)` (as `clear_flags`, which becomes a call of it) and
    `set_column(pool, id, ChannelColumn, value)` for `description`, `url`, `comment`, `channel_mode` (text) and
    `userflags` (INT2), with `last_updated`.
  - `cache/change.rs` `Origin::Own`; `sync.rs`: `reload_with(ctx, net, keys, origin)` (`reload` is it with
    `Origin::Notify`); `on_changes` skips `web_auto_topics` for `Own`.
  - `writes.rs` (as `levels.rs`): `write_user_flags`, `write_user_language`, `write_user_maxlogins`,
    `write_user_totp_key`, `write_channel_flags`, `write_channel_column`, each the store write then
    `reload_with(…, Origin::Own)` of the row, returning `Written` (`levels::Written`, moved or reused), ERROR on
    failure (V1).
  - `commands/responses.rs` 1030-1056; `docs/mod/cservice-responses.sql` regenerated.
  - Config (above): `allow_irc_totp`, `totp_qr_url`, the load WARN of V3; `examples/modules/cservice.toml`;
    `docs/mod/cservice.md`'s config table and Switches paragraph.
  - `docs/gnuworld-bugs.md`: CS-60's Where and Ledger (V1).
- **Files**:
  - creates: crates/mod-cservice/src/commands/set.rs
  - creates: crates/mod-cservice/src/commands/set/tests.rs
  - creates: crates/mod-cservice/src/commands/set/user.rs
  - creates: crates/mod-cservice/src/commands/set/totp.rs
  - creates: crates/mod-cservice/src/commands/set/admin.rs
  - creates: crates/mod-cservice/src/commands/set/manager.rs
  - creates: crates/mod-cservice/src/writes.rs
  - creates: crates/mod-cservice/src/writes/tests.rs
  - modifies: crates/mod-cservice/src/commands/mod.rs
  - modifies: crates/mod-cservice/src/lib.rs
  - modifies: crates/mod-cservice/src/dispatch.rs
  - modifies: crates/mod-cservice/src/store/users.rs
  - modifies: crates/mod-cservice/src/store/channels.rs
  - modifies: crates/mod-cservice/src/cache/change.rs
  - modifies: crates/mod-cservice/src/sync.rs
  - modifies: crates/mod-cservice/src/commands/responses.rs
  - modifies: crates/mod-cservice/src/config.rs
  - modifies: crates/mod-cservice/src/config/tests.rs
  - modifies: docs/mod/cservice-responses.sql
  - modifies: examples/modules/cservice.toml
  - modifies: docs/mod/cservice.md
  - modifies: docs/gnuworld-bugs.md
- **Tests**: `set/tests.rs`: usage under 3 words (true); not logged in (the notice, false); a `*` word 1 is a user
  option (`invalid_option`); unregistered channel (`chan_not_reg` with the word as typed, false); `value` and
  `reason` parsing at 3, 4, 5 and 6 words; the locked-channel refusal at admin 599 and its bypass at 600; an unknown
  channel option and each phase 9 name → `mode_invalid` (true), on a locked channel the lock refusal first; the
  return value decides the adminlog row (one true and one false branch by an admin); `admin_log_anyway` writes the
  row for a sender whose admin level is 0 after the command, and is cleared for the next command. `writes/tests.rs` against PG:
  each store write's columns (`last_updated` the DB's time, `last_updated_by`), the bit operations keep a bit the
  "web" set between the cache read and the write, `F_LOGGEDIN` never written; the cache after each write; a failed
  write (no row, a dropped column in a temporary database) leaves the cache; the NOTIFY echo of each write reports no
  change; a description write on an AUTOTOPIC channel through `Origin::Own` sets no topic (T4 not run) and its echo
  sets none either. Config: defaults (`allow_irc_totp` false, `totp_qr_url` unset), `allow_set_totp` now refused as
  unknown, `totp_qr_url` with no or two `%s` or a `%d` refused naming the key, the WARN. The responses test (ids,
  SQL file) passes.
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 2. Review: helpers
- **Task ID**: review-cs7-helpers
- **Depends On**: cs7-helpers
- **Description**: Audit `set.rs` against SET 58-75, 437-520, 2029-2031; the writes against V1, R7, T36, U3 (columns,
  bit operations, `Origin::Own`, the echo); the ids and texts against SETCommand.cc; the config against V3. Confirm no
  GNUWorld table or column is created or altered.
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer
- **Background**: false

### 3. User options, MAXLOGINS and TOTP
- **Task ID**: cs7-user
- **Depends On**: review-cs7-helpers
- **Description**: "User options" above, in `set/user.rs` and `set/totp.rs`; `auth::crypto::base32_encode` (RFC
  4648, upper case, padding only past a whole 5-byte group, so none for 20 bytes); CERTONLY's fingerprint count
  (V5). Bug log: CS-65's RustWorld and Ledger columns (V5), new **CS-67** (V4: SETCommand.cc 359-367, commented out;
  "the TOTP key is drawn from `rand()` seeded with the clock, 20 printable bytes"; effect: a key guessable from the
  time it was made, about 131 bits; RustWorld fixed) and **CS-68** (V6: SETCommand.cc 163-189; "SET CERTONLY changes
  `F_CERTONLY` without `sendAccountFlags`"; effect: the network keeps the old `X_CERTONLY` until the next login;
  RustWorld fixed) and **CS-74** (V13g: cservice.cc 866-868 with SETCommand.cc 223-240; "the adminlog row is decided
  by the admin level after the command, which SET DISABLEAUTH ON has just made 0"; effect: an admin turning its own
  access off is never logged; RustWorld changed), with the Counts. The cache has only a fingerprint-to-user lookup
  (`fingerprint_user`): add `fingerprint_count(user_id)` beside it.
- **Files**:
  - modifies: crates/mod-cservice/src/cache/mod.rs
  - modifies: crates/mod-cservice/src/commands/set/user.rs
  - modifies: crates/mod-cservice/src/commands/set/totp.rs
  - creates: crates/mod-cservice/src/commands/set/user/tests.rs
  - creates: crates/mod-cservice/src/commands/set/totp/tests.rs
  - modifies: crates/mod-cservice/src/auth/crypto.rs
  - modifies: crates/mod-cservice/src/auth/crypto/tests.rs
  - modifies: docs/gnuworld-bugs.md
- **Tests**: every branch and text in order, with its return value: INVISIBLE, NOADDUSER, AUTOHIDE ON/OFF/`maybe`
  (the flag in the row and the cache, `last_updated_by` the sender's mask, the reply in a French user's language);
  CERTONLY ON without and with a fingerprint, OFF, and the account flags pushed to two bound sessions (V6);
  DISABLEAUTH ON by admin 1 (flag, text, relay line, and the adminlog row written although the level is now 0), by a plain user
  and an alumnus (`invalid_option`), OFF set and unset; NOPURGE by a non-admin, self ON/OFF, `SET NOPURGE bob` (false),
  `=nick`, unknown user, `bob maybe`; MAXLOGINS with the switch off (`invalid_option`) and on: `0`, `1`, `3`, `4`,
  `-1`, `abc`, `2abc` (false for the refusals); LANG `FR` (the reply in French), `fr`, `xx`; NONOTES → invalid. TOTP:
  each switch off (`invalid_option`), a plain logged-in user with no admin level, `F_OPER` or operator mode (allowed:
  V13d), a value other than ON and CONFIRM (`invalid_option`), ON (already enabled;
  the key: 32 base32 characters decoding to 20 bytes whose hex is the hex line; two ONs give different keys; the QR
  line present with `totp_qr_url` and absent without; a failed write → 1044), CONFIRM (enabled; 3 words; no key; a
  bad stored key → 1052 and false; a wrong token → 1053 and false; a right token with 4 words → 1054; `-force` →
  enabled, the flags pushed; `-FORCE`; `-other` → 1056), tokens from `hotp` at `req.now` and one step either side.
  `base32_encode`: RFC 4648 vectors and the round trip with `base32_decode`.
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 4. Review: user options
- **Task ID**: review-cs7-user
- **Depends On**: cs7-user
- **Description**: Line by line against SET 77-440 and the V3-V6, V11-V13 rows: texts, ids, gates, return values,
  columns written, the language of each reply, the account flags; the TOTP block's every change listed in V3 and
  nothing else changed; no gate on SET TOTP (V13d); DISABLEAUTH ON's adminlog row (V13g); the key never logged;
  CS-65, CS-67, CS-68 and CS-74 in the bug log.
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer
- **Background**: false

### 5. Admin channel flags
- **Task ID**: cs7-admin
- **Depends On**: review-cs7-user
- **Description**: "Admin channel flags" above, in `set/admin.rs`, LOCKED included. Bug log: new **CS-69** (V7:
  SETCommand.cc 825-850; "NOFORCE ON erases the current `forceMap` entry inside its loop, then increments the erased
  iterator, and uses `getUserRecord(<name>)` unchecked"; effect: undefined behaviour, a crash when a forced user was
  renamed or deleted; RustWorld fixed), with the Counts.
- **Files**:
  - modifies: crates/mod-cservice/src/commands/set/admin.rs
  - creates: crates/mod-cservice/src/commands/set/admin/tests.rs
  - modifies: docs/gnuworld-bugs.md
- **Tests**: each flag at its level boundary (500/501, 599/600, 749/750, 799/800, 999/1000) by admin senders: usage
  below, ON, OFF, a bad and an empty value; the row and the cache; LOCKED ON then a manager's option refused and an
  admin 600's allowed, LOCKED OFF by that admin on the locked channel; SUSPEND without a reason (ON and OFF), ON with
  a reason (the flag, the `channellog` row 19 and its text, the relay line, the deop of every op but `+k` when X is in
  the channel and opped, none when X is not in it), OFF (row 20, no deop); NOFORCE by admin 0 (usage), 999
  (`insuf_access`, false), 1000 ON with forced users of 500, 999 and 1000 (the first two told in their languages,
  online only, and removed; 1000 kept), with a forced user whose row was deleted (removed silently), OFF (no removal);
  COMMENT 599/600, 200 and 201 bytes, empty, a `%` in the text.
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 6. Review: admin channel flags
- **Task ID**: review-cs7-admin
- **Depends On**: cs7-admin
- **Description**: Line by line against SET 477-883 and 1632-1659: levels, the usage replies, the SUSPEND order (write,
  log, relay, deop, reply), NOFORCE's removal and notices (V7), return values; CS-69 in the bug log.
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer
- **Background**: false

### 7. Channel manager options
- **Task ID**: cs7-manager
- **Depends On**: review-cs7-admin
- **Description**: "Channel manager options" above, in `set/manager.rs`. Bug log: new **CS-70** (V8: SETCommand.cc
  1339-1360; "SET AUTOJOIN ON counts a join when X is in the channel already; OFF counts a part and parts when X is
  not in it"; effect: STATUS `*`'s channel count drifts; RustWorld fixed), **CS-71** (V9: SETCommand.cc 1466;
  "DESCRIPTION allows 380 bytes, the column holds 300 characters; the commit's failure is not checked"; effect: X
  reports and uses a description the database never stored; RustWorld fixed), **CS-72** (V10: SETCommand.cc
  1618-1623 with doc/cservice.sql 159; "SET MODE stores the whole mode string, up to 52 characters from ircu2, in
  `channel_mode VARCHAR(26)`; the commit's failure is not checked"; effect: a channel with a long key reports modes
  that are not stored; RustWorld "fixed (column widened)") and **CS-73** (src/Channel.cc 505-523, found while sizing
  the column; "`getModeString` writes the limit with no space after it, so an Apass or Upass that follows is joined
  to it, as in `+lA 50secret `"; effect: with `FEAT_OPLEVELS` on, the stored and burst mode string is garbled;
  RustWorld not ported, since `A` and `U` don't exist on the mesh), with the Counts.
  - The column widening ("The column widening" above): the install step, the scripts, the schema check, and the
    cservice-api note in `docs/mod/cservice.md` "Database".
- **Files**:
  - modifies: crates/mod-cservice/src/commands/set/manager.rs
  - creates: crates/mod-cservice/src/commands/set/manager/tests.rs
  - modifies: crates/mod-cservice/src/store/notify.rs
  - modifies: crates/mod-cservice/src/store/notify/tests.rs
  - modifies: crates/mod-cservice/src/store/schema.rs
  - modifies: docs/mod/cservice-triggers.sql
  - modifies: docs/mod/cservice-uninstall.sql
  - modifies: docs/mod/cservice.md
  - modifies: docs/gnuworld-bugs.md
- **Tests**: each option at its level boundary (449/450, 499/500), a forced sender, a sender on a suspended channel
  (level 0); OPLOG; NOOP ON (every op but `+k` deopped when X is in and opped; nothing when X is out); STRICTOP ON (only
  the unauthenticated ops and those under 100 deopped); AUTOTOPIC ON (the topic `description ( url )`, and with an
  empty url just the description), OFF; AUTOJOIN ON (the burst join, `in_chan`, the count once; again with X in: no
  second count), OFF (the reply, then the part and the count down; with X out: no part, no count); USERFLAGS empty
  (shows 0/1/2 as NONE/OP/VOICE), `NONE`, `op`, `VOICE`, `0`, `2`, `3`, `-1`, `abc`, `99999999999` (false for the
  refusals and the insufficient level); DESC/DESCRIPTION at 300 and 301 characters, 380 and 381 bytes (a 2-byte UTF-8
  text of 200 characters accepted), empty, with and without AUTOTOPIC (one topic, none from the echo); URL 128/129,
  empty; MODE on a channel not on the network (false), with `+ntk key`, with `+l 50` and FLOATLIM (stripped), the
  longest string (all 14 letters, a 23-character key, limit 4294967295: 52 characters, stored and cached), and on a
  database still at `VARCHAR(26)` (the ERROR, GNUWorld's reply, the cache unchanged); every phase 9 name →
  `mode_invalid`. The widening against PG: a fresh GNUWorld schema gets `VARCHAR(52)` at install; a second install
  does nothing; a column at 60 or `text` is left alone; a user without ownership gets `NoPrivilege` naming the
  column, and the module loads; `install_script` and `uninstall_script` agree with the files; the uninstall leaves
  the width.
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 8. Review: manager options
- **Task ID**: review-cs7-manager
- **Depends On**: cs7-manager
- **Description**: Line by line against SET 885-997, 1304-1630: levels and return values, each effect and its order on
  the wire, AUTOJOIN with V8, DESCRIPTION with V9, MODE with V10, the auto-topic once; the widening (its width, the
  lock, the privileges, never narrowing, the scripts, nothing else of GNUWorld's changed); CS-70 to CS-73 in the bug log.
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer
- **Background**: false

### 9. Docs, ledger, deviations
- **Task ID**: cs7-docs
- **Depends On**: review-cs7-manager
- **Description**:
  - `specs/cservice-deviations.md`: D15 (`allow_irc_totp`, needs `enable_totp`, "the user's decision of
    2026-12-29"); a "Phase 7 (2026-12-29)" section with V1-V13 (V13 a-h one row each), each with its GNUWorld lines,
    what RustWorld does, why and its status as given above.
  - `specs/cservice-parity-ledger.md`: a "Phase 7: SET (2026-12-29)" section, rows `S1…` (one per option and per
    branch group: GNUWorld file:line, behaviour, port, test, status), the test module abbreviations, a tally.
  - `specs/2026-12-23-mod-cservice-port.md`: decision 1 gains "except `channels.channel_mode`, widened to
    `VARCHAR(52)` (specs/cservice-deviations.md V10, the user's decision of 2026-12-29)"; decision 6's SET TOTP key
    name; phase 7's text: "SET's channel and user
    options (SETCommand.cc), split into sub-tasks by option group; MAXLOGINS and TOTP behind their switches; the
    flood, take and limit options in phase 9; KEYWORDS, NONOTES, NOVOICE and WELCOME not ported."; phase 9's text
    gains: "with their SET options, moved from phase 7: FLOODPRO, FLOODPROGLINE, MSGFLOOD (MESSAGEFLOOD,
    PRIVMSGFLOOD), NOTICEFLOOD, CTCPFLOOD, FLOODPERIOD (FLOODPRD), REPEATFLOOD (REPFLOOD), MASSDEOPPRO, NOTAKE,
    TAKEREVENGE, JOINLIM, JOINMAX, JOINMODE, JOINPERIOD, FLOATLIM, FLOATMARGIN, FLOATPERIOD, FLOATGRACE, FLOATMAX
    (SETCommand.cc 998-1303, 1431-1457, 1661-2027; until then answered as an unknown option, V2)."
  - `docs/mod/cservice.md`: a "SET" section (the options by group with levels, the effects, the switches, the phase 9
    options, the not-ported ones), the response ids 1030-1056 in "Response ids of RustWorld's own", the
    `limitjoin_*` keys' phase (9, not 7), the Differences section.
  - `docs/gnuworld-bugs.md`: each new entry's columns final, the Counts (mod.cservice 74, total 112 if no other bug
    was found).
- **Files**:
  - modifies: specs/cservice-deviations.md
  - modifies: specs/cservice-parity-ledger.md
  - modifies: specs/2026-12-23-mod-cservice-port.md
  - modifies: docs/mod/cservice.md
  - modifies: docs/gnuworld-bugs.md
- **Tests**: N/A (docs; the docs and responses tests in the crate still pass).
- **Assigned To**: Phase Builder
- **Agent Type**: builder
- **Background**: false

### 10. Parity audit: phase 7
- **Task ID**: audit-cs7
- **Depends On**: cs7-docs
- **Description**: The whole phase against SETCommand.cc, line by line, option by option: texts, ids, levels, branch
  order, return values, every column written, the cache and the echo, the network effects; every deviation in the
  deviations file with the right status, every bug in the bug log, the ledger complete. Report by severity.
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer
- **Background**: false

### 11. Differential stage 7 and the regression
- **Task ID**: cs7-diff
- **Depends On**: audit-cs7
- **Description**:
  - `tools/cservice-diff/setstage.py` and `diff.py` options `--set` (add stage 7 to a run) and `--set-only`, built on
    stage 4's and 6's machinery (`ReadStage`: each scenario on X, then on X2, with its own clients). `seedgen.py`
    gains a SET block (users `set_*`, channels `#set-*`; `seed.sql` regenerated): channel senders at 449, 450, 499,
    500; admin senders on `*` at 1, 500, 501, 599, 600, 749, 750, 799, 800, 999, 1000, an alumnus and one with
    `F_NOADMIN`; a user with a `users_fingerprints` row and one without; NOPURGE targets; channels for the manager
    options (not AUTOJOIN, so only the side under test is in them after its own `JOIN`), the admin flags, a LOCKED
    one, a FLOATLIM one and one with forced users for NOFORCE (the admins FORCE first). Plain users wait 31 s after
    LOGIN and send at most 6 commands each, as stage 6.
  - Compared per scenario: every client's notices; an observer's channel events (the deops of NOOP, STRICTOP and
    SUSPEND, AUTOTOPIC's and DESCRIPTION's topic, AUTOJOIN's join and part); the relay lines; the rows afterwards:
    `users` (flags, `language_id`, `maxlogins`, `last_updated_by`, `totp_key` empty), `channels` (flags,
    `description`, `url`, `comment`, `channel_mode`, `userflags`), `levels` of the channels, `channellog`, `adminlog`.
    A scenario that changes a channel X still holds ends by undoing it (X's cache keeps its half's writes), with
    `!snap` before the undoing, as stage 6.
  - TOTP and MAXLOGINS run with the switches off on X2 (GNUWorld's build has them off): `SET TOTP ON`, `SET MAXLOGINS
    2` answered "Invalid option." on both sides. The switches-on paths are the unit tests'.
  - Expected differences carry their V row tags (V2 for the phase 9 options; D6 for KEYWORDS; V5 CERTONLY ON without
    a fingerprint; V9 a 301-380 character description; V10 a mode string over 26 characters, which X's copy A,
    still at `VARCHAR(26)`, does not store while X2's widened copy B does (the reseed restores copy B from A, and X2's
    restart widens it again); V13d nothing, since TOTP is off on X2; V13g an admin's DISABLEAUTH ON adminlog row,
    in X2's copy only; V13e an admin's `SET TOTP CONFIRM x`, whose adminlog row holds the word on X and `***` on X2;
    V8; B2 and R7 as before; J10 for account flags). Earlier stages' cases that expected SET to be unknown (tag P5) are re-tagged.
  - Then the regression with the phase 7 binary on the csdiff mesh, each after a fresh reseed and an X2 restart and
    warm-up: `diff.py` (stages 1-2), `--login-only`, `--read-only`, `--presence-only`, `--acl-only`, `--set-only`.
  - Results in `specs/cservice-diff-phase-7.md` (as phase 6's: the run's setup, the result table per stage, the
    expected tags, every finding) and a "Stage 7" section in `tools/cservice-diff/README.md`. A finding that is an X2
    bug goes back to the Phase Builder (fix, re-review) before the stage is rerun.
- **Files**:
  - creates: tools/cservice-diff/setstage.py
  - modifies: tools/cservice-diff/diff.py
  - modifies: tools/cservice-diff/seedgen.py
  - modifies: tools/cservice-diff/seed.sql
  - modifies: tools/cservice-diff/README.md
  - creates: specs/cservice-diff-phase-7.md
- **Tests**: the runs themselves: 0 unexpected in stages 1-7.
- **Assigned To**: Differential Tester
- **Agent Type**: tester
- **Background**: false

### 12. Code Review
- **Task ID**: review-all
- **Depends On**: cs7-helpers, cs7-user, cs7-admin, cs7-manager, cs7-docs, cs7-diff
- **Description**: Re-audit after the differential run's fixes: every change since `audit-cs7` against SETCommand.cc
  and the V rows; conventions; the deviations file, the ledger and the bug log complete and consistent. Report issues
  by severity (Critical, Important, Minor).
- **Assigned To**: Parity Auditor
- **Agent Type**: reviewer

### 13. Final Validation
- **Task ID**: validate-all
- **Depends On**: review-all
- **Description**: Run all validation commands, verify every acceptance criterion is met.
- **Assigned To**: Final Validator
- **Agent Type**: validator

## Documentation Requirements

- `docs/mod/cservice.md`: the SET section; `allow_irc_totp` and `totp_qr_url` in the config table and Switches; the
  response ids 1030-1056; the `limitjoin_*` keys' phase.
- `examples/modules/cservice.toml`: `allow_irc_totp`, `totp_qr_url` (commented).
- `docs/mod/cservice-responses.sql`: the English rows 1007-1056.
- `specs/cservice-deviations.md`: D15 and the phase 7 section V1-V13.
- `specs/cservice-parity-ledger.md`: the phase 7 section and its tally.
- `docs/gnuworld-bugs.md`: CS-60 and CS-65 updated; CS-67 to CS-74; the Counts.
- `docs/mod/cservice-triggers.sql` and `cservice-uninstall.sql` regenerated; `docs/mod/cservice.md` "Database" and
  "The notify triggers": the `channel_mode` widening and what cservice-api needs.
- `specs/2026-12-23-mod-cservice-port.md`: phases 7 and 9, decision 6.
- `tools/cservice-diff/README.md` "Stage 7"; `specs/cservice-diff-phase-7.md`.

## Acceptance Criteria

- SET answers, writes and acts as GNUWorld for every ported option, except where a V row says otherwise; the phase 9
  options, KEYWORDS, NONOTES, NOVOICE and WELCOME are answered as unknown options.
- The cache shows each SET write at once, the echo changes nothing, and a SET on an AUTOTOPIC channel sets one topic.
- SET TOTP and SET MAXLOGINS answer "Invalid option." with their switches off, and work as specified with them on
  (unit tests).
- The differential stages 1-7 show 0 unexpected differences.
- `channels.channel_mode` is widened to `VARCHAR(52)` at load when the module's user owns the table, and by the
  generated script otherwise; it is never narrowed; SET MODE stores every mode string `mode_string` can make.
- Every deviation is in `specs/cservice-deviations.md`, with its decision; every GNUWorld bug found is in
  `docs/gnuworld-bugs.md`; the ledger covers phase 7; the audits are clean.
- `cargo fmt --all --check`, clippy `-D warnings`, rustdoc `-D warnings` and nextest pass; no test database or role
  is left.

## Validation Commands

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`
- `cargo nextest run --workspace` (with `RUSTWORLD_TEST_PG`)
- `cargo nextest run -p rustworld-mod-cservice`
- `psql postgres://rw:rw@127.0.0.1:55432/rw -Atc "SELECT datname FROM pg_database WHERE datname LIKE 'rw\_cservice\_%' UNION ALL SELECT rolname FROM pg_roles WHERE rolname LIKE 'rw\_cs\_%'"`
  prints nothing
- `python3 -I tools/cservice-diff/diff.py --set-only` against the csdiff run, and the stage 1-6 commands of task 11
  (results as recorded in `specs/cservice-diff-phase-7.md`)

## Cleanup

- Remove the phase's builder worktrees and their merged branches (`git worktree remove`, `git branch -d`).
- Drop any test database or role the check above lists.
- `cargo clean --profile dev` only if the disk is under 20 GB free, and only after asking the user.
- Leave the csdiff run up; ask the ircu3 session before tearing anything down.

## Notes

- For the user, at the phase end: V3, V4, V5, V10, V11, V12 and V13 a-h are the user's decisions (2026-12-29); V6-V9
  are bugs fixed, awaiting the user; V1 is technical; V2 waits for phase 9. No open question is left.
- The builder tasks are sequential although their source files are disjoint: they share `docs/gnuworld-bugs.md`
  (the same-commit rule, with reserved ids) and the one target directory. Running them in parallel would
  need the bug log's entries moved to the docs task, against the standing rule.
- GNUWorld's `level::set::lang` (500), `alwaysop`, `oponly`, `novoice`, `keywords` and `welcome` are not read by any
  ported branch (LANG has no level).
- An admin's `SET TOTP CONFIRM <token> -force` gets an adminlog row holding the token, as GNUWorld's dispatch writes
  every true-returning admin command (cs:866-880); a used token is worthless after its window. A non-admin's gets no
  row.
