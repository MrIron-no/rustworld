//! Paced submission: per-load queues of action batches that the host sends a few at a time (see "Paced submission"
//! in [`crate::host`]).
//!
//! A load's [`PacedQueues`] is shared by its `Ctx` and its slot in the host:
//!
//! - the `Ctx` **reserves** a batch (its id and its room under [`MAX_PACED_QUEUED`]) before it sends the batch to the
//!   host as one `SubmitPaced` request, and **cancels** in place, so `cancel_paced` knows at once whether something was
//!   left to drop;
//! - the host **starts** the batch when the request arrives, sends its first round at once and then one round per
//!   `PacedTick`. The ticks come from a small pacing task per batch that sleeps on a `tokio::time` interval and only
//!   ever sends into the host request queue: the host itself never waits. A cancel wakes the pacing task early so the
//!   `PacedDone` follows promptly;
//! - a load's batches go **one after the other**: only its oldest batch sends rounds, and a later one waits (its pacing
//!   task ticks, and the host ignores the ticks) until every earlier batch has ended. So a module that queues several
//!   batches at once sends at one batch's pace, not at the sum of them (only where one batch ends and the next begins
//!   can two rounds meet in one interval). A cancelled or empty batch ends at once all the same;
//! - the host itself enforces the pace: it remembers when it sent a batch's last round and ignores a tick that comes
//!   less than `interval` after it (a cancelled batch excepted). A tick held back by a full host queue therefore
//!   cannot make two rounds go out back to back, and neither can a stray or forged tick;
//! - teardown (unload, reload, `Stopping`, failure) **closes** the queues: every batch is dropped, every pacing task
//!   aborted, and the old `Ctx` can reserve nothing more. A reload gets fresh queues, so nothing carries over.
//!
//! The lock is only held for a few map operations, never across an `await`.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rustworld_mesh::{Action, ActionId, Outcome};
use tokio::sync::{Notify, mpsc};
use tokio::task::AbortHandle;
use tokio::time::{Instant, MissedTickBehavior};

use super::{ModuleHost, TARGET};
use crate::ctx::{HostRequest, MAX_PACED_QUEUED, MIN_PACED_INTERVAL, PacedId, SubmitError};
use crate::event::NetEvent;

/// The paced batches of one module load. Built by the host for each load and shared with its `Ctx`
/// ([`crate::CtxParts::paced`]).
#[derive(Default)]
pub struct PacedQueues {
    inner: Mutex<Inner>,
}

impl fmt::Debug for PacedQueues {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.lock();
        f.debug_struct("PacedQueues")
            .field("batches", &inner.batches.len())
            .field("queued", &inner.queued)
            .field("closed", &inner.closed)
            .finish()
    }
}

#[derive(Default)]
struct Inner {
    batches: BTreeMap<PacedId, Batch>,
    /// Actions not sent yet, over every batch (reserved ones included): what [`MAX_PACED_QUEUED`] limits.
    queued: usize,
    /// The last id handed out.
    last_id: u64,
    /// Set by teardown: nothing more can be reserved.
    closed: bool,
}

struct Batch {
    /// Set once the host has the batch's actions.
    started: bool,
    /// The actions not sent yet with their pre-allocated ids, in order (empty until started).
    pending: VecDeque<(ActionId, Action)>,
    /// How many actions are not sent yet (before the start: how many were reserved).
    unsent: usize,
    sent: usize,
    per_interval: usize,
    /// The shortest time between two rounds (set at the start).
    interval: Duration,
    /// When the host sent the last round (`None` before the first one).
    last_round: Option<Instant>,
    cancelled: bool,
    /// Wakes the pacing task early, after a cancel.
    wake: Arc<Notify>,
    ticker: Option<AbortHandle>,
}

/// The end of a batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Done {
    sent: usize,
    cancelled: bool,
}

/// What [`PacedQueues::start`] made of a `SubmitPaced` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    /// The batch is started.
    Started,
    /// No such batch waiting to start (dropped, or already started).
    Unknown,
    /// `per_interval` 0 or an interval under [`MIN_PACED_INTERVAL`]: the batch was dropped and its room freed.
    InvalidPacing,
}

