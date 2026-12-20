//! What survives a hot upgrade (`save_state` and `restore_state`; plan decision 8). GNUWorld has no hot upgrade: its
//! state is lost with the process, so this is new.
//!
//! The old process's [`Dronescan::save`] is encoded as MessagePack with named fields ([`encode`], format
//! [`STATE_VERSION`]); the new process decodes it in `restore_state`, before `init`, and `init` applies it once the
//! tables are loaded (`Dronescan::apply_restored`), since loading the spam graph forgets the repeat tracking. Kept:
//!
//! - **STATUS's start**, so the uptime goes on;
//! - **drone detection's active list**, and the first calibration after the upgrade leaves those channels out of its
//!   check, so they are not reported a second time (the calibration and the client scores are made again at `Ready`,
//!   as the plan has it);
//! - **the G-line queue** and **the recently G-lined IPs** (their ages; the 120-second window goes on);
//! - **the spam engine's scores** and **repeat tracking**, which are in unix seconds, within bounds that keep a save
//!   fast ([`SAVE_MAX_SCORES`], [`SAVE_MAX_TEXTS`], [`SAVE_MAX_OCCURRENCES`]; the newest kept), and **the delayed
//!   actions** (with their due times; each is armed again at the first event after the upgrade, or run if it is
//!   due);
//! - **the spies' bookkeeping** ([`crate::spy::state`]): the core carries the spies themselves, which are kept;
//! - **what SET changed** ([`crate::drone::changes`]; format 2): the test variables, CC, CM and NM replayed over the
//!   new file's settings, and SET GL (on only while the new file enables G-lines);
//! - **the join and nick counters and the cross-channel tracker** ([`crate::flood::saved`]; format 2), bounded.
//!
//! Not kept: the calibration and the client scores (made again at the `Ready`), and the periodic timers, which `init`
//! arms afresh; a timer handed over from the old process is ignored when it fires.
//!
//! Format 1 (before SET's changes and the flood counters were carried) is still read: those start empty, as they did.

use std::net::IpAddr;
use std::time::Duration;

use rustworld_core::ModuleError;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use crate::Dronescan;
use crate::drone::ActiveChannel;
use crate::drone::changes::SetChanges;
use crate::flood::gline::{GlineQueue, QueuedGline};
use crate::flood::saved::SavedFloods;
use crate::spam::repeats::{MAX_ENTRIES, MAX_OCCURRENCES, RepeatEntry, Repeats};
use crate::spam::score::{Score, Scores};
use crate::spam::wire::Pending;
use crate::spy::state::SavedSpies;

/// The format version `save_state` writes; `restore_state` reads it and [`STATE_VERSION_V1`].
pub const STATE_VERSION: u32 = 2;

/// The older format `restore_state` still reads: without SET's changes and the flood counters.
pub const STATE_VERSION_V1: u32 = 1;

/// The most repeat-tracked texts saved or restored: the live cap ([`MAX_ENTRIES`]), those expiring last kept.
pub const SAVE_MAX_TEXTS: usize = MAX_ENTRIES;

/// The most scoring buckets (one rule's score for one key) saved or restored, the most recently scored kept.
pub const SAVE_MAX_SCORES: usize = 50_000;

/// The most occurrences saved or restored for the repeat tracking, and again for the scores: the newest kept, at most
/// [`MAX_OCCURRENCES`] per text as live. With these bounds a state is some tens of MB at worst, which encodes well
/// within the core's 2 s for `save_state`.
pub const SAVE_MAX_OCCURRENCES: usize = 100_000;

/// `entries` within [`SAVE_MAX_TEXTS`] and [`SAVE_MAX_OCCURRENCES`]: the texts expiring last, each with its newest
/// occurrences; a text left with none is dropped.
pub fn bound_repeats(mut entries: Vec<(String, RepeatEntry)>) -> Vec<(String, RepeatEntry)> {
    entries.sort_by_key(|(_, e)| std::cmp::Reverse(e.expires_at));
    entries.truncate(SAVE_MAX_TEXTS);
    let mut budget = SAVE_MAX_OCCURRENCES;
    let mut out = Vec::with_capacity(entries.len());
    for (key, mut entry) in entries {
        let keep = budget.min(MAX_OCCURRENCES);
        entry.keep_newest(keep);
        if entry.occurrences.is_empty() {
            continue;
        }
        budget -= entry.occurrences.len();
        out.push((key, entry));
    }
    out
}

/// `scores` within [`SAVE_MAX_SCORES`] and [`SAVE_MAX_OCCURRENCES`]: the most recently scored buckets, each with its
/// newest occurrences.
pub fn bound_scores(scores: Scores) -> Scores {
    let mut buckets: Vec<(String, i32, Score)> = scores
        .into_iter()
        .flat_map(|(key, rules)| {
            rules
                .into_iter()
                .map(move |(rule, s)| (key.clone(), rule, s))
        })
        .collect();
    buckets.sort_by_key(|(_, _, s)| {
        std::cmp::Reverse(s.occurrences.back().copied().unwrap_or(s.last_text_ts))
    });
    buckets.truncate(SAVE_MAX_SCORES);
    let mut budget = SAVE_MAX_OCCURRENCES;
    let mut out = Scores::new();
    for (key, rule, mut score) in buckets {
        while score.occurrences.len() > budget {
            score.occurrences.pop_front();
        }
        budget -= score.occurrences.len();
        out.entry(key).or_default().insert(rule, score);
    }
    out
}

