//! Joins during join floods per IP, across channels (GNUWorld's `clientsIPFloodMap` and `IPJQueue`).
//!
//! While G-lines are on (and not within `jc_grace_period_burst_or_split` of the last link), each join that goes into a
//! flooded channel's per-IP table also counts here, by IP, over `jc_joins_per_ip_time`: the record starts at the first
//! such join and starts again with the first join after the time ran out. An IP that reaches
//! `jc_min_joins_per_ip_to_gline` joins is put on the pending list, once per such join as GNUWorld does. The join
//! counter's timer turns the pending list into G-lines ([`crate::flood::decide::per_ip_glines`]) and then drops the
//! records whose time ran out.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::Duration;

use tokio::time::Instant;

/// One IP's joins during floods (GNUWorld's `jcFloodClients`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpFlood {
    /// Joins counted.
    pub count: u32,
    /// When the record started.
    pub since: Instant,
    /// The channels joined, each once, in order.
    pub channels: Vec<String>,
    /// The nicks seen, each once, in order.
    pub nicks: Vec<String>,
}

/// The tracker.
#[derive(Debug, Default)]
pub struct IpTracker {
    floods: BTreeMap<IpAddr, IpFlood>,
    /// IPs over the threshold since the last run of the timer, with repeats (GNUWorld's `IPJQueue`).
    pending: Vec<IpAddr>,
}

impl IpTracker {
    /// An empty tracker.
    pub fn new() -> IpTracker {
        IpTracker::default()
    }

    /// Counts a join of `nick` from `ip` into `channel` at `now`, the record lasting `window` (strictly more and it
    /// starts again); puts `ip` on the pending list when it has `threshold` joins or more.
    pub fn add(
        &mut self,
        ip: IpAddr,
        channel: &str,
        nick: &str,
        now: Instant,
        window: Duration,
        threshold: u32,
    ) {
        let flood = self.floods.entry(ip).or_insert_with(|| IpFlood {
            count: 0,
            since: now,
            channels: Vec::new(),
            nicks: Vec::new(),
        });
        if now.saturating_duration_since(flood.since) > window {
            *flood = IpFlood {
                count: 0,
                since: now,
                channels: Vec::new(),
                nicks: Vec::new(),
            };
        }
        flood.count = flood.count.saturating_add(1);
        if !flood.channels.iter().any(|c| c == channel) {
            flood.channels.push(channel.to_owned());
        }
        if !flood.nicks.iter().any(|n| n == nick) {
            flood.nicks.push(nick.to_owned());
        }
        if flood.count >= threshold {
            self.pending.push(ip);
        }
    }

    /// A tracker with `floods` and the pending list `pending` (a hot upgrade's, `super::saved`).
    pub fn restored(floods: BTreeMap<IpAddr, IpFlood>, pending: Vec<IpAddr>) -> IpTracker {
        IpTracker { floods, pending }
    }

    /// Every record, by IP.
    pub fn records(&self) -> impl Iterator<Item = (&IpAddr, &IpFlood)> {
        self.floods.iter()
    }

    /// The pending list, with repeats, oldest first.
    pub fn pending(&self) -> &[IpAddr] {
        &self.pending
    }

    /// The record of `ip`.
    pub fn get(&self, ip: IpAddr) -> Option<&IpFlood> {
        self.floods.get(&ip)
    }

    /// The pending list, emptied.
    pub fn take_pending(&mut self) -> Vec<IpAddr> {
        std::mem::take(&mut self.pending)
    }

    /// Drops the records older than `window` at `now` (strictly older, as GNUWorld).
    pub fn expire(&mut self, now: Instant, window: Duration) {
        self.floods
            .retain(|_, f| now.saturating_duration_since(f.since) <= window);
    }

    /// How many IPs have a record.
    pub fn len(&self) -> usize {
        self.floods.len()
    }

    /// Whether no IP has one.
    pub fn is_empty(&self) -> bool {
        self.floods.is_empty()
    }
}
