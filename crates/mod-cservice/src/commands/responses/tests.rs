//! RustWorld's own response ids of phases 6 and 7 (U4h, U4e, V3, V11) and their SQL file.

use super::*;
use crate::store::testdb::seeded_database;
use crate::store::texts::Texts;

/// The ids are unique and increasing, after the enforcement notices' (1001-1006) and clear of GNUWorld's (1-234,
/// 9998, 9999); each text is GNUWorld's printf format (only `%s`, and `%i` in 1036).
#[test]
fn the_ids_are_free_and_in_order() {
    let ids: Vec<i32> = ALL.iter().map(|r| r.id).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
    assert_eq!((ids[0], ids[ids.len() - 1]), (1007, 1056));
    assert_eq!(ids.len(), 50);
    for id in &ids {
        assert!(*id > 234 && *id < 9998, "{id}");
        assert_eq!(crate::channel::responses::default_of(*id), "", "{id}");
    }
    for r in ALL {
        let specs = r.text.matches('%').count();
        let known = r.text.matches("%s").count() + r.text.matches("%i").count();
        assert_eq!(specs, known, "{}", r.text);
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

/// SET's texts (V11, V3): GNUWorld's English word for word (SETCommand.cc 232-1656), the TOTP block's with the typos
/// the spec corrects, by id.
#[test]
fn the_set_texts_are_gnuworlds() {
    let by_id = |id: i32| ALL.iter().find(|r| r.id == id).unwrap().text;
    assert_eq!(by_id(1030), "You have lost the force :(");
    assert_eq!(by_id(1036), "Max Logins now set to %i");
    assert_eq!(
        by_id(1038),
        "The channel settings for %s have been locked by a cservice administrator and cannot be changed."
    );
    assert_eq!(
        by_id(1039),
        "No reason given!  You must specify a reason after ON/OFF"
    );
    assert_eq!(by_id(1042), "COMMENT for %s is: %s");
    assert_eq!(
        by_id(1044),
        "Failed to enable TOTP authentication, please contact a cservice representative"
    );
    assert_eq!(
        by_id(1049),
        "To confirm TOTP activation please configure your device with the above key and type /msg %s set TOTP \
         confirm <token>"
    );
    assert_eq!(
        by_id(1053),
        "TOTP validation failed, invalid key, please make sure your device is configured properly with the correct \
         key"
    );
    assert_eq!(by_id(1050), "Usage: /msg %s set totp CONFIRM <token>");
    assert_eq!(
        by_id(1051),
        "Before confirming TOTP it must be enabled using /msg %s set TOTP on"
    );
    assert_eq!(
        by_id(1052),
        "TOTP key validation failed due to an error, please contact a CService representative"
    );
    assert_eq!(
        by_id(1054),
        "WARNING:  This will enable time-based OTP (one time passwords).  Once enabled, in order to login you will \
         require a device to generate the OTP token which has the stored secret key.  If you are sure, type: /msg %s \
         set totp CONFIRM <token> -force"
    );
    assert_eq!(by_id(1056), "Invalid option %s");
}
