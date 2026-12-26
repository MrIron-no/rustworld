//! The live state and the queries over it.

use std::sync::Arc;

use rustworld_mesh::{SessionId, State};

use crate::Scope;
use crate::query::NetQuery;

use super::Ctx;

impl Ctx {
    /// Latest live state: the truth about the network. Events are notifications of its changes; a correction (a
    /// reorder in the mesh) changes it without one, so a cache folded from events may drift from it.
    pub fn snapshot(&self) -> Arc<State> {
        self.inner
            .parts
            .snapshot
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Queries over the latest live state (the one [`Self::snapshot`] returns): users by IP address, CIDR block,
    /// mask or realname, clone counts, G-lines, jupes, servers and channels. The address index is built on the first
    /// call for each state and shared with every other module, so later calls are cheap.
    pub fn net(&self) -> NetQuery {
        self.inner.parts.net_cache.query(self.snapshot())
    }

    /// The TLS client certificate fingerprint of user `session` in the latest live state: the SHA-256 of the
    /// certificate, 64 lowercase hex digits, as ircu3 replicates it (rules version 2). `None` for a user without one,
    /// an unknown session, a network below rules 2, and whenever the module is not granted `user.tls.fingerprint`
    /// or the member's ircu3 grant lacks it (the state then carries no fingerprint). Read fingerprints here, not from
    /// [`State::tls_fingerprints`]: only this checks the module's grant.
    pub fn tls_fingerprint(&self, session: SessionId) -> Option<String> {
        if !self.granted().contains(&Scope::UserTlsFingerprint) {
            return None;
        }
        self.snapshot().tls_fingerprints.get(&session).cloned()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use std::collections::BTreeSet;

    use rustworld_mesh::SessionId;

    use crate::Scope;
    use crate::ctx::{Ctx, CtxParts};

    /// A context over a state where user 1 has a TLS fingerprint and user 2 none, granted `granted`.
    fn with_fingerprint(granted: BTreeSet<Scope>) -> Ctx {
        let (mut parts, _rx) = CtxParts::for_test("a");
        let mut state = rustworld_mesh::testkit::StateBuilder::new()
            .user(1, "n", "u", "h", "192.0.2.1")
            .user(2, "m", "u", "h", "192.0.2.2")
            .build();
        state.tls_fingerprints.insert(SessionId(1), "ab".repeat(32));
        *parts.snapshot.write().unwrap() = Arc::new(state);
        parts.granted = granted;
        Ctx::new(parts)
    }

    #[test]
    fn a_tls_fingerprint_needs_the_scope() {
        let ctx = with_fingerprint(BTreeSet::from([Scope::UserTlsFingerprint]));
        assert_eq!(ctx.tls_fingerprint(SessionId(1)), Some("ab".repeat(32)));
        assert_eq!(ctx.tls_fingerprint(SessionId(2)), None);
        assert_eq!(ctx.tls_fingerprint(SessionId(3)), None);
        let ctx = with_fingerprint(BTreeSet::from([Scope::Pseudo]));
        assert_eq!(ctx.tls_fingerprint(SessionId(1)), None);
    }

    #[test]
    fn net_binds_to_the_snapshot_and_shares_its_index() {
        let (parts, _rx) = CtxParts::for_test("a");
        let snapshot = Arc::clone(&parts.snapshot);
        let cache = Arc::clone(&parts.net_cache);
        let a = Ctx::new(parts);
        let (mut other, _rx2) = CtxParts::for_test("b");
        other.snapshot = Arc::clone(&snapshot);
        other.net_cache = cache;
        let b = Ctx::new(other);

        let first = a.net();
        assert!(std::ptr::eq(first.state(), &*a.snapshot()));
        // Same state: one index, shared by every module.
        assert!(Arc::ptr_eq(first.index(), a.net().index()));
        assert!(Arc::ptr_eq(first.index(), b.net().index()));

        // A new state (the actor replaces the `Arc`): a new index, bound to it.
        let next = Arc::new(
            rustworld_mesh::testkit::StateBuilder::new()
                .user(1, "n", "u", "h", "192.0.2.1")
                .build(),
        );
        *snapshot.write().unwrap() = Arc::clone(&next);
        let second = b.net();
        assert!(std::ptr::eq(second.state(), &*next));
        assert!(!Arc::ptr_eq(first.index(), second.index()));
        assert_eq!(
            second.users_by_ip("192.0.2.1".parse().unwrap()),
            vec![SessionId(1)]
        );
        assert!(Arc::ptr_eq(second.index(), a.net().index()));
    }
}
