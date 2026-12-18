//! [`PoolShared`], the pool state every `Ctx` reads, and the reservations a `Ctx` takes in it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use rustworld_mesh::SessionId;

use super::{UserSpec, fit};

/// One instance's share of [`PoolShared`].
#[derive(Debug, Default)]
pub(super) struct InstancePool {
    /// Pool users reserved and not yet landed or refused.
    pending: usize,
    /// Landed pool users, with their tags.
    landed: BTreeMap<SessionId, u64>,
}

#[derive(Debug, Default)]
pub(super) struct Shared {
    linked: bool,
    /// The core's own introductions in flight (pseudo-users and temporary users not yet in the state).
    core_pending: usize,
    pub(super) instances: BTreeMap<String, InstancePool>,
}

impl Shared {
    fn pending(&self) -> usize {
        self.core_pending + self.instances.values().map(|p| p.pending).sum::<usize>()
    }
}

/// The pool state every `Ctx` of the host reads: whether the link is ready, each instance's landed pool users, and
/// the users on their way. A `Ctx` reserves its pending users here at the call ([`Reservation`]); from then on each
/// instance's [`PoolUsers`] tracker keeps its share in step.
///
/// # Counting is conservative
///
/// [`crate::Ctx::spawn_users`] adds the users of its member in the published state to the users pending here. A user
/// moves from one to the other when it lands, so the two must never both miss it:
///
/// - the actor settles a landing user ([`PoolUsers::landed`]) only with a state it has already published to the
///   `Ctx`s (the snapshot they read);
/// - its reservation reads the published state under this lock.
///
/// So a `reserve` either runs before the settlement (the user is still pending here) or after it, and then after the
/// publication (the user is in the state it reads). Between publication and settlement it counts the user twice,
/// which can only refuse a batch that would have fit, never let one through that does not. For the same reason the
/// actor never takes this lock while it holds the snapshot's write lock.
///
/// [`PoolUsers`]: super::PoolUsers
/// [`PoolUsers::landed`]: super::PoolUsers::landed
#[derive(Debug, Default)]
pub struct PoolShared {
    inner: Mutex<Shared>,
}

impl PoolShared {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records whether the link is ready (the actor sets it on `Ready` and clears it on `Linked` and `Lost`).
    pub fn set_linked(&self, linked: bool) {
        self.lock().linked = linked;
    }

    /// Whether the link is ready.
    pub fn linked(&self) -> bool {
        self.lock().linked
    }

    /// Records how many of the core's own introductions (pseudo-users, temporary users) are in flight.
    pub fn set_core_pending(&self, n: usize) {
        self.lock().core_pending = n;
    }

    /// The landed pool users of `instance`.
    pub fn sessions(&self, instance: &str) -> BTreeSet<SessionId> {
        self.lock()
            .instances
            .get(instance)
            .map(|p| p.landed.keys().copied().collect())
            .unwrap_or_default()
    }

    /// The landed pool users of `instance`: tag and session, by session.
    pub fn landed_users(&self, instance: &str) -> Vec<(u64, SessionId)> {
        self.lock()
            .instances
            .get(instance)
            .map(|p| p.landed.iter().map(|(s, t)| (*t, *s)).collect())
            .unwrap_or_default()
    }

    /// Whether `session` is a landed pool user of `instance`.
    pub fn owns(&self, instance: &str, session: SessionId) -> bool {
        self.lock()
            .instances
            .get(instance)
            .is_some_and(|p| p.landed.contains_key(&session))
    }

    /// The instance each of `sessions` is a landed pool user of, for those that are one (under one lock).
    pub fn owners(
        &self,
        sessions: impl IntoIterator<Item = SessionId>,
    ) -> Vec<(SessionId, String)> {
        let shared = self.lock();
        sessions
            .into_iter()
            .filter_map(|s| {
                shared
                    .instances
                    .iter()
                    .find(|(_, p)| p.landed.contains_key(&s))
                    .map(|(instance, _)| (s, instance.clone()))
            })
            .collect()
    }

    /// Whether `session` is a landed pool user of any instance.
    pub fn is_pool_user(&self, session: SessionId) -> bool {
        self.lock()
            .instances
            .values()
            .any(|p| p.landed.contains_key(&session))
    }

    /// Whether `instance` has pool users, pending or landed, or users reserved on their way to the core.
    pub fn holds(&self, instance: &str) -> bool {
        self.lock().instances.contains_key(instance)
    }

    /// Every instance's pending pool users plus the core's introductions in flight.
    pub fn pending(&self) -> usize {
        self.lock().pending()
    }

    /// How many users fit a grant of `max` users with `on_member()` users in the published state and
    /// [`Self::pending`] on their way, as [`Self::reserve`] counts them (`on_member` is called under the lock).
    pub(crate) fn fit(&self, max: u16, on_member: impl FnOnce() -> usize) -> usize {
        let shared = self.lock();
        fit(max, on_member() + shared.pending())
    }

