//! The sync against PostgreSQL with GNUWorld's schema, `cservice.addme.sql` and the differential seed: web-shaped
//! writes reach the cache through the module's event handler (a test connection LISTENs and hands each notification
//! to it, as the core does), the reconcile, the reconnect, malformed payloads and the web relay.

use std::sync::Arc;
use std::time::Duration;

use rustworld_core::ctx::HostLog;
use rustworld_core::{Ctx, Delivery, Module, NetEvent};
use rustworld_mesh::State;
use sqlx::PgPool;
use sqlx::postgres::PgListener;

use super::*;
use crate::store::testdb::{TestDb, pool_as, role, seeded_database};
use crate::testkit::{Sent, logged, module, sent};

/// The module started on a seeded database, with a listener on its channel.
async fn started(test: &str) -> Option<(Cservice, Ctx, HostLog, Arc<State>, TestDb, PgListener)> {
    let db = seeded_database(test).await?;
    let (mut m, ctx, log, net) = module("");
    m.start(&ctx, db.pool.clone(), None).await.unwrap();
    let mut l = PgListener::connect_with(&db.pool).await.unwrap();
    l.listen(CHANNEL).await.unwrap();
    let _ = logged();
    Some((m, ctx, log, net, db, l))
}

async fn deliver(m: &mut Cservice, ctx: &Ctx, net: &Arc<State>, event: NetEvent) {
    let d = Delivery {
        event,
        snapshot: Arc::clone(net),
        seq: None,
    };
    m.handle(ctx, d).await.unwrap();
}

fn notify_event(payload: &str) -> NetEvent {
    NetEvent::DbNotify {
        pool: "cservice".into(),
        channel: CHANNEL.into(),
        payload: payload.into(),
    }
}

/// Runs `sql`, then hands every notification it caused to the module.
async fn write(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &Arc<State>,
    p: &PgPool,
    l: &mut PgListener,
    sql: &str,
) {
    sqlx::raw_sql(sql).execute(p).await.unwrap();
    while let Ok(n) = tokio::time::timeout(Duration::from_millis(300), l.recv()).await {
        let payload = n.unwrap().payload().to_owned();
        deliver(m, ctx, net, notify_event(&payload)).await;
    }
    fire_flush(m, ctx, net).await;
}

/// Fires the pending reload of the notified rows, if any.
async fn fire_flush(m: &mut Cservice, ctx: &Ctx, net: &Arc<State>) {
    if let Some(id) = m.sync.flush {
        deliver(m, ctx, net, NetEvent::Timer { id }).await;
    }
}

async fn id(p: &PgPool, sql: &str) -> i32 {
    sqlx::query_scalar(sql).fetch_one(p).await.unwrap()
}

/// The start loads every cached row: the addme and seed rows.
#[tokio::test]
async fn the_start_loads_the_cache() {
    let Some((m, ..)) = started("sync_start").await else {
        return;
    };
    let c = m.cache();
    assert_eq!(
        c.counts()[..4],
        [4, 4, 10, 0],
        "Admin, alice, bob, carol; *, #coder-com, #cs-a, #cs-b"
    );
    assert_eq!(c.user_by_name("admin").unwrap().record.id, 1);
    assert_eq!(c.channel_by_name("#CS-A").unwrap().record.name, "#cs-a");
    assert!(m.triggers_installed());
    assert!(m.sync.first.is_some() && m.sync.periodic.is_some());
}

/// R10 (the user's decision of 2026-12-26): without the channel `*` (here purged, `registered_ts` 0) the module
/// refuses to load, the error naming it (GNUWorld exits at the first admin lookup, cservice.cc 1886-1890).
#[tokio::test]
async fn a_missing_star_refuses_the_load() {
    let Some(db) = seeded_database("sync_no_star").await else {
        return;
    };
    sqlx::raw_sql("UPDATE channels SET registered_ts = 0 WHERE name = '*'")
        .execute(&db.pool)
        .await
        .unwrap();
    let (mut m, ctx, _log, _net) = module("");
    let e = m.start(&ctx, db.pool.clone(), None).await.unwrap_err();
    assert!(e.to_string().contains("channel '*'"), "{e}");
}

