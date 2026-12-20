//! The graph and the patterns: `refreshSpamCaches`, `relinkSpamGraph`, `compileEventRegex`,
//! `compileRepeatExclusionRegex` (`dc` = dronescan.cc) and GNUWorld's `match()` (`libgnuworld/match.cc`).

use super::*;
use crate::spam::pattern::{Pattern, gnu_match};

/// dc:2409-2483: links whose rule, event or action is gone are skipped; an event knows its rules, a rule its events
/// (event id order, with the override or -1) and its actions (binding order).
#[test]
fn the_graph_links_what_exists() {
    let tables = SpamTables {
        events: vec![
            text_event(1, "e1", "a", target::CHAN_PRIV, 1, 60),
            text_event(2, "e2", "b", target::CHAN_PRIV, 1, 60),
        ],
        rules: vec![rule(1, "r1", 10), rule(3, "r3", 10)],
        rule_events: vec![
            RuleEvent {
                points_override: Some(4),
                ..link(1, 2)
            },
            link(1, 1),
            link(1, 9),
            link(2, 1),
            link(3, 1),
        ],
        actions: vec![action(1, "g", "GLINE"), action(2, "k", "KILL")],
        rule_actions: vec![
            bind(5, 1, 2, "KILL"),
            bind(6, 1, 1, "GLINE"),
            bind(7, 1, 8, "GLINE"),
        ],
        rule_channels: vec![rule_channel(1, "#a"), rule_channel(4, "#b")],
        monitored: vec![monitored(1, "#Spam")],
        ..SpamTables::default()
    };
    let (g, bad) = Graph::build(&tables);
    assert!(bad.is_empty());
    assert_eq!(g.rules[&1].events, [(2, 4), (1, -1)]);
    assert_eq!(g.events[&1].rules, [1, 3]);
    assert_eq!(g.events[&2].rules, [1]);
    let actions: Vec<i32> = g.rules[&1].actions.iter().map(|b| b.binding.id).collect();
    assert_eq!(actions, [5, 6]);
    assert_eq!(g.rules[&1].channels, ["#a"]);
    assert!(g.monitored("#SPAM").is_some() && g.monitored("#spam").is_some());
}

/// Decision 1 (dc:2501-2506 only log it): a pattern that does not compile is reported and its event matches nothing.
#[test]
fn a_pattern_that_does_not_compile_is_reported() {
    let mut t = one_rule("(unclosed", 10, 10);
    t.events.push(SpamEvent {
        repeat_exclusion_regex: Some("[".to_owned()),
        ..repeat_event(2, "rep", target::CHAN_PRIV, 2, 1, 60)
    });
    let mut s = Spam::new(1);
    let bad = s.load(&t);
    let fields: Vec<(&str, &str)> = bad.iter().map(|b| (b.event.as_str(), b.field)).collect();
    assert_eq!(fields, [("e1", "param"), ("rep", "repeat_exclusion_regex")]);
    let a = actor(1, "a", "10.0.0.1");
    assert!(say(&mut s, &a, "#spam", "(unclosed", 0).is_empty());
}

/// dc:2485-2531: a TEXT pattern compiles as is (case-sensitive unless it says `(?i)`, SPAM.md "Event types"); only
/// TEXT compiles `param` and only TEXT_REPEAT its exclusion pattern, without case unless `case_sensitive`.
#[test]
fn patterns_compile_as_gnuworld_compiles_them() {
    let mut t = one_rule("Buy", 10, 10);
    t.events
        .push(text_event(2, "ci", "(?i)cheap", target::CHAN_PRIV, 1, 60));
    t.events.push(SpamEvent {
        case_sensitive: false,
        repeat_exclusion_regex: Some("^hi$".to_owned()),
        ..repeat_event(3, "rep", target::CHAN_PRIV, 2, 1, 60)
    });
    t.events.push(SpamEvent {
        repeat_exclusion_regex: Some("^hi$".to_owned()),
        ..text_event(4, "text-with-exclusion", "x", target::CHAN_PRIV, 1, 60)
    });
    let s = engine(&t);
    let g = &s.graph;
    let p = g.events[&1].pattern.as_ref().unwrap();
    assert!(p.is_match("Buy now") && !p.is_match("buy now"));
    assert!(g.events[&2].pattern.as_ref().unwrap().is_match("CHEAP"));
    assert!(g.events[&3].pattern.is_none());
    assert!(
        g.events[&3]
            .repeat_exclusion
            .as_ref()
            .unwrap()
            .is_match("HI")
    );
    assert!(g.events[&4].repeat_exclusion.is_none());
}

/// dc:2369 (`refreshSpamCaches`): a reload forgets the repeats and keeps the scores.
#[test]
fn a_reload_forgets_the_repeats_and_keeps_the_scores() {
    let mut t = one_rule("buy", 5, 10);
    t.events
        .push(repeat_event(2, "rep", target::CHAN_PRIV, 3, 1, 60));
    let mut s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    say(&mut s, &a, "#spam", "buy", 0);
    assert_eq!((s.scores.len(), s.repeats.len()), (1, 1));
    assert!(s.load(&t).is_empty());
    assert_eq!((s.scores.len(), s.repeats.len()), (1, 0));
    assert_eq!(say(&mut s, &a, "#spam", "buy", 0), ["r1"]);
}

/// A pattern that backtracks past the limit is no match (a PRCE2 error is none at dc:3024), and the module goes on.
#[test]
fn a_runaway_pattern_is_no_match() {
    let p = Pattern::compile(r"^(a+)+\1$", false).unwrap();
    assert!(p.is_match("aaaa"));
    assert!(!p.is_match(&format!("{}b", "a".repeat(64))));
}

/// `libgnuworld/match.cc` 32-57, 96-114: empty strings and `user@host` masks match nothing here; two addresses
/// compare as blocks; anything else is a glob without case.
#[test]
fn gnu_match_is_gnuworlds() {
    let cases: [(&str, &str, bool); 13] = [
        ("", "x", false),
        ("*", "", false),
        ("*", "Nick", true),
        ("n?CK", "nick", true),
        ("*!*@*", "nick", false),
        ("#chan[1]", "#CHAN{1}", true),
        ("10.0.0.0/8", "10.9.8.7", true),
        ("10.0.0.0/8", "11.9.8.7", false),
        ("10.9.*", "10.9.8.7", true),
        ("10.9.8.7", "10.9.8.7", true),
        ("2001:db8::/32", "2001:db8::1", true),
        ("2001:db8::/32", "2001:db9::1", false),
        ("10.*.8.7", "10.9.8.7", true),
    ];
    for (mask, text, want) in cases {
        assert_eq!(gnu_match(mask, text), want, "{mask} {text}");
    }
}
