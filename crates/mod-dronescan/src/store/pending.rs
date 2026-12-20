//! Users `dronescan-import` left pending (`dronescan.import_pending`): GNUWorld users brought without an account ID,
//! resolved by the module (`crate::pending`).

use super::{PendingRecord, Result, Store, StoreError, UserRecord, account_key};

// Column list with every timestamp read as unix ms.
macro_rules! pending_cols {
    () => {
        "account, access, (extract(epoch FROM last_seen) * 1000)::int8 AS last_seen, \
         (extract(epoch FROM created_at) * 1000)::int8 AS created_at, \
         (extract(epoch FROM updated_at) * 1000)::int8 AS updated_at, updated_by"
    };
}

impl Store {
    /// Every pending user, ordered by account. Read from the database each time: it is asked only at the first `Ready`
    /// and after a REHASH.
    pub async fn pending_users(&self) -> Result<Vec<PendingRecord>> {
        Ok(sqlx::query_as(concat!(
            "SELECT ",
            pending_cols!(),
            " FROM dronescan.import_pending ORDER BY account"
        ))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Makes the pending user `account` a user bound to `account_id`, with its level and GNUWorld's fields, and drops
    /// the pending row, in one transaction. `None` when a user with that account exists already: it is left as it is
    /// (no second row, no other ID) and the pending row is dropped all the same. A pending row that is gone is
    /// `NotFound`, an ID not above zero `Invalid`.
    pub async fn adopt_pending(
        &mut self,
        account: &str,
        account_id: i64,
    ) -> Result<Option<UserRecord>> {
        let key = account_key(account);
        let mut tx = self.pool.begin().await?;
        let row: PendingRecord = sqlx::query_as(concat!(
            "DELETE FROM dronescan.import_pending WHERE account = $1 RETURNING ",
            pending_cols!()
        ))
        .bind(&key)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound)?;
        let user: Option<UserRecord> = sqlx::query_as(concat!(
            "INSERT INTO dronescan.users (account, account_id, access, last_seen, created_at, updated_at, updated_by) ",
            "VALUES ($1, $2, $3, ",
            "CASE WHEN $4::int8 IS NULL THEN NULL ELSE ",
            ts!(4),
            " END, ",
            ts!(5),
            ", ",
            ts!(6),
            ", $7) ON CONFLICT (account) DO NOTHING RETURNING ",
            user_cols!()
        ))
        .bind(&row.account)
        .bind(account_id)
        .bind(row.access)
        .bind(row.last_seen)
        .bind(row.created_at)
        .bind(row.updated_at)
        .bind(&row.updated_by)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        if let Some(user) = &user {
            self.cache.users.insert(user.account.clone(), user.clone());
        }
        Ok(user)
    }

    /// Drops the pending user `account` without adding it; a row that is gone is `NotFound`.
    pub async fn drop_pending(&mut self, account: &str) -> Result<()> {
        let done = sqlx::query("DELETE FROM dronescan.import_pending WHERE account = $1")
            .bind(account_key(account))
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }
}
