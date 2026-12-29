//! The notify triggers, against PostgreSQL loaded with GNUWorld's schema and data ([`crate::store::testdb`]); a test
//! connection LISTENs on [`CHANNEL`].

use std::time::Duration;

use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgListener;

use super::*;
use crate::store::schema;
use crate::store::testdb::{pool_as, role, seeded_database};

async fn exec(pool: &PgPool, sql: &str) {
    sqlx::raw_sql(sql).execute(pool).await.unwrap();
}

async fn listener(pool: &PgPool) -> PgListener {
    let mut l = PgListener::connect_with(pool).await.unwrap();
    l.listen(CHANNEL).await.unwrap();
    l
}

/// The notifications that arrive within a moment, parsed.
async fn received(l: &mut PgListener) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(n) = tokio::time::timeout(Duration::from_millis(300), l.recv()).await {
        out.push(serde_json::from_str(n.unwrap().payload()).unwrap());
    }
    out
}

fn note(table: &str, op: &str, k: Value) -> Value {
    json!({"t": table, "op": op, "k": k})
}

/// The number of `rw_cs_notify` triggers in the database.
async fn trigger_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM pg_trigger WHERE tgname = 'rw_cs_notify'")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The install is idempotent: a second is `Current`; a missing trigger makes it install again.
#[tokio::test]
async fn the_install_is_idempotent() {
    let Some(db) = seeded_database("notify_idempotent").await else {
        return;
    };
    let p = &db.pool;
    assert_eq!(install(p).await.unwrap(), Install::Installed);
    assert_eq!(trigger_count(p).await, 12);
    assert_eq!(install(p).await.unwrap(), Install::Current);
    exec(p, "DROP TRIGGER rw_cs_notify ON bans").await;
    assert_eq!(install(p).await.unwrap(), Install::Installed);
    assert_eq!(trigger_count(p).await, 12);
    // GNUWorld's own triggers are left alone.
    let gnuworld: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_trigger WHERE tgname LIKE 't\\_%' AND NOT tgisinternal",
    )
    .fetch_one(p)
    .await
    .unwrap();
    assert_eq!(gnuworld, 9, "t_update_* (4), t_new_user, t_delete_* (4)");
}

