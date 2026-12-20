//! Choosing a spy for a channel (GNUWorld's `selectSpyClient` and `selectFromCandidates`, `dronescan.cc`
//! 3829-3989).
//!
//! The channel's dedicated spies come first, from a random place in their list so several share the load; when none
//! of them will do, the general pool: every spy no channel has dedicated. In each list a candidate is eligible when it
//! is enabled, on the network and not cooling down for the channel, and (unless `forcejoin`) the channel's join rules
//! let it in ([`join_allowed`] for GNUWorld's `+i`, `+k`, full `+l`, `+r` without an account and ban checks,
//! `dronescan.cc` 3875-3884; its `+Z` refusal is left to the network, as GNUWorld has no such check). An idle
//! spy is taken at once; otherwise the least loaded, unless only an idle one will do (a second spy).

use std::collections::BTreeSet;

use rustworld_util::irc::casefold;
use rustworld_util::join::{JoinRefusal, join_allowed};

use super::{Spies, World};
use crate::spam::graph::lower;

/// Why candidates were passed over (GNUWorld's `SpyClientRejectionTally`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    /// Disabled.
    pub disabled: u32,
    /// Not on the network.
    pub not_live: u32,
    /// Cooling down for the channel.
    pub cooldown: u32,
    /// Refused by the channel's modes or bans.
    pub mode_or_ban: u32,
}

impl Tally {
    /// GNUWorld's diagnostic (`dronescan.cc` 3969-3973).
    pub fn diagnostic(&self) -> String {
        format!(
            "{} disabled, {} not live, {} on cooldown, {} blocked by channel mode/ban",
            self.disabled, self.not_live, self.cooldown, self.mode_or_ban
        )
    }
}

/// What a selection asks for.
#[derive(Debug, Clone, Copy)]
struct Want {
    /// Past the channel's join rules.
    forcejoin: bool,
    /// Only an idle spy will do.
    require_idle: bool,
    /// Never this spy.
    exclude: Option<i32>,
}

impl Spies {
    /// GNUWorld's `selectFromCandidates`: the first idle eligible candidate of `candidates`, else (unless
    /// `require_idle`) the eligible one covering the fewest channels, the first of those; never `exclude`.
    fn select_from(
        &mut self,
        w: &World<'_>,
        candidates: &[i32],
        key: &str,
        want: Want,
        tally: &mut Tally,
    ) -> Option<i32> {
        let now = w.now_secs();
        let hidden_host = ircu3_core::rules::settings(w.net).hidden_host.clone();
        let channel = w.net.channels.get(&casefold(key));
        let mut best: Option<(i32, usize)> = None;
        for &id in candidates {
            if Some(id) == want.exclude {
                continue;
            }
            let Some(spy) = w.spy(id) else {
                continue;
            };
            if !spy.enabled {
                tally.disabled += 1;
                continue;
            }
            let Some(live) = self.live.get(&id) else {
                tally.not_live += 1;
                continue;
            };
            let cooldown = (id, key.to_owned());
            if let Some(until) = self.cooldowns.get(&cooldown) {
                if now < *until {
                    tally.cooldown += 1;
                    continue;
                }
                self.cooldowns.remove(&cooldown);
            }
            if !want.forcejoin
                && let (Some(channel), Some(user)) = (channel, w.net.users.get(&live.session))
                && let Err(refusal) = join_allowed(channel, user, Some(&hidden_host))
                && !matches!(refusal, JoinRefusal::AlreadyMember | JoinRefusal::TlsOnly)
            {
                tally.mode_or_ban += 1;
                continue;
            }
            let load = self.covers.get(&id).map_or(0, BTreeSet::len);
            if load == 0 {
                return Some(id);
            }
            if want.require_idle {
                continue;
            }
            if best.is_none_or(|(_, n)| load < n) {
                best = Some((id, load));
            }
        }
        best.map(|(id, _)| id)
    }

    /// GNUWorld's `selectSpyClient`: a spy for `channel` (see the module documentation). On failure
    /// [`Spies::diagnostic`](Spies) says why, from the general pool's tally.
    pub fn select(
        &mut self,
        w: &World<'_>,
        channel: &str,
        forcejoin: bool,
        require_idle: bool,
        exclude: Option<i32>,
    ) -> Option<i32> {
        let key = lower(channel);
        let want = Want {
            forcejoin,
            require_idle,
            exclude,
        };
        let own: Vec<i32> = w.monitored.get(&key).map_or_else(Vec::new, |c| {
            w.tables
                .channel_spies
                .iter()
                .filter(|d| d.channel_id == c.id)
                .map(|d| d.spy_client_id)
                .collect()
        });
        if !own.is_empty() {
            let start = self.draw(0, own.len() as u64 - 1);
            let start = usize::try_from(start).unwrap_or(0);
            let rotated: Vec<i32> = own[start..].iter().chain(&own[..start]).copied().collect();
            let mut tally = Tally::default();
            let found = self.select_from(w, &rotated, &key, want, &mut tally);
            if found.is_some() {
                self.diagnostic.clear();
                return found;
            }
        }
        let reserved: BTreeSet<i32> = w
            .tables
            .channel_spies
            .iter()
            .map(|d| d.spy_client_id)
            .collect();
        let pool: Vec<i32> = w
            .tables
            .spy_clients
            .iter()
            .map(|s| s.id)
            .filter(|id| !reserved.contains(id))
            .collect();
        let mut tally = Tally::default();
        let found = self.select_from(w, &pool, &key, want, &mut tally);
        if found.is_some() {
            self.diagnostic.clear();
        } else {
            self.diagnostic = tally.diagnostic();
        }
        found
    }
}
