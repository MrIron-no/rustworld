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
    assert!(m.timers.first.is_some() && m.timers.periodic.is_some());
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
    let periodic = m.timers.periodic.unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: periodic }).await;
    assert!(m.cache().user_by_name("quiet").is_some());
    let carol = m.cache().user_by_name("carol").unwrap().record.id;
    assert_eq!(m.cache().user_levels(carol).count(), 0);
    assert!(m.timers.periodic.is_some_and(|t| t != periodic));
    sqlx::raw_sql("DELETE FROM users_lastseen WHERE user_id = (SELECT id FROM users WHERE user_name = 'quiet');\
                   DELETE FROM users WHERE user_name = 'quiet'")
        .execute(p)
        .await
        .unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Resync).await;
    assert!(m.cache().user_by_name("quiet").is_none());
    // The second reconcile of the start runs once.
    let first = m.timers.first.unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: first }).await;
    assert_eq!(m.timers.first, None);
}

/// `__reconnected__` (sent once per channel) schedules one reconcile within a second, however many arrive.
#[tokio::test]
async fn a_reconnect_schedules_one_reconcile() {
    let Some((mut m, ctx, _log, net, db, _l)) = started("sync_reconnect").await else {
        return;
    };
    deliver(&mut m, &ctx, &net, notify_event("__reconnected__")).await;
    let soon = m.timers.soon.unwrap();
    deliver(&mut m, &ctx, &net, notify_event("__reconnected__")).await;
    assert_eq!(m.timers.soon, Some(soon), "debounced");
    sqlx::raw_sql("UPDATE users SET flags = 1 WHERE user_name = 'bob'")
        .execute(&db.pool)
        .await
        .unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: soon }).await;
    assert_eq!(m.cache().user_by_name("bob").unwrap().record.flags, 1);
    assert_eq!(m.timers.soon, None);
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
/// sends it (`[X] <contents>`), oldest first, then deleted; a future one waits for the reconcile after it falls due.
/// At the start the notices older than 10 minutes are deleted unsent (cservice.cc 137-148).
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
    assert_eq!(
        sent(&log).await,
        [Sent::ToChannel("#coder-com".into(), "[X] recent".into())]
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
            now + 3600
        ),
    )
    .await;
    let to = |t: &str| Sent::ToChannel("#coder-com".into(), format!("[X] {t}"));
    // One notification per row, but the first relay sends both due rows; the others find none.
    assert_eq!(sent(&log).await, [to("first"), to("second")]);
    let left: Vec<String> = sqlx::query_scalar("SELECT contents FROM webnotices")
        .fetch_all(p)
        .await
        .unwrap();
    assert_eq!(left, ["later"]);
    sqlx::raw_sql(&format!("UPDATE webnotices SET created_ts = {}", now - 1))
        .execute(p)
        .await
        .unwrap();
    let periodic = m.timers.periodic.unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id: periodic }).await;
    assert_eq!(sent(&log).await, [to("later")]);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM webnotices")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(count, 0);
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
