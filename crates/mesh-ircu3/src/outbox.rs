//! The update outbox: never awaiting the core.
//!
//! This is the same outbox as in `rustworld_mesh::fake` (which keeps its copy private), with identical behaviour:
//!
//! Every update goes through one outbox. If its pending buffer is empty, the update is `try_send`-ed; if the channel
//! is full, it is buffered. While the buffer is non-empty every new update is buffered too, so nothing overtakes it.
//! The adapter's driver task flushes the buffer, in order, whenever `Sender::reserve` gives it capacity. The runner
//! (which pushes) therefore never waits for the core.
//!
//! While updates are buffered, live states are coalesced: a `Live` pushed while a buffered `Live` is pending (with no
//! `Linked`, `Lost` or `Snapshot` after it) replaces that one's state in place, appends its hints, sets its `full` if
//! either was, and replaces its frontier when it carries one. The merged update keeps the first one's place, so
//! everything buffered after that place is delivered after a state at least as new as the one it followed. `Message`,
//! `Query`, `Outcome` and `Warning` are never dropped. The first coalescing of a congestion episode (until the buffer
//! drains) logs at WARN `rustworld::mesh`. `Linked`, `Lost` and `Snapshot` are barriers: no `Live` is coalesced across
//! them.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use rustworld_mesh::MeshUpdate;
use tokio::sync::Notify;
use tokio::sync::mpsc::{self, error::TrySendError};

/// The outbox, shared by the runner (which pushes) and the driver task (which flushes).
pub(crate) struct Shared {
    outbox: Mutex<Outbox>,
    /// Wakes the driver task when the outbox buffers an update.
    pub(crate) wake: Notify,
}

