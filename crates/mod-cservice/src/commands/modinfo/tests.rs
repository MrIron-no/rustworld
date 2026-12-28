//! MODINFO against GNUWorld (MODINFOCommand.cc 44-393), on the seeded database with phase 6's users
//! ([`crate::commands::acltest`]).

use std::sync::Arc;

use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, Outcome, SessionId};

use crate::cache::records::{level_flags, user_flags};
use crate::commands::acltest::{ERIN, SETUP, level_row, saved, user_flags as db_user_flags};
use crate::commands::chantest::{adminlog, notice, run, started, started_on};
use crate::commands::common::NOT_LOGGED_IN;
use crate::testkit::{ALICE, BOB, CAROL, user_id};

const USAGE: &str = "SYNTAX: MODINFO <#channel> [ACCESS <username> <level>] [AUTOMODE <username> <NONE|OP|VOICE>] \
                     [INVITE <ON|OFF>]";
const INSUF: &str = "Sorry, you have insufficient access to perform that command";
const MOD_HIGHER: &str = "Cannot modify a user with equal or higher access than your own.";

/// MODINFOCommand.cc 46-70: fewer than four words, an unknown subcommand, ACCESS or AUTOMODE without a fifth word are
/// the usage (true), before the login check; INVITE and TOTP with four words go on to it.
#[tokio::test]
async fn the_short_forms_are_the_usage() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("modinfo_usage", SETUP).await else {
        return;
    };
    m.cache.unbind(ALICE);
    for line in [
        "MODINFO #cs-a ACCESS",
        "MODINFO #cs-a FOO bob",
        "MODINFO #cs-a ACCESS bob",
        "MODINFO #cs-a automode bob",
    ] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, line).await,
            (true, vec![notice(ALICE, USAGE)]),
            "{line}"
        );
    }
    for line in ["MODINFO #cs-a invite on", "MODINFO dan TOTP OFF"] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, line).await,
            (false, vec![notice(ALICE, NOT_LOGGED_IN)]),
            "{line}"
        );
    }
}

/// The network: X opped on `#cs-a`, alice, bob, carol, dave (logged in as `dan`, its account flags showing TOTP) and
/// erin.
fn dave_with_totp() -> Arc<rustworld_mesh::State> {
    Arc::new(
        StateBuilder::new()
            .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
            .umodes(1000, "+k")
            .user(1, "alice", "~al", "host.example", "192.0.2.1")
            .user(2, "bob", "bob", "oper.example", "192.0.2.1")
            .user(3, "carol", "ca", "real.example", "192.0.2.9")
            .user(4, "dave", "dave", "host.example", "192.0.2.4")
            .account(4, "dan", 77, 0x001)
            .user(5, "erin", "er", "plain.example", "198.51.100.5")
            .member("#cs-a", 1000, true, false)
            .member("#cs-a", 1, true, false)
            .build(),
    )
}

