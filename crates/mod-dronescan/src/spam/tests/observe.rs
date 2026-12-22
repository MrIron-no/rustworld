//! What the engine leaves behind and how it holds up: the logs (`dc` = dronescan.cc; GNUWorld's log4cplus files), the
//! metrics, the load warnings, the repeat caps, the timers and the ASCII pattern classes.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustworld_core::NetEvent;
use rustworld_mesh::{Action, SessionId};
use tracing::Event;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{Layer, Registry};

use super::wire::{T, tables, with_action};
use super::*;
use crate::spam::pattern::Pattern;
use crate::spam::repeats::{MAX_ENTRIES, MAX_OCCURRENCES, RepeatEntry, Repeats};
use crate::spam::score::Occurrence;
use crate::spam::wire::Pending;

/// Every event's target and message.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

struct Capture(Seen);

struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            value.clone_into(&mut self.0);
        }
    }
}

impl<S: tracing::Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut m = Message(String::new());
        event.record(&mut m);
        self.0
            .lock()
            .unwrap()
            .push((event.metadata().target().to_owned(), m.0));
    }
}

/// The log lines of `target` that `deliver` leaves while `f` runs on `t`.
async fn logged<F>(t: &mut T, target: &str, f: F) -> Vec<String>
where
    F: AsyncFnOnce(&mut T),
{
    let seen = Seen::default();
    let subscriber = Registry::default().with(Capture(Arc::clone(&seen)));
    let guard = tracing::subscriber::set_default(subscriber);
    f(t).await;
    drop(guard);
    let lines = seen.lock().unwrap();
    lines
        .iter()
        .filter(|(t, _)| t == target)
        .map(|(_, m)| m.clone())
        .collect()
}

/// dc:3381-3393 (log4cplus `ds.event`): the `[S]` line with the whole trigger text goes to the `event` log.
#[tokio::test(start_paused = true)]
async fn the_event_log_has_the_whole_line() {
    let mut t = T::new(&tables("^x", target::CHAN_PRIV)).await;
    let text = format!("x{}", "y".repeat(300));
    let lines = logged(&mut t, "module::dronescan::event", async |t: &mut T| {
        t.chan(1, &text).await;
    })
    .await;
    assert_eq!(
        lines,
        [format!(
            "[S] r1: spammer!sp@spam.example 10.1.1.1 in #spam by E -> report only - \"{text}\""
        )]
    );
}

/// dc:3474-3505 (log4cplus `ds.spam.action`): each action's outcome, in GNUWorld's words, goes to the `action` log.
#[tokio::test(start_paused = true)]
async fn the_action_log_has_each_action() {
    let mut tb = with_action("buy", target::CHAN_PRIV, action(1, "g", "GLINE"));
    tb.actions.push(action(2, "k", "KILL"));
    tb.rule_actions.push(bind(2, 1, 2, "KILL"));
    let mut t = T::new(&tb).await;
    let lines = logged(&mut t, "module::dronescan::action", async |t: &mut T| {
        t.chan(1, "buy").await;
    })
    .await;
    assert_eq!(
        lines,
        [
            "SPAM[GLINE] Queued GLINE for spammer!sp@spam.example (10.1.1.1) by E - mask: *@10.1.1.1 - duration: \
             3600s - rule 'r1' - reason: Spam detected",
            "SPAM[KILL] Killed spammer!sp@spam.example (10.1.1.1) by E - rule 'r1' - reason: Spam detected",
        ]
    );
}

fn counter(t: &T, (family, help, labels): crate::metrics::Family, values: &[&str]) -> u64 {
    t.ctx
        .metrics()
        .counter(family, help, labels)
        .unwrap()
        .with(values)
        .get()
}

/// The metrics: matches by event type, rule fires, actions by type and outcome.
#[tokio::test(start_paused = true)]
async fn the_metrics_count_matches_fires_and_actions() {
    let mut tb = with_action("buy", target::CHAN_PRIV, action(1, "k", "KILL"));
    tb.events
        .push(repeat_event(2, "rep", target::CHAN_PRIV, 1, 0, 60));
    let mut t = T::new(&tb).await;
    t.chan(1, "buy").await;
    t.chan(4, "buy").await;
    use crate::metrics::{SPAM_ACTIONS, SPAM_FIRES, SPAM_MATCHES};
    assert_eq!(counter(&t, SPAM_MATCHES, &["text"]), 2);
    assert_eq!(counter(&t, SPAM_MATCHES, &["text_repeat"]), 2);
    assert_eq!(counter(&t, SPAM_FIRES, &[]), 2);
    assert_eq!(counter(&t, SPAM_ACTIONS, &["kill", "done"]), 1);
    assert_eq!(counter(&t, SPAM_ACTIONS, &["kill", "skipped"]), 1);
}

/// dc:3166 kept: a rule of threshold 0 or less is warned of, by name, at load (and REHASH), and still fires.
#[tokio::test(start_paused = true)]
async fn a_non_positive_threshold_is_warned_of() {
    let mut tb = tables("buy", target::CHAN_PRIV);
    tb.rules[0].threshold = 0;
    tb.rules.push(rule(2, "fine", 3));
    let mut t = T::new(&tb).await;
    let lines = logged(&mut t, "module::dronescan::log", async |t: &mut T| {
        crate::spam::wire::log_load_warnings(&t.ctx, &t.m.spam, &[]);
    })
    .await;
    assert_eq!(
        lines,
        [
            "spam rule r1 has threshold 0: it fires on every text in its scope, whether anything matched or not"
        ]
    );
    t.chan(1, "hello").await;
    assert_eq!(t.take().await.0.len(), 1);
}

