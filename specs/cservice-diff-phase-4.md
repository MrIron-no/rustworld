# mod.cservice differential run, phase 4

The fourth stage of the differential harness (`tools/cservice-diff/`), run on 2026-12-23 against the irc-up run
`irc-up-cs` (port base 34000, mesh image `ircu3:5f40bb69-test`, run network `ircu3-1f1030c1`): GNUWorld's X (master,
image `ircu3-gw/gnuworld:master-dc3d0d43-render2`, nick `X`, server `services.testnet`, database copy A) and
RustWorld's X2 (branch `feat/cservice-diff-4`, from `feat/cservice-phase-4` at ee7491a, **`crates/` unchanged by this
branch**, linked as `cs.testnet`, server id 1001, one `cservice` module, database copy B). Both copies were loaded by
`reseed.sh` with `tools/cservice-diff/seed.sql` before every run and X2 was restarted and warmed up (one message from
each of the five client ports) after each reseed.

X2's module config is phase 3's: `relay_channel = "#csdiff-relay"`, `priv_relay_channel = "#csdiff-priv"`,
`login_delay = "5s"` (GNUWorld's `cservice.conf` has 5; X2's default of 360 s counts from its load, R2); `coder_channel`
is the default, `#coder-com`, as GNUWorld's. GNUWorld's other settings that matter: `relay_channel = priv_relay_channel =
coder_channel = #coder-com`, `flood_duration` 30 (LOGIN costs 30 points; admins are exempt), `update_interval = 180`.
GNUWorld has `AUTOJOIN` channels joined at start (below, J5). The unmodified build's binary was used for every stage but
the sync stage (the `cache-probe.patch` build, applied and reverted, not committed).

## Result

| Stage | Compared | Same | Expected | Unexpected |
|---|---|---|---|---|
| 1-2 regression (`diff.py`, 195 cases: phases 1-2 and the phase 4 commands without a login) | 195 | 180 | 15 | 0 |
| sync stage (`--sync-only`, `cache-probe.patch` build) | 46 checks | 46 pass | | 0 fail |
| 3 login stage (`--login-only`, 60 scenarios) | 387 | 341 | 46 | 0 |
| 3 X2-only extras (`--login-only --extras`: login delay, TOTP on) | 11 | 11 | | 0 |
| **4 read stage (`--read-only`, 9 scenarios)** | **442** | **298** | **144** | **0** |

**No unexpected difference in the final runs.** The first runs of the read stage had some; every one was the harness's
(below, "How the harness got here"), none the port's. Three observations are worth the user's attention although they are
expected (J5, S4's adminlog row, the cut at 15 inside a tie; "Unexpected findings").

## Regression: phases 1 to 3

- **Stage 1 and 2** (`diff.py`, no options, after a reseed, a restart and the warm-up): 195 comparisons, 180 same, 15 expected
  (P11 2, D19 7, P5 1, P4 2, B2 3), 0 unexpected; the last reply of every case within 0.01 s on both sides. The phase 3 run had
  184 cases: the group `later-phase` (MOTD, ACCESS, VERIFY, INFO, STATUS answered by X and not by X2: P5, five cases) is now
  MOTD alone (D19 + P5), and the new group `phase4-plain` (15 cases) sends the phase 4 commands without a login: `ACCESS #cs-a`,
  `ACCESS #cs-a *`, `VERIFY alice`, `VERIFY`, `INFO #cs-a`, `INFO alice`, `CHANINFO #cs-a`, `CHANINFO`, `STATUS #cs-a`, `STATUS`,
  `ISREG #cs-a`, `ISREG #nosuchchannel`, `ISREG`, `FORCE #cs-a`, `UNFORCE #cs-a`: all 15 same (P5 no longer applies to them).
- **Sync stage** on a `cache-probe.patch` build (`git apply`, built, copied away, `git apply -R`): 46 of 46 checks pass (the
  patch still applies to this branch).
- **Login stage**: 387 comparisons, 341 same, 46 expected (B2 18, R31 6, D11 14, R5 4, J10 2, P11 1, R7 1), 0 unexpected: the
  same totals and tags as phase 3. The seed's new rows do not change it (the `lg_` users now also hold levels on `#rd-many`
  and `#rd-15`).
