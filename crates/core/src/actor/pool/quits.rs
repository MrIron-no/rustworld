//! The core's quits of pool users and orphan pseudo-users, queued so that none is lost to a full command queue.
//!
//! Every such quit (a module's `Ctx::quit_user` or `Ctx::quit_users`, its load gone for good, a user not landed in
//! time, the users pending at a hot upgrade's freeze, the orphans of a restore) joins one queue, oldest first, once per
//! session: a session already queued is not queued again, so a module asking again and again cannot grow the queue,
//! and a module's own quits are not queued at all while the link is not ready. The queue is drained
//! with `try_send` only, so it never holds the actor up: right where quits are queued, and again at the end of every
//! loop iteration (the 1 s tick included). A quit that finds the command queue full stays at the front for the next
//! drain; one is dropped only when the command queue is closed (the backend is gone) or the link is lost (the
//! network dropped the member's users with the link). The queue is drained only while the link is ready: a quit
//! queued before that waits for it.
//!
//! Shutdown and freeze drain the queue within the iteration's send budget, waiting for room, and log how many quits
//! were left.

use rustworld_mesh::{Action, SessionId};
use tokio::time::Instant;

use super::{POOL_HANDOVER_REASON, POOL_LATE_REASON, POOL_UNLOAD_REASON};
use crate::actor::send::TrySubmit;
use crate::actor::{Actor, MESH_TARGET, TARGET};

/// A quit the core is to submit: instance (for the logs), session and reason.
#[derive(Debug)]
pub(in crate::actor) struct Quit {
    instance: String,
    session: SessionId,
    reason: String,
}

impl Actor {
    /// A module's `Ctx::quit_user` or `Ctx::quit_users`: queues a `Quit` for each of `sessions` of `instance` as the
    /// core and drains what fits (see the module docs). Nothing while the link is not ready: the network drops the
    /// member's users with the link, and `Ctx` refuses these quits then anyway.
    pub(in crate::actor) fn quit_pool_users(
        &mut self,
        instance: &str,
        sessions: Vec<SessionId>,
        reason: &str,
    ) {
        if !self.ready {
            tracing::debug!(target: TARGET, instance, users = sessions.len(), "pool quits dropped: link not ready");
            return;
        }
        for session in sessions {
            self.queue_quit(instance, session, reason.to_owned());
        }
        self.drain_quits();
    }

    /// Queues a `Quit` for `session` of `instance` without draining; nothing if one is queued for it already.
    fn queue_quit(&mut self, instance: &str, session: SessionId, reason: String) {
        if !self.pools.quitting.insert(session) {
            return;
        }
        self.pools.quits.push_back(Quit {
            instance: instance.to_owned(),
            session,
            reason,
        });
    }

    /// Takes the oldest queued quit.
    fn pop_quit(&mut self) -> Option<Quit> {
        let quit = self.pools.quits.pop_front()?;
        self.pools.quitting.remove(&quit.session);
        Some(quit)
    }

    /// Drops every queued quit.
    fn clear_quits(&mut self) {
        self.pools.quits.clear();
        self.pools.quitting.clear();
    }

    /// Submits the queued quits, oldest first, while the command queue has room: `try_send` only. Nothing while the
    /// link is not ready.
    pub(in crate::actor) fn drain_quits(&mut self) {
        if !self.ready {
            return;
        }
        while let Some(quit) = self.pop_quit() {
            let Quit {
                instance,
                session,
                reason,
            } = quit;
            let id = self.next_id();
            match self.try_submit(id, Action::Quit { session, reason }) {
                Ok(()) => {}
                Err(TrySubmit::Full(action)) => {
                    let Action::Quit { session, reason } = *action else {
                        return;
                    };
                    self.pools.quitting.insert(session);
                    self.pools.quits.push_front(Quit {
                        instance,
                        session,
                        reason,
                    });
                    return;
                }
                Err(TrySubmit::Closed) => {
                    let left = self.pools.quits.len() + 1;
                    tracing::warn!(target: MESH_TARGET, instance = %instance, users = left, "quits not submitted: mesh command queue closed");
                    self.clear_quits();
                    return;
                }
            }
        }
    }

