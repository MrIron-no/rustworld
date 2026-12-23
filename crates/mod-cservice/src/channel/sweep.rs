//! The sweep (T31): after a `Resync`, or a `Ready` once this load has burst, the enforcement of `doTheRightThing` runs
//! again on every channel X is in, so an op, a NOOP or a STRICTOP whose member status event was missed (an inbox that
//! overflowed, a link lost) is enforced. GNUWorld, which misses no mode line, has no such pass.
//!
//! The sweep is the enforcement alone (`sweep_channels`): X reopped when it is not opped, then every op
//! deopped under NOOP or SUSPEND, or the ops without access under STRICTOP. It sets no auto-topic and does not mark
//! the channel used (a resync is not a use, and must not keep an idle channel from being parted). `doTheRightThing`
//! never devoices (T2), and its ban check is phase 8's (T3): the sweep does neither.
//!
//! Sweeps are rate-limited (`request_sweep`): at most one per `connection_check_frequency`. A request
//! inside the window marks a sweep due, and the reop timer runs it at its first tick once the window has passed. The
//! acts of one sweep go as one paced batch ([`SWEEP_BURST`] per [`SWEEP_INTERVAL`]).

use std::time::Duration;

use rustworld_core::{Ctx, MIN_PACED_INTERVAL};
use rustworld_mesh::{Action, State};

use super::net_channel;
use crate::Cservice;
use crate::cache::records::channel_flags;

/// How many acts of a sweep the host sends per [`SWEEP_INTERVAL`].
pub const SWEEP_BURST: u32 = 50;
/// The pause between two bursts of a sweep's acts.
pub const SWEEP_INTERVAL: Duration = MIN_PACED_INTERVAL;

impl Cservice {
    /// A sweep asked for at local time `now_ms` (milliseconds) and database time `now_db`: run at once when no sweep
    /// ran in the last `connection_check_frequency` (or the clock went back), else marked due for the reop timer.
    pub(crate) fn request_sweep(&mut self, ctx: &Ctx, net: &State, now_ms: u64, now_db: i64) {
        if self.sweep_window_passed(now_ms) {
            self.last_sweep_ms = Some(now_ms);
            self.sweep_due = false;
            self.sweep_channels(ctx, net, now_db, true);
        } else {
            self.sweep_due = true;
        }
    }

    /// The reop timer's work at local time `now_ms` and database time `now_db`: `performReops` (T10), then the sweep
    /// due, once the window has passed, on the channels where X is opped (the reop pass has just reopped X on the
    /// others).
    pub(crate) fn reop_tick(&mut self, ctx: &Ctx, net: &State, now_ms: u64, now_db: i64) {
        self.perform_reops(ctx, net, now_db);
        if self.sweep_due && self.sweep_window_passed(now_ms) {
            self.last_sweep_ms = Some(now_ms);
            self.sweep_due = false;
            self.sweep_channels(ctx, net, now_db, false);
        }
    }

    /// Whether a sweep may run at `now_ms`: none ran yet, the last ran `connection_check_frequency` or more ago, or
    /// the clock went back past it.
    fn sweep_window_passed(&self, now_ms: u64) -> bool {
        let window = self
            .config
            .connection_check_frequency
            .max(Duration::from_secs(1));
        let window = u64::try_from(window.as_millis()).unwrap_or(u64::MAX);
        self.last_sweep_ms
            .is_none_or(|last| now_ms < last || now_ms - last >= window)
    }

    /// The sweep at database time `now_db`: the enforcement of `doTheRightThing` on every channel X is in
    /// (`in_chan`), the acts submitted as one paced batch (a refusal counted once). A channel where X is not opped is
    /// reopped when `reop` is set, else skipped.
    pub(crate) fn sweep_channels(&mut self, ctx: &Ctx, net: &State, now_db: i64, reop: bool) {
        let names: Vec<String> = self
            .cache
            .channels()
            .filter(|c| c.rt.in_chan)
            .map(|c| c.record.name.clone())
            .collect();
        let mut acts = Vec::new();
        for name in names {
            acts.extend(self.sweep_channel(ctx, net, &name, now_db, reop));
        }
        if acts.is_empty() {
            return;
        }
        let count = acts.len();
        if let Err(e) = ctx.submit_paced(acts, SWEEP_BURST, SWEEP_INTERVAL) {
            self.refusals
                .note(format!("the sweep of {count} act(s): {e}"));
        }
    }

    /// The sweep's acts on registered channel `name`, held with X in it and X on network channel `name`: X's reop
    /// when it is not opped (when `reop` is set); when it is, the deop of every op under NOOP or SUSPEND
    /// ([`Cservice::all_ops`]), or of the ops without access under STRICTOP ([`Cservice::unauthed_ops`], a subset of
    /// the first). The lookup does not mark the channel used.
    fn sweep_channel(
        &mut self,
        ctx: &Ctx,
        net: &State,
        name: &str,
        now_db: i64,
        reop: bool,
    ) -> Vec<Action> {
        let (Some(chan), Some(me)) = (net_channel(net, name), ctx.my_pseudo()) else {
            return Vec::new();
        };
        let Some(record) = self
            .cache
            .channel_by_name(name)
            .filter(|c| c.rt.in_chan)
            .map(|c| c.record.clone())
        else {
            return Vec::new();
        };
        let Some(mine) = chan.members.get(&me) else {
            return Vec::new();
        };
        if !mine.op {
            return if reop {
                Self::reop(ctx, net, &chan.name, me, &record.channel_mode)
            } else {
                Vec::new()
            };
        }
        let targets = if record.has(channel_flags::F_NOOP) || record.has(channel_flags::F_SUSPEND) {
            Self::all_ops(net, name)
        } else if record.has(channel_flags::F_STRICTOP) {
            self.unauthed_ops(ctx, net, name, record.id, now_db)
        } else {
            Vec::new()
        };
        Self::member_change(ctx, net, name, 'o', false, &targets)
            .into_iter()
            .collect()
    }
}
