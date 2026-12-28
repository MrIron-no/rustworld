//! ADDUSER against GNUWorld (ADDUSERCommand.cc 55-216), on the seeded database with phase 6's users
//! ([`crate::commands::acltest`]).

use crate::cache::records::{level_flags, user_flags};
use crate::commands::acltest::{ERIN, SETUP, level_row, saved, user_flags as db_user_flags};
use crate::commands::chantest::{adminlog, notice, run, started};
use crate::commands::common::NOT_LOGGED_IN;
use crate::commands::responses::DB_ERROR;
use crate::testkit::{ALICE, BOB, CAROL, user_id};

const INSUF: &str = "Sorry, you have insufficient access to perform that command";
const HIGHER: &str = "Cannot add a user with equal or higher access than your own.";
const INVAL: &str = "Invalid access level.";

/// ADDUSERCommand.cc 57-117 in order: the usage with fewer than four words (true), not logged in, not registered (7),
/// access below 400 (3: 399 refused, 400 passes), the access not below the sender's (35), outside 1-999 (36), the
/// target unknown (73).
#[tokio::test]
async fn adduser_refusals_in_order() {
    let Some((mut m, ctx, log, net, id, db)) = started("adduser_refusals", SETUP).await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "ADDUSER #cs-a dan").await,
        (
            true,
            vec![notice(
                ALICE,
                "SYNTAX: ADDUSER <#channel> <username> <access>"
            )]
        )
    );
    m.cache.unbind(ALICE);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "ADDUSER #cs-a dan 100").await,
        (false, vec![notice(ALICE, NOT_LOGGED_IN)])
    );
    m.cache.bind(ALICE, user_id(&m, "alice"), 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "ADDUSER #nope dan 100").await,
        (
            false,
            vec![notice(
                ALICE,
                "The channel #nope doesn't appear to be registered"
            )]
        )
    );
    let carol = user_id(&m, "carol");
    m.cache.level_mut(carol, id).unwrap().record.access = 399;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "ADDUSER #cs-a dan 100").await,
        (false, vec![notice(CAROL, INSUF)])
    );
    m.cache.level_mut(carol, id).unwrap().record.access = 400;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "ADDUSER #cs-a dan 400").await,
        (false, vec![notice(CAROL, HIGHER)])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "ADDUSER #cs-a nobody 100").await,
        (false, vec![notice(CAROL, "I don't know who nobody is.")])
    );
    assert!(
        run(&mut m, &ctx, &log, &net, CAROL, "ADDUSER #cs-a dan 399")
            .await
            .0
    );
    assert_eq!(level_row(&db.pool, "#cs-a", "dan").await.unwrap().0, 399);
}

/// ADDUSERCommand.cc 96-106: `access_higher` comes before the range check: at 450, 1000 is too high (35) and 0 out of
/// range (36); at 1000 (no level may exceed 999), 1000 is too high and 0 and `abc` (`atoi` 0) out of range; 999 passes.
#[tokio::test]
async fn access_higher_before_the_range() {
    let Some((mut m, ctx, log, net, id, _db)) = started("adduser_higher_first", SETUP).await else {
        return;
    };
    let alice = user_id(&m, "alice");
    m.cache.level_mut(alice, id).unwrap().record.access = 450;
    for (access, text) in [
        ("1000", HIGHER),
        ("0", INVAL),
        ("-5", INVAL),
        ("450", HIGHER),
    ] {
        let line = format!("ADDUSER #cs-a dan {access}");
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, &line).await,
            (false, vec![notice(ALICE, text)]),
            "{access}"
        );
    }
    m.cache.level_mut(alice, id).unwrap().record.access = 1000;
    // Out of range, glibc's atoi gives (int)LONG_MIN = 0 (refused, 36) and (int)LONG_MAX = -1 (refused, 36).
    for (access, text) in [
        ("1000", HIGHER),
        ("0", INVAL),
        ("abc", INVAL),
        ("-99999999999999999999", INVAL),
        ("-9223372036854775808", INVAL),
        ("99999999999999999999", INVAL),
    ] {
        let line = format!("ADDUSER #cs-a dan {access}");
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, &line).await,
            (false, vec![notice(ALICE, text)]),
            "{access}"
        );
    }
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ALICE, "ADDUSER #cs-a dan 999").await;
    assert!(ok);
    assert_eq!(
        acts[0],
        notice(ALICE, "Added user dan to #cs-a with access level 999")
    );
}

