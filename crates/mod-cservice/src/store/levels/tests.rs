//! The `levels` writes against GNUWorld's schema on the seeded database: `#cs-a` with alice 500, bob 200, carol 100
//! and Admin 75; `#cs-b` with Admin suspended.

use sqlx::PgPool;

use super::*;
use crate::cache::Table;
use crate::cache::load::{Row, load_keys};
use crate::store::testdb::seeded_database;

/// The ids of channel `chan` and user `user`.
async fn ids(pool: &PgPool, chan: &str, user: &str) -> (i32, i32) {
    sqlx::query_as(
        "SELECT c.id, u.id FROM channels c, users u WHERE lower(c.name) = $1 AND lower(u.user_name) = $2",
    )
    .bind(chan)
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The level row of `(channel_id, user_id)` as the cache reads it.
async fn row(pool: &PgPool, channel_id: i32, user_id: i32) -> Option<Level> {
    let key = crate::cache::Key::Level {
        channel_id,
        user_id,
    };
    load_keys(pool, Table::Levels, &[key])
        .await
        .unwrap()
        .into_iter()
        .find_map(|r| match r {
            Row::Level(l) => Some(l),
            _ => None,
        })
}

/// ADDUSERCommand.cc 163-169: the nine columns written as given; the rest are the schema's defaults (no suspension).
/// A second insert of the same key fails (the primary key), as GNUWorld's does.
#[tokio::test]
async fn insert_level_writes_adduser_s_columns() {
    let Some(db) = seeded_database("levels_insert").await else {
        return;
    };
    let (chan, user) = ids(&db.pool, "#cs-b", "admin").await;
    sqlx::query("DELETE FROM levels WHERE channel_id = $1 AND user_id = $2")
        .bind(chan)
        .bind(user)
        .execute(&db.pool)
        .await
        .unwrap();
    let level = Level {
        channel_id: chan,
        user_id: user,
        access: 300,
        flags: 8,
        added: 1_700_000_000,
        added_by: "(bob) bob!bob@oper.example".into(),
        last_modif: 1_700_000_000,
        last_modif_by: "(bob) bob!bob@oper.example".into(),
        last_updated: 1_700_000_000,
        ..Level::default()
    };
    assert!(insert_level(&db.pool, &level).await.unwrap());
    assert_eq!(row(&db.pool, chan, user).await.unwrap(), level);
    assert!(insert_level(&db.pool, &level).await.is_err());
}

/// sqlLevel.cc 109-132: every column of the record written back, `last_updated` the database's time; a key without a
/// row is written nowhere (and is no error, as GNUWorld's `Exec`).
#[tokio::test]
async fn commit_level_writes_every_column() {
    let Some(db) = seeded_database("levels_commit").await else {
        return;
    };
    let (chan, user) = ids(&db.pool, "#cs-a", "carol").await;
    let mut level = row(&db.pool, chan, user).await.unwrap();
    level.access = 150;
    level.flags = 1;
    level.suspend_expires = 1_800_000_000;
    level.suspend_level = 200;
    level.suspend_by = "alice!~al@host.example".into();
    level.suspend_reason = "it's a test".into();
    level.added = 5;
    level.added_by = "someone".into();
    level.last_modif = 6;
    level.last_modif_by = "(alice) alice!~al@host.example".into();
    level.last_updated = 0;
    assert!(commit_level(&db.pool, &level).await.unwrap());
    let now: i32 = sqlx::query_scalar("SELECT date_part('epoch', CURRENT_TIMESTAMP)::int")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let written = row(&db.pool, chan, user).await.unwrap();
    assert!((i64::from(now) - written.last_updated).abs() <= 2);
    assert_eq!(
        written,
        Level {
            last_updated: written.last_updated,
            ..level.clone()
        }
    );
    level.user_id = 999_999;
    assert!(!commit_level(&db.pool, &level).await.unwrap());
}

/// REMUSERCommand.cc 159-160: the row of the key deleted; none left is no error.
#[tokio::test]
async fn delete_level_deletes_the_key() {
    let Some(db) = seeded_database("levels_delete").await else {
        return;
    };
    let (chan, user) = ids(&db.pool, "#cs-a", "bob").await;
    assert!(delete_level(&db.pool, chan, user).await.unwrap());
    assert_eq!(row(&db.pool, chan, user).await, None);
    assert!(!delete_level(&db.pool, chan, user).await.unwrap());
    let (_, alice) = ids(&db.pool, "#cs-a", "alice").await;
    assert!(row(&db.pool, chan, alice).await.is_some());
}
