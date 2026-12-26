//! LOGIN (LOGINCommand.cc 40-77) and `doCommonAuth` (cservice.cc 8379-8817), through the dispatch, against
//! PostgreSQL with GNUWorld's schema and data and the differential seed.

use std::sync::Arc;

use rustworld_core::{Delivery, Module, NetEvent};
use rustworld_mesh::{Action, Outcome, SessionId, State};

use super::*;
use crate::auth::common::{NOTICE_ALL_ROOM, cut};
use crate::auth::tests::{NOW, passwords};
use crate::testkit::{
    ALICE, BOB, CAROL, Sent, logged, module_started, module_started_on, network, notices_to,
    privmsg, sent, user_id,
};

/// GNUWorld's greeting (response 9998, English).
const GREETING: &str = "Remember: Nobody from CService will ever ask you for your password, do NOT give out your \
                        password to anyone claiming to be CService.";

/// `text` from `from` to `X@<server>`, each a minute after the one before (from [`NOW`]), so that LOGIN's 30 points
/// never reach `input_flood`.
async fn secure(m: &mut Cservice, ctx: &Ctx, net: &State, from: SessionId, text: &str) {
    thread_local! {
        static CLOCK: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    }
    let at = NOW + 60 * CLOCK.with(|c| c.replace(c.get() + 1));
    m.on_message(ctx, net, &privmsg(from, text, true), at, at)
        .await;
}

/// The success path (8379-8817) of a user at level 0, in GNUWorld's order: the success notice (2), the greeting
/// (9998), then the network account (`users.id`, `makeAccountFlags`: F_INVIS 0x04 maps to nothing, F_FRAUD 0x08 to
/// 0x008); `users_lastseen` and `user_sec_history` written with the real mask and numeric IP; the saved notices
/// sent oldest first, then deleted.
#[tokio::test]
async fn a_login_as_gnuworld() {
    let setup = passwords(
        "UPDATE users SET flags = 12 WHERE user_name = 'alice'; \
         INSERT INTO notices (user_id, message, last_updated) SELECT id, 'second', 20 FROM users \
         WHERE user_name = 'alice'; \
         INSERT INTO notices (user_id, message, last_updated) SELECT id, 'first 100%', 10 FROM users \
         WHERE user_name = 'alice';",
    );
    let Some((mut m, ctx, log, net, db)) = module_started("login_ok", "", &setup).await else {
        return;
    };
    let alice = user_id(&m, "alice");
    secure(&mut m, &ctx, &net, ALICE, "LOGIN alice alicepass").await;
    let id = u64::try_from(alice).unwrap();
    assert_eq!(
        sent(&log).await,
        [
            Sent::ToUser(ALICE, "AUTHENTICATION SUCCESSFUL as alice".into()),
            Sent::ToUser(ALICE, GREETING.into()),
            Sent::Account(ALICE, "alice".into(), id, 0x008),
            Sent::ToUser(ALICE, "first 100%".into()),
            Sent::ToUser(ALICE, "second".into()),
        ]
    );
    assert_eq!(m.cache().bound_user(ALICE), Some(alice));
    let seen: (i32, String, String) = sqlx::query_as(
        "SELECT last_seen, last_hostmask, last_ip FROM users_lastseen WHERE user_id = $1",
    )
    .bind(alice)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        seen,
        (
            i32::try_from(NOW).unwrap(),
            "alice!~al@host.example".into(),
            "192.0.2.1".into()
        )
    );
    let history: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT user_name, command, ip, hostmask, ident FROM user_sec_history WHERE user_id = $1",
    )
    .bind(alice)
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        history,
        [(
            "alice".into(),
            "LOGIN".into(),
            "192.0.2.1".into(),
            "alice!~al@host.example".into(),
            "~al".into()
        )]
    );
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM notices")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    let flags: i32 = sqlx::query_scalar("SELECT flags FROM users WHERE id = $1")
        .bind(alice)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(flags, 12, "F_LOGGEDIN never written (R7)");
}

