---
mode: delegated
complexity: complex
type: feature
playwright: false
frontend-design: false
spec-version: 1
created: 2026-12-15T22:00:00
---

# Plan: RustWorld core and mod.debug

## Task Description
RustWorld is a rewrite of GNUWorld (`/Users/erik/Code/gnuworld`, branch `feat/core-overhaul`) in Rust. It is an IRC
services daemon that joins an ircu3 network (`/Users/erik/Code/ircu3`, branch `feat/mesh-core-foundation`) as a
zero-vote **service member** of the mesh, by linking the ircu3 crates as a library. This spec builds the RustWorld
**core** and its first module, **mod.debug**, a port of GNUWorld's `mod.debug` extended for ircu3.

The core hosts several modules in one process, delivers network events to them, gives them a logger, PostgreSQL
pools, an HTTP API engine, and an action handle to act on the network. It supports hot upgrade by whole-process
handover.

The ircu3 server side (`NetRole::Service`, `[[service]]` grants with scopes, the `ircu3-service` library crate) is
owned by a separate session ("Ircu2 Docker mesh test harness"). It **merged** into ircu3 `feat/mesh-core-foundation`
at `b9a055d` on 2026-12-15. This spec still builds the core against a RustWorld-owned mesh interface with an in-memory
fake backend first, then adds the `Ircu3Mesh` adapter over `ircu3-service`. Tasks marked **NEEDS-IRCU3** check that
`/Users/erik/Code/ircu3/crates/service` exists and stop as BLOCKED if it doesn't.

## Objective
When this plan is complete:
- A `rustworld` binary runs one service member hosting several modules, configured by a core `rustworld.toml` and one
  TOML file per module.
- The core turns **final** network history into typed events, delivers them to per-module async inboxes, enforces
  per-module scopes on actions, and routes stealth (`name@member`) and pseudo-user messages to modules.
- Logging (`tracing`, per-module hierarchy, console/file/IRC sinks, live reload), PostgreSQL (`sqlx`, named pools,
  LISTEN/NOTIFY events, per-module migrations) and the HTTP API engine (`axum`, per-module routes, scoped tokens,
  `rustworld ctl`) work.
- mod.debug answers USERINFO (with Hydra), CHANINFO, SERVERS, SERVERINFO, NETCONFIG, SHUTDOWN, REHASH, LOGLEVEL,
  DBSTATUS and STATUS, over IRC and read-only HTTP routes.
- Everything is tested against the fake mesh. Once `ircu3-service` exists, the `Ircu3Mesh` adapter, hot upgrade and the
  Docker milestone checks run against a real ircu3 mesh.

## Problem Statement
GNUWorld is a C++ P10 services daemon: single-threaded `select()` loop, `dlopen` modules with no real reload (unload
then load drops all state), blocking `PQexec` on the main loop, a global `Network` object, and event registration that
can silently disagree with overridden hooks. ircu3 replaces the tree/P10 network with a replicated mesh where services
are mesh members. A service process restart makes every pseudo-user quit (a visible services split). ircu3's log can
also roll back and reorder history above its watermark, so naive event forwarding would show services things that
later get undone. Services take persistent decisions (G-lines, DB writes, op scoring), so that is unacceptable.

## Solution Approach
Agreed decisions (all confirmed by the user):
1. **Modules are compiled in.** Each module is a crate implementing the `Module` trait. The binary contains all of
   them, and config chooses which instances run. Modules can be loaded, unloaded and reloaded live (new instance,
   config re-read). Code changes use a **whole-process hot upgrade**: the new binary takes over by handover. Module
   state is saved and restored, and the `ircu3-service` state and mesh connections are handed over (Linux only, like
   `ircd upgrade`). macOS does a plain restart.
2. **One process = one service member**, hosting several modules. The member's ircu3 scopes are the union of its
   modules' needs. The core enforces each module's declared scope subset locally, before submitting.
3. **Typed event bus.** One `NetEvent` enum. Each module runs on its own tokio task with a bounded inbox and a
   subscription filter. Every delivery carries an `Arc` snapshot of the final state the event came from.
4. **Final history only.** Events derive only from state at or below ircu3's watermark W, which is never rewound.
   No live or provisional events in v1. The derivation compares the old and new final snapshots, using the
   newly-final ircu3 events as hints. On a snapshot start or fallback, modules get `Resync` and must rebuild their caches.
5. **The mesh loop is never stalled.** The mesh backend runs in its own task and talks to the core only through
   channels. Module, DB and API work must never block it: RustWorld counts in every member's watermark, so a stalled
   RustWorld delays finality network-wide.
6. **Logger:** built on `tracing` with targets `rustworld::<area>` and `module::<name>`. Per-target levels and sinks come
   from `[logging]`, live-reloaded on SIGHUP or through the API. v1 sinks are console, file (text or JSON, daily
   rotation) and an IRC channel (rate-limited). A `Sink` abstraction leaves room for Prometheus, Pushover and
   OpenTelemetry later; they are not built now.
7. **Database:** `sqlx` (postgres, tokio, rustls). Named pools are configured in `[database.<name>]`. LISTEN/NOTIFY
   reaches subscribed modules as `NetEvent::DbNotify`. Per-module migrations are opt-in. Pools reconnect with backoff
   and never exit the process.
8. **API engine:** one `axum` server owned by the core. Each module mounts routes under `/api/<instance>/`, and core
   endpoints sit under `/api/core/` plus `/healthz` and `/readyz`. Bearer tokens are stored as argon2 PHC hashes and
   scoped by module and read/write. The default bind is `127.0.0.1:8095`. `rustworld ctl` is an API client.