/// The caps (proposed deviation): an entry keeps its newest [`MAX_OCCURRENCES`], its participants following.
#[test]
fn a_repeat_entry_keeps_its_newest_occurrences() {
    let mut e = RepeatEntry::default();
    let (a, b) = (actor(1, "a", "10.0.0.1"), actor(2, "b", "10.0.0.2"));
    assert!(!e.push(Occurrence {
        ts: 0,
        actor: a.clone()
    }));
    for n in 1..MAX_OCCURRENCES {
        assert!(
            !e.push(Occurrence {
                ts: 1,
                actor: b.clone()
            }),
            "{n}"
        );
    }
    assert_eq!(e.participants.len(), 2);
    assert!(e.push(Occurrence {
        ts: 2,
        actor: b.clone()
    }));
    assert_eq!(e.occurrences.len(), MAX_OCCURRENCES);
    assert_eq!(
        e.participants.keys().copied().collect::<Vec<_>>(),
        [SessionId(2)]
    );
    assert_eq!(e.participants[&SessionId(2)].0, MAX_OCCURRENCES);
    e.evict(62, 60);
    assert!(e.occurrences.is_empty() && e.participants.is_empty());
}

/// The caps: at [`MAX_ENTRIES`] texts a new one drops the one that expires first.
#[test]
fn the_repeat_table_drops_the_oldest_text_at_its_cap() {
    let mut r = Repeats::new();
    for n in 0..MAX_ENTRIES {
        let key = format!("k{n}");
        assert!(!r.entry(&key).1);
        r.set_expiry(&key, i64::try_from(n).unwrap() + 100);
    }
    assert!(r.entry("new").1);
    assert_eq!(r.len(), MAX_ENTRIES);
    assert!(r.iter().all(|(k, _)| k != "k0"));
    r.sweep(i64::try_from(MAX_ENTRIES).unwrap() + 98);
    assert_eq!(r.len(), 2);
}

/// A bitten cap is warned of at most once a minute.
#[tokio::test(start_paused = true)]
async fn a_bitten_cap_is_warned_of_once_a_minute() {
    let mut t = T::new(&tables("buy", target::CHAN_PRIV)).await;
    let lines = logged(&mut t, "module::dronescan::log", async |t: &mut T| {
        t.m.spam_cap_bit(&t.ctx);
        t.m.spam_cap_bit(&t.ctx);
        tokio::time::advance(Duration::from_secs(60)).await;
        t.m.spam_cap_bit(&t.ctx);
    })
    .await;
    assert_eq!(lines.len(), 2, "{lines:?}");
}

/// A sweep that lost its timer is armed again at the next event; an action whose timer was refused runs at the next
/// event once due; an armed action whose timer never fired is dropped by the sweep an hour after it was due.
#[tokio::test(start_paused = true)]
async fn lost_timers_are_recovered() {
    let mut t = T::new(&tables("buy", target::CHAN_PRIV)).await;
    t.m.spam_sweep_timer = None;
    let pending = |due_ms| Pending {
        action: crate::spam::report::Resolved {
            action_type: "KILL".to_owned(),
            reason: "r".to_owned(),
            duration: 0,
            delay: 5,
            prefix_auto: true,
        },
        actor: actor(1, "spammer", "10.1.1.1"),
        rule: "r1".to_owned(),
        detector: "E".to_owned(),
        due_ms,
    };
    t.m.spam_unarmed.push(pending(0));
    t.deliver(NetEvent::Timer { id: 123_456 }).await;
    assert!(t.m.spam_sweep_timer.is_some());
    assert!(t.m.spam_unarmed.is_empty());
    let kills = t.take().await.1;
    assert!(
        matches!(kills.as_slice(), [Action::Kill { .. }]),
        "{kills:?}"
    );
    t.m.spam_pending.insert(777, pending(0));
    let id = t.m.spam_sweep_timer.unwrap();
    t.deliver(NetEvent::Timer { id }).await;
    assert!(t.m.spam_pending.is_empty());
    assert!(t.take().await.1.is_empty());
}

/// PCRE2 without UTF or UCP (GNUWorld's `pcre2_compile` with no flags, dc:2497): `\d`, `\w`, `\s` and `\b` are ASCII,
/// `.` is one byte, `(?i)` folds ASCII only.
#[test]
fn pattern_classes_are_ascii() {
    let m = |p: &str, text: &str| Pattern::compile(p, false).unwrap().is_match(text);
    assert!(!m(r"^\w$", "é"));
    assert!(!m(r"^\d+$", "١٢"));
    assert!(!m(r"\s", "a\u{a0}b"));
    assert!(m(r"\bfoo\b", "éfooé"));
    assert!(m(r"^.{2}$", "é"));
    assert!(m("é", "café"));
    assert!(!m("(?i)É", "é"));
    assert!(m("(?i)CAFE", "cafe"));
    assert!(Pattern::compile("^é", true).unwrap().is_match("é!"));
}
