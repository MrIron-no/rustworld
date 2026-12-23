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
    assert!(super::info::help(&mut m, &ctx, &net, &request(vec!["HELP", "showignore"])).await);
    assert_eq!(notices_to(&log, ALICE).await, lines(&french));
    sqlx::query("DELETE FROM help WHERE language_id = 2 AND topic = 'SHOWIGNORE'")
        .execute(&db.pool)
        .await
        .unwrap();
    m.store.as_mut().unwrap().reload_texts().await.unwrap();
    assert!(super::info::help(&mut m, &ctx, &net, &request(vec!["HELP", "showignore"])).await);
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

/// SHOWCOMMANDS per channel (SHOWCOMMANDSCommand.cc 84-143) at each level that changes the view, as user `v` with
/// a level on #cs-a: GNUWorld's lines from the highest down (the `+` on 450 from 500, on 50 from 200, on 1 from 200
/// or for an admin or an IRC operator; PANIC at exactly 42), the admin line from admin level 1, then the level-0
/// line (without MOTD, D19) and the operators' line.
#[tokio::test]
async fn showcommands_per_level() {
    use crate::testkit::{ADMIN_IPR, CAROL, answer, module_started, user_id};
    let setup = format!(
        "{ADMIN_IPR} INSERT INTO users (user_name, password, language_id, last_updated) VALUES ('v', '', 1, 0); \
         INSERT INTO levels (channel_id, user_id, access, added, last_modif, last_updated) \
         SELECT c.id, u.id, 0, 0, 0, 0 FROM channels c, users u WHERE c.name IN ('#cs-a', '*') AND u.user_name = 'v'; \
         INSERT INTO ip_restrict (user_id, added, added_by, type, value, last_updated, last_used, expiry, description) \
         SELECT id, 1, 1, 1, '0.0.0.0/0', 1, 0, 0, 'test' FROM users WHERE user_name = 'v';"
    );
    let Some((mut m, ctx, log, net, _db)) = module_started("showcommands_levels", "", &setup).await
    else {
        return;
    };
    let v = user_id(&m, "v");
    assert!(m.cache.bind(CAROL, v, 1));
    let chan = m.cache.channel_by_name("#cs-a").unwrap().record.id;
    let star = m.cache.channel_by_name("*").unwrap().record.id;
    let b = |s: &str| s.replace('|', "\u{2}");
    let l1000 = b("|Level 1000|: anything");
    let l900 = b("|Level  900|: shutdown rehash");
    let l800 = b("|Level  800|: say servnotice");
    let l750 = b("|Level  750|: register purge removeall");
    let l600 = b("|Level  600|: remignore addcomment scanhost scanuname scanemail");
    let l500 = b("|Level  500|: part");
    let l450 = |p: &str| b(&format!("|Level  450|: join set{p}*"));
    let l400 = b("|Level  400|: adduser clearmode* modinfo+ remuser");
    let l100 = b("|Level  100|: op deop mode invite suspend unsuspend");
    let l75 = b("|Level   75|: ban* unban*");
    let l50 = |p: &str| b(&format!("|Level   50|: kick{p} topic"));
    let l42 = b("|Level   42|: PANIC");
    let l25 = b("|Level   25|: voice devoice");
    let l1 = |p: &str| b(&format!("|Level    1|: banlist status{p}"));
    let top = |from: usize| -> Vec<String> {
        let all = [
            l1000.clone(),
            l900.clone(),
            l800.clone(),
            l750.clone(),
            l600.clone(),
            l500.clone(),
            l450("+"),
            l400.clone(),
            l100.clone(),
            l75.clone(),
            l50("+"),
            l25.clone(),
            l1("+"),
        ];
        all[from..].to_vec()
    };
    let cases: Vec<(i32, Vec<String>)> = vec![
        (0, vec![]),
        (1, vec![l1("")]),
        (25, vec![l25.clone(), l1("")]),
        (42, vec![l42.clone(), l25.clone(), l1("")]),
        (50, vec![l50(""), l25.clone(), l1("")]),
        (75, vec![l75.clone(), l50(""), l25.clone(), l1("")]),
        (
            100,
            vec![l100.clone(), l75.clone(), l50(""), l25.clone(), l1("")],
        ),
        (200, top(8)),
        (400, top(7)),
        (450, [vec![l450("")], top(7)].concat()),
        (500, top(5)),
        (600, top(4)),
        (750, top(3)),
        (800, top(2)),
        (900, top(1)),
        (1000, top(0)),
    ];
    for (level, mut want) in cases {
        m.cache.level_mut(v, chan).unwrap().record.access = level;
        want.push(LEVEL_0.to_owned());
        assert_eq!(
            answer(&mut m, &ctx, &log, &net, CAROL, "SHOWCOMMANDS #cs-a").await,
            want,
            "level {level}"
        );
    }
    m.cache.level_mut(v, chan).unwrap().record.access = 1;
    m.cache.level_mut(v, star).unwrap().record.access = 1;
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, CAROL, "SHOWCOMMANDS #cs-a").await,
        [
            l1("+"),
            b("|Level    *|: force unforce stats"),
            LEVEL_0.to_owned()
        ]
    );
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, CAROL, "SHOWCOMMANDS #nope").await,
        ["The channel #nope doesn't appear to be registered"]
    );
    // An IRC operator gets the `+` on the level-1 line and the operators' line.
    m.cache.level_mut(v, star).unwrap().record.access = 0;
    assert!(m.cache.bind(BOB, v, 1));
    assert_eq!(
        answer(&mut m, &ctx, &log, &net, BOB, "SHOWCOMMANDS #cs-a").await,
        [l1("+"), LEVEL_0.to_owned(), LEVEL_OPER.to_owned()]
    );
}
