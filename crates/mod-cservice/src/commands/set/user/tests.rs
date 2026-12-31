//! SET's user options against GNUWorld (SETCommand.cc 77-347, 437-439), on the seeded database with phase 6's users
//! ([`crate::commands::acltest`]): alice, bob and carol logged in as themselves, erin as Admin (`*` 1000) and gus as
//! carol (a second session of the same account, for the account flags of V6). Every reply is checked with its return
//! value (the command counter), every write in the row and the cache.

use std::sync::Arc;

use rustworld_core::Ctx;
use rustworld_core::ctx::HostLog;
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, MsgKind, MsgTarget, Outcome, SessionId, Source, State};
use sqlx::PgPool;

use crate::Cservice;
use crate::cache::records::user_flags;
use crate::commands::acltest::{ERIN, SETUP};
use crate::commands::chantest::{adminlog, notice, run};
use crate::store::testdb::TestDb;
use crate::testkit::{ALICE, BOB, CAROL, module_started_on, user_id};

/// `gus!gus@second.example`, logged in as carol's account (`carolacct`, id 33) and bound to carol.
pub(crate) const GUS: SessionId = SessionId(6);

pub(crate) const INVALID: &str = "Invalid option.";
const CAROL_MASK: &str = "carol!ca@carolacct.users.undernet.org";
const ERIN_MASK: &str = "erin!er@plain.example";
const ALICE_MASK: &str = "alice!~al@host.example";

/// French texts (ASCII) for eve's replies, and eve's language for the LANG test (GNUWorld's French rows are Latin-1).
const FRENCH: &str = "\
    UPDATE translations SET text = 'INVISIBLE est ON.' WHERE language_id = 2 AND response_id = 96; \
    UPDATE translations SET text = 'INVISIBLE est OFF.' WHERE language_id = 2 AND response_id = 97; \
    UPDATE translations SET text = 'la valeur de %s doit etre ON ou OFF' WHERE language_id = 2 AND response_id = 99; \
    UPDATE translations SET text = 'Langue choisie: %s.' WHERE language_id = 2 AND response_id = 114; \
    UPDATE languages SET name = 'Francais' WHERE id = 2;";

/// The network: X, alice, bob, carol (`+x`, `carolacct`), erin, gus (`carolacct`) and the relay channel `#coder-com`.
fn network() -> Arc<State> {
    Arc::new(
        StateBuilder::new()
            .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
            .umodes(1000, "+k")
            .user(1, "alice", "~al", "host.example", "192.0.2.1")
            .user(2, "bob", "bob", "oper.example", "192.0.2.1")
            .user(3, "carol", "ca", "real.example", "192.0.2.9")
            .account(3, "carolacct", 33, 0)
            .umodes(3, "+x")
            .user(5, "erin", "er", "plain.example", "198.51.100.5")
            .user(6, "gus", "gus", "second.example", "192.0.2.6")
            .account(6, "carolacct", 33, 0)
            .member("#coder-com", 2, false, false)
            .build(),
    )
}

/// The module with `config` on the seeded database after [`SETUP`] and `setup`, the sessions bound as the module
/// documentation says.
pub(crate) async fn started_with(
    test: &str,
    config: &str,
    setup: &str,
) -> Option<(Cservice, Ctx, HostLog, Arc<State>, TestDb)> {
    let setup = format!("{SETUP} {setup}");
    let (mut m, ctx, log, net, db) =
        module_started_on(test, config, &setup, network(), |_: &Action| {
            Outcome::Confirmed
        })
        .await?;
    for (s, name) in [
        (ALICE, "alice"),
        (BOB, "bob"),
        (CAROL, "carol"),
        (GUS, "carol"),
    ] {
        let u = user_id(&m, name);
        assert!(m.cache.bind(s, u, 1));
    }
    assert!(m.cache.bind(ERIN, 1, 1));
    Some((m, ctx, log, net, db))
}

