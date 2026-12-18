//! Unit tests of the user pool tracker and its counts.

use std::sync::Arc;

use ircu3_core::ids::{Incarnation, OriginId, ServerId};
use ircu3_core::netconfig::NetConfig;
use rustworld_mesh::testkit::{DEFAULT_OWNER, StateBuilder, sid};
use rustworld_mesh::{Action, ActionId};
use tokio::time::Instant;

use crate::event::{GoneReason, PoolEvent};

use super::*;

const MEMBER: &str = "rw.example";

pub(super) fn spec(tag: u64, nick: &str) -> UserSpec {
    UserSpec {
        tls: true,
        tag,
        nick: nick.into(),
        ident: "clone".into(),
        host: "clone.test".into(),
        ip: Some("10.1.2.3".parse().unwrap()),
        realname: "Clone\r\nname".into(),
        umodes: "+i".into(),
        account: None,
    }
}

fn grant(scopes: &[Scope]) -> BTreeSet<Scope> {
    scopes.iter().copied().collect()
}

/// A network config with RustWorld's member `MEMBER` (id 7) granted `max` pseudo-users, and a hub (id 1).
fn netconfig(max: u16) -> NetConfig {
    let member = |id: u32, name: &str, role: &str| {
        serde_json::json!({
            "id": id, "name": name, "role": role, "votes": 1, "cert_sha256": "ab".repeat(32),
        })
    };
    serde_json::from_value(serde_json::json!({
        "version": 1,
        "name": "testnet",
        "admin_key": "0123456789abcdef".repeat(4),
        "members": [member(1, "hub.example.net", "hub"), member(7, MEMBER, "service")],
        "links": [],
        "services": [{"member": MEMBER, "scopes": ["pseudo"], "max_pseudo_users": max}],
    }))
    .unwrap()
}

/// A state with the config of [`netconfig`]`(max)`, `ours` users on RustWorld's member (sessions 100..) and two
/// users on the hub.
pub(super) fn state(max: u16, ours: u128) -> State {
    let mut b = StateBuilder::new()
        .netconfig(netconfig(max))
        .user(1, "hubuser1", "u", "h", "10.0.0.1")
        .user(2, "hubuser2", "u", "h", "10.0.0.2");
    for i in 0..ours {
        b = b.user(100 + i, &format!("ours{i}"), "u", "h", "127.0.0.1");
    }
    let mut state = b.build();
    for i in 0..ours {
        state.users.get_mut(&sid(100 + i)).unwrap().owner = OriginId {
            server: ServerId(7),
            incarnation: Incarnation(1),
        };
    }
    state
}

pub(super) fn with_user(state: &State, session: u128, nick: &str) -> State {
    let mut s = state.clone();
    let user = StateBuilder::new()
        .user(session, nick, "clone", "clone.test", "10.1.2.3")
        .build()
        .users
        .remove(&sid(session))
        .unwrap();
    s.nicks
        .insert(ircu3_core::rules::casefold_rfc1459(nick), sid(session));
    s.users.insert(sid(session), user);
    s
}

fn without_user(state: &State, session: u128) -> State {
    let mut s = state.clone();
    s.users.remove(&sid(session));
    s
}

/// A tracker of instance `a` over `shared`.
fn tracker(shared: &Arc<PoolShared>) -> PoolUsers {
    PoolUsers::new(Arc::clone(shared), "a")
}

/// `users` reserved for instance `a` in `shared` (room for 1000), as a `Ctx` sends them.
fn request(shared: &Arc<PoolShared>, users: Vec<UserSpec>) -> SpawnRequest {
    let reservation = shared.reserve("a", users.len(), 1000, || 0).unwrap();
    SpawnRequest { users, reservation }
}

