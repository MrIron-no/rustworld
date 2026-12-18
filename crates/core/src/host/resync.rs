//! The stale/resync state machine of one module slot (see "Falling behind" in [`crate::host`]).
//!
//! # Why skipping by sequence number is safe
//!
//! The actor stores each state (and its sequence number, [`super::HostDeps::seq`]) **before** it delivers the batch of
//! deltas derived from it, and every delta of that batch carries that number. A recovery `Resync` reads the snapshot
//! and the number from that same place, so it carries the latest stored state `S` with number `N`:
//!
//! - deltas with a number `<= N` are already part of `S` (the rest of the batch being delivered when the module
//!   recovered) and are skipped;
//! - deltas with a number `> N` come from a later state and apply on top of `S`.
//!
//! This holds because the actor increments the number for every state it stores, live update or snapshot alike, so it
//! strictly increases. A `Resync` that reaches the module clears the skip number; one that does not reach it makes the
//! module stale, and its recovery `Resync` sets the skip number afresh.
//!
//! # Pool events
//!
//! A module's pool events ([`NetEvent::PoolUser`]) can come in bulk: link loss and a hot upgrade's announce emit one
//! per user, up to the grant's `max_pseudo_users`, more than an inbox may hold. One lost to a full inbox makes the
//! module stale like a lost delta, and pool events are skipped while it is stale. The slot remembers that it missed
//! some, and the refusals among them (a refused user is in no state to read back). Its recovery then adds one
//! [`PoolEvent::Resync`] after the `Resync` and the pending signal, all reserved together: the module's landed users
//! as the core holds them at that moment ([`crate::pool::PoolShared`], read only then), and the missed refusals. One
//! inbox slot whatever the pool's size, so the recovery cannot itself overflow, and a later pool event applies on top.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rustworld_mesh::{SessionId, State};
use tokio::sync::mpsc;

use crate::event::{Delivery, NetEvent, PoolEvent, StateSeq};

/// At most this many missed refusals are kept for a [`PoolEvent::Resync`]; the oldest are forgotten beyond it.
const MAX_MISSED_REFUSALS: usize = 65_536;

/// How the stale/resync machine treats an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    /// Derived from a state change (`derive_live`): changes the module's view. Lost, it makes the module stale; skipped
    /// while stale; skipped after a recovery if already part of the `Resync` snapshot.
    Delta,
    /// `Ready` or `LinkLost`: the module's idea of the link. Lost or skipped while stale, the latest one is re-sent
    /// right after the recovery `Resync`.
    Signal,
    /// `Resync`: a full reset to its snapshot. Lost, it makes the module stale; skipped while stale (the recovery
    /// `Resync` carries a newer snapshot anyway).
    Resync,
    /// `Message`, `RegCheck`, `RegCheckDone`, `ActionOutcome`, `PacedDone`, `TempDone`, `Timer`, `DbNotify`,
    /// `LogRecord`, `Custom` and `Shutdown`: not part of the view. Never skipped; lost only if the inbox is full
    /// (counted, and the module does not become stale).
    Directed,
    /// `PoolUser`: the module's pool. Lost, it makes the module stale; skipped while stale; either way remembered, so
    /// the recovery is followed by a [`PoolEvent::Resync`] (see the module docs).
    Pool,
}

impl Class {
    pub(super) fn of(event: &NetEvent) -> Class {
        match event {
            NetEvent::Ready | NetEvent::LinkLost { .. } => Class::Signal,
            NetEvent::Resync => Class::Resync,
            NetEvent::Message(_)
            | NetEvent::RegCheck { .. }
            | NetEvent::RegCheckDone { .. }
            | NetEvent::ActionOutcome { .. }
            | NetEvent::PacedDone { .. }
            | NetEvent::TempDone { .. }
            | NetEvent::Timer { .. }
            | NetEvent::DbNotify { .. }
            | NetEvent::LogRecord { .. }
            | NetEvent::Custom { .. }
            | NetEvent::Shutdown { .. } => Class::Directed,
            NetEvent::PoolUser(_) => Class::Pool,
            _ => Class::Delta,
        }
    }
}

/// Whether a delivery may be offered to the inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Gate {
    Offer,
    /// Not offered (counted in `skipped`).
    Skip,
}

