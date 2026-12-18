//! Database engine tests.
//!
//! Tests that need PostgreSQL read `RUSTWORLD_TEST_PG` (for example
//! `postgres://rw:rw@127.0.0.1:55432/rw`, started with `just db-up`) and are skipped
//! with a printed notice when it is unset. The bad-URL tests need no server and always run.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use rustworld_db::{DbConfig, DbError, DbRegistry, NotifyHub, migrate};
use tokio::sync::mpsc;

const PG_ENV: &str = "RUSTWORLD_TEST_PG";

fn pg_url(test: &str) -> Option<String> {
    match std::env::var(PG_ENV) {
        Ok(url) if !url.is_empty() => Some(url),
        _ => {
            eprintln!("skipping {test}: {PG_ENV} is not set");
            None
        }
    }
}

/// A name unique to this test process, for channels, databases and directories.
fn unique(prefix: &str) -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    format!(
        "{prefix}_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn config(url: &str) -> DbConfig {
    DbConfig {
        url: url.to_string(),
        max_connections: 5,
        min_connections: 0,
        connect_timeout_secs: 2,
    }
}

fn registry(name: &str, url: &str) -> DbRegistry {
    let mut configs = BTreeMap::new();
    configs.insert(name.to_string(), config(url));
    DbRegistry::connect(&configs)
}

async fn recv_within(
    rx: &mut mpsc::Receiver<(String, String, String)>,
    secs: u64,
) -> (String, String, String) {
    tokio::time::timeout(Duration::from_secs(secs), rx.recv())
        .await
        .expect("timed out waiting for a notification")
        .expect("notification channel closed")
}

#[test]
fn db_config_deserializes_from_toml_shape() {
    let cfg: DbConfig = serde_json::from_str(
        r#"{"url":"postgres://x@localhost/y","max_connections":8,"min_connections":1,"connect_timeout_secs":5}"#,
    )
    .unwrap();
    assert_eq!(cfg.url, "postgres://x@localhost/y");
    assert_eq!(cfg.max_connections, 8);
    assert_eq!(cfg.min_connections, 1);
    assert_eq!(cfg.connect_timeout_secs, 5);
}

#[test]
fn db_config_defaults_match_core() {
    let cfg: DbConfig = serde_json::from_str(r#"{"url":"postgres://x@localhost/y"}"#).unwrap();
    assert_eq!(cfg.max_connections, 8);
    assert_eq!(cfg.min_connections, 1);
    assert_eq!(cfg.connect_timeout_secs, 5);
}

#[tokio::test]
async fn invalid_url_is_unhealthy_and_does_not_panic() {
    let reg = registry("broken", "this is not a url");
    assert!(reg.get("broken").is_none());
    assert!(reg.get("missing").is_none());
    reg.check_now().await;
    let status = reg.status();
    assert_eq!(status.len(), 1);
    let st = &status[0];
    assert_eq!(st.name, "broken");
    assert!(!st.healthy);
    assert!(st.last_error.is_some());
    assert_eq!(st.latency_ms, None);
}

#[tokio::test]
async fn unreachable_database_is_unhealthy_after_check() {
    // Port 1 on localhost: parses fine, never accepts a connection.
    let reg = registry("down", "postgres://rw:rw@127.0.0.1:1/rw");
    assert!(reg.get("down").is_some());
    reg.check_now().await;
    let status = reg.status();
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].name, "down");
    assert!(!status[0].healthy);
    assert!(status[0].last_error.is_some());
    assert_eq!(status[0].latency_ms, None);
}

#[tokio::test]
async fn listen_on_unknown_pool_is_an_error() {
    let reg = registry("broken", "this is not a url");
    let hub = NotifyHub::new(reg);
    let (tx, _rx) = mpsc::channel(4);
    assert!(hub.listen("nope", "chan", 1, tx.clone()).is_err());
    assert!(hub.listen("broken", "chan", 1, tx).is_err());
}

#[tokio::test]
async fn healthy_database_reports_latency() {
    let Some(url) = pg_url("healthy_database_reports_latency") else {
        return;
    };
    let reg = registry("main", &url);
    reg.check_now().await;
    let st = &reg.status()[0];
    assert!(st.healthy, "last_error: {:?}", st.last_error);
    assert_eq!(st.last_error, None);
    assert!(st.latency_ms.is_some());
}

