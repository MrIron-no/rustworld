# mod.cservice differential run, phase 3

The third stage of the differential harness (`tools/cservice-diff/`), run on 2026-12-23 against the irc-up run
`irc-up-cs` (port base 34000, mesh image `ircu3:5f40bb69-test`, run network `ircu3-1f1030c1`): GNUWorld's X (master,
image `ircu3-gw/gnuworld:master-dc3d0d43-render2`, nick `X`, server `services.testnet`, database copy A) and
RustWorld's X2 (branch `feat/cservice-diff-3`, from `feat/cservice-phase-3` at 98d763b, `crates/` unchanged by this
branch, linked as `cs.testnet`, server id 1001, one `cservice` module, database copy B). Both copies were loaded by
`reseed.sh` with `tools/cservice-diff/seed.sql` before every run and X2 was restarted and warmed up (one message from
each of the five client ports) after each reseed.

X2's module config is phase 2's with two more keys: `priv_relay_channel = "#csdiff-priv"` (GNUWorld's `relay_channel`
and `priv_relay_channel` are both `#coder-com`, so X2's are told apart to check the channel of each line) and
`login_delay = "5s"` (**set low**: GNUWorld's `cservice.conf` has `login_delay = 5`, and X2's default of 360 s counts
from its load, R2; X's own delay had long passed). Other settings that matter, GNUWorld's `cservice.conf`:
`enable_totp = 0` (X2's default is off too, so TOTP is off on both sides), `relay_channel = priv_relay_channel =
#coder-com`, `update_interval = 180`. The `variables` table of both copies has `FAILED_LOGINS` and `MAX_FAILED_LOGINS`
set to 2 by the seed (shipped 50 and 20; the other values are the shipped ones: `FAILED_LOGINS_RATE` 900,
`ALERT_FAILED_LOGINS` 1, `LOGINS_FROM_SAME_IP` 0, `USE_LOGIN_DELAY` 1). GNUWorld has `IPR_DEFAULT_REJECT` defined (an
admin without rows is refused, below) and `USE_NEWPASS` undefined (NEWPASS answers "use the web interface", D11).

## Result

| Stage | Compared | Same | Expected | Unexpected |
|---|---|---|---|---|
| 1-2 regression (`diff.py`, 184 cases of phases 1-2) | 184 | 165 | 19 | 0 |
| sync stage (`--sync-only`, `cache-probe.patch` build) | 46 checks | 46 pass | | 0 fail |
| 3 login stage (`--login-only`, 60 scenarios) | 387 | 341 | 46 | 0 |
| 3 X2-only extras (`--login-only --extras`: login delay, TOTP on) | 11 | 11 | | 0 |

**No unexpected difference in the final runs.** Earlier runs of the login stage had some; every one was the harness's
(below, "How the harness got here"), none the port's.

## Regression: the phase 1 and 2 cases

`diff.py` with no options on the unmodified build, after a reseed, a restart and the warm-up: 184 comparisons, 165 same,
19 expected (P11 2, D19 7, P5 5, P4 2, B2 3), 0 unexpected: the same groups and counts as phase 2. The last reply of every
case came within 0.01 s on both sides. `login-plain` (LOGIN, NEWPASS and SUSPENDME to plain `X`, which answer
`To use LOGIN, you must /msg X@<server>`) is the same on both sides; the P5 group now holds only MOTD, ACCESS, VERIFY, INFO
and STATUS (the commands of later phases). The sync stage on a `cache-probe.patch` build (`git apply`, built, `git apply -R`;
the probe binary was used for this stage only): 46 of 46 checks pass, with the same latencies as phase 2 (0.2 s from the
write to the cache change, 2.1 s for the reconnect's reconcile); the account-flags step again shows X pushing nothing to a
SASL session (J10, below) and X's login `AC` leaving the same account and flags as X2's push (alice id 4 against 1, as in
phase 2). The 132 `subscriber inbox full` lines of the bulk step are there again (phase 2 finding 3).

## The login stage

`diff.py --login-only` (README, "Stage 3"). 60 scenarios; each runs on X, then on X2, with its own plain clients (a fresh
client for each login attempt, because LOGIN costs 30 flood points), the same lines going to `X@services.testnet` and
`X2@cs.testnet`. The users are the `lg_` users of `seedgen.py` (GNUWorld-format salted MD5 passwords: 8 salt characters, then
`md5(salt + password)` in hex; base32 TOTP keys), the same rows in both copies. Per scenario the harness compares what each
client was told, the mesh account of the clients (`/state` of hub1: name, id, flags), the relay lines and the channel of
each, and the rows of the scenario's users in both copies; 387 comparisons in all:

| Compared | Count | Same | Expected |
|---|---|---|---|
| notices to the clients, per step (`replies`) | 109 | 97 | 12 |
| mesh account (name, id, flags) | 49 | 44 | 5 |
| relay-channel lines (`relay`) | 19 | 0 | 19 |
| channel of each relay line against GNUWorld's source (`routing`) | 19 | 19 | 0 |
| `users` rows (password, flags, maxlogins, SCRAM record shape, `last_updated_by`) | 56 | 53 | 3 |
| `users_lastseen` rows | 56 | 53 | 3 |
| `user_sec_history` rows | 47 | 44 | 3 |
| `ip_restrict` rows (`last_used`) | 17 | 17 | 0 |
| `userlog` rows | 1 | 1 | 0 |
| saved notices left in the table | 2 | 2 | 0 |
| `users.flags` 0x02 after the stage | 1 | 0 | 1 |
| NEWPASS replies and rows against GNUWorld's source (`*-vs-source`) | 11 | 11 | 0 |

(the 19 relay comparisons are all B2 or R31; every one's text is the same apart from that). Ids: the mesh id of every
logged-in client equals `users.id` on both sides (the same row in both copies), e.g. `('lg_u0', 5, 0)`.

What the scenarios did, with the outcome (all SAME unless a tag is given):

- **Success at each level**: level 0 (`lg_u0`, the greeting `Remember: Nobody from CService ...`), 1, 899 (relay channel), 900,
  950 and `Admin` 1000 (the privileged relay channel; a trailing `)` in its line, R28, is on both sides), the user name in
  another case, a password with spaces, a password with `'`, `\`, `;` and `--`, a French user (`AUTHENTIFICATION RÉUSSIE`,
  P11: X sends Latin-1), and users with FRAUD (R24: logs in), AUTOHIDE (no `+x` on this J10 link on either side; R21), NOADMIN
  at level 500 and ALUMNI at level 500. Mesh account and flags are the same, including `users.id`; rows
  `users_lastseen`, `user_sec_history` (`LOGIN`, ip `172.22.0.1`, the client's hostmask) and `last_updated_by` match, and the SCRAM
  record is written in both (`SCRAM-SHA-256$4096:<salt>$<44>:<44>`) with the user's other columns unchanged.
- **Failures**: usage (`LOGIN`, `LOGIN user`), an unknown user (`I don't know who ... is`, twice), a wrong password, a
  globally suspended user (`(Suspended)`, also with a wrong password), CERTONLY (`Password login disabled and fingerprint
  mismatch`, as R4 says for a client without a fingerprint).
- **The alert**: with `FAILED_LOGINS` 2, five wrong passwords from five clients: the 4th (count before it 3 > 2) relays
  `3 failed logins for lg_fail (last attempt by <f4>!..., checksum 178).` to the privileged channel on both sides, the 5th
  does not (`FAILED_LOGINS_RATE`), and the success tells `There were 5 failed login attempts since your last successful
  login.`; after the success four more failures alert again (checksums 216 for the 4th password, 192 for the 8th, 178 above).
  **The checksum digit is the same on both sides every time** (R39's definition). One client's cap (`MAX_FAILED_LOGINS` 2): the 3rd attempt, even with the
  right password, is `Exceeded maximum login failures for this session` (R27).
- **`=nick`**: `LOGIN =<nick of a logged-in client>` without a password is `Invalid Password` for the user the nick is
  logged in as; with the password it logs in as that user (a second session of `maxlogins` 2, 7 lines of multi-login warnings,
  same on both); `=` of an unknown nick or of a nick that is not logged in is `I don't know who =<nick> is` (R29).
- **LOGIN while logged in**: `Sorry, You are already authenticated as <user>`, also for a different user's name.
- **maxlogins**: a second session of a `maxlogins` 1 user is `Current Sessions: <the first client>` and `(Maximum concurrent
  logins exceeded)`; `maxlogins` 2 lets two in, the first gets `<nick>!... has just authenticated as you ...`, the second
  `The following clients are also authenticated as ...`, the third is refused.
- **TOTP** (off on both sides): a TOTP user logs in with the password alone; with a token added the password is the whole line and
  is `Invalid Password` (R11); an empty `totp_key` does not matter with TOTP off. `lg_totpreq` (TOTP + TOTP_REQ_IPR) is
  checked against IPR and allowed from `172.16.0.0/12`, refused from `203.0.113.0/24` on both sides. **R31 shows once**: see below.
- **IPR**: an admin (level 1) with a row for the client's address is let in and the matching row's `last_used` is set on both
  sides (also for a level 0 user with a row, and for the live expiring row of an admin whose other row is a deny); a deny row
  is `(IPR)` with `<nick>!ident@172.22.0.1 (<user>) failed IPR check.` in the relay channel for each attempt (R38: no rate
  limit; two attempts, two lines); **an admin with no rows is refused on both sides** (GNUWorld's `IPR_DEFAULT_REJECT` is
  defined); an admin whose only rows expired is let in on both (R22); a wrong password after the IPR check is the IPR
  refusal on both (the order of checks, R37).
- **NEWPASS** (GNUWorld's build has the body off, D11): X answers `To change your account password, please use the web
  interface.` to every NEWPASS, logged in or not. X2's answers were compared with GNUWorld's source instead (11 comparisons,
  all same): not logged in `Sorry, You must be logged in to use this command.`; `abc12` `Your passphrase cannot be less than 6
  characters.`; 51 characters `Your passphrase cannot exceed 50 characters.`; the user name (other case) or the client's nick
  `Your passphrase cannot be your username or current nick - syntax is: NEWPASS <new passphrase>`; no argument `SYNTAX: NEWPASS
  <new passphrase>`; success `Password successfully changed.`, and then in copy B `users.password` is the new
  salted-MD5 of "fresh pass 99" (verified), `scram_record` is written, a `NEWPASS` row is in `user_sec_history`, a new session logs
  in with the new password and one with the old is `Invalid Password`.
- **SUSPENDME**: not logged in (`Sorry, You must be logged in ...`), no argument (usage), one session
  (`Self-suspension failed.`), two sessions with a wrong password (`Self-suspension failed.`), two sessions with the right one:
  `You have been globally suspended and will have level 0 access in all channels ...`, `users.flags` `0x01` (X: `0x03` before
  R7's mask), a `Self-Suspension (By lg_sm3)` row in `userlog` (event 1), a `SUSPENDME` row in `user_sec_history`, the relay
  line `<nick>!... (lg_sm3) has globally suspended their own account.`, and a later login `(Suspended)`: all the same.
- **Saved notices**: three notices (one with `{braces}`, a quote and non-ASCII, one of 200 characters) are sent after the
  greeting in `last_updated` order on both sides, an admin gets hers (no greeting), and the table has no rows left in either copy.
- **A SASL session** (alice by SASL PLAIN): `LOGIN` is answered `Sorry, You are already authenticated as alice` by both (the
  session was bound at connect), rows and mesh account the same. R5's AUTH_ERROR answer for a session that has an account is
  therefore not reached from a SASL client: X2 binds it and answers as X does.

### Expected differences

| Tag | Where | Comparisons | What differs |
|---|---|---|---|
| B2 (widened) | the relay line of every admin login, the alerts, IPR failures and SUSPENDME | 18 | GNUWorld's relay-channel line ends in an extra byte (as the client reads it here, a trailing space; phase 1 saw a NUL byte at the end of the flood warning); X2's does not. B2 covers every `logAdminMessage` line, not only the flood warning |
| P11 | LOGIN of the French user | 1 | X's Latin-1 texts (`RÉUSSIE`) reach clients as U+FFFD or Latin-1 bytes; X2's are UTF-8 |
| R31 | `lg_totpadm` (admin level 1, TOTP flag, no TOTP_REQ_IPR, only a deny row), TOTP off | 6 | X: `AUTHENTICATION SUCCESSFUL`, relay `has authenticated with TOTP at level 1`, mesh account `('lg_totpadm', <users.id>, 1)`, `users_lastseen` and `LOGIN` rows, SCRAM record written. X2: `AUTHENTICATION FAILED as lg_totpadm (IPR)`, relay `failed IPR check`, no account, no rows. With TOTP off X's exemption lets a TOTP admin in from any address with only a password; X2 checks the IPR (the effect R11 and R31 describe) |
| D11 | the 7 NEWPASS scenarios | 14 | X: the web-interface text; X2: the real NEWPASS, then (success scenario) the rows and the later logins it changes. X2's side is checked against the source separately (above) |
| J10 | SUSPENDME with two sessions, mesh account of the sessions after it | 2 | X2 pushes the new account flags `0x04` (global suspension) to both sessions on the mesh; X sends none (`UpdateAccountFlags` writes its `AC` only for protocol 11 or more, the gateway says J10): phase 2 finding 4; only the flags differ. Not a deviations-list row |
| R5 | `LOGIN lg_toolongname1` (15 characters; the mesh takes 12) | 4 | X logs in (`AUTHENTICATION SUCCESSFUL`, its `AC` is ignored by ircu: the mesh account is none on both sides), writes `users_lastseen`, a `LOGIN` row and the SCRAM record; X2 answers `AUTHENTICATION FAILED as lg_toolongname1 due to an error. Please contact a CService representative` and writes nothing |
| R7 | `users.flags` after SUSPENDME and after the stage | 1 | X's `commit` writes the whole row: `flags` `0x03` and in the end 1 user with 0x02 set; **X2 never wrote 0x02** (0 users). The `users` row comparison masks 0x02 on X's side (1 row) |

### Time-dependent texts

Only `Unable to login during reconnection, please try again in <N> seconds` (R2): normalised to `<N>`; X's delay had passed.
Times in the rows are compared as `<now>` (within 15 minutes) or as the seeded value.

### X2 alone: what GNUWorld's run cannot take

GNUWorld's `enable_totp` is 0 and its delay long over, so X2 was restarted with the config below and each reply compared
with what GNUWorld's source gives (`--extras`; 11 comparisons, all same):

- `login_delay = "45s"`: a LOGIN within the delay is `AUTHENTICATION FAILED as lg_u0 (Unable to login during reconnection,
  please try again in <N> seconds)`; after 36 s more it succeeds (R2, `USE_LOGIN_DELAY` 1).
- `enable_totp = true`: a valid token logs in; a wrong one is `(Invalid Token)`; none is `(Missing TOTP token)`; a wrong
  password with a valid token is `(Invalid Password)`; an empty key with a token is `due to an error. Please contact a CService
  representative` (R11, the fixed row); an admin with TOTP and no TOTP_REQ_IPR logs in from the denied address (the exemption
  R31 restores) while a TOTP_REQ_IPR user is `(IPR)` from a denied one and in from an allowed one; a non-TOTP user's extra word is
  part of the password.

## Unexpected findings

None in the final runs. Things worth the user's attention, none a failing check:

1. **Two services on one mesh bind each other's logins.** A client that X2 logs in gets an account on the mesh, and X binds it
   (Q9) and counts it against that user's `maxlogins` (and the other way round), so a lockstep run with one client per side
   saw `Current Sessions: <the other side's client>` and refused a second session that a single service would have taken
   (`maxlogins` 2 users included). Not a port bug (X does it too, and a real network has one X); it decided the
   harness: the two halves of a scenario run one after the other. For SASL sessions both services write their rows for
   each other's clients.
2. **B2 is wider than the flood warning**: every GNUWorld relay line ends in a trailing byte (here a space).
3. **GNUWorld's failed-login count resets at its own poll (Q1).** In a first lockstep run one scenario (`failed-logins-reset-
   then-alert-again`) differed: X counted 3 failures where X2 counted 4, and X alerted once where X2 alerted twice, because
   X's 180 s update poll reloaded the row (its own login commit had changed `last_updated`) and `setAllMembers` zeroed the
   count; X2 keeps the count across reloads, as Q1 says. It did not recur in three later runs of the scenario (the poll did not
   fall inside it); expect it now and then and run the scenario alone.
4. **The late first replies** (phase 2 finding 2) are still there after every X2 start: 2.1 to 2.3 s for the first message of
   each client port (2.1 to 2.3 s at each of the starts of this run), then 0.01 s. The warm-up avoids it.
5. **A failed reseed leaves GNUWorld stopped.** `reseed.sh` stops GNUWorld before the load and starts it again only if it was
   running at its start and the load succeeded: after a failed load (a seed with an SQL error) GNUWorld stays down and the
   next reseed does not restart it (`docker start ircu3-csdiff-gnuworld`, after which X's login delay of 5 s applies).
   Hit once while the login seed was written; the script is under `~/.config` and was not edited.
6. **R5 is not reached from a SASL client** (above); the too-long account name is its reachable branch. R5's other
   consequences (the `AccountSet` awaited for 2 s, its refusal unbinding a session, the saved notices staying) were not made to
   happen: no refusing mesh was available for a valid name.
7. **R21 (AUTOHIDE's `+x`)** cannot show on this link: GNUWorld's `+x` needs a protocol 11 uplink and the gateway says J10, so
   neither side sends it.

## How the harness got here

The first run of the login stage played both halves in lockstep (one client per side, the same line to both services at once)
and showed 36 unexpected differences, all the harness: the cross-binding above (maxlogins and `Current Sessions` lines,
history rows with the other side's nicks); `=<nick>` built from a nick that does not exist on the other side; X's `[I]`
housekeeping lines in the relay channel (its hourly timers); nicks left in rows by an earlier scenario; the French text
(P11 was not applied to the stage); and X2's NEWPASS compared with a text GNUWorld's build does not have (D11). Each was
fixed in `diff.py`: sequential halves, a fixed nick, the `[I]` lines left out, nick normalisation across scenarios, P11
applied, NEWPASS compared with the source. The second run (sequential) had four unexpected: a missing greeting line in the
source expectation of one NEWPASS step, the J10 flags of SUSPENDME, and the SASL scenario's rows read before the other half
ran; fixed likewise. Nothing in `crates/` was changed.

## Not covered

- HELLO (`allow_hello` is off in both).
- A saved notice containing `%` (R17): X sends it as a printf format (undefined behaviour); not sent to a live GNUWorld.
- A real TLS fingerprint (R4, `LOGIN user [token]`, CERTONLY with a matching certificate), SASL EXTERNAL and SCRAM (phase 11).
- `LOGINS_FROM_SAME_IP` and `LOGINS_FROM_SAME_IP_AND_IDENT` above 0 (both 0 in the seed).
- The 900 s rate limit expiring (waited for by nobody); `FAILED_LOGINS_RATE`'s other path (R30).
- X2's `AccountSet` refusal after 2 s and no answer in 2 s (R5's other branches).
- IPR with an IPv6 or IPv4-mapped value (R19), and the IPR alert (R30, `FAILED_LOGINS_RATE` for IPR failures was only reached below
  the threshold on a single user count).
- Flood behaviour of the login commands themselves (LOGIN 30 points, NEWPASS 8, SUSPENDME 15): the stage stays under it by
  using a client for each attempt; R9's relay line of a flooding LOGIN, NEWPASS or SUSPENDME was not made to happen.
- Per-level command access of a logged-in client (phase 4).

## Reproducing

```
# reseed, start X2 from this branch (unmodified build), send it one message from each client port, wait
~/.config/ircu3/irc-up-cs/reseed.sh <repo>/tools/cservice-diff/seed.sql
# X2's module config: relay_channel "#csdiff-relay", priv_relay_channel "#csdiff-priv", login_delay "5s"
python3 -I tools/cservice-diff/diff.py --json reg.json                         # phases 1-2, about 7 minutes
~/.config/ircu3/irc-up-cs/reseed.sh <repo>/tools/cservice-diff/seed.sql        # then a cache-probe.patch build of X2, its log in x2.log
python3 -I tools/cservice-diff/diff.py --sync-only --rw-log x2.log --json sync.json    # about 8 minutes
~/.config/ircu3/irc-up-cs/reseed.sh <repo>/tools/cservice-diff/seed.sql        # unmodified X2 again, warmed up
python3 -I tools/cservice-diff/diff.py --login-only --json login.json          # about 33 minutes
# X2 alone (README "Stage 3"): reseed, X2 with login_delay "45s" / enable_totp = true, warmed up, then
python3 -I tools/cservice-diff/diff.py --login-only --extras --only delay      # within 10 s of the start
python3 -I tools/cservice-diff/diff.py --login-only --extras --only totp-on
python3 -I tools/cservice-diff/seedgen.py --check tools/cservice-diff/seed.sql  # the seed's login block is the generator's
```