/// R10 (the user's decision of 2026-12-26): when `*` goes while X runs (its row deleted, here with its levels), the
/// delivery that sees it gone logs it (at ERROR: there is no FATAL level) and returns `ModuleError::Fatal`, so the host stops the module and X
/// quits (GNUWorld: `LOG(FATAL)` and `::exit(0)`).
#[tokio::test]
async fn losing_star_stops_the_module() {
    let Some((mut m, ctx, _log, net, db, mut l)) = started("sync_star_gone").await else {
        return;
    };
    let _ = logged();
    sqlx::raw_sql(
        "BEGIN; DELETE FROM levels WHERE channel_id = (SELECT id FROM channels WHERE name = '*'); \
         DELETE FROM channels WHERE name = '*'; COMMIT;",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let mut results = Vec::new();
    while let Ok(n) = tokio::time::timeout(Duration::from_millis(300), l.recv()).await {
        let d = Delivery {
            event: notify_event(n.unwrap().payload()),
            snapshot: Arc::clone(&net),
            seq: None,
        };
        results.push(m.handle(&ctx, d).await);
    }
    if let Some(id) = m.sync.flush {
        let d = Delivery {
            event: NetEvent::Timer { id },
            snapshot: Arc::clone(&net),
            seq: None,
        };
        results.push(m.handle(&ctx, d).await);
    }
    assert!(m.cache().channel_by_name("*").is_none());
    let last = results.pop().unwrap();
    assert!(
        matches!(&last, Err(ModuleError::Fatal(t)) if t.contains("channel '*'")),
        "{last:?}"
    );
    assert!(results.iter().all(Result::is_ok));
    let errors: Vec<_> = logged()
        .into_iter()
        .filter(|(_, t)| t.contains("Unable to locate channel '*'"))
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
}

/// The web's writes (cservice-api's shapes) to every cached table reach the cache by NOTIFY, inserts, updates and
/// deletes alike; a newly registered channel comes with its levels.
#[tokio::test]
async fn web_writes_reach_the_cache() {
    let Some((mut m, ctx, _log, net, db, mut l)) = started("sync_web").await else {
        return;
    };
    let p = &db.pool;
    let w = |sql: &str| sql.to_owned();
    // users: CreateUser, an update of flags, a deletion.
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &w("INSERT INTO users (user_name, password, flags, email, last_updated, last_updated_by, language_id, \
            question_id, verificationdata, post_forms, signup_ts, signup_ip, maxlogins) VALUES ('webby', 'x', 0, \
            'w@example.test', 1, 'api', 1, 1, 'v', 0, 1, '192.0.2.4', 1)"),
    )
    .await;
    let uid = m.cache().user_by_name("WEBBY").unwrap().record.id;
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!("UPDATE users SET flags = 8 WHERE id = {uid}"),
    )
    .await;
    assert_eq!(m.cache().user(uid).unwrap().record.flags, 8);
    // channels: instant registration with its owner (channel.sql 166-206).
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!(
            "BEGIN; INSERT INTO channels (name, mass_deop_pro, flood_pro, flags, limit_offset, limit_period, \
             limit_grace, limit_max, userflags, url, description, keywords, registered_ts, channel_ts, channel_mode, \
             comment, last_updated) VALUES ('#web', 0, 0, 0, 3, 20, 1, 0, 0, '', '', '', 1700000000, 1700000000, '', \
             '', 1700000000); INSERT INTO levels (channel_id, user_id, access, added, added_by, last_modif, \
             last_modif_by, last_updated) SELECT id, {uid}, 500, 1, '*** REGPROC ***', 1, '*** REGPROC ***', 1 \
             FROM channels WHERE name = '#web'; COMMIT;"
        ),
    )
    .await;
    let cid = m.cache().channel_by_name("#web").unwrap().record.id;
    assert_eq!(m.cache().level(uid, cid).unwrap().record.access, 500);
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!("UPDATE channels SET description = 'd' WHERE id = {cid}"),
    )
    .await;
    assert_eq!(m.cache().channel(cid).unwrap().record.description, "d");
    // levels: an update and a removal on a seeded channel.
    let a = id(p, "SELECT id FROM channels WHERE name = '#cs-a'").await;
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!(
            "INSERT INTO levels (channel_id, user_id, access, last_updated) VALUES ({a}, {uid}, 100, 1);\
             UPDATE levels SET access = 150 WHERE channel_id = {a} AND user_id = {uid}"
        ),
    )
    .await;
    assert_eq!(m.cache().level(uid, a).unwrap().record.access, 150);
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!("DELETE FROM levels WHERE channel_id = {a} AND user_id = {uid}"),
    )
    .await;
    assert!(m.cache().level(uid, a).is_none());
    // bans, which GNUWorld never reloads (`updateBans` is empty, cservice.cc 2916).
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!("INSERT INTO bans (channel_id, banmask, set_by, set_ts, level, expires, reason, last_updated) \
                  VALUES ({a}, '*!*@web.example', 'webby', 1, 75, 0, 'web ban', 1)"),
    )
    .await;
    let ban = id(p, "SELECT id FROM bans WHERE banmask = '*!*@web.example'").await;
    assert_eq!(m.cache().ban(a, ban).unwrap().reason, "web ban");
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!("UPDATE bans SET level = 100 WHERE id = {ban}"),
    )
    .await;
    assert_eq!(m.cache().ban(a, ban).unwrap().level, 100);
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!("DELETE FROM bans WHERE id = {ban}"),
    )
    .await;
    assert!(m.cache().ban(a, ban).is_none());
    // The other tables.
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!(
            "INSERT INTO users_fingerprints (user_id, fingerprint, added_ts, added_by) VALUES ({uid}, 'FP1', 1, 'w');\
             INSERT INTO ip_restrict (id, user_id, added, added_by, value, expiry) VALUES (50, {uid}, 1, 1, '10.1.0.0/16', 0);\
             INSERT INTO noreg (id, user_name, type) VALUES (51, 'bad*', 5);\
             INSERT INTO whitelist (id, ip, addedby, addedon, expiresat) VALUES (52, '192.0.2.50', 'a', 1, 2);\
             INSERT INTO glines (id, host, addedby, addedon, expiresat) VALUES (53, '*@web.gline', 'a', 1, 2);"
        ),
    )
    .await;
    let c = m.cache();
    assert_eq!(c.fingerprint_user("FP1"), Some(uid));
    assert_eq!(
        c.user_ip_restricts(uid).next().unwrap().value,
        "10.1.0.0/16"
    );
    assert_eq!(c.noreg(51).unwrap().user_name, "bad*");
    assert_eq!(c.whitelist_by_ip("192.0.2.50").unwrap().id, 52);
    assert_eq!(c.gline_by_host("*@web.gline").unwrap().id, 53);
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        "UPDATE users_fingerprints SET fingerprint = 'FP2' WHERE fingerprint = 'FP1';\
         UPDATE ip_restrict SET value = '10.2.0.0/16' WHERE id = 50; UPDATE noreg SET user_name = 'worse*' WHERE id = 51;\
         UPDATE whitelist SET ip = '192.0.2.51' WHERE id = 52; UPDATE glines SET host = '*@web2.gline' WHERE id = 53;",
    )
    .await;
    let c = m.cache();
    assert_eq!(
        (c.fingerprint_user("FP1"), c.fingerprint_user("FP2")),
        (None, Some(uid))
    );
    assert_eq!(
        c.user_ip_restricts(uid).next().unwrap().value,
        "10.2.0.0/16"
    );
    assert_eq!(c.noreg(51).unwrap().user_name, "worse*");
    assert!(c.whitelist_by_ip("192.0.2.50").is_none() && c.whitelist_by_ip("192.0.2.51").is_some());
    assert!(c.gline_by_host("*@web.gline").is_none() && c.gline_by_host("*@web2.gline").is_some());
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        "DELETE FROM ip_restrict WHERE id = 50; DELETE FROM noreg WHERE id = 51; DELETE FROM whitelist WHERE id = 52;\
         DELETE FROM glines WHERE id = 53;",
    )
    .await;
    let c = m.cache();
    assert_eq!(c.counts()[5..], [0, 0, 0, 0]);
    // A purge (registered_ts = 0) and a deleted user, its fingerprint going by the cascade.
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!("UPDATE channels SET registered_ts = 0 WHERE id = {cid}"),
    )
    .await;
    assert!(m.cache().channel(cid).is_none() && m.cache().level(uid, cid).is_none());
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!(
            "DELETE FROM levels WHERE user_id = {uid}; DELETE FROM users_lastseen WHERE user_id = {uid};\
             DELETE FROM users WHERE id = {uid};"
        ),
    )
    .await;
    assert!(m.cache().user(uid).is_none());
    assert_eq!(m.cache().fingerprint_user("FP2"), None);
}

