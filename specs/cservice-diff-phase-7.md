# mod.cservice differential run, phase 7

Two runs: the first (stock GNUWorld image, below) and the **NEW_IRCU_FEATURES run** of 2026-12-30 (last section), which compares `SET AUTOHIDE` and
`SET CERTONLY` live and so supersedes the `H1` row and finding 3 of the first run.

The seventh stage of the differential harness (`tools/cservice-diff/`, "Stage 7" in its README), run on 2026-12-29 and 2026-12-30
against the irc-up run `irc-up-cs` (port base 34000): GNUWorld's X (master, image `ircu3-gw/gnuworld:master-dc3d0d43-render2`, nick `X`,
server `services.testnet`, database copy A) and RustWorld's X2 (branch `feat/mod-cservice-phase-7` at b27b94f, the phase 7 binary, linked
as `cs.testnet`, server id 1001, one `cservice` module, database copy B). Every stage ran after a fresh `reseed.sh` with
`tools/cservice-diff/seed.sql` and an X2 restart and warm-up. X2's module config: `relay_channel = "#csdiff-relay"`,
`priv_relay_channel = "#csdiff-priv"`, `login_delay = "5s"`, everything else default, so `allow_irc_totp`, `enable_totp` and
`allow_set_maxlogins` are off, as the image's X has them (`SET TOTP ON`, `SET TOTP CONFIRM x` and `SET MAXLOGINS 2` are `Invalid option.` on
both sides). X2's database user owns the tables: its load logged `channels.channel_mode widened to VARCHAR(52)` (copy B); X's copy A stays
at `VARCHAR(26)`. No `ERROR` line in X2's log during the runs.

## Result

| Stage | Compared | Same | Expected | Unexpected |
|---|---|---|---|---|
| 1-2 regression (`diff.py`, 195 cases) | 195 | 180 | 15 | 0 |
| 3 login (`--login-only`) | 389 | 325 | 64 | 0 |
| 4 read (`--read-only`) | 442 | 296 | 144 | 2 (timing, below; clean on rerun) |
| 5 presence (`--presence-only`) | 457 | 403 | 54 | 0 |
| 6 acl (`--acl-only`, 29 scenarios) | 529 | 464 | 65 | 0 (fresh run `acl2f` with the final scripts; the first run had 5, below) |
| 7 SET (`--set-only`, 33 scenarios, 622 steps) | 758 | 658 | 100 | 0 (fresh run `setf` with the final scripts, tags narrowed per case) |

Stages 1-3 are the phase 6 counts exactly. The differences in stages 4-6 and what explains them:

- **Stage 4**: 442 compared as before. 296 same and 144 expected against phase 6's 295 and 147 (three comparisons moved), 2 unexpected. Both
  are timing, not behaviour: `showcommands-levels` steps 47 and 48 (`noadm: SHOWCOMMANDS #rd-main`): X's reply to the user with F_NOADMIN came
  after the step's window and landed in the next step (X 0 lines then X 3, X2 1 then 2); `access-admin` step 50 (`ACCESS * rd_a*`)
  came out the same where phase 6 had it tagged S2 (the order of the `L` marks). A rerun of `access-admin` and `showcommands-levels` after a
  fresh reseed (`read2`): 140 compared, 55 same, 85 expected, 0 unexpected, S2 32 as expected in `access-admin`. Nothing in phase 7 touches
  these commands.
