//! Module host: loads, runs and isolates module instances.
//!
//! Each instance runs as its own tokio task behind a bounded inbox, so a slow, stuck or panicking module can hurt only
//! itself: the core keeps delivering to everyone else, and the host unloads or marks the offender instead of waiting
//! for it. The host is plain synchronous state owned by the core actor ([`crate::actor`]); it never touches the mesh,
//! the API router or the presence tables, and instead returns [`HostEffect`]s for the actor to apply.
//!
//! # Never await a module inbox
//!
//! RustWorld is a member of the ircu3 mesh and counts in every member's watermark: final history advances only as fast
//! as the slowest member acknowledges it. If the core task stalled waiting on a slow module, finality would stall
//! **network-wide**. So the [`ModuleHost`], owned by the core actor task, never awaits a module:
//!
//! - every delivery is a `try_send` into the module's bounded inbox; a full inbox counts a drop instead of waiting,
//!   and an inbox that stays full for [`OVERFLOW_GRACE`] gets its module unloaded (`"inbox overflow"`). A module
//!   that falls behind is resynced (see below);
//! - every method is synchronous; work that must wait (timers, the 2 s shutdown grace, LISTEN bridges) runs on small
//!   spawned tasks that only ever `try_send` into an inbox themselves;
//! - module panics are noticed by polling finished `JoinHandle`s in [`ModuleHost::reap`], never by joining.
//!
//! # What the actor must call
//!
//! - [`ModuleHost::reap`] **at least once per second**: it notices ended tasks (panic, `init` failure, end of a
//!   graceful stop) and inboxes that stayed full while nothing was delivered to them.
//! - [`ModuleHost::take_effects`] **after each batch of deliveries** (one or more [`ModuleHost::deliver`] or
//!   [`ModuleHost::deliver_to`] calls) and after each [`ModuleHost::handle_request`]: a delivery that finds an inbox
//!   full past [`OVERFLOW_GRACE`] unloads that module at once and queues the teardown effects there.
//!
//! # Falling behind: stale modules are resynced
//!
//! Every event has a class (defined in the private `host/resync.rs`):
//!
//! - **delta**: every event from `derive_live`; it changes the module's view of the network;
//! - **signal**: `Ready` and `LinkLost`; the module's idea of the link;
//! - `Resync`: a reset to its snapshot (from a mesh `Snapshot`, or core-internal for recovery, below);
//! - **directed**: `Message`, `RegCheck`, `RegCheckDone`, `ActionOutcome`, `PacedDone`, `TempDone`, `Timer`,
//!   `DbNotify`, `LogRecord`, `Custom`, and `Shutdown` (which [`ModuleHost::unload`] sends directly); not part of the
//!   view;
//! - **pool**: `PoolUser`, the module's view of its user pool.
//!
//! A lost delta, signal, `Resync` or pool event would leave the module wrong for good (about the network, the link or
//! its pool). So the drop marks the module **stale**:
//!
//! - while stale, no delta, signal, `Resync` or pool event is offered to it (applied on an inconsistent base they would only make
//!   it worse); they are skipped, counted in [`ModuleStatus::skipped`] and not in [`ModuleStatus::dropped`]. The
//!   latest signal lost or skipped is kept as the slot's **pending signal**. Directed events are still offered (and,
//!   if they do not fit, counted in `dropped` and lost, without making the module stale; a `Timer` alone waits for
//!   room instead, in its own task);
//! - as soon as its inbox has room for both the `Resync` and the pending signal (if any), checked at the start of
//!   every [`ModuleHost::deliver`] and [`ModuleHost::deliver_to`] call and in [`ModuleHost::reap`], it receives
//!   [`NetEvent::Resync`] carrying the **current** snapshot ([`HostDeps::snapshot`]) and its sequence number
//!   ([`HostDeps::seq`]), immediately followed by the pending signal, and is no longer stale
//!   ([`ModuleStatus::resyncs`] counts these recoveries). Without room for both it stays stale and the next check
//!   retries; the two are never split. They are queued behind whatever is already in the inbox: the module handles
//!   those first, then rebuilds its view from the snapshot. If it missed pool events (lost or skipped), one
//!   [`crate::PoolEvent::Resync`] follows, reserved with the other two: its landed pool users as the core holds them
//!   then, and the refusals it missed;
//! - deltas whose sequence number is at or before that `Resync`'s (the rest of the batch of the state being delivered
//!   when the module recovered) are already part of the snapshot and are skipped too; deltas with a greater number are
//!   delivered and apply on top of it. Why comparing sequence numbers is safe is explained in the docs of
//!   `host/resync.rs`.
//!
//! Staleness does not exempt a module from the [`OVERFLOW_GRACE`] rule: a module whose inbox stays full for 5 s is
//! unloaded, stale or not. A module with `dropped > 0` lost a directed event, or has been or will be resynced.
//!
//! `LogRecord`s are the exception among directed events: they are forwarded by the log subscription's own task, only
//! while the inbox keeps a reserve free for everything else (a quarter of the inbox, at least 8 slots), and one that
//! does not get in is counted in [`ModuleStatus::log_dropped`], not `dropped`.
//!
//! # Life cycle
//!
//! A loaded instance is [`ModuleState::Running`]. An explicit [`ModuleHost::unload`] (also through
//! [`ModuleHost::reload`] and [`ModuleHost::shutdown_all`]) sends `Shutdown` and moves it to
//! [`ModuleState::Stopping`] while it says goodbye; it becomes [`ModuleState::Unloaded`] once [`ModuleHost::reap`]
//! sees its task end (by itself or aborted after [`SHUTDOWN_GRACE`]). A forced teardown skips `Stopping`: a panic or
//! failed `init` makes it [`ModuleState::Failed`], an inbox overflow [`ModuleState::Unloaded`] (its task aborted).
//!
//! # Requests
//!
//! Every module's [`Ctx`] sends [`HostRequest`]s on one shared queue (capacity [`HOST_QUEUE`]). The actor drains
//! [`ModuleHost::requests`] and passes each request to [`ModuleHost::handle_request`], acting on the returned
//! [`HostEffect`] (the host owns neither the mesh, the API router nor the presence tables).
//!
//! Each load gets a new **generation**, carried by its `Ctx` on every request. A request whose `(instance,
//! generation)` is not the instance's current load is dropped (logged at DEBUG), so a stale `Ctx` can never act for
//! a reloaded successor; dropping it drops its reply sender or call envelope too, and the caller gets an error.
//! Only a `Running` instance is served, except that a `Stopping` one may still submit goodbye `Message`s from the
//! server or its own pseudo-user, and quit its pool users. Those stay its own until its task has ended; the core
//! then quits the ones left ([`HostEffect::ForgetPool`]).
//!
//! # Paced submission
//!
//! [`Ctx::submit_paced`] sends a whole batch as one `SubmitPaced` request. The host keeps each load's batches in its
//! paced queues (the private `host/paced.rs`) and sends at most `per_interval` actions of a batch per `interval`: the
//! first round when the request arrives, then one round per `PacedTick` from a small pacing task that sleeps on a
//! `tokio::time` interval and only sends into the request queue, so the host never waits. Every action sent this way
//! takes the path of a plain submit (host scope re-check, sent under the `ActionId` `Ctx` allocated for it, outcome
//! as `ActionOutcome`), except that a refusal here is delivered as its `ActionOutcome` and the batch goes on.
//! `NetEvent::PacedDone` reports the end of a batch. A load may have at most [`crate::ctx::MAX_PACED_QUEUED`] paced
//! actions queued. Teardown (unload, reload, `Stopping`, failure) drops the load's batches and aborts their pacing
//! tasks; ticks of a stale generation are dropped like any stale request.
//!
//! # Reload-config
//!
//! [`ModuleHost::reload_config`] reaches the module task through a small **internal control channel** alongside the
//! inbox (not a reserved `NetEvent`, which a module could forge with `publish`). The task polls it first (`biased`
//! select) and calls [`Module::reload_config`] in place, between two deliveries.
//!
//! # Handover
//!
//! For a hot upgrade (see [`crate::handover`]) the same channel carries a save-state request:
//! [`ModuleHost::save_states`] raises the module's **paused** flag (a `watch<bool>` per module) and asks every
//! running module for [`Module::save_state`]; the task answers between two deliveries and then, while the flag is up,
//! handles nothing but internal requests, so the saved state is the last state it had. [`ModuleHost::resume_all`]
//! lowers the flags. A flag, not a `Resume` message on the bounded control channel, so resuming cannot fail: a full
//! channel could otherwise leave a module paused for good after a thaw.
//!
//! [`ModuleHost::take_timers`] stops the pending timers and returns their wall-clock deadlines;
//! [`ModuleHost::import_timers`] re-arms them on thaw. In the new process [`ModuleHost::load_restored`] calls
//! [`Module::restore_state`] before the task (and so `init`) starts and re-arms the module's handed-over timers only
//! if that restore succeeded or the module had no state to restore (timers follow a successful restore or a
//! no-state module). Its `Ctx` hands out timer ids past the handed-over ones.
//!
//! [`Ctx`]: crate::ctx::Ctx
//! [`Ctx::submit_paced`]: crate::ctx::Ctx::submit_paced
//! [`Module::reload_config`]: crate::module::Module::reload_config
//! [`Module::restore_state`]: crate::module::Module::restore_state
//! [`Module::save_state`]: crate::module::Module::save_state
//! [`ModuleState::Failed`]: crate::module::ModuleState::Failed
//! [`ModuleState::Running`]: crate::module::ModuleState::Running
//! [`ModuleState::Stopping`]: crate::module::ModuleState::Stopping
//! [`ModuleState::Unloaded`]: crate::module::ModuleState::Unloaded
//! [`ModuleStatus::dropped`]: crate::module::ModuleStatus::dropped
//! [`ModuleStatus::log_dropped`]: crate::module::ModuleStatus::log_dropped
//! [`ModuleStatus::resyncs`]: crate::module::ModuleStatus::resyncs
//! [`ModuleStatus::skipped`]: crate::module::ModuleStatus::skipped
//! [`NetEvent::Resync`]: crate::event::NetEvent::Resync

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use rustworld_db::{DbRegistry, NotifyHub};
use rustworld_log::{LogHandle, LogSubscriber};
use rustworld_mesh::{Action, ActionId, Outcome, SessionId, State};
use rustworld_metrics::Metrics;
use tokio::sync::{mpsc, oneshot};

