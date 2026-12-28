//! `NoteAllAuthedClients` (cservice.cc 6582-6628), `getChannelManager` (2840-2855) and `NoteChannelManager`
//! (6642-6647), on the seeded database (`#cs-a`: alice 500, bob 200, carol 100, Admin 75).

use std::sync::Arc;

use rustworld_core::Module;
use rustworld_mesh::Action;
use sqlx::PgPool;

use super::*;
use crate::testkit::{ALICE, BOB, CAROL, Sent, module_started, network, sent, user_id};

/// The saved notices of user `id`: message and time, oldest first.
async fn saved(pool: &PgPool, id: i32) -> Vec<(String, i32)> {
    sqlx::query_as("SELECT message, last_updated FROM notices WHERE user_id = $1 ORDER BY last_updated, message_id")
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Seven saved notices of carol, at times 1 to 7.
const SEVEN_NOTES: &str = "INSERT INTO notices (user_id, message, last_updated) SELECT u.id, 'n' || t, t \
                           FROM users u, generate_series(1, 7) t WHERE u.user_name = 'carol';";

/// cservice.cc 6593-6602: a user with sessions gets the text on each of them, in binding order, each counted towards
/// the session's output (`setOutputTotal`); nothing is saved. A text is cut at 1023 bytes (the 1024-byte buffer).
#[tokio::test]
async fn a_bound_user_is_told_on_every_session() {
    let Some((mut m, ctx, log, _net, db)) = module_started("notes_online", "", "").await else {
        return;
    };
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(BOB, alice, 1));
    assert!(m.cache.bind(ALICE, alice, 1));
    m.note_all_authed_clients(&ctx, alice, "You have been added")
        .await;
    assert_eq!(
        sent(&log).await,
        [
            Sent::ToUser(BOB, "You have been added".into()),
            Sent::ToUser(ALICE, "You have been added".into()),
        ]
    );
    assert_eq!(m.flood.client(BOB).output, 19);
    assert_eq!(m.flood.client(ALICE).output, 19);
    assert_eq!(saved(&db.pool, alice).await, []);
    let long = "y".repeat(1500);
    m.note_all_authed_clients(&ctx, alice, &long).await;
    let texts: String = sent(&log)
        .await
        .into_iter()
        .filter_map(|s| match s {
            Sent::ToUser(BOB, t) => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), NOTE_ROOM);
}

/// cservice.cc 6604-6621: a user without a session gets the text saved with the database's time; with `max_notes`
/// (7) saved already, the oldest goes first, so seven are kept.
#[tokio::test]
async fn an_absent_user_gets_the_note_saved_trimmed_to_max_notes() {
    let Some((mut m, ctx, log, _net, db)) = module_started("notes_offline", "", SEVEN_NOTES).await
    else {
        return;
    };
    let carol = user_id(&m, "carol");
    m.note_all_authed_clients(&ctx, carol, "Your access on #cs-a has been suspended.")
        .await;
    assert_eq!(sent(&log).await, []);
    let rows = saved(&db.pool, carol).await;
    assert_eq!(rows.len(), 7);
    assert_eq!(rows[0].0, "n2");
    assert_eq!(rows[6].0, "Your access on #cs-a has been suspended.");
    assert!(rows[6].1 > 1_700_000_000);
    // A user with fewer: nothing deleted.
    let bob = user_id(&m, "bob");
    m.note_all_authed_clients(&ctx, bob, "one").await;
    m.note_all_authed_clients(&ctx, bob, "two").await;
    let rows: Vec<String> = saved(&db.pool, bob)
        .await
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert_eq!(rows, ["one", "two"]);
}

/// cservice.cc 6976-6977: `max_notes = 0` is 7. With `max_notes = 3` and seven saved, only the rows of the oldest time
/// go before the new one is saved (6608-6611): one trim per note, so seven stay seven.
#[tokio::test]
async fn max_notes_zero_is_seven_and_the_trim_takes_the_oldest_time() {
    let Some((mut m, ctx, _log, _net, db)) =
        module_started("notes_max_zero", "max_notes = 0", SEVEN_NOTES).await
    else {
        return;
    };
    let carol = user_id(&m, "carol");
    m.note_all_authed_clients(&ctx, carol, "new").await;
    assert_eq!(saved(&db.pool, carol).await.len(), 7);
    let Some((mut m, ctx, _log, _net, db)) =
        module_started("notes_max_three", "max_notes = 3", SEVEN_NOTES).await
    else {
        return;
    };
    m.note_all_authed_clients(&ctx, carol, "new").await;
    let rows: Vec<String> = saved(&db.pool, carol)
        .await
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert_eq!(rows, ["n2", "n3", "n4", "n5", "n6", "n7", "new"]);
}

