# GNUWorld bugs found while porting

This is a log of every defect in GNUWorld that we found while porting its modules to RustWorld. A defect here
means GNUWorld does the wrong thing: a wrong result, undefined behaviour, a crash risk, lost data, memory that
grows without bound, an off-by-one, a typo in text users see, a security weakness, a race, or a NUL byte that
ends up in a string or in the database. Design choices that RustWorld changed (polling replaced by NOTIFY, the
mesh in place of P10, and so on) are not bugs and are not listed. Neither is dead or commented-out code, unless
it causes a defect.

Each entry points at the row that records it in a parity ledger or deviations file under `specs/`. That row
holds the full detail and the decision. This file only collects the bugs in one place.

GNUWorld source: `/Users/erik/Code/gnuworld`. Paths in **Where** are relative to the module's directory
(`mod.cservice/`, `mod.ccontrol/`, `mod.dronescan/`). In the core section, and for the `doc/` and `src/` files a
module's entry names, they are relative to the tree's root. Line numbers were checked against that tree when the
entry was written. The line numbers refer to GNUWorld branch `feat/core-overhaul` (`ad5b36fc`).

Columns:

- **Found**: how we found it. One of: *code reading* (while porting or auditing), *unit test*, or
  *differential run*, with the run's file under `specs/`, when GNUWorld's X was seen doing it live.
- **Ledger**: the row id and the file it is in.
- **RustWorld**: *fixed* (RustWorld does not have the bug), *changed* (RustWorld does something else, as decided
  in the row), *kept as GNUWorld* (copied on purpose, for parity) or *not ported* (the code is not ported yet,
  or will not be).

