//! Drone channels: GNUWorld's nick scores, channel tests and vote, as pure state over a network snapshot.
//!
//! - **Calibration** ([`Detector::calibrate`]): the character frequencies and the average score from every nick on the
//!   network, then every client scored ([`score`]). It runs when the network is first seen whole (`Ready`), at each
//!   later `Resync`, and every `recalibrate_interval` (see [`crate::detect`]). Between calibrations a client that
//!   connects is scored once ([`Detector::score_new`]) against the current table.
//! - **The vote** ([`Detector::verdict`]): the six [`channel_tests`] each say whether a channel looks normal; the
//!   weights of those that fail add up. A channel whose failed weight reaches `vote_cutoff` is a **drone channel**: it
//!   is reported ([`report`]) and goes on the **active list**.
//! - **Triggers** ([`Detector::check_channels`], [`Detector::on_join`], [`Detector::on_nick_change`]): channels of
//!   fewer than `channel_cutoff` members are skipped; a join or nick change also skips exceptional channels (GNUWorld's
//!   `checkChannels` does not, `dronescan.cc` 1956-1983). A join or nick change checks only a channel not on the
//!   active list; one on it has its last join (or last nick change) time refreshed instead.
//! - **The active list** is keyed by the channel's exact name, as GNUWorld's `droneChannels` (`std::map<string>`), so
//!   it lists in that order.
//! - **Expiry** ([`Detector::expire`]): a channel leaves the active list when no one has joined it for `dc_interval`.
//!
//! Nothing here acts on the network: drone channels are reported only.

pub mod changes;
pub mod channel_tests;
pub mod report;
pub mod score;

use std::collections::BTreeMap;
use std::time::Duration;

use rustworld_mesh::{Channel, SessionId, State};
use rustworld_util::irc::casefold;

use self::channel_tests::{ChannelTest, SetVariable, TestCx, battery};
use self::score::{Calibration, CalibrationTimes, ClientScore, Scores, client_state};
use crate::config::Config;

/// The settings SET may change at run time; they start from the config, are lost on reload and carried across a hot
/// upgrade ([`changes`]).
#[derive(Debug)]
pub struct Settings {
    /// ABNORMALS' threshold (`channelMargin`, SET CM).
    pub channel_margin: f64,
    /// The margin around the average score (`nickMargin`, SET NM).
    pub nick_margin: f64,
    /// The fewest members a channel needs to be checked (`channelCutoff`, SET CC).
    pub channel_cutoff: u32,
    /// The failed weight that makes a drone channel (`voteCutoff`).
    pub vote_cutoff: u32,
    /// The tests, in order, with their variables.
    pub tests: Vec<Box<dyn ChannelTest>>,
    /// What SET changed, for a hot upgrade to carry ([`changes`]).
    pub changed: changes::SetChanges,
}

impl Settings {
    /// The settings of `config`.
    pub fn from_config(config: &Config) -> Settings {
        Settings {
            channel_margin: config.channel_margin,
            nick_margin: config.nick_margin,
            channel_cutoff: config.channel_cutoff,
            vote_cutoff: config.vote_cutoff,
            tests: battery(&config.tests),
            changed: changes::SetChanges::default(),
        }
    }

    /// Sets the test variable `var` (upper case) to `value` (GNUWorld's `setTestVariable`): the name of the test that
    /// took it, or `None` when none did.
    pub fn set_test_variable(&mut self, var: &str, value: &str) -> Option<&'static str> {
        self.tests
            .iter_mut()
            .find_map(|t| (t.set_variable(var, value) == SetVariable::Set).then(|| t.name()))
    }
}

/// A channel on the active list (GNUWorld's `activeChannel`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ActiveChannel {
    /// Its name as the network shows it.
    pub name: String,
    /// When it was reported or last joined (unix ms); it expires `dc_interval` after this.
    pub last_join_ms: u64,
    /// When a member last changed nick (unix ms; 0: never). GNUWorld's `setLastNick` wrote the last join instead.
    pub last_nick_ms: u64,
}

/// One test's result on a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestResult {
    /// The test.
    pub name: &'static str,
    /// Whether the channel passed it.
    pub passed: bool,
}

