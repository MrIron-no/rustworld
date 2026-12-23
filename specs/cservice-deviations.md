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
| D19 | MOTD (MOTDCommand.cc; `rehashMOTD`, cservice.cc 2137; registered at 190, `motd*` in SHOWCOMMANDS' level-0 line, SHOWCOMMANDSCommand.cc 47-48) | Not ported: not registered (an unknown command), no MOTD text or config key read, left out of SHOWCOMMANDS | The user's decision | agreed 2026-12-23 |

## Bugs found (fixed, awaiting the user)

| # | GNUWorld | RustWorld | Status |
|---|---|---|---|
| B1 | `checkReviews` (cservice.cc ~3999): its `NOT EXISTS` objection subquery is not correlated to the channel, so an objection to any application blocks every review | Correlated to the channel being reviewed (phase 12) | fixed, awaiting the user |

## Phase deviations

Added by each phase.

### Phase 1 (2026-12-23)

| # | GNUWorld | RustWorld | Why | Status |
|---|---|---|---|---|
| P1 | Every key of `cservice_confvars.h` is `Require`d (cservice.cc 6937-6946) | Refused, naming the key and why: `sql_host`, `sql_port`, `sql_db`, `sql_user`, `sql_pass`; `nickname`, `username`, `hostname`, `userdescription`, `mode` (RustWorld's `nick`, `ident`, `host`, `realname`, `umodes`, as the spec's task 1); `w_server`, `w_nick` (D5); `loc_message` (D3); `max_notes`, `note_duration`, `note_limit` (D7); `admin_logfile`, `command_logfile` (D17); `update_interval`, `webrelay_interval` (D2); `cache_interval`, `preload_user_days` (D1); `connection_check_frequency`, `connection_retry_total` (the core's pool reconnects); `reject_app_on_userfraud` (GNUWorld reads it nowhere); `prometheus_enable`, `prometheus_ip`, `prometheus_port` (the core's metrics) | Keys nothing reads (decision 7) | agreed 2026-12-23 (D1, D2, D3, D5, D7, D17); the list to confirm |
| P2 | `getHelpMessage` (cservice.cc 2029-2040): for a language other than English it retries English with the changed topic `SET <topic>`, so English's `<topic>` is never tried and the client gets its own language's INDEX, or nothing | English's `<topic>` (then `SET <topic>`) is tried | The fallback's evident intent | fixed, awaiting the user |
| P3 | A flooding client's ban mask is SILENCEd on the network (`Silence`, cservice.cc 614-617, 645, 740; `UnSilence` at expiry, 2242) | No SILENCE (the mesh has none): X drops the messages of a client matching an ignore mask itself, until the expiry lifts it | The same effect without a network SILENCE | as GNUWorld, to ask |
| P4 | CTCP VERSION: `Undernet P10 Channel Services II [<build date> <build time>] Release 2.0.0B1` (cservice.cc 1280-1282) | `Undernet P10 Channel Services II [RustWorld <version>] Release 2.0.0B1` | There is no GNUWorld build time | as GNUWorld, to ask |
| P5 | Every registered command runs | A kept command whose phase has not landed is answered as an unknown command (no answer, 3 points) until it lands | The spec's phasing | agreed 2026-12-23 (the spec), temporary |
| P6 | `StringTokenizer` splits on spaces only | Commands are split on any ASCII whitespace (`Tokens`); HELP's topic is the words joined by one space | RustWorld's tokenizer; only a tab or similar in a line differs | as GNUWorld, to ask |
| P7 | The command log record (cservice.cc 883-904): `{command} by {client}` with the fields `command_line`, `user_id`, `user_name`, `client` | The text `<COMMAND> by nick!ident@host` under `module::<instance>::commands`, without the fields | The core's module log takes a text | as GNUWorld, to ask |
| P8 | An IPv6 /64 is written by ircu's `ircd_ntoa` (libgnuworld/misc.cc 413-443) | Written by Rust's address formatting (RFC 5952) | RustWorld's formatter; a SHOWIGNORE mask or relay line of an IPv6 host may be written differently | as GNUWorld, to ask |

