//! What the join counter's timer decides (GNUWorld's `processJoinPartChannels`), as pure functions over a window, the
//! settings and the network.
//!
//! For each channel whose joins reached `jc_cutoff` in the window ([`window_report`]), each IP of its per-IP table is
//! looked at in IP order:
//!
//! - **Listed** ([`listed`]) when it joined and parted at least `jc_min_join_to_gline` times each, or joined at least
//!   `jc_min_join_to_gline_jonly` times in a flood of at least `jc_min_jf_jonly_size_to_gline` joins.
//! - A listed IP from which an IRC operator or a logged-in client joined is **excluded**: listed as
//!   `<ip>[O]`, `<ip>[L]` or `<ip>[OL]`.
//! - Any other listed IP is listed with its join count and the nicks of its clients still on that IP, and is
//!   **G-lined** when [`ok_to_gline`] holds for it: G-lines are on, half of `jc_grace_period_burst_or_split` has passed
//!   since the last link and since the last split, the flood has more than `jc_min_jf_size_to_gline` joins, and either
//!   more than `jc_min_jf_size_to_gline` parts or the IP's joins and the flood's size meet the join-only thresholds.
//!
//! The console lines are GNUWorld's, including its oddities: the lines are flushed at 400 characters with the
//! verdict of the IP at hand, the final lines say `Glining` when any IP was G-lined, and
//! `Glining <n> floodbots from <m> different ips` closes every flooded channel, even with nothing G-lined.
//!
//! The pending IPs of the cross-channel tracker become G-lines in [`per_ip_glines`].

use std::net::IpAddr;
use std::time::Duration;

use rustworld_mesh::State;
use rustworld_util::irc::casefold;
use tokio::time::Instant;

use super::join::{IpJoins, JoinWindow, numeric_ip, user_ip};
use super::per_ip::IpTracker;
use crate::config::Config;

/// The length at which GNUWorld flushes a list of names to the console.
const FLUSH_AT: usize = 400;

/// The length at which GNUWorld flushes the list of the cross-channel G-lines.
const PER_IP_FLUSH_AT: usize = 380;

/// The times the grace period counts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grace {
    /// Now.
    pub now: Instant,
    /// The last `Ready` or `ServerLinked` (GNUWorld's `lastBurstTime`); `None` before any.
    pub last_burst: Option<Instant>,
    /// The last `ServerSplit` (GNUWorld's `lastSplitTime`); `None` before any.
    pub last_split: Option<Instant>,
    /// `jc_grace_period_burst_or_split`.
    pub period: Duration,
}

impl Grace {
    /// Whether at least `period` has passed since `since` (always, without one).
    fn passed(&self, since: Option<Instant>, period: Duration) -> bool {
        since.is_none_or(|t| self.now.saturating_duration_since(t) >= period)
    }

    /// Whether the whole period has passed since the last link: joins are counted, and counted per IP, only then.
    pub fn after_burst(&self) -> bool {
        self.passed(self.last_burst, self.period)
    }

    /// Whether half the period has passed since the last link and since the last split: G-lines need this. Half is
    /// in whole seconds, as GNUWorld's `jcGracePeriodBurstOrSplit / 2` on an `unsigned int` (`dronescan.cc` 1266):
    /// half of 5 s is 2 s.
    pub fn half_passed(&self) -> bool {
        let half = Duration::from_secs(self.period.as_secs() / 2);
        self.passed(self.last_burst, half) && self.passed(self.last_split, half)
    }
}

/// Whether an IP of a flooded channel is listed (see the module docs).
pub fn listed(config: &Config, window: &JoinWindow, ip: &IpJoins) -> bool {
    (ip.joins >= config.jc_min_join_to_gline && ip.parts >= config.jc_min_join_to_gline)
        || (ip.joins >= config.jc_min_join_to_gline_jonly
            && window.joins >= config.jc_min_jf_jonly_size_to_gline)
}

/// Whether a listed IP of a flooded channel may be G-lined (GNUWorld's `isoktogline`; see the module docs).
pub fn ok_to_gline(
    config: &Config,
    gline_enable: bool,
    grace: &Grace,
    window: &JoinWindow,
    ip: &IpJoins,
) -> bool {
    grace.half_passed()
        && gline_enable
        && window.joins > config.jc_min_jf_size_to_gline
        && (window.parts > config.jc_min_jf_size_to_gline
            || (ip.joins >= config.jc_min_join_to_gline_jonly
                && window.joins >= config.jc_min_jf_jonly_size_to_gline))
}

