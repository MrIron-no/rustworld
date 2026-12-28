//! The global SUSPEND and UNSUSPEND against GNUWorld (SUSPENDCommand.cc 60-145, UNSUSPENDCommand.cc 65-106).

use rustworld_mesh::{Action, MsgKind, MsgTarget, Outcome, Source};

use super::*;
use crate::commands::acltest::{user_flags as db_user_flags, userlog};

/// The admin relay line `[X] <text>` to `#coder-com`.
fn relay(text: &str) -> Action {
    Action::Message {
        source: Source::Server,
        target: MsgTarget::Channel("#coder-com".into()),
        kind: MsgKind::Notice,
        text: format!("[X] {text}"),
    }
}

/// SUSPENDCommand.cc 60-106: an admin level of 0 is the usage (true), below 750 refused (3, true; 749), the target
/// unknown (73, true), its admin level at or above the sender's (135, false), already suspended (true).
#[tokio::test]
async fn global_suspend_refusals() {
    let setup = format!("{SETUP} UPDATE users SET flags = 1 WHERE user_name = 'eve';");
    let Some((mut m, ctx, log, net, _id, db)) =
        started_on("gsuspend_refusals", &setup, net(), |_: &Action| {
            Outcome::Confirmed
        })
        .await
    else {
        return;
    };
    let usage = "SYNTAX: SUSPEND <#channel> <username> <duration> [level] [reason]";
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "SUSPEND bob spam").await,
        (true, vec![notice(ALICE, usage)])
    );
    m.cache.bind(ERIN, 1, 1);
    m.cache.level_mut(1, 1).unwrap().record.access = 749;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "SUSPEND bob spam").await,
        (true, vec![notice(ERIN, INSUF)])
    );
    m.cache.level_mut(1, 1).unwrap().record.access = 750;
    for (line, ok, text) in [
        ("SUSPEND nobody spam", true, "I don't know who nobody is."),
        (
            "SUSPEND admin spam",
            false,
            "Cannot suspend a user with equal or higher access than your own.",
        ),
        (
            "SUSPEND EVE spam",
            true,
            "eve is already suspended, you could always try execution?",
        ),
    ] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ERIN, line).await,
            (ok, vec![notice(ERIN, text)]),
            "{line}"
        );
    }
    assert_eq!(userlog(&db.pool, "bob").await, []);
}

/// SUSPENDCommand.cc 108-144: GLOBAL_SUSPEND set and written, the account flags pushed, the sender told, the
/// `userlog` row (event 1), each session deopped in the registered STRICTOP channels it is opped in (not `#cs-b`
/// without STRICTOP, not the unregistered `#free`, not where it is only voiced) and told, the admin relay line; true (an adminlog row). The
/// target's next command finds its access 0 (told in French). The target's notice is in its language (U4h: bob
/// French, with a row of response 1009); the sender's in English.
#[tokio::test]
async fn global_suspend() {
    let setup = format!(
        "{SETUP} UPDATE users SET language_id = 2 WHERE user_name = 'bob'; INSERT INTO translations (language_id, \
         response_id, text, last_updated, deleted) VALUES (2, 1009, 'Compte suspendu.', 0, 0);"
    );
    let Some((mut m, ctx, log, net, id, db)) =
        started_on("gsuspend", &setup, net(), |_: &Action| Outcome::Confirmed).await
    else {
        return;
    };
    m.cache.channel_mut(id).unwrap().record.flags |= channel_flags::F_STRICTOP;
    let b = m.cache.channel_by_name("#cs-b").unwrap().record.id;
    m.cache.channel_mut(b).unwrap().rt.in_chan = true;
    m.cache.bind(ERIN, 1, 1);
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ERIN, "SUSPEND bob spamming lots").await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            Action::AccountSet {
                target: BOB,
                account: "bob".into(),
                id: 0,
                flags: 0x004,
            },
            notice(
                ERIN,
                "bob has been globally suspended and will have level 0 access in all channels until unsuspended."
            ),
            mode("-o", &["bob"]),
            notice(BOB, "Compte suspendu."),
            relay("erin (Admin) has globally suspended bob's user account."),
        ]
    );
    assert_eq!(db_user_flags(&db.pool, "bob").await, 1);
    assert_eq!(
        userlog(&db.pool, "bob").await,
        [(1, "spamming lots (By Admin)".to_owned())]
    );
    assert_eq!(
        adminlog(&db.pool).await,
        [(1, "SUSPEND".into(), "bob spamming lots".into())]
    );
    assert_eq!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            BOB,
            "SUSPEND #cs-a carol 1h because"
        )
        .await,
        (
            false,
            vec![
                notice(BOB, "Your account has been suspended."),
                notice(
                    BOB,
                    "Désolé. Votre accès est insuffisant pour utiliser cette commande"
                )
            ]
        )
    );
}

