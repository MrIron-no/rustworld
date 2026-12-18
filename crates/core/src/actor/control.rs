//! Core control: loading, reloading and unloading modules, the status and rehash.

use rustworld_log::config::LogConfig;
use tokio::sync::oneshot;

use crate::config::{LoadedConfig, ModuleEntry};
use crate::handle::{ConfigReply, Control};
use crate::host::HostEffect;
use crate::module::{ModuleState, Presence};
use crate::presence::PresenceStep;

use super::{Actor, CoreError, CoreStatus, TARGET};

impl Actor {
    /// Loads a module and registers its presence; introduces its pseudo-user at once if the core is ready. A presence
    /// error unloads it again.
    pub(super) async fn load(
        &mut self,
        entry: &ModuleEntry,
        table: &toml::Table,
    ) -> Result<(), CoreError> {
        let loaded = self.host.load(entry, table);
        self.finish_load(&entry.instance, loaded).await
    }

    /// Applies the effects of a host load and registers the instance's presence.
    pub(super) async fn finish_load(
        &mut self,
        instance: &str,
        loaded: Result<Vec<HostEffect>, crate::host::HostError>,
    ) -> Result<(), CoreError> {
        let effects = loaded.map_err(|e| CoreError::Host(e.to_string()))?;
        self.apply(effects).await;
        self.register(instance).await
    }

    async fn register(&mut self, instance: &str) -> Result<(), CoreError> {
        let Some(presence) = self.host.presence(instance).cloned() else {
            // It stopped already (e.g. its init failed); reap reports it.
            return Ok(());
        };
        if let Err(e) = self.presence.register(instance, &presence) {
            tracing::error!(target: TARGET, instance, "module {instance}: {e}; unloading");
            if let Ok(effects) = self.host.unload(instance, &format!("presence: {e}")) {
                self.apply(effects).await;
            }
            return Err(CoreError::Presence(e.to_string()));
        }
        // No other module may take these names for a temporary pseudo-user.
        self.host.temp_shared().set_presence(instance, &presence);
        if self.ready && matches!(presence, Presence::Pseudo { .. }) {
            self.run_steps(vec![PresenceStep::NeedSession(instance.to_owned())])
                .await;
        }
        Ok(())
    }

    /// Reloads a module with [`ModuleHost::reload`] (an instance that is not loaded is just loaded). Its effects are
    /// applied even if the load fails; the old pseudo-user's quit (an effect of the load replacing the stopping slot)
    /// is submitted before the new one is introduced.
    async fn reload(&mut self, entry: &ModuleEntry, table: &toml::Table) -> Result<(), CoreError> {
        let (effects, result) = self.host.reload(&entry.instance, entry, table);
        self.apply(effects).await;
        match result {
            Ok(()) => self.register(&entry.instance).await,
            Err(e) => Err(CoreError::Host(e.to_string())),
        }
    }

    async fn unload(&mut self, instance: &str, reason: &str) -> Result<(), CoreError> {
        let effects = self
            .host
            .unload(instance, reason)
            .map_err(|e| CoreError::Host(e.to_string()))?;
        self.apply(effects).await;
        Ok(())
    }

    pub(super) fn status(&self) -> CoreStatus {
        CoreStatus {
            member: self.member.clone(),
            linked: self.linked,
            ready: self.ready,
            seq: self.seq,
            final_frontier: self.final_frontier,
            uptime_secs: self.started.elapsed().as_secs(),
            modules: self.host.status(),
        }
    }

    pub(super) async fn on_control(&mut self, control: Control) {
        let stopping = self.stopping.is_some();
        match control {
            Control::Status(reply) => {
                let _ = reply.send(self.status());
            }
            Control::Modules(reply) => {
                let _ = reply.send(self.host.status());
            }
            Control::Load { reply, .. } | Control::Reload { reply, .. } if stopping => {
                let _ = reply.send(Err(CoreError::ShuttingDown));
            }
            Control::Load {
                entry,
                table,
                reply,
            } => {
                let result = self.load(&entry, &table).await;
                let _ = reply.send(result);
            }
            Control::Unload { instance, reply } => {
                let result = self.unload(&instance, "unloaded").await;
                let _ = reply.send(result);
            }
            Control::Reload {
                entry,
                table,
                reply,
            } => {
                let result = self.reload(&entry, &table).await;
                let _ = reply.send(result);
            }
            Control::ReloadConfig {
                instance,
                table,
                reply,
            } => {
                let result = self
                    .host
                    .reload_config(&instance, &table)
                    .map_err(|e| CoreError::Host(e.to_string()));
                let _ = reply.send(result);
            }
            Control::Rehash { config, log, reply } => {
                let _ = reply.send(self.rehash(*config, log));
            }
            // Unreachable: `run` handles a freeze before calling this. Answered like a freeze of a frozen core rather
            // than panicking, should that ever change.
            Control::Freeze(reply) => {
                let _ = reply.send(Err(CoreError::Frozen));
            }
            Control::Thaw(reply) | Control::ShutdownFrozen(reply) => {
                let _ = reply.send(Err(CoreError::NotFrozen));
            }
        }
    }

