# mod.cservice: deviations from GNUWorld

Every way RustWorld's X differs from GNUWorld's `mod.cservice` (`/Users/erik/Code/gnuworld/mod.cservice`). Each entry:
the GNUWorld source, what RustWorld does, why, and its status. Statuses: **agreed** (the user decided, with the date),
**fixed, awaiting the user** (a clear GNUWorld bug fixed; the user may reverse it), **as GNUWorld, to ask** (an odd
behaviour kept for now). Kept current at the end of every phase; the parity ledger
(`specs/cservice-parity-ledger.md`) has the per-behaviour rows.

## Decided before the port (user, 2026-12-23)

| # | GNUWorld | RustWorld | Why | Status |
|---|---|---|---|---|
| D1 | `sqlUser` cache lazy (cservice.cc 1443, 1500), preload of users seen in `preload_user_days` (6492), idle eviction (`cacheExpireUsers` 2373) | Every user, channel, level, ban, fingerprint, `ip_restrict`, `noreg`, `whitelist` and gline row cached in memory | About 10,000 users: a few MB; every lookup a memory read | agreed 2026-12-23 |
| D2 | `processDBUpdates` polls `users`, `channels`, `levels` by `last_updated` every `update_interval` (2622-2870); `updateBans` is an empty stub; deletions never seen; `webnotices` polled every `webrelay_interval` (3039-3074) | Triggers in schema `rustworld_cservice` call `pg_notify` on insert, update and delete of the cached tables and on `webnotices` inserts; X listens and reloads rows; full reconcile at start, after a reconnect and every 10 minutes | Deletions and web ban changes reach X; notices relayed at once | agreed 2026-12-23 |
| D3 | Login-on-connect: XQ LOGIN/LOGIN2 from iauthd, `loc_message` (cservice.cc 7877-7962) | Not ported | Not used | agreed 2026-12-23 |
| D4 | SASL only over XQ from P10 servers (`doXQSASL` 7467) | Also on the mesh, through ircu3's `[sasl] backend = "service"` (a core `sasl.answer` capability); ircu2 clients through a gateway relay | X serves the whole network | agreed 2026-12-23 |
| D5 | W / The Return (`THERETURN_ENABLED`, cservice_config.h:134; WCommand.cc; `channels_w`) | Not ported | Compiled out | agreed 2026-12-23 |
| D6 | SEARCH (compiled, registration commented out at cservice.cc:189) and SET KEYWORDS (SETCommand.cc:1537) | Both not ported | Unreachable; the keywords only stored | agreed 2026-12-23 |
| D7 | NOTE/NOTES registered but returning at once (`USE_NOTES` off, NOTECommand.cc:41-43); SET NONOTES; notes count at login (cservice.cc 8771-8789) | Not ported (not registered) | Dead in the build | agreed 2026-12-23 |
| D8 | OPERJOIN/OPERPART registered with empty bodies (`USE_OPERPARTJOIN` off) | Not ported (not registered) | Dead in the build | agreed 2026-12-23 |
| D9 | RANDOM, a registered no-op (RANDOMCommand.cc:28-41) | Not ported | Does nothing | agreed 2026-12-23 |
| D10 | QUOTE (raw P10 line, QUOTECommand.cc) | Not ported | The mesh has no raw P10 path | agreed 2026-12-23 |
| D11 | NEWPASS registered, body off (`USE_NEWPASS` #undef: "use the web interface") | The full NEWPASS (the `USE_NEWPASS` body, NEWPASSCommand.cc 45-156) | The user wants it | agreed 2026-12-23 |
| D12 | TOTP built, `enable_totp = 0` in the example | Ported behind `enable_totp`, off by default | As GNUWorld's runtime switch | agreed 2026-12-23 |
| D13 | HELLO not registered (`ALLOW_HELLO` #undef, HELLOCommand.cc) | Ported behind `allow_hello`, off by default | The user wants it available | agreed 2026-12-23 |
| D14 | SET MAXLOGINS compiled out (`USE_SETMAXLOGINS` #undef, SETCommand.cc 315-329) | Ported behind `allow_set_maxlogins`, off by default | The user wants it available | agreed 2026-12-23 |
| D15 | SET TOTP commented out (SETCommand.cc 349-434) | Ported behind `allow_set_totp`, off by default | The user wants it available | agreed 2026-12-23 |
| D16 | VERIFY's coder-role answers commented out (VERIFYCommand.cc 157-200) | Ported | The user wants them | agreed 2026-12-23 |
| D17 | NOVOICE flag (`USE_NOVOICE` off: the flag stripped on the fly, cservice.cc 4137-4141), per-channel SET WELCOME (`USE_WELCOME` off), `GLINE_ON_FLOODPRO`, AI.cc, the file-based admin and command logs (cservice.cc 374-381, 793-806) | Not ported | Off or dead in the build | agreed 2026-12-23 |
| D18 | Clear GNUWorld bugs | Fixed and listed here as "fixed, awaiting the user" | The user's rule | agreed 2026-12-23 |
| D19 | MOTD (MOTDCommand.cc; `rehashMOTD`, cservice.cc 2137; registered at 190, `motd*` in SHOWCOMMANDS' level-0 line, SHOWCOMMANDSCommand.cc 49-50) | Not ported: not registered (an unknown command), no MOTD text or config key read, left out of SHOWCOMMANDS | The user's decision | agreed 2026-12-23 |

## Bugs found (fixed, awaiting the user)

| # | GNUWorld | RustWorld | Status |
|---|---|---|---|
| B1 | `checkReviews` (cservice.cc ~3999): its `NOT EXISTS` objection subquery is not correlated to the channel, so an objection to any application blocks every review | Correlated to the channel being reviewed (phase 12) | fixed, awaiting the user |
| B2 | The relay-channel flood warning (`logAdminMessage`, cservice.cc 636, 3181-3182) reaches the wire with a trailing NUL byte (seen in the phase 1 differential run, `specs/cservice-diff-phase-1.md` U1; neither `logAdminMessage` nor `xServer::sendText`, src/server.cc 2281, adds it, so its source is not yet found) | Sent without the NUL | fixed, awaiting the user |

## Phase deviations

Added by each phase.

### Phase 1 (2026-12-23)

Statuses here also use **deviation, to confirm** (a difference the port makes and the user has not ruled on) and
**withdrawn** (a deviation removed by restoring GNUWorld's behaviour; the number is kept).

| # | GNUWorld | RustWorld | Why | Status |
|---|---|---|---|---|
| P1 | Every key of `cservice_confvars.h` is `Require`d (cservice.cc 6937-6946) | Refused, naming the key and why: `sql_host`, `sql_port`, `sql_db`, `sql_user`, `sql_pass`; `nickname`, `username`, `hostname`, `userdescription`, `mode` (RustWorld's `nick`, `ident`, `host`, `realname`, `umodes`, as the spec's task 1); `w_server`, `w_nick` (D5); `loc_message` (D3); `max_notes`, `note_duration`, `note_limit` (D7); `admin_logfile`, `command_logfile` (D17); `webrelay_interval` (D2); `cache_interval`, `preload_user_days` (D1); `connection_retry_total` (the core's pool reconnects); `reject_app_on_userfraud` (GNUWorld reads it nowhere); `prometheus_enable`, `prometheus_ip`, `prometheus_port` (the core's metrics) | Keys nothing reads (decision 7) | agreed 2026-12-23 (D1, D2, D3, D5, D7, D17); the list to confirm |
| P2 | `getHelpMessage` (cservice.cc 2029-2040): for a language other than English it retries English with the changed topic `SET <topic>`, so English's `<topic>` is never tried there | English's `<topic>` (then `SET <topic>`) is tried | The fallback's evident intent. No visible effect on the shipped data: no language has an INDEX row, so HELP (HELPCommand.cc 51-56) then asks for English's `<topic>` itself and gets the same text | fixed, awaiting the user |
| P3 | A flooding client's ban mask is SILENCEd on the network (`Silence`, cservice.cc 618, 647, 742; `UnSilence` at expiry, 2242) | No SILENCE: X drops the messages of any client matching an ignore mask itself (a /64 mask as a block), until the expiry lifts it | The mesh has no SILENCE | deviation, to confirm (forced by the platform) |
| P4 | CTCP VERSION: `Undernet P10 Channel Services II [<build date> <build time>] Release 2.0.0B1` (cservice.cc 1280-1282) | `Undernet P10 Channel Services II [RustWorld <version>] Release 2.0.0B1` | There is no GNUWorld build time | deviation, to confirm |
| P5 | Every registered command runs | A kept command whose phase has not landed is answered as an unknown command (no answer, 3 points; flood-checked with its line, as a registered command, cservice.cc 832) until it lands | The spec's phasing | agreed 2026-12-23 (the spec), temporary |
| P6 | `StringTokenizer` splits on spaces only | The same (`dispatch::words`): a line of only a tab or a CR is an unknown command, silent with 3 points, as in GNUWorld | Parity restored after the audit | withdrawn |
| P7 | The command log record (cservice.cc 883-904): `{command} by {client}` with the fields `command_line` (the arguments, except for LOGIN, NEWPASS and SUSPENDME), `user_id` and `user_name` (for a logged-in client) and the client | The text `<COMMAND> by nick!ident@host` (the host ircu shows) under `module::<instance>::commands`; the arguments, the account and the structured client are lost. The admin audit trail is GNUWorld's `adminlog` table, written from phase 4 (cservice.cc 866-879) | The core's module log takes a text | deviation, to confirm |
| P8 | An IPv6 /64 is written by ircu's `ircd_ntoa` (`fixToCIDR64`, libgnuworld/misc.cc 413-443) | Written by Rust's address formatting (RFC 5952) | RustWorld's formatter: a SHOWIGNORE mask or relay line of an IPv6 host may differ in its text | deviation, to confirm |
| P9 | Every config key is `Require`d: a missing key stops GNUWorld (cservice.cc 6937-6946) | Every key has a default, the example's value | The spec's task 1 | agreed 2026-12-23 (the spec) |
| P10 | `update_interval` books `processDBUpdates` (2937-2941), which polls users, channels and levels by `last_updated` and also runs chanfix's `UpdatePendingOpLists` and the judge's `checkTrafficPass` (2622-2632; the comment at 2974: "Moved to a faster update_timerID"); `connection_check_frequency` books the database check and `performReops` (2928-2935, 2489-2502) | Both keys kept with the example's 180 and 10: `update_interval` drives only the traffic pass and the OPLIST requests (phase 12), no polling (D2); `connection_check_frequency` only the reop pass (phase 5), the core's pool reconnecting | D2; the core owns the pool | deviation, to confirm (follows D2) |
| P11 | Texts are read and sent as the database's bytes, whatever their encoding | Each text column is read as the database's bytes and decoded as UTF-8 where valid, else Latin-1; X sends UTF-8. A Latin-1 text (common in a `SQL_ASCII` GNUWorld database) reaches clients as UTF-8 rather than Latin-1 bytes | The mesh carries UTF-8 text; a UTF-8 read of Latin-1 bytes would stop the load | deviation, to confirm |
| P12 | D19's consequence: GNUWorld's `help` table has rows for MOTD, OPERJOIN, OPERPART, QUOTE, SEARCH and SET KEYWORDS | The rows are left as they are (the database is shared with GNUWorld, for rollback), so HELP still shows them for commands that are not ported. REHASH's usage still names `motd` in phase 1's table; phase 10 drops it | The data is GNUWorld's | as GNUWorld, to ask |
| P13 | `expireSilence` (2236-2263) clears the ignored flag of the client the ignore was set for only: another client ignored on the same mask stays ignored until it leaves | The same | As GNUWorld | as GNUWorld, to ask |
| P14 | `chanfix_servername` from the example: `gnuworld6.undernet.org` (example.conf 378) | No default: unset (or `""`), OPLIST inert; the example shows GNUWorld's value commented out | Spec decision 5 ("inert while `chanfix_servername` is unset"), the coordinator's choice | deviation, to confirm |
| P15 | `ipFloodMap` never shrinks (cs:591) | IP points not charged within `flood_duration` dropped on the expiry timer | Bounded memory | deviation, to confirm: invisible except when a client's window restarted after a trip without charging the IP; then a friend's IP check counts fewer points |
