//! SET's admin channel flags against GNUWorld (SETCommand.cc 477-883, 1632-1659), on the seeded database with phase
//! 6's users ([`crate::commands::acltest`]) and phase 5's network ([`crate::commands::chantest`]): X opped in `#cs-a`
//! with alice opped, bob, carol voiced and dave (`+k`) opped; erin bound to Admin, whose level on `*` each test sets.
//! Every reply is checked with its return value (the command counter), every write in the row and the cache.

use std::sync::Arc;

use rustworld_core::Ctx;
use rustworld_core::ctx::HostLog;
use rustworld_mesh::{Action, MsgKind, MsgTarget, SessionId, Source, State};
use sqlx::PgPool;

use crate::Cservice;
use crate::cache::Key;
use crate::cache::records::channel_flags;
use crate::commands::acltest::{ERIN, SETUP};
use crate::commands::chantest::{adminlog, mode, notice, run, started};
use crate::store::testdb::TestDb;
use crate::testkit::{ALICE, user_id};

/// `gus!gus@service.example`, bound by the NOFORCE test to eve (French).
const GUS: SessionId = SessionId(6);

const USAGE: &str = "SYNTAX: SET [#channel] <variable> <value> or, SET <invisible> <ON|OFF> or, SET LANG <language> \
                     or, SET MAXLOGINS <max-logins>.";
const LOCKED_TEXT: &str = "The channel settings for #cs-a have been locked by a cservice administrator and cannot be changed.";
const NO_REASON: &str = "No reason given!  You must specify a reason after ON/OFF";
/// `insuf_access` (3) as the seeded English row has it (GNUWorld's default ends with a period).
const INSUF: &str = "Sorry, you have insufficient access to perform that command";

/// The flags of the ON/OFF admin options with their levels (levels.h 133-144).
const FLAGS: [(&str, u32, i32); 10] = [
    ("LOCKED", channel_flags::F_LOCKED, 600),
    ("CAUTION", channel_flags::F_CAUTION, 501),
    ("NOREG", channel_flags::F_NOREG, 750),
    ("SPECIAL", channel_flags::F_SPECIAL, 750),
    ("NEVERREG", channel_flags::F_NEVREG, 750),
    ("NOPURGE", channel_flags::F_NOPURGE, 501),
    ("TEMPMAN", channel_flags::F_TEMP, 501),
    ("VACATION", channel_flags::F_VACATION, 501),
    ("MIA", channel_flags::F_MIA, 800),
    ("NOFORCE", channel_flags::F_NOFORCE, 1000),
];

/// Admin's level on `*` set to `access` (`*` is channel 1, Admin user 1).
fn admin_at(m: &mut Cservice, access: i32) {
    m.cache.level_mut(1, 1).unwrap().record.access = access;
}

/// The module started as [`started`], erin bound to Admin.
async fn admin_started(
    test: &str,
    setup: &str,
) -> Option<(Cservice, Ctx, HostLog, Arc<State>, i32, TestDb)> {
    let setup = format!("{SETUP} {setup}");
    let (mut m, ctx, log, net, id, db) = started(test, &setup).await?;
    assert!(m.cache.bind(ERIN, 1, 1));
    Some((m, ctx, log, net, id, db))
}

