//! The shared audit log: queueing, sanitising, the batched writer and `recent`.
//!
//! Tests that need PostgreSQL read `RUSTWORLD_TEST_PG` (for example `postgres://rw:rw@127.0.0.1:55432/rw`) and are
//! skipped with a printed notice when it is unset. Each runs in a fresh database of its own ([`TempDb`]), because
//! the audit schema name is fixed: its name is random, so suites running at once (or a pid an earlier run left a
//! database under) never collide, and it is dropped when the test ends.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use rustworld_core::audit::{
    self, AuditError, AuditLog, AuditRecord, MAX_ACTOR, MAX_ARGS, MAX_COMMAND, MAX_OUTCOME,
    QUEUE_CAP,
};
use rustworld_db::{DbConfig, DbRegistry};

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

/// A name no other test, process or earlier run picks: the pid, a counter and 64 random bits.
fn unique(prefix: &str) -> String {
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    // `RandomState` is seeded from the OS's randomness.
    let mut h = std::hash::RandomState::new().build_hasher();
    h.write_u32(n);
    format!("{prefix}_{}_{n}_{:016x}", std::process::id(), h.finish())
}

/// A database of one test, dropped (its connections closed by force) when the test ends, passed or failed.
struct TempDb {
    admin_url: String,
    name: String,
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let (admin, name) = (self.admin_url.clone(), self.name.clone());
        // A fresh thread with its own runtime: `drop` may run while the test's runtime is shutting down.
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                use sqlx::Connection;
                if let Ok(mut conn) = sqlx::PgConnection::connect(&admin).await {
                    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
                        .execute(&mut conn)
                        .await;
                }
            });
        })
        .join();
    }
}

fn pool(url: &str) -> (DbRegistry, sqlx::PgPool) {
    let mut configs = BTreeMap::new();
    configs.insert(
        "audit".to_string(),
        DbConfig {
            url: url.to_string(),
            max_connections: 4,
            min_connections: 0,
            connect_timeout_secs: 2,
        },
    );
    let reg = DbRegistry::connect(&configs);
    let pool = reg.get("audit").unwrap();
    (reg, pool)
}

/// A pool on a fresh, empty database, and the guard that drops it.
async fn fresh_db(url: &str) -> (TempDb, DbRegistry, sqlx::PgPool) {
    let (_admin_reg, admin) = pool(url);
    let name = unique("rw_audit");
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    let base = url.rsplit_once('/').unwrap().0;
    let db = TempDb {
        admin_url: url.to_owned(),
        name: name.clone(),
    };
    let (reg, pool) = pool(&format!("{base}/{name}"));
    (db, reg, pool)
}

fn rec(command: &str, args: &str) -> AuditRecord {
    AuditRecord {
        actor_account: Some("alice".to_string()),
        actor: "Alice!a@host.example".to_string(),
        command: command.to_string(),
        args: args.to_string(),
        outcome: Some("ok".to_string()),
    }
}

