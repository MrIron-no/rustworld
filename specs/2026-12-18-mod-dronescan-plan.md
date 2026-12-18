# Plan: porting GNUWorld mod.dronescan to RustWorld

Status: agreed, 2026-12-18. The user accepted every recommended decision (listed at the end) and added one
requirement: opers are identified by network account and account ID only (below, decision 5).

## What mod.dronescan is

The source is GNUWorld's `mod.dronescan`. `/Users/erik/Code/gnuworld` (ad5b36fc) is the newer tree, with the event API
split by name, so it is the structural reference. `gnuworld-master` has the same behaviour. The module is about 12.7k
lines of C++: `dronescan.cc` is 4.5k, `SPAMCommand.cc` 2.4k, plus 16 migrations.

It does four jobs:

1. **Drone channels.** It scores each nick by mean character frequency: the character frequencies are calibrated over
   every nick at burst end. A client is *abnormal* when:
   - its score is outside `averageEntropy × (1 ± nickMargin)`, or
   - the first 8 characters of its nick equal those of its realname.

   Six channel tests vote, each with weight 10: ABNORMALS, COMMONREAL, HASALLOP, HASOP, MAXCHANS and RANGE. A channel of
   `channelCutoff` or more users whose failed weight is at least `voteCutoff` is reported to the console channel. When
   it runs:
   - over all channels at burst end;
   - on each join and nick change;
   - the same channel is reported again only after `dcInterval` of quiet.

   It reports only and takes no action.
2. **Join floods and nick floods.**
   - Joins per channel are counted per `jcInterval`, grouped by IP. IPs with an oper or a logged-in user are excluded.
   - An optional auto-G-line (`jcGlineEnable`) is gated by thresholds and by grace periods after a burst or split.
   - Joins without parts across channels are counted per IP.
   - G-lines go through a queue sent at `gbCount` per `gbInterval`, and an IP G-lined in the last 120 s is skipped.
   - Nick floods are reported only.
3. **Spam engine.**
   - The model is EVENT → RULE → ACTION, plus exclusions, monitored channels and spy clients.
   - Two event types are evaluated:
     - `TEXT`: a PCRE2 pattern on a source bitmask (channel/private PRIVMSG, NOTICE, CTCP, PART reasons, QUIT reasons);
     - `TEXT_REPEAT`: repeated text within a window, per user or across users.
   - Scoring: points within a window, per client or per IP, per channel or global.
   - A rule fires at its threshold and runs GLINE or KILL actions, each with a duration, a delay and jitter. Every fire
     reports an `[S] …` line to the console channel.
   - Exclusion types:
     - CHAN, NICK and IP (glob or CIDR) bypass detection;
     - OPER excludes a nick only while it is an operator;
     - GATEWAYIP G-lines `user@ip` instead of `*@ip`.
4. **Spy clients.** These are server-introduced fake users that sit in the monitored channels so the engine sees the
   messages there:
   - one primary spy per channel, and an optional second one at intervals;
   - selection with dedicated lists, cooldowns, and `+i`/`+k`/`+l`/`+r`/ban checks unless the channel has `forcejoin`;
   - random quit and re-introduce churn (2–8 h);
   - a rejoin delay after a part or kick;
   - a channel where spies were kicked twice in 24 h is stopped.

Commands: an oper-only private message interface with its own `users` table. Levels: 300 for reads, 750 for writes,
1000 for admin. Commands are ACCESS, ADDUSER, MODUSER, REMUSER, ADD/REMEXCEPTIONALCHANNEL, CHECK, LIST, LASTCOM,
STATUS, REHASH, HELP and the large `SPAM <object> <verb>` (objects EVENT, RULE, ACTION, EXCLUSION, SPYCLIENT, CHAN).
There are also hidden commands: `SET` for runtime tuning, INVITE, INFO, STATS and RESET.

## What RustWorld has, and what it lacks

Already there, so the port can use it:
- **The module API.** Subscriptions, timers, paced actions, the live `State` and its `NetQuery` (`users_by_ip`,
  `users_in_cidr`, `channels_where`…), `submit`/`submit_wait`, audit, metrics, per-module database pools with
  migrations in their own schema, hot-upgrade `save_state`, and HTTP routes.
