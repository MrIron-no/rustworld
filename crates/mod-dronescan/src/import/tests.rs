//! The importer's tests against a GNUWorld-shaped source and a RustWorld target, each a fresh database on the
//! `RUSTWORLD_TEST_PG` server.

#![allow(clippy::unwrap_used)]

use sqlx::PgPool;

use super::*;
use crate::store::Store;

/// GNUWorld's tables as `doc/dronescan.sql` creates them (its HEAD, after migration 016), comments left out.
const GNUWORLD_SCHEMA: &str = r"
CREATE TABLE users (id serial, user_name varchar(20) NOT NULL, created int4 NOT NULL DEFAULT 0,
 last_seen int4 NOT NULL DEFAULT 0, last_updated int4 NOT NULL DEFAULT 0, last_updated_by varchar(128) NOT NULL,
 flags int4 NOT NULL DEFAULT 0, access int4 NOT NULL DEFAULT 0, PRIMARY KEY (id));
CREATE TABLE fakeclients (id serial, nickname varchar(20) NOT NULL, username varchar(20) NOT NULL,
 hostname varchar(20) NOT NULL, realname varchar(50) NOT NULL, created_by int4 NOT NULL, created_on int4 NOT NULL,
 last_updated int4 NOT NULL, flags int4 DEFAULT 0 NOT NULL, PRIMARY KEY (id),
 FOREIGN KEY (created_by) REFERENCES users (id) ON UPDATE RESTRICT ON DELETE CASCADE, UNIQUE (nickname));
CREATE TABLE spyclients (id serial PRIMARY KEY, nickname varchar(30) NOT NULL, username varchar(20) NOT NULL,
 hostname varchar(100) NOT NULL, ip varchar(45) NOT NULL, realname varchar(50) NOT NULL,
 account varchar(20) DEFAULT NULL, account_id int4 NOT NULL DEFAULT 0, modes varchar(20) NOT NULL DEFAULT '+i',
 enabled bool NOT NULL DEFAULT true, created_by int DEFAULT NULL REFERENCES users(id) ON DELETE SET NULL,
 created_ts int4 NOT NULL DEFAULT 0, modified_ts int4 NOT NULL DEFAULT 0,
 modified_by int DEFAULT NULL REFERENCES users(id) ON DELETE SET NULL, UNIQUE (nickname));
CREATE TABLE exceptionalChannels (id serial, name text unique not null);
CREATE TABLE comlog (id serial PRIMARY KEY, ts int4 NOT NULL, username varchar(128) NOT NULL, command text NOT NULL);
CREATE TABLE spam_events (id serial PRIMARY KEY, name varchar(100) NOT NULL, description text,
 event_type varchar(30) NOT NULL, param text, target int NOT NULL DEFAULT 31,
 case_sensitive bool NOT NULL DEFAULT true, points int NOT NULL DEFAULT 1, point_expiry int NOT NULL DEFAULT 60,
 max_occurrence int DEFAULT NULL, requires_event_id int DEFAULT NULL REFERENCES spam_events(id) ON DELETE SET NULL,
 enabled bool NOT NULL DEFAULT true, repeat_crossuser bool NOT NULL DEFAULT false,
 repeat_min_count int NOT NULL DEFAULT 2, repeat_exclusion_regex text DEFAULT NULL,
 created_ts int4 NOT NULL DEFAULT 0, modified_ts int4 NOT NULL DEFAULT 0,
 modified_by int DEFAULT NULL REFERENCES users(id) ON DELETE SET NULL);
CREATE UNIQUE INDEX ux_spam_events_name_lower ON spam_events (lower(name));
CREATE TABLE spam_rules (id serial PRIMARY KEY, name varchar(100) NOT NULL, description text,
 threshold int NOT NULL DEFAULT 10, wait_on_rule_id int DEFAULT NULL REFERENCES spam_rules(id) ON DELETE SET NULL,
 allchans bool NOT NULL DEFAULT true, points_per varchar(10) NOT NULL DEFAULT 'CLIENT',
 score_globally bool NOT NULL DEFAULT false, enabled bool NOT NULL DEFAULT true, silent bool NOT NULL DEFAULT false,
 report_source varchar(16) NOT NULL DEFAULT 'BOT', created_ts int4 NOT NULL DEFAULT 0,
 modified_ts int4 NOT NULL DEFAULT 0, modified_by int DEFAULT NULL REFERENCES users(id) ON DELETE SET NULL);
