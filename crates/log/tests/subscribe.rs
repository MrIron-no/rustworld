//! Log subscriptions: a module instance receiving its own log records.

#![allow(clippy::unwrap_used)]

use rustworld_log::config::LogConfig;
use rustworld_log::runtime::emit;
use rustworld_log::subscribe::{LogRecord, MAX_RECORD_BYTES, QUEUE_CAPACITY};
use rustworld_log::{LogHandle, LogSubscriber};
use tokio::sync::mpsc::Receiver;
use tracing::{Dispatch, Level};

fn setup() -> (Dispatch, LogHandle, LogSubscriber) {
    let (sub, handle) = rustworld_log::build(&LogConfig::default()).unwrap();
    let subscriber = handle.take_subscriber().unwrap();
    (Dispatch::new(sub), handle, subscriber)
}

fn drain(rx: &mut Receiver<LogRecord>) -> Vec<LogRecord> {
    let mut out = Vec::new();
    while let Ok(r) = rx.try_recv() {
        out.push(r);
    }
    out
}

#[test]
fn delivers_own_instance_records_at_or_above_the_level() {
    let (dispatch, _handle, subs) = setup();
    let (_sub, mut rx) = subs.subscribe("ccontrol", Level::INFO);
    tracing::dispatcher::with_default(&dispatch, || {
        emit(
            "module::ccontrol",
            Level::WARN,
            &["message", "user"],
            [Some(&"kept"), Some(&"nick")],
        );
        rustworld_log::runtime::emit_message(
            "module::ccontrol::limits",
            tracing::Level::INFO,
            "child",
        );
        rustworld_log::runtime::emit_message(
            "module::ccontrol",
            tracing::Level::DEBUG,
            "too verbose",
        );
        rustworld_log::runtime::emit_message(
            "module::ccontrolx",
            tracing::Level::ERROR,
            "other instance",
        );
        rustworld_log::runtime::emit_message(
            "module::other",
            tracing::Level::ERROR,
            "other module",
        );
        tracing::error!(target: "rustworld::core", "core");
        rustworld_log::runtime::emit_message("module", tracing::Level::ERROR, "bare");
    });
    assert_eq!(
        drain(&mut rx),
        vec![
            LogRecord {
                target: "module::ccontrol".into(),
                level: Level::WARN,
                text: "kept user=nick".into(),
            },
            LogRecord {
                target: "module::ccontrol::limits".into(),
                level: Level::INFO,
                text: "child".into(),
            },
        ]
    );
}

#[test]
fn delivers_below_the_configured_log_level() {
    // The default level is info; a subscription at debug still sees debug records of its instance.
    let (dispatch, _handle, subs) = setup();
    let (_sub, mut rx) = subs.subscribe("ccontrol", Level::DEBUG);
    tracing::dispatcher::with_default(&dispatch, || {
        rustworld_log::runtime::emit_message("module::ccontrol", tracing::Level::DEBUG, "debug");
        rustworld_log::runtime::emit_message("module::ccontrol", tracing::Level::TRACE, "trace");
    });
    let got: Vec<_> = drain(&mut rx).into_iter().map(|r| r.text).collect();
    assert_eq!(got, vec!["debug"]);
}

#[test]
fn text_is_sanitized() {
    let (dispatch, _handle, subs) = setup();
    let (_sub, mut rx) = subs.subscribe("ccontrol", Level::INFO);
    tracing::dispatcher::with_default(&dispatch, || {
        emit(
            "module::ccontrol",
            Level::WARN,
            &["message", "v"],
            [Some(&"x\0y\x02"), Some(&"a\r\nb")],
        );
    });
    assert_eq!(drain(&mut rx)[0].text, "x y\x02 v=a  b");
}

#[test]
fn a_full_queue_drops_and_counts() {
    let (dispatch, _handle, subs) = setup();
    let (sub, mut rx) = subs.subscribe("ccontrol", Level::INFO);
    tracing::dispatcher::with_default(&dispatch, || {
        for i in 0..QUEUE_CAPACITY + 10 {
            rustworld_log::runtime::emit_message(
                "module::ccontrol",
                tracing::Level::INFO,
                &format!("line {i}"),
            );
        }
    });
    assert_eq!(drain(&mut rx).len(), QUEUE_CAPACITY);
    assert_eq!(sub.dropped(), 10);
    assert_eq!(QUEUE_CAPACITY, 256);
}

#[test]
fn dropping_the_subscription_unsubscribes() {
    let (dispatch, handle, subs) = setup();
    let (sub, mut rx) = subs.subscribe("ccontrol", Level::INFO);
    assert_eq!(handle.subscriptions(), 1);
    drop(sub);
    assert_eq!(handle.subscriptions(), 0);
    tracing::dispatcher::with_default(&dispatch, || {
        rustworld_log::runtime::emit_message("module::ccontrol", tracing::Level::WARN, "after");
    });
    // The sender went with the registration: the stream is closed and empty.
    assert!(matches!(
        rx.try_recv(),
        Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
    ));
}

#[test]
fn two_instances_each_get_their_own() {
    let (dispatch, _handle, subs) = setup();
    let (_a, mut rx_a) = subs.subscribe("a", Level::INFO);
    let (_b, mut rx_b) = subs.subscribe("b", Level::INFO);
    tracing::dispatcher::with_default(&dispatch, || {
        rustworld_log::runtime::emit_message("module::a", tracing::Level::INFO, "for a");
        rustworld_log::runtime::emit_message("module::b", tracing::Level::INFO, "for b");
    });
    assert_eq!(drain(&mut rx_a)[0].text, "for a");
    assert_eq!(drain(&mut rx_b).len(), 1);
}