/// MODINFOCommand.cc 72-110, with `enable_totp` on: an admin level below 800 (3, 799 refused), an unknown user, the
/// sender itself, ON, an unknown option (word 3 as typed); OFF with TOTP on clears it, writes the row, pushes the
/// account flags and is true (an adminlog row); OFF again is "already disabled" (false). The name shown is word 1 as
/// typed.
#[tokio::test]
async fn totp_off() {
    let setup = format!("{SETUP} UPDATE users SET flags = 1024 WHERE user_name = 'dan';");
    let Some((mut m, ctx, log, net, _id, db)) =
        started_on("modinfo_totp", &setup, dave_with_totp(), |_: &Action| {
            Outcome::Confirmed
        })
        .await
    else {
        return;
    };
    m.config.enable_totp = true;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "MODINFO dan TOTP OFF").await,
        (false, vec![notice(ALICE, INSUF)])
    );
    m.cache.bind(ERIN, 1, 1);
    m.cache.level_mut(1, 1).unwrap().record.access = 799;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "MODINFO dan TOTP OFF").await,
        (false, vec![notice(ERIN, INSUF)])
    );
    m.cache.level_mut(1, 1).unwrap().record.access = 800;
    for (line, text) in [
        ("MODINFO nobody TOTP OFF", "I can't find nobody anywhere"),
        (
            "MODINFO admin TOTP OFF",
            "Sorry, you can not disable your own TOTP setting",
        ),
        ("MODINFO dan TOTP on", "Cannot enable TOTP for other users"),
        (
            "MODINFO dan TOTP Maybe",
            "Unknown option Maybe , valid option is OFF",
        ),
    ] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ERIN, line).await,
            (false, vec![notice(ERIN, text)]),
            "{line}"
        );
    }
    let dan = user_id(&m, "dan");
    m.cache.bind(SessionId(4), dan, 1);
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ERIN, "MODINFO DAN totp off").await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            Action::AccountSet {
                target: SessionId(4),
                account: "dan".into(),
                id: 77,
                flags: 0,
            },
            notice(ERIN, "TOTP Authentication disabled for DAN"),
        ]
    );
    assert_eq!(db_user_flags(&db.pool, "dan").await, 0);
    assert!(
        !m.cache
            .user(dan)
            .unwrap()
            .record
            .has(user_flags::F_TOTP_ENABLED)
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "MODINFO dan TOTP OFF").await,
        (
            false,
            vec![notice(ERIN, "TOTP Authentication already disabled for dan")]
        )
    );
    assert_eq!(
        adminlog(&db.pool).await,
        [(1, "MODINFO".into(), "DAN totp off".into())]
    );
}

/// U4e (the user's decision of 2026-12-28): with `enable_totp` off (the default) TOTP OFF is refused, "TOTP
/// Authentication is not enabled" (1029, false), after the admin level, the user and the sender checks; the flag
/// stays. ON and an unknown option are answered as before.
#[tokio::test]
async fn totp_off_refused_when_totp_is_disabled() {
    let setup = format!("{SETUP} UPDATE users SET flags = 1024 WHERE user_name = 'dan';");
    let Some((mut m, ctx, log, net, _id, db)) = started("modinfo_totp_disabled", &setup).await
    else {
        return;
    };
    assert!(!m.config.enable_totp);
    m.cache.bind(ERIN, 1, 1);
    for (line, text) in [
        ("MODINFO dan TOTP OFF", "TOTP Authentication is not enabled"),
        ("MODINFO eve TOTP OFF", "TOTP Authentication is not enabled"),
        ("MODINFO nobody TOTP OFF", "I can't find nobody anywhere"),
        (
            "MODINFO admin TOTP OFF",
            "Sorry, you can not disable your own TOTP setting",
        ),
        ("MODINFO dan TOTP ON", "Cannot enable TOTP for other users"),
    ] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ERIN, line).await,
            (false, vec![notice(ERIN, text)]),
            "{line}"
        );
    }
    assert_eq!(db_user_flags(&db.pool, "dan").await, 1024);
    assert_eq!(adminlog(&db.pool).await, []);
}

/// MODINFOCommand.cc 95-98: a failed write is "Failed to disable totp for %s" (false); the cache keeps the flag (U3).
#[tokio::test]
async fn totp_off_failed() {
    let setup = format!(
        "{SETUP} UPDATE users SET flags = 1024 WHERE user_name = 'dan'; CREATE FUNCTION refuse() RETURNS trigger AS \
         $$ BEGIN RAISE EXCEPTION 'refused'; END $$ LANGUAGE plpgsql; CREATE TRIGGER refuse BEFORE UPDATE ON users \
         FOR EACH ROW EXECUTE FUNCTION refuse();"
    );
    let Some((mut m, ctx, log, net, _id, _db)) = started("modinfo_totp_failed", &setup).await
    else {
        return;
    };
    m.config.enable_totp = true;
    m.cache.bind(ERIN, 1, 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "MODINFO dan TOTP OFF").await,
        (false, vec![notice(ERIN, "Failed to disable totp for dan")])
    );
    let dan = user_id(&m, "dan");
    assert!(
        m.cache
            .user(dan)
            .unwrap()
            .record
            .has(user_flags::F_TOTP_ENABLED)
    );
}

