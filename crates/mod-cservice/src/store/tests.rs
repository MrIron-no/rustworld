//! The schema check and the texts, against PostgreSQL loaded with GNUWorld's schema and data ([`testdb`]).

use super::texts::{Arg, ENGLISH, NO_RESPONSE, atoi, fill};
use super::*;
use crate::store::testdb::gnuworld_database;

/// The schema check passes on GNUWorld's schema and names a dropped column, then a dropped table.
#[tokio::test]
async fn the_schema_check_passes_on_gnuworlds_schema_and_names_what_is_missing() {
    let Some(db) = gnuworld_database("schema_check").await else {
        return;
    };
    assert_eq!(schema::check(&db.pool).await.unwrap(), Ok(()));
    sqlx::query("ALTER TABLE translations DROP COLUMN text")
        .execute(&db.pool)
        .await
        .unwrap();
    let missing = schema::check(&db.pool).await.unwrap().unwrap_err();
    assert_eq!(
        missing,
        SchemaError::MissingColumn {
            table: "translations".into(),
            column: "text".into()
        }
    );
    assert_eq!(
        missing.to_string(),
        "GNUWorld's cservice column translations.text is missing"
    );
    match Store::open(db.pool.clone()).await {
        Err(StoreError::Schema(e)) => assert_eq!(e, missing),
        other => panic!("expected the schema error, got {other:?}"),
    }
    sqlx::query("DROP TABLE variables")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        schema::check(&db.pool).await.unwrap(),
        Err(SchemaError::MissingTable("variables".into()))
    );
}

/// The first missing item in [`schema::NEEDED`]'s order.
#[test]
fn first_missing_goes_in_order() {
    use std::collections::{BTreeMap, BTreeSet};
    let mut present: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (table, columns) in schema::NEEDED {
        // A table may be listed more than once (phase 3 adds columns of `users`).
        present
            .entry((*table).to_owned())
            .or_default()
            .extend(columns.iter().map(|c| (*c).to_owned()));
    }
    assert_eq!(schema::first_missing(schema::NEEDED, &present), None);
    present.get_mut("help").unwrap().remove("topic");
    present.remove("languages");
    assert_eq!(
        schema::first_missing(schema::NEEDED, &present),
        Some(SchemaError::MissingTable("languages".into()))
    );
}

/// The texts load with GNUWorld's counts: 13 variables (cservice.config.sql), 25 languages, 4334 translations and
/// 998 help texts (1003 rows; `SET MASSDEOPPRO` is there twice in five languages, and `std::map::insert` keeps the
/// first).
#[tokio::test]
async fn the_texts_load_with_gnuworlds_counts() {
    let Some(db) = gnuworld_database("texts_counts").await else {
        return;
    };
    let store = Store::open(db.pool.clone()).await.unwrap();
    assert_eq!(store.texts().counts(), (13, 25, 4334, 998));
    let t = store.texts();
    assert_eq!(t.variable("flood_messages"), Some("1"));
    assert_eq!(t.variable_int("MAX_BANS"), 300);
    assert_eq!(t.variable_int("NO_SUCH_VARIABLE"), 0);
    assert_eq!(
        t.language("EN").map(|l| (l.id, l.name.as_str())),
        Some((1, "English"))
    );
    assert_eq!(t.language("FR").map(|l| l.id), Some(2));
    assert_eq!(t.language("en"), None);
}

/// getResponse (cservice.cc 2064-2101): the user's language; else English; else the caller's text; else its own.
#[tokio::test]
async fn response_falls_back_as_get_response() {
    let Some(db) = gnuworld_database("texts_response").await else {
        return;
    };
    let mut store = Store::open(db.pool.clone()).await.unwrap();
    let t = store.texts();
    // 7, chan_not_reg: in English and in French.
    assert_eq!(
        t.response(None, 7, "x"),
        "The channel %s doesn't appear to be registered"
    );
    assert_eq!(t.response(Some(ENGLISH), 7, ""), t.response(None, 7, ""));
    assert_ne!(t.response(Some(2), 7, ""), t.response(None, 7, ""));
    // A language with no translation of 7 falls back to English (2087-2092).
    sqlx::query("DELETE FROM translations WHERE language_id = 2 AND response_id = 7")
        .execute(&db.pool)
        .await
        .unwrap();
    store.reload_texts().await.unwrap();
    let t = store.texts();
    assert_eq!(
        t.response(Some(2), 7, "x"),
        "The channel %s doesn't appear to be registered"
    );
    // An id nobody has: the caller's text (2094-2096), else GNUWorld's (2098).
    assert_eq!(
        t.response(Some(2), 424_242, "Ignore list is empty"),
        "Ignore list is empty"
    );
    assert_eq!(t.response(None, 424_242, ""), NO_RESPONSE);
    assert_eq!(
        NO_RESPONSE,
        "Unable to retrieve response. Please contact a cservice administrator."
    );
}

