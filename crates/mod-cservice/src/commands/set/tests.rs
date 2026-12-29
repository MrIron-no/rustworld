//! SET's entry against GNUWorld (SETCommand.cc 58-75, 437-520, 2029-2031), on the seeded database with phase 6's
//! users ([`crate::commands::acltest`]): alice 500 on `#cs-a`; erin bound to Admin (`*` 1000) where a test needs an
//! admin. The option names used here stay unknown in every task of the phase, so the stubs' answers are the final
//! ones.

use rustworld_core::{BoxFuture, Ctx};
use rustworld_mesh::State;

use super::*;
use crate::cache::records::{channel_flags, user_flags};
use crate::commands::acltest::{ERIN, SETUP};
use crate::commands::chantest::{adminlog, notice, run, started};
use crate::dispatch::{Request, lookup};
use crate::testkit::{ALICE, ASK_NOW};

const USAGE: &str = "SYNTAX: SET [#channel] <variable> <value> or, SET <invisible> <ON|OFF> or, SET LANG <language> \
                     or, SET MAXLOGINS <max-logins>.";
const INVALID: &str = "Invalid option.";
const MODE_INVALID_TEXT: &str = "ERROR: Invalid channel setting.";
const LOCKED: &str = "The channel settings for #cs-a have been locked by a cservice administrator and cannot be changed.";

/// The phase 9 options (V2) and the options not ported (D6, D17): unknown channel options until then.
const PHASE_9: [&str; 26] = [
    "FLOODPRO",
    "FLOODPROGLINE",
    "MSGFLOOD",
    "MESSAGEFLOOD",
    "PRIVMSGFLOOD",
    "NOTICEFLOOD",
    "CTCPFLOOD",
    "FLOODPERIOD",
    "FLOODPRD",
    "REPEATFLOOD",
    "REPFLOOD",
    "MASSDEOPPRO",
    "NOTAKE",
    "TAKEREVENGE",
    "JOINLIM",
    "JOINMAX",
    "JOINMODE",
    "JOINPERIOD",
    "FLOATLIM",
    "FLOATMARGIN",
    "FLOATPERIOD",
    "FLOATGRACE",
    "FLOATMAX",
    "KEYWORDS",
    "NOVOICE",
    "WELCOME",
];

/// Admin's level on `*` set to `access` (`*` is channel 1, Admin user 1).
fn admin_at(m: &mut Cservice, access: i32) {
    m.cache.level_mut(1, 1).unwrap().record.access = access;
}

/// SETCommand.cc 61-71: fewer than 3 words is the usage, true, before the login check; then not logged in is the
/// notice, false.
#[tokio::test]
async fn usage_then_login() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("set_usage", SETUP).await else {
        return;
    };
    for text in ["SET", "SET #cs-a", "set INVISIBLE"] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ERIN, text).await,
            (true, vec![notice(ERIN, USAGE)]),
            "{text}"
        );
    }
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a NOOP ON").await,
        (
            false,
            vec![notice(
                ERIN,
                "Sorry, You must be logged in to use this command."
            )]
        )
    );
}

/// SETCommand.cc 77, 437-439: a word 1 without `#` is a user option (`*` too); a name no user option takes is
/// `invalid_option` (158), true. MAXLOGINS and TOTP with their switches off are such names (V12, V3), as NONOTES
/// (D7).
#[tokio::test]
async fn user_options_and_the_invalid_one() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("set_user_invalid", SETUP).await else {
        return;
    };
    for text in [
        "SET * NOOP ON",
        "SET FOO bar",
        "SET NONOTES ON",
        "SET MAXLOGINS 2",
        "SET TOTP ON",
        "SET totp confirm 123456 -force",
    ] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, text).await,
            (true, vec![notice(ALICE, INVALID)]),
            "{text}"
        );
    }
}

