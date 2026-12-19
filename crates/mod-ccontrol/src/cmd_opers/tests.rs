//! Tests of the oper management commands and the expiry of suspensions, run against a module on a test database.

use super::*;
use crate::access::{MODUSER, REMCOMMAND as REMCOMMAND_REFUSALS};
use crate::commands::tests::Fixture;
use crate::store::{Oper, OperPatch, Suspension};
use rustworld_mesh::{AccountLookupResult, Action, Answer};

/// The texts a command sent back, NOTICE or PRIVMSG.
async fn texts(f: &mut Fixture, from: u128, text: &str) -> Vec<String> {
    f.send(from, text)
        .await
        .into_iter()
        .map(|(_, t)| t)
        .collect()
}

/// A store of its own on the fixture's database, freshly loaded.
async fn store(f: &Fixture) -> Store {
    Store::open(f.pool.clone()).await.unwrap()
}

/// The oper `account` as the database has it.
async fn oper(f: &Fixture, account: &str) -> Option<Oper> {
    store(f).await.oper_by_account(account).cloned()
}

/// Adds the tracked server `srv.example.net`.
async fn add_server(f: &Fixture) {
    store(f)
        .await
        .add_server("srv.example.net", true, 0)
        .await
        .unwrap();
}

/// Makes `dave` (session 4, an IRC operator) an ADMIN on no server, like alice and bob.
async fn dave_admin(f: &mut Fixture) {
    f.store_mut()
        .add_oper(&NewOper {
            account: "dave".to_owned(),
            account_id: Some(4),
            level: Level::Admin.as_i16(),
            server: None,
            email: None,
            created_by: None,
            at: 0,
        })
        .await
        .unwrap();
}

/// Whether the oper `account` holds the right `command`, as the gate sees it.
fn holds(f: &Fixture, account: &str, command: &str) -> bool {
    let store = f.store();
    has_right(
        store.oper_by_account(account).unwrap(),
        command,
        store.snapshot(),
    )
}

const HIGHER: &str = MODUSER.not_lower;
const OTHER_SERVER: &str =
    "You can only modify a user who is associated to the same server as you.";

