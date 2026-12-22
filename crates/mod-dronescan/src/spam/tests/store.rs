//! The spam tables in the database (`RUSTWORLD_TEST_PG`): loaded in GNUWorld's orders (`dc` = dronescan.cc
//! 2552-2774), rebuilt by REHASH (REHASHCommand.cc 52), and `last_triggered_*` written on a fire (dc:3170-3175).

use std::time::Duration;

use rustworld_core::NetEvent;
use rustworld_mesh::{InboundMessage, InboundTarget, MessageId, MsgKind};

use super::*;
use crate::commands::tests::Fixture;
use crate::store::Store;

/// A graph of two events, two rules, an action and two monitored channels, inserted out of order.
const SEED: &str = "\
    INSERT INTO dronescan.spam_events (id, name, event_type, param, target, points) VALUES \
        (2, 'cheap', 'TEXT', 'cheap', 1, 3), (1, 'buy', 'TEXT', 'buy', 3, 5);\
    INSERT INTO dronescan.spam_rules (id, name, threshold, allchans) VALUES (2, 'two', 5, false), (1, 'one', 5, true);\
    INSERT INTO dronescan.spam_rule_events (rule_id, event_id, points_override) VALUES (2, 1, NULL), (1, 2, 7), (1, 1, NULL);\
    INSERT INTO dronescan.spam_actions (id, name, action_type, duration, rand_min) VALUES (1, 'g', 'GLINE', NULL, 4);\
    INSERT INTO dronescan.spam_rule_actions (id, rule_id, action_id, action_type) VALUES (3, 1, 1, 'GLINE');\
    INSERT INTO dronescan.spam_exclusions (exclusion_type, value) VALUES ('NICK', 'x*');\
    INSERT INTO dronescan.monitored_channels (id, name, joinasservice, last_triggered_at, last_triggered_rule) VALUES \
        (5, '#Spam', true, 'epoch'::timestamptz + interval '1000 seconds', 'old'), (4, '#two', false, NULL, NULL);\
    INSERT INTO dronescan.spam_rule_channels (rule_id, channel_name) VALUES (2, '#z'), (2, '#a');";

async fn seed(pool: &sqlx::PgPool) {
    sqlx::raw_sql(SEED).execute(pool).await.unwrap();
}

/// dc:2552-2774: every table by id, the links by rule then event or binding, the rule channels by rule then name;
/// NULL columns as `None`.
#[tokio::test]
async fn the_spam_tables_load_in_gnuworlds_order() {
    let Some(db) = crate::tests::test_database("the_spam_tables_load_in_gnuworlds_order").await
    else {
        return;
    };
    let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
    rustworld_db::migrate::run_embedded(&pool, &crate::MIGRATOR, crate::SCHEMA)
        .await
        .unwrap();
    seed(&pool).await;
    let store = Store::open(pool).await.unwrap();
    let t = store.spam();
    let ids = |v: Vec<i32>| v;
    assert_eq!(ids(t.events.iter().map(|e| e.id).collect()), [1, 2]);
    assert_eq!(t.events[0].point_expiry, 60);
    assert_eq!(t.events[0].max_occurrence, None);
    // sqlSpamEvent.cc 25, 52 (2 by default and for NULL) and the schema's default: repeat_min_count is 2 unless set.
    assert_eq!(t.events[0].repeat_min_count, 2);
    assert_eq!(ids(t.rules.iter().map(|r| r.id).collect()), [1, 2]);
    let links: Vec<(i32, i32, Option<i32>)> = t
        .rule_events
        .iter()
        .map(|l| (l.rule_id, l.event_id, l.points_override))
        .collect();
    assert_eq!(links, [(1, 1, None), (1, 2, Some(7)), (2, 1, None)]);
    assert_eq!(
        (
            t.actions[0].duration,
            t.actions[0].rand_min,
            t.actions[0].rand_max
        ),
        (None, Some(4), None)
    );
    assert_eq!(t.rule_actions[0].id, 3);
    assert_eq!(t.exclusions[0].value, "x*");
    assert_eq!(ids(t.monitored.iter().map(|m| m.id).collect()), [4, 5]);
    assert_eq!(t.monitored[1].last_triggered_at, Some(1_000_000));
    let chans: Vec<&str> = t
        .rule_channels
        .iter()
        .map(|c| c.channel_name.as_str())
        .collect();
    assert_eq!(chans, ["#a", "#z"]);
}

