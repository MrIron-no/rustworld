//! NEWPASS (NEWPASSCommand.cc 40-159), SUSPENDME (SUSPENDMECommand.cc 34-82) and HELLO (HELLOCommand.cc), every branch
//! and text, through the dispatch, against PostgreSQL with GNUWorld's schema and data and the differential seed.

use std::sync::Arc;

use rustworld_core::ctx::HostLog;
use rustworld_mesh::{Action, Outcome, SessionId};
use sqlx::PgPool;

use super::*;
use crate::auth::crypto::{parse_scram_record, password_matches};
use crate::auth::tests::{NOW, passwords};
use crate::testkit::{
    ALICE, BOB, CAROL, Sent, logged, module_started, module_started_on, network, notices_to,
    privmsg, sent, user_id,
};

/// `text` from `from` to `X@<server>`, each a minute after the one before (from [`NOW`]).
async fn say(m: &mut Cservice, ctx: &Ctx, net: &State, from: SessionId, text: &str) {
    thread_local! {
        static CLOCK: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    }
    let at = NOW + 60 * CLOCK.with(|c| c.replace(c.get() + 1));
    m.on_message(ctx, net, &privmsg(from, text, true), at, at)
        .await;
}

/// One notice to `to` since the last call.
async fn one(log: &HostLog, to: SessionId) -> String {
    let mut n = notices_to(log, to).await;
    assert_eq!(n.len(), 1, "{n:?}");
    n.remove(0)
}