/// Makes every `op` (INSERT, DELETE, ...) on `ccontrol.oper_rights` for the oper `account` fail, as a broken
/// database would.
async fn break_rights_of(f: &Fixture, op: &str, account: &str) {
    let id = oper(f, account).await.unwrap().id;
    let row = if op == "DELETE" { "OLD" } else { "NEW" };
    sqlx::query(
        "CREATE OR REPLACE FUNCTION ccontrol.test_fail() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'test failure'; END $$",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(&format!(
        "CREATE TRIGGER test_fail_{} BEFORE {op} ON ccontrol.oper_rights FOR EACH ROW \
             WHEN ({row}.oper_id = {id}) EXECUTE FUNCTION ccontrol.test_fail()",
        op.to_ascii_lowercase()
    ))
    .execute(&f.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn adduser_adds_an_oper_with_the_default_flags() {
    let Some(mut f) = Fixture::new("adduser_adds_an_oper_with_the_default_flags").await else {
        return;
    };
    add_server(&f).await;
    assert_eq!(
        texts(&mut f, 1, "ADDUSER Dave admin").await,
        ["When adding a new admin, you must specify a server."]
    );
    assert_eq!(
        texts(&mut f, 1, "ADDUSER Dave admin srv.example.net").await,
        ["Oper successfully added."]
    );
    let dave = oper(&f, "dave").await.unwrap();
    assert_eq!(dave.level, 3);
    assert_eq!(dave.server.as_deref(), Some("srv.example.net"));
    // As in GNUWorld, a new oper gets no copies of the log lines until MODUSER -gl turns them on.
    assert!(dave.need_op && dave.use_notice && !dave.get_logs && !dave.auto_op);
    assert!(!f.store().oper_by_account("dave").unwrap().get_logs);
    assert_eq!(dave.updated_by.as_deref(), Some("alice"));
    // Dave's client is an oper at once.
    assert_eq!(
        texts(&mut f, 4, "LISTUSERS -l admin").await,
        ["User: dave Level: ADMIN", "Finished listing 1 users"]
    );
    // The write was audited.
    let (audit, _) = f.take_logs();
    assert_eq!(audit[1]["command"], "ADDUSER");
    assert_eq!(audit[1]["args"], "Dave admin srv.example.net");
}

#[tokio::test]
async fn adduser_takes_a_server_from_smt_up() {
    let Some(mut f) = Fixture::new("adduser_takes_a_server_from_smt_up").await else {
        return;
    };
    add_server(&f).await;
    assert_eq!(
        texts(&mut f, 1, "ADDUSER erin oper SRV.*").await,
        ["Oper successfully added."]
    );
    assert_eq!(
        oper(&f, "erin").await.unwrap().server.as_deref(),
        Some("srv.example.net")
    );
    assert_eq!(
        texts(&mut f, 1, "ADDUSER frank oper nosuch.*").await,
        // ADDUSERCommand.cc:147-153.
        ["I can't find a server that matches 'nosuch.*' in the database"]
    );
    // expandDbServer (ccontrol.cc:4391-4399): a mask matching several servers takes the first, in name order.
    store(&f)
        .await
        .add_server("srv0.example.net", true, 0)
        .await
        .unwrap();
    assert_eq!(
        texts(&mut f, 1, "ADDUSER frank oper SRV*").await,
        ["Oper successfully added."]
    );
    assert_eq!(
        oper(&f, "frank").await.unwrap().server.as_deref(),
        Some("srv.example.net")
    );
    assert_eq!(
        oper(&f, "frank").await.unwrap().server.as_deref(),
        Some("srv.example.net")
    );
}

/// ADDUSERCommand.cc:115, `NewAccess &= tOper->getAccess()`: the new oper holds none of the access-mask rights its
/// adder lacks; the saccess-mask rights are not cut.
#[tokio::test]
async fn adduser_cuts_the_new_opers_rights_to_the_adders() {
    let Some(mut f) = Fixture::new("adduser_cuts_the_new_opers_rights_to_the_adders").await else {
        return;
    };
    dave_admin(&mut f).await;
    for line in [
        "REMCOMMAND dave GLINE",
        "REMCOMMAND dave TOPIC",
        "REMCOMMAND dave SCAN",
    ] {
        assert_eq!(
            texts(&mut f, 1, line).await,
            ["Successfully removed the command from dave"],
            "{line}"
        );
    }
    assert_eq!(
        texts(&mut f, 4, "ADDUSER erin oper").await,
        ["Oper successfully added."]
    );
    assert!(!holds(&f, "erin", "GLINE"));
    // TOPIC holds CLEARCHAN's bit (an access-mask right), so both are cut.
    assert!(!holds(&f, "erin", "CLEARCHAN"));
    assert!(!holds(&f, "erin", "TOPIC"));
    assert!(holds(&f, "erin", "WHOIS"));
    // SCAN is checked against saccess, which ADDUSER does not cut.
    assert!(holds(&f, "erin", "SCAN"));
    // A CODER with every right adds an oper with its level's rights.
    assert_eq!(
        texts(&mut f, 1, "ADDUSER frank oper").await,
        ["Oper successfully added."]
    );
    assert!(holds(&f, "frank", "GLINE"));
}

#[tokio::test]
async fn adduser_refusals() {
    let Some(mut f) = Fixture::new("adduser_refusals").await else {
        return;
    };
    dave_admin(&mut f).await;
    add_server(&f).await;
    let not_lower = "Sorry, but you can't add an oper with a higher or equal access to your own";
    assert_eq!(
        texts(&mut f, 4, "ADDUSER erin admin").await,
        ["When adding a new admin, you must specify a server."]
    );
    assert_eq!(
        texts(&mut f, 4, "ADDUSER erin admin srv.*").await,
        [not_lower]
    );
    assert_eq!(texts(&mut f, 4, "ADDUSER erin smt").await, [not_lower]);
    assert_eq!(
        texts(&mut f, 4, "ADDUSER erin oper srv.*").await,
        ["Sorry, only SMT+ can specify a server name"]
    );
    assert_eq!(
        texts(&mut f, 4, "ADDUSER erin bogus").await,
        ["Illegal oper type; types are: uhs, oper, admin, smt and coder"]
    );
    assert_eq!(
        texts(&mut f, 4, "ADDUSER BOB oper").await,
        ["Oper 'bob' already exists in my database, please change the oper handle and try again."]
    );
    // GNUWorld checks no name's form: an account the services do not know is refused by the account-ID lookup.
    assert_eq!(
        texts(&mut f, 4, "ADDUSER ér oper").await,
        [
            "ér must be logged in to an account with an ID to be added ('ér' is not a valid account name)"
        ]
    );
    // ADDUSERCommand.cc:49-55: User::MaxName, 32.
    let long = "a".repeat(33);
    assert_eq!(
        texts(&mut f, 4, &format!("ADDUSER {long} oper")).await,
        ["Oper name can't be more than 32 characters in length."]
    );
    assert_eq!(
        texts(&mut f, 4, "ADDUSER erin").await,
        ["Usage:  ADDUSER <account> <uhs|oper|admin|smt|coder> [server]"]
    );
    assert!(oper(&f, "erin").await.is_none());
    // An ADMIN may add an OPER, on its own server.
    assert_eq!(
        texts(&mut f, 4, "ADDUSER erin oper").await,
        ["Oper successfully added."]
    );
    // From SMT up the actor's own level may be added, but no higher one.
    texts(&mut f, 1, "MODUSER dave -uf smt").await;
    assert_eq!(
        texts(&mut f, 4, "ADDUSER frank smt").await,
        ["Oper successfully added."]
    );
    assert_eq!(
        texts(&mut f, 4, "ADDUSER gina coder").await,
        ["Sorry, but you can't add an oper with a higher access than your own"]
    );
}

/// The account `name` (nobody is logged in to it) as the policy backend answers it: `found` its ID, else unknown.
fn backend(f: &Fixture, name: &'static str, found: Option<u64>) {
    f.host().answer_with(move |a| match a {
        Action::AccountLookup { name: asked } if asked.eq_ignore_ascii_case(name) => {
            vec![Answer::Account(match found {
                Some(id) => AccountLookupResult::Found {
                    name: name.to_owned(),
                    id,
                },
                None => AccountLookupResult::NotFound,
            })]
        }
        _ => vec![Answer::Account(AccountLookupResult::Unavailable(
            "backend down".into(),
        ))],
    });
}

#[tokio::test]
async fn adduser_looks_up_an_account_nobody_is_logged_in_to() {
    let Some(mut f) = Fixture::new("adduser_looks_up_an_account_nobody_is_logged_in_to").await
    else {
        return;
    };
    backend(&f, "ivan", Some(77));
    assert_eq!(
        texts(&mut f, 1, "ADDUSER Ivan oper").await,
        ["Oper successfully added."]
    );
    assert_eq!(oper(&f, "ivan").await.unwrap().account_id, Some(77));
    assert_eq!(
        f.host().take_asks().await,
        [Action::AccountLookup {
            name: "Ivan".into()
        }]
    );
    // A client logged in to the account gives its ID without asking.
    assert_eq!(
        texts(&mut f, 1, "ADDUSER erin oper").await,
        ["Oper successfully added."]
    );
    assert_eq!(oper(&f, "erin").await.unwrap().account_id, Some(100));
    assert!(f.host().take_asks().await.is_empty());
}

#[tokio::test]
async fn adduser_of_an_unknown_or_unavailable_account_says_why() {
    let Some(mut f) = Fixture::new("adduser_of_an_unknown_or_unavailable_account_says_why").await
    else {
        return;
    };
    backend(&f, "judy", None);
    assert_eq!(
        texts(&mut f, 1, "ADDUSER judy oper").await,
        ["judy must be logged in to an account with an ID to be added (no such account)"]
    );
    assert_eq!(
        texts(&mut f, 1, "ADDUSER kim oper").await,
        [
            "kim must be logged in to an account with an ID to be added (account lookup unavailable: policy \
             backend: backend down; channel service: none configured)"
        ]
    );
    assert!(oper(&f, "judy").await.is_none());
    assert!(oper(&f, "kim").await.is_none());
}

#[tokio::test]
async fn adduser_asks_the_channel_service_when_the_backend_is_unavailable() {
    let Some(f) =
        Fixture::new("adduser_asks_the_channel_service_when_the_backend_is_unavailable").await
    else {
        return;
    };
    let mut f = f.with_parts(|parts| parts.channel_service = Some("channels.undernet.org".into()));
    f.host().answer_with(|a| match a {
        Action::XQuery { query, .. } if query == "ISUSER +liz" => {
            ["ISUSER YES Liz:88:0", "ISUSER EOL"]
                .into_iter()
                .map(|text| Answer::XReply {
                    from: "channels.undernet.org".into(),
                    text: text.into(),
                })
                .collect()
        }
        Action::XQuery { .. } => ["ISUSER NO +mo", "ISUSER EOL"]
            .into_iter()
            .map(|text| Answer::XReply {
                from: "channels.undernet.org".into(),
                text: text.into(),
            })
            .collect(),
        _ => vec![Answer::Account(AccountLookupResult::Unavailable(
            "backend down".into(),
        ))],
    });
    assert_eq!(
        texts(&mut f, 1, "ADDUSER liz oper").await,
        ["Oper successfully added."]
    );
    assert_eq!(oper(&f, "liz").await.unwrap().account_id, Some(88));
    assert_eq!(
        texts(&mut f, 1, "ADDUSER mo oper").await,
        ["mo must be logged in to an account with an ID to be added (no such account)"]
    );
    assert!(oper(&f, "mo").await.is_none());
}

#[tokio::test]
async fn remuser_removes_access_at_once() {
    let Some(mut f) = Fixture::new("remuser_removes_access_at_once").await else {
        return;
    };
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND bob REMIGNORE").await,
        ["Successfully added the command for bob"]
    );
    // REMUSERCommand.cc:72-87: bob's client is named, and told.
    assert_eq!(
        texts(&mut f, 1, "REMUSER Bob").await,
        [
            "Successfully deleted oper: Bob",
            "Deauthenticated the following online clients:",
            "    bob!b@b.example",
        ]
    );
    assert!(f.sent().0.iter().any(|a| matches!(
        a,
        rustworld_mesh::Action::Message { target: rustworld_mesh::MsgTarget::User(s), text, .. }
            if *s == rustworld_mesh::SessionId(2)
                && text == "You have been removed from my access list, and have been deauthenticated."
    )));
    assert!(oper(&f, "bob").await.is_none());
    // Bob's client is no oper any more: ignored.
    assert!(f.send(2, "HELP").await.is_empty());
    let rights: i64 = sqlx::query_scalar("SELECT count(*) FROM ccontrol.oper_rights")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(rights, 0);
}

#[tokio::test]
async fn remuser_refusals() {
    let Some(mut f) = Fixture::new("remuser_refusals").await else {
        return;
    };
    dave_admin(&mut f).await;
    add_server(&f).await;
    texts(&mut f, 1, "ADDUSER erin oper srv.example.net").await;
    assert_eq!(
        texts(&mut f, 4, "REMUSER nobody").await,
        ["Oper nobody does not exist in database, check your handle and try again"]
    );
    let not_lower = "You can't remove an oper who has a higher or equal  access level to you.";
    assert_eq!(texts(&mut f, 4, "REMUSER alice").await, [not_lower]);
    assert_eq!(texts(&mut f, 4, "REMUSER dave").await, [not_lower]);
    assert_eq!(
        texts(&mut f, 4, "REMUSER erin").await,
        ["You can't remove opers from other servers"]
    );
    assert!(oper(&f, "erin").await.is_some());
    // SMT and up may manage opers of any server.
    assert_eq!(
        texts(&mut f, 1, "REMUSER erin").await,
        [
            "Successfully deleted oper: erin",
            "Deauthenticated the following online clients:",
            "    erin_!u@u.example",
        ]
    );
    // A CODER may remove another CODER.
    texts(&mut f, 1, "ADDUSER zed coder").await;
    assert_eq!(
        texts(&mut f, 1, "REMUSER zed").await,
        [
            "Successfully deleted oper: zed",
            "Deauthenticated the following online clients:",
            "    zed_!u@u.example",
        ]
    );
}

#[tokio::test]
async fn moduser_applies_several_options() {
    let Some(mut f) = Fixture::new("moduser_applies_several_options").await else {
        return;
    };
    add_server(&f).await;
    assert_eq!(
        texts(
            &mut f,
            1,
            "MODUSER bob -op off -AUTOOP on -gl off -mt on -e bob@example.net -uf admin -s srv*"
        )
        .await,
        [
            "NeedOp has been turned off for bob",
            "AutoOp has been turned on for bob",
            "getLogs have been turned off for bob",
            "bob will now get NOTICES",
            "Successfully updated e-mail address for bob.",
            "Successfully updated flags for bob.",
            "bob has been associated with srv.example.net",
        ]
    );
    let bob = oper(&f, "bob").await.unwrap();
    assert!(!bob.need_op && bob.auto_op && !bob.get_logs && bob.use_notice);
    assert_eq!(bob.email.as_deref(), Some("bob@example.net"));
    assert_eq!(bob.level, 3);
    assert_eq!(bob.server.as_deref(), Some("srv.example.net"));
    assert_eq!(bob.updated_by.as_deref(), Some("alice"));
    assert_eq!(
        texts(
            &mut f,
            1,
            "MODUSER bob -s srv.example.net -mt off -op on -autoop off"
        )
        .await,
        [
            "srv.example.net already is associated with srv.example.net",
            "bob will now get MESSAGES",
            "NeedOp has been turned on for bob",
            "AutoOp has been turned off for bob",
        ]
    );
    let bob = oper(&f, "bob").await.unwrap();
    assert!(bob.need_op && !bob.auto_op && !bob.use_notice);
    // GNUWorld's message types are understood too.
    assert_eq!(
        texts(&mut f, 1, "MODUSER bob -mt n").await,
        ["bob will now get NOTICES"]
    );
}

/// MODUSERCommand.cc:87-497: the options are applied one at a time. A missing value, a bad `-gl` or `-mt` value and the
/// `-s` refusals end the line, the options before them staying applied; a bad `-autoop` or `-op` value, a bad or
/// refused `-uf` and a refused `-ua` are answered and the line goes on.
#[tokio::test]
async fn moduser_applies_options_one_by_one() {
    let Some(mut f) = Fixture::new("moduser_applies_options_one_by_one").await else {
        return;
    };
    for (line, reply) in [
        (
            "MODUSER bob -op off -gl",
            vec![
                "NeedOp has been turned off for bob",
                "-gl option must get on/off",
            ],
        ),
        (
            "MODUSER bob -gl off -op",
            vec![
                "getLogs have been turned off for bob",
                "-op option must get on/off",
            ],
        ),
        (
            "MODUSER bob -op on -autoop",
            vec![
                "NeedOp has been turned on for bob",
                "-autoop option must get on/off",
            ],
        ),
        (
            "MODUSER bob -op off -mt",
            vec![
                "NeedOp has been turned off for bob",
                "-mt option must get message type",
            ],
        ),
        (
            "MODUSER bob -e",
            vec!["-e option requires an e-mail address."],
        ),
        ("MODUSER bob -uf", vec!["-uf option must get an argument."]),
        ("MODUSER bob -s", vec!["-s option must get a server"]),
        (
            "MODUSER bob -gl maybe -op on",
            vec!["unknown option maybe for -gl must be on/off"],
        ),
        (
            "MODUSER bob -op maybe -gl off",
            vec![
                "unknown option maybe for -no must be on/off",
                "getLogs have been turned off for bob",
            ],
        ),
        (
            "MODUSER bob -autoop x -gl off",
            vec![
                "unknown option x. -autoop must be on/off",
                "getLogs have been turned off for bob",
            ],
        ),
        (
            "MODUSER bob -mt x -gl off",
            vec!["unknown option x for -mt must be n/m/notice/message"],
        ),
        (
            "MODUSER bob -uf god -gl off",
            vec![
                "Bad option for -uf, must be CODER, SMT, ADMIN or OPER",
                "getLogs have been turned off for bob",
            ],
        ),
        (
            "MODUSER bob -uf uhs",
            vec!["Bad option for -uf, must be CODER, SMT, ADMIN or OPER"],
        ),
        (
            "MODUSER bob -s nosuch -gl off",
            vec!["I can't see a server in the database that matches nosuch"],
        ),
        (
            "MODUSER nobody -gl off",
            vec!["nobody isn't on my access list"],
        ),
    ] {
        assert_eq!(texts(&mut f, 1, line).await, reply, "{line}");
    }
    let bob = oper(&f, "bob").await.unwrap();
    assert!(!bob.need_op && !bob.get_logs);
    // MODUSERCommand.cc:43-47, 87: the account alone runs no option and says nothing.
    assert!(texts(&mut f, 1, "MODUSER bob").await.is_empty());
    // MODUSERCommand.cc:49-52.
    assert_eq!(
        texts(&mut f, 1, &format!("MODUSER {} -gl on", "a".repeat(65))).await,
        ["Oper name can't be more than 64 characters"]
    );
    // MODUSERCommand.cc:333-336: a server name longer than 63.
    assert_eq!(
        texts(&mut f, 1, &format!("MODUSER bob -s {}", "s".repeat(64))).await,
        ["Server name can't be more than 128 characters"]
    );
}

/// An unknown option is answered and skipped, as GNUWorld does; the options around it still apply.
#[tokio::test]
async fn moduser_skips_unknown_options() {
    let Some(mut f) = Fixture::new("moduser_skips_unknown_options").await else {
        return;
    };
    assert_eq!(
        texts(&mut f, 1, "MODUSER bob -op off -bogus -gl off").await,
        [
            "NeedOp has been turned off for bob",
            "Unknown option -bogus",
            "getLogs have been turned off for bob",
        ]
    );
    let bob = oper(&f, "bob").await.unwrap();
    assert!(!bob.need_op && !bob.get_logs);
    // Only unknown options: nothing is written.
    let before = oper(&f, "bob").await.unwrap();
    assert_eq!(
        texts(&mut f, 1, "MODUSER bob -x -p").await,
        ["Unknown option -x", "Unknown option -p"]
    );
    assert_eq!(oper(&f, "bob").await.unwrap(), before);
}

#[tokio::test]
async fn moduser_permissions() {
    let Some(mut f) = Fixture::new("moduser_permissions").await else {
        return;
    };
    dave_admin(&mut f).await;
    add_server(&f).await;
    texts(&mut f, 1, "ADDUSER erin oper srv.example.net").await;
    let before = oper(&f, "bob").await.unwrap();
    for (line, reply) in [
        (
            "MODUSER bob -s srv*",
            "Sorry, only SMT+ users can change an admins' server",
        ),
        (
            "MODUSER bob -autoop on",
            "-autoop can only be turned on by SMT+",
        ),
        ("MODUSER bob -op off", "Sorry, the needop flag is required."),
        ("MODUSER bob -gl on", "-gl can only be set for ADMINS+"),
        (
            "MODUSER bob -uf admin",
            "You can't update the flags to a higher or equal level than your own.",
        ),
        ("MODUSER alice -mt off", HIGHER),
        ("MODUSER erin -mt off", OTHER_SERVER),
        // Their own options, but not their own rights.
        (
            "MODUSER dave -ua",
            "You can't update an access for a user who has a higher or equal level to your own.",
        ),
        (
            "MODUSER dave -uf admin",
            "You can't update the flags to a higher or equal level than your own.",
        ),
    ] {
        assert_eq!(texts(&mut f, 4, line).await, [reply], "{line}");
    }
    assert_eq!(oper(&f, "bob").await.unwrap(), before);
    assert_eq!(
        texts(&mut f, 4, "MODUSER bob -uf oper -gl off -autoop off").await,
        [
            "Successfully updated flags for bob.",
            "getLogs have been turned off for bob",
            "AutoOp has been turned off for bob",
        ]
    );
    assert_eq!(
        texts(&mut f, 4, "MODUSER dave -mt off").await,
        ["dave will now get MESSAGES"]
    );
    // -uf needs the actor to outrank the current level too.
    assert_eq!(texts(&mut f, 4, "MODUSER alice -uf oper").await, [HIGHER]);
    // As in GNUWorld, an ADMIN may lower its own level.
    assert_eq!(
        texts(&mut f, 4, "MODUSER dave -uf oper").await,
        ["Successfully updated flags for dave."]
    );
    assert_eq!(oper(&f, "dave").await.unwrap().level, 2);
}

/// From SMT up an oper manages its own level but no higher one; a CODER also resets and sets any oper's rights and
/// level.
#[tokio::test]
async fn moduser_from_smt_up() {
    let Some(mut f) = Fixture::new("moduser_from_smt_up").await else {
        return;
    };
    dave_admin(&mut f).await;
    texts(&mut f, 1, "MODUSER dave -uf smt").await;
    texts(&mut f, 1, "ADDUSER erin smt").await;
    // dave (SMT) changes erin (SMT), but neither her rights nor her level to SMT, nor alice (CODER).
    for (line, reply) in [
        (
            "MODUSER erin -ua",
            "You can't update an access for a user who has a higher or equal level to your own.",
        ),
        (
            "MODUSER erin -uf smt",
            "You can't update the flags to a higher or equal level than your own.",
        ),
        ("MODUSER alice -gl off", MODUSER.higher),
    ] {
        assert_eq!(texts(&mut f, 4, line).await, [reply], "{line}");
    }
    assert_eq!(
        texts(&mut f, 4, "MODUSER erin -gl off -uf admin").await,
        [
            "getLogs have been turned off for erin",
            "Successfully updated flags for erin."
        ]
    );
    // alice (CODER) resets and raises a CODER.
    texts(&mut f, 1, "ADDUSER zed coder").await;
    assert_eq!(
        texts(&mut f, 1, "MODUSER zed -ua -uf coder").await,
        [
            "Successfully updated access level for zed.",
            "Successfully updated flags for zed."
        ]
    );
}

#[tokio::test]
async fn moduser_ua_resets_the_rights() {
    let Some(mut f) = Fixture::new("moduser_ua_resets_the_rights").await else {
        return;
    };
    texts(&mut f, 1, "ADDCOMMAND bob REMIGNORE").await;
    texts(&mut f, 1, "REMCOMMAND bob GLINE").await;
    assert!(holds(&f, "bob", "REMIGNORE"));
    assert!(!holds(&f, "bob", "GLINE"));
    assert_eq!(
        texts(&mut f, 1, "MODUSER bob -ua").await,
        ["Successfully updated access level for bob."]
    );
    assert!(!holds(&f, "bob", "REMIGNORE"));
    assert!(holds(&f, "bob", "GLINE"));
    let id = oper(&f, "bob").await.unwrap().id;
    assert_eq!(store(&f).await.rights(id).count(), 0);
}

/// LASTCOMM holds LASTCOM's right, as in GNUWorld: removing or adding either changes both, through one row.
#[tokio::test]
async fn lastcomm_shares_the_lastcom_right() {
    let Some(mut f) = Fixture::new("lastcomm_shares_the_lastcom_right").await else {
        return;
    };
    let id = oper(&f, "bob").await.unwrap().id;
    assert_eq!(
        texts(&mut f, 1, "REMCOMMAND bob LASTCOMM").await,
        ["Successfully removed the command from bob"]
    );
    assert!(!holds(&f, "bob", "LASTCOM"));
    assert!(!holds(&f, "bob", "LASTCOMM"));
    assert_eq!(
        texts(&mut f, 1, "REMCOMMAND bob LASTCOM").await,
        ["bob doesn't have access to LASTCOM"]
    );
    assert_eq!(store(&f).await.rights(id).count(), 1);
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND bob LASTCOM").await,
        ["Successfully added the command for bob"]
    );
    assert!(holds(&f, "bob", "LASTCOMM"));
    assert_eq!(store(&f).await.rights(id).count(), 0);
}

#[tokio::test]
async fn moduser_ua_failure_leaves_the_level() {
    let Some(mut f) = Fixture::new("moduser_ua_failure_leaves_the_level").await else {
        return;
    };
    texts(&mut f, 1, "ADDCOMMAND bob REMIGNORE").await;
    break_rights_of(&f, "DELETE", "bob").await;
    // MODUSERCommand.cc:386-437: each option is written on its own; the failed `-ua` leaves the `-uf` before it.
    assert_eq!(
        texts(&mut f, 1, "MODUSER bob -uf admin -ua").await,
        [
            "Successfully updated flags for bob.",
            "Error while updating access level for bob.",
        ]
    );
    let bob = oper(&f, "bob").await.unwrap();
    assert_eq!(bob.level, 3);
    assert_eq!(store(&f).await.rights(bob.id).count(), 1);
    assert!(holds(&f, "bob", "REMIGNORE"));
}

/// MODUSERCommand.cc:362-367: below SMT `-op` is refused, skipped with its value, and the line goes on.
#[tokio::test]
async fn moduser_needop_is_smt_only() {
    let Some(mut f) = Fixture::new("moduser_needop_is_smt_only").await else {
        return;
    };
    dave_admin(&mut f).await;
    texts(&mut f, 1, "MODUSER bob -op off").await;
    assert_eq!(
        texts(&mut f, 4, "MODUSER bob -op on -mt n").await,
        [
            "Sorry, the needop flag is required.",
            "bob will now get NOTICES"
        ]
    );
    assert!(!oper(&f, "bob").await.unwrap().need_op);
}

#[tokio::test]
async fn addcommand_bulk_goes_on_after_a_write_error() {
    let Some(mut f) = Fixture::new("addcommand_bulk_goes_on_after_a_write_error").await else {
        return;
    };
    texts(&mut f, 1, "ADDUSER erin oper").await;
    break_rights_of(&f, "INSERT", "bob").await;
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND -allopers REMIGNORE").await,
        [
            "Error while adding command for bob",
            "Successfully added the command for erin",
            "Gave REMIGNORE access to 1 users",
        ]
    );
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND bob REMIGNORE").await,
        ["Error while adding command for bob"]
    );
    let bob = oper(&f, "bob").await.unwrap().id;
    assert_eq!(store(&f).await.rights(bob).count(), 0);
}

