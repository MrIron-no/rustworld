//! Join floods, nick floods and the G-line queue (GNUWorld's `jcChanMap`, `ncChanMap`, `clientsIPFloodMap` and
//! `glineQueue`), as state driven by joins, parts, nick changes and three timers.
//!
//! - **Joins** ([`Floods::on_join`]): while RUNNING, a join to a channel of at least `channel_cutoff` members that is
//!   not exceptional, once `jc_grace_period_burst_or_split` has passed since the last link (`Ready` or
//!   `ServerLinked`), counts in the channel's [join window](join). From `jc_cutoff` joins the channel is join flooded
//!   (`<channel> is being join flooded.` at WARN) and its joins are kept per IP; with G-lines on they also count in the
//!   [cross-channel tracker](per_ip).
//! - **Parts** ([`Floods::on_part`]) count while the channel is join flooded (not in exceptional channels).
//! - **Every `jc_interval`** ([`Floods::process_joins`]) each flooded channel is reported and its flooding IPs listed
//!   and, when allowed, queued for G-lines ([`decide`]); then the tracker's IPs, and the windows start again.
//! - **Nick changes** ([`Floods::on_nick_change`]) count per channel of at least `channel_cutoff` members (not
//!   exceptional); at `nc_cutoff` a channel is reported as nick flooded, and every `nc_interval`
//!   ([`Floods::process_nicks`]) those at `nc_cutoff` or more are reported and the counts start again. Nick floods
//!   are reported only.
//! - **The [G-line queue](gline)** is drained by its own timer (in `wire`, with the events and the console).
//!
//! G-lines are on while `gline_enable` is: it starts as `jc_gline_enable` and SET GL turns it off and on again (on
//! only when the config enables it).

pub mod decide;
pub mod gline;
pub mod join;
pub mod per_ip;
pub mod saved;
pub(crate) mod wire;

use std::collections::BTreeMap;

use rustworld_mesh::{Channel, SessionId, State};
use rustworld_util::irc::casefold;
use tokio::time::Instant;

use self::decide::{Grace, per_ip_glines, window_report};
use self::gline::{GlineQueue, QueuedGline};
use self::join::{JoinRecord, JoinWindow, window_key};
use self::per_ip::IpTracker;
use crate::config::Config;
use crate::console::ConsoleLevel;

/// A console line: its level and text.
pub type Line = (ConsoleLevel, String);

/// What the join counter's timer did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Processed {
    /// The console lines, in order.
    pub lines: Vec<Line>,
    /// G-lines added to the queue.
    pub queued: usize,
}

/// The flood state.
#[derive(Debug)]
pub struct Floods {
    /// Whether join floods are G-lined now (GNUWorld's `jcGlineEnable`; SET GL).
    pub gline_enable: bool,
    /// The join windows, by [`join::window_key`] (GNUWorld's `noCaseCompare`).
    windows: BTreeMap<String, JoinWindow>,
    /// The cross-channel tracker.
    pub per_ip: IpTracker,
    /// Nick changes this window, by [`join::window_key`]: the name as shown and the count.
    nicks: BTreeMap<String, (String, u32)>,
    /// The G-line queue.
    pub queue: GlineQueue,
    /// The last `Ready` or `ServerLinked`.
    pub last_burst: Option<Instant>,
    /// The last `ServerSplit`.
    pub last_split: Option<Instant>,
}

impl Floods {
    /// The state of a new instance with `config`.
    pub fn new(config: &Config) -> Floods {
        Floods {
            gline_enable: config.jc_gline_enable,
            windows: BTreeMap::new(),
            per_ip: IpTracker::new(),
            nicks: BTreeMap::new(),
            queue: GlineQueue::new(),
            last_burst: None,
            last_split: None,
        }
    }

    /// The grace period's times at `now`.
    pub fn grace(&self, config: &Config, now: Instant) -> Grace {
        Grace {
            now,
            last_burst: self.last_burst,
            last_split: self.last_split,
            period: config.jc_grace_period_burst_or_split,
        }
    }

    /// The join windows, by [`join::window_key`], in GNUWorld's order.
    pub fn windows(&self) -> impl Iterator<Item = (&String, &JoinWindow)> {
        self.windows.iter()
    }

