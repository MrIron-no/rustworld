//! Tests of the module's bulk commands against its paced batches: one batch in flight at a time.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use rustworld_core::{CtxParts, HostRequest, PacedId};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, SessionId, Source};
use tokio::sync::mpsc;

use super::tests::{ME, USER, cmd, deliver, event, run, table};
use super::*;

/// How many clones the module holds.
const N: u64 = 3;

/// A module with `N` landed clones, its context and host queue, and a state holding them and `#rw`.
async fn cloner() -> (Cloner, Ctx, mpsc::Receiver<HostRequest>, State) {
    let mut m = Cloner::new(Config::parse(&table("permit_user = [\"mriron\"]")).unwrap());
    let (mut parts, mut rx) = CtxParts::for_test("cloner");
    parts.granted = BTreeSet::from([Scope::Pseudo]);
    parts.own_pseudo = Arc::new(std::sync::RwLock::new(Some(SessionId(ME))));
    parts.pool.set_linked(true);
    let pool = Arc::clone(&parts.pool);
    let ctx = Ctx::new(parts);
    let mut b = StateBuilder::new()
        .user(USER, "someone", "some", "host.example", "10.0.0.1")
        .channel("#rw");
    for tag in 0..N {
        let session = 0x100 + u128::from(tag);
        pool.land_for_test("cloner", SessionId(session));
        b = b.user(
            session,
            &format!("c{tag}"),
            "bill",
            "clone.example",
            "10.1.0.1",
        );
    }
    let state = b.build();
    for tag in 0..N {
        let session = SessionId(0x100 + u128::from(tag));
        let landed = NetEvent::PoolUser(PoolEvent::Landed { tag, session });
        m.handle(&ctx, deliver(landed, state.clone()))
            .await
            .unwrap();
    }
    while rx.try_recv().is_ok() {}
    (m, ctx, rx, state)
}

/// What the module asked of the host: the paced batches it submitted, and its replies to the sender.
fn drain(rx: &mut mpsc::Receiver<HostRequest>) -> (Vec<PacedId>, Vec<String>) {
    let (mut batches, mut replies) = (Vec::new(), Vec::new());
    while let Ok(req) = rx.try_recv() {
        match req {
            HostRequest::SubmitPaced { id, .. } => batches.push(id),
            HostRequest::Submit {
                action:
                    Action::Message {
                        source: Source::Pseudo(SessionId(ME)),
                        text,
                        ..
                    },
                ..
            } => replies.push(text),
            _ => {}
        }
    }
    (batches, replies)
}

/// Runs `text` from the permitted sender.
async fn command(m: &mut Cloner, ctx: &Ctx, state: &State, text: &str) {
    run(m, ctx, state.clone(), cmd(text)).await;
}

/// A bulk command while the module's last batch is in flight is refused, whichever bulk command it is; the batch's
/// `PacedDone` lets the next one through. A `PacedDone` of another batch changes nothing.
#[tokio::test]
async fn bulk_commands_go_one_batch_at_a_time() {
    let (mut m, ctx, mut rx, state) = cloner().await;
    command(&mut m, &ctx, &state, "SAYALL #rw hello").await;
    let (batches, replies) = drain(&mut rx);
    let [first] = batches[..] else {
        panic!("{batches:?}")
    };
    assert!(replies.is_empty(), "{replies:?}");
    for text in ["SAYALL #rw again", "JOIN #rw", "PART #rw"] {
        command(&mut m, &ctx, &state, text).await;
        assert_eq!(
            drain(&mut rx),
            (Vec::new(), vec![commands::BULK_BUSY.to_owned()]),
            "{text}"
        );
    }
    let other = NetEvent::PacedDone {
        id: PacedId(first.0 + 100),
        sent: 0,
        cancelled: false,
    };
    m.handle(&ctx, deliver(other, state.clone())).await.unwrap();
    command(&mut m, &ctx, &state, "SAYALL #rw again").await;
    assert_eq!(drain(&mut rx).1, [commands::BULK_BUSY]);

    let done = NetEvent::PacedDone {
        id: first,
        sent: 3,
        cancelled: false,
    };
    m.handle(&ctx, deliver(done, state.clone())).await.unwrap();
    command(&mut m, &ctx, &state, "JOIN #rw").await;
    let (batches, replies) = drain(&mut rx);
    assert_eq!(batches.len(), 1);
    assert_eq!(replies, ["Done. 3 clones joined."]);
}

/// A `Resync` leaves the batches in flight alone: the host still delivers their `PacedDone`, which is what opens the
/// gate again.
#[tokio::test]
async fn a_resync_does_not_let_bulk_commands_through() {
    let (mut m, ctx, mut rx, state) = cloner().await;
    command(&mut m, &ctx, &state, "SAYALL #rw hello").await;
    let (batches, _) = drain(&mut rx);
    let [first] = batches[..] else {
        panic!("{batches:?}")
    };
    event(&mut m, &ctx, NetEvent::Resync).await;
    command(&mut m, &ctx, &state, "SAYALL #rw hello").await;
    assert_eq!(
        drain(&mut rx),
        (Vec::new(), vec![commands::BULK_BUSY.to_owned()])
    );
    let done = NetEvent::PacedDone {
        id: first,
        sent: 3,
        cancelled: false,
    };
    m.handle(&ctx, deliver(done, state.clone())).await.unwrap();
    command(&mut m, &ctx, &state, "SAYALL #rw hello").await;
    let (batches, replies) = drain(&mut rx);
    assert_eq!(batches.len(), 1);
    assert!(replies.is_empty(), "{replies:?}");
}

/// A batch whose `PacedDone` never comes holds the gate for its pace and [`commands::BULK_GRACE`], on the monotonic
/// clock.
#[tokio::test(start_paused = true)]
async fn a_lost_paced_done_holds_the_gate_until_the_grace_runs_out() {
    let (mut m, ctx, mut rx, state) = cloner().await;
    command(&mut m, &ctx, &state, "SAYALL #rw hello").await;
    assert_eq!(drain(&mut rx).0.len(), 1);
    // One round of 3 actions: its pace is one interval, then the grace.
    tokio::time::advance(commands::BULK_GRACE).await;
    command(&mut m, &ctx, &state, "SAYALL #rw hello").await;
    assert_eq!(drain(&mut rx).1, [commands::BULK_BUSY]);
    tokio::time::advance(commands::BULK_INTERVAL).await;
    command(&mut m, &ctx, &state, "SAYALL #rw hello").await;
    let (batches, replies) = drain(&mut rx);
    assert_eq!(batches.len(), 1);
    assert!(replies.is_empty(), "{replies:?}");
}
