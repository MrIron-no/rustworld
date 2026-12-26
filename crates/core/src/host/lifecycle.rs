//! Loading, unloading and reaping module instances.

use std::collections::BTreeMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, RwLock};

use rustworld_log::LogHandle;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::Instrument;

use rustworld_metrics::FailureReason;

use crate::config::ModuleEntry;
use crate::ctx::{Ctx, CtxParts};
use crate::event::NetEvent;
use crate::handover::TimerBlob;
use crate::module::{ModuleError, ModuleState, Presence};
use crate::scope::Scope;

use super::needs::{granted_scopes, temp_nicks};
use super::resync::SyncState;
use super::slot::{Exit, Slot};
use super::task::{
    log_stop, panic_message, run_module, spawn_exit_logger, spawn_watchdog, take_result,
};
use super::{
    HostEffect, HostError, INTERNAL_CAP, ModuleHost, OVERFLOW_GRACE, PacedQueues, TARGET,
    UPGRADE_TARGET,
};

impl ModuleHost {
    /// Loads `entry` with its config `table` and starts its task. Returns `MountRoutes` if the module has routes.
    ///
    /// An instance that is unloaded, stopping or failed is replaced in place (same position in [`Self::status`]). A
    /// stopping one keeps running out its shutdown grace on its own; its pseudo-user is quit at once.
    pub fn load(
        &mut self,
        entry: &ModuleEntry,
        table: &toml::Table,
    ) -> Result<Vec<HostEffect>, HostError> {
        self.load_with(entry, table, None, 1)
            .map(|(effects, _)| effects)
    }

    /// [`Self::load`] with what an earlier process handed over for this instance: its saved `state` (`version`,
    /// `bytes`), if any, and its pending `timers`.
    ///
    /// `restore_state(version, bytes)` is called on the new module before its task (and so `init`) starts. If it
    /// errors (or panics), WARN `module <instance> state not restored: <err>` and the module starts fresh: it may be
    /// half-restored, so it is built again from the factory and not restored.
    ///
    /// The timers are re-armed from their deadlines (see [`Self::import_timers`]) only if the state was restored or
    /// there was none (`state` is `None`: a module whose `save_state` returned `None` keeps its timers, as there is
    /// nothing to fail); after a failed restore they are dropped with a DEBUG, so a fresh module never gets a stale
    /// `Timer`. Timers of another instance are ignored. Either way the module's `Ctx` hands out timer ids from the
    /// highest handed-over id + 1, so a new timer never replaces a restored one.
    pub fn load_restored(
        &mut self,
        entry: &ModuleEntry,
        table: &toml::Table,
        state: Option<(u32, &[u8])>,
        mut timers: Vec<TimerBlob>,
    ) -> Result<Vec<HostEffect>, HostError> {
        timers.retain(|t| t.instance == entry.instance);
        let first_timer_id = timers
            .iter()
            .map(|t| t.id)
            .max()
            .map_or(1, |id| id.saturating_add(1));
        let (effects, restored) = self.load_with(entry, table, state, first_timer_id)?;
        if state.is_none() || restored {
            self.import_timers(timers);
        } else {
            for t in timers {
                tracing::debug!(target: UPGRADE_TARGET, instance = %t.instance, id = t.id, "timer of a module whose state was not restored dropped");
            }
        }
        Ok(effects)
    }

