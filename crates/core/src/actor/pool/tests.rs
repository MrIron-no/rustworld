//! Unit tests of the actor's pool bookkeeping: landing only on a published state, and the reasons users are gone.

use rustworld_mesh::testkit::{DEFAULT_OWNER, StateBuilder, sid};

use crate::pool::{PoolShared, SpawnRequest, UserSpec};

use super::*;

fn spec(tag: u64, nick: &str) -> UserSpec {
    UserSpec {
        tls: true,
        tag,
        nick: nick.into(),
        ident: "clone".into(),
        host: "clone.test".into(),
        ip: None,
        realname: "Clone".into(),
        umodes: "+i".into(),
        account: None,
    }
}

/// Pools with instance `a`'s user `tag 1` given session 10 and `tag 2` session 20, both pending.
fn pools(shared: &Arc<PoolShared>) -> Pools {
    let mut users = PoolUsers::new(Arc::clone(shared), "a");
    let reservation = shared.reserve("a", 2, 100, || 0).unwrap();
    let request = SpawnRequest {
        users: vec![spec(1, "one"), spec(2, "two")],
        reservation,
    };
    assert!(users.begin(request, Instant::now()).is_empty());
    users.assigned(1, sid(10));
    users.assigned(2, sid(20));
    let mut pools = Pools::default();
    pools.by_instance.insert(
        "a".into(),
        Pool {
            users,
            kind: "cloner".into(),
            announce: false,
        },
    );
    pools
}

fn with_users(sessions: &[u128]) -> Arc<State> {
    let mut b = StateBuilder::new();
    for s in sessions {
        b = b.user(*s, &format!("u{s}"), "clone", "clone.test", "10.0.0.1");
    }
    Arc::new(b.build())
}

/// A state the actor holds but has not published lands nobody; once published, its users land.
#[test]
fn users_land_only_on_the_published_state() {
    let shared = Arc::new(PoolShared::default());
    let mut pools = pools(&shared);
    let snapshot = RwLock::new(Arc::new(State::new()));
    // The new state is the actor's, not yet stored in the snapshot.
    let next = with_users(&[10]);
    assert!(next.users.contains_key(&sid(10)));
    assert!(pools.settle(&snapshot, &BTreeMap::new()).is_empty());
    assert_eq!(shared.pending(), 2);
    assert!(shared.sessions("a").is_empty());
    *snapshot.write().unwrap() = next;
    assert_eq!(
        pools.settle(&snapshot, &BTreeMap::new()),
        [(
            "a".to_owned(),
            PoolEvent::Landed {
                tag: 1,
                session: sid(10)
            }
        )]
    );
    assert_eq!(shared.pending(), 1);
    assert!(shared.owns("a", sid(10)));
}

/// A landed user that leaves is gone for the reason of its removal, else as a quit; then it is forgotten.
#[test]
fn departures_take_their_reason_from_the_removals() {
    let shared = Arc::new(PoolShared::default());
    let mut pools = pools(&shared);
    let snapshot = RwLock::new(with_users(&[10, 20]));
    assert_eq!(pools.settle(&snapshot, &BTreeMap::new()).len(), 2);
    *snapshot.write().unwrap() = Arc::new(State::new());
    let removals = BTreeMap::from([(sid(10), GoneReason::Killed)]);
    assert_eq!(
        pools.settle(&snapshot, &removals),
        [
            (
                "a".to_owned(),
                PoolEvent::Gone {
                    session: sid(10),
                    tag: 1,
                    reason: GoneReason::Killed
                }
            ),
            (
                "a".to_owned(),
                PoolEvent::Gone {
                    session: sid(20),
                    tag: 2,
                    reason: GoneReason::Quit
                }
            )
        ]
    );
    assert!(pools.settle(&snapshot, &removals).is_empty());
    assert!(shared.sessions("a").is_empty());
}