#[tokio::test]
async fn addcommand_and_remcommand_reach_the_gate() {
    let Some(mut f) = Fixture::new("addcommand_and_remcommand_reach_the_gate").await else {
        return;
    };
    assert!(!holds(&f, "bob", "REMIGNORE"));
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND bob remignore").await,
        ["Successfully added the command for bob"]
    );
    assert!(holds(&f, "bob", "REMIGNORE"));
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND bob REMIGNORE").await,
        ["bob already has access to 'REMIGNORE'"]
    );
    // Removing a granted command drops the grant.
    assert_eq!(
        texts(&mut f, 1, "REMCOMMAND bob REMIGNORE").await,
        ["Successfully removed the command from bob"]
    );
    assert!(!holds(&f, "bob", "REMIGNORE"));
    let id = oper(&f, "bob").await.unwrap().id;
    assert_eq!(store(&f).await.rights(id).count(), 0);
    // Removing a command of the oper's level denies it.
    assert_eq!(
        texts(&mut f, 1, "REMCOMMAND bob GLINE").await,
        ["Successfully removed the command from bob"]
    );
    assert!(!holds(&f, "bob", "GLINE"));
    assert_eq!(
        texts(&mut f, 1, "REMCOMMAND bob GLINE").await,
        ["bob doesn't have access to GLINE"]
    );
    // Adding it back drops the deny.
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND bob GLINE").await,
        ["Successfully added the command for bob"]
    );
    assert!(holds(&f, "bob", "GLINE"));
    assert_eq!(store(&f).await.rights(id).count(), 0);
}