    /// Drains the queued quits, waiting for room in the command queue within the iteration's send budget (shutdown,
    /// freeze); logs how many were left. Those left stay queued.
    pub(in crate::actor) async fn flush_quits(&mut self, why: &str) {
        loop {
            self.drain_quits();
            if self.pools.quits.is_empty() || !self.ready {
                break;
            }
            let room = tokio::time::timeout_at(self.send_deadline, self.commands.reserve()).await;
            match room {
                // Room for one more: the next drain takes it.
                Ok(Ok(permit)) => drop(permit),
                Ok(Err(_)) | Err(_) => break,
            }
        }
        if !self.pools.quits.is_empty() {
            tracing::warn!(target: MESH_TARGET, users = self.pools.quits.len(), "{why}: quits left unsubmitted");
        }
    }

    /// The link is lost: the queued quits are dropped, as the network dropped the member's users with the link.
    pub(in crate::actor) fn drop_quits(&mut self) {
        if !self.pools.quits.is_empty() {
            tracing::debug!(target: TARGET, users = self.pools.quits.len(), "queued quits dropped: link lost");
            self.clear_quits();
        }
    }

    /// When the link becomes ready after a restore, before `Ready`: quits as the core, with
    /// [`POOL_HANDOVER_REASON`], the sessions of the users pending at freeze.
    pub(in crate::actor) fn quit_handed(&mut self) {
        for (instance, session) in self.pools.take_handed_sessions() {
            self.queue_quit(&instance, session, POOL_HANDOVER_REASON.to_owned());
        }
        self.drain_quits();
    }

    /// Refuses every pending user whose wait ended by `now`, and quits those given a session (they may still land).
    /// A user that landed and left again between two stored states was never seen in one: it times out here as
    /// refused, and its quit is harmless (the session is no longer on the network). The caller applies the host's
    /// effects.
    pub(in crate::actor) fn expire_pools(&mut self, now: Instant) {
        let instances: Vec<String> = self.pools.by_instance.keys().cloned().collect();
        for instance in instances {
            let Some(pool) = self.pools.by_instance.get_mut(&instance) else {
                continue;
            };
            let expired = pool.users.expired(now);
            if expired.is_empty() {
                continue;
            }
            tracing::info!(target: TARGET, instance = %instance, users = expired.len(), "pool users not in the state in time");
            let mut events = Vec::with_capacity(expired.len());
            for (event, session) in expired {
                if let Some(session) = session {
                    self.queue_quit(&instance, session, POOL_LATE_REASON.to_owned());
                }
                events.push(event);
            }
            self.report_pool(&instance, events);
        }
        self.drain_quits();
    }

    /// `instance`'s load is gone for good: forgets its pool and quits every session it held with
    /// [`POOL_UNLOAD_REASON`], with the sessions of its users pending at a hot upgrade's freeze, which are not refused
    /// any more. No [`crate::PoolEvent`] follows.
    pub(in crate::actor) fn forget_pool(&mut self, instance: &str) {
        let handed = self.pools.handed.remove(instance).unwrap_or_default();
        for session in handed.into_iter().filter_map(|(_, s)| s) {
            self.queue_quit(instance, session, POOL_UNLOAD_REASON.to_owned());
        }
        if let Some(mut pool) = self.pools.by_instance.remove(instance) {
            self.pools.introduces.retain(|_, i| i != instance);
            // Its requests in flight are left to finish: their replies find no user and are dropped.
            self.pools.queue.retain(|(i, _)| i != instance);
            let sessions = pool.users.forget();
            self.metrics.core().pool_users(instance, &pool.kind, 0);
            drop(pool);
            if !sessions.is_empty() {
                tracing::info!(target: TARGET, instance, users = sessions.len(), "quitting the pool users of an unloaded module");
            }
            for session in sessions {
                self.queue_quit(instance, session, POOL_UNLOAD_REASON.to_owned());
            }
        }
        self.drain_quits();
    }

    /// Forgets every pool and quits its users, those pending at a hot upgrade's freeze included (core shutdown, for
    /// modules that did not stop in time).
    pub(in crate::actor) fn forget_all_pools(&mut self) {
        let mut instances: Vec<String> = self.pools.by_instance.keys().cloned().collect();
        instances.extend(self.pools.handed.keys().cloned());
        instances.sort();
        instances.dedup();
        for instance in instances {
            self.forget_pool(&instance);
        }
    }

    /// Queues the quits of the orphan pseudo-users and pool users of a restore (see [`Self::restore`]) as the core
    /// with `reason`, and drains what fits. Called on `Ready`.
    pub(in crate::actor) fn quit_orphans(&mut self, reason: &str) {
        for (instance, session) in std::mem::take(&mut self.orphans) {
            self.queue_quit(&instance, session, reason.to_owned());
        }
        self.drain_quits();
    }
}