#[tokio::test]
async fn listen_notify_delivers_payload() {
    let Some(url) = pg_url("listen_notify_delivers_payload") else {
        return;
    };
    let reg = registry("main", &url);
    let pool = reg.get("main").unwrap();
    let hub = NotifyHub::new(reg.clone());
    let channel = unique("rw_notify");
    let (tx, mut rx) = mpsc::channel(16);
    hub.listen("main", &channel, 7, tx).unwrap();

    // The LISTEN is asynchronous: keep notifying until the first delivery.
    let got = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(&channel)
                .bind("hello")
                .execute(&pool)
                .await
                .unwrap();
            if let Ok(Some(n)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
                return n;
            }
        }
    })
    .await
    .expect("no notification delivered");
    assert_eq!(
        got,
        ("main".to_string(), channel.clone(), "hello".to_string())
    );

    // After unlisten_all nothing more arrives.
    hub.unlisten_all(7);
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(&channel)
        .bind("after")
        .execute(&pool)
        .await
        .unwrap();
    let late = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await;
    assert!(
        !matches!(late, Ok(Some(_))),
        "unexpected delivery: {late:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_listen_and_unlisten_end_listening() {
    let Some(url) = pg_url("concurrent_listen_and_unlisten_end_listening") else {
        return;
    };
    let reg = registry("main", &url);
    let pool = reg.get("main").unwrap();
    let hub = NotifyHub::new(reg.clone());
    let channel = unique("rw_race");

    // Threads churn subscriptions on one channel and each ends subscribed. If a stale
    // UNLISTEN overtook a later LISTEN, the channel would end up unlistened.
    let rt = tokio::runtime::Handle::current();
    let mut receivers = Vec::new();
    let mut threads = Vec::new();
    for id in 0..8u64 {
        let (tx, rx) = mpsc::channel(1024);
        receivers.push(rx);
        let hub = hub.clone();
        let channel = channel.clone();
        let rt = rt.clone();
        threads.push(std::thread::spawn(move || {
            let _guard = rt.enter();
            for _ in 0..200 {
                hub.listen("main", &channel, id, tx.clone()).unwrap();
                hub.unlisten_all(id);
            }
            hub.listen("main", &channel, id, tx).unwrap();
        }));
    }
    for t in threads {
        t.join().unwrap();
    }

    let rx = &mut receivers[0];
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            sqlx::query("SELECT pg_notify($1, 'ping')")
                .bind(&channel)
                .execute(&pool)
                .await
                .unwrap();
            if let Ok(Some(n)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
                && n.2 == "ping"
            {
                return;
            }
        }
    })
    .await
    .expect("channel not listened after concurrent listen/unlisten");
}

#[tokio::test]
async fn full_subscriber_counts_dropped_notifications() {
    let Some(url) = pg_url("full_subscriber_counts_dropped_notifications") else {
        return;
    };
    let reg = registry("main", &url);
    let pool = reg.get("main").unwrap();
    let hub = NotifyHub::new(reg.clone());
    let channel = unique("rw_full");
    let (tx, mut rx) = mpsc::channel(1);
    hub.listen("main", &channel, 9, tx).unwrap();

    // Wait until the LISTEN is active.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            sqlx::query("SELECT pg_notify($1, 'probe')")
                .bind(&channel)
                .execute(&pool)
                .await
                .unwrap();
            if let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
                return;
            }
        }
    })
    .await
    .expect("LISTEN never became active");
    // Drain probes that raced in.
    tokio::time::sleep(Duration::from_millis(300)).await;
    while rx.try_recv().is_ok() {}
    let before = hub.dropped(9);

    for i in 0..5 {
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(&channel)
            .bind(i.to_string())
            .execute(&pool)
            .await
            .unwrap();
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        while hub.dropped(9) < before + 4 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("dropped counter did not grow");
    assert_eq!(recv_within(&mut rx, 1).await.2, "0");
}

