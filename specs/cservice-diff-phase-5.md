# mod.cservice differential run, phase 5

The fifth stage of the differential harness (`tools/cservice-diff/`), run on 2026-12-23 and 2026-12-24 against the irc-up run
`irc-up-cs` (port base 34000, mesh image `ircu3:5f40bb69-test`, run network `ircu3-1f1030c1`): GNUWorld's X (master, image
`ircu3-gw/gnuworld:master-dc3d0d43-render2`, nick `X`, server `services.testnet`, database copy A) and RustWorld's X2 (branch
`feat/cservice-diff-5` = `feat/cservice-phase-5` at 299253e merged, **`crates/` unchanged by this branch**, linked as `cs.testnet`,
server id 1001, one `cservice` module, database copy B). Every stage but the first presence runs was made on the final code
(299253e: the audit fixes and the user's T12 decisions); the first runs on 3ef345b are mentioned only where they taught something.
Both copies were loaded by `reseed.sh` with `tools/cservice-diff/seed.sql` before every stage and X2 was restarted and warmed up (one
message from each of the five client ports) after each reseed.

Two changes to the run, both signed network config versions posted to hub1 (the run's scripts and files were not touched; a restart of
irc-up with `start.sh` would drop them again):

- X2's grant gained `channel.burst.ts` and `channel.register` (the `rustworld grant` block of `docs/mod/cservice.md`; the run's
  `IRCU3_SERVICE_SCOPES` has neither);
- the network's `[features] opmode = true`, which the `xdeopped` scenario needs: a channel service (`+k`) cannot be deopped by a
  client, and an operator's `OPMODE` is the one way left. The two signed configs and the toml they came from are in
  `~/.cache/cs5diff-ncfg/` (`next.json`, `opm.json`, `cur.toml`, `opm.toml`; `ak.key` is a copy of the run's admin key).

X2's module config: `relay_channel = "#csdiff-relay"`, `priv_relay_channel = "#csdiff-priv"`, `login_delay = "5s"`, everything else
default; the presence stage's idle half adds `cache_interval = "20s"` and `part_idle_chan = "45s"` and restores the file. GNUWorld's
`cservice.conf` is the run's; the presence stage starts it on copies (`gw-cfg-setup.sh`: `update_interval = 5` for every half, and
`cache_interval = 20`, `part_idle_chan = 45` for the idle half) and, when it ends, once more on the run's own file.

## Result

| Stage | Compared | Same | Expected | Unexpected |
|---|---|---|---|---|
| 1-2 regression (`diff.py`, 195 cases: phases 1-2 and the phase 4 commands without a login) | 195 | 180 | 15 | 0 |
| sync stage (`--sync-only`, `cache-probe.patch` rebased, built, reverted) | 46 checks | 46 pass (44 in the full run, the other 2 in a rerun of the `rows` part, see "Harness") | | 0 fail |
| 3 login stage (`--login-only`, 60 scenarios) | 387 | 334 | 53 | 0 |
| 4 read stage (`--read-only`, 9 scenarios) | 442 | 300 | 142 | 0 |
| **5 presence stage (`--presence-only`, 20 scenarios in 3 pairs of halves)** | **456** | **400** | **43** | **13** |

