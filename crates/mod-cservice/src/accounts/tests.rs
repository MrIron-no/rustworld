//! Binding sessions to users, account flags and the `users_lastseen` refresh, against PostgreSQL with GNUWorld's
//! schema, `cservice.addme.sql` and the differential seed (users Admin, alice, bob, carol).

use std::sync::Arc;

use rustworld_core::ctx::HostLog;
use rustworld_core::{Ctx, Delivery, Module, NetEvent};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, Outcome, SessionId, State};
use sqlx::PgPool;

use super::*;
use crate::Config;
use crate::store::testdb::{TestDb, seeded_database};

const ALICE: SessionId = SessionId(1);
const BOB: SessionId = SessionId(2);
const CAROL: SessionId = SessionId(3);
const DAVE: SessionId = SessionId(4);
const EVE: SessionId = SessionId(5);
const FRANK: SessionId = SessionId(6);

/// The seeded users' ids (the seed's insert does not fix their order).
#[derive(Debug, Clone, Copy)]
struct Ids {
    alice: u64,
    bob: u64,
    carol: u64,
}

/// The network: alice (account `alice`), bob (account `BOB`: the case differs), carol (account `carol`, flags
/// 0x005 already), each with its user's id from `ids`; dave (no account), eve (account `nosuchuser`, id 99: no such
/// user), and `modify`'s changes.
fn network(ids: Ids, modify: impl FnOnce(StateBuilder) -> StateBuilder) -> Arc<State> {
    let b = StateBuilder::new()
        .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
        .user(1, "alice", "a", "a.example", "192.0.2.1")
        .account(1, "alice", ids.alice, 0)
        .user(2, "bob", "b", "b.example", "192.0.2.2")
        .account(2, "BOB", ids.bob, 0)
        .user(3, "carol", "c", "c.example", "192.0.2.3")
        .account(3, "carol", ids.carol, 0x005)
        .user(4, "dave", "d", "d.example", "192.0.2.4")
        .user(5, "eve", "e", "e.example", "192.0.2.5")
        .account(5, "nosuchuser", 99, 0);
    Arc::new(modify(b).build())
}

/// A seeded database for `test` and its users' ids; carol is suspended globally and has TOTP (account flags 0x004 |
/// 0x001).
async fn seeded(test: &str) -> Option<(TestDb, Ids)> {
    let db = seeded_database(test).await?;
    sqlx::raw_sql("UPDATE users SET flags = 1025 WHERE user_name = 'carol'")
        .execute(&db.pool)
        .await
        .unwrap();
    let id = |name: &'static str| {
        let pool = db.pool.clone();
        async move { u64::try_from(uid(&pool, name).await).unwrap() }
    };
    let ids = Ids {
        alice: id("alice").await,
        bob: id("bob").await,
        carol: id("carol").await,
    };
    Some((db, ids))
}

/// The module started on `db` with `net` as its network; bindings made as at load.
async fn started(db: &TestDb, net: Arc<State>) -> (Cservice, Ctx, HostLog) {
    let mut m = Cservice::new(Config::parse(&toml::Table::new()).unwrap());
    let (ctx, log) = Ctx::new_for_test_answering(
        "cservice",
        m.manifest().scopes,
        Some(SessionId(1000)),
        Arc::clone(&net),
        |_: &Action| Outcome::Confirmed,
    );
    m.start(&ctx, db.pool.clone(), None).await.unwrap();
    m.bind_all(&ctx, &net, 1000);
    (m, ctx, log)
}

async fn uid(p: &PgPool, name: &str) -> i32 {
    sqlx::query_scalar("SELECT id FROM users WHERE user_name = $1")
        .bind(name)
        .fetch_one(p)
        .await
        .unwrap()
}

/// The `AccountSet`s submitted since the last call: (target, account, id, flags).
async fn account_sets(log: &HostLog) -> Vec<(SessionId, String, u64, u64)> {
    log.take()
        .await
        .0
        .into_iter()
        .filter_map(|a| match a {
            Action::AccountSet {
                target,
                account,
                id,
                flags,
            } => Some((target, account, id, flags)),
            _ => None,
        })
        .collect()
}