/// getHelpMessage (cservice.cc 2021-2044): by topic and language, `SET <topic>` for a SET option, English fallback.
#[tokio::test]
async fn help_by_topic_and_language() {
    let Some(db) = gnuworld_database("texts_help").await else {
        return;
    };
    let mut store = Store::open(db.pool.clone()).await.unwrap();
    let t = store.texts();
    let showignore = t.help(None, "SHOWIGNORE");
    assert!(showignore.starts_with("/msg X showignore"), "{showignore}");
    // A SET option asked without SET.
    assert_eq!(t.help(None, "AUTOTOPIC"), t.help(None, "SET AUTOTOPIC"));
    assert!(!t.help(None, "SET AUTOTOPIC").is_empty());
    // French has its own.
    assert_ne!(t.help(Some(2), "SHOWIGNORE"), showignore);
    // No such topic, and the topic is case-sensitive (HELP uppercases it).
    assert_eq!(t.help(None, "NOSUCHTOPIC"), "");
    assert_eq!(t.help(None, "showignore"), "");
    // A topic French lacks is English's (fixed fallback, deviation P2).
    sqlx::query("DELETE FROM help WHERE language_id = 2 AND topic = 'SHOWIGNORE'")
        .execute(&db.pool)
        .await
        .unwrap();
    store.reload_texts().await.unwrap();
    assert_eq!(store.texts().help(Some(2), "SHOWIGNORE"), showignore);
}

#[test]
fn atoi_reads_as_c() {
    assert_eq!(atoi("42"), 42);
    assert_eq!(atoi("  -7x"), -7);
    assert_eq!(atoi("+3"), 3);
    assert_eq!(atoi("x1"), 0);
    assert_eq!(atoi(""), 0);
}

#[test]
fn fill_replaces_conversions_in_order() {
    assert_eq!(
        fill("%s for %i minutes", &[Arg::Str("*!*@h"), Arg::Int(5)]),
        "*!*@h for 5 minutes"
    );
    assert_eq!(fill("100%% %d", &[Arg::Int(-2)]), "100% -2");
    assert_eq!(fill("%.2f%%", &[Arg::Float(1.5)]), "1.50%");
    // A conversion with no argument stays as written.
    assert_eq!(fill("%s and %s", &[Arg::Str("a")]), "a and %s");
    assert_eq!(fill("trailing %", &[]), "trailing %");
}

/// A `SQL_ASCII` database holding GNUWorld's Latin-1 help line (`SET LANG`'s `FR - Fran\xe7ais`) as raw bytes: the
/// store opens, and the text reads as Latin-1; on a `UTF8` database the same text reads the same.
#[tokio::test]
async fn texts_load_from_a_sql_ascii_database_with_latin1_bytes() {
    use crate::store::testdb::{Encoding, gnuworld_database_in};
    let Some(db) = gnuworld_database_in("texts_sql_ascii", Encoding::SqlAscii).await else {
        return;
    };
    let encoding: String = sqlx::query_scalar("SELECT current_setting('server_encoding')")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(encoding, "SQL_ASCII");
    let raw: Vec<u8> = sqlx::query_scalar(
        "SELECT convert_to(contents, 'SQL_ASCII') FROM help WHERE language_id = 1 AND topic = 'SET LANG'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(raw.windows(8).any(|w| w == b"Fran\xe7ais"));
    // Read as UTF-8 text, as before, the row is refused.
    let as_text: Result<String, _> = sqlx::query_scalar(
        "SELECT contents FROM help WHERE language_id = 1 AND topic = 'SET LANG'",
    )
    .fetch_one(&db.pool)
    .await;
    assert!(as_text.is_err());
    let store = Store::open(db.pool.clone()).await.unwrap();
    let lang = store.texts().help(None, "SET LANG");
    assert!(lang.contains("FR - Français"), "{lang}");
    assert_eq!(store.texts().counts(), (13, 25, 4334, 998));
    let Some(utf8) = gnuworld_database("texts_utf8_same").await else {
        return;
    };
    let same = Store::open(utf8.pool.clone()).await.unwrap();
    assert_eq!(same.texts().help(None, "SET LANG"), lang);
}

#[test]
fn decode_is_utf8_else_latin1() {
    use super::texts::decode;
    assert_eq!(decode("Français".as_bytes()), "Français");
    assert_eq!(decode(b"Fran\xe7ais"), "Français");
}

/// S1 (the user's decision of 2026-12-23): the read commands' own queries leave a soft-deleted level out, as the
/// cache does: ACCESS's list, CHANINFO's owners and STATUS' list; INFO's auto-invite query, GNUWorld's one read of
/// `deleted`, too.
#[tokio::test]
async fn the_reads_leave_soft_deleted_levels_out() {
    let Some(db) = crate::store::testdb::seeded_database("reads_soft_deleted").await else {
        return;
    };
    let p = &db.pool;
    let chan: i32 = sqlx::query_scalar("SELECT id FROM channels WHERE name = '#cs-a'")
        .fetch_one(p)
        .await
        .unwrap();
    let carol: i32 = sqlx::query_scalar("SELECT id FROM users WHERE user_name = 'carol'")
        .fetch_one(p)
        .await
        .unwrap();
    sqlx::raw_sql(&format!(
        "UPDATE levels SET flags = flags | {} WHERE user_id = {carol} AND channel_id = {chan}; \
         UPDATE levels SET deleted = 1 WHERE user_id = {carol} OR (channel_id = {chan} AND access = 500);",
        crate::cache::records::level_flags::F_AUTOINVITE
    ))
    .execute(p)
    .await
    .unwrap();
    let access: Vec<String> = reads::access_rows(p, chan, 0, 0)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.user_name)
        .collect();
    assert_eq!(access, ["bob", "Admin"]);
    assert_eq!(reads::owners(p, chan).await.unwrap(), []);
    let status: Vec<(String, i32)> = reads::levels_by_access(p, chan).await.unwrap();
    assert_eq!(status, [("bob".to_owned(), 200), ("Admin".to_owned(), 75)]);
    assert!(!reads::has_auto_invite(p, carol).await.unwrap());
}