#[test]
fn removals_tell_kills_collisions_and_quits_apart() {
    let killed = |n: u128, reason: &str| NetEvent::UserKilled {
        session: sid(n),
        nick: "x".into(),
        by: Some("oper".into()),
        reason: reason.into(),
    };
    let quit = |n: u128, reason: &str| NetEvent::UserQuit {
        session: sid(n),
        nick: "x".into(),
        reason: reason.into(),
        hinted: true,
    };
    let events = [
        killed(1, "spam"),
        killed(2, "Nick collision"),
        killed(3, "overruled by older nick"),
        quit(4, "Quit"),
        quit(5, "nick collision from same user@host"),
        NetEvent::Ready,
    ];
    assert_eq!(
        removals(&events),
        BTreeMap::from([
            (sid(1), GoneReason::Killed),
            (sid(2), GoneReason::Collided),
            (sid(3), GoneReason::Collided),
            (sid(4), GoneReason::Quit),
            (sid(5), GoneReason::Collided),
        ])
    );
}

#[test]
fn gone_labels_are_lower_case() {
    assert_eq!(gone_label(GoneReason::Quit), "quit");
    assert_eq!(gone_label(GoneReason::Killed), "killed");
    assert_eq!(gone_label(GoneReason::Collided), "collided");
    assert_eq!(gone_label(GoneReason::Split), "split");
}

/// Pools with instance `a`'s restored users `tag 1` (session 10) and `tag 2` (session 20), not announced yet, and
/// its users pending at freeze `tag 3` (session 30) and `tag 4` (no session).
fn restored(shared: &Arc<PoolShared>) -> Pools {
    let (users, rejected) = PoolUsers::restore(
        Arc::clone(shared),
        "a",
        [(sid(10), spec(1, "one")), (sid(20), spec(2, "two"))],
    );
    assert!(rejected.is_empty());
    let mut pools = Pools::default();
    pools.by_instance.insert(
        "a".into(),
        Pool {
            users,
            kind: "cloner".into(),
            announce: true,
        },
    );
    pools
        .handed
        .insert("a".into(), vec![(3, Some(sid(30))), (4, None)]);
    pools
}

/// A restored pool is left alone by settlements until it is announced; the announcement says `Landed` for each user
/// in the state, `Gone { Split }` for each that is not, then refuses the users pending at freeze with "hot upgrade";
/// later settlements are ordinary ones, and a second announcement says nothing.
#[test]
fn a_restored_pool_is_announced_once_then_settled() {
    let shared = Arc::new(PoolShared::default());
    let mut pools = restored(&shared);
    let snapshot = RwLock::new(with_users(&[10]));
    assert!(pools.settle(&snapshot, &BTreeMap::new()).is_empty());
    assert!(shared.owns("a", sid(20)));
    assert_eq!(pools.next_deadline(), None);
    assert_eq!(pools.take_handed_sessions(), [("a".to_owned(), sid(30))]);
    assert!(pools.take_handed_sessions().is_empty());
    let a = |e: PoolEvent| ("a".to_owned(), e);
    assert_eq!(
        pools.announce(&snapshot, DEFAULT_OWNER.server),
        [
            a(PoolEvent::Landed {
                tag: 1,
                session: sid(10)
            }),
            a(PoolEvent::Gone {
                session: sid(20),
                tag: 2,
                reason: GoneReason::Split
            }),
            a(PoolEvent::Refused {
                tag: 3,
                reason: POOL_HANDOVER_REASON.into()
            }),
            a(PoolEvent::Refused {
                tag: 4,
                reason: POOL_HANDOVER_REASON.into()
            }),
        ]
    );
    assert!(pools.announce(&snapshot, DEFAULT_OWNER.server).is_empty());
    assert!(pools.settle(&snapshot, &BTreeMap::new()).is_empty());
    *snapshot.write().unwrap() = with_users(&[]);
    assert_eq!(
        pools.settle(&snapshot, &BTreeMap::new()),
        [a(PoolEvent::Gone {
            session: sid(10),
            tag: 1,
            reason: GoneReason::Quit
        })]
    );
}

/// A link lost before the announcement releases the restored pool without an event and keeps the users pending at
/// freeze, to be refused once on the announcement.
#[test]
fn a_restored_pool_lost_before_its_announcement_is_released_silently() {
    let shared = Arc::new(PoolShared::default());
    let mut pools = restored(&shared);
    assert_eq!(
        pools.release_unannounced(),
        [("a".to_owned(), "cloner".to_owned())]
    );
    assert!(pools.by_instance.is_empty());
    assert!(!shared.holds("a"));
    assert!(pools.release_unannounced().is_empty());
    let snapshot = RwLock::new(with_users(&[10, 20]));
    assert_eq!(
        pools.announce(&snapshot, DEFAULT_OWNER.server),
        [3, 4].map(|tag| (
            "a".to_owned(),
            PoolEvent::Refused {
                tag,
                reason: POOL_HANDOVER_REASON.into()
            }
        ))
    );
    assert!(pools.announce(&snapshot, DEFAULT_OWNER.server).is_empty());
}