/// With `ALERT_FAILED_LOGINS` 1 (cservice.config.sql) the failed attempts are told after the success notice (176's
/// default), and the user's count starts again (8458-8470).
#[tokio::test]
async fn the_failed_attempts_are_told_and_reset() {
    let Some((mut m, ctx, log, net, _db)) =
        module_started("login_failed_told", "", &passwords("")).await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    secure(&mut m, &ctx, &net, ALICE, "LOGIN alice nope").await;
    secure(&mut m, &ctx, &net, ALICE, "LOGIN alice nope again").await;
    let _ = sent(&log).await;
    secure(&mut m, &ctx, &net, ALICE, "LOGIN alice alicepass").await;
    let notices = notices_to_skipping_account(&log, ALICE).await;
    assert_eq!(
        notices[..2],
        [
            "AUTHENTICATION SUCCESSFUL as alice".to_owned(),
            "There were 2 failed login attempts since your last successful login.".to_owned()
        ]
    );
    let u = m.cache().user(alice).unwrap();
    assert_eq!((u.rt.failed_logins, u.rt.failed_login_ts), (0, 0));
}

/// The notices to `to`, the account sets left out.
async fn notices_to_skipping_account(
    log: &rustworld_core::ctx::HostLog,
    to: SessionId,
) -> Vec<String> {
    sent(log)
        .await
        .into_iter()
        .filter_map(|s| match s {
            Sent::ToUser(t, text) if t == to => Some(text),
            Sent::Account(..) => None,
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

/// A second session (8396-8408, 8472-8501): the one already bound gets the warning (cut at 511 bytes, counted for its
/// output flood); the new one gets the list of the others (180-182) after its success notice.
#[tokio::test]
async fn a_second_session_warns_the_first() {
    let setup = passwords("UPDATE users SET maxlogins = 2 WHERE user_name = 'alice';");
    let Some((mut m, ctx, log, net, _db)) = module_started("login_second", "", &setup).await else {
        return;
    };
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(BOB, alice, 1));
    let before = m.flood().client(BOB).output;
    secure(&mut m, &ctx, &net, ALICE, "LOGIN alice alicepass").await;
    let warning = "alice!~al@host.example has just authenticated as you (alice). If this is not you, your account \
                   may have been compromised. If you wish to suspend all your access as a precautionary measure, \
                   type '\u{2}/msg X@test.member suspendme <password>'\u{2} and contact a CService representative \
                   to resolve the problem. \u{2}** Note: You will NOT be able to use your account after you issue \
                   this command **\u{2}";
    let advice = m.texts().response(Some(1), 181, "");
    let note = m.texts().response(Some(1), 182, "");
    let all = sent(&log).await;
    assert_eq!(all[0], Sent::ToUser(BOB, warning.into()));
    assert_eq!(
        all[1..6],
        [
            Sent::ToUser(ALICE, "AUTHENTICATION SUCCESSFUL as alice".into()),
            Sent::ToUser(
                ALICE,
                "The following clients are also authenticated as alice:".into()
            ),
            Sent::ToUser(ALICE, "    bob!bob@oper.example".into()),
            Sent::ToUser(ALICE, advice),
            Sent::ToUser(ALICE, note),
        ]
    );
    assert_eq!(
        m.flood().client(BOB).output - before,
        u32::try_from(warning.len()).unwrap()
    );
    assert_eq!(m.cache().user(alice).unwrap().rt.sessions, [BOB, ALICE]);
    let long = "é".repeat(400);
    assert_eq!(cut(&long, NOTICE_ALL_ROOM).len(), 510);
    assert_eq!(cut("short", NOTICE_ALL_ROOM), "short");
}

/// R29 (the user's decision of 2026-12-26): LOGIN takes no `=nick` (GNUWorld's `getUserRecord`, cs:1443-1456, logs
/// in as the user the nick is logged in as): `LOGIN =bob` with the password of the user bob is logged in as is an
/// unknown user, with LOGIN's text for one.
#[tokio::test]
async fn login_takes_no_nick_lookup() {
    let setup = passwords("UPDATE users SET maxlogins = 2 WHERE user_name = 'alice';");
    let Some((mut m, ctx, log, net, _db)) = module_started("login_eq_nick", "", &setup).await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(BOB, alice, 1));
    secure(&mut m, &ctx, &net, ALICE, "LOGIN =bob alicepass").await;
    assert_eq!(
        sent(&log).await,
        [Sent::ToUser(ALICE, "I don't know who =bob is.".into())]
    );
    assert_eq!(m.cache().user(alice).unwrap().rt.sessions, [BOB]);
    assert_eq!(m.cache().bound_user(ALICE), None);
}

/// The admin relay lines (8503-8526): level 1 and 899 to `relay_channel` (`logAdminMessage`), 900 to
/// `priv_relay_channel` without GNUWorld's stray `)` (R28, the user's decision of 2026-12-23), "with TOTP " for a TOTP
/// user; no greeting for an admin.
#[tokio::test]
async fn admins_are_relayed_by_level() {
    let setup = passwords(
        "UPDATE users SET password = (SELECT password FROM users WHERE user_name = 'alice'), flags = 0 \
         WHERE user_name = 'Admin'; \
         INSERT INTO ip_restrict (user_id, added, added_by, type, value, expiry) \
         SELECT id, 5, 1, 1, '192.0.2.0/24', 0 FROM users WHERE user_name = 'Admin';",
    );
    let Some((mut m, ctx, log, net, _db)) = module_started("login_admin", "", &setup).await else {
        return;
    };
    let admin = user_id(&m, "Admin");
    let star = m.cache().channel_by_name("*").unwrap().record.id;
    for (access, flags, line) in [
        (1, 0, "[X] alice (Admin) has authenticated at level 1"),
        (899, 0, "[X] alice (Admin) has authenticated at level 899"),
        (
            900,
            0x400,
            "[X] alice (Admin) has authenticated with TOTP at level 900",
        ),
    ] {
        m.cache.level_mut(admin, star).unwrap().record.access = access;
        m.cache.user_mut(admin).unwrap().record.flags = flags;
        m.cache.unbind(ALICE);
        secure(&mut m, &ctx, &net, ALICE, "LOGIN Admin alicepass").await;
        let all = sent(&log).await;
        assert_eq!(
            all[0],
            Sent::ToUser(ALICE, "AUTHENTICATION SUCCESSFUL as Admin".into())
        );
        assert_eq!(
            all[1],
            Sent::ToChannel("#coder-com".into(), line.into()),
            "{access}"
        );
        assert!(!all.contains(&Sent::ToUser(ALICE, GREETING.into())));
    }
}

/// R5: a session that has a network account already (carol: `carolacct`), or a user whose name the mesh refuses as
/// an account (over 12 characters), gets GNUWorld's `AUTH_ERROR` text and counts nothing; a refused `AccountSet`
/// unbinds the session with a warning.
#[tokio::test]
async fn accounts_the_network_will_not_take() {
    let setup = passwords(
        "INSERT INTO users (user_name, password, email, language_id, last_updated, last_updated_by) \
         SELECT 'averyveryverylongname', password, 'l@example.test', 1, 0, 'test' FROM users \
         WHERE user_name = 'alice';",
    );
    let refuse = |a: &Action| match a {
        Action::AccountSet { account, .. } if account == "bob" => Outcome::Refused("no".into()),
        _ => Outcome::Confirmed,
    };
    let Some((mut m, ctx, log, net, _db)) =
        module_started_on("login_r5", "", &setup, network(), refuse).await
    else {
        return;
    };
    secure(&mut m, &ctx, &net, CAROL, "LOGIN carol carolpass").await;
    assert_eq!(
        notices_to(&log, CAROL).await,
        [
            "AUTHENTICATION FAILED as carol due to an error. Please contact a CService representative"
        ]
    );
    assert_eq!(m.flood().auth(CAROL).failed_logins, 0);
    secure(
        &mut m,
        &ctx,
        &net,
        ALICE,
        "LOGIN AveryVeryVeryLongName alicepass",
    )
    .await;
    assert_eq!(
        notices_to(&log, ALICE).await,
        [
            "AUTHENTICATION FAILED as AveryVeryVeryLongName due to an error. Please contact a CService representative"
        ]
    );
    assert_eq!(m.cache().bound_user(ALICE), None);
    let _ = logged();
    secure(&mut m, &ctx, &net, BOB, "LOGIN bob bobpass").await;
    assert_eq!(m.cache().bound_user(BOB), None);
    assert!(
        logged()
            .iter()
            .any(|(_, t)| t.contains("the network refused account bob")),
    );
}

/// A client already logged in is told as whom (response 1, LOGINCommand.cc 51-56), before any IP restriction check
/// (LOGIN is not checked before the command, cservice.cc 849), and the command fails: it is not logged.
#[tokio::test]
async fn a_logged_in_client_is_told_as_whom() {
    let setup = passwords(
        "INSERT INTO ip_restrict (user_id, added, added_by, type, value, expiry) \
         SELECT id, 5, 1, 1, '198.51.100.1', 0 FROM users WHERE user_name = 'bob';",
    );
    let Some((mut m, ctx, log, net, _db)) = module_started("login_already", "", &setup).await
    else {
        return;
    };
    assert!(m.cache.bind(ALICE, user_id(&m, "bob"), 1));
    let _ = logged();
    secure(&mut m, &ctx, &net, ALICE, "LOGIN alice alicepass").await;
    assert_eq!(
        notices_to(&log, ALICE).await,
        ["Sorry, You are already authenticated as bob"]
    );
    assert!(!logged().iter().any(|(_, t)| t.starts_with("LOGIN by")));
    secure(&mut m, &ctx, &net, ALICE, "LOGIN").await;
    assert_eq!(
        notices_to(&log, ALICE).await,
        ["SYNTAX: LOGIN <username> <password>"]
    );
}

/// R3: the core's connect kind decides (GNUWorld's `isBursting()`, cservice.cc 4467-4473). A live connect (a mesh
/// client's connect, or a P10 `NICK` from a server not bursting) with an account is logged in as `OnNick` does (its
/// flags checked, then `doCommonAuth` as `LoC`: the notices, no account sent). A user a mesh heal or a P10 burst brings
/// back is bound silently: no success notice, no greeting, no relay line, no history row, no multi-login warning.
#[tokio::test]
async fn a_live_connect_is_logged_in_and_a_heal_or_burst_bound() {
    use rustworld_core::ConnectKind::{Burst, Live};
    let mut state = (*network()).clone();
    // dan and erin are mesh users, gus and hal P10 users (their server's state is the core's business).
    for (session, nick) in [(7u128, "dan"), (8, "erin"), (10, "gus"), (11, "hal")] {
        let mut u = state.users.get(&ALICE).unwrap().clone();
        u.nick = nick.into();
        u.account = Some("alice".into());
        state.users.insert(SessionId(session), u);
    }
    use ircu3_core::p10::{ClientNumeric, ForeignUser, ServerNumeric};
    for s in [10u128, 11] {
        state.p10.users.insert(
            SessionId(s),
            ForeignUser {
                server: ServerNumeric(5),
                numeric: ClientNumeric(u32::try_from(s).unwrap()),
            },
        );
    }
    let net = Arc::new(state);
    let setup = passwords(
        "UPDATE users SET maxlogins = 4 WHERE user_name = 'alice'; \
         INSERT INTO notices (user_id, message, last_updated) SELECT id, 'kept', 1 FROM users \
         WHERE user_name = 'alice';",
    );
    let Some((mut m, ctx, log, net, db)) =
        module_started_on("login_r3", "", &setup, net, |_: &Action| Outcome::Confirmed).await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    let now_ms = u64::try_from(NOW).unwrap() * 1000;
    let history = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM user_sec_history")
            .fetch_one(&db.pool)
            .await
            .unwrap()
    };
    // A mesh heal, then a P10 burst: bound, nothing sent, nothing written.
    for (s, why) in [(8u128, "a mesh heal"), (10, "a P10 burst")] {
        m.on_user_connected(&ctx, &net, SessionId(s), Burst, now_ms, NOW)
            .await;
        assert_eq!(m.cache().bound_user(SessionId(s)), Some(alice), "{why}");
        assert!(sent(&log).await.is_empty(), "{why} binds silently");
        assert_eq!(history().await, 0, "{why}");
    }
    // A live mesh connect, then a live P10 NICK: `doCommonAuth`, without an account set.
    for (s, why) in [(7u128, "a live mesh connect"), (11, "a live P10 NICK")] {
        m.on_user_connected(&ctx, &net, SessionId(s), Live, now_ms, NOW)
            .await;
        assert_eq!(m.cache().bound_user(SessionId(s)), Some(alice), "{why}");
        let all = sent(&log).await;
        assert!(
            !all.iter().any(|x| matches!(x, Sent::Account(..))),
            "{why}: {all:?}"
        );
        assert!(
            all.contains(&Sent::ToUser(
                SessionId(s),
                "AUTHENTICATION SUCCESSFUL as alice".into()
            )),
            "{why}: {all:?}"
        );
        assert!(
            all.iter().any(|x| matches!(x, Sent::ToUser(SessionId(8), t) if t.contains("has just authenticated as you"))),
            "{why}: the sessions already bound are warned"
        );
    }
    assert_eq!(history().await, 2);
}

