//! SUSPEND and UNSUSPEND on a channel against GNUWorld (SUSPENDCommand.cc 147-342, UNSUSPENDCommand.cc 108-220), on
//! the seeded database with phase 6's users ([`crate::commands::acltest`]); the global forms are in [`global`].

use std::sync::Arc;

use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, Outcome};

use super::*;
use crate::commands::acltest::{ERIN, SETUP, level_row, saved};
use crate::commands::chantest::{adminlog, mode, notice, run, started, started_on};
use crate::commands::common::NOT_LOGGED_IN;
use crate::commands::responses;
use crate::testkit::{ALICE, BOB, CAROL, privmsg, user_id};

mod global;

const INSUF: &str = "Sorry, you have insufficient access to perform that command";
const REASON: &str = "Your reason must be 2 - 300 characters long.";

/// The network: X opped on `#cs-a` and `#cs-b`, alice opped on `#cs-a`, bob opped on `#cs-a`, `#cs-b` and `#free` (not
/// registered), carol voiced on `#cs-a`, erin; bob and carol with their accounts (flags 0); `#coder-com` (the relay
/// channel) with erin.
pub(super) fn net() -> Arc<rustworld_mesh::State> {
    net_with(0)
}

/// [`net`] with bob's account flags `bob_flags`.
pub(super) fn net_with(bob_flags: u64) -> Arc<rustworld_mesh::State> {
    Arc::new(
        StateBuilder::new()
            .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
            .umodes(1000, "+k")
            .user(1, "alice", "~al", "host.example", "192.0.2.1")
            .user(2, "bob", "bob", "oper.example", "192.0.2.1")
            .account(2, "bob", 0, bob_flags)
            .user(3, "carol", "ca", "real.example", "192.0.2.9")
            .user(5, "erin", "er", "plain.example", "198.51.100.5")
            .member("#cs-a", 1000, true, false)
            .member("#cs-b", 1000, true, false)
            .member("#cs-a", 1, true, false)
            .member("#cs-a", 2, true, false)
            .member("#cs-b", 2, true, false)
            .member("#free", 2, true, false)
            .member("#cs-a", 3, false, true)
            .member("#coder-com", 5, false, false)
            .build(),
    )
}

/// SUSPENDCommand.cc 204-227: the duration, suspend level and reason of each form.
#[test]
fn the_suspension_is_parsed_as_gnuworld_parses_it() {
    for (line, expected) in [
        ("SUSPEND #c bob 3d reason", (259_200, 300, "reason")),
        ("SUSPEND #c bob reason only", (10_800, 300, "reason only")),
        ("SUSPEND #c bob 1h 300 reason", (3_600, 300, "reason")),
        ("SUSPEND #c bob 1h 50 the reason", (3_600, 50, "the reason")),
        ("SUSPEND #c bob 1h abc def", (3_600, 300, "abc def")),
        ("SUSPEND #c bob 0 reason", (0, 300, "reason")),
        ("SUSPEND #c bob 400d", (34_560_000, 300, "")),
        ("SUSPEND #c bob 1h 20", (3_600, 20, "")),
        ("SUSPEND #c bob 90", (5_400, 300, "")),
        ("SUSPEND #c bob 5x reason", (10_800, 300, "5x reason")),
        ("SUSPEND #c bob 1h30 x", (60, 300, "x")),
    ] {
        let words = crate::dispatch::words(line);
        let (d, l, r) = parse_suspension(&words, 300);
        assert_eq!((d, l, r.as_str()), expected, "{line}");
    }
}