9. **Presence:** a module is either `pseudo` (owns a visible pseudo-user) or `stealth` (no user; reached by
   `/msg <name>@<member>`, replies and actions come from the member's server name).
10. **Config:** a core `rustworld.toml` plus **one TOML file per module instance**, referenced from the core file.

## Relevant Files
- `/Users/erik/Code/ircu3/crates/service/README.md`, `crates/service/examples/echo.rs`, `crates/service/src/core.rs`
  (`ServiceCore`, `Event`, `Action`, `PseudoUser`, `SubmitError`, `Frozen`), `crates/service/src/runner.rs`
  (`RunnerHandle`, `Clock`), `crates/service/src/config.rs` (`ServiceConfig`): the API the adapter wraps.
- `/Users/erik/Code/ircu3/docs/design/service-members.md`: service member semantics (grants, scopes, final history,
  directed routing, hot upgrade state).
- `/Users/erik/Code/ircu3/crates/core/src/service.rs`: ircu3's `Scope` enum and its string names.
- `/Users/erik/Code/ircu3/crates/core/src/event.rs`: `ServiceAct::{Mode, OpMode, ClearMode}` (server-sourced acts).
- `/Users/erik/Code/ircu3/crates/core/src/state.rs`: `State`, `User` (incl. `hydra: Option<HydraSession>`,
  `resume`, `account_meta`, `umodes: UserModes`, `oper`), `Channel`, `Membership`, `ChannelModes`, `Gline`, `Jupe`.
  `State::new()` / `State::genesis()` exist; `impl Default for State`.
- `/Users/erik/Code/ircu3/crates/core/src/event.rs`: `Event`, `Payload`. (ircu3-service's `LogEvent` is the hint type.)
- `/Users/erik/Code/ircu3/crates/core/src/ids.rs` / `hlc.rs`: `SessionId`, `ServerId`, `OriginId`, `AttachId` (implements `Display`), `Stamp` (the final position type: every event at or below the frontier stamp is final).
- `/Users/erik/Code/ircu3/crates/core/src/netconfig.rs`: `NetConfig`, `NetMember`, `NetRole`, `OperClass`, features.
- `/Users/erik/Code/ircu3/crates/irc/src/diff.rs` and `crates/p10/src/diff.rs`: precedent for "state diff + event
  hints" derivation, including ordering rules (quits, nick changes, joins, modes).
- `/Users/erik/Code/ircu3/docs/design/service-link.md` §7.2: final history, watermark W, F1-F5 (parked design, but the
  finality rules apply).
- `/Users/erik/Code/ircu3/docs/design/services-api-vs-xq.md` §0: service member decisions.
- `/Users/erik/Code/ircu3/docs/design/hot-reload.md`: handover protocol to mirror for RustWorld's upgrade.
- `/Users/erik/Code/ircu3/Cargo.toml`: lints, toolchain, versions to match.
- `/Users/erik/Code/gnuworld/mod.debug/*`: the original commands (USERINFOCommand.cc, CHANINFOCommand.cc, ...).
- `/Users/erik/Code/gnuworld/doc/README.logger.md`: the logger design being ported.
- `/Users/erik/Code/gnuworld/src/client.cc:256,694,869`: stealth modules act as the server.

### New Files
Workspace root:
- `Cargo.toml`: workspace, shared deps, lints.
- `rust-toolchain.toml`, `clippy.toml`, `justfile`, `.gitignore`, `README.md`.
- `examples/rustworld.toml`, `examples/modules/debug.toml`, `examples/modules/s3test.toml`: example config.

Crates (package names in parentheses):
- `crates/mesh` (`rustworld-mesh`): `lib.rs`, `types.rs`, `fake.rs`, `testkit.rs`.
- `crates/mesh-ircu3` (`rustworld-mesh-ircu3`): `lib.rs` (NEEDS-IRCU3).
- `crates/log` (`rustworld-log`): `lib.rs`, `config.rs`, `irc_sink.rs`.
- `crates/core` (`rustworld-core`): `lib.rs`, `config.rs`, `event.rs`, `view.rs`, `derive.rs`, `module.rs`, `ctx.rs`,
  `scope.rs`, `host.rs`, `presence.rs`, `actor.rs`, `handover.rs`.
- `crates/db` (`rustworld-db`): `lib.rs`, `pool.rs`, `notify.rs`, `migrate.rs`.
- `crates/api` (`rustworld-api`): `lib.rs`, `auth.rs`, `router.rs`, `core_routes.rs`.
- `crates/mod-debug` (`rustworld-mod-debug`): `lib.rs`, `commands.rs`, `userinfo.rs`, `chaninfo.rs`, `servers.rs`,
  `netconfig.rs`, `diag.rs`, `routes.rs`.
- `crates/mod-s3test` (`rustworld-mod-s3test`): `lib.rs`.
- `crates/rustworld` (binary `rustworld`): `main.rs`, `run.rs`, `ctl.rs`, `upgrade.rs`.

Docs:
- `docs/ircu3-interface-contract.md`, `docs/modules.md`, `docs/config.md`, `docs/operating.md`.

## Implementation Phases

### Phase 1: Foundation
Workspace scaffold. Mesh interface types and fake backend. Logger core. Config schema. The interface contract document
for the ircu3 session.

### Phase 2: Core Implementation
Event model and service view. Derivation of final events (the correctness-critical part). Module trait and context.
Scope checks. Module host (tasks, inboxes, panics, overload). Presence routing (stealth and pseudo). Core actor. DB
engine. API engine. IRC log sink. Binary and `rustworld ctl`. mod.debug. The S3 test module. Module state save and
restore.

### Phase 3: Integration & Polish
Integration and adversarial tests against the fake mesh. Then, NEEDS-IRCU3: the `Ircu3Mesh` adapter, process
handover, and the Docker milestone tests. Final review, docs, validation.

## Team Members
- Builder Foundation
  - **Role**: workspace scaffold, mesh interface, fake mesh, config, logger, contract doc
  - **Agent Type**: builder
- Builder Core
  - **Role**: event model, service view, final-event derivation, module host, scopes, presence routing, core actor, handover state
  - **Agent Type**: builder
- Builder Services
  - **Role**: DB engine, API engine, IRC log sink, binary and `rustworld ctl`
  - **Agent Type**: builder
- Builder Modules
  - **Role**: mod.debug and the S3 test module
  - **Agent Type**: builder
- Builder Mesh
  - **Role**: `Ircu3Mesh` adapter, process handover, Docker milestone harness (NEEDS-IRCU3 tasks)
  - **Agent Type**: builder
- Tester
  - **Role**: integration tests across core and modules on the fake mesh; adversarial tests of scopes, stealth access, API auth and the final-history guarantee
  - **Agent Type**: tester
- Reviewer
  - **Role**: per-task review and final review against this spec
  - **Agent Type**: reviewer
- Validator
  - **Role**: final mechanical pass/fail against acceptance criteria
  - **Agent Type**: validator

## Review Policy
- **Review After**: each task
- **Fix Loop Trigger**: Critical and Important
- **Max Retries**: 3
- **Skip Review For**: researcher, validator

## Global Conventions (apply to every task)
- **Edition and toolchain:** Rust edition 2024, `resolver = "3"`, stable toolchain (`rust-toolchain.toml` with
  `channel = "stable"`, components `rustfmt`, `clippy`). Licence `GPL-2.0-or-later` via `[workspace.package]`. Every
  crate sets `publish = false`, `edition.workspace = true`, `license.workspace = true`, `[lints] workspace = true`.
- **Lints** (copy of ircu3): `[workspace.lints.rust] unsafe_code = "forbid"`; `[workspace.lints.clippy] all = { level =
  "warn", priority = -1 }`, `dbg_macro = "deny"`, `todo = "warn"`, `unwrap_used = "warn"`. Code must pass `cargo clippy
  --workspace --all-targets -- -D warnings`. `unwrap()` is allowed only in tests, with `#[allow(clippy::unwrap_used)]`
  at the test module level.
- **ircu3 dependency:** path dependencies only:
  `ircu3-core = { path = "../ircu3/crates/core" }` in `[workspace.dependencies]`, plus
  `ircu3-service`, `ircu3-node` and `ircu3-irc` (same `../ircu3/crates/<name>` paths) added only by task
  `mesh-ircu3-adapter`, and only to `crates/mesh-ircu3`.
  RustWorld **never modifies** files under `/Users/erik/Code/ircu3`. Interface needs go into
  `docs/ircu3-interface-contract.md`, and the orchestrator relays them to the ircu3 session.
- **Workspace dependency versions:** pin these in `[workspace.dependencies]`:
  - `tokio = { version = "1.54.2", features = ["full"] }`
  - `tracing = "0.1.44"`
  - `tracing-subscriber = { version = "0.3.23", features = ["env-filter", "json", "registry", "fmt"] }`
  - `tracing-appender = "0.2"`
  - `serde = { version = "1.0.230", features = ["derive"] }`, `serde_json = "1.0.157"`, `toml = "1.2.3"`
  - `rmp-serde = "1.3.1"`, `thiserror = "2.0.21"`, `anyhow = "1.0.105"`
  - `axum = "0.8.9"`, `reqwest = { version = "0.12.28", default-features = false, features = ["json", "rustls-tls"] }`
  - `argon2 = "0.6.0"`, `rand = "0.10.5"`
  - `sqlx = { version = "0.8", default-features = false, features = ["runtime-tokio", "tls-rustls", "postgres", "macros", "migrate"] }`
  - `proptest = "1.12.0"`, `futures = "0.3.34"`, `clap = { version = "4", features = ["derive"] }`
  - `tower = "0.5"`, `http-body-util = "0.1"`
  - If a pinned version does not resolve, use the newest compatible release and note it in the task report.
- **Errors:** library crates use `thiserror` enums. The binary uses `anyhow`. No `std::process::exit` outside `main.rs`.
- **Logging targets:** core code logs with `target: "rustworld::<area>"` (`mesh`, `core`, `host`, `bus`, `db`, `api`,
  `log`, `upgrade`). Module code logs through `ctx.log()` spans and `target: "module::<instance>"`. SQL logs use
  `"module::<instance>::sql"`.
- **Determinism:** `view.rs` and `derive.rs` are pure. They use `BTreeMap`/`BTreeSet` only, with no clock, RNG or I/O.
- **Commits:** each task commits its own work with a conventional message (`feat(core): ...`, `test(core): ...`).
  **No `Co-Authored-By`, no "Generated with" line, no session links.**
- **Casefolding:** nicks and channels are compared with ircu3's `ircu3_core::rules::casefold_rfc1459`.

## Key Interfaces (binding; all tasks use these names)

### `rustworld-mesh` (`crates/mesh/src/types.rs`)
```rust
pub use ircu3_core::event::Event;
pub use ircu3_core::ids::{OriginId, ServerId, SessionId};
pub use ircu3_core::hlc::Stamp;   // use the path where ircu3-core actually exports Stamp
pub use ircu3_core::state::State;

/// The final frontier: every event at or below this stamp is final (ircu3-service `Event::Final{frontier}`).
pub type FinalPosition = Stamp;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
pub struct ActionId(pub u64);

/// Who an action is authored as.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Source { Pseudo(SessionId), Server }

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MsgKind { Privmsg, Notice }

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MsgTarget { User(SessionId), Channel(String), /** every user; Server source only */ Broadcast }

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PseudoSpec {
    pub session: SessionId, pub nick: String, pub ident: String, pub host: String,
    pub realname: String, pub umodes: String /* e.g. "+ik" */,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    Introduce(PseudoSpec),
    Quit { session: SessionId, reason: String },
    Message { source: Source, target: MsgTarget, kind: MsgKind, text: String },
    Join { session: SessionId, channel: String },
    Part { session: SessionId, channel: String, reason: String },
    Mode { source: Source, channel: String, modes: String, args: Vec<String> },
    OpMode { source: Source, channel: String, modes: String, args: Vec<String> },
    ClearMode { source: Source, channel: String, modes: String },
    Kick { session: SessionId /* actor pseudo-user */, channel: String, target: SessionId, reason: String },
    Topic { session: SessionId, channel: String, text: String },
    /// ircu3 requires a pseudo-user as the actor of KILL and GLINE.
    Kill { session: SessionId, target: SessionId, reason: String },
    Gline { session: SessionId, mask: String, reason: String, expire_ms: u64, active: bool },
    Wallops { source: Source, text: String },
    AccountSet { target: SessionId, account: String, id: u64, flags: u64 },
    /// Answer to a registration check (`InboundQuery`), iauthd grammar: `OK [text]`, `NO <reason>`, `MORE <text>`, `AGAIN <text>`.
    CheckReply { query: QueryId, reply: String },
    /// Core-internal: answer to every stealth `name@member` message (`known=false` → the sender gets 401).
    /// Must be sent at once: without an answer within 10 s the sender gets 402.
    DirectedReply { message: MessageId, known: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
pub struct MessageId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
pub struct QueryId(pub u64);

/// `Confirmed` = ircu3-service `Confirmed` for log submissions (the event reached another node), or immediate success
/// for off-log server messages (`send_as_server` has no request id). `Refused` = a `SubmitError` or an async
/// `Refused`. `TimedOut` = neither within 10 s. Truth is always the final state: apply may still void an accepted act.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Outcome { Confirmed, Refused(String), TimedOut }

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum InboundTarget {
    /// A message to one of our pseudo-users.
    Pseudo(SessionId),
    /// A stealth `name@member` message; `name` as written by the sender.
    Stealth(String),
    /// A channel message seen by one of our pseudo-users on that channel.
    Channel(String),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InboundMessage {
    pub id: MessageId, pub from: SessionId, pub from_nick: String, pub from_account: Option<String>,
    pub secure: bool /* true for name@member */, pub target: InboundTarget, pub kind: MsgKind, pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InboundQuery { pub id: QueryId, pub from: OriginId, pub kind: QueryKind }

/// v1 carries registration checks only. SASL (`sasl.answer`) is out of scope: the adapter refuses to start if the
/// grant has `sasl.answer`, so ircu3 never routes SASL to RustWorld.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum QueryKind { Check { key: u64, query: String }, CheckDone { key: u64, disconnect: bool } }

#[derive(Debug, Clone)]
pub enum MeshUpdate {
    /// ircu3-service `Event::Ready` (can act). The adapter follows it at once with a `Snapshot` of the current final
    /// state, so the core always (re)seeds from a complete final state.
    Linked,
    /// Mesh link lost; pseudo-users are gone network-wide.
    Lost { reason: String },
    /// W advanced: the new final state, its position, and the events that became final (hints), in order.
    Final { state: std::sync::Arc<State>, position: FinalPosition, hints: Vec<Event> },
    /// ircu3-service `FinalReset`, or the seed after `Linked`: the final state as a whole; consumers resync.
    Snapshot { state: std::sync::Arc<State>, position: FinalPosition },
    Message(InboundMessage),
    Query(InboundQuery),
    Outcome { id: ActionId, outcome: Outcome },
    /// ircu3-service `Event::Warning`: logged at WARN `rustworld::mesh`.
    Warning(String),
}

#[derive(Debug, Clone)]
pub enum MeshCommand {
    Submit { id: ActionId, action: Action },
    /// A fresh pseudo-user SessionId from the backend (ircu3: `ServiceCore::new_session`).
    NewSession { reply: tokio::sync::oneshot::Sender<SessionId> },
    Shutdown { reason: String },
}

/// The two channel ends a backend gives the core. The backend runs on its own task.
pub struct MeshHandle {
    pub updates: tokio::sync::mpsc::Receiver<MeshUpdate>,   // capacity 4096
    pub commands: tokio::sync::mpsc::Sender<MeshCommand>,   // capacity 4096
    pub member_name: String,
    pub member_id: ServerId,
}
```
A backend **never awaits the core**. If `updates` is full, the backend keeps only the latest `Final` state: a later
`Final` replaces a pending one and its hints are appended. It logs at WARN `rustworld::mesh` "update queue full,
coalescing final states". `Message`, `Query` and `Outcome` are never dropped, and the backend buffers them in its own
`VecDeque`.

### `rustworld-core` events (`crates/core/src/event.rs`)
```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetEvent {
    Ready,                                   // first final state after link (or after Resync)
    Resync,                                  // snapshot start or fallback; rebuild caches from the snapshot
    LinkLost { reason: String },
    UserConnected { session: SessionId, nick: String },
    UserQuit { session: SessionId, nick: String, reason: String },   // reason from hints, else "Quit"
    UserKilled { session: SessionId, nick: String, by: Option<String>, reason: String },
    NickChange { session: SessionId, old: String, new: String },
    AccountChange { session: SessionId, account: Option<String> },
    UserModeChange { session: SessionId, added: String, removed: String },
    OperChange { session: SessionId, oper: bool },
    HydraChange { session: SessionId },
    ChannelCreated { channel: String },
    ChannelDestroyed { channel: String },
    Join { channel: String, session: SessionId },
    Part { channel: String, session: SessionId, reason: String },
    Kick { channel: String, target: SessionId, by: Option<SessionId>, reason: String },
    MemberStatus { channel: String, session: SessionId, op: bool, voice: bool },
    ChannelModeChange { channel: String, added: String, removed: String, args: Vec<String> },
    BanAdded { channel: String, mask: String }, BanRemoved { channel: String, mask: String },
    TopicChange { channel: String, topic: Option<String>, by: Option<String> },
    GlineAdded { mask: String }, GlineRemoved { mask: String },
    JupeAdded { mask: String }, JupeRemoved { mask: String },
    NetConfigChanged { version: u64 },
    Message(InboundMessage),
    Query(InboundQuery),
    ActionOutcome { id: ActionId, outcome: Outcome },
    DbNotify { pool: String, channel: String, payload: String },
    Timer { id: u64 },
    Custom { from: String, topic: String, payload: std::sync::Arc<dyn std::any::Any + Send + Sync> },
    Shutdown { reason: String },
}
```
`Custom` cannot derive `PartialEq`/`Eq`. Implement `PartialEq` by hand, comparing `Custom` by `from`, `topic` and
`Arc::ptr_eq`. Each `NetEvent` has a `kind() -> EventKind` (a fieldless mirror enum).

Delivery envelope:
`pub struct Delivery { pub event: NetEvent, pub snapshot: Arc<State>, pub position: Option<FinalPosition> }`.

Subscription filter:
`pub struct Subscription { pub kinds: BTreeSet<EventKind>, pub channels: Option<BTreeSet<String>> /* casefolded; None = all */ }`.
`Message`, `Query` and `ActionOutcome` addressed to a module, plus `Ready`, `Resync`, `LinkLost` and `Shutdown`, are
always delivered regardless of filter.

### `rustworld-core` module trait (`crates/core/src/module.rs`)
```rust
#[async_trait-free; use Rust 2024 async fn in traits with Box<dyn> via a boxed-future helper]
pub trait Module: Send + 'static {
    /// Called once on load, before any event. Declares presence, subscription, scopes needed.
    fn manifest(&self) -> Manifest;
    fn init(&mut self, ctx: &Ctx) -> BoxFuture<'_, Result<(), ModuleError>>;
    fn handle<'a>(&'a mut self, ctx: &'a Ctx, d: Delivery) -> BoxFuture<'a, Result<(), ModuleError>>;
    /// Opaque serialized state for hot upgrade; `None` = nothing to keep.
    fn save_state(&self) -> Option<(u32 /*format version*/, Vec<u8>)> { None }
    fn restore_state(&mut self, _version: u32, _bytes: &[u8]) -> Result<(), ModuleError> { Ok(()) }
    /// HTTP routes, mounted under /api/<instance>/.
    fn routes(&self, _ctx: Ctx) -> Option<axum::Router> { None }
    /// Re-read the module's own config file (REHASH / API reload-config).
    fn reload_config(&mut self, _ctx: &Ctx, _raw: &toml::Table) -> Result<(), ModuleError> { Ok(()) }
}
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

pub struct Manifest {
    pub presence: Presence,
    pub subscription: Subscription,
    pub scopes: BTreeSet<Scope>,
}
pub enum Presence {
    Pseudo { nick: String, ident: String, host: String, realname: String, umodes: String, channels: Vec<String> },
    Stealth { names: Vec<String> },
    None,
}
/// Factory registry: kind name -> constructor taking the module's parsed config table.
pub type Factory = fn(&toml::Table) -> Result<Box<dyn Module>, ModuleError>;
```
`Scope` (`crates/core/src/scope.rs`) is an enum with `FromStr`/`Display` using **exactly ircu3's strings**
(`/Users/erik/Code/ircu3/crates/core/src/service.rs`): `pseudo`, `channel.mode`, `channel.opmode`,
`channel.clearmode`, `channel.kick`, `channel.topic`, `channel.register`, `account.set`, `user.mode`, `user.kill`,
`gline`, `jupe`, `broadcast`, `wallops`, `server.notice`, `query.answer`, `sasl.answer`. Local scope required per
`Action`. Where ircu3 needs a scope only in some cases (e.g. `channel.mode` only when the pseudo-user is not a channel
op), RustWorld requires only `pseudo` locally and leaves the finer check to ircu3:

| Action | Local scope |
|---|---|
| `Introduce`, `Quit`, `Join`, `Part` | `pseudo` |
| `Message` from `Source::Pseudo` to a user or channel | `pseudo` |
| `Message` from `Source::Server` to a user | `server.notice` |
| `Message` from `Source::Server` to `Broadcast` | `broadcast` |
| `Mode`/`Kick`/`Topic` from a pseudo-user | `pseudo` (ircu3 adds `channel.mode`/`channel.kick`/`channel.topic` when it isn't a channel op) |
| `Mode` from `Source::Server` | `channel.mode` |
| `OpMode` | `channel.opmode` |
| `ClearMode` | `channel.clearmode` |
| `Kill` | `user.kill` |
| `Gline` | `gline` |
| `Wallops` | `wallops` |
| `AccountSet` | `account.set` |
| `CheckReply` | `query.answer` |
| `DirectedReply` | none (core only; refused if submitted by a module) |

`Source::Server` is valid only for `Message`, `Mode`, `OpMode`, `ClearMode` and `Wallops`, matching what
`ircu3-service` supports (`send_as_server`, `server_act`). `Mode`/`OpMode` modes containing `+R`/`-R` also require
`channel.register`. A module may only use `Source::Pseudo(s)`, or a `session` actor field, where `s` is one of
**its own** pseudo-users. Grants come from the
module's `scopes` list in the core config, intersected with the manifest. An action outside the grant is refused
locally with `Outcome::Refused("scope: <scope> not granted to <instance>")`, and it is never submitted.

### `Ctx` (`crates/core/src/ctx.rs`)
`Ctx` is `Clone` and cheap (inner `Arc`). Methods:
- `instance() -> &str`.
- `snapshot() -> Arc<State>` (latest final).
- `member_name() -> &str`.
- `submit(action) -> Result<ActionId, ScopeError>`. The outcome arrives later as `NetEvent::ActionOutcome`.
- `submit_wait(action, timeout) -> Outcome` (awaits that outcome; default timeout 10 s).
- Convenience helpers that build the matching `Action::Message`:
  - `notice(source, target, text)`, `privmsg(source, target, text)`.
  - `reply(&InboundMessage, text)`. A stealth or secure message is answered with `Source::Server` and a NOTICE. A
    pseudo-addressed message is answered from that pseudo-user with a NOTICE.
- `my_pseudo() -> Option<SessionId>`.
- `db(name) -> Option<sqlx::PgPool>`.
- `listen(pool, channel)`.
- `log() -> &tracing::Span` (span `module` with field `instance`).
- `set_timer(after: Duration) -> u64`, `cancel_timer(id)`.
- `publish(topic, payload: Arc<dyn Any + Send + Sync>)` (broadcast as `NetEvent::Custom`).
- `call(instance, topic, payload) -> oneshot reply`. Inter-module request: the target receives `NetEvent::Custom` with a reply
  handle in the payload. Implement as `Custom` with payload `Arc<CallEnvelope>`.
- `logging() -> LogControl` (set a target level at runtime).
- `control() -> CoreControl`: module list and status, `shutdown(reason)`, and `rehash()`, which reloads the core config,
  logging config and every module's config file.

## Configuration (binding)

`rustworld.toml` (core):
```toml
[member]
name = "uworld.undernet.org"           # our member name in the signed network config
id = 900                                # our ServerId
cert = "/etc/rustworld/member.crt"
key = "/etc/rustworld/member.key"
network_config = "/etc/rustworld/network.toml"
allow_unreleased_rules = false          # must be true to run on rules v7 before it ships
backend = "ircu3"                       # "ircu3" | "fake" (fake = tests/dev only)

[logging]
default = "info"
[logging.targets]                       # target = level
"rustworld::mesh" = "info"
"module::debug" = "debug"
[[logging.sink]]
kind = "console"                        # console | file | irc
format = "text"                         # text | json
level = "info"
[[logging.sink]]
kind = "file"
path = "/var/log/rustworld/rustworld.log"
format = "json"
rotation = "daily"                      # daily | hourly | never
level = "debug"
[[logging.sink]]
kind = "irc"
channel = "#rw-log"
via = "debug"                           # module instance whose pseudo-user posts (must be presence=pseudo and on the channel)
level = "warn"
targets = ["rustworld", "module"]       # target prefixes forwarded
rate = { lines = 5, per_secs = 2, burst = 10 }

[database.cservice]
url = "postgres://rustworld@localhost/cservice"
max_connections = 8
min_connections = 1
connect_timeout_secs = 5

[api]
bind = "127.0.0.1:8095"
tls_cert = ""                           # empty = plain HTTP
tls_key = ""
[[api.token]]
name = "ops"
hash = "$argon2id$v=19$m=19456,t=2,p=1$..."   # argon2 PHC of the bearer token
modules = ["*"]                         # instance names or "*"; "core" for /api/core
access = "write"                        # read | write

[upgrade]
socket = "/run/rustworld/upgrade.sock"
max_freeze_ms = 500

[[module]]
instance = "debug"                      # unique instance name; API prefix /api/debug
kind = "debug"                          # factory name compiled into the binary
config = "modules/debug.toml"           # relative to rustworld.toml's directory
enabled = true
scopes = ["pseudo", "server.notice"]
inbox = 1024                            # bounded inbox capacity
databases = []                          # pools this instance may use
```
`modules/debug.toml`:
```toml
presence = "stealth"                    # stealth | pseudo
stealth_names = ["debug"]
# when presence = "pseudo":
nick = "debug"
ident = "debug"
host = "uworld.undernet.org"
realname = "RustWorld debug"
umodes = "+ik"
channels = []                           # e.g. ["#rw-log"]
permit_user = ["mriron", "admin2"]      # accounts allowed, compared case-insensitively
```
Validation: instance names match `^[a-z][a-z0-9_-]{0,31}$`. A stealth name must be owned by exactly one instance. A
module's `databases` entries must exist in `[database.*]`. Unknown keys are an error (`#[serde(deny_unknown_fields)]`).
Errors name the file and key.

## Step by Step Tasks

### 1. Scaffold workspace
- **Task ID**: scaffold
- **Depends On**: none
- **Description**:
  - Create the workspace `Cargo.toml` with members `crates/*`, `crates/mesh-ircu3` **excluded** (it is added by task
    `mesh-ircu3-adapter`), `[workspace.package]`, `[workspace.dependencies]` and `[workspace.lints]` exactly as in
    Global Conventions.
  - Create `rust-toolchain.toml`, `clippy.toml` (copy `/Users/erik/Code/ircu3/clippy.toml`), and `.gitignore` (`/target`,
    `*.log`).
  - Create the `justfile` with recipes:
    - `test` = `cargo nextest run --workspace`;
    - `lint` = `cargo clippy --workspace --all-targets -- -D warnings`;
    - `fmt` = `cargo fmt --all -- --check`;
    - `ci` = `just fmt lint test`;
    - `db-up` = `docker run -d --rm --name rustworld-pg -e POSTGRES_PASSWORD=rw -e POSTGRES_USER=rw -e POSTGRES_DB=rw -p 55432:5432 postgres:17`;
    - `db-down` = `docker stop rustworld-pg`.
  - Create every crate listed in New Files (except `mesh-ircu3`) with its `Cargo.toml` (dependencies declared as needed
    by the Key Interfaces) and **stub source files**. Each stub is one comment line `//! <purpose>`. `lib.rs` declares
    all of the crate's modules (`pub mod types; pub mod fake; ...`), so later parallel tasks only edit their own files.
  - `crates/rustworld/src/main.rs` is a stub `fn main() {}`.
  - Must build: `cargo build --workspace`.
  - Commit `chore: scaffold rustworld workspace`.
- **Files**:
  - creates: Cargo.toml
  - creates: rust-toolchain.toml
  - creates: clippy.toml
  - creates: justfile
  - creates: .gitignore
  - creates: crates/*/Cargo.toml and stub crates/*/src/*.rs for mesh, log, core, db, api, mod-debug, mod-s3test, rustworld
- **Tests**: N/A (config/scaffold only). `cargo build --workspace` and `just lint` must pass.
- **Assigned To**: Builder Foundation
- **Agent Type**: builder
- **Background**: false

### 2. Review scaffold
- **Task ID**: review-scaffold
- **Depends On**: scaffold
- **Description**: Check the lints, dependency pins, crate names, the exclusion of `mesh-ircu3`, that the stubs
  declare every module in New Files, and that no files under ../ircu3 were changed.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 3. Mesh interface types
- **Task ID**: mesh-types
- **Depends On**: review-scaffold
- **Description**: Implement `crates/mesh/src/types.rs` exactly as in Key Interfaces, re-exported from `lib.rs`. Add
  `Action::required_scope_name(&self) -> Option<&'static str>`, returning the scope string from the table, so the
  core and the fake share one mapping.
- **Files**:
  - modifies: crates/mesh/src/types.rs
  - modifies: crates/mesh/src/lib.rs
- **Tests**: `crates/mesh/src/types.rs` `#[cfg(test)]`: `required_scope_name` for every `Action` variant matches the
  table, with `Message` checked for both sources; serde round-trip (JSON) of `Action` and `InboundMessage`.
- **Assigned To**: Builder Foundation
- **Agent Type**: builder
- **Background**: true

### 4. Review mesh-types
- **Task ID**: review-mesh-types
- **Depends On**: mesh-types
- **Description**: Review against Key Interfaces and the scope table.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: true

### 5. Logger core
- **Task ID**: log-core
- **Depends On**: review-scaffold
- **Description**:
  - `crates/log/src/config.rs`: `LogConfig` mirroring `[logging]` (default level, targets map, sinks list with the
    `kind` enum `console|file|irc`, `format` `text|json`, `rotation`, per-sink `level`, and for irc `channel`, `via`,
    `targets`, `rate`). Use `deny_unknown_fields`.
  - `crates/log/src/lib.rs`:
    - `pub fn init(cfg: &LogConfig) -> Result<LogHandle, LogError>`. It builds a `tracing_subscriber::registry()` with
      one layer per sink. Each layer is wrapped in `tracing_subscriber::reload::Layer` and filtered by its own
      `EnvFilter`, built as `default` + `targets` + the sink `level` as a cap. File sinks use
      `tracing_appender::rolling` and `non_blocking`, and the guards are kept in `LogHandle`.
    - `LogHandle::reload(&LogConfig)`: swaps the filters. Changing the set of sinks also requires a restart, which is
      logged at WARN "sink set changed; restart to apply".
    - `LogHandle::set_level(target, level)`: runtime override, not persisted, kept until the next reload.
    - `LogHandle::levels() -> BTreeMap<String,String>`.
    - A public `pub trait Sink` stub with `fn name(&self) -> &str`, documented as the extension point for
      Prometheus, Pushover and OTel. Not implemented further.
  - IRC sink records are produced in task `irc-sink`. Here, add only a `LogHandle::irc_lines() -> Option<mpsc::Receiver<IrcLogLine>>`
    placeholder returning `None`.
- **Files**:
  - modifies: crates/log/src/lib.rs
  - modifies: crates/log/src/config.rs
- **Tests**: `crates/log/tests/log.rs`:
  - parsing the example `[logging]` section;
  - unknown key rejected;
  - a file sink writes JSON lines with fields `level`, `target`, `fields.message`, using a tempdir;
  - `set_level("module::debug","trace")` makes a trace record pass;
  - `reload` with a stricter level drops debug records.
- **Assigned To**: Builder Foundation
- **Agent Type**: builder
- **Background**: true

### 6. Review log-core
- **Task ID**: review-log-core
- **Depends On**: log-core
- **Description**: Review against Solution Approach item 6 and this task. Check that the non-blocking writer guards are
  kept alive.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: true

### 7. Config schema
- **Task ID**: config
- **Depends On**: review-scaffold
- **Description**:
  - `crates/core/src/config.rs`: `CoreConfig` mirroring `rustworld.toml` exactly as in Configuration (reuse
    `rustworld_log::config::LogConfig` for `[logging]`).
  - `pub fn load(path) -> Result<LoadedConfig, ConfigError>`. It reads the core file, then each enabled module's config
    file as a raw `toml::Table`, resolved relative to the core file's directory. It validates every rule listed under
    Configuration, and errors carry the file path and the key path.
  - `LoadedConfig { core: CoreConfig, modules: Vec<(ModuleEntry, toml::Table)> }`.
  - Also create `examples/rustworld.toml` and `examples/modules/debug.toml`, identical to the spec's Configuration
    section, with `backend = "fake"` in the example.
- **Files**:
  - modifies: crates/core/src/config.rs
  - creates: examples/rustworld.toml
  - creates: examples/modules/debug.toml
- **Tests**: `crates/core/tests/config.rs`:
  - the examples load;
  - a duplicate instance is rejected;
  - a duplicate stealth name across two module files is rejected, with message `stealth name "debug" claimed by both "debug" and "debug2"`;
  - an unknown database in `databases` is rejected;
  - a bad instance name is rejected;
  - a missing module file errors with its path;
  - an unknown key errors with file and key.
- **Assigned To**: Builder Foundation
- **Agent Type**: builder
- **Background**: true

### 8. Review config
- **Task ID**: review-config
- **Depends On**: config
- **Description**: Review validation completeness and the error messages.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: true

### 9. ircu3 interface contract document
- **Task ID**: contract-doc
- **Depends On**: review-mesh-types
- **Description**: Write `docs/ircu3-interface-contract.md`: how RustWorld's mesh interface maps onto the **merged**
  `ircu3-service` API (read `/Users/erik/Code/ircu3/crates/service/README.md`, `src/core.rs`, `examples/echo.rs` and
  `docs/design/service-members.md` first), and what RustWorld still needs from ircu3. Every row of the mapping must
  name the `ServiceCore` call or `Event` variant. Sections:
  1. Embedding: start a service member from config (cert, key, network config, name, id), tokio runner.
  2. S4 finality: `final_state()` folded to W with its `Stamp` frontier, `Event::Final{events, frontier}`,
     `Event::FinalReset{frontier}`. A `Stamp` frontier is sufficient for RustWorld (no `OrderKey` needed). Live
     events stay off (`set_live_events(false)`).
  3. Messages: S1 (`name@member` delivered whether or not the user exists; 401 on "no such name", 402 if
     unreachable), messages to pseudo-users, channel messages seen by pseudo-users.
  4. Actions: every `Action` variant mapped to the ircu3 operation it needs, with S2 (`server.notice`) and S3 (server-sourced
     MODE, OPMODE, CLEARMODE and WALLOPS with no pseudo-user).
  5. Scopes: RustWorld's scope strings (Key Interfaces) and their expected ircu3 names. ircu3's names are authoritative;
     the adapter maps them.
  6. Registration checks as `InboundQuery`/`CheckReply` (`reply_check`). SASL is not answered by RustWorld v1.
  7. Hot upgrade: `freeze()`/`Frozen::to_bytes`/`restore` as built (incarnation kept, pseudo-users stay). Link fd and
     kTLS passing is not built yet: the restored process redials and must relink within the reachability timeout
     (2 s default). Request: the shared SCM_RIGHTS/kTLS handover crate, when ircu3 builds it.
  8. Responsiveness: RustWorld counts in every member's W. RustWorld guarantees its mesh task never waits on modules;
     ircu3 should exclude an unresponsive service quickly and must never let it block rules activation or split
     progress.
  9. Latency follow-ups: the beacon interval and reactive beacons (for information).
  Cite the ircu3 files named in Relevant Files. The orchestrator sends this document's path to the "Ircu2 Docker mesh
  test harness" session when this task completes.
- **Files**:
  - creates: docs/ircu3-interface-contract.md
- **Tests**: N/A (documentation).
- **Assigned To**: Builder Foundation
- **Agent Type**: builder
- **Background**: true

### 10. Review contract-doc
- **Task ID**: review-contract-doc
- **Depends On**: contract-doc
- **Description**: Check that every `Action` variant and every S1-S4 point is covered and consistent with Key Interfaces.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: true

### 11. Fake mesh and test kit
- **Task ID**: fake-mesh
- **Depends On**: review-mesh-types
- **Description**:
  - `crates/mesh/src/testkit.rs`: a `StateBuilder` that builds `ircu3_core::state::State` by direct field edits.
    Methods: `user(session_u128, nick, ident, host, ip)`, `account(session, name, id, flags)`, `umodes(session, &str)`,
    `oper(session, class)`, `hydra(session, primary: AttachId, standbys: &[(AttachId, bool /*acked*/)])`,
    `channel(name)`, `member(channel, session, op, voice)`, `topic(channel, text, by)`, `ban(channel, mask, by)`,
    `gline(mask, reason)`, `netconfig(NetConfig)`, `build() -> State`.
    - It keeps `nicks` and each user's `channels` consistent.
    - Sessions are `SessionId` built from a u128.
    - Behind feature `testkit`, which is enabled in dev-dependencies of other crates.
  - `crates/mesh/src/fake.rs`: `FakeMesh::new(member_name, member_id) -> (MeshHandle, FakeControl)`. The fake runs on a
    tokio task. `FakeControl` methods:
    - `link()`, `lose(reason)`;
    - `push_live(state)`: a live change that must **never** produce any update;
    - `push_final(state, hints)`;
    - `snapshot(state)`;
    - `deliver(InboundMessage)`, `query(InboundQuery)`;
    - `set_policy(OutcomePolicy)`, with policies: confirm all (default), refuse by scope name with a reason,
      time out by `ActionId`;
    - `submitted() -> Vec<(ActionId, Action)>` (all received commands, in order);
    - `pseudo_users() -> Vec<SessionId>`, the currently introduced ones. `lose` clears them.
  - The fake implements the coalescing rule from Key Interfaces when `updates` is full.
- **Files**:
  - modifies: crates/mesh/src/fake.rs
  - modifies: crates/mesh/src/testkit.rs
- **Tests**: `crates/mesh/tests/fake.rs`:
  - `push_live` produces nothing;
  - `push_final` produces `Final` with the same position order;
  - an outcome policy that refuses `gline` returns `Refused`;
  - `lose` clears the pseudo-users;
  - with the core reader not draining, 10,000 `push_final` calls never block the control (completes within 1 s), and
    the reader then sees the latest state with the concatenated hints.
- **Assigned To**: Builder Foundation
- **Agent Type**: builder
- **Background**: false

### 12. Review fake-mesh
- **Task ID**: review-fake-mesh
- **Depends On**: fake-mesh
- **Description**: Review the coalescing rule, that the backend never awaits the core, and StateBuilder consistency.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 13. Event model and service view
- **Task ID**: event-view
- **Depends On**: review-fake-mesh, review-config
- **Description**:
  - `crates/core/src/event.rs`: `NetEvent`, `EventKind`, `Delivery` and `Subscription` exactly as in Key Interfaces,
    plus `Subscription::matches(&NetEvent) -> bool`. The channel filter applies to channel-scoped events (Join, Part,
    Kick, MemberStatus, ChannelModeChange, Ban*, Topic, ChannelCreated and ChannelDestroyed). The always-delivered
    events bypass the filter.
  - `crates/core/src/view.rs`: `ServiceView`, the projection of `State` that modules observe:
    - users: session → (nick, account, umodes as a sorted mode string, oper bool, hydra present bool, channels);
    - channels (casefolded) → (members session → (op, voice), mode string with args, bans set, topic);
    - glines set, jupes set, netconfig version.
    - `ServiceView::from_state(&State)`.
    - `ServiceView::apply(&mut self, &NetEvent)` for every state-changing NetEvent, to be used by the property test.
  - Pure; no I/O.
- **Files**:
  - modifies: crates/core/src/event.rs
  - modifies: crates/core/src/view.rs
- **Tests**: `#[cfg(test)]` in both files:
  - `matches()` honours kinds and the channel filter, and the always-delivered events pass an empty filter;
  - `from_state` on a StateBuilder state gives the expected projection;
  - `apply` of each variant changes exactly the expected field.