use crate::audit::AuditLog;
use crate::ctx::HostRequest;
use crate::event::StateSeq;
use crate::handle::CoreStatus;
use crate::handover::WallClock;
use crate::module::{ModuleError, Registry};
use crate::query::NetCache;
use crate::scope::Scope;

use slot::Slot;
use task::read_snapshot;

mod delivery;
mod handover;
mod lifecycle;
mod needs;
mod paced;
mod reload;
mod requests;
mod resync;
mod slot;
mod status;
mod task;

pub use paced::PacedQueues;

/// Capacity of the shared host request queue.
pub const HOST_QUEUE: usize = 4096;
/// How long an inbox may stay full before its module is unloaded.
pub const OVERFLOW_GRACE: Duration = Duration::from_secs(5);
/// How long an unloaded module's task may run after `Shutdown` before it is aborted.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// At most this many submitted actions await their outcome; the oldest are forgotten beyond it.
const MAX_PENDING_OUTCOMES: usize = 65_536;
/// Capacity of a module's LISTEN/NOTIFY bridge.
const NOTIFY_BRIDGE_CAP: usize = 256;
/// Capacity of a module's internal control channel.
const INTERNAL_CAP: usize = 8;

const TARGET: &str = "rustworld::host";
const UPGRADE_TARGET: &str = "rustworld::upgrade";