#[tokio::test]
async fn addcommand_refusals_and_force() {
    let Some(mut f) = Fixture::new("addcommand_refusals_and_force").await else {
        return;
    };
    dave_admin(&mut f).await;
    texts(&mut f, 1, "COMMANDS -ml REMIGNORE admin").await;
    for (from, line, reply) in [
        (1, "ADDCOMMAND nobody GLINE", "I can't find oper nobody"),
        (
            1,
            "ADDCOMMAND bob NOSUCH",
            "Command 'NOSUCH' does not exist!",
        ),
        (
            1,
            "ADDCOMMAND -fr bob",
            "Usage:  ADDCOMMAND [-fr] <account|-allopers|-alladmins|-allsmts|-allcoders> <command>",
        ),
        (
            1,
            "ADDCOMMAND bob REMIGNORE",
            "The minimum level required to use this command is higher than the one the oper has, use \u{2}-fr\u{2} if you still want to add it",
        ),
        (
            4,
            "ADDCOMMAND bob REMIGNORE",
            "The minimum level required to use this command is higher than the one the oper has",
        ),
        (
            4,
            "ADDCOMMAND -fr bob REMIGNORE",
            "Only SMT+ can force the addition of a command",
        ),
        (
            4,
            "ADDCOMMAND bob COMMANDS",
            "You must have access to a command in order to add it.",
        ),
        (4, "ADDCOMMAND alice REMIGNORE", ADDCOMMAND.not_lower),
        (
            4,
            "ADDCOMMAND -allopers GLINE",
            "-allopers: This is coder level",
        ),
        (
            4,
            "ADDCOMMAND -allcoders GLINE",
            "-allcoders: This is coder level",
        ),
        (
            4,
            "REMCOMMAND -alladmins GLINE",
            "-alladmins: This is coder level",
        ),
        (
            4,
            "REMCOMMAND -allsmts GLINE",
            "-allsmts: This is coder level",
        ),
        (4, "REMCOMMAND nobody GLINE", "I can't find oper nobody"),
        (4, "REMCOMMAND bob NOSUCH", "Command NOSUCH does not exist!"),
        (4, "REMCOMMAND alice GLINE", REMCOMMAND_REFUSALS.not_lower),
        (
            1,
            "REMCOMMAND alice GLINE",
            "You can't remove your own command access!",
        ),
    ] {
        assert_eq!(texts(&mut f, from, line).await, [reply], "{line}");
    }
    let id = oper(&f, "bob").await.unwrap().id;
    assert_eq!(store(&f).await.rights(id).count(), 0);
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND -FR bob REMIGNORE").await,
        ["Successfully added the command for bob"]
    );
    assert!(holds(&f, "bob", "REMIGNORE"));
    let (_, log) = f.take_logs();
    assert!(
        log.contains(&"alice is using -fr to add 'REMIGNORE' to bob".to_owned()),
        "{log:?}"
    );
}