CREATE UNIQUE INDEX ux_spam_rules_name_lower ON spam_rules (lower(name));
CREATE TABLE spam_rule_events (rule_id int NOT NULL REFERENCES spam_rules(id) ON DELETE CASCADE,
 event_id int NOT NULL REFERENCES spam_events(id) ON DELETE CASCADE, points_override int DEFAULT NULL,
 PRIMARY KEY (rule_id, event_id));
CREATE TABLE spam_actions (id serial PRIMARY KEY, name varchar(100) NOT NULL, action_type varchar(20) NOT NULL,
 duration int DEFAULT 3600, reason text DEFAULT NULL, delay int NOT NULL DEFAULT 0, rand_min int DEFAULT NULL,
 rand_max int DEFAULT NULL, enabled bool NOT NULL DEFAULT true, prefix_auto bool NOT NULL DEFAULT true,
 created_ts int4 NOT NULL DEFAULT 0, modified_ts int4 NOT NULL DEFAULT 0,
 modified_by int DEFAULT NULL REFERENCES users(id) ON DELETE SET NULL);
CREATE UNIQUE INDEX ux_spam_actions_name_lower ON spam_actions (lower(name));
CREATE TABLE spam_rule_actions (id serial PRIMARY KEY,
 rule_id int NOT NULL REFERENCES spam_rules(id) ON DELETE CASCADE,
 action_id int NOT NULL REFERENCES spam_actions(id) ON DELETE CASCADE, action_type varchar(20) NOT NULL,
 action_duration_override int DEFAULT NULL, action_reason_override text DEFAULT NULL, delay_override int DEFAULT NULL,
 CONSTRAINT ux_spam_rule_actions_rule_action UNIQUE (rule_id, action_id));
CREATE TABLE spam_exclusions (id serial PRIMARY KEY, exclusion_type varchar(10) NOT NULL,
 value varchar(200) NOT NULL, created_ts int4 NOT NULL DEFAULT 0, modified_ts int4 NOT NULL DEFAULT 0,
 modified_by int DEFAULT NULL REFERENCES users(id) ON DELETE SET NULL, UNIQUE (exclusion_type, value));
CREATE TABLE monitored_channels (id serial PRIMARY KEY, name varchar(200) NOT NULL UNIQUE,
 forcejoin bool NOT NULL DEFAULT false, joinasservice bool NOT NULL DEFAULT false, enabled bool NOT NULL DEFAULT true,
 last_triggered_ts int4 DEFAULT NULL, last_triggered_rule varchar(100) DEFAULT NULL,
 created_ts int4 NOT NULL DEFAULT 0, modified_ts int4 NOT NULL DEFAULT 0,
 modified_by int DEFAULT NULL REFERENCES users(id) ON DELETE SET NULL, second_spy_join_interval_min int4 DEFAULT NULL);
CREATE TABLE spam_rule_channels (rule_id int NOT NULL REFERENCES spam_rules(id) ON DELETE CASCADE,
 channel_name varchar(200) NOT NULL, PRIMARY KEY (rule_id, channel_name));
CREATE TABLE monitored_channel_spyclients (
 channel_id int NOT NULL REFERENCES monitored_channels(id) ON DELETE CASCADE,
 spyclient_id int NOT NULL REFERENCES spyclients(id) ON DELETE CASCADE, PRIMARY KEY (channel_id, spyclient_id));
";

/// A source with a row of every kind the import maps, and rows it must skip.
const GNUWORLD_ROWS: &str = r"
INSERT INTO users (id, user_name, created, last_seen, last_updated, last_updated_by, access) VALUES
 (1, 'Alice', 1600000000, 1700000000, 1650000000, 'root', 1000),
 (2, 'bob', 1600000000, 0, 0, 'Alice', 750),
 (3, 'bad name!', 0, 0, 0, 'x', 300),
 (4, 'carol', 0, 0, 0, 'x', 0);