async fn row_count(pool: &sqlx::PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM rustworld_audit.audit")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn until(what: &str, mut f: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !f().await {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[test]
fn sanitise_replaces_every_control_character() {
    let r = AuditRecord {
        actor_account: Some("a\tb".to_string()),
        actor: "x\u{1b}[31my".to_string(),
        command: "c\u{7f}d".to_string(),
        args: "p\u{85}q\u{9b}r\u{0b}s\u{0c}t".to_string(),
        outcome: Some("o\u{7}k é".to_string()),
    }
    .sanitised();
    assert_eq!(r.actor_account.as_deref(), Some("a b"));
    assert_eq!(r.actor, "x [31my");
    assert_eq!(r.command, "c d");
    assert_eq!(r.args, "p q r s t");
    assert_eq!(r.outcome.as_deref(), Some("o k é"));
}

#[test]
fn sanitise_replaces_cr_lf_nul_and_caps_lengths_on_char_boundaries() {
    let r = AuditRecord {
        actor_account: Some("acc\r\nx".to_string()),
        actor: "é".repeat(200), // 400 bytes
        command: "c\0md".repeat(20),
        args: "a\nb".repeat(500),
        outcome: Some("ü".repeat(300)),
    }
    .sanitised();
    assert_eq!(r.actor_account.as_deref(), Some("acc  x"));
    assert_eq!(r.actor, "é".repeat(128));
    assert_eq!(r.actor.len(), MAX_ACTOR);
    assert_eq!(r.command.len(), MAX_COMMAND);
    assert!(r.command.starts_with("c md"));
    assert_eq!(r.args.len(), MAX_ARGS);
    assert!(!r.args.contains('\n'));
    assert_eq!(r.outcome.as_deref(), Some("ü".repeat(128).as_str()));
    assert!(r.outcome.unwrap().len() <= MAX_OUTCOME);

    // A cap that falls inside a multi-byte character stops before it.
    let r = AuditRecord {
        command: format!("{}é", "x".repeat(63)),
        ..rec("", "")
    }
    .sanitised();
    assert_eq!(r.command, "x".repeat(63));
}

/// The database is unreachable: the writer keeps retrying, the queue holds at most `QUEUE_CAP` records, and the
/// oldest are dropped and counted.
#[tokio::test]
async fn unreachable_database_keeps_the_cap_and_drops_the_oldest() {
    let (_reg, pool) = pool("postgres://rw:rw@127.0.0.1:1/none");
    let log = AuditLog::new(pool);
    let writer = log.spawn_writer();
    for i in 0..QUEUE_CAP + 50 {
        log.record("ops", rec("CMD", &i.to_string()));
    }
    assert_eq!(log.queued(), QUEUE_CAP);
    assert_eq!(log.dropped(), 50);
    // The writer cannot flush; its shutdown deadline ends it.
    assert!(!writer.shutdown(Duration::from_millis(200)).await);
}

/// The migrations are compiled into the binary: they run without any directory on disk, from any working directory,
/// and running them twice is a no-op.
#[tokio::test]
async fn migrations_are_embedded() {
    let Some(url) = pg_url("migrations_are_embedded") else {
        return;
    };
    let (_db, _reg, pool) = fresh_db(&url).await;
    let elsewhere = std::env::temp_dir().join(unique("rw-audit-cwd"));
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::env::set_current_dir(&elsewhere).unwrap();
    // On a spawned task: the migration future is `Send`.
    let p = pool.clone();
    tokio::spawn(async move { audit::migrate(&p).await })
        .await
        .unwrap()
        .unwrap();
    audit::migrate(&pool).await.unwrap();
    assert_eq!(row_count(&pool).await, 0);
}

#[tokio::test]
async fn records_round_trip_newest_first_own_instance_only() {
    let Some(url) = pg_url("records_round_trip_newest_first_own_instance_only") else {
        return;
    };
    let (_db, _reg, pool) = fresh_db(&url).await;
    audit::migrate(&pool).await.unwrap();
    let log = AuditLog::new(pool.clone());
    let writer = log.spawn_writer();

    log.record("ops", rec("FIRST", "a b"));
    log.record("other", rec("ELSEWHERE", ""));
    log.record(
        "ops",
        AuditRecord {
            actor_account: None,
            actor: "api:deploy".to_string(),
            command: "SECOND\r\n".to_string(),
            args: "x\0y".to_string(),
            outcome: None,
        },
    );
    until("three rows", async || row_count(&pool).await == 3).await;

    let got = log.recent("ops", 10).await.unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].command, "SECOND  ");
    assert_eq!(got[0].args, "x y");
    assert_eq!(got[0].actor, "api:deploy");
    assert_eq!(got[0].actor_account, None);
    assert_eq!(got[0].outcome, None);
    assert_eq!(got[1].command, "FIRST");
    assert_eq!(got[1].args, "a b");
    assert_eq!(got[1].actor, "Alice!a@host.example");
    assert_eq!(got[1].actor_account.as_deref(), Some("alice"));
    assert_eq!(got[1].outcome.as_deref(), Some("ok"));
    assert!(got[0].id > got[1].id);
    assert!(got[0].ts_unix_ms >= got[1].ts_unix_ms);
    let now = i64::try_from(rustworld_util::time::now_unix_ms()).unwrap();
    assert!((now - got[0].ts_unix_ms).abs() < 60_000);

    let other = log.recent("other", 10).await.unwrap();
    assert_eq!(other.len(), 1);
    assert_eq!(other[0].command, "ELSEWHERE");

    assert!(writer.shutdown(Duration::from_secs(5)).await);
}