#[tokio::test]
async fn bulk_forms_select_by_level() {
    let Some(mut f) = Fixture::new("bulk_forms_select_by_level").await else {
        return;
    };
    dave_admin(&mut f).await;
    texts(&mut f, 1, "ADDUSER erin uhs").await;
    // bob lacks REMIGNORE, dave and alice have it by level, erin is below its minimum level.
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND -allopers REMIGNORE").await,
        [
            "Successfully added the command for bob",
            "The minimum level required to use this command is higher than the one the oper has, use \u{2}-fr\u{2} if you still want to add it",
            "Gave REMIGNORE access to 1 users",
        ]
    );
    // -allcoders removes from every oper, the CODERs (the actor included) too, as in GNUWorld.
    assert_eq!(
        texts(&mut f, 1, "REMCOMMAND -allcoders REMIGNORE").await,
        [
            "Successfully removed the command from alice",
            "Successfully removed the command from bob",
            "Successfully removed the command from dave",
            "Removed REMIGNORE access from 3 users",
        ]
    );
    for account in ["alice", "bob", "dave"] {
        assert!(!holds(&f, account, "REMIGNORE"), "{account}");
    }
    // -alladmins grants to ADMIN and up, CODERs included; -allopers removes from OPER and down.
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND -alladmins REMIGNORE").await,
        [
            "Successfully added the command for alice",
            "Successfully added the command for dave",
            "Gave REMIGNORE access to 2 users",
        ]
    );
    let alice = oper(&f, "alice").await.unwrap().id;
    assert_eq!(store(&f).await.rights(alice).count(), 0);
    assert_eq!(
        texts(&mut f, 1, "REMCOMMAND -allopers GLINE").await,
        [
            "Successfully removed the command from bob",
            "Removed GLINE access from 1 users",
        ]
    );
    assert!(holds(&f, "dave", "GLINE"));
    assert!(!holds(&f, "bob", "GLINE"));
}

