//! User pools: the core's side of `Ctx::spawn_users` and `Ctx::quit_user` (see [`crate::pool`]).
//!
//! The actor keeps one [`PoolUsers`] tracker per instance with pool users, created with a batch and dropped once it
//! holds no user or when its load is gone for good
//! ([`HostEffect::ForgetPool`](crate::host::HostEffect::ForgetPool)).
//!
//! - **Spawn.** Each user of a batch gets a fresh session (`MeshCommand::NewSession`) and its `Introduce` is
//!   submitted as the core, like a temporary pseudo-user's. The actor never waits for a session: the users of a
//!   batch queue up for theirs, at most [`POOL_SESSIONS_IN_FLIGHT`](super::POOL_SESSIONS_IN_FLIGHT) requests are out at once (sent with `try_send`
//!   only; a full command queue keeps the rest queued for a later iteration), and each reply is one input of the
//!   actor loop (`Input::PoolSession`) that submits that user's introduce. A user whose request fails (the mesh
//!   dropped it, or the command queue is closed) or whose introduce cannot be submitted is refused at once; a request
//!   not answered within [`crate::pool::POOL_LAND_TIMEOUT`] refuses its user and frees its place, so requests the mesh
//!   never answers cannot hold spawns up. A reply no user awaits any more (refused, link lost, its
//!   module unloaded or reloaded) is dropped: its session was never introduced, so there is nothing to quit. While
//!   the link is not ready the whole batch is refused.
//! - **Land.** A user lands when its session is a user in the stored state, never on the introduce's confirmation
//!   alone. Landings are settled against the state read back from the snapshot the `Ctx`s read, so a landed user
//!   always stops counting as pending after the state that holds it was published (see [`crate::pool::PoolShared`]).
//! - **Refuse.** A refused introduce (a nick collision's reason contains "nick", by the mesh's contract), a user not
//!   in the state within [`crate::pool::POOL_LAND_TIMEOUT`] (it is quit, as it may still land) and link loss refuse a
//!   pending user. The actor sleeps until the earliest end of a wait, like it does for temporary pseudo-users.
//! - **Gone.** A landed user no longer in a stored state is gone, for the reason the derived events give its removal
//!   (see [`removals`]); on link loss every landed user is gone with [`GoneReason::Split`] and forgotten (the network
//!   drops a member's users with its link). Only a module's own pseudo-user is introduced again on the next `Ready`;
//!   the module decides whether to spawn its pool again.
//! - **Unload.** When a load is gone for good (its task ended after `Shutdown`, a failure, an inbox overflow, a
//!   reload, or core shutdown), its tracker is forgotten and every session it held is quit as the core with
//!   [`POOL_UNLOAD_REASON`]. A `Stopping` module keeps its pool users until then, so it may quit them itself.
//! - **Quit.** The core's quits (unload, late users, `Ctx::quit_user`, a hot upgrade's leftovers) are queued and
//!   submitted with `try_send` as the command queue has room, so a full queue delays them but loses none while the
//!   link is up (see [`quits`]).
//!
//! - **Hot upgrade.** A freeze reads the pools into the blob ([`Pools::handover`]) and changes nothing, so a thaw
//!   finds them as they were. After a committed upgrade the old process lets its trackers go without quitting their
//!   users ([`Pools::handed_over`]). The new process restores each loaded instance's landed users
//!   ([`Actor::restore_pools`]): they are owned and counted at once, and nothing is said of them until the link is
//!   ready. When it becomes ready, the sessions of the users pending at freeze (they may have been introduced) are
//!   quit as the core with [`POOL_HANDOVER_REASON`] before `Ready` goes out; right after `Ready`, before any other
//!   event, each restored user in the state is announced as `Landed`, each one not in it is gone with
//!   [`GoneReason::Split`], and each user pending at freeze is refused with [`POOL_HANDOVER_REASON`]
//!   ([`Pools::announce`]). The session requests in flight at freeze are not carried over.
//!
//!   A link lost before that first `Ready` releases the restored users silently ([`Pools::release_unannounced`]):
//!   the module was never told of them, so it hears neither `Landed` nor `Gone`, and the network dropped them with
//!   the link. The users pending at freeze are still refused, once, right after the first `Ready`.
//!
//! Every [`PoolEvent`] goes to its instance if it subscribes to its kind, and is counted in the core's pool metrics:
//! `rustworld_pool_spawned_total` counts every user of every batch that reached the actor, whatever becomes of it,
//! so each user it counts is later landed, refused or forgotten with its module, and refused never exceeds spawned.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, PoisonError, RwLock};