/// UNSUSPENDCommand.cc 65-106: an admin level below 750 is the usage (true); the target unknown (73, true), not
/// suspended (true); then GLOBAL_SUSPEND cleared and written, the account flags pushed (the session's show the
/// suspension), the sender told, the target
/// noted (online here; offline the note is saved, in its language: eve French with a row of response 1012, U4h), the
/// `userlog` row (event 2: the words after the name, U4b; GNUWorld's is empty), the admin relay line.
#[tokio::test]
async fn global_unsuspend() {
    let setup = format!(
        "{SETUP} UPDATE users SET flags = 1 WHERE user_name IN ('eve', 'bob'); INSERT INTO translations (language_id, \
         response_id, text, last_updated, deleted) VALUES (2, 1012, 'Suspension globale levee.', 0, 0);"
    );
    let Some((mut m, ctx, log, net, _id, db)) =
        started_on("gunsuspend", &setup, net_with(0x004), |_: &Action| {
            Outcome::Confirmed
        })
        .await
    else {
        return;
    };
    let usage = "SYNTAX: UNSUSPEND <#channel> <username>";
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ALICE, "UNSUSPEND bob").await,
        (true, vec![notice(ALICE, usage)])
    );
    m.cache.bind(ERIN, 1, 1);
    m.cache.level_mut(1, 1).unwrap().record.access = 749;
    assert_eq!(
        run(&mut m, &ctx, &log, &net, ERIN, "UNSUSPEND bob").await,
        (true, vec![notice(ERIN, usage)])
    );
    m.cache.level_mut(1, 1).unwrap().record.access = 750;
    for (line, text) in [
        ("UNSUSPEND nobody", "I don't know who nobody is."),
        ("UNSUSPEND dan", "dan isn't suspended."),
    ] {
        assert_eq!(
            run(&mut m, &ctx, &log, &net, ERIN, line).await,
            (true, vec![notice(ERIN, text)]),
            "{line}"
        );
    }
    let (ok, acts) = run(&mut m, &ctx, &log, &net, ERIN, "UNSUSPEND bob").await;
    assert!(ok);
    assert_eq!(
        acts,
        [
            Action::AccountSet {
                target: BOB,
                account: "bob".into(),
                id: 0,
                flags: 0,
            },
            notice(ERIN, "bob has been unsuspended."),
            notice(
                BOB,
                "Your user account's global suspension has been cancelled."
            ),
            relay("erin (Admin) has unsuspended bob's user account."),
        ]
    );
    assert_eq!(db_user_flags(&db.pool, "bob").await, 0);
    assert_eq!(
        userlog(&db.pool, "bob").await,
        [(2, " (By Admin)".to_owned())]
    );
    assert!(
        run(
            &mut m,
            &ctx,
            &log,
            &net,
            ERIN,
            "UNSUSPEND eve was  a mistake"
        )
        .await
        .0
    );
    assert_eq!(saved(&db.pool, "eve").await, ["Suspension globale levee."]);
    assert_eq!(
        userlog(&db.pool, "eve").await,
        [(2, "was a mistake (By Admin)".to_owned())]
    );
    // Every true return of an admin's command gets its row, the usage and the refusals that return true too
    // (cservice.cc 866-880).
    let args: Vec<String> = adminlog(&db.pool).await.into_iter().map(|r| r.2).collect();
    assert_eq!(args, ["bob", "nobody", "dan", "bob", "eve was a mistake"]);
}