async fn deliver(m: &mut Cservice, ctx: &Ctx, net: &Arc<State>, event: NetEvent) {
    let d = Delivery {
        event,
        snapshot: Arc::clone(net),
        seq: None,
    };
    m.handle(ctx, d).await.unwrap();
}

/// `flagMap` (cservice.h 391-398): each mapped flag to its account flag (iClient.h 104-110), none for the others.
#[test]
fn account_flags_map_as_gnuworld() {
    use crate::cache::records::user_flags::*;
    for (user, account) in [
        (F_TOTP_ENABLED, 0x001),
        (F_TOTP_REQ_IPR, 0x002),
        (F_GLOBAL_SUSPEND, 0x004),
        (F_FRAUD, 0x008),
        (F_CERTONLY, 0x010),
        (F_CERT_DISABLE_TOTP, 0x020),
        (F_WEB_DISABLE_TOTP, 0x040),
    ] {
        assert_eq!(account_flags(user), account, "{user:#x}");
    }
    for unmapped in [
        F_LOGGEDIN,
        F_INVIS,
        F_NONOTES,
        F_NOPURGE,
        F_NOADMIN,
        F_ALUMNI,
        F_OPER,
        F_NOADDUSER,
        F_AUTOHIDE,
    ] {
        assert_eq!(account_flags(unmapped), 0, "{unmapped:#x}");
    }
    assert_eq!(account_flags(u32::MAX), 0x07f);
}

/// At load every session with an account is bound to the user of its account id; none for a session without an
/// account or with an unknown id. Flags are sent only where they differ: alice and bob have none and show none; carol
/// shows 0x005 already.
#[tokio::test]
async fn sessions_are_bound_at_load_and_flags_sent_only_when_different() {
    let Some((db, ids)) = seeded("accounts_load").await else {
        return;
    };
    let net = network(ids, |b| b);
    let (m, _ctx, log) = started(&db, Arc::clone(&net)).await;
    let p = &db.pool;
    let c = m.cache();
    assert_eq!(c.bound_user(ALICE), Some(uid(p, "alice").await));
    assert_eq!(c.bound_user(BOB), Some(uid(p, "bob").await));
    assert_eq!(c.bound_user(CAROL), Some(uid(p, "carol").await));
    assert_eq!(c.bound_user(DAVE), None);
    assert_eq!(c.bound_user(EVE), None);
    assert!(account_sets(&log).await.is_empty());
    // With carol showing other flags, they are sent. Her session has no account id (an ircu2 server's account): it is
    // bound by name, and the session's id, 0, goes out (src/server.cc 3077-3078).
    let Some((db, ids)) = seeded("accounts_load_flags").await else {
        return;
    };
    let net = network(ids, |b| b.account(3, "carol", 0, 0x100));
    let (_m, _ctx, log) = started(&db, Arc::clone(&net)).await;
    assert_eq!(
        account_sets(&log).await,
        [(CAROL, "carol".into(), 0, 0x005)]
    );
}