**J5 and S18 are gone**: the 12 STATUS comparisons of `#rd-main` that carried J5 in phase 4 are same, `STATUS *`'s `I am in <n>
channels` is no longer masked and is same, and the J5 rule is removed from `readstage.py`.

The 13 unexpected comparisons of the presence stage are three findings, each explained to the line (below): **F1** (the auto-topic at
the burst, 6 comparisons), **F2** (the channel messages that keep a channel used, 4) and **F3** (the reop of a deopped X, 3). None
is a harness difference; none has a deviation row. The other stages have no unexpected difference.

## Regression: phases 1 to 4

- **Stage 1-2** (after a reseed, a restart and the warm-up): 195 comparisons, 180 same, 15 expected (P11 2, D19 7, P5 1, P4 2, B2 3), 0
  unexpected; the last reply of every case within 0.01 s on both sides: phase 4's totals exactly.
- **Sync stage** (a `cache-probe.patch` build of X2, applied, built, copied away and reverted: `crates/` is clean): 46 of 46. The patch
  no longer applied (phase 5 moved `on_changes`): rebased, `git apply --check` and `git apply -R` clean. The full run had 2 failing
  checks, both the harness's (below); the rerun of the `rows` part (22 checks) passes.
- **Login stage**: 387 comparisons, 334 same, 53 expected, 0 unexpected. The tags are phase 4's (B2 16, P11 1, R31 6, D11 14, J10 2, R5 4,
  R7 1) plus **R22 (6) and R37 (3)**, which are the user's decisions of 2026-12-24 (`specs/cservice-deviations.md`: a login whose only
  IP restriction rows have expired is refused by X2 and let in by X; a wrong password is "(Invalid Password)" where X says "(Suspended)"
  or "(IPR)", with no IPR relay line); the harness had those two scenarios as "same" in phase 4 and tags them now, B2 has two fewer
  because two relay lines are now R22 and R37.
- **Read stage**: 442 comparisons, 300 same, 142 expected, 0 unexpected. By tag: D19 56, S11 49, S2 37, S4 10, S9 8, B2 8, S7 5. Against
  phase 4 (298 same, 144 expected): the 12 J5 comparisons are same, S7 shrank to what it says (the channel count is no longer masked),
  S2 varies by one with which fillers GNUWorld had in its cache (S2 says so).

## The presence stage

`diff.py --presence-only` (README, "Stage 5"; `presence.py`, `presence_scenarios.py`).

### Method: one service at a time

From phase 5 both services join the same AUTOJOIN channels and enforce there, so with both on the network a mode change would be
answered twice. The stage does not run in lockstep (as stages 3 and 4 do for the users), and it does not use separate channels per half
either: **while one half runs, the other service is stopped.** A half is:

1. stop the other service (`docker stop` of GNUWorld's container, SIGTERM to X2's daemon, which quits its pseudo-user);
2. start this one fresh: GNUWorld through `docker compose -p ircu3-csdiff -f compose.yml -f override.yml up -d --no-deps
   --force-recreate gnuworld` (the override mounts the stage's `cservice.conf` copy; the run's file is untouched), X2 as a
   `rustworld run` child on copy B;
3. wait for its burst (`Channel join complete`; then a plain client's `LIST #pr-deopx` shows the channel with a member, since the
   services are `+i` and a plain client outside does not see them in NAMES), send X2 one message per client port, wait `login_delay`;
4. play every scenario with plain clients (one client per label, a fresh set per scenario, each on its own port; the admins of level
   1 that send commands are exempt from the flood checks), then quit them;
