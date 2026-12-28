# mod.cservice differential run, phase 6

The sixth stage of the differential harness (`tools/cservice-diff/`, "Stage 6" in its README), run on 2026-12-27 and 2026-12-28
against the irc-up run `irc-up-cs` (port base 34000): GNUWorld's X (master, image `ircu3-gw/gnuworld:master-dc3d0d43-render2`, nick
`X`, server `services.testnet`, database copy A) and RustWorld's X2 (branch `feat/mod-cservice-phase-6`, the phase 6 binary, linked as
`cs.testnet`, server id 1001, one `cservice` module, database copy B). Every stage ran after a fresh `reseed.sh` with
`tools/cservice-diff/seed.sql` and an X2 restart and warm-up (one message from each of the five client ports). X2's module config:
`relay_channel = "#csdiff-relay"`, `priv_relay_channel = "#csdiff-priv"`, `login_delay = "5s"`, everything else default.

Middle of the run: the scratchpad directory holding X2's config (`rustworld.toml`, certificates) was removed by a routine cleanup;
`rustworld.toml` was written again (member `cs.testnet`, id 1001, the run's `cs/network.toml` and the three hub peers, the same module
config). The stage 1 to 6 results below are all from after that; the first acl run (before it) is mentioned under "The first run".

## Result

| Stage | Compared | Same | Expected | Unexpected |
|---|---|---|---|---|
| 1-2 regression (`diff.py`, 195 cases) | 195 | 180 | 15 | 0 |
| 3 login (`--login-only`) | 389 | 325 | 64 | 0 |
| 4 read (`--read-only`) | 442 | 295 | 147 | 0 |
| 5 presence (`--presence-only`) | 457 | 404 | 53 | 0 |
| 6 acl (`--acl-only`, 29 scenarios, about 400 steps) | 528 | 492 | 36 | 0 |

Expected differences by tag:

- Stage 1: P11 2, D19 7, P5 1, P4 2, B2 3.
- Stage 3: B2 13, R28 3, P11 1, R37 3, R26 2, R29 6, R31 6, R38 1, R22 6, D11 14, R23 1, J10 2, Q9 4, R5 4, R7 1.
- Stage 4: S2 39, S10c 20, S11 37, S12 4, B2 8, R28 7, S4 10, D19 56, S9 8, S7 5.
- Stage 5: T38 6, T39 3, B2 27, P9 1, T13 1, T12 17, T11 4, ORD 2. The presence stage's two former findings are now classified as
  expected, as decided: **F1 is T38** (X2's burst sets an AUTOTOPIC channel's topic as it joins) and **F3 is T39** (X2 reops itself at
  once after an operator's OPMODE deops it; X waits for `performReops`). `presence.py` tags them `T38` and `T39` (a tag starting with
  `F` stayed unexpected; `T` does not). The pin run's 9 unexpected comparisons, all F1 or F3, are the 9 now tagged (6 T38, 3 T39).
- Stage 6: B2 28, R7 3, U7 2, J10 2, S6 2.

No unexpected difference in any stage; no suspected X2 bug.

## Stage 6: what ran

Scenarios (`aclstage.py`, users `ac_*`, channels `#ac-*` from `seedgen.py`'s block): add-usage, add-levels, add-boundaries, add-errors,
add-sender-suspended, add-flags, add-star, add-manager-offline, notes-trim; rem-usage, rem-levels, rem-star; mod-usage, mod-access,
mod-access-flags, mod-automode, mod-invite, mod-star, mod-totp; susp-forms, susp-plain, susp-star, susp-global, unsusp-global,
unsusp-forms, unsusp-star; addcomment; strict-susp, strict-global. They cover each command's usage, not-logged-in, unregistered
channel, the level edges (399/400 and 449/450 for ADDUSER, 799/800 on `*`, 99/100 and 599/600 and 749/750 for SUSPEND, 599/600 for
ADDCOMMENT), access higher or invalid (0, -1, abc, 1000, 99999999999), unknown targets, already in the list, NOADDUSER, userflags 0/1/2,
REMUSER of self, the owner and an equal level, MODINFO ACCESS, AUTOMODE, INVITE and TOTP OFF, every SUSPEND duration, level and reason
form (default 3 h, `30m`, `90`, `45s`, `1D`, `372d`/`373d`, `0` cancel, `1y`, a huge number; reasons of none, 1 character; levels 0, -5,
25, 300, 400, 500), already suspended, UNSUSPEND's branches (reasons of 1, 300 and 301 characters, a suspension set at a higher level,
equal access, not suspended, expired), the global SUSPEND and UNSUSPEND by admins of 749, 750 and 800, a level 1 admin and a plain
user, ADDCOMMENT, the notes to online targets and the online manager, the offline notes (`notices` rows) and their trim at
`max_notes`, a sender whose level, account or channel is suspended, and the STRICTOP deop seen by an observer of `#ac-strict`
(SUSPEND, REMUSER, the global SUSPEND; X and X2 both burst the channel). Compared: replies of every client per step, the observer's
channel events, the mesh account after the global suspensions, the relay lines, and the rows of `levels`, `users` (flags),
`userlog`, `notices` and `adminlog` each copy ended with. 391 of the 392 reply comparisons are identical (the other is U7 below);
all 25 `levels` row sets, all 4 `userlog` row sets and the observer's events (the `-o` of SUSPEND, REMUSER and the global SUSPEND,
the auto-ops at the joins) are identical.