/// A change whose notification was missed is found by the reconcile (the periodic timer, and a `Resync`); the
/// periodic timer is armed again.
#[tokio::test]
async fn the_reconcile_finds_missed_changes() {
    let Some((mut m, ctx, _log, net, db, _l)) = started("sync_missed").await else {
        return;
    };
    let p = &db.pool;
    sqlx::raw_sql(
        "INSERT INTO users (user_name, password, last_updated) VALUES ('quiet', '', 1);\
         DELETE FROM levels WHERE user_id = (SELECT id FROM users WHERE user_name = 'carol');",
    )
    .execute(p)
    .await
    .unwrap();
    let periodic = m.sync.periodic.unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: periodic }).await;
    assert!(m.cache().user_by_name("quiet").is_some());
    let carol = m.cache().user_by_name("carol").unwrap().record.id;
    assert_eq!(m.cache().user_levels(carol).count(), 0);
    assert!(m.sync.periodic.is_some_and(|t| t != periodic));
    sqlx::raw_sql("DELETE FROM users_lastseen WHERE user_id = (SELECT id FROM users WHERE user_name = 'quiet');\
                   DELETE FROM users WHERE user_name = 'quiet'")
        .execute(p)
        .await
        .unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Resync).await;
    assert!(m.cache().user_by_name("quiet").is_none());
    // The reconciles 5 s and 35 s after the start: the first arms the second, the second nothing.
    let first = m.sync.first.unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: first }).await;
    let second = m.sync.first.unwrap();
    assert_ne!(second, first);
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: second }).await;
    assert_eq!(m.sync.first, None);
}