/// A connect with an account binds and sends the flags once (`OnNick`); the `AccountChange` that follows it changes
/// nothing; a later account change binds (`OnAccount`); `=nick` finds the user through the binding. frank's account
/// has no id (bound by name); dave's has bob's.
#[tokio::test]
async fn connect_and_account_change_bind() {
    let Some((db, ids)) = seeded("accounts_connect").await else {
        return;
    };
    let net = network(ids, |b| b);
    let (mut m, ctx, log) = started(&db, Arc::clone(&net)).await;
    let p = &db.pool;
    let carol = uid(p, "carol").await;
    let net = network(ids, |b| {
        b.user(6, "frank", "f", "f.example", "192.0.2.6")
            .account(6, "Carol", 0, 0)
    });
    deliver(
        &mut m,
        &ctx,
        &net,
        NetEvent::UserConnected {
            session: FRANK,
            nick: "frank".into(),
            kind: rustworld_core::ConnectKind::Burst,
        },
    )
    .await;
    deliver(
        &mut m,
        &ctx,
        &net,
        NetEvent::AccountChange {
            session: FRANK,
            account: Some("Carol".into()),
        },
    )
    .await;
    assert_eq!(m.cache().bound_user(FRANK), Some(carol));
    assert_eq!(
        account_sets(&log).await,
        [(FRANK, "Carol".into(), 0, 0x005)]
    );
    assert_eq!(
        m.cache().user_record("=FRANK", &net).unwrap().record.id,
        carol
    );
    assert!(m.cache().user_record("=dave", &net).is_none());
    // dave logs in to bob.
    let net = network(ids, |b| b.account(4, "bob", ids.bob, 0));
    deliver(
        &mut m,
        &ctx,
        &net,
        NetEvent::AccountChange {
            session: DAVE,
            account: Some("bob".into()),
        },
    )
    .await;
    assert_eq!(m.cache().bound_user(DAVE), Some(uid(p, "bob").await));
    assert!(account_sets(&log).await.is_empty(), "bob has no flags");
}

/// Unbound on quit, on kill and when the user row is removed.
#[tokio::test]
async fn sessions_are_unbound_on_quit_kill_and_removal() {
    let Some((db, ids)) = seeded("accounts_unbind").await else {
        return;
    };
    let net = network(ids, |b| b);
    let (mut m, ctx, _log) = started(&db, Arc::clone(&net)).await;
    deliver(
        &mut m,
        &ctx,
        &net,
        NetEvent::UserQuit {
            session: ALICE,
            nick: "alice".into(),
            reason: "Quit".into(),
            hinted: true,
        },
    )
    .await;
    deliver(
        &mut m,
        &ctx,
        &net,
        NetEvent::UserKilled {
            session: BOB,
            nick: "bob".into(),
            by: None,
            reason: "bye".into(),
        },
    )
    .await;
    assert_eq!(m.cache().bound_user(ALICE), None);
    assert_eq!(m.cache().bound_user(BOB), None);
    let carol = uid(&db.pool, "carol").await;
    sqlx::raw_sql(&format!(
        "DELETE FROM levels WHERE user_id = {carol}; DELETE FROM users_lastseen WHERE user_id = {carol};\
         DELETE FROM users WHERE id = {carol};"
    ))
    .execute(&db.pool)
    .await
    .unwrap();
    m.reconcile(&ctx, &net).await;
    assert_eq!(m.cache().bound_user(CAROL), None);
    assert!(m.cache().user(carol).is_none());
    // A Resync binds again whoever still matches: alice and bob (still on the network), not carol (gone).
    deliver(&mut m, &ctx, &net, NetEvent::Resync).await;
    assert!(m.cache().bound_user(ALICE).is_some() && m.cache().bound_user(BOB).is_some());
    assert_eq!(m.cache().bound_user(CAROL), None);
}

/// A web change of a user's `flags` sends the new account flags to every session bound to it (`updateUsers`,
/// cservice.cc 2884-2887).
#[tokio::test]
async fn a_web_flag_change_reaches_every_bound_session() {
    let Some((db, ids)) = seeded("accounts_web_flags").await else {
        return;
    };
    let net = network(ids, |b| {
        b.user(6, "frank", "f", "f.example", "192.0.2.6")
            .account(6, "alice", ids.alice, 0)
    });
    let (mut m, ctx, log) = started(&db, Arc::clone(&net)).await;
    let alice = uid(&db.pool, "alice").await;
    assert_eq!(m.cache().user(alice).unwrap().rt.sessions.len(), 2);
    sqlx::raw_sql("UPDATE users SET flags = 4096 WHERE user_name = 'alice'")
        .execute(&db.pool)
        .await
        .unwrap();
    let payload = format!(r#"{{"t":"users","op":"U","k":{{"id":{alice}}}}}"#);
    deliver(
        &mut m,
        &ctx,
        &net,
        NetEvent::DbNotify {
            pool: "cservice".into(),
            channel: crate::store::notify::CHANNEL.into(),
            payload,
        },
    )
    .await;
    let flush = m.sync.flush.unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: flush }).await;
    assert_eq!(
        account_sets(&log).await,
        [
            (ALICE, "alice".into(), ids.alice, 0x010),
            (FRANK, "alice".into(), ids.alice, 0x010)
        ]
    );
    // Once the sessions show the flags, a change of another column sends nothing.
    let net = network(ids, |b| {
        b.account(1, "alice", ids.alice, 0x010)
            .user(6, "frank", "f", "f.example", "192.0.2.6")
            .account(6, "alice", ids.alice, 0x010)
    });
    sqlx::raw_sql("UPDATE users SET email = 'new@example.test' WHERE user_name = 'alice'")
        .execute(&db.pool)
        .await
        .unwrap();
    m.reconcile(&ctx, &net).await;
    assert!(account_sets(&log).await.is_empty());
}