/// The last fire is written and cached; a write that comes after a later one leaves the later one.
#[tokio::test]
async fn last_triggered_keeps_the_latest_fire() {
    let Some(db) = crate::tests::test_database("last_triggered_keeps_the_latest_fire").await else {
        return;
    };
    let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
    rustworld_db::migrate::run_embedded(&pool, &crate::MIGRATOR, crate::SCHEMA)
        .await
        .unwrap();
    seed(&pool).await;
    let mut store = Store::open(pool.clone()).await.unwrap();
    store.last_triggered(5, 2_000_000, "new").await.unwrap();
    store.last_triggered(5, 1_500_000, "older").await.unwrap();
    let row: (i64, String) = sqlx::query_as(
        "SELECT (extract(epoch FROM last_triggered_at) * 1000)::int8, last_triggered_rule \
         FROM dronescan.monitored_channels WHERE id = 5",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, (2_000_000, "new".to_owned()));
    // The cache follows the fires as they come.
    let cached = store.spam().monitored.iter().find(|m| m.id == 5).unwrap();
    assert_eq!(cached.last_triggered_rule.as_deref(), Some("older"));
}

/// REHASHCommand.cc 52 (`refreshSpamCaches`): REHASH rebuilds the graph from the tables.
#[tokio::test]
async fn rehash_rebuilds_the_spam_graph() {
    let Some(mut f) = Fixture::new("rehash_rebuilds_the_spam_graph").await else {
        return;
    };
    assert!(f.module_mut().spam.graph.rules.is_empty());
    seed(&f.pool).await;
    sqlx::query("INSERT INTO dronescan.spam_events (id, name, event_type, param) VALUES (3, 'bad', 'TEXT', '(')")
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(
        f.send(1, "REHASH").await,
        ["Reloading all caches from the database...", "Done."]
    );
    let g = &f.module_mut().spam.graph;
    assert_eq!(g.rules.keys().copied().collect::<Vec<_>>(), [1, 2]);
    assert_eq!(g.rules[&1].events, [(1, -1), (2, 7)]);
    assert!(g.monitored("#SPAM").is_some());
    assert!(g.events[&3].pattern.is_none());
    let (_, log) = f.take_logs();
    assert!(
        log.iter()
            .any(|l| l.starts_with("spam event bad: param does not compile")),
        "{log:?}"
    );
}

/// dc:3168-3176: a fire in a monitored channel records the rule and the time in the database; a fire on a text with no
/// channel records nothing.
#[tokio::test]
async fn a_fire_records_the_rule_in_its_channel() {
    let Some(mut f) = Fixture::new("a_fire_records_the_rule_in_its_channel").await else {
        return;
    };
    seed(&f.pool).await;
    f.send(1, "REHASH").await;
    f.module_mut().state = crate::RunState::Run;
    // dc:3168-3176: a text with no channel records nothing.
    let private = InboundMessage {
        id: MessageId(1),
        from: SessionId(4),
        from_nick: "dave".to_owned(),
        from_account: None,
        secure: false,
        target: InboundTarget::Pseudo(crate::commands::tests::ME),
        kind: MsgKind::Privmsg,
        text: "buy".to_owned(),
        seen_by: Vec::new(),
    };
    f.deliver(NetEvent::Message(private)).await;
    // Both rules fire: a private text is in scope for every rule (dc:3098).
    assert_eq!(f.console().await.len(), 2);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let rule: Option<String> = sqlx::query_scalar(
        "SELECT last_triggered_rule FROM dronescan.monitored_channels WHERE id = 5",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(rule.as_deref(), Some("old"));
    let msg = InboundMessage {
        id: MessageId(1),
        from: SessionId(4),
        from_nick: "dave".to_owned(),
        from_account: None,
        secure: false,
        target: InboundTarget::Channel("#spam".to_owned()),
        kind: MsgKind::Privmsg,
        text: "buy".to_owned(),
        seen_by: Vec::new(),
    };
    f.deliver(NetEvent::Message(msg)).await;
    let console = f.console().await;
    assert_eq!(
        console,
        ["[W] [S] one: dave!d@d.example 10.0.0.4 in #spam by E -> GLINE 3600s (now) - \"buy\""]
    );
    let mut rule = None;
    for _ in 0..100 {
        let row: Option<String> = sqlx::query_scalar(
            "SELECT last_triggered_rule FROM dronescan.monitored_channels WHERE id = 5 \
             AND last_triggered_at > 'epoch'::timestamptz + interval '1000 seconds'",
        )
        .fetch_optional(&f.pool)
        .await
        .unwrap();
        if row.is_some() {
            rule = row;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(rule.as_deref(), Some("one"));
}
