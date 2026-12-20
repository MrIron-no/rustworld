use rustworld_mesh::testkit::StateBuilder;

use super::*;
use crate::tests::TestDb;

/// A migrated store on a fresh database, with the guard that drops it; `None` without `RUSTWORLD_TEST_PG`.
async fn store(test: &str) -> Option<(Store, TestDb)> {
    let db = crate::tests::test_database(test).await?;
    let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
    rustworld_db::migrate::run_embedded(&pool, &crate::MIGRATOR, crate::SCHEMA)
        .await
        .unwrap();
    Some((Store::open(pool).await.unwrap(), db))
}

fn new_user(account: &str, account_id: i64, access: i32) -> NewUser {
    NewUser {
        account: account.to_owned(),
        account_id,
        access,
        by: "test".to_owned(),
        at: 1_700_000_000_000,
    }
}

fn record(account: &str, account_id: i64) -> UserRecord {
    UserRecord {
        id: 1,
        account: account.to_owned(),
        account_id,
        access: 1000,
        last_seen: None,
        created_at: 0,
        updated_at: 0,
        updated_by: None,
    }
}

/// A client is the user only by account name and a matching non-zero account ID.
#[test]
fn a_client_is_the_user_only_with_the_stored_account_id() {
    let mut snapshot = Snapshot::default();
    snapshot
        .users
        .insert("alice".to_owned(), record("alice", 7));
    let net = StateBuilder::new()
        .user(1, "a1", "a", "h", "10.0.0.1")
        .account(1, "Alice", 7, 0)
        .user(2, "a2", "a", "h", "10.0.0.2")
        .account(2, "alice", 0, 0)
        .user(3, "a3", "a", "h", "10.0.0.3")
        .account(3, "alice", 8, 0)
        .user(4, "a4", "a", "h", "10.0.0.4")
        .user(5, "a5", "a", "h", "10.0.0.5")
        .account(5, "bob", 7, 0)
        .build();
    let user = |n: u128| &net.users[&rustworld_mesh::SessionId(n)];
    assert_eq!(
        snapshot.user_of(user(1)).map(|u| u.account.as_str()),
        Some("alice")
    );
    for n in 2..=5 {
        assert_eq!(snapshot.user_of(user(n)), None, "client {n}");
    }
    assert!(snapshot.user("ALICE").is_some());
}

#[tokio::test]
async fn users_are_added_changed_seen_and_removed() {
    let Some((mut store, _db)) = store("users_are_added_changed_seen_and_removed").await else {
        return;
    };
    let alice = store.add_user(&new_user("Alice", 7, 1000)).await.unwrap();
    assert_eq!(alice.account, "alice");
    assert_eq!(alice.account_id, 7);
    assert_eq!(alice.access, 1000);
    assert_eq!(alice.created_at, 1_700_000_000_000);
    assert_eq!(alice.updated_by.as_deref(), Some("test"));
    assert_eq!(alice.last_seen, None);
    assert!(matches!(
        store.add_user(&new_user("ALICE", 9, 300)).await,
        Err(StoreError::Exists(_))
    ));
    for bad in [
        new_user("a b", 7, 300),
        new_user("bob", 0, 300),
        new_user("bob", 7, 0),
    ] {
        assert!(
            matches!(store.add_user(&bad).await, Err(StoreError::Invalid(_))),
            "{bad:?}"
        );
    }
    // MODUSER changes the access alone (MODUSERCommand.cc 80-81).
    let before = store.snapshot().user("alice").unwrap().clone();
    let changed = store.set_access("ALICE", 750).await.unwrap();
    assert_eq!(
        (
            changed.access,
            changed.updated_at,
            changed.updated_by.as_deref()
        ),
        (750, before.updated_at, before.updated_by.as_deref())
    );
    assert!(matches!(
        store.set_access("nobody", 1).await,
        Err(StoreError::NotFound)
    ));
    store.touch_user("alice", 42).await.unwrap();
    assert_eq!(store.snapshot().user("alice").unwrap().last_seen, Some(42));
    // The cache and the database agree.
    let loaded = store.load_all().await.unwrap();
    assert_eq!(&loaded, store.snapshot());
    store.remove_user("Alice").await.unwrap();
    assert!(matches!(
        store.remove_user("alice").await,
        Err(StoreError::NotFound)
    ));
    assert_eq!(store.users().count(), 0);
}

