//! The spies' bookkeeping across a hot upgrade ([`SavedSpies`]).
//!
//! The core hands the landed pool users over with their sessions and tags, so the spies stay on the network; what it
//! does not know is which spy client each one is and what it covers. [`Spies::save`] keeps that: the spies on the
//! network and on their way, the channels' primary and second spies, what each covers, the cooldowns, the kick
//! windows and stopped channels, the pending joins and personal quits (by their unix-ms due times), the sweeps' last
//! tries, the joins awaiting the members' confirmation, the quits to ask again, the returns waiting and each spy's
//! kill backoff, and the tag counter. [`Spies::restore`] puts it back in a fresh instance. After the first `Ready` the core
//! announces each carried spy again (`PoolEvent::Landed` with the tag it had, or `Gone` for one that left meanwhile);
//! the bookkeeping already has it, so it is kept, not quit and introduced again (see `life`).

use std::collections::{BTreeMap, BTreeSet};

use rustworld_mesh::SessionId;
use serde::{Deserialize, Serialize};

use super::{KickTrack, Leaving, Live, PendingJoin, Spawning, Spies};

/// What [`Spies::save`] keeps (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSpies {
    /// The next tag to give a spawn.
    pub next_tag: u64,
    /// Spies asked of the core, by tag.
    pub spawning: BTreeMap<u64, Spawning>,
    /// Spies on the network, by id.
    pub live: BTreeMap<i32, Live>,
    /// Spies quitting, by session.
    pub leaving: Vec<(SessionId, Leaving)>,
    /// Sessions of spies gone whose quit the network has not reported.
    pub former: Vec<SessionId>,
    /// Each channel's primary spy.
    pub active: BTreeMap<String, i32>,
    /// Each channel's second spy.
    pub second: BTreeMap<String, i32>,
    /// The channels each spy covers.
    pub covers: BTreeMap<i32, BTreeSet<String>>,
    /// When a spy may cover a channel again (unix seconds).
    pub cooldowns: Vec<((i32, String), i64)>,
    /// Kicks of spies by channel.
    pub kicks: BTreeMap<String, KickTrack>,
    /// Channels stopped after two kicks in 24 hours.
    pub stopped: BTreeSet<String>,
    /// Spy joins waiting for their delay.
    pub joins: Vec<PendingJoin>,
    /// Each live spy's personal quit (unix ms).
    pub quits: BTreeMap<i32, u64>,
    /// When a second spy was last tried per channel (unix seconds).
    pub second_last: BTreeMap<String, i64>,
    /// When a missing primary was last retried per channel (unix seconds).
    pub retry_last: BTreeMap<String, i64>,
    /// When each spy was put in each channel it covers (unix ms), for the sweep's check against the members.
    pub joined: Vec<((i32, String), u64)>,
    /// Quits the core did not take, by session, with their reasons: asked again by the sweep.
    pub quit_retry: Vec<(SessionId, String)>,
    /// Spies to introduce again after leaving the network unasked, and when (unix ms).
    pub returns: BTreeMap<i32, u64>,
    /// Each spy's last unasked leaving: its return's delay (seconds) and when it left (unix seconds): the backoff.
    pub kills: BTreeMap<i32, (u64, i64)>,
}

impl Spies {
    /// The bookkeeping to hand over (see the module documentation).
    pub fn save(&self) -> SavedSpies {
        SavedSpies {
            next_tag: self.next_tag,
            spawning: self.spawning.clone(),
            live: self.live.clone(),
            leaving: self.leaving.iter().map(|(s, l)| (*s, *l)).collect(),
            former: self.former.iter().copied().collect(),
            active: self.active.clone(),
            second: self.second.clone(),
            covers: self.covers.clone(),
            cooldowns: self
                .cooldowns
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect(),
            kicks: self.kicks.clone(),
            stopped: self.stopped.clone(),
            joins: self.joins.clone(),
            quits: self.quits.clone(),
            second_last: self.second_last.clone(),
            retry_last: self.retry_last.clone(),
            joined: self.joined.iter().map(|(k, v)| (k.clone(), *v)).collect(),
            quit_retry: self
                .quit_retry
                .iter()
                .map(|(s, r)| (*s, r.clone()))
                .collect(),
            returns: self.returns.clone(),
            kills: self.kills.clone(),
        }
    }

    /// Takes over `saved` (a fresh instance's bookkeeping is replaced). The tag counter moves past every tag in use,
    /// since the core refuses a spawn whose tag it still holds. No timer is armed: the first run arms one.
    pub fn restore(&mut self, saved: SavedSpies) {
        let past_spawning = saved
            .spawning
            .keys()
            .max()
            .map_or(1, |t| t.saturating_add(1));
        self.next_tag = saved.next_tag.max(past_spawning).max(1);
        self.spawning = saved.spawning;
        self.live = saved.live;
        self.leaving = saved.leaving.into_iter().collect();
        self.former = saved.former.into_iter().collect();
        self.active = saved.active;
        self.second = saved.second;
        self.covers = saved.covers;
        self.cooldowns = saved.cooldowns.into_iter().collect();
        self.kicks = saved.kicks;
        self.stopped = saved.stopped;
        self.joins = saved.joins;
        self.quits = saved.quits;
        self.second_last = saved.second_last;
        self.retry_last = saved.retry_last;
        self.joined = saved.joined.into_iter().collect();
        self.quit_retry = saved.quit_retry.into_iter().collect();
        self.returns = saved.returns;
        self.kills = saved.kills;
        self.burst_pending = false;
        self.timer = None;
    }
}
