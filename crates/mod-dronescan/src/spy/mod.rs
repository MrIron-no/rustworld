//! Spy clients (GNUWorld's "spy client live management", `dronescan.cc` 3507-4382): users the module introduces from
//! its spy client table, one of which sits in each monitored channel that is not `joinasservice`, so the spam engine
//! sees the messages there.
//!
//! [`Spies`] is the bookkeeping, as pure code: it is given a [`World`] (the config, the tables, the monitored
//! channels, the network state and the time) and leaves what is to be done as [`Effect`]s, which the module applies
//! (see `wire`). Its maps are GNUWorld's:
//!
//! - **live** (`liveSpyClientsMap`): the spies on the network, by id, with their session. A spy is introduced through
//!   the core's user pool ([`UserSpec`]): it is *spawning* until the core says it landed (or refused it);
//! - **active** and **second** (`chanActiveSpyMap`, `chanSecondSpyMap`): each channel's primary spy and its temporary
//!   second one, by the channel's lower-case name;
//! - **covers** (`spyClientChanMap`): the channels each spy is in for the module (none: idle);
//! - **cooldowns** (`spyClientChanCooldown`): when a spy may cover a channel again after leaving it;
//! - **kicks** and **stopped** (`chanKickTrackMap`, `kickStoppedChannels`): two kicks of a spy in 24 hours stop the
//!   channel until the module is loaded again;
//! - the pending **joins** (`pendingJoinTimers`) and **personal quits** (`pendingSpyQuitTimers`), by due time; the
//!   module runs one timer for the earliest ([`Spies::next_due`]).
//!
//! Selection ([`select`]), the life of a spy ([`life`]) and the channels ([`channels`]) are in their files; the
//! wiring to the network is `wire`.

pub mod channels;
pub mod life;
pub mod select;
pub mod state;
pub(crate) mod wire;

use std::collections::{BTreeMap, BTreeSet};

use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use rustworld_core::UserSpec;
use rustworld_mesh::{SessionId, State};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::spam::graph::lower;
use crate::store::SpamTables;
use crate::store::spam::MonitoredChannel;
use crate::store::spies::SpyClient;

/// GNUWorld's `randomQuitReason` pool (`dronescan.cc` 4081-4090), the duplicate kept.
pub const QUIT_REASONS: [&str; 8] = [
    "Ping timeout",
    "Quit: Client closed",
    "Read error: Operation timed out",
    "Quit",
    "Signed off",
    "Read error: Connection reset by peer",
    "Quit: Client closed",
    "EOF from client",
];

/// The quit reason of a spy disabled or deleted (`dronescan.cc` 3808).
pub const DISABLED_REASON: &str = "Spy client disabled";

/// What the module sees when it asks the bookkeeping something.
#[derive(Clone, Copy)]
pub struct World<'a> {
    /// The module's config.
    pub config: &'a Config,
    /// The tables: the spy clients and their dedications.
    pub tables: &'a SpamTables,
    /// The monitored channels by lower-case name (GNUWorld's `monitoredChannelsMap`).
    pub monitored: &'a BTreeMap<String, MonitoredChannel>,
    /// The network state.
    pub net: &'a State,
    /// Now, in unix ms.
    pub now_ms: u64,
}

impl World<'_> {
    /// The spy client `id` of the table.
    pub fn spy(&self, id: i32) -> Option<&SpyClient> {
        self.tables.spy_clients.iter().find(|s| s.id == id)
    }

    /// Now in unix seconds (GNUWorld's `time(0)`).
    pub fn now_secs(&self) -> i64 {
        i64::try_from(self.now_ms / 1000).unwrap_or(i64::MAX)
    }
}

