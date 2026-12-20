//! Core actor: owns the mesh handle and drives event delivery.
//!
//! In short: the mesh backend reports the network's live state; the actor turns each change into [`NetEvent`]s (see
//! [`crate::derive`]) and hands them to the modules through their bounded inboxes (see [`crate::host`]); modules send
//! actions back through their `Ctx`, and the actor submits them to the mesh. The actor must never block on a module
//! (see "Never wait" below).
//!
//! [`Core::start`] spawns **one** tokio task that owns everything mutable in the core: the current live
//! `Arc<State>` (shared read-only with every `Ctx` through the snapshot lock), its [`StateSeq`], the latest final
//! frontier (diagnostic only), the [`ModuleHost`], the [`PresenceRouter`], the linked/ready flags and the start time.
//! Everything else talks to it through channels: the mesh backend through its [`MeshHandle`], modules through the host
//! request queue, and the binary, API and `rustworld ctl` through a [`CoreHandle`].
//!
//! # Event flow
//!
//! The task runs a `biased` `select!` over, in priority order: the shutdown signal, mesh updates, host requests (from
//! every module's `Ctx`), control requests (from [`CoreHandle`]), IRC log lines ([`CoreHandle::post_log_line`]), the
//! replies to pool users' session requests, the deadline of the temporary pseudo-users waiting for the state (see
//! "Temporary pseudo-users"), the deadline of the pool users waiting for it (see "User pools") and a 1 s tick that
//! calls [`ModuleHost::reap`].
//!
//! Every state the actor stores (each `Live` and each `Snapshot`) gets the next [`StateSeq`], so the number strictly
//! increases; the state and its number are shared with the host before anything derived from them is delivered.
//!
//! - `Linked`: sets `linked` (and clears `ready`): `Ready` comes with the next `Snapshot` or `Live`.
//! - `Live { state, hints, full, frontier }`: stores `state`, then `derive_live(old, state, hints, full)` and delivers
//!   each event as `Delivery { event, snapshot: state, seq }` in order. The first `Live` after a link first runs
//!   presence `on_ready` and delivers `Ready`. Then presence `on_state` (new pseudo-users join their channels once they
//!   are in the state) and the temporary pseudo-users that landed. `frontier`, if any, is kept for the status only.
//! - `Snapshot { state }`: stores it, delivers `Resync` to all, runs presence `on_ready` (introducing pseudo-users),
//!   then delivers `Ready`; then presence `on_state` and the temporary pseudo-users that landed, as for `Live`.
//! - `Lost`: clears `linked` and `ready`, unsets every module's own pseudo-user (`my_pseudo()` is `None` while the link
//!   is down; presence `on_lost` keeps the sessions, and the next `Ready` re-introduces the ones no longer in the
//!   state), then delivers `LinkLost`.
//! - `Message`: routed by presence. Its `DirectedReply` (stealth answers) is submitted **before** the message is
//!   delivered to the owning module.
//! - `Query`: a `Check` line is parsed into a [`RegCheck`] and delivered as `RegCheck`, a `CheckDone` as
//!   `RegCheckDone`, to the first running module, in load order, granted `query.answer`. With no such module (or its
//!   inbox full) the core answers a `Check` with `CheckReply { reply: "OK" }` itself: **fail-open**, like iauthd-c on
//!   timeout, so a missing or stuck checker never locks users out. A check the answering module could not take (inbox
//!   full, or not running) is counted in its `ModuleStatus::checks_failed_open` and warned about at most once per
//!   [`FAIL_OPEN_WARN_EVERY`] per instance, with the number of such checks since the last warning. A `Check` line that
//!   does not parse is answered `OK` the same way, with a WARN that names only its first word and length (the line
//!   carries user data), and is not delivered. `CheckDone` needs no answer. The core does **not** time out a query
//!   answer of a module: ircu3 enforces the registration-check timeout itself and fails open (see ircu3's documentation
//!   on registration checks).
//! - `Outcome`: of a presence action → `PresenceRouter::on_outcome`; of a `submit_wait` or `submit_with_outcome` → its
//!   reply only; of an IRC log line or a temporary pseudo-user's action → swallowed (a refused introduce ends the
//!   temporary pseudo-user); otherwise delivered as `ActionOutcome` through [`ModuleHost::deliver`], which routes it to
//!   the submitting load only. The backend reports an action's state change (a `Live`) before its outcome, so the
//!   effect is usually in the snapshot, and its event delivered, by then.
//! - `Warning`: logged at WARN on `rustworld::mesh`.
//!
//! Host effects are applied in order after every batch of deliveries, `handle_request` and `reap`.
//!
//! A module that falls behind (its inbox was full and a delta, `Ready`, `LinkLost` or `Resync` was lost) is marked
//! stale by the host, gets none of those while stale, and receives `Resync` with the current snapshot and its sequence
//! number, followed by the latest `Ready` or `LinkLost` it missed, as soon as its inbox has room for both (checked on
//! every delivery and every tick's `reap`). See [`crate::host`].
//!
//! A module whose manifest declares `presence = pseudo` but whose grant lacks scope `pseudo` is not loaded: the host
//! refuses it with `HostError::Config("presence = pseudo requires scope pseudo")`, logged at ERROR
//! (`module <instance> not loaded: ...`), and no pseudo-user is introduced for it.
//!
//! # Live state, silent correction
//!
//! Modules follow ircu3's live state: an event reaches them as soon as RustWorld's node has it, without waiting for
//! it to become final. When the mesh corrects the live state (an event arrived out of stamp order and history was
//! replayed, a stall was released, a log was loaded), it reports a `Live` with `full` set, and the actor swaps the
//! corrected state in **silently**: it delivers only the events within the footprint of the newly inserted events
//! (see [`crate::derive::derive_live`]); no correction event, no `Resync`. A join that a reorder voided simply is no
//! longer in the snapshot, with no `Part` for it. Events are therefore notifications; the snapshot
//! ([`crate::Ctx::snapshot`], [`crate::Ctx::net`]) is the truth, and a module cache folded from events can drift from
//! it after a correction.
//!
//! The final frontier the backend reports with a `Live` is kept as a diagnostic only ([`CoreStatus::final_frontier`]).
//!
//! # Never wait
//!
//! RustWorld is a mesh member and counts in the watermark that decides what is final. If this task stalled, the
//! watermark would stall for every member of the network, not just for RustWorld.
//!
//! - **The core never awaits a module.** Every host call is synchronous and delivers with `try_send`. A module's
//!   `reload_config` result is awaited by the caller of [`CoreHandle`], never by this task. Config files are read by
//!   the [`CoreHandle`] caller too, on a blocking thread.
//! - **The backend never awaits the core**; the core awaits the backend only boundedly: a submission is `try_send`;
//!   if the command queue is full it waits at most [`SUBMIT_WAIT`], else the action's outcome is
//!   `Outcome::Refused("mesh command queue full")`. The other await is the reply to a pseudo-user's or temporary
//!   user's `MeshCommand::NewSession` (sent by the backend's own task), bounded by [`NEW_SESSION_TIMEOUT`]; on
//!   time-out the pseudo-user is retried on the next `Ready`. Pool users' sessions are never awaited: their replies
//!   are inputs of the loop (see "User pools").
//! - **Mesh backpressure cooldown.** After any send or `NewSession` time-out the mesh counts as busy for
//!   [`MESH_COOLDOWN`]. Until then every command is `try_send` only: a submission that does not fit is refused at
//!   once with `Outcome::Refused("mesh command queue full")`, and a `NewSession` that cannot be sent at once (or
//!   whose reply is not there within the iteration's remaining send budget) is skipped with a WARN and retried on
//!   the next `Ready`. So a stuck command queue costs one bounded wait, not one per queued command.
//! - **Send budget.** All waits for room in the command queue during one loop iteration (one update, request or
//!   tick) add up to at most [`SEND_BUDGET`]; once it is spent, the rest of the iteration is `try_send` only. The
//!   actor therefore returns to draining `updates` within about a second however many commands an input causes.
//!
//! # Shutdown
//!
//! [`CoreHandle::shutdown`] (or a module's `control().shutdown()`) unloads every module gracefully (each gets
//! `Shutdown` and may send goodbye notices), keeps serving the mesh and the host while the modules stop, for at most
//! 3 s, quits every pseudo-user still present with the shutdown reason, sends `MeshCommand::Shutdown` and ends the
//! task. [`CoreHandle::subscribe_shutdown`] then reads `true`.
//!
//! # Temporary pseudo-users
//!
//! A `HostEffect::SendAsTemp` (from `Ctx::send_as_temp`) is run by the actor as described in [`crate::temp_pseudo`]:
//! `NewSession`, `Introduce` as the core, then, on the first state that has the user, its lines and its `Quit` back
//! to back. The wait for the user is one more `select!` branch, a sleep until the earliest deadline. A refused
//! introduce, the time-out, `Lost` and a freeze end it with `NetEvent::TempDone { ok: false, .. }` (the last three
//! also quit the user). `HostEffect::Unloaded` of its module quits it without a report. The outcomes of these core
//! actions are swallowed (once the user landed or after `Unloaded`, the introduce's too); `Lost` forgets the ids still awaited, so their outcomes, if any, go nowhere.
//! The actor also keeps the host's [`crate::temp_pseudo::TempShared`] presence names in step with the presence router.
//!
//! # User pools
//!
//! A `HostEffect::SpawnUsers` (from `Ctx::spawn_users`) is run by the actor as described in `actor/pool.rs`: a
//! session and an `Introduce` as the core per user. The session requests go out with `try_send`, at most
//! [`POOL_SESSIONS_IN_FLIGHT`] at once (a full command queue leaves the rest queued for a later iteration), and each
//! reply is an input of its own that submits one introduce, so a batch never holds the loop up. A user lands once it
//! is in a stored state, after the state was published, and its `PoolUser` events go to its module. `Lost` makes
//! every landed pool user gone (`Split`) and refuses the pending ones; `HostEffect::ForgetPool` (the load is gone for
//! good) quits every pool user of the instance with reason `"module unloaded"`, and so does shutdown for modules that
//! did not stop in time. These quits, and every other quit of a pool user or orphan pseudo-user by the core, join a
//! queue drained with `try_send` at the end of every iteration, so a full command queue delays them without losing
//! any while the link is up; shutdown and freeze drain it within the send budget. After every iteration the actor records its own introductions in flight (pseudo-users,
//! temporary users) in the host's [`crate::pool::PoolShared`], so the users a module may spawn are counted against
//! the grant with them.
//!
//! # Freeze and restore (hot upgrade)
//!
//! [`CoreHandle::freeze`] stops the delivery loop: the task enters a frozen loop that reads neither mesh updates nor
//! module requests and serves only `status`, `modules`, `thaw`, `shutdown_frozen` (and `shutdown`, which thaws
//! first). To freeze it:
//!
//! 1. asks every running module for `save_state` through its internal control channel and **awaits the answers**, at
//!    most [`FREEZE_SAVE_TIMEOUT`] in total. This is the one place the core awaits modules, and it is deliberate:
//!    the core is frozen and delivers nothing either way, so it cannot stall finality any more than the upgrade
//!    itself does. A module that does not answer in time (busy in `handle`, e.g. in `submit_wait`, which cannot
//!    complete while frozen) is left out with a WARN and starts fresh in the new process. Each module that answered
//!    is paused, so its saved state stays its last;
//! 2. applies the requests the modules queued before they paused (at most [`crate::host::HOST_QUEUE`]), so a
//!    `set_timer` made just before freezing is not lost;
//! 3. quits every active temporary pseudo-user (they are never handed over);
//! 4. stops the pending timers and keeps their wall-clock deadlines (see [`crate::handover`]), and takes the
//!    presence snapshot and the next action id.
//!
//! [`CoreHandle::thaw`] (aborted upgrade) resumes the modules, re-arms the timers and returns to the delivery loop.
//! [`CoreHandle::shutdown_frozen`] (committed upgrade) ends the task without quitting pseudo-users or sending
//! `MeshCommand::Shutdown`; dropping the host aborts the module tasks.
//!
//! [`Core::start_restored`] starts a core from a [`CoreHandoverBlob`]: it restores the presence snapshot (so pseudo
//! sessions are kept: the next `Ready` sets them again without `Introduce` if they are still in the state), loads every
//! enabled module in config order calling `restore_state` before `init`, and continues the action ids from the blob.
//! The network state comes from the mesh and is numbered afresh; the blob's sequence number is only logged. A blob of
//! another member is restored with a WARN only, intentionally (see [`crate::handover`]).
//!
//! - **Timers follow a successful restore or a no-state module.** A module's timers are re-armed only if its saved
//!   state was restored (present in the blob, same kind, `restore_state` returned `Ok`) or it had none to restore
//!   (its `save_state` returned `None`: there is nothing to fail). Otherwise they are dropped with a DEBUG, so a
//!   module that starts fresh never gets a stale `Timer`. At freeze, timers of a module that did not answer
//!   `save_state` are left out of the blob for the same reason (thaw still re-arms them). Its `Ctx` hands out timer
//!   ids from the highest handed-over id + 1.
//! - **Orphan pseudo-users.** A pseudo-user of the blob that no loaded module took over (its module is not in the
//!   config, failed to load, or no longer declares a pseudo-user) is taken out of the presence table once all modules
//!   are loaded, and a `Quit` with reason `"module removed"` is submitted for it as the core. The quits are
//!   **queued until the first `Ready`** (the mesh link is not up when the core starts) and submitted then, before
//!   presence `on_ready`.
//!
//! [`NetEvent`]: crate::event::NetEvent
//! [`RegCheck`]: crate::check::RegCheck

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures::StreamExt;
use rustworld_log::LogHandle;
use rustworld_mesh::{
    ActionId, MeshCommand, MeshHandle, MeshUpdate, Outcome, SessionId, Stamp, State,
};
use rustworld_metrics::Metrics;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, MissedTickBehavior};

