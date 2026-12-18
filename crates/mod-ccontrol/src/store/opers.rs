//! Opers (`ccontrol.opers`) and their per-command right overrides (`ccontrol.oper_rights`).

use std::sync::Arc;

use super::{
    NewOper, Oper, OperPatch, OperRight, Result, Store, StoreError, account_key, command_key,
};

impl Store {
    /// Every oper, ordered by account.
    pub fn opers(&self) -> impl Iterator<Item = &Oper> {
        self.cache.opers.values()
    }

    /// The oper with services account `account`, in any case.
    pub fn oper_by_account(&self, account: &str) -> Option<&Oper> {
        self.cache.oper(account)
    }

    /// Adds an oper. A taken account is `Exists`, an out-of-range level `Invalid`.
    pub async fn add_oper(&mut self, new: &NewOper) -> Result<Oper> {
        if !rustworld_util::irc::valid_account(&new.account) {
            return Err(StoreError::Invalid(format!(
                "not a services account name: {:?}",
                new.account
            )));
        }
        let oper: Oper = sqlx::query_as(concat!(
            "INSERT INTO ccontrol.opers (account, level, server, email, updated_by, created_at, updated_at, account_id) ",
            "VALUES ($1, $2, $3, $4, $5, ",
            ts!(6),
            ", ",
            ts!(6),
            ", $7",
            ") RETURNING ",
            oper_cols!()
        ))
        .bind(account_key(&new.account))
        .bind(new.level)
        .bind(&new.server)
        .bind(&new.email)
        .bind(&new.created_by)
        .bind(new.at)
        .bind(new.account_id.filter(|id| *id > 0))
        .fetch_one(&self.pool)
        .await?;
        Arc::make_mut(&mut self.cache)
            .opers
            .insert(oper.account.clone(), oper.clone());
        Ok(oper)
    }

    /// Applies `patch` to the oper with `account`, recording `by` and `at` as the last update.
    pub async fn update_oper(
        &mut self,
        account: &str,
        patch: &OperPatch,
        by: &str,
        at: i64,
    ) -> Result<Oper> {
        let mut o = self
            .oper_by_account(account)
            .cloned()
            .ok_or(StoreError::NotFound)?;
        if let Some(level) = patch.level {
            o.level = level;
        }
        if let Some(server) = &patch.server {
            o.server.clone_from(server);
        }
        if let Some(v) = patch.need_op {
            o.need_op = v;
        }
        if let Some(v) = patch.auto_op {
            o.auto_op = v;
        }
        if let Some(v) = patch.get_logs {
            o.get_logs = v;
        }
        if let Some(v) = patch.use_notice {
            o.use_notice = v;
        }
        if let Some(email) = &patch.email {
            o.email.clone_from(email);
        }
        if let Some(suspension) = &patch.suspension {
            o.suspended_until = suspension.as_ref().map(|s| s.until);
            o.suspend_level = suspension.as_ref().and_then(|s| s.level);
            o.suspended_by = suspension.as_ref().map(|s| s.by.clone());
            o.suspend_reason = suspension.as_ref().map(|s| s.reason.clone());
        }
        let oper: Oper = sqlx::query_as(concat!(
            "UPDATE ccontrol.opers SET level = $2, server = $3, need_op = $4, auto_op = $5, get_logs = $6, ",
            "use_notice = $7, email = $8, suspended_until = ",
            ts!(9),
            ", suspend_level = $10, suspended_by = $11, suspend_reason = $12, updated_by = $13, updated_at = ",
            ts!(14),
            " WHERE id = $1 RETURNING ",
            oper_cols!()
        ))
        .bind(o.id)
        .bind(o.level)
        .bind(&o.server)
        .bind(o.need_op)
        .bind(o.auto_op)
        .bind(o.get_logs)
        .bind(o.use_notice)
        .bind(&o.email)
        .bind(o.suspended_until)
        .bind(o.suspend_level)
        .bind(&o.suspended_by)
        .bind(&o.suspend_reason)
        .bind(by)
        .bind(at)
        .fetch_one(&self.pool)
        .await?;
        Arc::make_mut(&mut self.cache)
            .opers
            .insert(oper.account.clone(), oper.clone());
        Ok(oper)
    }

