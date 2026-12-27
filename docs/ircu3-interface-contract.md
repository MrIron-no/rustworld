# Integrating with ircu3

How RustWorld's mesh interface (`crates/mesh/src/types.rs`) maps onto the `ircu3-service` API, and how RustWorld
works around what `ircu3-service` does not offer yet.

The `Ircu3Mesh` adapter (`crates/mesh-ircu3`) is the only RustWorld code that touches `ircu3-service`. The rest of
RustWorld sees only `Action`, `MeshUpdate` and `MeshCommand`. RustWorld does not modify ircu3.

- **Version.** The ircu3 crates are pinned by git commit in the workspace `Cargo.toml`. This document describes the
  API at that pin, ircu3 commit `6b852824`, which speaks mesh protocols 2 and 3 and runs rules versions 1 and 2 (and an
  unreleased 3, only under `allow_unreleased_rules`). ircu3 items are named by type or function (`ServiceCore::reply_check`)
  rather than by file and line, because line numbers move.
- **Two event types.** `ircu3_service::Event` is the **service** event: `Ready`, `StateChanged`, `Message`,
  `Directed` and so on. RustWorld's own `Event` (re-exported in `types.rs`) is the **log** event `ircu3_core::event::Event`, which
  `ircu3-service` re-exports as `types::LogEvent`. Below, `Event::X` means the service event and `LogEvent` means the
  log event.
