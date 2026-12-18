//! [`PoolUsers`], one instance's pool tracker, owned by the core actor.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rustworld_mesh::{Action, ActionId, ServerId, SessionId, State};
use tokio::time::Instant;

use super::{POOL_LAND_TIMEOUT, PoolShared, SpawnRequest, UserSpec};
use crate::event::{GoneReason, PoolEvent};

/// A pool user not yet landed.
#[derive(Debug, Clone)]
struct Pending {
    spec: UserSpec,
    /// The core's request for its session (`MeshCommand::NewSession`), once sent: only its reply is taken.
    ticket: Option<u64>,
    /// Once assigned by the mesh.
    session: Option<SessionId>,
    /// The id of the submitted `Introduce`.
    introduce: Option<ActionId>,
    /// When the wait for the user to be in the state ends.
    deadline: Instant,
}

/// One instance's pool users: the spawns still pending and the landed users. Owned by the core actor; every change
/// keeps the instance's share of [`PoolShared`] in step (see the module docs).
#[derive(Debug)]
pub struct PoolUsers {
    shared: Arc<PoolShared>,
    instance: String,
    /// By tag.
    pending: BTreeMap<u64, Pending>,
    /// Introduce id → tag of a pending user.
    introduces: BTreeMap<ActionId, u64>,
    /// Session → the user's spec (with its tag).
    landed: BTreeMap<SessionId, UserSpec>,
}

impl PoolUsers {
    /// An empty tracker of `instance`'s pool users, keeping its share of `shared`.
    pub fn new(shared: Arc<PoolShared>, instance: &str) -> PoolUsers {
        PoolUsers {
            shared,
            instance: instance.to_owned(),
            pending: BTreeMap::new(),
            introduces: BTreeMap::new(),
            landed: BTreeMap::new(),
        }
    }

    /// Starts tracking the users of `request` at `now`, each with its user reserved; the wait for each ends at
    /// `now + POOL_LAND_TIMEOUT` unless its introduce restarts it. A user whose tag is already pending or landed is
    /// not tracked: it comes back as [`PoolEvent::Refused`] and its reservation is released with the request.
    pub fn begin(&mut self, request: SpawnRequest, now: Instant) -> Vec<PoolEvent> {
        let SpawnRequest {
            users,
            mut reservation,
        } = request;
        let mut refused = Vec::new();
        for spec in users {
            let tag = spec.tag;
            if self.pending.contains_key(&tag) || self.landed.values().any(|s| s.tag == tag) {
                refused.push(PoolEvent::Refused {
                    tag,
                    reason: format!("tag {tag} is already in use"),
                });
                continue;
            }
            if !reservation.claim(&self.instance) {
                refused.push(PoolEvent::Refused {
                    tag,
                    reason: "not reserved".to_owned(),
                });
                continue;
            }
            self.pending.insert(
                tag,
                Pending {
                    spec,
                    ticket: None,
                    session: None,
                    introduce: None,
                    deadline: now + POOL_LAND_TIMEOUT,
                },
            );
        }
        refused
    }

    /// The tags of the pending users whose session is still to be requested, in tag order.
    pub fn waiting(&self) -> Vec<u64> {
        self.pending
            .iter()
            .filter(|(_, p)| p.session.is_none() && p.ticket.is_none())
            .map(|(tag, _)| *tag)
            .collect()
    }

    /// Whether pending user `tag` has neither a session nor a request for one.
    pub fn needs_session(&self, tag: u64) -> bool {
        self.pending
            .get(&tag)
            .is_some_and(|p| p.session.is_none() && p.ticket.is_none())
    }

    /// The session of pending user `tag` was requested as `ticket` (unique to the request).
    pub fn requested(&mut self, tag: u64, ticket: u64) {
        if let Some(p) = self.pending.get_mut(&tag) {
            p.ticket = Some(ticket);
        }
    }

