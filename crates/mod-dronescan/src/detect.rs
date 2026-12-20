//! Drone detection wired to the network: when the [`Detector`] calibrates and checks, and what reaches the console.
//!
//! - **Calibration** runs when the network is first seen whole (`Ready`, the end of GNUWorld's burst: the state goes
//!   from BURSTING to RUNNING), when a server links (`ServerLinked`: ircu3 merges a linking server at once, so it is
//!   GNUWorld's net join and the end of its burst together), at every `Resync` while RUNNING (the snapshot was
//!   rebuilt), and every `recalibrate_interval` while RUNNING (not in GNUWorld, which recalibrates only after a burst).
//!   A lost link (`LinkLost`) goes back to BURSTING until the next `Ready`. Each calibration is followed by a check of
//!   every channel; the periodic one leaves out the channels already on the active list, so a drone channel is not
//!   reported again every interval.
//! - **The state changes** log as GNUWorld's `OnBurstComplete` and `changeState` (`dronescan.cc` 490-493, 1617-1655):
//!   `[D] Caught EOB. Resetting frequencies.`, the calibration's DEBUG lines, the check of every channel, then
//!   `[I] Changed state in: <ms> ms`; a server linking while RUNNING first logs the change to BURSTING
//!   (`[I] Changed state in: <ms> ms`). GNUWorld's `Server <name> is bursting` never appears: no server is still
//!   bursting when ircu3 has merged it.
//! - **While RUNNING**, a client that connects is scored, a join checks its channel and a nick change checks the
//!   user's channels. While BURSTING none of this happens, as in GNUWorld.
//! - **The active list** is swept every `dc_interval` by a timer: a channel nobody joined for that long leaves it.
//!
//! Report lines go to the console at WARN (`[W] [50] (  10) #drones + …`); the progress lines of a full check at INFO
//! and the calibration figures at DEBUG, as GNUWorld logs them. Nothing is done to the channels.

use rustworld_core::Ctx;
use rustworld_mesh::{SessionId, State};
use rustworld_util::time::now_unix_ms;
use tokio::time::Instant;

use crate::config::Config;
use crate::console::{self, ConsoleLevel};
use crate::drone::Detector;
use crate::drone::score::{Calibration, CalibrationTimes};
use crate::store::Store;
use crate::{Dronescan, RunState};

/// What checked a channel: the `trigger` label of the report metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// The calibration at `Ready` or `Resync`.
    Calibration,
    /// The periodic calibration.
    Recalibration,
    /// SET or RESET.
    Recheck,
    /// A join.
    Join,
    /// A nick change.
    Nick,
}

impl Trigger {
    /// The metric label.
    pub fn label(self) -> &'static str {
        match self {
            Trigger::Calibration => "calibration",
            Trigger::Recalibration => "recalibration",
            Trigger::Recheck => "recheck",
            Trigger::Join => "join",
            Trigger::Nick => "nick",
        }
    }
}

/// Whether `channel` is exceptional in `store`.
fn exceptional(store: Option<&Store>) -> impl Fn(&str) -> bool + '_ {
    move |channel| store.is_some_and(|s| s.is_exceptional(channel))
}

/// Posts `reports` to the console at WARN and counts them under `trigger`.
fn post(ctx: &Ctx, config: &Config, drone: &Detector, reports: &[String], trigger: Trigger) {
    for line in reports {
        console::log(ctx, config, ConsoleLevel::Warn, line);
        crate::metrics::report(ctx, trigger.label());
    }
    if !reports.is_empty() {
        crate::metrics::active(ctx, drone.active().count());
    }
}

/// Checks every channel (GNUWorld's `checkChannels`), with its INFO lines; `skip_active` leaves out the channels on
/// the active list.
pub(crate) fn check_all(
    ctx: &Ctx,
    config: &Config,
    drone: &mut Detector,
    net: &State,
    trigger: Trigger,
    skip_active: bool,
) {
    console::log(
        ctx,
        config,
        ConsoleLevel::Info,
        "Checking channels for drones:",
    );
    let started = tokio::time::Instant::now();
    let sweep = drone.check_channels(net, now_unix_ms(), skip_active);
    post(ctx, config, drone, &sweep.reports, trigger);
    let text = format!(
        "Finished checking {} channels. {}/{} total possible channels/clients. Duration: {} ms",
        sweep.channels,
        sweep.failures,
        sweep.drones,
        started.elapsed().as_millis()
    );
    console::log(ctx, config, ConsoleLevel::Info, &text);
    crate::metrics::active(ctx, drone.active().count());
}

