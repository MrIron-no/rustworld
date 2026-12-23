//! HELP, SHOWCOMMANDS and SHOWIGNORE word for word, against GNUWorld's loaded translations and help.

use super::info::{LEVEL_0, LEVEL_OPER, NO_HELP};
use crate::testkit::{ALICE, BOB, module, module_with_db, notices_to, send, sent};

/// HELPCommand.cc 41-44, 47-54: no topic is HELP; the help is sent a line at a time (the help texts hold line breaks).
#[tokio::test]
async fn help_without_a_topic_is_help_help() {
    let Some((mut m, ctx, log, net, _db)) = module_with_db("help_help", "").await else {
        return;
    };
    send(&mut m, &ctx, &net, ALICE, "help", 100).await;
    assert_eq!(
        notices_to(&log, ALICE).await,
        [
            "/msg X help <command>",
            "Displays help information on a given command.",
            "To find out what commands are available to you on a given channel, try /msg X showcommands <channel>",
        ]
    );
}

/// The topic is the rest of the line, upper case (41); a SET option is found without SET (getHelpMessage 2029-2037).
#[tokio::test]
async fn help_by_topic_in_any_case_and_set_options() {
    let Some((mut m, ctx, log, net, _db)) = module_with_db("help_topics", "").await else {
        return;
    };
    send(&mut m, &ctx, &net, ALICE, "HELP showcommands", 100).await;
    assert_eq!(
        notices_to(&log, ALICE).await,
        [
            "/msg X showcommands <#channel>",
            "Shows the commands available to you for a given channel."
        ]
    );
    let set_autotopic: Vec<String> = m
        .texts()
        .help(None, "SET AUTOTOPIC")
        .split('\n')
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    assert!(!set_autotopic.is_empty());
    send(&mut m, &ctx, &net, ALICE, "help autotopic", 100).await;
    assert_eq!(notices_to(&log, ALICE).await, set_autotopic);
    send(&mut m, &ctx, &net, ALICE, "help   set    autotopic", 100).await;
    assert_eq!(notices_to(&log, ALICE).await, set_autotopic);
}

/// No such topic: English has no INDEX, so GNUWorld's last answer (52-58).
#[tokio::test]
async fn help_on_an_unknown_topic() {
    let Some((mut m, ctx, log, net, _db)) = module_with_db("help_unknown", "").await else {
        return;
    };
    send(&mut m, &ctx, &net, ALICE, "HELP NOSUCHTHING", 100).await;
    assert_eq!(
        notices_to(&log, ALICE).await,
        ["There is no help available for that topic."]
    );
    assert_eq!(NO_HELP, "There is no help available for that topic.");
}

/// Without a database (no help loaded) HELP still answers. A landed command costs its own points (HELP 4, SHOWIGNORE
/// 3; cservice.cc 838-843), not the unknown command's 3.
#[tokio::test]
async fn help_with_no_texts_and_the_points_of_landed_commands() {
    let (mut m, ctx, log, net) = module("");
    send(&mut m, &ctx, &net, ALICE, "HELP", 100).await;
    assert_eq!(notices_to(&log, ALICE).await, [NO_HELP]);
    assert_eq!(m.flood().client(ALICE).points, 4);
    send(&mut m, &ctx, &net, ALICE, "SHOWIGNORE", 100).await;
    assert_eq!(notices_to(&log, ALICE).await, ["Ignore list is empty"]);
    assert_eq!(m.flood().client(ALICE).points, 7);
}

/// SHOWCOMMANDSCommand.cc 49-56, 60-82: the level-0 line (without the commands not ported), and the operators' line to
/// an operator; with a channel too, since nobody is logged in.
#[tokio::test]
async fn showcommands_level_zero_view() {
    let (mut m, ctx, log, net) = module("");
    assert_eq!(
        LEVEL_0,
        "\u{2}Level    0\u{2}: access chaninfo info help* lbanlist login newpass showcommands showignore \
         verify suspendme"
    );
    for dropped in [
        "motd", "note", "operjoin", "operpart", "random", "search", "quote", " w ",
    ] {
        assert!(!LEVEL_0.contains(dropped), "{dropped}");
    }
    send(&mut m, &ctx, &net, ALICE, "SHOWCOMMANDS", 100).await;
    assert_eq!(notices_to(&log, ALICE).await, [LEVEL_0]);
    send(&mut m, &ctx, &net, ALICE, "showcommands #chan", 100).await;
    assert_eq!(notices_to(&log, ALICE).await, [LEVEL_0]);
    send(&mut m, &ctx, &net, BOB, "SHOWCOMMANDS", 100).await;
    assert_eq!(notices_to(&log, BOB).await, [LEVEL_0, LEVEL_OPER]);
    assert_eq!(LEVEL_OPER, "\u{2}Level Oper\u{2}: ");
}