/// SUSPENDCommand.cc 43-233 in order: the usage (fewer than three words, then fewer than four for a channel; true),
/// not logged in, not registered (7), access below 100 (3), the target unknown (73, true), without a level (75,
/// true), at or above the sender's access (135, false), a duration over a year (137, true).
#[tokio::test]
async fn suspend_refusals_in_order() {
    let Some((mut m, ctx, log, net, id, _db)) = started("suspend_refusals", SETUP).await else {
        return;
    };
    let usage = "SYNTAX: SUSPEND <#channel> <username> <duration> [level] [reason]";
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SUSPEND #cs-a").await,
        (true, vec![notice(ALICE, usage)])
    );
    m.cache.unbind(ALICE);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SUSPEND #cs-a bob").await,
        (false, vec![notice(ALICE, NOT_LOGGED_IN)])
    );
    m.cache.bind(ALICE, user_id(&m, "alice"), 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SUSPEND #cs-a bob").await,
        (true, vec![notice(ALICE, usage)])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SUSPEND #nope bob 1h").await,
        (
            false,
            vec![notice(
                ALICE,
                "The channel #nope doesn't appear to be registered"
            )]
        )
    );
    let carol = user_id(&m, "carol");
    m.cache.level_mut(carol, id).unwrap().record.access = 99;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "SUSPEND #cs-a bob 1h").await,
        (false, vec![notice(CAROL, INSUF)])
    );
    m.cache.level_mut(carol, id).unwrap().record.access = 100;
    for (line, ok, text) in [
        (
            "SUSPEND #cs-a nobody 1h",
            true,
            "I don't know who nobody is.",
        ),
        (
            "SUSPEND #cs-a dan 1h",
            true,
            "dan doesn't appear to have access in #cs-a.",
        ),
        (
            "SUSPEND #cs-a bob 1h",
            false,
            "Cannot suspend a user with equal or higher access than your own.",
        ),
    ] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, CAROL, line).await,
            (ok, vec![notice(CAROL, text)]),
            "{line}"
        );
    }
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SUSPEND #cs-a bob 400d").await,
        (true, vec![notice(ALICE, "Invalid suspend duration.")])
    );
    m.cache.bind(ERIN, 1, 1);
    m.cache.level_mut(1, 1).unwrap().record.access = 599;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SUSPEND * dan 1h").await,
        (false, vec![notice(ERIN, INSUF)])
    );
}

/// SUSPENDCommand.cc 288-342: the suspension written (expiry now + duration, by the sender's `nick!ident@host`, the
/// suspend level, the reason, the last change), under STRICTOP the target deopped, `susp_set` with how long it
/// lasts, the target noted (online); then already suspended (139, false); the target's access is 0 at once.
#[tokio::test]
async fn a_suspension_is_written_and_deops_under_strictop() {
    let Some((mut m, ctx, log, net, id, db)) =
        started_on("suspend_set", SETUP, net(), |_: &Action| Outcome::Confirmed).await
    else {
        return;
    };
    m.cache.channel_mut(id).unwrap().record.flags |= channel_flags::F_STRICTOP;
    let (ok, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        ALICE,
        "SUSPEND #cs-a bob 3d being  rude",
    )
    .await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            mode("-o", &["bob"]),
            notice(ALICE, "SUSPENSION for bob will expire in 3 days, 00:00:00"),
            notice(BOB, "Your access on #cs-a has been suspended."),
        ]
    );
    let row = level_row(&db.pool, "#cs-a", "bob").await.unwrap();
    assert_eq!(
        row,
        (
            200,
            1,
            "seed".into(),
            1_700_000_000,
            "(alice) alice!~al@host.example".into(),
            1_700_259_200,
            500,
            "alice!~al@host.example".into(),
            "being rude".into()
        )
    );
    let bob = user_id(&m, "bob");
    assert_eq!(
        m.effective_access_level(&ctx, bob, id, false, 1_700_000_000),
        0
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ALICE,
            "SUSPEND #cs-a bob 1h again"
        )
        .await,
        (
            false,
            vec![notice(ALICE, "bob is already suspended on #cs-a")]
        )
    );
    assert_eq!(adminlog(&db.pool).await, []);
}

