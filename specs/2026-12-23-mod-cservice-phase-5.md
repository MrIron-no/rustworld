---
mode: delegated
complexity: complex
type: feature
playwright: false
frontend-design: false
spec-version: 1
created: 2026-12-23T18:00:00
---

# Plan: mod.cservice phase 5: channel presence and op commands

## Task Description

This is phase 5 of the port planned in `specs/2026-12-23-mod-cservice-port.md`. That spec's decisions and process apply unchanged.

The phase ports X's presence in registered channels:
- `BurstChannels` (cs.cc 414-481)
- `doTheRightThing` (4739-4793) and the deop and devoice helpers (4516-4692)
- `doAutoTopic` (5406-5421)
- the reop pass `performReops` (2489-2502)
- `handleChannelJoin` (4804-5007)
- mode enforcement `OnChannelModeO` (4180-4330) and `OnChannelModeV` (4120-4177)
- idle parting in `cacheExpireLevels` (2440-2480)
- the login-time auto-op, auto-voice and auto-invite that phase 3 left as a hook (cs.cc 8563-8685, ledger L50)
- `isBannedOnChan`/`banMatch` (cs.cc 5023-5049, banMatcher.cc 36-57)

It also ports the commands OP, DEOP, VOICE, DEVOICE, INVITE, TOPIC, MODE, KICK, CLEARMODE, JOIN and PART.

It makes three core changes:
- G1: `MemberStatus` carries its actor and the member's previous status.
- G3: an outbound ops-only notice (WALLCHOPS).
- G2: a server channel mode with a timestamp. It depends on an ircu3 rev.

GNUWorld reference: `/Users/erik/Code/gnuworld/mod.cservice` (`cs.cc` = `cservice.cc`). Phases 1-4 are merged (main 2db7515).

The research for this phase is in the session transcript, and its facts are restated below with citations. Where this spec and GNUWorld disagree without a deviation row, GNUWorld wins and the builder records the gap.

## Objective

When phase 5 is merged, the following holds:
- X joins every AUTOJOIN registered channel at startup with its stored modes and registration TS. It keeps itself opped and enforces NOOP, STRICTOP and SUSPEND. It sets the auto-topic.
- X ops and voices users on join and at login as GNUWorld does.
- X parts idle channels.
- The eleven commands give GNUWorld's replies and network effects.
- The differential stage shows X and X2 in the same channels with the same modes and member status. This resolves S18 and the J5 tag.

## Solution Approach

### Decisions for this phase

All of these go in `specs/cservice-deviations.md` with the status given.

The user decided four of them on 2026-12-23: T1, T2, T3 and T4.

- **T1 Core changes G1, G2, G3**: the user's decision. They are tasks 1-3 below. G2 waits for ircu3, and its fallback is T13.
- **T2 NOVOICE** (D17): the user's decision. `F_NOVOICE` is never read. The port behaves as if the flag is unset in VOICE (VOICECommand.cc 70-77), `doTheRightThing` (cs.cc 4789), `handleChannelJoin` (4990) and login auto-voice (8672). GNUWorld's `OnChannelModeV` clears the flag from memory on the first voice event, so its behaviour is almost the same. STATUS still prints it (S12). Status: deviation, decided.
- **T3 Bans in phase 5**: the user's decision.
  - `ban_match` and `is_banned_on_chan` are ported now over the cached bans:
    - `match(mask, nick!user@host)`, which is the CIDR-aware `text::gnuworld_match`;
    - the real host;
    - for a client with an account and no `+x`, the hidden form `nick!user@<account><hidden_host suffix>`.
  - Ban expiry is not tested here. GNUWorld tests it in `isBannedOnChan` only through the cache's `expires`, so the builder ports exactly what 5023-5049 does.
  - `checkBansOnJoin` and `doAllBansOnChan` (5051, 4707) are no-op stubs returning "not banned" until phase 8. Their call sites stay in place.