/// `#cs-a`'s flags and comment in the database.
async fn chan_row(pool: &PgPool) -> (i32, String) {
    sqlx::query_as("SELECT flags, COALESCE(comment, '') FROM channels WHERE name = '#cs-a'")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// `#cs-a`'s cached flags.
fn cached(m: &Cservice, id: i32) -> u32 {
    m.cache.channel(id).unwrap().record.flags
}

/// The admin relay line `[X] <text>` to `#coder-com`.
fn relay(text: &str) -> Action {
    Action::Message {
        source: Source::Server,
        target: MsgTarget::Channel("#coder-com".into()),
        kind: MsgKind::Notice,
        text: format!("[X] {text}"),
    }
}

/// `#cs-a`'s `channellog` rows: event and message.
async fn chanlog(pool: &PgPool, id: i32) -> Vec<(i32, String)> {
    sqlx::query_as("SELECT event::int4, message FROM channellog WHERE channelid = $1 ORDER BY ts, event, message")
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// SETCommand.cc 477-505, 522-669, 723-780, 786-883: each ON/OFF flag at its level boundary (levels.h 133-144). One
/// below is the usage line (NOFORCE's below is `insuf_access` and false, tested on its own); at it, ON sets the flag
/// in the row and the cache and answers `set_cmd_status` (98) with the option upper and the registered name, OFF
/// clears it, another value and an empty one are `set_cmd_syntax_on_off` (99) with nothing written. All true.
#[tokio::test]
async fn each_flag_at_its_level() {
    let Some((mut m, ctx, log, net, id, db)) = admin_started("set_admin_flags", "").await else {
        return;
    };
    for (option, flag, level) in FLAGS {
        let lower = option.to_ascii_lowercase();
        if option != "NOFORCE" {
            admin_at(&mut m, level - 1);
            assert_eq!(
                run(
                    &mut m,
                    &ctx,
                    &log,
                    &net,
                    ERIN,
                    &format!("SET #cs-a {lower} on")
                )
                .await,
                (true, vec![notice(ERIN, USAGE)]),
                "{option} at {}",
                level - 1
            );
            assert_eq!(chan_row(&db.pool).await.0 as u32 & flag, 0, "{option}");
        }
        admin_at(&mut m, level);
        assert_eq!(
            run(
                &mut m,
                &ctx,
                &log,
                &net,
                ERIN,
                &format!("SET #CS-A {lower} on")
            )
            .await,
            (
                true,
                vec![notice(ERIN, &format!("{option} for #cs-a is ON"))]
            ),
            "{option}"
        );
        assert_eq!(chan_row(&db.pool).await.0 as u32 & flag, flag, "{option}");
        assert_eq!(cached(&m, id) & flag, flag, "{option}");
        for bad in [" maybe", ""] {
            assert_eq!(
                run(
                    &mut m,
                    &ctx,
                    &log,
                    &net,
                    ERIN,
                    &format!("SET #cs-a {option}{bad}")
                )
                .await,
                (
                    true,
                    vec![notice(
                        ERIN,
                        &format!("value of {option} must be ON or OFF")
                    )]
                ),
                "{option} {bad:?}"
            );
            assert_eq!(chan_row(&db.pool).await.0 as u32 & flag, flag, "{option}");
        }
        assert_eq!(
            run(
                &mut m,
                &ctx,
                &log,
                &net,
                ERIN,
                &format!("SET #cs-a {option} OFF")
            )
            .await,
            (
                true,
                vec![notice(ERIN, &format!("{option} for #cs-a is OFF"))]
            ),
            "{option}"
        );
        assert_eq!(chan_row(&db.pool).await.0 as u32 & flag, 0, "{option}");
        assert_eq!(cached(&m, id) & flag, 0, "{option}");
    }
}

/// SETCommand.cc 477-520: LOCKED is checked before the locked-channel check, so a user without admin access gets its
/// usage line even on a locked channel; once LOCKED, a channel manager's option is refused (1038) while an admin of
/// 600 passes; that admin turns LOCKED off on the locked channel.
#[tokio::test]
async fn locked_then_the_lock() {
    let Some((mut m, ctx, log, net, id, _db)) = admin_started("set_admin_locked", "").await else {
        return;
    };
    admin_at(&mut m, 600);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a LOCKED ON").await,
        (true, vec![notice(ERIN, "LOCKED for #cs-a is ON")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a LOCKED OFF").await,
        (true, vec![notice(ALICE, USAGE)])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a NOOP ON").await,
        (true, vec![notice(ALICE, LOCKED_TEXT)])
    );
    admin_at(&mut m, 599);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a CAUTION ON").await,
        (true, vec![notice(ERIN, LOCKED_TEXT)])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a LOCKED OFF").await,
        (true, vec![notice(ERIN, USAGE)])
    );
    admin_at(&mut m, 600);
    let (_, acts) = run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a NOOP ON").await;
    assert_ne!(acts, vec![notice(ERIN, LOCKED_TEXT)], "600 passes the lock");
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a CAUTION ON").await,
        (true, vec![notice(ERIN, "CAUTION for #cs-a is ON")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a LOCKED OFF").await,
        (true, vec![notice(ERIN, "LOCKED for #cs-a is OFF")])
    );
    assert_eq!(cached(&m, id) & channel_flags::F_LOCKED, 0);
    let (_, acts) = run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a NOOP ON").await;
    assert_ne!(acts, vec![notice(ALICE, LOCKED_TEXT)], "unlocked");
}

/// SETCommand.cc 671-721 (V13b): below 600 the usage; at 600 an empty reason is 1039 before the value is looked at
/// (ON, OFF and no value alike), true, nothing written; a reason with another value is the syntax line. ON sets the
/// flag, writes the `channellog` row 19 "suspend reason: <reason>" (the reason as typed), the relay line, deops every
/// op but `+k` (X in the channel and opped), then the status; OFF writes row 20 "unsuspend reason: …" and the relay
/// line, and deops nobody.
#[tokio::test]
async fn suspend_with_its_reason() {
    let Some((mut m, ctx, log, net, id, db)) = admin_started("set_admin_suspend", "").await else {
        return;
    };
    admin_at(&mut m, 599);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a SUSPEND ON Spam").await,
        (true, vec![notice(ERIN, USAGE)])
    );
    admin_at(&mut m, 600);
    for text in [
        "SET #cs-a SUSPEND ON",
        "SET #cs-a SUSPEND OFF",
        "SET #cs-a suspend",
    ] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ERIN, text).await,
            (true, vec![notice(ERIN, NO_REASON)]),
            "{text}"
        );
    }
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ERIN,
            "SET #cs-a SUSPEND maybe Spam"
        )
        .await,
        (
            true,
            vec![notice(ERIN, "value of SUSPEND must be ON or OFF")]
        )
    );
    assert_eq!(
        chan_row(&db.pool).await.0 as u32 & channel_flags::F_SUSPEND,
        0
    );
    assert_eq!(chanlog(&db.pool, id).await, []);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ERIN,
            "SET #CS-A suspend on Mass  Spam here"
        )
        .await,
        (
            true,
            vec![
                relay("erin (Admin) has suspended #cs-a"),
                mode("-o", &["alice"]),
                notice(ERIN, "SUSPEND for #cs-a is ON"),
            ]
        )
    );
    let f = channel_flags::F_SUSPEND;
    assert_eq!(chan_row(&db.pool).await.0 as u32 & f, f);
    assert_eq!(cached(&m, id) & f, f);
    assert_eq!(
        chanlog(&db.pool, id).await,
        [(
            19,
            "[X]: erin!er@plain.example (Admin) suspend reason: Mass Spam here".into()
        )]
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a SUSPEND OFF Done").await,
        (
            true,
            vec![
                relay("erin (Admin) has unsuspended #cs-a"),
                notice(ERIN, "SUSPEND for #cs-a is OFF"),
            ]
        )
    );
    assert_eq!(chan_row(&db.pool).await.0 as u32 & f, 0);
    assert_eq!(cached(&m, id) & f, 0);
    assert_eq!(
        chanlog(&db.pool, id).await[1],
        (
            20,
            "[X]: erin!er@plain.example (Admin) unsuspend reason: Done".into()
        )
    );
    // X not in the channel: no deop (deopAllOnChan's guards).
    m.cache.channel_mut(id).unwrap().rt.in_chan = false;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a SUSPEND ON again").await,
        (
            true,
            vec![
                relay("erin (Admin) has suspended #cs-a"),
                notice(ERIN, "SUSPEND for #cs-a is ON"),
            ]
        )
    );
}

