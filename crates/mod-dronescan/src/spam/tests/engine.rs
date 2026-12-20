//! Scoring and rules: `processSpamText`, `scoreEvent`, `buildScoringKey`, `isSpamExcluded` and `evaluateSpamRules`
//! (`dc` = GNUWorld's mod.dronescan/dronescan.cc).

use super::*;

const SPAM: &str = "#spam";

/// dc:3013-3026 (a TEXT pattern that matches scores), dc:3165 (`totalScore >= threshold` fires).
#[test]
fn a_matching_text_scores_and_the_rule_fires_at_its_threshold() {
    let mut s = engine(&one_rule("buy", 5, 10));
    let a = actor(1, "a", "10.0.0.1");
    assert!(say(&mut s, &a, SPAM, "hello", 0).is_empty());
    assert!(say(&mut s, &a, SPAM, "buy now", 0).is_empty());
    assert_eq!(say(&mut s, &a, SPAM, "buy more", 1), ["r1"]);
}

/// dc:3177-3182: a fire empties the rule's bucket, so it needs the whole threshold again.
#[test]
fn a_fire_resets_the_rules_score() {
    let mut s = engine(&one_rule("buy", 5, 10));
    let a = actor(1, "a", "10.0.0.1");
    say(&mut s, &a, SPAM, "buy", 0);
    assert_eq!(say(&mut s, &a, SPAM, "buy", 0), ["r1"]);
    assert!(say(&mut s, &a, SPAM, "buy", 0).is_empty());
    assert_eq!(say(&mut s, &a, SPAM, "buy", 0), ["r1"]);
}

/// dc:2836-2838 and dc:3145-3151: an occurrence counts while it is younger than `point_expiry` seconds; at exactly
/// `point_expiry` it is gone.
#[test]
fn an_occurrence_counts_for_less_than_point_expiry_seconds() {
    let mut s = engine(&one_rule("buy", 5, 10));
    let a = actor(1, "a", "10.0.0.1");
    say(&mut s, &a, SPAM, "buy", 100);
    assert!(say(&mut s, &a, SPAM, "buy", 160).is_empty());
    assert_eq!(say(&mut s, &a, SPAM, "buy", 219), ["r1"]);
}

/// dc:2836 and dc:3147: with `point_expiry` 0 every occurrence is expired at once, so the rule never fires.
#[test]
fn a_point_expiry_of_zero_never_fires() {
    let mut t = one_rule("buy", 5, 5);
    t.events[0].point_expiry = 0;
    let mut s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    for now in 0..3 {
        assert!(say(&mut s, &a, SPAM, "buy", now).is_empty());
    }
}

/// dc:2846-2850: `max_occurrence` caps the occurrences in the window; the text is still recorded.
#[test]
fn max_occurrence_caps_the_occurrences_counted() {
    let mut t = one_rule("buy", 5, 10);
    t.events[0].max_occurrence = Some(1);
    let mut s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    for n in 0..4 {
        assert!(say(&mut s, &a, SPAM, &format!("buy {n}"), n).is_empty());
    }
    let key = format!("1.#spam.{}", a.session);
    let score = &s.scores[&key][&1];
    assert_eq!(score.occurrences, [0]);
    assert_eq!((score.last_text.as_str(), score.last_text_ts), ("buy 3", 3));
}

/// dc:2637 (NULL is -1) and dc:3153: an override of 0 or more replaces the event's points.
#[test]
fn a_points_override_replaces_the_events_points() {
    let mut t = one_rule("buy", 5, 10);
    t.rule_events[0].points_override = Some(10);
    let mut s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    assert_eq!(say(&mut s, &a, SPAM, "buy", 0), ["r1"]);
    t.rule_events[0].points_override = Some(0);
    let mut s = engine(&t);
    for _ in 0..5 {
        assert!(say(&mut s, &a, SPAM, "buy", 0).is_empty());
    }
}