/// SUSPENDCommand.cc 308-309: a suspend level above the sender's access, above 500 or not above 0 is the sender's
/// access; one within is kept. Below 500 the managers are noted, and an offline target gets the note saved.
#[tokio::test]
async fn the_suspend_level_is_clamped() {
    let Some((mut m, ctx, log, net, id, db)) = started("suspend_level", SETUP).await else {
        return;
    };
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.access = 450;
    m.cache.unbind(CAROL);
    let (ok, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        BOB,
        "SUSPEND #cs-a carol 1h 451 no",
    )
    .await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(BOB, "SUSPENSION for carol will expire in 0 days, 01:00:00"),
            notice(ALICE, "bob suspended carol's access on channel #cs-a"),
        ]
    );
    assert_eq!(level_row(&db.pool, "#cs-a", "carol").await.unwrap().6, 450);
    assert_eq!(
        saved(&db.pool, "carol").await,
        ["Your access on #cs-a has been suspended."]
    );
    for (level, kept) in [("0", 500), ("501", 500), ("75", 75)] {
        let line = format!("SUSPEND #cs-a Admin 1m {level} because");
        m.cache.level_mut(1, id).unwrap().record.suspend_expires = 0;
        assert!(run(&mut m, &ctx, &log, &net, ALICE, &line).await.0);
        assert_eq!(
            level_row(&db.pool, "#cs-a", "admin").await.unwrap().6,
            kept,
            "{level}"
        );
    }
}

/// SUSPENDCommand.cc 297-301: the reason must be 2 to 300 bytes (192, false); an empty one is "No reason supplied.".
#[tokio::test]
async fn the_reason_length() {
    let Some((mut m, ctx, log, net, _id, db)) = started("suspend_reason", SETUP).await else {
        return;
    };
    for reason in ["x".to_owned(), "y".repeat(301)] {
        let line = format!("SUSPEND #cs-a bob 1h {reason}");
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, &line).await,
            (false, vec![notice(ALICE, REASON)])
        );
    }
    assert!(
        run(&mut m, &ctx, &log, &net, ALICE, "SUSPEND #cs-a bob 1h")
            .await
            .0
    );
    assert_eq!(
        level_row(&db.pool, "#cs-a", "bob").await.unwrap().8,
        "No reason supplied."
    );
    let line = format!("SUSPEND #cs-a carol 1h {}", "z".repeat(300));
    assert!(run(&mut m, &ctx, &log, &net, ALICE, &line).await.0);
}

/// `susp_set`'s duration is `prettyDuration(currentTime() - duration)`, which counts from the local clock
/// (libgnuworld/misc.cc 530): with the database 100 s ahead, three hours show as 02:58:20.
#[tokio::test]
async fn the_duration_text_counts_from_the_local_clock() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("suspend_duration", SETUP).await else {
        return;
    };
    let _ = log.take().await;
    let msg = privmsg(ALICE, "SUSPEND #cs-a bob being rude", true);
    m.on_message(&ctx, &net, &msg, 1_700_000_000, 1_700_000_100)
        .await;
    let (acts, _) = log.take().await;
    assert_eq!(
        acts[0],
        notice(ALICE, "SUSPENSION for bob will expire in 0 days, 02:58:20")
    );
}

/// The setup suspending carol on `#cs-a` (until 2033) at suspend level 450.
const CAROL_SUSPENDED: &str = "UPDATE levels SET suspend_expires = 2000000000, suspend_level = 450, suspend_by = \
                               'x', suspend_reason = 'r' FROM users u WHERE u.id = user_id AND u.user_name = 'carol' \
                               AND channel_id = (SELECT id FROM channels WHERE name = '#cs-a');";