- **Assigned To**: Builder Core
- **Agent Type**: builder
- **Background**: false

### 14. Review event-view
- **Task ID**: review-event-view
- **Depends On**: event-view
- **Description**: Review against Key Interfaces and check purity.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 15. Final-event derivation
- **Task ID**: derive
- **Depends On**: review-event-view
- **Description**:
  - `crates/core/src/derive.rs`: `pub fn derive(old: &State, new: &State, hints: &[Event]) -> Vec<NetEvent>`. Pure and
    deterministic.
  - Output order:
    1. `NetConfigChanged`;
    2. `UserQuit`/`UserKilled` for sessions gone, in SessionId order. A kill is recognised from a hint whose payload is
       a kill of that session; the reason comes from a hint, else `"Quit"`;
    3. `NickChange`;
    4. `UserConnected` for new sessions;
    5. `AccountChange`, `UserModeChange`, `OperChange` and `HydraChange` per session;
    6. per channel, in casefolded order: `ChannelCreated`; `Part`/`Kick` (Kick if a hint kicked that session, else
       Part with reason from the hint, else `""`); `Join`; `MemberStatus`; `ChannelModeChange`; `BanRemoved` then
       `BanAdded`; `TopicChange`; `ChannelDestroyed`;
    7. `GlineRemoved`, `GlineAdded`, `JupeRemoved`, `JupeAdded`.
  - Members of a removed user's channels produce no Part: the quit implies it, as in IRC.
  - Hints only decorate (reason, actor). The **state comparison alone decides which events exist**, so a hint for an
    event not reflected in the state diff produces nothing.
  - Follow the ordering precedent in `/Users/erik/Code/ircu3/crates/irc/src/diff.rs` where it applies.