use crate::config::{LoadedConfig, ModuleEntry};
use crate::event::StateSeq;
use crate::handle::{Control, LogPost, SharedConfig, ShutdownRequest};
use crate::handover::{CoreHandoverBlob, TimerBlob};
use crate::host::{HostDeps, HostEffect, ModuleHost};
use crate::module::Registry;
use crate::presence::{PresenceAction, PresenceRouter};
use crate::temp_pseudo::{TEMP_LAND_TIMEOUT, TempUsers};

use fail_open::FailOpenWarnings;

pub use crate::handle::{
    CoreError, CoreHandle, CoreStatus, RELOAD_CONFIG_TIMEOUT, RouteRegistrar, Services,
};

mod ask;
mod control;
mod effects;
mod fail_open;
mod log;
mod mesh;
mod pool;
mod query;
mod send;
mod shutdown;
mod temp;
mod upgrade;

pub use fail_open::FAIL_OPEN_WARN_EVERY;

const TARGET: &str = "rustworld::core";
const UPGRADE_TARGET: &str = "rustworld::upgrade";
/// Target of everything about posting IRC log lines: the IRC sink never forwards it, so no feedback loop.
const LOG_TARGET: &str = "rustworld::log";
const MESH_TARGET: &str = "rustworld::mesh";

