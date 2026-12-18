//! Users (`dronescan.users`).

use super::{NewUser, Result, Store, StoreError, UserRecord, account_key};

impl Store {
    /// Every user, ordered by account.
    pub fn users(&self) -> impl Iterator<Item = &UserRecord> {
        self.cache.users.values()
    }

    /// Adds a user. A taken account is `Exists`; a malformed account, an ID or level not above zero `Invalid`.
    pub async fn add_user(&mut self, new: &NewUser) -> Result<UserRecord> {
        if !rustworld_util::irc::valid_account(&new.account) {
            return Err(StoreError::Invalid(format!(
                "not a services account name: {:?}",
                new.account
            )));
        }
        let user: UserRecord = sqlx::query_as(concat!(
            "INSERT INTO dronescan.users (account, account_id, access, updated_by, created_at, updated_at) ",
            "VALUES ($1, $2, $3, $4, ",
            ts!(5),
            ", ",
            ts!(5),
            ") RETURNING ",
            user_cols!()
        ))
        .bind(account_key(&new.account))
        .bind(new.account_id)
        .bind(new.access)
        .bind(&new.by)
        .bind(new.at)
        .fetch_one(&self.pool)
        .await?;
        self.cache.users.insert(user.account.clone(), user.clone());
        Ok(user)
    }

    /// Sets the access level of the user with `account`, recording `by` and `at` as the last update.
    pub async fn set_access(
        &mut self,
        account: &str,
        access: i32,
        by: &str,
        at: i64,
    ) -> Result<UserRecord> {
        let user: UserRecord = sqlx::query_as(concat!(
            "UPDATE dronescan.users SET access = $2, updated_by = $3, updated_at = ",
            ts!(4),
            " WHERE account = $1 RETURNING ",
            user_cols!()
        ))
        .bind(account_key(account))
        .bind(access)
        .bind(by)
        .bind(at)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound)?;
        self.cache.users.insert(user.account.clone(), user.clone());
        Ok(user)
    }

    /// Records that the user with `account` was seen at `at` (a command of theirs, as GNUWorld's `setLastSeen`).
    pub async fn touch_user(&mut self, account: &str, at: i64) -> Result<()> {
        let user: UserRecord = sqlx::query_as(concat!(
            "UPDATE dronescan.users SET last_seen = ",
            ts!(2),
            " WHERE account = $1 RETURNING ",
            user_cols!()
        ))
        .bind(account_key(account))
        .bind(at)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound)?;
        self.cache.users.insert(user.account.clone(), user);
        Ok(())
    }

    /// Removes the user with `account`.
    pub async fn remove_user(&mut self, account: &str) -> Result<()> {
        let key = account_key(account);
        let done = sqlx::query("DELETE FROM dronescan.users WHERE account = $1")
            .bind(&key)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        self.cache.users.remove(&key);
        Ok(())
    }
}