/// Per-slot stale/resync state.
#[derive(Debug, Default)]
pub(super) struct SyncState {
    /// A delta, signal or `Resync` was lost: deltas, signals and `Resync`s are skipped until a recovery gets through.
    stale: bool,
    /// The latest `Ready` or `LinkLost` lost or skipped while stale; re-sent right after the recovery `Resync`.
    pending_signal: Option<NetEvent>,
    /// The sequence number of the last recovery `Resync`: deltas at or before it are already part of its snapshot.
    skip_upto: Option<StateSeq>,
    /// Recoveries (`Resync`s sent because the module fell behind).
    resyncs: AtomicU64,
    /// Deliveries skipped: while stale, or already part of a recovery snapshot.
    skipped: AtomicU64,
    /// A pool event was lost or skipped since the last recovery: the next one adds a [`PoolEvent::Resync`].
    pool_missed: bool,
    /// The refusals among the pool events missed, oldest first, at most [`MAX_MISSED_REFUSALS`].
    missed_refusals: Vec<(u64, String)>,
}

impl SyncState {
    pub(super) fn is_stale(&self) -> bool {
        self.stale
    }

    pub(super) fn resyncs(&self) -> u64 {
        self.resyncs.load(Ordering::Relaxed)
    }

    pub(super) fn skipped(&self) -> u64 {
        self.skipped.load(Ordering::Relaxed)
    }

    /// Whether `d` (of `class`) may be offered. A signal skipped while stale becomes the pending signal.
    pub(super) fn gate(&mut self, class: Class, d: &Delivery) -> Gate {
        let skip = match class {
            Class::Directed => false,
            Class::Pool => {
                if self.stale {
                    self.missed(&d.event);
                }
                self.stale
            }
            Class::Signal => {
                if self.stale {
                    self.pending_signal = Some(d.event.clone());
                }
                self.stale
            }
            Class::Resync => self.stale,
            Class::Delta => {
                self.stale
                    || match (self.skip_upto, d.seq) {
                        (Some(upto), Some(seq)) if seq <= upto => true,
                        (Some(_), Some(_)) => {
                            // Past the recovery snapshot: nothing at or before it can follow (numbers only grow).
                            self.skip_upto = None;
                            false
                        }
                        _ => false,
                    }
            }
        };
        if skip {
            self.skipped.fetch_add(1, Ordering::Relaxed);
            Gate::Skip
        } else {
            Gate::Offer
        }
    }

    /// `d` (of `class`) is in the inbox.
    pub(super) fn sent(&mut self, class: Class) {
        if class == Class::Resync {
            // A snapshot reset: nothing of it is delivered as deltas.
            self.skip_upto = None;
        }
    }

    /// Remembers a pool event the module missed (see the module docs).
    fn missed(&mut self, event: &NetEvent) {
        self.pool_missed = true;
        if let NetEvent::PoolUser(PoolEvent::Refused { tag, reason }) = event {
            if self.missed_refusals.len() >= MAX_MISSED_REFUSALS {
                self.missed_refusals.remove(0);
            }
            self.missed_refusals.push((*tag, reason.clone()));
        }
    }

    /// `event` (of `class`) did not fit in the full inbox: anything but a directed event makes the slot stale; a lost
    /// signal becomes the pending signal.
    pub(super) fn lost(&mut self, class: Class, event: NetEvent) {
        match class {
            Class::Directed => {}
            Class::Pool => {
                self.stale = true;
                self.missed(&event);
            }
            Class::Signal => {
                self.stale = true;
                self.pending_signal = Some(event);
            }
            Class::Delta | Class::Resync => self.stale = true,
        }
        if self.stale {
            self.skip_upto = None;
        }
    }