    /// Applies a re-read core config: logging first (atomic; on error nothing changes), then the module entries, then
    /// `reload_config` on every running module that is still enabled. Returns the pending module results.
    fn rehash(
        &mut self,
        loaded: LoadedConfig,
        log: Option<LogConfig>,
    ) -> Result<Vec<(String, ConfigReply)>, CoreError> {
        if let (Some(handle), Some(cfg)) = (&self.log, &log) {
            handle
                .reload(cfg)
                .map_err(|e| CoreError::Log(e.to_string()))?;
        }
        {
            let mut shared = self
                .config
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            shared.base_dir = loaded.base_dir.clone();
            shared.entries = loaded.core.module.clone();
            shared.databases = loaded.core.database.clone();
        }
        let running: Vec<String> = self
            .host
            .status()
            .into_iter()
            .filter(|s| s.state == ModuleState::Running)
            .map(|s| s.instance)
            .collect();
        let mut pending = Vec::new();
        for instance in running {
            let Some((entry, table)) = loaded.modules.iter().find(|(e, _)| e.instance == instance)
            else {
                tracing::warn!(target: TARGET, instance = %instance, "running module no longer enabled in the config; left as is");
                continue;
            };
            if self
                .host
                .loaded_entry(&instance)
                .is_some_and(|old| needs_reload(old, entry))
            {
                tracing::warn!(
                    target: TARGET,
                    instance = %instance,
                    "module {instance}: its [[module]] entry or the [core] table of its file changed; reload the \
                     module to apply that"
                );
            }
            match self.host.reload_config(&instance, table) {
                Ok(rx) => pending.push((instance, rx)),
                Err(e) => {
                    let (tx, rx) = oneshot::channel();
                    let _ = tx.send(Err(e.to_string()));
                    pending.push((instance, rx));
                }
            }
        }
        let loaded_instances: Vec<String> =
            self.host.status().into_iter().map(|s| s.instance).collect();
        let not_loaded: Vec<&str> = loaded
            .modules
            .iter()
            .map(|(e, _)| e.instance.as_str())
            .filter(|i| !loaded_instances.iter().any(|l| l == i))
            .collect();
        if !not_loaded.is_empty() {
            tracing::info!(
                target: TARGET,
                "enabled modules not loaded: {}; use load to start them",
                not_loaded.join(", ")
            );
        }
        tracing::info!(target: TARGET, "rehash applied");
        Ok(pending)
    }
}

/// Whether `new` differs from `old`, the entry a running module was loaded from, in anything only a load applies: the
/// kind, the file, the old keys of the entry and the `[core]` table of the file.
fn needs_reload(old: &ModuleEntry, new: &ModuleEntry) -> bool {
    let mut old = old.clone();
    old.enabled = new.enabled;
    old != *new
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ModuleDatabase, ModuleSettings};

    #[test]
    fn only_load_time_settings_need_a_reload() {
        let old = ModuleEntry::new("cc", "ccontrol", "cc.toml");
        let mut new = old.clone();
        new.enabled = false;
        assert!(!needs_reload(&old, &new));
        new.settings = ModuleSettings {
            inbox: Some(64),
            ..ModuleSettings::default()
        };
        assert!(needs_reload(&old, &new));
        let mut new = old.clone();
        new.settings.database = Some(ModuleDatabase::Shared("x".into()));
        assert!(needs_reload(&old, &new));
        let mut new = old.clone();
        new.control = Some(true);
        assert!(needs_reload(&old, &new));
    }
}
