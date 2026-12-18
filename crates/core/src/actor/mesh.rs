//! Handling the mesh's updates: storing each live state, delivering its events and routing inbound messages and action outcomes.

use std::collections::BTreeMap;
use std::sync::Arc;

use rustworld_mesh::{ActionId, InboundMessage, MeshUpdate, Outcome, SessionId, State};

use crate::derive::derive_live;
use crate::event::{Delivery, EventKind, GoneReason, NetEvent, StateSeq};
use crate::presence::PresenceAction;

use super::{Actor, LOG_TARGET, MESH_TARGET, TARGET};

impl Actor {
    pub(super) async fn on_update(&mut self, update: MeshUpdate) {
        match update {
            MeshUpdate::Linked => {
                tracing::info!(target: MESH_TARGET, "mesh linked");
                self.metrics.core().link_up(self.ever_linked);
                self.ever_linked = true;
                self.linked = true;
                self.ready = false;
                self.host.pool_shared().set_linked(false);
            }
            MeshUpdate::Lost { reason } => {
                tracing::warn!(target: MESH_TARGET, %reason, "mesh link lost");
                self.metrics.core().link_lost();
                self.linked = false;
                self.ready = false;
                self.host.pool_shared().set_linked(false);
                let steps = self.presence.on_lost();
                self.run_steps(steps).await;
                // Outcomes of actions sent before the loss are no longer awaited.
                self.temps.clear_core_actions();
                for a in self.temps.drain() {
                    self.abort_temp(a, Some(format!("link lost: {reason}")))
                        .await;
                }
                self.lose_pools(&reason);
                self.drop_quits();
                self.broadcast(NetEvent::LinkLost { reason }).await;
            }
            MeshUpdate::Live {
                state,
                hints,
                full,
                frontier,
            } => {
                if frontier.is_some() {
                    self.final_frontier = frontier;
                }
                let old = self.store(Arc::clone(&state));
                let events = derive_live(&old, &state, &hints, full);
                let removals = super::pool::removals(&events);
                if self.linked && !self.ready {
                    self.become_ready().await;
                }
                for event in events {
                    self.host.deliver(Delivery {
                        event,
                        snapshot: Arc::clone(&state),
                        seq: self.seq,
                    });
                }
                let effects = self.host.take_effects();
                self.apply(effects).await;
                self.after_state(&removals).await;
            }
            MeshUpdate::Snapshot { state } => {
                self.store(state);
                self.broadcast(NetEvent::Resync).await;
                self.become_ready().await;
                self.after_state(&BTreeMap::new()).await;
            }
            MeshUpdate::Message(msg) => self.on_message(msg).await,
            MeshUpdate::Query(query) => self.on_query(query).await,
            MeshUpdate::Outcome { id, outcome } => self.on_outcome(id, outcome).await,
            MeshUpdate::Warning(w) => tracing::warn!(target: MESH_TARGET, "{w}"),
            MeshUpdate::Answer { id, answer } => self.on_answer(id, answer).await,
        }
    }

    /// Makes `state` the current state under the next sequence number; returns the previous one.
    fn store(&mut self, state: Arc<State>) -> Arc<State> {
        let seq = StateSeq(self.seq.map_or(1, |StateSeq(n)| n + 1));
        *self
            .snapshot
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::clone(&state);
        *self
            .shared_seq
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(seq);
        self.seq = Some(seq);
        std::mem::replace(&mut self.state, state)
    }

    /// After a stored state: new pseudo-users join their channels once they are in it, temporary ones send their
    /// lines and quit, and pool users land or are gone (those removed with `removals`' reasons).
    async fn after_state(&mut self, removals: &BTreeMap<SessionId, GoneReason>) {
        let steps = self.presence.on_state(&self.state);
        self.run_steps(steps).await;
        for a in self.temps.landed(&self.state) {
            self.finish_temp(a).await;
        }
        self.pools_on_state(removals);
        let effects = self.host.take_effects();
        self.apply(effects).await;
    }