#[tokio::test]
async fn exceptional_channels_are_keyed_by_casefolded_name() {
    let Some((mut store, _db)) = store("exceptional_channels_are_keyed_by_casefolded_name").await
    else {
        return;
    };
    let added = store.add_exceptional("#Chan[1]", "alice", 9).await.unwrap();
    assert_eq!(
        (added.name.as_str(), added.name_key.as_str(), added.added_at),
        ("#Chan[1]", "#chan{1}", 9)
    );
    assert!(store.is_exceptional("#CHAN{1}"));
    assert!(matches!(
        store.add_exceptional("#chan{1}", "alice", 9).await,
        Err(StoreError::Exists(_))
    ));
    assert_eq!(store.exceptional_channels().count(), 1);
    store.remove_exceptional("#chan[1]").await.unwrap();
    assert!(!store.is_exceptional("#chan[1]"));
    assert!(matches!(
        store.remove_exceptional("#chan[1]").await,
        Err(StoreError::NotFound)
    ));
}

/// REHASH's reload sees rows written behind the cache's back.
#[tokio::test]
async fn refresh_reads_what_another_writer_stored() {
    let Some((mut store, _db)) = store("refresh_reads_what_another_writer_stored").await else {
        return;
    };
    sqlx::query("INSERT INTO dronescan.users (account, account_id, access) VALUES ('zed', 3, 300)")
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(store.snapshot().user("zed").is_none());
    store.refresh().await.unwrap();
    assert_eq!(store.snapshot().user("zed").unwrap().access, 300);
}

/// Every table of the plan exists, and the type columns refuse what GNUWorld does not know.
#[tokio::test]
async fn the_spam_tables_exist_with_their_checks() {
    let Some((store, _db)) = store("the_spam_tables_exist_with_their_checks").await else {
        return;
    };
    for table in [
        "users",
        "exceptional_channels",
        "spam_events",
        "spam_rules",
        "spam_rule_events",
        "spam_actions",
        "spam_rule_actions",
        "spam_exclusions",
        "monitored_channels",
        "spam_rule_channels",
        "spy_clients",
        "monitored_channel_spy_clients",
    ] {
        let n: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM dronescan.{table}"))
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(n, 0, "{table}");
    }
    for bad in [
        "INSERT INTO dronescan.spam_events (name, event_type) VALUES ('e', 'NOPE')",
        "INSERT INTO dronescan.spam_rules (name, points_per) VALUES ('r', 'NICK')",
        "INSERT INTO dronescan.spam_actions (name, action_type) VALUES ('a', 'REPORT')",
        "INSERT INTO dronescan.spam_exclusions (exclusion_type, value) VALUES ('HOST', 'x')",
    ] {
        let e = sqlx::query(bad).execute(&store.pool).await.unwrap_err();
        assert!(
            matches!(StoreError::from(e), StoreError::Invalid(_)),
            "{bad}"
        );
    }
    sqlx::query("INSERT INTO dronescan.spam_events (name, event_type) VALUES ('Ads', 'TEXT')")
        .execute(&store.pool)
        .await
        .unwrap();
    let e =
        sqlx::query("INSERT INTO dronescan.spam_events (name, event_type) VALUES ('ADS', 'TEXT')")
            .execute(&store.pool)
            .await
            .unwrap_err();
    assert!(matches!(StoreError::from(e), StoreError::Exists(_)));
}

