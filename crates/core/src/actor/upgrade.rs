//! Freeze, thaw and restore of the core actor for a hot upgrade (see the parent module's docs, Freeze and restore,
//! and [`crate::handover`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

use tokio::sync::mpsc;
use tokio::time::Instant;

use super::{Actor, FREEZE_SAVE_TIMEOUT, TARGET, Thawed, UPGRADE_TARGET};
use crate::config::ModuleEntry;
use crate::handle::{Control, CoreError, ShutdownRequest};
use crate::handover::{CoreHandoverBlob, HANDOVER_FORMAT, ModuleBlob, TimerBlob};
use crate::host::HostEffect;

/// Quit reason of a restored pseudo-user whose module is gone.
pub(super) const ORPHAN_QUIT_REASON: &str = "module removed";

impl Actor {
    /// Freezes the core (see the module docs) and returns the handover blob. The caller then runs [`Self::frozen`].
    pub(super) async fn freeze(&mut self) -> Result<CoreHandoverBlob, CoreError> {
        if self.stopping.is_some() {
            return Err(CoreError::ShuttingDown);
        }
        tracing::info!(target: UPGRADE_TARGET, "core freezing for upgrade");
        // The never-wait rule is suspended here by design: nothing is delivered while frozen anyway.
        let deadline = Instant::now() + FREEZE_SAVE_TIMEOUT;
        let mut modules = Vec::new();
        // Instances that answered, with or without state: only their timers are handed over.
        let mut answered = BTreeSet::new();
        for pending in self.host.save_states() {
            match tokio::time::timeout_at(deadline, pending.reply).await {
                Ok(Ok(saved)) => {
                    answered.insert(pending.instance.clone());
                    if let Some((version, bytes)) = saved {
                        modules.push(ModuleBlob {
                            instance: pending.instance,
                            kind: pending.kind,
                            version,
                            bytes,
                        });
                    }
                }
                Ok(Err(_)) => {
                    tracing::warn!(target: UPGRADE_TARGET, instance = %pending.instance, "module {} ended before saving its state", pending.instance);
                }
                Err(_) => {
                    tracing::warn!(target: UPGRADE_TARGET, instance = %pending.instance, "module {} did not save its state within {}s; it will start fresh", pending.instance, FREEZE_SAVE_TIMEOUT.as_secs());
                }
            }
        }
        // Requests the modules queued before they paused, bounded so a module that did not pause cannot keep us here.
        self.reset_send_budget();
        for _ in 0..crate::host::HOST_QUEUE {
            let Ok(req) = self.host.requests().try_recv() else {
                break;
            };
            let mut effects: Vec<HostEffect> = self.host.handle_request(req).into_iter().collect();
            effects.extend(self.host.take_effects());
            self.apply(effects).await;
        }
        // Temporary pseudo-users are never handed over: quit them now (their modules get `TempDone`, not ok).
        self.abort_all_temps("hot upgrade").await;
        let effects = self.host.take_effects();
        self.apply(effects).await;
        // The core's quits still queued (an unload's, say) go out now, as far as the mesh takes them.
        self.flush_quits("hot upgrade").await;
        // Thaw re-arms every stopped timer; the new process gets only those of modules that answered, since a module
        // that did not starts fresh there and must not see its old timers.
        let timers = self.host.take_timers();
        self.frozen_timers = timers.clone();
        let timers: Vec<TimerBlob> = timers
            .into_iter()
            .filter(|t| answered.contains(&t.instance))
            .collect();
        let blob = CoreHandoverBlob {
            format: HANDOVER_FORMAT,
            member: self.member.clone(),
            seq: self.seq,
            modules,
            timers,
            action_seq: self.action_seq.load(Ordering::Relaxed),
            presence: self.presence.snapshot(),
            pools: self.pools.handover(),
        };
        tracing::info!(
            target: UPGRADE_TARGET,
            modules = blob.modules.len(),
            timers = blob.timers.len(),
            pools = blob.pools.len(),
            action_seq = blob.action_seq,
            "core frozen"
        );
        Ok(blob)
    }

