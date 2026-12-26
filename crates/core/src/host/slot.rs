//! A module instance's slot in the host and the small types it is built from.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use rustworld_db::Notification;
use rustworld_log::subscribe::LogSubscription;
use rustworld_mesh::{Action, SessionId, Source, State};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::Instant;

use crate::event::{Delivery, StateSeq, Subscription};
use crate::module::{ModuleState, Presence};
use crate::scope::Scope;

use super::resync::{Class, Gate, SyncState};
use super::{OVERFLOW_GRACE, PacedQueues, SavedState, TARGET};

/// A request to a module task outside its inbox.
pub(super) enum Internal {
    ReloadConfig {
        table: toml::Table,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Answer `save_state`, then pause while the slot's paused flag is up.
    SaveState { reply: oneshot::Sender<SavedState> },
}

/// A pending timer of a slot.
pub(super) struct Timer {
    pub(super) task: AbortHandle,
    /// Wall-clock deadline, for handover.
    pub(super) due_unix_ms: u64,
}

pub(super) struct Bridge {
    pub(super) tx: mpsc::Sender<Notification>,
    pub(super) task: AbortHandle,
}

/// A module's log subscription and the task that forwards its records into the inbox as `NetEvent::LogRecord`.
/// Dropping `sub` unsubscribes, which also ends the task.
pub(super) struct LogBridge {
    pub(super) sub: LogSubscription,
    pub(super) task: AbortHandle,
    /// Records the task dropped to keep the inbox reserve free (see [`log_reserve`]).
    pub(super) forward_dropped: Arc<AtomicU64>,
}

impl LogBridge {
    /// Every record this subscription lost: in its queue, or to the inbox reserve.
    pub(super) fn dropped(&self) -> u64 {
        self.sub.dropped() + self.forward_dropped.load(Ordering::Relaxed)
    }
}

/// The free inbox slots log records must leave for network events: max(8, a quarter of the inbox). A log record is
/// only forwarded while more slots than this are free, so a noisy subscription cannot fill the inbox and make the
/// module drop deltas (going stale) or overflow.
pub(super) fn log_reserve(inbox_cap: usize) -> usize {
    (inbox_cap / 4).max(8)
}

/// How a module task ended (its return value).
pub(super) enum Exit {
    /// After handling `Shutdown`, or when its inbox closed.
    Stopped,
    /// `init` returned this error; the module never ran.
    InitFailed(String),
    /// `handle` returned [`ModuleError::Fatal`](crate::ModuleError::Fatal) with this text: the module stopped itself.
    Fatal(String),
}

/// What [`Slot::offer`] did with a delivery.
pub(super) enum Offered {
    Sent,
    /// Not sent (not running, inbox full or closed, or skipped: see the module docs).
    Dropped,
    /// Not sent, and the inbox has now been full for [`OVERFLOW_GRACE`]: the module must be unloaded.
    Overflowed,
}

pub(super) struct Slot {
    pub(super) instance: String,
    /// The load generation; requests from any other generation are dropped.
    pub(super) generation: u64,
    pub(super) kind: String,
    pub(super) control: bool,
    pub(super) databases: BTreeSet<String>,
    /// The entry this load was made from, with its file's settings.
    pub(super) entry: crate::config::ModuleEntry,
    /// The module's live log channels; cleared (removing them from the logger) when it stops running.
    pub(super) log_channels: Vec<super::needs::LogChannelTask>,
    pub(super) state: ModuleState,
    pub(super) subscription: Subscription,
    /// The presence its manifest declared (registered with the presence router by the actor).
    pub(super) presence: Presence,
    /// Granted scopes (the manifest's, limited by an old `scopes` key while set).
    pub(super) granted: BTreeSet<Scope>,
    /// `None` once the instance stops running.
    pub(super) inbox: Option<mpsc::Sender<Delivery>>,
    pub(super) internal: Option<mpsc::Sender<Internal>>,
    /// Raised by [`ModuleHost::save_states`], lowered by [`ModuleHost::resume_all`]: the task handles no delivery
    /// after a save-state answer while it is up.
    pub(super) paused: watch::Sender<bool>,
    pub(super) inbox_cap: usize,
    pub(super) dropped: Arc<AtomicU64>,
    /// When the inbox was first found full, cleared by a successful send.
    pub(super) full_since: Option<Instant>,
    /// Stale/resync state (see the module docs).
    pub(super) sync: SyncState,
    pub(super) own_pseudo: Arc<RwLock<Option<SessionId>>>,
    /// While `Stopping`: the unload reason, for the pseudo-user's quit once the task has ended.
    pub(super) quit_reason: Option<String>,
    pub(super) task: Option<JoinHandle<Exit>>,
    pub(super) timers: BTreeMap<u64, Timer>,
    pub(super) subscriber_id: u64,
    pub(super) bridge: Option<Bridge>,
    /// This load's paced batches, shared with its `Ctx`.
    pub(super) paced: Arc<PacedQueues>,
    /// The log subscription, after `Ctx::subscribe_log`.
    pub(super) log: Option<LogBridge>,
    /// Log records dropped by subscriptions already ended (replaced, or torn down).
    pub(super) log_dropped: u64,
    /// Registration checks answered `OK` by the core because this instance could not take them.
    pub(super) checks_failed_open: u64,
}

impl Slot {
    pub(super) fn running(&self) -> bool {
        self.state == ModuleState::Running
    }