/// Migration 0002 on a database 0001 made: rows its CHECKs allowed are read back unchanged, and the values GNUWorld's
/// commands store (a delay of -3, a duration of 0) are taken afterwards.
#[tokio::test]
async fn migration_0002_keeps_the_rows_0001_allowed() {
    let Some(db) = crate::tests::test_database("migration_0002_keeps_the_rows_0001_allowed").await
    else {
        return;
    };
    let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
    let first: &'static sqlx::migrate::Migrator = Box::leak(Box::new(sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(crate::MIGRATOR.migrations[..1].to_vec()),
        ..crate::MIGRATOR
    }));
    assert_eq!(first.migrations[0].version, 1);
    rustworld_db::migrate::run_embedded(&pool, first, crate::SCHEMA)
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO dronescan.spam_events (id, name, event_type, param, max_occurrence) VALUES (1, 'e', 'TEXT', 'x', 3);\
         INSERT INTO dronescan.spam_rules (id, name) VALUES (1, 'r');\
         INSERT INTO dronescan.spam_actions (id, name, action_type, duration) VALUES (1, 'g', 'GLINE', 3600);\
         INSERT INTO dronescan.spam_rule_actions (id, rule_id, action_id, action_type, action_duration_override) \
             VALUES (1, 1, 1, 'GLINE', 60);",
    )
    .execute(&pool)
    .await
    .unwrap();
    // 0001 refuses what GNUWorld stores.
    assert!(
        sqlx::query("UPDATE dronescan.spam_actions SET delay = -3")
            .execute(&pool)
            .await
            .is_err()
    );
    rustworld_db::migrate::run_embedded(&pool, &crate::MIGRATOR, crate::SCHEMA)
        .await
        .unwrap();
    let store = Store::open(pool.clone()).await.unwrap();
    let t = store.spam();
    assert_eq!(t.events[0].max_occurrence, Some(3));
    assert_eq!(t.actions[0].duration, Some(3600));
    assert_eq!(t.rule_actions[0].action_duration_override, Some(60));
    sqlx::raw_sql(
        "UPDATE dronescan.spam_actions SET delay = -3, duration = 0;\
         UPDATE dronescan.spam_events SET point_expiry = -1, repeat_min_count = 0, max_occurrence = 0;\
         UPDATE dronescan.spam_rule_actions SET action_duration_override = 0;",
    )
    .execute(&pool)
    .await
    .unwrap();
    // A negative max_occurrence or duration is still refused: the commands write those as NULL.
    for q in [
        "UPDATE dronescan.spam_events SET max_occurrence = -1",
        "UPDATE dronescan.spam_actions SET duration = -1",
        "UPDATE dronescan.spam_rule_actions SET action_duration_override = -1",
    ] {
        assert!(sqlx::query(q).execute(&pool).await.is_err(), "{q}");
    }
}

/// Migration 0004: the database refuses what GNUWorld's `varchar(n)` columns refuse (ledger P54), in characters, and
/// takes a value at the limit; a row written before the migration stays readable.
#[tokio::test]
async fn migration_0004_limits_the_columns_as_gnuworlds() {
    let Some(db) =
        crate::tests::test_database("migration_0004_limits_the_columns_as_gnuworlds").await
    else {
        return;
    };
    let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
    let before: &'static sqlx::migrate::Migrator = Box::leak(Box::new(sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(crate::MIGRATOR.migrations[..3].to_vec()),
        ..crate::MIGRATOR
    }));
    rustworld_db::migrate::run_embedded(&pool, before, crate::SCHEMA)
        .await
        .unwrap();
    let long = "x".repeat(101);
    sqlx::query("INSERT INTO dronescan.spam_events (name, event_type) VALUES ($1, 'TEXT')")
        .bind(&long)
        .execute(&pool)
        .await
        .unwrap();
    rustworld_db::migrate::run_embedded(&pool, &crate::MIGRATOR, crate::SCHEMA)
        .await
        .unwrap();
    let store = Store::open(pool.clone()).await.unwrap();
    assert_eq!(store.spam().events[0].name, long);
    let n = |c: char, k: usize| c.to_string().repeat(k);
    let refused = [
        (
            "INSERT INTO dronescan.spam_events (name, event_type) VALUES ($1, 'TEXT')",
            n('é', 101),
        ),
        (
            "INSERT INTO dronescan.spam_rules (name) VALUES ($1)",
            n('r', 101),
        ),
        (
            "INSERT INTO dronescan.spam_actions (name, action_type) VALUES ($1, 'KILL')",
            n('a', 101),
        ),
        (
            "INSERT INTO dronescan.spam_exclusions (exclusion_type, value) VALUES ('NICK', $1)",
            n('v', 201),
        ),
        (
            "INSERT INTO dronescan.monitored_channels (name) VALUES ($1)",
            n('#', 201),
        ),
        (
            "INSERT INTO dronescan.spy_clients (nick, ident, host, ip, realname) VALUES ($1, 'i', 'h', 'ip', 'r')",
            n('s', 31),
        ),
        (
            "INSERT INTO dronescan.spy_clients (nick, ident, host, ip, realname, account) VALUES ('s', 'i', 'h', 'ip', 'r', $1)",
            n('c', 21),
        ),
    ];
    for (q, value) in &refused {
        let e = sqlx::query(q).bind(value).execute(&pool).await.unwrap_err();
        assert!(matches!(StoreError::from(e), StoreError::Invalid(_)), "{q}");
    }
    for (q, value) in refused {
        let at: String = value.chars().skip(1).collect();
        sqlx::query(q).bind(&at).execute(&pool).await.unwrap();
    }
}