/// `flags`, `language_id`, `maxlogins`, `totp_key` and `last_updated_by` of user `name`.
pub(crate) type UserRow = (i32, i32, i32, String, String);

pub(crate) async fn user_row(pool: &PgPool, name: &str) -> UserRow {
    sqlx::query_as(
        "SELECT flags, language_id, COALESCE(maxlogins, 0), COALESCE(totp_key, ''), COALESCE(last_updated_by, '') \
         FROM users WHERE lower(user_name) = lower($1)",
    )
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The cached flags of user `name`.
pub(crate) fn cached_flags(m: &Cservice, name: &str) -> u32 {
    m.cache.user_by_name(name).unwrap().record.flags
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

/// The account flags pushed to `to` (carol's account, id 33).
pub(crate) fn account(to: SessionId, flags: u64) -> Action {
    Action::AccountSet {
        target: to,
        account: "carolacct".into(),
        id: 33,
        flags,
    }
}

/// SETCommand.cc 82-161: INVISIBLE, NOADDUSER and AUTOHIDE ON set their flag (0x04, 0x200, 0x8000), OFF clears it,
/// each with its reply (96/97, 174/175, 197/198), true; another value is `set_cmd_syntax_on_off` (99) with the option
/// upper, true, and writes nothing. The row's `last_updated_by` is the sender's mask; the cache follows at once.
#[tokio::test]
async fn invisible_noadduser_autohide() {
    let Some((mut m, ctx, log, net, db)) = started_with("set_user_flags", "", "").await else {
        return;
    };
    for (option, flag, on, off) in [
        (
            "INVISIBLE",
            user_flags::F_INVIS,
            "Your INVISIBLE setting is now ON.",
            "Your INVISIBLE setting is now OFF.",
        ),
        (
            "NOADDUSER",
            user_flags::F_NOADDUSER,
            "Your NOADDUSER setting is now ON.",
            "Your NOADDUSER setting is now OFF.",
        ),
        (
            "AUTOHIDE",
            user_flags::F_AUTOHIDE,
            "Your AUTOHIDE setting is now ON.",
            "Your AUTOHIDE setting is now OFF.",
        ),
    ] {
        let lower = option.to_ascii_lowercase();
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ALICE, &format!("SET {lower} on")).await,
            (true, vec![notice(ALICE, on)]),
            "{option}"
        );
        let row = user_row(&db.pool, "alice").await;
        assert_eq!(row.0 as u32 & flag, flag, "{option}");
        assert_eq!(row.4, ALICE_MASK);
        assert_eq!(cached_flags(&m, "alice") & flag, flag);
        assert_eq!(
            run(
                &mut m,
                &ctx,
                &log,
                &net,
                ALICE,
                &format!("SET {option} OFF")
            )
            .await,
            (true, vec![notice(ALICE, off)])
        );
        assert_eq!(user_row(&db.pool, "alice").await.0 as u32 & flag, 0);
        assert_eq!(cached_flags(&m, "alice") & flag, 0);
        sqlx::query("UPDATE users SET last_updated_by = 'x' WHERE user_name = 'alice'")
            .execute(&db.pool)
            .await
            .unwrap();
        assert_eq!(
            run(
                &mut m,
                &ctx,
                &log,
                &net,
                ALICE,
                &format!("SET {lower} maybe")
            )
            .await,
            (
                true,
                vec![notice(
                    ALICE,
                    &format!("value of {option} must be ON or OFF")
                )]
            )
        );
        assert_eq!(user_row(&db.pool, "alice").await.4, "x", "nothing written");
    }
}