impl Shared {
    pub(crate) fn new(tx: mpsc::Sender<MeshUpdate>) -> Shared {
        Shared {
            outbox: Mutex::new(Outbox {
                tx: Some(tx),
                pending: VecDeque::new(),
                coalesce_at: None,
                warned: false,
            }),
            wake: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Outbox> {
        // Every critical section is a few pushes and pops; a panic inside cannot leave a half-updated queue that
        // matters more than the panic itself.
        self.outbox.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sends or buffers `update`; never waits.
    pub(crate) fn push(&self, update: MeshUpdate) {
        if self.lock().push(update) {
            self.wake.notify_one();
        }
    }

    /// Whether updates wait for channel capacity.
    pub(crate) fn has_pending(&self) -> bool {
        !self.lock().pending.is_empty()
    }

    /// Sends the front of the buffer with `permit`, then as many more as fit.
    pub(crate) fn flush(&self, permit: mpsc::Permit<'_, MeshUpdate>) {
        self.lock().flush(permit);
    }

    /// Closes the update channel: later pushes are dropped, the buffer is cleared.
    pub(crate) fn close(&self) {
        let mut outbox = self.lock();
        outbox.tx = None;
        outbox.pending.clear();
        outbox.coalesce_at = None;
    }
}

struct Outbox {
    /// `None` once the adapter shut down or the core dropped its receiver.
    tx: Option<mpsc::Sender<MeshUpdate>>,
    /// Updates waiting for channel capacity, in order.
    pending: VecDeque<MeshUpdate>,
    /// Index in `pending` of the `Live` later ones coalesce into.
    coalesce_at: Option<usize>,
    /// The coalescing WARN was logged in this congestion episode.
    warned: bool,
}

impl Outbox {
    /// Sends or buffers `update`; returns whether it was buffered.
    fn push(&mut self, update: MeshUpdate) -> bool {
        let Some(tx) = &self.tx else { return false };
        let update = if self.pending.is_empty() {
            match tx.try_send(update) {
                Ok(()) => return false,
                Err(TrySendError::Full(u)) => u,
                Err(TrySendError::Closed(_)) => {
                    self.tx = None;
                    return false;
                }
            }
        } else {
            update
        };
        self.buffer(update);
        true
    }

    fn buffer(&mut self, update: MeshUpdate) {
        match update {
            MeshUpdate::Live {
                state,
                hints,
                full,
                frontier,
            } => {
                if let Some(MeshUpdate::Live {
                    state: s,
                    hints: h,
                    full: f,
                    frontier: fr,
                }) = self.coalesce_at.and_then(|i| self.pending.get_mut(i))
                {
                    *s = state;
                    h.extend(hints);
                    *f |= full;
                    if frontier.is_some() {
                        *fr = frontier;
                    }
                    if !self.warned {
                        self.warned = true;
                        tracing::warn!(
                            target: "rustworld::mesh",
                            "update queue full, coalescing live states"
                        );
                    }
                    return;
                }
                self.coalesce_at = Some(self.pending.len());
                self.pending.push_back(MeshUpdate::Live {
                    state,
                    hints,
                    full,
                    frontier,
                });
            }
            barrier @ (MeshUpdate::Linked
            | MeshUpdate::Lost { .. }
            | MeshUpdate::Snapshot { .. }) => {
                self.coalesce_at = None;
                self.pending.push_back(barrier);
            }
            other => self.pending.push_back(other),
        }
    }

    /// Removes the front of the buffer.
    fn pop(&mut self) -> Option<MeshUpdate> {
        let u = self.pending.pop_front()?;
        self.coalesce_at = match self.coalesce_at {
            Some(0) | None => None,
            Some(i) => Some(i - 1),
        };
        if self.pending.is_empty() {
            self.warned = false;
        }
        Some(u)
    }

    /// Sends the front of the buffer with `permit`, then as many more as fit. The caller holds the lock, so no
    /// direct `try_send` can overtake a buffered update.
    fn flush(&mut self, permit: mpsc::Permit<'_, MeshUpdate>) {
        let Some(u) = self.pop() else { return };
        permit.send(u);
        let Some(tx) = self.tx.clone() else { return };
        while !self.pending.is_empty() {
            let Ok(p) = tx.try_reserve() else { break };
            if let Some(u) = self.pop() {
                p.send(u);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use rustworld_mesh::{Event, Stamp, State};

    use super::*;

    fn stamp(n: u64) -> Stamp {
        Stamp {
            wall_ms: n,
            counter: 0,
            server: ircu3_core::ids::ServerId(1),
            incarnation: ircu3_core::ids::Incarnation(1),
        }
    }

    /// A hint whose `seq` is `n`.
    fn hint(n: u64) -> Event {
        Event {
            origin: ircu3_core::ids::OriginId {
                server: ircu3_core::ids::ServerId(1),
                incarnation: ircu3_core::ids::Incarnation(1),
            },
            seq: n,
            stamp: stamp(n),
            session: None,
            payload: ircu3_core::event::Payload::Probe { value: n },
        }
    }

    /// A `Live` with the one hint `n`.
    fn live(n: u64, full: bool, frontier: Option<u64>) -> MeshUpdate {
        MeshUpdate::Live {
            state: Arc::new(State::new()),
            hints: vec![hint(n)],
            full,
            frontier: frontier.map(stamp),
        }
    }

    #[tokio::test]
    async fn buffers_when_full_and_coalesces_lives_between_barriers() {
        let (tx, mut rx) = mpsc::channel(1);
        let shared = Shared::new(tx.clone());
        shared.push(MeshUpdate::Warning("a".into()));
        let first_state = Arc::new(State::new());
        shared.push(MeshUpdate::Live {
            state: first_state.clone(),
            hints: vec![hint(1)],
            full: false,
            frontier: Some(stamp(10)),
        });
        let second_state = Arc::new(State::new());
        shared.push(MeshUpdate::Live {
            state: second_state.clone(),
            hints: vec![hint(2)],
            full: true,
            frontier: Some(stamp(20)),
        });
        shared.push(live(3, false, None));
        shared.push(MeshUpdate::Warning("b".into()));
        let newest = Arc::new(State::new());
        shared.push(MeshUpdate::Live {
            state: newest.clone(),
            hints: vec![hint(4)],
            full: false,
            frontier: Some(stamp(30)),
        });
        shared.push(MeshUpdate::Snapshot {
            state: Arc::new(State::new()),
        });
        shared.push(live(5, false, None));
        shared.push(MeshUpdate::Linked);
        shared.push(live(6, true, None));
        shared.push(live(7, false, None));
        assert!(shared.has_pending());
        let mut got = Vec::new();
        loop {
            while let Ok(u) = rx.try_recv() {
                got.push(u);
            }
            if !shared.has_pending() {
                break;
            }
            let permit = tx.reserve().await.unwrap();
            shared.flush(permit);
        }
        let kinds: Vec<String> = got
            .iter()
            .map(|u| match u {
                MeshUpdate::Warning(w) => format!("W{w}"),
                MeshUpdate::Live {
                    hints,
                    full,
                    frontier,
                    ..
                } => format!(
                    "L{:?}{}{}",
                    hints.iter().map(|h| h.seq).collect::<Vec<_>>(),
                    if *full { "!" } else { "" },
                    frontier.map_or(String::new(), |f| format!("@{}", f.wall_ms)),
                ),
                MeshUpdate::Snapshot { .. } => "S".into(),
                MeshUpdate::Linked => "K".into(),
                _ => "?".into(),
            })
            .collect();
        // 2, 3 and 4 coalesce into the slot of 1, which keeps its place (so "b" still follows a state at least as new
        // as the one it was emitted after): hints in order, `full` if any was, the latest frontier that was given.
        // Snapshot and Linked are barriers.
        assert_eq!(
            kinds,
            vec![
                "Wa",
                "L[1, 2, 3, 4]!@30",
                "Wb",
                "S",
                "L[5]",
                "K",
                "L[6, 7]!"
            ]
        );
        // The coalesced update carries the newest state.
        let MeshUpdate::Live { state, .. } = &got[1] else {
            panic!()
        };
        assert!(Arc::ptr_eq(state, &newest));
        assert!(!Arc::ptr_eq(state, &first_state) && !Arc::ptr_eq(state, &second_state));
    }

    #[test]
    fn closed_drops_silently() {
        let (tx, rx) = mpsc::channel(1);
        let shared = Shared::new(tx);
        drop(rx);
        shared.push(MeshUpdate::Linked);
        assert!(!shared.has_pending());
        shared.close();
        shared.push(MeshUpdate::Linked);
        assert!(!shared.has_pending());
    }
}
