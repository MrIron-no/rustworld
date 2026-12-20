//! The module's timer: introducing the queued clones, the delayed JOIN and the CYCLE, as GNUWorld's three timers do.
//!
//! One one-shot core timer ([`Ctx::set_timer`]) of [`TICK`] drives all three. It is armed while there is work (clones
//! queued, a delayed JOIN running or a CYCLE set) and re-armed after each tick that leaves work; an idle module has no
//! timer. Clones being quit keep it running too, so each tick reconciles them with the core. Each tick, in order:
//!
//! - **Load** ([`load`]): up to `cloneburstcount` queued clones get random identities ([`crate::random`]), no nick
//!   twice in a batch, and are asked of the core in one `spawn_users` batch; the clone list is then shuffled (GNUWorld's `std::shuffle`). The
//!   batch's [`SpawnError`] decides what becomes of them:
//!   - `TooMany { fit }`: the part beyond `fit` goes back to the front of the queue and the first `fit` are asked
//!     again at once; when that fails too (or `fit` is 0), all go back, for the next tick;
//!   - `NotLinked`: all go back to the queue, for the next tick (the link comes back);
//!   - `Invalid`: the identities are drawn again once and the batch asked again; when it is still invalid the batch
//!     is dropped with a WARN (an ident or host of the config that the core refuses);
//!   - `NotAllowed` and `Host`: the batch is dropped with a WARN (the grant lacks a scope or a service grant, or the
//!     core's queue is full or gone).
//! - **Delayed JOIN** ([`paced_join`]): up to `per_second` clones join the channel, read from the state of this tick,
//!   until the total has been tried; it stops early when a round joins none (GNUWorld). A round the host is too busy
//!   to take is tried again at the next tick, for at most [`MAX_BUSY_ROUNDS`] ticks in a row, then the JOIN stops with
//!   a WARN.
//! - **CYCLE** ([`Timers::cycle_due`], [`cycle`]): every `secs` ticks, `floor(clones * pct / 100)` random clones quit
//!   and are queued again with the flags and channels the state shows for them ([`respawn_settings`]), as GNUWorld
//!   reads them off the live client; the next ticks introduce them and they join those channels once landed, as far
//!   as the channels' join rules allow ([`crate::commands::join_one`]). GNUWorld computes `(clones / 100) * pct` in
//!   integers first, which cycles none of fewer than 100 clones and only whole hundreds' worth of the rest (150
//!   clones at 10% cycle 10, not 15); here the product comes first. Setting a CYCLE again, even the one running,
//!   starts its interval again, as GNUWorld registers its timer anew.
//!
//! A clone the core refuses is queued again by [`Clones::on_pool`], for a later tick, a bounded number of times.
//!
//! A timer that cannot be set is logged and set again after the next delivery the module gets (a pool event, a
//! command, or any other).
//!
//! The timer stops with the module: a `Shutdown` (unload, reload, core shutdown) cancels it and nothing arms it again,
//! and the core aborts the timers of an unloaded instance in any case. A `Timer` whose id is not the armed one (such
//! as one a hot upgrade handed over) is ignored.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use rand::rngs::StdRng;
use rand::seq::{IndexedRandom, SliceRandom};
use rustworld_core::{Ctx, SpawnError, UserSpec};
use rustworld_mesh::{SessionId, State};

use crate::commands::{CloneSettings, Clones, CtxNet, Cycle, DelayedJoin, Net, join_clones};
use crate::config::Config;
use crate::random;

/// The interval of the module's timer.
pub const TICK: Duration = Duration::from_secs(1);

/// How many ticks in a row a delayed JOIN waits for a busy host before it gives up.
pub const MAX_BUSY_ROUNDS: u32 = 30;

/// What the timer needs of the network beyond a [`Net`]: introducing users.
pub trait Pool: Net {
    /// Asks the core to introduce `users` (`Ctx::spawn_users`).
    fn spawn(&mut self, users: Vec<UserSpec>) -> Result<(), SpawnError>;
}

impl Pool for CtxNet<'_> {
    fn spawn(&mut self, users: Vec<UserSpec>) -> Result<(), SpawnError> {
        self.ctx.spawn_users(users)
    }
}

/// What one [`load`] did with the clones it took off the queue.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Burst {
    /// Clones the core took.
    pub asked: usize,
    /// Clones put back in the queue.
    pub requeued: usize,
    /// Clones dropped.
    pub dropped: usize,
}