#[test]
fn prepare_checks_scopes_identity_and_tags_and_sanitises() {
    let pseudo = grant(&[Scope::Pseudo]);
    let users = prepare("m", &pseudo, vec![spec(1, "a"), spec(2, "b")]).unwrap();
    assert_eq!(users.len(), 2);
    assert_eq!(users[0].realname, "Clone  name");
    assert!(matches!(
        prepare("m", &grant(&[]), vec![spec(1, "a")]),
        Err(SpawnError::NotAllowed(e)) if e.contains("pseudo")
    ));
    let account = UserSpec {
        account: Some("acct".into()),
        ..spec(2, "b")
    };
    assert!(matches!(
        prepare("m", &pseudo, vec![spec(1, "a"), account.clone()]),
        Err(SpawnError::NotAllowed(e)) if e.contains("account.set")
    ));
    assert!(
        prepare(
            "m",
            &grant(&[Scope::Pseudo, Scope::AccountSet]),
            vec![account]
        )
        .is_ok()
    );
    assert!(matches!(
        prepare("m", &pseudo, vec![spec(1, "a"), spec(2, "1bad")]),
        Err(SpawnError::Invalid(e)) if e.contains("nick")
    ));
    let bad_host = UserSpec {
        host: ":h".into(),
        ..spec(1, "a")
    };
    assert!(matches!(
        prepare("m", &pseudo, vec![bad_host]),
        Err(SpawnError::Invalid(_))
    ));
    assert!(matches!(
        prepare("m", &pseudo, vec![spec(1, "a"), spec(1, "b")]),
        Err(SpawnError::Invalid(e)) if e.contains("tag 1")
    ));
}

/// A spawn is held to the bounds a restore is: a real name or user modes one byte too long, or an account ircu3 would
/// not accept (too long, empty, a character it refuses), is refused as invalid; one at the bound passes.
#[test]
fn prepare_bounds_realname_umodes_and_account() {
    let granted = grant(&[Scope::Pseudo, Scope::AccountSet]);
    let long = |n: usize| "x".repeat(n);
    let umodes = |n: usize| format!("+{}", "i".repeat(n - 1));
    let at_bound = UserSpec {
        realname: long(MAX_REALNAME),
        umodes: umodes(MAX_UMODES),
        account: Some(long(ircu3_core::rules::ACCOUNTLEN)),
        ..spec(1, "a")
    };
    assert!(prepare("m", &granted, vec![at_bound.clone()]).is_ok());
    let over = [
        UserSpec {
            realname: long(MAX_REALNAME + 1),
            ..at_bound.clone()
        },
        UserSpec {
            umodes: umodes(MAX_UMODES + 1),
            ..at_bound.clone()
        },
        UserSpec {
            account: Some(long(ircu3_core::rules::ACCOUNTLEN + 1)),
            ..at_bound.clone()
        },
        UserSpec {
            account: Some("bad name".into()),
            ..at_bound.clone()
        },
        UserSpec {
            account: Some(String::new()),
            ..at_bound.clone()
        },
    ];
    for (i, user) in over.into_iter().enumerate() {
        assert!(
            matches!(
                prepare("m", &granted, vec![spec(9, "b"), user]),
                Err(SpawnError::Invalid(_))
            ),
            "case {i}"
        );
    }
}

#[test]
fn grant_and_member_users_come_from_the_state() {
    let s = state(10, 3);
    assert_eq!(max_pseudo_users(&s, MEMBER), Some(10));
    assert_eq!(max_pseudo_users(&s, "other.example"), None);
    assert_eq!(max_pseudo_users(&State::new(), MEMBER), None);
    assert_eq!(users_on_member(&s, MEMBER), 3);
    assert_eq!(users_on_member(&s, "hub.example.net"), 2);
    assert_eq!(users_on_member(&State::new(), MEMBER), 0);
}

#[test]
fn too_many_counts_existing_and_pending_users() {
    assert_eq!(fit(10, 3), 7);
    assert_eq!(fit(4, 9), 0);
    let shared = Arc::new(PoolShared::default());
    // 10 granted, 3 in the state (the modules' pseudo-users, say), 1 core introduction in flight: 6 fit.
    shared.set_core_pending(1);
    assert_eq!(shared.reserve("a", 7, 10, || 3).unwrap_err(), 6);
    let first = shared.reserve("a", 4, 10, || 3).unwrap();
    assert_eq!(shared.pending(), 5);
    // Another instance sees them: 2 fit now.
    assert_eq!(shared.reserve("b", 3, 10, || 3).unwrap_err(), 2);
    let second = shared.reserve("b", 2, 10, || 3).unwrap();
    assert_eq!(shared.reserve("b", 1, 10, || 3).unwrap_err(), 0);
    // A dropped reservation is released.
    drop(second);
    assert_eq!(shared.pending(), 5);
    drop(first);
    assert_eq!(shared.pending(), 1);
    // A grant of no users fits none.
    assert_eq!(shared.reserve("a", 1, 0, || 0).unwrap_err(), 0);
}