/// SETCommand.cc 786-854 (V13f, V7): admin level 0 is the usage, true; 1-999 `insuf_access` (3), false, with no
/// adminlog row; 1000 sets the flag. ON then, after the status, tells each forced user below 1000
/// (`level::immune::noforce`) in user-id order, in its own language and on every session bound to it, the status and
/// `rem_temp_access` (144) with its forced level, and removes its entry; an offline one is removed untold, one whose
/// user is gone is removed silently (GNUWorld crashes, CS-69); a forced 1000 is kept. OFF removes nothing.
#[tokio::test]
async fn noforce_removes_the_forced() {
    let setup = "\
        INSERT INTO users (user_name, password, email, language_id, flags, last_updated, last_updated_by) VALUES \
          ('ghost', 'x', 'ghost@example.test', 1, 0, 1, 'test'); \
        DELETE FROM translations WHERE language_id = 2 AND response_id IN (98, 144); \
        INSERT INTO translations (language_id, response_id, text, last_updated, deleted) VALUES \
          (2, 98, '%s pour %s est %s', 0, 0), (2, 144, 'Acces temporaire de %i retire de %s', 0, 0);";
    let Some((mut m, ctx, log, net, id, db)) = admin_started("set_admin_noforce", setup).await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    let bob = user_id(&m, "bob");
    let dan = user_id(&m, "dan");
    let eve = user_id(&m, "eve");
    let ghost = user_id(&m, "ghost");
    assert!(alice < eve);
    assert!(m.cache.bind(GUS, eve, 1));
    admin_at(&mut m, 0);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a NOFORCE ON").await,
        (true, vec![notice(ERIN, USAGE)])
    );
    admin_at(&mut m, 999);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a NOFORCE ON").await,
        (false, vec![notice(ERIN, INSUF)])
    );
    assert_eq!(adminlog(&db.pool).await, []);
    assert_eq!(
        chan_row(&db.pool).await.0 as u32 & channel_flags::F_NOFORCE,
        0
    );
    admin_at(&mut m, 1000);
    for (user, level, name) in [
        (alice, 999, "alice"),
        (bob, 1000, "bob"),
        (dan, 500, "dan"),
        (eve, 500, "eve"),
        (ghost, 500, "ghost"),
    ] {
        m.cache
            .channel_mut(id)
            .unwrap()
            .rt
            .force
            .insert(user, (level, name.into()));
    }
    sqlx::raw_sql(&format!(
        "DELETE FROM users_lastseen WHERE user_id = {ghost}; DELETE FROM users WHERE id = {ghost};"
    ))
    .execute(&db.pool)
    .await
    .unwrap();
    m.cache.apply(&Key::User(ghost), None);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a NOFORCE OFF").await,
        (true, vec![notice(ERIN, "NOFORCE for #cs-a is OFF")])
    );
    assert_eq!(m.cache.channel(id).unwrap().rt.force.len(), 5, "OFF");
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #CS-A noforce on").await,
        (
            true,
            vec![
                notice(ERIN, "NOFORCE for #cs-a is ON"),
                notice(ALICE, "NOFORCE for #cs-a is ON"),
                notice(
                    ALICE,
                    "Removed your temporary access of 999 from channel #cs-a"
                ),
                notice(GUS, "NOFORCE pour #cs-a est ON"),
                notice(GUS, "Acces temporaire de 500 retire de #cs-a"),
            ]
        )
    );
    let f = channel_flags::F_NOFORCE;
    assert_eq!(chan_row(&db.pool).await.0 as u32 & f, f);
    assert_eq!(cached(&m, id) & f, f);
    let left: Vec<i32> = m
        .cache
        .channel(id)
        .unwrap()
        .rt
        .force
        .keys()
        .copied()
        .collect();
    assert_eq!(left, [bob]);
    assert_eq!(
        chanlog(&db.pool, id).await,
        [],
        "no channellog row (821-822)"
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a NOFORCE maybe").await,
        (
            true,
            vec![notice(ERIN, "value of NOFORCE must be ON or OFF")]
        )
    );
}

