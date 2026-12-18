//! Module context: submit actions, timers, databases, logging, the audit log and core control.
//!
//! A [`Ctx`] talks to the module host only through a bounded `mpsc` channel of [`HostRequest`]s and never blocks on
//! it: every request is sent with `try_send`. `submit` and `set_timer` report a full queue as [`SubmitError::Busy`]
//! and a closed one as [`SubmitError::Gone`]. The other fire-and-forget requests log a WARN on `rustworld::host` when
//! they could not be queued: `cancel_timer` and `listen` then return `false`, `publish` returns nothing, and the
//! receiver `call` returns errors.
//!
//! [`Ctx::submit_paced`] queues a whole batch of actions that the host then sends a few at a time (see
//! [`crate::host`], "Paced submission"), so a mass operation neither floods the host queue nor the network.

use std::any::Any;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use rustworld_db::DbRegistry;
use rustworld_log::{LogHandle, LogLevels};
use rustworld_mesh::{ActionId, SessionId, State};
use tokio::sync::mpsc;

use crate::audit::AuditLog;
use crate::host::PacedQueues;
use crate::metrics::ModuleMetrics;
use crate::pool::PoolShared;
use crate::query::NetCache;
use crate::scope::{Scope, ScopeError};
use crate::temp_pseudo::TempShared;

mod account;
mod ask;
mod audit;
mod call;
mod control;
mod db;
mod isuser;
mod log;
mod message;
mod net;
mod pool;
mod request;
mod submit;
mod temp;
#[cfg(any(test, feature = "testkit"))]
mod test_host;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

pub use account::{ACCOUNT_ID_TIMEOUT, LookupError};
pub use ask::{ASK_REPLIES, AskReply};
pub use control::{ControlError, CoreControl};
pub use request::{CallEnvelope, ControlRequest, HostRequest};
#[cfg(any(test, feature = "testkit"))]
pub use test_host::{
    Answers, HostLog, RecordedPaced, TEST_HOST_CAPACITY, TEST_HOST_UNANSWERED, TempCall,
};

/// The longest timer delay: [`Ctx::set_timer`] and the host clamp longer ones to this (365 days).
pub const MAX_TIMER: Duration = Duration::from_secs(365 * 24 * 3600);

/// The default timeout of [`Ctx::submit_wait`].
pub const DEFAULT_SUBMIT_TIMEOUT: Duration = Duration::from_secs(10);

/// The most paced actions one module load may have queued (not yet sent) across all its batches.
pub const MAX_PACED_QUEUED: usize = 10_000;

/// The shortest interval [`Ctx::submit_paced`] accepts.
pub const MIN_PACED_INTERVAL: Duration = Duration::from_millis(100);

/// Identifies a paced batch ([`Ctx::submit_paced`]); unique per module load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PacedId(pub u64);

/// A paced batch queued by [`Ctx::submit_paced`]: its id and the `ActionId` of each of its actions, in the order
/// given. The host sends each action under its id here, so its `NetEvent::ActionOutcome` can be matched to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacedBatch {
    /// The batch (for [`Ctx::cancel_paced`] and `NetEvent::PacedDone`).
    pub id: PacedId,
    /// One id per action, in order; taken from the same counter as [`Ctx::submit`], so they never collide.
    pub actions: Vec<ActionId>,
}

/// An opaque, shareable event payload.
pub type Payload = Arc<dyn Any + Send + Sync>;

/// Why [`Ctx::submit`] (or [`Ctx::set_timer`]) did not queue a request to the host.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SubmitError {
    /// Refused by the local scope check.
    #[error(transparent)]
    Scope(#[from] ScopeError),
    /// The host's request queue is full; nothing was queued. A `Ctx` never blocks.
    #[error("host: request queue full")]
    Busy,
    /// The host is gone (shutting down); nothing was queued.
    #[error("host: gone")]
    Gone,
    /// [`Ctx::submit_paced`] got `per_interval` 0 or an interval under [`MIN_PACED_INTERVAL`]; nothing was queued.
    #[error("paced: per_interval must be at least 1 and interval at least 100 ms")]
    InvalidPacing,
}

impl<T> From<mpsc::error::TrySendError<T>> for SubmitError {
    fn from(e: mpsc::error::TrySendError<T>) -> SubmitError {
        match e {
            mpsc::error::TrySendError::Full(_) => SubmitError::Busy,
            mpsc::error::TrySendError::Closed(_) => SubmitError::Gone,
        }
    }
}