/// `__reconnected__` (sent once per channel) schedules one reconcile within a second, however many arrive.
#[tokio::test]
async fn a_reconnect_schedules_one_reconcile() {
    let Some((mut m, ctx, _log, net, db, _l)) = started("sync_reconnect").await else {
        return;
    };
    deliver(&mut m, &ctx, &net, notify_event("__reconnected__")).await;
    let soon = m.sync.soon.unwrap();
    deliver(&mut m, &ctx, &net, notify_event("__reconnected__")).await;
    assert_eq!(m.sync.soon, Some(soon), "debounced");
    sqlx::raw_sql("UPDATE users SET flags = 1 WHERE user_name = 'bob'")
        .execute(&db.pool)
        .await
        .unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: soon }).await;
    assert_eq!(m.cache().user_by_name("bob").unwrap().record.flags, 1);
    assert_eq!(m.sync.soon, None);
}

/// A malformed payload is logged at warn and ignored; another channel's notification is not read.
#[tokio::test]
async fn a_malformed_payload_is_ignored() {
    let Some((mut m, ctx, _log, net, _db, _l)) = started("sync_malformed").await else {
        return;
    };
    let before = m.cache().counts();
    for payload in [
        "{",
        r#"{"t":"users","op":"X","k":{"id":1}}"#,
        r#"{"t":"nope","op":"I","k":{"id":1}}"#,
        r#"{"t":"users","op":"D","k":{"id":"1"}}"#,
        r#"{"t":"users","op":"D"}"#,
    ] {
        deliver(&mut m, &ctx, &net, notify_event(payload)).await;
    }
    deliver(
        &mut m,
        &ctx,
        &net,
        NetEvent::DbNotify {
            pool: "cservice".into(),
            channel: "users_u".into(),
            payload: r#"{"t":"users","op":"D","k":{"id":1}}"#.into(),
        },
    )
    .await;
    assert_eq!(m.cache().counts(), before);
    assert!(m.cache().user(1).is_some());
    let warned: Vec<String> = logged()
        .into_iter()
        .filter(|(t, _)| t == "module::cservice::sync")
        .map(|(_, text)| text)
        .collect();
    assert_eq!(warned.len(), 5, "{warned:?}");
    assert!(
        warned
            .iter()
            .all(|w| w.starts_with("ignoring a malformed notification"))
    );
    assert_eq!(
        parse(r#"{"t":"pending","op":"I","k":{"channel_id":1}}"#),
        Ok(Notice::Later("pending".into()))
    );
}

/// Web notices (cservice.cc 3039-3074): on an insert, every due notice to the relay channel as `logAdminMessage`
/// sends it (`[X] <contents>`), oldest first, then deleted by id; a future one waits for its timer. At the start the
/// notices older than 10 minutes are deleted unsent (cservice.cc 137-148) and nothing is relayed: the first relay is
/// the 5 s reconcile's.
#[tokio::test]
async fn webnotices_are_relayed_and_deleted() {
    let Some(db) = seeded_database("sync_webnotices").await else {
        return;
    };
    let p = &db.pool;
    let now = id(p, "SELECT date_part('epoch', CURRENT_TIMESTAMP)::int").await;
    sqlx::raw_sql(&format!(
        "INSERT INTO webnotices (created_ts, contents) VALUES ({}, 'stale'), ({}, 'recent')",
        now - 700,
        now - 100
    ))
    .execute(p)
    .await
    .unwrap();
    let (mut m, ctx, log, net) = module("");
    m.start(&ctx, p.clone(), None).await.unwrap();
    assert_eq!(sent(&log).await, [], "no relay at the start");
    let to = |t: &str| Sent::ToChannel("#coder-com".into(), format!("[X] {t}"));
    let first = m.sync.first.unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: first }).await;
    assert_eq!(
        sent(&log).await,
        [to("recent")],
        "the stale one was deleted unsent"
    );
    let mut l = PgListener::connect_with(p).await.unwrap();
    l.listen(CHANNEL).await.unwrap();
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!(
            "INSERT INTO webnotices (created_ts, contents) VALUES ({}, 'second'), ({}, 'first'), ({}, 'later')",
            now - 2,
            now - 5,
            now + 600
        ),
    )
    .await;
    // Three notifications, one relay: both due rows, oldest first.
    assert_eq!(sent(&log).await, [to("first"), to("second")]);
    let left: Vec<String> = sqlx::query_scalar("SELECT contents FROM webnotices")
        .fetch_all(p)
        .await
        .unwrap();
    assert_eq!(left, ["later"]);
    // A timer for the one not yet due (armed for its time); when it fires, the notice is due (here: made due).
    let next = m.sync.next_notice.unwrap();
    sqlx::raw_sql(&format!("UPDATE webnotices SET created_ts = {}", now - 1))
        .execute(p)
        .await
        .unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: next }).await;
    assert_eq!(sent(&log).await, [to("later")]);
    assert_eq!(m.sync.next_notice, None);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM webnotices")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