/// A module's answer to a save-state request: `save_state`'s result.
pub type SavedState = Option<(u32, Vec<u8>)>;

/// A save-state request sent by [`ModuleHost::save_states`], awaiting the module's answer.
#[derive(Debug)]
pub struct PendingSave {
    /// The instance.
    pub instance: String,
    /// Its factory kind.
    pub kind: String,
    /// The answer; dropped if the task ended before answering.
    pub reply: oneshot::Receiver<SavedState>,
}

/// What the host is built from.
pub struct HostDeps {
    /// Module factories.
    pub registry: Registry,
    /// This member's server name.
    pub member_name: String,
    /// The logger, if installed. The host takes its [`LogSubscriber`] (take-once): modules subscribe only to their
    /// own records, through [`Ctx::subscribe_log`](crate::Ctx::subscribe_log).
    pub log: Option<LogHandle>,
    /// The database registry, if any database is configured.
    pub db: Option<DbRegistry>,
    /// The LISTEN/NOTIFY hub, if any database is configured.
    pub notify: Option<NotifyHub>,
    /// The shared audit log's database side, if `[audit]` is configured.
    pub audit: Option<AuditLog>,
    /// Latest live state, shared with every `Ctx`; the actor replaces the `Arc`.
    pub snapshot: Arc<RwLock<Arc<State>>>,
    /// Sequence number of [`Self::snapshot`], updated together with it by the actor; a recovery `Resync` carries it,
    /// and the deltas at or before it are skipped (see the module docs).
    pub seq: Arc<RwLock<Option<StateSeq>>>,
    /// Action id allocator shared by every module.
    pub action_seq: Arc<AtomicU64>,
    /// Wall clock for timer deadlines (handed over as unix milliseconds); [`crate::SystemWallClock`] in production.
    pub clock: Arc<dyn WallClock>,
}