/// GNUWorld's `outputNames`: one console line for a list of names.
fn names_line(channel: &str, names: &str, exclude: bool, glining: bool) -> String {
    let what = if exclude {
        "Excluding"
    } else if glining {
        "Glining"
    } else {
        "Suppose to gline"
    };
    format!("{what} the following clients from {channel}: {names}")
}

/// What the timer does with one flooded channel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowReport {
    /// The console lines, all at WARN, in order.
    pub lines: Vec<String>,
    /// The IPs to G-line, in order.
    pub glines: Vec<IpAddr>,
}

/// The nicks of `ip`'s sessions that are still on the network from that IP.
fn present_nicks<'n>(net: &'n State, key: &str, ip: &IpJoins) -> Vec<&'n str> {
    ip.sessions
        .iter()
        .filter_map(|s| net.users.get(s))
        .filter(|u| user_ip(u).is_some_and(|a| numeric_ip(a) == key))
        .map(|u| u.nick.as_str())
        .collect()
}

/// The report on `window` at the end of its interval, or `None` when its joins stayed below `jc_cutoff`.
pub fn window_report(
    config: &Config,
    gline_enable: bool,
    grace: &Grace,
    window: &JoinWindow,
    net: &State,
) -> Option<WindowReport> {
    if window.joins < config.jc_cutoff {
        return None;
    }
    let channel = window.name.as_str();
    let size = net
        .channels
        .get(&casefold(channel))
        .map_or(0, |c| c.members.len());
    let mut report = WindowReport::default();
    report.lines.push(format!(
        "Join flood over in {channel}. Total joins: {}. Total parts: {}. Total size: {size}",
        window.joins, window.parts
    ));
    let mut names = String::new();
    let mut excluded = String::new();
    let mut any = false;
    let mut floodbots = 0usize;
    for (key, ip) in &window.by_ip {
        let ok = ok_to_gline(config, gline_enable, grace, window, ip);
        any |= ok;
        if !listed(config, window, ip) {
            continue;
        }
        if !ip.seen_oper && !ip.seen_logged_in {
            let nicks = present_nicks(net, key, ip);
            let temp = format!("{key}[{}]<{}>", ip.joins, nicks.join(","));
            if names.len() + temp.len() > FLUSH_AT {
                report.lines.push(names_line(channel, &names, false, ok));
                names.clear();
            }
            names.push(' ');
            names.push_str(&temp);
            if ok {
                report.glines.push(ip.ip);
                floodbots += nicks.len();
            }
        } else {
            let flags = match (ip.seen_oper, ip.seen_logged_in) {
                (true, true) => "OL",
                (true, false) => "O",
                _ => "L",
            };
            excluded.push_str(&format!("{key}[{flags}],"));
            if excluded.len() > FLUSH_AT {
                report.lines.push(names_line(channel, &excluded, true, ok));
                excluded.clear();
            }
        }
    }
    if !names.is_empty() {
        report.lines.push(names_line(channel, &names, false, any));
    }
    if !excluded.is_empty() {
        report.lines.push(names_line(channel, &excluded, true, any));
    }
    report.lines.push(format!(
        "Glining {floodbots} floodbots from {} different ips",
        report.glines.len()
    ));
    Some(report)
}

/// The G-lines of the cross-channel tracker's `pending` IPs: each IP once, leaving out those `queued` already, with
/// GNUWorld's console lines (all at WARN).
pub fn per_ip_glines(
    pending: &[IpAddr],
    tracker: &IpTracker,
    queued: impl Fn(IpAddr) -> bool,
) -> WindowReport {
    let mut report = WindowReport::default();
    let mut temp = String::new();
    for &ip in pending {
        if queued(ip) || report.glines.contains(&ip) {
            continue;
        }
        if temp.len() > PER_IP_FLUSH_AT {
            report
                .lines
                .push(format!("Glining the following clients:{temp}"));
            temp.clear();
        }
        let (count, nicks, channels) = tracker
            .get(ip)
            .map_or((0, String::new(), String::new()), |f| {
                (f.count, f.nicks.join(","), f.channels.join(","))
            });
        temp.push_str(&format!(
            " {}[{count}]<{nicks}>({channels})",
            numeric_ip(ip)
        ));
        report.glines.push(ip);
    }
    if !report.glines.is_empty() {
        report
            .lines
            .push(format!("Glining the following clients:{temp}"));
        report.lines.push(format!(
            "Glining {} different ips for multiple joins during join floods",
            report.glines.len()
        ));
    }
    report
}
