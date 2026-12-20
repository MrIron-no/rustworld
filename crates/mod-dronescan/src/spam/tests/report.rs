//! A fire's actions and its `[S]` line: `fireRuleActions`, `buildSpamReportLine` and the sanitisers (`dc` =
//! dronescan.cc 3196-3352).

use super::*;
use crate::spam::graph::{Binding, RuleNode};
use crate::spam::report::{
    REPORT_TEXT_MAX, ReportFields, Resolved, report_line, resolve, sanitize_for_log,
    sanitize_for_report,
};

fn node(bindings: Vec<Binding>) -> RuleNode {
    RuleNode {
        rule: rule(1, "r1", 10),
        events: Vec::new(),
        actions: bindings,
        channels: Vec::new(),
    }
}

fn binding(id: i32, act: SpamAction) -> Binding {
    Binding {
        binding: bind(id, 1, act.id, &act.action_type),
        action: act,
    }
}

fn rng() -> StdRng {
    StdRng::seed_from_u64(3)
}

/// dc:3317-3349: the binding's reason, duration and delay win over the action's; an empty reason is none; the defaults
/// are `Spam detected` and 3600 seconds; a disabled action is left out; the type is the binding's.
#[test]
fn actions_resolve_with_overrides_and_defaults() {
    let mut g = binding(1, action(1, "g", "GLINE"));
    g.action.reason = Some("bad".to_owned());
    g.action.delay = 5;
    let mut overridden = binding(2, action(2, "g2", "GLINE"));
    overridden.binding.action_reason_override = Some("over".to_owned());
    overridden.binding.action_duration_override = Some(60);
    overridden.binding.delay_override = Some(0);
    overridden.action.delay = 30;
    let mut defaults = binding(3, action(3, "k", "KILL"));
    defaults.action.duration = None;
    defaults.action.reason = Some(String::new());
    defaults.binding.action_reason_override = Some(String::new());
    let mut off = binding(4, action(4, "off", "KILL"));
    off.action.enabled = false;
    let mut retyped = binding(5, action(5, "was-gline", "GLINE"));
    retyped.binding.action_type = "KILL".to_owned();
    let got = resolve(
        &node(vec![g, overridden, defaults, off, retyped]),
        &mut rng(),
    );
    let want = |t: &str, r: &str, duration, delay| Resolved {
        action_type: t.to_owned(),
        reason: r.to_owned(),
        duration,
        delay,
        prefix_auto: true,
    };
    assert_eq!(
        got,
        [
            want("GLINE", "bad", 3600, 5),
            want("GLINE", "over", 60, 0),
            want("KILL", "Spam detected", 3600, 0),
            want("KILL", "Spam detected", 3600, 0),
        ]
    );
}

/// dc:3337-3343: with both `rand_min` and `rand_max` the delay gains a draw between them (either way round); with one
/// of them it does not.
#[test]
fn the_jitter_draws_between_rand_min_and_rand_max() {
    let mut r = rng();
    for (min, max) in [(Some(10), Some(20)), (Some(20), Some(10))] {
        let mut b = binding(1, action(1, "g", "GLINE"));
        b.action.delay = 100;
        b.action.rand_min = min;
        b.action.rand_max = max;
        let rule = node(vec![b]);
        let delays: std::collections::BTreeSet<i64> =
            (0..400).map(|_| resolve(&rule, &mut r)[0].delay).collect();
        assert_eq!(delays, (110..=120).collect());
    }
    let mut b = binding(1, action(1, "g", "GLINE"));
    b.action.rand_max = Some(20);
    assert_eq!(resolve(&node(vec![b]), &mut r)[0].delay, 0);
}

fn fields<'a>(channels: &'a str) -> ReportFields<'a> {
    ReportFields {
        rule: "flood-repeat",
        nick: "nick",
        user: "user",
        host: "host",
        ip: "1.2.3.4",
        channels,
        detected_by: "NetGuy",
    }
}

fn resolved(t: &str, duration: i64, delay: i64) -> Resolved {
    Resolved {
        action_type: t.to_owned(),
        reason: "r".to_owned(),
        duration,
        delay,
        prefix_auto: true,
    }
}

/// dc:3260-3283, with SPAM.md's examples ("Console reporting").
#[test]
fn the_report_line_is_gnuworlds() {
    let both = [resolved("GLINE", 3600, 0), resolved("KILL", 3600, -1)];
    assert_eq!(
        report_line(&fields("#chan1,#chan2"), "spam text here", &both),
        "[S] flood-repeat: nick!user@host 1.2.3.4 in #chan1,#chan2 by NetGuy -> GLINE 3600s (now), KILL (now) - \
         \"spam text here\""
    );
    assert_eq!(
        report_line(
            &fields("#chan1"),
            "spam text",
            &[resolved("GLINE", 3600, 30)]
        ),
        "[S] flood-repeat: nick!user@host 1.2.3.4 in #chan1 by NetGuy -> GLINE 3600s (in 30s) - \"spam text\""
    );
    let mut f = fields("#chan1");
    f.detected_by = "E";
    assert_eq!(
        report_line(&f, "spam text", &[]),
        "[S] flood-repeat: nick!user@host 1.2.3.4 in #chan1 by E -> report only - \"spam text\""
    );
    assert_eq!(
        report_line(&fields(""), "", &[resolved("KILL", 1, 5)]),
        "[S] flood-repeat: nick!user@host 1.2.3.4 in (no channel) by NetGuy -> KILL (in 5s)"
    );
}

/// dc:3196-3221: control characters, DEL and C1 become spaces; the report keeps 200 bytes and adds `...` only to a
/// longer text; the log keeps it all.
#[test]
fn trigger_text_is_sanitised_and_cut() {
    assert_eq!(
        sanitize_for_log("a\u{2}b\r\nc\u{7f}d\u{85}e é"),
        "a b  c d e é"
    );
    let exact = "x".repeat(REPORT_TEXT_MAX);
    assert_eq!(sanitize_for_report(&exact), exact);
    let long = format!("{exact}yz");
    assert_eq!(sanitize_for_report(&long), format!("{exact}..."));
    assert_eq!(sanitize_for_log(&long), long);
    // A cut inside a character goes back to its start.
    let wide = format!("{}é", "x".repeat(REPORT_TEXT_MAX - 1));
    assert_eq!(
        sanitize_for_report(&wide),
        format!("{}...", "x".repeat(REPORT_TEXT_MAX - 1))
    );
}