/// SHOWIGNORECommand.cc 42-46: no ignores.
#[tokio::test]
async fn showignore_with_no_ignores() {
    let Some((mut m, ctx, log, net, _db)) = module_with_db("showignore_empty", "").await else {
        return;
    };
    send(&mut m, &ctx, &net, ALICE, "SHOWIGNORE", 100).await;
    assert_eq!(notices_to(&log, ALICE).await, ["Ignore list is empty"]);
}

/// SHOWIGNORECommand.cc 48-61: the list, each ignore with `((expires - now) / 60) % 60` minutes.
#[tokio::test]
async fn showignore_lists_the_ignored_clients() {
    let Some((mut m, ctx, log, net, _db)) = module_with_db("showignore_list", "").await else {
        return;
    };
    // Alice floods at 100 and is ignored until 3700.
    for _ in 0..12 {
        send(&mut m, &ctx, &net, ALICE, "FOO", 100).await;
    }
    // The notice to alice and the relay line (FLOOD_MESSAGES is 1).
    assert_eq!(sent(&log).await.len(), 2);
    // 3600 s left: 60 minutes, which GNUWorld shows as 0; at 1300, 2400 s: 40.
    send(&mut m, &ctx, &net, BOB, "SHOWIGNORE", 100).await;
    send(&mut m, &ctx, &net, BOB, "showignore", 1300).await;
    assert_eq!(
        notices_to(&log, BOB).await,
        [
            "Ignore list:",
            "*!~*@host.example for 0 minutes",
            "-- End of Ignore List",
            "Ignore list:",
            "*!~*@host.example for 40 minutes",
            "-- End of Ignore List",
        ]
    );
}

/// MOTD is not ported (D19): an unknown command, no answer.
#[tokio::test]
async fn motd_gets_no_answer() {
    let (mut m, ctx, log, net) = module("");
    send(&mut m, &ctx, &net, ALICE, "MOTD", 100).await;
    assert!(notices_to(&log, ALICE).await.is_empty());
    assert_eq!(m.flood().client(ALICE).points, 3);
}

/// HELP for a client whose language is French (none is logged in until phase 2, so the request is made here): its own
/// help when French has the topic; English's when French lacks it (the fixed fallback, P2; GNUWorld would give French's
/// INDEX, which the shipped data lacks, then English's topic: the same text here).
#[tokio::test]
async fn help_for_a_french_client() {
    let Some((mut m, ctx, log, net, db)) = module_with_db("help_french", "").await else {
        return;
    };
    let french = m.texts().help(Some(2), "SHOWIGNORE");
    let english = m.texts().help(None, "SHOWIGNORE");
    assert_ne!(french, english);
    let request = |words: Vec<&'static str>| crate::dispatch::Request {
        from: ALICE,
        nick_user_host: "alice!~al@host.example".to_owned(),
        is_oper: false,
        language: Some(2),
        words,
        command: crate::dispatch::lookup("HELP", false).unwrap(),
        now: 100,
        now_db: 100,
    };
    let lines = |t: &str| crate::dispatch::notice_lines(t, crate::dispatch::NOTICE_ROOM);
    assert!(super::info::help(
        &mut m,
        &ctx,
        &net,
        &request(vec!["HELP", "showignore"])
    ));
    assert_eq!(notices_to(&log, ALICE).await, lines(&french));
    sqlx::query("DELETE FROM help WHERE language_id = 2 AND topic = 'SHOWIGNORE'")
        .execute(&db.pool)
        .await
        .unwrap();
    m.store.as_mut().unwrap().reload_texts().await.unwrap();
    assert!(super::info::help(
        &mut m,
        &ctx,
        &net,
        &request(vec!["HELP", "showignore"])
    ));
    assert_eq!(notices_to(&log, ALICE).await, lines(&english));
}

/// A command from a logged-in client is answered in its user's language (`getResponse(theUser, …)` and
/// `getHelpMessage(theUser, …)`, cservice.cc 2021-2101): alice bound to a user of language 2 (French) gets French help.
#[tokio::test]
async fn a_logged_in_client_is_answered_in_its_language() {
    let Some((mut m, ctx, log, net, _db)) = module_with_db("help_language", "").await else {
        return;
    };
    let user = crate::cache::records::User {
        id: 7,
        user_name: "alice".into(),
        language_id: 2,
        ..Default::default()
    };
    let row = crate::cache::Row::User(user);
    m.cache.apply(&row.key(), Some(row));
    assert!(m.cache.bind(ALICE, 7, 100));
    send(&mut m, &ctx, &net, ALICE, "help", 100).await;
    let first = notices_to(&log, ALICE).await.remove(0);
    assert_eq!(first, "/msg X help <commande>");
}