    /// Presence `on_ready` (introducing pseudo-users), then `Ready` to every module, followed at once by the pool
    /// events of a hot upgrade's restore (see [`super::pool`]). They reach each module's inbox right behind `Ready`,
    /// before the events derived from the update that made the link ready, so a module that handles `Ready` finds
    /// its restored pool announced next, ahead of anything else. The state is stored (published) before this runs.
    async fn become_ready(&mut self) {
        self.ready = true;
        self.host.pool_shared().set_linked(true);
        self.quit_orphans(super::upgrade::ORPHAN_QUIT_REASON);
        self.quit_handed();
        let steps = self.presence.on_ready(&self.state);
        self.run_steps(steps).await;
        self.broadcast(NetEvent::Ready).await;
        self.announce_pools();
        let effects = self.host.take_effects();
        self.apply(effects).await;
    }

    pub(super) fn delivery(&self, event: NetEvent) -> Delivery {
        Delivery {
            event,
            snapshot: Arc::clone(&self.state),
            seq: self.seq,
        }
    }

    /// Delivers `event` (with the current state) to every subscribed module and applies the effects.
    async fn broadcast(&mut self, event: NetEvent) {
        self.host.deliver(self.delivery(event));
        let effects = self.host.take_effects();
        self.apply(effects).await;
    }

    async fn on_message(&mut self, msg: InboundMessage) {
        let host = &self.host;
        let pool = host.pool_shared();
        let routed = self.presence.route_with_pool(
            msg,
            &self.state,
            |instance| host.subscribes(instance, EventKind::Message),
            |sessions| pool.owners(sessions.iter().copied()),
        );
        // Stealth answers go out before the message is delivered.
        for action in routed.actions {
            let id = self.next_id();
            if let Err(outcome) = self.send_submit(id, action).await {
                tracing::warn!(target: MESH_TARGET, ?outcome, "directed reply not submitted");
            }
        }
        for (instance, msg) in routed.deliveries {
            let d = self.delivery(NetEvent::Message(msg));
            if !self.host.deliver_to(&instance, d) {
                tracing::debug!(target: TARGET, instance = %instance, "message not delivered");
            }
        }
        let effects = self.host.take_effects();
        self.apply(effects).await;
    }

    async fn on_outcome(&mut self, id: ActionId, outcome: Outcome) {
        if let Some(kind) = self.action_kinds.remove(&id) {
            let label = match &outcome {
                Outcome::Confirmed => "confirmed",
                Outcome::Refused(_) => "refused",
                Outcome::TimedOut => "timed_out",
            };
            self.metrics.core().action_outcome(kind, label);
        }
        if self.log_pending.remove(&id) {
            if outcome != Outcome::Confirmed {
                tracing::debug!(target: LOG_TARGET, ?outcome, "irc log line not posted");
            }
        } else if let Some((instance, kind)) = self.presence_pending.remove(&id) {
            if matches!(kind, PresenceAction::Introduce(_)) {
                match &outcome {
                    Outcome::Confirmed => self.metrics.core().pseudo_introduced(),
                    Outcome::Refused(reason) if reason.to_ascii_lowercase().contains("nick") => {
                        self.metrics.core().nick_collision();
                    }
                    _ => {}
                }
            }
            let steps = self.presence.on_outcome(&instance, &kind, &outcome);
            self.run_steps(steps).await;
        } else if let Some(reply) = self.waiters.remove(&id) {
            let _ = reply.send(outcome);
        } else if self.ask_outcome(id, &outcome) {
            // Handed to the question's asker.
        } else if self.temps.take_core_action(id) {
            if outcome != Outcome::Confirmed {
                tracing::debug!(target: TARGET, id = id.0, ?outcome, "temporary pseudo-user action not confirmed");
            }
        } else if self.pool_outcome(id, &outcome) {
            let effects = self.host.take_effects();
            self.apply(effects).await;
        } else if let Some(instance) = self.temps.take_introduce(id) {
            // Only a refusal ends it here: a confirmed or timed-out introduce waits for the state.
            if let Outcome::Refused(reason) = outcome {
                self.fail_temp(&instance, reason);
                let effects = self.host.take_effects();
                self.apply(effects).await;
            }
        } else {
            self.host
                .deliver(self.delivery(NetEvent::ActionOutcome { id, outcome }));
            let effects = self.host.take_effects();
            self.apply(effects).await;
        }
    }
}