/// The DEBUG lines of GNUWorld's `calculateEntropy` and `setNickStates` (`dronescan.cc` 1880-1953).
pub fn calibration_lines(c: &Calibration, times: CalibrationTimes, states_ms: u128) -> Vec<String> {
    vec![
        format!("Calculated frequencies in: {} ms", times.counted_ms),
        format!("Normalised frequencies in: {} ms", times.normalised_ms),
        format!("Total entropy  : {:.6}", c.total_score),
        format!("Total nicks    : {}", c.total_nicks),
        // GNUWorld's format ends in a space: "Average entropy: %lf ".
        format!("Average entropy: {:.6} ", c.average),
        format!("Found entropy in: {} ms", times.averaged_ms),
        states_line(states_ms),
    ]
}

/// GNUWorld's `setNickStates` line.
fn states_line(ms: u128) -> String {
    format!("Set all nick states in: {ms} ms")
}

/// Calibrates over `net` and scores every client, with GNUWorld's DEBUG lines.
fn calibrate_logged(ctx: &Ctx, config: &Config, drone: &mut Detector, net: &State) {
    let (times, states_ms) = drone.calibrate_timed(net);
    if let Some(c) = drone.calibration() {
        for line in calibration_lines(c, times, states_ms) {
            console::log(ctx, config, ConsoleLevel::Debug, &line);
        }
    }
    crate::metrics::calibration(ctx);
}

/// Calibrates over `net`, logs the figures at DEBUG, then checks every channel.
pub(crate) fn calibrate(
    ctx: &Ctx,
    config: &Config,
    drone: &mut Detector,
    net: &State,
    trigger: Trigger,
) {
    calibrate_logged(ctx, config, drone, net);
    let skip_active = trigger == Trigger::Recalibration;
    check_all(ctx, config, drone, net, trigger, skip_active);
}

/// GNUWorld's `resetAndCheck` (SET and RESET): the console topic, every client scored again against the current
/// calibration, every channel checked. Before the first calibration only the topic.
pub(crate) fn reset_and_check(ctx: &Ctx, config: &Config, drone: &mut Detector, net: &State) {
    console::set_topic(ctx, net, config, &drone.settings);
    if drone.calibration().is_none() {
        return;
    }
    let ms = drone.rescore(net);
    console::log(ctx, config, ConsoleLevel::Debug, &states_line(ms));
    check_all(ctx, config, drone, net, Trigger::Recheck, false);
}

/// GNUWorld's `changeState` closing line.
fn changed_state(ctx: &Ctx, config: &Config, started: Instant) {
    let text = format!("Changed state in: {} ms", started.elapsed().as_millis());
    console::log(ctx, config, ConsoleLevel::Info, &text);
}

impl Dronescan {
    /// `Ready`: the network is whole, GNUWorld's end of burst. Leaving BURSTING calibrates.
    pub(crate) fn on_ready(&mut self, ctx: &Ctx, net: &State) {
        if self.state == RunState::Run {
            return;
        }
        self.end_of_burst(ctx, net);
    }

    /// `ServerLinked`: GNUWorld's net join (`OnNetJoin`, `changeState(BURST)`) and, since ircu3 merges a linking
    /// server at once, its end of burst (`OnBurstComplete`): while RUNNING the module goes to BURSTING and back,
    /// calibrating and checking every channel. While BURSTING only the grace period starts again.
    pub(crate) fn on_server_linked(&mut self, ctx: &Ctx, net: &State) {
        if self.state != RunState::Run {
            self.mark_link();
            return;
        }
        let started = Instant::now();
        self.state = RunState::Burst;
        changed_state(ctx, &self.config, started);
        self.end_of_burst(ctx, net);
    }