SELECT setval('users_id_seq', 4);
INSERT INTO fakeclients (nickname, username, hostname, realname, created_by, created_on, last_updated)
 VALUES ('fake', 'f', 'f.example', 'Fake', 1, 0, 0);
INSERT INTO comlog (ts, username, command) VALUES (1700000000, 'alice', 'STATUS');
INSERT INTO exceptionalChannels (name) VALUES ('#Quiet'), ('#quiet'), ('#other');
INSERT INTO spyclients (id, nickname, username, hostname, ip, realname, account, account_id, modes, enabled,
 created_by, created_ts, modified_ts, modified_by) VALUES
 (3, 'Watcher', 'w', 'w.example', '10.9.0.3', 'A watcher', 'watchacct', 42, '+i', true, 1, 1600000000, 1600000500, 2),
 (5, 'idle', 'i', 'i.example', '10.9.0.5', 'Idle', '', 0, '+i', false, NULL, 0, 0, NULL);
SELECT setval('spyclients_id_seq', 5);
INSERT INTO spam_events (id, name, description, event_type, param, target, case_sensitive, points, point_expiry,
 max_occurrence, requires_event_id, enabled, repeat_crossuser, repeat_min_count, repeat_exclusion_regex, modified_by)
 VALUES
 (2, 'buy', 'selling', 'TEXT', '(?i)buy now', 5, true, 5, 60, -1, NULL, true, false, 2, NULL, 1),
 (4, 'flood', NULL, 'TEXT_REPEAT', NULL, 1, false, 1, 30, 10, 2, true, true, 3, '^hi$', NULL),
 (6, 'legacy', NULL, 'TEXT_OLD', 'x', 1, true, 1, 60, NULL, NULL, true, false, 2, NULL, NULL),
 (7, 'wide', NULL, 'TEXT', 'x', 300, true, 1, 60, NULL, NULL, true, false, 2, NULL, NULL),
 (8, 'needs', NULL, 'TEXT', 'x', 1, true, 1, 60, NULL, 6, true, false, 2, NULL, NULL);
SELECT setval('spam_events_id_seq', 8);
INSERT INTO spam_rules (id, name, threshold, wait_on_rule_id, allchans, points_per, score_globally, enabled, silent,
 report_source) VALUES
 (1, 'spam', 10, NULL, true, 'IP', false, true, false, 'SPYCLIENT'),
 (3, 'Escalate', 20, 1, false, 'client', true, true, true, 'bot');
SELECT setval('spam_rules_id_seq', 3);
INSERT INTO spam_rule_events (rule_id, event_id, points_override) VALUES (1, 2, NULL), (1, 4, 3), (3, 2, -1),
 (3, 6, NULL);
INSERT INTO spam_actions (id, name, action_type, duration, reason, delay, rand_min, rand_max, enabled, prefix_auto)
 VALUES
 (1, 'gl', 'GLINE', 3600, 'Spam', 0, 5, 10, true, true),
 (2, 'kill', 'KILL', -1, NULL, 30, -1, NULL, true, false),
 (3, 'old', 'REPORT', NULL, NULL, 0, NULL, NULL, true, true);
SELECT setval('spam_actions_id_seq', 3);
INSERT INTO spam_rule_actions (id, rule_id, action_id, action_type, action_duration_override, action_reason_override,
 delay_override) VALUES
 (4, 3, 2, 'KILL', NULL, 'Bye', -5), (2, 1, 1, 'GLINE', 7200, NULL, NULL), (6, 1, 3, 'REPORT', NULL, NULL, NULL);
SELECT setval('spam_rule_actions_id_seq', 6);
INSERT INTO spam_exclusions (id, exclusion_type, value) VALUES
 (1, 'IP', '10.0.0.0/8'), (2, 'GATEWAYIP', '192.0.2.1'), (3, 'HOST', '*.example');