/// `getResponse(theUser, …)`: the replies are in the sender's language (eve, French).
#[tokio::test]
async fn the_replies_are_in_the_senders_language() {
    let Some((mut m, ctx, log, net, db)) = started_with("set_user_french", "", FRENCH).await else {
        return;
    };
    m.cache.unbind(ERIN);
    let eve = user_id(&m, "eve");
    assert!(m.cache.bind(ERIN, eve, 1));
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET INVISIBLE ON").await,
        (true, vec![notice(ERIN, "INVISIBLE est ON.")])
    );
    assert_eq!(
        user_row(&db.pool, "eve").await.0 as u32,
        user_flags::F_INVIS
    );
    assert_eq!(user_row(&db.pool, "eve").await.4, ERIN_MASK);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET INVISIBLE OFF").await,
        (true, vec![notice(ERIN, "INVISIBLE est OFF.")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET INVISIBLE x").await,
        (
            true,
            vec![notice(ERIN, "la valeur de INVISIBLE doit etre ON ou OFF")]
        )
    );
}

/// SETCommand.cc 163-197 with V5 and V6: CERTONLY ON without a fingerprint is `no_fingerprints_registered` (225),
/// true, nothing written (GNUWorld's `hasFP` counts a row of `SELECT COUNT(*)`, always 1: CS-65); with one it sets
/// `F_CERTONLY` (195) and the account flags (`X_CERTONLY`, 0x010) are pushed to both of carol's sessions; OFF clears
/// it (196) and pushes them again; another value is the syntax line.
#[tokio::test]
async fn certonly() {
    let setup = "INSERT INTO users_fingerprints (user_id, fingerprint, added_ts, added_by) \
                 SELECT id, 'AB:CD', 1, 'w' FROM users WHERE user_name = 'carol';";
    let Some((mut m, ctx, log, net, db)) = started_with("set_user_certonly", "", setup).await
    else {
        return;
    };
    let (alice, carol) = (user_id(&m, "alice"), user_id(&m, "carol"));
    assert_eq!(m.cache.fingerprint_count(alice), 0);
    assert_eq!(m.cache.fingerprint_count(carol), 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET CERTONLY ON").await,
        (
            true,
            vec![notice(
                ALICE,
                "You currently don't have any fingerprints added to your account. For more information, use \
                 '/msg X help cert'"
            )]
        )
    );
    assert_eq!(
        user_row(&db.pool, "alice").await.0 as u32 & user_flags::F_CERTONLY,
        0
    );
    assert_eq!(cached_flags(&m, "alice") & user_flags::F_CERTONLY, 0);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "SET CERTONLY ON").await,
        (
            true,
            vec![
                account(CAROL, 0x010),
                account(GUS, 0x010),
                notice(CAROL, "Your CERTONLY setting is now ON.")
            ]
        )
    );
    let row = user_row(&db.pool, "carol").await;
    assert_eq!(
        row.0 as u32 & user_flags::F_CERTONLY,
        user_flags::F_CERTONLY
    );
    assert_eq!(row.4, CAROL_MASK);
    assert_eq!(
        cached_flags(&m, "carol") & user_flags::F_CERTONLY,
        user_flags::F_CERTONLY
    );
    // The test network keeps the flags it was built with, so OFF finds them equal and pushes nothing; ON again
    // shows that a change of the account flags is what is pushed.
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "SET CERTONLY OFF").await,
        (
            true,
            vec![notice(CAROL, "Your CERTONLY setting is now OFF.")]
        )
    );
    assert_eq!(
        user_row(&db.pool, "carol").await.0 as u32 & user_flags::F_CERTONLY,
        0
    );
    assert_eq!(cached_flags(&m, "carol") & user_flags::F_CERTONLY, 0);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, CAROL, "SET CERTONLY yes").await,
        (
            true,
            vec![notice(CAROL, "value of CERTONLY must be ON or OFF")]
        )
    );
}