/// Several bulk flags may be given: the widest decides, the others are noted. -allcoders and -allsmts include the
/// actor's own level.
#[tokio::test]
async fn addcommand_takes_several_bulk_flags() {
    let Some(mut f) = Fixture::new("addcommand_takes_several_bulk_flags").await else {
        return;
    };
    texts(&mut f, 1, "ADDUSER zed coder").await;
    texts(&mut f, 1, "ADDUSER sam smt").await;
    texts(&mut f, 1, "REMCOMMAND zed LEARNNET").await;
    texts(&mut f, 1, "REMCOMMAND sam LEARNNET").await;
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND -allcoders -allsmts LEARNNET").await,
        [
            "No need to specify -allcoders if you specified -allsmts",
            "Successfully added the command for sam",
            "Successfully added the command for zed",
            "Gave LEARNNET access to 2 users",
        ]
    );
    assert_eq!(
        texts(
            &mut f,
            1,
            "ADDCOMMAND -fr -allsmts -allopers -alladmins NOMODE"
        )
        .await,
        [
            "No need to specify -alladmins if you specified -allopers",
            "No need to specify -allsmts if you specified -allopers",
            "Successfully added the command for bob",
            "Gave NOMODE access to 1 users",
        ]
    );
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND -allopers").await,
        ["Usage:  ADDCOMMAND [-fr] <account|-allopers|-alladmins|-allsmts|-allcoders> <command>"]
    );
}