#[tokio::test]
async fn listener_reconnects_after_backend_termination() {
    let Some(url) = pg_url("listener_reconnects_after_backend_termination") else {
        return;
    };
    let reg = registry("main", &url);
    let pool = reg.get("main").unwrap();
    let hub = NotifyHub::new(reg.clone());
    let channel = unique("rw_reconnect");
    let (tx, mut rx) = mpsc::channel(64);
    hub.listen("main", &channel, 11, tx).unwrap();

    // Find the listener's backend once its LISTEN has run.
    let like = format!("LISTEN%{channel}%");
    let pid: i32 = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let row: Option<(i32,)> = sqlx::query_as(
                "SELECT pid FROM pg_stat_activity WHERE query ILIKE $1 AND pid <> pg_backend_pid()",
            )
            .bind(&like)
            .fetch_optional(&pool)
            .await
            .unwrap();
            if let Some((pid,)) = row {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("listener backend not found");

    let (terminated,): (bool,) = sqlx::query_as("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(terminated);

    // First reconnect attempt is after 1 s of backoff.
    let n = recv_within(&mut rx, 15).await;
    assert_eq!(
        n,
        (
            "main".to_string(),
            channel.clone(),
            "__reconnected__".to_string()
        )
    );

    sqlx::query("SELECT pg_notify($1, 'after-reconnect')")
        .bind(&channel)
        .execute(&pool)
        .await
        .unwrap();
    let n = recv_within(&mut rx, 10).await;
    assert_eq!(n.1, channel);
    assert_eq!(n.2, "after-reconnect");
}

#[tokio::test]
async fn migrations_run_once() {
    let Some(url) = pg_url("migrations_run_once") else {
        return;
    };
    // A fresh database so reruns of this test start clean.
    let admin = registry("admin", &url);
    let admin_pool = admin.get("admin").unwrap();
    let db_name = unique("rw_mig");
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin_pool)
        .await
        .unwrap();

    let base = url.rsplit_once('/').unwrap().0;
    let reg = registry("mig", &format!("{base}/{db_name}"));
    let pool = reg.get("mig").unwrap();

    let dir = std::env::temp_dir().join(unique("rustworld-db-migrations"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("0001_create_widgets.sql"),
        "CREATE TABLE widgets (id BIGINT PRIMARY KEY, name TEXT NOT NULL);",
    )
    .unwrap();
    std::fs::write(
        dir.join("0002_seed_widgets.sql"),
        "INSERT INTO widgets (id, name) VALUES (1, 'one');",
    )
    .unwrap();

    migrate::run(&pool, &dir, "app").await.unwrap();
    // A second run is a no-op: the seed row is not inserted twice (it would fail on the key).
    migrate::run(&pool, &dir, "app").await.unwrap();

    let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM app.widgets")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    let (applied,): (i64,) = sqlx::query_as("SELECT count(*) FROM app._sqlx_migrations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(applied, 2);

    pool.close().await;
    std::fs::remove_dir_all(&dir).unwrap();
    sqlx::query(&format!("DROP DATABASE {db_name} WITH (FORCE)"))
        .execute(&admin_pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn migrate_missing_dir_is_an_error() {
    let reg = registry("down", "postgres://rw:rw@127.0.0.1:1/rw");
    let pool = reg.get("down").unwrap();
    let dir = std::env::temp_dir().join(unique("rustworld-db-missing"));
    assert!(migrate::run(&pool, &dir, "app").await.is_err());
}

/// A pool of exactly one connection, so a fresh acquire returns the connection `run` used.
fn single_connection_pool(url: &str) -> (DbRegistry, sqlx::PgPool) {
    let mut configs = BTreeMap::new();
    configs.insert(
        "single".to_string(),
        DbConfig {
            url: url.to_string(),
            max_connections: 1,
            min_connections: 0,
            connect_timeout_secs: 2,
        },
    );
    let reg = DbRegistry::connect(&configs);
    let pool = reg.get("single").unwrap();
    (reg, pool)
}

/// A fresh migrations directory holding the given `(file name, SQL)` pairs.
fn migration_dir(files: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(unique("rustworld-db-migrations"));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, sql) in files {
        std::fs::write(dir.join(name), sql).unwrap();
    }
    dir
}

async fn search_path(pool: &sqlx::PgPool) -> String {
    let mut conn = pool.acquire().await.unwrap();
    let (path,): (String,) = sqlx::query_as("SHOW search_path")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    path
}

async fn drop_schemas(pool: &sqlx::PgPool, schemas: &[&str]) {
    for schema in schemas {
        sqlx::query(&format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"))
            .execute(pool)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn migrate_rejects_invalid_schema_names_before_connecting() {
    // Nothing listens on port 1: a rejected name must fail before any connection attempt.
    let reg = registry("down", "postgres://rw:rw@127.0.0.1:1/rw");
    let pool = reg.get("down").unwrap();
    let dir = migration_dir(&[("0001_init.sql", "CREATE TABLE t (id INT);")]);
    let too_long = "a".repeat(64);
    for name in ["", "A", "1x", "a-b", "a;drop", too_long.as_str()] {
        match migrate::run(&pool, &dir, name).await {
            Err(DbError::InvalidSchema(n)) => assert_eq!(n, name),
            other => panic!("schema {name:?}: expected InvalidSchema, got {other:?}"),
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn migrate_accepts_63_char_schema_name_shape() {
    // The longest valid name passes validation and only then fails on the unreachable server.
    let reg = registry("down", "postgres://rw:rw@127.0.0.1:1/rw");
    let pool = reg.get("down").unwrap();
    let dir = migration_dir(&[("0001_init.sql", "CREATE TABLE t (id INT);")]);
    let name = format!("_{}", "a9".repeat(31));
    assert_eq!(name.len(), 63);
    let result = migrate::run(&pool, &dir, &name).await;
    assert!(
        !matches!(result, Err(DbError::InvalidSchema(_)) | Ok(())),
        "{result:?}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn migrate_schemas_with_overlapping_versions_are_independent() {
    let Some(url) = pg_url("migrate_schemas_with_overlapping_versions_are_independent") else {
        return;
    };
    let (_reg, pool) = single_connection_pool(&url);
    let default_path = search_path(&pool).await;
    let one = unique("rw_mig_one");
    let two = unique("rw_mig_two");
    let dir_one = migration_dir(&[("0001_init.sql", "CREATE TABLE t (one INT);")]);
    let dir_two = migration_dir(&[("0001_init.sql", "CREATE TABLE t (two TEXT);")]);

    migrate::run(&pool, &dir_one, &one).await.unwrap();
    migrate::run(&pool, &dir_two, &two).await.unwrap();
    // Rerunning either is a no-op (a second CREATE TABLE would fail).
    migrate::run(&pool, &dir_one, &one).await.unwrap();
    migrate::run(&pool, &dir_two, &two).await.unwrap();

    // Each table landed in its own schema, with its own column.
    let columns: Vec<(String, String)> = sqlx::query_as(
        "SELECT table_schema::text, column_name::text FROM information_schema.columns \
         WHERE table_name = 't' AND table_schema IN ($1, $2) ORDER BY table_schema",
    )
    .bind(&one)
    .bind(&two)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        columns,
        vec![
            (one.clone(), "one".to_string()),
            (two.clone(), "two".to_string())
        ]
    );
    // Each schema records its own version 1.
    for schema in [&one, &two] {
        let (applied,): (i64,) = sqlx::query_as(&format!(
            "SELECT count(*) FROM \"{schema}\"._sqlx_migrations WHERE version = 1"
        ))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(applied, 1, "{schema}");
    }
    // The pooled connection is back on the default search_path.
    assert_eq!(search_path(&pool).await, default_path);

    drop_schemas(&pool, &[&one, &two]).await;
    std::fs::remove_dir_all(&dir_one).unwrap();
    std::fs::remove_dir_all(&dir_two).unwrap();
}

#[tokio::test]
async fn failed_migration_leaves_default_search_path() {
    let Some(url) = pg_url("failed_migration_leaves_default_search_path") else {
        return;
    };
    let (_reg, pool) = single_connection_pool(&url);
    let default_path = search_path(&pool).await;
    let schema = unique("rw_mig_fail");
    let dir = migration_dir(&[
        ("0001_init.sql", "CREATE TABLE t (id INT);"),
        ("0002_broken.sql", "THIS IS NOT SQL;"),
    ]);

    let result = migrate::run(&pool, &dir, &schema).await;
    assert!(matches!(result, Err(DbError::Migrate(_))), "{result:?}");
    assert_eq!(search_path(&pool).await, default_path);
    // The pool still works for unqualified queries afterwards.
    let (one,): (i32,) = sqlx::query_as("SELECT 1").fetch_one(&pool).await.unwrap();
    assert_eq!(one, 1);

    drop_schemas(&pool, &[&schema]).await;
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A fresh database on the server behind `url`, so tests that hold or leak sqlx's
/// migration advisory lock (keyed by database name) cannot stall other tests.
/// Returns the admin pool (for the final drop), the database name and its URL.
async fn fresh_database(url: &str) -> (DbRegistry, sqlx::PgPool, String, String) {
    let admin = registry("admin", url);
    let admin_pool = admin.get("admin").unwrap();
    let db_name = unique("rw_mig");
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin_pool)
        .await
        .unwrap();
    let base = url.rsplit_once('/').unwrap().0;
    let db_url = format!("{base}/{db_name}");
    (admin, admin_pool, db_name, db_url)
}

async fn drop_database(admin_pool: &sqlx::PgPool, db_name: &str) {
    sqlx::query(&format!("DROP DATABASE {db_name} WITH (FORCE)"))
        .execute(admin_pool)
        .await
        .unwrap();
}

fn sized_pool(name: &str, url: &str, max_connections: u32) -> (DbRegistry, sqlx::PgPool) {
    let mut configs = BTreeMap::new();
    configs.insert(
        name.to_string(),
        DbConfig {
            url: url.to_string(),
            max_connections,
            min_connections: 0,
            connect_timeout_secs: 2,
        },
    );
    let reg = DbRegistry::connect(&configs);
    let pool = reg.get(name).unwrap();
    (reg, pool)
}

/// How many advisory locks the session behind `conn` holds.
async fn advisory_locks_held(conn: &mut sqlx::PgConnection) -> i64 {
    let (held,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND pid = pg_backend_pid()",
    )
    .fetch_one(conn)
    .await
    .unwrap();
    held
}

#[tokio::test]
async fn failed_migration_does_not_leak_the_migration_lock() {
    let Some(url) = pg_url("failed_migration_does_not_leak_the_migration_lock") else {
        return;
    };
    let (_admin, admin_pool, db_name, db_url) = fresh_database(&url).await;
    let (_reg, pool) = sized_pool("lock", &db_url, 2);
    let bad = migration_dir(&[
        ("0001_init.sql", "CREATE TABLE t (id INT);"),
        ("0002_broken.sql", "THIS IS NOT SQL;"),
    ]);
    let good = migration_dir(&[("0001_init.sql", "CREATE TABLE t (id INT);")]);

    let result = migrate::run(&pool, &bad, "rw_lock_a").await;
    assert!(matches!(result, Err(DbError::Migrate(_))), "{result:?}");

    // Advisory locks are re-entrant within one session, so a leaked lock only blocks another
    // session. Check out both pool slots and keep any connection that holds an advisory lock,
    // so the next migration cannot land on the leaking session itself.
    let mut held = Vec::new();
    for mut conn in [pool.acquire().await.unwrap(), pool.acquire().await.unwrap()] {
        if advisory_locks_held(&mut conn).await > 0 {
            held.push(conn);
        }
    }
    tokio::time::timeout(
        Duration::from_secs(10),
        migrate::run(&pool, &good, "rw_lock_b"),
    )
    .await
    .expect("migration blocked on a leaked advisory lock")
    .unwrap();
    drop(held);

    pool.close().await;
    std::fs::remove_dir_all(&bad).unwrap();
    std::fs::remove_dir_all(&good).unwrap();
    drop_database(&admin_pool, &db_name).await;
}

#[tokio::test]
async fn cancelled_migration_does_not_return_a_dirty_connection() {
    let Some(url) = pg_url("cancelled_migration_does_not_return_a_dirty_connection") else {
        return;
    };
    let (_admin, admin_pool, db_name, db_url) = fresh_database(&url).await;
    let (_reg, pool) = sized_pool("cancel", &db_url, 1);
    let default_path = search_path(&pool).await;
    let dir = migration_dir(&[("0001_slow.sql", "SELECT pg_sleep(5);")]);

    let cancelled = tokio::time::timeout(
        Duration::from_millis(500),
        migrate::run(&pool, &dir, "rw_cancel"),
    )
    .await;
    assert!(cancelled.is_err(), "migration finished: {cancelled:?}");

    // The single pool slot is free again, and its connection has the default search_path.
    let path = tokio::time::timeout(Duration::from_secs(5), search_path(&pool))
        .await
        .expect("pool slot not released after cancellation");
    assert_eq!(path, default_path);

    pool.close().await;
    std::fs::remove_dir_all(&dir).unwrap();
    drop_database(&admin_pool, &db_name).await;
}

#[tokio::test]
async fn successful_migration_returns_a_connection_without_advisory_locks() {
    let Some(url) = pg_url("successful_migration_returns_a_connection_without_advisory_locks")
    else {
        return;
    };
    let (_admin, admin_pool, db_name, db_url) = fresh_database(&url).await;
    let (_reg, pool) = sized_pool("clean", &db_url, 1);
    let dir = migration_dir(&[(
        "0001_lock.sql",
        "SELECT pg_advisory_lock(424242); CREATE TABLE t (id INT);",
    )]);

    migrate::run(&pool, &dir, "rw_clean").await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(advisory_locks_held(&mut conn).await, 0);
    drop(conn);

    pool.close().await;
    std::fs::remove_dir_all(&dir).unwrap();
    drop_database(&admin_pool, &db_name).await;
}

#[tokio::test]
async fn migrate_rejects_reserved_schema_names() {
    let reg = registry("down", "postgres://rw:rw@127.0.0.1:1/rw");
    let pool = reg.get("down").unwrap();
    let dir = migration_dir(&[("0001_init.sql", "CREATE TABLE t (id INT);")]);
    for name in ["public", "information_schema", "pg_catalog", "pg_", "pg_x"] {
        match migrate::run(&pool, &dir, name).await {
            Err(DbError::InvalidSchema(n)) => assert_eq!(n, name),
            other => panic!("schema {name:?}: expected InvalidSchema, got {other:?}"),
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn concurrent_migrations_into_a_new_schema_all_succeed() {
    let Some(url) = pg_url("concurrent_migrations_into_a_new_schema_all_succeed") else {
        return;
    };
    let (_admin, admin_pool, db_name, db_url) = fresh_database(&url).await;
    let (_reg, pool) = sized_pool("race", &db_url, 8);
    let dir = migration_dir(&[("0001_init.sql", "CREATE TABLE t (id INT);")]);

    // Several rounds, each racing CREATE SCHEMA for a schema that does not exist yet.
    for round in 0..5 {
        let schema = format!("rw_race_{round}");
        // Joined on one task, the runs still interleave at the server on separate
        // connections, which is where the CREATE SCHEMA race happens.
        let runs = (0..6).map(|_| migrate::run(&pool, &dir, &schema));
        for run in futures::future::join_all(runs).await {
            run.unwrap();
        }
    }

    pool.close().await;
    std::fs::remove_dir_all(&dir).unwrap();
    drop_database(&admin_pool, &db_name).await;
}

/// Modules and the core run migrations on spawned tasks, so the future must be `Send`. This
/// test fails to compile if it is not.
#[tokio::test]
async fn migrate_runs_on_a_spawned_task() {
    let Some(url) = pg_url("migrate_runs_on_a_spawned_task") else {
        return;
    };
    let (_admin, admin_pool, db_name, db_url) = fresh_database(&url).await;
    let (_reg, pool) = sized_pool("spawned", &db_url, 2);
    let dir = migration_dir(&[("0001_init.sql", "CREATE TABLE t (x INT);")]);
    let schema = unique("rw_spawn");
    let task_pool = pool.clone();
    let task_schema = schema.clone();
    tokio::spawn(async move { migrate::run(&task_pool, &dir, &task_schema).await })
        .await
        .unwrap()
        .unwrap();
    let found: (i64,) = sqlx::query_as(
        "SELECT count(*) FROM information_schema.tables WHERE table_schema = $1 AND table_name = 't'",
    )
    .bind(&schema)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(found.0, 1);
    pool.close().await;
    drop_database(&admin_pool, &db_name).await;
}

/// The value of the sample `series` (name and labels) in `text`, if present.
fn sample(text: &str, series: &str) -> Option<f64> {
    text.lines()
        .find_map(|l| l.strip_prefix(series)?.strip_prefix(' ')?.parse().ok())
}

/// The health checks record their acquire time and errors in the metrics they were given.
#[tokio::test]
async fn health_checks_record_acquire_times_and_errors() {
    let metrics = rustworld_metrics::Metrics::default();
    let mut configs = BTreeMap::new();
    configs.insert(
        "down".to_string(),
        config("postgres://rw:rw@127.0.0.1:1/rw"),
    );
    if let Some(url) = pg_url("health_checks_record_acquire_times_and_errors") {
        configs.insert("up".to_string(), config(&url));
    }
    let up = configs.contains_key("up");
    let reg = DbRegistry::connect_with_metrics(&configs, metrics.db().clone());
    // The periodic check also runs once at start: at least one check each.
    reg.check_now().await;
    let text = metrics.render(rustworld_metrics::ScrapeView::default());
    let errors = sample(&text, r#"rustworld_db_query_errors_total{pool="down"}"#);
    assert!(errors.is_some_and(|v| v >= 1.0), "{text}");
    if up {
        let acquired = sample(
            &text,
            r#"rustworld_db_acquire_wait_seconds_count{pool="up"}"#,
        );
        assert!(acquired.is_some_and(|v| v >= 1.0), "{text}");
        assert!(
            !text.contains(r#"rustworld_db_query_errors_total{pool="up"}"#),
            "{text}"
        );
    }
}

#[tokio::test]
async fn set_adds_and_replaces_a_pool_only_when_its_config_changes() {
    let reg = DbRegistry::connect(&BTreeMap::new());
    assert!(reg.status().is_empty());
    let cfg = config("postgres://rw:rw@127.0.0.1:1/rw");
    assert!(reg.set("cc", &cfg));
    let first = reg.get("cc").unwrap();
    assert_eq!(reg.status().len(), 1);
    assert_eq!(reg.status()[0].name, "cc");
    // The same config again: the pool is kept.
    assert!(!reg.set("cc", &cfg));
    // A changed config: a new pool.
    let mut changed = cfg.clone();
    changed.max_connections = 2;
    assert!(reg.set("cc", &changed));
    let second = reg.get("cc").unwrap();
    assert_eq!(second.options().get_max_connections(), 2);
    assert_eq!(first.options().get_max_connections(), 5);
    // Clones share the pools.
    let clone = reg.clone();
    assert!(clone.get("cc").is_some());
    assert!(reg.remove("cc"));
    assert!(clone.get("cc").is_none());
    assert!(!reg.remove("cc"));
}

#[tokio::test]
async fn set_with_an_invalid_url_reports_the_pool_unhealthy() {
    let reg = DbRegistry::connect(&BTreeMap::new());
    assert!(reg.set("bad", &config("not a url")));
    assert!(reg.get("bad").is_none());
    let st = &reg.status()[0];
    assert!(!st.healthy);
    assert!(
        st.last_error
            .as_deref()
            .unwrap()
            .contains("invalid database url")
    );
}

#[tokio::test]
async fn listen_follows_a_replaced_pool() {
    let Some(url) = pg_url("listen_follows_a_replaced_pool") else {
        return;
    };
    let reg = DbRegistry::connect(&BTreeMap::new());
    // First a pool that cannot connect, then the working one: the hub must listen on the new pool.
    reg.set("cc", &config("postgres://rw:rw@127.0.0.1:1/rw"));
    let hub = NotifyHub::new(reg.clone());
    let channel = unique("rw_replaced");
    let (tx, mut rx) = mpsc::channel(16);
    hub.listen("cc", &channel, 3, tx).unwrap();
    assert!(reg.set("cc", &config(&url)));
    hub.reset_pool("cc");
    let pool = reg.get("cc").unwrap();
    let got = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(&channel)
                .bind("hello")
                .execute(&pool)
                .await
                .unwrap();
            if let Ok(Some(n)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
                && n.2 == "hello"
            {
                return n;
            }
        }
    })
    .await
    .expect("no notification delivered");
    assert_eq!(got.1, channel);
}