- **Actions.** Server-sourced `Gline` (with expiry and lifetime), `Kill`, `Mode`, `Topic`, `Message`; `PseudoAct` for
  bot acts.
- **mod.ccontrol as the template.** Account-only authentication, the command table, flood control, store caches,
  LASTCOM over the audit log, help topics, metrics, and the split between a fast path and a slow task.
- **The user pool from mod.cloner.** `spawn_users`, `PoolEvent`, joins by session, and `join_allowed`.
- **`rustworld-util`.** Casefolding, glob and CIDR masks, IP parsing, time formats, `Tokens`, `join_allowed`.

Gaps the port hits. Each one is handled in a phase below.

| Gap | Effect | Where it is solved |
|---|---|---|
| **Pool users get no messages.** The core routes a channel message only to the module whose *pseudo-user* is on the channel, and drops a private message to a pool user as "unknown pseudo-user". ircu3 does send them | Spy clients cannot see anything | Phase 0 (core) |
| `InboundMessage` doesn't say which of our users received it | GNUWorld's "only the primary spy counts" de-duplication, and the `[S]` detector nick | Phase 0 |
| Messages can't be filtered per channel, and a lost directed event is dropped for good | Under load the engine silently misses messages | Phase 0: per-channel filter; a `dropped` metric; inbox size in the module's `[core]` |
| No regex engine in the workspace (only a transitive `regex`); stored rules are PCRE2 | Rules that use lookaround or backreferences | Decision 1 |
| Spies can't get into restricted channels: `Join` has no key and `channel.join` is reserved | `forcejoin` channels | Phase 6: the grant's `channel.join` (ircu3 lets a service user skip join checks under it) |
| Events carry no timestamps, and there is no BURST/RUN state | Calibration, grace periods and flood windows | Module-side clock (`now_unix_ms`); `Ready`/`Resync`/`ServerLinked`/`ServerSplit` stand in for burst events |
| Kill and Kick take a session, not a mask | Spam KILL by actor | Resolve from the snapshot (GNUWorld also kills by numeric and skips users who have gone) |
| A module has one pseudo-user | The bot plus spies | The bot is the module's pseudo-user and the spies come from the pool |

Gaps the port does **not** need: the registration check (dronescan has none; ccontrol keeps `dronecheck`), WHOIS
numerics (ircu3 answers WHOIS for pseudo-users itself), raw P10 (`QUOTE`, `T`, `L` lines), and fake servers.

## Mapping GNUWorld's acts

These follow the action-source policy: each act comes from the same source as in GNUWorld.

| GNUWorld | RustWorld |
|---|---|
| `setGline` (join flood, spam) through the G-line queue | `Gline`, `Source::Server`, paced by `gbCount`/`gbInterval` (paced batch) |
| `Kill` (spam action; `asServer`) | `Kill`, `Source::Server`, target resolved by session; skipped if the user has gone |
| Console log lines and command replies (bot `Message`) | `Message` from the pseudo-user (`Source::Pseudo`); replies as GNUWorld sends them (PRIVMSG) |
| `[S]` report sent as the spy when it is in the console channel | `Message` with `Source::Pseudo(spy)` (pool user), else the bot |
| `+o` for an oper joining the console channel (bot `Mode`) | `Mode +o`, `Source::PseudoAct` (fallback `Server`) |
| Console topic (bot `T`) | `Topic`, `Source::PseudoAct` |
| Bot joins the console and `joinasservice` channels | The pseudo-user's `channels` and `Join` (a burst join with modes once ircu3's act lands) |
| Spy introduce, join, part and quit | Pool `spawn_users`, `Join`/`Part` by session, `quit_user` |
| Spy account (`AC`) | `UserSpec.account` at spawn (`account.set`) |
| Spy WHOIS, CTCP VERSION/PING/DCC | ircu3 answers WHOIS. The bot answers CTCP VERSION/PING; spies stay silent |

## Port decisions (recommended; confirm or change)