/// V3, V12: each switch alone does not open TOTP (it needs `enable_totp` too); MAXLOGINS' switch routes it.
#[test]
fn the_switches_route_maxlogins_and_totp() {
    let config = |s: &str| crate::Config::parse(&toml::from_str(s).unwrap()).unwrap();
    assert_eq!(user_route(&config(""), "MAXLOGINS"), None);
    assert_eq!(
        user_route(&config("allow_set_maxlogins = true"), "MAXLOGINS"),
        Some(UserRoute::User)
    );
    assert_eq!(user_route(&config("allow_irc_totp = true"), "TOTP"), None);
    assert_eq!(user_route(&config("enable_totp = true"), "TOTP"), None);
    assert_eq!(
        user_route(&config("allow_irc_totp = true\nenable_totp = true"), "TOTP"),
        Some(UserRoute::Totp)
    );
    for name in USER_OPTIONS {
        assert_eq!(user_route(&config(""), name), Some(UserRoute::User));
    }
    assert_eq!(user_route(&config(""), "NONOTES"), None);
    assert_eq!(user_route(&config(""), "NOOP"), None);
}

/// SETCommand.cc 446-454: an unregistered channel is `chan_not_reg` (7, GNUWorld's English row) with word 1 as typed,
/// false.
#[tokio::test]
async fn an_unregistered_channel() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("set_not_reg", SETUP).await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #NoWhere NOOP ON").await,
        (
            false,
            vec![notice(
                ALICE,
                "The channel #NoWhere doesn't appear to be registered"
            )]
        )
    );
}

/// SETCommand.cc 459-471: the option is word 2 upper; the value word 3 upper (empty with 3 words); the reason the
/// words from 4 on, joined by one space (empty with fewer than 5).
#[test]
fn the_channel_words() {
    let parse = |line: &str| {
        let words: Vec<&str> = line.split(' ').filter(|w| !w.is_empty()).collect();
        channel_words(&words)
    };
    let own = |o: &str, v: &str, r: &str| (o.to_owned(), v.to_owned(), r.to_owned());
    assert_eq!(parse("SET #c suspend"), own("SUSPEND", "", ""));
    assert_eq!(parse("SET #c suspend on"), own("SUSPEND", "ON", ""));
    assert_eq!(
        parse("SET #c suspend on Because"),
        own("SUSPEND", "ON", "Because")
    );
    assert_eq!(
        parse("SET #c suspend on Because  it's  late"),
        own("SUSPEND", "ON", "Because it's late")
    );
}

/// SETCommand.cc 511-520: on a LOCKED channel an admin below 600 (`level::set::locked`) is refused (1038, with the
/// registered name), true, whatever the option (an unknown one or a phase 9 one too); 600 passes to the option, here
/// an unknown one (`mode_invalid`, 117, true).
#[tokio::test]
async fn the_locked_channel() {
    let setup = format!(
        "{SETUP} UPDATE channels SET flags = flags | {} WHERE name = '#cs-a';",
        channel_flags::F_LOCKED
    );
    let Some((mut m, ctx, log, net, _id, _db)) = started("set_locked", &setup).await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #CS-A FOO on").await,
        (true, vec![notice(ALICE, LOCKED)])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET #cs-a FLOODPRO 3").await,
        (true, vec![notice(ALICE, LOCKED)])
    );
    m.cache.bind(ERIN, 1, 1);
    admin_at(&mut m, 599);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a FOO on").await,
        (true, vec![notice(ERIN, LOCKED)])
    );
    admin_at(&mut m, 600);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a FOO on").await,
        (true, vec![notice(ERIN, MODE_INVALID_TEXT)])
    );
}

/// SETCommand.cc 2029-2031, V2: an unknown channel option, every phase 9 option and the options not ported are
/// `mode_invalid` (117), true.
#[tokio::test]
async fn unknown_and_phase_9_options() {
    let Some((mut m, ctx, log, net, _id, _db)) = started("set_unknown", SETUP).await else {
        return;
    };
    for name in PHASE_9.iter().chain(&["FOO", "NONOTES"]) {
        let text = format!("SET #cs-a {name} 1");
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, &text).await,
            (true, vec![notice(ALICE, MODE_INVALID_TEXT)]),
            "{name}"
        );
    }
}

