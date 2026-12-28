//! RustWorld's own response ids of phase 6 (U4h, U4e) and their SQL file.

use super::*;
use crate::store::testdb::seeded_database;
use crate::store::texts::Texts;

/// The ids are unique and increasing, after the enforcement notices' (1001-1006) and clear of GNUWorld's (1-234,
/// 9998, 9999); each text is GNUWorld's printf format (only `%s`).
#[test]
fn the_ids_are_free_and_in_order() {
    let ids: Vec<i32> = ALL.iter().map(|r| r.id).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
    assert_eq!((ids[0], ids[ids.len() - 1]), (1007, 1029));
    for id in &ids {
        assert!(*id > 234 && *id < 9998, "{id}");
        assert_eq!(crate::channel::responses::default_of(*id), "", "{id}");
    }
    for r in ALL {
        let specs = r.text.matches('%').count();
        assert_eq!(specs, r.text.matches("%s").count(), "{}", r.text);
    }
}

/// `docs/mod/cservice-responses.sql` is [`english_rows_script`] (`CSERVICE_BLESS=1` writes it). Run twice on GNUWorld's
/// data it adds one English row per id, GNUWorld's text, and keeps a row that is there already; a language with a row
/// of its own gets it, any other gets the English row.
#[tokio::test]
async fn the_sql_file_adds_the_english_rows() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/mod/cservice-responses.sql");
    if std::env::var_os("CSERVICE_BLESS").is_some() {
        std::fs::write(&path, english_rows_script()).unwrap();
    }
    let script = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        script,
        english_rows_script(),
        "docs/mod/cservice-responses.sql"
    );
    let Some(db) = seeded_database("responses_sql").await else {
        return;
    };
    let p = &db.pool;
    sqlx::raw_sql(
        "INSERT INTO translations (language_id, response_id, text, last_updated, deleted) VALUES \
         (1, 1013, 'kept', 0, 0), (2, 1011, 'Debloque: %s', 0, 0)",
    )
    .execute(p)
    .await
    .unwrap();
    for _ in 0..2 {
        sqlx::raw_sql(&script).execute(p).await.unwrap();
    }
    let rows: Vec<(i32, String)> = sqlx::query_as(
        "SELECT response_id, text FROM translations WHERE language_id = 1 AND response_id BETWEEN 1007 AND 1999 \
         ORDER BY response_id",
    )
    .fetch_all(p)
    .await
    .unwrap();
    let expected: Vec<(i32, String)> = ALL
        .iter()
        .map(|r| {
            let text = if r.id == 1013 { "kept" } else { r.text };
            (r.id, text.to_owned())
        })
        .collect();
    assert_eq!(rows, expected);
    let texts = Texts::load(p).await.unwrap();
    assert_eq!(
        texts.response(Some(2), GLOBALLY_UNSUSPENDED.id, GLOBALLY_UNSUSPENDED.text),
        "Debloque: %s"
    );
    assert_eq!(
        texts.response(Some(3), GLOBALLY_UNSUSPENDED.id, ""),
        GLOBALLY_UNSUSPENDED.text
    );
}
