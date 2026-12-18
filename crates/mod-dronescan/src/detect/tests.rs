//! The detector wired to the events: calibration at `Ready` and `Resync`, the BURSTING state, joins, nick changes,
//! the timers and what reaches the console. No database: no channel is exceptional.

use std::sync::Arc;

use rustworld_core::ctx::HostLog;
use rustworld_core::{Ctx, Delivery, Module, NetEvent};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, MsgKind, MsgTarget, Outcome, SessionId, Source, State};

use crate::config::Config;
use crate::tests::with_drones;
use crate::{Dronescan, RunState};

const ME: SessionId = SessionId(99);

/// The module (console level `level`), its context and the host's log, over [`with_drones`] with the pseudo-user.
fn module(config: &str) -> (Dronescan, Ctx, HostLog, Arc<State>) {
    let net = Arc::new(with_drones(
        StateBuilder::new()
            .user(99, "E", "dronescan", "undernet.org", "10.0.0.99")
            .umodes(99, "+k")
            .member("#ds.console", 99, true, false)
            .build(),
    ));
    let config = Config::parse(&toml::from_str(config).unwrap()).unwrap();
    let m = Dronescan::new(config);
    let (ctx, log) = Ctx::new_for_test_answering(
        "dronescan",
        m.manifest().scopes,
        Some(ME),
        Arc::clone(&net),
        |_: &Action| Outcome::Confirmed,
    );
    (m, ctx, log, net)
}

async fn deliver(m: &mut Dronescan, ctx: &Ctx, net: &Arc<State>, event: NetEvent) {
    let d = Delivery {
        event,
        snapshot: Arc::clone(net),
        seq: None,
    };
    m.handle(ctx, d).await.unwrap();
}

/// The console lines sent since the last call.
async fn console(log: &HostLog) -> Vec<String> {
    log.take()
        .await
        .0
        .into_iter()
        .filter_map(|a| match a {
            Action::Message {
                source: Source::Pseudo(ME),
                target: MsgTarget::Channel(c),
                kind: MsgKind::Privmsg,
                text,
            } if c == "#ds.console" => Some(text),
            _ => None,
        })
        .collect()
}

/// The report line of `#drones` at the default settings, without its age.
const DRONES: &str = "[W] [50] (  10) #drones + ";

fn reports(lines: &[String]) -> Vec<&str> {
    lines
        .iter()
        .filter(|l| l.starts_with("[W] "))
        .map(|l| &l[..DRONES.len().min(l.len())])
        .collect()
}

#[tokio::test]
async fn ready_calibrates_and_reports_each_drone_channel() {
    let (mut m, ctx, log, net) = module("console_level = 0");
    deliver(&mut m, &ctx, &net, NetEvent::Resync).await;
    assert_eq!(m.state, RunState::Burst);
    assert!(
        console(&log).await.is_empty(),
        "the Ready to come calibrates"
    );
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    assert_eq!(m.state, RunState::Run);
    let lines = console(&log).await;
    // 21 nicks: `q` 50 times (50/21), `f`, `i`, `n`, `e` 10 times each, each digit twice. `qqqqq0` scores
    // (5 × 50/21 + 2/21) / 6 = 2, `fine0` (4 × 10/21 + 2/21) / 5 = 0.4; the service E is left out of the sum.
    assert_eq!(lines[0], "[D] Total entropy  : 24.000000");
    assert_eq!(lines[1], "[D] Total nicks    : 21");
    assert_eq!(lines[2], "[D] Average entropy: 1.142857");
    assert_eq!(lines[3], "[I] Checking channels for drones:");
    assert_eq!(reports(&lines), [DRONES]);
    assert!(
        lines[5].starts_with(
            "[I] Finished checking 4 channels. 1/10 total possible channels/clients. Duration: "
        ),
        "{}",
        lines[5]
    );
    assert_eq!(lines.len(), 6);
    // A second Ready (resent after a recovery) does not calibrate again.
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    assert!(console(&log).await.is_empty());
}

#[tokio::test]
async fn the_console_level_filters_the_progress_lines() {
    let (mut m, ctx, log, net) = module("console_level = 2");
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    assert_eq!(reports(&console(&log).await), [DRONES]);
    assert_eq!(console(&log).await.len(), 0);
}