    /// Reserves `n` pending users for `instance` if they fit a grant of `max` users with `on_member()` users in the
    /// published state and [`Self::pending`] on their way; otherwise returns how many would fit. `on_member` is
    /// called under the lock (see the type's docs): it must read the published state and take no other pool lock.
    /// The reservation is released when it is dropped, except for the users a tracker took from it
    /// ([`PoolUsers::begin`]).
    ///
    /// [`PoolUsers::begin`]: super::PoolUsers::begin
    pub(crate) fn reserve(
        self: &Arc<Self>,
        instance: &str,
        n: usize,
        max: u16,
        on_member: impl FnOnce() -> usize,
    ) -> Result<Reservation, usize> {
        let mut shared = self.lock();
        let fit = fit(max, on_member() + shared.pending());
        if n > fit {
            return Err(fit);
        }
        shared
            .instances
            .entry(instance.to_owned())
            .or_default()
            .pending += n;
        Ok(Reservation {
            shared: Arc::clone(self),
            instance: instance.to_owned(),
            count: n,
        })
    }

    /// `n` pending users of `instance` are no longer pending (refused, timed out, released).
    pub(super) fn settle(&self, instance: &str, n: usize) {
        let mut shared = self.lock();
        if let Some(p) = shared.instances.get_mut(instance) {
            p.pending = p.pending.saturating_sub(n);
            Self::drop_if_empty(&mut shared, instance);
        }
    }

    /// One pending user of `instance`, tagged `tag`, landed as `session`. Nothing if the instance has no share (it
    /// was forgotten).
    pub(super) fn landed(&self, instance: &str, session: SessionId, tag: u64) {
        if let Some(p) = self.lock().instances.get_mut(instance) {
            p.pending = p.pending.saturating_sub(1);
            p.landed.insert(session, tag);
        }
    }

    /// `session`, tagged `tag`, is a landed pool user of `instance`, handed over by a hot upgrade.
    pub(super) fn restore_landed(&self, instance: &str, session: SessionId, tag: u64) {
        self.lock()
            .instances
            .entry(instance.to_owned())
            .or_default()
            .landed
            .insert(session, tag);
    }

    /// The pool user `session` of `instance` is gone.
    pub(super) fn gone(&self, instance: &str, session: SessionId) {
        let mut shared = self.lock();
        if let Some(p) = shared.instances.get_mut(instance) {
            p.landed.remove(&session);
            Self::drop_if_empty(&mut shared, instance);
        }
    }

    /// Releases `pending` pending users and the landed `sessions` of `instance`, as one change.
    pub(super) fn forget(
        &self,
        instance: &str,
        pending: usize,
        sessions: impl Iterator<Item = SessionId>,
    ) {
        let mut shared = self.lock();
        if let Some(p) = shared.instances.get_mut(instance) {
            p.pending = p.pending.saturating_sub(pending);
            for s in sessions {
                p.landed.remove(&s);
            }
            Self::drop_if_empty(&mut shared, instance);
        }
    }

    /// Removes the share of `instance` once it holds nothing.
    fn drop_if_empty(shared: &mut Shared, instance: &str) {
        if shared
            .instances
            .get(instance)
            .is_some_and(|p| p.pending == 0 && p.landed.is_empty())
        {
            shared.instances.remove(instance);
        }
    }

    /// Test support: `session` is a landed pool user of `instance` (tagged with its number), as if reserved and
    /// landed.
    #[cfg(any(test, feature = "testkit"))]
    pub fn land_for_test(&self, instance: &str, session: SessionId) {
        let tag = u64::try_from(session.0).unwrap_or(u64::MAX);
        self.restore_landed(instance, session, tag);
    }

    /// Test support: the landed pool user `session` of `instance` is gone.
    #[cfg(test)]
    pub(crate) fn leave_for_test(&self, instance: &str, session: SessionId) {
        self.gone(instance, session);
    }
}

/// Pending users reserved in [`PoolShared`] by a `Ctx`, on their way to the core actor. Dropped, it releases those a
/// tracker did not take ([`PoolUsers::begin`]).
///
/// [`PoolUsers::begin`]: super::PoolUsers::begin
pub struct Reservation {
    shared: Arc<PoolShared>,
    instance: String,
    count: usize,
}

impl Reservation {
    /// Takes one reserved user for a tracker of `instance`: `false` when none is left or the reservation is another
    /// instance's.
    pub(super) fn claim(&mut self, instance: &str) -> bool {
        if self.count == 0 || self.instance != instance {
            return false;
        }
        self.count -= 1;
        true
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.count > 0 {
            self.shared.settle(&self.instance, self.count);
        }
    }
}

impl fmt::Debug for Reservation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reservation")
            .field("instance", &self.instance)
            .field("count", &self.count)
            .finish()
    }
}

/// A checked batch of pool users on its way from a `Ctx` to the core actor, with its reservation.
pub struct SpawnRequest {
    /// The users, checked, real names sanitised.
    pub users: Vec<UserSpec>,
    /// Their reservation in [`PoolShared`].
    pub reservation: Reservation,
}

impl fmt::Debug for SpawnRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpawnRequest")
            .field("users", &self.users.len())
            .finish_non_exhaustive()
    }
}
