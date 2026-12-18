---
mode: delegated
complexity: complex
type: feature
playwright: false
frontend-design: false
spec-version: 1
created: 2026-12-17T22:30:00
branch: feat/mod-cloner
---

# Plan: mod.cloner and the core user pool

## Task Description
Port GNUWorld's `mod.cloner` (`/Users/erik/Code/gnuworld/mod.cloner/cloner.cc`, `cloner.h`, config example
`/Users/erik/Code/gnuworld/bin/cloner.example.conf`) to RustWorld as a new **test module** crate `crates/mod-cloner`.
The clones need many module-owned users, which the core does not offer today (a module has one pseudo-user plus one
temporary user at a time), so the core gains a general **user pool**: a module introduces batches of users it owns,
acts as them, is told when they land or go, and the core quits them on unload and carries them across a hot upgrade.
A shared helper in `crates/util` answers whether an ordinary user would be allowed to join a channel, so the clones
keep GNUWorld's join rules even though ircu3 may let service users join anywhere.

## Objective
- `crates/core` offers the user pool through `Ctx` (spawn, act, quit, events), counted against the network grant's
  `max_pseudo_users`, scope-checked as owned, quit on unload, handed over by a hot upgrade, with metrics.
- `crates/util` offers `join_allowed(state, channel, user)` with GNUWorld's rules.
- `crates/mod-cloner` implements every GNUWorld cloner command with GNUWorld's replies, its timers and its config,
  as a test module (WARN at load), with metrics.
- Integration tests on the fake mesh and a milestone stage on a real ircu3 network cover it.

## Problem Statement
mod.cloner blocks RustWorld's first release because its core user pool is a substantial core change that must land
before release. GNUWorld's cloner attaches a fake server and introduces clones on it; an ircu3 service member cannot
introduce servers, so clones are RustWorld's own pseudo-users, bounded by the grant's `max_pseudo_users` (at most
4096), `nicks` and `umodes`.

## Solution Approach
Approach A from planning: a general core user pool (reusable by later modules, e.g. mod.cservice), a pure join
helper in util, and a thin module crate holding GNUWorld's commands, timers and config.