- **Adapter files.** `config.rs` builds ircu3's config from `[member]`. `member.rs` is the runner host.
  `dispatch.rs` maps actions. `mapping.rs` has the pure translations (mode strings, message kinds, stealth names).
  `outbox.rs` and `bounded.rs` keep the adapter from blocking and from growing without bound. `workarounds.rs`
  collects the workarounds listed under [Current limitations](#current-limitations-of-ircu3-service).

## Embedding

### Starting a member from `[member]`

`ServiceConfig` is ircu3's config for a service member, normally read from a `service.toml`. RustWorld keeps its own
`[member]` table in `rustworld.toml`. The adapter (`crates/mesh-ircu3/src/config.rs`) synthesizes the equivalent
`service.toml` text, so ircu3 validates `[member]` exactly as it validates its own file. With `network_config` the
text is handed to `ServiceConfig::parse`, never written to disk. Joining from a seed (no `network_config`), ircu3's
path-based loaders do the work: the text goes to a private temporary file (mode 0600, next to the network cache, with
a random name), removed when the load is over (after the wait for a seed, if there is one), for
`ServiceConfig::load_or_bootstrap` at a fresh start (fetch and verify from a seed when there is no cache yet, then load
the cache) or `ServiceConfig::load` (the cache only: a hot upgrade's new process, which never contacts a seed).
`check-config` writes no such file: it hands the text to `ServiceConfig::parse` against a stand-in network config that
lists the member alone, which checks the seed keys, and says whether a fetch is due.

| Step | ircu3 call | From `[member]` |
|---|---|---|
| Network config | `config::parse_network` (`[network]`, `[[member]]`, `[[link]]` only), or the verified network cache | `network_config`, or `network_admin_key`, `network_cache`, `[[member.seed]]` |
| Node config | `NodeConfig::with_defaults(name, ServerId(id), network)` | `name`, `id` |
| Rules bound | `node.max_rules_version`; when unset the adapter uses `node.runnable_max_rules()` | `max_rules_version`, `allow_unreleased_rules` |
| Admin key | `node.admin_key` | `network_admin_key` |
| Validation | `node.validate()` and the check that the network config lists this name and id with `role = "service"` | |
| TLS identity | `TlsConnector::load`: TLS 1.3 against the certificate pins of the network config | `cert`, `key` |
| Hub addresses | `peers`: name to `host:port`, for hubs the network config gives no address; each verified seed for the member it authenticated as | `[[member.peer]]`, `[[member.seed]]` |
| Network cache | `ServiceConfig::network_cache()`, given to every runner (`Runner::keep_network_cache`: a fresh start, a resume in place, a restore in a new process) | `network_cache` |
| Core | `ServiceCore::with_peers(node, peers, Incarnation(now.wall_ms), now)`, then `set_live_events(true)` | |

Two `[member]` keys are easy to miss:

- `network_admin_key` (64 hex digits). Without an admin key ircu3 never applies a signed config, so the member never
  becomes a service member and `Event::Ready` never arrives.
- `[[member.peer]]`. A service member dials hubs and nobody dials it. If the signed network config gives a hub no
  `address`, the runner has nothing to dial.

The adapter also turns off `audit_own_events`, which `NodeConfig::with_defaults` leaves on for tests (see the
limitations table).

### The runner and the adapter task

ircu3 provides a tokio `Runner` around a `Host`. The adapter defines `Member { core: ServiceCore, st: AdapterState }`,
implements `Host` for it by delegating to the core, and runs `Runner<Member>` on its own task. Both the `on_event`
callback and every `RunnerHandle::call` closure then receive `&mut Member`, so the adapter state needs no locks.

| ircu3 item | Adapter use |
|---|---|
| `Runner::with_clock(host, connector, clock)` | Created on the adapter's task |
| `Runner::handle()` | Taken before `run`. The only way in from other tasks |
| `Runner::run(on_event)` | `on_event` runs synchronously inside the runner loop for every service event |
| `RunnerHandle::call(f)` | Runs `f(&mut Member, Time)` inside the runner. Each `MeshCommand` becomes one `call` |
| `RunnerHandle::shutdown()` | `MeshCommand::Shutdown` (and the core's command channel closing): the member says goodbye on its links (`Frame::Bye`, through `Host::shutdown`, which `Member` forwards to `ServiceCore::shutdown`), so its neighbours split it off at once instead of after their stage 2 timer. `run` returns the host. The daemon waits for it before it exits (`Ircu3Status::stopped`) |
| `RunnerHandle::stop()` | The first step of a hot upgrade's freeze: silent, as the member goes on in its successor. `run` returns the host |

The driver task (`lib.rs`) reads `MeshHandle.commands` and turns each command into a `call`. `NewSession` becomes
`ServiceCore::new_session()` and answers its `oneshot` inside the closure. The runner has no service-level timers, so
the driver also ticks once a second to expire pending outcomes (10 s), poll the link state and run the ready check.

## Live state

RustWorld modules see ircu3's live state: the network as this member sees it now, as soon as the first hub delivers an
event. Live history can be rewound, and RustWorld then swaps in the corrected state silently: there is no correction
event. The state carried by the latest update is always the truth.

| RustWorld | ircu3 |
|---|---|
| live state | `ServiceCore::state()`: every event this member has, applied in stamp order |
| live events | On. The adapter calls `set_live_events(true)` right after `ServiceCore::with_peers` |
| `MeshUpdate::Live { state, hints, full, frontier }` | `Event::StateChanged { inserted, full }`. `hints` are the `inserted` events since the previous update, in order; `full` is set if any of them was; `state` is a copy of `state()`; `frontier` is the latest `Event::Final`/`FinalReset` frontier |
| `MeshUpdate::Linked` followed by `Snapshot { state }` | `Event::Ready`, then at once a copy of `state()`. After a restart ircu3 sends `Ready` only once the users of the member's previous incarnation are gone from the state (its `ServerRestarted` applied), so their nicks are free again |
| final history | `Event::Final` and `Event::FinalReset` keep arriving (ircu3 turns them on for every service member). The adapter only records their frontier for `Live`'s `frontier`, a diagnostic |

- **What `StateChanged` means.** ircu3 sends at most one per call that inserted at least one event or loaded state.
  `inserted` are the events inserted in that call, in insertion order. Not each changed the state: a held, unplaced
  or foreign event waits, and apply may still refuse an applied one. Own submissions are in `state()`, with their
  `StateChanged`, before `Accepted` or `Confirmed`, so an act's `Live` reaches the core before its outcome.
- **`full`.** Clear: the state moved from the previous one exactly by applying `inserted` at the end. Set: an insert
  rewound history (an event stamped earlier arrived later, which is routine across hubs), released held events, a
  snapshot was loaded or the log rebuilt (the cases behind `FinalReset`), or the phase changed. The state may then
  differ by more than the hints.
- **Silent correction.** The core stores every `Live` state and derives module events from the old and new states
  and the hints. On a `full` update it keeps only the events the hints account for; whatever else a rewind changed
  reaches modules only through the snapshot. No `Resync` is sent for a rewind.
- **Hints decorate.** Which events exist is decided by the states; the hints only supply reasons and actors. The
  actor of a `MemberStatus` (`by`) is read from the channel mode payloads among them: `Payload::ChannelMode` and
  `OperMode` from a user (`session`), `ServiceAct::Mode` and `OpMode` (`by` is the pseudo-user of a `PseudoAct`;
  none is the server), and `P10Op::Mode` and `OpMode` (`P10Source::User` or `Server`). A change counts only if it
  happened: the member holds the letter so in the new state and did not in the old. `ClearMode` (mesh, `ServiceAct`
  or P10) clears the actors of the letters `o` and `v` it names; a `P10Op::Burst` or `ServiceAct::BurstJoin` older
  than the channel's TS clears both. A user's mode counts only if the user is a member of the channel or a
  pseudo-user of a service granted `channel.mode`; a user's `ClearMode` only if, in either state, the user's oper
  grant holds `OPMODE` network-wide or the user is a pseudo-user of a service granted `channel.clearmode`. The rules are in the crate docs of `rustworld_core::derive` ("Member status actors").
- **Before the first `Ready`**, `StateChanged` may already flow while the node catches up. The adapter drops it, and
  every `StateChanged` while not linked, because the snapshot sent after `Linked` covers it.
- **One clone per drain, at most one per 25 ms.** The changes of one runner drain are batched; the first schedules
  a flush with `RunnerHandle::call`, which clones `state()` once. A flush sooner than 25 ms
  (`LIVE_FLUSH_MIN_INTERVAL`, by the runner's monotonic time) after the previous clone sleeps out the rest in a
  spawned task and runs again; only one such flush is pending at a time, and changes meanwhile join its batch. Any
  other update (message, query, outcome, warning) flushes the batch at once first, ignoring the floor, so nothing
  overtakes the state it was produced in. The duration of every clone is logged at DEBUG `rustworld::mesh`.
- **Coalescing.** If the `updates` channel is full, consecutive buffered `Live`s merge into the first one's place:
  newest state, hints appended in order, `full` if any was, the latest frontier given. `Linked`, `Lost` and
  `Snapshot` are barriers that `Live`s do not merge across. `Message`, `Query`, `Outcome` and `Warning` updates wait
  in the same queue and are never dropped (`outbox.rs`).
- **TLS fingerprints.** ircu3's replica holds every user's TLS client certificate fingerprint
  (`State::tls_fingerprints`, rules 2) whatever the member's grant; `ServiceCore::tls_fingerprint` alone checks the
  scope, and returns an error without it. The adapter mirrors that: while the grant lacks `user.tls.fingerprint`,
  every state it hands over (`Live` and `Snapshot`) has `tls_fingerprints` cleared and every `UserTlsFingerprint`
  among the hints has its fingerprint set to `None`, so the state still moves exactly by its hints. Below rules 2
  ircu3 records none, so there is nothing to clear. A grant that gains the scope shows the fingerprints from the next
  update on (derive compares no fingerprint, so no module event marks the change). Modules read them with
  `Ctx::tls_fingerprint`, which also needs the module to be granted the scope (`member.rs` `clone_state`,
  `ctx/net.rs`).

## Messages

### Stealth names: `name@member`

`Event::Directed` arrives for a `PRIVMSG` or `NOTICE` to `<name>@<this member>` where `name` is not a pseudo-user.
It carries the sender's nick, user, host, account and TLS flag as of sending.

| `InboundMessage` field | From |
|---|---|
| `id` | A new `MessageId`. The adapter remembers `MessageId` to the sender's origin and request id |
| `from`, `from_nick`, `from_account` | `sender`, `nick`, `account` |
| `secure` | `true` |
| `target` | `InboundTarget::Stealth(n)`: the part of `name` before the `@` (and before any `%host`), case kept |
| `kind` | `MsgKind::Privmsg` or `Notice` |

`Action::DirectedReply { message, known }` calls `ServiceCore::reply_directed`. It needs no scope. `known = false`
gives the sender `401 ERR_NOSUCHNICK`. No answer within 10 s gives `402 ERR_NOSUCHSERVER`.

The core answers **at once** from its presence table, never after a module has handled the message. It answers a
`NOTICE` too: the sender's server sends no numeric for a `NOTICE`, but the reply closes its pending query. The 10 s
window runs on the sender's server, so a core stall longer than that turns every stealth message into a `402`.

### Pseudo-user and channel messages

`Event::Message { message, recipients }` carries `ircu3_node::io::Message` (origin, sequence, stamp, `from`, `target`,
`kind`, `text`, `tags`).

| `message.target` | RustWorld | `secure` |
|---|---|---|
| `MsgTarget::User(s)` | One `InboundMessage`, `InboundTarget::Pseudo(s)` | `false` |
| `MsgTarget::Directed { user, name }` (`nick@server` to a pseudo-user) | `InboundTarget::Pseudo(user)` | `true` |
| `MsgTarget::Channel(name)` | **One** `InboundMessage`, `InboundTarget::Channel(name)`, however many of our pseudo-users are in the channel | `false` |
| `MsgTarget::Broadcast` (`WALLOPS`, `$*` notices) | Dropped, logged at DEBUG on `rustworld::mesh` | |

- `Privmsg` and `Notice` map one to one. `Tagmsg`, `Wallchops`, `Wallvoices`, `Wallops` and `Wallusers` are dropped
  at DEBUG: RustWorld has no inbound `MsgKind` for them. `MsgKind::Wallchops` exists for outbound messages only
  (see the mapping below), and an inbound `WALLCHOPS` is dropped like the rest. A `TAGMSG` to `name@member` is
  therefore never answered, and its sender's server times the query out.
- `from_nick` and `from_account` are read from live state (see the limitations table). If the sender is gone, the
  message is dropped at DEBUG.

## Actions

### Mapping

Operations are `ircu3_service::types::InjectOp`. Server-sourced acts are `ServiceAct`. Mode strings and arguments are
parsed into `Vec<ModeChange>` by `mapping.rs`, which resolves nicks to `SessionId` with `ServiceCore::find_user`.
`crates/mesh-ircu3/src/dispatch.rs` is the implementation.

| RustWorld `Action` | ircu3 call | ircu3 scope (authoritative) | Outcome |
|---|---|---|---|
| `Introduce(PseudoSpec)` | `submit(InjectOp::Introduce { session, nick, ident, host, ip: spec.ip_text(), realname, account: spec.account, umodes, tls: false, invisible })`. `ip_text()` is the spec's address, else `127.0.0.1`. `+i` becomes `invisible`, `+k` becomes `chserv`, `+o` becomes `pseudo_oper` (shown as an operator, no operator grant) | `pseudo`, and `account.set` when the spec has an account (RustWorld checks the name with ircu3's `valid_account` before it submits). The nick must match the grant's `nicks`, the modes its `umodes`, and the count `max_pseudo_users` | `RequestId` |
| `Quit` | `quit(now, session, reason)` | none | `RequestId` |
| `Message` from a pseudo-user to a user | `send(now, s, MsgTarget::User(u), kind, text)` | none | at once |
| `Message` from a pseudo-user to a channel | `send(now, s, MsgTarget::Channel(casefold(c)), ..)` | none (ordinary `+n` and `+m` rules) | at once |
| `Message` of `MsgKind::Wallchops` from a pseudo-user to a channel | `send(now, s, MsgTarget::Channel(casefold(c)), MsgKind::Wallchops, text)`. Every server delivers `:<pseudo-user> NOTICE @<chan> :@ <text>` to its own channel operators that are not `+d` (`irc/src/server/delivery.rs`). At pin `6b852824` (as at `5f40bb69`) ircu3 asks neither membership nor op of the sender (`irc/src/server/service.rs` `ServiceInput::Send` checks ownership, scope and `msg_shape_ok` only) | none (`msg_shape_ok`: a `Channel` target only, `node/src/io.rs`) | at once |
| `Message` from a pseudo-user, broadcast notice | `send(.., MsgTarget::Broadcast, Notice, ..)` | `broadcast` | at once |
| `Message` from the server to a user | `send_as_server(.., MsgTarget::User(u), ..)` | `server.notice` | at once |
| `Message` from the server, broadcast | `send_as_server(.., MsgTarget::Broadcast, Notice, ..)` | `broadcast` | at once |
| `Message` from the server to a channel | `send_as_server(.., MsgTarget::Channel(casefold(c)), ..)` | `server.notice` | at once |
| `Join`, `Part` | `submit(InjectOp::Join { .. })`, `submit(InjectOp::Part { .. })` | none (ordinary rules; no ban or key override) | `RequestId` |
| `BurstJoin` | `burst_join(now, session, channel, ts, modes, op, voice)` (a `pseudo_act` of `ServiceAct::BurstJoin`; `modes` from `+` and channel flags, `k` and `l` with their arguments) | `channel.burst`; `channel.burst.ts` for a `ts` older than the channel's; `+R` also `channel.register` | `RequestId` |
| `Mode` from a pseudo-user | `submit(InjectOp::Mode { session, channel, changes })` | none as channel op, else `channel.mode`. `+R` and `-R`: `channel.register` and `channel.mode` | `RequestId` |
| `Mode` from the server | `server_act(ServiceAct::Mode { .. })` | `channel.mode`; `+R` also `channel.register` | `RequestId` |
| `OpMode` from a pseudo-user | `submit(InjectOp::OperMode { .. })` | `channel.opmode`; `+R` also `channel.register` | `RequestId` |
| `OpMode` from the server | `server_act(ServiceAct::OpMode { .. })` | same | `RequestId` |
| `ClearMode` from a pseudo-user | `submit(InjectOp::ClearMode { .. })` | `channel.clearmode` | `RequestId` |
| `ClearMode` from the server | `server_act(ServiceAct::ClearMode { .. })` | `channel.clearmode` | `RequestId` |
| `Kick` from a pseudo-user | `submit(InjectOp::Kick { .. })` | none as op, else `channel.kick`. A `+k` user is never kicked | `RequestId` |
| `Kick` from the server | `server_act(ServiceAct::Kick { channel, target, reason })` | `channel.kick`. A `+k` user is never kicked | `RequestId` |
| `Topic` from a pseudo-user | `submit(InjectOp::Topic { .. })` | none as op or member, else `channel.topic` | `RequestId` |
| `Topic` from the server | `server_act(ServiceAct::Topic { channel, text })` | `channel.topic` | `RequestId` |
| `Invite` from a pseudo-user | `submit(InjectOp::Invite { session, channel, target })` | none (own pseudo-user, ordinary rules); with `channel.invite` the pseudo-user need not be a channel operator | `RequestId` |
| `Invite` on the grant's authority | `pseudo_act(by, ServiceAct::Invite { channel, target })` | `channel.invite` | `RequestId` |
| `Invite` from the server | refused before ircu3 (`server_act` refuses it too: an invite needs a pseudo-user) | | |
| `Silence` from a pseudo-user (`Pseudo` or `PseudoAct`, the same) | `submit(InjectOp::Silence { session, changes })`, each `SilenceChange { mask, on }` as given. Applied as a local user's `SILENCE` (`core/src/silence.rs` `update`, ircu2's `apply_ban`): an addition an entry covers changes nothing, one covering entries replaces them, a removal takes every entry it covers; `~` marks an exception. The list is replicated: the sender's own server drops a silenced client's messages, and the gateway passes it to P10 as ircu2's `U`. Below rules version 3 the list holds at most `MAX_SILENCE` (25) entries and `MAX_SILENCE_LENGTH` (`25 * AVBANLEN`, 1000) bytes, and apply drops an addition past that without a refusal, so the adapter refuses the whole action before ircu3 (`silence_refusal` against the pseudo-user's list in `core.state()`: `silence list full (25 entries, 1000 bytes): <masks>`), as it does a mask that is empty or holds a space, a comma, CR, LF or NUL. From rules 3 (`rules::service_silence_uncapped`, unreleased at this pin) a service member's pseudo-user has no cap, and the adapter checks only the masks | none (`UserSilence` from an own pseudo-user is an ordinary user's act, `service.rs` `own_actor`) | `RequestId` |
| `Silence` from the server | refused before ircu3 (`a silence needs a pseudo-user, not the server`): a server has no SILENCE list | | |
| `Kill` from a pseudo-user | `submit(InjectOp::Kill { session, target, reason })` | `user.kill`. The actor must be an own pseudo-user. A `+k` user or another service's pseudo-user cannot be killed | `RequestId` |
| `Gline` from a pseudo-user | `submit(InjectOp::Gline { session, mask, reason, expire_ms, lifetime_ms, active })`. `lifetime_ms` is the action's, or `expire_ms` when it has none; `active` is passed as given | `gline`. The actor must be an own pseudo-user. `expire_ms` may not exceed the event time plus the grant's `gline_max_ms` | `RequestId` |
| `GlineRemove` from a pseudo-user | `submit(InjectOp::Gline { session, mask, reason: "", expire_ms: 0, lifetime_ms: 0, active: Some(false) })`: a deactivation | `gline`. The actor must be an own pseudo-user | `RequestId` |
| `Jupe` from a pseudo-user | `submit(InjectOp::Jupe { session, server, reason, expire_ms, active: true })` | `jupe`. The actor must be an own pseudo-user | `RequestId` |
| `Unjupe` from a pseudo-user | `submit(InjectOp::Jupe { session, server, reason: "", expire_ms: 0, active: false })` | `jupe`. The actor must be an own pseudo-user | `RequestId` |
| `Kill` from the server | `server_act(ServiceAct::Kill { target, reason })` | `user.kill`. A `+k` user or another service's pseudo-user cannot be killed | `RequestId` |
| `Gline` from the server | `server_act(ServiceAct::Gline { mask, reason, expire_ms, lifetime_ms, active })`, the fields as for a pseudo-user | `gline`, within `gline_max_ms` | `RequestId` |
| `GlineRemove` from the server | `server_act(ServiceAct::Gline { mask, reason: "", expire_ms: 0, lifetime_ms: 0, active: Some(false) })`: a deactivation | `gline` | `RequestId` |
| `Jupe` from the server | `server_act(ServiceAct::Jupe { server, reason, expire_ms, active: true })` | `jupe` | `RequestId` |
| `Unjupe` from the server | `server_act(ServiceAct::Jupe { server, reason: "", expire_ms: 0, active: false })` | `jupe` | `RequestId` |
| `Wallops` from a pseudo-user | `send(.., MsgTarget::Broadcast, MsgKind::Wallops, ..)` | `wallops` | at once |
| `Wallops` from the server | `send_as_server(.., MsgTarget::Broadcast, MsgKind::Wallops, ..)` | `wallops` | at once |
| `AccountSet` | `submit(InjectOp::Account { session: target, account, id, flags })`. No actor | `account.set`. Set once, never renamed | `RequestId` |
| `UserOpMode` (from the server) | `set_user_opmode(now, target, mode, class)`, i.e. `server_act(ServiceAct::UserOpMode { target, mode, class })`. `Oper { class }` becomes `p10::UserOpMode::Oper` with that class (`None`: the grant's first); `Deoper` and `HideHost` map one to one with no class | `user.opmode`. `Oper` gives a class of the grant's `oper_classes` (an `OperGrant::ServiceMember { class, by }`, network-wide); a later `Oper` re-classes a grant this member gave, any other operator keeps the grant it has. `Deoper` removes any operator grant. `HideHost` sets `+x` on a user with an account. Refused for a P10 user, for an own pseudo-user and for a class the grant does not list or the config does not define (`operator class not granted`) | `RequestId` |
| `CheckReply` | `reply_check(now, from, key, reply)` | `query.answer` | at once |
| `DirectedReply` | `reply_directed(now, from, id, known)` | none | at once |
| `AccountLookup` | `account_lookup(now, name)` | `account.lookup` | at once; then one `MeshUpdate::Answer` (see [Questions](#questions)) |
| `XQuery` | `xquery(now, target, routing, query)` | `query.xquery` | at once; then `MeshUpdate::Answer`s (see [Questions](#questions)) |

Notes:

- **Every action can come from the server.** Each act a pseudo-user can do has a server-sourced form (`ServiceAct`
  or `send_as_server`), so a stealth module needs no pseudo-user. The server form needs the named scope even where a
  pseudo-user, as a channel operator or member, would need none.
- **G-line times are absolute wall-clock milliseconds.** Without a `lifetime_ms` the adapter passes `expire_ms` as
  `lifetime_ms` too.
- **Removing a G-line deactivates it.** As with ircu2's `GLINE -mask` for a global G-line, the record stays, inactive,
  until its expiry and is then forgotten; there is no operation that deletes it. An expiry and lifetime of 0 and an
  empty reason mean "not given" to ircu3's G-line modify, so only the activity changes. For a mask with no G-line
  nothing is created and the removal has no effect. The adapter does not refuse that case: a G-line set moments
  earlier on another server may not be in the live state yet, and a rewind may still change it.
- **An unjupe deactivates.** ircu3 changes only the activity of an existing jupe, keeping its reason and expiry. For a
  server with no jupe nothing is created and the unjupe has no effect: from a pseudo-user the expiry of 0 is out of
  range, and ircu3 ignores a server's deactivation of a server without a live jupe.
- **Server acts and server messages have no session.** Clients see the member's server name as the source, and a ban
  set this way names the server as setter. Every receiving node checks them against the grant in its own state.
- **`ServiceCore::introduce` is not used.** It picks its own session and drops the `RequestId`, but RustWorld fixes the
  session beforehand (`MeshCommand::NewSession`) and needs the `RequestId` for the outcome.

### Off-log calls

`send`, `send_as_server`, `reply_check` and `reply_directed` return `Result<(), SubmitError>` with no `RequestId`.
Messages and query replies are not log events, so the adapter reports `Outcome::Confirmed` at once on `Ok(())` and
`Refused(err.to_string())` on `Err`.

### Questions

`AccountLookup` and `XQuery` ask the network something (`crates/mesh-ircu3/src/member/asked.rs`). ircu3 returns a
`RequestId` at once; the adapter reports `Confirmed` then, keeps `RequestId` to `ActionId` (at most 4096 open, the
oldest forgotten) and maps the answers:

| ircu3 | RustWorld |
|---|---|
| `Event::AccountLookup { request, result }` | `MeshUpdate::Answer { id, answer: Answer::Account(result) }`: `Found { name, id }`, `NotFound` or `Unavailable(reason)`. The entry is dropped |
| `Event::XReply { request, from, text, .. }` | `MeshUpdate::Answer { id, answer: Answer::XReply { from, text } }`, one per line; the entry stays |
| `Event::XQueryFailed { request, reason, .. }` | `MeshUpdate::Answer { id, answer: Answer::XQueryFailed { reason } }`. The entry is dropped |
| `MeshCommand::XQueryDone { id }` | `xquery_done(now, request)`; the entry is dropped (an unknown id is ignored) |
| `Event::XQuery { from, routing, query }` | Logged at DEBUG and not answered: RustWorld answers no `XQUERY` (the asker's query expires) |

The core sends `XQueryDone` once the asker of an `XQuery` is gone (its reply channel closed, checked every second), so
an answered query is closed within a second; ircu3 would otherwise expire it after 10 minutes without a line. The
routing is `rw<ActionId>`, unique among the member's open queries.

### Outcomes

| ircu3 | `Outcome` |
|---|---|
| `Err(SubmitError::NotReady)` from any call | No outcome yet: the adapter holds the action and dispatches it again on `Event::Ready` and on every 1 s tick, in submission order, until the outcome deadline 10 s after the first submission (then `TimedOut`) |
| `Err(Scope(s))` or `Err(Refused(reason))` from any call | `Refused(err.to_string())` at once (`"missing scope <s>"`, `"refused: service: <why>"`) |
| `Ok(RequestId)` | Pending, stored as `RequestId` to `ActionId` with a deadline 10 s ahead |
| `Event::Accepted { request }` | No outcome yet: the event exists |
| `Event::Confirmed { request }` | `Confirmed`: the event reached at least one other node (a peer acknowledged it, or a `Merge` by another member took it in). ircu3 sends exactly one per submission |
| `Event::Unconfirmed { request }` | No outcome: logged at INFO (DEBUG if the request is no longer pending). No other node acknowledged the event within ircu3's ack timeout (2 s); `Confirmed` still follows once one does |
| `Event::Refused { request, reason }` | `Refused(reason)` |
| none of these within 10 s | `TimedOut` |
| `Ok(())` from an off-log call | `Confirmed` at once |

- The live state is the truth. Each node re-checks the grant at the event's position in the log, so an event ordered
  earlier can turn an accepted action into a no-op, or a later rewind undo its effect, and nothing reports that (see
  the limitations table).
- An isolated member with no hub links still gets `Accepted`, then `Unconfirmed` after 2 s, but no `Confirmed`, so
  its actions report `TimedOut`. The events still exist and propagate when links return.
- `SubmitError::NotReady` is not a refusal. ircu3 answers it while the node is not ready, while the applied config
  does not make the member a service member, and, after a restart, until the previous incarnation's pseudo-users are
  removed. A held action that ircu3 takes before its deadline reports its outcome as usual.

## Scopes

RustWorld uses ircu3's scope names verbatim, with no mapping table. The 27 names are listed in
[modules.md](modules.md#scopes) and come from ircu3's `Scope::name()`. Parsing a scope name (an old `scopes` key of a
`[[module]]` entry) uses `Scope::from_name`.

**Reading the grant.** `ServiceCore::grant()` returns the member's `ServiceGrant`: `scopes`, `nicks`,
`max_pseudo_users`, `umodes`, `gline_max_ms` and `oper_classes` (the operator classes `user.opmode`'s `Oper` may give,
the first the default; below rules version 2 ircu3's config check requires at least one with that scope, from rules 2
it may be empty and then `Oper` is refused). It reads the live state's network config. On `Ready` the adapter logs
the grant at INFO and, at WARN, every module scope the grant lacks. Grant changes arrive as `Payload::NetworkConfig`
hints of `Event::StateChanged`, and the adapter repeats the check after each `Live` it sends.

**Two checks, then a third.** The core checks each module's declared scopes with `Action::required_scope_name()` and
`extra_scope_names()` before submitting. ircu3 checks the grant again when the call is made, and every node checks it
once more on apply. RustWorld's local check is deliberately coarser where ircu3's depends on state:

| `Action` | RustWorld local check | ircu3's finer check |
|---|---|---|
| `Introduce` | `pseudo` | `pseudo`, `nicks`, `umodes`, `max_pseudo_users` (and `account.set` if an account is given) |
| `Quit`, `Join`, `Part` | `pseudo` | none (own pseudo-user only) |
| `Kick` | `pseudo` | `channel.kick` when the actor is not op |
| `Topic` | `pseudo` | `channel.topic` when the actor is not op or member |
| `Mode` from a pseudo-user | `pseudo` | `channel.mode` when the actor is not op; `+R` needs `channel.register` too |
| `Message` from a pseudo-user, broadcast | `pseudo` | `broadcast` |
| `Message` of `MsgKind::Wallchops` | `pseudo`; refused (`ScopeError::WallchopsShape`) from the server or to a user or a broadcast | a `Channel` target only (`msg_shape_ok`); a server's is refused (`server_send_scope`) |
| `Mode`, `OpMode`, `ClearMode` from the server | the named scope (plus `channel.register` on `R`) | same |
| `Message` from the server | `server.notice` (to a user or a channel) or `broadcast` | same |
| `Wallops` | `wallops` | same |
| `Invite` from a pseudo-user | `pseudo` | none (own pseudo-user only) |
| `Silence` | `pseudo`; refused (`ScopeError::ServerSilence`) from the server | none (own pseudo-user only); the list's cap, which the adapter checks (see the mapping) |
| `Kick`, `Topic` from the server; `Kick`, `Topic`, `Invite` on the grant's authority | `channel.kick`, `channel.topic`, `channel.invite` | same (a `+k` user is never kicked) |
| `Kill` | `user.kill` | plus own actor (from a pseudo-user) and protected targets |
| `Gline`, `GlineRemove` | `gline` | plus own actor (from a pseudo-user) and the `gline_max_ms` cap |
| `Jupe`, `Unjupe` | `jupe` | plus own actor (from a pseudo-user) |
| `AccountSet` | `account.set` | same |
| `UserOpMode` | `user.opmode` | plus not a P10 user, not an own pseudo-user, and for `Oper` a class of the grant's `oper_classes` the config defines |
| `CheckReply` | `query.answer` | same |
| `AccountLookup` | `account.lookup` | same |
| `XQuery` | `query.xquery` | same, plus a known, linked `target` and a free routing |
| `DirectedReply` | none | none |

`user.mode` has no RustWorld `Action`. `channel.ts` and `user.tls.fingerprint` (rules 2) are recognised in grants, but
no `Action` needs them yet. `user.tls.fingerprint` is for reading: the adapter hands the core users' TLS fingerprints
only while the grant holds it (see **TLS fingerprints** under [Live state](#live-state)). `sasl.answer` is refused (next section). `sline` is reserved: it makes a member
the network's spam filter (`Event::Spam`, `ServiceCore::reply_spam`), which RustWorld is not; no `Action` needs it.

## Registration checks and SASL

| ircu3 | RustWorld |
|---|---|
| `Event::Check { from, key, query }` | `MeshUpdate::Query(InboundQuery { id: new QueryId, from, kind: QueryKind::Check { key, query } })`. The adapter remembers `QueryId` to `(from, key)` |
| `Event::CheckDone { from, key, disconnect }` | `InboundQuery { id: the stored QueryId, kind: CheckDone { key, disconnect } }`. The entry is dropped |
| `Action::CheckReply { query, reply }` | `reply_check(now, from, key, reply)`. Needs `query.answer`. Grammar: `OK [text]`, `NO <reason>`, `MORE <text>`, `AGAIN <text>`. Off-log, so confirmed at once |

A check reaches RustWorld when a `[[registration.check]]` of the signed config names the member, and only while the
grant holds `query.answer`. If the member is unreachable, the check's `on_unreachable` decides. RustWorld handles the
`dronecheck` kind only, the check iauthd-c runs for ccontrol's connection limits: the core parses its line
(`CHECK <nick> <user> <ip> <host> [<certfp>] <account|*> :<realname>`, the fingerprint only for a client with a TLS
certificate) into a `RegCheck`. As GNUWorld does for iauthd (`ddd.cc` 1968-2010), the account may be left out
(`... <host> :<realname>`, older iauthd senders, relayed from P10 servers: no account), and a line with no ` :` takes
the rest after the host as the real name. Other kinds are not for RustWorld: a `verify` check (`VERIFY …`), a `custom` kind's
own template, or any line it cannot parse, is answered `OK` by the core (fail-open) with a WARN, so a network that
routes one to the member by mistake never holds registrations on it.

**SASL is refused.** If the grant has `sasl.answer`, RustWorld stops with the error
`sasl.answer is not supported by RustWorld`:

- SASL query frames are relayed hop by hop and every member on the path can read them, so a PLAIN password would cross
  the members between the asking server and the service. ircu3 does not yet route queries to their target only.
- Multi-round SASL is not implemented in ircu3 either.

The grant is only known once the signed config has applied, so the check runs at `Event::Ready` and again on each
`Payload::NetworkConfig` hint. On failure the adapter sends `MeshUpdate::Lost { reason }` and stops the runner. If an
`Event::Sasl` or `SaslAbort` arrives anyway, it is logged at WARN and ignored; the asking server answers `904` after
its 10 s timeout and fails closed.

**Spam filter events are ignored.** ircu3 sends `Event::Spam` and `Event::SpamDone` only to the member holding
`sline`, and only that member may answer (`reply_spam`). RustWorld never holds it; should either event arrive, it is
logged at DEBUG and ignored, and the asking server's hold timeout decides the held message.

## Hot upgrade

RustWorld replaces its process without the network seeing the services leave (see
[hot-upgrade.md](hot-upgrade.md#hot-upgrade) for operating it and `crates/rustworld/src/upgrade/mod.rs` for the
protocol). On the ircu3 side it uses:

| Step | ircu3 call | Where |
|---|---|---|
| Stop the runner | The commands the core queued before its freeze are handed to the runner first; then `RunnerHandle::stop()`, and `run` returns the `Member`, from which the adapter takes the `ServiceCore` | `Ircu3Status::freeze` (driver task) |
| Freeze | `ServiceCore::freeze(self, now)` with the runner's clock: the node state, request and session counters, peer addresses, the live-events flag, the links that were up, the submissions not yet confirmed, the clock and the pending timers | same |
| Serialize | `Frozen::to_bytes()`; the new process reads it with `Frozen::from_bytes()` | `FrozenMember` |
| Restore | `let clock = frozen.resume_clock(); ServiceCore::restore(frozen, node, clock.now())` on the freshly loaded `[member]` and network config: same incarnation, so the pseudo-users stay; every frozen link is reported down; another identity is refused | `Prepared::restore` (new process), `Ircu3Status::resume` (rollback) |
| Run again | `Runner::with_clock(core, connector, clock)`: the monotonic time goes on from the freeze, advanced by the wall time since, so the carried timers fire when due. `Event::Ready` comes again, and the adapter sends `Linked` and a `Snapshot` | `Restored::start`, `Ircu3Status::resume` |

The **MeshHandle channels stay open across a freeze**: the driver task owns them and the runner comes and goes. That is
what makes the rollback cheap: the old process restores its own member in place, from its own `Frozen`, on the same
channels, and keeps the adapter's state (submissions awaiting their outcome, held actions, open directed messages and
checks). The core is told `Lost` first (the member has no link until it has redialled) and reseeds on the next
`Ready`. A new process starts with a fresh adapter: outcomes of submissions in flight at the freeze never arrive there,
and directed messages and registration checks open at the freeze are not answered (their senders time out).

A freeze that fails once the runner has stopped (the runner task failed, or `ServiceCore::freeze` returned an error)
leaves no member to restore: the driver tells the core `Lost`, drops the commands it was holding for a resume, and
stops, closing the update channel; `Ircu3Status::resume` then fails. RustWorld treats that, and a member freeze that
does not finish within `[upgrade] max_freeze_ms`, as fatal: the old process shuts down instead of rolling back.

- **No link handover.** ircu3 has no library for passing link fds or kTLS state. The member's links drop at the freeze;
  the restored member redials its hubs once the new process has committed, and must relink within the peers'
  reachability timeout (`DEFAULT_REACHABILITY_TIMEOUT_MS`, 2 s), or the network sees a services split: the pseudo-users
  quit on the other side and return when it heals. The runner dials at once on start and retries after `REDIAL_MS`
  (1 s), so one failed attempt uses half the budget. Only the API's listening socket crosses the process boundary, by
  `ircu3_platform::send_fds`; RustWorld keeps `unsafe_code = "forbid"`, and every descriptor call (`spawn_with_fd`,
  `take_inherited_fd`, `send_fds`/`recv_fds`, `pidfd_wait`, `sd_notify`) is `ircu3-platform`'s. It has no
  `fexecve`/`O_PATH` start nor a pidfd kept from start, so the upgrade binary is checked by path and then started by
  that path, and the new process opens its predecessor's pidfd by pid only when it needs it (see `upgrade/process.rs`).
- **A restored member is ready before it has a link.** Its node state says ready, so ircu3 sends `Event::Ready` at
  once after `restore`, before the runner has redialled a hub. The adapter then holds `Linked` and the `Snapshot` back
  until a hub link is up and the member is ready (checked on every link-up and every batch of link bytes), so the core
  never sees a `Linked` that the link watch takes back a second later, and nothing is submitted into a member with no
  link: ircu3 does not retransmit messages, so one sent then would be lost.
- **A stopped core cannot be rerun directly.** `RunnerHandle::stop` ends `run` without reporting `link_down` for the
  live links, and a new `Runner` numbers links from 1 again; so even the rollback goes through `freeze` and `restore`.

## Responsiveness

- **RustWorld counts in every member's watermark W like a zero-vote leaf.** Its acks bound W, so a stalled RustWorld
  delays finality network-wide. A dead or wedged service is excluded by the buffer-limit `Exclude` like a dead leaf.
- **The mesh task never waits on the core or on modules.**
  - `on_event` and `call` closures are synchronous. They do only `try_send` into the bounded `updates` channel
    (capacity 4096), push to the overflow queue and update maps. They never `.await` the core.
  - The core never waits on modules: each has a bounded inbox, and a full inbox means a drop and a later resync.
  - The one O(state) cost on the mesh task is cloning `state()` for each `Live` or `Snapshot`. Changes of one runner
    drain are batched and cloned once, clones at least 25 ms apart (see [Live state](#live-state)). Any other update
    flushes the batch first, ignoring that floor, so under a burst of messages interleaved with state changes this
    degrades to one clone per change.
- **Upgrade RustWorld before the hubs.** Rules activation never waits for a service: the common version is the minimum
  over non-service members, and a service built for an older rules version halts on the activated one.
- **Latency.** Events reach RustWorld as soon as its hub relays them, plus the clone-rate floor of at most 25 ms. The
  final frontier, a diagnostic, trails by about one beacon interval (`DEFAULT_HEARTBEAT_INTERVAL_MS`, 500 ms). After
  30 s without activity the beacon backs off to 2 s until activity resumes. During split detection the delay can
  reach about 6 s. The beacon interval is a node config value and W depends on every member's beacons, so shortening
  it is a network config change, not a RustWorld one.

## Rules versions

ircu3 has released rules versions 1 and 2 (the changes of 2 are in [the pin's section](#changes-from-ircu3-16b9b068-to-1d128923)).
A higher, unreleased version exists only when ircu3 is preparing one, and only `allow_unreleased_rules` (test networks
only) lets a member advertise it. The network activates a version by itself once every server advertises it; service
members do not count, so RustWorld never holds activation back. Readiness does not depend on a rules
version: `ServiceCore::is_ready()` is `node().ready() && is_service()`, and no user of an earlier incarnation of the
member is left in the state. The adapter never names a rules number; outside the adapter only `rustworld grant` does
(`MemberConfig::highest_rules_version`, for the `user.opmode` warning). When
`[member].max_rules_version` is unset it uses `runnable_max_rules()`. A member that cannot run the version the network
activates halts.

If a linked member never becomes ready, the usual cause is a missing `[[service]]` grant for it in the applied signed
config. ircu3 says nothing about this, so the adapter logs a WARN 30 s after the first hub link
(`workarounds::ready_check`).

The adapter never encodes or signs a network config; it only reads `State::network`. Its tests sign one with
`NetConfig::sign`.

## Changes from ircu3 `7516063` to `a82a832`

What moved in the service API and the replicated state between the two pins, and how RustWorld follows.

| ircu3 change | RustWorld |
|---|---|
| Mesh protocol 2 became 4 (`ircu3_node::frame::PROTOCOL_VERSION`). A peer whose preamble names no version this build speaks is refused | RustWorld links only to networks of ircu3 `a82a832` or later ([operating.md](operating.md#joining-a-real-ircu3-network)) |
| A gateway member role (`NetRole::Gateway`) hosts the P10 border; the check that a service member is not the P10 border is gone | Server lists name the role `gateway` (`NetIndex`, `mod.debug`) |
| New log payloads: `HydraIntroduce` (a user introduced as a Hydra session in one event), `P10HandoffDone` (a passed P10 handoff fence lifted) and `Netsplit` (the end of a soft split) | The live-update footprint admits the user's events for `HydraIntroduce` and everything for `P10HandoffDone` and `Netsplit`. None is a service act |
| Soft split: a `Partition` keeps the users of the servers it cut off as soft users (`State::soft_split`, `State::soft_kills`) until a `Netsplit` removes them or a `Merge` settles them | Their quits reach modules when the `Netsplit` applies, not at the `Partition`; after a heal before the `Netsplit` there are none |
| `InjectOp::Introduce` has a `hydra` field (an attach token's hash) | Pseudo-users are introduced with `hydra: None` |
| Every submission gets exactly one `Event::Confirmed`, also when a `Merge` by another member takes its event in; `Event::Unconfirmed` reports an ack timeout (2 s) | `Confirmed` is the outcome; `Unconfirmed` is logged, not an outcome ([Outcomes](#outcomes)) |
| After a restart `Event::Ready` waits until the previous incarnation's users are gone; meanwhile calls answer `SubmitError::NotReady` | `NotReady` holds the action for a retry instead of refusing it ([Outcomes](#outcomes)) |
| Remote oper: `Scope::UserOpmode` (`user.opmode`), `ServiceGrant::oper_class`, `ServiceAct::UserOpMode`, `ServiceCore::set_user_opmode` | `Action::UserOpMode` and the `user.opmode` scope ([Mapping](#mapping)) |
| `ServiceCore::freeze(self, now)`; `Frozen` carries the clock and the pending timers; `Frozen::resume_clock`, `Clock::with_origin` | Used by hot upgrade ([Hot upgrade](#hot-upgrade)) |
| A first signed network config may have any version from 1 | Nothing to do: the adapter never proposes a config |

## Changes from ircu3 `a82a832` to `e2b7d8f`

| ircu3 change | RustWorld |
|---|---|
| Per-act operator class: `ServiceGrant::oper_classes: Vec<String>` replaces `oper_class` (the first is the default; each must be a class of the config; `user.opmode` needs at least one; `ServiceGrant::oper_class_for`). `ServiceAct::UserOpMode` and `ServiceCore::set_user_opmode` take `class: Option<String>` | `UserOpMode::Oper { class }` is passed through instead of refused locally ([Mapping](#mapping)); mod.ccontrol's `auto_op` names a class per oper level. `mod.debug`'s `NETCONFIG scopes` shows `oper_classes` |
| A user `OPMODE +o` gives `OperGrant::ServiceMember { class, by }`; a later `+o` of the same member re-classes it, any other grant is kept; `-o` of any member removes any grant | The fake mesh applies the same rules. mod.ccontrol tells its own grants from others' by `by` |
| New refusals: `Refusal::OperClass` is now `operator class not granted` (a class the grant does not list, or the config does not define); a class with `Deoper` or `HideHost` is `Refusal::Malformed` | Outcomes carry the text (`refused: service: operator class not granted`); RustWorld's `UserOpMode` carries a class on `Oper` only, so `Malformed` cannot arise |
| A message whose sender quits (or whose recipient leaves) in the same batch is delivered (`Node::at_release`) | A temporary pseudo-user's quit follows its lines at once; the 2 s delay is gone ([modules.md](modules.md)) |
| The replicated state carries every mesh user's P10 numnick (`State::numnicks`, part of the state hash); new config checks for the P10 numerics of members and the Hydra server | Nothing to map. The state encoding differs from builds before it, so a member must run the same ircu3 commit as its network ([operating.md](operating.md#joining-a-real-ircu3-network)) |
| The harness can route the `verify` and `dronecheck` registration checks to the service member (`IRCU3_SERVICE_CHECKS`) and set the grant's `umodes` and `oper_classes` (`IRCU3_SERVICE_UMODES`, `IRCU3_SERVICE_OPER_CLASS`) | The registration-check API (`Event::Check`, `Event::CheckDone`, `reply_check`) is unchanged. The core now parses the certificate fingerprint ircu3 puts before the account for a client with a TLS certificate (such lines were answered `OK` unparsed before). `VERIFY` lines (the `verify` kind) are not ccontrol's and are still answered `OK` by the core. The milestone runs against a network that routes `dronecheck` to the member and expects a real refusal at registration |
| Unchanged: the service events, `ServiceCore::freeze(now)`, `Frozen` and its codec, and mesh protocol 4 | Nothing to do |

## Changes from ircu3 `e2b7d8f` to `33ad769`

| ircu3 change | RustWorld |
|---|---|
| A pseudo-user may be introduced `+o`: `UserModes::pseudo_oper`, allowed when the grant's `umodes` lists `o` (`GRANTABLE_UMODES` is `oiwdkgRxIc`), else refused (`service: user mode not granted`). Every server shows it as an operator (`User::shows_oper`); it has no operator grant and no privilege | The adapter sets `pseudo_oper` for `o` in a `PseudoSpec`'s `umodes` instead of dropping it; the fake mesh does the same. `rustworld grant` puts `o` in the grant's `umodes` without a warning |
| `ServiceAct` acts by a pseudo-user: `Payload::ServiceAct` and `InjectOp::ServiceAct` carry `by: Option<SessionId>`; `ServiceCore::pseudo_act(now, by, act)` submits one | Not used: RustWorld's server-sourced acts go through `server_act` (`by: None`) |
| New scope `channel.join` (`Scope::ChannelJoin`): a pseudo-user's `JOIN` of an existing channel skips bans, `+i`, `+k`, `+l`, `+r` and `+Z` | Known by name (`Scope::ChannelJoin`); no module requests it |
| A pseudo-user that creates a channel by joining it gets ops | Nothing to map |
| The encoding of `UserModes` (one more byte) and of `ServiceAct` changed | Hot upgrade and handover across this pin are not supported: restart RustWorld cold when moving to it |
| Unchanged: the service events, `ServiceCore::freeze(now)`, `Frozen` and its codec, and mesh protocol 4 | Nothing to do |

## Changes from ircu3 `64cf5513` to `889ee330`

| ircu3 change | RustWorld |
|---|---|
| `server_act` refuses `ServiceAct::Invite` (`service: an invite needs a pseudo-user (by)`): an invite comes from a user, as ircu2's `ms_invite` has it, so a server's never reached P10 users. A pseudo-user's invite (`pseudo_act` or its own `INVITE`) reaches P10 users as that user's `I` | The core refuses `Invite` with `Source::Server` whatever the grant (`ScopeError::ServerInvite`); the adapter and the fake mesh refuse it too. mod.ccontrol's INVITE comes from its pseudo-user only, and answers that it cannot invite while that is off the network |
| `RunnerHandle::shutdown()` and `Host::shutdown`: a member that leaves says goodbye on its links (`Frame::Bye`, 500 ms to carry it), so its neighbours split it off at once; `stop()` stays silent, for a hot upgrade | The adapter's `Member` forwards `Host::shutdown` to `ServiceCore::shutdown`; `MeshCommand::Shutdown`, the command channel closing and a refused grant shut the runner down with the goodbye, the freeze still stops it silently. The daemon waits up to 3 s for the backend to stop before it exits (`Ircu3Status::stopped`) |
| A P10 border acknowledges a mesh kick of a mesh user with its `PART`; a stranded server rejoins through peers outside its branch's side | Nothing to map |

## Changes from ircu3 `889ee330` to `bc4c412a`

| ircu3 change | RustWorld |
|---|---|
| Service burst join: `ServiceCore::burst_join` (`ServiceAct::BurstJoin`, through `pseudo_act`), scopes `channel.burst` and `channel.burst.ts`. A pseudo-user enters a channel as a `BURST` member (ircu2 `m_burst` rules); P10 sees it in the member's burst before its `EB`, afterwards as `J` and a server `M +o`. Rules v1's encoding changes: every server runs this build | `Action::BurstJoin` and `Scope::ChannelBurst`/`ChannelBurstTs`. The core burst-joins every pseudo-user's configured channels (`Presence::Pseudo { join }`: opped by default; mod.ccontrol adds `oper_channel_modes`, GNUWorld's `operchanmodes`) and falls back to a plain `Join` when refused. `rustworld grant` asks for `channel.burst` for every pseudo-user with channels |
| `Host::shutdown` has no default | The adapter's `Member` already implements it |

## Changes from ircu3 `bc4c412a` to `22a02ee7`

| ircu3 change | RustWorld |
|---|---|
| `XQUERY`/`XREPLY` for service members (ircu2's `m_xquery.c`/`m_xreply.c`): `ServiceCore::xquery`, `xquery_done` and `xreply`, events `XQuery`, `XReply` and `XQueryFailed`; a P10 server is asked through the border (`XQ`/`XR`), another service member over the mesh. Sending needs the new scope `query.xquery` (bit 23); answering needs none | `Action::XQuery`, `MeshUpdate::Answer` (`Answer::XReply`, `Answer::XQueryFailed`), `MeshCommand::XQueryDone` and `Scope::QueryXquery` ([Questions](#questions)). `Ctx::account_id` asks the channel service (`[member] channel_service`) `ISUSER +<account>` with it. RustWorld answers no `XQUERY` (`Event::XQuery` is logged at DEBUG) |
| `ServiceCore::account_lookup`: an account's name and ID from the network's policy backend (cservice-api's `GET /irc/v1/account/{name}`), through a linked member with `[policy]`; answered by `Event::AccountLookup` (`Found`, `NotFound`, `Unavailable`). New scope `account.lookup` (bit 24) | `Action::AccountLookup`, `Answer::Account` and `Scope::AccountLookup`. `Ctx::account_id` asks it first for an account nobody is logged in to; mod.ccontrol's ADDUSER uses that. `rustworld grant` asks for both scopes for mod.ccontrol |
| Scope bits 23 and 24 are appended to rules version 1 (a cold restart of the network) | Nothing to map |

## Changes from ircu3 `22a02ee7` to `8902fcec`

| ircu3 change | RustWorld |
|---|---|
| A nick collision kills as ircu2's `ms_nick` does; the guest-nick rename is gone. Same second: both users are killed; otherwise the newer when user name or IP differ, the older when they match. Rules v1's encoding changes (a cold restart of the network) | The introduction still checks the live state first and refuses a nick in use, so the module fails with that reason (no fallback nick); on `Ready` it still checks `pseudo_users()` before introducing again. Only a race (two introductions in flight, or a remote user taking the nick in the same beacon) now ends in a kill instead of a guest nick |
| Account flags (ircu2 `acc_flags`) are carried: `UserIntroduce` and `HydraIntroduce` gain `account_flags`, `InjectOp::Introduce` gains `account_id` and `account_flags`, the policy backend's `set.account.flags` is optional and a SASL reply may be `OK name:id:flags` | The live state is ircu3's, so `account_meta.flags` arrives with nothing to map. Pseudo-users are introduced with `account_id: 0` and `account_flags: 0`, as before |

## Changes from ircu3 `1d128923` to `6b852824`

| ircu3 change | Effect on RustWorld | Code |
|---|---|---|
| Rules version 3, unreleased (`rules::UNRELEASED_MAX_RULES = 3`, advertised only under `allow_unreleased_rules`): a service member's pseudo-user has no SILENCE entry or byte cap (`rules::SERVICE_SILENCE_UNCAPPED_RULES`, `rules::service_silence_uncapped`, `silence::update_remote`), as ircu2 checks them only for its own users. No service API change | The adapter's `silence_op` passes `uncapped` to `silence_refusal` at the state's rules version, so from rules 3 only the masks are checked. mod.cservice keeps its local drop as a backstop | `rustworld-mesh` `types.rs`, `mesh-ircu3` `dispatch.rs` |
| P10 gateway, heal and checkpoint fixes (a `JOIN 0`'s P10 step, channel changes after a kill, growth checkpoints, a snapshot moving a gateway to another branch, message order on a hot reload). No service API, protocol or encoding change | None | |

## Changes from ircu3 `16b9b068` to `1d128923`

| ircu3 change | Effect on RustWorld | Code |
|---|---|---|
| Mesh protocol 1 retired: the build speaks protocols 2 and 3 only, so it cannot link to a member that speaks only 1 (any build before `5f40bb69`'s successor `16b9b068`). No change to the service API | None in code. The network must run `16b9b068` or later before RustWorld moves to this pin; operating.md says so | |
| Rules version 2 released (`rules::SUPPORTED_MAX_RULES = 2`, advertised by default). The network activates it by itself, one-way, once every server advertises it; service members do not count and a service member that does not support the active version halts, so services are upgraded first. On rules 1 nothing changes on the wire or in the encodings | A member with no `max_rules_version` now runs up to 2 (`NodeConfig::runnable_max_rules`, unchanged code). `MemberConfig::highest_rules_version` gives that version to `rustworld grant` | `config/member.rs` |
| Rules 2: users' TLS client certificate fingerprints are replicated (`Payload::UserTlsFingerprint`, event 47; `State::tls_fingerprints`; `P10Op::TlsFingerprint`), readable by a service member through `ServiceCore::tls_fingerprint(session)` with the new scope `user.tls.fingerprint` (bit 26). `InjectOp::Introduce` gains `tls_fingerprint`, refused from a service member; new `InjectOp::TlsFingerprint` | `Scope::UserTlsFingerprint` is recognised in a grant and in a module's `scopes`; the fingerprints reach the core's state only while the grant holds it, and modules read them with `Ctx::tls_fingerprint` (ccontrol's WHOIS). Pseudo-users are introduced with `tls_fingerprint: None`. The live-update footprint admits the user of a `UserTlsFingerprint` hint (derive compares no fingerprint, so it adds nothing) | `scope.rs`, `footprint.rs`, `workarounds::introduce_op` |
| Rules 2: `ServiceAct::ModeTs` and `OpModeTs { channel, changes, ts }`, a service's `MODE`/`OPMODE` with the channel's timestamp (GNUWorld's `Mode(chan, modes, channelTS)`): an older `ts` becomes the channel's without a wipe, an equal one applies, a newer one is refused (`Refusal::NewerTs`), 0 is a plain `Mode`. A non-zero `ts` needs the new scope `channel.ts` (bit 25) with `channel.mode`/`channel.opmode`; below rules 2 the act is refused (`Refusal::Rules`). Shown to clients as `Mode`/`OpMode` | `Scope::ChannelTs` is recognised; RustWorld submits neither act yet. Another member's `ModeTs`/`OpModeTs` is classified as its `Mode`/`OpMode` is: it widens the footprint to the channel and credits its op and voice changes to the pseudo-user (or the server) as `MemberStatus::by` | `scope.rs`, `footprint.rs`, `derive/hints.rs` |
| Rules 2: a heal compares channel timestamps in whole seconds (`rules::channel_ts_in_seconds`), as ircu2's `BURST`; the gateway sends a channel TS lowered outside a net junction as a `MODE` with the timestamp instead of a `BURST` | None: apply-side; the live state arrives already merged | |
| Rules 2: a `[[service]]` grant with `user.opmode` may list no `oper_classes` (`rules::OPMODE_WITHOUT_CLASS_RULES = 2`, `rules::opmode_without_class`): `HideHost` and `Deoper` are allowed, `Oper` is refused (`Refusal::OperClass`, "service: operator class not granted"). On rules 1 a signed config with such a grant is refused, as before. `service::check_all(config, rules_version)` and `NetConfig::check_at(rules_version)` check it at a version; `NetConfig::check` is `check_at(INITIAL_RULES)` | `grant::merge` takes the rules version and warns about a module that needs `user.opmode` but names no operator class only below rules 2; `rustworld grant` passes the member's highest version (`MemberConfig::highest_rules_version`). mod.ccontrol's auto_op stays inert on a grant without classes, since it gives `+o`. The fake mesh already refused only `Oper` without a class | `grant.rs`, `rustworld/src/grant.rs` |
| `netconfig::accepts`, `accepts_signed`, `verify_chain`, `verify_chain_rooted`, `merge_chains` and `merge_configs` take a trailing `rules_version: u16`; new `netverify::verify_at` | None: RustWorld calls none of them (the node verifies and applies the chain). The adapter's tests call `NetConfig::check`, unchanged | |
| `service::Refusal` gains `Rules(u16)` and `NewerTs`; `service::SCOPES` has 27 entries | Refusals reach modules as their text, as before; `Scope::ALL` matches `SCOPES` (tests `scopes_are_exactly_ircu3s`, `scope_strings_are_exactly_ircu3s`) | |
| `MAP` draws the P10 tree as ircu2 does; Hydra clients resume with a standby's token; Docker images report their commit. No service API change | None | |

## Changes from ircu3 `5f40bb69` to `16b9b068`

| ircu3 change | Effect on RustWorld | Code |
|---|---|---|
| Mesh protocols 2 and 3: protocol 2 carries each server's version in its topology report (`/summary`, `ircu3-admin`), protocol 3 gives a joining node each origin's message position (which removes the delay before a new member's first message). The build speaks 1 to 3, so it links to a protocol 1 network as it is; it is the last build that speaks 1. `ServiceCore::set_version`/`version` and `ircu3_service::VERSION`: a member reports the ircu3 library's version unless it sets its own. Link status gains `synced_ms`, `peer_synced_ms` and `version`. Server notices for each stage of a mesh link. A member kicked in a net-change flush gets no message before the KICK. No rules or encoding change | The member reports `rustworld-<version>` (`MEMBER_VERSION`), set after `ServiceCore::with_peers` and after each `ServiceCore::restore` (a hot upgrade, a resume) | crates/mesh-ircu3/src/lib.rs `set_member_version`; driver.rs `resume` |

## Changes from ircu3 `c9a9f0f5` to `5f40bb69`

| ircu3 change | Effect on RustWorld | Code |
|---|---|---|
| A service's ban and except changes (`server_act` and `pseudo_act` `Mode`/`OpMode`, a pseudo-user's own `MODE`) go through `chanlist::update` where the event is created, as a client's do (ircu2's `apply_ban`): `-b <mask>` removes every ban it covers, a covered `+b` is dropped and a covering `+b` replaces the bans it covers. P10 `M -b` from GNUWorld is expanded the same way. Node-local; no rules or encoding change. Also: `/summary` and `/metrics` built from the live state | None in code: modules pass mode strings through unchanged. Since the expansion happens on the node that creates the event, a RustWorld build on this pin is what makes ccontrol's `MODE #c -b *!*@*` clear the covered bans; a module sees one `BanRemoved` per removed ban | |

## Changes from ircu3 `4eb80b4c` to `c9a9f0f5`

| ircu3 change | Effect on RustWorld | Code |
|---|---|---|
| Mesh protocol renumbered to 1: the protocol 5 content (echoes, link reports) plus in-band renegotiation after a hot upgrade. A protocol 1 build cannot link to 3/4/5 builds (a cold restart of the network). Rules version 1 and the replicated encodings unchanged. ircu3-node: `Frame::Protocol`, `ProtocolVersion::V1` (V4/V5, `has_link_reports`, `Frame::spoken_at` gone), `Counters::protocol_switches`, `ProtocolRange::contains`, `FrameDecoder::expect_switch`/`switching_to`; ircu3-service unchanged | None in code: RustWorld uses none of the changed node items. RustWorld and the network move together; operating.md says so | |

## Changes from ircu3 `0e3bad5e` to `4eb80b4c`

| ircu3 change | Effect on RustWorld | Code |
|---|---|---|
| Servers send operators a notice when the network config changes, and STATS shows the network config. No API, rules or encoding change | None: server-side only | |

## Changes from ircu3 `2b1e41e1` to `0e3bad5e`

| ircu3 change | Effect on RustWorld | Code |
|---|---|---|
| An introduction's account is checked where it is created: `submit(InjectOp::Introduce { account: Some(invalid) })` (longer than ACCOUNTLEN 12, or outside IRCu's account characters) is refused with `INVALID_ACCOUNT_REFUSED` ("service: invalid account name"), as is `set_account` with an invalid name. Apply is unchanged (that comes with the next rules version); no rules or encoding change | A pseudo-user or pool user whose `account` is invalid is refused instead of being introduced with an account apply then ignored. A module's own pseudo-user then fails the module (`pseudo-user introduce refused: service: invalid account name`); a pool user's refusal reaches its module (`PoolEvent::Refused`). mod.dronescan says a refused spy in its console (its stored accounts may be up to GNUWorld's 20 characters, IRCu's limit is 12); mod.cloner's `fakeaccount` names must be valid account names | `workarounds::introduce_op` |

## Changes from ircu3 `f160a98d` to `2b1e41e1`

| ircu3 change | Effect on RustWorld | Code |
|---|---|---|
| A damped heal hold keeps running while the split side only shrinks, so a short cut no longer restarts the hold and a heal comes at most the hold plus a few seconds after the cut ends. No encoding or rules change | None in the adapter; the servers' builds carry the fix | |

## Changes from ircu3 `c5f90204` to `f160a98d`

| ircu3 change | Effect on RustWorld | Code |
|---|---|---|
| The gateway relays iauthd's registration checks from P10 servers to a service member named in `[[registration.check]]` with `query.answer`: `XQ <member> iauth:<routing> :<line>` arrives as an ordinary `QueryKind::Check` whose `from` is the gateway member, with iauthd's line unchanged (`CHECK <nick> <user> <ip> <host> <account\|*> :<realname>`, no certificate fingerprint); the reply goes back as `XR` from the member's P10 numeric. `CheckDone` comes when the client registers (`disconnect: false`, matched by address and nick), on iauthd's `DISCONNECT` (`true`), when the asking server splits or after 10 idle minutes; none after an `OK`/`NO`. No encoding change | None: `RegCheck::parse` reads the line (the certificate field is optional) and the core routes it as any check. A module sees the gateway as the check's server (`RegCheck::server`). A line with another verb (`VERIFY …`) does not parse and is answered `OK`, fail-open, with a WARN | `check.rs`, `actor/query.rs` |

## Changes from ircu3 `8902fcec` to `c5f90204`

| ircu3 change | Effect on RustWorld | Code |
|---|---|---|
| Live events are shown to clients one by one, in order (`94789489`), and relayed to P10 one by one (`0d72437b`): a CLEARMODE, a MODE and a KICK that arrive in one read are no longer folded into one net change. `Output::StateChanged` gained `in_order`, `Output::Deliver` gained `before: Option<u32>` (serde default) | None in the adapter, which reads neither variant of the node's outputs; the test support matches `Output::Deliver` with `..` | `tests/support.rs` |
| `Input::ProposeNetworkConfig` gained `expect_head: Option<ExpectHead>` (serde default): a proposal may name the chain head it expects | None in the adapter; the tests that propose a config pass `None` | `tests/support.rs`, `tests/seed.rs` |
| `ircu3-admin` and later fixes (`c5f90204`). No encoding change since `8902fcec`: the pin moves without a restart of the network | None | |

## Current limitations of `ircu3-service`

Each row is something `ircu3-service` does not offer at the pinned commit, what that means for RustWorld, and how
RustWorld copes. Each workaround is small and local, so it can be replaced when ircu3 gains the feature. The ones in
`crates/mesh-ircu3/src/workarounds.rs` are marked.

| Limitation | Effect | RustWorld workaround | Where |
|---|---|---|---|
| `Event::Message` carries only the sender's `SessionId`, while `Event::Directed` carries nick, user, host and account as of sending | Modules that check the sender's account (`mod.debug`'s `permit_user`) need it | Reads the sender from the live state at delivery and drops the message if the user is gone. This can race with an account or nick change between sending and delivery | `workarounds::sender_identity` |
| The mode-string parser (`parse_modes`) is crate-private | `InjectOp::Mode` and `ServiceAct` take `Vec<ModeChange>`. A second parser can drift from ircu3's mode table and argument rules | RustWorld has its own parsers for channel modes and user modes | `mapping.rs` |
| `run` does not report `link_down` for its links on `stop` | A stopped core cannot be rerun directly | Freeze and restore instead, which reports frozen links down | [Hot upgrade](#hot-upgrade) |
| A restored `ServiceCore` sends `Event::Ready` before it has a link (its node state is ready) | `Linked` would come before the member can reach anyone, and the link watch would report `Lost` a second later | On `Ready` without a linked peer the adapter waits, and links on the first link-up or link bytes after which it has a hub link and is ready | `member.rs` (`link_when_ready`) |
| An accepted event that apply turns into a no-op (an earlier event narrowed the grant, a ban or key blocked a `Join`) produces no service event | A module cannot learn why a join or mode change did not happen | Modules read the outcome from the live state, which is RustWorld's model anyway | `Outcome` handling in `member.rs` |
| `ServiceCore::introduce` picks its own session and drops the `RequestId` | Outcomes of introductions cannot be correlated | `new_session()` plus `submit(InjectOp::Introduce { .. })`, passing the spec's address (`ip_text()`, default `127.0.0.1`) and account, and `introduce`'s defaults for the rest (`tls: false`, `hydra: None`) | `workarounds::introduce` |
| `state()` returns `&State` | Handing it to another task needs a deep clone, which is O(network size) on the mesh task | Coalesce and clone at most once per runner drain and at most once per 25 ms, logging each clone's duration at DEBUG | `member.rs`, `outbox.rs` |
| No event when the last hub link drops or returns. The node stays ready when links drop | `MeshUpdate::Lost`, `Linked` and `/readyz` need to know | Polls `linked_peers()` and `is_ready()` on the 1 s tick | `workarounds::link_watch` |
| No event when a linked member never becomes ready (no `[[service]]` grant in the applied config) | The operator sees nothing | Warns once after 30 s | `workarounds::ready_check` |
| No operation deletes a G-line record (by design, as ircu2's `GLINE -mask` for a global G-line) | A removed G-line stays in the state, inactive, until its expiry | `GlineRemove` is sent as a deactivation (`active: Some(false)`, nothing else given); modules treat an inactive G-line as removed | `dispatch.rs` |
| A nick in use is not refused: apply resolves it as an ircu2 nick collision (a kill) | RustWorld's core fails the module on a refused introduction (no fallback nick) and needs a refusal, not a kill, to report it | Checks the live state with `find_user` first and refuses `nick <nick> is in use`. Two introductions of one nick in flight at once, or a remote user taking it in the same beacon, still collide, and one or both users are killed | `workarounds::introduce` |
| `NodeConfig::with_defaults` keeps every own event for the audit (`audit_own_events: true`) | A long-running service grows without bound | Sets it to `false` after parsing | `config::service_config` |
| The runner hands out a drain's events after the core handled the whole input, so `state()` is already ahead of every `StateChanged` of the drain still to come | A `Live` flushed in the middle of a drain (forced by a message) would carry changes its hints do not name, though `full` is clear | `take_actions` moves each `StateChanged` payload into a queue; a flush takes the hints still queued along, and those events then send nothing. The seed `Snapshot` likewise covers the ones queued behind it | `member.rs` |
| Server `WALLOPS` honour the hubs' `his.wallops` (on by default): only `+w` operators receive them | A `Wallops` action is confirmed when sent, whoever reads it | Nothing to do; it is hub configuration | |
| No public in-process test mesh (the pipe `Connector` and hub setup are private to ircu3's tests) | The adapter's tests need a real two-hub mesh | The helpers are copied into `crates/mesh-ircu3/tests` | `tests/support.rs` |

Fixed by `a82a832` and gone from this table: a submission whose event reached the network only through another
member's `Merge` (a restarted member split off and rejoined) was never confirmed, so its outcome timed out though it
applied; ircu3 now confirms every submission exactly once and reports a missing ack with `Event::Unconfirmed`. After a
restart, `Ready` no longer comes while the previous incarnation's pseudo-users still hold their nicks. `Frozen` now
carries the runner's clock and pending timers.

Known on the ircu3 side and not worked around: rate limits per grant, a `channel.join` override, a service
`MODE` with an older channel timestamp (`ModeTs`, rules 2, not submitted by RustWorld yet), service-to-service messages, directed SASL routing, and link fd and kTLS handover as a library.

To raise with ircu3: the pinned commit locks `heapless` 0.7 (through `postcard`), which has open RustSec advisories.
They are not ignored in `.cargo/audit.toml`, so `cargo audit` reports them until ircu3 moves to a fixed `postcard` and
`heapless` and the pin follows.

Not covered by the adapter's in-process tests: registration checks end to end (only the refusal of an unknown
`CheckReply` is, the `Check` and `CheckDone` mapping is unit-tested), and relinking after `Lost`, which needs a hub
restarted under a new runner.