/// U4c (the user's decision of 2026-12-28): a duration of 0 is refused with the invalid-duration reply (137, true)
/// whatever follows it, where GNUWorld cancels the suspension (SUSPENDCommand.cc 239-286); the level is unchanged.
#[tokio::test]
async fn a_duration_of_zero_is_refused() {
    let setup = format!("{SETUP} {CAROL_SUSPENDED}");
    let Some((mut m, ctx, log, net, id, db)) = started("suspend_zero", &setup).await else {
        return;
    };
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.access = 450;
    for line in [
        "SUSPEND #cs-a carol 0",
        "SUSPEND #cs-a carol 0 x",
        "SUSPEND #cs-a carol 0 a good reason",
        "SUSPEND #cs-a carol 0d 100 a level",
    ] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, BOB, line).await,
            (true, vec![notice(BOB, "Invalid suspend duration.")]),
            "{line}"
        );
    }
    let row = level_row(&db.pool, "#cs-a", "carol").await.unwrap();
    assert_eq!(
        (row.5, row.6, row.7.as_str(), row.8.as_str()),
        (2_000_000_000, 450, "x", "r")
    );
    let carol = user_id(&m, "carol");
    assert_eq!(
        m.cache.level(carol, id).unwrap().record.suspend_expires,
        2_000_000_000
    );
}

/// The setup refusing every update of a level.
const REFUSE_UPDATES: &str = "CREATE FUNCTION refuse() RETURNS trigger AS $$ BEGIN RAISE EXCEPTION 'refused'; END \
                              $$ LANGUAGE plpgsql; CREATE TRIGGER refuse BEFORE UPDATE ON levels FOR EACH ROW \
                              EXECUTE FUNCTION refuse();";

/// UNSUSPENDCommand.cc 197-201: a failed commit of the cancellation is "Error updating channel status." (false), and
/// the cache keeps the suspension.
#[tokio::test]
async fn a_failed_cancellation() {
    let setup = format!("{SETUP} {CAROL_SUSPENDED} {REFUSE_UPDATES}");
    let Some((mut m, ctx, log, net, id, _db)) = started("suspend_cancel_failed", &setup).await
    else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "UNSUSPEND #cs-a carol").await,
        (false, vec![notice(ALICE, responses::UPDATE_FAILED.text)])
    );
    let carol = user_id(&m, "carol");
    assert_eq!(
        m.cache.level(carol, id).unwrap().record.suspend_expires,
        2_000_000_000
    );
}

/// UNSUSPENDCommand.cc 44-190 in order: the usage (fewer than two words, then fewer than three for a channel; true),
/// not logged in (only the not-logged-in notice, U4a), not registered (7), access below 100 (3; 799 on `*`), the
/// target unknown (1015, true), without a level (75, U4i, true), not suspended (146, false), its access at or above
/// the sender's (1014, false), a suspend level above the sender's access (1013, false), a reason not 2-300 bytes (192,
/// false).
#[tokio::test]
async fn unsuspend_refusals_in_order() {
    let setup = format!("{SETUP} {CAROL_SUSPENDED}");
    let Some((mut m, ctx, log, net, id, _db)) = started("unsuspend_refusals", &setup).await else {
        return;
    };
    let usage = "SYNTAX: UNSUSPEND <#channel> <username>";
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "UNSUSPEND").await,
        (true, vec![notice(ALICE, usage)])
    );
    m.cache.unbind(ALICE);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "UNSUSPEND #cs-a").await,
        (false, vec![notice(ALICE, NOT_LOGGED_IN)])
    );
    m.cache.bind(ALICE, user_id(&m, "alice"), 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "UNSUSPEND #cs-a").await,
        (true, vec![notice(ALICE, usage)])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "UNSUSPEND #nope carol").await,
        (
            false,
            vec![notice(
                ALICE,
                "The channel #nope doesn't appear to be registered"
            )]
        )
    );
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.access = 99;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, BOB, "UNSUSPEND #cs-a carol").await,
        (false, vec![notice(BOB, INSUF)])
    );
    m.cache.bind(ERIN, 1, 1);
    m.cache.level_mut(1, 1).unwrap().record.access = 799;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "UNSUSPEND * dan").await,
        (false, vec![notice(ERIN, INSUF)])
    );
    for (line, ok, text) in [
        ("UNSUSPEND #cs-a nobody", true, "I don't know who nobody is"),
        (
            "UNSUSPEND #cs-a dan",
            true,
            "dan doesn't appear to have access in #cs-a.",
        ),
        ("UNSUSPEND #cs-a bob", false, "bob isn't suspended on #cs-a"),
    ] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, line).await,
            (ok, vec![notice(ALICE, text)]),
            "{line}"
        );
    }
    m.cache.level_mut(bob, id).unwrap().record.access = 100;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, BOB, "UNSUSPEND #cs-a carol").await,
        (
            false,
            vec![notice(BOB, responses::UNSUSPEND_ACCESS_HIGHER.text)]
        )
    );
    m.cache.level_mut(bob, id).unwrap().record.access = 449;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, BOB, "UNSUSPEND #cs-a carol").await,
        (
            false,
            vec![notice(BOB, responses::HIGHER_SUSPEND_LEVEL.text)]
        )
    );
    m.cache.level_mut(bob, id).unwrap().record.access = 450;
    let long = format!("UNSUSPEND #cs-a carol {}", "r".repeat(301));
    for line in ["UNSUSPEND #cs-a carol x", long.as_str()] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, BOB, line).await,
            (false, vec![notice(BOB, REASON)])
        );
    }
}