**Adding an entry.** Give a new bug the next free number in its module's section (CS-, CC-, DS- or GW- for the
core). Never renumber or reuse an entry, so links to it stay valid; if an entry turns out wrong, strike it out
and say why. Fill every column, record how the bug was found (name the run's file when it was seen live), add the
ledger row that records it, and update the counts at the end.

## mod.cservice

| # | Where | Bug | Effect | Found | Ledger | RustWorld |
|---|---|---|---|---|---|---|
| CS-1 | cservice.cc:3995-4003 | `checkReviews`' `NOT EXISTS` objection subquery is not tied to the channel being reviewed. | One objection to any application blocks the review of every application. | code reading | `B1` cservice-deviations | fixed |
| CS-2 | cservice.cc:3163-3182 (`logAdminMessage`), 3189-3208 (`logPrivAdminMessage`) | Every relay-channel line ends with a stray NUL byte on the wire. Topics that X sets end with the same byte. The code that adds it has not been found (`sendText`, src/server.cc:2281, does not add it). | A trailing NUL, or a trailing space in clients, on every relay line and on topics X sets. | differential run (`specs/cservice-diff-phase-1.md` U1; also phases 3, 5 and 6) | `B2` cservice-deviations | fixed |
| CS-3 | cservice.cc:2021-2042 | `getHelpMessage` changes the topic to `SET <topic>` before it retries in English, so for a non-English user the English `<topic>` is never tried. | None with the shipped help data. | code reading | `P2` cservice-deviations | fixed |
| CS-4 | cservice.cc:2236-2263 | `expireSilence` clears the ignored flag only on the client the ignore was set for. | Other clients that the same mask ignored stay ignored until they quit. | code reading | `P13` cservice-deviations | changed |
| CS-5 | cservice.cc:591 | `ipFloodMap` gets an entry for every address that messages X and never drops any. | Memory grows with every address that ever talked to X. | code reading | `P15` cservice-deviations | changed |
| CS-6 | cservice.cc:626-633, 663-670 | The flood relay line names the first two words of the flooded line. | A flooded `NEWPASS <passphrase>` or `SUSPENDME <password>` puts the password in the relay channel. | code reading | `R9` cservice-deviations | fixed |
| CS-7 | sqlUser.cc:136-137 | `setAllMembers` sets `failed_logins` and `failed_login_ts` to zero every time the row is reloaded. | Any web change to a user, or X's own commit seen by the next poll, resets the failed-login count, so alerts come late or not at all. | code reading; seen in `specs/cservice-diff-phase-3.md` (finding 3) | `Q1` cservice-deviations | fixed |
| CS-8 | cservice.cc:2899-2913 | `updateFingerprints` returns early when the table is empty, before it clears the map. | The last fingerprint deleted stays in memory until a restart, and its certificate still logs in. | code reading | `Q6` cservice-deviations | fixed |
| CS-9 | sqlChannel.cc:312-313 | `setAllFlood` returns without touching the periods when `flood_pro` is 0. | A channel whose FLOODPRO was turned off keeps applying its old flood limits. | code reading | `Q11` cservice-deviations | fixed |
| CS-10 | cservice.cc:135-145 | If the `DELETE FROM webnotices` at attach time fails, the relay timer is never started. | One transient database error stops web notices for good, until a restart. | code reading | `Q12` cservice-deviations | changed |
| CS-11 | cservice.cc:3060-3069, 3175-3178 | When the relay channel is not on the network, the web relay only warns and deletes the notices anyway. | Web notices are lost unsent. | code reading | `Q17` cservice-deviations | kept as GNUWorld (to ask) |
| CS-12 | cservice.cc:3063-3068 | The relay deletes `WHERE created_ts <= <the last one read>`. | A notice inserted in the same second, after the SELECT, is deleted without ever being sent. | code reading | `Q18` cservice-deviations | fixed |
| CS-13 | cservice.cc:2879-2882 | `updateUsers` looks a changed row up in the cache by its new `user_name`. | A user renamed on the web is never found. The cache keeps the old name and flags, and the clients' account flags are not updated. | code reading | `Q19` cservice-deviations | fixed |
| CS-14 | sqlUser.cc:149-174 | `sqlUser::commit` writes the whole row, including the in-memory `F_LOGGEDIN` bit (0x02). | 0x02 is left in `users.flags`, and cservice-api reads it as a channel-limit tier. | differential run (`specs/cservice-diff-phase-3.md`, `specs/cservice-diff-phase-6.md`, tag R7) | `R7` cservice-deviations | fixed |
| CS-15 | cservice.cc:7025, 7217 | `authenticateUser`'s `ipr_ts` is uninitialised when no IP check runs, and is stored on the client. | Undefined value. Whether the client counts as having passed the IP restriction depends on garbage. | code reading | `R8` cservice-deviations | fixed |
| CS-16 | cservice.cc:1640-1651 | An IP-restriction pass is stored on the client, not tied to the account it was earned for. | A client rebound to another account carries the pass over without being checked again. | code reading | `R33` cservice-deviations | fixed |
| CS-17 | cservice.cc:1745-1798 | `checkIPR`: a user whose `ip_restrict` rows have all expired passes, even an admin with `IPR_DEFAULT_REJECT`. | An admin whose restrictions lapsed logs in from anywhere. | code reading; seen in `specs/cservice-diff-phase-3.md` and `specs/cservice-diff-phase-5.md` (tag R22) | `R22` cservice-deviations | fixed |
| CS-18 | cservice.cc:7053-7125 | The checks before the password (suspended, IPR, CERTONLY, missing TOTP token) answer with their reason. | Anyone, without knowing the password, can learn whether an account is suspended, IP-restricted, cert-only or uses TOTP. | code reading; seen in `specs/cservice-diff-phase-5.md` and `specs/cservice-diff-phase-6.md` (tag R37) | `R37` cservice-deviations | fixed |
| CS-19 | cservice.cc:7141-7158 | The SCRAM record is written only when it is empty. | After a password change on the web, the old record stays, so SASL SCRAM-SHA-256 still takes the old password until NEWPASS. | code reading | `R25` cservice-deviations | fixed |
| CS-20 | cservice.cc:7274-7276 | The failed-login alert compares the count from before the failure, with `>`. | With `FAILED_LOGINS` 50 the alert fires on the 52nd failure, and it reports a count one too low. | code reading; seen in `specs/cservice-diff-phase-6.md` (tag R26) | `R26` cservice-deviations | fixed |
| CS-21 | cservice.cc:7269-7270, 7335-7336 | The IPR alert lacks the "0 means 900" default for `FAILED_LOGINS_RATE` that the password alert has. | With the rate set to 0, the IPR alert fires on every failed attempt above the threshold. | code reading | `R30` cservice-deviations | fixed |
| CS-22 | cservice.cc:7333 | The `failed IPR check` relay line has no rate limit. | Every failed attempt is one line in the relay channel, which can flood it. | code reading; seen in `specs/cservice-diff-phase-3.md` (two attempts, two lines) | `R38` cservice-deviations | fixed |
| CS-23 | cservice.cc:7391-7395 | A successful login resets the user's failure count but never the client's own count. | Earlier failures keep counting towards `MAX_FAILED_LOGINS` for that connection. | code reading | `R27` cservice-deviations | fixed |
| CS-24 | cservice.cc:8512, 3198 | The privileged login relay line ends `at level %d)`, with a stray `)`. The missing-channel warning reads "prileved". | Typos in the relay line and the log. | differential run (`specs/cservice-diff-phase-3.md`, `specs/cservice-diff-phase-6.md`, tag R28) | `R28` cservice-deviations | fixed |
| CS-25 | cservice.cc:8805 | Saved notices are passed to `Notice` as the printf format. | A `%` in a web notice is undefined behaviour: garbage or a crash at login. | code reading | `R17` cservice-deviations | fixed |
| CS-26 | cservice_crypt.cc:174-186 | `parse_scram_sha256_record` accepts any `int` iteration count. | A record written by another party with a huge count makes one login run PBKDF2 for minutes, which blocks X. | code reading | `R32` cservice-deviations | changed |
| CS-27 | SUSPENDMECommand.cc:51-55 | SUSPENDME checks the password without counting a failure, and has no cap on wrong attempts. | A logged-in client can guess the account's password at its flood rate. | code reading | `R36`, `R40` cservice-deviations | fixed |
| CS-28 | SUSPENDMECommand.cc:68-71 | SUSPENDME sets the flag and pushes the account flags before the commit, then ignores the commit's result. | When the write fails, X and the network see the account as suspended but the database does not. | code reading | `R16` cservice-deviations | changed |
| CS-29 | NEWPASSCommand.cc:128-145 | NEWPASS sets the new password in memory before the commit. | When the write fails, X checks the new password and the database holds the old one. | code reading | `R15` cservice-deviations | fixed |
| CS-30 | HELLOCommand.cc:148-151 | The password index `1 + 62.0*rand()/(RAND_MAX+1.0)` can reach `validChars[62]`, the NUL terminator, and never picks index 0 (`a`). | About 12 % of the generated passwords contain a NUL. The user is told a password that does not work. | code reading | `R12` cservice-deviations | fixed |
| CS-31 | HELLOCommand.cc:133-135 | The e-mail check compares `lower(email)` with the address as typed. | An address typed with capitals is never found, so one e-mail address can register several accounts. | code reading | `R12` cservice-deviations | fixed |
| CS-32 | HELLOCommand.cc:158-159; sqlUser.cc:338-343 | The name and e-mail are escaped with `escapeSQLChars` twice: once in HELLO, once in `Insert`. | An e-mail address containing `'` or `\` is stored with those characters doubled. | code reading | `R12` cservice-deviations | fixed |
| CS-33 | cservice.cc:8890-8897; NEWPASSCommand.cc:91-100; HELLOCommand.cc:149 | Salts and generated passwords come from `rand()`. The salt index `1 + 64.0*rand()/...` never picks `a` or `_`. | Salts and generated passwords are predictable. | code reading | `R12` cservice-deviations | fixed |
| CS-34 | cservice.cc:8915-8923 | `CryptPass` ends `output` with `std::ends`, so the stored password carries a NUL. HELLO's INSERT writes it into the query text, and libpq cuts the query at the NUL. | HELLO's INSERT fails with a syntax error, so HELLO never creates an account. | code reading | `R13` cservice-deviations | fixed |
| CS-35 | HELLOCommand.cc:171-185 | HELLO ignores `Insert`'s result. | It tells the client a password for an account that was never made, then blocks the client's IP. | code reading | `R14` cservice-deviations | fixed |
| CS-36 | HELLOCommand.cc:183-185 | `helloIPList` entries are never removed when they expire. | Memory grows with every address that ever used HELLO. | code reading | `R18` cservice-deviations | changed |
| CS-37 | cservice.cc:862-880; doc/cservice.sql:788 | The `adminlog` INSERT writes the arguments uncut into `VARCHAR(255)`. | A command whose arguments are over 255 bytes loses its audit row, and X posts an SQL error to the relay channel. | differential run (`specs/cservice-diff-phase-6.md`, tag S6) | `S6` cservice-deviations | fixed |
| CS-38 | CHANINFOCommand.cc:669 | The last purge reason, read from the database, is passed to `Notice` as the printf format. | A `%` in the purge text is undefined behaviour. | code reading | `S9` cservice-deviations | fixed |
| CS-39 | CHANINFOCommand.cc:763-768 | The welcome line passes one argument to response 207, which has two `%s` (`WELCOME for %s is: %s`). | Undefined behaviour. In practice it shows `WELCOME for <welcome> is: ` with whatever follows on the stack. | differential run (`specs/cservice-diff-phase-4.md`, tag S9) | `S9` cservice-deviations | fixed |
| CS-40 | ACCESSCommand.cc:283-286, 321-324 | "Expires in" is `prettyDuration(currentTime() - (expires - currentTime()))`, but `prettyDuration` counts from the local clock. | The time left is off by the database clock offset. | code reading | `S10` (a) cservice-deviations | fixed |
| CS-41 | ACCESSCommand.cc:54-58; CHANINFOCommand.cc:52-57 | ACCESS and CHANINFO's owners list inner-join `users_lastseen`. | A user without a `users_lastseen` row is left out of ACCESS and of the owners list, though its level is in force. | differential run (`specs/cservice-diff-phase-6.md`, tag S10c) | `S10` (c) cservice-deviations | changed |
| CS-42 | CHANINFOCommand.cc:323-326; sqlUser.cc:302-322 | INFO's suspension time is uninitialised when the user has no `userlog` row. | INFO prints a garbage time for that suspension. | code reading | `S10` (d) cservice-deviations | fixed |
| CS-43 | ACCESSCommand.cc:344-353 | The `>= MAX_ACCESS_RESULTS` test prints "more than 15" when there are exactly 15 results. | Exactly 15 entries are reported as more than 15. | differential run (`specs/cservice-diff-phase-6.md`, tag S12) | `S12` (fixed part, a) cservice-deviations | changed |
| CS-44 | STATUSCommand.cc:189-196 | NOTAKE's text `NOTAKE (\002REV:\002` is closed only for revenge values 1 to 3. | A parenthesis is left open in STATUS. | code reading | `S12` (fixed part, b) cservice-deviations | changed |
| CS-45 | FORCECommand.cc:95-106; UNFORCECommand.cc:80-85 | A second FORCE keeps the first level (`map::insert`) but reports the new one. UNFORCE reports the current admin level, not the level it removed. | The admin is told a level that is not the one in force or removed. | code reading | `S12` (fixed part, c) cservice-deviations | changed |
| CS-46 | ACCESSCommand.cc:335; CHANINFOCommand.cc:291, 696; libgnuworld/misc.cc:521-523 | `prettyDuration(0)` is `Never`, and the responses append ` ago`. | `LAST SEEN: Never ago.` | differential run (`specs/cservice-diff-phase-6.md`, tag S12) | `S12` (fixed part, d) cservice-deviations | changed |
| CS-47 | CHANINFOCommand.cc:121-124 | A language id not found in `languages` is written with the NUL of `std::ends`. | INFO's flags line stops at `LANG=<id>` and loses the flags after it. | code reading | `S13` cservice-deviations | fixed |
| CS-48 | cservice.cc:8661-8686 | The login's auto-modes skip the STRICTOP check ("If the channel is strictop, we op them"). | A user below 100 with AUTOOP is opped at login, then deopped at once by the enforcement. | differential run (`specs/cservice-diff-phase-5.md`, tag T12) | `T12` (b) cservice-deviations | changed |
| CS-49 | INVITECommand.cc:66-79 | The space form tokenises the whole line, command word included, but still stops at index 10. | INVITE takes 9 channels in the space form and 10 in the comma form. | differential run (`specs/cservice-diff-phase-5.md`, tag T12) | `T12` (c) cservice-deviations | changed |
| CS-50 | TOPICCommand.cc:93-101 | The 145-character limit is checked on the body, but X sends `(<user>) <body>`. | Topics longer than the limit are set. | differential run (`specs/cservice-diff-phase-5.md`, tag T12) | `T12` (f) cservice-deviations | changed |
| CS-51 | cservice.cc:444-449 | `BurstChannels` appends `R` to the whole mode string and tests `find('R')` on the whole string, arguments included. | `+k key` becomes a key of `keyR`, and an `R` inside the key leaves the channel without `+R`. | code reading | `T16` cservice-deviations | fixed |
| CS-52 | cservice.cc:2467 | The idle test casts the time since last use to `unsigned int`. | A `last_used` in the future (the database clock stepped back) parts the channel at once. | code reading | `T17` cservice-deviations | fixed |
| CS-53 | cservice.cc:2473-2475 | The idle part commits the whole cached channel row to clear AUTOJOIN. | Web changes made since the last poll are overwritten. | code reading | `T36` cservice-deviations | fixed |
| CS-54 | cservice.cc:458-459 | `incrementJoinCount` runs at every `BurstChannels`. | After a second link the join count is too high (`STATUS *`). | code reading | `T37` cservice-deviations | fixed |
| CS-55 | cservice.cc:440, 461 | `BurstChannels` passes `doTheRightThing` the channel it looked up before X's join, which is null for a channel nobody holds. | No auto-topic and no enforcement at the burst. An AUTOTOPIC channel gets its topic only when the first client joins. | differential run (`specs/cservice-diff-phase-5.md`, F1, now tag T38) | `T38` cservice-deviations | fixed |
| CS-56 | cservice.cc:4288-4291 | When X is deopped, `OnChannelModeO` calls `xClient::Op(theChan, me)`, which has no effect. | X stays deopped until `performReops`, up to `connection_check_frequency` later. SUSPEND and STRICTOP are not enforced meanwhile. | differential run (`specs/cservice-diff-phase-5.md`, F3, now tag T39) | `T39` cservice-deviations | fixed |
| CS-57 | cservice.cc:6582-6589, 6630-6646 | `NoteChannelManager` passes the already formatted text to `NoteAllAuthedClients` as its printf format. | A `%` in a channel or user name is undefined behaviour: garbage or a crash. | code reading | `U1` cservice-deviations | fixed |
| CS-58 | cservice.cc:6606-6611 | The notice trim, `DELETE FROM notices WHERE last_updated IN (SELECT MIN(last_updated) ... WHERE user_id = <id> ...)`, has no `user_id` in its outer condition. | Trimming one user's saved notices also deletes every other user's notices of that same second. | differential run (`specs/cservice-diff-phase-6.md`, tag U7) | `U7` cservice-deviations | fixed |
| CS-59 | cservice.cc:6603-6624; doc/cservice.sql:636 | A note is saved into `notices.message VARCHAR(300)` after the trim has already run, and a failed INSERT is not reported. | A note over 300 bytes is lost silently, and the oldest saved notice has already been trimmed for it. | code reading | phase 6 Notes, cservice-parity-ledger | kept as GNUWorld (RustWorld logs the failure) |
| CS-60 | REMUSERCommand.cc:176-182; the commits of MODINFO and SUSPEND; SETCommand.cc (every `commit`) | The cached level is changed before the commit and kept whether the commit worked or not. REMUSER drops the cached level even when its DELETE failed. | After a failed write, memory and database disagree until a restart. | code reading | `U3`, `U8`, `V1` cservice-deviations | fixed |
| CS-61 | UNSUSPENDCommand.cc:51-55 | When the client is not logged in, UNSUSPEND sends `isAuthed`'s notice, then `no_longer_auth` for a NULL user. | The client gets two refusal notices, the second always in English. | code reading | `U4a` cservice-deviations | changed |
| CS-62 | UNSUSPENDCommand.cc:182-190 | UNSUSPEND asks for a reason and refuses one outside 2-300 bytes, then never stores it. | The reason the admin gave is lost. | code reading | `U4b` cservice-deviations | changed |
| CS-63 | MODINFOCommand.cc:174, 186, 353, 369, 385 | MODINFO INVITE and the three AUTOMODE branches return false when they succeed. | These changes get no `adminlog` row and are not counted. | code reading | `U4d` cservice-deviations | changed |
| CS-64 | UNSUSPENDCommand.cc:143-151 | A target without a level on the channel is answered with `not_registered`. | A known user is reported as "I don't know who <user> is." | code reading | `U4i` cservice-deviations | changed |
| CS-65 | cservice.cc:1702-1712 | `hasFP` returns the row count of `SELECT COUNT(*)`, which is always 1. | CERT ADD's limit on fingerprints never applies. CERT DEL refuses to remove any fingerprint of a CERTONLY user. SET CERTONLY ON is accepted with no fingerprint registered. | code reading | `V5` cservice-deviations | fixed (SET CERTONLY; CERT comes in phase 10) |
| CS-66 | cservice.cc:2147-2152 | `rehashMOTD` builds `language_id = 1AND response_id = ...` with no space, after it has erased the MOTD from the cache. | Current PostgreSQL rejects the query, so after a rehash the MOTD is gone. | code reading | phase 1 Notes, cservice-parity-ledger | not ported (MOTD, D19) |
| CS-67 | SETCommand.cc:359-367 (commented out) | The TOTP key is drawn from `rand()` seeded with the clock (`clock()*745+time(NULL)`), 20 printable bytes (`rand() % 95 + 32`). | A key guessable from the time it was made, of about 131 bits. | code reading | `V4` cservice-deviations | fixed |
| CS-68 | SETCommand.cc:163-189 | SET CERTONLY changes `F_CERTONLY` without `sendAccountFlags`. The commented-out TOTP CONFIRM (421-428) has the same gap for `F_TOTP_ENABLED`. | The network keeps the old `X_CERTONLY` until the user's next login. | code reading | `V6` cservice-deviations | fixed |
| CS-69 | SETCommand.cc:825-850 | NOFORCE ON erases the current `forceMap` entry inside its loop, then increments the erased iterator, and uses `getUserRecord(<name>)` unchecked. | Undefined behaviour; a crash when a forced user was renamed or deleted. In the differential run X segfaulted on the first NOFORCE ON that removed a forced admin (`specs/cservice-diff-phase-7.md`, `noforce-forced`). | code reading; observed (differential run, 2026-12-30) | `V7` cservice-deviations | fixed |
| CS-70 | SETCommand.cc:1339-1360 | SET AUTOJOIN ON counts a join when X is in the channel already; OFF counts a part and parts when X is not in it. | The channel count `STATUS *` shows drifts (as CS-54). No second join reaches the network: `xClient::Join` (SETCommand.cc:1342) reaches `JoinChannel` (src/server.cc:1474-1479), which logs "Client attempted to join channel more than once" and sends nothing. | code reading | `V8` cservice-deviations | fixed |
| CS-71 | SETCommand.cc:1466 | DESCRIPTION allows 380 bytes, but `channels.description` is `VARCHAR(300)` (doc/cservice.sql:152); the commit's failure is not checked. | A description of 301-380 characters is answered and used (its auto-topic shows it) until a restart, but the database never stores it. | code reading | `V9` cservice-deviations | fixed |
| CS-72 | SETCommand.cc:1618-1623 with doc/cservice.sql:159 | SET MODE stores the whole mode string, up to 52 characters from ircu2, in `channel_mode VARCHAR(26)`; the commit's failure is not checked. | A channel with a long key reports modes that are not stored. | code reading | `V10` cservice-deviations | fixed (column widened) |
| CS-73 | src/Channel.cc:505-523 | `getModeString` writes the limit with no space after it, so an Apass or Upass that follows is joined to it, as in `+lA 50secret `. | With `FEAT_OPLEVELS` on, the stored and burst mode string is garbled. | code reading (sizing the `channel_mode` column, V10) | `V10` cservice-deviations | not ported (`A` and `U` do not exist on the mesh) |
| CS-74 | cservice.cc:866-868 with SETCommand.cc:223-240 | The adminlog row is decided by the admin level after the command, which SET DISABLEAUTH ON has just made 0. | An admin turning its own access off is never logged. | code reading | `V13g` cservice-deviations | changed |

## mod.ccontrol

`ccontrol.cc` is `cc.cc` below.

| # | Where | Bug | Effect | Found | Ledger | RustWorld |
|---|---|---|---|---|---|---|
| CC-1 | cc.cc:827-829 | The suspension refusal is sent only when the sender is `+k` and an operator: the condition is inverted. | An ordinary suspended oper gets no answer at all. | code reading (audit 2026-12-19) | `M2` ccontrol-parity-ledger-1 | fixed |
| CC-2 | cc.cc:4058-4062 | The flood ignore's SILENCE mask is `*!*<user>@` followed by the client's real `nick!user@host`. | The mask is malformed (`*!*user@nick!user@host`), so the SILENCE does not cover the flooder as intended. | code reading (audit 2026-12-19) | `M11` ccontrol-parity-ledger-1 | changed (module-internal ignore) |
| CC-3 | cc.cc:4017, 1019 | The message-flood log line is `[FLOOD MESSAGE: %s has been ignored`, with the closing bracket missing. The CTCP-flood line reads `[FLOOD MESSAGE]: ...`. | A typo in the msgchan line, and two spellings of the same event. | code reading (audit 2026-12-19) | `M9` ccontrol-parity-ledger-1 | kept as GNUWorld |
| CC-4 | cc.cc:637-651 (`RegisterCommand`), `loadCommands` | COMMANDS `-na` renames the command object, but the command map is never re-keyed. | In a session both the old and the new name answer. After a restart only the real name answers, and the new name does not. | code reading (audit 2026-12-19) | `M18` ccontrol-parity-ledger-1 | changed (both names answer, also after a restart) |
| CC-5 | REMUSERCommand.cc:61-62 | Two string pieces join with two spaces: `higher or equal  access level`. | A typo in the refusal. | code reading (audit 2026-12-19) | `M19` ccontrol-parity-ledger-1 | kept as GNUWorld |
| CC-6 | MODUSERCommand.cc:346-347 | `%s already is associated with %s` is given the server name twice. | Prints `<server> already is associated with <server>` instead of the oper's name. | code reading (audit 2026-12-19) | `M21` ccontrol-parity-ledger-1 | kept as GNUWorld |
| CC-7 | MODUSERCommand.cc:380 | The bad-value text of `-op` names the option `-no`. | A wrong option name in the reply. | code reading (audit 2026-12-19) | `M7` ccontrol-parity-ledger-1 | kept as GNUWorld |
| CC-8 | MODUSERCommand.cc:335-336 | `-s` checks the name against `server::MaxName` but says 128 characters. | The stated limit is wrong. | code reading (audit 2026-12-19) | `M20` ccontrol-parity-ledger-1 | kept as GNUWorld |
| CC-9 | COMMANDSCommand.cc:46-49 | The 128-character check of the command name tests `st[1]`, which is the option word. The name is `st[2]`. | The length check guards the wrong word, and its refusal names the wrong thing. | code reading (audit 2026-12-19) | `M20` ccontrol-parity-ledger-1 | kept as GNUWorld |
| CC-10 | LISTUSERSCommand.cc:56-60 | After `st[pos++]`, the invalid-level text prints `st[pos]`, the word after the bad level. | The refusal names the wrong word. | code reading (audit 2026-12-19) | `LISTUSERS` row, ccontrol-parity-ledger-1 | kept as GNUWorld |
| CC-11 | LISTCommand.cc:168-173 | `LIST channels modes` loops while `count < 16`, but its header says "showing first 15 only". | 16 channels are listed. | code reading (audit 2026-12-19) | `M16` ccontrol-parity-ledger-1 | kept as GNUWorld |
| CC-12 | FORCECHANGLINECommand.cc:96-97 | The refusal says "please use the CHANGLINE command instead". | No CHANGLINE command exists; the command is SCHANGLINE. | code reading (audit 2026-12-19) | `T2` ccontrol-parity-ledger-2 | kept as GNUWorld |
| CC-13 | REMGLINECommand.cc:67 | `Please use REMSGLINE to remove a this gline`. | A typo in the reply. | code reading (audit 2026-12-19) | `T4` ccontrol-parity-ledger-2 | kept as GNUWorld |
| CC-14 | KICKCommand.cc:63 | `Sorry, you can't kick from  this channel`, with two spaces. | A typo in the reply. | code reading (audit 2026-12-19) | `T5` ccontrol-parity-ledger-2 | kept as GNUWorld |
| CC-15 | LIMITSCommand.cc:83 | `Isp name cannot exceeed 32 characters`. | A typo in the reply. | code reading (audit 2026-12-19) | `T6` ccontrol-parity-ledger-2 | kept as GNUWorld |
| CC-16 | cc.cc:5688, 5846-5855 | `insertIpLnb`'s `reassignedcount` is set to 0 and never incremented. | ADDNETBLOCK always reports `0 users were reassigned from other netblocks`. | code reading (audit 2026-12-19) | `T6` ccontrol-parity-ledger-2 | kept as GNUWorld |

## mod.dronescan

`dronescan.cc` is `dc` below, `SPAMCommand.cc` is `SC`.

| # | Where | Bug | Effect | Found | Ledger | RustWorld |
|---|---|---|---|---|---|---|
| DS-1 | RANGETest.cc:56-61 | `channelRange`, a fraction, is read with `atoi`, at load and by SET. | `channelRange = 0.2`, or any SET, becomes 0. | code reading | `M10`, "Fixed GNUWorld bugs", dronescan-parity-ledger | fixed |
| DS-2 | activeChannel.h:61 | `setLastNick` writes `lastjoin`. | A nick change counts as a join, so it keeps a channel on the active list. | code reading | "Fixed GNUWorld bugs", dronescan-parity-ledger | fixed |
| DS-3 | jfChannel.h:46-49, 105-108; dronescan.h:802; dc:498, 1277 | `jfChannel` leaves `joinFlooded`, `partFlooded` and `lastJoinFlood` uninitialised. `lastSplitTime` is not set until the first split. | Join-flood decisions read garbage, and the grace test before the first split reads an unset time. | code reading | "Fixed GNUWorld bugs", dronescan-parity-ledger | fixed |
| DS-4 | LISTCommand.cc:97-101 | LIST JOINFLOOD prints `itr->second`, a `jfChannel*`, with `%u`. | The list shows a pointer value instead of the channel's joins. | code reading | "Fixed GNUWorld bugs", dronescan-parity-ledger | fixed |
| DS-5 | dc:1510 | The cross-channel cleanup tests `(unsigned int)(jcFCInterval - ::time(0)) >= jcJoinsPerIPTime`, a negative difference cast to unsigned. | The cleanup runs on almost every timer rather than once per interval. | code reading | docs/mod/dronescan.md "GNUWorld bugs that are fixed" (no ledger row) | fixed |
| DS-6 | dc:2067, 2081-2087 | `calculateEntropy` and `isNormal` assert that the network has been calibrated. | CHECK, INFO or RESET before the first calibration stops GNUWorld on an assertion. | code reading | `M10`, "Fixed GNUWorld bugs", dronescan-parity-ledger | fixed |
| DS-7 | dc:2017-2041 | The drone-channel report line, which includes the channel's name and key, is passed to `log` as the printf format. | A `%` in a channel key or name is undefined behaviour. | code reading | "Fixed GNUWorld bugs", dronescan-parity-ledger | fixed |
| DS-8 | dc:4441-4462 | REMEXCEPTIONALCHANNEL deletes the row by exact name but removes the cached entry with `strcasecmp`. | `REMEXCEPTIONALCHANNEL #FOO` drops `#foo` from memory and leaves its row, so the channel comes back at the next load. | code reading | "Fixed GNUWorld bugs", dronescan-parity-ledger | fixed |
| DS-9 | dc:1533, 1547 | The G-line code adds `\r\n` to console log text. | Console lines carry a stray CR LF. | code reading | `M14` dronescan-parity-ledger | fixed |
| DS-10 | dc:3591-3600 | The spy nick search stops after 200 draws and then gives up on `attempts >= 200`, without testing the last nick drawn. | "Could not find a free nick" even when the 200th nick was free. | code reading | `Y2` dronescan-parity-ledger | kept as GNUWorld |
| DS-11 | dc:4033-4035, 4235-4240 | A spy join of a channel that does not exist sends nothing, but the spy is still recorded as the channel's primary (or second). | The retry never comes, so the channel is never watched. | code reading | `Y12` dronescan-parity-ledger | fixed |
| DS-12 | dc:2826-2860, 3177-3182 | Spam scores are never freed. | Memory grows with every scored client and channel. | code reading | `S17` dronescan-parity-ledger | changed (spent scores dropped) |
| DS-13 | dc:2869-2921 | The TEXT_REPEAT tracking has no bound. | Memory grows with every distinct text seen. | code reading | `S46` dronescan-parity-ledger | changed (capped) |
| DS-14 | SC:638-647, 1027-1040, 1494-1501, 2088-2107 | SPAM EVENT, RULE, ACTION and CHAN DEL leave links to the deleted row in memory while the database cascades. | RULE LIST shows `[n]?` or `?` entries, and memory and database disagree until REHASH. | code reading | `P13`, `P23`, `P36`, `P63` dronescan-parity-ledger | fixed |
| DS-15 | SC:702, 1535-1541; sqlSpamEvent.cc:71; sqlSpamAction.cc:57-61 | A negative value is kept in memory while NULL is written to the database. | Memory and database disagree until REHASH. | code reading | `P15a` dronescan-parity-ledger | fixed |
| DS-16 | SC:669-745 and every SET | The object is changed before the commit and keeps the change when the database refuses it. | A refused SET still takes effect in memory. | code reading | `P48` dronescan-parity-ledger | fixed |
| DS-17 | SC:689-697; dc:2510-2536 | SET `case_sensitive` does not recompile the TEXT_REPEAT exclusion pattern. | The pattern keeps its old case until REHASH or a SET of the pattern. | code reading | `P16` dronescan-parity-ledger | changed |
| DS-18 | SC:669-670, 1236-1237, 1525-1526 | SET `name` with no value writes an empty name, and the tokenizer drops `""`. | No command can name that row again until the database is edited. | code reading | `P57` dronescan-parity-ledger | changed (refused) |
| DS-19 | SC:2041-2048, 2168-2174 | CHAN ADD and SET take any word as the channel name. | A quoted name with a space or comma reaches the protocol layer on a joinasservice join. | code reading | `P58` dronescan-parity-ledger | changed (refused) |
| DS-20 | dc:309, 1822 | `setCustomData` is called inside `assert()`, so a build with `NDEBUG` drops the call. | With asserts compiled out, no client gets its `clientData`, and every later lookup of it finds nothing. | code reading (2026-12-28, while compiling this log) | no ledger row | fixed (the port attaches the data unconditionally) |

## Core (libgnuworld, include, src)

| # | Where | Bug | Effect | Found | Ledger | RustWorld |
|---|---|---|---|---|---|---|
| GW-1 | include/Numeric.h:629-642 (`ircd_ntoa_r`) | The search for the longest run of zero words starts at word 1, and does not reset its counter after a shorter run. | `::2` prints as `0::2`. `1:0:2:0:3:0:0:4` prints as `1:0:2:0::4`, which is a different address. Dronescan G-lined and listed the printed text. | code reading (dronescan port) | `M16`, "Recorded elsewhere", dronescan-parity-ledger; `P8` cservice-deviations | fixed for dronescan's G-lines (the address as the state has it); kept as GNUWorld in dronescan's lists; changed in cservice (RFC 5952) |
| GW-2 | include/Numeric.h:403-409 (`ipmask_parse`) | An IPv4-mapped IPv6 block such as `::ffff:192.0.2.0/120` fails the parse, because its `/120` is over 32 for the IPv4 part. It falls back to a wildcard match that never matches an address. | An `ip_restrict` row written that way never lets the user in. | code reading | `R19` cservice-deviations | changed |

## Counts

| Module | Bugs |
|---|---|
| mod.cservice | 74 |
| mod.ccontrol | 16 |
| mod.dronescan | 20 |
| core | 2 |
| **Total** | **112** |