/// Errors of host operations.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// No factory is registered under this kind.
    #[error("unknown module kind `{0}`")]
    UnknownKind(String),
    /// The instance is already running.
    #[error("module `{0}` is already loaded")]
    AlreadyLoaded(String),
    /// The instance is not loaded (or not running, where that is required).
    #[error("module `{0}` is not loaded")]
    NotLoaded(String),
    /// The configured inbox capacity is zero.
    #[error("module `{0}`: inbox capacity must be at least 1")]
    InvalidInbox(String),
    /// The factory refused the module's config.
    #[error("module `{instance}`: {source}")]
    Factory {
        /// The instance.
        instance: String,
        /// The factory's error.
        #[source]
        source: ModuleError,
    },
    /// The module's internal control channel is full.
    #[error("module `{0}` is busy")]
    Busy(String),
    /// The module's manifest or its settings cannot be used (e.g. `presence = pseudo` without scope `pseudo`, or a
    /// database of its own without a database registry).
    #[error("{0}")]
    Config(String),
}

/// What the actor must do after a host call. The host owns neither the mesh, the API router nor the presence tables.
#[derive(Debug)]
pub enum HostEffect {
    /// Forward this (already scope-checked) submission to the mesh. Its outcome goes to **exactly one** place:
    ///
    /// - `reply` is `Some` (`submit_wait`): the actor sends the outcome on `reply` **only**, and does not deliver a
    ///   `NetEvent::ActionOutcome` for it (the host would drop one anyway);
    /// - `reply` is `None`: the actor delivers `NetEvent::ActionOutcome { id, .. }` through [`ModuleHost::deliver`],
    ///   which routes it to the submitting load only (never to a later load of the same instance).
    Submit {
        /// The submitting instance.
        instance: String,
        /// The action id.
        id: ActionId,
        /// The action.
        action: Action,
        /// Where to send the outcome (`submit_wait`); see above.
        reply: Option<oneshot::Sender<Outcome>>,
    },
    /// Forward this (already scope-checked) question to the mesh; its outcome and answers go to `replies` only.
    Ask {
        /// The asking instance.
        instance: String,
        /// The action id.
        id: ActionId,
        /// The action.
        action: Action,
        /// Where its outcome and answers go.
        replies: mpsc::Sender<crate::ctx::AskReply>,
    },
    /// Quit the module's pseudo-user.
    QuitPseudo {
        /// The pseudo-user.
        session: SessionId,
        /// Quit reason.
        reason: String,
    },
    /// Mount the module's routes under `/api/<instance>/`.
    MountRoutes(String, axum::Router),
    /// Unmount the module's routes.
    UnmountRoutes(String),
    /// The instance stopped running (unloaded or failed): drop its stealth names and other presence entries.
    Unloaded(String),
    /// Shut the core down (core control), with this reason.
    Shutdown(String),
    /// Reload the core config, logging config and every module's config file; answer on the sender.
    Rehash(oneshot::Sender<Result<(), String>>),
    /// Re-read this instance's config file and apply it with its `reload_config`; the result is logged.
    ReloadConfig(String),
    /// Answer the core status (core control) on the sender; only the actor knows the link state and state sequence number.
    Status(oneshot::Sender<CoreStatus>),
    /// Run a temporary pseudo-user for the instance (see [`crate::temp_pseudo`]), with its grant.
    SendAsTemp {
        /// The requesting instance.
        instance: String,
        /// Its granted scopes, for the scope check of the core's messages.
        granted: BTreeSet<Scope>,
        /// The request.
        request: crate::temp_pseudo::TempRequest,
    },
    /// Introduce a batch of pool users for the instance (see [`crate::pool`]).
    SpawnUsers {
        /// The requesting instance.
        instance: String,
        /// The checked batch, with its reservation.
        request: crate::pool::SpawnRequest,
    },
    /// The instance's load is gone for good (its task ended after `Shutdown`, or it was torn down by force) and it
    /// has pool users or reservations: forget its user pool and quit every user of it as the core.
    ForgetPool(String),
    /// Quit landed pool users of the instance as the core.
    QuitPoolUser {
        /// The owning instance.
        instance: String,
        /// The pool users.
        sessions: Vec<SessionId>,
        /// Quit reason.
        reason: String,
    },
}