    /// Loads `entry`; returns the effects and whether `saved` was restored.
    fn load_with(
        &mut self,
        entry: &ModuleEntry,
        table: &toml::Table,
        saved: Option<(u32, &[u8])>,
        first_timer_id: u64,
    ) -> Result<(Vec<HostEffect>, bool), HostError> {
        let instance = entry.instance.clone();
        let existing = self.index(&instance);
        if existing.is_some_and(|i| self.slots[i].running()) {
            return Err(HostError::AlreadyLoaded(instance));
        }
        let factory = self
            .registry
            .get(&entry.kind)
            .ok_or_else(|| HostError::UnknownKind(entry.kind.clone()))?;
        let inbox_cap = entry.inbox();
        if inbox_cap == 0 {
            return Err(HostError::InvalidInbox(instance));
        }
        // A panicking factory is a factory error, not a dead core actor (as with `restore_state` below).
        let build = || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| factory(table)))
                .unwrap_or_else(|panic| {
                    Err(ModuleError::Other(format!(
                        "factory panicked: {}",
                        panic_message(panic)
                    )))
                })
                .map_err(|source| HostError::Factory {
                    instance: instance.clone(),
                    source,
                })
        };
        let mut module = build()?;
        let mut state_restored = false;
        if let Some((version, bytes)) = saved {
            let restored = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                module.restore_state(version, bytes)
            }));
            let error = match restored {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e.to_string()),
                Err(panic) => Some(format!("panicked: {}", panic_message(panic))),
            };
            match error {
                None => {
                    state_restored = true;
                    tracing::info!(target: UPGRADE_TARGET, instance = %instance, version, "module state restored");
                }
                Some(e) => {
                    tracing::warn!(target: UPGRADE_TARGET, instance = %instance, "module {instance} state not restored: {e}");
                    module = build()?;
                }
            }
        }
        let manifest = module.manifest();

        let granted = granted_scopes(entry, &manifest);
        // A pseudo-user it could not act as would only be a visible, unusable user on the network.
        if matches!(manifest.presence, Presence::Pseudo { .. }) && !granted.contains(&Scope::Pseudo)
        {
            return Err(HostError::Config(
                "presence = pseudo requires scope pseudo".to_owned(),
            ));
        }
        let control = manifest.control || entry.control == Some(true);
        let temp_nicks = temp_nicks(entry, &manifest);
        let databases = entry.databases();
        self.set_own_database(entry)?;

        let (inbox_tx, inbox_rx) = mpsc::channel(inbox_cap);
        let (internal_tx, internal_rx) = mpsc::channel(INTERNAL_CAP);
        let (paused_tx, paused_rx) = watch::channel(false);
        let own_pseudo = Arc::new(RwLock::new(None));
        let generation = self.next_generation;
        self.next_generation += 1;
        let paced = Arc::new(PacedQueues::default());
        // A fresh set of module families for this load, replacing the last load's.
        let metrics = self.metrics.modules().attach(&instance, &entry.kind);
        self.metrics.host().loaded(&instance, &entry.kind);
        let ctx = Ctx::new(CtxParts {
            instance: instance.clone(),
            generation,
            member_name: self.member_name.clone(),
            host: self.req_tx.clone(),
            snapshot: Arc::clone(&self.snapshot),
            net_cache: Arc::clone(&self.net_cache),
            action_ids: Arc::clone(&self.action_seq),
            granted: granted.clone(),
            own_pseudo: Arc::clone(&own_pseudo),
            // The full handle (levels, reload) only with the control grant.
            logging: self.log.clone().filter(|_| control),
            log_subscribe: self.log_subscriber.is_some(),
            log_levels: self.log.as_ref().map(LogHandle::level_view),
            db: self.db.clone(),
            databases: databases.clone(),
            database: entry.database().map(str::to_owned),
            control,
            audit: self.audit.clone(),
            first_timer_id,
            paced: Arc::clone(&paced),
            temp_nicks,
            temp: Arc::clone(&self.temp),
            pool: Arc::clone(&self.pool),
            metrics,
            channel_service: self.channel_service.clone(),
        });
        // Routes are built before the module moves into its task.
        let routes = module.routes(ctx.clone());
        let span = ctx.log().clone();
        let task = tokio::spawn(
            run_module(module, ctx, inbox_rx, internal_rx, paused_rx).instrument(span),
        );

        let log_channels = self.add_log_channels(entry, &manifest);
        let subscriber_id = self.next_subscriber;
        self.next_subscriber += 1;
        let slot = Slot {
            instance: instance.clone(),
            generation,
            kind: entry.kind.clone(),
            control,
            databases,
            entry: entry.clone(),
            log_channels,
            state: ModuleState::Running,
            subscription: manifest.subscription,
            presence: manifest.presence,
            granted,
            inbox: Some(inbox_tx),
            internal: Some(internal_tx),
            paused: paused_tx,
            inbox_cap,
            dropped: Arc::new(AtomicU64::new(0)),
            full_since: None,
            sync: SyncState::default(),
            own_pseudo,
            quit_reason: None,
            task: Some(task),
            timers: BTreeMap::new(),
            subscriber_id,
            bridge: None,
            paced,
            log: None,
            log_dropped: 0,
            checks_failed_open: 0,
        };
        let mut effects = Vec::new();
        match existing {
            Some(i) => {
                if self.slots[i].state == ModuleState::Stopping {
                    effects.extend(self.finish_stopping(i));
                    if let Some(task) = self.slots[i].task.take() {
                        spawn_exit_logger(instance.clone(), task);
                    }
                }
                self.slots[i] = slot;
            }
            None => self.slots.push(slot),
        }
        tracing::info!(target: TARGET, instance = %instance, kind = %entry.kind, generation, "module loaded");
        effects.extend(routes.map(|r| HostEffect::MountRoutes(instance, r)));
        Ok((effects, state_restored))
    }

    /// Unloads `instance` gracefully: sends `Shutdown`, aborts its task after [`SHUTDOWN_GRACE`] if it is still
    /// running (on a watchdog task; this call never waits), and at once cancels its timers and LISTENs. The effects
    /// unmount its routes and drop its presence entries. The instance is `Stopping` while it handles `Shutdown` (it
    /// may still send goodbye notices) and becomes `Unloaded` once [`Self::reap`] sees its task end; its pseudo-user
    /// is quit then.
    ///
    /// Unloading a `Failed` instance marks it `Unloaded` (it was already torn down); unloading a `Stopping` or
    /// `Unloaded` one does nothing.
    ///
    /// [`SHUTDOWN_GRACE`]: crate::host::SHUTDOWN_GRACE
    pub fn unload(&mut self, instance: &str, reason: &str) -> Result<Vec<HostEffect>, HostError> {
        let idx = self
            .index(instance)
            .ok_or_else(|| HostError::NotLoaded(instance.to_owned()))?;
        Ok(self.unload_at(idx, reason))
    }

    /// [`Self::unload`] of slot `idx`.
    pub(super) fn unload_at(&mut self, idx: usize, reason: &str) -> Vec<HostEffect> {
        let instance = self.slots[idx].instance.clone();
        let instance = instance.as_str();
        match self.slots[idx].state {
            ModuleState::Running => self.metrics.modules().detach(instance),
            ModuleState::Failed => {
                self.metrics.modules().detach(instance);
                self.slots[idx].state = ModuleState::Unloaded;
                return Vec::new();
            }
            ModuleState::Stopping | ModuleState::Unloaded => return Vec::new(),
        }
        let shutdown = self.host_delivery(NetEvent::Shutdown {
            reason: reason.to_owned(),
        });
        let slot = &mut self.slots[idx];
        if let Some(tx) = &slot.inbox
            && tx.try_send(shutdown).is_err()
        {
            tracing::debug!(target: TARGET, instance, "shutdown not queued; the task will be aborted");
        }
        if let Some(task) = &slot.task {
            spawn_watchdog(instance.to_owned(), task.abort_handle());
        }
        tracing::info!(target: TARGET, instance, reason, "module unloading");
        self.teardown(idx, ModuleState::Stopping, reason)
    }

    /// Unloads every running module gracefully (each becomes `Stopping`), for core shutdown.
    pub fn shutdown_all(&mut self, reason: &str) -> Vec<HostEffect> {
        let running: Vec<String> = self
            .slots
            .iter()
            .filter(|s| s.running())
            .map(|s| s.instance.clone())
            .collect();
        let mut effects = Vec::new();
        for instance in running {
            if let Ok(e) = self.unload(&instance, reason) {
                effects.extend(e);
            }
        }
        effects
    }

    /// Forced teardown: aborts the task at once and marks the instance `state` (never `Stopping`).
    fn force_down(&mut self, idx: usize, state: ModuleState, reason: &str) -> Vec<HostEffect> {
        if let Some(task) = self.slots[idx].task.take() {
            task.abort();
        }
        self.teardown(idx, state, reason)
    }

    /// Force-fails the running `instance` (e.g. its pseudo-user could not be introduced): aborts its task at once and
    /// marks it `Failed`, like a panic. Returns the teardown effects; empty if it is not running.
    pub fn fail(&mut self, instance: &str, reason: &str) -> Vec<HostEffect> {
        let Some(idx) = self.running_index(instance) else {
            return Vec::new();
        };
        tracing::error!(target: TARGET, instance, "module {instance} failed: {reason}");
        let kind = &self.slots[idx].kind;
        self.metrics
            .host()
            .failed(instance, kind, FailureReason::Other);
        self.force_down(idx, ModuleState::Failed, reason)
    }

    /// Unloads slot `idx` for inbox overflow (forced).
    pub(super) fn overflow(&mut self, idx: usize) -> Vec<HostEffect> {
        let instance = self.slots[idx].instance.clone();
        tracing::error!(
            target: TARGET,
            instance = %instance,
            "module {instance} unloaded: inbox full for {}s",
            OVERFLOW_GRACE.as_secs()
        );
        self.metrics.modules().detach(&instance);
        let kind = &self.slots[idx].kind;
        self.metrics
            .host()
            .failed(&instance, kind, FailureReason::Overflow);
        self.force_down(idx, ModuleState::Unloaded, "inbox overflow")
    }

    /// A `Stopping` instance whose task has ended (or is being replaced): marks it `Unloaded` and quits its
    /// pseudo-user and its pool users.
    fn finish_stopping(&mut self, idx: usize) -> Vec<HostEffect> {
        let slot = &mut self.slots[idx];
        slot.state = ModuleState::Unloaded;
        let reason = slot.quit_reason.take().unwrap_or_default();
        let pseudo = slot
            .own_pseudo
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let pool = self
            .pool
            .holds(&slot.instance)
            .then(|| HostEffect::ForgetPool(slot.instance.clone()));
        pseudo
            .map(|session| HostEffect::QuitPseudo { session, reason })
            .into_iter()
            .chain(pool)
            .collect()
    }

    /// Stops everything the instance owns besides its task; returns the effects for the actor. A `Stopping` instance
    /// keeps its pseudo-user (for goodbye notices) and its pool users (for goodbye quits) until
    /// [`Self::finish_stopping`].
    fn teardown(&mut self, idx: usize, state: ModuleState, reason: &str) -> Vec<HostEffect> {
        let instance = self.slots[idx].instance.clone();
        self.submitters.retain(|_, (i, _)| *i != instance);
        let slot = &mut self.slots[idx];
        slot.state = state;
        slot.inbox = None;
        slot.internal = None;
        slot.full_since = None;
        slot.sync.reset();
        for (_, timer) in std::mem::take(&mut slot.timers) {
            timer.task.abort();
        }
        if let Some(bridge) = slot.bridge.take() {
            bridge.task.abort();
        }
        slot.paced.close();
        if let Some(log) = slot.log.take() {
            slot.log_dropped += log.dropped();
            log.task.abort();
        }
        // Removes the module's log channels from the logger.
        slot.log_channels.clear();
        if let Some(notify) = &self.notify {
            notify.unlisten_all(slot.subscriber_id);
        }
        let pseudo = if state == ModuleState::Stopping {
            slot.quit_reason = Some(reason.to_owned());
            None
        } else {
            slot.own_pseudo
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        };
        let mut effects = vec![HostEffect::UnmountRoutes(slot.instance.clone())];
        if let Some(session) = pseudo {
            effects.push(HostEffect::QuitPseudo {
                session,
                reason: reason.to_owned(),
            });
        }
        if state != ModuleState::Stopping && self.pool.holds(&slot.instance) {
            effects.push(HostEffect::ForgetPool(slot.instance.clone()));
        }
        effects.push(HostEffect::Unloaded(slot.instance.clone()));
        effects
    }

    /// Housekeeping; the actor must call it **at least once per second**. Marks modules whose task ended while
    /// running `Failed` (panic, failed `init`, a fatal error, unexpected stop) and tears them down; marks `Stopping` modules whose
    /// task ended `Unloaded`; unloads modules whose inbox has stayed full for [`OVERFLOW_GRACE`]; resyncs stale
    /// modules whose inbox has room again. Never restarts a module.
    pub fn reap(&mut self) -> Vec<HostEffect> {
        let now = Instant::now();
        let mut effects = Vec::new();
        self.resync_stale();
        for idx in 0..self.slots.len() {
            match self.slots[idx].state {
                ModuleState::Running => effects.extend(self.reap_running(idx, now)),
                ModuleState::Stopping => {
                    let slot = &mut self.slots[idx];
                    let result = match slot.task.take() {
                        Some(task) if task.is_finished() => match take_result(task) {
                            Ok(result) => Some(result),
                            Err(task) => {
                                slot.task = Some(task);
                                continue;
                            }
                        },
                        Some(task) => {
                            slot.task = Some(task);
                            continue;
                        }
                        None => None,
                    };
                    if let Some(result) = result {
                        log_stop(&slot.instance, result);
                    }
                    effects.extend(self.finish_stopping(idx));
                }
                ModuleState::Failed | ModuleState::Unloaded => {}
            }
        }
        effects
    }

    /// [`Self::reap`] for one running slot.
    fn reap_running(&mut self, idx: usize, now: Instant) -> Vec<HostEffect> {
        let slot = &mut self.slots[idx];
        if slot.task.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(task) = slot.task.take()
        {
            let result = match take_result(task) {
                Ok(result) => result,
                Err(task) => {
                    slot.task = Some(task); // Not ready after all; next tick.
                    return Vec::new();
                }
            };
            let instance = slot.instance.clone();
            let kind = slot.kind.clone();
            let (reason, why) = match result {
                // Already logged by the task.
                Ok(Exit::InitFailed(e)) => (format!("init failed: {e}"), FailureReason::Init),
                // Already logged by the task.
                Ok(Exit::Fatal(e)) => (e, FailureReason::Other),
                Err(e) if e.is_panic() => {
                    tracing::error!(
                        target: TARGET,
                        instance = %instance,
                        "module {instance} panicked: {}",
                        panic_message(e.into_panic())
                    );
                    ("module failed".to_owned(), FailureReason::Panic)
                }
                _ => {
                    tracing::error!(
                        target: TARGET,
                        instance = %instance,
                        "module {instance} stopped unexpectedly"
                    );
                    ("module failed".to_owned(), FailureReason::Other)
                }
            };
            self.metrics.host().failed(&instance, &kind, why);
            return self.teardown(idx, ModuleState::Failed, &reason);
        }
        if let (Some(since), Some(tx)) = (slot.full_since, &slot.inbox) {
            if tx.capacity() > 0 {
                slot.full_since = None;
            } else if now.duration_since(since) >= OVERFLOW_GRACE {
                return self.overflow(idx);
            }
        }
        Vec::new()
    }
}