/// UNSUSPENDCommand.cc 191-220: the cancellation committed (expiry and suspender cleared, the last change), the reason
/// given stored as the level's `suspend_reason` (U4b; GNUWorld clears it), `susp_cancelled`, the target noted
/// (offline: saved, in its language) and the managers below 500. True, without an adminlog row for a sender with no
/// admin level.
#[tokio::test]
async fn unsuspend_cancels() {
    let setup = format!("{SETUP} {CAROL_SUSPENDED}");
    let Some((mut m, ctx, log, net, id, db)) = started("unsuspend_cancels", &setup).await else {
        return;
    };
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.access = 450;
    m.cache.unbind(CAROL);
    let (ok, acts) = run(
        &mut m,
        &ctx,
        &log,
        &net,
        BOB,
        "UNSUSPEND #cs-a carol sorry about that",
    )
    .await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            notice(BOB, "SUSPENSION for carol is cancelled"),
            notice(ALICE, "bob unsuspended carol's access on channel #cs-a"),
        ]
    );
    assert_eq!(
        saved(&db.pool, "carol").await,
        ["Your suspension on #cs-a has been cancelled."]
    );
    let row = level_row(&db.pool, "#cs-a", "carol").await.unwrap();
    assert_eq!(
        (
            row.3,
            row.4.as_str(),
            row.5,
            row.6,
            row.7.as_str(),
            row.8.as_str()
        ),
        (
            1_700_000_000,
            "(bob) bob!bob@oper.example",
            0,
            450,
            "",
            "sorry about that"
        )
    );
    let carol = user_id(&m, "carol");
    let cached = &m.cache.level(carol, id).unwrap().record;
    assert_eq!(
        (cached.suspend_expires, cached.suspend_reason.as_str()),
        (0, "sorry about that")
    );
    assert_eq!(adminlog(&db.pool).await, []);
}

/// U4b: an UNSUSPEND without a reason stores none: the suspension's reason is cleared, as GNUWorld clears it.
#[tokio::test]
async fn unsuspend_without_a_reason_clears_it() {
    let setup = format!("{SETUP} {CAROL_SUSPENDED}");
    let Some((mut m, ctx, log, net, id, db)) = started("unsuspend_no_reason", &setup).await else {
        return;
    };
    let bob = user_id(&m, "bob");
    m.cache.level_mut(bob, id).unwrap().record.access = 450;
    assert!(
        run(&mut m, &ctx, &log, &net, BOB, "UNSUSPEND #cs-a carol")
            .await
            .0
    );
    let row = level_row(&db.pool, "#cs-a", "carol").await.unwrap();
    assert_eq!((row.5, row.7.as_str(), row.8.as_str()), (0, "", ""));
}