/// The 24-hour refresh (cservice.cc 2387-2422): a user bound for over a day gets its `users_lastseen` row (made when
/// missing) set to now; a user bound for less, or not bound, is left alone.
#[tokio::test]
async fn the_lastseen_refresh_makes_and_updates_rows() {
    let Some((db, ids)) = seeded("accounts_lastseen").await else {
        return;
    };
    let net = network(ids, |b| b);
    let (mut m, ctx, _log) = started(&db, Arc::clone(&net)).await;
    let p = &db.pool;
    let (alice, bob, carol, admin) = (
        uid(p, "alice").await,
        uid(p, "bob").await,
        uid(p, "carol").await,
        uid(p, "Admin").await,
    );
    sqlx::raw_sql(&format!(
        "DELETE FROM users_lastseen WHERE user_id = {alice}; UPDATE users_lastseen SET last_seen = 5, \
         last_updated = 5 WHERE user_id IN ({bob}, {carol}, {admin})"
    ))
    .execute(p)
    .await
    .unwrap();
    let now = Cservice::now();
    for id in [alice, bob] {
        m.cache.user_mut(id).unwrap().rt.bound_since = now - LASTSEEN_AFTER - 1;
    }
    m.cache.user_mut(carol).unwrap().rt.bound_since = now - LASTSEEN_AFTER;
    assert_eq!(m.refresh_lastseen(&ctx, now).await, 2);
    let seen = |id: i32| async move {
        sqlx::query_as::<_, (i32, i32)>(
            "SELECT last_seen, last_updated FROM users_lastseen WHERE user_id = $1",
        )
        .bind(id)
        .fetch_optional(p)
        .await
        .unwrap()
    };
    for id in [alice, bob] {
        let (last_seen, last_updated) = seen(id).await.unwrap();
        assert!(
            (i64::from(last_seen) - m.current_time(now)).abs() <= 1,
            "{id}"
        );
        assert!(last_updated > 5);
        assert_eq!(m.cache().user(id).unwrap().rt.bound_since, now);
    }
    assert_eq!(
        seen(carol).await,
        Some((5, 5)),
        "bound for exactly a day: not yet"
    );
    assert_eq!(seen(admin).await, Some((5, 5)), "not bound");
    // The timer runs it and arms itself again.
    let timer = m.cache_timer;
    m.on_cache_timer(&ctx).await;
    assert!(m.cache_timer.is_some() && m.cache_timer != timer);
}