/// dc:3007-3010: a disabled event, or one not watching the source, is not checked.
#[test]
fn disabled_events_and_other_sources_are_not_checked() {
    let mut t = one_rule("buy", 10, 10);
    t.events[0].enabled = false;
    let mut s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    assert!(say(&mut s, &a, SPAM, "buy", 0).is_empty());
    let mut s = engine(&one_rule("buy", 10, 10));
    let notice = input(&a, "buy", target::CHAN_NOT, Some(SPAM));
    assert!(s.process_text(&notice, 0).fires.is_empty());
    assert!(s.scores.is_empty());
}

/// dc:3128-3155: the evaluation reads every linked event's score, enabled or not.
#[test]
fn a_disabled_events_score_still_counts() {
    let mut t = one_rule("buy", 5, 10);
    t.events
        .push(text_event(2, "e2", "cheap", target::CHAN_PRIV, 5, 60));
    t.rule_events.push(link(1, 2));
    let mut s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    say(&mut s, &a, SPAM, "buy", 0);
    s.graph.events.get_mut(&1).unwrap().event.enabled = false;
    assert_eq!(say(&mut s, &a, SPAM, "cheap", 0), ["r1"]);
}

/// dc:2830-2831 and dc:3093-3094: a disabled rule neither scores nor fires.
#[test]
fn a_disabled_rule_neither_scores_nor_fires() {
    let mut t = one_rule("buy", 10, 10);
    t.rules[0].enabled = false;
    let mut s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    assert!(say(&mut s, &a, SPAM, "buy", 0).is_empty());
    assert!(s.scores.is_empty());
}

/// dc:3083-3087: a text in a channel that is not monitored scores but is not evaluated; a global rule counts it later
/// (dc:3045).
#[test]
fn an_unmonitored_channel_scores_but_fires_nothing() {
    let mut t = one_rule("buy", 5, 10);
    let a = actor(1, "a", "10.0.0.1");
    let mut s = engine(&t);
    assert!(say(&mut s, &a, "#other", "buy", 0).is_empty());
    assert!(say(&mut s, &a, "#other", "buy", 0).is_empty());
    assert!(say(&mut s, &a, SPAM, "buy", 0).is_empty());
    assert_eq!(s.scores.len(), 2, "{:?}", s.scores.keys());
    t.rules[0].score_globally = true;
    let mut s = engine(&t);
    assert!(say(&mut s, &a, "#other", "buy", 0).is_empty());
    assert_eq!(say(&mut s, &a, SPAM, "buy", 0), ["r1"]);
}

/// dc:3040-3050: the key is `<rule>.<channel>.<session>`, without the channel when global, and the address for
/// `points_per = IP`; a private message's channel part is `privmsg`, the channel in lower case.
#[test]
fn scoring_keys_are_gnuworlds() {
    let t = one_rule("buy", 5, 10);
    let s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    let mut node = s.graph.rules[&1].clone();
    let sid = a.session.to_string();
    assert_eq!(
        score::scoring_key(&node, &a, Some("#SPAM")),
        format!("1.#spam.{sid}")
    );
    assert_eq!(
        score::scoring_key(&node, &a, None),
        format!("1.privmsg.{sid}")
    );
    node.rule.points_per = "IP".to_owned();
    assert_eq!(
        score::scoring_key(&node, &a, Some("#Spam")),
        "1.#spam.10.0.0.1"
    );
    node.rule.score_globally = true;
    assert_eq!(score::scoring_key(&node, &a, Some("#Spam")), "1.10.0.0.1");
}