/// Everything a [`Ctx`] is built from; the host fills it in on load.
pub struct CtxParts {
    /// Instance name.
    pub instance: String,
    /// Load generation: unique per load across the host, increasing. Carried on every [`HostRequest`].
    pub generation: u64,
    /// This member's server name.
    pub member_name: String,
    /// The host's request channel.
    pub host: mpsc::Sender<HostRequest>,
    /// Latest live state; the lock is held only to clone or replace the `Arc`.
    pub snapshot: Arc<RwLock<Arc<State>>>,
    /// The network index of [`Self::snapshot`]'s state, built on the first [`Ctx::net`] call for each state and
    /// shared by every module of the host.
    pub net_cache: Arc<NetCache>,
    /// Action id allocator, shared by every module through the host.
    pub action_ids: Arc<AtomicU64>,
    /// Granted scopes: what its manifest declares (limited by an old `scopes` key of its entry while set).
    pub granted: BTreeSet<Scope>,
    /// The module's own pseudo-user, set by the host once introduced. A module owns at most one.
    pub own_pseudo: Arc<RwLock<Option<SessionId>>>,
    /// The logger's live control: given only to modules whose config grants `control` (the host leaves it `None`
    /// for the others). It sets levels and reloads the logger for the whole process.
    pub logging: Option<LogHandle>,
    /// Whether log subscriptions are available (a logger is installed), for [`Ctx::subscribe_log`]; independent of
    /// `control`.
    pub log_subscribe: bool,
    /// The effective log levels, read-only, if a logger is installed; given to every module.
    pub log_levels: Option<LogLevels>,
    /// The database registry, if any database is configured.
    pub db: Option<DbRegistry>,
    /// Databases this module may use: its own database and those of an old `databases` key of its entry.
    pub databases: BTreeSet<String>,
    /// The pool name of the module's database ([`Ctx::database`]): the instance name for a pool of its own, a shared
    /// pool's name, or `None` without one.
    pub database: Option<String>,
    /// Whether core control is granted (declared by its manifest).
    pub control: bool,
    /// The shared audit log's database side, if `[audit]` is configured.
    pub audit: Option<AuditLog>,
    /// The first id [`Ctx::set_timer`] hands out (normally 1). A load restored from a hot upgrade starts past the ids
    /// of the timers it carried over, so a new timer never takes the id of a restored one.
    pub first_timer_id: u64,
    /// The load's paced queues, shared with the host: the `Ctx` reserves room and cancels in them, the host sends from
    /// them.
    pub paced: Arc<PacedQueues>,
    /// Nick globs the module may give a temporary pseudo-user (declared by its manifest).
    pub temp_nicks: Vec<String>,
    /// Temporary pseudo-user state shared by the host: other modules' presence names and the per-instance cooldown.
    pub temp: Arc<TempShared>,
    /// User pool state shared by the host: the link, every instance's landed pool users and the users on their way.
    pub pool: Arc<PoolShared>,
    /// This load's metric families ([`Ctx::metrics`]).
    pub metrics: ModuleMetrics,
    /// `[member] channel_service`: the server [`Ctx::account_id`] asks with `XQUERY ISUSER`, if any.
    pub channel_service: Option<String>,
}

struct Inner {
    parts: CtxParts,
    span: tracing::Span,
    timer_ids: AtomicU64,
    /// Raised while a temporary pseudo-user of this load is active ([`Ctx::send_as_temp`]).
    temp_active: Arc<AtomicBool>,
    /// Raised once [`Ctx::log_event`] has warned about an invalid sub-target.
    bad_sub_target_warned: AtomicBool,
}

/// A module's handle on the core. `Clone` and cheap (one `Arc`).
#[derive(Clone)]
pub struct Ctx {
    inner: Arc<Inner>,
}

impl fmt::Debug for Ctx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ctx")
            .field("instance", &self.inner.parts.instance)
            .finish_non_exhaustive()
    }
}

impl Ctx {
    /// A context from its parts.
    pub fn new(parts: CtxParts) -> Ctx {
        let span = tracing::info_span!("module", instance = %parts.instance);
        let first_timer_id = parts.first_timer_id;
        Ctx {
            inner: Arc::new(Inner {
                parts,
                span,
                timer_ids: AtomicU64::new(first_timer_id),
                temp_active: Arc::new(AtomicBool::new(false)),
                bad_sub_target_warned: AtomicBool::new(false),
            }),
        }
    }

    /// Instance name.
    pub fn instance(&self) -> &str {
        &self.inner.parts.instance
    }

    /// Load generation of this context (see [`CtxParts::generation`]).
    pub fn generation(&self) -> u64 {
        self.inner.parts.generation
    }

    /// This member's server name.
    pub fn member_name(&self) -> &str {
        &self.inner.parts.member_name
    }

    /// This load's metric families: register counters, gauges and histograms in `init` and record into them. They are
    /// exported as `rustworld_module_<kind>_<name>` with an `instance` label; a reload starts them afresh and an
    /// unload removes them. See [`crate::metrics`].
    pub fn metrics(&self) -> &ModuleMetrics {
        &self.inner.parts.metrics
    }

    /// Granted scopes.
    pub fn granted(&self) -> &BTreeSet<Scope> {
        &self.inner.parts.granted
    }

    /// The module's pseudo-user, once the core has introduced it. A module owns at most one pseudo-user.
    pub fn my_pseudo(&self) -> Option<SessionId> {
        *self
            .inner
            .parts
            .own_pseudo
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether the module may act as a session: its pseudo-user or one of its landed pool users
    /// ([`crate::pool::owner`]).
    fn owner(&self) -> impl Fn(SessionId) -> bool + '_ {
        let parts = &self.inner.parts;
        crate::pool::owner(&parts.pool, &parts.instance, self.my_pseudo())
    }

    /// `try_send`s a fire-and-forget request; logs a WARN and returns `false` if it could not be queued.
    fn send(&self, req: HostRequest) -> bool {
        match self.inner.parts.host.try_send(req) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(
                    target: "rustworld::host",
                    instance = %self.inner.parts.instance,
                    "host request dropped: {e}"
                );
                false
            }
        }
    }
}
