//! Reloading a module instance and its config in place.

use tokio::sync::{mpsc, oneshot};

use crate::config::ModuleEntry;

use super::slot::Internal;
use super::{HostEffect, HostError, ModuleHost};

impl ModuleHost {
    /// Unloads `instance` (if loaded) and loads it again from `entry` and `table`; the caller re-reads the config.
    ///
    /// Lossless: the effects of the unload are returned (and must be applied) even when the load fails. The result
    /// is the load's; an instance that was not loaded is just loaded.
    pub fn reload(
        &mut self,
        instance: &str,
        entry: &ModuleEntry,
        table: &toml::Table,
    ) -> (Vec<HostEffect>, Result<(), HostError>) {
        let mut effects = match self.index(instance) {
            Some(idx) => {
                self.metrics.host().reloaded(instance, &entry.kind);
                self.unload_at(idx, "reload")
            }
            None => Vec::new(),
        };
        match self.load(entry, table) {
            Ok(loaded) => {
                effects.extend(loaded);
                (effects, Ok(()))
            }
            Err(e) => (effects, Err(e)),
        }
    }

    /// Asks the running `instance` to apply `table` with [`Module::reload_config`], in its own task between two
    /// deliveries. The receiver gets the result (`Err` = the module's error message, or dropped if the task ended).
    ///
    /// [`Module::reload_config`]: crate::module::Module::reload_config
    pub fn reload_config(
        &mut self,
        instance: &str,
        table: &toml::Table,
    ) -> Result<oneshot::Receiver<Result<(), String>>, HostError> {
        let slot = self
            .running_mut(instance)
            .ok_or_else(|| HostError::NotLoaded(instance.to_owned()))?;
        let tx = slot
            .internal
            .as_ref()
            .ok_or_else(|| HostError::NotLoaded(instance.to_owned()))?;
        let (reply, rx) = oneshot::channel();
        tx.try_send(Internal::ReloadConfig {
            table: table.clone(),
            reply,
        })
        .map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => HostError::Busy(instance.to_owned()),
            mpsc::error::TrySendError::Closed(_) => HostError::NotLoaded(instance.to_owned()),
        })?;
        Ok(rx)
    }
}