/// dc:3042: `points_per = IP` adds up the points of every session on the address.
#[test]
fn points_per_ip_adds_up_the_sessions_of_an_address() {
    let mut t = one_rule("buy", 5, 10);
    let (a, b, c) = (
        actor(1, "a", "10.0.0.1"),
        actor(2, "b", "10.0.0.1"),
        actor(3, "c", "10.0.0.2"),
    );
    let mut s = engine(&t);
    say(&mut s, &a, SPAM, "buy", 0);
    assert!(say(&mut s, &b, SPAM, "buy", 0).is_empty());
    t.rules[0].points_per = "IP".to_owned();
    let mut s = engine(&t);
    say(&mut s, &a, SPAM, "buy", 0);
    assert!(say(&mut s, &c, SPAM, "buy", 0).is_empty());
    assert_eq!(say(&mut s, &b, SPAM, "buy", 0), ["r1"]);
}

/// dc:3045-3046: without `score_globally` each channel scores apart.
#[test]
fn each_channel_scores_apart() {
    let mut t = one_rule("buy", 5, 10);
    t.monitored.push(monitored(2, "#Two"));
    let mut s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    say(&mut s, &a, SPAM, "buy", 0);
    assert!(say(&mut s, &a, "#two", "buy", 0).is_empty());
    assert_eq!(say(&mut s, &a, "#TWO", "buy", 0), ["r1"]);
}

/// dc:3098-3120: with `allchans` the rule's channels are left out; without, only they count; names compare in
/// lower case.
#[test]
fn allchans_excludes_and_its_absence_includes_the_rules_channels() {
    let mut t = one_rule("buy", 10, 10);
    t.monitored.push(monitored(2, "#two"));
    t.rule_channels.push(rule_channel(1, "#SPAM"));
    let a = actor(1, "a", "10.0.0.1");
    let mut s = engine(&t);
    assert!(say(&mut s, &a, SPAM, "buy", 0).is_empty());
    assert_eq!(say(&mut s, &a, "#two", "buy", 0), ["r1"]);
    t.rules[0].allchans = false;
    let mut s = engine(&t);
    assert_eq!(say(&mut s, &a, SPAM, "buy", 0), ["r1"]);
    assert!(say(&mut s, &a, "#two", "buy", 0).is_empty());
}

/// dc:3082-3099: a private message is evaluated against every rule, whatever its channels, and records no channel.
#[test]
fn a_private_message_is_evaluated_against_every_rule() {
    let mut t = one_rule("buy", 10, 10);
    t.events[0].target = target::PRIVMSG;
    t.rules[0].allchans = false;
    let mut s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    let out = s.process_text(&input(&a, "buy", target::PRIVMSG, None), 0);
    assert_eq!(out.matches, ["TEXT"]);
    let [fire] = out.fires.as_slice() else {
        panic!("{:?}", out.fires);
    };
    assert_eq!((fire.channel.as_deref(), fire.monitored_id), (None, None));
}

/// dc:2928-2953: CHAN (only for a text in a channel), NICK and IP (globs without case; an IP block holds the address)
/// and OPER (the nick, only for an operator) skip a text entirely: nothing scores.
#[test]
fn exclusions_skip_the_text() {
    let a = actor(1, "Spammer", "10.1.2.3");
    let cases: [(&str, &str, bool); 9] = [
        ("CHAN", "#SP*", true),
        ("CHAN", "#other", false),
        ("NICK", "spam*", true),
        ("NICK", "x*", false),
        ("IP", "10.1.0.0/16", true),
        ("IP", "10.1.*", true),
        ("IP", "10.2.0.0/16", false),
        ("OPER", "*", false),
        ("GATEWAYIP", "10.1.2.3", false),
    ];
    for (kind, value, skips) in cases {
        let mut t = one_rule("buy", 10, 10);
        t.exclusions.push(exclusion(1, kind, value));
        let mut s = engine(&t);
        let fired = !say(&mut s, &a, SPAM, "buy", 0).is_empty();
        assert_eq!(fired, !skips, "{kind} {value}");
        assert_eq!(s.scores.is_empty(), skips, "{kind} {value}");
    }
    let mut t = one_rule("buy", 10, 10);
    t.events[0].target = target::PRIVMSG;
    t.exclusions.push(exclusion(1, "CHAN", "*"));
    let mut s = engine(&t);
    let private = input(&a, "buy", target::PRIVMSG, None);
    assert_eq!(s.process_text(&private, 0).fires.len(), 1);
    let mut t = one_rule("buy", 10, 10);
    t.exclusions.push(exclusion(1, "OPER", "spammer"));
    let mut s = engine(&t);
    let mut oper = input(&a, "buy", target::CHAN_PRIV, Some(SPAM));
    oper.oper = true;
    assert!(s.process_text(&oper, 0).fires.is_empty());
}