1. **Regex engine.** Use `fancy-regex`. It is pure Rust, delegates to `regex` when a pattern has no lookaround or
   backreferences, and covers most PCRE2 syntax. Set a backtrack limit so one bad pattern cannot stall the module. A
   pattern that fails to compile is refused by `SPAM EVENT ADD/SET` and logged at load, not silently ignored as in
   GNUWorld. The alternative, the `pcre2` crate, gives exact parity but links C code (libpcre2).
2. **Parity scope.** Port behaviour as GNUWorld has it, including its odd parts. Pin each in a "Parity decisions"
   section as for ccontrol, for example:
   - the score is mean frequency, not Shannon entropy;
   - the realname 8-character rule;
   - each client is scored once;
   - `case_sensitive` doesn't affect `TEXT`;
   - the 120 s re-G-line window.

   Fix the plain bugs:
   - `RANGE` parsing with `atoi`;
   - `jfChannel`'s uninitialised fields;
   - `setLastNick`;
   - `LIST JOINFLOOD` printing a pointer.
3. **Dropped as GNUWorld-specific or unsafe:**
   - `QUOTE` (raw P10);
   - `HELLO` (an oper claiming any account);
   - `RELOAD` (the core's `ctl reload` does it);
   - the shared mutable `fakeOperUser`;
   - the WHOIS numerics;
   - the `ANALYSE` stub;
   - the legacy `fakeclients` table and `FAKE`.

   `fakeOperLevel` stays as a config key: an IRC operator without a `users` row gets that level. It no longer
   overwrites a shared record.
4. **Stored but inert in GNUWorld:** six event types (`ENTROPY_TEXT`, `JOIN_CHANNEL`, …), `wait_on_rule_id` and
   `requires_event_id`. Keep the columns and the commands that edit them, but leave them inert and documented as
   GNUWorld has them. Implement them later as features.
5. **Auth.** dronescan keeps its own `users` table (account, account ID, level 1–1000) as in GNUWorld. Access is by
   **network account only, tied to the account's ID**, like mod.ccontrol since 79ddea8:
   - a user row stores the account's ID (ircu2's `acc_id`);
   - a client is the user only when their account's ID is non-zero and equals it;
   - an unbound row is bound by the user's first command, or at ADDUSER when the account is online.

   This is something GNUWorld's dronescan lacks. There is no login and no password. Access is gated to IRC operators
   as in GNUWorld. Hidden `SET`, `INFO`, `STATS` and `INVITE` become documented commands at explicit levels (`SET` at
   750).
6. **Schema.** A clean schema `dronescan` in the module's own pool (`[core.database]`). It holds the spam graph, spy
   clients, monitored channels, exceptional channels and users. `comlog` goes; LASTCOM reads the shared audit log, as
   ccontrol's does. A `dronescan-import` binary copies an existing GNUWorld database: users, exceptional channels, the
   spam tables and spy clients.
7. **Burst equivalent.**
   - Calibration runs at `Ready`, again at `Resync`, and every N minutes. Recalibrating keeps it current on a
     long-running network; GNUWorld only recalibrates at the next burst. Parity option: only at `Ready`/`Resync`.
   - Join and nick processing is suspended until calibration.
   - The join-flood grace period starts at `Ready` and at each `ServerLinked`/`ServerSplit`.
   - The lag-based exclusion (`jcIgnoreJoinFloodLag`) is dropped: the mesh has no per-server lag in the state.
8. **State across a hot upgrade.** As in GNUWorld, scores, flood windows and the G-line queue are in memory.
   `save_state` carries:
   - the drone-channel list;
   - the "recently G-lined" table;
   - the spy assignments, since the pool keeps the users across an upgrade.

   Scores restart empty.

## Phases

Every phase ends with fmt, clippy `-D warnings`, rustdoc, nextest (with `RUSTWORLD_TEST_PG`) and a review. Files stay
under about 800 lines and are split from the start.

**Phase 0 – core: messages for pool users** (a prerequisite, in `rustworld-core`; it helps mod.cloner too)
- Route an `InboundTarget::Channel` message to every module that has its pseudo-user **or a landed pool user** on the
  channel, once per module.