    /// `session` joined `channel` at `now` (GNUWorld's join counting in `handleChannelJoin` and `addJoin`); the caller
    /// has left out joins while BURSTING, small channels and exceptional ones. The console line when the join makes the
    /// channel join flooded.
    pub fn on_join(
        &mut self,
        config: &Config,
        net: &State,
        channel: &Channel,
        session: SessionId,
        now: Instant,
    ) -> Option<String> {
        let grace = self.grace(config, now);
        if !grace.after_burst() {
            return None;
        }
        let window = self
            .windows
            .entry(window_key(&channel.name))
            .or_insert_with(|| JoinWindow::new(&channel.name));
        let count = window.advance(session);
        let mut line = None;
        if count == config.jc_cutoff {
            line = Some(format!("{} is being join flooded.", window.name));
            window.flooded = true;
        }
        if !window.flooded {
            return line;
        }
        // Read now, as GNUWorld's addJoin reads them (jfChannel.cc 30-50): the joins so far are those of the users
        // still on the network, with their IP and flags of now.
        let joins: Vec<JoinRecord> = if count == config.jc_cutoff {
            window
                .joiners
                .iter()
                .filter_map(|s| JoinRecord::of(net, *s))
                .collect()
        } else {
            JoinRecord::of(net, session).into_iter().collect()
        };
        let track = self.gline_enable;
        for join in &joins {
            window.add_join(join);
            if let (true, Some(ip), Some(user)) = (track, join.ip, net.users.get(&join.session)) {
                self.per_ip.add(
                    ip,
                    &window.name,
                    &user.nick,
                    now,
                    config.jc_joins_per_ip_time,
                    config.jc_min_joins_per_ip_to_gline,
                );
            }
        }
        line
    }

    /// `session` parted `channel` (GNUWorld's `handleChannelPart`); counted while the channel is join flooded. The
    /// caller has left out parts while BURSTING and exceptional channels.
    pub fn on_part(&mut self, net: &State, channel: &str, session: SessionId) {
        if let Some(window) = self.windows.get_mut(&window_key(channel))
            && window.flooded
        {
            let ip = net.users.get(&session).and_then(join::user_ip);
            window.add_part(ip);
        }
    }

    /// `session` changed nick: each of its channels of at least `channel_cutoff` members that `exceptional` does not
    /// name counts it. The console lines of the channels that reach `nc_cutoff`.
    pub fn on_nick_change(
        &mut self,
        config: &Config,
        channel_cutoff: u32,
        net: &State,
        session: SessionId,
        exceptional: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let Some(user) = net.users.get(&session) else {
            return Vec::new();
        };
        let cutoff = usize::try_from(channel_cutoff).unwrap_or(usize::MAX);
        let mut lines = Vec::new();
        for key in &user.channels {
            let Some(channel) = net.channels.get(key) else {
                continue;
            };
            if channel.members.len() < cutoff || exceptional(&channel.name) {
                continue;
            }
            let (name, count) = self
                .nicks
                .entry(window_key(&channel.name))
                .or_insert_with(|| (channel.name.clone(), 0));
            *count = count.saturating_add(1);
            if *count == config.nc_cutoff {
                lines.push(format!("{name} is being nick flooded."));
            }
        }
        lines
    }

    /// The join counter's timer at `now` (GNUWorld's `processJoinPartChannels`): each flooded channel reported and its
    /// G-lines queued, then the tracker's; the tracker's old records dropped and the windows emptied.
    pub fn process_joins(&mut self, config: &Config, net: &State, now: Instant) -> Processed {
        let grace = self.grace(config, now);
        let mut out = Processed::default();
        let reason = config.jc_gline_reason.as_str();
        let length = config.jc_gline_length;
        for window in self.windows.values() {
            let Some(report) = window_report(config, self.gline_enable, &grace, window, net) else {
                continue;
            };
            let (close, lines) = report
                .lines
                .split_last()
                .map_or((None, &[][..]), |(l, r)| (Some(l), r));
            out.lines
                .extend(lines.iter().map(|l| (ConsoleLevel::Warn, l.clone())));
            for ip in report.glines {
                if self.queue.push(QueuedGline::on_ip(ip, reason, length)) {
                    out.queued += 1;
                }
            }
            out.lines
                .extend(close.map(|l| (ConsoleLevel::Warn, l.clone())));
        }
        let pending = self.per_ip.take_pending();
        let queue = &self.queue;
        let report = per_ip_glines(&pending, &self.per_ip, |ip| {
            queue.contains(&format!("*@{ip}"))
        });
        out.lines
            .extend(report.lines.into_iter().map(|l| (ConsoleLevel::Warn, l)));
        for ip in report.glines {
            if self.queue.push(QueuedGline::on_ip(ip, reason, length)) {
                out.queued += 1;
            }
        }
        self.per_ip.expire(now, config.jc_joins_per_ip_time);
        out.lines.push((
            ConsoleLevel::Debug,
            format!(
                "Clearing {} records from the join counter.",
                self.windows.len()
            ),
        ));
        self.windows.clear();
        out
    }

    /// The nick counter's timer: the channels still on the network with `nc_cutoff` nick changes or more reported, then
    /// the counts emptied.
    pub fn process_nicks(&mut self, config: &Config, net: &State) -> Vec<Line> {
        let mut lines = Vec::new();
        for (name, count) in self.nicks.values() {
            let Some(channel) = net.channels.get(&casefold(name)) else {
                continue;
            };
            if *count >= config.nc_cutoff {
                lines.push((
                    ConsoleLevel::Warn,
                    format!(
                        "Nick flood over in {name}. Total nick changes: {count}. Total size: {}",
                        channel.members.len()
                    ),
                ));
            }
        }
        lines.push((
            ConsoleLevel::Debug,
            format!(
                "Clearing {} records from the nick counter.",
                self.nicks.len()
            ),
        ));
        self.nicks.clear();
        lines
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