/// Something the bookkeeping wants done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Introduce this user (`Ctx::spawn_users`); the spy is spawning by its tag.
    Spawn(UserSpec),
    /// The spy `session` joins `channel`.
    Join {
        /// The spy.
        session: SessionId,
        /// The channel, by its name in the state.
        channel: String,
    },
    /// The spy `session` parts `channel` without a reason.
    Part {
        /// The spy.
        session: SessionId,
        /// The channel.
        channel: String,
    },
    /// The spy `session` quits with `reason`.
    Quit {
        /// The spy.
        session: SessionId,
        /// Why.
        reason: String,
    },
    /// A line for the console channel (GNUWorld's `Message(consoleChannel, ...)`: no prefix, whatever `consoleLevel`
    /// says), logged at WARN ([`crate::console`]).
    Console(String),
    /// A line for the module's log only (GNUWorld's `elog`), at WARN.
    Log(String),
}

/// A spy on the network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Live {
    /// Its session.
    pub session: SessionId,
    /// The nick it was introduced with.
    pub nick: String,
}

/// A spy asked of the core and not landed yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spawning {
    /// The spy client.
    pub id: i32,
    /// The nick asked for.
    pub nick: String,
    /// The nick refusals so far, each retried with a suffix.
    pub refusals: u32,
}

/// A spy whose quit was asked and has not left the state yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leaving {
    /// The spy client.
    pub id: i32,
    /// Whether it comes back once gone (a personal quit, or enabled again meanwhile).
    pub reintroduce: bool,
}

/// A spy join waiting for its delay (GNUWorld's `pendingJoinTimers` entry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingJoin {
    /// When it is due (unix ms).
    pub due_ms: u64,
    /// The channel's lower-case name.
    pub channel: String,
    /// Whether the channel was `forcejoin` when it was scheduled.
    pub forcejoin: bool,
}

/// Kicks of spies in a channel (GNUWorld's `ChanKickTrack`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KickTrack {
    /// Kicks in the window.
    pub count: u32,
    /// When the window started (unix seconds).
    pub first: i64,
}

/// The spy clients' bookkeeping (see the module documentation).
#[derive(Debug)]
pub struct Spies {
    rng: StdRng,
    next_tag: u64,
    /// Spies asked of the core, by tag.
    pub(crate) spawning: BTreeMap<u64, Spawning>,
    /// Spies on the network, by id.
    pub(crate) live: BTreeMap<i32, Live>,
    /// Spies quitting, by session.
    pub(crate) leaving: BTreeMap<SessionId, Leaving>,
    /// Sessions of spies the pool reported gone while still in the state, whose quit the network has not reported yet
    /// (their quits are not checked for spam). The core reports the quit first, so this is rarely used.
    pub(crate) former: BTreeSet<SessionId>,
    /// Each channel's primary spy.
    pub(crate) active: BTreeMap<String, i32>,
    /// Each channel's second spy.
    pub(crate) second: BTreeMap<String, i32>,
    /// The channels each spy covers.
    pub(crate) covers: BTreeMap<i32, BTreeSet<String>>,
    /// When a spy may cover a channel again (unix seconds).
    pub(crate) cooldowns: BTreeMap<(i32, String), i64>,
    /// Kicks of spies by channel.
    pub(crate) kicks: BTreeMap<String, KickTrack>,
    /// Channels stopped after two kicks in 24 hours.
    pub(crate) stopped: BTreeSet<String>,
    /// Spy joins waiting for their delay, in the order scheduled.
    pub(crate) joins: Vec<PendingJoin>,
    /// Each live spy's personal quit (unix ms).
    pub(crate) quits: BTreeMap<i32, u64>,
    /// When a second spy was last tried per channel (unix seconds).
    pub(crate) second_last: BTreeMap<String, i64>,
    /// When a missing primary was last retried per channel (unix seconds).
    pub(crate) retry_last: BTreeMap<String, i64>,
    /// Whether the channels are to be scheduled once the spies asked at `Ready` have landed (GNUWorld's
    /// `BurstChannels`).
    pub(crate) burst_pending: bool,
    /// Why the last selection found no spy (GNUWorld's `lastSpyClientSelectionDiagnostic`).
    pub(crate) diagnostic: String,
    /// The module's timer for the earliest due join or quit: its id and when it fires (unix ms).
    pub(crate) timer: Option<(u64, u64)>,
    /// When each spy was put in each channel it covers (unix ms): one still not among the members a grace period
    /// later is taken for missing ([`channels::JOIN_GRACE_MS`]).
    pub(crate) joined: BTreeMap<(i32, String), u64>,
    /// Quits the core did not take, by session, with their reasons: asked again by the minute's sweep.
    pub(crate) quit_retry: BTreeMap<SessionId, String>,
    /// Spies to introduce again after leaving the network unasked, and when (unix ms).
    pub(crate) returns: BTreeMap<i32, u64>,
    /// Each spy's last unasked leaving: the delay its return took (seconds) and when it left (unix seconds).
    pub(crate) kills: BTreeMap<i32, (u64, i64)>,
    /// What is to be done.
    out: Vec<Effect>,
}