/// Without the relay channel on the network, `logAdminMessage` warns (cservice.cc 3175-3178) and the notices are
/// deleted all the same, as GNUWorld does.
#[tokio::test]
async fn webnotices_without_the_relay_channel_are_deleted() {
    let Some(db) = seeded_database("sync_webnotices_nochan").await else {
        return;
    };
    let p = &db.pool;
    let (mut m, ctx, log, net) = module("relay_channel = \"#nowhere\"");
    m.start(&ctx, p.clone(), None).await.unwrap();
    let _ = logged();
    sqlx::raw_sql("INSERT INTO webnotices (created_ts, contents) VALUES (1, 'hello')")
        .execute(p)
        .await
        .unwrap();
    // Old, but inserted after the start: due.
    deliver(
        &mut m,
        &ctx,
        &net,
        notify_event(r#"{"t":"webnotices","op":"I","k":{"id":1}}"#),
    )
    .await;
    fire_flush(&mut m, &ctx, &net).await;
    assert_eq!(sent(&log).await, []);
    let warned: Vec<String> = logged().into_iter().map(|(_, t)| t).collect();
    assert_eq!(
        warned,
        ["Unable to locate relay channel #nowhere on network!"]
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM webnotices")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

/// Notifications are gathered and their rows reloaded together: a 150-row transaction with one SELECT per table; a
/// 400-row one (over the batch limit) by the reconcile. Every row reaches the cache.
#[tokio::test]
async fn notifications_are_reloaded_in_batches() {
    let Some((mut m, ctx, _log, net, db, mut l)) = started("sync_batches").await else {
        return;
    };
    let p = &db.pool;
    let a = id(p, "SELECT id FROM channels WHERE name = '#cs-a'").await;
    let before = m.sync.reload_queries;
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        &format!(
            "BEGIN; INSERT INTO users (user_name, password, last_updated) SELECT 'b' || n, '', 1 \
             FROM generate_series(1, 75) n; INSERT INTO bans (channel_id, banmask, last_updated) \
             SELECT {a}, '*!*@b' || n, 1 FROM generate_series(1, 75) n; COMMIT;"
        ),
    )
    .await;
    assert_eq!(
        m.sync.reload_queries - before,
        2,
        "one SELECT for the users, one for the bans"
    );
    assert!(m.sync.dirty.is_empty());
    assert!(m.cache().user_by_name("b75").is_some());
    assert_eq!(m.cache().channel_bans(a).count(), 75);
    let before = m.sync.reload_queries;
    write(
        &mut m,
        &ctx,
        &net,
        p,
        &mut l,
        "INSERT INTO users (user_name, password, last_updated) SELECT 'c' || n, '', 1 FROM generate_series(1, 400) n",
    )
    .await;
    assert_eq!(
        m.sync.reload_queries, before,
        "no reload by key: the reconcile"
    );
    assert_eq!(m.cache().counts()[0], 4 + 75 + 400);
}

/// The reconcile measures the database's time offset again (cservice.cc 2665, 2796, 2877).
#[tokio::test]
async fn the_reconcile_remeasures_the_offset() {
    let Some((mut m, ctx, _log, net, _db, _l)) = started("sync_offset").await else {
        return;
    };
    m.store.as_mut().unwrap().set_db_offset(9999);
    assert_eq!(m.current_time(100), 10099);
    deliver(&mut m, &ctx, &net, NetEvent::Resync).await;
    assert!(m.store.as_ref().unwrap().db_offset().abs() < 5);
}

/// A database user that may not install the triggers: the module loads, logs one error naming the privilege and the
/// script, and syncs by the reconcile.
#[tokio::test]
async fn without_the_trigger_privilege_the_module_loads() {
    let Some(r) = role("sync").await else {
        return;
    };
    let Some(db) = seeded_database("sync_privilege").await else {
        return;
    };
    sqlx::raw_sql(&format!(
        "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {}",
        r.name
    ))
    .execute(&db.pool)
    .await
    .unwrap();
    let limited = pool_as(&db.pool, &r);
    let (mut m, ctx, _log, net) = module("");
    let _ = logged();
    m.start(&ctx, limited.clone(), None).await.unwrap();
    assert!(!m.triggers_installed());
    let errors: Vec<String> = logged()
        .into_iter()
        .filter(|(t, text)| t == "module::cservice::sync" && text.starts_with("cannot install"))
        .map(|(_, text)| text)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains("lacks CREATE on database")
            && errors[0].contains("docs/mod/cservice-triggers.sql")
    );
    assert_eq!(m.cache().counts()[0], 4);
    sqlx::raw_sql("INSERT INTO users (user_name, password, last_updated) VALUES ('later', '', 1)")
        .execute(&db.pool)
        .await
        .unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Resync).await;
    assert!(m.cache().user_by_name("later").is_some());
    limited.close().await;
}