- **Stage 5**: one more ORD (an ordering difference of the events of a multi-channel INVITE, `cmd-invite` step 15: X answered `#pr-susp`'s
  two notices in the middle of the list, X2's came elsewhere) where phase 6 had it the same: 54 expected and 403 same against 53 and 404. A race of
  the two services' replies, not a phase 7 change.
- **Stage 6**: 529 compared against 528 (`mod-invite` now has an adminlog row comparison: X2's INVITE writes one, U4d). The tag counts are not
  phase 6's (36 expected) because the phase 6 document predates the user's decisions of 2026-12-28 (U4a-U4i, merged afterwards and already in
  `aclstage.py`'s rules): the run shows `U4c` 14, `U4e` 6, `U4b` 5, `U4d` 4, `U4a` 1, `U4i` 1 besides the phase 6 tags (`B2` 28, `R7` 3,
  `J10` 2, `U7` 2, `S6` 2). The first evaluation had 5 unexpected comparisons, all of them a harness gap: the rows an earlier scenario leaves in the
  copies (X cancels `SUSPEND 0`, X2 refuses it, U4c; X2 keeps UNSUSPEND's reason, U4b; X2 sets `last_modif` for AUTOMODE, U4d) show again in the
  `levels` and `notices` rows of the later scenarios on the same channels (`mod-invite`, `susp-plain`, `strict-global`, `unsusp-star`, the notices of
  `susp-forms`), and the decision rules only looked at the current scenario's steps. `aclstage.py` now gives them the steps of every
  scenario up to the current one for the `db:` rows, and retries U7 after them. `aclstage.py --reeval` of the saved run: 0 unexpected.

## Stage 7: the SET scenarios

`setstage.py`: `SetStage` is stage 6's `AclStage` with SET's scenarios and rows. Seed block `seedgen.SET_*`: 45 `set_*` users (channel senders, members,
admins at 1, 500, 501, 599, 600, 749, 750, 799, 800, 999 and 1000, an alumnus, a user with F_NOADMIN, users with and without a fingerprint,
NOPURGE targets), and 20 `#set-*` channels (a suspended one, two locked ones, a FLOATLIM one with `+ntl 25`) with levels for the senders at 449, 450,
499, 500 (admins of level 1 on `*`, exempt from the flood checks, and `set_p450` / `set_p500`, plain, 31 s after the LOGIN, at most 6 commands).

Scenarios: `usage`, `user-flags` (INVISIBLE, NOADDUSER, AUTOHIDE), `user-certonly`, `user-lang`, `disableauth` (admin 600, level 1, F_NOADMIN
already, alumnus, F_NOADMIN user, plain user; relay lines; the mesh account), `nopurge-user`, `user-misc` (MAXLOGINS, TOTP, NONOTES, KEYWORDS, `*`, bad
names); `noop`, `strictop`, `strictop-before`, `oplog`, `autotopic`, `autojoin` (ON twice, OFF twice, after PART), `userflags` (NONE, OP, VOICE,
0-3, -1, abc, 99999999999, 01, 1x), `mode` (no network channel, a mode string set by the observer, a limit, a key, `+rcCDMk 99999 <23-character key>`),
`mode-float`, `desc` (empty, quotes, 100/300/301/380/381 characters, multi-byte, 60 words), `url` (128/129), `edges` (every manager option at 449,
450, 499, 500), `plain-senders`; `adm-501` (CAUTION, NOPURGE, TEMPMAN, VACATION), `adm-750` (NOREG, SPECIAL, NEVERREG), `adm-mia`, `adm-mixed-case`,
`adm-low` (usage for an admin of 1, an alumnus, F_NOADMIN, a plain user, a manager), `locked`, `locked-seeded`, `suspend` (no reason, reasons, OFF,
200-character reason, the deops), `noforce`, `noforce-forced` (X2 alone, below), `comment` (200/201 bytes, multi-byte), `chsusp` (a suspended channel,
FORCE, AUTOJOIN ON by a forced user), `misc-options` (every phase 9 name, KEYWORDS, NOVOICE, WELCOME, NONOTES, a bad name). Compared: replies of every
client, the observer's events as a sorted list (so a second topic or join would show), the mesh account, the relay lines and the rows of `users`,
`channels`, `levels`, `channellog`, `adminlog`. 590 reply comparisons: 540 same, 50 expected.

## Differences, all expected

| Tag | Where | What |
|---|---|---|
| H1 | `user-flags` (AUTOHIDE, 4 replies and the `users` row), `user-certonly` (9 replies, the `users` rows) | The image's X has no `SET AUTOHIDE` and no `SET CERTONLY`: `SETCommand.cc` 136-199 sit inside `#ifdef NEW_IRCU_FEATURES`, which `include/gnuworld_config.h` ships `#undef`ined, and the binary has no `Your CERTONLY setting` string. X answers `Invalid option.` to every value; X2 answers as the source would: `Your AUTOHIDE setting is now ON.` / `OFF.`, `Your CERTONLY setting is now ON.` with a fingerprint, `You currently don't have any fingerprints added to your account. For more information, use '/msg X help cert'` without one (V5), `value of CERTONLY must be ON or OFF`. The rule checks X2's text against these, and the `users` rows (flags 0x9000, last update) take X's values. So V5 and V6 are tested against the source's texts and against X2's own account push, not against X. |
| J10 | `user-certonly` (2 mesh comparisons) | X2's CERTONLY ON gives the mesh account flags 16 (`X_CERTONLY`, V6: pushed at once); X's J10 link carries none, and X refused the option anyway. |
| V2 | `misc-options` (25 replies, the adminlog rows: X returns false for `TAKEREVENGE ON` and `JOINMAX 3`), `locked` (FLOODPRO ON, one reply and the `channels` row: X's F_FLOODPRO bit) | Phase 9's options are `ERROR: Invalid channel setting.` in X2 until phase 9. |
| D6 | `misc-options` (2 replies, KEYWORDS) | Not ported. |
| D17, D7 | `misc-options`, `user-misc` | No difference: the image's X has USE_NOVOICE, USE_WELCOME and USE_NOTES undefined, so NOVOICE and WELCOME are `ERROR: Invalid channel setting.` and NONOTES `Invalid option.` on both sides (the rules exist and did not fire). |
| V9 | `desc` (3 replies, the relay lines) | A description of 301-380 characters: X answers `DESCRIPTION for ... is: ...` (its commit fails: `sqlChannel::commit> SQL Error: value too long for type character varying(300)` in the relay channel), X2 answers `The DESCRIPTION can be a maximum of 300 chars!`. The rows stay the same (X stored nothing). |
| V10 | `mode` (the relay line `... varying(26)`, the `channels` row) | The mode string `+tnsmirRDcCuMkl <key> 30` (29 characters): X's commit fails, the row keeps `+smiRkl secretkey 30`; X2's widened copy stores it. |
| V13g | `disableauth` (the row of each successful DISABLEAUTH ON, 5 rows), `user-misc` (1 row) | X2 writes the adminlog row of an admin's DISABLEAUTH ON (X decides by the level the command left, 0). |
| V13e | `user-misc` (adminlog) | `SET TOTP CONFIRM 123456` and `SET TOTP CONFIRM x`: the word is in X's row, `***` in X2's (the switches are off, so the reply is `Invalid option.` on both). |
| V14 | `strictop-before` (1 reply) | An unauthed operator that was in the channel before X joined it: X's STRICTOP ON does not deop it, X2's does (bug CS-75, finding 4). Where the member is opped after X joined (`strictop`, `noop`, `suspend`), both deop the same. |
| B2, R7, R28, S6, P11 | relay lines (31), `users` rows (13), 1 relay line, 2 (`desc`: an adminlog row of over 255 bytes), 4 (the French replies) | As in the earlier stages. |

## Findings

1. **No parity bug in X2.** Every unexpected comparison of the first runs was a harness gap (listed below) or X's crash.
2. **X crashes on SET NOFORCE ON with a forced user below 1000 (bug CS-69, as the spec predicted).** In the first run X segfaulted
   (`Segmentation fault (core dumped)`, exit 139; `res/p7/x-crash-noforce.log`) after sending `NOFORCE for #set-force is ON` and `Removed your
   temporary access of 1 from channel #set-force` to the first forced admin: the erased `forceMap` iterator is incremented (SETCommand.cc
   825-850). Everything X would have said after it was lost, the container stayed down and `reseed.sh` does not start a container that was not
   running at its start (`docker start ircu3-csdiff-gnuworld` did). The scenario is now `noforce` (X and X2, forced admin at 1000 only, so nothing is erased: 16 steps, all
   same) and `noforce-forced`, which runs X2 alone and compares each reply with what SETCommand.cc 786-854 sends (the status to the sender, then to
   each forced admin in user-id order its status and `Removed your temporary access of <level> from channel #set-force`; after it the removed
   admins have no access: `insufficient access` for SET, `You don't appear to have a forced access ...` for UNFORCE): 8 comparisons, all same. CS-69's
   **Found** in `docs/gnuworld-bugs.md` says X's crash was observed.
3. **The image's X has no SET AUTOHIDE and no SET CERTONLY** (H1). The image is built from master (dc3d0d43), whose `SETCommand.cc` line 136 opens an
   `#ifdef NEW_IRCU_FEATURES` over AUTOHIDE and CERTONLY (136-199); `gnuworld_config.h` ships the macro undefined. The snapshot RustWorld
   follows has no such guard (X2 ports both, V5, V6). So no comparison against X is possible; the harness checks X2's answers against the source
   (above), and V5's refusal and V6's flag push are covered by the unit tests only. Whether the image should be rebuilt with the macro (it also
   compiles in the TLS fingerprint burst and the CERT command) is for the user.
4. **V14, GNUWorld bug CS-75 (new): X's JOIN wipes the ops from its own table while the network keeps them.** Probed live (`tools/cservice-diff/g1probe.py <X|X2>`, X
   and X2, a client creating `#set-strict` at 1798600867, then `set_e500` sends JOIN): X's socket line is `J #set-strict 1798600838`, the
   registered `channel_ts` of the seed, older than the channel. `xClient::Join` (src/client.cc 743-751) sees a join time older than the
   channel's creation and calls `removeAllModes()` (src/Channel.cc 537-545) on X's own table, then sends the older TS (JOINCommand.cc 88). The
   network was not wiped: NAMES from the creator and from a third client after the JOIN and after `SET STRICTOP ON` both show `@gp867o`, so the
   creator stayed opped; X deopped nobody (`deopAllUnAuthedOnChan` found no op in its table). X2 sends the same J (TS 1798600838), and after
   `SET STRICTOP ON` its NAMES show the creator without `@` (`M #set-strict -o`). JOIN and SET AUTOJOIN ON share the path. Logged as CS-75 and
   V14 (X2 deops every unauthed op in the network's state).

Not observable here: V8 (the join count drift of AUTOJOIN ON twice and OFF twice: the count is in memory, and the network sees no second JOIN or PART from either
side: `autojoin` is the same in all 18 comparisons), V7 beyond the X2-alone check, V1's no-second-topic (`autotopic`: one TOPIC per SET on both sides, the
topic lines are compared as a list), V3/V12 (switches off).

## Harness changes of this branch

- `setstage.py` (new), `seedgen.py` (`SET_*` block, fingerprints), `seed.sql` (generated block), `diff.py` (`--set`, `--set-only`), README "Stage 7".
- `aclstage.py`: `case_steps(case, cumulative)` for the `db:` rows and a second U7 pass (above). `setstage.py --reeval` and `aclstage.py --reeval` recompute
  verdicts of a saved run.
- The raw outputs of every run are in the session's `scratchpad/res/p7/` (`set`, `reg`, `login`, `read`, `read2`, `presence`, `acl`: `.log`, `.json`,
  `.reseed.log`).