/// Runs module instances, each on its own task with a bounded inbox. Owned by the core actor task.
pub struct ModuleHost {
    registry: Registry,
    member_name: String,
    /// The logger's live control, if installed. Handed to a module's `Ctx` only with the control grant; every module
    /// gets its read-only level view instead.
    log: Option<LogHandle>,
    /// Subscribes each module to its own log records; `None` without a logger (or if it was taken already).
    log_subscriber: Option<LogSubscriber>,
    /// Where the lines of modules' log channels go to be posted (the core actor's log post queue); without it no log
    /// channel is added.
    log_posts: Option<mpsc::Sender<crate::handle::LogPost>>,
    db: Option<DbRegistry>,
    notify: Option<NotifyHub>,
    audit: Option<AuditLog>,
    snapshot: Arc<RwLock<Arc<State>>>,
    /// The network index of `snapshot`'s state, shared with every `Ctx` and built lazily by them ([`Ctx::net`]).
    net_cache: Arc<NetCache>,
    /// Temporary pseudo-user state shared with every `Ctx`; the core keeps its presence names up to date.
    temp: Arc<crate::temp_pseudo::TempShared>,
    /// User pool state shared with every `Ctx`; the core keeps the link and the landed pool users up to date.
    pool: Arc<crate::pool::PoolShared>,
    seq: Arc<RwLock<Option<StateSeq>>>,
    action_seq: Arc<AtomicU64>,
    /// Wall clock for timer deadlines.
    clock: Arc<dyn WallClock>,
    /// The process's metrics: each load gets its own module families; loads, failures and deliveries are counted.
    metrics: Metrics,
    /// `[member] channel_service`, handed to every `Ctx`.
    channel_service: Option<String>,
    req_tx: mpsc::Sender<HostRequest>,
    req_rx: mpsc::Receiver<HostRequest>,
    /// In load order; unloaded and failed instances stay listed.
    slots: Vec<Slot>,
    /// Submitted action (without a reply) → submitting instance and load generation, until its outcome is delivered.
    submitters: BTreeMap<ActionId, (String, u64)>,
    next_subscriber: u64,
    /// The next load generation; increases for every load across the host.
    next_generation: u64,
    /// Effects of deliveries (overflow unloads), for [`Self::take_effects`].
    pending_effects: Vec<HostEffect>,
}