5. read the rows (`adminlog`, `channellog`, the AUTOJOIN flag of the scenario's channels) from the half's own copy, and the
   relay-channel lines from an observer that joins `#coder-com` (X) and `#csdiff-relay`/`#csdiff-priv` (X2) after the `burst`
   scenario.

Both copies come from one seed and the same rows are touched in both, so the halves compare. The pairs of halves: the main one (19
scenarios, GNUWorld `update_interval = 5` so that a flag changed in the database reaches it in seconds, X2 needs nothing as it
follows NOTIFY) and the idle one (`idle-part`, `cache_interval` and `part_idle_chan` lowered on both). After the last half the stage
starts both services again as the run had them.

### What is compared, and how it is normalised

For every step: the channel events every client of the scenario received afterwards (JOIN, PART, KICK, MODE, TOPIC, INVITE, NOTICE and
PRIVMSG, and the numerics of NAMES 353 (members sorted), MODE 324 and 329, TOPIC 331-333, LIST 322 and the channel errors), with nicks
replaced by the label, the service's nick and server by X's, a client's server by `<server>`, the TS of a channel named
(`<channel_ts>` the seed's, `<registered_ts>`, `<recent>`), times in 333 masked and the idents masked; per scenario the relay-channel
lines and the rows of `adminlog`, `channellog` and `channels` its users and channels wrote. The scenarios (users `pr_*`, channels
`#pr-*`, `seedgen.py` `PR_*`):

| Scenario | What it does |
|---|---|
| `burst` | right after the start, a plain client outside: `LIST`, then MODE, NAMES and TOPIC of every registered channel (55 names) |
| `join-plain` | a client joins 5 AUTOJOIN channels and 11 registered ones X is not in (`#cs-a`, `#rd-purged`, ...) and reads their modes, TS and members |
| `automodes-join` | eight logged-in users of every access and flag (auto-op, auto-voice, both, a suspended level, no level, 99, 25) and one not logged in join a plain, a NOOP, a STRICTOP and a suspended channel |
| `automodes-login` | the same users are in the channels first and log in then; a user with AUTOINVITE logs in outside |
| `enforce-strictop` | an op sets +o on a user not logged in, on one below 100 and on both at once; the setter is deopped and told; OP refusals; +v is not checked |
| `enforce-noop` | NOOP turned on in the database while X runs; +o of one and of two |
| `enforce-globalsuspend` | a user suspended in the database while logged in and opped is deopped, the setter told |
| `xdeopped` | an operator's `OPMODE -o` of X in a plain channel, in one with SUSPEND turned on while X runs and in one with STRICTOP: X ops itself, the enforcement follows; the relay line |
| `autotopic` | the topic on a join and at the burst; after a change of the description, of the url, of a comment, and AUTOTOPIC turned on |
| `cmd-op-deop`, `cmd-op-refused`, `cmd-voice-devoice`, `cmd-invite`, `cmd-topic`, `cmd-mode`, `cmd-kick`, `cmd-clearmode`, `cmd-join-part`, `cmd-unauthenticated` | the eleven commands: every refusal in GNUWorld's order, targets named twice, comma forms, services as targets, the OPLOG channel, the 10 and 11 channel INVITEs, topics of 145, 146 bytes and non-ASCII, 34 MODE strings, KICK by nick, mask and both, CLEARMODE of five modes, JOIN and PART (also forced, as `rd_a800` after FORCE) and the commands of a client not logged in |
| `idle-part` | `part_idle_chan` 45 s, `cache_interval` 20 s: an unused channel, one kept used by a command (ISREG), a SPECIAL one, one kept by channel messages and one joined once and left alone |

The replies of each command are in the `events` of its step (they are notices from the service); the network effects are the same
lines; the OPLOG notices to the operators are the `NOTICE @#pr-oplog` lines; the channellog and adminlog rows are the `db:` rows.

### Results by scenario (comparisons: events per step and snapshot, relay, rows)

| Scenario | Same | Expected | Unexpected |
|---|---|---|---|
| burst | 5 | | 3 (F1) |
| join-plain | 15 | 1 (B2, P9, T13) | 2 (F1) |
| automodes-join | 11 | 9 (T12) | |
| automodes-login | 16 | 6 (T12 5, B2) | |
| enforce-strictop | 22 | 2 (T11, B2) | |
| enforce-noop | 13 | 2 (T11, B2) | |
| enforce-globalsuspend | 13 | 1 (B2) | |
| xdeopped | 2 | 2 (B2, ORD) | 3 (F3) |
| autotopic | 1 | 3 (B2) | 1 (F1) |
| cmd-op-deop | 47 | 1 (B2) | |
| cmd-op-refused | 14 | 1 (B2) | |
| cmd-voice-devoice | 46 | 1 (B2) | |
| cmd-invite | 18 | 2 (T12, ORD, B2) | |
| cmd-topic | 12 | 8 (B2 6, T12 2) | |
| cmd-mode | 52 | 1 (B2) | |
| cmd-kick | 41 | 1 (B2) | |
| cmd-clearmode | 23 | 1 (B2) | |
| cmd-join-part | 32 | 1 (B2) | |
| cmd-unauthenticated | 17 | | |
| idle-part | | | 4 (F2) |
| **Total** | **400** | **43** | **13** |

By kind: events 371 same, 28 expected, 11 unexpected; relay lines 14 expected (B2: GNUWorld's trailing byte, as in stages 3 and 4);
`db:adminlog` 10 same, 1 expected (T12: the long TOPIC); `db:channellog` 1 same, 1 unexpected (F2); `db:channels` 18 same, 1 unexpected
(F2). The main halves (19 scenarios) and the idle one were run once in full (465 comparisons); `automodes-join` and `autotopic` were
then run again alone after a harness change (below), and the table has those two scenarios from the rerun. The first full run on 3ef345b
had the same shape (T12 not yet in the code: the join of an AUTOOP+AUTOVOICE user voiced by X and opped by X2, and so on).

### Expected differences (the tags)

| Tag | Where | Comparisons | What differs |
|---|---|---|---|
| T12 | automodes-join 9, automodes-login 5, cmd-invite 1, cmd-topic 2 | 17 | the user's decisions of 2026-12-23. (a) A user with AUTOOP and AUTOVOICE (`pr_ao`) joining a plain or STRICTOP channel is voiced by X and opped by X2, and so is its `+<nick>` against `@<nick>` in every NAMES that follows; at login X2 also voices AUTOVOICE users in the NOOP channel (X does not); (b) at login X ops `pr_str` (access 99) in the STRICTOP channel and the enforcement deops it at once, X2 never ops it; (c) INVITE with 10 channels in the space form: X2 invites the tenth, X stops at 9; (e) a topic whose `(<user>) ` prefix and body pass 145 bytes (body 145) is set by X and refused by X2 (`ERROR: Topic cannot exceed 145 chars`), and X's adminlog row for it is missing on X2. Each rule (`presence_scenarios.py`) rewrites only the line it names and the step must then be equal |
| T11 | enforce-strictop 2, enforce-noop 2 | 4 | two targets in one `MODE +oo`: X sends one change (`-ooo <lo> <anon> <own>`) and tells the setter once; X2 handles each member alone (`-oo <anon> <own>` and `-o <lo>`) and tells the setter once per change. The row says "the order of the deop lines"; the repeated setter notice is its consequence, not worded there, see "Observations" |
| T13 | join-plain 1 | 1 | the TS (329) of the registered channels X is not in (`#pr-na`, `#pr-nb`, `#pr-nc`, `#cs-a`, `#cs-b`): X's is the seed's `channel_ts` (`Mode +R` with the TS), X2's the channel's own, as the row says. An AUTOJOIN channel's TS is the same on both |
| P9 | join-plain 1 | 1 | FLOATLIM channels (`#pr-fl`, `#rd-main`): X's `324` is `+tnRl 4` (its `updateLimits` sets `l` after the burst), X2's has no `l`. Not a deviation row: `doJoinLimit` and `updateLimits` are phase 9 (ledger Notes, "Not ported because nothing uses it yet") |
| B2 | relay 14, topic lines 12 | 26 | GNUWorld's trailing byte on a relay line (as before) **and on the topics X sets** (`TOPIC`, 332 and the LIST text of an AUTOTOPIC channel end in a space, as the client shows it; the same trailing byte as B2's, cause not looked into). X2's has none. B2's row names the relay lines only |
| ORD | cmd-invite 1, xdeopped 1 | 2 | harness: a service's reply notices and its acts (INVITE, MODE) reach a client over different paths, so the same lines may arrive in another order; compared as multisets |

### Findings (unexpected, explained, no deviation row)

**F1. The auto-topic at the burst.** *Repro*: reseed, start GNUWorld alone, from a plain client `TOPIC #pr-topic` (or `LIST`): `331 No
topic is set` on X, the description (`Presence autotopic ( http://pr.example.test/t )`) on X2; X sets it when the first client joins.
*Cause*: GNUWorld's `BurstChannels` (cs.cc 414-481) looks the channel up before X's own join (`tmpChan = Network->findChannel`), which is
null for a channel nobody holds, then calls `doTheRightThing(tmpChan)` after `JoinChannel`: its first line returns on null, so at the burst
GNUWorld does no auto-topic (and no NOOP, STRICTOP or SUSPEND deop, which an empty channel does not show). X2 runs `doTheRightThing` when
the join comes back (T19). 6 comparisons: the burst's LIST and snapshots, the first join of an AUTOTOPIC channel (X shows a `TOPIC` line,
X2 the topic in the join's numerics) and `autotopic`'s first step. After the first client join both services have the same topic. *Judgement*:
a difference of the code from GNUWorld that follows from T8/T19's "X2 runs `doTheRightThing` from its join" and reads as GNUWorld's bug;
needs a row (or a skip of the auto-topic at the burst to match). Not a harness issue: the TOPIC line is the only difference.

**F2. A channel message does not keep the channel used under GNUWorld.** *Repro*: idle half (`part_idle_chan` 45 s): a client in
`#pr-idle-d` sends a channel message every 10 s and nothing else: GNUWorld parts the channel (PART "So long! ...", AUTOJOIN cleared, channellog
event 11), X2 keeps it. *Cause*: X is `+d` (deaf, umodes `+idk`), so ircu never sends GNUWorld the channel's messages and its handler (cs.cc 914)
never runs; X2's pseudo-user (`+dik` too) is given the messages of its channels by the core regardless of `+d`, and `mark_used` counts them. The
ledger's Notes call this parity ("X receives the messages of the channels it is in, as GNUWorld's registered channel events"): with the
standard `+d` it is not so. 4 comparisons (the PARTs, the snapshot, the channellog row and the AUTOJOIN flag). A command, a join and a mode
change keep a channel used on both (`#pr-idle-b`, `-c`, `-e` agree). *Judgement*: a code (or documentation) difference, small: a quiet
channel with chatter is kept by X2 and not by GNUWorld.

**F3. X deopped: when and from whom X ops itself again.** *Repro*: `OPER admin admin-secret`, `OPMODE #pr-deopx -o X` (the mesh's `opmode`
feature on): GNUWorld's `OnChannelModeO` calls `xClient::Op(chan, me)`, which evidently does nothing (X has no op to op itself with); X
is opped again by the reop pass (`connection_check_frequency` 10 s, `doTheRightThing`) with the **server** as the source (`*.testnet MODE
#pr-deopx +o X`), and in a SUSPEND channel its deop of the operators (`-oo`) follows then. X2 ops itself at once with **X** as the source (`X MODE
#pr-deopx +o X`) and deops at once. The relay line `I've been deopped on #pr-deopx!` is the same on both (B2 aside). 3 comparisons (one per
channel); the stage waits 12 s per step so both finish, and the rule F3 reads the two sources as one. *Judgement*: the code opps X2 sooner and from
another source than GNUWorld; T10 says "as GNUWorld". A row or a change (the first act from the server, or only the reop pass).

### Observations that are not findings

- **T11 reaches the setter's notice.** For one `MODE +oo` of two bad targets GNUWorld tells the setter once (`The STRICTOP flag is set on
  #pr-strict`), X2 once per member change, i.e. twice (the stage collapses the repeat under T11). The row's text covers the order of the deop lines
  only; suggest it names the notice.
- **A same-text `TOPIC` of GNUWorld's poll** (T4: GNUWorld sets the topic for any changed row): a change of `comment` alone (step 10 of
  `autotopic`) produced no `TOPIC` line on either side (why was not looked into: the mesh may not broadcast a topic that did not change), so T4's difference was not seen by a client.
- **T16, the stored key**: `#pr-key` (`+ntk sekret`) is `+tnRk *` on both; a non-member sees the key as `*`, so GNUWorld's `sekretR` is not visible.
- **The enforcement shows no difference for NOOP, STRICTOP, SUSPEND, the suspended user, the commands' replies and OPLOG lines** beyond the tags above:
  `cmd-op-deop` (47 same), `cmd-voice-devoice` (46), `cmd-mode` (52: every refusal, `+k` on a keyed channel, `+l`, `+b`, `u` and `M` dropped, no sign, `+o`), `cmd-kick`
  (41: masks, twice named, X as a target, ranks), `cmd-clearmode` (23: the replies, the resulting modes and the line shapes are the same on both, where T22 allows a different shape), `cmd-join-part` (32: also the forced forms and the channellog rows), `cmd-unauthenticated` (17).

## Harness

The harness's own differences, all fixed in the stage and none the port's:

- **J5**: removed from `readstage.py` (its rule and the `I am in <n> channels` mask of S7), as the task asked.
- **Sync stage**: the probe patch is rebased on phase 5's `on_changes`; two expectations of `diff.py` were stale (`ChannelChanged { id }` now carries the
  `*_before` fields, `ChannelPurged` carries `in_chan`): the first full run failed 3 checks on them, the stage was fixed and the `rows` part rerun (22 of 22).
