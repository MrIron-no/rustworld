//! ADDCOMMENT against GNUWorld (ADDCOMMENTCommand.cc 33-73), on the seeded database with phase 6's users
//! ([`crate::commands::acltest`]).

use crate::commands::acltest::{ERIN, SETUP, userlog};
use crate::commands::chantest::{adminlog, notice, run, started};
use crate::testkit::ALICE;

/// ADDCOMMENTCommand.cc 35-58: the usage (true); not logged in and an admin level below 600 refused silently
/// (`isAuthed(theClient, false)`, false; 599 refused, 600 passes); the target unknown (73).
#[tokio::test]
async fn addcomment_refusals_are_silent() {
    let Some((mut m, ctx, log, net, _id, db)) = started("addcomment_refusals", SETUP).await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "ADDCOMMENT").await,
        (
            true,
            vec![notice(ERIN, "SYNTAX: ADDCOMMENT <username> <comment>")]
        )
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "ADDCOMMENT dan hi").await,
        (false, vec![])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "ADDCOMMENT dan hi").await,
        (false, vec![])
    );
    m.cache.bind(ERIN, 1, 1);
    m.cache.level_mut(1, 1).unwrap().record.access = 599;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "ADDCOMMENT dan hi").await,
        (false, vec![])
    );
    m.cache.level_mut(1, 1).unwrap().record.access = 600;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "ADDCOMMENT nobody hi").await,
        (false, vec![notice(ERIN, "I don't know who nobody is.")])
    );
    assert_eq!(userlog(&db.pool, "dan").await, []);
    assert_eq!(adminlog(&db.pool).await, []);
}

/// ADDCOMMENTCommand.cc 64-72: the `userlog` row of event 5 (`EV_COMMENT`), `<comment> (By <user>)` (sqlUser.cc
/// 286-301), empty with only the name ("Comment Blanked for %s."), else "Done. Added comment to %s"; true, so each
/// gets its adminlog row.
#[tokio::test]
async fn the_comment_and_the_blank() {
    let Some((mut m, ctx, log, net, _id, db)) = started("addcomment_rows", SETUP).await else {
        return;
    };
    m.cache.bind(ERIN, 1, 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "ADDCOMMENT DAN").await,
        (true, vec![notice(ERIN, "Comment Blanked for dan.")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "ADDCOMMENT dan seems  fine").await,
        (true, vec![notice(ERIN, "Done. Added comment to dan")])
    );
    let mut rows = userlog(&db.pool, "dan").await;
    rows.sort();
    assert_eq!(
        rows,
        [
            (5, " (By Admin)".to_owned()),
            (5, "seems fine (By Admin)".to_owned())
        ]
    );
    assert_eq!(
        adminlog(&db.pool).await,
        [
            (1, "ADDCOMMENT".into(), "DAN".into()),
            (1, "ADDCOMMENT".into(), "dan seems fine".into())
        ]
    );
}

/// U4h: the replies are responses 1025 and 1026, in the sender's language (Admin French here, with a row of 1026;
/// without a row of 1025 the English text shows).
#[tokio::test]
async fn the_replies_in_the_senders_language() {
    let setup = format!(
        "{SETUP} UPDATE users SET language_id = 2 WHERE id = 1; INSERT INTO translations (language_id, response_id, \
         text, last_updated, deleted) VALUES (2, 1026, 'Commentaire ajoute pour %s', 0, 0);"
    );
    let Some((mut m, ctx, log, net, _id, _db)) = started("addcomment_lang", &setup).await else {
        return;
    };
    m.cache.bind(ERIN, 1, 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "ADDCOMMENT dan fine").await,
        (true, vec![notice(ERIN, "Commentaire ajoute pour dan")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "ADDCOMMENT dan").await,
        (true, vec![notice(ERIN, "Comment Blanked for dan.")])
    );
}