/// The vote on a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// The weight of the failed tests.
    pub failed: u32,
    /// Each test's result, in order.
    pub results: Vec<TestResult>,
}

/// The outcome of checking every channel ([`Detector::check_channels`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sweep {
    /// The channels on the network.
    pub channels: usize,
    /// The channels voted drone channels.
    pub failures: usize,
    /// Their members, added up.
    pub drones: usize,
    /// The report lines, one per drone channel.
    pub reports: Vec<String>,
}

/// The drone detector: settings, calibration, scores and the active list.
#[derive(Debug)]
pub struct Detector {
    /// What SET changes.
    pub settings: Settings,
    calibration: Option<Calibration>,
    scores: Scores,
    /// By exact channel name (GNUWorld's `droneChannels`).
    active: BTreeMap<String, ActiveChannel>,
}

impl Detector {
    /// A detector with the settings of `config`, not calibrated.
    pub fn new(config: &Config) -> Detector {
        Detector {
            settings: Settings::from_config(config),
            calibration: None,
            scores: Scores::new(),
            active: BTreeMap::new(),
        }
    }

    /// The calibration, once there is one.
    pub fn calibration(&self) -> Option<&Calibration> {
        self.calibration.as_ref()
    }

    /// The scores.
    pub fn scores(&self) -> &Scores {
        &self.scores
    }

    /// Calibrates over `net` and scores every client (GNUWorld's `calculateEntropy` then `setNickStates`).
    pub fn calibrate(&mut self, net: &State) -> &Calibration {
        self.calibrate_timed(net);
        // Set by `calibrate_timed`; the fallback never runs.
        self.calibration
            .get_or_insert_with(|| Calibration::from_state(net))
    }

    /// [`Detector::calibrate`], with how long the calibration's steps took and then the scoring (in ms).
    pub fn calibrate_timed(&mut self, net: &State) -> (CalibrationTimes, u128) {
        let (calibration, times) = Calibration::from_users_timed(net.users.values());
        self.calibration = Some(calibration);
        (times, self.rescore(net))
    }

    /// Scores every client of `net` again against the current calibration (GNUWorld's `setNickStates`, run by
    /// `resetAndCheck`); nothing before the first calibration. How long it took, in ms.
    pub fn rescore(&mut self, net: &State) -> u128 {
        let started = tokio::time::Instant::now();
        let Some(calibration) = &self.calibration else {
            return 0;
        };
        let margin = self.settings.nick_margin;
        self.scores = net
            .users
            .iter()
            .map(|(s, u)| (*s, client_state(calibration, margin, u)))
            .collect();
        started.elapsed().as_millis()
    }

    /// Scores `session`, a client that connected after the calibration; nothing before the first one.
    pub fn score_new(&mut self, net: &State, session: SessionId) {
        let (Some(calibration), Some(user)) = (&self.calibration, net.users.get(&session)) else {
            return;
        };
        let score = client_state(calibration, self.settings.nick_margin, user);
        self.scores.insert(session, score);
    }

    /// Forgets `session`, which left the network.
    pub fn forget(&mut self, session: SessionId) {
        self.scores.remove(&session);
    }

    /// The score of `session`, if it was scored.
    pub fn client(&self, session: SessionId) -> Option<ClientScore> {
        self.scores.get(&session).copied()
    }

    /// Whether `session` is normal (a client never scored is).
    pub fn is_normal(&self, session: SessionId) -> bool {
        score::is_normal(&self.scores, session)
    }

    /// Every test's result on `channel` and the failed weight.
    pub fn verdict(&self, net: &State, channel: &Channel) -> Verdict {
        let cx = TestCx {
            net,
            scores: &self.scores,
            channel_margin: self.settings.channel_margin,
        };
        let mut failed = 0;
        let results = self
            .settings
            .tests
            .iter()
            .map(|t| {
                let passed = t.is_normal(&cx, channel);
                if !passed {
                    failed += t.weight();
                }
                TestResult {
                    name: t.name(),
                    passed,
                }
            })
            .collect();
        Verdict { failed, results }
    }