/// How long a submission waits for room in a full mesh command queue.
pub const SUBMIT_WAIT: Duration = Duration::from_secs(1);
/// How long the core waits for the backend's reply to `MeshCommand::NewSession`.
pub const NEW_SESSION_TIMEOUT: Duration = Duration::from_secs(5);
/// After a send or `NewSession` time-out, how long every mesh command is `try_send` only.
pub const MESH_COOLDOWN: Duration = Duration::from_secs(2);
/// Total time one loop iteration may spend waiting for room in the mesh command queue.
pub const SEND_BUDGET: Duration = Duration::from_secs(1);
/// At most this many pool users' session requests (`MeshCommand::NewSession`) are in flight at once; the rest wait
/// their turn, so a large batch never fills the mesh command queue.
pub const POOL_SESSIONS_IN_FLIGHT: usize = 64;
/// How long shutdown waits for modules to stop.
pub const SHUTDOWN_WAIT: Duration = Duration::from_secs(3);
/// How long [`CoreHandle::freeze`] waits, in total, for the modules' `save_state` answers.
pub const FREEZE_SAVE_TIMEOUT: Duration = Duration::from_secs(2);
/// Interval of the housekeeping tick ([`ModuleHost::reap`]).
const TICK: Duration = Duration::from_secs(1);
/// Capacity of the control channel from [`CoreHandle`]s.
const CONTROL_QUEUE: usize = 64;
/// At most this many presence actions await their outcome; the oldest are forgotten beyond it.
const MAX_PENDING: usize = 65_536;
/// Capacity of the IRC log line queue from [`CoreHandle::post_log_line`].
const LOG_POST_QUEUE: usize = 64;
/// At most this many IRC log lines await their (swallowed) outcome; the oldest are forgotten beyond it.
const MAX_LOG_PENDING: usize = 1024;