/// ADDUSERCommand.cc 125-144: a level already there (37, with its access), a NOADDUSER target (173). The target may be
/// given as `=nick`.
#[tokio::test]
async fn already_there_and_noadduser() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("adduser_already", SETUP).await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "ADDUSER #cs-a BOB 100").await,
        (
            false,
            vec![notice(
                ALICE,
                "bob is already added to #cs-a with access level 200."
            )]
        )
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "ADDUSER #cs-a =carol 100").await,
        (
            false,
            vec![notice(
                ALICE,
                "carol is already added to #cs-a with access level 100."
            )]
        )
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "ADDUSER #cs-a frank 100").await,
        (
            false,
            vec![notice(
                ALICE,
                "frank does not wish to be added to channels at this time."
            )]
        )
    );
}

/// ADDUSERCommand.cc 150-195: the level's flags from USERFLAGS (0: none, 1: AUTOOP, 2: AUTOVOICE, 3: none), `added`
/// and `last_modif` the database's time, both by `(<user>) <nick!ident@host>`; cached at once.
#[tokio::test]
async fn the_new_level_takes_the_userflags() {
    let Some((mut m, ctx, log, net, id, db)) = started("adduser_userflags", SETUP).await else {
        return;
    };
    for (userflags, user, flags) in [
        (0, "dan", 0),
        (1, "eve", level_flags::F_AUTOOP),
        (2, "Admin", level_flags::F_AUTOVOICE),
    ] {
        if user == "Admin" {
            let admin = user_id(&m, "admin");
            m.cache.apply(
                &crate::cache::Key::Level {
                    channel_id: id,
                    user_id: admin,
                },
                None,
            );
            sqlx::query("DELETE FROM levels WHERE user_id = $1 AND channel_id = $2")
                .bind(admin)
                .bind(id)
                .execute(&db.pool)
                .await
                .unwrap();
        }
        m.cache.channel_mut(id).unwrap().record.userflags = userflags;
        let line = format!("ADDUSER #cs-a {user} 10");
        assert!(run(&mut m, &ctx, &log, &net, ALICE, &line).await.0);
        let row = level_row(&db.pool, "#cs-a", user).await.unwrap();
        assert_eq!(
            row,
            (
                10,
                flags as i16,
                "(alice) alice!~al@host.example".into(),
                1_700_000_000,
                "(alice) alice!~al@host.example".into(),
                0,
                0,
                String::new(),
                String::new()
            )
        );
        let uid = user_id(&m, user);
        let cached = m.cache.level(uid, id).unwrap().record.clone();
        assert_eq!(
            (cached.access, cached.flags, cached.added),
            (10, flags, 1_700_000_000)
        );
    }
}

/// ADDUSERCommand.cc 170-210, the sender at 500: `Added user …` (38); the target noted in its language (187): saved
/// for eve, who is offline (French); online for dan on each session. No manager note at 500. No adminlog row for a
/// sender without an admin level.
#[tokio::test]
async fn the_target_is_noted_and_no_manager_at_500() {
    let Some((mut m, ctx, log, net, _id, db)) = started("adduser_notes", SETUP).await else {
        return;
    };
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ALICE, "ADDUSER #cs-a eve 100").await;
    assert!(ok);
    assert_eq!(
        acts,
        [notice(
            ALICE,
            "Added user eve to #cs-a with access level 100"
        )]
    );
    assert_eq!(
        saved(&db.pool, "eve").await,
        ["Ajoute a #cs-a au niveau 100"]
    );
    m.cache.bind(ERIN, user_id(&m, "dan"), 1);
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ALICE, "ADDUSER #cs-a dan 42").await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(ALICE, "Added user dan to #cs-a with access level 42"),
            notice(
                ERIN,
                "You have been added to channel #cs-a with access level 42"
            ),
        ]
    );
    assert_eq!(saved(&db.pool, "dan").await, Vec::<String>::new());
    assert_eq!(saved(&db.pool, "alice").await, Vec::<String>::new());
    assert_eq!(adminlog(&db.pool).await, []);
}

