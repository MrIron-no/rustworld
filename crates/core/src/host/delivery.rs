//! Delivering events into module inboxes, and resyncing modules that fell behind.

use tokio::time::Instant;

use crate::event::{Delivery, NetEvent};

use super::slot::Offered;
use super::{ModuleHost, TARGET};

impl ModuleHost {
    /// Offers `d` to slot `idx`; an overflow unloads the module and queues the effects for [`Self::take_effects`].
    pub(super) fn offer_at(&mut self, idx: usize, d: Delivery, now: Instant) -> bool {
        let kind = d.event.kind();
        match self.slots[idx].offer(d, now) {
            Offered::Sent => {
                self.metrics.core().event_delivered(kind.name());
                true
            }
            Offered::Dropped => false,
            Offered::Overflowed => {
                let effects = self.overflow(idx);
                self.pending_effects.extend(effects);
                false
            }
        }
    }

    /// Resyncs every stale slot whose inbox has room (see the module docs).
    pub(super) fn resync_stale(&mut self) {
        if !self.slots.iter().any(|s| s.sync.is_stale()) {
            return;
        }
        // Read together: the actor updates both before it delivers the batch of that state.
        let snapshot = self.current_snapshot();
        let seq = *self
            .seq
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for slot in &mut self.slots {
            slot.try_resync(&snapshot, seq, &self.pool);
        }
    }

    pub(super) fn host_delivery(&self, event: NetEvent) -> Delivery {
        Delivery {
            event,
            snapshot: self.current_snapshot(),
            seq: None,
        }
    }

    /// Delivers `d` to every running module whose subscription matches, with `try_send` (never waits).
    ///
    /// Directed events are not broadcast: an `ActionOutcome` goes only to the load that submitted the action (by
    /// generation), once, and only for submits without a reply; `Message`, `RegCheck` and `RegCheckDone` must go
    /// through [`Self::deliver_to`] and are dropped here.
    ///
    /// First resyncs every stale module whose inbox has room; a stale one gets no delta, signal or `Resync` (see the
    /// module docs). Call [`Self::take_effects`] afterwards.
    pub fn deliver(&mut self, d: Delivery) {
        let now = Instant::now();
        self.resync_stale();
        match &d.event {
            NetEvent::Message(_) | NetEvent::RegCheck { .. } | NetEvent::RegCheckDone { .. } => {
                tracing::warn!(target: TARGET, kind = ?d.event.kind(), "directed event without a target; dropped");
            }
            NetEvent::ActionOutcome { id, .. } => {
                let id = *id;
                let target = self
                    .submitters
                    .remove(&id)
                    .and_then(|(instance, generation)| {
                        self.slots.iter().position(|s| {
                            s.instance == instance && s.generation == generation && s.running()
                        })
                    });
                match target {
                    Some(idx) => {
                        self.offer_at(idx, d, now);
                    }
                    None => {
                        tracing::debug!(target: TARGET, id = id.0, "outcome of an unknown action; dropped");
                    }
                }
            }
            _ => {
                for idx in 0..self.slots.len() {
                    let slot = &self.slots[idx];
                    if slot.running() && slot.subscription.matches(&d.event) {
                        self.offer_at(idx, d.clone(), now);
                    }
                }
            }
        }
    }

    /// Delivers `d` to `instance` only, if its subscription matches. `false` if it is not running, its subscription
    /// does not match or its inbox is full. Call [`Self::take_effects`] afterwards.
    pub fn deliver_subscribed(&mut self, instance: &str, d: Delivery) -> bool {
        let Some(idx) = self.running_index(instance) else {
            return false;
        };
        if !self.slots[idx].subscription.matches(&d.event) {
            return false;
        }
        self.deliver_to(instance, d)
    }

    /// Delivers `d` to `instance` only, whatever its subscription. `false` if it is not running or its inbox is full.
    /// First resyncs every stale module whose inbox has room. Call [`Self::take_effects`] afterwards.
    pub fn deliver_to(&mut self, instance: &str, d: Delivery) -> bool {
        let now = Instant::now();
        self.resync_stale();
        self.running_index(instance)
            .is_some_and(|idx| self.offer_at(idx, d, now))
    }
}