/// A session with an account id follows its user's row by id: a rename keeps it bound (the record renamed); a user
/// deleted and added again under the same name has a new id and does not take the session; an account change to an id
/// without a user unbinds, even when a user has the account's name.
#[tokio::test]
async fn sessions_follow_their_users_rows_by_id() {
    let Some((db, ids)) = seeded("accounts_rebind_id").await else {
        return;
    };
    let net = network(ids, |b| b);
    let (mut m, ctx, _log) = started(&db, Arc::clone(&net)).await;
    let p = &db.pool;
    let alice = uid(p, "alice").await;
    sqlx::raw_sql(&format!(
        "UPDATE users SET user_name = 'alicia' WHERE id = {alice}"
    ))
    .execute(p)
    .await
    .unwrap();
    m.reconcile(&ctx, &net).await;
    assert_eq!(
        m.cache().bound_user(ALICE),
        Some(alice),
        "renamed, still bound"
    );
    assert_eq!(m.cache().user(alice).unwrap().record.user_name, "alicia");
    // A delete and a re-insert of carol: a new id, so carol's session (her old id) is bound to no one.
    let carol = uid(p, "carol").await;
    sqlx::raw_sql(&format!(
        "DELETE FROM levels WHERE user_id = {carol}; DELETE FROM users_lastseen WHERE user_id = {carol};\
         DELETE FROM users WHERE id = {carol};\
         INSERT INTO users (user_name, password, last_updated) VALUES ('carol', '', 1);"
    ))
    .execute(p)
    .await
    .unwrap();
    m.reconcile(&ctx, &net).await;
    let carol2 = uid(p, "carol").await;
    assert_ne!(carol2, carol);
    assert_eq!(m.cache().bound_user(CAROL), None);
    deliver(&mut m, &ctx, &net, NetEvent::Resync).await;
    assert_eq!(
        m.cache().bound_user(CAROL),
        None,
        "a resync does not bind it either"
    );
    // An account change to an id without a user: unbound, though a user is named bob.
    let bob = uid(p, "bob").await;
    assert_eq!(m.cache().bound_user(BOB), Some(bob));
    let net = network(ids, |b| b.account(2, "bob", 99, 0));
    m.on_account_change(&ctx, &net, BOB, Some("bob"), 2000);
    assert_eq!(m.cache().bound_user(BOB), None);
}

/// A session without an account id (an ircu2 server's account) is bound by the name rule: again when its user appears
/// after it connected, after a delete and a re-insert, and on a rename (the old name's session unbound, the new
/// name's bound); an account change to a name without a user drops the old binding.
#[tokio::test]
async fn sessions_without_an_id_follow_their_users_names() {
    let Some((db, ids)) = seeded("accounts_rebind").await else {
        return;
    };
    let net = network(ids, |b| {
        b.account(5, "nosuchuser", 0, 0)
            .user(6, "frank", "f", "f.example", "192.0.2.6")
            .account(6, "alice", 0, 0)
    });
    let (mut m, ctx, _log) = started(&db, Arc::clone(&net)).await;
    let p = &db.pool;
    assert_eq!(m.cache().bound_user(EVE), None, "no user nosuchuser yet");
    sqlx::raw_sql(
        "INSERT INTO users (user_name, password, last_updated) VALUES ('NoSuchUser', '', 1)",
    )
    .execute(p)
    .await
    .unwrap();
    m.reconcile(&ctx, &net).await;
    let eve = uid(p, "NoSuchUser").await;
    assert_eq!(
        m.cache().bound_user(EVE),
        Some(eve),
        "the web made the user after eve connected"
    );
    // A delete and a re-insert: unbound, then bound to the new row.
    sqlx::raw_sql(&format!(
        "DELETE FROM users_lastseen WHERE user_id = {eve}; DELETE FROM users WHERE id = {eve};"
    ))
    .execute(p)
    .await
    .unwrap();
    m.reconcile(&ctx, &net).await;
    assert_eq!(m.cache().bound_user(EVE), None);
    sqlx::raw_sql(
        "INSERT INTO users (user_name, password, last_updated) VALUES ('nosuchuser', '', 1)",
    )
    .execute(p)
    .await
    .unwrap();
    m.reconcile(&ctx, &net).await;
    let eve2 = uid(p, "nosuchuser").await;
    assert_ne!(eve2, eve);
    assert_eq!(m.cache().bound_user(EVE), Some(eve2));
    // A rename: alice's user renamed; frank's session (account alice, no id) is bound to no one, alice's (with
    // alice's id) stays. The user of eve renamed to Alice takes frank's session, and eve's is bound to no one.
    let alice = uid(p, "alice").await;
    sqlx::raw_sql(&format!(
        "UPDATE users SET user_name = 'alicia' WHERE id = {alice}"
    ))
    .execute(p)
    .await
    .unwrap();
    m.reconcile(&ctx, &net).await;
    assert_eq!(
        m.cache().bound_user(FRANK),
        None,
        "account alice has no user now"
    );
    assert_eq!(m.cache().bound_user(ALICE), Some(alice));
    sqlx::raw_sql(&format!(
        "UPDATE users SET user_name = 'Alice' WHERE id = {eve2}"
    ))
    .execute(p)
    .await
    .unwrap();
    m.reconcile(&ctx, &net).await;
    assert_eq!(
        m.cache().bound_user(FRANK),
        Some(eve2),
        "the user now named alice"
    );
    assert_eq!(m.cache().bound_user(ALICE), Some(alice), "bound by id");
    assert_eq!(
        m.cache().bound_user(EVE),
        None,
        "account nosuchuser has no user now"
    );
    // An account change to a name without a user drops the old binding.
    let net = network(ids, |b| {
        b.account(5, "ghost", 0, 0)
            .user(6, "frank", "f", "f.example", "192.0.2.6")
            .account(6, "ghost", 0, 0)
    });
    m.on_account_change(&ctx, &net, FRANK, Some("ghost"), 2000);
    assert_eq!(m.cache().bound_user(FRANK), None);
}