/// Takes up to `cfg.cloneburstcount` clones off the queue and asks the core for them with random identities, then
/// shuffles the clone list; see the module docs for each [`SpawnError`].
pub fn load(clones: &mut Clones, cfg: &Config, rng: &mut StdRng, net: &mut dyn Pool) -> Burst {
    let mut burst = Burst::default();
    let mut batch = clones.drain(cfg.cloneburstcount);
    if batch.is_empty() {
        return burst;
    }
    let mut redrawn = false;
    loop {
        let mut taken = BTreeSet::new();
        let users = batch
            .iter()
            .map(|(tag, s)| random::identity(rng, cfg, s, net.state(), &mut taken, *tag))
            .collect();
        match net.spawn(users) {
            Ok(()) => {
                burst.asked += batch.len();
                break;
            }
            Err(SpawnError::TooMany { fit }) if fit > 0 && fit < batch.len() => {
                let rest = batch.split_off(fit);
                burst.requeued += rest.len();
                clones.requeue(rest);
            }
            Err(e @ (SpawnError::TooMany { .. } | SpawnError::NotLinked)) => {
                tracing::debug!("{} clones queued again: {e}", batch.len());
                burst.requeued += batch.len();
                clones.requeue(batch);
                break;
            }
            Err(SpawnError::Invalid(e)) if !redrawn => {
                tracing::debug!("clone identities drawn again: {e}");
                redrawn = true;
            }
            Err(e) => {
                tracing::warn!("{} clones dropped: {e}", batch.len());
                burst.dropped += batch.len();
                for (tag, _) in batch {
                    clones.drop_pending(tag);
                }
                break;
            }
        }
    }
    clones.clones.shuffle(rng);
    burst
}

/// Lets up to `per_second` clones of the delayed JOIN join its channel; ends it when none joined or none are left to
/// try. A round the host is too busy to take ([`crate::commands::Busy`]) is tried again at the next tick, up to [`MAX_BUSY_ROUNDS`]
/// in a row; then the JOIN ends with a WARN. Returns how many joined.
pub fn paced_join(clones: &mut Clones, net: &mut dyn Net) -> usize {
    let Some(d) = clones.delayed_join.clone() else {
        return 0;
    };
    let n = d.remaining.min(d.per_second);
    let remaining = d.remaining - n;
    let Ok(joined) = join_clones(clones, net, n, &d.channel) else {
        let busy_rounds = d.busy_rounds.saturating_add(1);
        if busy_rounds >= MAX_BUSY_ROUNDS {
            tracing::warn!(
                "delayed JOIN of {} stopped: the host was busy for {busy_rounds} ticks in a row; {} clones not joined",
                d.channel,
                d.remaining
            );
            clones.delayed_join = None;
        } else {
            tracing::debug!(
                "delayed JOIN of {}: the host is busy; trying again",
                d.channel
            );
            clones.delayed_join = Some(DelayedJoin { busy_rounds, ..d });
        }
        return 0;
    };
    clones.delayed_join = (joined > 0 && remaining > 0).then_some(DelayedJoin {
        remaining,
        busy_rounds: 0,
        ..d
    });
    joined
}

/// How many of `clones` a CYCLE of `percent` cycles: `floor(clones * percent / 100)`.
pub fn cycle_count(clones: usize, percent: f64) -> usize {
    // A count of clones is exact in an f64, and `as` saturates: a negative or NaN product is 0. The product is
    // rounded to 9 decimals before the floor, so that 1000 clones at 0.7% (0.7 is a little under 7/10 in binary)
    // cycle 7.
    let exact = clones as f64 * percent / 100.0;
    ((exact * 1e9).round() / 1e9).floor() as usize
}

/// The settings to introduce clone `session` again with, read from `state` as GNUWorld reads them off the live
/// client: `-i` for an ident starting with `~`, `-o` for a clone introduced with `+o`, `-k` and `-x` for those user
/// modes, `-r` for an account, and the channels it is on. `None` when the clone is not in the state.
pub fn respawn_settings(state: &State, session: SessionId) -> Option<CloneSettings> {
    let user = state.users.get(&session)?;
    Some(CloneSettings {
        ident: user.ident.starts_with('~'),
        mode_o: user.umodes.pseudo_oper,
        mode_k: user.umodes.chserv,
        mode_r: user.account.is_some(),
        mode_x: user.umodes.hidden_host,
        retries: 0,
        channels: user
            .channels
            .iter()
            .filter_map(|folded| state.channels.get(folded))
            .map(|c| c.name.clone())
            .collect(),
    })
}