use futures::stream::FuturesUnordered;
use rustworld_mesh::{ActionId, ServerId, SessionId, State};
use tokio::time::Instant;

use crate::event::{Delivery, GoneReason, NetEvent, PoolEvent};
use crate::handover::{PendingPoolUserBlob, PoolBlob, PoolUserBlob};
use crate::pool::PoolUsers;

use super::{Actor, MAX_PENDING, TARGET};

mod quits;
mod sessions;

use quits::Quit;
pub(super) use sessions::SessionReply;
use sessions::SessionRequest;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

/// The quit reason of the pool users the core quits when their module's load is gone.
pub const POOL_UNLOAD_REASON: &str = "module unloaded";
/// The quit reason of a pool user that was not in the state in time.
const POOL_LATE_REASON: &str = "not landed in time";
/// The [`PoolEvent::Refused`] reason of a pool user still pending at a hot upgrade, and the quit reason of one that
/// was given a session.
pub const POOL_HANDOVER_REASON: &str = "hot upgrade";

/// One instance's pool, with its module kind for the metrics.
#[derive(Debug)]
pub(super) struct Pool {
    users: PoolUsers,
    kind: String,
    /// Restored by a hot upgrade and not announced yet (see [`PoolUsers::announce`]).
    announce: bool,
}

/// Every instance's pool, the session requests queued and in flight, and the introduces whose outcome is awaited.
#[derive(Debug, Default)]
pub(super) struct Pools {
    by_instance: BTreeMap<String, Pool>,
    /// Introduce id → instance, for the introduce outcomes still to come. Bounded: past [`MAX_PENDING`] the oldest
    /// (smallest id) is forgotten. Its outcome is then no longer recognised as a pool introduce's and goes the way of
    /// an unknown outcome, which loses nothing: a refusal it carried is made good by the land time-out, which refuses
    /// the user and quits its session.
    introduces: BTreeMap<ActionId, String>,
    /// Pool users whose session is still to be requested, oldest first: (instance, tag). An entry whose user no
    /// longer needs a session is skipped.
    queue: VecDeque<(String, u64)>,
    /// Session requests in flight, at most [`POOL_SESSIONS_IN_FLIGHT`](super::POOL_SESSIONS_IN_FLIGHT).
    pub(super) sessions: FuturesUnordered<SessionRequest>,
    /// The ticket of the next session request.
    next_ticket: u64,
    /// The users pending at a hot upgrade's freeze, by instance, until the first `Ready`: tag and session, if given
    /// one and not quit yet. Each session is quit when the link becomes ready ([`Self::take_handed_sessions`]), and
    /// each user refused with [`POOL_HANDOVER_REASON`] right after `Ready` ([`Self::announce`]).
    handed: BTreeMap<String, Vec<(u64, Option<SessionId>)>>,
    /// The core's quits still to submit, oldest first (see [`quits`]).
    quits: VecDeque<Quit>,
    /// The sessions of `quits`, so a session is queued at most once.
    quitting: BTreeSet<SessionId>,
}

