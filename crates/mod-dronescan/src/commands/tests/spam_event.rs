//! SPAM EVENT: LIST, SHOW, ADD, DEL and every field of SET, with GNUWorld's texts (`SC` = SPAMCommand.cc).

use super::spam::{run, spam_fixture};

/// SC 489-621: ADD's refusals, in GNUWorld's order and words.
#[tokio::test]
async fn event_add_refuses_as_gnuworld() {
    let Some(mut f) = spam_fixture("event_add_refuses_as_gnuworld").await else {
        return;
    };
    run(&mut f, &["SPAM RULE ADD r 5"]).await;
    for (line, reply) in [
        (
            "SPAM EVENT ADD e TEXT chan x 1",
            "Usage: SPAM EVENT ADD <name> <type> <target> <param> <points> <expiry> [max_occ] [-rule <rule_name>] \
             [-repeat_count <n>]",
        ),
        (
            "SPAM EVENT ADD e bogus chan x 1 60",
            "Invalid event type: BOGUS",
        ),
        (
            "SPAM EVENT ADD e TEXT chan,nope x 1 60",
            "Invalid target 'chan,nope'. Use comma-separated: chan,privmsg,notice,part,quit,ctcp_priv,ctcp_chan,all",
        ),
        (
            "SPAM EVENT ADD e TEXT chan x 1 60 3 -rule",
            "-rule requires a rule name.",
        ),
        (
            "SPAM EVENT ADD e TEXT_REPEAT chan x 1 60 -repeat_count",
            "-repeat_count requires a value.",
        ),
        (
            "SPAM EVENT ADD e TEXT chan x 1 60 3 4",
            "Unknown option '4'. Valid options: -rule <rule_name>, -repeat_count <n>.",
        ),
        // A negative max_occ looks like an option (SC 519-524).
        (
            "SPAM EVENT ADD e TEXT chan x 1 60 -1",
            "Unknown option '-1'. Valid options: -rule <rule_name>, -repeat_count <n>.",
        ),
        (
            "SPAM EVENT ADD e TEXT_REPEAT chan x 1 60",
            "TEXT_REPEAT events require -repeat_count <n>.",
        ),
        (
            "SPAM EVENT ADD e TEXT chan x 1 60 -REPEAT_COUNT 2",
            "-repeat_count is only valid for TEXT_REPEAT events.",
        ),
        (
            "SPAM EVENT ADD e TEXT chan x 1 60 -rule r -rule nope",
            "Rule 'nope' not found.",
        ),
        // Decision 1: a TEXT pattern that does not compile is refused (GNUWorld adds it and it matches nothing).
        (
            "SPAM EVENT ADD e TEXT chan (unclosed 1 60",
            "Regex compile failed: Parsing error at position 9: Opening parenthesis without closing parenthesis",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    assert!(f.store().spam().events.is_empty());
}

/// SC 578-621: ADD stores the event with GNUWorld's defaults, links it to each `-rule`, and answers with its id and
/// target; a name taken in any case is refused.
#[tokio::test]
async fn event_add_stores_links_and_answers() {
    let Some(mut f) = spam_fixture("event_add_stores_links_and_answers").await else {
        return;
    };
    run(&mut f, &["SPAM RULE ADD one 5", "SPAM RULE ADD Two 5"]).await;
    assert_eq!(
        f.send(
            1,
            r#"SPAM EVENT ADD pill TEXT chan,privmsg "buy.*cheap pills" 10 60 -rule ONE -rule two"#
        )
        .await,
        [
            "Spam event 'pill' added with ID 1 (target: chan_priv,chan_not,privmsg).",
            "Linked to rule(s): one, Two.",
        ]
    );
    let e = f.store().spam().events[0].clone();
    assert_eq!(
        (
            e.event_type.as_str(),
            e.param.as_deref(),
            e.target,
            e.points,
            e.point_expiry
        ),
        ("TEXT", Some("buy.*cheap pills"), 7, 10, 60)
    );
    assert_eq!(
        (
            e.max_occurrence,
            e.enabled,
            e.case_sensitive,
            e.repeat_min_count
        ),
        (None, true, true, 2)
    );
    let links: Vec<(i32, i32)> = f
        .store()
        .spam()
        .rule_events
        .iter()
        .map(|l| (l.rule_id, l.event_id))
        .collect();
    assert_eq!(links, [(1, 1), (2, 1)]);
    // TEXT_REPEAT with its count and a max_occ; its param is not compiled. Type in any case, points by atoi.
    assert_eq!(
        f.send(
            1,
            "SPAM EVENT ADD rep text_repeat all ( 5x 30 0 -repeat_count 3"
        )
        .await,
        ["Spam event 'rep' added with ID 2 (target: all)."]
    );
    let e = f.store().spam().events[1].clone();
    assert_eq!(
        (e.points, e.max_occurrence, e.repeat_min_count),
        (5, Some(0), 3)
    );
    assert_eq!(
        f.send(1, "SPAM EVENT ADD PILL TEXT chan x 1 60").await,
        ["Failed to add spam event (duplicate name?)."]
    );
}

/// SC 406-446 and 448-487: LIST and SHOW, word for word, for a TEXT and a TEXT_REPEAT event.
#[tokio::test]
async fn event_list_and_show_are_gnuworlds() {
    let Some(mut f) = spam_fixture("event_list_and_show_are_gnuworlds").await else {
        return;
    };
    run(
        &mut f,
        &[
            r#"SPAM EVENT ADD pill TEXT chan_priv,privmsg "buy.*cheap pills" 10 60"#,
            "SPAM EVENT ADD rep TEXT_REPEAT all . 5 30 3 -repeat_count 3",
            "SPAM EVENT SET rep enabled no",
            "SPAM EVENT SET rep case_sensitive 0",
            "SPAM EVENT SET rep repeat_crossuser true",
            "SPAM EVENT SET rep requires_event_id pill",
            "SPAM EVENT SET rep repeat_exclusion_regex ^hi",
        ],
    )
    .await;
    assert_eq!(
        f.send(3, "SPAM EVENT LIST").await,
        [
            "=== Spam Events (2) ===",
            "[1] pill                    Type: TEXT            Target: chan_priv,privmsg  Enabled: yes",
            "     Pts: 10     Expiry: 60   s  MaxOcc: unlimited   ReqEvent: none",
            "     Param: buy.*cheap pills",
            "[2] rep                     Type: TEXT_REPEAT     Target: all             Enabled: no",
            "     Pts: 5      Expiry: 30   s  MaxOcc: 3           ReqEvent: 1",
            "     Param: .                                 CaseSens: no",
            "     CrossUser: yes  MinCount: 3    ExclRegex: ^hi",
            "--- 2 event(s) ---",
        ]
    );
    assert_eq!(
        f.send(3, "SPAM EVENT SHOW PILL").await,
        [
            "ID      : 1",
            "Name    : pill",
            "Type    : TEXT",
            "Param   : buy.*cheap pills",
            "Target  : chan_priv,privmsg (mask=3)",
            "Points  : 10  Expiry: 60s",
            "MaxOcc  : unlimited",
            "Requires: event 0 (none)",
            "Enabled : yes",
        ]
    );
    assert_eq!(
        f.send(3, "SPAM EVENT SHOW rep").await,
        [
            "ID      : 2",
            "Name    : rep",
            "Type    : TEXT_REPEAT",
            "Param   : .",
            "Target  : all (mask=255)",
            "CaseSens: no",
            "Points  : 5  Expiry: 30s",
            "MaxOcc  : 3",
            "Requires: event 1",
            "Enabled : no",
            "Repeat cross-user   : yes",
            "Repeat min count    : 3",
            "Repeat excl regex   : ^hi",
        ]
    );
    assert_eq!(
        f.send(3, "SPAM EVENT SHOW").await,
        ["Usage: SPAM EVENT SHOW <name>"]
    );
    assert_eq!(
        f.send(3, "SPAM EVENT SHOW nope").await,
        ["Event 'nope' not found."]
    );
}

/// SC 623-649: DEL by name in any case; its links and the references to it go with it (the database's cascade,
/// where GNUWorld's memory keeps them until REHASH).
#[tokio::test]
async fn event_del_removes_it_and_its_links() {
    let Some(mut f) = spam_fixture("event_del_removes_it_and_its_links").await else {
        return;
    };
    run(
        &mut f,
        &[
            "SPAM RULE ADD r 5",
            "SPAM EVENT ADD a TEXT chan x 1 60 -rule r",
            "SPAM EVENT ADD b TEXT chan y 1 60",
            "SPAM EVENT SET b requires_event_id a",
        ],
    )
    .await;
    assert_eq!(
        f.send(1, "SPAM EVENT DEL").await,
        ["Usage: SPAM EVENT DEL <name>"]
    );
    assert_eq!(
        f.send(1, "SPAM EVENT DEL c").await,
        ["Event 'c' not found."]
    );
    assert_eq!(
        f.send(1, "SPAM EVENT DEL A").await,
        ["Spam event 'a' deleted."]
    );
    let t = f.store().spam();
    assert_eq!(t.events.len(), 1);
    assert!(t.rule_events.is_empty());
    assert_eq!(t.events[0].requires_event_id, None);
    assert!(f.module_mut().spam.graph.rules[&1].events.is_empty());
}

/// SC 651-745: SET's refusals.
#[tokio::test]
async fn event_set_refuses_as_gnuworld() {
    let Some(mut f) = spam_fixture("event_set_refuses_as_gnuworld").await else {
        return;
    };
    run(
        &mut f,
        &[
            "SPAM EVENT ADD t TEXT chan x 1 60",
            "SPAM EVENT ADD t2 TEXT chan y 1 60",
            "SPAM EVENT ADD r TEXT_REPEAT chan . 1 60 -repeat_count 2",
        ],
    )
    .await;
    for (line, reply) in [
        (
            "SPAM EVENT SET t",
            "Usage: SPAM EVENT SET <name> <field> <value>",
        ),
        ("SPAM EVENT SET nope name x", "Event 'nope' not found."),
        (
            "SPAM EVENT SET t Bogus 1",
            "Unknown field 'bogus'. Valid: name, description, param, target, case_sensitive, points, point_expiry, \
             max_occurrence, requires_event_id, enabled, repeat_crossuser, repeat_min_count, repeat_exclusion_regex",
        ),
        (
            "SPAM EVENT SET t target",
            "Invalid target ''. Use comma-separated: chan,privmsg,notice,part,quit,ctcp_priv,ctcp_chan,all",
        ),
        (
            "SPAM EVENT SET t case_sensitive 1",
            "case_sensitive only affects TEXT_REPEAT dedup matching. For TEXT event regex matching, prefix your \
             pattern with '(?i)' instead to make it case-insensitive.",
        ),
        (
            "SPAM EVENT SET t requires_event_id nope",
            "Event 'nope' not found.",
        ),
        (
            "SPAM EVENT SET t name T2",
            "Failed to update event 1 (duplicate name?).",
        ),
        // Decision 1: patterns that do not compile are refused (GNUWorld warns and keeps them).
        (
            "SPAM EVENT SET t param a)",
            "Regex compile failed: Parsing error at position 1: General parsing error: end of string not reached",
        ),
        (
            "SPAM EVENT SET r repeat_exclusion_regex [z",
            "Exclusion regex compile failed: Parsing error at position 2: Invalid character class",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    let t = &f.store().spam().events[0];
    assert_eq!((t.name.as_str(), t.param.as_deref()), ("t", Some("x")));
}

/// SC 669-745: every field of SET, its value read as GNUWorld reads it, and the reply naming the field in lower case.
#[tokio::test]
async fn event_set_changes_every_field() {
    let Some(mut f) = spam_fixture("event_set_changes_every_field").await else {
        return;
    };
    run(
        &mut f,
        &[
            "SPAM EVENT ADD t TEXT chan x 1 60",
            "SPAM EVENT ADD r TEXT_REPEAT chan . 1 60 -repeat_count 2",
        ],
    )
    .await;
    for (line, reply) in [
        ("SPAM EVENT SET t NAME txt", "Event 1: name set to 'txt'."),
        (
            r#"SPAM EVENT SET txt description "what it is""#,
            "Event 1: description set to 'what it is'.",
        ),
        (
            "SPAM EVENT SET txt param (?i)buy",
            "Event 1: param set to '(?i)buy'.",
        ),
        (
            "SPAM EVENT SET txt target part,QUIT",
            "Event 1: target set to 'part,QUIT'.",
        ),
        (
            "SPAM EVENT SET txt points -3x",
            "Event 1: points set to '-3x'.",
        ),
        (
            "SPAM EVENT SET txt point_expiry -10",
            "Event 1: point_expiry set to '-10'.",
        ),
        (
            "SPAM EVENT SET txt max_occurrence 0",
            "Event 1: max_occurrence set to '0'.",
        ),
        (
            "SPAM EVENT SET txt requires_event_id R",
            "Event 1: requires_event_id set to 'R'.",
        ),
        (
            "SPAM EVENT SET txt enabled Yes",
            "Event 1: enabled set to 'Yes'.",
        ),
        (
            "SPAM EVENT SET r case_sensitive no",
            "Event 2: case_sensitive set to 'no'.",
        ),
        (
            "SPAM EVENT SET r repeat_crossuser 1",
            "Event 2: repeat_crossuser set to '1'.",
        ),
        (
            "SPAM EVENT SET r repeat_min_count 0",
            "Event 2: repeat_min_count set to '0'.",
        ),
        (
            "SPAM EVENT SET r repeat_exclusion_regex ^HI",
            "Event 2: repeat_exclusion_regex set to '^HI'.",
        ),
        // A TEXT_REPEAT's param is not compiled (SC 675).
        ("SPAM EVENT SET r param (", "Event 2: param set to '('."),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    let t = f.store().spam().events[0].clone();
    assert_eq!(t.name, "txt");
    assert_eq!(t.description.as_deref(), Some("what it is"));
    assert_eq!(t.param.as_deref(), Some("(?i)buy"));
    assert_eq!(t.target, 24);
    assert_eq!(
        (t.points, t.point_expiry, t.max_occurrence),
        (-3, -10, Some(0))
    );
    assert_eq!(t.requires_event_id, Some(2));
    // `Yes` is no yes: only 1, yes and true are (SC 715).
    assert!(!t.enabled);
    let r = f.store().spam().events[1].clone();
    assert!(!r.case_sensitive && r.repeat_crossuser);
    assert_eq!(r.repeat_min_count, 0);
    assert_eq!(r.repeat_exclusion_regex.as_deref(), Some("^HI"));
    // The engine's pattern is compiled without case now that the event is not case-sensitive.
    let node = &f.module_mut().spam.graph.events[&2];
    assert!(node.repeat_exclusion.as_ref().unwrap().is_match("hi there"));
    for (line, reply) in [
        (
            "SPAM EVENT SET txt max_occurrence -5",
            "Event 1: max_occurrence set to '-5'.",
        ),
        (
            "SPAM EVENT SET txt requires_event_id NONE",
            "Event 1: requires_event_id set to 'NONE'.",
        ),
        (
            "SPAM EVENT SET txt enabled true",
            "Event 1: enabled set to 'true'.",
        ),
        (
            "SPAM EVENT SET r repeat_exclusion_regex",
            "Event 2: repeat_exclusion_regex set to ''.",
        ),
        (
            "SPAM EVENT SET txt description",
            "Event 1: description set to ''.",
        ),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    let t = f.store().spam().events[0].clone();
    // A negative limit is GNUWorld's unlimited, stored as NULL.
    assert_eq!(
        (t.max_occurrence, t.requires_event_id, t.enabled),
        (None, None, true)
    );
    assert_eq!(t.description.as_deref(), Some(""));
    assert_eq!(f.store().spam().events[1].repeat_exclusion_regex, None);
    // What the cache holds is what the database holds.
    let fresh = f.store().load_all().await.unwrap();
    assert_eq!(&fresh.spam, f.store().spam());
}

/// Ledger P57, GNUWorld's trap kept (SC 669-670, 1236-1237, 1525-1526): SET name with no value writes an empty name,
/// and no word can name it again (the tokenizer drops `""`), so the row is out of reach of SHOW, SET and DEL until
/// the database is edited.
#[tokio::test]
async fn set_name_without_a_value_writes_an_empty_name() {
    let Some(mut f) = spam_fixture("set_name_without_a_value_writes_an_empty_name").await else {
        return;
    };
    run(
        &mut f,
        &[
            "SPAM EVENT ADD e TEXT chan x 1 60",
            "SPAM RULE ADD r 5",
            "SPAM ACTION ADD a KILL",
        ],
    )
    .await;
    for (line, reply) in [
        ("SPAM EVENT SET e name", "Event 1: name set to ''."),
        ("SPAM RULE SET r name", "Rule 1: name set to ''."),
        (r#"SPAM ACTION SET a name """#, "Action 1: name set to ''."),
        (r#"SPAM EVENT SHOW """#, "Usage: SPAM EVENT SHOW <name>"),
        (r#"SPAM RULE DEL """#, "Usage: SPAM RULE DEL <name>"),
    ] {
        assert_eq!(f.send(1, line).await, [reply], "{line}");
    }
    let t = f.store().spam();
    assert_eq!(
        (
            t.events[0].name.as_str(),
            t.rules[0].name.as_str(),
            t.actions[0].name.as_str()
        ),
        ("", "", "")
    );
    assert!(
        f.send(3, "SPAM EVENT LIST").await[1].starts_with("[1]                         Type: TEXT")
    );
}