/// A CODER may hand out a command it was denied itself; REMCOMMAND keeps ADDCOMMAND with every CODER.
#[tokio::test]
async fn coders_and_addcommand() {
    let Some(mut f) = Fixture::new("coders_and_addcommand").await else {
        return;
    };
    texts(&mut f, 1, "ADDUSER zed coder").await;
    texts(&mut f, 1, "REMCOMMAND zed GLINE").await;
    // zed has no client; alice acts on its behalf below by being denied too.
    texts(&mut f, 1, "REMCOMMAND -allcoders SAY").await;
    assert!(!holds(&f, "alice", "SAY"));
    assert_eq!(
        texts(&mut f, 1, "ADDCOMMAND zed SAY").await,
        ["Successfully added the command for zed"]
    );
    let guard = "You can't remove the ADDCOMMAND command from a coder.";
    assert_eq!(texts(&mut f, 1, "REMCOMMAND zed ADDCOMMAND").await, [guard]);
    texts(&mut f, 1, "ADDCOMMAND bob ADDCOMMAND").await;
    assert_eq!(
        texts(&mut f, 1, "REMCOMMAND -allcoders ADDCOMMAND").await,
        [
            guard,
            "Successfully removed the command from bob",
            "Removed ADDCOMMAND access from 1 users",
        ]
    );
    assert!(holds(&f, "alice", "ADDCOMMAND") && holds(&f, "zed", "ADDCOMMAND"));
}

#[tokio::test]
async fn suspend_blocks_and_unsuspend_restores() {
    let Some(mut f) = Fixture::new("suspend_blocks_and_unsuspend_restores").await else {
        return;
    };
    // bob is no IRC operator: let him reach the suspension check.
    texts(&mut f, 1, "MODUSER bob -op off").await;
    assert_eq!(
        texts(&mut f, 1, "SUSPEND bob 1h  too  many glines").await,
        ["bob has been suspended"]
    );
    let bob = oper(&f, "bob").await.unwrap();
    // SUSPENDCommand.cc:100, 126: OPER level unless `-l`; the reason's words joined by single spaces.
    assert_eq!(bob.suspend_reason.as_deref(), Some("too many glines"));
    assert_eq!(bob.suspended_by.as_deref(), Some("alice"));
    assert_eq!(bob.suspend_level, Some(2));
    let until = bob.suspended_until.unwrap();
    let expected = i64::try_from(rustworld_util::time::now_unix_ms()).unwrap() + 3_600_000;
    assert!((expected - until).abs() < 60_000, "{until}");
    // ccontrol.cc:822-824: told only to a service.
    assert!(texts(&mut f, 2, "HELP").await.is_empty());
    assert_eq!(
        texts(&mut f, 1, "SUSPEND bob 1h again").await,
        ["bob is already suspended"]
    );
    assert_eq!(
        texts(&mut f, 1, "UNSUSPEND bob").await,
        ["bob has been unsuspended"]
    );
    assert_ne!(texts(&mut f, 2, "HELP").await, ["Sorry, you are suspended"]);
    let bob = oper(&f, "bob").await.unwrap();
    assert_eq!(
        (
            bob.suspended_until,
            bob.suspend_level,
            bob.suspended_by,
            bob.suspend_reason
        ),
        (None, None, None, None)
    );
    assert_eq!(
        texts(&mut f, 1, "UNSUSPEND bob").await,
        ["bob is not suspended"]
    );
}