/// Records captured with their levels.
type Records = Arc<std::sync::Mutex<Vec<(Level, String)>>>;

/// The records of `module::cservice::sync` with their levels, logged on this thread while the guard lives.
fn sync_levels() -> (Records, tracing::subscriber::DefaultGuard) {
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

    struct Message(String);
    impl Visit for Message {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0 = format!("{value:?}");
            }
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            if field.name() == "message" {
                value.clone_into(&mut self.0);
            }
        }
    }
    struct Levels(Records);
    impl<S: tracing::Subscriber> Layer<S> for Levels {
        fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
            if event.metadata().target() == "module::cservice::sync" {
                let mut message = Message(String::new());
                event.record(&mut message);
                self.0
                    .lock()
                    .unwrap()
                    .push((*event.metadata().level(), message.0));
            }
        }
    }
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::Registry::default().with(Levels(seen.clone()));
    (seen, tracing::subscriber::set_default(subscriber))
}

/// V10: a database user that may install the triggers but does not own `channels`, on a `VARCHAR(26)` database: the
/// triggers are installed (and used), and the widening's refusal is one WARN naming the column, what a narrow one
/// breaks and the script; no ERROR.
#[tokio::test]
async fn without_ownership_of_channels_the_widening_warns() {
    let Some(r) = role("syncwiden").await else {
        return;
    };
    let Some(db) = seeded_database("sync_widen_privilege").await else {
        return;
    };
    let db_name: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(&format!(
        "GRANT SELECT, INSERT, UPDATE, DELETE, TRIGGER ON ALL TABLES IN SCHEMA public TO {0}; \
         GRANT USAGE ON ALL SEQUENCES IN SCHEMA public TO {0}; \
         GRANT CREATE ON DATABASE {db_name} TO {0}",
        r.name
    ))
    .execute(&db.pool)
    .await
    .unwrap();
    let limited = pool_as(&db.pool, &r);
    let (mut m, ctx, _log, _net) = module("");
    let (seen, guard) = sync_levels();
    m.start(&ctx, limited.clone(), None).await.unwrap();
    drop(guard);
    assert!(m.triggers_installed());
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen.iter().all(|(level, _)| *level != Level::ERROR),
        "{seen:?}"
    );
    let warns: Vec<&String> = seen
        .iter()
        .filter(|(level, text)| *level == Level::WARN && text.contains("channel_mode"))
        .map(|(_, text)| text)
        .collect();
    assert_eq!(warns.len(), 1, "{seen:?}");
    assert!(
        warns[0].contains("channels.channel_mode")
            && warns[0].contains("SET MODE strings over 26 characters will not be stored")
            && warns[0].contains("docs/mod/cservice-triggers.sql")
            && warns[0].contains("owner"),
        "{}",
        warns[0]
    );
    assert!(
        seen.iter()
            .any(|(level, text)| *level == Level::INFO && text == "notify triggers installed"),
        "{seen:?}"
    );
    limited.close().await;
}