## Differences, all expected

| Tag | Where | What |
|---|---|---|
| B2 | 28 relay comparisons | GNUWorld's trailing NUL or space on every relay line (the `has authenticated` lines of the senders, the global suspend and unsuspend lines). |
| R7 | `users` rows of add-star (`ac_n15`), susp-global (`ac_g01`), strict-global (`ac_g200`) | A client that was logged in through X leaves `F_LOGGEDIN` (0x02) in `users.flags`; X2 does not set it. The bit is masked and counted. |
| J10 | mesh account after the global SUSPEND / UNSUSPEND (susp-global, strict-global; the other two mesh comparisons are the same) | The gateway's J10 link carries no account flags from X (UpdateAccountFlags writes its `AC` only for protocol 11+, see Stage 2 of the README), so the mesh keeps the flags X2 pushed and not X's: `('ac_g200', 137, 0)` against `('ac_g200', 137, 4)`; only the flags differ. |
| U7 | `notices` rows of susp-forms (X 18, X2 24) and the LOGIN of `ac_t50a` in susp-plain (X 4 lines, X2 5) | X's trim of a user's saved notices (`DELETE FROM notices WHERE last_updated IN (SELECT MIN(last_updated) ...)`, cservice.cc 6608-6611) has no `user_id` in its outer condition, so when the offline channel manager (`ac_o500`, which collects a note per command of a level below 500) reaches `max_notes`, X deletes every other user's notice of the same second as well. The six missing rows are the `Your access on #ac-uf1/#ac-uf2 has been modified from ... to ...` notes of mod-access-flags (same second as the manager's note); X2 keeps them and `ac_t50a`'s next LOGIN shows the extra line. X's rows are a subset of X2's in both comparisons. |
| S6 | unsusp-forms: the `adminlog` rows (X 9, X2 10) and the relay lines (X 3, X2 2) | `UNSUSPEND #ac-uns ac_sus08 <300 characters>`: the arguments pass 255 bytes, X's INSERT fails (`value too long for type character varying(255)`: X tells the relay channel `[E] cservice::OnPrivateMessage> SQL Error: ...`) and the row is lost; X2 writes the row cut to 255 bytes (the S6 decision). The replies are the same. |

## The first run

The first full acl run (before the lost-config incident; `acl-first`) had 7 unexpected comparisons, all of them harness rules not yet
written, none a parity difference: the `F_LOGGEDIN` bit (3, now R7), X's notice trim (2, now U7) and the oversized `adminlog` row with its
relay line (2, now S6). The rules were added and a clean run was made (the table above); `aclstage.py --reeval` recomputes the verdicts of a
saved run with the current rules (the first run: 0 unexpected, 490 same, 34 expected). The harness needed no other change.

## Harness changes of this branch

- `aclstage.py`, `seedgen.py` (the `ac_*` users, `#ac-*` channels and levels: `AC_*`) and `seed.sql` (its generated block), `diff.py`
  (`--acl`, `--acl-only`), README "Stage 6".
- `presence.py`: the two former findings tagged T38 (F1) and T39 (F3), expected.

## Commands

```
~/.config/ircu3/irc-up-cs/reseed.sh /Users/erik/Code/rustworld/tools/cservice-diff/seed.sql   # then restart and warm up X2
python3 -I tools/cservice-diff/diff.py --acl-only --json acl.json
python3 -I tools/cservice-diff/aclstage.py --reeval acl.json
```
