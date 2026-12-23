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

/// The network: alice (account `alice`), bob (account `BOB`: the case differs), carol (account `carol`, flags
/// 0x005 already), dave (no account), eve (account `nosuchuser`), and `modify`'s changes.
fn network(modify: impl FnOnce(StateBuilder) -> StateBuilder) -> Arc<State> {
    let b = StateBuilder::new()
        .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
        .user(1, "alice", "a", "a.example", "192.0.2.1")
        .account(1, "alice", 2, 0)
        .user(2, "bob", "b", "b.example", "192.0.2.2")
        .account(2, "BOB", 3, 0)
        .user(3, "carol", "c", "c.example", "192.0.2.3")
        .account(3, "carol", 4, 0x005)
        .user(4, "dave", "d", "d.example", "192.0.2.4")
        .user(5, "eve", "e", "e.example", "192.0.2.5")
        .account(5, "nosuchuser", 9, 0);
    Arc::new(modify(b).build())
}

/// The module started on a seeded database with `net` as its network; bindings made as at load.
async fn started(test: &str, net: Arc<State>) -> Option<(Cservice, Ctx, HostLog, TestDb)> {
    let db = seeded_database(test).await?;
    // carol is suspended globally and has TOTP: account flags 0x004 | 0x001.
    sqlx::raw_sql("UPDATE users SET flags = 1025 WHERE user_name = 'carol'")
        .execute(&db.pool)
        .await
        .unwrap();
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
    Some((m, ctx, log, db))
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

/// At load every session with an account is bound to the user of that name (ASCII case-insensitive); none for a
/// session without an account or with an unknown one. Flags are sent only where they differ: alice and bob have
/// none and show none; carol shows 0x005 already.
#[tokio::test]
async fn sessions_are_bound_at_load_and_flags_sent_only_when_different() {
    let net = network(|b| b);
    let Some((m, _ctx, log, db)) = started("accounts_load", Arc::clone(&net)).await else {
        return;
    };
    let p = &db.pool;
    let c = m.cache();
    assert_eq!(c.bound_user(ALICE), Some(uid(p, "alice").await));
    assert_eq!(c.bound_user(BOB), Some(uid(p, "bob").await));
    assert_eq!(c.bound_user(CAROL), Some(uid(p, "carol").await));
    assert_eq!(c.bound_user(DAVE), None);
    assert_eq!(c.bound_user(EVE), None);
    assert!(account_sets(&log).await.is_empty());
    // With carol showing other flags, they are sent with her user's id.
    let net = network(|b| b.account(3, "carol", 4, 0x100));
    let Some((_m, _ctx, log, db)) = started("accounts_load_flags", net).await else {
        return;
    };
    let carol = uid(&db.pool, "carol").await;
    assert_eq!(
        account_sets(&log).await,
        [(CAROL, "carol".into(), u64::try_from(carol).unwrap(), 0x005)]
    );
}

/// A connect with an account binds and sends the flags once (`OnNick`); the `AccountChange` that follows it changes
/// nothing; a later account change binds (`OnAccount`); `=nick` finds the user through the binding.
#[tokio::test]
async fn connect_and_account_change_bind() {
    let net = network(|b| b);
    let Some((mut m, ctx, log, db)) = started("accounts_connect", Arc::clone(&net)).await else {
        return;
    };
    let p = &db.pool;
    let carol = uid(p, "carol").await;
    let net = network(|b| {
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
        [(FRANK, "Carol".into(), u64::try_from(carol).unwrap(), 0x005)]
    );
    assert_eq!(
        m.cache().user_record("=FRANK", &net).unwrap().record.id,
        carol
    );
    assert!(m.cache().user_record("=dave", &net).is_none());
    // dave logs in to bob.
    let net = network(|b| b.account(4, "bob", 3, 0));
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
    let net = network(|b| b);
    let Some((mut m, ctx, _log, db)) = started("accounts_unbind", Arc::clone(&net)).await else {
        return;
    };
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
    let net = network(|b| {
        b.user(6, "frank", "f", "f.example", "192.0.2.6")
            .account(6, "alice", 2, 0)
    });
    let Some((mut m, ctx, log, db)) = started("accounts_web_flags", Arc::clone(&net)).await else {
        return;
    };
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
    let id = u64::try_from(alice).unwrap();
    assert_eq!(
        account_sets(&log).await,
        [
            (ALICE, "alice".into(), id, 0x010),
            (FRANK, "alice".into(), id, 0x010)
        ]
    );
    // Once the sessions show the flags, a change of another column sends nothing.
    let net = network(|b| {
        b.account(1, "alice", 2, 0x010)
            .user(6, "frank", "f", "f.example", "192.0.2.6")
            .account(6, "alice", 2, 0x010)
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
    let net = network(|b| b);
    let Some((mut m, ctx, _log, db)) = started("accounts_lastseen", Arc::clone(&net)).await else {
        return;
    };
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
