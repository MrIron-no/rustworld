//! FORCE (FORCECommand.cc 34-108), UNFORCE (UNFORCECommand.cc 31-97), their clearing by the cache timer
//! (cservice.cc 2440-2457) and the `adminlog` rows of the dispatch (866-880), against the seeded database.

use rustworld_core::ctx::HostLog;
use rustworld_mesh::SessionId;
use sqlx::PgPool;

use super::*;
use crate::commands::common::NOT_LOGGED_IN;
use crate::testkit::{
    ADMIN_IPR, ALICE, BOB, CAROL, Sent, module_started, notices_to, privmsg, sent, user_id,
};

/// The local and database time of the tests.
const NOW: i64 = 1_700_000_000;

/// `text` from `from` (to `X@<server>` when `secure`), each a minute after the one before, so that no flood limit is
/// reached; the time it was sent at.
async fn say(m: &mut Cservice, ctx: &Ctx, net: &State, from: SessionId, text: &str) -> i64 {
    thread_local! {
        static CLOCK: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    }
    let at = NOW + 60 * CLOCK.with(|c| c.replace(c.get() + 1));
    m.on_message(ctx, net, &privmsg(from, text, true), at, at)
        .await;
    at
}

/// One notice to `to` since the last call.
async fn one(log: &HostLog, to: SessionId) -> String {
    let mut n = notices_to(log, to).await;
    assert_eq!(n.len(), 1, "{n:?}");
    n.remove(0)
}