impl Pools {
    /// The earliest end of a pending user's wait, over every pool.
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.by_instance
            .values()
            .filter_map(|p| p.users.next_deadline())
            .min()
    }

    /// Settles every pool against the state published in `snapshot`: landed users no longer in it are gone (for the
    /// reason `removals` gives, else [`GoneReason::Quit`]), then pending users in it have landed. Reading the state
    /// back from the snapshot, rather than taking it as an argument, is what keeps a landing from being settled
    /// before its state is published.
    ///
    /// A pool restored by a hot upgrade is left alone: it is announced when the link becomes ready
    /// ([`Self::announce`]).
    pub(super) fn settle(
        &mut self,
        snapshot: &RwLock<Arc<State>>,
        removals: &BTreeMap<SessionId, GoneReason>,
    ) -> Vec<(String, PoolEvent)> {
        if self.by_instance.is_empty() {
            return Vec::new();
        }
        let published = Arc::clone(&snapshot.read().unwrap_or_else(PoisonError::into_inner));
        let mut events = Vec::new();
        for (instance, pool) in &mut self.by_instance {
            // Not announced yet: settled only from the first `Ready` on.
            if pool.announce {
                continue;
            }
            let reason = |s: SessionId| removals.get(&s).copied().unwrap_or(GoneReason::Quit);
            let gone = pool.users.departed(&published, reason);
            let landed = pool.users.landed(&published);
            events.extend(
                gone.into_iter()
                    .chain(landed)
                    .map(|e| (instance.clone(), e)),
            );
        }
        events
    }

    /// Announces the pools a hot upgrade handed over, against the state published in `snapshot`, once the link is
    /// ready: every restored pool's users ([`PoolUsers::announce`], keeping only users of `member`), then every user pending at freeze refused with
    /// [`POOL_HANDOVER_REASON`]. Each restored pool is settled as usual from then on. Nothing on a later call.
    pub(super) fn announce(
        &mut self,
        snapshot: &RwLock<Arc<State>>,
        member: ServerId,
    ) -> Vec<(String, PoolEvent)> {
        let mut events = Vec::new();
        if self.by_instance.values().any(|p| p.announce) {
            let published = Arc::clone(&snapshot.read().unwrap_or_else(PoisonError::into_inner));
            for (instance, pool) in &mut self.by_instance {
                if std::mem::take(&mut pool.announce) {
                    let announced = pool.users.announce(&published, member);
                    events.extend(announced.into_iter().map(|e| (instance.clone(), e)));
                }
            }
        }
        for (instance, handed) in std::mem::take(&mut self.handed) {
            events.extend(handed.into_iter().map(|(tag, _)| {
                let reason = POOL_HANDOVER_REASON.to_owned();
                (instance.clone(), PoolEvent::Refused { tag, reason })
            }));
        }
        events
    }

    /// The sessions of the users pending at freeze, for the core to quit (they may have been introduced); each is
    /// taken once, and its user is still refused by [`Self::announce`].
    pub(super) fn take_handed_sessions(&mut self) -> Vec<(String, SessionId)> {
        let mut sessions = Vec::new();
        for (instance, handed) in &mut self.handed {
            sessions.extend(
                handed
                    .iter_mut()
                    .filter_map(|(_, s)| s.take())
                    .map(|s| (instance.clone(), s)),
            );
        }
        sessions
    }

    /// The link is lost before the restored pools were announced: lets each go without an event or a quit (the
    /// module was never told of its users, and the network dropped them with the link). Returns each released
    /// instance with its kind. The users pending at freeze stay, to be refused after the first `Ready`.
    pub(super) fn release_unannounced(&mut self) -> Vec<(String, String)> {
        let instances: Vec<String> = self
            .by_instance
            .iter()
            .filter(|(_, p)| p.announce)
            .map(|(i, _)| i.clone())
            .collect();
        let mut released = Vec::with_capacity(instances.len());
        for instance in instances {
            if let Some(mut pool) = self.by_instance.remove(&instance) {
                pool.users.forget();
                released.push((instance, pool.kind));
            }
        }
        released
    }

    /// Every pool as a hot upgrade hands it over: each instance's landed users with their specs, and its pending
    /// users (including those handed over to this process and not settled yet). Changes nothing.
    pub(super) fn handover(&self) -> Vec<PoolBlob> {
        let mut blobs: BTreeMap<&str, PoolBlob> = BTreeMap::new();
        for (instance, pool) in &self.by_instance {
            blobs.insert(
                instance,
                PoolBlob {
                    instance: instance.clone(),
                    kind: pool.kind.clone(),
                    landed: pool
                        .users
                        .landed_users()
                        .map(|(session, spec)| PoolUserBlob {
                            session,
                            spec: spec.clone(),
                        })
                        .collect(),
                    pending: pool
                        .users
                        .pending_users()
                        .map(|(tag, session)| PendingPoolUserBlob { tag, session })
                        .collect(),
                },
            );
        }
        for (instance, handed) in &self.handed {
            // An instance with only handed entries has no tracker to take its kind from (its restored users were
            // released when the link was lost before the first `Ready`): the restoring process falls back to the
            // kind of its loaded module.
            let blob = blobs.entry(instance).or_insert_with(|| PoolBlob {
                instance: instance.clone(),
                kind: String::new(),
                landed: Vec::new(),
                pending: Vec::new(),
            });
            blob.pending
                .extend(handed.iter().map(|(tag, session)| PendingPoolUserBlob {
                    tag: *tag,
                    session: *session,
                }));
        }
        blobs.into_values().collect()
    }

    /// After a committed hot upgrade: lets every tracker go without quitting its users, which belong to the new
    /// process now.
    pub(super) fn handed_over(&mut self) {
        for (_, mut pool) in std::mem::take(&mut self.by_instance) {
            pool.users.forget();
        }
        self.queue.clear();
        self.introduces.clear();
        self.handed.clear();
    }

    /// Remembers that `id` is an introduce of `instance`'s pool.
    fn introduce_sent(&mut self, id: ActionId, instance: &str) {
        self.introduces.insert(id, instance.to_owned());
        while self.introduces.len() > MAX_PENDING {
            self.introduces.pop_first();
        }
    }
}