#[tokio::test]
async fn joins_and_nick_changes_wait_for_the_calibration() {
    let (mut m, ctx, log, net) = module("console_level = 2");
    let join = || NetEvent::Join {
        channel: "#drones".to_owned(),
        session: SessionId(101),
    };
    let nick = || NetEvent::NickChange {
        session: SessionId(101),
        old: "x".to_owned(),
        new: "qqqqq0".to_owned(),
    };
    deliver(&mut m, &ctx, &net, join()).await;
    deliver(&mut m, &ctx, &net, nick()).await;
    assert!(console(&log).await.is_empty());
    assert_eq!(m.drone.active().count(), 0);
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    assert_eq!(console(&log).await.len(), 1);
    // #drones is active now: a join only refreshes it.
    deliver(&mut m, &ctx, &net, join()).await;
    assert!(console(&log).await.is_empty());
    // Off the list, a join reports it again, and so does a nick change.
    m.drone.expire(u64::MAX, std::time::Duration::ZERO);
    deliver(&mut m, &ctx, &net, join()).await;
    assert_eq!(reports(&console(&log).await), [DRONES]);
    m.drone.expire(u64::MAX, std::time::Duration::ZERO);
    deliver(&mut m, &ctx, &net, nick()).await;
    assert_eq!(reports(&console(&log).await), [DRONES]);
    // A lost link suspends them until the next Ready.
    deliver(
        &mut m,
        &ctx,
        &net,
        NetEvent::LinkLost {
            reason: "x".to_owned(),
        },
    )
    .await;
    assert_eq!(m.state, RunState::Burst);
    m.drone.expire(u64::MAX, std::time::Duration::ZERO);
    deliver(&mut m, &ctx, &net, join()).await;
    assert!(console(&log).await.is_empty());
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    assert_eq!(reports(&console(&log).await), [DRONES]);
}

/// A `Resync` while RUNNING calibrates again and reports every drone channel, active or not.
#[tokio::test]
async fn a_resync_while_running_calibrates_again() {
    let (mut m, ctx, log, net) = module("console_level = 2");
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    console(&log).await;
    deliver(&mut m, &ctx, &net, NetEvent::Resync).await;
    assert_eq!(reports(&console(&log).await), [DRONES]);
}

/// The periodic calibration skips the channels already active.
#[tokio::test]
async fn the_recalibration_timer_calibrates_and_skips_active_channels() {
    let (mut m, ctx, log, net) = module("console_level = 1");
    m.arm_recalibration(&ctx);
    let id = m.recalibration_timer.unwrap();
    // While BURSTING it only arms itself again.
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id }).await;
    assert!(console(&log).await.is_empty());
    assert!(m.drone.calibration().is_none());
    let id = m.recalibration_timer.unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    console(&log).await;
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id }).await;
    let lines = console(&log).await;
    assert!(reports(&lines).is_empty(), "{lines:?}");
    assert!(
        lines[1].starts_with("[I] Finished checking 4 channels. 0/0 total"),
        "{lines:?}"
    );
    assert_ne!(m.recalibration_timer, Some(id), "armed again");
    // A timer of no one's is ignored.
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id }).await;
    assert!(console(&log).await.is_empty());
}

#[tokio::test]
async fn a_zero_recalibrate_interval_arms_no_timer() {
    let (mut m, ctx, _log, _net) = module("recalibrate_interval = \"0\"");
    m.arm_recalibration(&ctx);
    assert_eq!(m.recalibration_timer, None);
    m.arm_expiry(&ctx);
    assert!(m.expiry_timer.is_some());
}

#[tokio::test]
async fn the_expiry_timer_drops_quiet_channels_and_rearms() {
    let (mut m, ctx, log, net) = module("console_level = 0");
    m.arm_expiry(&ctx);
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    console(&log).await;
    // Reported just now: kept.
    let id = m.expiry_timer.unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id }).await;
    assert!(console(&log).await.is_empty());
    assert_eq!(m.drone.active().count(), 1);
    // Last joined at the epoch: dropped.
    let id = m.expiry_timer.unwrap();
    m.drone.expire(u64::MAX, std::time::Duration::ZERO);
    m.drone.on_join(&net, "#drones", 0, |_| false);
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id }).await;
    assert_eq!(console(&log).await, ["[D] Removing #drones."]);
    assert_eq!(m.drone.active().count(), 0);
    assert_ne!(m.expiry_timer, Some(id));
}

#[tokio::test]
async fn clients_are_scored_when_they_connect_and_forgotten_when_they_leave() {
    let (mut m, ctx, _log, net) = module("");
    let connect = NetEvent::UserConnected {
        session: SessionId(101),
        nick: "qqqqq0".to_owned(),
    };
    deliver(&mut m, &ctx, &net, connect.clone()).await;
    assert!(
        m.drone.client(SessionId(101)).is_none(),
        "not while BURSTING"
    );
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    m.drone.forget(SessionId(101));
    deliver(&mut m, &ctx, &net, connect).await;
    assert!(m.drone.client(SessionId(101)).is_some());
    deliver(
        &mut m,
        &ctx,
        &net,
        NetEvent::UserQuit {
            session: SessionId(101),
            nick: "qqqqq0".to_owned(),
            reason: "Quit".to_owned(),
        },
    )
    .await;
    assert!(m.drone.client(SessionId(101)).is_none());
    deliver(
        &mut m,
        &ctx,
        &net,
        NetEvent::UserKilled {
            session: SessionId(102),
            nick: "qqqqq1".to_owned(),
            by: None,
            reason: "x".to_owned(),
        },
    )
    .await;
    assert!(m.drone.client(SessionId(102)).is_none());
}