/// A globally suspended user (only a live `+r` connect gets past `authenticateUser` with one) is told after the
/// account and nothing more is done: its saved notices stay (8545-8549).
#[tokio::test]
async fn a_suspended_user_is_told_and_nothing_more() {
    let setup = passwords(
        "UPDATE users SET flags = 1 WHERE user_name = 'bob'; \
         INSERT INTO notices (user_id, message, last_updated) SELECT id, 'kept', 1 FROM users WHERE user_name = 'bob';",
    );
    let Some((mut m, ctx, log, net, db)) = module_started("login_suspended", "", &setup).await
    else {
        return;
    };
    let bob = user_id(&m, "bob");
    assert!(m.do_common_auth(&ctx, &net, BOB, bob, NOW, NOW).await);
    let all = sent(&log).await;
    assert_eq!(
        all.last(),
        Some(&Sent::ToUser(
            BOB,
            crate::auth::common::SUSPENDED_NOTICE.into()
        ))
    );
    assert!(
        all.iter()
            .any(|s| matches!(s, Sent::Account(BOB, a, _, 0x004) if a == "bob"))
    );
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM notices")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(left, 1);
}

/// R2 through the module: the load starts the login delay (`USE_LOGIN_DELAY` 1), so a LOGIN at once is TOO_EARLY; a
/// `Resync` (a module that fell behind) does not start it again (M2); a `Ready` (the link established again) does.
#[tokio::test]
async fn the_login_delay_starts_at_the_load_and_at_ready() {
    let Some((mut m, ctx, log, net, _db)) = module_started("login_delay", "", &passwords("")).await
    else {
        return;
    };
    m.loaded(&ctx, rustworld_util::time::now_unix_ms());
    let now = Cservice::now();
    let at = |m: &Cservice, t: i64| (t, m.current_time(t));
    let (t, t_db) = at(&m, now);
    m.on_message(
        &ctx,
        &net,
        &privmsg(ALICE, "LOGIN alice alicepass", true),
        t,
        t_db,
    )
    .await;
    let text = notices_to(&log, ALICE).await.remove(0);
    assert!(
        text.starts_with(
            "AUTHENTICATION FAILED as alice (Unable to login during reconnection, please try again in "
        ),
        "{text}"
    );
    // The delay over; a Resync leaves it so.
    m.start_login_delay(t_db - 1000);
    let deliver = |event: NetEvent| Delivery {
        event,
        snapshot: Arc::clone(&net),
        seq: None,
    };
    m.handle(&ctx, deliver(NetEvent::Resync)).await.unwrap();
    let _ = sent(&log).await;
    m.on_message(
        &ctx,
        &net,
        &privmsg(BOB, "LOGIN bob bobpass", true),
        t,
        t_db,
    )
    .await;
    assert_eq!(
        sent(&log).await[0],
        Sent::ToUser(BOB, "AUTHENTICATION SUCCESSFUL as bob".into())
    );
    m.handle(&ctx, deliver(NetEvent::Ready)).await.unwrap();
    // The Ready also bursts X's channels (phase 5): the server's +R on #coder-com.
    let _ = log.take().await;
    let (t, t_db) = at(&m, now + 60);
    m.on_message(
        &ctx,
        &net,
        &privmsg(ALICE, "LOGIN alice alicepass", true),
        t,
        t_db,
    )
    .await;
    assert!(notices_to(&log, ALICE).await[0].contains("(Unable to login during reconnection"));
}