/// A user the actor lands is counted at least once by a concurrent `reserve`, whatever the interleaving: the state
/// with it is published before it is settled, and `reserve` reads the published state under its lock.
#[test]
fn a_landing_user_is_never_counted_nowhere() {
    let shared = Arc::new(PoolShared::default());
    let base = state(3, 0);
    let published = std::sync::RwLock::new(Arc::new(base.clone()));
    let on_member = || users_on_member(&published.read().unwrap(), MEMBER);
    let mut pool = tracker(&shared);
    pool.begin(request(&shared, vec![spec(1, "one")]), Instant::now());
    pool.assigned(1, sid(100));
    let mut landed = with_user(&base, 100, "one");
    landed.users.get_mut(&sid(100)).unwrap().owner = OriginId {
        server: ServerId(7),
        incarnation: Incarnation(1),
    };
    // Before the publication: pending, not in the state. 3 granted, 1 used: 2 fit.
    assert_eq!(shared.reserve("b", 3, 3, on_member).unwrap_err(), 2);
    // Published, not yet settled: counted twice, which only ever refuses more.
    *published.write().unwrap() = Arc::new(landed.clone());
    assert_eq!(shared.reserve("b", 3, 3, on_member).unwrap_err(), 1);
    // Settled after the publication: in the state only.
    assert_eq!(pool.landed(&landed).len(), 1);
    assert_eq!(shared.pending(), 0);
    assert_eq!(shared.reserve("b", 3, 3, on_member).unwrap_err(), 2);
}

#[test]
fn spawn_bookkeeping_and_tag_echo() {
    let shared = Arc::new(PoolShared::default());
    let mut pool = tracker(&shared);
    let now = Instant::now();
    assert!(
        pool.begin(
            request(&shared, vec![spec(5, "five"), spec(3, "three")]),
            now
        )
        .is_empty()
    );
    assert_eq!(pool.pending_count(), 2);
    assert_eq!(pool.count(), 2);
    assert_eq!(shared.pending(), 2);
    assert_eq!(pool.waiting(), [3, 5]);
    let Some(Action::Introduce(p)) = pool.assigned(5, sid(500)) else {
        panic!("no introduce");
    };
    assert_eq!(p.session, sid(500));
    assert_eq!(p.nick, "five");
    assert_eq!(p.umodes, "+i");
    assert_eq!(p.ip, Some("10.1.2.3".parse().unwrap()));
    assert_eq!(pool.waiting(), [3]);
    assert_eq!(pool.assigned(9, sid(900)), None);
    // The wait starts at `begin` and starts again with the introduce.
    assert_eq!(pool.next_deadline(), Some(now + POOL_LAND_TIMEOUT));
    let later = now + Duration::from_secs(2);
    pool.introduce_sent(5, ActionId(1), later);
    assert_eq!(pool.next_deadline(), Some(now + POOL_LAND_TIMEOUT));
    pool.fail(3, "no session");
    assert_eq!(pool.next_deadline(), Some(later + POOL_LAND_TIMEOUT));
    // A tag in use, pending or (below) landed, is refused with the tag echoed, and its reservation released.
    assert_eq!(
        pool.begin(request(&shared, vec![spec(5, "again")]), now),
        [PoolEvent::Refused {
            tag: 5,
            reason: "tag 5 is already in use".into()
        }]
    );
    assert_eq!(shared.pending(), 1);
    assert_eq!(pool.count(), 1);
}

#[test]
fn the_land_timeout_is_ten_seconds() {
    assert_eq!(POOL_LAND_TIMEOUT, Duration::from_secs(10));
}