/// SETCommand.cc 1632-1659: below 600 the usage; the comment is every word from 3 on as typed, joined by one space;
/// over 200 bytes is 1040 with nothing written; else `comment` written, 1042 with the text (a `%` in it shown as
/// typed) or 1041 when empty. All true.
#[tokio::test]
async fn comment() {
    let Some((mut m, ctx, log, net, id, db)) = admin_started("set_admin_comment", "").await else {
        return;
    };
    admin_at(&mut m, 599);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a COMMENT hello").await,
        (true, vec![notice(ERIN, USAGE)])
    );
    admin_at(&mut m, 600);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ERIN,
            "SET #CS-A comment Watch  it: 100% %s"
        )
        .await,
        (
            true,
            vec![notice(ERIN, "COMMENT for #cs-a is: Watch it: 100% %s")]
        )
    );
    assert_eq!(chan_row(&db.pool).await.1, "Watch it: 100% %s");
    assert_eq!(
        m.cache.channel(id).unwrap().record.comment,
        "Watch it: 100% %s"
    );
    let at_200 = "a".repeat(200);
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ERIN,
            &format!("SET #cs-a COMMENT {at_200}")
        )
        .await,
        (
            true,
            vec![notice(ERIN, &format!("COMMENT for #cs-a is: {at_200}"))]
        )
    );
    assert_eq!(chan_row(&db.pool).await.1, at_200);
    let too_long = ["a".repeat(201), format!("{}a", "é".repeat(100))];
    for text in too_long {
        assert_eq!(
            run(
                &mut m,
                &ctx,
                &log,
                &net,
                ERIN,
                &format!("SET #cs-a COMMENT {text}")
            )
            .await,
            (
                true,
                vec![notice(ERIN, "The COMMENT can be a maximum of 200 chars!")]
            )
        );
        assert_eq!(chan_row(&db.pool).await.1, at_200, "nothing written");
    }
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a COMMENT").await,
        (true, vec![notice(ERIN, "COMMENT for #cs-a is cleared.")])
    );
    assert_eq!(chan_row(&db.pool).await.1, "");
    assert_eq!(m.cache.channel(id).unwrap().record.comment, "");
}