/// U7: GNUWorld's DELETE matches the oldest time of this user in every user's notices; here only this user's go.
#[tokio::test]
async fn the_trim_leaves_other_users_notices() {
    let other = format!(
        "{SEVEN_NOTES} INSERT INTO notices (user_id, message, last_updated) SELECT id, 'bob''s', 1 FROM users \
         WHERE user_name = 'bob';"
    );
    let Some((mut m, ctx, _log, _net, db)) = module_started("notes_other_users", "", &other).await
    else {
        return;
    };
    let (carol, bob) = (user_id(&m, "carol"), user_id(&m, "bob"));
    m.note_all_authed_clients(&ctx, carol, "new").await;
    assert_eq!(saved(&db.pool, bob).await, [("bob's".to_owned(), 1)]);
    assert_eq!(saved(&db.pool, carol).await.len(), 7);
}

/// cservice.cc 6583: nothing is sent or saved for an empty text, or while X is not on the network (`Connected &&
/// MyUplink`).
#[tokio::test]
async fn nothing_for_an_empty_text_or_without_x() {
    let Some((mut m, ctx, log, _net, db)) = module_started("notes_nothing", "", "").await else {
        return;
    };
    let carol = user_id(&m, "carol");
    m.note_all_authed_clients(&ctx, carol, "").await;
    let (offline, _log2) = Ctx::new_for_test_answering(
        "cservice",
        m.manifest().scopes,
        None,
        Arc::clone(&network()),
        |_: &Action| rustworld_mesh::Outcome::Confirmed,
    );
    m.note_all_authed_clients(&offline, carol, "text").await;
    assert!(m.cache.bind(CAROL, carol, 1));
    m.note_all_authed_clients(&offline, carol, "text").await;
    assert_eq!(sent(&log).await, []);
    assert_eq!(saved(&db.pool, carol).await, []);
}

/// cservice.cc 2840-2855 (U6): the managers are the users with a level of exactly 500 on the channel, whatever their
/// suspension, by user id; 499 and 501 are not.
#[tokio::test]
async fn the_managers_are_exactly_the_level_500_users() {
    let setup = "UPDATE levels SET access = 500, suspend_expires = 2000000000 FROM users u WHERE u.id = user_id AND \
                 u.user_name = 'bob' AND channel_id = (SELECT id FROM channels WHERE name = '#cs-a'); \
                 UPDATE levels SET access = 501 FROM users u WHERE u.id = user_id AND u.user_name = 'carol' AND \
                 channel_id = (SELECT id FROM channels WHERE name = '#cs-a'); \
                 UPDATE levels SET access = 499 WHERE user_id = 1 AND \
                 channel_id = (SELECT id FROM channels WHERE name = '#cs-a');";
    let Some((m, _ctx, _log, _net, _db)) = module_started("notes_managers", "", setup).await else {
        return;
    };
    let chan = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    let mut expected = vec![user_id(&m, "alice"), user_id(&m, "bob")];
    expected.sort_unstable();
    assert_eq!(m.channel_managers(chan), expected);
    assert_eq!(m.channel_managers(-1), Vec::<i32>::new());
}

/// cservice.cc 6642-6647 (U1): each manager is noted, online or offline, and the text goes as it is: a `%` in a name
/// is not read as a conversion.
#[tokio::test]
async fn the_managers_are_noted_with_the_text_as_it_is() {
    let setup = "UPDATE levels SET access = 500 FROM users u WHERE u.id = user_id AND u.user_name = 'bob' AND \
                 channel_id = (SELECT id FROM channels WHERE name = '#cs-a');";
    let Some((mut m, ctx, log, _net, db)) = module_started("notes_note_managers", "", setup).await
    else {
        return;
    };
    let chan = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    let (alice, bob) = (user_id(&m, "alice"), user_id(&m, "bob"));
    assert!(m.cache.bind(ALICE, alice, 1));
    let text = "carol added 100%s%d to channel #cs-a with access level 5";
    m.note_channel_manager(&ctx, chan, text).await;
    assert_eq!(sent(&log).await, [Sent::ToUser(ALICE, text.into())]);
    assert_eq!(saved(&db.pool, bob).await[0].0, text);
}
