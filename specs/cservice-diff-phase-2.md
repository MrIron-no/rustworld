# mod.cservice differential run, phase 2

The second stage of the differential harness (`tools/cservice-diff/`), run on 2026-12-23 against the irc-up run
`irc-up-cs` (port base 34000, mesh image `ircu3:5f40bb69-test`, run network `ircu3-1f1030c1`): GNUWorld's X (master,
image `ircu3-gw/gnuworld:master-dc3d0d43-render2`, nick `X`, server `services.testnet`, database copy A) and
RustWorld's X2 (branch `feat/cservice-diff-2`, from `feat/cservice-phase-2` at 051102b, linked as `cs.testnet`, server
id 1001, one `cservice` module, database copy B). Both copies were loaded by `reseed.sh` with
`tools/cservice-diff/seed.sql` before each run (the sync stage changes copy B and the account flags change both, so
every run of it started from a reseed and a restarted X2). X2's config is phase 1's (`umodes = "+dik"`,
`relay_channel = "#csdiff-relay"`, `[core.database]` on copy B), with `[core.log] level = "debug"`; the `account.set`
scope is in the slot's grant and was granted (`ircu3 grant scopes=` lists it).

## Trigger install

Copy B's database user `cservice` owns GNUWorld's tables and is a superuser (`pg_roles.rolsuper`), so the module's own
install at `init` worked: `module::cservice::sync: notify triggers installed`, then `notification listener connected`
and `cache loaded: 4 users, 4 channels, 10 levels, 0 bans, 0 fingerprints`. No `NoPrivilege` was reported and
`docs/mod/cservice-triggers.sql` was not used. (PostgreSQL 17.12; the installed objects are the 12 `rw_cs_notify`
triggers and GNUWorld's own `t_*` triggers beside them.) The no-privilege path is therefore **not exercised by this run**.

## Regression: the phase 1 cases

Run of all 184 comparisons with the unmodified build (`diff.py`, no options), after a reseed and a restart of X2 and
after one SHOWIGNORE from each of the five client ports (see "Late first replies" below):

| Result | Count | Phase 1 |
|---|---|---|
| same | 165 | 165 |
| expected difference | 19 | 16 |
| unexpected difference | 0 | 3 |

The same groups give the same results as in `specs/cservice-diff-phase-1.md` (HELP 109 same and 2 P11; variants,
unknown topics, SHOWIGNORE, unknown command, empty line, LOGIN on the plain path, CTCPs, the three floods: same;
SHOWCOMMANDS 7 and later-phase commands 5: D19 / P5; VERSION 2: P4). The three extra expected differences are phase 1's
unexpected ones: the flood warning in the relay channel ends in a NUL byte on GNUWorld's side (B2, recorded in the
deviations after phase 1); `diff.py` now rewrites it (`B2`) and the exit status is 0. Latency: X2's last reply of each
case 0.01 s at most, as X.