    /// Makes `account` a CODER with account ID `account_id` for `bootstrap_coder`: a new row, or the account's row
    /// if it has no ID stored (an oper bootstrapped before IDs were kept). A row with an ID is left as it is.
    pub async fn bootstrap_coder(
        &mut self,
        account: &str,
        account_id: i64,
        by: &str,
        at: i64,
    ) -> Result<Oper> {
        if !rustworld_util::irc::valid_account(account) || account_id <= 0 {
            return Err(StoreError::Invalid(format!(
                "not a services account with an ID: {account:?} ({account_id})"
            )));
        }
        let oper: Oper = sqlx::query_as(concat!(
            "INSERT INTO ccontrol.opers (account, account_id, level, updated_by, created_at, updated_at) ",
            "VALUES ($1, $2, 5, $3, ",
            ts!(4),
            ", ",
            ts!(4),
            ") ON CONFLICT (account) DO UPDATE SET account_id = EXCLUDED.account_id, level = 5, ",
            "updated_by = EXCLUDED.updated_by, updated_at = EXCLUDED.updated_at WHERE opers.account_id IS NULL ",
            "RETURNING ",
            oper_cols!()
        ))
        .bind(account_key(account))
        .bind(account_id)
        .bind(by)
        .bind(at)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::Exists(format!("{account} has an account ID already")))?;
        Arc::make_mut(&mut self.cache)
            .opers
            .insert(oper.account.clone(), oper.clone());
        Ok(oper)
    }

    /// Removes the oper with `account` and, by cascade, their rights.
    pub async fn remove_oper(&mut self, account: &str) -> Result<()> {
        let id: i32 =
            sqlx::query_scalar("DELETE FROM ccontrol.opers WHERE account = $1 RETURNING id")
                .bind(account_key(account))
                .fetch_one(&self.pool)
                .await?;
        Arc::make_mut(&mut self.cache)
            .opers
            .retain(|_, o| o.id != id);
        Arc::make_mut(&mut self.cache).rights.remove(&id);
        Ok(())
    }

    /// Grants (`granted`) or denies `command` to the oper `oper_id`, replacing an earlier override. An unknown oper
    /// is `NotFound`.
    pub async fn set_right(&mut self, oper_id: i32, command: &str, granted: bool) -> Result<()> {
        let command = command_key(command);
        sqlx::query(
            "INSERT INTO ccontrol.oper_rights (oper_id, command, granted) VALUES ($1, $2, $3) \
             ON CONFLICT (oper_id, command) DO UPDATE SET granted = EXCLUDED.granted",
        )
        .bind(oper_id)
        .bind(&command)
        .bind(granted)
        .execute(&self.pool)
        .await?;
        Arc::make_mut(&mut self.cache)
            .rights
            .entry(oper_id)
            .or_default()
            .insert(
                command.clone(),
                OperRight {
                    oper_id,
                    command,
                    granted,
                },
            );
        Ok(())
    }

    /// Drops the override of `command` for the oper `oper_id`; `NotFound` when there is none.
    pub async fn clear_right(&mut self, oper_id: i32, command: &str) -> Result<()> {
        let command = command_key(command);
        let done =
            sqlx::query("DELETE FROM ccontrol.oper_rights WHERE oper_id = $1 AND command = $2")
                .bind(oper_id)
                .bind(&command)
                .execute(&self.pool)
                .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        let cache = Arc::make_mut(&mut self.cache);
        if let Some(rights) = cache.rights.get_mut(&oper_id) {
            rights.remove(&command);
            if rights.is_empty() {
                cache.rights.remove(&oper_id);
            }
        }
        Ok(())
    }

    /// Drops every override of the oper `oper_id` in one statement, so the oper holds exactly the rights of its level;
    /// returns how many were dropped. Having none (or no such oper) is not an error.
    pub async fn clear_rights(&mut self, oper_id: i32) -> Result<u64> {
        let done = sqlx::query("DELETE FROM ccontrol.oper_rights WHERE oper_id = $1")
            .bind(oper_id)
            .execute(&self.pool)
            .await?;
        Arc::make_mut(&mut self.cache).rights.remove(&oper_id);
        Ok(done.rows_affected())
    }

    /// The right overrides of the oper `oper_id`, ordered by command.
    pub fn rights(&self, oper_id: i32) -> impl Iterator<Item = &OperRight> {
        self.cache
            .rights
            .get(&oper_id)
            .into_iter()
            .flat_map(|r| r.values())
    }
}