- **Extras** (X2 alone): `delay` (`login_delay = "45s"`) 2 and `totp-on` (`enable_totp = true`) 9, all same.

## The read stage

`diff.py --read-only` (README, "Stage 4"; `readstage.py`). Nine scenarios; each runs on X, then on X2, with its own plain
clients (the halves are not interleaved, as stage 3), the same lines going to `X` and `X2`; LOGIN goes to `nick@server`.
The users are the `rd_*` and `lg_*` users of `seedgen.py` (below), the same rows in both copies. 442 comparisons:

| Compared | Count | Same | Expected |
|---|---|---|---|
| notices to the clients, per step (`replies`) | 425 | 290 | 135 |
| relay-channel lines of a scenario (`relay`) | 8 | 0 | 8 (B2) |
| `adminlog` rows the scenario's users wrote (`db:adminlog`) | 8 | 7 | 1 (S4) |
| `channellog` rows of the scenario's channels (`db:channellog`) | 1 | 1 | 0 |

The replies by command (LOGIN of each client included: 66, all same):

| Command | Comparisons | Same | Expected (tags) |
|---|---|---|---|
| ACCESS | 78 | 42 | 36 (S2 36, S11 31) |
| CHANINFO | 31 | 23 | 8 (S9 7, S11 1) |
| INFO | 74 | 65 | 9 (S11 8, S9 1) |
| STATUS | 47 | 30 | 17 (J5 12, S11 9, S7 5) |
| ISREG | 12 | 12 | |
| VERIFY | 32 | 23 | 9 (S4 9) |
| SHOWCOMMANDS | 58 | 2 | 56 (D19 56) |
| FORCE | 16 | 16 | |
| UNFORCE | 11 | 11 | |
| LOGIN | 66 | 66 | |

(a comparison can carry several tags; the 144 expected are counted once.)

### What the scenarios did

The seed (`seedgen.py`, `READ_*`; generated into `seed.sql`'s login block, which the unit tests' `seeded_database` does not
load) adds: users `rd_a1`, `rd_a500`, `rd_a800`, `rd_a950` (levels on `*`; with `Admin` 1000 the five admin bands), `rd_noadm` and
`rd_alumni` (600 on `*` with NOADMIN / ALUMNI), `rd_inv` (INVIS), `rd_fraud` (FRAUD), `rd_cmt` (four admin comments in `userlog`),
`rd_web` and `rd_gsusp` (globally suspended, with and without a `[Web]: ` reason), `rd_unsusp` (an unsuspension in the log),
`rd_oper` (F_OPER), `rd_nols` (no `users_lastseen` row), `rd_susp` (a suspended level) and `rd_unsusp` (an expired one),
`rd_c100` ... `rd_c1000` (levels on `#coder-com` at 100, 199, 200, 399, 400, 498, 499 and 1000), `rd_sc1-3` (access 1 to 1000 on
`#rd-lv<N>`) and the owners, managers, ops and voices; the channels `#rd-main` (500 down to 1 with AUTOOP, AUTOVOICE and
AUTOINVITE, a suspended level, an expired one, a tie at 100, a welcome, keywords, URL, comment and nearly every channel flag,
FLOODPRO, FLOATLIM, JOINLIM, USERFLAGS, NOTAKE), `#rd-susp` (suspended, channellog event 19), `#rd-special` (SPECIAL),
`#rd-purged` (registered_ts 0, two purge rows in `channellog`, levels kept), `#rd-flags` (the rarer flags), `#rd-noforce`,
`#rd-many` (20 levels: ties in pairs, the 15th and 16th differ) and `#rd-15` (exactly 15), `#rd-lv<N>` (SHOWCOMMANDS per level).
Users on `*` at 1, 500, 800, 950 and 1000; coder users on `#coder-com`.