impl std::fmt::Debug for ModuleHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModuleHost")
            .field("member_name", &self.member_name)
            .field(
                "instances",
                &self.slots.iter().map(|s| &s.instance).collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl ModuleHost {
    /// A host with no module loaded.
    pub fn new(deps: HostDeps) -> ModuleHost {
        let (req_tx, req_rx) = mpsc::channel(HOST_QUEUE);
        let log_subscriber = deps.log.as_ref().and_then(|log| {
            let subscriber = log.take_subscriber();
            if subscriber.is_none() {
                tracing::warn!(target: TARGET, "log subscriber already taken; module log subscriptions unavailable");
            }
            subscriber
        });
        ModuleHost {
            registry: deps.registry,
            member_name: deps.member_name,
            log: deps.log,
            log_subscriber,
            log_posts: None,
            db: deps.db,
            audit: deps.audit,
            notify: deps.notify,
            snapshot: deps.snapshot,
            net_cache: Arc::new(NetCache::new()),
            temp: Arc::default(),
            pool: Arc::default(),
            seq: deps.seq,
            action_seq: deps.action_seq,
            clock: deps.clock,
            metrics: Metrics::default(),
            channel_service: None,
            req_tx,
            req_rx,
            slots: Vec::new(),
            submitters: BTreeMap::new(),
            next_subscriber: 1,
            next_generation: 1,
            pending_effects: Vec::new(),
        }
    }

    /// Records into `metrics` from now on (the host starts with a registry of its own, which nothing scrapes).
    pub fn set_metrics(&mut self, metrics: Metrics) {
        self.metrics = metrics;
    }

    /// Hands `server` to the modules loaded from now on as the channel service ([`Ctx::account_id`]).
    ///
    /// [`Ctx::account_id`]: crate::Ctx::account_id
    pub fn set_channel_service(&mut self, server: Option<String>) {
        self.channel_service = server;
    }

    /// Posts the lines of modules' log channels to `posts` from now on (the core actor's log post queue).
    pub(crate) fn set_log_posts(&mut self, posts: mpsc::Sender<crate::handle::LogPost>) {
        self.log_posts = Some(posts);
    }

    /// The user pool state shared with every `Ctx`, for the core's pool trackers.
    pub(crate) fn pool_handle(&self) -> Arc<crate::pool::PoolShared> {
        Arc::clone(&self.pool)
    }

    /// The entry `instance` was last loaded from, with its file's settings.
    pub(crate) fn loaded_entry(&self, instance: &str) -> Option<&crate::config::ModuleEntry> {
        self.slots
            .iter()
            .find(|s| s.instance == instance)
            .map(|s| &s.entry)
    }

    /// Effects queued by deliveries since the last call: the teardown of a module unloaded because a delivery found
    /// its inbox full past [`OVERFLOW_GRACE`]. Call after each [`Self::deliver`], [`Self::deliver_to`] and
    /// [`Self::handle_request`].
    pub fn take_effects(&mut self) -> Vec<HostEffect> {
        std::mem::take(&mut self.pending_effects)
    }

    /// The shared queue of requests from every module's `Ctx`; drain it and pass each to [`Self::handle_request`].
    pub fn requests(&mut self) -> &mut mpsc::Receiver<HostRequest> {
        &mut self.req_rx
    }

    fn index(&self, instance: &str) -> Option<usize> {
        self.slots.iter().position(|s| s.instance == instance)
    }

    fn running_index(&self, instance: &str) -> Option<usize> {
        self.slots
            .iter()
            .position(|s| s.instance == instance && s.running())
    }

    fn running_mut(&mut self, instance: &str) -> Option<&mut Slot> {
        let idx = self.running_index(instance)?;
        Some(&mut self.slots[idx])
    }

    fn current_snapshot(&self) -> Arc<State> {
        read_snapshot(&self.snapshot)
    }
}

impl Drop for ModuleHost {
    fn drop(&mut self) {
        for slot in &mut self.slots {
            for timer in slot.timers.values() {
                timer.task.abort();
            }
            if let Some(bridge) = &slot.bridge {
                bridge.task.abort();
            }
            slot.paced.close();
            if let Some(log) = &slot.log {
                log.task.abort();
            }
            slot.log_channels.clear();
            if let Some(task) = &slot.task {
                task.abort();
            }
        }
    }
}
