//! The live state and the queries over it.

use std::sync::Arc;

use rustworld_mesh::State;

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
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use rustworld_mesh::SessionId;

    use crate::ctx::{Ctx, CtxParts};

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