/// V10: as the table's owner the start widens `channel_mode`, logging it at INFO; the next start says nothing of it.
#[tokio::test]
async fn the_start_widens_channel_mode() {
    let Some(db) = seeded_database("sync_widen").await else {
        return;
    };
    let width = |p: PgPool| async move {
        sqlx::query_scalar::<_, Option<i32>>(
            "SELECT character_maximum_length::int4 FROM information_schema.columns \
             WHERE table_schema = 'public' AND table_name = 'channels' AND column_name = 'channel_mode'",
        )
        .fetch_one(&p)
        .await
        .unwrap()
    };
    assert_eq!(width(db.pool.clone()).await, Some(26));
    let (mut m, ctx, _log, _net) = module("");
    let (seen, guard) = sync_levels();
    m.start(&ctx, db.pool.clone(), None).await.unwrap();
    drop(guard);
    assert_eq!(width(db.pool.clone()).await, Some(52));
    let widened = |seen: &[(Level, String)]| {
        seen.iter()
            .filter(|(level, text)| *level == Level::INFO && text.contains("channel_mode"))
            .count()
    };
    let first = seen.lock().unwrap().clone();
    assert_eq!(widened(&first), 1, "{first:?}");
    let (mut m, ctx, _log, _net) = module("");
    let (seen, guard) = sync_levels();
    m.start(&ctx, db.pool.clone(), None).await.unwrap();
    drop(guard);
    assert_eq!(widened(&seen.lock().unwrap()), 0);
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .all(|(level, _)| *level != Level::WARN && *level != Level::ERROR),
        "no WARN or ERROR"
    );
}

/// While the snapshot shows no network yet (no users, no servers), the relay neither reads nor deletes: the notices
/// wait for the next relay once the network is there.
#[tokio::test]
async fn webnotices_wait_for_the_network() {
    let Some((mut m, ctx, log, net, db, _l)) = started("sync_webnotices_unsynced").await else {
        return;
    };
    let p = &db.pool;
    let _ = logged();
    sqlx::raw_sql("INSERT INTO webnotices (created_ts, contents) VALUES (1, 'early')")
        .execute(p)
        .await
        .unwrap();
    let empty = Arc::new(State::new());
    deliver(
        &mut m,
        &ctx,
        &empty,
        notify_event(r#"{"t":"webnotices","op":"I","k":{"id":1}}"#),
    )
    .await;
    fire_flush(&mut m, &ctx, &empty).await;
    assert_eq!(sent(&log).await, []);
    assert!(logged().is_empty(), "no warning about the relay channel");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM webnotices")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(count, 1, "kept");
    let periodic = m.sync.periodic.unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: periodic }).await;
    assert_eq!(
        sent(&log).await,
        [Sent::ToChannel("#coder-com".into(), "[X] early".into())]
    );
}