    /// GNUWorld's `OnBurstComplete` and `changeState(RUN)` from BURSTING (`dronescan.cc` 490-493, 1617-1655): the
    /// calibration, the last burst time, every channel checked, then the time it took.
    fn end_of_burst(&mut self, ctx: &Ctx, net: &State) {
        console::log(
            ctx,
            &self.config,
            ConsoleLevel::Debug,
            "Caught EOB. Resetting frequencies.",
        );
        let started = Instant::now();
        calibrate_logged(ctx, &self.config, &mut self.drone, net);
        self.mark_link();
        self.state = RunState::Run;
        // The first check after a hot upgrade leaves out the channels on the handed-over active list (crate::state).
        let skip_active = std::mem::take(&mut self.skip_active_once);
        check_all(
            ctx,
            &self.config,
            &mut self.drone,
            net,
            Trigger::Calibration,
            skip_active,
        );
        changed_state(ctx, &self.config, started);
    }

    /// `Resync`: the snapshot was rebuilt. While RUNNING it calibrates again; while BURSTING the `Ready` to come does.
    pub(crate) fn on_resync(&mut self, ctx: &Ctx, net: &State) {
        if self.state == RunState::Run {
            calibrate(
                ctx,
                &self.config,
                &mut self.drone,
                net,
                Trigger::Calibration,
            );
        }
    }

    /// The periodic calibration timer fired: calibrate while RUNNING, then arm it again.
    pub(crate) fn on_recalibrate(&mut self, ctx: &Ctx, net: &State) {
        if self.state == RunState::Run {
            calibrate(
                ctx,
                &self.config,
                &mut self.drone,
                net,
                Trigger::Recalibration,
            );
        }
        self.arm_recalibration(ctx);
    }

    /// The active list's timer fired: drop the channels nobody joined for `dc_interval`, then arm it again.
    pub(crate) fn on_expire(&mut self, ctx: &Ctx) {
        for name in self.drone.expire(now_unix_ms(), self.config.dc_interval) {
            console::log(
                ctx,
                &self.config,
                ConsoleLevel::Debug,
                &format!("Removing {name}."),
            );
        }
        crate::metrics::active(ctx, self.drone.active().count());
        self.arm_expiry(ctx);
    }

    /// `session` connected: scored while RUNNING.
    pub(crate) fn on_connect(&mut self, net: &State, session: SessionId) {
        if self.state == RunState::Run {
            self.drone.score_new(net, session);
        }
    }

    /// Someone joined `channel`: checked while RUNNING.
    pub(crate) fn on_channel_join(&mut self, ctx: &Ctx, net: &State, channel: &str) {
        if self.state != RunState::Run {
            return;
        }
        let exceptional = exceptional(self.store.as_ref());
        if let Some(line) = self.drone.on_join(net, channel, now_unix_ms(), exceptional) {
            post(ctx, &self.config, &self.drone, &[line], Trigger::Join);
        }
    }

    /// `session` changed nick: its channels checked while RUNNING.
    pub(crate) fn on_nick_change(&mut self, ctx: &Ctx, net: &State, session: SessionId) {
        if self.state != RunState::Run {
            return;
        }
        let exceptional = exceptional(self.store.as_ref());
        let reports = self
            .drone
            .on_nick_change(net, session, now_unix_ms(), exceptional);
        post(ctx, &self.config, &self.drone, &reports, Trigger::Nick);
    }

    /// Arms the active list's timer for `dc_interval`; a failure is logged and leaves it unset.
    pub(crate) fn arm_expiry(&mut self, ctx: &Ctx) {
        self.expiry_timer = arm(ctx, self.config.dc_interval, "active list");
    }

    /// Arms the periodic calibration for `recalibrate_interval`, unless that is zero.
    pub(crate) fn arm_recalibration(&mut self, ctx: &Ctx) {
        self.recalibration_timer = if self.config.recalibrate_interval.is_zero() {
            None
        } else {
            arm(ctx, self.config.recalibrate_interval, "recalibration")
        };
    }
}

/// A timer after `after`, or `None` (logged) when it cannot be set.
pub(crate) fn arm(ctx: &Ctx, after: std::time::Duration, what: &str) -> Option<u64> {
    match ctx.set_timer(after) {
        Ok(id) => Some(id),
        Err(e) => {
            let text = format!("could not set the {what} timer: {e}");
            ctx.log_event(tracing::Level::ERROR, None, &text);
            None
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests;