SELECT setval('spam_exclusions_id_seq', 3);
INSERT INTO monitored_channels (id, name, forcejoin, joinasservice, enabled, last_triggered_ts, last_triggered_rule,
 second_spy_join_interval_min) VALUES
 (2, '#spam', true, false, true, 1700000100, 'spam', -1), (4, '#Help', false, true, true, NULL, NULL, 15),
 (5, 'nochan', false, false, true, NULL, NULL, NULL), (6, '#help', false, false, true, NULL, NULL, NULL);
SELECT setval('monitored_channels_id_seq', 6);
SELECT setval('monitored_channels_id_seq', 5);
INSERT INTO spam_rule_channels (rule_id, channel_name) VALUES (3, '#spam'), (3, '#LATER');
INSERT INTO monitored_channel_spyclients (channel_id, spyclient_id) VALUES (2, 3), (5, 3);
";

struct Dbs {
    source: PgPool,
    target: PgPool,
    _guards: [crate::tests::TestDb; 2],
}

async fn dbs(test: &str) -> Option<Dbs> {
    let src_db = crate::tests::test_database(test).await?;
    let dst_db = crate::tests::test_database(test).await?;
    let source = PgPool::connect(&src_db.url).await.unwrap();
    sqlx::raw_sql(GNUWORLD_SCHEMA)
        .execute(&source)
        .await
        .unwrap();
    sqlx::raw_sql(GNUWORLD_ROWS).execute(&source).await.unwrap();
    let target = PgPool::connect(&dst_db.url).await.unwrap();
    Some(Dbs {
        source,
        target,
        _guards: [src_db, dst_db],
    })
}

/// alice's account ID given; bob's not.
fn opts() -> Options {
    Options {
        account_ids: [("alice".to_owned(), 7001)].into_iter().collect(),
        ..Options::default()
    }
}

fn skipped<'a>(report: &'a Report, table: &str, row_prefix: &str) -> Option<&'a str> {
    report
        .skipped
        .iter()
        .find(|s| s.table == table && s.row.starts_with(row_prefix))
        .map(|s| s.reason.as_str())
}