/// MODINFOCommand.cc 120-190: the channel (7); INVITE at access 1 (a suspended level is 0: told, then 3); a forced
/// sender without a level (3); `*` (the potatoes); ON and OFF on the sender's own level (178; true, U4d: an admin's
/// gets its adminlog row, GNUWorld returns false); anything else the usage (false).
#[tokio::test]
async fn invite() {
    let Some((mut m, ctx, log, net, id, db)) = started("modinfo_invite", SETUP).await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "MODINFO #nope INVITE ON").await,
        (
            false,
            vec![notice(
                CAROL,
                "The channel #nope doesn't appear to be registered"
            )]
        )
    );
    m.cache.bind(ERIN, 1, 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "MODINFO #cs-b INVITE ON").await,
        (
            false,
            vec![
                notice(ERIN, "Your access on #cs-b has been suspended."),
                notice(ERIN, INSUF)
            ]
        )
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "MODINFO * INVITE ON").await,
        (
            false,
            vec![notice(
                ERIN,
                "It is a mistake to think you can solve any major problems just with potatoes."
            )]
        )
    );
    let dan = user_id(&m, "dan");
    m.cache.bind(ERIN, dan, 1);
    m.cache
        .channel_mut(id)
        .unwrap()
        .rt
        .force
        .insert(dan, (600, "dan".into()));
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "MODINFO #cs-a INVITE ON").await,
        (false, vec![notice(ERIN, INSUF)])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "MODINFO #cs-a INVITE on").await,
        (
            true,
            vec![notice(CAROL, "Set INVITE on login ON for channel #cs-a")]
        )
    );
    let flags = (level_flags::F_AUTOVOICE | level_flags::F_AUTOINVITE) as i16;
    assert_eq!(
        level_row(&db.pool, "#cs-a", "carol").await.unwrap().1,
        flags
    );
    let carol = user_id(&m, "carol");
    assert!(
        m.cache
            .level(carol, id)
            .unwrap()
            .record
            .has(level_flags::F_AUTOINVITE)
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "MODINFO #cs-a INVITE OFF").await,
        (
            true,
            vec![notice(CAROL, "Set INVITE on login OFF for channel #cs-a")]
        )
    );
    assert_eq!(
        level_row(&db.pool, "#cs-a", "carol").await.unwrap().1,
        level_flags::F_AUTOVOICE as i16
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            CAROL,
            "MODINFO #cs-a INVITE maybe"
        )
        .await,
        (false, vec![notice(CAROL, USAGE)])
    );
    assert_eq!(adminlog(&db.pool).await, []);
    m.cache.bind(ERIN, 1, 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "MODINFO #cs-a INVITE ON").await,
        (
            true,
            vec![notice(ERIN, "Set INVITE on login ON for channel #cs-a")]
        )
    );
    assert_eq!(
        adminlog(&db.pool).await,
        [(1, "MODINFO".into(), "#cs-a INVITE ON".into())]
    );
}

/// MODINFOCommand.cc 130-144, 196-218: access 400 needed (800 on `*`: 799 refused); the target unknown (73), without
/// a level (75).
#[tokio::test]
async fn access_levels_and_targets() {
    let Some((mut m, ctx, log, net, id, _db)) = started("modinfo_targets", SETUP).await else {
        return;
    };
    let carol = user_id(&m, "carol");
    m.cache.level_mut(carol, id).unwrap().record.access = 399;
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            CAROL,
            "MODINFO #cs-a ACCESS bob 10"
        )
        .await,
        (false, vec![notice(CAROL, INSUF)])
    );
    m.cache.bind(ERIN, 1, 1);
    m.cache.level_mut(1, 1).unwrap().record.access = 799;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "MODINFO * ACCESS dan 10").await,
        (false, vec![notice(ERIN, INSUF)])
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            "MODINFO #cs-a ACCESS nobody 10"
        )
        .await,
        (false, vec![notice(ALICE, "I don't know who nobody is.")])
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            "MODINFO #cs-a AUTOMODE dan OP"
        )
        .await,
        (
            false,
            vec![notice(ALICE, "dan doesn't appear to have access in #cs-a.")]
        )
    );
}