/// cservice.cc 866-880: the return value decides an admin's adminlog row: none for a false SET (an unregistered
/// channel), one for a true SET (an unknown option).
#[tokio::test]
async fn the_return_value_decides_the_adminlog_row() {
    let Some((mut m, ctx, log, net, _id, db)) = started("set_adminlog", SETUP).await else {
        return;
    };
    m.cache.bind(ERIN, 1, 1);
    assert!(
        !run(&mut m, &ctx, &log, &net, ERIN, "SET #nowhere FOO x")
            .await
            .0
    );
    assert_eq!(adminlog(&db.pool).await, []);
    assert!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a FOO x")
            .await
            .0
    );
    assert_eq!(
        adminlog(&db.pool).await,
        [(1, "SET".into(), "#cs-a FOO x".into())]
    );
}

/// A command that takes the sender's admin level away (NOADMIN, as DISABLEAUTH ON does) and sets
/// `admin_log_anyway`.
fn drops_admin_and_logs<'a>(
    m: &'a mut Cservice,
    _ctx: &'a Ctx,
    _net: &'a State,
    _req: &'a Request<'a>,
) -> BoxFuture<'a, bool> {
    Box::pin(async move {
        m.cache.user_mut(1).unwrap().record.flags |= user_flags::F_NOADMIN;
        m.admin_log_anyway = true;
        true
    })
}

/// The same without the flag.
fn drops_admin<'a>(
    m: &'a mut Cservice,
    _ctx: &'a Ctx,
    _net: &'a State,
    _req: &'a Request<'a>,
) -> BoxFuture<'a, bool> {
    Box::pin(async move {
        m.cache.user_mut(1).unwrap().record.flags |= user_flags::F_NOADMIN;
        true
    })
}

/// A command that sets `admin_log_anyway` and fails.
fn fails_with_flag<'a>(
    m: &'a mut Cservice,
    _ctx: &'a Ctx,
    _net: &'a State,
    _req: &'a Request<'a>,
) -> BoxFuture<'a, bool> {
    Box::pin(async move {
        m.admin_log_anyway = true;
        false
    })
}

/// V13g: a command that succeeded and set `admin_log_anyway` gets the adminlog row of the user the client was bound
/// to before it, although that user's admin level is 0 after it; without the flag it gets none (cservice.cc 866-868);
/// a failed command gets none either way; the flag is cleared before the next command.
#[tokio::test]
async fn admin_log_anyway_writes_the_row() {
    let Some((mut m, ctx, log, net, _id, db)) = started("set_admin_log_anyway", SETUP).await else {
        return;
    };
    m.cache.bind(ERIN, 1, 1);
    let words = vec!["SET", "DISABLEAUTH", "ON"];
    let req = Request {
        from: ERIN,
        nick_user_host: "erin!er@plain.example".into(),
        is_oper: false,
        language: Some(1),
        words,
        command: lookup("SET", false).unwrap(),
        now: ASK_NOW,
        now_db: ASK_NOW,
    };
    assert!(m.run_command(&ctx, &net, drops_admin, &req).await);
    assert_eq!(adminlog(&db.pool).await, []);
    m.cache.user_mut(1).unwrap().record.flags &= !user_flags::F_NOADMIN;
    assert!(!m.run_command(&ctx, &net, fails_with_flag, &req).await);
    assert_eq!(adminlog(&db.pool).await, []);
    assert!(m.run_command(&ctx, &net, drops_admin_and_logs, &req).await);
    assert_eq!(
        adminlog(&db.pool).await,
        [(1, "SET".into(), "DISABLEAUTH ON".into())]
    );
    assert!(!m.admin_log_anyway);
    // The next command of a user with admin level 0 (NOADMIN still set) gets no row.
    assert!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a FOO x")
            .await
            .0
    );
    assert_eq!(adminlog(&db.pool).await.len(), 1);
    m.admin_log_anyway = true;
    assert!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET #cs-a FOO x")
            .await
            .0
    );
    assert_eq!(
        adminlog(&db.pool).await.len(),
        1,
        "cleared before the command"
    );
}