/// ADDUSERCommand.cc 204-210: below 500 the managers (alice, online) are noted "%s added %s to channel %s with access
/// level %i"; the target is noted first.
#[tokio::test]
async fn the_managers_are_noted_below_500() {
    let Some((mut m, ctx, log, net, id, db)) = started("adduser_managers", SETUP).await else {
        return;
    };
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.access = 499;
    let (ok, acts) = run(&mut m, &ctx, &log, &net, BOB, "ADDUSER #cs-a dan 100").await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(BOB, "Added user dan to #cs-a with access level 100"),
            notice(
                ALICE,
                "bob added dan to channel #cs-a with access level 100"
            ),
        ]
    );
    assert_eq!(
        saved(&db.pool, "dan").await,
        ["You have been added to channel #cs-a with access level 100"]
    );
}

/// ADDUSERCommand.cc 173: a sender adding itself (here dan, forced on the channel) is not noted.
#[tokio::test]
async fn adding_oneself_is_not_noted() {
    let Some((mut m, ctx, log, net, id, db)) = started("adduser_self", SETUP).await else {
        return;
    };
    let dan = user_id(&m, "dan");
    m.cache.bind(ERIN, dan, 1);
    m.cache
        .channel_mut(id)
        .unwrap()
        .rt
        .force
        .insert(dan, (600, "dan".into()));
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ERIN, "ADDUSER #cs-a dan 100").await;
    assert!(ok);
    assert_eq!(
        acts,
        [notice(
            ERIN,
            "Added user dan to #cs-a with access level 100"
        )]
    );
    assert_eq!(saved(&db.pool, "dan").await, Vec::<String>::new());
}

/// ADDUSERCommand.cc 88, 200-203: on `*` 800 is needed (799 refused); the target gets INVIS (the row written, R7:
/// without the logged-in bit); Admin's command gets an adminlog row.
#[tokio::test]
async fn on_star_800_and_invis() {
    let Some((mut m, ctx, log, net, _id, db)) = started("adduser_star", SETUP).await else {
        return;
    };
    m.cache.bind(ERIN, 1, 1);
    m.cache.level_mut(1, 1).unwrap().record.access = 799;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "ADDUSER * dan 1").await,
        (false, vec![notice(ERIN, INSUF)])
    );
    m.cache.level_mut(1, 1).unwrap().record.access = 800;
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ERIN, "ADDUSER * dan 1").await;
    assert!(ok);
    assert_eq!(
        acts,
        [notice(ERIN, "Added user dan to * with access level 1")]
    );
    assert_eq!(
        db_user_flags(&db.pool, "dan").await,
        user_flags::F_INVIS as i32
    );
    let dan = user_id(&m, "dan");
    assert!(m.cache.user(dan).unwrap().record.has(user_flags::F_INVIS));
    assert_eq!(
        saved(&db.pool, "dan").await,
        ["You have been added to channel * with access level 1"]
    );
    assert_eq!(
        adminlog(&db.pool).await,
        [(1, "ADDUSER".into(), "* dan 1".into())]
    );
}

/// ADDUSERCommand.cc 211-215: a failed insert is `dbErrorMessage`, the command still true; nothing cached or noted.
#[tokio::test]
async fn a_failed_insert_is_the_database_error() {
    let setup = format!(
        "{SETUP} CREATE FUNCTION refuse() RETURNS trigger AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$ LANGUAGE \
         plpgsql; CREATE TRIGGER refuse BEFORE INSERT ON levels FOR EACH ROW EXECUTE FUNCTION refuse();"
    );
    let Some((mut m, ctx, log, net, id, db)) = started("adduser_db_error", &setup).await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "ADDUSER #cs-a dan 100").await,
        (true, vec![notice(ALICE, DB_ERROR.text)])
    );
    assert!(m.cache.level(user_id(&m, "dan"), id).is_none());
    assert_eq!(saved(&db.pool, "dan").await, Vec::<String>::new());
    assert_eq!(m.db_errors, 1);
}