/// How each session removed in `events` (derived from one live update) left, for [`PoolEvent::Gone`]: a removal
/// whose reason names a nick collision is [`GoneReason::Collided`], another kill [`GoneReason::Killed`], another quit
/// [`GoneReason::Quit`].
///
/// A collision reason is one with "collision" or "overruled by older nick" in it (any case): the texts ircu gives a
/// collision kill. ircu3 settles the nick collisions of a merge inside the merge, whose event carries no hint per
/// user, so such a loss reaches the core as a plain quit and is reported as [`GoneReason::Quit`]; a collision at
/// introduce is a refusal instead ([`PoolEvent::Refused`]).
///
/// A `Snapshot` (a resync) derives no events, so every pool user it no longer holds is reported as
/// [`GoneReason::Quit`].
pub(super) fn removals(events: &[NetEvent]) -> BTreeMap<SessionId, GoneReason> {
    let collision = |reason: &str| {
        let reason = reason.to_ascii_lowercase();
        reason.contains("collision") || reason.contains("overruled by older nick")
    };
    events
        .iter()
        .filter_map(|e| match e {
            NetEvent::UserKilled {
                session, reason, ..
            } => Some((
                *session,
                if collision(reason) {
                    GoneReason::Collided
                } else {
                    GoneReason::Killed
                },
            )),
            NetEvent::UserQuit {
                session, reason, ..
            } => Some((
                *session,
                if collision(reason) {
                    GoneReason::Collided
                } else {
                    GoneReason::Quit
                },
            )),
            _ => None,
        })
        .collect()
}

/// The `reason` label of a [`GoneReason`].
fn gone_label(reason: GoneReason) -> &'static str {
    match reason {
        GoneReason::Quit => "quit",
        GoneReason::Killed => "killed",
        GoneReason::Collided => "collided",
        GoneReason::Split => "split",
    }
}

