//! The spam engine's timers: the delayed actions (GNUWorld's `pendingSpamActionTimers`, `dronescan.cc` 3424-3445) and
//! the 60-second sweep (`scheduleRepeatGC`, `dronescan.cc` 360, 1228-1242).
//!
//! A host timer can be refused (its queue full), where GNUWorld's cannot. Nothing is given up for that:
//!
//! - a delayed action whose timer is refused waits in `spam_unarmed` and is armed again (or run, once due) at the
//!   start of the next event the module handles ([`Dronescan::spam_tick`]);
//! - the sweep, once wanted, is armed again at the next event while it has no timer;
//! - an armed action whose timer has not fired [`OVERDUE`] after it was due is dropped by the sweep, with a WARN (its
//!   timer was lost).
//!
//! The sweep also warns, at most once a minute, when a cap of the repeat tracking dropped something.

use std::time::Duration;

use super::repeats::{MAX_ENTRIES, MAX_OCCURRENCES};
use super::wire::Pending;
use crate::Dronescan;
use rustworld_core::Ctx;

/// How often expired repeats are swept (GNUWorld's fixed 60 s).
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// How long past its due time an armed action may wait for its timer before it is dropped.
pub const OVERDUE: Duration = Duration::from_secs(3600);

/// The least time between two warnings that a repeat cap bit (seconds).
pub const CAP_WARN_INTERVAL: i64 = 60;

impl Dronescan {
    /// Arms `pending`'s timer for when it is due, or runs it if it is due already; a refused timer leaves it for the
    /// next event.
    pub(crate) fn spam_schedule(&mut self, ctx: &Ctx, pending: Pending) {
        let now = self.spam_clock.now_ms();
        if pending.due_ms <= now {
            self.spam_execute(ctx, &pending);
            return;
        }
        match ctx.set_timer(Duration::from_millis(pending.due_ms - now)) {
            Ok(id) => {
                self.spam_pending.insert(id, pending);
            }
            Err(e) => {
                let text = format!(
                    "SPAM[{}] for {} - rule '{}': its timer was refused ({e}); trying again at the next event",
                    pending.action.action_type, pending.actor.nick, pending.rule
                );
                ctx.log_event(tracing::Level::WARN, Some("action"), &text);
                self.spam_unarmed.push(pending);
            }
        }
    }

    /// Run at the start of every event: the sweep armed again if it lost its timer, the actions whose timers were
    /// refused scheduled again.
    pub(crate) fn spam_tick(&mut self, ctx: &Ctx) {
        if self.spam_sweep_wanted && self.spam_sweep_timer.is_none() {
            self.arm_spam_sweep(ctx);
        }
        if self.spam_unarmed.is_empty() {
            return;
        }
        for pending in std::mem::take(&mut self.spam_unarmed) {
            self.spam_schedule(ctx, pending);
        }
    }

    /// A delayed action's timer fired: run it.
    pub(crate) fn on_spam_timer(&mut self, ctx: &Ctx, id: u64) {
        if let Some(pending) = self.spam_pending.remove(&id) {
            self.spam_execute(ctx, &pending);
        }
    }

    /// The sweep's timer fired: expired repeats and spent scores dropped, lost action timers given up, then it is armed
    /// again.
    pub(crate) fn on_spam_sweep(&mut self, ctx: &Ctx) {
        self.spam_sweep_timer = None;
        let now = self.spam_clock.now_secs();
        self.spam.repeats.sweep(now);
        self.spam.prune_scores(now);
        let now_ms = self.spam_clock.now_ms();
        let overdue = u64::try_from(OVERDUE.as_millis()).unwrap_or(u64::MAX);
        let lost: Vec<u64> = self
            .spam_pending
            .iter()
            .filter(|(_, p)| p.due_ms.saturating_add(overdue) < now_ms)
            .map(|(id, _)| *id)
            .collect();
        for id in lost {
            if let Some(p) = self.spam_pending.remove(&id) {
                let text = format!(
                    "SPAM[{}] for {} - rule '{}': its timer never fired; dropped",
                    p.action.action_type, p.actor.nick, p.rule
                );
                ctx.log_event(tracing::Level::WARN, Some("action"), &text);
            }
        }
        self.arm_spam_sweep(ctx);
    }

    /// Arms the sweep's timer (from `init`, and again after each sweep); a refused one is armed at the next event.
    pub(crate) fn arm_spam_sweep(&mut self, ctx: &Ctx) {
        self.spam_sweep_wanted = true;
        self.spam_sweep_timer = crate::detect::arm(ctx, SWEEP_INTERVAL, "spam sweep");
    }

    /// A repeat cap dropped something: WARN, at most once every [`CAP_WARN_INTERVAL`].
    pub(crate) fn spam_cap_bit(&mut self, ctx: &Ctx) {
        let now = self.spam_clock.now_secs();
        if self
            .spam_cap_warned
            .is_some_and(|at| now.saturating_sub(at) < CAP_WARN_INTERVAL)
        {
            return;
        }
        self.spam_cap_warned = Some(now);
        let text = format!(
            "spam repeat tracking reached a cap ({MAX_OCCURRENCES} occurrences of one text, {MAX_ENTRIES} texts): the \
             oldest are dropped"
        );
        crate::console::log_only(ctx, tracing::Level::WARN, &text);
    }
}
