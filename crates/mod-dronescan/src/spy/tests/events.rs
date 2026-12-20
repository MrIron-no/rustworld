//! The module's wiring of the spies (R lib.rs, `spy::wire`): spies introduced once per link at `Ready`, every live
//! spy quit at `Shutdown`, the minute's sweep armed again each time and run only while RUNNING, and a landed spy
//! taken in (dc:400-402, 1145-1148, 1157-1169, 3646-3662).

use rustworld_core::{NetEvent, PoolEvent};
use rustworld_mesh::Action;

use super::wire::{SECOND, SPY, fixture, spy_net};
use crate::commands::tests::Fixture;
use crate::spy::{QUIT_REASONS, Spawning};

/// The module log's "not introduced" lines since the last call.
fn not_introduced(f: &Fixture) -> usize {
    let (_, log) = f.take_logs();
    log.iter().filter(|l| l.contains("not introduced")).count()
}

/// dc:400-402: the spies are introduced at the first `Ready` of a link, not at a `Ready` that finds the module
/// RUNNING; a link lost and up again introduces them again.
#[tokio::test]
async fn ready_introduces_the_spies_once_per_link() {
    let Some(mut f) =
        Fixture::new_on("ready_introduces_the_spies_once_per_link", "", spy_net()).await
    else {
        return;
    };
    for line in [
        "SPAM S A spyone spy spy.example 10.9.0.1 x",
        "SPAM S A spytwo spy spy.example 10.9.0.2 x",
    ] {
        assert!(!f.send(1, line).await.is_empty());
    }
    f.take_logs();
    // The test network has no service grant: each introduce is asked and refused, and logged.
    f.deliver(NetEvent::Ready).await;
    assert_eq!(not_introduced(&f), 2);
    f.deliver(NetEvent::Ready).await;
    assert_eq!(not_introduced(&f), 0);
    f.deliver(NetEvent::LinkLost {
        reason: "test".to_owned(),
    })
    .await;
    f.deliver(NetEvent::Ready).await;
    assert_eq!(not_introduced(&f), 2);
}

/// dc:1145-1148, 4287-4306: at shutdown every live spy is quit with one of GNUWorld's reasons.
#[tokio::test]
async fn shutdown_quits_every_live_spy() {
    let Some(mut f) = fixture("shutdown_quits_every_live_spy", "").await else {
        return;
    };
    f.deliver(NetEvent::Shutdown {
        reason: "bye".to_owned(),
    })
    .await;
    let spies = &f.module_mut().spies;
    assert!(spies.live.is_empty() && spies.active.is_empty());
    assert_eq!(
        spies.leaving.keys().copied().collect::<Vec<_>>(),
        [SPY, SECOND]
    );
    assert!(spies.quit_retry.is_empty(), "the core took both quits");
    let (_, log) = f.take_logs();
    assert!(!log.iter().any(|l| l.contains("quit failed")), "{log:?}");
    assert_eq!(QUIT_REASONS.len(), 8);
}

/// dc:1157-1169: the minute's sweep is armed again each time it fires, and runs only while RUNNING.
#[tokio::test]
async fn the_minute_sweep_is_armed_again_and_runs_while_running() {
    let Some(mut f) = fixture("the_minute_sweep_is_armed_again_and_runs_while_running", "").await
    else {
        return;
    };
    let ctx = f.ctx().clone();
    f.module_mut().arm_spy_sweep(&ctx);
    let first = f.module_mut().spy_sweep_timer.unwrap();
    let clear = |f: &mut Fixture| {
        let s = &mut f.module_mut().spies;
        s.active.clear();
        s.second.clear();
        s.covers.clear();
        s.retry_last.clear();
    };
    clear(&mut f);
    f.deliver(NetEvent::Timer { id: first }).await;
    let second = f.module_mut().spy_sweep_timer.unwrap();
    assert_ne!(first, second);
    // spyone is in #spam already: recorded as its primary, nothing sent.
    assert_eq!(f.module_mut().spies.active["#spam"], 1);
    f.deliver(NetEvent::LinkLost {
        reason: "test".to_owned(),
    })
    .await;
    clear(&mut f);
    f.deliver(NetEvent::Timer { id: second }).await;
    assert_ne!(f.module_mut().spy_sweep_timer.unwrap(), second);
    assert!(f.module_mut().spies.active.is_empty());
}

/// dc:3646-3662: `PoolEvent::Landed` makes the spy live, joins it to the console with spy_clients_join_console and
/// arms its personal quit.
#[tokio::test]
async fn a_landed_spy_is_taken_in() {
    let Some(mut f) = fixture(
        "a_landed_spy_is_taken_in",
        "spy_clients_join_console = true",
    )
    .await
    else {
        return;
    };
    {
        let s = &mut f.module_mut().spies;
        s.live.remove(&2);
        s.second.clear();
        s.covers.remove(&2);
        s.spawning.insert(
            7,
            Spawning {
                id: 2,
                nick: "spytwo".to_owned(),
                refusals: 0,
            },
        );
    }
    f.actions().await;
    f.deliver(NetEvent::PoolUser(PoolEvent::Landed {
        tag: 7,
        session: SECOND,
    }))
    .await;
    let s = &f.module_mut().spies;
    assert_eq!(s.live[&2].session, SECOND);
    assert!(s.quits.contains_key(&2) && s.spawning.is_empty());
    assert!(s.timer.is_some());
    let joins: Vec<Action> = f
        .actions()
        .await
        .into_iter()
        .filter(|a| matches!(a, Action::Join { .. }))
        .collect();
    assert_eq!(
        joins,
        [Action::Join {
            session: SECOND,
            channel: "#ds.console".to_owned()
        }]
    );
}