/// No answer to the login's `AccountSet` in time (2 s, M2) keeps the binding with a warning; a refusal after the
/// success notice tells the client the AUTH_ERROR text (R5).
#[tokio::test]
async fn the_account_set_timed_out_or_refused() {
    let answer = |a: &Action| match a {
        Action::AccountSet { account, .. } if account == "bob" => Outcome::Refused("no".into()),
        Action::AccountSet { .. } => Outcome::TimedOut,
        _ => Outcome::Confirmed,
    };
    let Some((mut m, ctx, log, net, _db)) =
        module_started_on("login_timeout", "", &passwords(""), network(), answer).await
    else {
        return;
    };
    let _ = logged();
    secure(&mut m, &ctx, &net, ALICE, "LOGIN alice alicepass").await;
    assert_eq!(m.cache().bound_user(ALICE), Some(user_id(&m, "alice")));
    assert!(
        logged()
            .iter()
            .any(|(_, t)| t.contains("no answer from the network to account alice"))
    );
    let _ = sent(&log).await;
    secure(&mut m, &ctx, &net, BOB, "LOGIN bob bobpass").await;
    let all = sent(&log).await;
    assert_eq!(all.last(), Some(&Sent::ToUser(BOB, auth_error("bob"))));
    assert_eq!(m.cache().bound_user(BOB), None);
}