#[tokio::test]
async fn a_gnuworld_database_is_imported() {
    let Some(db) = dbs("a_gnuworld_database_is_imported").await else {
        return;
    };
    // An ID for an account no GNUWorld user has, and bob's given twice with different IDs: both listed.
    let mut given = opts();
    given.account_ids.extend([
        ("nobody".to_owned(), 5),
        ("bob".to_owned(), 1),
        ("bob".to_owned(), 2),
    ]);
    let report = run(&db.source, &db.target, &given).await.unwrap();
    let counts: Vec<(&str, usize)> = report.counts.clone();
    assert_eq!(
        counts,
        [
            ("users", 1),
            ("import_pending", 1),
            ("exceptional_channels", 2),
            ("spy_clients", 2),
            ("spam_events", 3),
            ("spam_rules", 2),
            ("spam_rule_events", 3),
            ("spam_actions", 2),
            ("spam_rule_actions", 2),
            ("spam_exclusions", 2),
            ("monitored_channels", 2),
            ("spam_rule_channels", 2),
            ("monitored_channel_spy_clients", 1),
        ]
    );
    // bob, given with different IDs, is left pending for the module, as a user without an ID is.
    assert_eq!(skipped(&report, "users", "bob"), None, "{report}");
    assert_eq!(
        report.pending,
        [PendingUser {
            account: "bob".to_owned(),
            access: 750
        }]
    );
    assert!(skipped(&report, "users", "bad name!").is_some());
    assert!(
        skipped(&report, "users", "carol")
            .unwrap()
            .contains("access level 0")
    );
    assert!(
        skipped(&report, "--account-id", "nobody")
            .unwrap()
            .contains("no GNUWorld user")
    );
    assert!(
        skipped(&report, "--account-id", "bob")
            .unwrap()
            .contains("different IDs (1, 2): none is used")
    );
    assert!(
        skipped(&report, "spam_events", "needs requires_event_id 6")
            .unwrap()
            .contains("written as none")
    );
    assert!(
        skipped(&report, "monitored_channels", "#help (id 6)")
            .unwrap()
            .contains("another case")
    );
    assert!(skipped(&report, "exceptionalChannels", "#quiet").is_some());
    assert!(
        skipped(&report, "spam_events", "legacy")
            .unwrap()
            .contains("TEXT_OLD")
    );
    assert!(
        skipped(&report, "spam_events", "wide")
            .unwrap()
            .contains("300")
    );
    assert!(skipped(&report, "spam_rule_events", "rule 3 event 6").is_some());
    assert!(skipped(&report, "spam_actions", "old").is_some());
    assert!(skipped(&report, "spam_rule_actions", "6 ").is_some());
    assert!(skipped(&report, "spam_exclusions", "HOST").is_some());
    assert!(skipped(&report, "monitored_channels", "nochan").is_some());
    assert!(skipped(&report, "monitored_channel_spyclients", "channel 5").is_some());

    let store = Store::open(db.target.clone()).await.unwrap();
    let users: Vec<_> = store.users().collect();
    assert_eq!(users.len(), 1);
    assert_eq!(
        (
            users[0].account.as_str(),
            users[0].account_id,
            users[0].access
        ),
        ("alice", 7001, 1000)
    );
    assert_eq!(users[0].last_seen, Some(1_700_000_000_000));
    assert_eq!(users[0].updated_by.as_deref(), Some("root"));
    assert!(store.is_exceptional("#QUIET") && store.is_exceptional("#other"));
    let t = store.spam();
    // GNUWorld's ids are kept on a fresh target.
    let spy_ids: Vec<i32> = t.spy_clients.iter().map(|s| s.id).collect();
    assert_eq!(spy_ids, [3, 5]);
    assert_eq!(t.spy_clients[0].account.as_deref(), Some("watchacct"));
    assert_eq!(t.spy_clients[0].account_id, 42);
    assert_eq!(t.spy_clients[1].account, None);
    assert!(!t.spy_clients[1].enabled);
    let events: Vec<(i32, &str, Option<i32>, Option<i32>)> = t
        .events
        .iter()
        .map(|e| (e.id, e.name.as_str(), e.max_occurrence, e.requires_event_id))
        .collect();
    assert_eq!(
        events,
        [
            (2, "buy", None, None),
            (4, "flood", Some(10), Some(2)),
            (8, "needs", None, None)
        ]
    );
    assert_eq!(t.events[1].repeat_exclusion_regex.as_deref(), Some("^hi$"));
    let rules: Vec<(i32, &str, &str, &str, Option<i32>)> = t
        .rules
        .iter()
        .map(|r| {
            (
                r.id,
                r.name.as_str(),
                r.points_per.as_str(),
                r.report_source.as_str(),
                r.wait_on_rule_id,
            )
        })
        .collect();
    assert_eq!(
        rules,
        [
            (1, "spam", "IP", "SPYCLIENT", None),
            (3, "Escalate", "CLIENT", "BOT", Some(1))
        ]
    );
    let links: Vec<(i32, i32, Option<i32>)> = t
        .rule_events
        .iter()
        .map(|l| (l.rule_id, l.event_id, l.points_override))
        .collect();
    assert_eq!(links, [(1, 2, None), (1, 4, Some(3)), (3, 2, None)]);
    let kill = t.actions.iter().find(|a| a.name == "kill").unwrap();
    assert_eq!((kill.duration, kill.rand_min, kill.delay), (None, None, 30));
    type Binding = (i32, i32, i32, Option<i32>, Option<i32>);
    let bindings: Vec<Binding> = t
        .rule_actions
        .iter()
        .map(|b| {
            (
                b.id,
                b.rule_id,
                b.action_id,
                b.action_duration_override,
                b.delay_override,
            )
        })
        .collect();
    assert_eq!(
        bindings,
        [(2, 1, 1, Some(7200), None), (4, 3, 2, None, None)]
    );
    let exclusions: Vec<(&str, &str)> = t
        .exclusions
        .iter()
        .map(|x| (x.exclusion_type.as_str(), x.value.as_str()))
        .collect();
    assert_eq!(
        exclusions,
        [("IP", "10.0.0.0/8"), ("GATEWAYIP", "192.0.2.1")]
    );
    let monitored: Vec<(i32, &str, bool, Option<i32>)> = t
        .monitored
        .iter()
        .map(|c| {
            (
                c.id,
                c.name.as_str(),
                c.forcejoin,
                c.second_spy_join_interval_min,
            )
        })
        .collect();
    assert_eq!(
        monitored,
        [(2, "#spam", true, None), (4, "#help", false, Some(15))]
    );
    assert_eq!(t.monitored[0].last_triggered_rule.as_deref(), Some("spam"));
    assert_eq!(t.channel_spies.len(), 1);
    let rule_channels: Vec<&str> = t
        .rule_channels
        .iter()
        .map(|c| c.channel_name.as_str())
        .collect();
    assert_eq!(rule_channels, ["#later", "#spam"]);
    let text = report.to_string();
    assert!(text.starts_with("Import committed.\nRows imported:\n"));
    assert!(text.contains("Skipped rows (15):"), "{text}");
    assert!(text.ends_with(&format!("{NOT_IMPORTED}\n")));
}