- **T4 Auto-topic on a changed row** (ledger Y3): the user's decision.
  - GNUWorld calls `doAutoTopic` for every changed row on each poll (cs.cc 2678). Under NOTIFY, X's own commits would loop back.
  - The port calls it only for a `ChannelChanged` in an `Origin::Notify` batch whose `description` or `url` changed, or whose `F_AUTOTOPIC` bit turned on. `ChannelChanged` gains the before values it needs.
  - "Flags" is read as the AUTOTOPIC bit, because X's own writes in this phase only change AUTOJOIN. **The user should confirm that reading.**
  - Status: deviation, decided.
- **T5 `last_used`**: as GNUWorld.
  - `ChannelRuntime.last_used` (cache/records.rs:372) is set to `now` when a channel enters the cache (initial load and `ChannelRegistered`).
  - It is touched by a `touch_channel(name)` at every ported call site where GNUWorld calls `getChannelRecord` (cs.cc 1519, 1561): every command that looks a channel up, `handleChannelJoin`, `OnChannelModeO`/`V`, and the read commands of phase 4.
  - A row reload keeps it. Without this, the first cache timer would part every AUTOJOIN channel.
- **T6 Idle parting**: as GNUWorld. On the cache timer, a channel is parted when:
  - `registered_ts != 0`;
  - `now - last_used >= part_idle_chan`;
  - X is in it (`in_chan`);
  - it is not `F_SPECIAL`.

  Parting does the following:
  - clears `in_chan`;
  - clears `F_AUTOJOIN` and writes it to the DB (the web sees it);
  - writes channellog `EV_IDLE` (11) with an empty message;
  - logs an INFO line;
  - parts with "So long! (And thanks for all the fish)".

  The DB write comes back as a Notify `ChannelChanged`, which T4 ignores.
- **T7 JOIN and PART leave AUTOJOIN alone**: as GNUWorld, to ask. A channel left with PART is joined again at the next start.
- **T8 BurstChannels trigger** (research G4): technical. The burst runs once per link-up:
  - when our own pseudo-user appears (`UserConnected` for `ctx.my_pseudo()`); or
  - on `Ready` when the snapshot already holds our pseudo-user (a hot upgrade).

  A pseudo-user that stays in the state across a link loss keeps its channels, and nothing is rejoined. The builder first verifies that the core delivers `UserConnected` for the module's own pseudo-user. If it does not, the trigger is the first event after `Ready` whose snapshot holds it, and the spec's test still applies. `Presence::Pseudo.channels` stays empty: X joins with `Action::BurstJoin` itself, per channel, with that channel's TS and modes (as mod-dronescan's `spam/wire.rs` does).
- **T9 MODE's reply** (research G6): technical. GNUWorld prints `getModeString()` right after `Mode()` (MODECommand.cc ~247), because its channel object changes synchronously. The port submits the change with `submit_wait` (timeout 2 s, as LOGIN's AccountSet), then renders `text::mode_string` from the snapshot.
  - It reads the snapshot rather than computing the result locally, because the server's own rules decide the outcome (an ignored `+k`, a refused letter). A local computation would have to copy them and could still disagree.
  - MODE is rare and the wait is short.
  - On a timeout the reply is rendered from whatever the snapshot holds.
- **T10 Reop pass**: as GNUWorld. A timer of `connection_check_frequency` (config.rs:446) walks `snapshot.channels`. It calls `do_the_right_thing` on each channel where our pseudo-user is a member without op, and that function filters for registered channels with `in_chan`. This also reops a channel that was registered since.
- **T11 Event ordering**: technical. GNUWorld gets a burst's joins, then one `OnChannelModeO` for all its ops. RustWorld's derive emits `Join` and then `MemberStatus` per member in `SessionId` order (derive.rs:114). The port handles each `MemberStatus` on its own. Results are the same except for the order of the deop lines, which the differential stage normalises.
- **T12 Kept as GNUWorld** (to ask):
  - AUTOVOICE before NOOP and STRICTOP on join (cs.cc 4988), but AUTOOP before AUTOVOICE at login (8650-8680);
  - no STRICTOP check at login (8643);
  - INVITE capped at 9 channels in space form and 10 in comma form;
  - DEOP's hard-coded "I'm not opped in %s";
  - OP's id 171, which has no English row, so the default text is shown;
  - the untranslated `OnChannelModeO` notices;
  - VOICE and DEVOICE do not check that X is opped;
  - CLEARMODE does not check that X is opped;
  - TOPIC's 145-character limit applies to the body only.