#[test]
fn users_land_by_the_state_not_by_the_outcome() {
    let shared = Arc::new(PoolShared::default());
    let mut pool = tracker(&shared);
    let now = Instant::now();
    pool.begin(request(&shared, vec![spec(1, "one"), spec(2, "two")]), now);
    pool.assigned(1, sid(10));
    pool.assigned(2, sid(20));
    pool.introduce_sent(1, ActionId(1), now);
    pool.introduce_sent(2, ActionId(2), now);
    let base = state(10, 0);
    assert!(pool.landed(&base).is_empty());
    let s = with_user(&base, 20, "two");
    assert_eq!(
        pool.landed(&s),
        [PoolEvent::Landed {
            tag: 2,
            session: sid(20)
        }]
    );
    assert!(pool.landed(&s).is_empty());
    assert_eq!(pool.pending_count(), 1);
    assert_eq!(pool.landed_count(), 1);
    assert_eq!(pool.tag_of(sid(20)), Some(2));
    assert_eq!(pool.sessions(), BTreeSet::from([sid(20)]));
    // The shared bookkeeping follows: one pending, one landed and owned.
    assert_eq!(shared.pending(), 1);
    assert_eq!(shared.sessions("a"), BTreeSet::from([sid(20)]));
    assert!(shared.owns("a", sid(20)));
    assert!(!shared.owns("b", sid(20)));
    // A landed user's introduce id is no longer known.
    assert_eq!(pool.refused(ActionId(2), "late"), None);
    assert!(matches!(
        &pool.begin(request(&shared, vec![spec(2, "dup")]), now)[..],
        [PoolEvent::Refused { tag: 2, .. }]
    ));
    assert_eq!(shared.pending(), 1);
}

#[test]
fn refused_and_expired_users_are_reported_with_their_tag_and_released() {
    let shared = Arc::new(PoolShared::default());
    let mut pool = tracker(&shared);
    let now = Instant::now();
    pool.begin(
        request(
            &shared,
            vec![spec(1, "one"), spec(2, "two"), spec(3, "three")],
        ),
        now,
    );
    pool.assigned(1, sid(10));
    pool.assigned(2, sid(20));
    pool.introduce_sent(1, ActionId(11), now);
    pool.introduce_sent(2, ActionId(12), now + Duration::from_secs(5));
    assert_eq!(pool.refused(ActionId(99), "nick in use"), None);
    assert_eq!(
        pool.refused(ActionId(11), "nick one is in use"),
        Some(PoolEvent::Refused {
            tag: 1,
            reason: "nick one is in use".into()
        })
    );
    assert_eq!(
        pool.fail(3, "no session from the mesh"),
        Some(PoolEvent::Refused {
            tag: 3,
            reason: "no session from the mesh".into()
        })
    );
    assert_eq!(pool.fail(3, "again"), None);
    assert_eq!(shared.pending(), 1);
    assert!(pool.expired(now + POOL_LAND_TIMEOUT).is_empty());
    let expired = pool.expired(now + POOL_LAND_TIMEOUT + Duration::from_secs(5));
    assert_eq!(expired.len(), 1);
    assert!(
        matches!(&expired[0], (PoolEvent::Refused { tag: 2, reason }, Some(s)) if reason.contains("10s") && *s == sid(20))
    );
    assert_eq!(pool.count(), 0);
    assert_eq!(shared.pending(), 0);
}

#[test]
fn a_user_never_given_a_session_expires() {
    let shared = Arc::new(PoolShared::default());
    let mut pool = tracker(&shared);
    let now = Instant::now();
    pool.begin(request(&shared, vec![spec(1, "one")]), now);
    let expired = pool.expired(now + POOL_LAND_TIMEOUT);
    assert!(matches!(
        &expired[..],
        [(PoolEvent::Refused { tag: 1, .. }, None)]
    ));
    assert_eq!(shared.pending(), 0);
}

#[test]
fn gone_users_are_detected_by_the_state_and_released() {
    let shared = Arc::new(PoolShared::default());
    let mut pool = tracker(&shared);
    pool.begin(
        request(&shared, vec![spec(1, "one"), spec(2, "two")]),
        Instant::now(),
    );
    pool.assigned(1, sid(10));
    pool.assigned(2, sid(20));
    let s = with_user(&with_user(&state(10, 0), 10, "one"), 20, "two");
    assert_eq!(pool.landed(&s).len(), 2);
    assert!(pool.departed(&s, |_| GoneReason::Quit).is_empty());
    let after = without_user(&s, 10);
    assert_eq!(
        pool.departed(&after, |s| if s == sid(10) {
            GoneReason::Killed
        } else {
            GoneReason::Quit
        }),
        [PoolEvent::Gone {
            session: sid(10),
            tag: 1,
            reason: GoneReason::Killed
        }]
    );
    assert_eq!(pool.tag_of(sid(10)), None);
    assert!(!shared.owns("a", sid(10)));
    assert_eq!(
        pool.gone(sid(20), GoneReason::Collided),
        Some(PoolEvent::Gone {
            session: sid(20),
            tag: 2,
            reason: GoneReason::Collided
        })
    );
    assert_eq!(pool.gone(sid(20), GoneReason::Split), None);
    assert_eq!(pool.count(), 0);
    assert!(shared.sessions("a").is_empty());
}