    /// `try_send`s `d`, counting a drop and starting the overflow clock when the inbox is full. A lost delta, signal
    /// or `Resync` makes the slot stale; while it is stale they are skipped (not counted as dropped). See the module
    /// docs.
    pub(super) fn offer(&mut self, d: Delivery, now: Instant) -> Offered {
        let Some(tx) = self.inbox.as_ref().filter(|_| self.running()) else {
            return Offered::Dropped;
        };
        let class = Class::of(&d.event);
        if self.sync.gate(class, &d) == Gate::Skip {
            return self.overflow_check(now, tx.capacity() == 0);
        }
        match tx.try_send(d) {
            Ok(()) => {
                self.full_since = None;
                self.sync.sent(class);
                Offered::Sent
            }
            Err(mpsc::error::TrySendError::Full(d)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                self.sync.lost(class, d.event);
                self.full_since.get_or_insert(now);
                self.overflow_check(now, true)
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Offered::Dropped,
        }
    }

    /// `Overflowed` if the inbox is (still) `full` and has been since [`OVERFLOW_GRACE`] or longer, else `Dropped`.
    fn overflow_check(&self, now: Instant, full: bool) -> Offered {
        match self.full_since {
            Some(since) if full && now.duration_since(since) >= OVERFLOW_GRACE => {
                Offered::Overflowed
            }
            _ => Offered::Dropped,
        }
    }

    /// If the slot is stale and its inbox has room, queues `Resync` with `snapshot` numbered `seq` (the latest stored
    /// state), then its pending signal and, if it missed pool events, its pool as `pool` holds it, and is no longer
    /// stale; otherwise it stays stale for the next try.
    pub(super) fn try_resync(
        &mut self,
        snapshot: &Arc<State>,
        seq: Option<StateSeq>,
        pool: &crate::pool::PoolShared,
    ) {
        if !self.sync.is_stale() || !self.running() {
            return;
        }
        let Some(tx) = &self.inbox else { return };
        let instance = &self.instance;
        if self
            .sync
            .try_recover(tx, snapshot, seq, || pool.landed_users(instance))
        {
            self.full_since = None;
            tracing::info!(target: TARGET, instance = %self.instance, "module {} fell behind; resynced", self.instance);
        } else {
            tracing::debug!(target: TARGET, instance = %self.instance, "resync not queued yet: inbox full");
        }
    }

    /// Whether a `Stopping` instance may still submit `action`: a goodbye `Message` from the server or its own
    /// pseudo-user.
    pub(super) fn goodbye_allowed(&self, action: &Action) -> bool {
        match action {
            Action::Message {
                source: Source::Server,
                ..
            } => true,
            Action::Message {
                source: Source::Pseudo(s),
                ..
            } => self.pseudo() == Some(*s),
            _ => false,
        }
    }

    pub(super) fn pseudo(&self) -> Option<SessionId> {
        *self
            .own_pseudo
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