/// SETCommand.cc 223-265 with V13g: DISABLEAUTH ON by an admin (level 1) sets `F_NOADMIN`, "You have lost the force
/// :(" (1030), the relay line, true, and its adminlog row is written although its admin level is now 0
/// (cservice.cc 866-868 would not: CS-74); OFF with the flag clears it, "Welcome back, brave Jedi." (1031), the relay
/// line; OFF without the flag, ON by a plain user and by an alumnus are `invalid_option`, true; another value the
/// syntax line.
#[tokio::test]
async fn disableauth() {
    let setup = "UPDATE levels SET access = 1 WHERE channel_id = 1 AND user_id = 1;";
    let Some((mut m, ctx, log, net, db)) = started_with("set_user_disableauth", "", setup).await
    else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET DISABLEAUTH OFF").await,
        (true, vec![notice(ERIN, INVALID)])
    );
    assert_eq!(adminlog(&db.pool).await.len(), 1, "an admin's true command");
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET DISABLEAUTH on").await,
        (
            true,
            vec![
                notice(ERIN, "You have lost the force :("),
                relay("erin (Admin) set DISABLEAUTH on!")
            ]
        )
    );
    let row = user_row(&db.pool, "Admin").await;
    assert_eq!(row.0 as u32 & user_flags::F_NOADMIN, user_flags::F_NOADMIN);
    assert_eq!(row.4, ERIN_MASK);
    assert_eq!(
        cached_flags(&m, "Admin") & user_flags::F_NOADMIN,
        user_flags::F_NOADMIN
    );
    assert_eq!(
        adminlog(&db.pool).await.last().unwrap(),
        &(1, "SET".into(), "DISABLEAUTH on".into())
    );
    assert_eq!(adminlog(&db.pool).await.len(), 2);
    // Now admin level 0: ON again is invalid (and gets no row).
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET DISABLEAUTH ON").await,
        (true, vec![notice(ERIN, INVALID)])
    );
    assert_eq!(adminlog(&db.pool).await.len(), 2);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET DISABLEAUTH maybe").await,
        (
            true,
            vec![notice(ERIN, "value of DISABLEAUTH must be ON or OFF")]
        )
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET DISABLEAUTH OFF").await,
        (
            true,
            vec![
                notice(ERIN, "Welcome back, brave Jedi."),
                relay("erin (Admin) set DISABLEAUTH off!")
            ]
        )
    );
    assert_eq!(
        user_row(&db.pool, "Admin").await.0 as u32 & user_flags::F_NOADMIN,
        0
    );
    assert_eq!(cached_flags(&m, "Admin") & user_flags::F_NOADMIN, 0);
    assert_eq!(adminlog(&db.pool).await.len(), 3, "an admin again after it");
    // A plain user and an alumnus have admin level 0.
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET DISABLEAUTH ON").await,
        (true, vec![notice(ALICE, INVALID)])
    );
    m.cache.user_mut(1).unwrap().record.flags |= user_flags::F_ALUMNI;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET DISABLEAUTH ON").await,
        (true, vec![notice(ERIN, INVALID)])
    );
    assert_eq!(
        user_row(&db.pool, "Admin").await.0 as u32 & user_flags::F_NOADMIN,
        0
    );
    assert_eq!(adminlog(&db.pool).await.len(), 3);
}

