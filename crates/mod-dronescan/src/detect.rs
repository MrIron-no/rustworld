//! Drone detection wired to the network: when the [`Detector`] calibrates and checks, and what reaches the console.
//!
//! - **Calibration** runs when the network is first seen whole (`Ready`, the end of GNUWorld's burst: the state goes
//!   from BURSTING to RUNNING), at every `Resync` while RUNNING (the snapshot was rebuilt), and every
//!   `recalibrate_interval` while RUNNING (not in GNUWorld, which recalibrates only after a burst). A lost link
//!   (`LinkLost`) goes back to BURSTING until the next `Ready`. Each calibration is followed by a check of every
//!   channel; the periodic one leaves out the channels already on the active list, so a drone channel is not reported
//!   again every interval.
//! - **While RUNNING**, a client that connects is scored, a join checks its channel and a nick change checks the
//!   user's channels. While BURSTING none of this happens, as in GNUWorld.
//! - **The active list** is swept every `dc_interval` by a timer: a channel nobody joined for that long leaves it.
//!
//! Report lines go to the console at WARN (`[W] [50] (  10) #drones + …`); the progress lines of a full check at INFO
//! and the calibration figures at DEBUG, as GNUWorld logs them. Nothing is done to the channels.

use rustworld_core::Ctx;
use rustworld_mesh::{SessionId, State};
use rustworld_util::time::now_unix_ms;

use crate::config::Config;
use crate::console::{self, ConsoleLevel};
use crate::drone::Detector;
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
    store: Option<&Store>,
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
    let sweep = drone.check_channels(net, now_unix_ms(), exceptional(store), skip_active);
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

/// Calibrates over `net`, logs the figures at DEBUG, then checks every channel.
pub(crate) fn calibrate(
    ctx: &Ctx,
    config: &Config,
    drone: &mut Detector,
    store: Option<&Store>,
    net: &State,
    trigger: Trigger,
) {
    let c = drone.calibrate(net);
    let lines = [
        format!("Total entropy  : {:.6}", c.total_score),
        format!("Total nicks    : {}", c.total_nicks),
        format!("Average entropy: {:.6}", c.average),
    ];
    for line in lines {
        console::log(ctx, config, ConsoleLevel::Debug, &line);
    }
    crate::metrics::calibration(ctx);
    let skip_active = trigger == Trigger::Recalibration;
    check_all(ctx, config, drone, store, net, trigger, skip_active);
}

/// GNUWorld's `resetAndCheck` (SET and RESET): the console topic, every client scored again against the current
/// calibration, every channel checked. Before the first calibration only the topic.
pub(crate) fn reset_and_check(
    ctx: &Ctx,
    config: &Config,
    drone: &mut Detector,
    store: Option<&Store>,
    net: &State,
) {
    console::set_topic(ctx, net, config, &drone.settings);
    if drone.calibration().is_none() {
        return;
    }
    drone.rescore(net);
    check_all(ctx, config, drone, store, net, Trigger::Recheck, false);
}

impl Dronescan {
    /// `Ready`: the network is whole. Leaving BURSTING calibrates.
    pub(crate) fn on_ready(&mut self, ctx: &Ctx, net: &State) {
        if self.state == RunState::Run {
            return;
        }
        self.state = RunState::Run;
        self.mark_link();
        calibrate(
            ctx,
            &self.config,
            &mut self.drone,
            self.store.as_ref(),
            net,
            Trigger::Calibration,
        );
    }

    /// `Resync`: the snapshot was rebuilt. While RUNNING it calibrates again; while BURSTING the `Ready` to come does.
    pub(crate) fn on_resync(&mut self, ctx: &Ctx, net: &State) {
        if self.state == RunState::Run {
            calibrate(
                ctx,
                &self.config,
                &mut self.drone,
                self.store.as_ref(),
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
                self.store.as_ref(),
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
mod tests;