#[tokio::test]
async fn suspend_refusals_and_levels() {
    let Some(mut f) = Fixture::new("suspend_refusals_and_levels").await else {
        return;
    };
    dave_admin(&mut f).await;
    for (from, line, reply) in [
        (4, "SUSPEND nobody 1h x", "nobody isn't on my access list"),
        (4, "SUSPEND alice 1h x", SUSPEND.not_lower),
        (4, "SUSPEND bob 1x x", "Invalid duration!"),
        (4, "SUSPEND bob 0 x", "Invalid duration!"),
        (
            4,
            "SUSPEND bob 1h -l god x",
            "Invalid suspend level must be OPER, ADMIN, SMT or CODER",
        ),
        (
            4,
            "SUSPEND bob 1h -l uhs x",
            "Invalid suspend level must be OPER, ADMIN, SMT or CODER",
        ),
        (
            4,
            "SUSPEND bob 1h -l smt x",
            "You can't suspend at a level higher than your own!",
        ),
        (
            4,
            "SUSPEND bob 1h -l admin",
            "Usage:  SUSPEND <account> <duration> [-l level] <reason>",
        ),
        (
            4,
            "SUSPEND bob 1h",
            "Usage:  SUSPEND <account> <duration> [-l level] <reason>",
        ),
        (4, "UNSUSPEND nobody", "nobody isn't on my access list"),
        (4, "UNSUSPEND alice", UNSUSPEND.not_lower),
    ] {
        assert_eq!(texts(&mut f, from, line).await, [reply], "{line}");
    }
    assert_eq!(oper(&f, "bob").await.unwrap().suspended_until, None);
    // A suspension at CODER level is beyond an ADMIN's reach.
    assert_eq!(
        texts(&mut f, 1, "SUSPEND bob 2d -l CODER abuse").await,
        ["bob has been suspended"]
    );
    let bob = oper(&f, "bob").await.unwrap();
    assert_eq!(bob.suspend_level, Some(5));
    assert_eq!(bob.suspend_reason.as_deref(), Some("abuse"));
    assert_eq!(
        texts(&mut f, 4, "UNSUSPEND bob").await,
        ["The suspend level is set to a higher level than yours"]
    );
    assert_eq!(
        texts(&mut f, 1, "UNSUSPEND bob").await,
        ["bob has been unsuspended"]
    );
    // At the actor's own level it may.
    texts(&mut f, 1, "SUSPEND bob 2d -l admin abuse").await;
    assert_eq!(
        texts(&mut f, 4, "UNSUSPEND bob").await,
        ["bob has been unsuspended"]
    );
    // GNUWorld checks no server here: an ADMIN suspends a lower oper of another server.
    add_server(&f).await;
    texts(&mut f, 1, "ADDUSER erin oper srv.example.net").await;
    assert_eq!(
        texts(&mut f, 4, "SUSPEND erin 1h x").await,
        ["erin has been suspended"]
    );
    assert_eq!(
        texts(&mut f, 4, "UNSUSPEND erin").await,
        ["erin has been unsuspended"]
    );
}

#[tokio::test]
async fn expire_suspensions_clears_only_expired_ones() {
    let Some(f) = Fixture::new("expire_suspensions_clears_only_expired_ones").await else {
        return;
    };
    let mut s = store(&f).await;
    for (account, until) in [("alice", 2_000), ("bob", 1_000)] {
        let patch = OperPatch {
            suspension: Some(Some(Suspension {
                until,
                level: Some(3),
                by: "x".to_owned(),
                reason: "r".to_owned(),
            })),
            ..OperPatch::default()
        };
        s.update_oper(account, &patch, "x", 0).await.unwrap();
    }
    assert!(expire_suspensions(&mut s, 999).await.is_empty());
    assert_eq!(
        expire_suspensions(&mut s, 1_000).await,
        ["[Refresh Suspend] - 1 expired"]
    );
    // Cache and database agree.
    assert_eq!(s.oper_by_account("bob").unwrap().suspended_until, None);
    let bob = oper(&f, "bob").await.unwrap();
    assert_eq!(
        (
            bob.suspended_until,
            bob.suspend_level,
            bob.suspended_by,
            bob.suspend_reason
        ),
        (None, None, None, None)
    );
    assert_eq!(
        oper(&f, "alice").await.unwrap().suspended_until,
        Some(2_000)
    );
}

#[tokio::test]
async fn listusers_lists_two_per_line() {
    let Some(mut f) = Fixture::new("listusers_lists_two_per_line").await else {
        return;
    };
    texts(&mut f, 1, "ADDUSER erin uhs").await;
    assert_eq!(
        texts(&mut f, 1, "LISTUSERS").await,
        [
            "User: alice Level: CODER,User: bob Level: OPER",
            "User: erin Level: UHS",
            "Finished listing 3 users",
        ]
    );
    // LISTUSERSCommand.cc:49-64: after a level the next word is skipped, so a second `-l` right after it is not
    // read; `-l` in upper case is no option.
    assert_eq!(
        texts(&mut f, 1, "LISTUSERS -l uhs -l CODER").await,
        ["User: erin Level: UHS", "Finished listing 1 users"]
    );
    assert_eq!(
        texts(&mut f, 1, "LISTUSERS -l uhs x -l CODER").await,
        [
            "User: alice Level: CODER,User: erin Level: UHS",
            "Finished listing 2 users",
        ]
    );
    assert_eq!(
        texts(&mut f, 1, "LISTUSERS -L uhs").await.last().unwrap(),
        "Finished listing 3 users"
    );
    assert_eq!(
        texts(&mut f, 1, "LISTUSERS -l smt").await,
        ["Finished listing 0 users"]
    );
    assert_eq!(
        texts(&mut f, 1, "LISTUSERS -l").await,
        ["-l option must get the level of the oper to show"]
    );
    // LISTUSERSCommand.cc:57-60 prints the word after the bad level (empty at the end).
    assert_eq!(
        texts(&mut f, 1, "LISTUSERS -l god").await,
        ["invalid oper level , valid options are: coder/smt/admin/oper/uhs"]
    );
    assert_eq!(
        texts(&mut f, 1, "LISTUSERS -l god next").await,
        ["invalid oper level next, valid options are: coder/smt/admin/oper/uhs"]
    );
}