impl Spies {
    /// No spies; draws seeded with `seed`.
    pub fn new(seed: u64) -> Spies {
        Spies {
            rng: StdRng::seed_from_u64(seed),
            next_tag: 1,
            spawning: BTreeMap::new(),
            live: BTreeMap::new(),
            leaving: BTreeMap::new(),
            former: BTreeSet::new(),
            active: BTreeMap::new(),
            second: BTreeMap::new(),
            covers: BTreeMap::new(),
            cooldowns: BTreeMap::new(),
            kicks: BTreeMap::new(),
            stopped: BTreeSet::new(),
            joins: Vec::new(),
            quits: BTreeMap::new(),
            second_last: BTreeMap::new(),
            retry_last: BTreeMap::new(),
            burst_pending: false,
            diagnostic: String::new(),
            timer: None,
            joined: BTreeMap::new(),
            quit_retry: BTreeMap::new(),
            returns: BTreeMap::new(),
            kills: BTreeMap::new(),
            out: Vec::new(),
        }
    }

    /// What is to be done, in order; taken.
    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.out)
    }

    fn emit(&mut self, effect: Effect) {
        self.out.push(effect);
    }

    fn console(&mut self, text: String) {
        self.out.push(Effect::Console(text));
    }

    /// A draw in `[min, max]` (GNUWorld's `min + rand() % (max - min + 1)` when `max > min`, else `min`).
    fn draw(&mut self, min: u64, max: u64) -> u64 {
        if max > min {
            self.rng.random_range(min..=max)
        } else {
            min
        }
    }

    /// A random quit reason (GNUWorld's `randomQuitReason`).
    fn quit_reason(&mut self) -> String {
        let i = self.rng.random_range(0..QUIT_REASONS.len());
        QUIT_REASONS[i].to_owned()
    }

    /// The live spy whose session is `session`.
    pub fn id_of(&self, session: SessionId) -> Option<i32> {
        self.live
            .iter()
            .find(|(_, l)| l.session == session)
            .map(|(id, _)| *id)
    }

    /// Whether `session` is a spy on the network or one leaving it: messages to it are a spy's, never commands.
    pub fn owns(&self, session: SessionId) -> bool {
        self.id_of(session).is_some() || self.leaving.contains_key(&session)
    }

    /// Whether `session` is or was a spy whose quit has not been reported: its quit is not checked for spam (GNUWorld
    /// scores none, its departing client having no channels left, `server.cc` 2763-2777, `Network.cc` 333-362).
    pub fn was_spy(&self, session: SessionId) -> bool {
        self.owns(session) || self.former.contains(&session)
    }

    /// The network reported `session` gone: it is forgotten.
    pub fn forget(&mut self, session: SessionId) {
        self.former.remove(&session);
    }

    /// The primary spy of `channel` on the network, by session.
    pub fn primary(&self, channel: &str) -> Option<SessionId> {
        let id = self.active.get(&lower(channel))?;
        self.live.get(id).map(|l| l.session)
    }

    /// GNUWorld's `isPrimarySpyClient` (`dronescan.cc` 3536-3546): whether `session` is the primary spy of `channel`,
    /// or the channel has no primary on the network (it fails open).
    pub fn is_primary(&self, session: SessionId, channel: &str) -> bool {
        self.primary(channel).is_none_or(|p| p == session)
    }

    /// GNUWorld's `liveSpyStatusForChannel` (`SPAMCommand.cc` 223-238): the stored nick of the channel's primary
    /// (`-` for none), with `+<nick>` for its second spy.
    pub fn live_status(&self, tables: &SpamTables, key: &str) -> String {
        let nick = |id: &i32| {
            tables
                .spy_clients
                .iter()
                .find(|s| s.id == *id)
                .map(|s| s.nick.clone())
        };
        let Some(primary) = self.active.get(key) else {
            return "-".to_owned();
        };
        let mut status = nick(primary).unwrap_or_else(|| "-".to_owned());
        if let Some(second) = self.second.get(key).and_then(nick) {
            status.push('+');
            status.push_str(&second);
        }
        status
    }

    /// When the earliest pending join, personal quit or return is due (unix ms).
    pub fn next_due(&self) -> Option<u64> {
        let join = self.joins.iter().map(|j| j.due_ms);
        let quit = self.quits.values().copied();
        let back = self.returns.values().copied();
        join.chain(quit).chain(back).min()
    }

    /// Runs what is due: the joins (GNUWorld's join timers, `dronescan.cc` 4052-4061), the personal quits, then the
    /// returns of spies that left unasked.
    pub fn tick(&mut self, w: &World<'_>) {
        let (due, later): (Vec<PendingJoin>, Vec<PendingJoin>) = std::mem::take(&mut self.joins)
            .into_iter()
            .partition(|j| j.due_ms <= w.now_ms);
        self.joins = later;
        for join in due {
            self.do_join(w, &join.channel, join.forcejoin);
        }
        let quits: Vec<i32> = self
            .quits
            .iter()
            .filter(|(_, due)| **due <= w.now_ms)
            .map(|(id, _)| *id)
            .collect();
        for id in quits {
            self.quits.remove(&id);
            self.personal_quit(w, id);
        }
        let back: Vec<i32> = self
            .returns
            .iter()
            .filter(|(_, due)| **due <= w.now_ms)
            .map(|(id, _)| *id)
            .collect();
        for id in back {
            self.returns.remove(&id);
            if let Some(spy) = w.spy(id).cloned() {
                self.introduce(w, &spy, false, 0);
            }
        }
    }

    /// The minute's sweep (GNUWorld's `checkSecondSpyJoins` and `checkMissingSpyJoins`, `dronescan.cc` 1157-1169):
    /// spies recorded in channels they are not in are dropped, refused quits asked again, then the second spies and
    /// the channels without a primary.
    pub fn sweep(&mut self, w: &World<'_>) {
        self.drop_absent(w);
        let retry: Vec<(SessionId, String)> =
            std::mem::take(&mut self.quit_retry).into_iter().collect();
        for (session, reason) in retry {
            self.emit(Effect::Quit { session, reason });
        }
        self.check_second_joins(w);
        self.check_missing_joins(w);
    }

    /// The core did not take the quit of `session`: it is asked again by the next sweep.
    pub fn quit_failed(&mut self, session: SessionId, reason: String) {
        self.quit_retry.insert(session, reason);
    }
}

/// The monitored channels of `tables` by lower-case name, a later row replacing an earlier one of the same name.
pub fn monitored_by_name(tables: &SpamTables) -> BTreeMap<String, MonitoredChannel> {
    tables
        .monitored
        .iter()
        .map(|c| (lower(&c.name), c.clone()))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