/// A user given with `--account-id` is imported with it; one without is written to `import_pending` with its level and
/// GNUWorld's fields, and listed as pending, resolved by the module.
#[tokio::test]
async fn a_user_without_an_account_id_is_left_pending() {
    let Some(db) = dbs("a_user_without_an_account_id_is_left_pending").await else {
        return;
    };
    let report = run(&db.source, &db.target, &opts()).await.unwrap();
    assert_eq!(
        (report.count("users"), report.count("import_pending")),
        (1, 1)
    );
    let text = report.to_string();
    assert!(
        text.contains(
            "Pending users (1), resolved by the module at its first Ready:\n  bob (level 750)\n"
        ),
        "{text}"
    );
    let store = Store::open(db.target.clone()).await.unwrap();
    assert_eq!(store.snapshot().user("alice").unwrap().account_id, 7001);
    assert!(store.snapshot().user("bob").is_none());
    let pending = store.pending_users().await.unwrap();
    assert_eq!(pending.len(), 1);
    let bob = &pending[0];
    assert_eq!((bob.account.as_str(), bob.access), ("bob", 750));
    assert_eq!(bob.last_seen, None);
    assert_eq!(bob.created_at, 1_600_000_000_000);
    assert_eq!(bob.updated_by.as_deref(), Some("Alice"));
}

/// Without any `--account-id`, every valid user is pending and none is imported.
#[tokio::test]
async fn without_account_ids_every_user_is_pending() {
    let Some(db) = dbs("without_account_ids_every_user_is_pending").await else {
        return;
    };
    let report = run(&db.source, &db.target, &Options::default())
        .await
        .unwrap();
    assert_eq!(
        (report.count("users"), report.count("import_pending")),
        (0, 2)
    );
    let accounts: Vec<&str> = report.pending.iter().map(|p| p.account.as_str()).collect();
    assert_eq!(accounts, ["alice", "bob"]);
    // The invalid name and the level of 0 are still skipped, not pending.
    assert!(skipped(&report, "users", "bad name!").is_some());
    assert!(skipped(&report, "users", "carol").is_some());
    let store = Store::open(db.target.clone()).await.unwrap();
    assert_eq!(store.users().count(), 0);
    let pending: Vec<(String, i32)> = store
        .pending_users()
        .await
        .unwrap()
        .into_iter()
        .map(|p| (p.account, p.access))
        .collect();
    assert_eq!(
        pending,
        [("alice".to_owned(), 1000), ("bob".to_owned(), 750)]
    );
}