/// dc:3165 with nothing scored: a threshold of 0 or less fires on every text in scope, matching or not (GNUWorld's
/// arithmetic, kept).
#[test]
fn a_threshold_of_zero_fires_on_any_text() {
    let mut s = engine(&one_rule("buy", 5, 0));
    let a = actor(1, "a", "10.0.0.1");
    let out = s.process_text(&input(&a, "hello", target::CHAN_PRIV, Some(SPAM)), 0);
    assert!(out.matches.is_empty());
    assert_eq!(out.fires.len(), 1);
    assert_eq!(out.fires[0].trigger_text, "");
}

/// dc:3159-3162: the trigger text is the latest scored among the contributing events; on a tie the later event (by
/// id) wins.
#[test]
fn the_trigger_text_is_the_latest_scored() {
    let mut t = one_rule("buy", 5, 15);
    t.events
        .push(text_event(2, "e2", "cheap", target::CHAN_PRIV, 5, 60));
    t.rule_events.push(link(1, 2));
    let mut s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    say(&mut s, &a, SPAM, "buy x", 5);
    say(&mut s, &a, SPAM, "cheap y", 5);
    let out = s.process_text(&input(&a, "buy w", target::CHAN_PRIV, Some(SPAM)), 5);
    assert_eq!(out.matches, ["TEXT"]);
    assert_eq!(out.fires[0].trigger_text, "cheap y");
    let mut s = engine(&t);
    say(&mut s, &a, SPAM, "cheap one", 5);
    say(&mut s, &a, SPAM, "cheap two", 5);
    let out = s.process_text(&input(&a, "buy last", target::CHAN_PRIV, Some(SPAM)), 4);
    assert_eq!(out.fires[0].trigger_text, "cheap two");
}

/// dc:3089-3091 (rules by id) and dc:3170-3175: every rule over its threshold fires, in id order, each with the
/// monitored channel to record.
#[test]
fn rules_fire_in_id_order_with_their_channel() {
    let mut t = one_rule("buy", 10, 10);
    t.rules.push(rule(2, "r2", 5));
    t.rule_events.push(link(2, 1));
    t.monitored[0].id = 9;
    let mut s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    let out = s.process_text(&input(&a, "buy", target::CHAN_PRIV, Some("#SPAM")), 0);
    let names: Vec<(&str, Option<i32>, Option<&str>)> = out
        .fires
        .iter()
        .map(|f| (f.rule.as_str(), f.monitored_id, f.channel.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("r1", Some(9), Some("#SPAM")),
            ("r2", Some(9), Some("#SPAM"))
        ]
    );
}

/// Pruning drops only scores that count for nothing, so the next fire comes when it would have without it.
#[test]
fn pruning_spent_scores_changes_no_fire() {
    let t = one_rule("buy", 5, 10);
    let a = actor(1, "a", "10.0.0.1");
    let mut s = engine(&t);
    say(&mut s, &a, SPAM, "buy", 0);
    s.prune_scores(30);
    assert_eq!(s.scores.len(), 1);
    s.prune_scores(60);
    assert!(s.scores.is_empty());
    assert!(say(&mut s, &a, SPAM, "buy", 61).is_empty());
    assert_eq!(say(&mut s, &a, SPAM, "buy", 62), ["r1"]);
}
