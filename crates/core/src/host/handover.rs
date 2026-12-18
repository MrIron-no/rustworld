//! Saving and restoring module state and timers across a hot upgrade.

use std::time::Duration;

use tokio::sync::oneshot;

use crate::handover::TimerBlob;

use super::slot::Internal;
use super::{ModuleHost, PendingSave, UPGRADE_TARGET};

impl ModuleHost {
    /// Asks every running module for its [`Module::save_state`] through its internal control channel; each task
    /// answers between two deliveries and then pauses until [`Self::resume_all`]. Never waits: the caller awaits the
    /// answers. A module whose control channel is full or closed is left out with a WARN (and not paused).
    ///
    /// [`Module::save_state`]: crate::module::Module::save_state
    pub fn save_states(&mut self) -> Vec<PendingSave> {
        let mut pending = Vec::new();
        for slot in self.slots.iter().filter(|s| s.running()) {
            let Some(tx) = &slot.internal else { continue };
            let (reply, rx) = oneshot::channel();
            // Up before the request, so the task sees it when it answers.
            slot.paused.send_replace(true);
            match tx.try_send(Internal::SaveState { reply }) {
                Ok(()) => pending.push(PendingSave {
                    instance: slot.instance.clone(),
                    kind: slot.kind.clone(),
                    reply: rx,
                }),
                Err(e) => {
                    slot.paused.send_replace(false);
                    tracing::warn!(target: UPGRADE_TARGET, instance = %slot.instance, "save-state request not sent: {e}");
                }
            }
        }
        pending
    }

    /// Ends the pause of every module paused by [`Self::save_states`] by lowering its paused flag. Cannot fail: a
    /// flag is not a message, so no queue can be full. A module that has not answered yet does not pause at all.
    pub fn resume_all(&mut self) {
        for slot in &self.slots {
            slot.paused.send_replace(false);
        }
    }

    /// Stops every pending timer of the running modules and returns them, in load order and by id, with their
    /// wall-clock deadlines (for the handover blob, or [`Self::import_timers`] on thaw).
    pub fn take_timers(&mut self) -> Vec<TimerBlob> {
        let mut out = Vec::new();
        for slot in self.slots.iter_mut().filter(|s| s.running()) {
            for (id, timer) in std::mem::take(&mut slot.timers) {
                if timer.task.is_finished() {
                    continue;
                }
                timer.task.abort();
                out.push(TimerBlob {
                    instance: slot.instance.clone(),
                    id,
                    due_unix_ms: timer.due_unix_ms,
                });
            }
        }
        out
    }

    /// Re-arms timers from their wall-clock deadlines: each fires after `max(0, due_unix_ms - now)`. A timer of an
    /// instance that is not running is dropped. Used on thaw; a new process uses [`Self::load_restored`].
    pub fn import_timers(&mut self, timers: Vec<TimerBlob>) {
        let now = self.clock.now_unix_ms();
        for t in timers {
            let Some(idx) = self.running_index(&t.instance) else {
                tracing::debug!(target: UPGRADE_TARGET, instance = %t.instance, id = t.id, "timer of a module that is not running dropped");
                continue;
            };
            let after = Duration::from_millis(t.due_unix_ms.saturating_sub(now));
            self.arm_timer(idx, t.id, after, t.due_unix_ms);
        }
    }
}