Decisions already made by the user (do not revisit):
- mod.cloner is a **test module** like mod.s3test: a WARN at load ("mod.cloner is for testing only; do not run it on
  a production network"), `enabled = false` in examples.
- Modules are trusted: a module's needs live in its own config/manifest, not as grants in `rustworld.toml`
  (the module-config change, branch `feat/module-config`, implements this; build on top of it).
- Clones follow GNUWorld's join rules **client-side** (bans incl. the hidden-host check, +i, +k, +l, +r, +Z), even
  though ircu3 is adding a `channel.join` scope that lets service users bypass them.
- Operator clones: ircu3 is adding pseudo-user `+o` as a plain user mode allowed by `o` in the grant's `umodes`.
  Until RustWorld is pinned to that ircu3 commit, `LOADCLONES -o` is refused with the reply below.
- Clones are ephemeral: no SQL.
- Account-only authentication: `permit_user` accounts, plus `allow_opers` (any IRC operator), as GNUWorld.

## Relevant Files
- `/Users/erik/Code/gnuworld/mod.cloner/cloner.cc`, `cloner.h`, `/Users/erik/Code/gnuworld/bin/cloner.example.conf`:
  the behaviour and reply texts to port (copy reply strings verbatim unless this spec says otherwise).
- `crates/core/src/ctx/` (`mod.rs`, `submit.rs`, `temp.rs`): Ctx API patterns; `temp.rs` is the closest existing
  feature (one temporary user).
- `crates/core/src/temp_pseudo.rs`, `crates/core/src/actor/temp.rs`: how the core introduces and tracks a temporary
  user (session from `MeshCommand::NewSession`, waiting for the user to be in the state).
- `crates/core/src/presence.rs`: pseudo-user tracking, `on_state`, nick collisions, `PresenceStep`.
- `crates/core/src/scope.rs`: scope checks; owned pseudo-users (`Source::Pseudo`).
- `crates/core/src/handover.rs`, `crates/core/src/actor/upgrade.rs`: hot-upgrade blob (`CoreHandoverBlob`).
- `crates/core/src/event/mod.rs`: `NetEvent` (e.g. `TempDone`, `ActionOutcome`), `EventKind`.
- `crates/mesh/src/types.rs`: `PseudoSpec`, `Action`, `Source`; `crates/mesh/src/fake.rs`: the fake mesh.
- `crates/mesh-ircu3/src/dispatch.rs`, `workarounds.rs` (`introduce`): mapping to `InjectOp::Introduce`
  (which has `ip` and `account` fields).
- `crates/metrics/`: module metrics API (`ctx.metrics()`), core families.
- `crates/mod-s3test/`: the test-module pattern (WARN, manifest, small module).
- `crates/mod-ccontrol/src/` (`access.rs`, `commands.rs`, `flood.rs`): command gate and reply patterns.
- `crates/util/src/mask.rs`, `irc.rs`: mask matching and casefolding for the join helper.
- `crates/rustworld/src/` (module registry), `crates/rustworld/tests/milestone.rs`, `tests/milestone/`.
- `docs/modules.md`, `docs/mod/`, `docs/hot-upgrade.md`, `docs/metrics.md`, `docs/testing.md`, README.

### New Files
- `crates/core/src/pool.rs` (+ `crates/core/src/pool/tests.rs` if needed): pool tracker.
- `crates/core/src/ctx/pool.rs`: the Ctx API.
- `crates/core/src/actor/pool.rs`: actor wiring.
- `crates/util/src/join.rs`: join-eligibility helper.
- `crates/mod-cloner/Cargo.toml`, `src/lib.rs`, `src/config.rs`, `src/commands.rs`, `src/timers.rs`,
  `src/metrics.rs`, `src/random.rs`: the module.
- `crates/rustworld/tests/integration_cloner.rs`: integration tests.
- `examples/modules/cloner.toml`, `tests/milestone/modules/cloner.toml`, `docs/mod/cloner.md`.

## Implementation Phases

### Phase 1: Foundation
Mesh: `PseudoSpec` gains `ip: Option<IpAddr>` and `account: Option<String>`; the ircu3 adapter maps them to
`InjectOp::Introduce { ip, account }` (an account needs scope `account.set`); the fake mesh records them. Core: the
pool tracker and its Ctx API. Util: the join helper.

### Phase 2: Core Implementation
Actor wiring for the pool (introduce in batches, landing via state, gone detection, unload quits), hot-upgrade
handover, metrics. Then the cloner module: config/access, commands, timers.

### Phase 3: Integration & Polish
Integration tests on the fake mesh, the milestone stage, documentation, review and validation.

## Team Members
- Core Builder
  - **Role**: mesh `PseudoSpec` fields, the core user pool (tracker, Ctx API, actor wiring, handover, metrics)
  - **Agent Type**: builder
- Util Builder
  - **Role**: the join-eligibility helper in `crates/util`
  - **Agent Type**: builder
- Cloner Builder
  - **Role**: the `mod-cloner` crate (config, access, commands, timers, metrics) and its milestone stage
  - **Agent Type**: builder
- Integration Tester
  - **Role**: fake-mesh integration tests across pool and module, and adversarial cases
  - **Agent Type**: tester
- Reviewer
  - **Role**: per-task and final code review against this spec and RustWorld conventions
  - **Agent Type**: reviewer
- Validator
  - **Role**: final mechanical verification of acceptance criteria and validation commands
  - **Agent Type**: validator

## Review Policy
- **Review After**: each task
- **Fix Loop Trigger**: Critical and Important
- **Max Retries**: 3
- **Skip Review For**: researcher, validator

## Step by Step Tasks

### 1. Introduce users with an IP and an account
- **Task ID**: mesh-pseudo-fields
- **Depends On**: none
- **Description**:
  - Add `pub ip: Option<std::net::IpAddr>` and `pub account: Option<String>` to `PseudoSpec` in
    `crates/mesh/src/types.rs`, with docs: `ip` = the address the network shows for the user (`None`: the adapter's
    default, today `127.0.0.1`); `account` = the account the user is logged in to at introduce (`None`: none).
  - Every existing construction of `PseudoSpec` passes `ip: None, account: None` (module pseudo-users, temporary
    users) — behaviour unchanged.
  - `crates/mesh-ircu3`: pass `ip` (formatted, or the current default) and `account` to `InjectOp::Introduce`.
    A `Some(account)` needs scope `account.set`: check it where the core checks scopes for an introduce
    (`crates/core/src/scope.rs`), refusing with `ScopeError` naming `account.set`.
  - Fake mesh (`crates/mesh/src/fake.rs`): store `ip` and `account` on the introduced user in its state (the
    state's user record already has an account field; use it).
- **Files**:
  - modifies: crates/mesh/src/types.rs
  - modifies: crates/mesh-ircu3/src/dispatch.rs
  - modifies: crates/mesh/src/fake.rs
- **Tests**: `crates/mesh/src/fake.rs` tests: an introduce with `ip` and `account` shows both in the state;
  mesh-ircu3 dispatch unit test: `InjectOp::Introduce` carries the given ip and account; core scope test: an
  introduce with an account and no `account.set` is refused.
- **Assigned To**: Core Builder
- **Agent Type**: builder
- **Background**: false

### 2. Review: introduce fields
- **Task ID**: review-mesh-pseudo-fields
- **Depends On**: mesh-pseudo-fields
- **Description**: Review task 1 for correctness, scope checking and unchanged behaviour of existing pseudo-users.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 3. Join-eligibility helper
- **Task ID**: util-join
- **Depends On**: none
- **Description**:
  - New `crates/util/src/join.rs`, exported from `crates/util/src/lib.rs`:
    `pub fn join_allowed(channel: &Channel, user: &User) -> Result<(), JoinRefusal>` over the core/mesh state types
    (`State` channel and user records as `rustworld_mesh` / ircu3 state expose them; if util cannot depend on those
    types, define a small `JoinView` input struct with the needed fields and build it in mod-cloner — pick one and
    document it).
  - Rules, in this order, mirroring `cloner::joinClone` and `cloner::banMatch`:
    1. Already a member → `JoinRefusal::AlreadyMember`.
    2. `+i` → `InviteOnly`; `+k` → `Key`; `+l` with the member count already `>= limit` → `Full`
       (note: GNUWorld tests `limit < size`; use `members >= limit`, the IRCu rule, and say so in a doc comment).
    3. `+r` and the user has no account → `RegisteredOnly`.
    4. `+Z` and the user is not on TLS → `TlsOnly`.
    5. A ban matching `nick!ident@host` (and `nick!ident@ip` when the ip is known) → `Banned`; and for a user with an
       account and without `+x`, a ban matching `nick!ident@<account><hidden_host_suffix>` → `Banned`, where the
       suffix is the network's hidden-host suffix from the state's network config (if unavailable, skip this check
       and document it). Use `crates/util/src/mask.rs` matching with RFC 1459 casefolding.
  - `JoinRefusal` is an enum with `Display` texts: "already on the channel", "invite only", "key set",
    "channel full", "registered users only", "TLS users only", "banned".
- **Files**:
  - creates: crates/util/src/join.rs
  - modifies: crates/util/src/lib.rs
- **Tests**: unit tests in `crates/util/src/join.rs`: each rule refuses; an open channel allows; the limit edge
  (members == limit refused, limit-1 allowed); ban by host, by IP, by the hidden-host mask for an account user
  without `+x`, not for one with `+x`; casefolded ban match (`[` vs `{`).
- **Assigned To**: Util Builder
- **Agent Type**: builder
- **Background**: true

### 4. Review: join helper
- **Task ID**: review-util-join
- **Depends On**: util-join
- **Description**: Review task 3 against GNUWorld's `joinClone`/`banMatch` and IRCu join rules.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 5. Core user pool: tracker and Ctx API
- **Task ID**: core-pool-api
- **Depends On**: review-mesh-pseudo-fields
- **Description**:
  - `crates/core/src/pool.rs`: `PoolUsers`, the per-instance tracker: pending spawns (tag → spec, introduce id,
    deadline), landed users (session → tag), and counts. Pure data structure, no I/O.
  - `crates/core/src/ctx/pool.rs`, methods on `Ctx`:
    - `pub fn spawn_users(&self, users: Vec<UserSpec>) -> Result<(), SpawnError>`; `UserSpec { tag: u64, nick,
      ident, host, ip: Option<IpAddr>, realname, umodes, account: Option<String> }` (the tag is the module's own id
      for the user, echoed in events).
    - `pub fn pool_users(&self) -> Vec<SessionId>`: the module's landed pool users.
    - `pub fn quit_user(&self, session: SessionId, reason: &str) -> Result<(), SpawnError>`.
    - Acting as a pool user: ordinary `ctx.submit(..)` of `Action::Join/Part/Message/Quit` with
      `Source::Pseudo(session)`; the scope check (`crates/core/src/scope.rs`) treats the instance's pool sessions as
      owned, like its own pseudo-user.
  - `SpawnError`: `NotAllowed(String)` (scope `pseudo` missing, or `account.set` for an account), `TooMany { fit:
    usize }` (the batch does not fit `max_pseudo_users` of the network grant minus every user RustWorld already has
    or has pending: module pseudo-users, temporary users, pool users), `Invalid(String)` (bad nick/ident/host, same
    validation as temporary users), `NotLinked`.
  - New events in `crates/core/src/event/mod.rs`: `NetEvent::PoolUser(PoolEvent)` with
    `PoolEvent::Landed { tag, session }`, `PoolEvent::Refused { tag, reason: String }` (introduce refused or timed
    out; for a nick refusal the reason contains "nick"), `PoolEvent::Gone { session, tag, reason: GoneReason }`,
    `GoneReason::{Quit, Killed, Collided, Split}`; add matching `EventKind`s; the module manifest subscribes like
    other events.
- **Files**:
  - creates: crates/core/src/pool.rs
  - creates: crates/core/src/ctx/pool.rs
  - modifies: crates/core/src/event/mod.rs
- **Tests**: unit tests in `crates/core/src/pool.rs`: spawn bookkeeping, `TooMany` arithmetic with existing users,
  landing by state, gone detection, tag echo; scope tests (in `scope.rs` tests) that a pool session is owned for
  Join/Message/Quit and another instance's pool session is not.
- **Assigned To**: Core Builder
- **Agent Type**: builder
- **Background**: false

### 6. Review: pool tracker and API
- **Task ID**: review-core-pool-api
- **Depends On**: core-pool-api
- **Description**: Review task 5: API shape, counting against the grant, scope ownership, event design.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 7. Core user pool: actor wiring, unload and metrics
- **Task ID**: core-pool-actor
- **Depends On**: review-core-pool-api
- **Description**:
  - `crates/core/src/actor/pool.rs`: handle `spawn_users` requests: for each user get a session
    (`MeshCommand::NewSession`), submit `Action::Introduce(PseudoSpec { .. ip, account })`, track it; a user is
    **landed** when its session is a user in the stored state (as temporary users and `presence.rs` do), not on the
    confirmation alone; an introduce refused or not in the state within 10 s → `PoolEvent::Refused`.
  - On each new state: a landed session no longer in the state → `PoolEvent::Gone` with `Killed` if a kill/quit event
    for it was seen from someone else, `Split` on link loss, otherwise `Quit`; a nick collision refusal → `Refused`
    with the reason.
  - Unload / reload / module failure / shutdown: quit every pool user of the instance (`Action::Quit` from the
    server-sourced path the core uses for pseudo-users), reason `"module unloaded"`.
  - Link loss: pool users are forgotten (`Gone` with `Split`), as pseudo-users are reintroduced only for the module's
    own pseudo-user; the module decides whether to respawn.
  - Metrics (core families, `crates/metrics`): `rustworld_pool_users{instance,kind}` (gauge, landed),
    `rustworld_pool_spawned_total{instance,kind}`, `rustworld_pool_refused_total{instance,kind}`,
    `rustworld_pool_gone_total{instance,kind,reason}`.
- **Files**:
  - creates: crates/core/src/actor/pool.rs
  - modifies: crates/core/src/actor/mod.rs
  - modifies: crates/core/src/host/mod.rs (unload hook, only the lines needed)
- **Tests**: `crates/core/tests/pool.rs` on the fake mesh: spawn 50 users → 50 `Landed` events and 50 users in the
  state; `TooMany` past the grant; a refused nick → `Refused`; a user killed by the fake → `Gone{Killed}`; unload
  quits all; link loss → `Gone{Split}`; actions as a pool user are accepted, as another instance's pool user refused.
- **Assigned To**: Core Builder
- **Agent Type**: builder
- **Background**: false

### 8. Review: pool actor
- **Task ID**: review-core-pool-actor
- **Depends On**: core-pool-actor
- **Description**: Review task 7: never-await rule of the actor, landing/gone correctness, unload, metrics labels.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 9. Core user pool: hot-upgrade handover
- **Task ID**: core-pool-handover
- **Depends On**: review-core-pool-actor
- **Description**:
  - Add the pool to `CoreHandoverBlob` (`crates/core/src/handover.rs`): per instance, the landed users (session,
    tag, spec) and the pending spawns are dropped (pending ones get `Refused` with reason `"hot upgrade"` in the new
    process, so the module can respawn). Bump/extend the format compatibly (named MessagePack; a blob without the
    field decodes with an empty pool).
  - On restore (`crates/core/src/actor/upgrade.rs`): pool users are tracked again under their sessions (the ircu3
    member restores the same incarnation, so they are still on the network) and the module receives
    `PoolEvent::Landed` for each on its first `Ready` after restore, so it rebuilds its list; a restored user missing
    from the state at that `Ready` → `Gone{Split}`.
  - A rollback (thaw) keeps the pool unchanged.
- **Files**:
  - modifies: crates/core/src/handover.rs
  - modifies: crates/core/src/actor/upgrade.rs
  - modifies: crates/core/src/pool.rs
- **Tests**: `crates/core/tests/handover.rs` (or the existing core handover tests): freeze → bytes → restore keeps
  pool users with their tags and sessions and re-announces them as `Landed`; an old blob without the pool decodes;
  thaw keeps the pool.
- **Assigned To**: Core Builder
- **Agent Type**: builder
- **Background**: false

### 10. Review: pool handover
- **Task ID**: review-core-pool-handover
- **Depends On**: core-pool-handover
- **Description**: Review task 9 for compatibility of the blob and correctness across freeze/restore/thaw.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 11. mod-cloner: crate, config and access
- **Task ID**: cloner-config
- **Depends On**: review-core-pool-api, review-util-join
- **Description**:
  - New crate `crates/mod-cloner` (`rustworld-mod-cloner`), registered in the binary's module registry as kind
    `cloner`, following `crates/mod-s3test` for the manifest and WARN, and the module-config conventions on the
    current branch (needs declared by the module: scopes `pseudo`, `server.notice` not needed; declare `pseudo`,
    `account.set` (for `-r`)).
  - Presence: the module's own pseudo-user (GNUWorld's `nickname = Cloner`) receives the commands.
  - `src/config.rs` (module file `modules/cloner.toml`), keys (GNUWorld names; validation errors are config errors):
    `nick` (default `"Cloner"`), `ident`, `host`, `realname`, `umodes` (default `"+idk"`), `permit_user` (list of
    accounts, ASCII case-insensitive), `allow_opers` (bool, default `true`), `fakehost` (list, at least one),
    `fakeuser` (list, at least one), `fakeaccount` (list of account names, at least one; GNUWorld's numeric ids are
    not used), `clonedescription` (string), `clonemode` (string, default `"+d"`), `minnicklength` (≥ 1, default 5),
    `maxnicklength` (> minnicklength, default 9), `cloneburstcount` (≥ 1, default 35). The keys `fakeservername`
    and `fakeserverdescription` are refused with "fakeservername is not used: clones are users of RustWorld's own
    server".
  - Access (`src/lib.rs`): a private message is handled if the sender's account is in `permit_user`, or the sender
    is an IRC operator and `allow_opers` is true; everyone else is ignored silently (GNUWorld behaviour).
  - At init log WARN "mod.cloner is for testing only; do not run it on a production network".
  - Network needs (`Manifest::network`, `crates/core/src/grant.rs`, see the ccontrol/debug examples and
    docs/modules.md "Network needs in the manifest"): scope notes for `pseudo` and `account.set`;
    `extra_pseudo_users` from a new config key `max_clones` (default 100, 1..=4096), `extra_nicks = ["*"]`
    (random nicks), `extra_umodes` = the letters of `clonemode` plus `k` and `x` (and `o`, which `rustworld grant`
    warns about until ircu3 grants it), with an `extra_note`. Add `<!-- rustworld grant: cloner -->` to
    docs/mod/cloner.md and extend `crates/rustworld/tests/grant.rs` so the docs-sync test covers it.
  - `LOADCLONES` also stops at `max_clones` (reply "Queuing {queued} Clones ({n} asked; max_clones is {max})").
- **Files**:
  - creates: crates/mod-cloner/Cargo.toml
  - creates: crates/mod-cloner/src/lib.rs
  - creates: crates/mod-cloner/src/config.rs
- **Tests**: config tests in `src/config.rs`: defaults, every validation error, the fakeservername refusal, the
  example file `examples/modules/cloner.toml` parses; access tests: permit_user (case-insensitive), operator with
  and without `allow_opers`, others ignored.
- **Assigned To**: Cloner Builder
- **Agent Type**: builder
- **Background**: false

### 12. Review: cloner config
- **Task ID**: review-cloner-config
- **Depends On**: cloner-config
- **Description**: Review task 11 against GNUWorld's config and the module conventions.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 13. mod-cloner: commands
- **Task ID**: cloner-commands
- **Depends On**: review-cloner-config, review-core-pool-actor
- **Description**:
  - `src/commands.rs`: every command of `cloner::OnPrivateMessage` with GNUWorld's replies verbatim (copy the
    strings from cloner.cc lines 215–571): `SHOWCOMMANDS`, `HELP [topic]`, `LOADCLONES <n> [-iorkx]`,
    `CYCLE <OFF|secs:pct>`, `JOIN <#channel> [n] [-d per-second]`, `PART <#channel> [n] [reason]`,
    `KILLALL|QUITALL [reason]`, `QUIT <n> [reason]`, `SAYALL|MSGALL <target> <text>`,
    `ACTALL|DOALL|DESCRIBEALL <target> <action>` (CTCP ACTION), `NOTICEALL <target> <text>`. Commands are
    case-insensitive; a channel name without `#` gets one (GNUWorld's `withChannelPrefix`).
  - `LOADCLONES` queues clone settings (ident `~`, `o`, `r`, `k`, `x`) as GNUWorld; replies "Queuing {n} Clones".
    Differences from GNUWorld (exact replies):
    - `-o` while the network grant's `umodes` lacks `o`: "LOADCLONES: -o needs the user mode o in the network grant"
      and nothing is queued. (When the grant has `o`, the clone is introduced with `+o`.)
    - `-r` without the `account.set` scope: "LOADCLONES: -r needs the account.set scope" and nothing is queued.
    - More clones than fit: queue only what fits the grant now and reply
      "Queuing {queued} Clones ({n} asked; the network grant allows {fit} more)".
  - `JOIN`: for each clone, skip it unless `rustworld_util::join::join_allowed` passes (GNUWorld's client-side rules),
    then submit `Action::Join` as that clone; count successes as GNUWorld; reply "Done. {n} clones joined." (or the
    queued text for `-d`). `PART`, `QUIT`, `KILLALL`: as GNUWorld with `Action::Part` / `ctx.quit_user`.
  - SAYALL family: unknown channel → "Unable to find channel: {name}", unknown nick → "Unable to find nick: {name}",
    then one message per clone (`Action::Message`, notice or privmsg; ACTALL wraps in `\x01ACTION ...\x01`).
  - Clones list: a `Vec<SessionId>` in module state, updated from `PoolEvent::Landed`/`Gone`.
- **Files**:
  - creates: crates/mod-cloner/src/commands.rs
  - modifies: crates/mod-cloner/src/lib.rs
- **Tests**: unit tests in `src/commands.rs` with the core test host (`crates/core/src/ctx/test_host.rs`): each
  command's usage reply; LOADCLONES flags and the three new refusals; JOIN skips a +i channel and a banned clone;
  PART/QUIT counts; SAYALL errors for unknown targets; HELP topics.
- **Assigned To**: Cloner Builder
- **Agent Type**: builder
- **Background**: false

### 14. Review: cloner commands
- **Task ID**: review-cloner-commands
- **Depends On**: cloner-commands
- **Description**: Review task 13: parity of replies with cloner.cc, the three documented differences, join rules.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 15. mod-cloner: timers, random identities and metrics
- **Task ID**: cloner-timers
- **Depends On**: review-cloner-commands
- **Description**:
  - `src/timers.rs` (module timers through `Ctx`):
    - Load: every 1 s, take up to `cloneburstcount` queued settings and `ctx.spawn_users` them; shuffle the clone list
      after a burst (GNUWorld `std::shuffle`). A `SpawnError::TooMany` keeps the rest queued for the next second.
      A clone spawned from a CYCLE carries its old channels and joins them once `Landed` (subject to join rules).
    - Cycle: every `secs`, quit `floor(clones * pct / 100)` random clones and queue respawns with their settings and
      channels (fix GNUWorld's integer-division bug `(size/100)*pct`: document the difference). `CYCLE OFF` stops it.
    - Paced join: every 1 s join up to `delay_count` clones until the total is reached; stop early if a round joins
      none (GNUWorld).
  - `src/random.rs`: identities as GNUWorld: nick of random length `minnicklength..=maxnicklength` from characters
    `'A'..'z'` (ASCII 65–121, GNUWorld's `randomChar`), re-drawn if not a valid IRC nick; ident = `~` (if `-i`) +
    random `fakeuser`; host = random `fakehost` (if it parses as an IP, it is also the clone's `ip`); account = random
    `fakeaccount` (with `-r`); umodes = `clonemode` + `k`/`o`/`x` per flags; realname = `clonedescription`. Use a
    seedable RNG (`rand` with `StdRng`), seeded from the util time source in production and fixed in tests.
  - `src/metrics.rs` (module metrics API): `rustworld_module_cloner_clones` (gauge), `..._spawned_total`,
    `..._quit_total`, `..._cycled_total`, `..._join_skipped_total{reason}` (reason = the `JoinRefusal` variant name).
- **Files**:
  - creates: crates/mod-cloner/src/timers.rs
  - creates: crates/mod-cloner/src/random.rs
  - creates: crates/mod-cloner/src/metrics.rs
- **Tests**: unit tests: nick length bounds and validity, IP hosts become `ip`, flags → umodes, cycle count
  arithmetic (e.g. 50 clones at 10% = 5), burst sizing, paced join stops when a round joins none; seeded RNG
  determinism.
- **Assigned To**: Cloner Builder
- **Agent Type**: builder
- **Background**: false

### 16. Review: cloner timers
- **Task ID**: review-cloner-timers
- **Depends On**: cloner-timers
- **Description**: Review task 15: timer lifecycle across reload/unload, cycle/respawn correctness, metrics labels.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 17. Integration and adversarial tests
- **Task ID**: test-integration
- **Depends On**: review-cloner-timers, review-core-pool-handover
- **Description**: Write integration tests on the fake mesh in `crates/rustworld/tests/integration_cloner.rs` that run
  the daemon with mod-cloner and drive it as a permitted account: LOADCLONES 40 -irkx → 40 users in the state with
  the right modes/accounts/idents after ≤ 3 s; JOIN an open channel (all join) and a +i and a banned channel (none);
  SAYALL seen by a channel member 40 times; CYCLE 1:50 replaces half and they rejoin; QUITALL empties; TooMany at the
  grant limit gives the partial-queue reply; unload quits every clone; a hot upgrade (the CLI upgrade path used by
  `crates/rustworld/tests/cli.rs`) keeps the clones and the module still controls them afterwards. Adversarial:
  commands from a non-permitted account get no reply; huge numbers (`LOADCLONES 999999999`) are bounded by the grant;
  malformed `CYCLE` args; a nick collision during a burst does not stop the burst.
- **Files**:
  - creates: crates/rustworld/tests/integration_cloner.rs
- **Tests**: the cases above.
- **Assigned To**: Integration Tester
- **Agent Type**: tester
- **Background**: false

### 18. Milestone stage
- **Task ID**: cloner-milestone
- **Depends On**: test-integration
- **Description**: Add a mod-cloner stage to `crates/rustworld/tests/milestone.rs` (after the ccontrol stage, before the
  upgrade stage) with `tests/milestone/modules/cloner.toml` and a disabled-by-default entry enabled by the milestone's
  `rustworld.toml`: LOADCLONES 20 -irkx; a far-side client sees 20 clone users (WHO/LUSERS); JOIN `#rw-clones` (all
  join, a member sees the JOINs) and a `+i` channel (none join); SAYALL seen by the member; CYCLE `1:50` for one round;
  QUITALL. Clones must still be listed before QUITALL after the hot upgrade stage (move QUITALL after the upgrade
  stage). The stage is skipped with a reason when the grant lacks `pseudo`/`account.set` or `max_pseudo_users` < 25.
  Update the milestone's grant documentation (`docs/testing.md`) with `account.set` and `max_pseudo_users = 32`.
  Do not run the milestone (no network is available to builders).
- **Files**:
  - modifies: crates/rustworld/tests/milestone.rs
  - creates: tests/milestone/modules/cloner.toml
  - modifies: tests/milestone/rustworld.toml
- **Tests**: the stage itself (compiled, run later by the orchestrator against a real network).
- **Assigned To**: Cloner Builder
- **Agent Type**: builder
- **Background**: false

### 19. Review: milestone stage
- **Task ID**: review-cloner-milestone
- **Depends On**: cloner-milestone
- **Description**: Review task 18 for check quality and skip conditions.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 20. Code Review
- **Task ID**: review-all
- **Depends On**: mesh-pseudo-fields, util-join, core-pool-api, core-pool-actor, core-pool-handover, cloner-config, cloner-commands, cloner-timers, cloner-milestone, test-integration
- **Description**: Review all code changes for correctness, style, edge cases, and security. Report issues by severity
  (Critical, Important, Minor). Pay attention to the core actor's never-await rule, counting against
  `max_pseudo_users`, handover compatibility, file sizes (< ~800 lines), and GNUWorld parity.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 21. Final Validation
- **Task ID**: validate-all
- **Depends On**: review-all
- **Description**: Run all validation commands, verify every acceptance criterion is met.
- **Assigned To**: Validator
- **Agent Type**: validator
- **Background**: false

## Documentation Requirements
- `docs/mod/cloner.md`: purpose (test module), setup (module entry, `modules/cloner.toml` keys), the network grant it
  needs (`pseudo`, `account.set` for `-r`, `umodes` with the clone modes and `o` for `-o`, `nicks = ["*"]` or a glob
  matching random nicks, `max_pseudo_users` sized for the clones plus every other pseudo-user), access, every command
  with syntax and replies, differences from GNUWorld (no fake server, `-o`/`-r` refusals, partial queueing at the
  grant limit, the cycle arithmetic fix, account ids dropped), metrics.
- `docs/modules.md`: a "User pool" section for module authors: `spawn_users`, `UserSpec`, `PoolEvent`, acting as pool
  users, counting against the grant, unload and hot-upgrade behaviour, with a short example.
- `docs/hot-upgrade.md`: pool users are carried across an upgrade and re-announced as `Landed`.
- `docs/metrics.md`: the pool families and the cloner families.
- `docs/operating.md` index and README documentation table/status: mod.cloner listed as a test module.
- `examples/modules/cloner.toml` (from GNUWorld's example, trimmed to a few hosts/users/accounts) and a disabled
  `[[module]]` entry in `examples/rustworld.toml`.

## Acceptance Criteria
- `Ctx::spawn_users`, `Ctx::pool_users`, `Ctx::quit_user`, `NetEvent::PoolUser(PoolEvent)` exist as specified;
  pool sessions are owned by their instance in scope checks; a spawn past the grant gives `SpawnError::TooMany{fit}`.
- Pool users are quit on unload, re-announced after a hot-upgrade restore, unchanged after a rollback.
- `rustworld_util::join::join_allowed` implements the seven refusal reasons with the tests listed in task 3.
- mod-cloner answers every GNUWorld command with GNUWorld's replies (except the documented differences), only to
  permitted accounts / opers per `allow_opers`, logs the test-module WARN, and its timers load, cycle and pace joins.
- `crates/rustworld/tests/integration_cloner.rs` passes, including the hot-upgrade case.
- The milestone compiles with the new stage and skips it cleanly when the grant lacks what it needs.
- `cargo fmt --check`, clippy with `-D warnings`, rustdoc with `-D warnings` and the full nextest suite pass.
- Docs listed above exist and match the code.

## Validation Commands
- `cargo fmt --check`
- `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo clippy --workspace --all-targets -- -D warnings`
- `RUSTDOCFLAGS="-D warnings" CARGO_INCREMENTAL=0 cargo doc --workspace --no-deps`
- `RUSTWORLD_TEST_PG=postgres://rw:rw@127.0.0.1:55432/rw CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 cargo nextest run --workspace`
  (the PostgreSQL test container `rustworld-pg` must be up: `just db-up`; without `RUSTWORLD_TEST_PG` the DB tests
  skip silently)
- `cargo test -p rustworld --test milestone --no-run`
- `target/debug/rustworld check-config --config examples/rustworld.toml`

## Cleanup
- Remove builder worktrees and their `target/` directories after merging (`rm -rf <worktree>/target; git worktree
  remove --force <worktree>; git branch -D <branch>`), and run `cargo clean` in the main checkout between builds:
  the Mac's disk is tight (keep > 20 GB free).
- No Docker resources are created by this build.

## Notes
- **Base branch:** `feat/ircu3-e2b7d8f`, which now has the module-config change (modules declare their needs; a
  module's `[core]` table) and `rustworld grant` (`Manifest::network`).
- **ircu3 dependencies:** `-o` needs the ircu3 commit with pseudo-user `+o` (the next pin; the dev network cold
  restart follows it). Until then `-o` is refused by the grant check (no `o` in `umodes`). Nothing else depends on
  unreleased ircu3 work; the `channel.join` bypass is not used by mod.cloner.
- **Conventions:** edition 2024; no `unwrap` outside tests; `BTreeMap` only; `SystemTime::now` only in
  `crates/util/src/time.rs`; `unsafe_code = "forbid"`; `#![warn(missing_docs)]`; files < ~800 lines; comments describe
  behaviour and never reference specs, tasks or reviews; commits with plain messages and no attribution trailers.
- **Real-network test:** after validation the orchestrator runs the milestone on an ircu3 network (ask the ircu3
  session before building any image; space runs > 15 minutes apart or restart the network, because of link flap
  damping on e2b7d8f).
- **Release:** mod.cloner blocks the first release (see the release plan); review everything not yet reviewed
  (auto_op, metrics, e2b7d8f re-pin, module config) in the same review round before release.