#[test]
fn forget_releases_everything_and_returns_the_sessions_to_quit() {
    let shared = Arc::new(PoolShared::default());
    let mut pool = tracker(&shared);
    pool.begin(
        request(
            &shared,
            vec![spec(1, "one"), spec(2, "two"), spec(3, "three")],
        ),
        Instant::now(),
    );
    pool.assigned(1, sid(10));
    pool.assigned(2, sid(20));
    pool.landed(&with_user(&state(10, 0), 10, "one"));
    // Another load of the same instance has a reservation in flight: forgetting leaves it alone.
    let other = shared.reserve("a", 1, 1000, || 0).unwrap();
    assert_eq!(shared.pending(), 3);
    assert_eq!(pool.forget(), BTreeSet::from([sid(10), sid(20)]));
    assert_eq!(pool.count(), 0);
    assert_eq!(shared.pending(), 1);
    assert!(!shared.owns("a", sid(10)));
    // Nothing more happens to the shared bookkeeping, not even when the tracker is dropped.
    assert_eq!(pool.gone(sid(10), GoneReason::Quit), None);
    drop(pool);
    assert_eq!(shared.pending(), 1);
    drop(other);
    assert_eq!(shared.pending(), 0);
}

#[test]
fn a_dropped_tracker_releases_its_users() {
    let shared = Arc::new(PoolShared::default());
    let mut pool = tracker(&shared);
    pool.begin(
        request(&shared, vec![spec(1, "one"), spec(2, "two")]),
        Instant::now(),
    );
    pool.assigned(1, sid(10));
    pool.landed(&with_user(&state(10, 0), 10, "one"));
    assert_eq!(shared.pending(), 1);
    drop(pool);
    assert_eq!(shared.pending(), 0);
    assert!(shared.sessions("a").is_empty());
    // The entry is gone and is not recreated by a late settlement.
    shared.landed("a", sid(10), 1);
    shared.gone("a", sid(10));
    assert!(!shared.lock().instances.contains_key("a"));
}

#[test]
fn link_loss_splits_the_landed_and_refuses_the_pending() {
    let shared = Arc::new(PoolShared::default());
    let mut pool = tracker(&shared);
    pool.begin(
        request(&shared, vec![spec(1, "one"), spec(2, "two")]),
        Instant::now(),
    );
    pool.assigned(1, sid(10));
    pool.assigned(2, sid(20));
    pool.introduce_sent(2, ActionId(7), Instant::now());
    pool.landed(&with_user(&state(10, 0), 10, "one"));
    assert_eq!(
        pool.lost("link lost: gone"),
        [
            PoolEvent::Gone {
                session: sid(10),
                tag: 1,
                reason: GoneReason::Split
            },
            PoolEvent::Refused {
                tag: 2,
                reason: "link lost: gone".into()
            }
        ]
    );
    assert_eq!(pool.count(), 0);
    assert_eq!(shared.pending(), 0);
    assert!(shared.sessions("a").is_empty());
    // The introduce is forgotten: its refusal comes to nothing.
    assert_eq!(pool.refused(ActionId(7), "nick in use"), None);
}

mod drop_warning {
    use std::sync::Mutex;

    use tracing::{Event, Level};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

    use super::*;

    type Seen = Arc<Mutex<Vec<Level>>>;

    struct Capture(Seen);