- **NAMES hides the services** (`+i`): the readiness test uses `LIST`.
- **channellog has no `user_id`**: the first run's query failed. Idents of the clients differ by half (masked); `NOTICE *` server notices to an operator
  carry the port's server (dropped).
- **A step's lines may land in the next one** when a service answers more than a second later (GNUWorld's poll, its reop pass, X2's first answers after a
  start): `automodes-join`'s login step and `autotopic`'s waits showed it in a full run; the login step's quiet time is longer now and `autotopic`
  and `xdeopped` compare per segment (the steps between two snapshots). The two scenarios were rerun alone; the table has their rerun.
- **The idle half's timers** run on each service's own clock, so a PART may fall in another step: the scenario compares the PARTs of the whole run.
- The idle half parts every unused channel in **both** copies and clears their AUTOJOIN: reseed before the next run (README).

## Not covered

- T4's difference beyond the topic (above); T14 (a channel registered during the run); T8 and T18 (a hot upgrade, a second link); T30 (a web purge's `-R` and PART)
  and T31 (the resync sweep): the sync stage checks their cache effect, not the network's; T36 (the idle part against a web change); T32's cap of 500 kicks.
- T16's key (invisible to a plain client), T20 (a setter notice to X itself), T21 (`u` and `M` in MODE appear as dropped on both), T22 (the line shape of
  CLEARMODE: same here), T23 (a no-op mode), T24 (a member named twice: `cmd-kick` and `cmd-op-deop` have them, same) and T25 (NOTAKE: phase 9) are only as
  seen in the `cmd-*` scenarios; the NOTAKE channel flag, a ban (T3, phase 8), JOINLIM and MASSDEOPPRO (phase 9) and the welcome (T15) are not in the seed.