/// The `adminlog` rows: user, command, arguments, time, mask.
async fn adminlog(pool: &PgPool) -> Vec<(i32, String, String, i32, String)> {
    sqlx::query_as("SELECT user_id, cmd, args, timestamp, issue_by FROM adminlog ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Every refusal of FORCE in GNUWorld's order (FORCECommand.cc 35-84) and each text: the usage, not logged in, an
/// admin level under 1, a name without `#`, a channel not registered (7, English's text), NOFORCE below 1000.
#[tokio::test]
async fn force_refusals() {
    let Some((mut m, ctx, log, net, _db)) = module_started("force_refusals", "", ADMIN_IPR).await
    else {
        return;
    };
    say(&mut m, &ctx, &net, ALICE, "FORCE").await;
    assert_eq!(one(&log, ALICE).await, "SYNTAX: FORCE <#channel>");
    say(&mut m, &ctx, &net, ALICE, "FORCE #cs-a").await;
    assert_eq!(one(&log, ALICE).await, NOT_LOGGED_IN);
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    say(&mut m, &ctx, &net, ALICE, "FORCE #cs-a").await;
    assert_eq!(
        one(&log, ALICE).await,
        "Sorry, you have insufficient access to perform that command"
    );
    assert!(m.cache.bind(BOB, 1, 1));
    say(&mut m, &ctx, &net, BOB, "FORCE cs-a").await;
    assert_eq!(one(&log, BOB).await, "Invalid channel name.");
    say(&mut m, &ctx, &net, BOB, "FORCE #nope").await;
    assert_eq!(
        one(&log, BOB).await,
        "The channel #nope doesn't appear to be registered"
    );
    let cs_a = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    m.cache.channel_mut(cs_a).unwrap().record.flags = channel_flags::F_NOFORCE;
    m.cache.level_mut(1, 1).unwrap().record.access = 999;
    say(&mut m, &ctx, &net, BOB, "FORCE #CS-A").await;
    assert_eq!(one(&log, BOB).await, "The NOFORCE flag is set on #CS-A");
    m.cache.level_mut(1, 1).unwrap().record.access = 1000;
    say(&mut m, &ctx, &net, BOB, "FORCE #cs-a").await;
    assert_eq!(
        sent(&log).await,
        [
            Sent::ToChannel(
                "#coder-com".into(),
                "[X] bob (Admin) is getting access on #cs-a".into()
            ),
            Sent::ToUser(
                BOB,
                "Temporarily increased your access on channel #cs-a to 1000".into()
            ),
        ]
    );
}

/// FORCE (FORCECommand.cc 86-106): the relay line, the notice, the `EV_FORCE` channellog row (`writeChannelLog`, the
/// displayed mask, an empty message after the user); the forced level is the effective level; a second FORCE keeps
/// the first entry (`map::insert`) and tells the level kept (S12 fixed, the user's decision of 2026-12-26: GNUWorld
/// tells the new one).
#[tokio::test]
async fn force_gives_the_admin_level() {
    let Some((mut m, ctx, log, net, db)) = module_started("force_ok", "", ADMIN_IPR).await else {
        return;
    };
    assert!(m.cache.bind(CAROL, 1, 1));
    let cs_a = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    assert_eq!(m.effective_access_level(&ctx, 1, cs_a, false, NOW), 75);
    let at = say(&mut m, &ctx, &net, CAROL, "FORCE #cs-a").await;
    assert_eq!(
        sent(&log).await,
        [
            Sent::ToChannel(
                "#coder-com".into(),
                "[X] carol (Admin) is getting access on #cs-a".into()
            ),
            Sent::ToUser(
                CAROL,
                "Temporarily increased your access on channel #cs-a to 1000".into()
            ),
        ]
    );
    assert_eq!(m.effective_access_level(&ctx, 1, cs_a, false, NOW), 1000);
    let row: (i32, i32, i16, String, i32) = sqlx::query_as(
        "SELECT ts, channelid, event, message, last_updated FROM channellog WHERE event = 6",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            i32::try_from(at).unwrap(),
            cs_a,
            6,
            "[X]: carol!ca@carolacct.users.undernet.org (Admin) ".into(),
            i32::try_from(at).unwrap()
        )
    );
    m.cache.level_mut(1, 1).unwrap().record.access = 600;
    say(&mut m, &ctx, &net, CAROL, "FORCE #cs-a").await;
    let notices: Vec<Sent> = sent(&log).await;
    assert_eq!(
        notices[1],
        Sent::ToUser(
            CAROL,
            "Temporarily increased your access on channel #cs-a to 1000".into()
        )
    );
    assert_eq!(m.effective_access_level(&ctx, 1, cs_a, false, NOW), 1000);
    assert_eq!(
        m.cache.channel(cs_a).unwrap().rt.force[&1],
        (1000, "Admin".into())
    );
}

/// UNFORCE (UNFORCECommand.cc 31-97): no `#` check, the channel must be registered, the entry removed and its forced
/// level told (S12 fixed, the user's decision of 2026-12-26: GNUWorld tells the current admin level), or 145 when
/// there is none; both succeed.
#[tokio::test]
async fn unforce_removes_the_entry() {
    let Some((mut m, ctx, log, net, _db)) = module_started("unforce", "", ADMIN_IPR).await else {
        return;
    };
    assert!(m.cache.bind(BOB, 1, 1));
    say(&mut m, &ctx, &net, BOB, "UNFORCE").await;
    assert_eq!(one(&log, BOB).await, "SYNTAX: UNFORCE <#channel>");
    say(&mut m, &ctx, &net, BOB, "UNFORCE nope").await;
    assert_eq!(
        one(&log, BOB).await,
        "The channel nope doesn't appear to be registered"
    );
    say(&mut m, &ctx, &net, BOB, "FORCE #cs-a").await;
    let _ = sent(&log).await;
    m.cache.level_mut(1, 1).unwrap().record.access = 700;
    say(&mut m, &ctx, &net, BOB, "UNFORCE #CS-A").await;
    assert_eq!(
        one(&log, BOB).await,
        "Removed your temporary access of 1000 from channel #cs-a"
    );
    say(&mut m, &ctx, &net, BOB, "UNFORCE #cs-a").await;
    assert_eq!(
        one(&log, BOB).await,
        "You don't appear to have a forced access in #cs-a, perhaps it expired?"
    );
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    say(&mut m, &ctx, &net, ALICE, "UNFORCE #cs-a").await;
    assert_eq!(
        one(&log, ALICE).await,
        "Sorry, you have insufficient access to perform that command"
    );
}

/// The cache timer clears the forced levels of every channel (`cacheExpireLevels`, cservice.cc 2440-2457, S3).
#[tokio::test]
async fn the_cache_timer_clears_every_force() {
    let Some((mut m, ctx, log, net, _db)) = module_started("force_timer", "", ADMIN_IPR).await
    else {
        return;
    };
    assert!(m.cache.bind(BOB, 1, 1));
    say(&mut m, &ctx, &net, BOB, "FORCE #cs-a").await;
    say(&mut m, &ctx, &net, BOB, "FORCE #cs-b").await;
    let _ = sent(&log).await;
    let (a, b) = (
        m.cache.channel_by_name("#cs-a").unwrap().record.id,
        m.cache.channel_by_name("#cs-b").unwrap().record.id,
    );
    assert_eq!((m.is_forced(a, 1), m.is_forced(b, 1)), (1000, 1000));
    m.on_cache_timer(&ctx).await;
    assert_eq!((m.is_forced(a, 1), m.is_forced(b, 1)), (0, 0));
}

/// The `adminlog` rows (cservice.cc 866-880, S6): an admin's HELP and FORCE, with the arguments joined by one space,
/// the database time and the real mask; none for LOGIN, NEWPASS or SUSPENDME, for a client not logged in or not an
/// admin, or for a command that returns false; the arguments cut to 255 bytes.
#[tokio::test]
async fn adminlog_rows() {
    let Some((mut m, ctx, log, net, db)) = module_started("adminlog", "", ADMIN_IPR).await else {
        return;
    };
    say(&mut m, &ctx, &net, CAROL, "HELP").await;
    assert!(m.cache.bind(ALICE, user_id(&m, "alice"), 1));
    say(&mut m, &ctx, &net, ALICE, "HELP").await;
    assert!(adminlog(&db.pool).await.is_empty());
    assert!(m.cache.bind(CAROL, 1, 1));
    let help = say(&mut m, &ctx, &net, CAROL, "help   access").await;
    let force = say(&mut m, &ctx, &net, CAROL, "force  #cs-a").await;
    say(&mut m, &ctx, &net, CAROL, "FORCE #nope").await;
    let _ = sent(&log).await;
    // Each of LOGIN, NEWPASS and SUSPENDME succeeds here (the usages return true, LOGINCommand.cc 42-45,
    // SUSPENDMECommand.cc 38-41; NEWPASS changes the password), counted by `totalCommands`, and writes no row.
    let before = m.total_commands;
    say(&mut m, &ctx, &net, CAROL, "LOGIN").await;
    say(&mut m, &ctx, &net, CAROL, "NEWPASS abcdefgh").await;
    say(&mut m, &ctx, &net, CAROL, "SUSPENDME").await;
    assert_eq!(m.total_commands, before + 3);
    assert_eq!(
        crate::testkit::notices_to(&log, CAROL).await,
        [
            "SYNTAX: LOGIN <username> <password>",
            "Password successfully changed.",
            "SYNTAX: SUSPENDME <password>",
        ]
    );
    let long = format!("HELP {}", "ab ".repeat(100));
    let cut = say(&mut m, &ctx, &net, CAROL, &long).await;
    let _ = sent(&log).await;
    let mask = "carol!ca@real.example".to_owned();
    let ts = |t: i64| i32::try_from(t).unwrap();
    assert_eq!(
        adminlog(&db.pool).await,
        [
            (1, "HELP".into(), "access".into(), ts(help), mask.clone()),
            (1, "FORCE".into(), "#cs-a".into(), ts(force), mask.clone()),
            (1, "HELP".into(), "ab ".repeat(85), ts(cut), mask),
        ]
    );
}

/// The decision of the `adminlog` row (cservice.cc 866-868): an admin's command gets one, but never LOGIN, NEWPASS or
/// SUSPENDME (`SECURE_ONLY`, whatever it returns); a user with no admin level never; nor does an admin suspended on
/// `*` (its admin level is 0 after the command). With `anyway` (V13g) the admin level is not looked at, but
/// `SECURE_ONLY` still gets none.
#[tokio::test]
async fn the_adminlog_decision() {
    let Some((mut m, ctx, _log, _net, _db)) =
        module_started("adminlog_decision", "", ADMIN_IPR).await
    else {
        return;
    };
    assert!(m.admin_log_user(&ctx, 1, "HELP", NOW, false).is_some());
    for name in crate::dispatch::SECURE_ONLY {
        assert!(
            m.admin_log_user(&ctx, 1, name, NOW, false).is_none(),
            "{name}"
        );
        assert!(
            m.admin_log_user(&ctx, 1, name, NOW, true).is_none(),
            "{name}"
        );
    }
    let alice = user_id(&m, "alice");
    assert!(m.admin_log_user(&ctx, alice, "HELP", NOW, false).is_none());
    assert!(m.admin_log_user(&ctx, alice, "HELP", NOW, true).is_some());
    m.cache.level_mut(1, 1).unwrap().record.suspend_expires = NOW + 1;
    assert!(m.admin_log_user(&ctx, 1, "HELP", NOW, false).is_none());
    assert!(m.admin_log_user(&ctx, 1, "HELP", NOW, true).is_some());
}

/// `writeChannelLog` for a client not logged in (cservice.cc 5891-5892): `Not Logged In` in place of the user.
#[tokio::test]
async fn a_channellog_row_of_a_client_not_logged_in() {
    let Some((m, ctx, _log, net, db)) = module_started("channellog_anon", "", "").await else {
        return;
    };
    m.write_channel_log(&ctx, &net, 1, ALICE, 1, "hello", NOW)
        .await;
    let message: String = sqlx::query_scalar("SELECT message FROM channellog WHERE event = 1")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(message, "[X]: alice!~al@host.example (Not Logged In) hello");
}