- **`access-admin`** (`Admin`, 57 commands): every option (`-min`, `-max`, `-op`, `-voice`, `-none` and their pairs, `-modif`,
  `-all`, `-MIN`/`-MAX` case, a repeated `-min`, a missing or non-numeric value, 1001, min above max), a mask (`rd_o*`, `*c*`,
  `r?_op`, `RD_OWN`, `nomatch*`), `=<nick>` of a logged-in client and of nobody, a bare option as the pattern, `#rd-many` (the cut at
  15, with `-min`, `-max`, `-op` and a mask), `#rd-15` (exactly 15), a suspended channel, a SPECIAL one, `#rd-flags`, **the history
  search of the purged `#rd-purged`** (also `-modif` and upper case), an unregistered channel, `*`, `#coder-com`, the usage cases
  (`ACCESS #rd-main`, `ACCESS`), lower-case command and channel, and `#cs-b` (Admin's suspended level). `access-admin1` repeats
  the admin-only cases as `rd_a1` (`-all`, `*`, a purged channel); `access-nonadmin` as `rd_own`, `rd_u0`, `rd_susp`
  (a suspended level) and `rd_noadm` (an admin turned off by NOADMIN): `*` refused, purged and unregistered channels refused,
  `-all` ignored.
- **`isreg`**: registered, SPECIAL, purged, suspended, unregistered, usage, `*`, extra words, as an unauthenticated client and as `Admin`.
- **`verify`** (18 logged-in targets and one IRC operator who is not logged in; three unauthenticated askers and `Admin`): each admin band (`rd_a1` 1, `rd_a500`,
  `rd_a800`, `rd_a950`, `Admin` 1000), NOADMIN and ALUMNI at 600, the coder users at 100, 199, 200, 399, 400, 498, 499 and 1000
  (S4), a plain user, a user with a level, **an IRC operator who is not logged in and one who is** (`rd_oper`), the services `X`
  and `X2` (`+k`: both answer `X is an Official Undernet Service Bot.`), an unknown nick, no argument, the asker itself, extra words.
- **`showcommands-levels`**: `rd_sc1-3` on `#rd-lv<N>` for levels 1, 25, 42, 50, 75, 100, 200, 400, 450, 500, 600, 750, 800, 900 and
  1000, level 0 (`#rd-main`, no argument, unregistered channel, `*`), a suspended level and a suspended channel (the notices),
  an expired suspension, NOADMIN, the admins `rd_a1`, `rd_a500`, `rd_a800`, `rd_a950` and `Admin` on a channel, `*` and `#rd-lv100`,
  an IRC operator with and without a login, and an unauthenticated client.
- **`info`** (CHANINFO and INFO): as self (`rd_own`), as another user (`rd_u0`), as an IRC operator (`rd_oper` and one not logged in), as an
  alumnus, as admins at 1 (`rd_a1`), 500, 800 (`rd_a800`) and 1000: users online (their masks, hidden below 800: `rd_a500.users.undernet.org`)
  and offline, the invisible user (also `=<nick>`), FRAUD, a user with four admin comments (three shown), the `[Web]: ` suspension and
  unsuspension reasons (the admin's name dropped below 800, kept at 800), a global suspension, a user without `users_lastseen`, an admin target (`Last
  Hostmask: Not Available` below 800), `RD_OWN`, `*`, `Admin`, an unknown user; the channels `#rd-main` (all fields, welcome),
  `#rd-special` (stops non-admins), `#rd-susp` (the reason from channellog 19), `#rd-purged` (purge history), `#rd-flags`, `#rd-many`, `#coder-com`, `*`,
  an unregistered channel and upper case.
- **`status`**: a channel as a manager, a voice, an op, a level-1 user, an admin at 1, 800 and 1000, for `#rd-main` (every flag line,
  FLOODPRO, FLOATLIM, JOINLIM, USERFLAGS, the Auth list), `#rd-flags` (the rarer flags), `#rd-susp`, `#rd-special`, `#rd-purged`,
  `#rd-many`, `#coder-com`, `*` (the channel), an unregistered one and `#rd-noforce`; **`STATUS *`** as a non-admin (`The channel * doesn't appear to be registered` on both), as
  admins at 1, 800 and 1000 and as coder users at 499 and 100.
- **`force`**: a non-admin and a NOADMIN user (nothing), `rd_a1` (level 1: FORCE, a second FORCE, no `#`, an unregistered and a purged
  channel, `*`, the NOFORCE channel (refused below 1000), a suspended channel with SHOWCOMMANDS to show the forced level, STATUS'
  force list, UNFORCE, a second UNFORCE, no argument, upper case), `Admin` (the NOFORCE channel is forced, the suspended one),
  `rd_a800`. Compared: the replies, the relay-channel lines (11 lines, B2), **the `channellog` rows of the five channels** (8 rows, same) and **the `adminlog`
  rows** of the scenario's users in both copies (28, same).
- Every scenario also compares the `adminlog` rows its admins wrote: the rule is S6 (every command of an admin that returns true,
  row text `COMMAND args` by `nick!ident@host`): `access-admin` 54 rows, `access-admin1` 6, `isreg` 6, `showcommands-levels` 15, `info` 83,
  `status` 20, `force` 28 and `verify` 3 on X against 4 on X2 (S4 below): 7 of the 8 comparisons same.

### Normalisation (`readstage.py`, `read_normalise`)

- The clock part of `prettyDuration` (`<n> days, hh:mm:ss`) is masked: the two halves run minutes apart; the days are compared.
- Nicks are replaced by the client's label as in stage 3 (the mesh's nick length is 12: the stage's nicks carry a two-digit code).
- Each rule below is applied only where it changes something, and its tag is recorded; a comparison is expected when the
  rules make the two sides equal and unexpected otherwise. S11 is limited to runs of equal level: the order by level is compared.

### Expected differences

| Tag | Where | Comparisons | What differs |
|---|---|---|---|
| D19 | SHOWCOMMANDS | 56 | X's level-0 line has `motd*`; X2's does not (MOTD is not ported) |
| S2 | ACCESS | 36 | X prints ` L` after the access of a user in its cache (`USER: lg_np1 ACCESS: 180 L`); X2 prints it for a bound session: the lists of `lg_*` fillers and logged-in users differ in which users carry it. Dropped |
| S11 | ACCESS 31, INFO 8 (+ CHANINFO of a user 1), STATUS 9 | 49 | entries of equal access come back in the database's order from X and by name from X2: the ACCESS runs of equal level, INFO's `Channels:` list (`rd_own` holds 500 on four channels: X lists `#rd-main, #rd-susp, #rd-special, #rd-flags`, X2 by name), STATUS' Auth list (`rd_vo`, `rd_c100`, `rd_a800` at 100). Each is sorted inside runs of equal level only; the order by level is compared. In two steps (`ACCESS * *`, as `Admin` and as `rd_a1`) the cut at 15 falls inside the run of level-1 entries of `*` (many users hold 1 there): the members of the last run that are shown differ (database order against name order); their number and everything above them are the same |
| S9 | CHANINFO of `#rd-main` (7), INFO of `#rd-main` (1) | 8 | X: `WELCOME for Welcome to #rd-main, read the rules is: `; X2: `WELCOME for #rd-main is: Welcome to #rd-main, read the rules` |
| S7 | `STATUS *` | 5 | X2 has no `[User Record Stats]` or `Memory usage` line; the users in cache (X 81 of 83, X2 83) and its share, `I am in 1 channels out of 4` (X is in `#rd-main`, J5) against 0, the command counts, and the variables in the table's order (X) against by name (X2: `MAX_BANS` before `MAX_BAN_DURATION`). Everything else, including `Total clients`, the umode counts, `Total Auth'd`, the IPR and TOTP counts, the variables' values and the header, is the same |
| S4 | VERIFY of coder users | 9 | X: `... is logged in as rd_c100`; X2: `... is an Official Coder-Com Representative and logged in as rd_c100`. The role is the band's: 100 and 199 Representative, 200 and 399 Contributer, 400 and 498 Developer, 499 and 1000 Senior (checked by the rule); `rd_c1000` has no level on `*` |
| S4 (row) | `adminlog` of the `verify` scenario | 1 | an admin's VERIFY of a coder-role target returns true on X2 (as the commented code), so X2 writes an `adminlog` row (`Admin: VERIFY '<c1000>'`) and X does not (its VERIFY returns false for a user with no admin level). Only `rd_c1000` was asked by an admin (`Admin`), the others by unauthenticated clients, which write no row |
| B2 | the relay line of every admin login | 8 | GNUWorld's relay-channel line ends in a trailing space; X2's does not (as stage 3) |
| J5 | STATUS of `#rd-main` | 12 | X: `I'm currently in this channel.`; X2: `I'm not in this channel.`: `#rd-main` has `AUTOJOIN`, which X obeys when it starts (it also shows in `STATUS *`'s `I am in 1 channels`). Channel presence is phase 5, and no deviations row names it |

### Unexpected findings

None in the final run. Things worth the user's attention, none a failing check:

1. **J5**: the only difference that the phase 5 work will remove. Until then STATUS (and `STATUS *`) tell the truth about X2:
   it is in no channel. The channel the stage joins an observer to (`#rd-main`) is also joined by X because of AUTOJOIN, so the
   counts (`has 2 users (1 operators)`, `Mode is: +Rl 7`) are the same on both sides.
2. **S4 reaches `adminlog`.** The coder-role answers return true, so an admin's VERIFY of a coder target is logged on X2 and not on
   X. It is the deviation row S4's consequence (the row says nothing about it); the audit trail gains a row GNUWorld's would not
   have for the same command. Suggest the S4 or S6 row records it.
3. **A cut at 15 inside a tie shows different people** (S11): the user is told the same count and the same "more than 15" lines,
   but a different set of equal-level users. As S11 says, GNUWorld's order is the database's.
4. The `L` of S2 marks, on X, the users X has in its cache: it marked `lg_` filler users that nobody had logged in during the
   run, so which users carry it is whatever GNUWorld happened to load (S2 says so: X2's marks bound sessions).
5. **Nothing but the harness made the first runs fail** (below).

### How the harness got here

The first full read run (the eight scenarios up to `verify`) stopped at the `verify` scenario: the mesh's nick length is 12
(`NICKLEN=12` in `005`), the stage's nicks were `lg<run><sid><label>x` with labels such as `c1000`, and the server never sent
`001` to a longer nick (`no welcome from port 34000`): the stage's nicks and idents now carry a two-digit code of the label.
The second run (the whole stage, 442 comparisons) had 97 unexpected differences, all the harness's normalisation: S11's sort
took the footer line (`End of access list`) into the last block (sorted into the list); the welcome line was compared with
its trailing space after the lines were stripped; INFO's channel list and STATUS' Auth list tie order (S11) and STATUS' bold `not`
(`I'm \x02not\x02 in this channel.` of X2 against J5's rewrite of X's line) were not covered; the cut at 15 inside a tie was
not; SHOWCOMMANDS' `motd*` (D19) and VERIFY's coder roles (S4) were not tagged; the adminlog row of S4 was not either. Each was
fixed in `readstage.py` (a saved run is re-judged with `readstage.py --reeval`: the rules were developed against the second
run's replies, and the final run (above) was made with the final rules). The generic "the two lists hold the same lines in
another order" rule that was tried first for INFO, CHANINFO and STATUS was dropped: the specific rules above are enough, and
the generic one would hide a wrong order. A first reseed of the extended seed failed (the schema's `t_new_user` trigger
already makes the `users_lastseen` row of every user: the block updates it, and deletes it for `rd_nols`) and left GNUWorld stopped, as
phase 3 found (`docker start ircu3-csdiff-gnuworld`). Nothing in `crates/` was changed.

## Not covered

- S1 (a soft-deleted level: no `levels.deleted` rows in the seed), S3 (FORCE cleared by the cache timer: `cache_interval` not
  waited for), S5 and R10 (no coder channel: `#coder-com` exists), S10(a) (the DB clock offset is 0 here), S10(b) (the containers'
  zone is UTC, so `ctime` lines are the same), S10(d) (a suspended user with no `userlog` row: X prints an uninitialised value),
  S13 (a language that is not in `languages`), S14 (a channel's Apass and Upass), S17 (a `pseudo_oper` shown as an operator).
- The input and output flood of the non-admin clients (each non-admin sends at most seven commands after the 31 s wait).
- `get_linked_users()` output (the function exists in the schema; no user in the seed has linked accounts, so INFO at 800 shows
  no line on either side) and `LAST SEEN` of a user logged in for over a day.
- ACCESS's "Expires in" text compares the days only (the clock part is masked, the same on both sides in the one case: 29 days).
- Commands of phases 5 and later (the P5 group is MOTD alone).

## Reproducing

```
# reseed, start X2 from this branch (unmodified build), send it one message from each client port, wait
~/.config/ircu3/irc-up-cs/reseed.sh <repo>/tools/cservice-diff/seed.sql
# X2's module config: relay_channel "#csdiff-relay", priv_relay_channel "#csdiff-priv", login_delay "5s"
python3 -I tools/cservice-diff/diff.py --json reg.json                         # phases 1-2 and the phase 4 plain commands, about 8 minutes
~/.config/ircu3/irc-up-cs/reseed.sh <repo>/tools/cservice-diff/seed.sql        # then a cache-probe.patch build of X2, its log in x2.log
python3 -I tools/cservice-diff/diff.py --sync-only --rw-log x2.log --json sync.json    # about 8 minutes
~/.config/ircu3/irc-up-cs/reseed.sh <repo>/tools/cservice-diff/seed.sql        # unmodified X2 again, warmed up
python3 -I tools/cservice-diff/diff.py --login-only --json login.json          # about 33 minutes
# X2 alone (README "Stage 3"): reseed, X2 with login_delay "45s" / enable_totp = true, warmed up, then
python3 -I tools/cservice-diff/diff.py --login-only --extras --only delay      # within 10 s of the start
python3 -I tools/cservice-diff/diff.py --login-only --extras --only totp-on
~/.config/ircu3/irc-up-cs/reseed.sh <repo>/tools/cservice-diff/seed.sql        # unmodified X2 again, warmed up
python3 -I tools/cservice-diff/diff.py --read-only --json read.json            # about 48 minutes
python3 -I tools/cservice-diff/diff.py --read-only --only verify               # one scenario: access-admin, access-admin1, access-nonadmin,
                                                                               # isreg, verify, showcommands-levels, info, status, force
python3 -I tools/cservice-diff/readstage.py --reeval read.json                 # the verdicts of a saved run with the current rules
python3 -I tools/cservice-diff/seedgen.py --check tools/cservice-diff/seed.sql # the seed's generated block is the generator's
```

A reseed leaves GNUWorld stopped when the load fails (`docker start ircu3-csdiff-gnuworld`); the stage is not repeatable on a
used database (the scenarios leave `users_lastseen`, `adminlog`, `channellog` rows and sessions behind), so reseed and restart X2
before every run.