/// What one round of a batch takes out of the queue.
struct Round {
    actions: Vec<(ActionId, Action)>,
    /// `Some` when the batch ended with this round (it is then removed and its pacing task aborted).
    done: Option<Done>,
}

impl PacedQueues {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reserves a batch of `n` actions: [`SubmitError::Busy`] if it would take the load past [`MAX_PACED_QUEUED`]
    /// queued actions, [`SubmitError::Gone`] once the load has been torn down.
    pub(crate) fn reserve(&self, n: usize) -> Result<PacedId, SubmitError> {
        let mut inner = self.lock();
        if inner.closed {
            return Err(SubmitError::Gone);
        }
        if inner.queued.saturating_add(n) > MAX_PACED_QUEUED {
            return Err(SubmitError::Busy);
        }
        inner.last_id += 1;
        let id = PacedId(inner.last_id);
        inner.queued += n;
        inner.batches.insert(
            id,
            Batch {
                started: false,
                pending: VecDeque::new(),
                unsent: n,
                sent: 0,
                per_interval: 0,
                interval: Duration::ZERO,
                last_round: None,
                cancelled: false,
                wake: Arc::new(Notify::new()),
                ticker: None,
            },
        );
        Ok(id)
    }

    /// Gives back the reservation of a batch that could not be sent to the host.
    pub(crate) fn release(&self, id: PacedId) {
        let mut inner = self.lock();
        if let Some(batch) = inner.batches.remove(&id) {
            inner.queued = inner.queued.saturating_sub(batch.unsent);
        }
    }

    /// Drops the unsent rest of batch `id`; `false` if it is unknown, finished, already cancelled or had nothing left.
    pub(crate) fn cancel(&self, id: PacedId) -> bool {
        let mut inner = self.lock();
        let Some(batch) = inner.batches.get_mut(&id) else {
            return false;
        };
        if batch.cancelled || batch.unsent == 0 {
            return false;
        }
        let dropped = batch.unsent;
        batch.cancelled = true;
        batch.unsent = 0;
        batch.pending.clear();
        batch.wake.notify_one();
        inner.queued = inner.queued.saturating_sub(dropped);
        true
    }

    /// Gives the host's batch `id` its actions and pacing. `Ctx` validates the pacing before it sends a batch; the
    /// check is repeated here so that a bad request cannot make the host send faster than [`MIN_PACED_INTERVAL`]
    /// allows (or never finish a batch).
    fn start(
        &self,
        id: PacedId,
        actions: Vec<(ActionId, Action)>,
        per_interval: u32,
        interval: Duration,
    ) -> Start {
        let mut inner = self.lock();
        let Inner {
            batches, queued, ..
        } = &mut *inner;
        let Some(batch) = batches.get_mut(&id).filter(|b| !b.started) else {
            return Start::Unknown;
        };
        if per_interval == 0 || interval < MIN_PACED_INTERVAL {
            let unsent = batch.unsent;
            batches.remove(&id);
            *queued = queued.saturating_sub(unsent);
            return Start::InvalidPacing;
        }
        batch.started = true;
        batch.per_interval = usize::try_from(per_interval).unwrap_or(usize::MAX);
        batch.interval = interval;
        if !batch.cancelled {
            // The request carries the batch that was reserved; count what actually arrived.
            *queued = queued
                .saturating_sub(batch.unsent)
                .saturating_add(actions.len());
            batch.unsent = actions.len();
            batch.pending = actions.into();
        }
        Start::Started
    }

    /// Takes the next round of started batch `id` at `now`: up to `per_interval` actions, and its end if this was the
    /// last round (or the batch was cancelled). `None` if there is no such started batch, or, unless it was cancelled,
    /// if an earlier batch of the load has not ended yet (an empty batch excepted: it ends at once) or its last round was
    /// less than `interval` before `now`.
    fn round(&self, id: PacedId, now: Instant) -> Option<Round> {
        let mut inner = self.lock();
        let Inner {
            batches, queued, ..
        } = &mut *inner;
        let waiting = batches.range(..id).next().is_some();
        let batch = batches.get_mut(&id).filter(|b| b.started)?;
        if !batch.cancelled
            && ((waiting && !batch.pending.is_empty())
                || batch
                    .last_round
                    .is_some_and(|last| now < last + batch.interval))
        {
            return None;
        }
        batch.last_round = Some(now);
        let n = batch.per_interval.min(batch.pending.len());
        let actions: Vec<(ActionId, Action)> = batch.pending.drain(..n).collect();
        batch.sent += n;
        batch.unsent -= n;
        *queued = queued.saturating_sub(n);
        let done = (batch.cancelled || batch.pending.is_empty()).then_some(Done {
            sent: batch.sent,
            cancelled: batch.cancelled,
        });
        if done.is_some()
            && let Some(ticker) = batches.remove(&id).and_then(|b| b.ticker)
        {
            ticker.abort();
        }
        Some(Round { actions, done })
    }