/// Every table's insert, update and delete sends its key; `webnotices` only its inserts; an update that changes a
/// key also sends the old key.
#[tokio::test]
async fn each_write_sends_its_key() {
    let Some(db) = seeded_database("notify_payloads").await else {
        return;
    };
    let p = &db.pool;
    install(p).await.unwrap();
    let mut l = listener(p).await;
    let uid: i32 = sqlx::query_scalar(
        "INSERT INTO users (user_name, password, last_updated) VALUES ('n1', '', 1) RETURNING id",
    )
    .fetch_one(p)
    .await
    .unwrap();
    assert_eq!(
        received(&mut l).await,
        [note("users", "I", json!({"id": uid}))]
    );
    exec(p, &format!("UPDATE users SET flags = 4 WHERE id = {uid}")).await;
    assert_eq!(
        received(&mut l).await,
        [note("users", "U", json!({"id": uid}))]
    );
    // (table, insert, update, delete, key)
    let cases: Vec<(&str, String, String, String, Value)> = vec![
        (
            "channels",
            "INSERT INTO channels (id, name, channel_ts, last_updated) VALUES (900, '#n', 1, 1)".into(),
            "UPDATE channels SET registered_ts = 5 WHERE id = 900".into(),
            "DELETE FROM channels WHERE id = 900".into(),
            json!({"id": 900}),
        ),
        (
            "levels",
            format!("INSERT INTO levels (channel_id, user_id, access, last_updated) VALUES (1, {uid}, 1, 1)"),
            format!("UPDATE levels SET access = 2 WHERE channel_id = 1 AND user_id = {uid}"),
            format!("DELETE FROM levels WHERE channel_id = 1 AND user_id = {uid}"),
            json!({"channel_id": 1, "user_id": uid}),
        ),
        (
            "bans",
            "INSERT INTO bans (id, channel_id, banmask, last_updated) VALUES (901, 2, '*!*@b', 1)".into(),
            "UPDATE bans SET reason = 'r' WHERE id = 901".into(),
            "DELETE FROM bans WHERE id = 901".into(),
            json!({"id": 901, "channel_id": 2}),
        ),
        (
            "users_fingerprints",
            format!(
                "INSERT INTO users_fingerprints (user_id, fingerprint, added_ts, added_by) VALUES ({uid}, 'FP', 1, 'x')"
            ),
            "UPDATE users_fingerprints SET note = 'n' WHERE fingerprint = 'FP'".into(),
            "DELETE FROM users_fingerprints WHERE fingerprint = 'FP'".into(),
            json!({"fingerprint": "FP", "user_id": uid}),
        ),
        (
            "ip_restrict",
            format!(
                "INSERT INTO ip_restrict (id, user_id, added, added_by, value, expiry) VALUES (902, {uid}, 1, 1, \
                 '10.0.0.1', 0)"
            ),
            "UPDATE ip_restrict SET description = 'd' WHERE id = 902".into(),
            "DELETE FROM ip_restrict WHERE id = 902".into(),
            json!({"id": 902, "user_id": uid}),
        ),
        (
            "noreg",
            "INSERT INTO noreg (id, type) VALUES (903, 3)".into(),
            "UPDATE noreg SET reason = 'r' WHERE id = 903".into(),
            "DELETE FROM noreg WHERE id = 903".into(),
            json!({"id": 903}),
        ),
        (
            "whitelist",
            "INSERT INTO whitelist (id, ip, addedby, addedon, expiresat) VALUES (904, '192.0.2.9', 'a', 1, 2)".into(),
            "UPDATE whitelist SET reason = 'r' WHERE id = 904".into(),
            "DELETE FROM whitelist WHERE id = 904".into(),
            json!({"id": 904}),
        ),
        (
            "glines",
            "INSERT INTO glines (id, host, addedby, addedon, expiresat) VALUES (905, '*@g', 'a', 1, 2)".into(),
            "UPDATE glines SET reason = 'r' WHERE id = 905".into(),
            "DELETE FROM glines WHERE id = 905".into(),
            json!({"id": 905}),
        ),
        (
            "pending",
            format!(
                "INSERT INTO pending (channel_id, manager_id, created_ts, check_start_ts, last_updated) VALUES \
                 (2, {uid}, 1, 1, 1)"
            ),
            "UPDATE pending SET status = 1 WHERE channel_id = 2".into(),
            "DELETE FROM pending WHERE channel_id = 2".into(),
            json!({"channel_id": 2}),
        ),
        (
            "supporters",
            format!("INSERT INTO supporters (channel_id, user_id, last_updated) VALUES (2, {uid}, 1)"),
            format!("UPDATE supporters SET support = 'Y' WHERE user_id = {uid}"),
            format!("DELETE FROM supporters WHERE user_id = {uid}"),
            json!({"channel_id": 2, "user_id": uid}),
        ),
    ];
    for (table, insert, update, delete, key) in cases {
        exec(p, &insert).await;
        exec(p, &update).await;
        exec(p, &delete).await;
        assert_eq!(
            received(&mut l).await,
            [
                note(table, "I", key.clone()),
                note(table, "U", key.clone()),
                note(table, "D", key)
            ],
            "{table}"
        );
    }
    exec(
        p,
        "INSERT INTO webnotices (id, created_ts, contents) VALUES (906, 1, 'hello');\
         UPDATE webnotices SET contents = 'x' WHERE id = 906; DELETE FROM webnotices WHERE id = 906;",
    )
    .await;
    assert_eq!(
        received(&mut l).await,
        [note("webnotices", "I", json!({"id": 906}))]
    );
    // A key change: the new key, then the old one.
    exec(
        p,
        &format!(
            "INSERT INTO levels (channel_id, user_id, access, last_updated) VALUES (1, {uid}, 1, 1);\
             UPDATE levels SET channel_id = 2 WHERE channel_id = 1 AND user_id = {uid};"
        ),
    )
    .await;
    assert_eq!(
        received(&mut l).await,
        [
            note("levels", "I", json!({"channel_id": 1, "user_id": uid})),
            note("levels", "U", json!({"channel_id": 2, "user_id": uid})),
            note("levels", "U", json!({"channel_id": 1, "user_id": uid})),
        ]
    );
    exec(
        p,
        &format!(
            "DELETE FROM levels WHERE user_id = {uid}; DELETE FROM users_lastseen WHERE user_id = {uid};\
             DELETE FROM users WHERE id = {uid};"
        ),
    )
    .await;
    assert_eq!(
        received(&mut l).await,
        [
            note("levels", "D", json!({"channel_id": 2, "user_id": uid})),
            note("users", "D", json!({"id": uid}))
        ]
    );
}

