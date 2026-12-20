//! The join-flood and nick-flood counters and the cross-channel tracker across a hot upgrade ([`SavedFloods`]; ledger
//! H7, user decision 2026-12-20). GNUWorld has no hot upgrade.
//!
//! [`Floods::save`] keeps the join windows of this `jc_interval` (joins, parts, the joiners and the per-IP tables), the
//! nick counts of this `nc_interval`, the tracker's records (their start as an age, so `jc_joins_per_ip_time` goes on)
//! and its pending list; [`Floods::restore`] puts them back. The counter timers are armed afresh by `init`, so the
//! carried windows are reported and emptied a full interval after the upgrade. The G-line queue is carried apart
//! (`crate::state`); the grace period after the upgrade's `Ready` applies as after any `Ready`.
//!
//! Both are bounded, as the spam state is, so a save stays fast whatever a flood left: [`SAVE_MAX_FLOOD_CHANNELS`]
//! join windows (those with the most joins) and as many nick counts (the highest), [`SAVE_MAX_FLOOD_SESSIONS`]
//! sessions across the windows' joiners and per-IP lists (the newest), [`SAVE_MAX_FLOOD_IPS`] per-IP records across
//! the windows (those with the most joins), tracker records (the newest) and pending IPs (the newest), and
//! [`SAVE_MAX_FLOOD_NAMES`] channels and nicks across the tracker's records (the first seen).

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::Floods;
use super::join::JoinWindow;
use super::per_ip::{IpFlood, IpTracker};

/// The most join windows, and again the most nick counts, saved or restored.
pub const SAVE_MAX_FLOOD_CHANNELS: usize = 50_000;

/// The most sessions saved or restored across the join windows' joiners and per-IP lists.
pub const SAVE_MAX_FLOOD_SESSIONS: usize = 100_000;

/// The most per-IP records across the join windows, and again the most tracker records and pending IPs.
pub const SAVE_MAX_FLOOD_IPS: usize = 50_000;

/// The most channels and nicks across the tracker's records.
pub const SAVE_MAX_FLOOD_NAMES: usize = 100_000;

/// A tracker record, its start as an age.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedIpFlood {
    /// Joins counted.
    pub count: u32,
    /// How long ago the record started (ms).
    pub age_ms: u64,
    /// The channels joined, in order.
    pub channels: Vec<String>,
    /// The nicks seen, in order.
    pub nicks: Vec<String>,
}

/// What [`Floods::save`] keeps (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFloods {
    /// The join windows, by key, most joins first.
    pub windows: Vec<(String, JoinWindow)>,
    /// The nick counts: key, name as shown, count; the highest first.
    pub nicks: Vec<(String, String, u32)>,
    /// The tracker's records, newest first.
    pub per_ip: Vec<(IpAddr, SavedIpFlood)>,
    /// The tracker's pending list, oldest first.
    pub pending: Vec<IpAddr>,
}

/// Keeps the newest `n` of `v`.
fn keep_newest<T>(v: &mut Vec<T>, n: usize) {
    if v.len() > n {
        v.drain(..v.len() - n);
    }
}

/// `windows` within the bounds: the most joins first (ties by key), each window's newest joiners, its per-IP records
/// with the most joins, and their newest sessions.
pub fn bound_windows(mut windows: Vec<(String, JoinWindow)>) -> Vec<(String, JoinWindow)> {
    windows.sort_by(|(ka, a), (kb, b)| b.joins.cmp(&a.joins).then_with(|| ka.cmp(kb)));
    windows.truncate(SAVE_MAX_FLOOD_CHANNELS);
    let mut sessions = SAVE_MAX_FLOOD_SESSIONS;
    let mut ips = SAVE_MAX_FLOOD_IPS;
    for (_, w) in &mut windows {
        keep_newest(&mut w.joiners, sessions);
        sessions -= w.joiners.len();
        if w.by_ip.len() > ips {
            let mut by_joins: Vec<(String, u32)> =
                w.by_ip.iter().map(|(k, r)| (k.clone(), r.joins)).collect();
            by_joins.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            for (key, _) in by_joins.into_iter().skip(ips) {
                w.by_ip.remove(&key);
            }
        }
        ips -= w.by_ip.len();
        for r in w.by_ip.values_mut() {
            keep_newest(&mut r.sessions, sessions);
            sessions -= r.sessions.len();
        }
    }
    windows
}

/// `nicks` within the bounds: the highest counts first (ties by key).
pub fn bound_nicks(mut nicks: Vec<(String, String, u32)>) -> Vec<(String, String, u32)> {
    nicks.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    nicks.truncate(SAVE_MAX_FLOOD_CHANNELS);
    nicks
}

/// The tracker's `records` and `pending` within the bounds: the newest records (ties by IP), each with its first
/// channels and nicks, and the newest pending IPs.
pub fn bound_tracker(
    mut records: Vec<(IpAddr, SavedIpFlood)>,
    mut pending: Vec<IpAddr>,
) -> (Vec<(IpAddr, SavedIpFlood)>, Vec<IpAddr>) {
    records.sort_by(|(ia, a), (ib, b)| a.age_ms.cmp(&b.age_ms).then_with(|| ia.cmp(ib)));
    records.truncate(SAVE_MAX_FLOOD_IPS);
    let mut names = SAVE_MAX_FLOOD_NAMES;
    for (_, r) in &mut records {
        r.channels.truncate(names);
        names -= r.channels.len();
        r.nicks.truncate(names);
        names -= r.nicks.len();
    }
    keep_newest(&mut pending, SAVE_MAX_FLOOD_IPS);
    (records, pending)
}

impl Floods {
    /// The counters and the tracker at `now`, bounded (see the module documentation).
    pub fn save(&self, now: Instant) -> SavedFloods {
        let records = self
            .per_ip
            .records()
            .map(|(ip, f)| {
                let age = now.saturating_duration_since(f.since).as_millis();
                (
                    *ip,
                    SavedIpFlood {
                        count: f.count,
                        age_ms: u64::try_from(age).unwrap_or(u64::MAX),
                        channels: f.channels.clone(),
                        nicks: f.nicks.clone(),
                    },
                )
            })
            .collect();
        let (per_ip, pending) = bound_tracker(records, self.per_ip.pending().to_vec());
        SavedFloods {
            windows: bound_windows(
                self.windows
                    .iter()
                    .map(|(k, w)| (k.clone(), w.clone()))
                    .collect(),
            ),
            nicks: bound_nicks(
                self.nicks
                    .iter()
                    .map(|(k, (name, n))| (k.clone(), name.clone(), *n))
                    .collect(),
            ),
            per_ip,
            pending,
        }
    }

    /// Puts back what an older process saved, at `now`, within the bounds.
    pub fn restore(&mut self, saved: SavedFloods, now: Instant) {
        self.windows = bound_windows(saved.windows).into_iter().collect();
        self.nicks = bound_nicks(saved.nicks)
            .into_iter()
            .map(|(k, name, n)| (k, (name, n)))
            .collect();
        let (records, pending) = bound_tracker(saved.per_ip, saved.pending);
        let floods: BTreeMap<IpAddr, IpFlood> = records
            .into_iter()
            .map(|(ip, r)| {
                let since = now
                    .checked_sub(Duration::from_millis(r.age_ms))
                    .unwrap_or(now);
                (
                    ip,
                    IpFlood {
                        count: r.count,
                        since,
                        channels: r.channels,
                        nicks: r.nicks,
                    },
                )
            })
            .collect();
        self.per_ip = IpTracker::restored(floods, pending);
    }
}
