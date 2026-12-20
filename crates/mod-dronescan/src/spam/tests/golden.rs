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
    let e5 = text_event(
        5,
        "e5",
        r"spam\.example",
        target::CHAN_NOT | target::PART | target::QUIT | target::CTCP_CHAN,
        6,
        60,
    );
    let mut r4 = rule(4, "leave", 12);
    r4.points_per = "IP".to_owned();
    let links = [
        (1, 1, None),
        (1, 2, None),
        (2, 3, None),
        (2, 4, None),
        (3, 1, Some(2)),
        (3, 2, None),
        (3, 4, None),
        (4, 5, None),
    ];
    SpamTables {
        events: vec![e1, e2, e3, e4, e5],
        rules: vec![r1, r2, r3, r4],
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

/// One step: (t, session, nick, ip, channel or none, text, source bit). A quit is one step per monitored channel (as
/// dc:521-531 calls processSpamText), a CTCP's text its first `\1` run.
type Step = (
    i64,
    u128,
    &'static str,
    &'static str,
    Option<&'static str>,
    &'static str,
    i32,
);

const CHAN: i32 = target::CHAN_PRIV;
const PRIV: i32 = target::PRIVMSG;

/// The script's steps.
const STEPS: [Step; 31] = [
    (0, 1, "a", "10.0.0.1", Some("#spam"), "buy now", CHAN),
    (1, 1, "a", "10.0.0.1", Some("#spam"), "cheap buy", CHAN),
    (2, 2, "b", "10.0.0.1", Some("#spam"), "hello all", CHAN),
    (3, 3, "c", "10.0.0.2", Some("#spam"), "HELLO ALL", CHAN),
    (4, 4, "d", "10.0.0.3", Some("#spam"), "hello all", CHAN),
    (5, 1, "a", "10.0.0.1", Some("#two"), "buy", CHAN),
    (6, 1, "a", "10.0.0.1", Some("#two"), "buy buy", CHAN),
    (7, 2, "b", "10.0.0.1", None, "same", PRIV),
    (9, 2, "b", "10.0.0.1", None, "same", PRIV),
    (10, 5, "e", "10.0.0.5", Some("#spam"), "ok", CHAN),
    (11, 5, "e", "10.0.0.5", Some("#spam"), "ok", CHAN),
    (12, 1, "a", "10.0.0.1", Some("#spam"), "buy", CHAN),
    (20, 1, "a", "10.0.0.1", Some("#spam"), "buy", CHAN),
    (31, 1, "a", "10.0.0.1", Some("#spam"), "cheap", CHAN),
    (32, 6, "f", "10.0.0.6", Some("#other"), "buy", CHAN),
    (33, 6, "f", "10.0.0.6", Some("#other"), "buy", CHAN),
    (34, 6, "f", "10.0.0.6", Some("#spam"), "cheap", CHAN),
    (40, 3, "c", "10.0.0.2", Some("#two"), "x y", CHAN),
    (45, 3, "c", "10.0.0.2", Some("#two"), "x y", CHAN),
    (56, 3, "c", "10.0.0.2", Some("#two"), "x y", CHAN),
    (57, 4, "d", "10.0.0.3", Some("#spam"), "hello all", CHAN),
    (60, 7, "g", "10.0.0.9", Some("#spam"), "free coins", CHAN),
    (61, 8, "h", "10.0.0.9", Some("#spam"), "FREE COINS", CHAN),
    (62, 9, "i", "10.0.0.9", Some("#spam"), "free coins", CHAN),
    (63, 8, "h", "10.0.0.9", Some("#spam"), "free coins", CHAN),
    (
        70,
        10,
        "j",
        "10.0.0.10",
        Some("#spam"),
        "see spam.example",
        target::PART,
    ),
    (
        71,
        10,
        "j",
        "10.0.0.10",
        Some("#spam"),
        "spam.example!",
        target::CHAN_NOT,
    ),
    (
        72,
        11,
        "k",
        "10.0.0.11",
        Some("#spam"),
        "ACTION visits spam.example",
        target::CTCP_CHAN,
    ),
    (
        73,
        11,
        "k",
        "10.0.0.11",
        Some("#spam"),
        "bye from spam.example",
        target::QUIT,
    ),
    (
        73,
        11,
        "k",
        "10.0.0.11",
        Some("#two"),
        "bye from spam.example",
        target::QUIT,
    ),
    (74, 12, "l", "10.0.0.12", None, "spam.example", PRIV),
];

/// `python3 tests/parity/dronescan_spam.py`.
const EXPECTED: [&str; 8] = [
    "1 pills a #spam \"cheap buy\"",
    "20 global a #spam \"buy\"",
    "31 pills a #spam \"cheap\"",
    "34 global f #spam \"cheap\"",
    "62 flood g #spam \"free coins\"",
    "63 flood g #spam \"free coins\"",
    "71 leave j #spam \"spam.example!\"",
    "73 leave k #spam \"bye from spam.example\"",
];

#[test]
fn the_golden_scenario_fires_as_gnuworld() {
    let mut s = engine(&tables());
    let mut got = Vec::new();
    for (t, session, nick, ip, channel, text, bit) in STEPS {
        let a = actor(session, nick, ip);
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