/// Runs one CYCLE: [`cycle_count`] random clones quit (asked for in one request, [`Net::quit_all`]) and are queued
/// again with their [`respawn_settings`]. A clone not in the state, or whose quit the core does not take, stays.
/// Returns how many cycled.
pub fn cycle(clones: &mut Clones, rng: &mut StdRng, net: &mut dyn Net) -> usize {
    let Some(c) = clones.cycle else {
        return 0;
    };
    let n = cycle_count(clones.clones.len(), c.percent);
    let picked: Vec<SessionId> = clones.clones.sample(rng, n).copied().collect();
    let mut settings = BTreeMap::new();
    for session in picked {
        match respawn_settings(net.state(), session) {
            Some(s) => {
                settings.insert(session, s);
            }
            None => tracing::debug!("clone {session} not cycled: not in the state"),
        }
    }
    let taken = net.quit_all(settings.keys().copied().collect(), "");
    for session in &taken {
        if let Some(s) = settings.get(session) {
            clones.quitting(*session);
            clones.enqueue(s, 1);
        }
    }
    taken.len()
}

/// Makes a clone that just landed as `session` join the channels of `settings` (those of a cycled clone), as far as
/// their join rules allow. Returns how many joins were submitted.
pub fn rejoin(net: &mut dyn Net, session: SessionId, settings: &CloneSettings) -> usize {
    settings
        .channels
        .iter()
        .filter(|channel| crate::commands::join_one(net, session, channel))
        .count()
}

/// What one tick did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Tick {
    /// The load burst.
    pub burst: Burst,
    /// Clones the delayed JOIN joined.
    pub joined: usize,
    /// Clones the CYCLE cycled.
    pub cycled: usize,
}

/// The module's timer and the CYCLE's count of ticks.
#[derive(Debug, Default)]
pub struct Timers {
    /// The id of the armed timer, if any.
    armed: Option<u64>,
    /// The CYCLE the count is for, and its [`Clones::cycle_generation`]; another one starts the count again.
    cycle_for: (Option<Cycle>, u64),
    /// Ticks since the CYCLE was set or last ran.
    elapsed: u32,
    /// Stopped for good: the module is going away.
    stopped: bool,
}

impl Timers {
    /// No timer armed.
    pub fn new() -> Timers {
        Timers::default()
    }

    /// Whether `clones` leaves the timer work: clones queued, a delayed JOIN, a CYCLE, or clones being quit (each tick
    /// reconciles them with the core, so a lost quit is noticed).
    pub fn needed(clones: &Clones) -> bool {
        clones.queued() > 0
            || clones.delayed_join.is_some()
            || clones.cycle.is_some()
            || clones.quitting_count() > 0
    }

    /// The id of the armed timer, if any.
    pub fn armed(&self) -> Option<u64> {
        self.armed
    }

    /// Whether the timer was stopped for good.
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// Arms the timer for [`TICK`] when `clones` leaves it work and it is neither armed nor stopped. A timer that
    /// cannot be set is logged and tried again after the next delivery.
    pub fn arm(&mut self, ctx: &Ctx, clones: &Clones) {
        if self.stopped || self.armed.is_some() || !Timers::needed(clones) {
            return;
        }
        match ctx.set_timer(TICK) {
            Ok(id) => self.armed = Some(id),
            Err(e) => {
                tracing::warn!(instance = %ctx.instance(), "could not set the clone timer: {e}")
            }
        }
    }

    /// Takes timer `id` as fired: true when it is the armed timer (now no longer armed), false for any other.
    pub fn fired(&mut self, id: u64) -> bool {
        if self.armed == Some(id) {
            self.armed = None;
            true
        } else {
            false
        }
    }

    /// Counts a tick toward the CYCLE of `clones`: true when `secs` ticks have passed since it was set or last ran.
    /// Another CYCLE (or none), or the same one set again, starts the count again.
    pub fn cycle_due(&mut self, clones: &Clones) -> bool {
        let current = (clones.cycle, clones.cycle_generation());
        if current != self.cycle_for {
            self.cycle_for = current;
            self.elapsed = 0;
        }
        let Some(c) = clones.cycle else {
            return false;
        };
        self.elapsed = self.elapsed.saturating_add(1);
        if self.elapsed >= c.secs {
            self.elapsed = 0;
            true
        } else {
            false
        }
    }

    /// Runs one tick against `clones`: load, delayed JOIN, then the CYCLE when due.
    pub fn tick(
        &mut self,
        clones: &mut Clones,
        cfg: &Config,
        rng: &mut StdRng,
        net: &mut dyn Pool,
    ) -> Tick {
        let burst = load(clones, cfg, rng, net);
        let joined = paced_join(clones, net);
        let cycled = if self.cycle_due(clones) {
            cycle(clones, rng, net)
        } else {
            0
        };
        Tick {
            burst,
            joined,
            cycled,
        }
    }

    /// Stops the timer for good: cancels the armed one and never arms another.
    pub fn stop(&mut self, ctx: &Ctx) {
        self.stopped = true;
        if let Some(id) = self.armed.take() {
            ctx.cancel_timer(id);
        }
    }
}

#[cfg(test)]
mod tests;