- Route a private message or notice to a pool user's session to its owner.
- Add `seen_by: Vec<SessionId>` to the delivered message: the module's own users in the channel, or the targeted pool
  user.
- Make `Subscription.channels` apply to channel messages too.
- Export `dropped` per module as a metric.
- Tests in `core/tests` and with the fake mesh; an adapter test against the in-process ircu3 mesh.
- Docs: modules.md "User pools" and "Messages".

**Phase 1 – crate skeleton, config, store, commands**
- `crates/mod-dronescan`, kind `dronescan`. Register it in prepare.rs and add it to the workspace and binary
  dependencies.
- Config, with `deny_unknown_fields`:
  - every GNUWorld key that is kept, with GNUWorld's defaults, and durations as strings;
  - `console_channel` and its modes;
  - `console_level`;
  - `fake_oper_level`;
  - the test variables in a `[tests]` table.
- Migrations `0001_init.sql`; `Store` with caches. GNUWorld's REHASH reloads them from the database.
- The command framework, reusing `Tokens` and the ccontrol patterns (gate, flood points, audit, `use_notice`
  convention):
  - ACCESS, ADDUSER, MODUSER and REMUSER, with GNUWorld's rules: the new level must be below the caller's;
  - ADD/REMEXCEPTIONALCHANNEL;
  - LIST USERS and LIST EXCEPTIONALCHANNELS;
  - LASTCOM over the audit log;
  - STATUS;
  - REHASH;
  - HELP, ported from `HELPCommand.cc`, with `$BOT$`.
- Console channel: the pseudo-user is in it. Console log lines are filtered by `console_level`. An oper who joins gets
  `+o`, and the topic is set.
- The manifest declares the scopes, the pseudo-user and `NetworkNeeds`, so `rustworld grant` prints a complete grant.

**Phase 2 – drone detection** (mostly pure functions, so most testing is unit tests)
- The character-frequency table, the client score and the abnormal rule. The six tests implement a `ChannelTest`
  trait: `fn verdict(&State, &Channel, &Scores) -> bool`, with its variables.
- The vote, and `checkChannels` at calibration.
- Per-join and nick-change checks, which need the `Join` and `NickChange` subscriptions.
- The active list and its `dcInterval` timer.
- Console report lines in GNUWorld's format.
- Commands: CHECK `<#chan|nick>`, SET (CC/CM/NM/test variables, with an immediate recheck as GNUWorld's
  `resetAndCheck`), LIST ACTIVE and INFO.
- Golden tests on a recorded network: GNUWorld's verdicts on the same users and channels, computed by hand from the
  algorithm.

**Phase 3 – join floods, nick floods and the G-line queue**
- Per-channel join windows (`jfChannel`) keyed by IP. Oper and logged-in flags come from the snapshot when the join
  arrives.
- Parts are counted while a channel is flooded.
- The cross-channel per-IP tracker over `jcJoinsPerIPTime`.
- GNUWorld's G-line conditions, word for word.
- The nick-flood counter.
- The G-line queue: a paced batch of `gbCount` per `gbInterval`, de-duplicated, with the "recently G-lined" table.
  - The reason format is `[AUTO ][N] reason - ID: E…`. The G-line ID generator is shared with ccontrol's G-line IDs if
    ccontrol has one; otherwise it moves to `rustworld-util`.
  - The user count is `NetQuery::users_by_ip`.
- Commands: SET GL ON|OFF (only if the config enables it) and LIST JOINFLOOD.

**Phase 4 – the spam engine** (no spies yet: it watches the channels the pseudo-user is in, which is GNUWorld's
`joinasservice`)
- The in-memory graph from the store: events, rules, actions, exclusions, monitored channels, rule channels.
- Compiled patterns (decision 1).
- `process_text(source, channel?, actor, text)`:
  - exclusions (`glob_match` and `Cidr`; OPER needs the user to be an operator);
  - `TEXT` and `TEXT_REPEAT` scoring windows (`max_occurrence`, `repeat_min_count`, cross-user, the exclusion
    pattern);
  - rule evaluation (allchans or rule channels, threshold, `points_override`, per client or IP, global or per
    channel);
  - firing actions (overrides, delay with jitter by timer, GLINE through the Phase 3 queue, GATEWAYIP masks, KILL by
    session, skipped if the user has gone);
  - the `[S]` report line, sanitised and capped at 200 bytes, with `silent` and `report_source`;
  - `last_triggered_*` written to the database.
