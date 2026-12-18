//! Per-command overrides (`ccontrol.commands`): aliases, disabling, oper-only and minimum levels.

use std::sync::Arc;

use super::{CommandPatch, CommandSetting, Result, Store, command_key};

impl Store {
    /// Every command with overrides, ordered by name.
    pub fn command_settings(&self) -> impl Iterator<Item = &CommandSetting> {
        self.cache.commands.values()
    }

    /// The overrides of the command `name`, in any case.
    pub fn command_setting(&self, name: &str) -> Option<&CommandSetting> {
        self.cache.commands.get(&command_key(name))
    }

    /// Applies `patch` to the overrides of the command `name`, creating its row if needed. An alias another command
    /// uses is `Exists`, an out-of-range `min_level` `Invalid`.
    pub async fn set_command_setting(
        &mut self,
        name: &str,
        patch: &CommandPatch,
    ) -> Result<CommandSetting> {
        let name = command_key(name);
        let mut c = self
            .cache
            .commands
            .get(&name)
            .cloned()
            .unwrap_or_else(|| CommandSetting::new(name));
        if let Some(alias) = &patch.alias {
            c.alias = alias.as_deref().map(command_key);
        }
        if let Some(v) = patch.disabled {
            c.disabled = v;
        }
        if let Some(v) = patch.need_op {
            c.need_op = v;
        }
        if let Some(v) = patch.no_log {
            c.no_log = v;
        }
        if let Some(v) = patch.min_level {
            c.min_level = v;
        }
        let c: CommandSetting = sqlx::query_as(concat!(
            "INSERT INTO ccontrol.commands (name, alias, disabled, need_op, no_log, min_level) ",
            "VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (name) DO UPDATE SET alias = EXCLUDED.alias, ",
            "disabled = EXCLUDED.disabled, need_op = EXCLUDED.need_op, no_log = EXCLUDED.no_log, ",
            "min_level = EXCLUDED.min_level RETURNING ",
            command_cols!()
        ))
        .bind(&c.name)
        .bind(&c.alias)
        .bind(c.disabled)
        .bind(c.need_op)
        .bind(c.no_log)
        .bind(c.min_level)
        .fetch_one(&self.pool)
        .await?;
        Arc::make_mut(&mut self.cache)
            .commands
            .insert(c.name.clone(), c.clone());
        Ok(c)
    }
}