    /// When batch `id` may send its next round: `interval` after its last one. `None` once the batch is gone.
    fn due(&self, id: PacedId) -> Option<Instant> {
        let inner = self.lock();
        let batch = inner.batches.get(&id)?;
        Some(
            batch
                .last_round
                .map_or_else(Instant::now, |last| last + batch.interval),
        )
    }

    /// The wake-up of batch `id`'s pacing task.
    fn wake(&self, id: PacedId) -> Option<Arc<Notify>> {
        self.lock().batches.get(&id).map(|b| Arc::clone(&b.wake))
    }

    /// Records the pacing task of batch `id`; aborts it if the batch is already gone.
    fn set_ticker(&self, id: PacedId, ticker: AbortHandle) {
        match self.lock().batches.get_mut(&id) {
            Some(batch) => batch.ticker = Some(ticker),
            None => ticker.abort(),
        }
    }

    /// Drops every batch and aborts every pacing task; nothing more can be reserved.
    pub(super) fn close(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        inner.queued = 0;
        for (_, batch) in std::mem::take(&mut inner.batches) {
            if let Some(ticker) = batch.ticker {
                ticker.abort();
            }
        }
    }
}

impl ModuleHost {
    /// Starts paced batch `id` of slot `idx`: sends its first round now (unless an earlier batch of the load is still
    /// going) and, if the batch has not ended, spawns its pacing task.
    pub(super) fn start_paced(
        &mut self,
        idx: usize,
        id: PacedId,
        actions: Vec<(ActionId, Action)>,
        per_interval: u32,
        interval: Duration,
    ) {
        let paced = Arc::clone(&self.slots[idx].paced);
        match paced.start(id, actions, per_interval, interval) {
            Start::Started => {}
            Start::Unknown => {
                tracing::debug!(target: TARGET, instance = %self.slots[idx].instance, ?id, "paced batch dropped: unknown");
                return;
            }
            Start::InvalidPacing => {
                tracing::warn!(target: TARGET, instance = %self.slots[idx].instance, ?id, per_interval, ?interval,
                    "paced batch dropped: invalid pacing");
                return;
            }
        }
        // A batch waiting behind an earlier one sends nothing yet, but needs its pacing task all the same.
        self.paced_round(idx, id);
        let Some(wake) = paced.wake(id) else { return };
        let slot = &self.slots[idx];
        let ticker = spawn_ticker(
            Arc::clone(&paced),
            self.req_tx.clone(),
            slot.instance.clone(),
            slot.generation,
            id,
            interval,
            wake,
        );
        paced.set_ticker(id, ticker);
    }

    /// Sends the next round of paced batch `id` of slot `idx`, each action as its own submit under the id `Ctx`
    /// allocated for it (scope re-checked; a refusal becomes its `ActionOutcome`), and delivers `PacedDone` once the
    /// batch has ended. Nothing happens if the batch is gone or its next round is not due yet.
    pub(super) fn paced_round(&mut self, idx: usize, id: PacedId) {
        let now = Instant::now();
        let Some(round) = self.slots[idx].paced.round(id, now) else {
            return;
        };
        let instance = self.slots[idx].instance.clone();
        let generation = self.slots[idx].generation;
        for (action_id, action) in round.actions {
            // A delivery below may have unloaded the module (inbox overflow); its queues are gone then.
            if !self.slots[idx].running() {
                return;
            }
            match self.host_check(idx, &action) {
                Ok(()) => {
                    let effect = self.submit_effect(
                        idx,
                        instance.clone(),
                        generation,
                        action_id,
                        action,
                        None,
                    );
                    self.pending_effects.push(effect);
                }
                Err(e) => {
                    tracing::warn!(target: TARGET, instance = %instance, id = ?action_id, "paced submit refused by the host: {e}");
                    let d = self.host_delivery(NetEvent::ActionOutcome {
                        id: action_id,
                        outcome: Outcome::Refused(e.to_string()),
                    });
                    self.offer_at(idx, d, now);
                }
            }
        }
        let Some(done) = round.done else {
            return;
        };
        if self.slots[idx].running() {
            let d = self.host_delivery(NetEvent::PacedDone {
                id,
                sent: done.sent,
                cancelled: done.cancelled,
            });
            self.offer_at(idx, d, now);
        }
    }
}