impl Actor {
    /// Counts `events` of `instance`'s pool, updates its landed gauge and delivers each to the instance if it
    /// subscribes to it. A pool left without users is dropped: it holds nothing worth keeping, and the next spawn
    /// starts a fresh one with the module kind of the load at that time. The caller applies the host's effects.
    fn report_pool(&mut self, instance: &str, events: Vec<PoolEvent>) {
        let kind = self
            .pools
            .by_instance
            .get(instance)
            .map(|p| (p.kind.clone(), p.users.landed_count()));
        if self
            .pools
            .by_instance
            .get(instance)
            .is_some_and(|p| p.users.count() == 0)
        {
            self.pools.by_instance.remove(instance);
        }
        let core = self.metrics.core();
        if let Some((kind, landed)) = &kind {
            for e in &events {
                match e {
                    PoolEvent::Landed { .. } | PoolEvent::Resync { .. } => {}
                    PoolEvent::Refused { .. } => core.pool_refused(instance, kind),
                    PoolEvent::Gone { reason, .. } => {
                        core.pool_gone(instance, kind, gone_label(*reason));
                    }
                }
            }
            core.pool_users(instance, kind, i64::try_from(*landed).unwrap_or(i64::MAX));
        }
        for event in events {
            let d = Delivery {
                event: NetEvent::PoolUser(event),
                snapshot: Arc::clone(&self.state),
                seq: None,
            };
            if !self.host.deliver_subscribed(instance, d) {
                tracing::debug!(target: TARGET, instance, "pool event not delivered");
            }
        }
    }

    /// The pool of `instance`, created (empty) if it has none.
    fn pool_of(&mut self, instance: &str) -> &mut Pool {
        let host = &self.host;
        self.pools
            .by_instance
            .entry(instance.to_owned())
            .or_insert_with(|| Pool {
                users: PoolUsers::new(host.pool_handle(), instance),
                kind: host
                    .loaded_entry(instance)
                    .map(|e| e.kind.clone())
                    .unwrap_or_default(),
                announce: false,
            })
    }

    /// Refuses pending user `tag` of `instance` with `reason` and reports it.
    fn fail_pool_user(&mut self, instance: &str, tag: u64, reason: &str) {
        let event = self
            .pools
            .by_instance
            .get_mut(instance)
            .and_then(|p| p.users.fail(tag, reason));
        self.report_pool(instance, event.into_iter().collect());
    }

    /// After a stored state: settles every pool against it (see [`Pools::settle`]), with the removal reasons of the
    /// events derived for it. The caller applies the host's effects.
    pub(super) fn pools_on_state(&mut self, removals: &BTreeMap<SessionId, GoneReason>) {
        let events = self.pools.settle(&self.snapshot, removals);
        self.report_pools(events, Vec::new());
    }

    /// Reports `events`, grouped by instance (each instance's in their order); each of `also` is reported even
    /// without events, so a pool left without users is dropped.
    fn report_pools(&mut self, events: Vec<(String, PoolEvent)>, also: Vec<String>) {
        let mut by_instance: BTreeMap<String, Vec<PoolEvent>> =
            also.into_iter().map(|i| (i, Vec::new())).collect();
        for (instance, e) in events {
            by_instance.entry(instance).or_default().push(e);
        }
        for (instance, events) in by_instance {
            self.report_pool(&instance, events);
        }
    }

    /// Right after the first `Ready` following a restore: announces the pools a hot upgrade handed over (see
    /// [`Pools::announce`]). The caller applies the host's effects.
    pub(super) fn announce_pools(&mut self) {
        let restored: Vec<String> = self
            .pools
            .by_instance
            .iter()
            .filter(|(_, p)| p.announce)
            .map(|(i, _)| i.clone())
            .collect();
        let events = self.pools.announce(&self.snapshot, self.presence.member());
        self.report_pools(events, restored);
    }