    /// Votes on `channel` at `now_ms`: a drone channel goes on the active list (as if just joined) and its report line
    /// is returned (GNUWorld's `checkChannel`).
    pub fn check_channel(&mut self, net: &State, channel: &Channel, now_ms: u64) -> Option<String> {
        let failed = self.verdict(net, channel).failed;
        if failed < self.settings.vote_cutoff {
            return None;
        }
        self.active.insert(
            channel.name.clone(),
            ActiveChannel {
                name: channel.name.clone(),
                last_join_ms: now_ms,
                last_nick_ms: 0,
            },
        );
        Some(report::report_line(failed, channel, now_ms))
    }

    /// Whether `channel` is too small to check or exceptional.
    fn skipped(&self, channel: &Channel, exceptional: &impl Fn(&str) -> bool) -> bool {
        channel.members.len() < usize::try_from(self.settings.channel_cutoff).unwrap_or(usize::MAX)
            || exceptional(&channel.name)
    }

    /// Checks every channel of `net` (GNUWorld's `checkChannels`, `dronescan.cc` 1956-1983) but those too small
    /// (exceptional ones too, as GNUWorld) or, with `skip_active`, already on the active list.
    pub fn check_channels(&mut self, net: &State, now_ms: u64, skip_active: bool) -> Sweep {
        let cutoff = usize::try_from(self.settings.channel_cutoff).unwrap_or(usize::MAX);
        let mut sweep = Sweep::default();
        for channel in net.channels.values() {
            sweep.channels += 1;
            if channel.members.len() < cutoff
                || (skip_active && self.active.contains_key(&channel.name))
            {
                continue;
            }
            if let Some(line) = self.check_channel(net, channel, now_ms) {
                sweep.failures += 1;
                sweep.drones += channel.members.len();
                sweep.reports.push(line);
            }
        }
        sweep
    }

    /// A user joined `channel` at `now_ms` (GNUWorld's `handleChannelJoin`): a channel off the active list is checked,
    /// one on it has its last join refreshed. The report line of a new drone channel.
    pub fn on_join(
        &mut self,
        net: &State,
        channel: &str,
        now_ms: u64,
        exceptional: impl Fn(&str) -> bool,
    ) -> Option<String> {
        let channel = net.channels.get(&casefold(channel))?;
        if self.skipped(channel, &exceptional) {
            return None;
        }
        let report = if self.active.contains_key(&channel.name) {
            None
        } else {
            self.check_channel(net, channel, now_ms)
        };
        if let Some(active) = self.active.get_mut(&channel.name) {
            active.last_join_ms = now_ms;
        }
        report
    }

    /// `session` changed nick at `now_ms` (GNUWorld's `handleNickChange`, as it was meant): each of its channels off
    /// the active list is checked, each on it has its last nick change set. The report lines of new drone channels.
    pub fn on_nick_change(
        &mut self,
        net: &State,
        session: SessionId,
        now_ms: u64,
        exceptional: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let Some(user) = net.users.get(&session) else {
            return Vec::new();
        };
        let mut reports = Vec::new();
        for key in &user.channels {
            let Some(channel) = net.channels.get(key) else {
                continue;
            };
            if self.skipped(channel, &exceptional) {
                continue;
            }
            if !self.active.contains_key(&channel.name)
                && let Some(line) = self.check_channel(net, channel, now_ms)
            {
                reports.push(line);
            }
            if let Some(active) = self.active.get_mut(&channel.name) {
                active.last_nick_ms = now_ms;
            }
        }
        reports
    }

    /// Drops the channels nobody joined for `dc_interval` before `now_ms`; returns their names.
    pub fn expire(&mut self, now_ms: u64, dc_interval: Duration) -> Vec<String> {
        let interval = u64::try_from(dc_interval.as_millis()).unwrap_or(u64::MAX);
        let since = now_ms.saturating_sub(interval);
        let mut gone = Vec::new();
        self.active.retain(|_, a| {
            let keep = a.last_join_ms > since;
            if !keep {
                gone.push(a.name.clone());
            }
            keep
        });
        gone
    }

    /// The active list, by exact name.
    pub fn active(&self) -> impl Iterator<Item = (&String, &ActiveChannel)> {
        self.active.iter()
    }

    /// Puts `channels` on the active list (a hot upgrade's handover), keyed by their names.
    pub fn restore_active(&mut self, channels: Vec<ActiveChannel>) {
        self.active = channels.into_iter().map(|a| (a.name.clone(), a)).collect();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