async fn user_row(pool: &PgPool, name: &str) -> (String, String, i32, String) {
    sqlx::query_as(
        "SELECT password, COALESCE(scram_record, ''), flags, last_updated_by FROM users WHERE user_name = $1",
    )
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn history(pool: &PgPool, command: &str) -> Vec<(String, String, String, String)> {
    sqlx::query_as("SELECT user_name, ip, hostmask, ident FROM user_sec_history WHERE command = $1")
        .bind(command)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// NEWPASS's refusals (NEWPASSCommand.cc 52-83): usage, not logged in, the user name or the nick as the first word
/// (any case, 82 in the user's language), over 50 or under 6 bytes of the space-collapsed words.
#[tokio::test]
async fn newpass_refusals() {
    let Some((mut m, ctx, log, net, _db)) = module_started("newpass_no", "", &passwords("")).await
    else {
        return;
    };
    say(&mut m, &ctx, &net, ALICE, "NEWPASS").await;
    assert_eq!(one(&log, ALICE).await, "SYNTAX: NEWPASS <new passphrase>");
    say(&mut m, &ctx, &net, ALICE, "NEWPASS something long").await;
    assert_eq!(one(&log, ALICE).await, NOT_LOGGED_IN);
    assert!(m.cache.bind(ALICE, user_id(&m, "bob"), 1));
    let cant = "Your passphrase cannot be your username or current nick - syntax is: NEWPASS <new passphrase>";
    for line in ["NEWPASS BoB the builder", "NEWPASS Alice in wonderland"] {
        say(&mut m, &ctx, &net, ALICE, line).await;
        assert_eq!(one(&log, ALICE).await, cant, "{line}");
    }
    say(
        &mut m,
        &ctx,
        &net,
        ALICE,
        &format!("NEWPASS {}", "x".repeat(51)),
    )
    .await;
    assert_eq!(
        one(&log, ALICE).await,
        "Your passphrase cannot exceed 50 characters."
    );
    say(&mut m, &ctx, &net, ALICE, "NEWPASS ab    cd").await;
    assert_eq!(
        one(&log, ALICE).await,
        "Your passphrase cannot be less than 6 characters."
    );
}

/// NEWPASS (NEWPASSCommand.cc 87-156): a new salted MD5 and SCRAM record of the space-collapsed words, `last_updated_by`
/// the client's mask, `flags` untouched (no F_LOGGEDIN, R7); 83; a `NEWPASS` history row; the cache follows. A failed
/// write is GNUWorld's text and changes nothing.
#[tokio::test]
async fn newpass_changes_the_password() {
    let setup = passwords("UPDATE users SET flags = 8 WHERE user_name = 'alice';");
    let Some((mut m, ctx, log, net, db)) = module_started("newpass_ok", "", &setup).await else {
        return;
    };
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(ALICE, alice, 1));
    say(&mut m, &ctx, &net, ALICE, "NEWPASS my   new pass").await;
    assert_eq!(one(&log, ALICE).await, "Password successfully changed.");
    let (password, scram, flags, by) = user_row(&db.pool, "alice").await;
    assert!(password_matches(&password, "my new pass"));
    assert!(!password_matches(&password, "alicepass"));
    assert_eq!(parse_scram_record(&scram).unwrap().iterations, 4096);
    assert_eq!(flags, 8);
    assert_eq!(by, "alice!~al@host.example");
    assert_eq!(m.cache().user(alice).unwrap().record.password, password);
    assert_eq!(
        history(&db.pool, "NEWPASS").await,
        [(
            "alice".into(),
            "192.0.2.1".into(),
            "alice!~al@host.example".into(),
            "~al".into()
        )]
    );
    sqlx::raw_sql(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'no'; END $$; \
         CREATE TRIGGER refuse BEFORE UPDATE ON users FOR EACH ROW EXECUTE FUNCTION refuse();",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    say(&mut m, &ctx, &net, ALICE, "NEWPASS another one").await;
    assert_eq!(one(&log, ALICE).await, NEWPASS_FAILED);
    assert_eq!(user_row(&db.pool, "alice").await.0, password);
}

/// The network: alice's and bob's sessions both logged in to the account `alice` (account id 77, no flags).
fn two_sessions() -> Arc<State> {
    let mut state = (*network()).clone();
    for s in [ALICE, BOB] {
        let u = state.users.get_mut(&s).unwrap();
        u.account = Some("alice".into());
        u.account_meta.id = 77;
    }
    Arc::new(state)
}

/// SUSPENDME's refusals (SUSPENDMECommand.cc 37-64): GNUWorld's one text for a wrong password; after the right one,
/// a text of its own for a single session and for a user already suspended (R23, user decision 2026-12-26).
#[tokio::test]
async fn suspendme_refusals() {
    let Some((mut m, ctx, log, _net, _db)) = module_started_on(
        "suspendme_no",
        "",
        &passwords(""),
        two_sessions(),
        |_: &Action| Outcome::Confirmed,
    )
    .await
    else {
        return;
    };
    let net = two_sessions();
    let alice = user_id(&m, "alice");
    say(&mut m, &ctx, &net, ALICE, "SUSPENDME").await;
    assert_eq!(one(&log, ALICE).await, "SYNTAX: SUSPENDME <password>");
    say(&mut m, &ctx, &net, ALICE, "SUSPENDME alicepass").await;
    assert_eq!(one(&log, ALICE).await, NOT_LOGGED_IN);
    assert!(m.cache.bind(ALICE, alice, 1));
    say(&mut m, &ctx, &net, ALICE, "SUSPENDME alicepass").await;
    assert_eq!(
        one(&log, ALICE).await,
        SUSPENDME_ONE_SESSION,
        "a single session"
    );
    assert!(m.cache.bind(BOB, alice, 1));
    say(&mut m, &ctx, &net, ALICE, "SUSPENDME wrong").await;
    assert_eq!(one(&log, ALICE).await, SUSPENDME_FAILED, "a wrong password");
    m.cache.user_mut(alice).unwrap().record.flags = user_flags::F_GLOBAL_SUSPEND;
    say(&mut m, &ctx, &net, ALICE, "SUSPENDME alicepass").await;
    assert_eq!(
        one(&log, ALICE).await,
        SUSPENDME_ALREADY_SUSPENDED,
        "already suspended"
    );
}

/// SUSPENDME (SUSPENDMECommand.cc 66-79): `flags` with GLOBAL_SUSPEND written (no F_LOGGEDIN), the new account flags
/// (0x004) pushed to every session, GNUWorld's notice, the `userlog` row (event 1), the relay line and the history
/// row; the sessions stay logged in; the command fails, so it is not logged.
#[tokio::test]
async fn suspendme_suspends_and_pushes_the_flags() {
    let Some((mut m, ctx, log, _net, db)) = module_started_on(
        "suspendme_ok",
        "",
        &passwords(""),
        two_sessions(),
        |_: &Action| Outcome::Confirmed,
    )
    .await
    else {
        return;
    };
    let net = two_sessions();
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(ALICE, alice, 1));
    assert!(m.cache.bind(BOB, alice, 1));
    let _ = logged();
    say(&mut m, &ctx, &net, ALICE, "SUSPENDME alice pass").await;
    assert_eq!(one(&log, ALICE).await, SUSPENDME_FAILED);
    say(&mut m, &ctx, &net, ALICE, "SUSPENDME alicepass").await;
    assert_eq!(
        sent(&log).await,
        [
            Sent::Account(ALICE, "alice".into(), 77, 0x004),
            Sent::Account(BOB, "alice".into(), 77, 0x004),
            Sent::ToUser(ALICE, SUSPENDED.into()),
            Sent::ToChannel(
                "#coder-com".into(),
                "[X] alice!~al@host.example (alice) has globally suspended their own account."
                    .into()
            ),
        ]
    );
    let (_, _, flags, by) = user_row(&db.pool, "alice").await;
    assert_eq!((flags, by.as_str()), (1, "alice!~al@host.example"));
    let event: (i32, String) =
        sqlx::query_as("SELECT event, message FROM userlog WHERE user_id = $1")
            .bind(alice)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(event, (1, "Self-Suspension (By alice)".into()));
    assert_eq!(history(&db.pool, "SUSPENDME").await.len(), 1);
    assert_eq!(m.cache().user(alice).unwrap().rt.sessions, [ALICE, BOB]);
    assert!(!logged().iter().any(|(_, t)| t.starts_with("SUSPENDME by")));
}

/// HELLO is registered only with `allow_hello` (D13): without it, an unknown command (no answer).
#[tokio::test]
async fn hello_needs_its_switch() {
    let Some((mut m, ctx, log, net, _db)) = module_started("hello_off", "", "").await else {
        return;
    };
    say(
        &mut m,
        &ctx,
        &net,
        ALICE,
        "HELLO newbie a@b.example a@b.example",
    )
    .await;
    assert!(sent(&log).await.is_empty());
}

/// HELLO's refusals in GNUWorld's order (HELLOCommand.cc 21-145).
#[tokio::test]
async fn hello_refusals() {
    let Some((mut m, ctx, log, net, _db)) =
        module_started("hello_no", "allow_hello = true", "").await
    else {
        return;
    };
    let good = "n@example.test";
    for (line, answer) in [
        (
            "HELLO newbie a@b.example".to_owned(),
            "SYNTAX: HELLO <username> <email> <email>",
        ),
        (
            format!("HELLO ALICE {good} {good}"),
            "This username already exists!",
        ),
        (format!("HELLO a {good} {good}"), "Invalid username."),
        (
            format!("HELLO abcdefghijklm {good} {good}"),
            "Invalid username.",
        ),
        (format!("HELLO bad_name {good} {good}"), "Invalid username."),
        (
            format!(
                "HELLO newbie {0}@example.test {0}@example.test",
                "e".repeat(120)
            ),
            "E-mail address is too long.",
        ),
        (
            "HELLO newbie nobody nobody".to_owned(),
            "Invalid e-mail address.",
        ),
        (
            "HELLO newbie a@nodot a@nodot".to_owned(),
            "Invalid e-mail address.",
        ),
        (
            "HELLO newbie a@b@c.example a@b@c.example".to_owned(),
            "Invalid e-mail address.",
        ),
        (
            format!("HELLO newbie {good} other@example.test"),
            "E-mail addresses don't match!",
        ),
        // R12: `lower(email) = lower(input)` (GNUWorld compares with the input as typed).
        (
            "HELLO newbie ALICE@Example.Test alice@example.test".to_owned(),
            "E-mail address already used by an existing user.",
        ),
    ] {
        say(&mut m, &ctx, &net, CAROL, &line).await;
        assert_eq!(one(&log, CAROL).await, answer, "{line}");
    }
    assert!(m.cache.bind(CAROL, user_id(&m, "bob"), 1));
    say(
        &mut m,
        &ctx,
        &net,
        CAROL,
        &format!("HELLO newbie {good} {good}"),
    )
    .await;
    assert_eq!(
        one(&log, CAROL).await,
        "You can't create another account when you already have one!"
    );
}

/// HELLO (HELLOCommand.cc 147-186): the row GNUWorld's `Insert` writes (language 1, flags 0, `post_forms` five days
/// after `signup_ts`, `last_updated_by` "HELLO used by: <mask>"), with a generated password of 8 letters and digits
/// that logs in, and a SCRAM record; the three notices; the IP (alice's and bob's) blocked for
/// `hello_block_period`.
#[tokio::test]
async fn hello_makes_an_account() {
    let Some((mut m, ctx, log, net, db)) =
        module_started("hello_ok", "allow_hello = true", "").await
    else {
        return;
    };
    say(
        &mut m,
        &ctx,
        &net,
        ALICE,
        "HELLO Newbie N@example.test n@EXAMPLE.test",
    )
    .await;
    let notices = notices_to(&log, ALICE).await;
    let plain = notices[0]
        .strip_prefix("I generated this password for you: \u{2}")
        .and_then(|p| p.strip_suffix('\u{2}'))
        .unwrap()
        .to_owned();
    assert_eq!(plain.len(), 8);
    assert!(plain.bytes().all(|b| b.is_ascii_alphanumeric()));
    assert_eq!(
        notices[1..],
        [
            format!("Login using \u{2}/msg X@test.member LOGIN Newbie {plain}\u{2}"),
            "Then change your password using \u{2}/msg X@test.member NEWPASS <new_password>\u{2}"
                .to_owned(),
        ]
    );
    let row: (String, i32, i32, String, i32, i32, String, String) = sqlx::query_as(
        "SELECT password, language_id, flags, last_updated_by, post_forms - signup_ts, last_updated - signup_ts, \
         email, scram_record FROM users WHERE user_name = 'Newbie'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(password_matches(&row.0, &plain));
    assert_eq!(
        (row.1, row.2, row.3.as_str(), row.4, row.5, row.6.as_str()),
        (
            1,
            0,
            "HELLO used by: alice!~al@host.example",
            432_000,
            0,
            "N@example.test"
        )
    );
    assert!(parse_scram_record(&row.7).is_ok());
    assert!(m.cache().user_by_name("newbie").is_some());
    say(
        &mut m,
        &ctx,
        &net,
        BOB,
        "HELLO Other o@example.test o@example.test",
    )
    .await;
    assert_eq!(
        one(&log, BOB).await,
        "Sorry, an account has already been registered from this IP within the last 1 hours. Please wait and try \
         again, or contact cservice."
    );
    say(&mut m, &ctx, &net, BOB, &format!("LOGIN Newbie {plain}")).await;
    assert_eq!(
        sent(&log).await[0],
        Sent::ToUser(BOB, "AUTHENTICATION SUCCESSFUL as Newbie".into())
    );
}

/// R12: HELLO's generated passwords always log in (GNUWorld's index can pick the alphabet's NUL terminator, about
/// 12.6 % of its passwords, and never picks `a`): 1,000 passwords of 8 letters and digits, each verifying against
/// its stored form and surviving LOGIN's word split.
#[test]
fn generated_passwords_always_log_in() {
    for _ in 0..1000 {
        let plain = random_string(PASSWORD_ALPHABET, 8).unwrap();
        let stored = make_password(&plain).unwrap();
        assert_eq!(plain.len(), 8);
        assert_eq!(crate::dispatch::words(&plain), [plain.as_str()]);
        assert!(password_matches(&stored, &plain), "{plain}");
    }
}

/// NEWPASS when the SCRAM record cannot be made (NEWPASSCommand.cc 133-141): an ERROR is logged and the old record
/// stays, the password is still changed.
#[tokio::test]
async fn newpass_keeps_the_old_scram_record_when_none_is_made() {
    let setup = passwords("UPDATE users SET scram_record = 'SCRAM-old' WHERE user_name = 'alice';");
    let Some((m, ctx, _log, _net, db)) = module_started("newpass_scram", "", &setup).await else {
        return;
    };
    let _ = logged();
    let made = new_scram(
        &ctx,
        Err(crate::auth::crypto::RandomError::new("no entropy")),
    );
    assert_eq!(made, None);
    assert!(
        logged()
            .iter()
            .any(|(_, t)| t == "SCRAM generation error: the random source failed: no entropy")
    );
    let alice = user_id(&m, "alice");
    let stored = make_password("brand new").unwrap();
    users::set_password(&db.pool, alice, &stored, made.as_deref(), "test")
        .await
        .unwrap();
    let (password, scram, _, _) = user_row(&db.pool, "alice").await;
    assert_eq!(
        (password.as_str(), scram.as_str()),
        (stored.as_str(), "SCRAM-old")
    );
}

/// HELLO's block list is keyed by the IP's /64 (`GetNumericIP(true)`, HELLOCommand.cc 41, 182-184): a client of the
/// same /64 is refused, one of another /64 is not.
#[tokio::test]
async fn hello_blocks_an_ipv6_slash_64() {
    let mut state = (*network()).clone();
    for (s, ip) in [
        (ALICE, "2001:db8:1:1::9"),
        (BOB, "2001:db8:1:1::5"),
        (CAROL, "2001:db8:1:2::1"),
    ] {
        state.users.get_mut(&s).unwrap().ip = ip.into();
    }
    let net = Arc::new(state);
    let Some((mut m, ctx, log, _net, _db)) = module_started_on(
        "hello_v6",
        "allow_hello = true",
        "",
        Arc::clone(&net),
        |_: &Action| Outcome::Confirmed,
    )
    .await
    else {
        return;
    };
    say(
        &mut m,
        &ctx,
        &net,
        ALICE,
        "HELLO first f@example.test f@example.test",
    )
    .await;
    assert_eq!(notices_to(&log, ALICE).await.len(), 3);
    say(
        &mut m,
        &ctx,
        &net,
        BOB,
        "HELLO second s@example.test s@example.test",
    )
    .await;
    assert!(
        one(&log, BOB)
            .await
            .starts_with("Sorry, an account has already been registered from this IP")
    );
    say(
        &mut m,
        &ctx,
        &net,
        CAROL,
        "HELLO third t@example.test t@example.test",
    )
    .await;
    assert_eq!(notices_to(&log, CAROL).await.len(), 3);
}

/// Debug output of the secrets' holders leaves the secrets out (L2).
#[test]
fn secrets_stay_out_of_debug_output() {
    let user = User {
        password: "SECRETPW".into(),
        totp_key: "SECRETKEY".into(),
        scram_record: "SECRETSCRAM".into(),
        ..User::default()
    };
    let req = crate::auth::AuthRequest {
        kind: crate::auth::AuthKind::Login,
        username: "u".into(),
        password: "SECRETPW 123456".into(),
        ident: String::new(),
        ip: String::new(),
        fingerprint: String::new(),
        session: None,
    };
    let rec = crate::auth::crypto::parse_scram_record(
        &crate::auth::crypto::scram_record_with_salt("x", b"SECRETSALT"),
    )
    .unwrap();
    for text in [format!("{user:?}"), format!("{req:?}"), format!("{rec:?}")] {
        assert!(
            !text.contains("SECRET") && !text.contains("123456"),
            "{text}"
        );
    }
}

/// R36 (user decision 2026-12-24): a wrong password to SUSPENDME counts as a failed login of the user, and LOGIN's
/// alert (cservice.cc 7266-7307) follows that count: with 49 failures counted, the first wrong password makes 50
/// without an alert, the second, taking the count above `FAILED_LOGINS` (R26), alerts with 51. The text stays
/// `Self-suspension failed.`; a refusal for another reason counts nothing.
#[tokio::test]
async fn suspendme_counts_wrong_passwords() {
    let Some((mut m, ctx, log, _net, _db)) = module_started_on(
        "suspendme_counts",
        "",
        &passwords(""),
        two_sessions(),
        |_: &Action| Outcome::Confirmed,
    )
    .await
    else {
        return;
    };
    let net = two_sessions();
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(ALICE, alice, 1));
    say(&mut m, &ctx, &net, ALICE, "SUSPENDME alicepass").await;
    assert_eq!(one(&log, ALICE).await, SUSPENDME_ONE_SESSION);
    assert_eq!(
        m.cache().user(alice).unwrap().rt.failed_logins,
        0,
        "one session: not counted"
    );
    assert!(m.cache.bind(BOB, alice, 1));
    m.cache.user_mut(alice).unwrap().rt.failed_logins = 49;
    say(&mut m, &ctx, &net, ALICE, "SUSPENDME wrong one").await;
    assert_eq!(one(&log, ALICE).await, SUSPENDME_FAILED);
    assert_eq!(m.cache().user(alice).unwrap().rt.failed_logins, 50);
    say(&mut m, &ctx, &net, ALICE, "SUSPENDME wrong two").await;
    let stored = m.cache().user(alice).unwrap().record.password.clone();
    let checksum = crate::auth::crypto::failed_login_checksum(&stored, "wrong two");
    assert_eq!(
        sent(&log).await,
        [
            Sent::ToChannel(
                "#coder-com".into(),
                format!(
                    "[X] 51 failed logins for alice (last attempt by alice!~al@host.example, checksum {checksum})."
                )
            ),
            Sent::ToUser(ALICE, SUSPENDME_FAILED.into()),
        ]
    );
    assert_eq!(m.cache().user(alice).unwrap().rt.failed_logins, 51);
    assert_eq!(
        m.flood().auth(ALICE).failed_logins,
        2,
        "the client's count is LOGIN's, raised too (R40)"
    );
}

/// R40 (user decision 2026-12-23): SUSPENDME has LOGIN's per-client cap. A client with `MAX_FAILED_LOGINS` (20)
/// failures, LOGIN's and SUSPENDME's together, is refused before the password is checked: `Self-suspension
/// failed.`, nothing counted and no alert, even with the right password; another client of the user is not.
#[tokio::test]
async fn suspendme_has_logins_client_cap() {
    let Some((mut m, ctx, log, _net, _db)) = module_started_on(
        "suspendme_cap",
        "",
        &passwords(""),
        two_sessions(),
        |_: &Action| Outcome::Confirmed,
    )
    .await
    else {
        return;
    };
    let net = two_sessions();
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(ALICE, alice, 1));
    assert!(m.cache.bind(BOB, alice, 1));
    m.flood.auth_mut(ALICE).failed_logins = 19;
    say(&mut m, &ctx, &net, ALICE, "SUSPENDME wrong").await;
    assert_eq!(one(&log, ALICE).await, SUSPENDME_FAILED);
    assert_eq!(m.flood().auth(ALICE).failed_logins, 20);
    let user_count = m.cache().user(alice).unwrap().rt.failed_logins;
    say(&mut m, &ctx, &net, ALICE, "SUSPENDME alicepass").await;
    assert_eq!(one(&log, ALICE).await, SUSPENDME_FAILED);
    assert_eq!(m.flood().auth(ALICE).failed_logins, 20, "not counted");
    assert_eq!(m.cache().user(alice).unwrap().rt.failed_logins, user_count);
    assert!(
        !m.cache()
            .user(alice)
            .unwrap()
            .record
            .has(crate::cache::records::user_flags::F_GLOBAL_SUSPEND),
        "the right password is not even checked"
    );
    // The cap is per client.
    say(&mut m, &ctx, &net, BOB, "SUSPENDME alicepass").await;
    assert!(
        sent(&log)
            .await
            .contains(&Sent::ToUser(BOB, SUSPENDED.into())),
        "another client is not capped"
    );
}

/// R35 (user decision 2026-12-24): after a successful NEWPASS the user's other sessions are told, with the changer's
/// displayed mask, counted towards their output flood; the session that changed it is not; the old password is still
/// not asked for.
#[tokio::test]
async fn newpass_tells_the_other_sessions() {
    let Some((mut m, ctx, log, net, _db)) =
        module_started("newpass_others", "", &passwords("")).await
    else {
        return;
    };
    let alice = user_id(&m, "alice");
    assert!(m.cache.bind(CAROL, alice, 1));
    assert!(m.cache.bind(BOB, alice, 1));
    let output = m.flood().client(BOB).output;
    say(&mut m, &ctx, &net, CAROL, "NEWPASS brand new pass").await;
    let warning = "The password of your account alice was just changed by carol!ca@carolacct.users.undernet.org. \
                   If this was not you, your account may have been compromised; contact a CService representative.";
    assert_eq!(
        sent(&log).await,
        [
            Sent::ToUser(CAROL, "Password successfully changed.".into()),
            Sent::ToUser(BOB, warning.into()),
        ]
    );
    assert_eq!(
        m.flood().client(BOB).output,
        output + u32::try_from(warning.len()).unwrap()
    );
}
