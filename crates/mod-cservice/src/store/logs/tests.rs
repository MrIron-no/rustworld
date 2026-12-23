//! The phase 4 reads and writes against GNUWorld's schema.

use super::*;
use crate::store::testdb::seeded_database;

/// `getLastChannelEvent` (cservice.cc 5911-5935): the latest event of the type at or before the time;
/// `getLastEvent` (sqlUser.cc 302-322): the latest of the type; `users_lastseen` read on demand, 0 and empty without a
/// row (sqlUser.cc 220-285); a channel row found by name in any case, registered or not (sqlChannel.cc 118-153).
#[tokio::test]
async fn the_reads_of_phase_4() {
    let Some(db) = seeded_database("logs_reads").await else {
        return;
    };
    let pool = &db.pool;
    sqlx::raw_sql(
        "INSERT INTO channels (id, name, registered_ts, channel_ts, last_updated) VALUES (900, '#Gone', 0, 0, 0); \
         INSERT INTO channellog (ts, channelid, event, message, last_updated) VALUES \
           (100, 900, 8, 'first', 100), (200, 900, 8, 'second', 200), (300, 900, 8, 'future', 300), \
           (250, 900, 1, 'other', 250); \
         INSERT INTO userlog (ts, user_id, event, message, last_updated) VALUES \
           (10, 1, 5, 'c1', 10), (30, 1, 5, 'c3', 30), (20, 1, 5, 'c2', 20), (40, 1, 5, 'c4', 40), \
           (50, 1, 1, 'susp', 50);",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        last_channel_event(pool, 900, 8, 250).await.unwrap(),
        Some((200, "second".into()))
    );
    assert_eq!(last_channel_event(pool, 900, 8, 50).await.unwrap(), None);
    assert_eq!(
        user_last_event(pool, 1, 1).await.unwrap(),
        Some(("susp".into(), 50))
    );
    assert_eq!(user_last_event(pool, 1, 2).await.unwrap(), None);
    let comments: Vec<String> = user_events(pool, 1, 5, 3)
        .await
        .unwrap()
        .into_iter()
        .map(|(m, _)| m)
        .collect();
    assert_eq!(comments, ["c4", "c3", "c2"]);
    sqlx::raw_sql("DELETE FROM users_lastseen WHERE user_id = 1")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        last_seen(pool, 1).await.unwrap(),
        (0, String::new(), String::new())
    );
    sqlx::raw_sql(
        "INSERT INTO users_lastseen (user_id, last_seen, last_hostmask, last_ip, last_updated) \
         VALUES (1, 77, 'a!b@c', '10.0.0.1', 77)",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        last_seen(pool, 1).await.unwrap(),
        (77, "a!b@c".into(), "10.0.0.1".into())
    );
    assert_eq!(
        channel_by_name(pool, "#GONE").await.unwrap(),
        Some((900, "#Gone".into()))
    );
    assert_eq!(channel_by_name(pool, "#none").await.unwrap(), None);
}

/// `get_linked_users` is in GNUWorld's schema (doc/cservice.sql 342) and runs; once dropped it is reported missing.
#[tokio::test]
async fn get_linked_users_is_looked_for() {
    let Some(db) = seeded_database("logs_linked").await else {
        return;
    };
    let pool = &db.pool;
    assert!(has_linked_users(pool).await.unwrap());
    assert_eq!(linked_users(pool, 1).await.unwrap(), None);
    sqlx::raw_sql("DROP FUNCTION get_linked_users(integer)")
        .execute(pool)
        .await
        .unwrap();
    assert!(!has_linked_users(pool).await.unwrap());
}

/// The `adminlog` row (cservice.cc 866-880), the arguments and the mask cut to 255 bytes at a character boundary
/// (S6); a `channellog` row with `ts` and `last_updated` the time given.
#[tokio::test]
async fn adminlog_and_channellog_rows() {
    let Some(db) = seeded_database("logs_rows").await else {
        return;
    };
    let pool = &db.pool;
    let long = format!("{}é", "a".repeat(254));
    insert_adminlog(pool, 1, "HELP", &long, 1234, "n!u@h")
        .await
        .unwrap();
    let row: (i32, String, String, i32, String) =
        sqlx::query_as("SELECT user_id, cmd, args, timestamp, issue_by FROM adminlog")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        row,
        (1, "HELP".into(), "a".repeat(254), 1234, "n!u@h".into())
    );
    insert_channellog(pool, 99, 1, 6, "msg").await.unwrap();
    let row: (i32, i32, i16, String, i32) = sqlx::query_as(
        "SELECT ts, channelid, event, message, last_updated FROM channellog WHERE event = 6",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(row, (99, 1, 6, "msg".into(), 99));
}

/// Without `get_linked_users` the module still loads, with one warning.
#[tokio::test]
async fn a_missing_get_linked_users_is_a_warning() {
    let _ = crate::testkit::logged();
    let Some((_m, _ctx, _log, _net, _db)) = crate::testkit::module_started(
        "logs_linked_warn",
        "",
        "DROP FUNCTION get_linked_users(integer);",
    )
    .await
    else {
        return;
    };
    let warnings = crate::testkit::logged()
        .into_iter()
        .filter(|(_, t)| t.contains("get_linked_users is missing"))
        .count();
    assert_eq!(warnings, 1);
}