#[tokio::test]
async fn recent_caps_the_limit_at_100() {
    let Some(url) = pg_url("recent_caps_the_limit_at_100") else {
        return;
    };
    let (_db, _reg, pool) = fresh_db(&url).await;
    audit::migrate(&pool).await.unwrap();
    let log = AuditLog::new(pool.clone());
    let writer = log.spawn_writer();
    for i in 0..150 {
        log.record("ops", rec("CMD", &i.to_string()));
    }
    // Shutdown flushes what is queued.
    assert!(writer.shutdown(Duration::from_secs(5)).await);
    assert_eq!(row_count(&pool).await, 150);

    let got = log.recent("ops", 1000).await.unwrap();
    assert_eq!(got.len(), 100);
    assert_eq!(got[0].args, "149");
    assert_eq!(got[99].args, "50");
    assert_eq!(log.recent("ops", 3).await.unwrap().len(), 3);
    assert!(log.recent("ops", 0).await.unwrap().is_empty());
}

/// `since` reads an instance's records from a point in time on, oldest first, at most `limit` (capped at 100).
#[tokio::test]
async fn since_lists_the_oldest_records_from_a_time_on() {
    let Some(url) = pg_url("since_lists_the_oldest_records_from_a_time_on") else {
        return;
    };
    let (_db, _reg, pool) = fresh_db(&url).await;
    audit::migrate(&pool).await.unwrap();
    let log = AuditLog::new(pool.clone());
    let writer = log.spawn_writer();
    for i in 0..5 {
        log.record("ops", rec("CMD", &i.to_string()));
    }
    log.record("other", rec("ELSEWHERE", ""));
    assert!(writer.shutdown(Duration::from_secs(5)).await);
    // Records 0 and 1 are two days old, 2 is a day old; 3 and 4 are new.
    for (arg, age) in [("0", "2 days"), ("1", "2 days"), ("2", "1 day")] {
        sqlx::query(
            "UPDATE rustworld_audit.audit SET ts = ts - $2::interval WHERE instance = 'ops' AND args = $1",
        )
        .bind(arg)
        .bind(age)
        .execute(&pool)
        .await
        .unwrap();
    }
    let now = i64::try_from(rustworld_util::time::now_unix_ms()).unwrap();
    let args =
        |got: Vec<audit::AuditEntry>| -> Vec<String> { got.into_iter().map(|e| e.args).collect() };
    let hour = 3_600_000;
    // From 36 hours back: the day-old record first, then the new ones.
    assert_eq!(
        args(log.since("ops", now - 36 * hour, 10).await.unwrap()),
        ["2", "3", "4"]
    );
    // The limit keeps the oldest of them.
    assert_eq!(
        args(log.since("ops", now - 72 * hour, 2).await.unwrap()),
        ["0", "1"]
    );
    assert_eq!(
        log.since("ops", now - 72 * hour, 1000).await.unwrap().len(),
        5
    );
    assert!(log.since("ops", now + hour, 10).await.unwrap().is_empty());
    assert!(log.since("ops", 0, 0).await.unwrap().is_empty());
    assert_eq!(args(log.since("other", 0, 10).await.unwrap()), [""]);
}