/// Forced, a user without an ID the target has already (resolved by the module meanwhile) is updated in place, its
/// account ID kept, and not left pending again.
#[tokio::test]
async fn a_forced_run_updates_a_resolved_user_in_place() {
    let Some(db) = dbs("a_forced_run_updates_a_resolved_user_in_place").await else {
        return;
    };
    run(&db.source, &db.target, &opts()).await.unwrap();
    let mut store = Store::open(db.target.clone()).await.unwrap();
    let added = store.adopt_pending("bob", 4242).await.unwrap();
    assert_eq!(added.map(|u| (u.account_id, u.access)), Some((4242, 750)));
    sqlx::query("UPDATE dronescan.users SET access = 5 WHERE account = 'bob'")
        .execute(&db.target)
        .await
        .unwrap();
    let forced = Options {
        force: true,
        ..opts()
    };
    let report = run(&db.source, &db.target, &forced).await.unwrap();
    assert_eq!(
        (report.count("users"), report.count("import_pending")),
        (2, 0)
    );
    assert!(report.pending.is_empty());
    let store = Store::open(db.target.clone()).await.unwrap();
    let bob = store.snapshot().user("bob").unwrap();
    assert_eq!((bob.account_id, bob.access), (4242, 750));
    assert!(store.pending_users().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_dry_run_writes_nothing() {
    let Some(db) = dbs("a_dry_run_writes_nothing").await else {
        return;
    };
    let dry = Options {
        dry_run: true,
        ..opts()
    };
    let report = run(&db.source, &db.target, &dry).await.unwrap();
    assert_eq!(report.count("spam_events"), 3);
    assert!(report.to_string().starts_with("Dry run:"));
    let store = Store::open(db.target.clone()).await.unwrap();
    assert_eq!(store.users().count(), 0);
    assert!(store.spam().events.is_empty());
    // Nothing was written, so a real run needs no --force.
    run(&db.source, &db.target, &opts()).await.unwrap();
}

/// A second run is refused; forced, it updates what is there by key and leaves the tables as they were.
#[tokio::test]
async fn a_forced_second_run_changes_nothing() {
    let Some(db) = dbs("a_forced_second_run_changes_nothing").await else {
        return;
    };
    run(&db.source, &db.target, &opts()).await.unwrap();
    let before = Store::open(db.target.clone()).await.unwrap();
    let pending_before = before.pending_users().await.unwrap();
    assert_eq!(pending_before.len(), 1);
    let err = run(&db.source, &db.target, &opts()).await.unwrap_err();
    assert!(matches!(err, ImportError::TargetNotEmpty("users")), "{err}");
    let forced = Options {
        force: true,
        ..opts()
    };
    run(&db.source, &db.target, &forced).await.unwrap();
    let after = Store::open(db.target.clone()).await.unwrap();
    assert_eq!(after.spam(), before.spam());
    let users = |s: &Store| -> Vec<(String, i64, i32)> {
        s.users()
            .map(|u| (u.account.clone(), u.account_id, u.access))
            .collect()
    };
    assert_eq!(users(&after), users(&before));
    assert_eq!(after.pending_users().await.unwrap(), pending_before);
}

/// Into a target that has rows of its own: an id the target uses already is not taken over (the row gets a fresh
/// one), a row with the same key is updated in place, and the links follow the ids given.
#[tokio::test]
async fn ids_the_target_uses_are_left_to_it() {
    let Some(db) = dbs("ids_the_target_uses_are_left_to_it").await else {
        return;
    };
    rustworld_db::migrate::run_embedded(&db.target, &crate::MIGRATOR, crate::SCHEMA)
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO dronescan.spam_events (id, name, event_type, param) VALUES (2, 'mine', 'TEXT', 'x'); \
         INSERT INTO dronescan.spam_rules (id, name) VALUES (9, 'SPAM'); \
         SELECT setval(pg_get_serial_sequence('dronescan.spam_events', 'id'), 2); \
         SELECT setval(pg_get_serial_sequence('dronescan.spam_rules', 'id'), 9);",
    )
    .execute(&db.target)
    .await
    .unwrap();
    let forced = Options {
        force: true,
        ..opts()
    };
    run(&db.source, &db.target, &forced).await.unwrap();
    let store = Store::open(db.target.clone()).await.unwrap();
    let t = store.spam();
    let id_of = |name: &str| t.events.iter().find(|e| e.name == name).unwrap().id;
    assert_eq!(id_of("mine"), 2);
    let buy = id_of("buy");
    assert!(buy > 8, "a fresh id past both sides': {buy}");
    assert_eq!(id_of("flood"), 4);
    assert_eq!(
        t.events
            .iter()
            .find(|e| e.name == "flood")
            .unwrap()
            .requires_event_id,
        Some(buy)
    );
    // GNUWorld's `spam` updated the target's `SPAM` (names are unique without case) and kept its id.
    let rule = t.rules.iter().find(|r| r.id == 9).unwrap();
    assert_eq!(
        (rule.name.as_str(), rule.points_per.as_str()),
        ("spam", "IP")
    );
    assert!(
        t.rule_events
            .iter()
            .any(|l| l.rule_id == 9 && l.event_id == buy)
    );
}

/// Every timestamp the import writes, table by table, as text.
async fn timestamps(db: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT 'users ' || account || ' ' || updated_at::text || ' ' || coalesce(last_seen::text, '-') \
         FROM dronescan.users \
         UNION ALL SELECT 'pending ' || account || ' ' || updated_at::text || ' ' || created_at::text || ' ' || \
         coalesce(last_seen::text, '-') FROM dronescan.import_pending \
         UNION ALL SELECT 'spy ' || nick || ' ' || modified_at::text FROM dronescan.spy_clients \
         UNION ALL SELECT 'event ' || name || ' ' || modified_at::text FROM dronescan.spam_events \
         UNION ALL SELECT 'rule ' || name || ' ' || modified_at::text FROM dronescan.spam_rules \
         UNION ALL SELECT 'action ' || name || ' ' || modified_at::text FROM dronescan.spam_actions \
         UNION ALL SELECT 'exclusion ' || value || ' ' || modified_at::text FROM dronescan.spam_exclusions \
         UNION ALL SELECT 'channel ' || name || ' ' || modified_at::text FROM dronescan.monitored_channels \
         ORDER BY 1",
    )
    .fetch_all(db)
    .await
    .unwrap()
}