/// V13g: DISABLEAUTH ON whose UPDATE touches no row (`Written::Done(false)`, the row gone under the cache) does not
/// set `admin_log_anyway`; one that writes the flag does.
#[tokio::test]
async fn disableauth_no_row_is_not_logged_anyway() {
    let setup = "UPDATE levels SET access = 1 WHERE channel_id = 1 AND user_id = 1;";
    let Some((mut m, ctx, _log, net, db)) =
        started_with("set_user_disableauth_no_row", "", setup).await
    else {
        return;
    };
    let req = crate::dispatch::Request {
        from: ERIN,
        nick_user_host: ERIN_MASK.into(),
        is_oper: false,
        language: Some(1),
        words: vec!["SET", "DISABLEAUTH", "ON"],
        command: crate::dispatch::lookup("SET", false).unwrap(),
        now: crate::testkit::ASK_NOW,
        now_db: crate::testkit::ASK_NOW,
    };
    let user = m.cache.user(1).unwrap().record.clone();
    // The row moved away from id 1 under the cache (its foreign keys not checked), so the UPDATE finds nothing.
    sqlx::raw_sql(
        "SET session_replication_role = replica; UPDATE users SET id = 999999 WHERE id = 1; \
         SET session_replication_role = origin;",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    m.admin_log_anyway = false;
    assert!(super::disableauth(&mut m, &ctx, &net, &req, &user, "ON").await);
    assert!(!m.admin_log_anyway, "no row written");
    sqlx::raw_sql(
        "SET session_replication_role = replica; UPDATE users SET id = 1 WHERE id = 999999; \
         SET session_replication_role = origin;",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(super::disableauth(&mut m, &ctx, &net, &req, &user, "ON").await);
    assert!(m.admin_log_anyway, "the flag written");
}

/// SETCommand.cc 267-313, V13a: NOPURGE by a non-admin is `invalid_option`; an admin sets or clears its own `F_NOPURGE`
/// (0x20) with ON/OFF ("NOPURGE setting for %s is now ON/OFF", 1033/1034, its name), or another user's named by word 2
/// (`=nick` too), the value word 3; a target alone is "SYNTAX: SET NOPURGE user ON|OFF" (1032), false; an unknown
/// user `not_registered` (73) with the word as typed, true; another value the syntax line with NOPURGE. The writer is
/// the sender's mask.
#[tokio::test]
async fn nopurge() {
    let Some((mut m, ctx, log, net, db)) = started_with("set_user_nopurge", "", "").await else {
        return;
    };
    let np = user_flags::F_NOPURGE;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET NOPURGE ON").await,
        (true, vec![notice(ALICE, INVALID)])
    );
    assert_eq!(user_row(&db.pool, "alice").await.0 as u32 & np, 0);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET NOPURGE on").await,
        (
            true,
            vec![notice(ERIN, "NOPURGE setting for Admin is now ON")]
        )
    );
    assert_eq!(user_row(&db.pool, "Admin").await.0 as u32 & np, np);
    assert_eq!(cached_flags(&m, "Admin") & np, np);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET NOPURGE OFF").await,
        (
            true,
            vec![notice(ERIN, "NOPURGE setting for Admin is now OFF")]
        )
    );
    assert_eq!(user_row(&db.pool, "Admin").await.0 as u32 & np, 0);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET NOPURGE bob").await,
        (false, vec![notice(ERIN, "SYNTAX: SET NOPURGE user ON|OFF")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET NOPURGE BOB on").await,
        (
            true,
            vec![notice(ERIN, "NOPURGE setting for bob is now ON")]
        )
    );
    let row = user_row(&db.pool, "bob").await;
    assert_eq!(row.0 as u32 & np, np);
    assert_eq!(row.4, ERIN_MASK);
    assert_eq!(cached_flags(&m, "bob") & np, np);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET NOPURGE =alice ON").await,
        (
            true,
            vec![notice(ERIN, "NOPURGE setting for alice is now ON")]
        )
    );
    assert_eq!(user_row(&db.pool, "alice").await.0 as u32 & np, np);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET NOPURGE =alice off").await,
        (
            true,
            vec![notice(ERIN, "NOPURGE setting for alice is now OFF")]
        )
    );
    assert_eq!(cached_flags(&m, "alice") & np, 0);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET NOPURGE NoSuch on").await,
        (true, vec![notice(ERIN, "I don't know who NoSuch is.")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SET NOPURGE bob maybe").await,
        (
            true,
            vec![notice(ERIN, "value of NOPURGE must be ON or OFF")]
        )
    );
    assert_eq!(cached_flags(&m, "bob") & np, np);
}