## The first runs

`set1` (the first complete SET run) had 66 unexpected comparisons: 52 of them after X crashed at the NOFORCE scenario (the rest of the run, `comment`, `chsusp`
and `misc-options`, had no X to compare); the others were rules not yet written (P11 in the French replies, H1, V13g, V13e, V9, V10, V2's rows and
adminlog, V14) and `strictop`, whose observer was opped before X joined (V14; the scenario now ops it after, and `strictop-before` keeps the case).
`set2` re-ran the affected scenarios (and found `noforce-forced`'s UNFORCE expectation wrong: the source's text for a user with no forced entry), and
`set` is the complete run of the final harness.

## Commands

```
~/.config/ircu3/irc-up-cs/reseed.sh /Users/erik/Code/rustworld/tools/cservice-diff/seed.sql   # then restart and warm up X2 (docker start the container if X crashed)
python3 -I tools/cservice-diff/diff.py --set-only --json set.json
python3 -I tools/cservice-diff/setstage.py --reeval set.json
python3 -I tools/cservice-diff/diff.py [--login-only | --read-only | --presence-only --rw-dir <X2's directory> | --acl-only] --json run.json
```

## The NEW_IRCU_FEATURES run (2026-12-30)

The run of the first section on GNUWorld built **with** `NEW_IRCU_FEATURES`, which the stock image leaves undefined. Master's `SETCommand.cc` 136-199
(`SET AUTOHIDE`, `SET CERTONLY`) sits behind it, so the first run could only check X2 against the source (`H1`). Setup:

- **Image** `ircu3-gw/gnuworld:master-dc3d0d43-nif1` (55.2 MB content, 247 MB on disk), built from `~/Code/gnuworld-master` (clean, dc3d0d43) with
  `~/Code/ircu3/contrib/gnuworld-link`'s `Dockerfile.gnuworld`, `GNUWORLD_NEW_IRCU_FEATURES=1`; label `org.ircu3.gnuworld.new-ircu-features=1`; the
  build log says `==> NEW_IRCU_FEATURES defined` (gnuworld-features.sh sets `#define NEW_IRCU_FEATURES` in `include/gnuworld_config.h`). The
  `render2` image is kept.
- **Mesh** restarted (run `5bd3118f`) with the gateway's `[p10] network_features` on (`IRCU3_P10_NETWORK_FEATURES=1`); the env file says
  `GNUWORLD_NEW_IRCU_FEATURES=1`. The csdiff scripts have a switch for it (`~/.config/ircu3/irc-up-cs/nif` or `CSDIFF_NIF`, its README.txt); the off setup
  is `CSDIFF_NIF=0 ./start.sh` and the old scripts are `start.sh.pre-nif`, `gnuworld-up.sh.pre-nif`.
- **X2**: the same phase 7 binary and module config (TOTP, MAXLOGINS off). The restarted mesh needs the phase 5 grant (`channel.burst.ts`,
  `channel.register`) and `[features] opmode = true`, which the earlier runs had posted by hand and `start.sh` does not give: **the first attempt of this
  run lacked them** (X2 joined no channel: `STATUS *` said `I am in 0 channels`), so its stage 4 differed for that reason alone; it was discarded and
  everything reran after `tools/cservice-diff/netcfg-extra.sh` posted the grant. Every stage ran after a reseed and an X2 restart and warm-up
  (`nifrun.sh`, a copy of `p7run.sh` writing `res/nif/`).

