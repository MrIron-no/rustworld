//! TEXT_REPEAT: `processRepeatEvent` (`dc` = dronescan.cc 2869-2921) and the 60-second sweep (dc:1228-1242).

use super::*;
use crate::spam::score::sweep_repeats;

const SPAM: &str = "#spam";

/// A rule `rep` (threshold `threshold`) over one TEXT_REPEAT event (id 1) on channel PRIVMSGs: `min` repeats in 60
/// seconds, worth `points`.
fn repeat_rule(min: i32, points: i32, threshold: i32) -> SpamTables {
    SpamTables {
        events: vec![repeat_event(1, "e1", target::CHAN_PRIV, min, points, 60)],
        rules: vec![rule(1, "rep", threshold)],
        rule_events: vec![link(1, 1)],
        monitored: vec![monitored(1, SPAM)],
        ..SpamTables::default()
    }
}

/// dc:2899-2900 then dc:2917-2919: the text scores once it has been seen `repeat_min_count` times in the window, and
/// at every repeat after that, since the entry stays (dc:2913 "leave the entry in place").
#[test]
fn a_repeat_scores_from_the_minimum_count_on() {
    let mut s = engine(&repeat_rule(3, 5, 10));
    let a = actor(1, "a", "10.0.0.1");
    assert!(say(&mut s, &a, SPAM, "hi there", 0).is_empty());
    assert!(say(&mut s, &a, SPAM, "hi there", 1).is_empty());
    assert!(say(&mut s, &a, SPAM, "hi there", 2).is_empty());
    assert_eq!(say(&mut s, &a, SPAM, "hi there", 3), ["rep"]);
    let entry = s.repeats.values().next().unwrap();
    assert_eq!(entry.occurrences.len(), 4);
    assert_eq!(entry.expires_at, 63);
}

/// dc:2893-2894: occurrences `point_expiry` seconds old leave the window before the new one is counted.
#[test]
fn the_repeat_window_slides() {
    let mut s = engine(&repeat_rule(2, 10, 10));
    let a = actor(1, "a", "10.0.0.1");
    say(&mut s, &a, SPAM, "x", 0);
    assert!(say(&mut s, &a, SPAM, "x", 60).is_empty());
    assert_eq!(say(&mut s, &a, SPAM, "x", 119), ["rep"]);
}

/// dc:2884-2890: by default only a user's own repeats count, per channel (the private messages apart), comparing
/// with case unless `case_sensitive` is off (ASCII lower case).
#[test]
fn repeats_are_per_user_channel_and_case() {
    let mut t = repeat_rule(2, 10, 10);
    t.monitored.push(monitored(2, "#two"));
    let (a, b) = (actor(1, "a", "10.0.0.1"), actor(2, "b", "10.0.0.2"));
    let mut s = engine(&t);
    say(&mut s, &a, SPAM, "x", 0);
    assert!(say(&mut s, &b, SPAM, "x", 0).is_empty());
    assert!(say(&mut s, &a, "#two", "x", 0).is_empty());
    assert!(say(&mut s, &a, SPAM, "X", 0).is_empty());
    assert_eq!(say(&mut s, &a, "#SPAM", "x", 0), ["rep"]);
    t.events[0].case_sensitive = false;
    let mut s = engine(&t);
    say(&mut s, &a, SPAM, "Hello", 0);
    assert_eq!(say(&mut s, &a, SPAM, "hELLO", 0), ["rep"]);
}

/// dc:2902-2911: a cross-user repeat scores and evaluates every participant in the window, once each, with the
/// identity they had.
#[test]
fn a_crossuser_repeat_scores_every_participant() {
    let mut t = repeat_rule(3, 10, 10);
    t.events[0].repeat_crossuser = true;
    let mut s = engine(&t);
    let (a, b, c) = (
        actor(1, "a", "10.0.0.1"),
        actor(2, "b", "10.0.0.2"),
        actor(3, "c", "10.0.0.3"),
    );
    assert!(say(&mut s, &a, SPAM, "join #x", 0).is_empty());
    assert!(say(&mut s, &b, SPAM, "join #x", 1).is_empty());
    let out = s.process_text(&input(&c, "join #x", target::CHAN_PRIV, Some(SPAM)), 2);
    assert_eq!(out.matches, ["TEXT_REPEAT"]);
    let fired: Vec<&str> = out.fires.iter().map(|f| f.actor.nick.as_str()).collect();
    assert_eq!(fired, ["a", "b", "c"]);
    // A gone participant still fires by the identity it had: a renamed `a` repeats and is reported by its new nick.
    let a2 = Actor {
        nick: "a2".to_owned(),
        ..a.clone()
    };
    let out = s.process_text(&input(&a2, "join #x", target::CHAN_PRIV, Some(SPAM)), 3);
    let fired: Vec<&str> = out.fires.iter().map(|f| f.actor.nick.as_str()).collect();
    assert_eq!(fired, ["a2", "b", "c"]);
}

/// dc:2872-2880: text the exclusion pattern matches is never tracked.
#[test]
fn the_exclusion_pattern_keeps_text_out() {
    let mut t = repeat_rule(2, 10, 10);
    t.events[0].repeat_exclusion_regex = Some("^(hi|lol)$".to_owned());
    let mut s = engine(&t);
    let a = actor(1, "a", "10.0.0.1");
    for _ in 0..3 {
        assert!(say(&mut s, &a, SPAM, "lol", 0).is_empty());
    }
    assert!(s.repeats.is_empty());
}

/// dc:1233-1238: the sweep drops entries whose `expires_at` has passed, keeping those at it.
#[test]
fn the_sweep_drops_expired_entries() {
    let mut s = engine(&repeat_rule(5, 1, 10));
    let a = actor(1, "a", "10.0.0.1");
    say(&mut s, &a, SPAM, "old", 0);
    say(&mut s, &a, SPAM, "new", 30);
    sweep_repeats(&mut s.repeats, 60);
    assert_eq!(s.repeats.len(), 2);
    sweep_repeats(&mut s.repeats, 61);
    assert_eq!(s.repeats.len(), 1);
    assert!(s.repeats.keys().next().unwrap().ends_with("new"));
}