/// Inserts fail (the table does not exist yet): the writer keeps the newest `QUEUE_CAP` records and retries, and once
/// the table exists every kept record is written.
#[tokio::test]
async fn failed_writes_are_retried_keeping_the_newest() {
    let Some(url) = pg_url("failed_writes_are_retried_keeping_the_newest") else {
        return;
    };
    let (_db, _reg, pool) = fresh_db(&url).await;
    let log = AuditLog::new(pool.clone());
    let writer = log.spawn_writer();
    for i in 0..QUEUE_CAP + 25 {
        log.record("ops", rec("CMD", &i.to_string()));
    }
    assert_eq!(log.dropped(), 25);
    audit::migrate(&pool).await.unwrap();
    until("all kept rows written", async || log.queued() == 0).await;
    assert_eq!(row_count(&pool).await, i64::try_from(QUEUE_CAP).unwrap());
    let oldest: String =
        sqlx::query_scalar("SELECT args FROM rustworld_audit.audit ORDER BY id LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(oldest, "25");
    assert!(writer.shutdown(Duration::from_secs(5)).await);
}

/// The database cannot be reached at startup: that is not a reason to give up. The writer keeps retrying the migration,
/// records stay queued meanwhile, and reading answers "not ready".
#[tokio::test]
async fn unreachable_database_at_startup_keeps_records_queued() {
    let (_reg, pool) = pool("postgres://rw:rw@127.0.0.1:1/none");
    let (log, writer) = AuditLog::start(pool);
    log.record("ops", rec("CMD", ""));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!log.is_disabled());
    assert_eq!(log.queued(), 1);
    assert!(matches!(
        log.recent("ops", 5).await,
        Err(AuditError::NotReady)
    ));
    // The record cannot be flushed; the shutdown deadline ends the writer.
    assert!(!writer.shutdown(Duration::from_millis(200)).await);
}

/// The audit database does not exist yet when the writer starts; once it appears the migration runs and the records
/// queued meanwhile are written.
#[tokio::test]
async fn migration_is_retried_until_the_database_appears() {
    let Some(url) = pg_url("migration_is_retried_until_the_database_appears") else {
        return;
    };
    let name = unique("rw_audit_late");
    let _db = TempDb {
        admin_url: url.clone(),
        name: name.clone(),
    };
    let base = url.rsplit_once('/').unwrap().0;
    let (_reg, pool) = pool(&format!("{base}/{name}"));
    let (log, writer) = AuditLog::start(pool.clone());
    log.record("ops", rec("EARLY", ""));
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(!log.is_disabled());
    assert!(matches!(
        log.recent("ops", 5).await,
        Err(AuditError::NotReady)
    ));

    let (_admin_reg, admin) = self::pool(&url);
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    log.record("ops", rec("LATER", ""));
    until("queued records written", async || log.queued() == 0).await;
    assert_eq!(row_count(&pool).await, 2);
    let got = log.recent("ops", 5).await.unwrap();
    assert_eq!(got.len(), 2);
    assert!(!log.is_disabled());
    assert!(writer.shutdown(Duration::from_secs(5)).await);
}

/// An applied migration that no longer matches the one in the binary is a permanent error: database writes are
/// disabled, records are traced only, and reading answers "disabled".
#[tokio::test]
async fn permanent_migration_error_disables_writes() {
    let Some(url) = pg_url("permanent_migration_error_disables_writes") else {
        return;
    };
    let (_db, _reg, pool) = fresh_db(&url).await;
    audit::migrate(&pool).await.unwrap();
    sqlx::query("UPDATE rustworld_audit._sqlx_migrations SET checksum = '\\x00'")
        .execute(&pool)
        .await
        .unwrap();
    let (log, writer) = AuditLog::start(pool);
    until("writes disabled", async || log.is_disabled()).await;
    log.record("ops", rec("CMD", ""));
    assert_eq!(log.queued(), 0);
    assert!(matches!(
        log.recent("ops", 5).await,
        Err(AuditError::Disabled)
    ));
    assert!(writer.shutdown(Duration::from_secs(1)).await);
}