/// Only handed entries left: handed over again with an empty kind, for the restoring process to fill in.
#[test]
fn handed_entries_alone_are_handed_over_again() {
    let shared = Arc::new(PoolShared::default());
    let mut pools = restored(&shared);
    pools.release_unannounced();
    let blobs = pools.handover();
    assert_eq!(blobs.len(), 1);
    assert_eq!(
        (blobs[0].instance.as_str(), blobs[0].kind.as_str()),
        ("a", "")
    );
    assert!(blobs[0].landed.is_empty());
    assert_eq!(
        blobs[0].pending,
        [
            PendingPoolUserBlob {
                tag: 3,
                session: Some(sid(30))
            },
            PendingPoolUserBlob {
                tag: 4,
                session: None
            }
        ]
    );
}

/// The handover lists every pool's landed and pending users, and those still handed over, without changing any.
#[test]
fn the_handover_reads_the_pools_and_changes_nothing() {
    let shared = Arc::new(PoolShared::default());
    let mut pools = pools(&shared);
    let snapshot = RwLock::new(with_users(&[10]));
    pools.settle(&snapshot, &BTreeMap::new());
    pools.handed.insert("b".into(), vec![(7, None)]);
    let blobs = pools.handover();
    assert_eq!(blobs.len(), 2);
    assert_eq!(blobs[0].instance, "a");
    assert_eq!(blobs[0].kind, "cloner");
    assert_eq!(blobs[0].landed.len(), 1);
    assert_eq!(
        (blobs[0].landed[0].session, &blobs[0].landed[0].spec),
        (sid(10), &spec(1, "one"))
    );
    assert_eq!(
        blobs[0].pending,
        [PendingPoolUserBlob {
            tag: 2,
            session: Some(sid(20))
        }]
    );
    assert_eq!(
        (blobs[1].instance.as_str(), blobs[1].pending.as_slice()),
        (
            "b",
            [PendingPoolUserBlob {
                tag: 7,
                session: None
            }]
            .as_slice()
        )
    );
    assert_eq!(pools.handover(), blobs);
    assert!(shared.owns("a", sid(10)));
    assert_eq!(shared.pending(), 1);
    // Handed over: let go without anything to quit, and quietly.
    pools.handed_over();
    assert!(pools.by_instance.is_empty() && pools.handed.is_empty());
    assert!(!shared.holds("a"));
}

/// A session request the mesh never answers resolves as timed out after the land time-out, freeing its place; one
/// answered in time resolves to its session, and one the mesh dropped says so.
#[tokio::test(start_paused = true)]
async fn session_requests_time_out() {
    use futures::StreamExt;

    use super::sessions::NoSession;

    let mut sessions = FuturesUnordered::new();
    let (_held, rx) = tokio::sync::oneshot::channel();
    sessions.push(SessionRequest::new("a".into(), 1, 7, rx));
    let (answer, rx) = tokio::sync::oneshot::channel();
    sessions.push(SessionRequest::new("a".into(), 2, 8, rx));
    let (dropped, rx) = tokio::sync::oneshot::channel::<SessionId>();
    sessions.push(SessionRequest::new("a".into(), 3, 9, rx));
    answer.send(sid(20)).unwrap();
    drop(dropped);
    let mut early = [
        sessions.next().await.unwrap(),
        sessions.next().await.unwrap(),
    ];
    early.sort_by_key(|r| r.1);
    assert_eq!(early[0], ("a".to_owned(), 2, 8, Ok(sid(20))));
    assert_eq!(early[1], ("a".to_owned(), 3, 9, Err(NoSession::Dropped)));
    let start = Instant::now();
    let late = sessions.next().await.unwrap();
    assert_eq!(late, ("a".to_owned(), 1, 7, Err(NoSession::TimedOut)));
    assert!(start.elapsed() >= crate::pool::POOL_LAND_TIMEOUT);
    assert!(sessions.is_empty());
}
