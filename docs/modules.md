# Writing a module

A module is a Rust type that implements `rustworld_core::Module`, is compiled into the `rustworld` binary, and is
registered under a **kind** name. An operator then creates **instances** of it with `[[module]]` entries in
`rustworld.toml` (see [config.md](config.md)); one kind can run as several instances, each with its own config file
and API prefix. What an instance needs from the core (scopes, core control, nicks for a temporary pseudo-user, log
channels) the module declares in its [`Manifest`](#manifest); what the core handles for it (inbox, database, log channel
level and rate) the operator sets in the reserved [`[core]` table](#the-core-table) of the instance's file.

The code references below are to the crates `rustworld-core` (`crates/core`) and `rustworld-mesh` (`crates/mesh`).
`crates/mod-debug` is a complete working module to read alongside this guide.

## How a module runs

Each instance is one tokio task with a bounded inbox. The core delivers events into the inbox and **never waits** for
a module: a full inbox means a drop, not a stall (see [Falling behind](#falling-behind-resync)). Your task handles one
delivery at a time, so `&mut self` needs no locking, but a long `await` in `handle` delays your own later events.
Anything slow belongs in a spawned task that holds a cloned `Ctx`.

A panic or a failing `init` ends the instance (`Failed`); it is not restarted by itself. An `Err` from `handle` is
only logged, except `ModuleError::Fatal`: a module that cannot go on returns it from `handle` to stop itself (see
[Stopping itself](#stopping-itself-moduleerrorfatal)). The other modules and the core carry on.

## The `Module` trait

```rust
pub trait Module: Send + 'static {
    fn manifest(&self) -> Manifest;
    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>>;
    fn handle<'a>(&'a mut self, ctx: &'a Ctx, d: Delivery) -> BoxFuture<'a, Result<(), ModuleError>>;

    // optional, with defaults:
    fn save_state(&self) -> Option<(u32, Vec<u8>)> { None }
    fn restore_state(&mut self, version: u32, bytes: &[u8]) -> Result<(), ModuleError> { Ok(()) }
    fn routes(&self, ctx: Ctx) -> Option<axum::Router> { None }
    fn reload_config(&mut self, ctx: &Ctx, raw: &toml::Table) -> Result<(), ModuleError> { Ok(()) }
}
```

`BoxFuture` is `Pin<Box<dyn Future + Send>>`; write bodies as `Box::pin(async move { ... })`.

| Method | When | Notes |
|---|---|---|
| `manifest` | Once on load, before anything else | Declares presence, subscription and wanted scopes |
| `init` | Once, after `manifest`, before the first event | An `Err` fails the instance |
| `handle` | Per delivery | An `Err` is logged; the instance keeps running. `ModuleError::Fatal` stops it |
| `save_state` / `restore_state` | Hot upgrade | See [Hot upgrade](#hot-upgrade-save_state-and-restore_state) |
| `routes` | After load | HTTP routes, see [Routes](#routes) |
| `reload_config` | `REHASH`, `rustworld ctl reload-config`, `SIGHUP` | Re-reads the module's own file in place, between two deliveries |

### Stopping itself: `ModuleError::Fatal`

A module that finds it cannot go on (data it depends on is gone) returns `Err(ModuleError::Fatal(text))` from
`handle`. Its task ends there; the host logs `module <instance> stopped itself: <text>` at ERROR on `rustworld::host`,
marks the instance `Failed` (not restarted; `rustworld_module_failures_total` with reason `other`), quits its
pseudo-user with `<text>` as the quit reason and drops its timers, routes and pool, as for a panic. The other modules
keep running; when no module is left running the daemon exits, as after any failure (below). There is no `Shutdown`
delivery first: send any last words before returning the error. From `init`, `Fatal` is a failed load like any other
error (the quit reason is `init failed: <text>`).

### Construction: the factory

A kind is a `Factory`: `fn(&toml::Table) -> Result<Box<dyn Module>, ModuleError>`. It receives the instance's parsed
config file as a raw table. Parse it with `serde` and `#[serde(deny_unknown_fields)]` so typos are errors, and map
failures to `ModuleError::Config`. A factory error fails `check-config` and the load of that instance.

## `Manifest`

```rust
pub struct Manifest {
    pub presence: Presence,
    pub subscription: Subscription,
    pub scopes: BTreeSet<Scope>,
    pub control: bool,                 // core control (`Ctx::control`)
    pub temp_nicks: Vec<String>,       // nick globs of a temporary pseudo-user (`Ctx::send_as_temp`)
    pub log_channels: Vec<LogChannel>, // channels its log records are posted to
    pub network: NetworkNeeds,         // what the network's grant must allow it besides, and why (`rustworld grant`)
}
```

`Manifest::default()` declares no presence, no events and nothing needed, so a manifest names only what it uses:
`Manifest { presence, subscription, scopes, ..Manifest::default() }`. The manifest is built from the instance's
config (the factory's table), so it may depend on it: mod.ccontrol declares its `announce_nick` and its `msgchan`.

A module someone runs is trusted with what it declares: the instance gets the scopes, control, temporary nicks and log
channels of its manifest, with nothing to grant in `rustworld.toml`. The network's signed grant, which every ircu3
server enforces, stays the boundary for what its actions may do ([Scopes](#scopes)).

### The `[core]` table

The instance's file may carry a reserved table, `[core]`, for the settings the core handles: `inbox`, the module's
`database` and `[core.log]` (`level`, `rate`) for its log channels ([config.md](config.md#the-core-table-of-a-module-file)).
The core removes it before your factory and `reload_config` see the table, so do not deny it in your own parsing: a
`#[serde(deny_unknown_fields)]` config struct never sees a `core` key.

### Presence

How the module appears on the network.

| `Presence` | What the network sees | Typical use |
|---|---|---|
| `Pseudo { nick, ident, host, realname, umodes, channels, join }` | A real user, introduced by the core, that joins `channels` as `join` says | A service people talk to or that sits in channels |
| `Stealth { names }` | Nothing visible. Messages to `name@<member>` reach the module (ircu2's `nick@server` routing) | Commands that should not show up as a user |
| `None` | Nothing | Pure background work (timers, database, API) |

Rules:

- The **core** introduces the pseudo-user, not the module. It allocates the session, submits the `Introduce` and joins
  the channels. A module never picks a session id. While the link is down, `ctx.my_pseudo()` is `None`.
- The channels are **burst-joined** (`Action::BurstJoin`), as GNUWorld's `xServer::JoinChannel` puts its bots in: the
  channel's own TS, op if `join.op` (`ChannelJoin::default()`: opped, no modes) and `join.modes` added. That needs
  `channel.burst` in the network grant, which `rustworld grant` asks for; without it the burst join is refused and the
  core joins the channel plainly, without op.
- `Pseudo` requires the `pseudo` scope in the grant, or the module is refused at load (`presence = pseudo requires
  scope pseudo`).
- A module owns **at most one** pseudo-user in v1.
- `umodes` is empty or `+` followed only by `i k d w g I o`. Whether ircu3 accepts `+o` depends on the signed grant (`o` in its `umodes`);
  a `+o` pseudo-user is shown as an IRC operator but has no operator privilege.
- Stealth names are matched case-insensitively (rfc1459 casefold) and each name may belong to only one instance;
  duplicates are a config error.
- If the nick is taken (or the introduce is refused for any other reason, such as a nick or user mode the grant does
  not list), the module **fails** and is unloaded with the reason as its error: `pseudo-user nick <nick> refused:
  <reason>`. There is no fallback nick. Free the nick, or change `nick` (and the grant), then `rustworld ctl load
  <instance>`. This is about a module's own pseudo-user only: the users of a module's pool (spies, clones) handle
  their collisions themselves.
- A pseudo-user killed while the link is up (a KILL, or a nick collision lost to an older user) is introduced again
  with a new session, as ircu2 services do, with a WARN on `rustworld::presence`: `ctx.my_pseudo()` is `None` until
  the new one is introduced, and its channels are joined again. If the collision's winner still holds the nick, the
  introduce is refused and the module fails, as above. A changed `nick` in config takes effect on module **reload**
  (unload quits the pseudo-user, load introduces a new one), not on `reload-config`.
- When a module fails and no module is left running, the daemon stops and exits non-zero (`no module left running:
  the last one, <instance>, failed`), so systemd or Docker restarts it or alerts. Unloading modules on request never
  stops the daemon, nor does a failure while another module still runs.
- The introduction does not wait for `init`: a module's `init` may still be running when its pseudo-user is
  introduced. Messages to the pseudo-user meanwhile queue in the inbox and are handled once `init` returns, and API
  routes that forward requests to the module task are safe for the same reason. Lines logged during `init` with
  `ctx.log_event` can go out before the pseudo-user is on the network, so a message channel fed by it may never see
  them; log anything an operator must read once more on the first `Ready` or `Resync`.

#### Temporary pseudo-users

Sometimes a service speaks under another name for one moment only: GNUWorld's ANNOUNCE introduces a user with a chosen
nick, sends a global notice from it and quits it again. `ctx.send_as_temp(spec, lines, quit)` does that, whatever the
module's own `Presence`:

```rust
let id = ctx.send_as_temp(
    TempPseudo { nick: "A".into(), ident: "announce".into(), host: "services.example".into(), realname: "Announcement".into() },
    vec![(MsgTarget::Broadcast, MsgKind::Notice, text.clone())],
    "Announcement sent".into(),
)?;
```

The **core** gets a session, introduces the user (user modes `+ik`, no channels), waits until it is in the state
(at most 10 s), sends the lines from it in order and right behind them quits it with `quit`. A server delivers a
message whose sender quits in the same batch of events, so the lines arrive also where the quit (or the introduce)
comes with them. Then the module gets `NetEvent::TempDone { id, ok, reason }`: `ok: true` once every line and the
quit were submitted; `ok: false` when the introduce was refused (with the refusal reason), when the user did not show
up in the state within 10 s (it is quit anyway), when a line or the quit could not be submitted (the quit is still
sent), or on link loss or a hot upgrade while it waits to show up (it is quit). `TempDone` goes to the load that asked, except when that load is unloaded or reloaded (or the core shuts down)
while the user is active, when the module's inbox is full (the event is counted in `dropped`), and when the module is
paused for a hot upgrade. The outcomes of the core's own introduce, lines and quit never reach a module as
`ActionOutcome`.

- **Declared nicks.** The nick must match one of the globs the manifest declares in `temp_nicks` (ircu-style: `*` any
  run, `?` one character, `\` escapes), matched with rfc1459 casefolding; declare the nicks from your config (mod.ccontrol
  declares its `announce_nick`). With none declared every call is refused. A nick that is another loaded module's
  pseudo-user nick or stealth name is refused too, whether or not it is in the state. Both are
  `TempError::NotAllowed`. The network's grant decides in the end: its `nicks` must allow the nick too (below).
- **Cooldown.** At most one temporary user starts per instance every 5 s (`TEMP_COOLDOWN`), counted from the last
  accepted start and kept across a reload; an earlier call gets `TempError::RateLimited { retry_after }`.

- **Refused at once**, with nothing sent: `TempError::NotAllowed` when the grant lacks `pseudo` or a scope a line needs
  as a message from a pseudo-user (`broadcast` for a broadcast line); `TempError::NickInUse` when the nick
  (casefolded) is in use in the current state (the latest live state); `TempError::Busy` while another temporary user of the module is
  active (one at a time); `TempError::Invalid` for no lines or more than 20, or a malformed nick, ident or host (an ident
or host may not start with `:`). The
  lines, real name and quit reason are sanitised (CR, LF and NUL become spaces).
- **Grant.** ircu3 checks the introduce against the member's grant: its `nicks` must allow the nick, and
  `max_pseudo_users` must leave room for one more user next to every module's own pseudo-user. Otherwise the introduce
  is refused and `TempDone` carries the reason.
- **Fallback is yours.** When the nick is unavailable (`NickInUse`, or `TempDone { ok: false, .. }`), send the lines
  from your own pseudo-user instead, if that is what the service should do.
- The temporary user is **not** your pseudo-user: `my_pseudo()` never returns it, and an action with it as
  `Source::Pseudo` (a kick, a message) is refused as not owned.
- Unloading or reloading the module while a temporary user is active quits it, with no `TempDone`. A hot upgrade quits
  it before the freeze; it is never carried over.

### User pools

A module that needs many users of its own (mod.cloner's clones) asks the core for them with `ctx.spawn_users`. They are
users of RustWorld's own member, like the module's pseudo-user, and the module acts as them. The core introduces them:
a module never introduces a user itself.

```rust
pub struct UserSpec {
    pub tag: u64,                          // the module's own id; unique among its pool users, pending or landed
    pub nick: String,
    pub ident: String,
    pub host: String,
    pub ip: Option<IpAddr>,                // None: 127.0.0.1
    pub realname: String,
    pub umodes: String,                    // e.g. "+i"; the network grant's `umodes` must allow them
    pub account: Option<String>,           // logged in to this account at introduce; needs `account.set`
    pub tls: bool,                         // shown as a TLS user (`+z`); true unless you opt out
}
```

Every user RustWorld introduces, a module's pseudo-user included, is shown as connected over TLS (`+z`, WHOIS
`671`, admitted to `+Z` channels): the member's link to the network is always mutual TLS. A pool user with
`tls: false` is not. `z` is no user mode a module asks for in `umodes`.

| Method | Purpose |
|---|---|
| `spawn_users(Vec<UserSpec>)` | Ask for the users. Never blocks. The batch is taken whole or refused whole, with nothing sent |
| `pool_users()` | The module's landed users (`Vec<SessionId>`) |
| `pool_landed()` | The same with their tags (`Vec<(u64, SessionId)>`), to reconcile your own list against |
| `pool_fit()` | How many more pool users the network grant allows now, counting the users on their way of every module; 0 without a grant |
| `quit_user(session, reason)` / `quit_users(sessions, reason)` | Ask the core to quit landed users, `quit_users` in one request however many; the reason is sanitised. All or nothing, nothing sent on error |
| `is_pool_user(session)` | Whether `session` is a landed pool user of any module, not only yours |

`spawn_users` and the quit calls fail with a `SpawnError`:

| Error | Meaning |
|---|---|
| `NotAllowed(reason)` | The grant lacks `pseudo`, or `account.set` for a user with an account; the network config has no service grant for this member; or (quit calls) a session is not one of the module's landed pool users |
| `TooMany { fit }` | The batch does not fit the grant's `max_pseudo_users`; `fit` users would fit now (0 for a grant of none) |
| `Invalid(reason)` | A malformed nick, ident or host (the checks of temporary pseudo-users), a real name over 512 bytes, user modes over 64 bytes, an account name ircu3 does not accept (1 to 12 characters, as `valid_account`), or a tag given twice in the batch |
| `NotLinked` | The link is not ready |
| `Host(SubmitError)` | The host's request queue is full, or the host is gone |

Real names are sanitised (CR, LF and NUL become spaces). An empty batch does nothing.

**Events.** Each user comes back by its tag as `NetEvent::PoolUser(PoolEvent)`:

| `PoolEvent` | Meaning |
|---|---|
| `Landed { tag, session }` | The user is in the state; act as `session` |
| `Refused { tag, reason }` | It never landed: its introduce was refused (a nick refusal's reason contains "nick"), it was not in the state within 10 s (it is quit, as it may still land), the link was lost, or a hot upgrade came first (`"hot upgrade"`) |
| `Gone { session, tag, reason }` | A landed user left the network; `GoneReason` is `Quit` (you or the core quit it), `Killed`, `Collided` (it lost a nick collision) or `Split` (a network split or link loss, or an upgrade that found it gone) |
| `Resync { landed, refused }` | The module fell behind and missed pool events: `landed` is every landed user it owns now, complete; `refused` the refusals it missed, with reasons |

A user lands when it is in the state, never on the introduce's confirmation alone. Subscribe to `EventKind::PoolLanded`,
`PoolRefused` and `PoolGone` as needed; `PoolResync` is always delivered. A `Landed` or `Gone` that a `Resync` already
sums up may still follow it: apply both idempotently, and reconcile with `pool_landed()` on `Ready` and `Resync`, as
mod.cloner does.

**Acting as pool users.** Submit as a landed user with `Source::Pseudo(session)` for messages, modes, kicks, topics and
invites, and `session` on `Join` and `Part`. The scope check owns a pool user like the module's pseudo-user, so the
scope needed is `pseudo`; a user of another module is refused as not owned. To remove one, use `quit_user` or
`quit_users`. For many actions at once use [`submit_paced`](#paced-submission).

**The grant.** The users count against the network grant's `max_pseudo_users`, together with the module pseudo-users
and temporary users of the member. A batch fits when its size is at most the grant less the member's users in the
state and every user on its way: the pending pool users of every instance (counted from the `spawn_users` call on,
held in reserve) and the core's own introductions in flight. `TooMany { fit }` and `pool_fit()` give that figure. The
count is conservative (a user on its way may briefly be counted twice), and ircu3 stays the authority: a user it
refuses comes back as `Refused`. Declare the need in the manifest (`extra_pseudo_users`, `extra_nicks`,
`extra_umodes`), so that `rustworld grant` prints it.

**Unload and link loss.** When the module is unloaded, reloaded or fails, the core quits every pool user it held with
the reason `module unloaded` (a stopping module keeps them until its task ends, so it may quit them itself). The core's
quits are queued, once per session, and retried while the command queue is full; they are dropped only when the link is
lost. On link loss every landed user is `Gone` with `Split` and every pending one `Refused`: the network drops a
member's users with its link, so spawn the pool again after `Ready` if you want it.

**Hot upgrade.** Landed users are carried over and announced as `Landed` right after the first `Ready`; see
[Hot upgrade](#hot-upgrade-save_state-and-restore_state).

```rust
// Ask for 10 users; the tags are ours.
let users = (0..10).map(|n| UserSpec {
    tag: next_tag + n,
    nick: format!("user{n}"),
    ident: "bot".into(),
    host: "bots.example".into(),
    ip: None,
    realname: "a bot".into(),
    umodes: "+i".into(),
    account: None,
    tls: true,
}).collect();
match ctx.spawn_users(users) {
    Ok(()) => {}
    Err(SpawnError::TooMany { fit }) => { /* ask for `fit` now, the rest later */ }
    Err(e) => tracing::warn!("no users: {e}"),
}

// In handle():
if let NetEvent::PoolUser(PoolEvent::Landed { session, .. }) = &d.event {
    ctx.submit(Action::Join { session: *session, channel: "#bots".into() })?;
}
```

With `EventKind::Message` in its subscription, a module also receives what its pool users receive: messages sent to
them, and channel messages on the channels they are in ([Replying to messages](#replying-to-messages)).

### Subscription

```rust
pub struct Subscription {
    pub kinds: BTreeSet<EventKind>,
    pub channels: Option<BTreeSet<String>>, // casefolded; None = every channel
}
```

Build one with `Subscription::all()`, `Subscription::kinds([...])` and `.with_channels([...])` (which casefolds).
`channels` limits only channel-scoped events (`Join`, `Part`, `Kick`, `MemberStatus`, `ChannelModeChange`,
`BanAdded`, `BanRemoved`, `TopicChange`, `ChannelCreated`, `ChannelDestroyed`).

Some kinds are delivered **whatever you subscribe to**, because the module could not work without them:
`Ready`, `Resync`, `LinkLost`, `Shutdown`, and the module-addressed `Message`, `RegCheck`, `RegCheckDone`,
`ActionOutcome`, `PacedDone` and `TempDone`, and `PoolResync`. The other pool events are subscribed by kind:
`PoolLanded`, `PoolRefused` and `PoolGone`.

### Scopes in the manifest

`scopes` is what the module needs, and what it gets: the core's local scope check lets through exactly these. Ask for
what your actions need and nothing more. At start the daemon warns about every scope an enabled module asks for that
the network's grant for the member lacks; the network refuses those actions. (An old `scopes` key in the instance's
`[[module]]` entry still limits the grant to the scopes it lists, with a warning to remove it.)

### Core control and log channels in the manifest

`control: true` gives the module [core control](#core-control). Declare it only for a module whose users you would
trust to stop the daemon.

`log_channels` names channels where the core posts the module's log records, through the module's own pseudo-user (so
the module needs a pseudo-user presence, in the channel). Each `LogChannel` has the `channel`, and `targets` and
`exclude` given **below** the instance's target: `"limits"` is `module::<instance>::limits`; empty `targets` is every
record of the instance. While the module runs, each is an irc log sink, with the queue, sanitising, rate limit and drop
reports of a configured one ([logging.md](logging.md#module-log-channels)); its level cap and rate come from
`[core.log]` of the instance's file, or from `[core.log.channel."<channel>"]` there for that channel. It is removed when the module stops (unload, reload, failure). Name the channels
from your config, as mod.ccontrol does:

```rust
log_channels: vec![
    LogChannel { channel: cfg.msgchan.clone(), targets: vec![], exclude: vec!["limits".into()] },
    LogChannel { channel: cfg.limitschan.clone(), targets: vec!["limits".into()], exclude: vec![] },
],
```

### Network needs in the manifest

The network operator grants the member what its modules need; `rustworld grant` prints that grant
([operating.md](operating.md#the-grant-rustworld-grant)) from the manifests of the enabled modules. Most of it the
manifest already says: the scopes, the pseudo-user's nick and user modes (`presence`), the temporary nicks. `network`
(`rustworld_core::grant::NetworkNeeds`) adds the rest, so a module states all of its needs itself:

- `scope_notes`: why it needs each scope, a few words each (`"KICK by the server"`); they become the grant's comments.
  Give one for every scope you ask for.
- `temp_note`: what the temporary user is for.
- `extra_pseudo_users`, `extra_nicks`, `extra_umodes`, `extra_note`: pseudo-users it introduces besides its own and its
  temporary user, the nick globs they take (`"*"` for any nick) and their user modes; a module that runs many users
  takes the count from its config.
- `oper_classes` (the one it wants as the grant's default first) and `oper_classes_note`: for `user.opmode`.
- `registration_check`: the `[[registration.check]]` it answers (`RegistrationCheck::dronecheck(note)` for ircu3's
  `dronecheck` query); used only with `query.answer`.

Build it from the config, as the rest of the manifest: mod.ccontrol's classes are the values of its `[oper_classes]`.

## Events and `Delivery`

`handle` receives a `Delivery { event, snapshot, seq }`:

- `event`: a `NetEvent`.
- `snapshot`: the `Arc<State>` of the live state the event came from, so you can look things up as of that event.
  `ctx.snapshot()` returns the latest state, which may already be newer.
- `seq`: that state's `StateSeq` (`None` for events not tied to a stored state). The core numbers every state it
  stores (each live update and each mesh snapshot) in increasing order. It orders deliveries within one process and
  is not an ircu3 position: it starts afresh after a restart or a hot upgrade.

`NetEvent` variants, grouped:

| Group | Variants |
|---|---|
| Link | `Ready`, `Resync`, `LinkLost { reason }`, `Shutdown { reason }` |
| Users | `UserConnected`, `UserQuit`, `UserKilled`, `NickChange`, `AccountChange`, `UserModeChange`, `OperChange`, `HydraChange` |
| Channels | `ChannelCreated`, `ChannelDestroyed`, `Join`, `Part`, `Kick`, `MemberStatus`, `ChannelModeChange`, `BanAdded`, `BanRemoved`, `TopicChange` |
| Network | `GlineAdded { mask, info }`, `GlineChanged { info }`, `GlineRemoved { mask }`, `JupeAdded { mask, info }`, `JupeChanged { info }`, `JupeRemoved { mask }`, `NetConfigChanged { version }`, `ServerLinked { name }`, `ServerSplit { name, since_ms }` |
| Addressed to you | `Message(InboundMessage)`, `RegCheck { query, check }`, `RegCheckDone { key, disconnect }`, `ActionOutcome { id, outcome }`, `PacedDone { id, sent, cancelled }`, `TempDone { id, ok, reason }` |
| Pool users | `PoolUser(PoolEvent)`: `Landed { tag, session }`, `Refused { tag, reason }`, `Gone { session, tag, reason }`, `Resync { landed, refused }`; see [User pools](#user-pools) |
| Module services | `DbNotify { pool, channel, payload }`, `Timer { id }`, `LogRecord { target, level, text }`, `Custom { from, topic, payload }` |

`HydraChange` toggles a flag and carries no value: read the current value from `snapshot` instead of folding the
toggles.

`UserConnected { session, nick, kind }` says how the user arrived, as GNUWorld tells a client's `NICK` from a net
burst (`isBursting()`):

| `kind` | When |
|---|---|
| `ConnectKind::Live` | A new connection: a mesh client's connect or introduction in the update (a pseudo-user a service member introduces included), or a P10 `NICK` from a server that had finished its burst before the update (it and every server between it and the border) |
| `ConnectKind::Burst` | Any other arrival: a linking server or a netsplit heal merged into the mesh (its users come with the merge, not as connects), a P10 burst, or a user no connect accounts for (a correction after a rewind) |

A module that greets or logs in users when they connect wants `Live` only (`kind.is_live()`): a heal brings users
back who were already on the network. A client that connects in the same update as its server's `END_OF_BURST` counts
as `Burst`: the kind errs on the side of silence.

`Join { channel, session, kind }` says how the member arrived, as GNUWorld's `JoinKind` does (`JOIN`, `CREATE` or
`BURST`):

| `kind` | When |
|---|---|
| `JoinKind::Live` | A live join to a channel that existed: a mesh client's join or a P10 `JOIN` |
| `JoinKind::Create` | The join that created the channel: a P10 `CREATE`, or a join to a channel that did not exist |
| `JoinKind::Burst` | A membership that came with a burst: a P10 `BURST`, a service's burst join (`Action::BurstJoin`), a linking server merged into the mesh, or any membership no join accounts for (a correction after a rewind) |

A module that reacts to users joining (flood counting, greetings) usually wants `Live` only, as GNUWorld modules that
override `OnJoin` for `JoinKind::Join` do. The kind is read from the ircu3 events of the update; when one update
empties a channel and fills it again, the rejoin counts as `Live`.

`MemberStatus { channel, session, op, voice, by, was_op, was_voice }` gives the member's op and voice after the change
and before it (`was_op`, `was_voice`; both `false` for a new member). `by` is the user whose mode change made it, as
GNUWorld's `theChanUser` in `OnChannelModeO`:

| `by` | When |
|---|---|
| `Some(user)` | A channel `MODE` or `OPMODE` from a user who is a member of the channel, or a pseudo-user of a service granted `channel.mode`; a service's act with `Source::PseudoAct(s)` gives `s` |
| `None` | A server's mode (`Source::Server`, a P10 server), a burst, a `CLEARMODE`, a TS takeover, a mode from a user who is neither, or a change no mode accounts for (a merge, a correction after a rewind) |

Only a mode change that happened counts: the member holds the letter so after the update and did not before. A mode
ircu3 refused (a plain member's `-o` after an op's `+o`) or one that changed nothing (`+v` on a voiced member) is not
named. When one update changes a member's op (or voice) more than once, the last such change decides, with one
preference: a change by a server, by a user who held op on the channel before the update, or by a pseudo-user of a
service granted `channel.mode` wins over a change by a plain member (one without op), so a plain member's redundant
`+o` next to a real op's cannot take the credit; within each class the last wins. When both the
op and the voice changed, `by` is the op's actor. A `CLEARMODE` clears the actor only for the letters `o` and `v` it
names, and only if ircu3 accepted it from that user (an oper with `OPMODE`, or a service granted
`channel.clearmode`). `-o+o` in one update changes nothing, so no event comes. `by` is one actor per event, where
GNUWorld reports each letter with its own setter. The rules and their limits are in the crate docs of
`rustworld_core::derive`, "Member status actors" and "Rejected hints".

`UserQuit { session, nick, reason, hinted }` covers every removal of a user that is not a kill. `hinted` says whether
the user really quit: `true` when ircu3 reported a `QUIT` (or a held session's deadline passing) and `reason` is its
reason; `false` when nothing accounts for the removal (the users of a split server, a merge, a kill the guard refused),
and `reason` is then the default `"Quit"`. GNUWorld's `OnQuit` fires only for a real `QUIT`, so a module porting it
should act on `hinted` quits only.

G-line and jupe events carry the record as `GlineInfo` / `JupeInfo` (the types `ctx.net()` returns), keyed by the
state key in `mask` (the casefolded G-line mask, the lowercased server name). Removing a G-line or unjuping a server
only deactivates the record, which stays until it expires: you get `GlineChanged` / `JupeChanged` with
`active: false` then, and `GlineRemoved` / `JupeRemoved` when the record leaves the state.

`ServerSplit` and `ServerLinked` report a configured network member leaving or rejoining our side of the mesh (the
same `linked` and `absent_since_ms` that `servers()` returns). A member added to or dropped from the config gets no
link event of its own (`NetConfigChanged` covers it), unless it is added while already split. RustWorld's own member
never appears.

### Live history, silent correction

Network events follow ircu3's **live** state: you get an event as soon as RustWorld's own node has the change, without
waiting for the network to agree on it. The price is that the live state can be corrected. When an event arrives out
of order (routine across hubs), ircu3 replays its history and the state may change in ways no new event describes: a
join placed after a ban that, in the corrected order, came first never happened. RustWorld swaps the corrected state in
**silently**: no correction event, no `Part` for the voided join, no `Resync`.

- **Events are notifications, the snapshot is the truth.** `ctx.snapshot()` and `ctx.net()` always reflect the latest
  live state, corrections included. Read them when you need a fact, instead of trusting a cache folded from events.
- **Module caches can drift.** A cache you keep by applying events is exact between ordinary updates, but after a
  correction it can hold something the snapshot no longer has (or miss something it has). If you cache, compare with
  or rebuild from the snapshot when it matters (before acting on a member list, for example), and on every `Resync`.
- After a correction, you still get the events of what was newly inserted along with it (a join, a mode change), as
  far as they concern the users, channels and lists those new events touch; everything else changes silently.
- Events are *derived* by comparing the previous and next state, and ircu3 events only decorate them with a reason or
  an actor. The order is fixed (net config and server links, quits, nick changes, connects, user changes, then per
  channel in name order, then glines and jupes). When a quit or kill removes a user, the channel memberships go with
  them: you get no separate `Part`. The full rules are in the module docs of `crates/core/src/derive.rs`.

Events that are not tied to the network (`Message`, `RegCheck`, `RegCheckDone`, `ActionOutcome`, `PacedDone`,
`TempDone`, `PoolUser`, `Timer`, `DbNotify`, `LogRecord`, `Custom`) are "directed" and carry the current snapshot.

### `Ready`, `LinkLost` and `Resync`

- `Resync`: rebuild every cache you keep from `delivery.snapshot`. It arrives first for a mesh snapshot (on link,
  `Resync` then `Ready`) and as a recovery (below).
- `Ready`: the first state after the link is in. The core has started introducing your pseudo-user; it is
  usable (`ctx.my_pseudo()` is `Some`) once its introduce is confirmed, which can be just after `Ready`.
- `LinkLost`: the mesh link dropped. `ctx.my_pseudo()` is `None` until the next `Ready`; actions fail meanwhile.

Treat `Resync` as "forget everything derived from the network and start over from the snapshot". Do that and your
module is correct after link loss, overflow and hot upgrade alike.

### Falling behind: `Resync`

RustWorld counts in every ircu3 member's watermark, so the core must never wait for a slow module (see the module docs
of `crates/core/src/host.rs`). Delivery is a `try_send` into your bounded inbox (`inbox`, default 1024). When it is
full:

- A lost **delta** (a network event), **signal** (`Ready`, `LinkLost`) or `Resync` marks your module **stale**.
  While stale, none of those is offered to you; they are skipped and counted (`skipped`).
- As soon as the inbox has room, **a module that falls behind receives `Resync` with the current snapshot, then the
  latest missed link signal** (`Ready` or `LinkLost`). Deltas already contained in that snapshot (those whose `seq` is
  at or below the `Resync`'s) are skipped; later ones apply on top of it. `resyncs` counts these recoveries.
- A lost **directed** event (`Message`, `RegCheck`, `RegCheckDone`, `ActionOutcome`, `PacedDone`, `TempDone`, `PoolUser`,
  `DbNotify`, `Custom`) is counted in `dropped` and is gone for good; it does not make you stale. A lost `LogRecord` is
  counted in `log_dropped` instead (see [Logging](#logging)). A `Timer` is never lost: one that fires on a full inbox
  waits for room and is delivered after what is already queued.
- An inbox that stays full for 5 s unloads the module (`inbox overflow`).

Take `dropped`, `resyncs` and `skipped` from `rustworld ctl modules`; the mod.debug `STATUS` line shows `dropped` and `resyncs`.

## Scopes

A scope is a permission named exactly as in ircu3. Every action you submit passes a local check before it reaches the
mesh, and then every ircu3 server checks it again against the signed network config. The local check is
`scope::check` (`crates/core/src/scope.rs`) with the table from `Action::required_scope_name` and
`Action::extra_scope_names` (`crates/mesh/src/types.rs`).

| Scope | Allows |
|---|---|
| `pseudo` | Everything a pseudo-user does as itself: `Join`, `Part`, `Quit`, and `Message`, `Mode`, `Kick`, `Topic`, `Invite` with `Source::Pseudo`; a `Message` (`MsgKind::Wallchops` included) and a `Silence` with `Source::Pseudo` or `Source::PseudoAct`; also introducing and acting as [pool users](#user-pools) |
| `channel.mode` | `Mode` with `Source::Server` or `Source::PseudoAct` |
| `channel.opmode` | `OpMode` |
| `channel.clearmode` | `ClearMode` |
| `channel.kick` | `Kick` with `Source::Server` or `Source::PseudoAct` |
| `channel.topic` | `Topic` with `Source::Server` or `Source::PseudoAct` |
| `channel.invite` | `Invite` with `Source::PseudoAct` (an `Invite` with `Source::Server` is refused whatever the grant) |
| `channel.burst` | `BurstJoin`: an own pseudo-user (or pool user) enters a channel as a `BURST` member, with op, voice and modes; the core uses it for the pseudo-users' configured channels |
| `channel.burst.ts` | A `BurstJoin` that names a `ts` (an older one wipes the channel's modes and members' status) |
| `channel.register` | Setting or clearing channel mode `R` (in addition to the scope of the action) |
| `account.set` | `AccountSet`; also a pool user spawned with an `account` (logged in at introduce) |
| `channel.join` | Reserved: no action requires it. In ircu3 a pseudo-user joining an existing channel under it skips the join checks (bans, `+i`, `+k`, `+l`, `+r`, `+Z`) |
| `user.mode` | Reserved: no action requires it yet |
| `user.kill` | `Kill` (from the server or a pseudo-user) |
| `gline` | `Gline`, `GlineRemove` (from the server or a pseudo-user); `GlineRemove` deactivates (removal in IRC terms; the record expires on its own) |
| `jupe` | `Jupe`, `Unjupe` (from the server or a pseudo-user) |
| `broadcast` | A `Message` to `MsgTarget::Broadcast` (from either source) |
| `wallops` | `Wallops` |
| `server.notice` | A `Message` from `Source::Server` to a user or channel |
| `query.answer` | `CheckReply` (and so `ctx.answer_check`); also decides which module receives `RegCheck` and `RegCheckDone` |
| `sasl.answer` | Reserved: no action requires it yet |
| `sline` | Reserved: in ircu3 it makes the member the network's spam filter, which RustWorld is not; no action requires it |
| `account.lookup` | `AccountLookup`: an account's ID from the network's policy backend; [`ctx.account_id`](#account-ids) uses it |
| `query.xquery` | `XQuery`: an `XQUERY` to a server, whose reply lines come back; [`ctx.account_id`](#account-ids) uses it to ask the channel service |
| `user.opmode` | `UserOpMode` (from the member's server): make a user an operator, remove its operator status, hide its host. `Oper { class }` gives a class of the grant's `oper_classes` (`None`: its first) and re-classes a user this member opered; a class the grant does not list is refused (`operator class not granted`). From rules version 2 the grant may list no `oper_classes`: then `Deoper` and `HideHost` work and every `Oper` is refused |
| `channel.ts` | Reserved (rules version 2): in ircu3 a service's `MODE`/`OPMODE` with the channel's timestamp; no action requires it yet |
| `user.tls.fingerprint` | Reading users' TLS client certificate fingerprints (rules version 2): [`ctx.tls_fingerprint`](#tls-fingerprints). No action requires it |

Details that surprise people:

- A `Mode` setting or clearing `R` needs `channel.register` too. From a pseudo-user it needs `channel.mode` as well
  (`channel.register`, then `channel.mode`, the order ircu3 checks).
- `Source::Pseudo` messages, joins and so on need only `pseudo`; the same action as `Source::Server` or
  `Source::PseudoAct` needs the more specific scope. `Kill` and `Gline` need theirs from every source.
- `channel.join`, `user.mode`, `sasl.answer`, `sline`, `channel.ts` and `user.tls.fingerprint` are valid scope names (you can grant them in config, and the signed network
  config knows them), but no `Action` requires them yet (`user.tls.fingerprint` is for reading, not acting). `Action::required_scope_name` is authoritative.

### Choosing the source

A network act (`Mode`, `OpMode`, `ClearMode`, `Kick`, `Topic`, `Kill`, `Gline`, `GlineRemove`, `Jupe`, `Unjupe`,
`Invite`) names who makes it, and the module chooses per act:

| `source` | Clients see it from | Authority | Scope |
|---|---|---|---|
| `Source::Server` | the member's server | the network grant | the act's own (`channel.kick`, ...) |
| `Source::PseudoAct(me)` | your pseudo-user, `nick!user@host` | the network grant (ircu3 `pseudo_act`) | the act's own, as from the server |
| `Source::Pseudo(me)` | your pseudo-user | its own as a user: channel operator status, IRC operator modes | `pseudo` |

`PseudoAct` is how a GNUWorld module's bot acts: shown under its nick, needing neither a seat on the channel nor
channel operator status, and P10 servers (a GNUWorld behind a gateway) see the bot's numeric as the source, as from
GNUWorld itself. Use it where the GNUWorld module acts as its bot and `Server` where it acts as its server (for
example `ModeAsServer`, `setGline`); a port keeps GNUWorld's choice for each act. An `Invite` is never from the server:
an invite comes from a user (ircu2 refuses one from a server, and so does ircu3 for a service member), so RustWorld
refuses `Invite` with `Source::Server` (`ScopeError::ServerInvite`); use `PseudoAct` or `Pseudo`. `Pseudo` is a user acting for itself, as a
clone of mod.cloner does: it may kick only where it holds ops. For `Message` and `Wallops`, which carry no authority,
`PseudoAct` is the same as `Pseudo`. `UserOpMode` comes from the server only.

A `Message` of `MsgKind::Wallchops` is GNUWorld's `WALLCHOPS` (mod.cservice's OPLOG): a notice to a channel's
operators, which clients see as `NOTICE @#chan :@ <text>` from your pseudo-user. It goes from a pseudo-user (`Pseudo`
or `PseudoAct`, scope `pseudo`) to a `MsgTarget::Channel` only; the pseudo-user need not be in the channel or opped.
RustWorld refuses it from the server or to a user or a broadcast (`ScopeError::WallchopsShape`), as ircu3 does. It is
outbound only: an inbound message never has this kind.

A `Silence` is ircu2's `SILENCE` of your pseudo-user's own list (GNUWorld's `xClient::Silence` and `UnSilence`):
`changes` of `SilenceChange::add(mask)` keep every client matching `mask` (`nick!user@host`, globs, an IPv4 or IPv6
CIDR host) from reaching it, `SilenceChange::remove(mask)` lifts that. The list is replicated, so a silenced client's
own server drops its messages before they enter the mesh, and P10 servers see the bot's `U`. It needs `pseudo`, from
`Pseudo` or `PseudoAct` (the same here); RustWorld refuses it from the server, which has no list
(`ScopeError::ServerSilence`). The list holds at most 25 entries (and `25 * 40` bytes): an action that would add past
that is refused whole (`Outcome::Refused`, `silence list full ...`), as one with an empty mask or one holding a space,
a comma or a line end. The pseudo-user's list as the network has it is `User::silence` in the snapshot, so a module can
reconcile it after a restart or a `Resync`.

A `PseudoAct` needs the pseudo-user on the network: while `ctx.my_pseudo()` is `None` (before it is introduced, after
a nick collision took it off), use `Source::Server` instead, as mod.ccontrol does (except for an `Invite`, which has
no server fallback: mod.ccontrol's INVITE answers that it cannot invite right now):

```rust
let source = ctx.my_pseudo().map_or(Source::Server, Source::PseudoAct);
```

ircu3 refuses a `PseudoAct` from a session that is not one of the member's pseudo-users (`not an own pseudo-user`);
there is no fallback to the server after a refusal.

### The own-pseudo rule

Every `Source::Pseudo(s)` and `Source::PseudoAct(s)` and every `session` field of `Quit`, `Join` and `Part` must be **your own** pseudo-user
(`ctx.my_pseudo()`) or one of your landed [pool users](#user-pools). Using another module's pseudo-user, or any other session, is refused with `source: session ...
is not owned by <instance>`. This holds even though you could look the session up in the snapshot. A module may `Quit`
its own pseudo-user.

### Introduce and DirectedReply are core-only

`Action::Introduce` and `Action::DirectedReply` are **always refused** for modules (`action: introduce is core-only`).
The core introduces your pseudo-user from the manifest, and it answers messages to stealth names itself (the
`DirectedReply`) before delivering the message to you. You answer with `ctx.reply`, which sends a normal notice.

### Refusals

`ctx.submit` returns `Err(SubmitError)`:

| Error | Meaning |
|---|---|
| `Scope(ScopeError)` | Refused locally: not granted, not owned, core-only, or an unknown required scope (fail closed) |
| `Busy` | The host's request queue is full; nothing was queued. A `Ctx` never blocks |
| `Gone` | The host is gone (shutting down) |
| `InvalidPacing` | `submit_paced` only: `per_interval` 0 or an interval under 100 ms; see [Paced submission](#paced-submission) |

A request that was queued can still fail later: the outcome arrives as `NetEvent::ActionOutcome { id, outcome }` with
`Outcome::Confirmed`, `Refused(reason)` or `TimedOut` (no answer within 10 s). The mesh reports the state change of
an act before its outcome, so by the time you get `ActionOutcome` the effect is usually in `ctx.snapshot()` and its
network event (a `Join`, a `ChannelModeChange`) was delivered to you before the outcome. Truth is always the state: a
later correction (a reorder in the mesh) may still void an accepted act, silently, as described in
[Live history, silent correction](#live-history-silent-correction).

## `Ctx`

`Ctx` is cheap to clone and `Send`, so you can move a clone into a spawned task. Everything on it is non-blocking
except the methods marked `async`.

| Method | Purpose |
|---|---|
| `instance()` | Your instance name |
| `member_name()` | This member's server name |
| `granted()` | The scopes you were granted |
| `snapshot()` | The latest live `Arc<State>`: the truth, corrections included |
| `net()` | Queries over that state; see [Network queries](#network-queries) |
| `my_pseudo()` | Your pseudo-user's `SessionId`, once introduced |
| `spawn_users(users)` / `pool_users()` / `pool_landed()` / `pool_fit()` | Introduce and list users of your own pool; see [User pools](#user-pools) |
| `quit_user(session, reason)` / `quit_users(sessions, reason)` / `is_pool_user(session)` | Quit pool users; tell a pool user of any module; see [User pools](#user-pools) |
| `submit(action)` | Scope-check and queue an action; returns an `ActionId`. CR, LF and NUL in its free text (message, topic and wallops texts, quit, part, kick, kill, G-line and jupe reasons, check replies) become spaces first, here and in `submit_wait` and `submit_paced` (`Action::sanitised`) |
| `submit_wait(action, timeout)` (async) | Same, and await the `Outcome` (default 10 s). Every `SubmitError` becomes `Outcome::Refused(text)` |
| `submit_with_outcome(action, timeout)` | Submits now, during the call, and returns a `Send + 'static` future of the `Outcome` (mapped as `submit_wait` maps it). Submissions reach the host in call order whatever order the futures are awaited in, so a module can submit on its own task and await on a spawned one |
| `submit_paced(actions, per_interval, interval)` / `cancel_paced(id)` | Queue a batch the host sends a few at a time; see [Paced submission](#paced-submission) |
| `notice(source, target, text)` / `privmsg(...)` | Shorthands for a `Message` action |
| `account_id(account)` (async) | The ID of a network account, online or not; see [Account IDs](#account-ids) |
| `answer_check(query, answer)` | Answer a `RegCheck` with a `CheckAnswer`; needs `query.answer`. See [Registration checks](#registration-checks) |
| `reply(&msg, text)` | Answer an `InboundMessage` with a NOTICE: stealth or secure from the server to the sender; to a pseudo-user from that pseudo-user; on a channel to the channel, from your pseudo-user if you have one, else from the server |
| `database()` | The module's database pool (its file's `[core.database]` or `[core] database`), or `None` |
| `database_name()` | The pool name of `database()`: the instance name for a pool of its own |
| `db(name)` | A `PgPool` by name, only for the module's own database (or one an old `databases` key lists) |
| `listen(pool, channel)` | `LISTEN` on a database channel; see [Database](#database-pools-and-listen) |
| `set_timer(after)` / `cancel_timer(id)` | One-shot timers |
| `publish(topic, payload)` / `call(instance, topic, payload)` | Module-to-module messages |
| `log_event(level, sub_target, text)` | Log under `module::<instance>` (or `module::<instance>::<sub>`); see [Logging](#logging) |
| `log()` | Your tracing span (`module`, field `instance`) |
| `logging()` | The live logger control (set levels, reload), if installed **and** your manifest declares `control`; `None` otherwise |
| `log_levels()` | The effective log levels, read-only (`levels()`), if a logger is installed; every module gets it, with or without `control` |
| `subscribe_log(min_level)` | Receive your own log records as `NetEvent::LogRecord`; see [Logging](#logging) |
| `audit(record)` / `audit_recent(limit)` / `audit_since(limit, since_unix_ms)` (async) | Record an operator action in the shared audit log, and read your own records back; see [Audit log](#audit-log) |
| `metrics()` | Register counters, gauges and histograms exported to Prometheus; see [Metrics](#metrics) |
| `db_status()` | Health of every pool; empty unless you have `control` |
| `control()` | Core control; `None` unless you have `control` |
| `reload_own_config()` | Re-read this instance's config file and apply it with `reload_config`; no grant needed. See [Config reload](#config-reload) |

### Replying to messages

An `InboundMessage` carries `from`, `from_nick`, `from_account`, `secure`, `target` (`Pseudo`, `Stealth` or
`Channel`), `kind`, `text` and `seen_by`: which of your own users it reached (your pseudo-user or the pool user it
was sent to, or those of them on the channel).

Who gets a message:

- **To your pseudo-user or a stealth name:** you, whatever your subscription.
- **To one of your pool users:** you, if your subscription includes `EventKind::Message`.
- **To a channel:** every module that subscribes to `Message` and has its pseudo-user or a pool user on the channel,
  once per module however many of its users are there. This is how a module watches channels through pool users,
  as mod.dronescan's spy clients do.

A module whose commands come to its pseudo-user should check `target` before treating a message as a command:
mod.cloner takes commands only from messages to its pseudo-user, never from a channel or one of its clones. `from_account` is the authenticated account, if any: **authorise on it, never on the
nick.** mod.debug and mod.s3test ignore every message without an account listed in `permit_user`, and ignore NOTICEs
(which also prevents notice loops).

### Registration checks

ircu3 asks RustWorld to vet each client before it completes registration, with a check of kind `dronecheck` in the
network config. Other kinds (`verify`, or a `custom` query template) are not parsed: the core answers them `OK`
(fail-open) with a WARN. The core
delivers the question to the **first running module, in load order, granted `query.answer`**, already parsed:

- `NetEvent::RegCheck { query, check }`: `check` is a `RegCheck` with `key`, `nick`, `ident`, `ip` (an `IpAddr`),
  `host`, `account` (`None` when the client has not authenticated), `realname` (may be empty or contain spaces) and
  `server` (the server the client is connecting to, the one that asks).
- `NetEvent::RegCheckDone { key, disconnect }`: the check of client `key` ended (`disconnect` = the client was
  disconnected). It needs no answer; use it to drop per-client state.

Answer each `RegCheck` with `ctx.answer_check(query, answer)`, where `answer` is a `CheckAnswer`: `Allow`,
`Deny(reason)` or `Again(text)`. The core writes the reply line; CR, LF and NUL in the text become spaces, and an
empty `Deny` reason becomes `Denied`. Modules never parse or build the protocol text themselves.

```rust
match &d.event {
    NetEvent::RegCheck { query, check } => {
        let answer = if check.account.is_none() && check.ip.is_ipv6() {
            CheckAnswer::Deny("IPv6 clients must authenticate first".into())
        } else {
            CheckAnswer::Allow
        };
        ctx.answer_check(*query, answer)?;
    }
    NetEvent::RegCheckDone { key, .. } => {
        self.pending.remove(key);
    }
    _ => {}
}
```

The checks **fail open**: with no module granted `query.answer`, or its inbox full, the core answers `OK` itself, so a
missing or stuck checker never locks users out. A check your module could not take is counted in its
`checks_failed_open` (`rustworld ctl status`) and warned about on `rustworld::core` at most once per 10 seconds. A
check line the core cannot parse is answered `OK` the same way, with
a WARN on `rustworld::core`, and is not delivered. The core does not time out your answer; ircu3 enforces the
registration-check timeout itself and fails open.

### Network queries

`ctx.net()` returns a `NetQuery` over the same latest live state `ctx.snapshot()` returns, with lookups modules commonly
need:

| Method | Returns |
|---|---|
| `users_by_ip(ip)` / `users_in_cidr(&cidr)` | Sessions at an address or inside a `Cidr` block |
| `users_matching(&mask)` | Sessions matching a `UserHostMask`: the ident against the user part, the host part against the host, the IP text, or as a CIDR block holding the IP |
| `users_by_realname(glob)` | Sessions whose realname matches the glob |
| `clone_count(&cidr)` / `ident_clone_count(ident, &cidr)` | Users inside a block (with that ident, ASCII case-insensitive) |
| `glines()` / `gline(mask)` | `GlineInfo` (mask as `user@host`, `user@ip/bits`, `$R<realname>` or `#channel`, reason, setter, times, active) |
| `jupes()` | `JupeInfo` per jupe |
| `servers()` | `ServerInfo` per network member: name, id, role, linked, absent since, user count |
| `channels_where(pred)` | Casefolded names of the channels for which `pred(name, &Channel)` holds |
| `user(session)` / `state()` | The `User`, and the whole `State` |

Addresses are compared in canonical form, so an IPv4-mapped address (`::ffff:a.b.c.d`) counts as IPv4. Address lookups
use an index the core builds on the first `net()` call after each new state and shares with every module, so
repeated queries are cheap and modules that never query pay nothing; mask, realname and channel lookups scan the
state. To query a `Delivery` snapshot instead, use `NetQuery::new(d.snapshot.clone())` (it builds its own index).

```rust
let net = ctx.net();
let block = Cidr::mask(check.ip, 24)?;
if net.clone_count(&block) >= 5 || net.ident_clone_count(&check.ident, &block) >= 2 {
    ctx.answer_check(query, CheckAnswer::Deny("Too many connections from your network".into()))?;
}
```

### TLS fingerprints

`ctx.tls_fingerprint(session)` returns the user's TLS client certificate fingerprint, `Option<String>`: the SHA-256 of
the certificate as 64 lowercase hex digits, as ircu3 replicates it from rules version 2 (users introduced before rules
2 have none until a resume or a Hydra promotion records theirs). It is `None` for a user without a certificate, an
unknown session, a network below rules 2, and whenever the module is not granted `user.tls.fingerprint`. As in ircu3,
where `ServiceCore::tls_fingerprint` needs the scope, the fingerprints reach the core only while the member's network
grant holds `user.tls.fingerprint`: without it the live state (`ctx.snapshot()`, `State::tls_fingerprints`) carries
none, and neither do the `UserTlsFingerprint` hints. Read them through `ctx.tls_fingerprint`, not from the state: only it
checks the module's own grant. Declare the scope in the manifest; the daemon only warns when the network grant lacks
it, so a module can treat it as optional (`None` everywhere).

### Account IDs

`ctx.account_id(account)` returns a `BoxFuture<'static, Result<u64, LookupError>>`: the ID (ircu2's `acc_id`, a
user's `account_meta.id`) of the network account `account`, whether or not anyone is logged in to it. Nothing is asked
before the future is polled; it is `Send + 'static`, so it can be awaited on a spawned task.

1. A client of the live state logged in to the account (the name compared ASCII case-insensitively) with a non-zero
   ID gives it, and nothing is asked.
2. Else, with `account.lookup`, the network's policy backend is asked (`Action::AccountLookup`, answered by a member
   with `[policy]`, i.e. cservice-api): its ID, or `LookupError::NotFound`.
3. Else, when the backend is unavailable and `[member] channel_service` names a server
   ([config.md](config.md#member-required)), with `query.xquery`, that server is asked `XQUERY ISUSER +<account>`
   (GNUWorld's mod.cservice): the ID of its `ISUSER YES <name>:<id>:<flags>` line, or `NotFound` for `ISUSER NO`.

Without an answer it is `LookupError::Unavailable` with each source's reason (`policy backend: ...; channel service:
...`); a name that is no plausible account name (`rustworld_util::irc::valid_account`) is `InvalidAccount` and asks
nothing. The whole call takes at most `ACCOUNT_ID_TIMEOUT` (30 s), then `TimedOut`. Declare both scopes in the
manifest, with a note each in `network.scope_notes` for `rustworld grant`.

In tests, the host of `Ctx::new_for_test_answering` answers a lookup `Unavailable` and an `XQUERY` with a failure until
`HostLog::answer_with` scripts other answers; the fake mesh has `FakeControl::script_account`, `script_xquery` and
`fail_xqueries`.

### Timers

`set_timer(after)` returns an id and later delivers `NetEvent::Timer { id }`. Delays longer than 365 days are clamped
to 365 days (`MAX_TIMER`). A full host queue is `SubmitError::Busy`, and then the timer will never fire: handle it.
Once set, a timer is delivered even when it fires while your inbox is full: it waits for room (and for no longer than
the module is loaded). Cancelling or replacing it before it is delivered still stops it.
Timers survive a hot upgrade (see below).

### Paced submission

A mass operation (kick every member of a channel, G-line every address in it) would flood the host queue and the
network if you submitted each action at once. `ctx.submit_paced(actions, per_interval, interval)` queues the whole
batch instead, and the host sends at most `per_interval` of its actions per `interval`, in order: the first round at
once, the next one `interval` later, and so on. It never blocks and returns a `PacedBatch { id, actions }`: `id` is
the batch's `PacedId`, `actions` the `ActionId` of each action, in the order given. The host holds to the pace
even when it is busy: a round that went out late moves the next one back, so two rounds are never less than
`interval` apart.

- **All or nothing.** Every action is scope-checked up front; if any is refused, `Err(SubmitError::Scope(..))` and
  nothing is queued. `per_interval` must be at least 1 and `interval` at least 100 ms (`MIN_PACED_INTERVAL`), else
  `SubmitError::InvalidPacing`. An empty batch is accepted and ends at once with
  `PacedDone { sent: 0, cancelled: false }`.
- **Cap.** A module may have at most 10 000 paced actions waiting (`MAX_PACED_QUEUED`), over all its batches. A batch
  that would go past it is `SubmitError::Busy`, and nothing is queued; so is a full host queue.
- **Each action is a normal submit** when its turn comes: the host checks its scope again and sends it under the
  `ActionId` that `submit_paced` returned for it (taken from the same counter as `submit`, so ids never collide), and
  its outcome arrives as `NetEvent::ActionOutcome { id, outcome }`. Keep the ids to act on each outcome, such as
  recording a G-line only once the network confirmed it. An action refused at that point (say your pseudo-user is
  gone) gets `Outcome::Refused` as its outcome, and the rest of the batch still goes out. An action that is never
  sent (cancelled or dropped) gets no outcome.
- **The end** of a batch is `NetEvent::PacedDone { id, sent, cancelled }`, delivered whenever a batch ends (but not
  when it is dropped, see below): `sent` counts the actions sent (refused ones included), `cancelled` says whether
  `cancel_paced` dropped the rest.
- `ctx.cancel_paced(id)` drops the not-yet-sent rest and returns `true`; it returns `false` for an unknown id or a
  batch already sent in full or cancelled. Actions already sent are not recalled.
- Unloading or reloading the module (and `Stopping`) drops its batches, and so does a hot upgrade: paced batches are
  not carried over it. A batch dropped this way gets **no** `PacedDone` (the load it belonged to is gone); the new load
  starts with no batches.

```rust
// Kick everyone but our own pseudo-user from `#chan`, 5 kicks every 2 seconds.
let me = ctx.my_pseudo();
let state = ctx.snapshot();
let members = state.channels.get("#chan").map(|c| &c.members);
let kicks: Vec<Action> = members
    .into_iter()
    .flat_map(|m| m.keys().copied())
    .filter(|s| Some(*s) != me)
    .map(|target| Action::Kick {
        source: Source::Server,
        channel: "#chan".into(),
        target,
        reason: "Channel closed".into(),
    })
    .collect();
self.clearing = Some(ctx.submit_paced(kicks, 5, Duration::from_secs(2))?.id);

// Later, in `handle`:
if let NetEvent::PacedDone { id, sent, cancelled } = &d.event
    && Some(*id) == self.clearing
{
    ctx.log().in_scope(|| tracing::info!(sent, cancelled, "#chan cleared"));
    self.clearing = None;
}
```

### Publish and call

Modules talk to each other through the host, never directly.

- `publish(topic, payload)` broadcasts `NetEvent::Custom { from, topic, payload }` to every *other* running module
  whose subscription includes `EventKind::Custom` (add it to `Subscription::kinds` to receive publishes). `payload` is an `Arc<dyn Any + Send + Sync>`; receivers downcast it.
  It is fire-and-forget: a full target inbox drops it.
- `call(instance, topic, payload)` delivers a `Custom` event to one instance (whatever its subscription) whose
  payload is an `Arc<CallEnvelope>`. The callee answers with `envelope.reply(value)`; the caller gets a
  `oneshot::Receiver<Payload>` that errors if the call could not be queued or was never answered. Always wrap the
  wait in a `tokio::time::timeout`, since the callee may be busy, unloaded or stale.

### Database: pools and `listen`

An instance's database is set in its own file: `[core.database]` with a `url` gives it a pool of its own, named after
the instance; `[core] database = "<name>"` names a shared `[database.<name>]` pool of `rustworld.toml`. `ctx.database()`
returns that pool (`None` without one, or when its URL is invalid) and `ctx.database_name()` its name. `ctx.db(name)`
returns a pool by name, only for the module's own database (and for pools an old `databases` key of its entry lists).
Pools are created lazily: a database that is down shows as unhealthy and is retried, and never stops startup or a load,
so expect `sqlx` errors at query time (`ModuleError` converts from `sqlx::Error`). A reload with changed pool settings
replaces the module's own pool.

`ctx.listen(pool, channel)` registers a PostgreSQL `LISTEN` (pass `ctx.database_name()`). Notifications arrive as
`NetEvent::DbNotify { pool, channel, payload }`. It returns `false` if the module may not use the pool or the host
queue is full. A replaced pool's LISTENs move to the new one. Two limits to design for:

- Notifications sent while the listener connection is down are lost. After a reconnect the core sends a synthetic
  `DbNotify` with payload `RECONNECTED_PAYLOAD` per subscribed channel (once per channel, and also when the first
  connect failed and a later attempt succeeded). Refresh your state when you see it.
- A full inbox drops the notification (a directed event).

Schema migrations are applied with `rustworld_db::migrate::run(pool, dir, schema)`. Every owner of migrations (the
core, each module) gets its own PostgreSQL schema, named after it (for example `ccontrol`): `run` creates the schema
if missing and runs sqlx's migrator with the `search_path` set to it, so each schema keeps its own
`_sqlx_migrations` table and version numbers of different owners never collide. Rerunning is a no-op. The schema name
must match `^[a-z_][a-z0-9_]{0,62}$` (otherwise `DbError::InvalidSchema`). Two rules follow:

- Migration files must not hard-code a schema: an unqualified `CREATE TABLE opers (...)` lands in the owner's schema.
- Runtime queries run with the default `search_path`, so they must schema-qualify their tables
  (`SELECT ... FROM ccontrol.opers`).

### Logging

Log with `ctx.log_event(level, sub_target, text)`: it emits `text` (the record's `message`) at `level` under your own
target, `module::<instance>`, or with `Some(sub)` under `module::<instance>::<sub>` (such as `module::ccontrol::limits`),
so the configured levels, the log sinks that select those targets (`targets`, `exclude`) and `subscribe_log` all see
it. This is the supported way to reach your `module::<instance>` targets: the `tracing` macros (`tracing::info!` and
the rest) fix their target when they are compiled, so without an explicit `target:` they log under your Rust module
path (such as `rustworld_mod_ccontrol::commands`), and the instance name is not known then. Use them for developer
diagnostics that need no instance-specific routing.

The targets `module` and `audit` and everything below them are **reserved** for the core: the logger drops any event
under them that the core did not emit (through `ctx.log_event` or `ctx.audit`). A `tracing::info!(target:
"module::other", ..)` or `target: "audit::x"` in a module therefore reaches no sink and no subscription, so a module
cannot pose as another module or forge audit records in the logs. Modules are compiled into the binary, so this is
defense in depth rather than a sandbox; modules depend on `rustworld-core` only, never on `rustworld-log` directly.

A sub-target must be one or more of `[a-z0-9_]`, so one module cannot log under another's target. An invalid one is
not used: the record goes to `module::<instance>`, and the first invalid sub-target of each load is reported there once
at WARN.

```rust
ctx.log_event(tracing::Level::INFO, None, "alice (alice) GLINE *@spam.example 1h spam");
ctx.log_event(tracing::Level::WARN, Some("limits"), "#chan crossed its join limit");
```

`ctx.subscribe_log(min_level)` (a `tracing::Level`) subscribes you to your own log records: from then on every record
whose target is `module::<instance>` or lies below it, at `min_level` or above, arrives as
`NetEvent::LogRecord { target, level, text }`. `text` is the message followed by the other fields as ` key=value`,
with control characters replaced by spaces (IRC formatting codes are kept), so it can be sent to IRC as is. Records of
other modules and of the core never arrive. The subscription does not depend on the configured levels: at `debug` you
get your debug records even when the log level is `info`. Every module may subscribe, with or without `control`, but
only to its own records: the core holds the one log subscriber and subscribes you by your instance name. It returns
`false` if logging is not installed (or the host queue is full). Subscribing again replaces the level; the subscription ends when the module is unloaded or reloaded,
so subscribe in `init`.

- **Lossy.** Up to 256 records wait for you; more are dropped and counted in `log_dropped` of `rustworld ctl modules`.
- **Network events first.** Records share your inbox with network events but always leave a reserve for them: a record
  is only queued while more than max(8, inbox / 4) inbox slots are free; otherwise it is dropped and counted in
  `log_dropped`. A noisy subscription cannot make you lose deltas (and be resynced) or overflow your inbox. Records
  never count in `dropped`.
- **Bounded.** `text` is cut to at most 4096 bytes, on a character boundary, ending with `…`.
- **No feedback loop.** Records you log while handling a `LogRecord` are not delivered back to you. The host marks
  your task while it runs `handle` for a `LogRecord`; the mark holds across `.await`s, but a task you spawn from the
  handler does not carry it: what such a task logs is delivered to you again, so do not log from it in reaction to a
  record.

```rust
fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
    Box::pin(async move {
        ctx.subscribe_log(tracing::Level::INFO);
        Ok(())
    })
}

// in handle: pass each record on to the opers who asked for it (`self.log_watchers`, your own list)
if let (NetEvent::LogRecord { text, .. }, Some(me)) = (&d.event, ctx.my_pseudo()) {
    for &oper in &self.log_watchers {
        let _ = ctx.notice(Source::Pseudo(me), MsgTarget::User(oper), text.as_str());
    }
}
```

### Audit log

`ctx.audit(AuditRecord { .. })` records an operator action in the audit log the core keeps for every module (in the
spirit of GNUWorld's command log). Record each command that changes something, once you know its result:

| Field | Type | Content |
|---|---|---|
| `actor_account` | `Option<String>` | The actor's account, if logged in |
| `actor` | `String` | `nick!user@host`, or `api:<token name>` for a request through your routes |
| `command` | `String` | The command name |
| `args` | `String` | Its arguments. Leave secrets such as passwords out |
| `outcome` | `Option<String>` | The result, for example `ok` or the error you replied with |

`audit` never blocks and never fails. Control characters (CR, LF, NUL and the rest) become spaces and the fields are cut on a character boundary
(`command` 64 bytes, `args` 1024, `actor` and `actor_account` 256, `outcome` 256). The record is always logged at INFO
under the target `audit::<instance>`; when the operator configured `[audit]` it is also queued and stored in
PostgreSQL by a core task (see [audit.md](audit.md#audit-log)). The queue is bounded: while the database is
down the oldest records are dropped beyond 10 000.

`ctx.audit_recent(limit).await` returns your own instance's stored records (`AuditEntry { id, ts_unix_ms,
actor_account, actor, command, args, outcome }`), newest first, at most `limit` and never more than 100. It fails with
`AuditError::NotConfigured` without `[audit]`, `AuditError::NotReady` while the core is still waiting for the database
to create the audit table, `AuditError::Disabled` after a permanent migration failure, and `AuditError::Db(..)` when the
query fails. `ctx.audit_since(limit, since_unix_ms).await` returns the records made at or after `since_unix_ms` instead,
oldest first, under the same limit and errors. Records still waiting in
the queue are not returned yet. The future is `Send + 'static`, so it can run on a spawned task.

```rust
use rustworld_core::{AuditError, AuditRecord};

// in handle, after acting on `KICK #chan nick` from an oper
ctx.audit(AuditRecord {
    actor_account: Some(account.clone()),
    actor: format!("{nick}!{user}@{host}"),
    command: "KICK".to_owned(),
    args: format!("{chan} {target}"),
    outcome: Some("ok".to_owned()),
});

// LASTCOM: show the last 10 commands
match ctx.audit_recent(10).await {
    Ok(entries) => {
        for e in entries {
            let _ = ctx.reply(&msg, &format!("{} {} {} {}", e.ts_unix_ms, e.actor, e.command, e.args));
        }
    }
    Err(AuditError::NotConfigured) => {
        let _ = ctx.reply(&msg, "the audit log is not stored on this server");
    }
    Err(e) => {
        tracing::warn!(target: "module::ops", error = %e, "audit read failed");
    }
}
```

### Metrics

`ctx.metrics()` registers the module's own Prometheus families. The daemon serves them on its metrics listener (see
[metrics.md](metrics.md#metrics)) as `rustworld_module_<kind>_<name>`, with an `instance` label the core adds to
every sample; a counter's samples get `_total` on top. Register in `init` and keep the handles:

```rust
use rustworld_core::metrics::{CounterVec, GaugeVec};

struct Ops {
    commands: Option<CounterVec>,
    queue: Option<GaugeVec>,
}

// in init
let m = ctx.metrics();
self.commands = Some(
    m.counter("commands", "Commands run, by command and outcome", &["command", "outcome"])
        .map_err(|e| ModuleError::Other(e.to_string()))?,
);
self.queue = m.gauge("queue_depth", "Jobs waiting", &[]).ok();
let lookup = m.histogram("lookup_seconds", "Account lookups", &[], &[0.01, 0.1, 1.0]).ok();

// in handle
if let Some(c) = &self.commands {
    c.inc(&["kick", "ok"]); // rustworld_module_ops_commands_total{instance="ops",command="kick",outcome="ok"} 1
}
if let Some(q) = &self.queue {
    q.set(&[], 3);
}
```

| Method | Registers |
|---|---|
| `counter(name, help, labels)` | A `CounterVec`: `with(values)` gives the `Counter` (`inc`, `inc_by`), `inc(values)` adds 1 |
| `gauge(name, help, labels)` | A `GaugeVec` of `i64` gauges: `with(values)` (`set`, `inc`, `dec`), `set(values, v)` |
| `histogram(name, help, labels, buckets)` | A `HistogramVec`: `with(values)` (`observe`), `observe(values, v)`; `buckets` are increasing upper bounds, `+Inf` is added |

`values` are the label values in the order the labels were registered. Rules, each an error (`MetricsError`) at
registration:

- **Names** are `[a-z][a-z0-9_]*`, at most 48 bytes, and do not end with `_total`, `_count`, `_sum`, `_bucket`,
  `_created`, `_info` or `_gcount`; use base units (`_seconds`, `_bytes`). A name that would land on a core family is
  refused. Label names follow the same pattern, at most 4 of them, and may not be `instance`, `le` or `quantile`.
- **Bounds**: at most 32 families per instance and 32 buckets per histogram. A family keeps at most 256 label value
  sets; a new one past that, or a value set of the wrong length, gives a handle that records into nothing and counts
  in `rustworld_module_metric_series_overflow_total`. Label values must come from a small set you know in advance (a
  command name, an outcome, a level): **never** a nick, account, address, mask, channel or any text a user chooses.
- **Same name again**: registering a name again with the same type, help, labels and buckets returns the same family
  (so a helper may simply register before each use); with another shape it is `MetricsError::Conflict`, also when
  another instance of the same kind registered it differently. Instances of one kind share each family, told apart
  by `instance`.

Each load gets a fresh set: a reload starts the families from zero (Prometheus sees a counter reset) and never
duplicates them, an unload removes them, and a failed instance keeps its last values until it is unloaded or loaded
again. A handle kept from an earlier load records into families no scrape sees. A hot upgrade starts every family
from zero in the new process. Values that are state rather than events (a queue length, a table size) are best set
when they change, or from the snapshot on `Resync`, not counted up from events.

### Core control

`ctx.control()` is `Some(CoreControl)` only when the manifest declares `control: true`. It offers `modules()`,
`status()`, `rehash()` and `shutdown(reason)`. Control can shut the daemon down: declare it only in modules whose
users are trusted at that level. `db_status()` and the full log handle (`ctx.logging()`) are gated the same way.

## Hot upgrade: `save_state` and `restore_state`

For a hot upgrade the core freezes, asks each running module for `save_state()`, hands the bytes and the pending
timers to a new process, and calls `restore_state(version, bytes)` there **before** `init`.

- `save_state` returns `(format version, bytes)`, or `None` for "nothing to keep". Use any encoding you can read
  back; the version is yours, so a newer build can read an older build's bytes and migrate.
- If `restore_state` fails, the module starts fresh (the error is logged) and its timers are not re-armed.
- Timers are handed over as wall-clock deadlines and re-armed with the remaining time. Ids of new timers continue past
  the restored ones.

- Landed pool users (`Ctx::spawn_users`) are handed over with their sessions and tags, and owned by the module again
  from the start. Right after the first `Ready`, before any other event, each one still on the network is announced
  as `PoolEvent::Landed` and each one gone as `PoolEvent::Gone` with `GoneReason::Split`. Build your view of the pool
  from these, not from saved state. If the link is lost before that `Ready`, they are dropped without an event.

**What is not handed over** (`crates/core/src/handover.rs`):

- Outcomes of actions in flight at the freeze: an action submitted before it, whose outcome had not come back, never
  gets its `ActionOutcome` (or `submit_wait` reply).
- Deliveries queued in module inboxes at the freeze.
- Timers set after a module's `save_state` timed out.
- Pool users still pending at the freeze: each comes back as `PoolEvent::Refused` with reason `"hot upgrade"` right
  after the first `Ready` (once, even if the link is lost before it), and one already given a session is quit. Spawn
  them again if you still want them.

Tags do not restart after an upgrade: re-announced users keep theirs, and spawning a tag in use is refused. A module
without saved state must move its tag counter past every tag it sees re-announced.

So be idempotent across an upgrade and rebuild what you derive from the network from the snapshot on `Ready` and
`Resync`, rather than rely on seeing every event exactly once.

Both are used for real by the hot upgrade ([hot-upgrade.md](hot-upgrade.md#hot-upgrade)): the old process calls
`save_state`, the new one `restore_state` and then `init`. When an upgrade rolls back instead, the module is not
rebuilt: it resumes where it paused, with its timers re-armed, and sees `LinkLost` and `Ready` while the mesh member
relinks. Either way your pseudo-user stays on the network under the same session.

## Routes

`routes(&self, ctx: Ctx) -> Option<axum::Router>` returns HTTP routes that the core mounts under
**`/api/<instance>/`**. Write them relative to that prefix: a route `/user/{nick}` of instance `debug` is
`GET /api/debug/user/{nick}`. The prefix is stripped before your router sees the request, and unmounted when the
instance unloads. An instance named `core` is reserved and never mounted.

Access control is done by the API engine, **not by your module and not by `permit_user`**: a request must carry a
bearer token whose `modules` list contains your instance (or `"*"`), and a token with `access = "read"` is limited to
`GET` and `HEAD`. A route therefore needs no auth code, but remember that IRC-side account checks do **not** apply to
it. Anything a route returns is visible to every token with access to that instance. Treat `GET` as read-only and
use `POST`/`PUT`/`DELETE` for changes, because that is what `read` tokens are denied.

Use the `Ctx` passed to `routes` (it is a clone; keep it in the router state) to read `snapshot()` or submit actions.

Who called is in the request extension `rustworld_api::ApiCaller { token, access }`: the label of the token the
request was accepted with and its access level (`Access::Read` or `Access::Write`), never the token or its hash. Take
it with `axum::Extension<ApiCaller>` to attribute writes (for example `api:<token>` as the actor of an audit record) or
to show a read token less than a write token. The `Authorization` header and the auth layer's own extensions are
removed before your router runs.

## Config reload

`reload_config(&mut self, ctx, raw)` gets the freshly read table of your file. Validate it fully first and apply it
only if it is valid; return an error to leave the old config in force. Settings that cannot change live (a nick,
presence) should be documented as taking effect on `reload` (unload and load). mod.debug applies `permit_user` live
and the rest on reload.

A module can ask for its own file to be read again, as a REHASH command would: `ctx.reload_own_config()` does what
`rustworld ctl reload-config <instance>` does and needs no `control` grant. It returns at once; `reload_config` is
called later in the module's own task, so do not wait for it in the handler that asked. The core logs the result on
`rustworld::core` (INFO, or WARN when the file cannot be read or `reload_config` refuses it).

## Example: an echo module

A stealth module that repeats whatever an authorised account sends it. It needs the `server.notice` scope (it replies
from the server, because stealth modules have no pseudo-user).

```rust
use std::collections::BTreeSet;

use rustworld_core::{
    BoxFuture, Ctx, Delivery, EventKind, Manifest, Module, ModuleError, NetEvent, Presence, Scope,
    Subscription,
};
use serde::Deserialize;

pub const KIND: &str = "echo";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default = "default_names")]
    stealth_names: Vec<String>,
    #[serde(default)]
    permit_user: Vec<String>,
}

fn default_names() -> Vec<String> {
    vec!["echo".to_owned()]
}

pub struct Echo {
    names: Vec<String>,
    permit: BTreeSet<String>, // ASCII-lowercased accounts
}

pub fn factory(table: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    let cfg: Config = table
        .clone()
        .try_into()
        .map_err(|e: toml::de::Error| ModuleError::Config(e.message().to_owned()))?;
    Ok(Box::new(Echo {
        names: cfg.stealth_names,
        permit: cfg.permit_user.iter().map(|a| a.to_ascii_lowercase()).collect(),
    }))
}

impl Module for Echo {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: Presence::Stealth { names: self.names.clone() },
            // `Message` is delivered whatever the subscription says; naming it just documents the intent.
            subscription: Subscription::kinds([EventKind::Message]),
            scopes: BTreeSet::from([Scope::ServerNotice]),
        }
    }

    fn init<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            if let NetEvent::Message(msg) = &d.event {
                let allowed = msg
                    .from_account
                    .as_deref()
                    .is_some_and(|a| self.permit.contains(&a.to_ascii_lowercase()));
                if allowed && msg.kind == rustworld_mesh::MsgKind::Privmsg {
                    // Sent from the server, to the sender, because the message was to a stealth name.
                    ctx.reply(msg, &msg.text)?; // SubmitError converts into ModuleError
                }
            }
            Ok(())
        })
    }
}
```

The config file (`modules/echo.toml`):

```toml
stealth_names = ["echo"]
permit_user = ["mriron"]
```

and its `[[module]]` entry in `rustworld.toml`:

```toml
[[module]]
instance = "echo"
kind = "echo"
config = "modules/echo.toml"
```

The scopes come from the echo module's manifest (`server.notice`); the network's grant must give them to the member.

`/msg echo@uworld.undernet.org hello` from the account `mriron` is answered with a notice `hello`. (This is a sketch
checked against the API, not a shipped module; a crate with the same layout as `crates/mod-s3test` is the quickest way
to turn it into one.)

## Registering a new module kind

1. Create a crate, `crates/mod-<name>`, depending on `rustworld-core`, `rustworld-mesh`, `serde` and `toml`
   (copy `crates/mod-s3test/Cargo.toml`). It exports `KIND: &str` and `factory`. The workspace picks up every crate
   under `crates/`.
2. Add it to `[workspace.dependencies]` in the root `Cargo.toml`
   (`rustworld-mod-<name> = { path = "crates/mod-<name>" }`) and to `crates/rustworld/Cargo.toml`.
3. Register the factory in `crates/rustworld/src/modules.rs`, in `builtin_registry`, next to the others:

   ```rust
   registry.register(rustworld_mod_s3test::KIND, rustworld_mod_s3test::factory);
   registry.register(rustworld_mod_echo::KIND, rustworld_mod_echo::factory); // new
   ```

4. Add a `[[module]]` entry with `kind = "<KIND>"` and a module config file (with a `[core]` table if the instance needs
   a database or other core-handled settings). `rustworld check-config` now checks both.

A kind name that is not registered fails the load of its instances. `Registry::register` returns the factory it
replaced, so registering two kinds under one name silently overwrites; keep the names unique.

A module whose code must stay out of this repository is built into its own binary instead; see
[private-modules.md](private-modules.md).

## `rustworld-util`

Modules depend on `rustworld-core` and `rustworld-util`; do not copy these helpers into a module. Every public item
has rustdoc.

| Module | Contains |
|---|---|
| `irc` | RFC 1459 `casefold` and `casefold_eq`, validators for nicks, idents, hosts, accounts and channels, `nick_user_host`, `member_prefix`, `user_mode_string` |
| `mask` | `glob_match` (`*`, `?`), `UserHostMask` and `NickUserHost` parsing, `pick_by_name` |
| `ip` | `Cidr` (parse, contains, mask, and `parse_ip_mask` for an address, a block or an octet glob such as `10.1.*`), `min_bits` and `wider_than_min_bits` for G-line width limits |
| `time` | `now_unix_ms` (the only place that reads the system clock), `parse_duration` (`90`, `5m`, `1h30m`, `2d`), `format_duration`, `format_ago`, `format_time` |
| `text` | `sanitize` (control characters to spaces), `strip_format`, line splitting and wrapping for IRC replies |
| `command` | `Tokens`, `CommandTable` and `AccountGate` for account-gated command dispatch |

## Testing

`rustworld-core` has a `testkit` feature and `Ctx::new_for_test` / `CtxParts::for_test`, which give you a `Ctx` whose
host requests you can read from a channel, as `crates/mod-debug` does. `rustworld-mesh` has a scriptable fake mesh
(`rustworld_mesh::fake`) and, with its `testkit` feature, a `StateBuilder` for building snapshots. For the whole
stack, run the daemon on the fake backend ([operating.md](operating.md)).