/// The core actor's constructor.
pub struct Core;

impl Core {
    /// Spawns the core task, loads every enabled module of `cfg` in config order and returns its handle. Must be
    /// called within a tokio runtime.
    pub fn start(
        cfg: LoadedConfig,
        mesh: MeshHandle,
        registry: Registry,
        services: Services,
    ) -> CoreHandle {
        Self::spawn(cfg, mesh, registry, services, None)
    }

    /// As [`Core::start`], continuing from the state a frozen core handed over (see [`crate::actor`], Freeze and
    /// restore). A module of the blob that is not enabled in `cfg` is ignored with a WARN.
    pub fn start_restored(
        cfg: LoadedConfig,
        mesh: MeshHandle,
        registry: Registry,
        services: Services,
        blob: CoreHandoverBlob,
    ) -> CoreHandle {
        Self::spawn(cfg, mesh, registry, services, Some(blob))
    }

    fn spawn(
        cfg: LoadedConfig,
        mesh: MeshHandle,
        registry: Registry,
        services: Services,
        blob: Option<CoreHandoverBlob>,
    ) -> CoreHandle {
        let (control_tx, control_rx) = mpsc::channel(CONTROL_QUEUE);
        let (shutdown_tx, shutdown_rx) = mpsc::channel(8);
        let (log_post_tx, log_post_rx) = mpsc::channel(LOG_POST_QUEUE);
        let (stopped_tx, stopped_rx) = watch::channel(false);
        let stop_error = Arc::new(std::sync::Mutex::new(None));
        let shared = Arc::new(RwLock::new(SharedConfig {
            path: services.config_path.clone(),
            base_dir: cfg.base_dir.clone(),
            entries: cfg.core.module.clone(),
            databases: cfg.core.database.clone(),
        }));
        let handle = CoreHandle {
            control: control_tx,
            log_posts: log_post_tx,
            shutdown: shutdown_tx,
            stopped: stopped_rx,
            stop_error: Arc::clone(&stop_error),
            log: services.log.clone(),
            config: Arc::clone(&shared),
            on_rehash: services.on_rehash.clone(),
        };

        let state = Arc::new(State::new());
        let snapshot = Arc::new(RwLock::new(Arc::clone(&state)));
        let shared_seq = Arc::new(RwLock::new(None));
        // Ids continue from the blob, so every new id is greater than any the frozen core handed out.
        let first_id = blob.as_ref().map_or(1, |b| b.action_seq.max(1));
        let action_seq = Arc::new(AtomicU64::new(first_id));
        let mut host = ModuleHost::new(HostDeps {
            registry,
            member_name: mesh.member_name.clone(),
            log: services.log.clone(),
            db: services.db.clone(),
            notify: services.notify.clone(),
            audit: services.audit.clone(),
            snapshot: Arc::clone(&snapshot),
            seq: Arc::clone(&shared_seq),
            action_seq: Arc::clone(&action_seq),
            clock: services.clock,
        });
        host.set_metrics(services.metrics.clone());
        host.set_channel_service(cfg.core.member.channel_service.clone());
        host.set_log_posts(handle.log_posts.clone());
        // The network size is read from the latest live state when scraped, not tracked on every update.
        let sized = Arc::clone(&snapshot);
        services.metrics.set_network_source(move || {
            let state = Arc::clone(
                &sized
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            crate::query::network_size(&state)
        });
        let actor = Actor {
            member: mesh.member_name,
            updates: mesh.updates,
            commands: mesh.commands,
            host,
            presence: PresenceRouter::new(mesh.member_id),
            snapshot,
            shared_seq,
            state,
            seq: None,
            final_frontier: None,
            linked: false,
            ready: false,
            started: Instant::now(),
            action_seq,
            presence_pending: BTreeMap::new(),
            log_pending: BTreeSet::new(),
            waiters: BTreeMap::new(),
            askers: BTreeMap::new(),
            log: services.log,
            routes: services.routes,
            config: shared,
            handle: handle.clone(),
            stopping: None,
            stopped: stopped_tx,
            stop_error,
            mesh_busy_until: None,
            send_deadline: Instant::now() + SEND_BUDGET,
            frozen_timers: Vec::new(),
            orphans: Vec::new(),
            temps: TempUsers::default(),
            pools: pool::Pools::default(),
            fail_open_warnings: FailOpenWarnings::default(),
            metrics: services.metrics,
            action_kinds: BTreeMap::new(),
            ever_linked: false,
        };
        tokio::spawn(actor.run(cfg.modules, blob, control_rx, shutdown_rx, log_post_rx));
        handle
    }
}

/// An ongoing shutdown.
struct Stopping {
    reason: String,
    /// Set when the core stops because its last running module failed: the daemon exits with this error.
    error: Option<String>,
    deadline: Instant,
    replies: Vec<oneshot::Sender<()>>,
}

/// One input of the actor loop.
enum Input {
    Shutdown(ShutdownRequest),
    Mesh(Option<MeshUpdate>),
    Host(crate::ctx::HostRequest),
    Control(Control),
    LogPost(LogPost),
    /// The wait of a temporary pseudo-user for the state may have ended.
    TempTimeout,
    /// The wait of a pool user for the state may have ended.
    PoolTimeout,
    /// The reply to a pool user's session request.
    PoolSession(pool::SessionReply),
    Tick,
}

struct Actor {
    member: String,
    updates: mpsc::Receiver<MeshUpdate>,
    commands: mpsc::Sender<MeshCommand>,
    host: ModuleHost,
    presence: PresenceRouter,
    /// Latest live state, shared with every `Ctx`.
    snapshot: Arc<RwLock<Arc<State>>>,
    /// Sequence number of `snapshot`, shared with the host (recovery `Resync`s), updated with it.
    shared_seq: Arc<RwLock<Option<StateSeq>>>,
    /// Latest live state (the actor's own copy).
    state: Arc<State>,
    /// Sequence number of `state`; `None` before the first one.
    seq: Option<StateSeq>,
    /// The latest final frontier the backend reported. Diagnostic only.
    final_frontier: Option<Stamp>,
    linked: bool,
    ready: bool,
    started: Instant,
    /// Action id allocator shared with every module.
    action_seq: Arc<AtomicU64>,
    /// Presence actions awaiting their outcome.
    presence_pending: BTreeMap<ActionId, (String, PresenceAction)>,
    /// IRC log lines awaiting their outcome, which is swallowed.
    log_pending: BTreeSet<ActionId>,
    /// `submit_wait` replies awaiting their outcome.
    waiters: BTreeMap<ActionId, oneshot::Sender<Outcome>>,
    /// Open questions (`HostEffect::Ask`): where their outcome and answers go.
    askers: BTreeMap<ActionId, ask::Asker>,
    log: Option<LogHandle>,
    routes: Option<Arc<dyn RouteRegistrar>>,
    config: Arc<RwLock<SharedConfig>>,
    /// For work spawned off the actor (module-requested rehash).
    handle: CoreHandle,
    stopping: Option<Stopping>,
    stopped: watch::Sender<bool>,
    /// Shared with [`CoreHandle::stop_error`].
    stop_error: Arc<std::sync::Mutex<Option<String>>>,
    /// Mesh backpressure cooldown: until then every mesh command is `try_send` only.
    mesh_busy_until: Option<Instant>,
    /// End of the current loop iteration's [`SEND_BUDGET`].
    send_deadline: Instant,
    /// While frozen: the timers stopped by the freeze, re-armed on thaw.
    frozen_timers: Vec<TimerBlob>,
    /// Restored pseudo-users without a module, quit on the first `Ready` (see the module docs).
    orphans: Vec<(String, SessionId)>,
    /// Active temporary pseudo-users.
    temps: TempUsers,
    /// Modules' user pools.
    pools: pool::Pools,
    /// Rate limit of the fail-open warnings for checks a module could not take.
    fail_open_warnings: FailOpenWarnings,
    /// The process's metrics.
    metrics: Metrics,
    /// The kind of each action sent to the mesh whose outcome is still to come, for the outcome counters; the oldest
    /// are forgotten past [`MAX_PENDING`].
    action_kinds: BTreeMap<ActionId, &'static str>,
    /// The mesh link was up before in this process (a later link counts as a relink).
    ever_linked: bool,
}

/// How the frozen loop ended.
enum Thawed {
    /// Back to the delivery loop.
    Resume,
    /// The task ends (`shutdown_frozen`).
    Exit,
}

impl Actor {
    async fn run(
        mut self,
        modules: Vec<(ModuleEntry, toml::Table)>,
        blob: Option<CoreHandoverBlob>,
        mut control: mpsc::Receiver<Control>,
        mut shutdown: mpsc::Receiver<ShutdownRequest>,
        mut log_posts: mpsc::Receiver<LogPost>,
    ) {
        match blob {
            None => {
                for (entry, table) in &modules {
                    self.reset_send_budget();
                    if let Err(e) = self.load(entry, table).await {
                        tracing::error!(target: TARGET, instance = %entry.instance, "module {} not loaded: {e}", entry.instance);
                    }
                }
            }
            Some(blob) => self.restore(&modules, blob).await,
        }
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut mesh_open = true;
        loop {
            let temp_deadline = self.temps.next_deadline();
            let pool_deadline = self.pools.next_deadline();
            let input = tokio::select! {
                biased;
                Some(req) = shutdown.recv() => Input::Shutdown(req),
                update = self.updates.recv(), if mesh_open => Input::Mesh(update),
                Some(req) = self.host.requests().recv() => Input::Host(req),
                Some(c) = control.recv() => Input::Control(c),
                Some(post) = log_posts.recv() => Input::LogPost(post),
                Some(reply) = self.pools.sessions.next(), if !self.pools.sessions.is_empty() => {
                    Input::PoolSession(reply)
                }
                () = tokio::time::sleep_until(temp_deadline.unwrap_or_else(Instant::now)),
                    if temp_deadline.is_some() => Input::TempTimeout,
                () = tokio::time::sleep_until(pool_deadline.unwrap_or_else(Instant::now)),
                    if pool_deadline.is_some() => Input::PoolTimeout,
                _ = tick.tick() => Input::Tick,
            };
            self.reset_send_budget();
            match input {
                Input::Shutdown(req) => {
                    let effects = self.begin_shutdown(req.reason, req.reply);
                    self.apply(effects).await;
                }
                Input::Mesh(Some(update)) => self.on_update(update).await,
                Input::Mesh(None) => {
                    mesh_open = false;
                    tracing::error!(target: MESH_TARGET, "mesh backend closed its update channel");
                    let effects = self.begin_shutdown("mesh backend gone".to_owned(), None);
                    self.apply(effects).await;
                }
                Input::Host(req) => {
                    let effect = self.host.handle_request(req);
                    let mut effects: Vec<HostEffect> = effect.into_iter().collect();
                    effects.extend(self.host.take_effects());
                    self.apply(effects).await;
                }
                Input::Control(Control::Freeze(reply)) => match self.freeze().await {
                    Ok(blob) => {
                        let _ = reply.send(Ok(blob));
                        if let Thawed::Exit = self.frozen(&mut control, &mut shutdown).await {
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                },
                Input::Control(c) => self.on_control(c).await,
                Input::LogPost(post) => self.post_log_line(post),
                Input::TempTimeout => {
                    for a in self.temps.expired(Instant::now()) {
                        let reason =
                            format!("not in the state within {}s", TEMP_LAND_TIMEOUT.as_secs());
                        self.abort_temp(a, Some(reason)).await;
                    }
                    let effects = self.host.take_effects();
                    self.apply(effects).await;
                }
                Input::PoolTimeout => {
                    self.expire_pools(Instant::now());
                    let effects = self.host.take_effects();
                    self.apply(effects).await;
                }
                Input::PoolSession(reply) => {
                    self.pool_session(reply).await;
                    let effects = self.host.take_effects();
                    self.apply(effects).await;
                }
                Input::Tick => {
                    let effects = self.host.reap();
                    self.apply(effects).await;
                    self.waiters.retain(|_, tx| !tx.is_closed());
                    self.close_gone_asks().await;
                }
            }
            self.drain_quits();
            self.request_pool_sessions();
            let effects = self.host.take_effects();
            if !effects.is_empty() {
                self.apply(effects).await;
            }
            self.sync_core_pending();
            if self.shutdown_done() {
                self.finish_shutdown().await;
                return;
            }
        }
    }
}