- **T13 Plain `+R` until G2 lands**: temporary. Until the ircu3 rev arrives, the `+R` of `BurstChannels` (cs.cc 469-473) and `handleChannelJoin` (4915-4919) is sent as a server `Mode` without the TS. The channel does not take the registration TS. The row is closed by task 3.
- **T14 `ChannelRegistered` at runtime**: later, in phases 10 and 12. GNUWorld joins a newly registered channel in `sqlRegisterChannel` (cs.cc 3398 on), and Q13 already says so. In this phase a channel registered on the web is held, but X joins it only at the next burst or with JOIN.
- **T15 Not ported, compiled out**:
  - the welcome in `handleChannelJoin` (cs.cc 4945-4949, `USE_WELCOME` undefined, `cservice_config.h:76`);
  - `OnChannelModeV`'s body after the `#ifndef USE_NOVOICE` return (4137-4177, `cservice_config.h:101`).

  Ledger rows only (D17).

### Deferred pieces, inert in this phase

These are listed in the ledger as later:
- Judge branch of `handleChannelJoin` (4814-4900): phase 12.
- `doJoinLimit` (4956-4961), `updateLimits` (so a FLOATLIM channel gets no limit after `strip_modes` removed it), MASSDEOPPRO (`OnChannelModeO`'s end) and KICK's NOTAKE branch (KICKCommand.cc 148-170): phase 9.
- `doInternalBanAndKick` (5539) and `doInternalSuspend`: phases 8 and 6.
- `handleChannelPart` (1304-1500, flood): phase 9.

### Core changes

- **G1 `MemberStatus` actor and previous state** (core event/mod.rs:168-177, derive.rs:463-476).
  - Add `by: Option<SessionId>`, `was_op: bool` and `was_voice: bool`.
  - `was_*` comes from the `before` that derive already computes.
  - `by` comes from a new hint over the channel mode payloads, as `hints.leave` does for kicks (derive/hints.rs:165-183): mesh `ChannelMode`, and P10 `Mode`/`OpMode` from a user.
  - A plausibility rule like `kick_plausible` applies: the actor must be a member of the channel, or a service with `channel.mode`, or the act is `PseudoAct`.
  - `None` for a server, a burst, `CLEARMODE`, a TS takeover or an implausible actor. GNUWorld's `theChanUser` is NULL in the same cases (libircu/msg_B.cc:390).
  - Update every match on the variant:
    - `core/src/view.rs` (350, 723, 992)
    - `footprint.rs:202`
    - `event/subscription.rs:141`
    - `event/impls.rs:142-148, 436-442`
    - `event/classify.rs:98, 138`
    - `core/tests/derive.rs` (677, 769, 1436)
    - `core/tests/derive_live.rs:395`

    No module crate in rustworld matches on it. `/Users/erik/Code/rustworld-ddd` has no match on `MemberStatus` (checked with grep). Its connect tests still need the `kind` field from phase 3 when ddd bumps.
  - Document the new fields in `docs/`, wherever the event is listed, and in the interface contract if it names the event.
- **G3 Outbound WALLCHOPS.** Add `MsgKind::Wallchops` (crates/mesh/src/types.rs:62) for outbound messages only.
  - It is valid only with `MsgTarget::Channel`. The core refuses other targets at submit with a clear error.
  - In mesh-ircu3, map it to ircu3's `MsgKind::Wallchops`. At pin 5f40bb69 that kind exists and is allowed to a channel only (`crates/node/src/io.rs` 284, 293-303 in the ircu3 checkout).
  - Inbound stays dropped. Update `docs/ircu3-interface-contract.md` 149-150 to say so.
  - Scope: the existing `pseudo` scope for a pseudo-user source. The builder checks whether ircu3 needs the sender to be in the channel or opped. If it does, OPLOG is sent as `PseudoAct`-like from X, and the builder records what ircu3 requires.
- **G2 Server `Mode` with a TS.**
  - Add `ts: Option<u64>` to `Action::Mode` (types.rs:187-196). It is allowed with `Source::Server` only, with scope `channel.burst.ts` plus `channel.register` for `+R`.
  - It uses the same TS rule as `BurstJoin` (types.rs:156-159): an older TS is adopted, and a newer or equal one is ignored.
  - It needs an ircu3 op that carries the TS. The ircu3 session was asked for it on 2026-12-23, and the pin moves only to a rev it confirms (memory note: do not pin 603a016b).
  - If the ircu3 semantics differ (for example, whether adopting the TS wipes modes), follow ircu3 and record the difference.

### Helpers (`src/channel/` or similar, public in the crate for phases 6-9)

- `touch_channel` (T5).
- `strip_modes(modes, letters)` (libgnuworld/misc.cc 618): it knows the argument-taking modes `lkAU`.
- `ban_match` and `is_banned_on_chan` (T3).
- `deop_all_on_chan` (4556, skips +k), `deop_all_unauthed_on_chan` (4618: not logged in, or level < 100, skips +k), `devoice_all_on_chan` (4516, does not skip +k) and `deop_suspended_on_chan` (4670, used from phase 6). Each returns unless the channel is registered, X is in it and X is opped.
- `do_auto_topic(chan)` (5406): `F_AUTOTOPIC`, then `description` plus ` ( url )` if the url is set, as `PseudoAct` `Topic` if the channel exists on the network. It sets `last_topic`.
- `do_the_right_thing(chan)` (4739-4793). Its order:
  1. If X is not opped: server `+R`, server `+o X`, then `channel_mode` as X (with arguments, unstripped), and an INFO line "Performed reop for channel %s".
  2. Auto-topic.
  3. `doAllBansOnChan` if `BAN_CHECK_ON_BURST` (stub).
  4. NOOP or SUSPEND: deop all.
  5. STRICTOP: deop unauthed.
  6. (NOVOICE never, T2.)
- `join_registered_channel(chan)` and `part_registered_channel(chan, reason)`. JOIN and SET (phase 7) use them.

### Presence and events

- **Manifest** (lib.rs:69-100). Add these scopes with notes for `rustworld grant`:
  - `ChannelMode`, `ChannelKick`, `ChannelTopic`, `ChannelInvite`, `ChannelClearmode`;
  - `ChannelRegister`, `ChannelBurst`, `ChannelBurstTs`.

  Subscribe to `Join`, `MemberStatus`, `ChannelModeChange` (for the `+R` check and the key in MODE), `Ready` and `TopicChange` if needed. The subscription takes every channel and filters by `channel_by_name` (cache/mod.rs:175).
- **BurstChannels** (T8). For each cached channel other than `*`, with `registered_ts != 0`:
  - if the network channel is older, record that in memory (cs.cc 433-436);
  - if AUTOJOIN, `BurstJoin` with `ts: Some(channel_ts)`, `op: true`, and the modes from `channel_mode` (+R added, `l` stripped under FLOATLIM, arguments split);
  - otherwise, if the channel exists, server `+R` (T13 or G2).

  After X's `Join` arrives, `in_chan` is set, the join count is incremented and `do_the_right_thing` runs (cs.cc 457-463, 3105-3115). Then it logs "Channel join complete.".
- **`Join`** (`handleChannelJoin`), steps 2-15 of the research's section 2.5 in that order:
  1. Add `+R` if it is missing, even when X is not in the channel.
  2. Return if X is not in the channel.
  3. Ban check (stub).
  4. Auto-topic after `topic_duration`.
  5. The join limit (inert).
  6. Return if the user is not logged in.
  7. Return if the access level is 0.
  8. Return if there is no level row.
  9. AUTOVOICE.
  10. Return under NOOP.
  11. Return under STRICTOP below 100.
  12. AUTOOP.

  Our own join runs `do_the_right_thing`.
- **`MemberStatus`** (`OnChannelModeO`, cs.cc 4180-4330), with G1's `by` and `was_op`. For a member being opped:
  - NOOP;
  - global suspend, with its notice to the setter;
  - STRICTOP, unauthed or below 100;
  - a ban at level 75 or below, with the two notices;
  - X opped runs `do_the_right_thing`.

  For a member being deopped: the counter, and for X the line "I've been deopped on %s!" to the admin log plus `+o X` as X.

  After the loop:
  - deop a bad setter who is not +k;
  - send the NOOP or STRICTOP notice to the setter;
  - send one deop of the list;
  - MASSDEOPPRO is inert.

  A voice change only touches T2's nothing.
- **Reop timer** (T10). **Idle part** in `on_cache_timer` (T6), after the FORCE clear that is already there.
- **Login** (L50, auth/common.rs:20): cs.cc 8563-8685 exactly. Per level with AUTOOP, AUTOVOICE or AUTOINVITE, skip:
  - an unknown or suspended channel;
  - a channel with no network channel;
  - a channel where X is absent or not opped;
  - a suspended level.

  If the user is not in the channel: AUTOINVITE at invite level 100 or more, with the ban notice at 75 or more. If the user is in the channel:
  - NOOP: skip;
  - AUTOOP: op unless the user is already opped;
  - else AUTOVOICE: voice unless the user is already voiced.

### Commands

Port each command exactly as in GNUWorld. The command files are OPCommand.cc, DEOPCommand.cc, VOICECommand.cc, DEVOICECommand.cc, INVITECommand.cc, TOPICCommand.cc, MODECommand.cc, KICKCommand.cc, CLEARMODECommand.cc, JOINCommand.cc and PARTCommand.cc. Port their response ids, usage texts, return values (they decide the adminlog row and the command counter) and branch order. The research's section 3 lists them, and the builder re-reads the sources.

The stubs in dispatch.rs (160-223) keep their usage and flood cost, and their phase marker moves to landed.

Points to get right:
- **Shared preamble**: the order is chan_not_reg (7), i_am_not_on_chan (18), insufficient access through `effective_access_level(notify = true)` (3), then chan_is_empty (4). JOIN checks access before `in_chan` (already_on_chan, 167). INVITE has no empty check.
- **OP, DEOP, VOICE and DEVOICE**:
  - Targets are space-separated, or comma-separated when word 3 has a comma.
  - With no target, the sender is the target.
  - Duplicates are dropped.
  - The notices use ids 5 and 6 and the per-target ids.
  - The target is told in its own language (8, 13, 9, 14), except when the target is the sender.
  - OPLOG goes as WALLCHOPS (G3).
  - One mode act of the whole list, as `PseudoAct`.
  - OP: X opped (171), NOOP (84), global suspend, STRICTOP (85, 86), ban at 75 or below.
  - DEOP: X opped (hard-coded), +k (66), not opped (15).
- **INVITE**: the cap of T12; the ban notice at level 75 or more; `PseudoAct` `Invite` of the sender only.
- **TOPIC**: the body is `assemble(2)` with a 145-character limit (141), sent as `(<account>) <topic>`.
- **MODE**:
  - `o` and `v` are refused with id 220.
  - `b` takes `validUserMask` arguments.
  - `k` follows the rules for the existing key (223) and the 23-character limit (224).
  - `+l` needs a number and goes last.
  - `i p r s m n t c C D` are forwarded.
  - `u` and `M` are forwarded only at uplink protocol 11 or more, so they are dropped on this link. **The builder checks how RustWorld exposes the uplink protocol.**
  - Signs are kept only on change.
  - The reply (221) follows T9, then the ban line (222), OPLOG and the op/voice hint (220).
- **KICK**:
  - Masks at level 200 or more (`masskick`), with the CIDR check.
  - Nick targets: unknown (5), not on the channel (6) and +k (66) each return false.
  - The sender and +k users are skipped from masks.
  - No match (34).
  - The reason is `(account) <text>` or "No reason supplied".
  - The kicks go as `PseudoAct`.
  - The take-over branch is inert (phase 9): it falls through to the kick only where GNUWorld would without NOTAKE. **The builder records the exact condition.**
- **CLEARMODE**: `mstnipklrDcCuMZ` as `PseudoAct` `ClearMode`, id 156, and OPLOG.
- **JOIN**: channellog `EV_JOIN` (2); `in_chan`; `BurstJoin` with "+R", `channel_ts` and op; the join count.
- **PART**:
  - `in_chan` and the join count.
  - A forced admin gets the reason "At the request of a CService Administrator" and the channellog message `[CS-ADMIN]`.
  - Otherwise `EV_PART` (3) and "At the request of <account>".

## Relevant Files

- The port spec, the phase 4 spec, `specs/cservice-deviations.md` (D17, Q13, P10, S12, S18), and `specs/cservice-parity-ledger.md` (L50, Y3, A11).
- The cservice crate, under `crates/mod-cservice/src/`:
  - `lib.rs` (manifest, timers, `on_cache_timer`)
  - `dispatch.rs` (command table 160-223)
  - `access.rs`
  - `auth/common.rs`
  - `cache/{records.rs,change.rs,mod.rs}`
  - `commands/common.rs` (`write_channel_log`)
  - `text.rs` (`gnuworld_match`, `mode_string`)
  - `config.rs` (446 and 627-640)
  - `store/texts.rs` (`variable_int`)
- Core:
  - `crates/core/src/event/mod.rs`, `derive.rs`, `derive/hints.rs`, `view.rs`, `footprint.rs`, `event/{impls,classify,subscription}.rs`, `ctx/submit.rs`, `scope.rs` and `presence.rs`
  - `crates/mesh/src/types.rs` and `crates/mesh-ircu3`
  - `docs/ircu3-interface-contract.md`
- GNUWorld:
  - `cservice.cc` at 414-481, 1519, 1561, 2440-2502, 2678, 2928-2935, 3105-3115, 4120-4330, 4516-4793, 4804-5007, 5023-5075, 5406-5421 and 8543-8685;
  - the eleven command files;
  - `banMatcher.cc`, `levels.h`, `responses.h` and `cservice_config.h`;
  - `libgnuworld/misc.cc` (300, 618);
  - `include/gnuworld_config.h` (66, 78);
  - `libircu/msg_B.cc` 373-392 and `src/client.cc` 384-400 and 584-830.

### New Files

- `crates/mod-cservice/src/channel/{mod.rs,presence.rs,enforce.rs,bans.rs}`, split as the 800-line rule needs.
- `crates/mod-cservice/src/commands/{op.rs,invite.rs,topic.rs,mode.rs,kick.rs,joinpart.rs}`.

## Team Members

- Core Builder: **Agent Type**: builder (tasks 1-3).
- Phase Builder: **Agent Type**: builder.
- Parity Auditor: **Agent Type**: reviewer.
- Core Reviewer: **Agent Type**: reviewer (G1-G3 as module-agnostic core API).
- Differential Tester: **Agent Type**: tester.
- Final Validator: **Agent Type**: validator.

## Review Policy

- **Review After**: the core tasks (Core Reviewer), then the whole phase (Parity Auditor), then a re-audit after fixes
- **Fix Loop Trigger**: Critical and Important
- **Max Retries**: 3
- **Skip Review For**: researcher, validator

## Step by Step Tasks

The build environment and conventions are as in the port spec. Every builder task ends with these passing:
- fmt;
- clippy `-D warnings`;
- rustdoc `-D warnings`;
- nextest with `RUSTWORLD_TEST_PG` set.

No test database or role is left behind. Unit tests use `seeded_database`, which stops at the login block. Phase 5 fixtures go in the test code.

### 1. Core: `MemberStatus` actor and previous state (G1)
- **Task ID**: cs5-core-g1
- **Description**: the fields, the hint and its plausibility rule, every match site, docs.
- **Tests**:
  - a user's `MODE +o` gives `by: Some(user)` and `was_op: false`;
  - a server mode and a burst give `by: None`;
  - a mode from a non-member who is not a service gives `by: None`;
  - `PseudoAct` gives the pseudo-user;
  - a `-o+o` in one batch gives no event, as now;
  - `was_voice` is kept across `+o`.

### 2. Core and mesh: outbound WALLCHOPS (G3)
- **Task ID**: cs5-core-g3
- **Description**: `MsgKind::Wallchops`, its refusal for a non-channel target, the mesh-ircu3 mapping and the contract doc.
- **Tests**:
  - the mapping to ircu3's kind;
  - a refused user target;
  - a mesh-level test that a member with op receives it and a plain member does not (an in-process ircu3 test, if the harness has one; otherwise the differential stage covers it).

### 3. Core: server `Mode` with a TS (G2)
- **Task ID**: cs5-core-g2
- **Depends On**: the ircu3 rev (it can land after task 10 and closes T13)
- **Description**: `Action::Mode.ts`, its scope rule, the mesh mapping, the pin bump in rustworld and in rustworld-ddd's dependency (ddd keeps its own pin policy), and `ServiceCore::set_version` if the rev requires it.
- **Tests**:
  - an older TS is adopted;
  - a newer TS is ignored;
  - a `ts` with a non-server source is refused;
  - `+R` without `channel.register` is refused.

### 4. Helpers and bans
- **Task ID**: cs5-helpers
- **Depends On**: cs5-core-g1
- **Description**: T5 `touch_channel` and its call sites (phase 4's read commands included), `strip_modes`, `ban_match`/`is_banned_on_chan`, the four deop and devoice helpers, `do_auto_topic`, `do_the_right_thing`, and the join and part helpers.
- **Tests**:
  - `last_used` is set at load and on register, touched by a command and kept across a reload;
  - `strip_modes` for `+ntl 5`, `+lk 5 key` and `+kl key 5`;
  - `ban_match` against nick, real host, hidden-host form and CIDR;
  - each helper's guards and its +k rule;
  - `do_the_right_thing`'s order with X not opped (server `+R`, server `+o`, modes as X) and with X opped.

### 5. Presence: burst, reop, idle part, events
- **Task ID**: cs5-presence
- **Depends On**: cs5-helpers
- **Description**: the manifest scopes and subscription, BurstChannels (T8), `Join`, `MemberStatus`, the reop timer (T10), the idle part (T6), and T4 with `ChannelChanged`'s before values.
- **Tests**:
  - the burst joins AUTOJOIN channels with TS and modes and sends `+R` to the others;
  - it runs once per link-up and also after a hot upgrade;
  - join: each step of the order, AUTOVOICE before NOOP;
  - `MemberStatus`: NOOP, STRICTOP, global suspend and banned targets are deopped, a bad setter is deopped with the right notices, X deopped reops itself and logs the line, X opped runs `do_the_right_thing`;
  - reop timer;
  - idle part: the DB flag, channellog 11, the part reason, SPECIAL kept, and no part before `part_idle_chan`;
  - T4: a web change of description, url or AUTOTOPIC sets the topic, and X's own AUTOJOIN write does not.

### 6. OP, DEOP, VOICE, DEVOICE
- **Task ID**: cs5-opcmds
- **Depends On**: cs5-presence, cs5-core-g3
- **Tests**:
  - every branch and text;
  - comma and space targets;
  - duplicates;
  - a self target with no notice;
  - target-language notices;
  - one mode act per command;
  - OPLOG as WALLCHOPS;
  - the return values and adminlog rows.

### 7. INVITE, TOPIC, MODE, KICK, CLEARMODE
- **Task ID**: cs5-chancmds
- **Depends On**: cs5-opcmds
- **Tests**:
  - INVITE's caps and ban notice;
  - TOPIC at 145 and 146 characters;
  - MODE: each letter rule, the key rules, `+l` last, sign handling, the 220 hint, and T9's reply after the wait and after a timeout;
  - KICK: mask at levels 199 and 200, the CIDR check, a +k target, the sender skipped, no match, the reason forms;
  - CLEARMODE's letters and OPLOG.

### 8. JOIN, PART, login auto-modes
- **Task ID**: cs5-joinpart
- **Depends On**: cs5-chancmds
- **Description**: the two commands and the L50 hook in `auth/common.rs`.
- **Tests**:
  - JOIN's check order and channellog;
  - PART's forced and normal forms, with AUTOJOIN left set (T7);
  - login: auto-op, auto-voice and auto-invite, each skip condition, NOOP, no STRICTOP check, the invite ban notice.

### 9. Docs, ledger, deviations
- **Task ID**: cs5-docs
- **Depends On**: cs5-joinpart
- **Description**:
  - `docs/mod/cservice.md`: presence, enforcement, the commands, the new grants.
  - Core docs for G1 and G3.
  - The ledger's phase 5 section with a tally, closing L50 and Y3.
  - Deviations T1-T15; S18 closed.
  - B2 extended to the new relay line if it applies.

### 10. Review: phase 5
- **Task ID**: review-cs5
- **Depends On**: cs5-docs
- **Assigned To**: Parity Auditor (and the Core Reviewer for tasks 1-3)

### 11. Differential stage
- **Task ID**: cs5-diff
- **Depends On**: review-cs5
- **Assigned To**: Differential Tester
- **Description**:
  - Re-run phases 1-4 as a regression; J5 and S18 must now be "same".
  - Add a presence stage:
    - after a reseed and a restart, compare the channel list, modes, TS and member status of every seeded channel as seen by a plain client next to X and X2. Because both bots share the network, run X's half and X2's half in turn, as the login stage does;
    - auto-op and auto-voice on join and at login;
    - NOOP, STRICTOP and SUSPEND enforcement, with the setter notices;
    - X deopped;
    - auto-topic;
    - idle part, with a lowered `part_idle_chan` on both;
    - each command's replies, network effects and OPLOG lines.
  - Normalise the deop line order (T11).
  - Record the results in `specs/cservice-diff-phase-5.md`. Until task 3 lands, the TS of non-AUTOJOIN channels is tagged T13.

### 12. Code Review and 13. Final Validation
- Re-audit after fixes (Parity Auditor), then run every validation command (Final Validator).

## Acceptance Criteria

- X joins, enforces, auto-ops, idles out and answers the eleven commands as GNUWorld does, except where a deviation row says otherwise. The differential stage shows no unexplained difference, and J5 and S18 are gone.
- G1 and G3 are module-agnostic core API with docs and tests. G2 has landed, or T13 stands as a temporary row.
- `last_used` follows GNUWorld, and no channel is parted at the first cache timer.
- The audit is clean, and fmt, clippy, rustdoc and nextest pass.

## Validation Commands

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`
- `cargo nextest run --workspace` (with `RUSTWORLD_TEST_PG`)
- `python3 -I tools/cservice-diff/diff.py` against the irc-up cservice run

## Notes

Questions for the user from this phase:
- T4: confirm that "flags" means the AUTOTOPIC bit.
- T7 and T12: as GNUWorld, to ask.
- T13: temporary, until the ircu3 rev.
- T14: later (phases 10 and 12).

T1, T2 and T3 and the rest of T4 were decided by the user on 2026-12-23. T5, T6, T8, T9, T10 and T11 follow the research's recommendations. They are technical or as GNUWorld, and need no answer unless the user objects.