/// MODINFOCommand.cc 230-268: a target at the sender's access refused (76) unless the sender is forced; the new access
/// outside 1-999 (36); at or above the sender's (77).
#[tokio::test]
async fn access_refusals_and_the_forced_sender() {
    let Some((mut m, ctx, log, net, id, db)) = started("modinfo_access_refusals", SETUP).await
    else {
        return;
    };
    let (bob, carol) = (user_id(&m, "bob"), user_id(&m, "carol"));
    m.cache.level_mut(bob, id).unwrap().record.access = 400;
    m.cache.level_mut(carol, id).unwrap().record.access = 400;
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            BOB,
            "MODINFO #cs-a ACCESS carol 10"
        )
        .await,
        (false, vec![notice(BOB, MOD_HIGHER)])
    );
    for (access, text) in [
        ("0", "Invalid access level."),
        ("1000", "Invalid access level."),
        (
            "500",
            "Cannot give a user higher or equal access to your own.",
        ),
    ] {
        let line = format!("MODINFO #cs-a ACCESS bob {access}");
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, &line).await,
            (false, vec![notice(ALICE, text)]),
            "{access}"
        );
    }
    // dan, forced at 450, modifies bob at 450: a forced sender passes 76 (MODINFOCommand.cc 235).
    let dan = user_id(&m, "dan");
    m.cache.bind(ERIN, dan, 1);
    m.cache
        .channel_mut(id)
        .unwrap()
        .rt
        .force
        .insert(dan, (450, "dan".into()));
    m.cache.level_mut(bob, id).unwrap().record.access = 450;
    let (ok, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        ERIN,
        "MODINFO #cs-a ACCESS bob 50",
    )
    .await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(ERIN, "Modified bob's access level on channel #cs-a to 50"),
            notice(BOB, "Your access on #cs-a has been modified from 450 to 50"),
            notice(
                ALICE,
                "dan modified bob's access on channel #cs-a from 450 to 50"
            ),
        ]
    );
    let row = level_row(&db.pool, "#cs-a", "bob").await.unwrap();
    assert_eq!(
        (row.0, row.1, row.3, row.4.as_str()),
        (50, 0, 1_700_000_000, "(dan) erin!er@plain.example")
    );
}

/// MODINFOCommand.cc 276-287: AUTOVOICE goes below 25, AUTOOP below 100; USERFLAGS 2 adds AUTOVOICE from 25, USERFLAGS
/// 1 AUTOOP from 100; a reason without a suspension is cleared, one with a suspension kept. The target is noted
/// offline; no manager note at 500.
#[tokio::test]
async fn access_auto_flags_and_the_reason() {
    let setup = format!(
        "{SETUP} UPDATE levels SET suspend_reason = 'old' FROM users u WHERE u.id = user_id AND \
         u.user_name IN ('carol', 'bob');"
    );
    let Some((mut m, ctx, log, net, id, db)) = started("modinfo_access_flags", &setup).await else {
        return;
    };
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.suspend_expires = 1;
    m.cache.unbind(CAROL);
    m.cache.channel_mut(id).unwrap().record.userflags = 2;
    for (access, flags, reason) in [(24, 0, ""), (25, level_flags::F_AUTOVOICE, "")] {
        let line = format!("MODINFO #cs-a ACCESS carol {access}");
        assert!(run(&mut m, &ctx, &log, &net, ALICE, &line).await.0);
        let row = level_row(&db.pool, "#cs-a", "carol").await.unwrap();
        assert_eq!(
            (row.0, row.1, row.8.as_str()),
            (access, flags as i16, reason)
        );
    }
    assert_eq!(
        saved(&db.pool, "carol").await,
        [
            "Your access on #cs-a has been modified from 100 to 24",
            "Your access on #cs-a has been modified from 24 to 25",
        ]
    );
    m.cache.channel_mut(id).unwrap().record.userflags = 1;
    for (access, flags) in [(99, 0), (100, level_flags::F_AUTOOP)] {
        let line = format!("MODINFO #cs-a ACCESS bob {access}");
        let (ok, acts) = run(&mut m, &ctx, &log, &net, ALICE, &line).await;
        assert!(ok);
        assert_eq!(acts.len(), 2, "{acts:?}");
        let row = level_row(&db.pool, "#cs-a", "bob").await.unwrap();
        assert_eq!(
            (row.0, row.1, row.8.as_str()),
            (access, flags as i16, "old")
        );
    }
}