    /// Whether pending user `tag` awaits the reply to request `ticket`.
    fn awaits(&self, tag: u64, ticket: u64) -> bool {
        self.pending
            .get(&tag)
            .is_some_and(|p| p.session.is_none() && p.ticket == Some(ticket))
    }

    /// The reply to request `ticket` is `session`: if pending user `tag` awaits it, returns its `Introduce` (see
    /// [`Self::assigned`]). `None` for a reply no user awaits (the user was refused or forgotten, or `tag` is now
    /// another user's); such a session was never introduced, so nothing is left to quit.
    pub fn session_for(&mut self, tag: u64, ticket: u64, session: SessionId) -> Option<Action> {
        if !self.awaits(tag, ticket) {
            return None;
        }
        self.assigned(tag, session)
    }

    /// Request `ticket` got no session: if pending user `tag` awaits it, refuses the user with `reason`.
    pub fn session_failed(&mut self, tag: u64, ticket: u64, reason: &str) -> Option<PoolEvent> {
        if !self.awaits(tag, ticket) {
            return None;
        }
        self.fail(tag, reason)
    }

    /// The mesh assigned `session` to pending user `tag`: returns its `Introduce` to submit.
    pub fn assigned(&mut self, tag: u64, session: SessionId) -> Option<Action> {
        let p = self.pending.get_mut(&tag)?;
        p.session = Some(session);
        Some(Action::Introduce(p.spec.pseudo(session)))
    }

    /// The `Introduce` of pending user `tag` was submitted as `id` at `now`: its wait for the state starts again,
    /// ending at `now + POOL_LAND_TIMEOUT`.
    pub fn introduce_sent(&mut self, tag: u64, id: ActionId, now: Instant) {
        if let Some(p) = self.pending.get_mut(&tag) {
            if let Some(old) = p.introduce.replace(id) {
                self.introduces.remove(&old);
            }
            self.introduces.insert(id, tag);
            p.deadline = now + POOL_LAND_TIMEOUT;
        }
    }

    /// Stops tracking pending user `tag`, without settling it.
    fn take_pending(&mut self, tag: u64) -> Option<Pending> {
        let p = self.pending.remove(&tag)?;
        if let Some(id) = p.introduce {
            self.introduces.remove(&id);
        }
        Some(p)
    }

    /// The introduce `id` was refused with `reason`: if it is a pending user's, stops tracking it and returns its
    /// [`PoolEvent::Refused`] (`reason` passed on, so a nick refusal names the nick).
    pub fn refused(&mut self, id: ActionId, reason: &str) -> Option<PoolEvent> {
        let tag = self.introduces.get(&id).copied()?;
        self.fail(tag, reason)
    }

    /// Stops tracking pending user `tag` (e.g. no session from the mesh) and returns its [`PoolEvent::Refused`].
    pub fn fail(&mut self, tag: u64, reason: &str) -> Option<PoolEvent> {
        self.take_pending(tag)?;
        self.shared.settle(&self.instance, 1);
        Some(PoolEvent::Refused {
            tag,
            reason: reason.to_owned(),
        })
    }