- **Files**:
  - modifies: crates/core/src/derive.rs
- **Tests**: `crates/core/tests/derive.rs`:
  - **property test** (proptest, 512 cases): random old and new states from a StateBuilder strategy (≤ 8 users, ≤ 4
    channels, random memberships, modes, bans, accounts, glines), with
    `ServiceView::from_state(old).apply_all(derive(old,new,&[])) == ServiceView::from_state(new)`;
  - determinism: same input, byte-identical Debug output;
  - an empty diff gives an empty vec;
  - a kill hint gives `UserKilled` with the reason;
  - a hint with no matching state change gives nothing;
  - ordering: a quit comes before connects, and a part comes before a join in the same channel.
- **Assigned To**: Builder Core
- **Agent Type**: builder
- **Background**: false

### 16. Review derive
- **Task ID**: review-derive
- **Depends On**: derive
- **Description**: Correctness-critical. Check that the state comparison alone decides which events exist, the ordering,
  property test coverage, and that no live or rewind path exists.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 17. Module trait, context and scopes
- **Task ID**: module-ctx
- **Depends On**: review-derive
- **Description**:
  - `crates/core/src/module.rs`: `Module`, `Manifest`, `Presence`, `Factory`, `ModuleError` and `BoxFuture` exactly as
    in Key Interfaces. A `Registry`: `BTreeMap<&'static str, Factory>` with `register(kind, factory)`.
  - `crates/core/src/scope.rs`: the `Scope` enum and its strings, `required(&Action) -> Option<Scope>` delegating to
    `Action::required_scope_name`, and `check(instance, granted: &BTreeSet<Scope>, own_pseudo: Option<SessionId>, &Action) -> Result<(), ScopeError>`,
    which enforces the scope table and the own-pseudo rule for `Source::Pseudo`, `Quit`, `Join`, `Part`, and Message
    from Pseudo. The error Display is exactly `scope: <scope> not granted to <instance>` or
    `source: session <hex> is not owned by <instance>`.
  - `crates/core/src/ctx.rs`: `Ctx` with every method in Key Interfaces.
    - `Ctx` holds an `mpsc::Sender<HostRequest>` to the host, an `ArcSwap`-like `Arc<RwLock<Arc<State>>>` for the
      snapshot (use `std::sync::RwLock`, held only to clone the Arc), and its instance info.
    - `submit` runs `scope::check` before sending. `ActionId`s are allocated by an `AtomicU64` shared through the host.
- **Files**:
  - modifies: crates/core/src/module.rs
  - modifies: crates/core/src/scope.rs
  - modifies: crates/core/src/ctx.rs