### Result

| Stage | Compared | Same | Expected | Unexpected | First run (stock image) |
|---|---|---|---|---|---|
| 1-2 regression (195 cases) | 195 | 180 | 15 | 0 | 180 / 15 / 0 |
| 3 login | 389 | 326 | 62 | 1 (a flake, below) | 325 / 64 / 0 |
| 4 read | 442 | 295 | 147 | 0 (`read2`; the first full run had 12, below) | 296 / 144 / 2 |
| 5 presence | 457 | 403 | 54 | 0 | 403 / 54 / 0 |
| 6 acl | 529 | 465 | 64 | 0 | 464 / 65 / 0 |
| 7 SET (33 scenarios) | 758 | 670 | 88 | 0 (rules updated and `setstage.py --reeval` of the saved run; the live run had the `V5` reply unexpected) | 658 / 100 / 0 |

Stage 3 and 6 after the harness fix below (the scenarios that differed rerun alone): stage 3 328 same / 61 expected / 0 unexpected, stage 6 466 / 63 / 0.
Stages 1, 2 and 5 are the first run's counts exactly (stage 5 plays one service at a time, so X's `AC`s do not meet X2's).

**Tag changes against the first run.**

- `H1` is gone (13 replies and 2 `users` rows). `SET AUTOHIDE` is the same on both sides in all 5 replies; `SET CERTONLY` is the same in 10 of 11.
- `V5` (new, 1 reply): `user-certonly` step 3, `SET CERTONLY ON` by a user with no fingerprint. X: `Your CERTONLY setting is now ON.` (bug CS-65, `hasFP`
  is always true); X2: `You currently don't have any fingerprints added to your account. For more information, use '/msg X help cert'` (225). The user's row
  is the same afterwards (step 4 turns it off again). The rule `V5` checks both texts and that the user has no fingerprint in the seed.
- `V6` (new, 2 mesh comparisons): `user-certonly`: X never calls `sendAccountFlags` after SET CERTONLY (bug CS-68), so the mesh account of the user keeps the old
  `X_CERTONLY` bit (16): after ON it still has 0, after OFF it still has 16; X2 pushes at once. Probed apart from the stage: a user with a fingerprint
  logs in to X, `SET CERTONLY ON` and `OFF`, the mesh reads flags 0 for 60 s. The first full run showed the difference at the OFF steps (X 16, X2 0) and
  the rerun at the ON steps (X 0, X2 16): X's poll (`update_interval`, 180 s) pushes the flags it has stored, so when it happens between two steps X catches up for
  a while. The rule tags a mesh difference of the `X_CERTONLY` bit alone in that scenario `V6`.
- `J10` is gone from stage 3 (2) and stage 6 (2 in the first run, 1 here): with `network_features` on, X's `AC` for `SUSPENDME`, `SUSPEND` and `UNSUSPEND`
  (`sendAccountFlags`, `#ifdef NEW_IRCU_FEATURES`) reaches the mesh and the flags equal X2's. The README's claim that X sends no flags over the J10 link
  holds for the stock setup only. Nothing in stage 7 is tagged `J10` now (the earlier two were H1 side effects).