/// A payload carries the key only, never the row's data; a long text key is cut to 200 characters.
#[tokio::test]
async fn a_payload_carries_no_row_data() {
    let Some(db) = seeded_database("notify_no_data").await else {
        return;
    };
    let p = &db.pool;
    install(p).await.unwrap();
    let mut l = listener(p).await;
    exec(
        p,
        "UPDATE users SET password = 'SECRETPASSWORD', email = 'secret@example.test' WHERE id = 1",
    )
    .await;
    let fp = "F".repeat(128);
    exec(
        p,
        &format!(
            "INSERT INTO users_fingerprints (user_id, fingerprint, added_ts, added_by, note) VALUES \
             (1, '{fp}', 1, 'x', 'SECRETNOTE')"
        ),
    )
    .await;
    let raw: Vec<String> = received(&mut l)
        .await
        .into_iter()
        .map(|v| v.to_string())
        .collect();
    assert_eq!(raw.len(), 2);
    for r in &raw {
        assert!(!r.contains("SECRET") && !r.contains("secret"), "{r}");
    }
    // The cut, through a test table with a longer key than GNUWorld's columns allow.
    exec(
        p,
        "CREATE TABLE rw_long (k text); CREATE TRIGGER rw_cs_notify AFTER INSERT ON rw_long FOR EACH ROW \
         EXECUTE FUNCTION rustworld_cservice.notify('k')",
    )
    .await;
    exec(
        p,
        &format!("INSERT INTO rw_long VALUES ('{}')", "é".repeat(300)),
    )
    .await;
    assert_eq!(
        received(&mut l).await,
        [note("rw_long", "I", json!({"k": "é".repeat(200)}))]
    );
}

/// A notification PostgreSQL refuses (a payload over 8000 bytes, through a test table whose key is 45 columns of
/// 200 characters) does not fail the writer: the row is written, no notification is sent.
#[tokio::test]
async fn a_failing_notification_never_aborts_the_writer() {
    let Some(db) = seeded_database("notify_failing").await else {
        return;
    };
    let p = &db.pool;
    install(p).await.unwrap();
    let cols: Vec<String> = (1..=45).map(|i| format!("c{i}")).collect();
    let defs: Vec<String> = cols.iter().map(|c| format!("{c} text")).collect();
    let args: Vec<String> = cols.iter().map(|c| format!("'{c}'")).collect();
    let vals: Vec<String> = cols
        .iter()
        .map(|_| format!("'{}'", "x".repeat(200)))
        .collect();
    exec(
        p,
        &format!(
            "CREATE TABLE rw_big ({}); CREATE TRIGGER rw_cs_notify AFTER INSERT ON rw_big FOR EACH ROW \
             EXECUTE FUNCTION rustworld_cservice.notify({})",
            defs.join(", "),
            args.join(", ")
        ),
    )
    .await;
    let mut l = listener(p).await;
    exec(
        p,
        &format!("INSERT INTO rw_big VALUES ({})", vals.join(", ")),
    )
    .await;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM rw_big")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(count, 1, "the insert is committed");
    assert!(received(&mut l).await.is_empty());
    // A normal write still notifies.
    exec(p, "UPDATE users SET flags = 0 WHERE id = 1").await;
    assert_eq!(
        received(&mut l).await,
        [note("users", "U", json!({"id": 1}))]
    );
}

