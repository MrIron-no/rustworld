//! The golden scenario: the graph and steps of `tests/parity/dronescan_spam.py`, a line-by-line transcription of
//! GNUWorld's `processSpamText`, `scoreEvent`, `processRepeatEvent`, `buildScoringKey` and `evaluateSpamRules`
//! (dronescan.cc 2826-3183). The expected fires are that script's output; run it again when GNUWorld changes.

use super::*;

/// The script's graph: four events, three rules, the links and channel lists.
fn tables() -> SpamTables {
    let both = target::CHAN_PRIV | target::PRIVMSG;
    let mut e1 = text_event(1, "e1", "buy", both, 4, 30);
    e1.max_occurrence = Some(3);
    let e2 = text_event(2, "e2", "cheap", target::CHAN_PRIV, 3, 20);
    let mut e3 = repeat_event(3, "e3", target::CHAN_PRIV, 3, 5, 15);
    e3.repeat_crossuser = true;
    e3.case_sensitive = false;
    let mut e4 = repeat_event(4, "e4", both, 2, 6, 10);
    e4.repeat_exclusion_regex = Some("^ok$".to_owned());
    e4.max_occurrence = Some(2);
    let r1 = rule(1, "pills", 10);
    let mut r2 = rule(2, "flood", 10);
    r2.points_per = "IP".to_owned();
    let mut r3 = rule(3, "global", 12);
    r3.allchans = false;
    r3.score_globally = true;
    let links = [
        (1, 1, None),
        (1, 2, None),
        (2, 3, None),
        (2, 4, None),
        (3, 1, Some(2)),
        (3, 2, None),
        (3, 4, None),
    ];
    SpamTables {
        events: vec![e1, e2, e3, e4],
        rules: vec![r1, r2, r3],
        rule_events: links
            .into_iter()
            .map(|(rule_id, event_id, points_override)| RuleEvent {
                rule_id,
                event_id,
                points_override,
            })
            .collect(),
        monitored: vec![monitored(1, "#spam"), monitored(2, "#two")],
        rule_channels: vec![rule_channel(2, "#TWO"), rule_channel(3, "#spam")],
        ..SpamTables::default()
    }
}

/// One step: (t, session, nick, ip, channel or none, text).
type Step = (
    i64,
    u128,
    &'static str,
    &'static str,
    Option<&'static str>,
    &'static str,
);

/// The script's steps.
const STEPS: [Step; 21] = [
    (0, 1, "a", "10.0.0.1", Some("#spam"), "buy now"),
    (1, 1, "a", "10.0.0.1", Some("#spam"), "cheap buy"),
    (2, 2, "b", "10.0.0.1", Some("#spam"), "hello all"),
    (3, 3, "c", "10.0.0.2", Some("#spam"), "HELLO ALL"),
    (4, 4, "d", "10.0.0.3", Some("#spam"), "hello all"),
    (5, 1, "a", "10.0.0.1", Some("#two"), "buy"),
    (6, 1, "a", "10.0.0.1", Some("#two"), "buy buy"),
    (7, 2, "b", "10.0.0.1", None, "same"),
    (9, 2, "b", "10.0.0.1", None, "same"),
    (10, 5, "e", "10.0.0.5", Some("#spam"), "ok"),
    (11, 5, "e", "10.0.0.5", Some("#spam"), "ok"),
    (12, 1, "a", "10.0.0.1", Some("#spam"), "buy"),
    (20, 1, "a", "10.0.0.1", Some("#spam"), "buy"),
    (31, 1, "a", "10.0.0.1", Some("#spam"), "cheap"),
    (32, 6, "f", "10.0.0.6", Some("#other"), "buy"),
    (33, 6, "f", "10.0.0.6", Some("#other"), "buy"),
    (34, 6, "f", "10.0.0.6", Some("#spam"), "cheap"),
    (40, 3, "c", "10.0.0.2", Some("#two"), "x y"),
    (45, 3, "c", "10.0.0.2", Some("#two"), "x y"),
    (56, 3, "c", "10.0.0.2", Some("#two"), "x y"),
    (57, 4, "d", "10.0.0.3", Some("#spam"), "hello all"),
];

/// `python3 tests/parity/dronescan_spam.py`.
const EXPECTED: [&str; 4] = [
    "1 pills a #spam \"cheap buy\"",
    "20 global a #spam \"buy\"",
    "31 pills a #spam \"cheap\"",
    "34 global f #spam \"cheap\"",
];

#[test]
fn the_golden_scenario_fires_as_gnuworld() {
    let mut s = engine(&tables());
    let mut got = Vec::new();
    for (t, session, nick, ip, channel, text) in STEPS {
        let a = actor(session, nick, ip);
        let bit = if channel.is_some() {
            target::CHAN_PRIV
        } else {
            target::PRIVMSG
        };
        for f in s.process_text(&input(&a, text, bit, channel), t).fires {
            let chan = f.channel.as_deref().unwrap_or("-");
            got.push(format!(
                "{t} {} {} {chan} \"{}\"",
                f.rule, f.actor.nick, f.trigger_text
            ));
        }
    }
    assert_eq!(got, EXPECTED);
}
