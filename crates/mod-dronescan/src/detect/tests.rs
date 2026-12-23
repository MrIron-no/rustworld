//! The detector wired to the events: calibration at `Ready` and `Resync`, the BURSTING state, joins, nick changes,
//! the timers and what reaches the console. No database: no channel is exceptional.

use std::sync::Arc;

use rustworld_core::ctx::HostLog;
use rustworld_core::{Ctx, Delivery, Module, NetEvent};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, MsgTarget, Outcome, SessionId, State};

use crate::config::Config;
use crate::tests::with_drones;
use crate::{Dronescan, RunState};

const ME: SessionId = SessionId(99);

/// The module (config `config`), its context and the host's log, over [`with_drones`] with the pseudo-user.
pub(crate) fn module(config: &str) -> (Dronescan, Ctx, HostLog, Arc<State>) {
    crate::testlog::install();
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

pub(crate) async fn deliver(m: &mut Dronescan, ctx: &Ctx, net: &Arc<State>, event: NetEvent) {
    let d = Delivery {
        event,
        snapshot: Arc::clone(net),
        seq: None,
    };
    m.handle(ctx, d).await.unwrap();
}

/// The records since the last call that the console channel's log sink forwards ([`crate::testlog::console`]); the
/// module sends the channel nothing itself.
pub(crate) async fn console(log: &HostLog) -> Vec<String> {
    console_at(log, tracing::Level::TRACE).await
}

/// [`console`] with the sink capped at `cap` (`[core.log] level`).
pub(crate) async fn console_at(log: &HostLog, cap: tracing::Level) -> Vec<String> {
    let sent: Vec<Action> = log
        .take()
        .await
        .0
        .into_iter()
        .filter(|a| matches!(a, Action::Message { target: MsgTarget::Channel(c), .. } if c == "#ds.console"))
        .collect();
    assert!(sent.is_empty(), "{sent:?}");
    crate::testlog::console_at(cap)
}

/// `line` with each `<number> ms` as `_ ms`.
fn without_ms(line: &str) -> String {
    let words: Vec<&str> = line.split(' ').collect();
    let mut out = Vec::with_capacity(words.len());
    for (i, w) in words.iter().enumerate() {
        let timed = words.get(i + 1) == Some(&"ms") && w.parse::<u64>().is_ok();
        out.push(if timed { "_" } else { w });
    }
    out.join(" ")
}

/// The report line of `#drones` at the default settings, without its age.
pub(crate) const DRONES: &str = "[W] [50] (  10) #drones + ";

pub(crate) fn reports(lines: &[String]) -> Vec<&str> {
    lines
        .iter()
        .filter(|l| l.starts_with("[W] "))
        .map(|l| &l[..DRONES.len().min(l.len())])
        .collect()
}

#[tokio::test]
async fn ready_calibrates_and_reports_each_drone_channel() {
    let (mut m, ctx, log, net) = module("");
    deliver(&mut m, &ctx, &net, NetEvent::Resync).await;
    assert_eq!(m.state, RunState::Burst);
    assert!(
        console(&log).await.is_empty(),
        "the Ready to come calibrates"
    );
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    assert_eq!(m.state, RunState::Run);
    let lines = console(&log).await;
    // The timings are those of the run: compared without their numbers.
    let shape: Vec<String> = lines.iter().map(|l| without_ms(l)).collect();
    // 21 nicks: `q` 50 times (50/21), `f`, `i`, `n`, `e` 10 times each, each digit twice. `qqqqq0` scores
    // (5 × 50/21 + 2/21) / 6 = 2, `fine0` (4 × 10/21 + 2/21) / 5 = 0.4; the service E is left out of the sum.
    assert_eq!(
        shape,
        [
            // dronescan.cc 490-493: OnBurstComplete, then updateState's changeState(RUN).
            "[D] Caught EOB. Resetting frequencies.",
            // 1880-1932: calculateEntropy; "Average entropy: %lf " ends in a space.
            "[D] Calculated frequencies in: _ ms",
            "[D] Normalised frequencies in: _ ms",
            "[D] Total entropy  : 24.000000",
            "[D] Total nicks    : 21",
            "[D] Average entropy: 1.142857 ",
            "[D] Found entropy in: _ ms",
            // 1941-1953: setNickStates.
            "[D] Set all nick states in: _ ms",
            // 1956-1983: checkChannels, entering RUN.
            "[I] Checking channels for drones:",
            lines[9].as_str(),
            "[I] Finished checking 4 channels. 1/10 total possible channels/clients. Duration: _ ms",
            // 1654: changeState's last line.
            "[I] Changed state in: _ ms",
        ]
    );
    assert_eq!(reports(&lines), [DRONES]);
    // A second Ready (resent after a recovery) does not calibrate again.
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    assert!(console(&log).await.is_empty());
}

#[tokio::test]
async fn a_warn_cap_leaves_the_reports_alone() {
    let (mut m, ctx, log, net) = module("");
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    assert_eq!(
        reports(&console_at(&log, tracing::Level::WARN).await),
        [DRONES]
    );
    assert_eq!(console_at(&log, tracing::Level::WARN).await.len(), 0);
}

#[tokio::test]
async fn joins_and_nick_changes_wait_for_the_calibration() {
    let (mut m, ctx, log, net) = module("");
    let join = || NetEvent::Join {
        channel: "#drones".to_owned(),
        session: SessionId(101),
        kind: rustworld_core::JoinKind::Live,
    };
    let nick = || NetEvent::NickChange {
        session: SessionId(101),
        old: "x".to_owned(),
        new: "qqqqq0".to_owned(),
    };
    deliver(&mut m, &ctx, &net, join()).await;
    deliver(&mut m, &ctx, &net, nick()).await;
    assert!(console_at(&log, tracing::Level::WARN).await.is_empty());
    assert_eq!(m.drone.active().count(), 0);
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    assert_eq!(console_at(&log, tracing::Level::WARN).await.len(), 1);
    // #drones is active now: a join only refreshes it.
    deliver(&mut m, &ctx, &net, join()).await;
    assert!(console_at(&log, tracing::Level::WARN).await.is_empty());
    // Off the list, a join reports it again, and so does a nick change.
    m.drone.expire(u64::MAX, std::time::Duration::ZERO);
    deliver(&mut m, &ctx, &net, join()).await;
    assert_eq!(
        reports(&console_at(&log, tracing::Level::WARN).await),
        [DRONES]
    );
    m.drone.expire(u64::MAX, std::time::Duration::ZERO);
    deliver(&mut m, &ctx, &net, nick()).await;
    assert_eq!(
        reports(&console_at(&log, tracing::Level::WARN).await),
        [DRONES]
    );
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
    assert!(console_at(&log, tracing::Level::WARN).await.is_empty());
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    assert_eq!(
        reports(&console_at(&log, tracing::Level::WARN).await),
        [DRONES]
    );
}

/// A server linking is GNUWorld's net join and, merged at once by ircu3, its end of burst: while RUNNING, the change
/// to BURST and back (dronescan.cc 495, 490-493, 1617-1655), a calibration, every channel checked (active ones too)
/// and the last burst time set. While BURSTING only the grace starts again.
#[tokio::test]
async fn a_server_linking_is_a_net_join_and_its_end_of_burst() {
    let (mut m, ctx, log, net) = module("");
    let linked = || NetEvent::ServerLinked {
        name: "leaf.example".to_owned(),
    };
    deliver(&mut m, &ctx, &net, linked()).await;
    assert!(console(&log).await.is_empty());
    assert!(m.drone.calibration().is_none() && m.floods.last_burst.is_some());
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    console(&log).await;
    let before = m.floods.last_burst;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    deliver(&mut m, &ctx, &net, linked()).await;
    assert_eq!(m.state, RunState::Run);
    assert!(m.floods.last_burst > before, "lastBurstTime");
    let lines = console(&log).await;
    let shape: Vec<String> = lines.iter().map(|l| without_ms(l)).collect();
    assert_eq!(shape[0], "[I] Changed state in: _ ms");
    assert_eq!(shape[1], "[D] Caught EOB. Resetting frequencies.");
    assert_eq!(shape[2], "[D] Calculated frequencies in: _ ms");
    assert_eq!(shape[9], "[I] Checking channels for drones:");
    // #drones is on the active list already and is reported again, as GNUWorld's checkChannels does.
    assert_eq!(reports(&lines), [DRONES]);
    assert_eq!(shape.last().unwrap(), "[I] Changed state in: _ ms");
    assert_eq!(lines.len(), 13);
}

/// GNUWorld's OnJoin returns for a create or a burst join (dronescan.cc 555-561): neither checks the channel.
#[tokio::test]
async fn burst_and_create_joins_check_nothing() {
    let (mut m, ctx, log, net) = module("");
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    console_at(&log, tracing::Level::WARN).await;
    m.drone.expire(u64::MAX, std::time::Duration::ZERO);
    for kind in [
        rustworld_core::JoinKind::Burst,
        rustworld_core::JoinKind::Create,
    ] {
        let join = NetEvent::Join {
            channel: "#drones".to_owned(),
            session: SessionId(101),
            kind,
        };
        deliver(&mut m, &ctx, &net, join).await;
        assert!(
            console_at(&log, tracing::Level::WARN).await.is_empty(),
            "{kind:?}"
        );
        assert_eq!(m.drone.active().count(), 0);
    }
}

/// A `Resync` while RUNNING calibrates again and reports every drone channel, active or not.
#[tokio::test]
async fn a_resync_while_running_calibrates_again() {
    let (mut m, ctx, log, net) = module("");
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    console_at(&log, tracing::Level::WARN).await;
    deliver(&mut m, &ctx, &net, NetEvent::Resync).await;
    assert_eq!(
        reports(&console_at(&log, tracing::Level::WARN).await),
        [DRONES]
    );
}

/// The periodic calibration skips the channels already active.
#[tokio::test]
async fn the_recalibration_timer_calibrates_and_skips_active_channels() {
    let (mut m, ctx, log, net) = module("");
    m.arm_recalibration(&ctx);
    let id = m.recalibration_timer.unwrap();
    // While BURSTING it only arms itself again.
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id }).await;
    assert!(console_at(&log, tracing::Level::INFO).await.is_empty());
    assert!(m.drone.calibration().is_none());
    let id = m.recalibration_timer.unwrap();
    deliver(&mut m, &ctx, &net, NetEvent::Ready).await;
    console_at(&log, tracing::Level::INFO).await;
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id }).await;
    let lines = console_at(&log, tracing::Level::INFO).await;
    assert!(reports(&lines).is_empty(), "{lines:?}");
    assert!(
        lines[1].starts_with("[I] Finished checking 4 channels. 0/0 total"),
        "{lines:?}"
    );
    assert_ne!(m.recalibration_timer, Some(id), "armed again");
    // A timer of no one's is ignored.
    deliver(&mut m, &ctx, &net, NetEvent::Timer { id }).await;
    assert!(console_at(&log, tracing::Level::INFO).await.is_empty());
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
    let (mut m, ctx, log, net) = module("");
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
        kind: rustworld_core::ConnectKind::Live,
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
            hinted: true,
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