/// A user without the privilege to install: `NoPrivilege` naming it, first the database's CREATE, then the tables'
/// TRIGGER; a writer without any right on `rustworld_cservice` still writes, and notifies.
#[tokio::test]
async fn without_the_privilege_the_install_names_it() {
    let Some(r) = role("noinstall").await else {
        return;
    };
    let Some(db) = seeded_database("notify_privilege").await else {
        return;
    };
    let p = &db.pool;
    exec(
        p,
        &format!(
            "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {0}; \
             GRANT USAGE ON ALL SEQUENCES IN SCHEMA public TO {0}",
            r.name
        ),
    )
    .await;
    let limited = pool_as(p, &r);
    let db_name: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(p)
        .await
        .unwrap();
    match install(&limited).await.unwrap() {
        Install::NoPrivilege { privilege, message } => {
            assert_eq!(privilege, format!("CREATE on database {db_name}"));
            assert!(message.contains("permission denied"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    exec(
        p,
        &format!("GRANT CREATE ON DATABASE {db_name} TO {}", r.name),
    )
    .await;
    match install(&limited).await.unwrap() {
        Install::NoPrivilege { privilege, .. } => assert_eq!(
            privilege,
            "TRIGGER on table \"public\".\"users\" (or its ownership)"
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(trigger_count(p).await, 0, "rolled back");
    // Installed by the owner, the triggers serve a writer with no right on RustWorld's schema.
    exec(p, "DROP SCHEMA IF EXISTS rustworld_cservice CASCADE").await;
    assert_eq!(install(p).await.unwrap(), Install::Installed);
    let mut l = listener(p).await;
    sqlx::raw_sql("UPDATE users SET flags = 8 WHERE id = 1")
        .execute(&limited)
        .await
        .unwrap();
    assert_eq!(
        received(&mut l).await,
        [note("users", "U", json!({"id": 1}))]
    );
    // Without a grant on the installed schema, the limited user is still refused, naming what it lacks.
    match install(&limited).await.unwrap() {
        Install::NoPrivilege { privilege, .. } => {
            assert!(
                privilege.starts_with("CREATE on schema") || privilege.starts_with("TRIGGER"),
                "{privilege}"
            )
        }
        other => panic!("{other:?}"),
    }
    limited.close().await;
}

/// The SQL scripts in docs/mod are the install's (`CSERVICE_BLESS=1` writes them): the install script installs what [`install`] does, the uninstall
/// leaves no trigger, and the schema check passes after it.
#[tokio::test]
async fn the_scripts_agree_with_the_install() {
    let docs = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/mod");
    if std::env::var_os("CSERVICE_BLESS").is_some() {
        // Writes the scripts from the code (after a change to the install).
        std::fs::write(docs.join("cservice-triggers.sql"), install_script()).unwrap();
        std::fs::write(docs.join("cservice-uninstall.sql"), uninstall_script()).unwrap();
    }
    let triggers = std::fs::read_to_string(docs.join("cservice-triggers.sql")).unwrap();
    let uninstall = std::fs::read_to_string(docs.join("cservice-uninstall.sql")).unwrap();
    assert_eq!(triggers, install_script(), "docs/mod/cservice-triggers.sql");
    assert_eq!(
        uninstall,
        uninstall_script(),
        "docs/mod/cservice-uninstall.sql"
    );
    let Some(db) = seeded_database("notify_scripts").await else {
        return;
    };
    let p = &db.pool;
    exec(p, &triggers).await;
    assert_eq!(trigger_count(p).await, 12);
    assert_eq!(
        mode_width(p).await,
        Some(CHANNEL_MODE_WIDTH),
        "widened (V10)"
    );
    assert_eq!(install(p).await.unwrap(), Install::Current);
    exec(p, &uninstall).await;
    assert_eq!(trigger_count(p).await, 0);
    assert_eq!(mode_width(p).await, Some(CHANNEL_MODE_WIDTH), "left wide");
    // The script never narrows: a wider column, or `text`, is left as it is.
    for (width, expected) in [("VARCHAR(60)", Some(60)), ("text", None)] {
        exec(
            p,
            &format!("ALTER TABLE channels ALTER COLUMN channel_mode TYPE {width}"),
        )
        .await;
        exec(p, &triggers).await;
        assert_eq!(mode_width(p).await, expected, "{width}");
        exec(p, &uninstall).await;
    }
    let schema: Option<String> = sqlx::query_scalar(
        "SELECT nspname::text FROM pg_namespace WHERE nspname = 'rustworld_cservice'",
    )
    .fetch_optional(p)
    .await
    .unwrap();
    assert_eq!(schema, None);
    assert_eq!(schema::check(p).await.unwrap(), Ok(()));
    // GNUWorld's own triggers are still there.
    let gnuworld: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_trigger WHERE tgname LIKE 't\\_%' AND NOT tgisinternal",
    )
    .fetch_one(p)
    .await
    .unwrap();
    assert_eq!(gnuworld, 9);
}

/// A version bump replaces the function and every trigger (`CREATE OR REPLACE TRIGGER`); a disabled trigger is
/// replaced too; a missing one is created, the others left alone.
#[tokio::test]
async fn an_older_or_disabled_install_is_brought_up_to_date() {
    let Some(db) = seeded_database("notify_upgrade").await else {
        return;
    };
    let p = &db.pool;
    assert_eq!(install(p).await.unwrap(), Install::Installed);
    let oids = |p: &PgPool| {
        let p = p.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT string_agg(oid::text, ',' ORDER BY tgrelid) FROM pg_trigger WHERE tgname = 'rw_cs_notify'",
            )
            .fetch_one(&p)
            .await
            .unwrap()
        }
    };
    let before = oids(p).await;
    exec(
        p,
        "UPDATE rustworld_cservice.meta SET value = 1 WHERE name = 'triggers'",
    )
    .await;
    assert_eq!(install(p).await.unwrap(), Install::Installed);
    assert_eq!(oids(p).await, before, "replaced in place, not dropped");
    let version: i32 = sqlx::query_scalar("SELECT value FROM rustworld_cservice.meta")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(version, VERSION);
    let search_path: Vec<String> = sqlx::query_scalar(
        "SELECT unnest(proconfig) FROM pg_proc WHERE proname = 'notify' \
         AND pronamespace = 'rustworld_cservice'::regnamespace",
    )
    .fetch_all(p)
    .await
    .unwrap();
    assert_eq!(search_path, ["search_path=pg_catalog, pg_temp"]);
    exec(p, "ALTER TABLE users DISABLE TRIGGER rw_cs_notify").await;
    assert_eq!(install(p).await.unwrap(), Install::Installed);
    let enabled: String = sqlx::query_scalar(
        "SELECT tgenabled::text FROM pg_trigger WHERE tgname = 'rw_cs_notify' AND tgrelid = 'users'::regclass",
    )
    .fetch_one(p)
    .await
    .unwrap();
    assert_eq!(enabled, "O");
    assert_eq!(install(p).await.unwrap(), Install::Current);
}

/// A table locked by another session: the install gives up after its lock timeout, as `Locked`, and leaves nothing
/// half done.
#[tokio::test]
async fn a_competing_lock_makes_the_install_give_up() {
    let Some(db) = seeded_database("notify_locked").await else {
        return;
    };
    let p = &db.pool;
    let mut holder = p.begin().await.unwrap();
    sqlx::query("LOCK TABLE channels IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *holder)
        .await
        .unwrap();
    match install_waiting(p, 300).await.unwrap() {
        Install::Locked { message } => assert!(message.contains("lock timeout"), "{message}"),
        other => panic!("{other:?}"),
    }
    holder.rollback().await.unwrap();
    assert_eq!(trigger_count(p).await, 0, "rolled back");
    assert_eq!(install(p).await.unwrap(), Install::Installed);
}

/// The width of `channels.channel_mode` (`None`: `text`).
async fn mode_width(pool: &PgPool) -> Option<i32> {
    sqlx::query_scalar(
        "SELECT character_maximum_length::int4 FROM information_schema.columns \
         WHERE table_name = 'channels' AND column_name = 'channel_mode' AND table_schema = ANY (current_schemas(false))",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// V10: the trigger install leaves `channel_mode` alone; the widening, a step of its own, takes GNUWorld's
/// `VARCHAR(26)` to [`CHANNEL_MODE_WIDTH`] (52); a second does nothing; a column narrowed again is widened again; one
/// at 60 or `text` is never narrowed; the schema check passes at any width.
#[tokio::test]
async fn the_widening_widens_channel_mode() {
    let Some(db) = seeded_database("notify_widen").await else {
        return;
    };
    let p = &db.pool;
    assert_eq!(mode_width(p).await, Some(26), "GNUWorld's schema");
    assert_eq!(install(p).await.unwrap(), Install::Installed);
    assert_eq!(mode_width(p).await, Some(26), "not the install's");
    assert_eq!(widen_channel_mode(p).await.unwrap(), Widen::Widened);
    assert_eq!(mode_width(p).await, Some(CHANNEL_MODE_WIDTH));
    assert_eq!(widen_channel_mode(p).await.unwrap(), Widen::Current);
    exec(
        p,
        "ALTER TABLE channels ALTER COLUMN channel_mode TYPE VARCHAR(26)",
    )
    .await;
    assert_eq!(widen_channel_mode(p).await.unwrap(), Widen::Widened);
    assert_eq!(mode_width(p).await, Some(52));
    exec(
        p,
        "ALTER TABLE channels ALTER COLUMN channel_mode TYPE VARCHAR(60)",
    )
    .await;
    assert_eq!(widen_channel_mode(p).await.unwrap(), Widen::Current);
    assert_eq!(mode_width(p).await, Some(60));
    exec(
        p,
        "ALTER TABLE channels ALTER COLUMN channel_mode TYPE text",
    )
    .await;
    assert_eq!(widen_channel_mode(p).await.unwrap(), Widen::Current);
    assert_eq!(mode_width(p).await, None);
    assert_eq!(schema::check(p).await.unwrap(), Ok(()));
    // The triggers are untouched by the widening.
    assert_eq!(trigger_count(p).await, 12);
    assert_eq!(install(p).await.unwrap(), Install::Current);
}

/// V10: the widening finds `channels` as the install script does (`table_name = 'channels'` on the search path), not
/// through `users`: a schema first on the path that holds a `users` table but no `channels` does not hide GNUWorld's.
#[tokio::test]
async fn the_widening_finds_the_channels_schema() {
    let Some(db) = seeded_database("notify_widen_schema").await else {
        return;
    };
    exec(
        &db.pool,
        "CREATE SCHEMA shadow; CREATE TABLE shadow.users (id int4)",
    )
    .await;
    let opts = (*db.pool.connect_options())
        .clone()
        .options([("search_path", "shadow,public")]);
    let p = &PgPool::connect_lazy_with(opts);
    assert_eq!(widen_channel_mode(p).await.unwrap(), Widen::Widened);
    assert_eq!(mode_width(&db.pool).await, Some(CHANNEL_MODE_WIDTH));
    p.close().await;
}

/// V10: a database user that may install the triggers but does not own `channels`, on a `VARCHAR(26)` database: the
/// triggers install all the same, and the widening alone is `NoPrivilege` (PostgreSQL's message names the table),
/// leaving the column at 26.
#[tokio::test]
async fn without_ownership_the_triggers_install_and_the_widening_is_refused() {
    let Some(r) = role("nowiden").await else {
        return;
    };
    let Some(db) = seeded_database("notify_widen_privilege").await else {
        return;
    };
    let p = &db.pool;
    let db_name: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(p)
        .await
        .unwrap();
    exec(
        p,
        &format!(
            "GRANT SELECT, INSERT, UPDATE, DELETE, TRIGGER ON ALL TABLES IN SCHEMA public TO {0}; \
             GRANT USAGE ON ALL SEQUENCES IN SCHEMA public TO {0}; \
             GRANT CREATE ON DATABASE {db_name} TO {0}",
            r.name
        ),
    )
    .await;
    let limited = pool_as(p, &r);
    assert_eq!(mode_width(p).await, Some(26));
    assert_eq!(install(&limited).await.unwrap(), Install::Installed);
    assert_eq!(trigger_count(p).await, 12);
    assert_eq!(mode_width(p).await, Some(26));
    match widen_channel_mode(&limited).await.unwrap() {
        Widen::NoPrivilege { message } => {
            assert!(
                message.contains("owner") && message.contains("channels"),
                "{message}"
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(mode_width(p).await, Some(26));
    assert_eq!(trigger_count(p).await, 12, "the triggers stay");
    assert_eq!(install(&limited).await.unwrap(), Install::Current);
    limited.close().await;
}

/// V10: a reader holding `channels` (ACCESS SHARE) does not stop the trigger install, but the widening, which needs
/// ACCESS EXCLUSIVE, gives up after its lock timeout as `Locked`, leaving the column at 26 and the triggers in place.
#[tokio::test]
async fn a_competing_lock_makes_the_widening_give_up() {
    let Some(db) = seeded_database("notify_widen_locked").await else {
        return;
    };
    let p = &db.pool;
    let mut holder = p.begin().await.unwrap();
    sqlx::query("LOCK TABLE channels IN ACCESS SHARE MODE")
        .execute(&mut *holder)
        .await
        .unwrap();
    assert_eq!(install(p).await.unwrap(), Install::Installed);
    assert_eq!(trigger_count(p).await, 12);
    match widen_channel_mode_waiting(p, 300).await.unwrap() {
        Widen::Locked { message } => assert!(message.contains("lock timeout"), "{message}"),
        other => panic!("{other:?}"),
    }
    holder.rollback().await.unwrap();
    assert_eq!(mode_width(p).await, Some(26));
    assert_eq!(trigger_count(p).await, 12, "the triggers stay");
    assert_eq!(widen_channel_mode(p).await.unwrap(), Widen::Widened);
}