/// A `Resync` whose snapshot binds a session to another user: dave was bob, the snapshot says carol.
#[tokio::test]
async fn a_resync_moves_a_binding() {
    let Some((db, ids)) = seeded("accounts_resync_move").await else {
        return;
    };
    let net = network(ids, |b| b.account(4, "bob", ids.bob, 0));
    let (mut m, ctx, _log) = started(&db, Arc::clone(&net)).await;
    let p = &db.pool;
    assert_eq!(m.cache().bound_user(DAVE), Some(uid(p, "bob").await));
    let net = network(ids, |b| b.account(4, "carol", ids.carol, 0x005));
    deliver(&mut m, &ctx, &net, NetEvent::Resync).await;
    let carol = uid(p, "carol").await;
    assert_eq!(m.cache().bound_user(DAVE), Some(carol));
    assert!(
        !m.cache()
            .user(uid(p, "bob").await)
            .unwrap()
            .rt
            .sessions
            .contains(&DAVE)
    );
}

/// A user deleted from the database since the cache last saw it does not fail the batched refresh: the others are
/// refreshed, its row is not made.
#[tokio::test]
async fn the_lastseen_refresh_skips_a_deleted_user() {
    let Some((db, ids)) = seeded("accounts_lastseen_deleted").await else {
        return;
    };
    let net = network(ids, |b| b);
    let (mut m, ctx, _log) = started(&db, Arc::clone(&net)).await;
    let p = &db.pool;
    let (alice, bob) = (uid(p, "alice").await, uid(p, "bob").await);
    sqlx::raw_sql(&format!(
        "DELETE FROM levels WHERE user_id = {alice}; DELETE FROM users_lastseen WHERE user_id = {alice};\
         DELETE FROM users WHERE id = {alice}; UPDATE users_lastseen SET last_seen = 5 WHERE user_id = {bob};"
    ))
    .execute(p)
    .await
    .unwrap();
    let now = Cservice::now();
    for id in [alice, bob] {
        m.cache.user_mut(id).unwrap().rt.bound_since = now - LASTSEEN_AFTER - 1;
    }
    let carol = uid(p, "carol").await;
    m.cache.user_mut(carol).unwrap().rt.bound_since = now;
    assert_eq!(m.refresh_lastseen(&ctx, now).await, 1, "bob's row");
    let rows: Vec<(i32, i32)> =
        sqlx::query_as("SELECT user_id, last_seen FROM users_lastseen WHERE user_id = ANY ($1)")
            .bind(vec![alice, bob])
            .fetch_all(p)
            .await
            .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, bob);
    assert!(i64::from(rows[0].1) > 5);
}