/// A live connect reported for a session already bound (a binding made from the snapshot first) logs in nothing again:
/// no notice, no history row.
#[tokio::test]
async fn a_live_connect_of_a_bound_session_logs_in_nothing() {
    let mut state = (*network()).clone();
    let mut u = state.users.get(&ALICE).unwrap().clone();
    u.nick = "dan".into();
    u.account = Some("alice".into());
    state.users.insert(SessionId(7), u);
    let net = Arc::new(state);
    let Some((mut m, ctx, log, net, db)) =
        module_started_on("login_r3_bound", "", &passwords(""), net, |_: &Action| {
            Outcome::Confirmed
        })
        .await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(SessionId(7), alice, 1));
    let now_ms = u64::try_from(NOW).unwrap() * 1000;
    m.on_user_connected(
        &ctx,
        &net,
        SessionId(7),
        rustworld_core::ConnectKind::Live,
        now_ms,
        NOW,
    )
    .await;
    assert!(sent(&log).await.is_empty());
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM user_sec_history")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    assert_eq!(m.cache().user(alice).unwrap().rt.sessions, [SessionId(7)]);
}

/// The user OPMODEs among `log`'s actions since the last call, the rest dropped.
async fn opmodes(log: &rustworld_core::ctx::HostLog) -> Vec<Action> {
    log.take()
        .await
        .0
        .into_iter()
        .filter(|a| matches!(a, Action::UserOpMode { .. }))
        .collect()
}