#[tokio::test]
async fn records_emitted_while_handling_a_record_are_not_delivered_back() {
    let (dispatch, _handle, subs) = setup();
    let (_a, mut rx_a) = subs.subscribe("a", Level::INFO);
    let (_b, mut rx_b) = subs.subscribe("b", Level::INFO);
    let _guard = tracing::dispatcher::set_default(&dispatch);
    rustworld_log::subscribe::handling_log_record("a", async {
        rustworld_log::runtime::emit_message("module::a", tracing::Level::INFO, "echo");
        tokio::task::yield_now().await;
        rustworld_log::runtime::emit_message("module::a", tracing::Level::INFO, "echo after await");
        // Only the handling instance is shielded.
        rustworld_log::runtime::emit_message("module::b", tracing::Level::INFO, "for b");
    })
    .await;
    rustworld_log::runtime::emit_message("module::a", tracing::Level::INFO, "outside");
    let got: Vec<_> = drain(&mut rx_a).into_iter().map(|r| r.text).collect();
    assert_eq!(got, vec!["outside"]);
    assert_eq!(drain(&mut rx_b).len(), 1);
}

#[test]
fn resubscribing_at_a_new_level_after_unsubscribing_works() {
    let (dispatch, _handle, subs) = setup();
    let (sub, _rx) = subs.subscribe("ccontrol", Level::ERROR);
    drop(sub);
    let (_sub, mut rx) = subs.subscribe("ccontrol", Level::DEBUG);
    tracing::dispatcher::with_default(&dispatch, || {
        rustworld_log::runtime::emit_message("module::ccontrol", tracing::Level::DEBUG, "d");
    });
    assert_eq!(drain(&mut rx).len(), 1);
}

#[test]
fn long_text_is_cut_at_4096_bytes_with_an_ellipsis() {
    let (dispatch, _handle, subs) = setup();
    let (_sub, mut rx) = subs.subscribe("ccontrol", Level::INFO);
    // A multi-byte char straddles the cut, which must fall on a char boundary.
    let big = format!("{}{}", "a".repeat(4092), "é".repeat(1 << 19));
    tracing::dispatcher::with_default(&dispatch, || {
        emit(
            "module::ccontrol",
            Level::INFO,
            &["message", "field"],
            [Some(&"m"), Some(&big.as_str())],
        );
    });
    let text = drain(&mut rx).remove(0).text;
    assert!(text.len() <= MAX_RECORD_BYTES, "{} bytes", text.len());
    assert!(text.len() > MAX_RECORD_BYTES - 8);
    assert!(text.starts_with("m field=aaa"));
    assert!(text.ends_with('…'));
    assert_eq!(MAX_RECORD_BYTES, 4096);
}

#[test]
fn short_text_is_not_cut() {
    let (dispatch, _handle, subs) = setup();
    let (_sub, mut rx) = subs.subscribe("ccontrol", Level::INFO);
    let exact = "b".repeat(MAX_RECORD_BYTES);
    tracing::dispatcher::with_default(&dispatch, || {
        rustworld_log::runtime::emit_message("module::ccontrol", tracing::Level::INFO, &exact);
    });
    assert_eq!(drain(&mut rx).remove(0).text, exact);
}

/// Subscribing and unsubscribing from several threads at once must leave the level filter
/// matching the subscriptions that remain: when subscriptions end while others start, the ones
/// that start must get their records.
#[test]
fn concurrent_subscribe_and_unsubscribe_keep_live_subscriptions_enabled() {
    const PAIRS: usize = 2;
    const ROUNDS: usize = 5000;
    let (dispatch, _handle, subs) = setup();
    // Every thread passes each step of every round together.
    let step = std::sync::Barrier::new(2 * PAIRS);
    let missed = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for pair in 0..PAIRS {
            let (subs, dispatch, step, missed) = (&subs, &dispatch, &step, &missed);
            // With a single dispatcher registered, tracing rebuilds the callsite interest against
            // the calling thread's default: each thread must run under the test's dispatcher.
            s.spawn(move || {
                tracing::dispatcher::with_default(dispatch, || {
                    // Ends a subscription each round while its partner starts one.
                    let leaver = format!("gone{pair}");
                    for _ in 0..ROUNDS {
                        let sub = subs.subscribe(&leaver, Level::INFO);
                        step.wait();
                        drop(sub);
                        step.wait(); // settled
                        step.wait(); // logged
                        step.wait(); // checked
                    }
                })
            });
            s.spawn(move || {
                tracing::dispatcher::with_default(dispatch, || {
                    for _ in 0..ROUNDS {
                        step.wait();
                        let (sub, mut rx) = subs.subscribe("keeper", Level::INFO);
                        step.wait(); // settled
                        if pair == 0 {
                            rustworld_log::runtime::emit_message(
                                "module::keeper",
                                tracing::Level::INFO,
                                "hello",
                            );
                        }
                        step.wait(); // logged
                        // Every keeper's subscription matches the one record.
                        if drain(&mut rx).len() != 1 {
                            missed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        step.wait(); // checked
                        drop(sub);
                    }
                })
            });
        }
    });
    assert_eq!(missed.into_inner(), 0);
}

#[test]
fn the_subscriber_is_handed_out_once() {
    let (_sub, handle) = rustworld_log::build(&LogConfig::default()).unwrap();
    let clone = handle.clone();
    assert!(handle.take_subscriber().is_some());
    assert!(handle.take_subscriber().is_none());
    assert!(clone.take_subscriber().is_none());
}
