//! The sweep after a `Resync`, or a `Ready` once this load has burst (T31, re-audit 2026-12-23): the enforcement of
//! `doTheRightThing` without its auto-topic and without marking the channel used, at most once per
//! `connection_check_frequency`, its acts paced.

use super::*;
use crate::channel::sweep::{SWEEP_BURST, SWEEP_INTERVAL};

/// A wall-clock time in milliseconds for the rate limit.
const T: u64 = 1_700_000_000_000;

/// The window: `connection_check_frequency`, 10 seconds by default.
const WINDOW: u64 = 10_000;

/// `#cs-a` with X opped and alice opped, `#cs-b` with X not opped, both held with X in them, under `flags`.
async fn swept(
    test: &str,
    flags: u32,
) -> Option<(
    Cservice,
    Ctx,
    HostLog,
    Arc<State>,
    crate::store::testdb::TestDb,
)> {
    let net = users()
        .member("#cs-a", 1000, true, false)
        .member("#cs-a", 1, true, false)
        .member("#cs-b", 1000, false, false)
        .build();
    let setup = format!("UPDATE channels SET flags = {flags} WHERE name IN ('#cs-a', '#cs-b')");
    let (mut m, ctx, log, net, db) = started(test, &setup, net).await?;
    for name in ["#cs-a", "#cs-b"] {
        let id = chan(&m, name);
        let c = m.cache.channel_mut(id).unwrap();
        c.rt.in_chan = true;
        c.rt.last_used = 5;
        c.rt.last_topic = 0;
        c.record.description = "Welcome".into();
    }
    let _ = log.take().await;
    Some((m, ctx, log, net, db))
}

/// The deop of alice on `#cs-a`.
fn deop_alice() -> Action {
    mode(Source::PseudoAct(ME), "#cs-a", "-o", &["alice"])
}

/// The reop of X on `#cs-b`.
fn reop_b() -> [Action; 2] {
    [
        mode(Source::Server, "#cs-b", "+R", &[]),
        mode(Source::Server, "#cs-b", "+o", &["X"]),
    ]
}

/// A sweep reops X and deops under NOOP as one paced batch; it sets no topic under AUTOTOPIC and leaves `last_used`
/// and the last topic time alone.
#[tokio::test]
async fn a_sweep_sets_no_topic_and_leaves_last_used() {
    let flags = channel_flags::F_NOOP | channel_flags::F_AUTOTOPIC;
    let Some((mut m, ctx, log, net, _db)) = swept("sweep_no_topic", flags).await else {
        return;
    };
    m.sweep_channels(&ctx, &net, NOW, true);
    let (plain, paced) = log.take().await;
    assert_eq!(plain, [], "nothing sent unpaced");
    assert_eq!(paced.len(), 1);
    assert_eq!(paced[0].per_interval, SWEEP_BURST);
    assert_eq!(paced[0].interval, SWEEP_INTERVAL);
    let [r, o] = reop_b();
    assert_eq!(paced[0].actions, [deop_alice(), r, o]);
    assert!(
        !paced[0]
            .actions
            .iter()
            .any(|a| matches!(a, Action::Topic { .. })),
        "no auto-topic"
    );
    for name in ["#cs-a", "#cs-b"] {
        let c = m.cache.channel(chan(&m, name)).unwrap();
        assert_eq!(c.rt.last_used, 5, "{name}: not marked used");
        assert_eq!(c.rt.last_topic, 0, "{name}: no topic time");
    }
}

/// STRICTOP: the ops without access deopped, alice (not logged in) among them; nothing at all is sent when there is
/// nothing to do.
#[tokio::test]
async fn a_sweep_under_strictop_and_with_nothing_to_do() {
    let Some((mut m, ctx, log, net, _db)) =
        swept("sweep_strictop", channel_flags::F_STRICTOP).await
    else {
        return;
    };
    m.sweep_channels(&ctx, &net, NOW, false);
    let (plain, paced) = log.take().await;
    assert_eq!(plain, []);
    assert_eq!(paced.len(), 1);
    assert_eq!(
        paced[0].actions,
        [deop_alice()],
        "#cs-b skipped: X not opped"
    );
    let Some((mut m, ctx, log, _, _db2)) = swept("sweep_nothing", 0).await else {
        return;
    };
    let net = Arc::new(
        users()
            .member("#cs-a", 1000, true, false)
            .member("#cs-b", 1000, true, false)
            .build(),
    );
    m.sweep_channels(&ctx, &net, NOW, true);
    assert_eq!(log.take().await, (vec![], vec![]));
}

/// Two `Resync`s inside `connection_check_frequency` sweep once; the second marks a sweep due, which the reop timer
/// runs at its first tick once the window has passed (a tick inside it keeps it due), and only once.
#[tokio::test]
async fn resyncs_inside_the_window_sweep_once() {
    let Some((mut m, ctx, log, net, _db)) = swept("sweep_window", channel_flags::F_NOOP).await
    else {
        return;
    };
    m.request_sweep(&ctx, &net, T, NOW);
    let (_, paced) = log.take().await;
    assert_eq!(paced.len(), 1, "the first sweeps at once");
    m.request_sweep(&ctx, &net, T + 1_000, NOW);
    assert_eq!(log.take().await, (vec![], vec![]), "inside the window: due");
    m.reop_tick(&ctx, &net, T + WINDOW - 1, NOW);
    let (plain, paced) = log.take().await;
    assert_eq!(plain, reop_b(), "the reop pass alone");
    assert_eq!(paced, [], "still inside the window");
    m.reop_tick(&ctx, &net, T + WINDOW, NOW);
    let (plain, paced) = log.take().await;
    assert_eq!(plain, reop_b(), "the reop pass");
    assert_eq!(paced.len(), 1, "the due sweep");
    assert_eq!(
        paced[0].actions,
        [deop_alice()],
        "X's reop is the reop pass's"
    );
    m.reop_tick(&ctx, &net, T + 3 * WINDOW, NOW);
    let (_, paced) = log.take().await;
    assert_eq!(paced, [], "nothing due");
    m.request_sweep(&ctx, &net, T + 3 * WINDOW, NOW);
    let (_, paced) = log.take().await;
    assert_eq!(paced.len(), 1, "a window later: at once");
}

/// The events: a `Resync` sweeps, the first `Ready` bursts, and a `Ready` after the burst sweeps when the window
/// allows (here: due, for the Resync swept just now).
#[tokio::test]
async fn resync_and_ready_request_the_sweep() {
    let Some((mut m, ctx, log, net, _db)) = swept("sweep_events", channel_flags::F_NOOP).await
    else {
        return;
    };
    deliver(&mut m, &ctx, &net, NetEvent::Resync, 1).await;
    let (_, paced) = log.take().await;
    assert_eq!(paced.len(), 1);
    assert!(paced[0].actions.contains(&deop_alice()));
    deliver(&mut m, &ctx, &net, NetEvent::Ready, 2).await;
    let (plain, _) = log.take().await;
    assert!(
        plain
            .iter()
            .any(|a| matches!(a, Action::Mode { modes, .. } if modes == "+R")),
        "the first Ready bursts: {plain:?}"
    );
    deliver(&mut m, &ctx, &net, NetEvent::Ready, 3).await;
    assert_eq!(log.take().await, (vec![], vec![]), "inside the window");
    assert!(m.sweep_due);
}