    /// The frozen loop: serves status requests until thaw, `shutdown_frozen` or `shutdown` (which thaws first).
    pub(super) async fn frozen(
        &mut self,
        control: &mut mpsc::Receiver<Control>,
        shutdown: &mut mpsc::Receiver<ShutdownRequest>,
    ) -> Thawed {
        loop {
            tokio::select! {
                biased;
                Some(req) = shutdown.recv() => {
                    self.thaw();
                    self.reset_send_budget();
                    let effects = self.begin_shutdown(req.reason, req.reply);
                    self.apply(effects).await;
                    return Thawed::Resume;
                }
                Some(c) = control.recv() => match c {
                    Control::Thaw(reply) => {
                        self.thaw();
                        let _ = reply.send(Ok(()));
                        return Thawed::Resume;
                    }
                    Control::ShutdownFrozen(reply) => {
                        tracing::info!(target: UPGRADE_TARGET, "frozen core stopped after upgrade");
                        // The pool users are the new process's now: let the trackers go without quitting them.
                        self.pools.handed_over();
                        let _ = self.stopped.send(true);
                        let _ = reply.send(Ok(()));
                        return Thawed::Exit;
                    }
                    Control::Status(reply) => {
                        let _ = reply.send(self.status());
                    }
                    Control::Modules(reply) => {
                        let _ = reply.send(self.host.status());
                    }
                    Control::Freeze(reply) => {
                        let _ = reply.send(Err(CoreError::Frozen));
                    }
                    Control::Load { reply, .. }
                    | Control::Unload { reply, .. }
                    | Control::Reload { reply, .. } => {
                        let _ = reply.send(Err(CoreError::Frozen));
                    }
                    Control::ReloadConfig { reply, .. } => {
                        let _ = reply.send(Err(CoreError::Frozen));
                    }
                    Control::Rehash { reply, .. } => {
                        let _ = reply.send(Err(CoreError::Frozen));
                    }
                },
                else => return Thawed::Exit,
            }
        }
    }

    /// Leaves the frozen state: resumes the modules and re-arms the stopped timers from their deadlines.
    fn thaw(&mut self) {
        self.host.resume_all();
        self.host
            .import_timers(std::mem::take(&mut self.frozen_timers));
        tracing::info!(target: UPGRADE_TARGET, "core thawed");
    }

    /// Loads the configured modules from a handover blob (see the module docs).
    pub(super) async fn restore(
        &mut self,
        modules: &[(ModuleEntry, toml::Table)],
        blob: CoreHandoverBlob,
    ) {
        tracing::info!(
            target: UPGRADE_TARGET,
            member = %blob.member,
            seq = ?blob.seq,
            action_seq = blob.action_seq,
            "restoring core state from handover; the network state comes from the mesh"
        );
        // Only a WARN, intentionally: a renamed member is an operator's choice, and the blob holds nothing that is
        // wrong under another name (the network state comes from the mesh).
        if blob.member != self.member {
            tracing::warn!(target: UPGRADE_TARGET, "handover: blob of member {} restored as {}", blob.member, self.member);
        }
        for m in &blob.modules {
            if !modules.iter().any(|(e, _)| e.instance == m.instance) {
                tracing::warn!(target: UPGRADE_TARGET, instance = %m.instance, "handover: no module {} in config", m.instance);
            }
        }
        let mut timers: BTreeMap<String, Vec<TimerBlob>> = BTreeMap::new();
        for t in blob.timers {
            timers.entry(t.instance.clone()).or_default().push(t);
        }
        // Before register, so each pseudo module takes its saved session.
        self.presence.restore(blob.presence);
        for (entry, table) in modules {
            self.reset_send_budget();
            let mut own_timers = timers.remove(&entry.instance).unwrap_or_default();
            let state = match blob.modules.iter().find(|m| m.instance == entry.instance) {
                Some(m) if m.kind != entry.kind => {
                    tracing::warn!(
                        target: UPGRADE_TARGET,
                        instance = %entry.instance,
                        "module {} state not restored: saved by kind {}, configured as {}",
                        entry.instance,
                        m.kind,
                        entry.kind
                    );
                    drop_timers(
                        std::mem::take(&mut own_timers),
                        "its state was not restored",
                    );
                    None
                }
                Some(m) => Some((m.version, m.bytes.as_slice())),
                None => None,
            };
            let loaded = self.host.load_restored(entry, table, state, own_timers);
            if let Err(e) = self.finish_load(&entry.instance, loaded).await {
                tracing::error!(target: TARGET, instance = %entry.instance, "module {} not loaded: {e}", entry.instance);
            }
        }
        for (_, rest) in timers {
            drop_timers(rest, "it is not in the config");
        }
        // Pool users, after the modules are loaded: only a loaded instance takes its pool over.
        let pool_orphans = self.restore_pools(blob.pools);
        // Pseudo-users no loaded module took over: quit on the first Ready (see the module docs).
        let orphans = self.presence.take_orphans();
        for (instance, session) in &orphans {
            tracing::info!(target: UPGRADE_TARGET, instance = %instance, session = %session.0, "pseudo-user of module {instance} has no module any more; quitting it on Ready");
        }
        self.orphans.extend(orphans);
        self.orphans.extend(pool_orphans);
    }
}

fn drop_timers(timers: Vec<TimerBlob>, why: &str) {
    for t in timers {
        tracing::debug!(target: UPGRADE_TARGET, instance = %t.instance, id = t.id, "timer of module {} dropped: {why}", t.instance);
    }
}