    /// Every pending user whose session is a user in `state` has landed: tracked as landed now, with its
    /// [`PoolEvent::Landed`].
    ///
    /// `state` must already be published to the `Ctx`s: a landed user stops counting as pending in [`PoolShared`]
    /// here, and from then on only the published state counts it (see [`PoolShared`]).
    pub fn landed(&mut self, state: &State) -> Vec<PoolEvent> {
        let tags: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, p)| p.session.is_some_and(|s| state.users.contains_key(&s)))
            .map(|(tag, _)| *tag)
            .collect();
        let mut events = Vec::with_capacity(tags.len());
        for tag in tags {
            let Some(p) = self.take_pending(tag) else {
                continue;
            };
            if let Some(session) = p.session {
                self.landed.insert(session, p.spec);
                self.shared.landed(&self.instance, session, tag);
                events.push(PoolEvent::Landed { tag, session });
            }
        }
        events
    }

    /// Every pending user whose wait ended by `now` is refused as timed out; returned with its session, if it has
    /// one, for the core to quit (it may still land).
    pub fn expired(&mut self, now: Instant) -> Vec<(PoolEvent, Option<SessionId>)> {
        let tags: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, p)| p.deadline <= now)
            .map(|(tag, _)| *tag)
            .collect();
        let expired: Vec<_> = tags
            .into_iter()
            .filter_map(|tag| {
                let p = self.take_pending(tag)?;
                let reason = format!("not in the state within {}s", POOL_LAND_TIMEOUT.as_secs());
                Some((PoolEvent::Refused { tag, reason }, p.session))
            })
            .collect();
        if !expired.is_empty() {
            self.shared.settle(&self.instance, expired.len());
        }
        expired
    }

    /// The landed user `session` is gone for `reason`: stops tracking it and returns its [`PoolEvent::Gone`].
    pub fn gone(&mut self, session: SessionId, reason: GoneReason) -> Option<PoolEvent> {
        let tag = self.landed.remove(&session)?.tag;
        self.shared.gone(&self.instance, session);
        Some(PoolEvent::Gone {
            session,
            tag,
            reason,
        })
    }

    /// Every landed user whose session is no longer a user in `state` is gone, for the reason `reason` gives for its
    /// session.
    pub fn departed(
        &mut self,
        state: &State,
        reason: impl Fn(SessionId) -> GoneReason,
    ) -> Vec<PoolEvent> {
        let sessions: Vec<SessionId> = self
            .landed
            .keys()
            .filter(|s| !state.users.contains_key(s))
            .copied()
            .collect();
        sessions
            .into_iter()
            .filter_map(|s| self.gone(s, reason(s)))
            .collect()
    }

    /// The link is lost: the network drops the member's users with it. Every landed user is gone with
    /// [`GoneReason::Split`] and every pending user is refused with `reason`, in that order (each by session or tag);
    /// their introduces are forgotten.
    pub fn lost(&mut self, reason: &str) -> Vec<PoolEvent> {
        let sessions: Vec<SessionId> = self.landed.keys().copied().collect();
        let tags: Vec<u64> = self.pending.keys().copied().collect();
        let mut events: Vec<PoolEvent> = sessions
            .into_iter()
            .filter_map(|s| self.gone(s, GoneReason::Split))
            .collect();
        events.extend(tags.into_iter().filter_map(|tag| self.fail(tag, reason)));
        events
    }

    /// Stops tracking every user, pending or landed, and releases them in [`PoolShared`] (the instance is unloaded).
    /// Returns the sessions the core should quit: the landed users' and those of pending users already assigned one
    /// (they may still land). No [`PoolEvent`] follows.
    pub fn forget(&mut self) -> BTreeSet<SessionId> {
        let pending = std::mem::take(&mut self.pending);
        self.introduces.clear();
        let landed = std::mem::take(&mut self.landed);
        if !pending.is_empty() || !landed.is_empty() {
            self.shared
                .forget(&self.instance, pending.len(), landed.keys().copied());
        }
        landed
            .into_keys()
            .chain(pending.into_values().filter_map(|p| p.session))
            .collect()
    }

    /// The tag of landed user `session`.
    pub fn tag_of(&self, session: SessionId) -> Option<u64> {
        self.landed.get(&session).map(|s| s.tag)
    }

    /// The landed users, by session, with their specs (what a hot upgrade hands over).
    pub fn landed_users(&self) -> impl Iterator<Item = (SessionId, &UserSpec)> {
        self.landed.iter().map(|(s, spec)| (*s, spec))
    }

    /// The pending users, by tag, with the session each was given, if any (what a hot upgrade hands over).
    pub fn pending_users(&self) -> impl Iterator<Item = (u64, Option<SessionId>)> + '_ {
        self.pending.iter().map(|(tag, p)| (*tag, p.session))
    }

    /// A tracker of `instance`'s pool users handed over by a hot upgrade: each of `users` is landed under its session
    /// and counted in `shared` at once, so the instance owns it again. Returns the tracker and the sessions not
    /// restored, for the core to quit: a user whose tag an earlier one of `users` already has, or whose
    /// spec has a malformed nick, ident or host or an oversized real name, user modes or account.
    ///
    /// A session listed twice, or already a pool user of another instance in `shared`, is restored once (by the first)
    /// and never returned for quitting.
    ///
    /// No [`PoolEvent`] follows until [`Self::announce`].
    pub fn restore(
        shared: Arc<PoolShared>,
        instance: &str,
        users: impl IntoIterator<Item = (SessionId, UserSpec)>,
    ) -> (PoolUsers, Vec<SessionId>) {
        let mut pool = PoolUsers::new(shared, instance);
        let mut rejected = Vec::new();
        for (session, spec) in users {
            if pool.landed.contains_key(&session) {
                // The same user listed twice: it is restored once and stays; quitting the repeat would quit it.
                tracing::warn!(target: "rustworld::core", instance, session = %session.0,
                    "pool user handed over twice; keeping the first");
                continue;
            }
            if pool.shared.is_pool_user(session) {
                // Another instance restored it first: it is that instance's user, and quitting it would quit it.
                tracing::warn!(target: "rustworld::core", instance, session = %session.0,
                    "pool user handed over for two instances; keeping the first");
                continue;
            }
            if pool.landed.values().any(|s| s.tag == spec.tag) || !super::restorable(&spec) {
                rejected.push(session);
                continue;
            }
            pool.shared
                .restore_landed(&pool.instance, session, spec.tag);
            pool.landed.insert(session, spec);
        }
        (pool, rejected)
    }

    /// The first announcement of a restored tracker, against the first state after the link is ready again: every
    /// landed user in `state` is announced as [`PoolEvent::Landed`], so the module rebuilds its list; every one not
    /// in it is gone with [`GoneReason::Split`] (it was lost with the old process's link). In session order, the
    /// `Landed` first.
    ///
    /// A restored session that is a user in `state` of another server than `member` (this member's server id) is not
    /// one of ours, whatever the handover said: it is let go without an event and is not quit.
    ///
    /// `state` must already be published to the `Ctx`s, as for [`Self::landed`].
    pub fn announce(&mut self, state: &State, member: ServerId) -> Vec<PoolEvent> {
        let foreign: Vec<SessionId> = self
            .landed
            .keys()
            .filter(|s| state.users.get(s).is_some_and(|u| u.owner.server != member))
            .copied()
            .collect();
        for session in foreign {
            tracing::warn!(target: "rustworld::core", instance = %self.instance, session = %session.0,
                "restored pool user is not on this member; let go");
            self.landed.remove(&session);
            self.shared.gone(&self.instance, session);
        }
        let mut events: Vec<PoolEvent> = self
            .landed
            .iter()
            .filter(|(s, _)| state.users.contains_key(s))
            .map(|(session, spec)| PoolEvent::Landed {
                tag: spec.tag,
                session: *session,
            })
            .collect();
        events.extend(self.departed(state, |_| GoneReason::Split));
        events
    }

    /// The landed users' sessions.
    pub fn sessions(&self) -> BTreeSet<SessionId> {
        self.landed.keys().copied().collect()
    }

    /// How many users are pending.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// How many users have landed.
    pub fn landed_count(&self) -> usize {
        self.landed.len()
    }

    /// How many users the pool has, pending or landed.
    pub fn count(&self) -> usize {
        self.pending.len() + self.landed.len()
    }

    /// The earliest end of a pending user's wait.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending.values().map(|p| p.deadline).min()
    }
}

impl Drop for PoolUsers {
    /// Releases whatever the tracker still holds in [`PoolShared`]. The core forgets a tracker (and quits its users)
    /// before dropping it, so sessions still held here are left on the network: a WARN names how many.
    fn drop(&mut self) {
        let left = self.forget();
        if !left.is_empty() {
            tracing::warn!(target: "rustworld::core", instance = %self.instance, sessions = left.len(), "user pool dropped with users not quit");
        }
    }
}
