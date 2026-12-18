# mod.dronescan parity ledger

The format and rules are in specs/2026-12-19-dronescan-parity.md. This file starts from the independent audit of phases
1–3 (2026-12-19). It uses only the GNUWorld source as evidence, and the serious mismatches were re-read against the
source before being recorded.

Paths:
- `dc` = /Users/erik/Code/gnuworld/mod.dronescan/dronescan.cc; other GNUWorld files are named as they are.
- `R` = crates/mod-dronescan/src.

Status values: same, fixed, deviation, gone, missing, mismatch.

## Open mismatches (block phase 4)

| # | GNUWorld | RustWorld | Difference | Decision |
|---|---|---|---|---|
| M1 | dc:555-561 OnJoin returns unless `JoinKind::Join` | core derive.rs:561 makes `Join` for every new member, including burst and create joins; R drone/mod.rs:272, flood/mod.rs:103 | Burst and create joins run the drone check and the flood counter; a long netjoin can be counted as a join flood | needs core: mark live joins (verified at the source) |
| M2 | dc:495 OnNetJoin → BURST; dc:490 EOB → updateState; dc:1627-1631 leaving BURST recalibrates, sets lastBurstTime, checks all channels | ServerLinked only sets the grace time (R flood/wire.rs:49); the module stays RUN | No BURST gate and no recalibration after a net join (verified) | fix: ServerLinked = net join and burst end (ircu3 merges atomically) |
| M3 | dc:1956-1983 checkChannels skips only `size < channelCutoff` | R drone/mod.rs:240 also skips exceptional channels | Exceptional channels are not reported at calibration, SET or RESET (verified) | fix to GNUWorld |
| M5 | dc:1840 handleNickChange is never called (only EVT_NICK, a new connection, is registered: dc:342); ncChanMap stays empty | R detect.rs:221, flood/mod.rs:170 check and count nick changes; reworded texts | A new feature, not parity (verified) | deviation (user, 2026-12-19): kept as a new feature, texts as reworded |
| M6 | dc:1654, 491, 1660, 1890-1945 | missing; `Average entropy: %lf ` trailing space dropped | Console lines missing: `Changed state in: %u ms` (INFO); DBG `Caught EOB. Resetting frequencies.`, `Server %s is bursting`, `Calculated/Normalised frequencies in: %u ms`, `Found entropy in: %u ms`, `Set all nick states in: %u ms` | fix |
| M7 | dc:425-446 OnCTCP | dropped (R commands/mod.rs:321) | DCC → `REJECT`, PING echoed, VERSION `GNUWorld DroneScan v0.0.9.2` | fix; VERSION answers `RustWorld DroneScan <version>` (user, 2026-12-19) |
| M9 | LISTCommand.cc:42-44, 126; HELPCommand.cc:46-50 | R commands/list.rs:47, 64 | Usage `(active\|fakeclients\|joinflood\|users)`; an unknown subcommand is silent; HELP LIST texts | fix to GNUWorld texts (fakeclients stays gone, so it falls to the silent path) |
| M10 | dc:663-766 | R commands/drone.rs | STATS line 1 `Allocated custom data: %d`; RESET, INFO (no argument, unknown nick) and SET (short, success, CM/NM out of range) are silent in GNUWorld; atoi/atof take non-numbers as 0; no console line for CC/CM/NM | fix to GNUWorld (STATS line 1: print the scored-client count in GNUWorld's wording) |
| M12 | jfChannel.cc:30-50 | R flood/join.rs JoinRecord::of | Oper and logged-in flags are read when GNUWorld adds the join (replay at the cutoff), not at arrival; logged-in is umode +r in GNUWorld | fix to GNUWorld timing |
| M13 | dc:1266 | R flood/decide.rs:64 | Half grace in integer seconds | fix |
| M14 | dc:1531-1538, 1547 | no CR LF | GNUWorld appends `\r\n` to console lines | fixed (GNUWorld bug), recorded |
| M15 | dc:1221-1226 | R flood/wire.rs:129-160 | The G-line queue timer runs every gbInterval from attach | fix |
| M16 | std::map order on exact names | casefolded or canonical order | Order of console lines | fix to GNUWorld order where it is defined |
| M17 | INVITE (dc:650), REHASH failure (REHASHCommand.cc:49) | extra replies | GNUWorld is silent | fix |
| M18 | ACCESSCommand.cc:62 | `Never` | GNUWorld prints `1970-01-01 00:00:00` for 0 | fix |
| M19 | MODUSERCommand.cc:79-80 | store set_access writes updated_by and updated_at | GNUWorld changes the access only | fix |
| M20 | CHECKCommand.cc:72-76 `(%s)` is getCharYY(), the server's 2-character numeric | 32-hex session ID | No P10 server numeric exists for a mesh user | deviation (user, 2026-12-19): the field shows the user's server name |
| M21 | STATUSCommand.cc:51; Usage and HELP lines | uptime from module init; trailing spaces trimmed | Uptime is from the server's (process) start; keep trailing spaces | fix |
| M22 | dc:4503-4510 | R drone/report.rs:15 clamps to 0s | A negative duration prints `-5s` | fix |

## Deviations recorded

These are from parity §1 and the plan's decisions:
- access by account and ID;
- no HELLO, QUOTE, RELOAD, FAKE, ANALYSE or fakeOperLevel;
- MODUSER only below the caller;
- periodic recalibration;
- the lag exclusion dropped;
- comlog replaced by the audit log (LASTCOM texts when the log is unavailable are new);
- the grace counted from Ready, ServerLinked and ServerSplit;
- the database is the core's;
- unlisted commands are listed in HELP.

Minor ones not yet recorded, to confirm:
- the G-line ID counter is not shared with other modules;
- missing config keys default instead of failing (`Require`);
- extra config validation;
- console and reply lines split at 400 instead of truncated at 511 and 512;
- exceptional channels keyed by RFC 1459 casefold;
- the users cache always reloads.

## Fixed GNUWorld bugs

- RANGE parsed with atoi.
- setLastNick wrote the join time.
- jfChannel's uninitialised fields.
- LIST JOINFLOOD printed a pointer.
- CHECK, INFO and RESET before calibration asserted.
- `%` in a channel key was used as a format string.
- Exceptional-channel cache and database could diverge.
- CR LF in console lines.

## Untested (same, no test yet)

- The failure replies of ADDUSER, MODUSER, REMUSER and ADD/REMEXCEPTIONALCHANNEL.
- last_seen set for an unknown word and for a denied command.
- HELP with three or more tokens.
- A join flood with IPv6 users.
- Burst and create joins excluded (M1).
- The C++ transcription for the golden tests (`tests/parity/`, plan §3) does not exist yet: today's golden tests were worked by hand.

## Same (summary)

These were audited and found the same, row by row in the 2026-12-19 audit report:
- every command's access check (ACCESS, STATUS and LASTCOM 300; ADDUSER, MODUSER, REMUSER, ADD/REMEXCEPTIONALCHANNEL and REHASH 750; the rest none), its syntax and its reply strings, except the mismatches above;
- scoring and averaging;
- the six tests and their order and weights;
- the vote;
- the report line;
- join checks and active-list expiry;
- join-flood counting, the G-line decision and its listings;
- the cross-channel tracker;
- the G-line queue, its 120 s list, reason and ID;
- the console prefixes and topic;
- opInConsole;
- config defaults;
- the network acts' sources.