    impl<S: tracing::Subscriber> Layer<S> for Capture {
        fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
            self.0.lock().unwrap().push(*event.metadata().level());
        }
    }

    fn warnings(f: impl FnOnce()) -> usize {
        let seen = Seen::default();
        let subscriber = tracing_subscriber::registry().with(Capture(Arc::clone(&seen)));
        tracing::subscriber::with_default(subscriber, f);
        seen.lock()
            .unwrap()
            .iter()
            .filter(|l| **l == Level::WARN)
            .count()
    }

    #[test]
    fn dropping_a_tracker_that_still_holds_sessions_warns() {
        let shared = Arc::new(PoolShared::default());
        let mut pool = tracker(&shared);
        pool.begin(request(&shared, vec![spec(1, "one")]), Instant::now());
        pool.assigned(1, sid(10));
        pool.landed(&with_user(&state(10, 0), 10, "one"));
        assert_eq!(warnings(|| drop(pool)), 1);
    }

    #[test]
    fn dropping_a_forgotten_or_empty_tracker_is_quiet() {
        let shared = Arc::new(PoolShared::default());
        let mut pool = tracker(&shared);
        pool.begin(request(&shared, vec![spec(1, "one")]), Instant::now());
        pool.assigned(1, sid(10));
        pool.landed(&with_user(&state(10, 0), 10, "one"));
        assert_eq!(pool.forget(), BTreeSet::from([sid(10)]));
        assert_eq!(warnings(|| drop(pool)), 0);
        assert_eq!(warnings(|| drop(tracker(&shared))), 0);
    }
}

#[test]
fn holds_tells_whether_an_instance_has_users_or_reservations() {
    let shared = Arc::new(PoolShared::default());
    assert!(!shared.holds("a"));
    let reservation = shared.reserve("a", 1, 10, || 0).unwrap();
    assert!(shared.holds("a"));
    let mut pool = tracker(&shared);
    pool.begin(
        SpawnRequest {
            users: vec![spec(1, "one")],
            reservation,
        },
        Instant::now(),
    );
    assert!(shared.holds("a"));
    assert!(!shared.holds("b"));
    pool.assigned(1, sid(10));
    pool.landed(&with_user(&state(10, 0), 10, "one"));
    assert!(shared.holds("a"));
    pool.forget();
    assert!(!shared.holds("a"));
}

/// A session is taken only for the request it answers: a stale reply (of a refused user, or of an earlier user with
/// the same tag) is not assigned, and a user given a session is never given another.
#[test]
fn a_session_is_taken_only_for_its_own_request() {
    let shared = Arc::new(PoolShared::default());
    let mut pool = tracker(&shared);
    pool.begin(
        request(&shared, vec![spec(1, "one"), spec(2, "two")]),
        Instant::now(),
    );
    assert!(pool.needs_session(1));
    pool.requested(1, 7);
    assert!(!pool.needs_session(1));
    assert_eq!(pool.waiting(), [2]);
    assert_eq!(pool.session_for(1, 6, sid(10)), None);
    assert!(pool.session_failed(1, 6, "gone").is_none());
    let Some(Action::Introduce(p)) = pool.session_for(1, 7, sid(10)) else {
        panic!("no introduce");
    };
    assert_eq!(p.session, sid(10));
    // Answered: the same request, or a later one, gets nothing.
    assert_eq!(pool.session_for(1, 7, sid(11)), None);
    assert!(pool.session_failed(1, 7, "late").is_none());
    assert!(!pool.needs_session(1));
    // A failed request refuses its user; a reply after it is dropped.
    pool.requested(2, 8);
    assert_eq!(
        pool.session_failed(2, 8, "no session"),
        Some(PoolEvent::Refused {
            tag: 2,
            reason: "no session".into()
        })
    );
    assert_eq!(pool.session_for(2, 8, sid(20)), None);
    assert!(!pool.needs_session(2));
    assert_eq!(shared.pending(), 1);
    // A new user with tag 2 waits for its own request.
    pool.begin(request(&shared, vec![spec(2, "two")]), Instant::now());
    assert_eq!(pool.session_for(2, 8, sid(21)), None);
    assert!(pool.needs_session(2));
}