/// A forced run keeps the target's timestamps where GNUWorld's are 0 (never set), so two forced runs change none.
#[tokio::test]
async fn forced_runs_keep_the_timestamps() {
    let Some(db) = dbs("forced_runs_keep_the_timestamps").await else {
        return;
    };
    run(&db.source, &db.target, &opts()).await.unwrap();
    let first = timestamps(&db.target).await;
    assert!(first.len() > 10, "{first:?}");
    let forced = Options {
        force: true,
        ..opts()
    };
    for _ in 0..2 {
        // now() moves on between the runs.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        run(&db.source, &db.target, &forced).await.unwrap();
        assert_eq!(timestamps(&db.target).await, first);
    }
}

/// The value the next `nextval` of `table`'s id sequence gives, without taking it (`last_value`, `is_called`).
async fn sequence(db: &PgPool, table: &str) -> (i64, bool) {
    sqlx::query_as(&format!(
        "SELECT last_value, is_called FROM dronescan.{table}_id_seq"
    ))
    .fetch_one(db)
    .await
    .unwrap()
}

/// A dry run touches no sequence; a real one moves each past the ids it wrote, and leaves an empty table's alone.
#[tokio::test]
async fn sequences_move_only_on_a_commit() {
    let Some(db) = dbs("sequences_move_only_on_a_commit").await else {
        return;
    };
    let dry = Options {
        dry_run: true,
        ..opts()
    };
    run(&db.source, &db.target, &dry).await.unwrap();
    for table in [
        "spam_events",
        "spam_rules",
        "spy_clients",
        "monitored_channels",
    ] {
        assert_eq!(sequence(&db.target, table).await, (1, false), "{table}");
    }
    sqlx::raw_sql("DELETE FROM spam_rule_actions; DELETE FROM spam_actions;")
        .execute(&db.source)
        .await
        .unwrap();
    run(&db.source, &db.target, &opts()).await.unwrap();
    assert_eq!(sequence(&db.target, "spam_events").await, (8, true));
    assert_eq!(sequence(&db.target, "spam_rules").await, (3, true));
    assert_eq!(sequence(&db.target, "monitored_channels").await, (4, true));
    // No action imported: the empty table's sequence still gives 1 first.
    assert_eq!(sequence(&db.target, "spam_actions").await, (1, false));
}