/// MODINFOCommand.cc 313-390: on `*` the ego line; the target above, or at the sender's access and not the sender,
/// refused (76); the sender itself at its own access may; OP, VOICE and NONE set the flags, `last_modif` and
/// `last_modif_by` as ACCESS does and are true (U4d: an admin's gets its adminlog row; GNUWorld leaves `last_modif`
/// and returns false); anything else the usage (true).
#[tokio::test]
async fn automode() {
    let Some((mut m, ctx, log, net, id, db)) = started("modinfo_automode", SETUP).await else {
        return;
    };
    m.cache.bind(ERIN, 1, 1);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ERIN,
            "MODINFO * AUTOMODE admin OP"
        )
        .await,
        (
            false,
            vec![notice(
                ERIN,
                "If there's anything more important than my ego around, I want it caught and shot now."
            )]
        )
    );
    let (bob, carol) = (user_id(&m, "bob"), user_id(&m, "carol"));
    m.cache.level_mut(carol, id).unwrap().record.access = 400;
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            CAROL,
            "MODINFO #cs-a AUTOMODE alice OP"
        )
        .await,
        (false, vec![notice(CAROL, MOD_HIGHER)])
    );
    m.cache.level_mut(bob, id).unwrap().record.access = 400;
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            CAROL,
            "MODINFO #cs-a AUTOMODE bob NONE"
        )
        .await,
        (false, vec![notice(CAROL, MOD_HIGHER)])
    );
    for (mode, flags) in [
        ("op", level_flags::F_AUTOOP),
        ("VOICE", level_flags::F_AUTOVOICE),
        ("None", 0),
    ] {
        let line = format!("MODINFO #cs-a AUTOMODE carol {mode}");
        let text = format!(
            "Set AUTOMODE to {} for carol on channel #cs-a",
            mode.to_ascii_uppercase()
        );
        assert_eq!(
            run(&mut m, &ctx, &log, &net, CAROL, &line).await,
            (true, vec![notice(CAROL, &text)])
        );
        let row = level_row(&db.pool, "#cs-a", "carol").await.unwrap();
        assert_eq!(
            (row.1, row.3, row.4.as_str()),
            (
                flags as i16,
                1_700_000_000,
                "(carol) carol!ca@carolacct.users.undernet.org"
            )
        );
    }
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            CAROL,
            "MODINFO #cs-a AUTOMODE carol ALL"
        )
        .await,
        (true, vec![notice(CAROL, USAGE)])
    );
    assert_eq!(adminlog(&db.pool).await, []);
    m.cache.bind(ERIN, 1, 1);
    m.cache.level_mut(1, id).unwrap().record.access = 450;
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ERIN,
            "MODINFO #cs-a AUTOMODE carol VOICE"
        )
        .await,
        (
            true,
            vec![notice(
                ERIN,
                "Set AUTOMODE to VOICE for carol on channel #cs-a"
            )]
        )
    );
    assert_eq!(
        level_row(&db.pool, "#cs-a", "carol").await.unwrap().4,
        "(Admin) erin!er@plain.example"
    );
    assert_eq!(
        adminlog(&db.pool).await,
        [(1, "MODINFO".into(), "#cs-a AUTOMODE carol VOICE".into())]
    );
}