/// What a hot upgrade hands over: the landed users with their specs and sessions, and the pending users' tags with
/// the session each was given, if any. Reading it changes nothing.
#[test]
fn a_tracker_lists_what_a_hot_upgrade_hands_over() {
    let shared = Arc::new(PoolShared::default());
    let mut pool = tracker(&shared);
    pool.begin(
        request(
            &shared,
            vec![spec(1, "one"), spec(2, "two"), spec(3, "three")],
        ),
        Instant::now(),
    );
    pool.assigned(1, sid(10));
    pool.assigned(2, sid(20));
    pool.landed(&with_user(&state(10, 0), 10, "one"));
    assert_eq!(
        pool.landed_users().collect::<Vec<_>>(),
        [(sid(10), &spec(1, "one"))]
    );
    assert_eq!(
        pool.pending_users().collect::<Vec<_>>(),
        [(2, Some(sid(20))), (3, None)]
    );
    assert_eq!(pool.count(), 3);
    assert_eq!(shared.pending(), 2);
    assert!(shared.owns("a", sid(10)));
}

/// A restored tracker owns its users and counts them in the shared state at once; its first announcement says
/// `Landed` for each user in the state and `Gone { Split }` for each that is not. A second user with a restored tag
/// is not restored and comes back for the core to quit; a session listed twice is restored once and never comes
/// back, since quitting it would quit the restored user.
#[test]
fn a_restored_tracker_owns_its_users_and_announces_them() {
    let shared = Arc::new(PoolShared::default());
    let (mut pool, rejected) = PoolUsers::restore(
        Arc::clone(&shared),
        "a",
        vec![
            (sid(10), spec(1, "one")),
            (sid(20), spec(2, "two")),
            (sid(30), spec(1, "dup")),
            (sid(10), spec(4, "dup")),
        ],
    );
    assert_eq!(rejected, [sid(30)]);
    assert_eq!(pool.landed_count(), 2);
    assert_eq!(pool.tag_of(sid(10)), Some(1));
    assert_eq!(pool.tag_of(sid(20)), Some(2));
    assert!(shared.owns("a", sid(10)) && shared.owns("a", sid(20)));
    assert_eq!(shared.pending(), 0);
    // A tag in use stays refused after a restore.
    assert_eq!(
        pool.begin(request(&shared, vec![spec(2, "again")]), Instant::now()),
        [PoolEvent::Refused {
            tag: 2,
            reason: "tag 2 is already in use".into()
        }]
    );
    let state = with_user(&state(10, 0), 10, "one");
    assert_eq!(
        pool.announce(&state, DEFAULT_OWNER.server),
        [
            PoolEvent::Landed {
                tag: 1,
                session: sid(10)
            },
            PoolEvent::Gone {
                session: sid(20),
                tag: 2,
                reason: GoneReason::Split
            }
        ]
    );
    assert_eq!(pool.sessions(), BTreeSet::from([sid(10)]));
    assert!(!shared.owns("a", sid(20)));
    // Forgotten as usual: its users are quit.
    assert_eq!(pool.forget(), BTreeSet::from([sid(10)]));
    assert!(!shared.holds("a"));
}

/// A restored spec is checked like a spawned one (nick, ident, host) and its other strings are capped: a malformed
/// or oversized one is not restored and comes back for the core to quit.
#[test]
fn a_restore_rejects_malformed_or_oversized_specs() {
    let shared = Arc::new(PoolShared::default());
    let long = |n: usize| "x".repeat(n);
    let (pool, rejected) = PoolUsers::restore(
        Arc::clone(&shared),
        "a",
        vec![
            (sid(10), spec(1, "one")),
            (sid(20), spec(2, "bad nick")),
            (
                sid(30),
                UserSpec {
                    realname: long(MAX_REALNAME + 1),
                    ..spec(3, "three")
                },
            ),
            (
                sid(40),
                UserSpec {
                    umodes: long(MAX_UMODES + 1),
                    ..spec(4, "four")
                },
            ),
            (
                sid(50),
                UserSpec {
                    account: Some(long(ircu3_core::rules::ACCOUNTLEN + 1)),
                    ..spec(5, "five")
                },
            ),
            (
                sid(60),
                UserSpec {
                    realname: long(MAX_REALNAME),
                    umodes: long(MAX_UMODES),
                    account: Some(long(ircu3_core::rules::ACCOUNTLEN)),
                    ..spec(6, "six")
                },
            ),
        ],
    );
    assert_eq!(rejected, [sid(20), sid(30), sid(40), sid(50)]);
    assert_eq!(pool.sessions(), BTreeSet::from([sid(10), sid(60)]));
    assert!(!shared.owns("a", sid(20)));
}