- The input and output flood of the non-admin clients after a login (the stage uses admins of level 1, which are exempt); the language of a reply (all English).
- Which of two simultaneous services wins: the stage never has both on the network by design. A real deployment replaces one by the other.
- A client's `JOIN` with a key or an invitation, and X's `+i`/`+k` channels' behaviour for joins.

## Reproducing

```
# setup once: X2's grant with channel.burst.ts and channel.register, the mesh's opmode feature (README "Stage 5"), gw-cfg-setup.sh
~/.config/ircu3/irc-up-cs/reseed.sh <repo>/tools/cservice-diff/seed.sql            # then X2 (the same build, unpatched) restarted and warmed up
python3 -I tools/cservice-diff/diff.py --json reg.json                              # stages 1-2, about 12 minutes
# reseed, X2 = a cache-probe.patch build (git apply, build, copy away, git apply -R), its log in x2.log
python3 -I tools/cservice-diff/diff.py --sync-only --rw-log x2.log --json sync.json # about 10 minutes
# reseed, the unpatched X2
python3 -I tools/cservice-diff/diff.py --login-only --json login.json               # about 35 minutes
python3 -I tools/cservice-diff/diff.py --read-only --json read.json                 # about 50 minutes (a reseed and a restart before)
# reseed (X2 is started and stopped by the stage)
python3 -I tools/cservice-diff/diff.py --presence-only --rw-dir <X2's config directory> --json presence.json   # about 45 minutes
python3 -I tools/cservice-diff/diff.py --presence-only --rw-dir <dir> --only cmd-kick                           # scenarios by name
```
