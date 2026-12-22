//! SPAM: the dispatch to its objects, the abbreviations, the levels, the quoted words, the audit, and the engine
//! seeing every change at once (`SC` = SPAMCommand.cc). The objects' verbs are in `spam_*`.

use rustworld_core::NetEvent;

use super::{Fixture, msg};
use crate::store::NewUser;

/// The fixture after `Ready`, with hank (8, an IRC operator) added as a user at 100; its console emptied.
pub(super) async fn spam_fixture(test: &str) -> Option<Fixture> {
    let mut f = Fixture::new(test).await?;
    f.module_mut()
        .store
        .as_mut()
        .unwrap()
        .add_user(&NewUser {
            account: "hank".to_owned(),
            account_id: 8,
            access: 100,
            by: "test".to_owned(),
            at: 1_700_000_000_000,
        })
        .await
        .unwrap();
    f.deliver(NetEvent::Ready).await;
    f.console().await;
    f.sent();
    Some(f)
}

/// Sends each command as alice (1000); each must be answered, and not with a refusal.
pub(super) async fn run(f: &mut Fixture, commands: &[&str]) {
    for c in commands {
        let reply = f.send(1, c).await;
        assert!(!reply.is_empty(), "{c}");
        assert!(
            !reply.iter().any(|l| l.starts_with("Usage")
                || l.starts_with("Failed")
                || l.contains("not found")
                || l.starts_with("Unknown")
                || l.starts_with("Invalid")),
            "{c}: {reply:?}"
        );
    }
}

/// dave (4, no IRC operator) says `text` to the pseudo-user: a PRIVMSG the engine checks (dronescan.cc 592-594).
pub(super) async fn dave_says(f: &mut Fixture, text: &str) -> Vec<String> {
    f.deliver(NetEvent::Message(msg(4, text))).await;
    f.console()
        .await
        .into_iter()
        .filter_map(|l| {
            l.strip_prefix("[W] ")
                .filter(|t| t.starts_with("[S] "))
                .map(str::to_owned)
        })
        .collect()
}

/// SC 2351-2394: SPAM alone is the usage; an unknown object GNUWorld's object usage; each object without a verb its
/// usage.
#[tokio::test]
async fn spam_answers_its_usage_and_its_objects_usages() {
    let Some(mut f) = spam_fixture("spam_answers_its_usage_and_its_objects_usages").await else {
        return;
    };
    assert_eq!(
        f.send(1, "SPAM").await,
        ["SYNTAX: SPAM <EVENT|RULE|ACTION|EXCLUSION|SPYCLIENT|CHAN> <verb> ..."]
    );
    let objects =
        ["Usage: SPAM <EVENT(E)|RULE(R)|ACTION(A)|EXCLUSION(EX)|SPYCLIENT(S)|CHAN(C)> <verb> ..."];
    for line in ["SPAM bogus LIST", "SPAM SPYCLIENTS LIST"] {
        assert_eq!(f.send(1, line).await, objects, "{line}");
    }
    for (line, usage) in [
        (
            "SPAM EVENT",
            "Usage: SPAM EVENT <ADD(A)|DEL(D)|LIST(L)|SHOW|SET> ...",
        ),
        (
            "SPAM r",
            "Usage: SPAM RULE <ADD(A)|DEL(D)|LIST(L)|SHOW|SET|ADDEVENT(AE)|REMEVENT(RE)|ADDACTION(AA)|REMACTION(RA)|\
             ADDCHAN(AC)|REMCHAN(RC)> ...",
        ),
        (
            "SPAM A",
            "Usage: SPAM ACTION <ADD(A)|DEL(D)|LIST(L)|SET(S)> ...",
        ),
        (
            "SPAM ex",
            "Usage: SPAM EXCLUSION <ADD(A)|DEL(D)|LIST(L)|SET(S)> ...",
        ),
        (
            "SPAM CHAN",
            "Usage: SPAM CHAN <ADD(A)|DEL|LIST(L)|SHOW|SET|ENABLE(E)|DISABLE|ADDSPY(AS)|REMSPY(RS)> ...",
        ),
        (
            "SPAM s",
            "Usage: SPAM SPYCLIENT <ADD(A)|DEL|LIST(L)|SHOW|SET|ENABLE(E)|DISABLE> ...",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [usage], "{line}");
    }
}