    /// The link is lost: every pool's landed users are gone with [`GoneReason::Split`] and its pending users refused;
    /// introduce outcomes are no longer awaited. A pool restored by a hot upgrade and not announced yet is released
    /// silently instead ([`Pools::release_unannounced`]). The caller applies the host's effects.
    pub(super) fn lose_pools(&mut self, reason: &str) {
        for (instance, kind) in self.pools.release_unannounced() {
            tracing::info!(target: TARGET, instance = %instance, "restored pool users of module {instance} released: link lost before they were announced");
            self.metrics.core().pool_users(&instance, &kind, 0);
        }
        self.pools.introduces.clear();
        // The requests in flight are left to finish: no user awaits their replies any more.
        self.pools.queue.clear();
        let reason = format!("link lost: {reason}");
        let instances: Vec<String> = self.pools.by_instance.keys().cloned().collect();
        for instance in instances {
            let events = self
                .pools
                .by_instance
                .get_mut(&instance)
                .map(|p| p.users.lost(&reason))
                .unwrap_or_default();
            self.report_pool(&instance, events);
        }
    }

    /// Restores the pools a hot upgrade handed over, after the modules are loaded (see the module docs). The landed
    /// users of a loaded instance are tracked again under their sessions, owned and counted at once, and announced
    /// right after the first `Ready`; its pending users are refused then. Users of an instance not loaded, and landed
    /// users that cannot be restored (a tag or session given twice, a malformed or oversized spec), are `orphans`:
    /// the caller quits them on the first `Ready`.
    pub(super) fn restore_pools(&mut self, blobs: Vec<PoolBlob>) -> Vec<(String, SessionId)> {
        let mut orphans = Vec::new();
        for blob in blobs {
            let PoolBlob {
                instance,
                kind,
                landed,
                pending,
            } = blob;
            if self.host.loaded_entry(&instance).is_none()
                || self.pools.by_instance.contains_key(&instance)
            {
                tracing::info!(target: TARGET, instance = %instance, users = landed.len() + pending.len(), "pool users of module {instance} not taken over; quitting them on Ready");
                orphans.extend(
                    landed
                        .iter()
                        .map(|u| u.session)
                        .chain(pending.iter().filter_map(|p| p.session))
                        .map(|s| (instance.clone(), s)),
                );
                continue;
            }
            let (users, rejected) = PoolUsers::restore(
                self.host.pool_handle(),
                &instance,
                landed.into_iter().map(|u| (u.session, u.spec)),
            );
            orphans.extend(rejected.into_iter().map(|s| (instance.clone(), s)));
            let kind = if kind.is_empty() {
                self.host
                    .loaded_entry(&instance)
                    .map(|e| e.kind.clone())
                    .unwrap_or_default()
            } else {
                kind
            };
            tracing::info!(target: TARGET, instance = %instance, landed = users.landed_count(), pending = pending.len(), "pool users of module {instance} taken over");
            self.metrics.core().pool_users(
                &instance,
                &kind,
                i64::try_from(users.landed_count()).unwrap_or(i64::MAX),
            );
            if !pending.is_empty() {
                self.pools.handed.insert(
                    instance.clone(),
                    pending.into_iter().map(|p| (p.tag, p.session)).collect(),
                );
            }
            self.pools.by_instance.insert(
                instance,
                Pool {
                    users,
                    kind,
                    announce: true,
                },
            );
        }
        orphans
    }

    /// How many of the core's own introductions are in flight: modules' pseudo-users registered and not in the state
    /// (with a session or still waiting for one, so a pool filling the grant cannot take the slot of a pseudo-user
    /// being introduced, such as a reloaded module's), and active temporary pseudo-users. Recorded in [`crate::pool::PoolShared`] after every iteration (a
    /// count over the pseudo table, no copy), so a batch of pool users is counted against the grant with them.
    ///
    /// Within an iteration the count may lag: a `Ctx` reserving while the actor introduces a pseudo-user or a
    /// temporary user may undercount by those. ircu3 enforces the grant itself, so such a surplus comes back as
    /// [`PoolEvent::Refused`].
    pub(super) fn sync_core_pending(&self) {
        let pseudos = self.presence.sessions_not_in(&self.state);
        self.host
            .pool_shared()
            .set_core_pending(pseudos + self.temps.active_count());
    }
}