/// What a hot upgrade carries (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedState {
    /// STATUS's start (unix ms).
    pub started_ms: u64,
    /// The active list.
    pub drone_active: Vec<ActiveChannel>,
    /// The G-lines waiting, first first.
    pub gline_queue: Vec<QueuedGline>,
    /// The recently G-lined IPs, newest first, with how long ago (ms).
    pub recently_glined: Vec<(IpAddr, u64)>,
    /// The spam engine's scoring buckets.
    pub spam_scores: Scores,
    /// The spam engine's repeat tracking.
    pub spam_repeats: Vec<(String, RepeatEntry)>,
    /// The delayed spam actions, armed or waiting for a timer.
    pub spam_pending: Vec<Pending>,
    /// When a repeat cap was last warned of (unix seconds).
    pub spam_cap_warned: Option<i64>,
    /// The spies' bookkeeping.
    pub spies: SavedSpies,
    /// What SET changed (format 2).
    #[serde(default)]
    pub set_changes: SetChanges,
    /// The join and nick counters and the cross-channel tracker (format 2).
    #[serde(default)]
    pub floods: SavedFloods,
}

/// `state` as `save_state`'s bytes.
pub fn encode(state: &SavedState) -> Result<Vec<u8>, ModuleError> {
    rmp_serde::to_vec_named(state)
        .map_err(|e| ModuleError::State(format!("encoding the dronescan state: {e}")))
}

/// `restore_state`'s bytes of format `version` read back.
pub fn decode(version: u32, bytes: &[u8]) -> Result<SavedState, ModuleError> {
    if version != STATE_VERSION && version != STATE_VERSION_V1 {
        return Err(ModuleError::State(format!(
            "dronescan state format {version} is not known to this build (it reads {STATE_VERSION_V1} and \
             {STATE_VERSION})"
        )));
    }
    let mut state: SavedState = rmp_serde::from_slice(bytes)
        .map_err(|e| ModuleError::State(format!("decoding the dronescan state: {e}")))?;
    if version == STATE_VERSION_V1 {
        state.set_changes = SetChanges::default();
        state.floods = SavedFloods::default();
    }
    Ok(state)
}

/// How long ago `at` was at `now`, in ms.
fn age_ms(now: Instant, at: Instant) -> u64 {
    u64::try_from(now.saturating_duration_since(at).as_millis()).unwrap_or(u64::MAX)
}

/// The instant `age_ms` before `now` (`now` when that is before the clock's start).
fn instant_ago(now: Instant, age_ms: u64) -> Instant {
    now.checked_sub(Duration::from_millis(age_ms))
        .unwrap_or(now)
}

impl Dronescan {
    /// The state to hand over (see the module documentation).
    pub fn save(&self) -> SavedState {
        let now = Instant::now();
        SavedState {
            started_ms: self.started_ms,
            drone_active: self.drone.active().map(|(_, a)| a.clone()).collect(),
            gline_queue: self.floods.queue.waiting().cloned().collect(),
            recently_glined: self
                .floods
                .queue
                .recent()
                .map(|(ip, at)| (*ip, age_ms(now, *at)))
                .collect(),
            spam_scores: bound_scores(self.spam.scores.clone()),
            spam_repeats: bound_repeats(
                self.spam
                    .repeats
                    .iter()
                    .map(|(k, e)| (k.clone(), e.clone()))
                    .collect(),
            ),
            spam_pending: self
                .spam_pending
                .values()
                .chain(&self.spam_unarmed)
                .cloned()
                .collect(),
            spam_cap_warned: self.spam_cap_warned,
            spies: self.spies.save(),
            set_changes: self.drone.settings.changed.clone().bounded(),
            floods: self.floods.save(now),
        }
    }

    /// Keeps `bytes` (format `version`) to be applied by `init`; bytes this build cannot read are an error and change
    /// nothing.
    pub fn restore(&mut self, version: u32, bytes: &[u8]) -> Result<(), ModuleError> {
        self.restored = Some(decode(version, bytes)?);
        Ok(())
    }

    /// Sets the gauges of what a handover may have brought (the active list, the G-line queue): run by `init` once the
    /// families are registered.
    pub(crate) fn set_gauges(&self, ctx: &rustworld_core::Ctx) {
        crate::metrics::active(ctx, self.drone.active().count());
        crate::metrics::queue_length(ctx, self.floods.queue.len());
    }

    /// Applies the state `restore` kept, once the tables are loaded (`init`); nothing without one.
    pub(crate) fn apply_restored(&mut self) {
        let Some(saved) = self.restored.take() else {
            return;
        };
        if saved.started_ms > 0 {
            self.started_ms = saved.started_ms;
        }
        self.drone.restore_active(saved.drone_active);
        self.skip_active_once = true;
        let now = Instant::now();
        let recent = saved
            .recently_glined
            .into_iter()
            .map(|(ip, age)| (ip, instant_ago(now, age)))
            .collect();
        self.floods.queue = GlineQueue::restored(saved.gline_queue, recent);
        self.spam.scores = bound_scores(saved.spam_scores);
        self.spam.repeats = Repeats::restored(bound_repeats(saved.spam_repeats));
        self.spam_unarmed.extend(saved.spam_pending);
        self.spam_cap_warned = saved.spam_cap_warned;
        self.spies.restore(saved.spies);
        if let Some(on) = saved.set_changes.gl {
            self.floods.gline_enable = on && self.config.jc_gline_enable;
        }
        self.drone.settings.replay(saved.set_changes);
        self.floods.restore(saved.floods, now);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
