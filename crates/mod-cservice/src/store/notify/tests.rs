//! The notify triggers, against PostgreSQL loaded with GNUWorld's schema and data ([`crate::store::testdb`]); a test
//! connection LISTENs on [`CHANNEL`].

use std::time::Duration;

use serde_json::{Value, json};
use sqlx::postgres::PgListener;
use sqlx::{Connection, PgConnection, PgPool};

use super::*;
use crate::store::schema;
use crate::store::testdb::seeded_database;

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

/// A role of the test server, dropped (after the databases it may use) when the guard goes.
struct Role {
    admin_url: String,
    name: String,
}

impl Drop for Role {
    fn drop(&mut self) {
        let (admin, name) = (self.admin_url.clone(), self.name.clone());
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                if let Ok(mut conn) = PgConnection::connect(&admin).await {
                    let _ = sqlx::query(&format!("DROP ROLE IF EXISTS {name}"))
                        .execute(&mut conn)
                        .await;
                }
            });
        })
        .join();
    }
}

/// A login role `rw_cs_<tag>_<pid>` with password `pw`.
async fn role(tag: &str) -> Option<Role> {
    let url = std::env::var("RUSTWORLD_TEST_PG").ok()?;
    let name = format!("rw_cs_{tag}_{}", std::process::id());
    let mut conn = PgConnection::connect(&url).await.unwrap();
    sqlx::query(&format!("DROP ROLE IF EXISTS {name}"))
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::query(&format!("CREATE ROLE {name} LOGIN PASSWORD 'pw'"))
        .execute(&mut conn)
        .await
        .unwrap();
    Some(Role {
        admin_url: url,
        name,
    })
}

/// A pool on the database of `db` as `role`.
fn pool_as(db: &PgPool, role: &Role) -> PgPool {
    let opts = db.connect_options();
    let opts = (*opts).clone().username(&role.name).password("pw");
    PgPool::connect_lazy_with(opts)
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
    assert_eq!(install(p).await.unwrap(), Install::Current);
    exec(p, &uninstall).await;
    assert_eq!(trigger_count(p).await, 0);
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