/// The pacing task of batch `id`: one `PacedTick` per `interval` (the first one `interval` from now), or at once when
/// `wake` is notified. It waits only for room in the host queue, never makes the host wait, and ends when the host
/// or the batch is gone; the host aborts it when the batch ends.
///
/// The host ignores a tick less than `interval` after the batch's last round, so before sending one the task also
/// waits for the batch to be due ([`PacedQueues::due`]): a tick the host handled late does not cost a round. After a
/// send, which may have waited for room in the queue, the interval restarts rather than catching up.
fn spawn_ticker(
    queues: Arc<PacedQueues>,
    host: mpsc::Sender<HostRequest>,
    instance: String,
    generation: u64,
    id: PacedId,
    interval: Duration,
    wake: Arc<Notify>,
) -> AbortHandle {
    // Measured from now, not from the task's first poll, which may come later.
    let first = Instant::now() + interval;
    let task = tokio::spawn(async move {
        let mut ticks = tokio::time::interval_at(first, interval);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let woken = tokio::select! {
                _ = ticks.tick() => false,
                () = wake.notified() => true,
            };
            if !woken {
                let Some(due) = queues.due(id) else { break };
                tokio::select! {
                    () = tokio::time::sleep_until(due) => {}
                    () = wake.notified() => {}
                }
            }
            let tick = HostRequest::PacedTick {
                instance: instance.clone(),
                generation,
                id,
            };
            if host.send(tick).await.is_err() {
                break;
            }
            ticks.reset();
        }
    });
    task.abort_handle()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rustworld_mesh::{MsgKind, MsgTarget, SessionId, Source};

    fn notice(n: usize) -> Vec<(ActionId, Action)> {
        (0..n)
            .map(|i| {
                (
                    ActionId(i as u64),
                    Action::Message {
                        source: Source::Server,
                        target: MsgTarget::User(SessionId(1)),
                        kind: MsgKind::Notice,
                        text: format!("n{i}"),
                    },
                )
            })
            .collect()
    }

    const FIVE: Duration = Duration::from_secs(5);

    #[test]
    fn rounds_and_accounting() {
        let q = PacedQueues::default();
        let t0 = Instant::now();
        let id = q.reserve(5).unwrap();
        assert!(q.round(id, t0).is_none(), "not started");
        assert_eq!(q.start(id, notice(5), 2, FIVE), Start::Started);
        assert_eq!(
            q.start(id, notice(5), 2, FIVE),
            Start::Unknown,
            "started once"
        );
        let r = q.round(id, t0).unwrap();
        assert_eq!((r.actions.len(), r.done), (2, None));
        assert_eq!(q.lock().queued, 3);
        assert_eq!(q.due(id), Some(t0 + FIVE));
        let r = q.round(id, t0 + FIVE).unwrap();
        assert_eq!((r.actions.len(), r.done), (2, None));
        let r = q.round(id, t0 + FIVE * 2).unwrap();
        assert_eq!(
            (r.actions.len(), r.done),
            (
                1,
                Some(Done {
                    sent: 5,
                    cancelled: false
                })
            )
        );
        assert!(q.round(id, t0 + FIVE * 3).is_none(), "removed");
        assert_eq!(q.due(id), None);
        assert_eq!(q.lock().queued, 0);
        assert!(!q.cancel(id));
    }

    #[test]
    fn early_round_is_refused_unless_cancelled() {
        let q = PacedQueues::default();
        let t0 = Instant::now();
        let id = q.reserve(3).unwrap();
        assert_eq!(q.start(id, notice(3), 1, FIVE), Start::Started);
        assert_eq!(q.round(id, t0).unwrap().actions.len(), 1);
        let almost = t0 + FIVE - Duration::from_millis(1);
        assert!(q.round(id, almost).is_none(), "too early");
        assert_eq!(q.lock().queued, 2, "nothing taken");
        // Refused rounds do not move the schedule.
        assert_eq!(q.round(id, t0 + FIVE).unwrap().actions.len(), 1);
        // A cancelled batch ends at once.
        assert!(q.cancel(id));
        let r = q.round(id, t0 + FIVE).unwrap();
        assert!(r.actions.is_empty());
        assert_eq!(
            r.done,
            Some(Done {
                sent: 2,
                cancelled: true
            })
        );
    }

    #[test]
    fn a_loads_batches_go_one_after_the_other() {
        let q = PacedQueues::default();
        let t0 = Instant::now();
        let first = q.reserve(3).unwrap();
        let second = q.reserve(2).unwrap();
        let third = q.reserve(1).unwrap();
        assert_eq!(q.start(first, notice(3), 2, FIVE), Start::Started);
        assert_eq!(q.start(second, notice(2), 2, FIVE), Start::Started);
        assert_eq!(q.start(third, notice(1), 1, FIVE), Start::Started);
        assert_eq!(q.round(first, t0).unwrap().actions.len(), 2);
        // The later batches wait while the first has actions left, however late their ticks come.
        assert!(q.round(second, t0).is_none());
        assert!(q.round(second, t0 + FIVE * 3).is_none());
        assert_eq!(q.lock().queued, 4, "nothing taken by a waiting batch");
        // A waiting batch that is cancelled ends at once, without waiting its turn.
        assert!(q.cancel(third));
        let r = q.round(third, t0).unwrap();
        assert!(r.actions.is_empty());
        assert_eq!(
            r.done,
            Some(Done {
                sent: 0,
                cancelled: true
            })
        );
        let r = q.round(first, t0 + FIVE).unwrap();
        assert_eq!(r.actions.len(), 1);
        assert!(r.done.is_some());
        // An empty batch ends at once, without waiting its turn either.
        let empty = q.reserve(0).unwrap();
        assert_eq!(q.start(empty, Vec::new(), 1, FIVE), Start::Started);
        assert!(q.round(empty, t0).unwrap().done.is_some());
        // The first has ended: the second takes its turn, at its own pace.
        assert_eq!(q.round(second, t0 + FIVE).unwrap().actions.len(), 2);
        assert_eq!(q.lock().queued, 0);
    }

    #[test]
    fn start_rejects_invalid_pacing_and_frees_the_room() {
        let q = PacedQueues::default();
        let zero = q.reserve(3).unwrap();
        let fast = q.reserve(4).unwrap();
        assert_eq!(q.lock().queued, 7);
        assert_eq!(q.start(zero, notice(3), 0, FIVE), Start::InvalidPacing);
        assert_eq!(
            q.start(
                fast,
                notice(4),
                1,
                MIN_PACED_INTERVAL - Duration::from_millis(1)
            ),
            Start::InvalidPacing
        );
        assert_eq!(q.lock().queued, 0);
        assert!(q.lock().batches.is_empty());
        assert!(!q.cancel(zero));
        assert!(q.round(fast, Instant::now()).is_none());
        let ok = q.reserve(1).unwrap();
        assert_eq!(
            q.start(ok, notice(1), 1, MIN_PACED_INTERVAL),
            Start::Started
        );
    }

    #[test]
    fn cap_release_cancel_and_close() {
        let q = PacedQueues::default();
        assert_eq!(q.reserve(MAX_PACED_QUEUED + 1), Err(SubmitError::Busy));
        let a = q.reserve(MAX_PACED_QUEUED).unwrap();
        assert_eq!(q.reserve(1), Err(SubmitError::Busy));
        q.release(a);
        let b = q.reserve(MAX_PACED_QUEUED).unwrap();
        assert!(q.cancel(b));
        assert!(!q.cancel(b));
        assert_eq!(q.lock().queued, 0);
        q.close();
        assert_eq!(q.reserve(1), Err(SubmitError::Gone));
        assert!(q.lock().batches.is_empty());
    }
}