- Stage 3 `R7` (the final check that no user has `F_LOGGEDIN` in `users.flags`: X 1 user, X2 0 in the first run) is 0 and 0 here: the count depends on whether a
  session is still bound at the check, not on the setup.

**New differences, classified.**

1. *Mesh account flags read before X's `AC` arrived* (harness artefact). The first full runs of stages 3 and 6 showed `J10` mesh differences for `SUSPENDME`
   (`suspendme-two-sessions` steps 3, 4) and `strict-global` step 8 (X 4, X2 0: the opposite direction of the first run's). Probing `SUSPENDME` by hand: X's
   flag push shows in the mesh about a second after its reply (the harness read it 0.4 s after). `diff.py` now reads the mesh until two reads a second apart
   agree (at most 8 s); the scenarios rerun with it (`suspendme`, the three `*-global` ones) are all `same`.
2. *`failed-logins-reset-then-alert-again` (R26), one unexpected in the first full stage 3 run*: X sent one failed-login alert to the relay channel, not the two it
   sends every other time (X2 two). The scenario alone, and the two failed-logins scenarios again, passed. No NEW_IRCU_FEATURES link (the first nif attempt
   and the first run passed it). Unexplained, not reproduced: one flake of X's alert.
3. *Stage 4 `STATUS #rd-main` (12 unexpected in the first full run)*: X said `has 2 users (1 operators)` and the channel limit was `+Rl 7`, X2 said 3 users (2 operators);
   nine `STATUS #rd-main` (`S11`) and three `FORCE` comparisons (`force` steps 10, 15, 42), all the same line pair. A rerun of `status` alone (53 compared, 0 unexpected) and a second full read run
   `read2` (442 / 295 / 147 / 0) did not show it. Not reproduced, so unclassified: the two services disagreed on how many members the channel had (the channel limit was `+Rl 7`, one
   below the other runs'), and the evidence does not say which was right; it is one run of two without it, and the first attempt (X2 in no channel) and the stock-image run did not show it.
4. *`STATUS *`* after the first run's X2 grant gap: `I am in 0 channels` (X2), the effect of the missing scopes (above), not a difference.

No RustWorld parity bug. No new GNUWorld bug: CS-65 and CS-68 are now seen live (`docs/gnuworld-bugs.md` Found column updated; the counts stay 113). Pre-existing tags all hold: stage 1-2 and 5 have the first run's tag counts exactly; stage 3 has its first-run tags (`R26` 2 after the rerun; `J10` and `R7` gone, above); stage 4's
`read2` has the tags of the first run's phase 6 comparison (`S2` 39, `D19` 56, `S11` 37, `S10c` 20, `S4` 10, `S9` 8, `B2` 8, `R28` 7, `S7` 5, `S12` 4) against `S2` 38 and `D19` 55 in the first
run, whose two unexpected comparisons were timing and became expected; stage 6 has `B2` 28, `U4c` 14, `U4e` 6, `U4b` 5, `U4d` 4, `R7` 3, `U7` 2, `S6` 2, `U4a` 1, `U4i` 1 as before (`J10` 2 to 1 to 0);
stage 7's are listed above (`V2` 28, `B2` 31, `R7` 14, `V9` 4, `P11` 4, `V10` 2, `V13g` 2, `D6` 2, `S6` 2, `V13e` 1, `V14` 1, `R28` 1, plus `V5` 1, `V6` 2).

### Harness changes of this run

- `setstage.py`: the `H1` rules removed; `rule_v5`, `mesh_tag` (V6, else `J10`); the live and the `--reeval` verdicts use them.
- `diff.py`: the mesh read settles (above). `presence.py`: GNUWorld's image follows the env file (`nif1` when `GNUWORLD_NEW_IRCU_FEATURES=1`; the compose default is the
  stock image, which the presence stage's recreate would have started).
- `tools/cservice-diff/netcfg-extra.sh` (the grant and opmode post), README "The NEW_IRCU_FEATURES setup".
- Raw outputs: the session's `scratchpad/res/nif/` (`reg`, `login`, `read`, `read2`, `presence`, `acl`, `set` and the reruns `login-sm`, `login-fl2`, `acl-gl`, `set-cert`, `set-cert2`, `read-st`, `acl-sg`)
  and `res/nif-noburstts/` (the discarded first attempt).
