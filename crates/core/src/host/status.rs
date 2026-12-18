//! Read-only views of the loaded instances and small per-instance updates.

use std::sync::atomic::Ordering;

use rustworld_db::Notification;
use rustworld_mesh::SessionId;
use tokio::sync::mpsc;

use crate::event::EventKind;
use crate::module::{ModuleStatus, Presence};
use crate::scope::Scope;

use super::ModuleHost;
use super::slot::LogBridge;

impl ModuleHost {
    /// Temporary pseudo-user state shared with every `Ctx`.
    pub(crate) fn temp_shared(&self) -> &crate::temp_pseudo::TempShared {
        &self.temp
    }

    /// The user pool state shared with every `Ctx`.
    pub(crate) fn pool_shared(&self) -> &crate::pool::PoolShared {
        &self.pool
    }

    /// The presence declared in the manifest of `instance`'s current load, if it is running.
    pub fn presence(&self, instance: &str) -> Option<&Presence> {
        self.running_index(instance)
            .map(|idx| &self.slots[idx].presence)
    }

    /// Whether the running `instance` lists `kind` in its subscription's kinds (always-delivered kinds included only
    /// if listed).
    pub fn subscribes(&self, instance: &str, kind: EventKind) -> bool {
        self.running_index(instance)
            .is_some_and(|idx| self.slots[idx].subscription.kinds.contains(&kind))
    }

    /// The first running instance, in load order, whose grant holds `scope`.
    pub fn first_granted(&self, scope: Scope) -> Option<&str> {
        self.slots
            .iter()
            .find(|s| s.running() && s.granted.contains(&scope))
            .map(|s| s.instance.as_str())
    }

    /// Counts a registration check meant for `instance` that the core answered `OK` itself (fail-open); see
    /// [`ModuleStatus::checks_failed_open`]. An unknown instance is ignored.
    pub fn count_check_failed_open(&mut self, instance: &str) {
        if let Some(idx) = self.index(instance) {
            self.slots[idx].checks_failed_open += 1;
        }
    }

    /// Sets the module's own pseudo-user (called by presence once it is introduced, or `None` once it is gone).
    /// `false` if the instance is unknown.
    pub fn set_pseudo(&mut self, instance: &str, session: Option<SessionId>) -> bool {
        let Some(idx) = self.index(instance) else {
            return false;
        };
        *self.slots[idx]
            .own_pseudo
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = session;
        true
    }

    /// Every instance ever loaded, in load order.
    pub fn status(&self) -> Vec<ModuleStatus> {
        self.slots
            .iter()
            .map(|s| ModuleStatus {
                instance: s.instance.clone(),
                kind: s.kind.clone(),
                state: s.state,
                inbox_len: s
                    .inbox
                    .as_ref()
                    .map_or(0, |tx| s.inbox_cap.saturating_sub(tx.capacity())),
                inbox_cap: s.inbox_cap,
                dropped: s.dropped.load(Ordering::Relaxed),
                resyncs: s.sync.resyncs(),
                skipped: s.sync.skipped(),
                pseudo: s.pseudo(),
                log_dropped: s.log_dropped + s.log.as_ref().map_or(0, LogBridge::dropped),
                checks_failed_open: s.checks_failed_open,
            })
            .collect()
    }

    /// The sending end of `instance`'s LISTEN/NOTIFY bridge, downgraded, if it has LISTENed: an observable hook
    /// (its strong count includes the hub's subscriptions) for tests and diagnostics.
    pub fn notify_bridge(&self, instance: &str) -> Option<mpsc::WeakSender<Notification>> {
        let slot = &self.slots[self.index(instance)?];
        slot.bridge.as_ref().map(|b| b.tx.downgrade())
    }

    /// Number of pending timers of `instance`.
    pub fn timers(&self, instance: &str) -> usize {
        self.index(instance).map_or(0, |i| {
            self.slots[i]
                .timers
                .values()
                .filter(|t| !t.task.is_finished())
                .count()
        })
    }
}