/// SETCommand.cc 315-329, V12: MAXLOGINS without `allow_set_maxlogins` is `invalid_option` (GNUWorld's build has
/// `USE_SETMAXLOGINS` off).
#[tokio::test]
async fn maxlogins_off() {
    let Some((mut m, ctx, log, net, db)) = started_with("set_user_maxlogins_off", "", "").await
    else {
        return;
    };
    let before = user_row(&db.pool, "alice").await;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET MAXLOGINS 2").await,
        (true, vec![notice(ALICE, INVALID)])
    );
    assert_eq!(user_row(&db.pool, "alice").await, before);
}

/// SETCommand.cc 315-329 with `allow_set_maxlogins`: `atoi` of the value as an `unsigned int`; 0 and above 3 (`-1`
/// is huge, `abc` is 0) are "Max Logins cannot be greater than 3 or less than 1" (1035), false; 1 to 3 (`2abc` is 2)
/// write `maxlogins` and answer "Max Logins now set to %i" (1036), true.
#[tokio::test]
async fn maxlogins_on() {
    let Some((mut m, ctx, log, net, db)) =
        started_with("set_user_maxlogins", "allow_set_maxlogins = true", "").await
    else {
        return;
    };
    const RANGE: &str = "Max Logins cannot be greater than 3 or less than 1";
    for (value, ok) in [
        ("0", None),
        ("1", Some(1)),
        ("3", Some(3)),
        ("4", None),
        ("-1", None),
        ("abc", None),
        ("2abc", Some(2)),
        ("99999999999", None),
    ] {
        let before = user_row(&db.pool, "alice").await.2;
        let text = format!("SET maxlogins {value}");
        match ok {
            Some(n) => {
                assert_eq!(
                    run(&mut m, &ctx, &log, &net, ALICE, &text).await,
                    (
                        true,
                        vec![notice(ALICE, &format!("Max Logins now set to {n}"))]
                    ),
                    "{value}"
                );
                let row = user_row(&db.pool, "alice").await;
                assert_eq!((row.2, row.4.as_str()), (n, ALICE_MASK));
                assert_eq!(m.cache.user_by_name("alice").unwrap().record.maxlogins, n);
            }
            None => {
                assert_eq!(
                    run(&mut m, &ctx, &log, &net, ALICE, &text).await,
                    (false, vec![notice(ALICE, RANGE)]),
                    "{value}"
                );
                assert_eq!(user_row(&db.pool, "alice").await.2, before, "{value}");
            }
        }
    }
}

/// SETCommand.cc 331-347: LANG takes the language whose code is the value upper (`fr` is `FR`), writes
/// `language_id` and answers `lang_set_to` (114) in the new language with its name; an unknown code is "ERROR: Invalid
/// language selection." (1037), true, nothing written. NONOTES (D7) is an invalid option.
#[tokio::test]
async fn lang_and_nonotes() {
    let Some((mut m, ctx, log, net, db)) = started_with("set_user_lang", "", FRENCH).await else {
        return;
    };
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET LANG FR").await,
        (true, vec![notice(ALICE, "Langue choisie: Francais.")])
    );
    let row = user_row(&db.pool, "alice").await;
    assert_eq!((row.1, row.4.as_str()), (2, ALICE_MASK));
    assert_eq!(m.cache.user_by_name("alice").unwrap().record.language_id, 2);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET lang en").await,
        (true, vec![notice(ALICE, "Language is set to English.")])
    );
    assert_eq!(user_row(&db.pool, "alice").await.1, 1);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET LANG fr").await,
        (true, vec![notice(ALICE, "Langue choisie: Francais.")])
    );
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET LANG xx").await,
        (
            true,
            vec![notice(ALICE, "ERROR: Invalid language selection.")]
        )
    );
    assert_eq!(user_row(&db.pool, "alice").await.1, 2);
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SET NONOTES ON").await,
        (true, vec![notice(ALICE, "Option Invalide.")]),
        "in alice's new language"
    );
}