/// A batch the database keeps rejecting (not for lack of a connection) is dropped after `MAX_WRITE_ATTEMPTS` tries and
/// counted, so it cannot block the records behind it.
#[tokio::test]
async fn a_poison_batch_is_dropped_after_repeated_errors() {
    let Some(url) = pg_url("a_poison_batch_is_dropped_after_repeated_errors") else {
        return;
    };
    let (_db, _reg, pool) = fresh_db(&url).await;
    audit::migrate(&pool).await.unwrap();
    sqlx::query(
        "CREATE FUNCTION rustworld_audit.reject_poison() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN IF NEW.command = 'POISON' THEN RAISE EXCEPTION 'poison'; END IF; RETURN NEW; END $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_poison BEFORE INSERT ON rustworld_audit.audit \
         FOR EACH ROW EXECUTE FUNCTION rustworld_audit.reject_poison()",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(audit::MAX_WRITE_ATTEMPTS, 5);
    let log = AuditLog::new(pool.clone());
    let writer = log.spawn_writer();
    log.record("ops", rec("POISON", ""));
    until("poison batch discarded", async || log.discarded() == 1).await;
    log.record("ops", rec("GOOD", ""));
    until("good record written", async || row_count(&pool).await == 1).await;
    assert_eq!(log.recent("ops", 5).await.unwrap()[0].command, "GOOD");
    assert!(writer.shutdown(Duration::from_secs(5)).await);
}

#[tokio::test]
async fn recent_reports_query_errors() {
    let (_reg, pool) = pool("postgres://rw:rw@127.0.0.1:1/none");
    let log = AuditLog::new(pool);
    assert!(matches!(log.recent("ops", 5).await, Err(AuditError::Db(_))));
}

/// Dropping the writer handle without `shutdown` still flushes the queue and ends the task.
#[tokio::test]
async fn dropping_the_writer_handle_flushes_and_ends() {
    let Some(url) = pg_url("dropping_the_writer_handle_flushes_and_ends") else {
        return;
    };
    let (_db, _reg, pool) = fresh_db(&url).await;
    audit::migrate(&pool).await.unwrap();
    let log = AuditLog::new(pool.clone());
    let writer = log.spawn_writer();
    log.record("ops", rec("CMD", ""));
    drop(writer);
    log.record("ops", rec("CMD", ""));
    until("both rows written", async || row_count(&pool).await == 2).await;
}

/// The dedicated audit role docs/audit.md recommends: the schema owner migrates once, then a role with only
/// INSERT and SELECT on the table (and the sequence) restarts cleanly, writes and reads, but can neither change nor
/// delete records.
#[tokio::test]
async fn a_role_with_only_insert_and_select_writes_and_reads_but_cannot_alter() {
    let Some(url) = pg_url("a_role_with_only_insert_and_select_writes_and_reads_but_cannot_alter")
    else {
        return;
    };
    let (_db, _reg, owner) = fresh_db(&url).await;
    audit::migrate(&owner).await.unwrap();
    let role = unique("rw_audit_writer");
    // The statements of docs/audit.md, "A dedicated audit role".
    for sql in [
        format!("CREATE ROLE {role} LOGIN PASSWORD 'pw'"),
        format!("GRANT USAGE ON SCHEMA rustworld_audit TO {role}"),
        format!("GRANT SELECT, INSERT ON rustworld_audit.audit TO {role}"),
        format!("GRANT USAGE ON SEQUENCE rustworld_audit.audit_id_seq TO {role}"),
        format!("GRANT SELECT ON rustworld_audit._sqlx_migrations TO {role}"),
    ] {
        sqlx::query(&sql).execute(&owner).await.unwrap();
    }
    let db: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&owner)
        .await
        .unwrap();
    let (scheme, rest) = url.split_once("://").unwrap();
    let host_and_path = rest.rsplit_once('@').map_or(rest, |(_, h)| h);
    let host = host_and_path
        .split_once('/')
        .map_or(host_and_path, |(h, _)| h);
    let (_wreg, writer_pool) = pool(&format!("{scheme}://{role}:pw@{host}/{db}"));

    // A restart migrates again: a no-op the restricted role may run.
    audit::migrate(&writer_pool).await.unwrap();
    let log = AuditLog::new(writer_pool.clone());
    let writer = log.spawn_writer();
    log.record("ops", rec("KICK", "#help spammer"));
    until("one row", async || row_count(&owner).await == 1).await;
    assert_eq!(log.recent("ops", 10).await.unwrap().len(), 1);
    assert!(writer.shutdown(Duration::from_secs(5)).await);

    for sql in [
        "UPDATE rustworld_audit.audit SET args = ''",
        "DELETE FROM rustworld_audit.audit",
        "TRUNCATE rustworld_audit.audit",
    ] {
        assert!(
            sqlx::query(sql).execute(&writer_pool).await.is_err(),
            "{sql}"
        );
    }
    assert_eq!(row_count(&owner).await, 1);
    writer_pool.close().await;
    // Roles are cluster-wide: remove this one (its grants live in this database only).
    for sql in [format!("DROP OWNED BY {role}"), format!("DROP ROLE {role}")] {
        let _ = sqlx::query(&sql).execute(&owner).await;
    }
}