/// The objects and verbs by their abbreviations, in any case (SC 2363-2386 and each handler's verbs).
#[tokio::test]
async fn objects_and_verbs_take_their_abbreviations() {
    let Some(mut f) = spam_fixture("objects_and_verbs_take_their_abbreviations").await else {
        return;
    };
    for (line, reply) in [
        ("spam e l", "No spam events defined."),
        ("SPAM EVENT LIST", "No spam events defined."),
        ("SPAM R L", "No spam rules defined."),
        ("SPAM a list", "No spam actions defined."),
        ("SPAM EX L", "No spam exclusions defined."),
        ("SPAM c L", "No monitored channels defined."),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    run(
        &mut f,
        &[
            "SPAM A A g GLINE",
            "SPAM R A r 5",
            r#"SPAM E A e TEXT chan "x" 1 60"#,
            "SPAM R AE r e",
            "SPAM R AA r g",
            "SPAM R AC r #c",
            "SPAM EX A NICK x*",
            "SPAM C A #c",
        ],
    )
    .await;
    for (line, reply) in [
        ("SPAM A S g delay 2", "Action 1: delay set to '2'."),
        ("SPAM EX S 1 value y*", "Exclusion 1: value set to 'y*'."),
        ("SPAM R RC r #c", "Channel '#c' removed from rule 'r'."),
        ("SPAM R RA r g", "Action 'g' unlinked from rule 'r'."),
        ("SPAM R RE r e", "Event 'e' unlinked from rule 'r'."),
        ("SPAM EX D 1", "Exclusion 1 deleted."),
        ("SPAM E D e", "Spam event 'e' deleted."),
        ("SPAM R D r", "Spam rule 'r' deleted."),
        ("SPAM A D g", "Spam action 'g' deleted."),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    // SC 62-71: where SHOW and SET collide, neither is shortened (EVENT, RULE, CHAN), nor CHAN's DEL.
    assert_eq!(
        f.send(1, "SPAM E S e").await,
        ["Unknown verb 'S'. Use ADD(A), DEL(D), LIST(L), SHOW, SET."]
    );
    assert_eq!(
        f.send(1, "SPAM C D #c").await,
        [
            "Unknown verb 'D'. Use ADD(A), DEL, LIST(L), SHOW, SET, ENABLE(E), DISABLE, ADDSPY(AS), REMSPY(RS)."
        ]
    );
}

/// levels.h spam_read 300, spam_write 750, checked per verb (SC 111-118): below them "Access denied."; an unknown
/// verb or object is answered whatever the level.
#[tokio::test]
async fn reads_need_300_and_writes_750() {
    let Some(mut f) = spam_fixture("reads_need_300_and_writes_750").await else {
        return;
    };
    let denied = ["Access denied."];
    // hank (100): no read.
    for line in [
        "SPAM E L",
        "SPAM E SHOW x",
        "SPAM R L",
        "SPAM R SHOW x",
        "SPAM A L",
        "SPAM EX L",
        "SPAM C L",
        "SPAM C SHOW #x",
        "SPAM S L",
        "SPAM S SHOW x",
    ] {
        assert_eq!(f.send(8, line).await, denied, "{line}");
    }
    assert_eq!(
        f.send(8, "SPAM A SHOW x").await,
        ["Unknown verb 'SHOW'. Use ADD(A), DEL(D), LIST(L), SET(S)."]
    );
    // carol (300): reads, no writes; the access check comes before the words are counted.
    assert_eq!(f.send(3, "SPAM E L").await, ["No spam events defined."]);
    for line in [
        "SPAM E A",
        "SPAM E D",
        "SPAM E SET",
        "SPAM R A",
        "SPAM R D",
        "SPAM R SET",
        "SPAM R AE",
        "SPAM R RE",
        "SPAM R AA",
        "SPAM R RA",
        "SPAM R AC",
        "SPAM R RC",
        "SPAM A A",
        "SPAM A D",
        "SPAM A S",
        "SPAM EX A",
        "SPAM EX D",
        "SPAM EX S",
        "SPAM C A",
        "SPAM C DEL",
        "SPAM C SET",
        "SPAM C E",
        "SPAM C DISABLE",
        "SPAM C AS",
        "SPAM C RS",
        "SPAM S A",
        "SPAM S DEL",
        "SPAM S E",
        "SPAM S DISABLE",
        "SPAM S SET",
    ] {
        assert_eq!(f.send(3, line).await, denied, "{line}");
    }
    // bob (750) writes.
    assert_eq!(
        f.send(2, "SPAM A A g KILL").await,
        ["Spam action 'g' added with ID 1."]
    );
}

/// The words of a SPAM command are GNUWorld's quoted ones (StringTokenizer respectQuotes, SC 2354): a quoted run
/// keeps its spaces and `\"`.
#[tokio::test]
async fn quoted_words_keep_their_spaces_and_quotes() {
    let Some(mut f) = spam_fixture("quoted_words_keep_their_spaces_and_quotes").await else {
        return;
    };
    run(
        &mut f,
        &[r#"SPAM ACTION ADD g GLINE 600 "Spam: say \"no\" to it" 0"#],
    )
    .await;
    let a = &f.store().spam().actions[0];
    assert_eq!(a.reason.as_deref(), Some(r#"Spam: say "no" to it"#));
    assert_eq!(a.duration, Some(600));
    assert_eq!(
        f.send(1, r#"SPAM A SET g reason "two  spaces""#).await,
        ["Action 1: reason set to 'two  spaces'."]
    );
}

/// A SPAM command is audited and logged by the dispatch, as every command.
#[tokio::test]
async fn spam_commands_are_audited() {
    let Some(mut f) = spam_fixture("spam_commands_are_audited").await else {
        return;
    };
    f.take_logs();
    run(&mut f, &["SPAM RULE ADD r 5"]).await;
    let (audit, log) = f.take_logs();
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0]["command"], "SPAM");
    assert_eq!(audit[0]["args"], "RULE ADD r 5");
    assert_eq!(audit[0]["actor_account"], "alice");
    assert!(
        log.contains(&"alice (alice) SPAM RULE ADD r 5".to_owned()),
        "{log:?}"
    );
}

/// Each write reaches the engine at once (GNUWorld's engine reads the objects the command changed): a rule fires
/// once linked, stops when disabled, an exclusion skips, and a deleted event scores nothing.
#[tokio::test]
async fn the_engine_sees_each_change_at_once() {
    let Some(mut f) = spam_fixture("the_engine_sees_each_change_at_once").await else {
        return;
    };
    run(
        &mut f,
        &[
            r#"SPAM EVENT ADD buy TEXT privmsg "buy now" 5 60"#,
            "SPAM RULE ADD r 5",
        ],
    )
    .await;
    assert!(dave_says(&mut f, "buy now").await.is_empty());
    run(&mut f, &["SPAM RULE ADDEVENT r buy"]).await;
    let fired = dave_says(&mut f, "please buy now").await;
    assert_eq!(fired.len(), 1, "{fired:?}");
    assert!(
        fired[0].starts_with("[S] r: dave!d@d.example 10.0.0.4 in (no channel) by "),
        "{fired:?}"
    );
    assert!(
        fired[0].ends_with(r#"-> report only - "please buy now""#),
        "{fired:?}"
    );
    run(&mut f, &["SPAM RULE SET r enabled 0"]).await;
    assert!(dave_says(&mut f, "buy now").await.is_empty());
    run(
        &mut f,
        &["SPAM RULE SET r enabled 1", "SPAM EXCLUSION ADD NICK dav*"],
    )
    .await;
    assert!(dave_says(&mut f, "buy now").await.is_empty());
    run(&mut f, &["SPAM EXCLUSION DEL 1"]).await;
    assert_eq!(dave_says(&mut f, "buy now").await.len(), 1);
    run(&mut f, &["SPAM EVENT SET buy param sell"]).await;
    assert!(dave_says(&mut f, "buy now").await.is_empty());
    assert_eq!(dave_says(&mut f, "sell").await.len(), 1);
    run(&mut f, &["SPAM EVENT DEL buy"]).await;
    assert!(dave_says(&mut f, "sell").await.is_empty());
}

/// A write keeps the repeat tracking (GNUWorld's relinkSpamGraph clears nothing), where REHASH forgets it
/// (dronescan.cc 2369).
#[tokio::test]
async fn a_write_keeps_the_repeats_and_rehash_forgets_them() {
    let Some(mut f) = spam_fixture("a_write_keeps_the_repeats_and_rehash_forgets_them").await
    else {
        return;
    };
    run(
        &mut f,
        &[
            "SPAM EVENT ADD rep TEXT_REPEAT privmsg . 5 60 -repeat_count 2",
            "SPAM RULE ADD r 5",
            "SPAM RULE ADDEVENT r rep",
        ],
    )
    .await;
    assert!(dave_says(&mut f, "same").await.is_empty());
    run(&mut f, &["SPAM ACTION ADD k KILL"]).await;
    assert_eq!(dave_says(&mut f, "same").await.len(), 1);
    assert!(dave_says(&mut f, "again").await.is_empty());
    assert_eq!(
        f.send(1, "REHASH").await,
        ["Reloading all caches from the database...", "Done."]
    );
    assert!(dave_says(&mut f, "again").await.is_empty());
}

/// A write logs the warnings for what it touched only: a threshold of 0 or less on the rule written, a pattern that
/// does not compile in the event written. The full sweep is the load's and REHASH's.
#[tokio::test]
async fn a_write_warns_only_about_what_it_touched() {
    let Some(mut f) = spam_fixture("a_write_warns_only_about_what_it_touched").await else {
        return;
    };
    let warnings = |f: &Fixture| -> Vec<String> {
        f.take_logs()
            .1
            .into_iter()
            .filter(|l| l.starts_with("spam "))
            .collect()
    };
    sqlx::raw_sql(
        "INSERT INTO dronescan.spam_events (name, event_type, param, target) VALUES ('bad', 'TEXT', 'a(', 1)",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    run(&mut f, &["SPAM RULE ADD zero 0"]).await;
    assert_eq!(
        warnings(&f),
        [
            "spam rule zero has threshold 0: it fires on every text in its scope, whether anything matched or not"
        ]
    );
    run(&mut f, &["REHASH"]).await;
    assert_eq!(warnings(&f).len(), 2, "the sweep warns about both");
    run(&mut f, &["SPAM ACTION ADD k KILL", "SPAM RULE ADD one 1"]).await;
    assert!(warnings(&f).is_empty());
    run(&mut f, &["SPAM EVENT SET bad points 2"]).await;
    let w = warnings(&f);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(
        w[0].starts_with("spam event bad: param does not compile"),
        "{w:?}"
    );
    run(&mut f, &["SPAM RULE SET zero threshold 1"]).await;
    assert!(warnings(&f).is_empty());
}

/// Ledger P51 (plan decision 6): `modified_by` holds the account of who last wrote the row, where GNUWorld's commands
/// write NULL (`setModifiedBy(0)`, e.g. SC 591, 737).
#[tokio::test]
async fn modified_by_holds_the_writers_account() {
    let Some(mut f) = spam_fixture("modified_by_holds_the_writers_account").await else {
        return;
    };
    run(
        &mut f,
        &[
            "SPAM EVENT ADD e TEXT chan x 1 60",
            "SPAM RULE ADD r 5",
            "SPAM ACTION ADD a KILL",
            "SPAM EXCLUSION ADD NICK x*",
            "SPAM CHAN ADD #c",
        ],
    )
    .await;
    let by = |f: &Fixture| {
        let pool = f.pool.clone();
        async move {
            let mut out = Vec::new();
            for table in [
                "spam_events",
                "spam_rules",
                "spam_actions",
                "spam_exclusions",
                "monitored_channels",
            ] {
                let (who,): (Option<String>,) =
                    sqlx::query_as(&format!("SELECT modified_by FROM dronescan.{table}"))
                        .fetch_one(&pool)
                        .await
                        .unwrap();
                out.push(who.unwrap_or_default());
            }
            out
        }
    };
    assert_eq!(by(&f).await, ["alice"; 5]);
    for line in [
        "SPAM EVENT SET e points 2",
        "SPAM RULE SET r threshold 2",
        "SPAM ACTION SET a delay 2",
        "SPAM EXCLUSION SET 1 value y*",
        "SPAM CHAN SET #c forcejoin 1",
    ] {
        assert_eq!(f.send(2, line).await.len(), 1, "{line}");
    }
    assert_eq!(by(&f).await, ["bob"; 5]);
}
