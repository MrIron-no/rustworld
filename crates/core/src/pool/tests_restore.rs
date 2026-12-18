//! Unit tests of a hot upgrade's restore of pool users: whose users a restored tracker keeps.

use std::sync::Arc;

use ircu3_core::ids::ServerId;
use rustworld_mesh::testkit::{DEFAULT_OWNER, sid};

use crate::event::PoolEvent;

use super::tests::{spec, state, with_user};
use super::*;

/// A session another instance restored first stays that instance's: it is neither restored again nor handed back to
/// be quit.
#[test]
fn a_session_restored_by_another_instance_is_not_taken_over() {
    let shared = Arc::new(PoolShared::default());
    let (_a, rejected) =
        PoolUsers::restore(Arc::clone(&shared), "a", vec![(sid(10), spec(1, "one"))]);
    assert!(rejected.is_empty());
    let (b, rejected) = PoolUsers::restore(
        Arc::clone(&shared),
        "b",
        vec![(sid(10), spec(1, "one")), (sid(20), spec(2, "two"))],
    );
    assert!(rejected.is_empty(), "{rejected:?}");
    assert_eq!(b.sessions(), BTreeSet::from([sid(20)]));
    assert!(shared.owns("a", sid(10)));
    assert!(!shared.owns("b", sid(10)));
    assert!(shared.is_pool_user(sid(10)) && shared.is_pool_user(sid(20)));
    assert!(!shared.is_pool_user(sid(30)));
}

/// The first announcement keeps only the restored users of this member: one the state shows on another server is let
/// go, without an event, and is not quit.
#[test]
fn the_announcement_keeps_only_users_of_this_member() {
    let shared = Arc::new(PoolShared::default());
    let (mut pool, _) = PoolUsers::restore(
        Arc::clone(&shared),
        "a",
        vec![(sid(10), spec(1, "one")), (sid(20), spec(2, "two"))],
    );
    // Session 10 is on the hub (the test builder's default owner); 20 on this member.
    let mut state = with_user(&with_user(&state(10, 0), 10, "one"), 20, "two");
    let ours = ServerId(7);
    assert_ne!(DEFAULT_OWNER.server, ours);
    state.users.get_mut(&sid(20)).unwrap().owner.server = ours;
    assert_eq!(
        pool.announce(&state, ours),
        [PoolEvent::Landed {
            tag: 2,
            session: sid(20)
        }]
    );
    assert_eq!(pool.sessions(), BTreeSet::from([sid(20)]));
    assert!(!shared.owns("a", sid(10)));
    assert_eq!(
        pool.forget(),
        BTreeSet::from([sid(20)]),
        "the foreign user is not quit"
    );
}

/// A spec handed over by a RustWorld from before `tls` reads as connected over TLS.
#[test]
fn a_spec_handed_over_without_tls_reads_as_tls() {
    let spec = UserSpec {
        tls: false,
        ..spec(1, "one")
    };
    let mut json = serde_json::to_value(&spec).unwrap();
    assert_eq!(
        json.as_object_mut().unwrap().remove("tls"),
        Some(false.into())
    );
    let read: UserSpec = serde_json::from_value(json).unwrap();
    assert_eq!(read, UserSpec { tls: true, ..spec });
}