/// R21 (the user's decision of 2026-12-23): AUTOHIDE (cservice.cc 8536-8539) gives a user with `F_AUTOHIDE` whose
/// client is not `+x` a user `OPMODE +x` from the server after its account is set; a user without the flag, or a
/// client already `+x`, gets none.
#[tokio::test]
async fn autohide_sets_x_at_login() {
    let setup = passwords(&format!(
        "UPDATE users SET flags = {} WHERE user_name = 'alice';",
        crate::cache::records::user_flags::F_AUTOHIDE
    ));
    let Some((mut m, ctx, log, net, _db)) = module_started("login_autohide", "", &setup).await
    else {
        return;
    };
    secure(&mut m, &ctx, &net, ALICE, "LOGIN alice alicepass").await;
    let all = log.take().await.0;
    let account = all
        .iter()
        .position(|a| matches!(a, Action::AccountSet { target, .. } if *target == ALICE))
        .unwrap();
    let hide = Action::UserOpMode {
        target: ALICE,
        mode: rustworld_mesh::UserOpMode::HideHost,
    };
    assert_eq!(
        all.iter().position(|a| *a == hide),
        Some(account + 1),
        "{all:?}"
    );
    secure(&mut m, &ctx, &net, BOB, "LOGIN bob bobpass").await;
    assert_eq!(opmodes(&log).await, [], "no AUTOHIDE");
    // alice already +x.
    let hidden = Arc::new(
        rustworld_mesh::testkit::StateBuilder::new()
            .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
            .user(1, "alice", "~al", "host.example", "192.0.2.1")
            .umodes(1, "+x")
            .member("#coder-com", 1, false, false)
            .build(),
    );
    let Some((mut m, ctx, log, _net, _db)) = module_started_on(
        "login_autohide_x",
        "",
        &setup,
        Arc::clone(&hidden),
        |_: &Action| Outcome::Confirmed,
    )
    .await
    else {
        return;
    };
    secure(&mut m, &ctx, &hidden, ALICE, "LOGIN alice alicepass").await;
    assert_eq!(opmodes(&log).await, [], "already +x");
    assert_eq!(m.cache().bound_user(ALICE), Some(user_id(&m, "alice")));
}