Three earlier runs of the same cases, before the warm-up, had extra unexpected differences, all one finding (below):
run 1 163 / 16 / 5 (3 of them B2), run 3 161 / 16 / 7 (3 B2). Each extra pair is a late reply from X2 landing in the next
case (`HELP JOIN` empty, `HELP KICK` with X2's reply of both); re-running the same group three times gave 5 same of 5
every time. A fourth run was spoiled by ignores X still held from the run before (X's ignore list lasts an hour; reseed
restarts X).

## Sync stage

`diff.py --sync-only --rw-log <X2's log> --json run.json` (README of the tool). 46 checks, 46 pass, in one run from a
reseed. Rows were changed in copy B with psql in the shapes cservice-api writes (explicit `last_updated`, `registered_ts`
set on insert, a purge by `registered_ts = 0`, a deleted row). X2's cache is not visible from outside (see "The cache
is not observable"), so the stage runs an X2 built with `tools/cservice-diff/cache-probe.patch`, which logs one `INFO` line
per `CacheChange`; it is the only change to the module and is not committed to it.

| Check | Result | Delay from psql returning to the cache change |
|---|---|---|
| user insert, update (email), rename | pass: `UserAdded`, `UserChanged` (old name kept) | 0.22 s each |
| level insert, update, delete | pass: `LevelAdded`, `LevelChanged`, `LevelRemoved` | 0.21 to 0.23 s |
| ban insert, update, delete | pass: `BanAdded`, `BanChanged`, `BanRemoved` (with the mask) | 0.22 to 0.23 s |
| new channel (insert with `registered_ts`) | pass: `ChannelRegistered` | 0.23 s |
| level and ban on the new channel | pass: `LevelAdded`, `BanAdded` | 0.23 s |
| channel update (description) | pass: `ChannelChanged` | 0.22 s |
| purge (`registered_ts = 0`) | pass: `ChannelPurged` with the name; one change only, its level and ban leave the cache with it | 0.21 s |
| register again (`registered_ts` set) | pass: `ChannelRegistered`, `LevelAdded`, `BanAdded` (its level and ban come back) | 0.23 s |
| channel row deleted (after its level and ban) | pass: `ChannelPurged` | 0.22 s |
| fingerprint, ip_restrict, noreg, whitelist, glines: insert, then delete | pass: `Added` then `Removed` of each | 0.20 to 0.22 s |
| user deleted, not logged in | pass: `UserRemoved`, no sessions | 0.21 s |
| 300 users inserted, updated, deleted, each in one transaction | pass: 300 changes each, as `Reconcile` (more than 200 keys run the reconcile) | 0.22 to 0.25 s |
| web notices (3 shapes, one dated 9 s ahead) | pass: same text on both sides, rows deleted | X2 0.24 to 0.28 s, X 8.5 to 9.8 s |
| account flags, X2 | pass (below) | 0.3 s |
| user deleted while logged in (bob) | pass: `UserRemoved` with the session; `accounts: user bob removed from the database; 1 session(s) no longer bound to it` | 0.21 s |
| listener connection killed, a ban inserted in the same batch | pass: the reconcile after the reconnect finds it (`Reconcile BanAdded`) | 2.09 s |
| a ban inserted with the trigger disabled, then copy B's container restarted | pass: the listener reconnects and the reconcile finds the ban (`Reconcile BanAdded`) | 2.1 s after `docker restart` returned |

The 0.2 s is the module's 200 ms collection of notified keys. Ban removal and the other tables behave as the rows above.
The silent ban was not seen before the restart (3 s after the insert, no probe line), as it should be.

### Web notices

Inserted into both copies as the same row; an observer joined `#coder-com` (X) and `#csdiff-relay` (X2):

```
X : :services.testnet NOTICE #coder-com :[X] sync stage notice 5431: 100% %s %n {braces} café ☃ #x<NUL>
X2: :services.testnet NOTICE #coder-com :[X] sync stage notice 5431: 100% %s %n {braces} café ☃ #x
```

(normalised; the plain and the 220-character notices likewise). The text is the same; X again ends the line in a NUL
byte (B2). X relays at its `webrelay_interval` (10 s), X2 on the insert. A notice dated 9 s ahead was relayed after 9.77 s
by X and 10.25 s by X2 (X2's timer fires on the second after it is due), not before. Both sides deleted the rows.

### Account flags

Both services bind a client that arrives with an account. alice, bob and carol logged in by SASL (the policy backend's
accounts, mesh ids 1, 2, 3); X answered each `AUTHENTICATION SUCCESSFUL as <account>` (its live-connect login), X2 said
nothing (no LOGIN before phase 3).

- **X2**, copy B alone changed: `users.flags` `0x6400` (TOTP_ENABLED, CERT_DISABLE_TOTP, WEB_DISABLE_TOTP) gave flags
  `0x61` on the mesh for alice after 0.3 s, `0x6C00` gave `0x63` for carol, bob's `0x120` (OPER, NOPURGE, not in
  GNUWorld's `flagMap`) gave nothing, and the suspended sets `0x401` and `0x7C09` gave `0x05` and `0x7F`. The mesh keeps
  the client's own account id (1, 2, 3). All pass.
- **X**, copy A alone changed to the same flags: **X pushes nothing.** In four runs (waits of 190 to 240 s, each covering at
  least one of its 180 s polls; once with copy B unchanged) the mesh never showed a flag from X: it still held X2's
  flags, or 0. Reason, in
  GNUWorld's source: `xServer::UpdateAccountFlags` (src/server.cc 3073-3080) writes its `AC` only when `Uplink->getProtocol()
  >= 11`; the gateway's `SERVER` line says `J10`, so the update is made to X's own copy of the client and nothing is sent.
  `cservice::sendAccountFlags` (cservice.cc 9095-9102) is therefore silent on this link, at the poll, at a +r connect
  (`OnNick`, 4466) and at a login's follow-up.
- **X's login path** is not gated: `xServer::Account` (2594-2603) sends `AC <client> <account> <id> <flags>`. Plain clients
  (after the SASL sessions had quit, as `maxlogins` is 1) logged in to X by `/msg X@services.testnet login`:

  | account | `users.flags` | mesh after X's login (account, id, flags) | mesh after X2's push to the SASL session |
  |---|---|---|---|
  | alice | `0x6400` | (alice, 4, `0x61`) | (alice, 1, `0x61`) |
  | bob | `0x120` | (bob, 2, `0x00`) | (bob, 2, `0x00`) |
  | carol | `0x6C00` | (carol, 3, `0x63`) | (carol, 3, `0x63`) |

  **The account and the flags are the same.** The id differs for alice (4 against 1): X's login sets the id to the
  cservice user id (alice is user 4 in this seed), X2's push keeps the client's mesh account id as GNUWorld's own
  `UpdateAccountFlags` does (the policy backend's 1). For bob and carol the two numberings coincide. The id GNUWorld puts on
  the account at login is a phase 3 question (X2 has no LOGIN); this stage cannot compare more.
- **What could not be compared:** the `AC` lines on the P10 side. (1) The gateway runs with `network_features = false` (the
  run's default), so it does not send the P10 side an `ACCOUNT` update when a logged-in user's flags change
  (`docs/gateway.md`, "network_features"): X2's push is on the mesh only, and gw1's socket log (the gateway's traffic to
  GNUWorld) never showed it. (2) X sends nothing at its poll (above). (3) GNUWorld's console shows its `[OUT]`/`[IN ]`
  lines in blocks and no `AC` line of this run reached it by the end. The comparison therefore reads the mesh's
  `/state` (hub1's admin API, read only): the replicated account, id and flags of each client.

## Unexpected findings

1. **The cache of X2 cannot be seen from outside.** The module logs only the counts at load, name clashes, flag pushes
   that fail, and a removed user that had sessions. The stage needs `tools/cservice-diff/cache-probe.patch` (one `INFO`
   line per change) to see a level, ban, channel or purge arrive; with `[core.log] level = "debug"` alone nothing more is
   logged. Not changed; the patch lives in the tool. If a permanent line is wanted, `Cservice::on_changes` is the place.
2. **Late first replies.** After every start of X2 the first message from each of the five client ports was answered
   2.0 to 2.4 s late (all five, at each of the six starts measured: 2.42 to 2.45 s at the first, 2.03 to 2.29 s at later ones),
   then 0.02 to 0.03 s; in the first minutes of the first regression runs a few more replies were 2.0 to 2.2 s late (once
   the reply landed in the next case). The module logs the command at the late time (`SHOWIGNORE by ...` 2.3 s after the
   client sent it), so the delay is before the module sees it. X was never late. After 3 to 45 s of idleness replies were
   on time, so it is not idleness. Phase 1 reported no such delays. Cause not
   found (the mesh path to the service, or the module task); the harness now warms X2 up.
3. **A 300-row transaction overflows the core's listener inbox.** The bulk insert, update and delete each produced 44
   `WARN rustworld::db: subscriber inbox full; notification dropped pool=cservice channel=rustworld_cservice` lines
   (132 in all, the inbox holds 256). Nothing was lost: more than 200 keys run the reconcile, which found all 300 within
   0.25 s, as designed. It is only noise at WARN, one line per dropped notification.
4. **GNUWorld never pushes flags over this link** and the gateway does not forward them (above): in this run the
   `sendAccountFlags` parity is checkable for X2's side only; X's side is read from its source, and from the login path.
5. **A user's `users_lastseen` row exists as soon as the user does** (GNUWorld's own `t_new_user` trigger), so deleting a
   user in copy B needs that row deleted first (a foreign key); the stage does so. X2 does not touch the table at
   the load (nothing is bound for a day).
6. **X refuses what X2 will have to refuse**: a user with GLOBAL_SUSPEND cannot log in to X (`AUTHENTICATION FAILED as
   alice (Suspended ...)`), and a user logged in by SASL counts against `maxlogins` (bob's second login failed with
   `Maximum concurrent logins`): phase 3's LOGIN meets both, and a SASL session is a login for GNUWorld.
7. **Deleting a bound user**: X2 logs `user bob removed from the database; 1 session(s) no longer bound to it` and the
   session keeps its network account, as the spec says; X, which never sees deletions, would keep him logged in (the
   deviation list has it).

Nothing in the port was changed. Items 1 to 3 and 6 are for the user to read; none is a failing check of the stage.

## Not covered

- The no-privilege trigger path (the run's database user is the owner and a superuser): needs a second database user.
- The 10-minute reconcile timer itself (the reconnect's reconcile is the same code), and the 5 s and 35 s reconciles after
  the load.
- The daily `users_lastseen` refresh (a session bound for 24 hours).
- GNUWorld's behaviour when several of its caches go stale at once, and how X sees changes (it polls); the stage compares
  outputs, not caches, and the only cache X2 is checked on is its own.
- A non-English user, per-level SHOWCOMMANDS and the logged-in cases (phases 3 and 4).

## Reproducing

```
~/.config/ircu3/irc-up-cs/reseed.sh <repo>/tools/cservice-diff/seed.sql
# unmodified build, linked as cs.testnet on copy B: send X2 one message from each client port, wait, then
python3 -I tools/cservice-diff/diff.py --json run.json            # the regression, about 7 minutes
~/.config/ircu3/irc-up-cs/reseed.sh <repo>/tools/cservice-diff/seed.sql
# a build with `git apply tools/cservice-diff/cache-probe.patch`, its output in x2.log, warmed up the same way
python3 -I tools/cservice-diff/diff.py --sync-only --rw-log x2.log --json sync.json   # about 8 minutes
```