    /// If stale and the inbox has room for the `Resync` (with `snapshot` numbered `seq`, the latest stored state), the
    /// pending signal and, if pool events were missed, a [`PoolEvent::Resync`] with the landed users `pool` reads
    /// (called only then) and the missed refusals, queues them, in that order, and is no longer stale. Otherwise
    /// changes nothing, so they are never split. `true` if it recovered.
    pub(super) fn try_recover(
        &mut self,
        tx: &mpsc::Sender<Delivery>,
        snapshot: &Arc<State>,
        seq: Option<StateSeq>,
        pool: impl FnOnce() -> Vec<(u64, SessionId)>,
    ) -> bool {
        if !self.stale {
            return false;
        }
        let needed = 1 + usize::from(self.pending_signal.is_some()) + usize::from(self.pool_missed);
        // Reserved together: timers and LISTEN bridges `try_send` concurrently, so a capacity check is not enough.
        let Ok(mut permits) = tx.try_reserve_many(needed) else {
            return false;
        };
        let delivery = |event| Delivery {
            event,
            snapshot: Arc::clone(snapshot),
            seq,
        };
        if let Some(permit) = permits.next() {
            permit.send(delivery(NetEvent::Resync));
        }
        if let Some(signal) = self.pending_signal.take()
            && let Some(permit) = permits.next()
        {
            permit.send(delivery(signal));
        }
        if std::mem::take(&mut self.pool_missed)
            && let Some(permit) = permits.next()
        {
            permit.send(delivery(NetEvent::PoolUser(PoolEvent::Resync {
                landed: pool(),
                refused: std::mem::take(&mut self.missed_refusals),
            })));
        }
        self.stale = false;
        self.skip_upto = seq;
        self.resyncs.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// The module stopped running: forgets the stale state (the counters stay, for its status).
    pub(super) fn reset(&mut self) {
        self.stale = false;
        self.pending_signal = None;
        self.skip_upto = None;
        self.pool_missed = false;
        self.missed_refusals.clear();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_mesh::SessionId;

    use super::*;
    use crate::event::PoolEvent;

    #[test]
    fn classes() {
        assert_eq!(Class::of(&NetEvent::Ready), Class::Signal);
        assert_eq!(
            Class::of(&NetEvent::LinkLost { reason: "r".into() }),
            Class::Signal
        );
        assert_eq!(Class::of(&NetEvent::Resync), Class::Resync);
        assert_eq!(
            Class::of(&NetEvent::Shutdown { reason: "r".into() }),
            Class::Directed
        );
        assert_eq!(Class::of(&NetEvent::Timer { id: 1 }), Class::Directed);
        assert_eq!(
            Class::of(&NetEvent::PacedDone {
                id: crate::ctx::PacedId(1),
                sent: 0,
                cancelled: false
            }),
            Class::Directed
        );
        assert_eq!(
            Class::of(&NetEvent::TempDone {
                id: crate::temp_pseudo::TempId(1),
                ok: false,
                reason: Some("r".into())
            }),
            Class::Directed
        );
        for pool in [
            crate::event::PoolEvent::Landed {
                tag: 1,
                session: rustworld_mesh::SessionId(9),
            },
            crate::event::PoolEvent::Refused {
                tag: 1,
                reason: "nick in use".into(),
            },
            crate::event::PoolEvent::Gone {
                session: rustworld_mesh::SessionId(9),
                tag: 1,
                reason: crate::event::GoneReason::Killed,
            },
        ] {
            assert_eq!(Class::of(&NetEvent::PoolUser(pool)), Class::Pool);
        }
        assert_eq!(
            Class::of(&NetEvent::ChannelCreated {
                channel: "#c".into()
            }),
            Class::Delta
        );
    }

    fn pool(event: PoolEvent) -> Delivery {
        Delivery {
            event: NetEvent::PoolUser(event),
            snapshot: Arc::new(State::new()),
            seq: None,
        }
    }

    fn refused(tag: u64) -> PoolEvent {
        PoolEvent::Refused {
            tag,
            reason: format!("r{tag}"),
        }
    }

    /// A pool event lost to a full inbox makes the module stale; pool events while stale are skipped. The recovery
    /// is `Resync`, the pending signal, then one `PoolEvent::Resync` with the landed users the core reads at that
    /// moment and the refusals the module missed, in their order.
    #[test]
    fn a_lost_pool_event_is_made_good_by_a_pool_resync() {
        let (tx, mut rx) = mpsc::channel(4);
        let mut sync = SyncState::default();
        let landed = PoolEvent::Landed {
            tag: 1,
            session: SessionId(9),
        };
        assert_eq!(Class::of(&NetEvent::PoolUser(landed.clone())), Class::Pool);
        sync.lost(Class::Pool, NetEvent::PoolUser(refused(3)));
        assert!(sync.is_stale());
        assert_eq!(sync.gate(Class::Pool, &pool(landed)), Gate::Skip);
        assert_eq!(sync.gate(Class::Pool, &pool(refused(4))), Gate::Skip);
        sync.lost(Class::Signal, NetEvent::Ready);
        let read = vec![(1, SessionId(9)), (2, SessionId(10))];
        assert!(
            sync.try_recover(&tx, &Arc::new(State::new()), Some(StateSeq(5)), || read
                .clone())
        );
        assert_eq!(rx.try_recv().unwrap().event, NetEvent::Resync);
        assert_eq!(rx.try_recv().unwrap().event, NetEvent::Ready);
        assert_eq!(
            rx.try_recv().unwrap().event,
            NetEvent::PoolUser(PoolEvent::Resync {
                landed: read,
                refused: vec![(3, "r3".into()), (4, "r4".into())],
            })
        );
        assert!(rx.try_recv().is_err());
        assert_eq!(sync.gate(Class::Pool, &pool(refused(5))), Gate::Offer);
    }

    /// A recovery that missed no pool event sends no `PoolEvent::Resync`, and does not read the pool.
    #[test]
    fn a_recovery_without_missed_pool_events_sends_no_pool_resync() {
        let (tx, mut rx) = mpsc::channel(4);
        let mut sync = SyncState::default();
        sync.lost(Class::Delta, delta(4).event);
        assert!(
            sync.try_recover(&tx, &Arc::new(State::new()), Some(StateSeq(5)), || panic!(
                "the pool is not read"
            ))
        );
        assert_eq!(rx.try_recv().unwrap().event, NetEvent::Resync);
        assert!(rx.try_recv().is_err());
    }

    /// The recovery needs room for all of its deliveries at once, the pool resync included; until then it stays
    /// stale and keeps what it missed.
    #[test]
    fn a_pool_resync_waits_for_room_with_the_rest() {
        let (tx, mut rx) = mpsc::channel(2);
        let mut sync = SyncState::default();
        sync.lost(Class::Pool, NetEvent::PoolUser(refused(3)));
        sync.lost(Class::Signal, NetEvent::Ready);
        tx.try_send(delta(1)).unwrap();
        assert!(!sync.try_recover(&tx, &Arc::new(State::new()), Some(StateSeq(5)), Vec::new));
        assert!(sync.is_stale());
        rx.try_recv().unwrap();
        let (tx, mut rx) = mpsc::channel(3);
        assert!(sync.try_recover(&tx, &Arc::new(State::new()), Some(StateSeq(5)), Vec::new));
        rx.try_recv().unwrap();
        rx.try_recv().unwrap();
        assert!(matches!(
            rx.try_recv().unwrap().event,
            NetEvent::PoolUser(PoolEvent::Resync { refused, .. }) if refused == [(3, "r3".to_owned())]
        ));
    }

    fn delta(seq: u64) -> Delivery {
        Delivery {
            event: NetEvent::ChannelCreated {
                channel: "#c".into(),
            },
            snapshot: Arc::new(State::new()),
            seq: Some(StateSeq(seq)),
        }
    }

    /// After a recovery `Resync` of state `N`, deltas numbered `<= N` are skipped (already in its snapshot) and the
    /// first one past it, and every later one, is offered.
    #[test]
    fn recovery_skips_deltas_up_to_its_seq() {
        let (tx, _rx) = mpsc::channel(4);
        let mut sync = SyncState::default();
        sync.lost(Class::Delta, delta(4).event);
        assert!(sync.is_stale());
        assert_eq!(sync.gate(Class::Delta, &delta(5)), Gate::Skip);
        assert!(sync.try_recover(&tx, &Arc::new(State::new()), Some(StateSeq(5)), Vec::new));
        assert_eq!(sync.gate(Class::Delta, &delta(5)), Gate::Skip);
        assert_eq!(sync.gate(Class::Delta, &delta(6)), Gate::Offer);
        assert_eq!(sync.gate(Class::Delta, &delta(7)), Gate::Offer);
        assert_eq!(sync.skipped(), 2);
        assert_eq!(sync.resyncs(), 1);
    }
}