- Inputs:
  - channel PRIVMSG/NOTICE (the `Message` subscription), CTCP detected by `\x01` framing;
  - private messages to the bot (non-operators only, as GNUWorld does);
  - PART reasons from `Part`;
  - QUIT reasons from `UserQuit`, for every monitored channel the user was in (from the delivery's snapshot).
- Metrics: matches, rule fires and actions by type. Never label by channel or nick.

**Phase 5 – `SPAM` commands**
- Objects EVENT, RULE, ACTION, EXCLUSION and CHAN; SPYCLIENT waits for Phase 6. Every verb and abbreviation from
  SPAM.md, with the quoted-argument tokenizer (`\"`).
- Levels: reads 300, writes 750. Each change updates the store, the cache and the compiled patterns at once.
- Split by object, one file each.
- Test every verb and field of `SET`, and the error texts as GNUWorld's.

**Phase 6 – spy clients** (needs Phase 0)
- The spy table maps to `UserSpec`: nick, ident, host, ip, realname, account and modes.
- The pool spawns enabled spies at `Ready` and again after `Gone(Split)`. A nick collision retries with a 1–99 suffix,
  as GNUWorld does.
- Selection: the dedicated list first, then the general pool excluding dedicated spies. Eligible means enabled,
  landed and not cooling down; unless `forcejoin`, `join_allowed` must also pass. Idle spies are preferred, then the
  least loaded.
- The primary per channel; the second spy at `second_spy_join_interval_min`; the 60 s missing-join retry.
- Personal quit and re-introduce churn: random `[min,max]` and the canned reasons.
- A rejoin cooldown after a part or kick. Two kicks in 24 h stop the channel.
- On a kill or G-line, `Gone(Killed)` retires and replaces the spy.
- On unload or shutdown, the core quits the pool.
- `forcejoin` needs `channel.join` in the grant (`NetworkNeeds` scope note).
- Messages count only for the channel's primary spy (`seen_by`). The detector nick goes in `[S]`.
- Commands: SPAM SPYCLIENT, and SPAM CHAN ADDSPY/REMSPY/ENABLE/DISABLE, with immediate joins and parts.
- `max_pseudo_users`: the grant's `extra_pseudo_users` is the spy count + 1.

**Phase 7 – import, docs, examples, milestone**
- `dronescan-import`: GNUWorld database → the `dronescan` schema. Idempotent, with a dry run.
- Docs:
  - `docs/mod/dronescan.md`: setup, grant block, access, commands, parity decisions, differences from GNUWorld, timers,
    across a hot upgrade, metrics;
  - `examples/modules/dronescan.toml` and a disabled `[[module]]` in the example;
  - rows in metrics.md;
  - README.
- `save_state` (decision 8).
- Milestone stage against irc-up:
  - a drone channel of cloner clones is reported;
  - a spam rule G-lines a test client;
  - a spy sees a channel message it isn't otherwise in.

## Size and order

Roughly 9–11k lines of Rust including tests: about 1.5k for the spam engine, 2k for the SPAM commands, 1.5k for spies,
1k for drone and flood detection, 1.5k for the store and migrations, and the rest commands, docs and tests. Phases 1–5
work without Phase 0 and can start at once. Phase 0 can run in parallel and must land before Phase 6. Phase 2 can ship
alone, as a report-only drone scanner.

## Decisions (agreed)

1. Regex engine: `fancy-regex`, with a backtrack limit.
2. Phase 0, the core change that lets pool users receive messages: yes.
3. Drop `QUOTE`, `HELLO`, `RELOAD`, `FAKE` and `ANALYSE`; keep `fakeOperLevel`.
4. Drone scores are recalibrated periodically as well as at link.
5. A GNUWorld database importer (`dronescan-import`): yes.
6. Access by network account and account ID only (decision 5 above).