- **Tests**: `#[cfg(test)]` in scope.rs:
  - every row of the scope table, allowed and refused;
  - a Pseudo source not owned by the module is refused;
  - Server source with `server.notice` granted is allowed;
  - `DirectedReply` from a module is refused (core-only);
  - `Source::Server` on `Kill`, `Gline`, `Kick`, `Topic`, `Join` or a Pseudo-only action is refused;
  - `Mode` from Server with `+R` and no `channel.register` is refused.
  - ctx.rs: `reply()` to a stealth message builds `Message{source: Server, kind: Notice, target: User(from)}`, and to a
    pseudo message builds `Message{source: Pseudo(own), kind: Notice}`.
- **Assigned To**: Builder Core
- **Agent Type**: builder
- **Background**: false

### 18. Review module-ctx
- **Task ID**: review-module-ctx
- **Depends On**: module-ctx
- **Description**: Review scope enforcement completeness (security-sensitive) and the API ergonomics.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 19. Module host
- **Task ID**: host
- **Depends On**: review-module-ctx
- **Description**: `crates/core/src/host.rs`, the `ModuleHost` that runs instances.
  - **Load.** Build the module via the factory, intersect the granted scopes with the manifest, create a bounded
    `mpsc` inbox with the configured capacity, `init`, and spawn the task. The task loops on the inbox and calls
    `handle`. `ModuleError` is logged at ERROR and the loop continues.
  - **Panics.** A panic is caught by `tokio::spawn` JoinError. The host logs ERROR
    `module <instance> panicked: <msg>`, marks the module `Failed`, quits its pseudo-user, and does not restart it
    automatically.
  - **Delivery.** `deliver(Delivery)` uses `try_send`. If an inbox is full, the host counts drops. If an inbox stays
    full for 5 consecutive seconds (measured on the host's clock), the module is unloaded with reason
    `"inbox overflow"` and an ERROR is logged. The core must never await a module inbox.
  - **Unload.** Send `Shutdown`, wait up to 2 s for the task, then abort it. Remove its routes, timers, LISTEN
    channels, stealth names and pseudo-user.
  - **Reload.** Unload, re-read the module's config file, then load. **Reload-config** calls `reload_config` in place.
  - **Status.** `status() -> Vec<ModuleStatus { instance, kind, state: Running|Failed|Unloaded, inbox_len, inbox_cap, dropped, pseudo: Option<SessionId> }>`.
  - **Timers.** `set_timer` uses `tokio::time::sleep_until` tasks that deliver `NetEvent::Timer`. Timers are
    cancelled on unload.
  - **Custom events.** Delivered to modules whose subscription includes `EventKind::Custom`.
- **Files**:
  - modifies: crates/core/src/host.rs
- **Tests**: `crates/core/tests/host.rs` with test modules defined in the test file:
  - load, deliver and handle;
  - the subscription filter is respected;
  - a panicking module is marked Failed and the others keep receiving;
  - a module that sleeps forever is unloaded after 5 s of full inbox (with `tokio::time::pause`);
  - reload re-reads config;
  - unload cancels timers;
  - publish/subscribe Custom between two modules;
  - `call` request/reply between two modules.
- **Assigned To**: Builder Core
- **Agent Type**: builder
- **Background**: false

### 20. Review host
- **Task ID**: review-host
- **Depends On**: host
- **Description**: Check that the core never awaits module inboxes, unload completeness, and panic isolation.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 21. Presence routing
- **Task ID**: presence
- **Depends On**: review-host
- **Description**: `crates/core/src/presence.rs`.
  - **Stealth table.** Casefolded name → instance.
  - **Pseudo table.** SessionId → instance. SessionIds are assigned by ircu3 (`ServiceCore::introduce` returns
    it). Over the mesh interface, `Action::Introduce(PseudoSpec)` carries a `session` the core obtains beforehand
    from the backend: add `MeshCommand::NewSession { reply: oneshot::Sender<SessionId> }` to `rustworld-mesh`
    (adapter: `ServiceCore::new_session`; FakeMesh: a counter). The table is kept in the handover blob, so pseudo
    sessions survive a hot upgrade (ircu3 keeps the incarnation and the pseudo-users).
  - **Routing `InboundMessage`.**
    - `Pseudo(s)` goes to the owner instance.
    - `Stealth(name)`: the core **at once** submits `Action::DirectedReply{message, known}` (core-internal, no scope
      check): `known=true` and route to the owner when a module owns the name, else `known=false` (the sender gets 401).
    - `Channel(c)` goes to every pseudo module on that channel whose subscription includes `EventKind::Message`.
  - **Introduce on Ready.** On `Ready` (first final after link, or after `Resync`), for each pseudo module whose
    recorded pseudo SessionId is not a user in the final state: get a new session, submit `Introduce`, then `Join`
    for its configured channels. This runs **before** the
    module receives `Ready`.
  - **Collision.** If `Introduce` is refused with a nick collision, retry once with nick `<nick>_`, then mark the
    module Failed.
- **Files**:
  - modifies: crates/core/src/presence.rs
- **Tests**: `#[cfg(test)]`:
  - stealth routing is case-insensitive;
  - an unknown stealth name yields `DirectedReply{known:false}` and a known one `DirectedReply{known:true}` before delivery;
  - pseudo routing works;
  - a channel message fans out only to modules on that channel;
  - the pseudo table records the session returned by `NewSession` and survives a save/restore round trip;
  - introduce actions are generated only for missing pseudos.
- **Assigned To**: Builder Core
- **Agent Type**: builder
- **Background**: false

### 22. Review presence
- **Task ID**: review-presence
- **Depends On**: presence
- **Description**: Review routing correctness and the stealth access path.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 23. Core actor
- **Task ID**: actor
- **Depends On**: review-presence
- **Description**: `crates/core/src/actor.rs`, `Core::start(LoadedConfig, MeshHandle, Registry, Services) -> CoreHandle`.
  - **One task owns** the current final `Arc<State>`, the last position, the `ModuleHost` and the presence tables.
    `Services` holds the DB registry, the log handle and the API registrar.
  - **Loop.** `select!` over: mesh updates, host requests (from Ctx), control requests (from API/ctl), and the
    shutdown signal.
    - `Final`: `derive(old,new,hints)`, store `new`, deliver each event wrapped in `Delivery{snapshot:new, position}`.
    - `Snapshot`: store, deliver `Resync` to all, then `Ready` (after presence introduce).
    - `Linked`: nothing yet; `Ready` comes with the first `Final` or `Snapshot`.
    - `Lost`: deliver `LinkLost`.
    - `Message` / `Query`: route via presence. Queries go to modules holding `query.answer`, in load order, first
      claimant only.
    - `Outcome`: route to the module that submitted that ActionId.
  - **Submissions** go to `MeshHandle.commands` with `try_send`. On full, wait up to 1 s with `tokio::time::timeout`,
    otherwise the result is `Outcome::Refused("mesh command queue full")`. The mesh task itself never waits on the core.
  - **CoreHandle API** (used by the API and binary): `modules()`, `load(instance)`, `unload(instance)`,
    `reload(instance)`, `reload_config(instance)`, `rehash()`, `status() -> CoreStatus { member, linked, ready, position, uptime_secs, modules }`,
    `shutdown(reason)`.
- **Files**:
  - modifies: crates/core/src/actor.rs
  - modifies: crates/core/src/lib.rs
- **Tests**: `crates/core/tests/actor.rs` using FakeMesh:
  - final, then events reach the subscribed module with matching snapshots;
  - `push_live` reaches no module, ever;
  - a snapshot gives Resync then Ready;
  - a stealth message reaches mod X and its reply is submitted as Server notice;
  - a refused action yields ActionOutcome Refused at the submitting module only;
  - status reports position and modules.
- **Assigned To**: Builder Core
- **Agent Type**: builder
- **Background**: false

### 24. Review actor
- **Task ID**: review-actor
- **Depends On**: actor
- **Description**: Review the final-only guarantee end to end, the non-blocking rules, and outcome routing.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 25. Database engine
- **Task ID**: db
- **Depends On**: review-config
- **Description**:
  - `crates/db/src/pool.rs`: `DbRegistry::connect(&BTreeMap<String, DatabaseConfig>) -> DbRegistry`.
    - Pools are created **lazily and non-fatally**: `PgPoolOptions::new().max_connections(..).min_connections(..).acquire_timeout(connect_timeout).connect_lazy(url)`.
    - A failing database is logged at ERROR `rustworld::db` and retried by the pool. The process never exits because
      of a database.
    - `get(name) -> Option<PgPool>`.
    - `status() -> Vec<DbStatus { name, size, idle, healthy, last_error: Option<String>, latency_ms: Option<u64> }>`.
      Health is checked by a `SELECT 1` every 30 s per pool on a background task.
  - `crates/db/src/notify.rs`: `NotifyHub`.
    - `listen(pool_name, channel, subscriber: mpsc::Sender<(String,String,String)>)` uses one `PgListener` per pool
      on its own task, and reconnects with exponential backoff (1 s doubling to 60 s max).
    - After a reconnect it re-LISTENs every channel and emits a synthetic notification with payload `"__reconnected__"`
      to each subscriber of that pool, so modules can refresh.
    - `unlisten_all(subscriber_id)`.
  - `crates/db/src/migrate.rs`: `run(pool, dir: &Path)` uses `sqlx::migrate::Migrator::new(dir)`, then `.run(pool)`.
    It is invoked by the host on load only when a module's config has `migrations = "<dir>"`.
- **Files**:
  - modifies: crates/db/src/pool.rs
  - modifies: crates/db/src/notify.rs
  - modifies: crates/db/src/migrate.rs
- **Tests**: `crates/db/tests/db.rs`. These require `RUSTWORLD_TEST_PG=postgres://rw:rw@127.0.0.1:55432/rw` (start with
  `just db-up`); every test is skipped with a printed notice when the variable is unset.
  - lazy connect to a bad URL doesn't panic and status shows unhealthy;
  - LISTEN/NOTIFY delivers the payload;
  - after `pg_terminate_backend` of the listener connection, `__reconnected__` arrives and later notifies are delivered;
  - migrations run once (idempotent).
- **Assigned To**: Builder Services
- **Agent Type**: builder
- **Background**: true

### 26. Review db
- **Task ID**: review-db
- **Depends On**: db
- **Description**: Check there is no blocking and no process exit, the reconnect logic, and that query text is never
  logged above DEBUG.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: true

### 27. API engine
- **Task ID**: api
- **Depends On**: review-config
- **Description**:
  - `crates/api/src/auth.rs`:
    - Bearer token check against the `[[api.token]]` argon2 hashes, using `argon2::PasswordVerifier`.
    - Cache successful verifications for 60 s in a map keyed by blake3(token).
    - Authorize by instance (`"*"` matches every module but **not** `core` unless listed) and access:
      GET/HEAD is read; everything else is write.
    - 401 body `{"error":"unauthorized"}`, 403 body `{"error":"forbidden"}`.
  - `crates/api/src/router.rs`: `ApiServer`.
    - Holds an `Arc<RwLock<BTreeMap<String, axum::Router>>>` of module routers.
    - A fallback handler dispatches `/api/<instance>/*rest` to the module's router (via `tower::ServiceExt::oneshot`),
      so routes can be added and removed live. An unknown instance gives 404 `{"error":"no such module"}`.
    - `mount(instance, Router)`, `unmount(instance)`.
    - Serves on `[api].bind`. TLS is optional via `tls_cert`/`tls_key` (`axum-server` with rustls, or a
      tokio-rustls acceptor; choose `axum-server = { version = "0.7", features = ["tls-rustls"] }`).
  - `crates/api/src/core_routes.rs`, depending on a `CoreApi` trait (implemented by `CoreHandle` in the binary, which
    keeps `rustworld-api` independent of `rustworld-core`):
    - `GET /healthz`: always 200 `ok`.
    - `GET /readyz`: 200 when linked and ready, else 503.
    - `GET /api/core/status` and `GET /api/core/modules`.
    - `POST /api/core/modules/{instance}/load|unload|reload|reload-config`.
    - `POST /api/core/rehash`.
    - `GET /api/core/log/levels`, `PUT /api/core/log/levels/{target}` with body `{"level":"debug"}`.
    - `POST /api/core/upgrade` returns 501 `{"error":"upgrade not available"}` until task `handover-process`.
    - `POST /api/core/shutdown` with body `{"reason":"..."}`.
    - All JSON.
- **Files**:
  - modifies: crates/api/src/auth.rs
  - modifies: crates/api/src/router.rs
  - modifies: crates/api/src/core_routes.rs
- **Tests**: `crates/api/tests/api.rs`, in-process via `oneshot`:
  - no token gives 401;
  - a wrong token gives 401;
  - a read token on POST gives 403;
  - a `"*"` token on `/api/core` gives 403;
  - mount, request, unmount, then 404;
  - healthz works without a token;
  - readyz is 503 then 200 (with a fake `CoreApi`);
  - a log level PUT calls through.
- **Assigned To**: Builder Services
- **Agent Type**: builder
- **Background**: true

### 28. Review api
- **Task ID**: review-api
- **Depends On**: api
- **Description**: Security-sensitive: check auth on every route except healthz/readyz, constant-time behaviour via
  argon2, and live mount/unmount.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: true

### 29. IRC log sink
- **Task ID**: irc-sink
- **Depends On**: review-log-core
- **Description**: `crates/log/src/irc_sink.rs`.
  - A `tracing_subscriber::Layer` that formats records matching the irc sink's target prefixes and level as
    `[<LEVEL>] <target>: <message> <k=v ...>`, truncated to 400 bytes with `…`.
  - Records are pushed into a bounded `mpsc` (capacity 256) with `try_send`. On overflow it counts drops.
  - A token-bucket limiter (`rate.lines` per `rate.per_secs`, `burst`) applies on the consumer side via
    `IrcSinkPump::next_line().await`.
  - Every 60 s with drops > 0, it emits one line `[WARN] rustworld::log: <n> log lines dropped`.
  - Replace the `irc_lines()` placeholder so it returns the receiver once.
  - Records whose target starts with `rustworld::log` are excluded from the IRC sink, so it never logs about itself.
  - Wiring to a module's pseudo-user is done in task `binary`: lines are submitted as
    `Message{source: Pseudo(via), target: Channel(channel), kind: Privmsg}`.
- **Files**:
  - modifies: crates/log/src/irc_sink.rs
  - modifies: crates/log/src/lib.rs
- **Tests**: `crates/log/tests/irc_sink.rs`:
  - format and truncation;
  - level and target filtering;
  - the limiter allows `burst`, then `lines/per_secs` (tokio paused time);
  - overflow increments drops and produces the dropped-lines line;
  - self-target records are excluded.
- **Assigned To**: Builder Services
- **Agent Type**: builder
- **Background**: true

### 30. Review irc-sink
- **Task ID**: review-irc-sink
- **Depends On**: irc-sink
- **Description**: Check there is no feedback loop, the rate limit, and that the logging path never blocks.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: true

### 31. Module state handover (in-process part)
- **Task ID**: handover-state
- **Depends On**: review-actor
- **Description**: `crates/core/src/handover.rs`.
  - `CoreHandoverBlob { format: u32 = 1, member: String, position: Option<FinalPosition>, modules: Vec<ModuleBlob { instance, kind, version: u32, bytes: Vec<u8> }>, timers: Vec<(instance, id, due_unix_ms)>, action_seq: u64 }`,
    encoded with rmp-serde named fields.
  - `CoreHandle::freeze() -> CoreHandoverBlob`: stops the delivery loop and collects `save_state` from every module.
  - `Core::start_restored(…, blob)`:
    - calls `restore_state` before `init`;
    - a module whose `restore_state` errors starts fresh, with WARN `module <instance> state not restored: <err>`;
    - an unknown instance in the blob is ignored with WARN;
    - the presence tables (pseudo SessionId per instance) are part of the blob and restored unchanged.
  - Pure in-process; process and fd transfer is task `handover-process`.
- **Files**:
  - modifies: crates/core/src/handover.rs
  - modifies: crates/core/src/actor.rs
- **Tests**: `crates/core/tests/handover.rs`:
  - a counter module saves its state, is frozen and restored, and the counter continues;
  - a version mismatch starts the module fresh with a WARN;
  - timers are re-armed with the remaining delay;
  - ActionIds keep increasing after restore.
- **Assigned To**: Builder Core
- **Agent Type**: builder
- **Background**: false

### 32. Review handover-state
- **Task ID**: review-handover-state
- **Depends On**: handover-state
- **Description**: Review the blob versioning and failure tolerance.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 33. Binary and rustworld ctl
- **Task ID**: binary
- **Depends On**: review-handover-state, review-db, review-api, review-irc-sink
- **Description**:
  - `crates/rustworld/src/main.rs`: clap with subcommands:
    - `run --config <path>`;
    - `ctl [--url http://127.0.0.1:8095] [--token-env RUSTWORLD_TOKEN] <cmd>`;
    - `hash-token` (reads a token from stdin and prints its argon2 PHC);
    - `check-config --config <path>`.
  - `crates/rustworld/src/run.rs`:
    - load config, `rustworld_log::init`;
    - build the `Registry`, registering `debug` and `s3test`;
    - start the mesh backend by `backend`. `fake` uses FakeMesh, and only with `RUSTWORLD_ALLOW_FAKE=1` set; otherwise
      it errors `backend "fake" requires RUSTWORLD_ALLOW_FAKE=1`. `ircu3` errors `backend "ircu3" not built yet`
      until task `mesh-ircu3-adapter`;
    - start the DB registry, the API server and the core;
    - wire the IRC sink pump into `Ctx` submissions of the `via` instance;
    - implement `CoreApi` for `CoreHandle`.
    - Signals: SIGHUP means `rehash` (core config, logging reload, module configs); SIGTERM/SIGINT mean
      `shutdown("Terminated")`, quitting pseudo-users with that reason, then exit 0.
  - `crates/rustworld/src/ctl.rs`: commands map to API calls and print JSON pretty or a table:
    - `status`, `modules`, `load <i>`, `unload <i>`, `reload <i>`, `reload-config <i>`, `rehash`;
    - `log levels`, `log set <target> <level>`;
    - `upgrade`, `shutdown [reason]`.
    - Exit code 0 on 2xx, 1 otherwise, with the API error printed.
- **Files**:
  - modifies: crates/rustworld/src/main.rs
  - modifies: crates/rustworld/src/run.rs
  - modifies: crates/rustworld/src/ctl.rs
- **Tests**: `crates/rustworld/tests/cli.rs`:
  - `check-config` on the examples exits 0;
  - a broken config exits 1 with the key named;
  - `hash-token` output verifies with argon2;
  - `run` with the fake backend and `RUSTWORLD_ALLOW_FAKE=1` on a random port, then `ctl status` returns JSON with
    `"member":"uworld.undernet.org"`, then `ctl shutdown` exits the process 0 within 3 s.
- **Assigned To**: Builder Services
- **Agent Type**: builder
- **Background**: false

### 34. Review binary
- **Task ID**: review-binary
- **Depends On**: binary
- **Description**: Review signal handling, the fake-backend guard, and that `exit` happens only in main.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 35. mod.debug skeleton, access and dispatch
- **Task ID**: debug-skeleton
- **Depends On**: review-actor
- **Description**: `crates/mod-debug/src/lib.rs` and `commands.rs`.
  - The `Debug` module and its factory `debug`.
  - The config parse of `modules/debug.toml` (Configuration).
  - **Manifest.**
    - Presence from config.
    - Subscription `{Message, NetConfigChanged}`.
    - Scopes `{pseudo, server.notice}`. With stealth presence only `server.notice` is actually used.
  - **Access.**
    - A message is accepted only if `from_account` is `Some(a)` and `a` is case-insensitively in `permit_user`.
    - Anyone else is ignored **silently**, with no reply, logged at DEBUG `ignored <nick>: not permitted`.
    - Accepted for both stealth and pseudo targets. Channel messages are ignored.
  - **Dispatch.** The first word is upper-cased and the rest are arguments. Unknown commands get the reply
    `Invalid command: <WORD>`.
  - **Commands in this task:**
    - `SHUTDOWN [reason]`: calls `ctx.control().shutdown(reason or "SHUTDOWN by <account>")` and replies
      `Shutting down: <reason>` first.
    - `REHASH`: re-reads only `permit_user` from the module's config file and replies
      `Rehashed: <n> permitted accounts`.
  - **Netconfig notices.** On `NetConfigChanged`, if a log channel is configured via the pseudo presence, send one line
    `Network config changed to version <v>`.
  - All replies go through `ctx.reply()`, one NOTICE per line.
- **Files**:
  - modifies: crates/mod-debug/src/lib.rs
  - modifies: crates/mod-debug/src/commands.rs
- **Tests**: `#[cfg(test)]`:
  - a permitted account (case-insensitive) is answered;
  - a non-permitted account or no account produces no submitted action;
  - an unknown command reply;
  - REHASH counts;
  - SHUTDOWN calls control.
  Use a FakeMesh-backed core from `rustworld-core` test helpers.
- **Assigned To**: Builder Modules
- **Agent Type**: builder
- **Background**: false

### 36. Review debug-skeleton
- **Task ID**: review-debug-skeleton
- **Depends On**: debug-skeleton
- **Description**: Review the access gate (security-sensitive) and the silent ignore.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 37. USERINFO and CHANINFO
- **Task ID**: debug-user-chan
- **Depends On**: review-debug-skeleton
- **Description**: Both read only the delivery snapshot (final state). Times are rendered as
  `YYYY-MM-DD HH:MM:SS UTC`, and ages as `XdYhZmWs` with zero leading units omitted.

  **`userinfo.rs`: `USERINFO <nick>`** (a nick is looked up via `state.nicks` casefolded; else reply
  `No such nick: <nick>`). Lines:
  1. `USERINFO <nick>!<ident>@<host> [<ip>]`
  2. `Session: <session> Owner: <owner server name or id>`
  3. `Realname: <realname>`
  4. `Account: <account|(none)> Id: <id> Flags: 0x<flags hex>`
  5. `Modes: +<umodes letters in order w d k g R x z I c> Oper: <class name|no> Bot: <yes|no>`
  6. `Nick since: <time> (<age> ago)`
  7. `Away: <text|(not away)>`
  8. Hydra, one of:
     - `Hydra: none`
     - `Hydra: primary <AttachId> ip <ip>; standbys <n>: <AttachId>(acked|unacked) …`
  9. `Resume: <none|active>` (`active` when `user.resume` is `Some`)
  10. `Channels (<n>): <@#a +#b #c …>`, split into several lines so each line stays at or under 400 bytes. Each
      continuation starts with `Channels (cont): `.
  11. `End of USERINFO`

  **`chaninfo.rs`: `CHANINFO <#chan>`** (else `No such channel: <name>`). Lines:
  1. `CHANINFO <name> Modes: +<mode letters> <non-secret args>`. Key and limit args are shown, but **key text is
     shown as `<key set>`**, never the key itself.
  2. `Created: <time> (<age> ago)`
  3. `Topic: <text|(none)>`, then `Topic set by <by> at <time>` when set
  4. `Members (<n>): ops <o> voices <v>`
  5. One line per member in SessionId order: `<@|+|@+|-> <nick>!<ident>@<host> <session>`
  6. `Bans (<n>):`, then per ban `<mask> set by <by> at <time>` (a future time is suffixed ` (future)`)
  7. `End of CHANINFO`
- **Files**:
  - modifies: crates/mod-debug/src/userinfo.rs
  - modifies: crates/mod-debug/src/chaninfo.rs
  - modifies: crates/mod-debug/src/commands.rs
- **Tests**: snapshot-style tests in each file against StateBuilder states, with exact expected lines:
  - a user with Hydra (1 standby acked, 1 unacked);
  - a user without Hydra;
  - channel wrap at 400 bytes;
  - a channel with key set (key text absent from output);
  - topic present and absent;
  - a ban with a future time;
  - no such nick or channel.
- **Assigned To**: Builder Modules
- **Agent Type**: builder
- **Background**: false

### 38. Review debug-user-chan
- **Task ID**: review-debug-user-chan
- **Depends On**: debug-user-chan
- **Description**: Review output against the exact formats, check no secrets are printed, and check line lengths.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 39. SERVERS, SERVERINFO, NETCONFIG
- **Task ID**: debug-servers-netconfig
- **Depends On**: review-debug-user-chan
- **Description**:
  - **`servers.rs`**:
    - `SERVERS`: one line per `NetMember` of `state.network`, in id order:
      `<name> id <id> role <hub|leaf|service|other> votes <v> users <count of users whose owner server is this id> <linked|split>`.
      The member is `split` if `state.side` is `Some` and excludes it, else `linked`. Then `Total: <n> servers, <u> users`.
    - `SERVERINFO <name|glob>`: glob with `*` and `?`, case-insensitive. Per match:
      `<name> id <id> role <r> votes <v> address <addr|-> client_address <addr|-> cert <first 16 hex>… users <n> <linked|split>`.
      With no match: `No such server: <arg>`.
  - **`netconfig.rs`**: `NETCONFIG [section]`, where section is one of `summary` (default), `members`, `scopes`,
    `features`, `checks`, `opers`, `classes` or `jupes`.
    - **summary**: `Network <name> config version <v>`, `Rules: active <state.rules_version>`, `Members: <n>`,
      `Admin key: <first 16 hex>…`, `Chain length: <network_chain.len()>`.
    - **members**: as SERVERINFO lines.
    - **scopes**: service members' granted scopes. If ircu3's NetConfig has no scopes field yet, reply
      `Scopes: not available in this ircu3 version`.
    - **features**: `Debug` of `NetFeatures`, one field per line as `<field> = <value>`; use
      `serde_json::to_value` and iterate the object.
    - **checks**: one line per registration check, rendered the same way.
    - **opers / classes**: oper classes by name with their privileges. **Any field whose name contains `password`,
      `hash`, `secret` or `key` is rendered as `<set>`.**
    - **jupes**: `nick_jupes` joined by spaces, plus server jupes from `state.jupes`.
    - Every reply ends with `End of NETCONFIG`. With no config yet: `No network config`.
    - Redaction is applied by a recursive walk over the `serde_json::Value`.
- **Files**:
  - modifies: crates/mod-debug/src/servers.rs
  - modifies: crates/mod-debug/src/netconfig.rs
  - modifies: crates/mod-debug/src/commands.rs
- **Tests**: per file, with exact expected lines:
  - 3 members, one outside `side`, gives split;
  - glob matching;
  - redaction (a field `password_hash` renders `<set>`);
  - each NETCONFIG section;
  - no config.
- **Assigned To**: Builder Modules
- **Agent Type**: builder
- **Background**: false

### 40. Review debug-servers-netconfig
- **Task ID**: review-debug-servers-netconfig
- **Depends On**: debug-servers-netconfig
- **Description**: Check that redaction is complete (security-sensitive) and the formats are exact.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 41. LOGLEVEL, DBSTATUS, STATUS and API routes
- **Task ID**: debug-diag-routes
- **Depends On**: review-debug-servers-netconfig, review-binary
- **Description**:
  - **`diag.rs`**:
    - `LOGLEVEL`: lists `<target> = <level>`.
    - `LOGLEVEL <target> <level>`: sets the level via `ctx.logging()` and replies `Log level <target> = <level> (not saved)`.
    - `DBSTATUS`: per pool, `<name> size <s> idle <i> <healthy|UNHEALTHY> latency <ms|-> <last_error|>`, or
      `No databases configured`.
    - `STATUS`:
      - `Member <name> linked <yes|no> ready <yes|no> uptime <age>`;
      - `Final frontier <Stamp Debug|none>`;
      - then per module `<instance> <kind> <Running|Failed|Unloaded> inbox <len>/<cap> dropped <n>`.
  - **`routes.rs`**: read-only JSON routes, mounted under `/api/<instance>/`:
    - `GET user/{nick}`, `GET channel/{name}` (the name URL-encoded with `#`), `GET servers`, `GET netconfig`
      (`?section=`).
    - Each returns `{"lines":[...]}`: exactly the IRC reply lines, reusing the same formatter functions.
    - 404 `{"error":"no such nick"}` or `{"error":"no such channel"}`.
  - The formatters must be pure functions `fn userinfo_lines(&State, nick) -> Result<Vec<String>, NotFound>` (and the
    same for the others), used by both IRC and HTTP. Refactor tasks 37/39 into this shape if they are not already.
- **Files**:
  - modifies: crates/mod-debug/src/diag.rs
  - modifies: crates/mod-debug/src/routes.rs
  - modifies: crates/mod-debug/src/commands.rs
- **Tests**:
  - diag formats against fake CoreStatus and DbStatus;
  - routes via oneshot: `user/alice` returns the same lines as the IRC USERINFO;
  - unknown nick gives 404;
  - LOGLEVEL set calls through.
- **Assigned To**: Builder Modules
- **Agent Type**: builder
- **Background**: false

### 42. Review debug-diag-routes
- **Task ID**: review-debug-diag-routes
- **Depends On**: debug-diag-routes
- **Description**: Review that the IRC and HTTP output come from the same formatters, and that the routes are read-only.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 43. S3 test module
- **Task ID**: s3test
- **Depends On**: review-binary
- **Description**:
  - `crates/mod-s3test/src/lib.rs`: factory `s3test`, test and dev only (documented as such), stealth presence with
    name `s3test`.
  - Accepts the same `permit_user` gate as debug.
  - Commands, each reporting the outcome as `<CMD> -> <Confirmed|Refused: reason|TimedOut>`:
    - `MODE <#chan> <modes> [args]` submits `Mode{source: Server}`;
    - `OPMODE <#chan> <modes> [args]` submits `OpMode{source: Server}`;
    - `CLEARMODE <#chan> <modes>` submits `ClearMode{source: Server}`;
    - `WALLOPS <text>` submits `Wallops{source: Server}`;
    - `BROADCAST <text>` submits `Message{source: Server, target: Broadcast, kind: Notice}`. `broadcast` is
      deliberately not granted in the example config, so it shows the local scope refusal.
  - Also add `examples/modules/s3test.toml`, and an **example-only** `[[module]]` entry in `examples/rustworld.toml`
    with `enabled = false` and scopes `["server.notice","channel.mode","channel.opmode","channel.clearmode","wallops"]`.
- **Files**:
  - modifies: crates/mod-s3test/src/lib.rs
  - creates: examples/modules/s3test.toml
  - modifies: examples/rustworld.toml
- **Tests**: `#[cfg(test)]` with FakeMesh:
  - each command submits the expected Action with `Source::Server`;
  - a FakeMesh refusal is reported;
  - BROADCAST is refused locally with `scope: broadcast not granted to s3test` and never reaches `submitted()`.
- **Assigned To**: Builder Modules
- **Agent Type**: builder
- **Background**: true

### 44. Review s3test
- **Task ID**: review-s3test
- **Depends On**: s3test
- **Description**: Review the scope refusal path and that the module is marked test-only.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: true

### 45. Integration and adversarial tests (fake mesh)
- **Task ID**: integration-tests
- **Depends On**: review-debug-diag-routes, review-s3test
- **Description**: Write tests from this spec, not from the implementation.
  - **Final-history guarantee.** A scripted scenario pushes live changes (a join, an op, a nick) that are later
    replaced by a different final state (the join never happens). Assert that no module ever receives an event for the
    live-only changes. Then 200 random sequences of `push_live`/`push_final`/`snapshot`: the events a recording
    module receives, applied to `ServiceView` of the first final state, always equal `ServiceView` of the latest final
    state delivered.
  - **Scopes.** Every Action from a module without the scope is refused locally and never appears in
    `FakeControl::submitted()`. A module can't use another module's pseudo as Source.
  - **Stealth access.** A non-permitted account, no account, or a channel message to debug produces nothing. A
    case-variant stealth name (`DeBuG@member`) works. An unknown name yields `DirectedReply{known:false}`.
  - **API.** Every `/api/core/*` route without a token gives 401. A module-scoped token can't reach `/api/core`.
    mod.debug routes are GET-only (POST gives 405).
  - **Isolation.** A panicking module doesn't stop mod.debug from answering. Inbox overflow unloads only the slow
    module. The mesh update channel keeps being drained while a module is blocked: FakeMesh `push_final` ×10,000 with
    a blocked module completes within 2 s.
  - **Hot reload of modules.** Unload, then reload debug over the API while messages flow. Replies resume. No pseudo
    duplication.
- **Files**:
  - creates: crates/rustworld/tests/integration_final.rs
  - creates: crates/rustworld/tests/integration_security.rs
  - creates: crates/rustworld/tests/integration_isolation.rs
- **Tests**: the three files above; all must pass with `just test`.
- **Assigned To**: Tester
- **Agent Type**: tester
- **Background**: false

### 46. Review integration-tests
- **Task ID**: review-integration-tests
- **Depends On**: integration-tests
- **Description**: Check that the tests really exercise the guarantees (no tautologies) and that any failure found was
  fixed by the right builder.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 47. Ircu3Mesh adapter (NEEDS-IRCU3)
- **Task ID**: mesh-ircu3-adapter
- **Depends On**: review-integration-tests
- **Description**:
  - **Precondition.** `/Users/erik/Code/ircu3/crates/service/Cargo.toml` exists (merged at `b9a055d`). If not, **stop
    and report BLOCKED** with no code changes.
  - Read `crates/service/README.md`, `src/core.rs`, `src/runner.rs`, `src/config.rs`, the echo example and
    `docs/design/service-members.md`. Follow the echo example for driving `ServiceCore` with the tokio runner.
  - Implement `crates/mesh-ircu3/src/lib.rs`: `Ircu3Mesh::start(&CoreConfig.member) -> MeshHandle`. It runs the
    `ircu3-service` runner on its own task and maps:
    - its final-state, watermark notification and snapshot signal to `MeshUpdate::Final`/`Snapshot`;
    - inbound messages (stealth `name@member`, pseudo, channel) to `InboundMessage`;
    - directed queries to `InboundQuery`;
    - `Event::Ready` → `Linked` then `Snapshot{final_state, final_frontier}`; `Final{events, frontier}` → `Final`
      (hints = `events`); `FinalReset` → `Snapshot`; `Message{message, recipients}` → one `InboundMessage` per
      recipient pseudo (`Pseudo`) or per channel (`Channel`); `Directed` → `InboundMessage{target: Stealth(name)}`,
      keeping a `MessageId → (OriginId, RequestId)` map for `reply_directed`; `Check`/`CheckDone` → `InboundQuery`;
      `Warning` → `Warning`; `Sasl` → logged at WARN and ignored;
    - each `Action` to its call: `Introduce` → `introduce` (`PseudoSpec.umodes` parsed into `UserModes`, `+i` →
      `invisible`), `Quit` → `quit`, `Join`/`Part`/`Mode`/`Kick`/`Topic`/`Kill`/`Gline`/`AccountSet` → `submit(InjectOp::…)`,
      Pseudo `Message`/`Wallops` → `send`, Server `Message`/`Wallops`/`Broadcast` → `send_as_server`, Server
      `Mode`/`OpMode`/`ClearMode` → `server_act(ServiceAct::…)`, `CheckReply` → `reply_check`, `DirectedReply` →
      `reply_directed`;
    - outcomes: `SubmitError` → `Refused` at once; `Confirmed`/`Refused` events by `RequestId`; `send`/`send_as_server`
      success → `Confirmed` at once; no answer in 10 s → `TimedOut`;
    - refuse to start if the grant (`ServiceCore::grant`) includes `sasl.answer`, with error
      `sasl.answer is not supported by RustWorld v1`.
  - Scope strings are ircu3's own, so there is no mapping table; log the grant at INFO on `Ready`, and at WARN any
    module scope that the ircu3 grant lacks.
  - Refuse to start on an unreleased rules version unless `allow_unreleased_rules = true`.
  - Add the crate to the workspace members, and wire `backend = "ircu3"` in `run.rs`.
  - Any gap between the contract and `ircu3-service` goes into a new section "Gaps found" in
    `docs/ircu3-interface-contract.md`, and the orchestrator relays it to the ircu3 session.
- **Files**:
  - creates: crates/mesh-ircu3/src/lib.rs
  - modifies: crates/mesh-ircu3/Cargo.toml
  - modifies: Cargo.toml
  - modifies: crates/rustworld/src/run.rs
- **Tests**: `crates/mesh-ircu3/tests/adapter.rs`, using `ircu3-service`'s own test or simulator facilities if offered:
  - final-only mapping;
  - action mapping for each variant;
  - the unreleased-rules guard.
- **Assigned To**: Builder Mesh
- **Agent Type**: builder
- **Background**: false

### 48. Review mesh-ircu3-adapter
- **Task ID**: review-mesh-ircu3-adapter
- **Depends On**: mesh-ircu3-adapter
- **Description**: Check that the adapter never awaits the core, uses final-only mapping, and maps scopes completely. Skip
  with BLOCKED if task 47 was BLOCKED.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 49. Process handover (NEEDS-IRCU3)
- **Task ID**: handover-process
- **Depends On**: review-mesh-ircu3-adapter
- **Description**:
  - **Precondition.** Task 47 is done. `ircu3-service` exposes `freeze`/`Frozen::to_bytes`/`restore`; link fds and
    kTLS are **not** passed by ircu3 yet, so the new process redials the mesh.
  - `crates/rustworld/src/upgrade.rs` mirrors `/Users/erik/Code/ircu3/docs/design/hot-reload.md`:
    - The trigger is SIGUSR2, `POST /api/core/upgrade` or `ctl upgrade`.
    - The old process spawns the new binary (same path, re-read) with a socketpair on fd 3 and env
      `RUSTWORLD_HANDOVER_FD=3`.
    - Hello/Offer compatibility check.
    - Freeze: the core freezes first (`CoreHandle::freeze`), then the `ircu3-service` freeze.
    - The core blob and the `Frozen` bytes are sent over the socketpair in chunks, sha256-checked. No fds are passed
      (no SCM_RIGHTS, no `unsafe`): the old process closes its mesh links and API listener after the new process
      acknowledges the blob; the new one restores, redials and rebinds the API. The redial must complete within
      ircu3's reachability timeout (2 s default) or the network sees a services split. Log the relink time at INFO
      `upgrade relinked in <ms> ms`.
    - When ircu3 ships a shared SCM_RIGHTS/kTLS handover crate, link fd passing becomes a follow-up task.
    - Commit, then the old process exits 0.
    - If the freeze exceeds `upgrade.max_freeze_ms`, or on any error, abort, thaw and continue in the old process with
      ERROR `upgrade aborted: <reason>`.
  - Linux only (`#[cfg(target_os = "linux")]`). On other platforms the trigger returns 501
    `{"error":"upgrade not supported on this platform"}`.
  - All `unsafe` stays inside ircu3's platform crate. RustWorld keeps `unsafe_code = "forbid"`.
- **Files**:
  - modifies: crates/rustworld/src/upgrade.rs
  - modifies: crates/rustworld/src/run.rs
  - modifies: crates/api/src/core_routes.rs
- **Tests**: `crates/rustworld/tests/upgrade.rs`, Linux only (`#[cfg(target_os = "linux")]`): an upgrade against an
  ircu3 test network keeps the pseudo-user SessionId, relinks within 2 s, and the module counter state continues. An
  injected failure aborts with the old process still serving.
- **Assigned To**: Builder Mesh
- **Agent Type**: builder
- **Background**: false

### 50. Review handover-process
- **Task ID**: review-handover-process
- **Depends On**: handover-process
- **Description**: Review the abort and rollback paths and fd hygiene. Skip with BLOCKED if task 49 was BLOCKED.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 51. Docker milestone tests (NEEDS-IRCU3)
- **Task ID**: docker-milestone
- **Depends On**: review-handover-process
- **Description**:
  - **Precondition.** Tasks 47 and 49 are done, and `just irc-up` works in /Users/erik/Code/ircu3 with a network
    config that includes RustWorld's member. If not, stop and report BLOCKED. If 49 alone is BLOCKED, run every check
    except M4.
  - `tests/milestone/README.md` documents how to add RustWorld to the ircu3 Docker network config (member entry,
    scopes, cert).
  - `crates/rustworld/tests/milestone.rs` is `#[ignore]` by default and run with `just milestone`. It needs env
    `RUSTWORLD_MILESTONE=1` and the ircu3 network up. It drives real IRC clients over TCP, with a minimal line client
    in the test. Checks:
    - **M1.** `/msg debug@<member>` from a permitted account returns USERINFO (including the Hydra line), CHANINFO,
      SERVERS, SERVERINFO and NETCONFIG lines. A non-permitted account gets nothing. `/msg nosuch@<member>` gives 401.
    - **M2.** mod.debug with `presence = "pseudo"` appears as a user and answers.
    - **M3.** `ctl unload debug`, `ctl load debug` and `ctl log set` work live.
    - **M4.** Linux only: `ctl upgrade` keeps the pseudo-user (no QUIT seen by a client on its channel) and relinks
      within 2 s.
    - **M5.** A netsplit and heal scripted in the ircu3 harness: the recording module's events equal the final-state
      comparison (no undone events).
    - **M6.** s3test MODE, OPMODE, CLEARMODE and WALLOPS appear to clients with the server name as source. BROADCAST
      is refused locally. An action granted locally but not in the ircu3 config is refused by ircu3.
  - Add `milestone` recipe to the justfile.
- **Files**:
  - creates: crates/rustworld/tests/milestone.rs
  - creates: tests/milestone/README.md
  - modifies: justfile
- **Tests**: M1-M6 as above.
- **Assigned To**: Builder Mesh
- **Agent Type**: builder
- **Background**: false

### 52. Code Review
- **Task ID**: review-all
- **Depends On**: scaffold, mesh-types, log-core, config, contract-doc, fake-mesh, event-view, derive, module-ctx, host, presence, actor, db, api, irc-sink, handover-state, binary, debug-skeleton, debug-user-chan, debug-servers-netconfig, debug-diag-routes, s3test, integration-tests, mesh-ircu3-adapter, handover-process, docker-milestone
- **Description**:
  - Review all code changes for correctness, style, edge cases and security. Report issues by severity (Critical,
    Important, Minor).
  - Focus on:
    - the final-only guarantee;
    - the rule that the mesh task never waits on the core and the core never waits on module inboxes;
    - scope enforcement;
    - secret redaction;
    - API auth;
    - the absence of `unsafe`, `unwrap` outside tests and `process::exit` outside main;
    - that no file under ../ircu3 was modified.
  - BLOCKED tasks are listed, not failed.
- **Assigned To**: Reviewer
- **Agent Type**: reviewer
- **Background**: false

### 53. Final Validation
- **Task ID**: validate-all
- **Depends On**: review-all
- **Description**: Run all validation commands and verify every acceptance criterion. Report criteria A1-A12 as
  PASS/FAIL. Report B1-B6 as PASS, FAIL or BLOCKED (BLOCKED when `/Users/erik/Code/ircu3/crates/service` is absent or
  the precondition of the owning task was not met).
- **Assigned To**: Validator
- **Agent Type**: validator
- **Background**: false

## Documentation Requirements
- `README.md`:
  - what RustWorld is;
  - its relation to GNUWorld and ircu3;
  - status (fake mesh works; ircu3 backend blocked or available);
  - quick start with the fake backend (`RUSTWORLD_ALLOW_FAKE=1 cargo run -- run --config examples/rustworld.toml`);
  - repository layout table.
- `docs/modules.md`, how to write a module:
  - the `Module` trait, `Manifest`, presence kinds, subscriptions, `Ctx` methods;
  - scopes and the scope table;
  - final-history semantics and `Resync`;
  - save/restore for hot upgrade;
  - routes;
  - DB pools and LISTEN;
  - inter-module publish and call;
  - a minimal echo module example;
  - how to register a new module kind in `run.rs`.
- `docs/config.md`: every key of `rustworld.toml` and of the module files, with defaults and validation rules (from
  Configuration).
- `docs/operating.md`:
  - running and signals (SIGHUP rehash, SIGTERM, SIGUSR2 upgrade);
  - `rustworld ctl` reference and `hash-token`;
  - the API endpoint reference;
  - logging setup including the IRC sink;
  - the database test setup (`just db-up`);
  - hot upgrade (Linux only).
- `docs/ircu3-interface-contract.md` (task 9), kept current with any "Gaps found".
- Inline doc comments:
  - every public item in `rustworld-mesh` and `rustworld-core`;
  - a module-level comment in `derive.rs` explaining the final-only rule and the output ordering;
  - a comment in `host.rs` explaining why the core never awaits inboxes (the watermark responsiveness constraint).

## Acceptance Criteria
**A: buildable now (must PASS)**
- A1. `cargo build --workspace`, `just lint` (clippy `-D warnings`) and `just fmt` pass.
- A2. `just test` passes. Database tests run when `RUSTWORLD_TEST_PG` is set; the validator runs `just db-up` first.
- A3. The derive property test (512 cases) passes, and the integration final-history test proves that no live-only
  change ever reaches a module.
- A4. Scope enforcement: every Action without its scope is refused locally and never submitted. A module can't act as
  another module's pseudo.
- A5. Stealth: `name@member` routing is case-insensitive. Every directed message gets an immediate `DirectedReply`; an unknown name gets `known=false`. Non-permitted or no-account
  senders get no reply.
- A6. mod.debug outputs match the exact formats for USERINFO (including Hydra), CHANINFO, SERVERS, SERVERINFO,
  NETCONFIG (all sections), LOGLEVEL, DBSTATUS and STATUS. The HTTP routes return identical lines.
- A7. No secret is printed: channel key text, and config fields containing password, hash, secret or key.
- A8. The API needs a token on every route except `/healthz` and `/readyz`. Token scoping by module and access works.
  Module routes mount and unmount live.
- A9. Module load, unload, reload and reload-config work live via the API and `rustworld ctl`. Log levels change live.
  SIGHUP rehashes.
- A10. Isolation: a module panic or a full inbox affects only that module. The mesh updates channel is drained while
  modules are blocked (10,000 finals within 2 s).
- A11. In-process handover: module state survives freeze/restore, and a version mismatch starts the module fresh.
- A12. No `unsafe`, no `unwrap` outside tests, no `process::exit` outside `main.rs`, and `git -C /Users/erik/Code/ircu3
  status` shows no changes made by this build.

**B: after ircu3-service is merged (PASS or BLOCKED)**
- B1. RustWorld joins a real ircu3 Docker mesh as a service member using `backend = "ircu3"` (M1).
- B2. Pseudo presence works on the real mesh (M2).
- B3. Live module management on the real mesh (M3).
- B4. On Linux, a hot upgrade keeps pseudo-users, relinks within 2 s, and no QUIT is seen (M4).
- B5. Netsplit and heal: modules see only final history (M5).
- B6. S3: server-sourced MODE, OPMODE, CLEARMODE and WALLOPS work. A locally unscoped action is refused locally, and an
  action unscoped in ircu3 is refused by ircu3 (M6).

## Validation Commands
```sh
cd /Users/erik/Code/rustworld
cargo build --workspace
just fmt
just lint
just db-up && sleep 3
RUSTWORLD_TEST_PG=postgres://rw:rw@127.0.0.1:55432/rw just test
cargo run -p rustworld -- check-config --config examples/rustworld.toml
grep -rn "unsafe" crates/ --include=*.rs | grep -v "unsafe_code" || true      # expect no matches
grep -rn "process::exit" crates/ --include=*.rs | grep -v "crates/rustworld/src/main.rs" || true  # expect none
git -C /Users/erik/Code/ircu3 status --short                                   # expect no RustWorld-made changes
# B criteria, only if /Users/erik/Code/ircu3/crates/service exists:
test -f /Users/erik/Code/ircu3/crates/service/Cargo.toml && (cd /Users/erik/Code/ircu3 && just irc-up &) && RUSTWORLD_MILESTONE=1 just milestone
```

## Cleanup
```sh
just db-down || true
docker ps --filter name=rustworld-pg -q | xargs -r docker stop
# if the ircu3 Docker network was started for the milestone: Ctrl-C the `just irc-up` process (started by this build only)
rm -rf /private/tmp/claude-501/s/722405987362/scratchpad/rustworld-* || true
```

## Notes
- **Coordination.** The ircu3 server side is owned by the "Ircu2 Docker mesh test harness" session. RustWorld never
  edits ircu3. When task `contract-doc` completes, and whenever a "Gaps found" section is added, the orchestrator
  sends that session the document path and a summary via SendMessage. Interface requests S1-S4 and the handover
  request were accepted and merged at `b9a055d` (fd/kTLS passing pending). Scope names are ircu3's own.
- **Finality latency.** Events reach modules about 0.5 s (one beacon interval) after they happen in steady state, and
  up to about 6 s during split detection. ircu3 may reduce this later (a shorter beacon interval, which is a config
  change; reactive beacons, proposed as an ircu3 follow-up). No RustWorld change is needed when it does.
- **Responsiveness.** RustWorld counts in every member's watermark W. A stalled RustWorld delays finality network-wide,
  hence the strict rule that the mesh task never waits on the core and the core never waits on modules.
- **Upgrade order.** ircu3 rules activation never waits for a service member; a service on an older rules version
  halts. Upgrade RustWorld before the hubs.
- **ircu3 limits as merged.** KILL and GLINE need a pseudo-user actor. Rate limits, a `channel.join` override,
  `ChannelTs` and service-to-service messages are not built. SASL queries are flooded across members (directed routing
  open), which is why RustWorld v1 refuses `sasl.answer`.
- **Rules collapse ahead.** ircu3 will merge rules v1–v7 into a single v1 and remove the old-version gates. That
  changes rules constants and the extended config encoding's version numbers, but not the `ircu3-service` API.
  The adapter must not hard-code rules version numbers. It reads whatever "unreleased" means from ircu3
  (`SUPPORTED_MAX_RULES` or its successor), so `allow_unreleased_rules` keeps working, or becomes a no-op, after the
  collapse.
- **Rules v7** is unreleased in ircu3 (until the collapse above). Until it ships, running on a real network requires
  `allow_unreleased_rules = true` and is for test networks only.
- **ircu3 path dependency.** The ircu3 working tree at `/Users/erik/Code/ircu3` is shared with the ircu3 session. Its
  checked-out branch must be `feat/mesh-core-foundation`. If `ircu3-core` APIs change under the build, the build
  breaks; report it instead of patching ircu3.
- **Out of scope for this milestone:**
  - cservice, ccontrol, dronescan and chanfix ports;
  - Prometheus, Pushover and OpenTelemetry sinks;
  - SSE/WebSocket event streaming and OpenAPI;
  - a live (provisional) event stream;
  - P10;
  - service-to-service messaging between separate members (an ircu3 R6 later step).
- **GNUWorld parity notes.** mod.debug drops gnuworld's cleartext Apass/Upass output, and module-control commands are
  not on IRC (API and ctl only, by user decision). LOGLEVEL, DBSTATUS and STATUS are RustWorld additions, kept
  read-only except for runtime log levels.
