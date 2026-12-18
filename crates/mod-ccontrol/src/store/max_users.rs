//! The highest user count seen (`ccontrol.max_users`).

use sqlx::PgPool;

use super::{MaxUsers, Result, Store, StoreError};

impl Store {
    /// The highest user count recorded, if any.
    pub async fn max_users(&self) -> Result<Option<MaxUsers>> {
        Ok(sqlx::query_as(
            "SELECT count, (extract(epoch FROM at) * 1000)::int8 AS at FROM ccontrol.max_users WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Records `count` users seen at `at` if it beats the stored record; returns whether it did.
    pub async fn record_max_users(&self, count: u32, at: i64) -> Result<bool> {
        record_max_users(&self.pool, count, at).await
    }
}

/// [`Store::record_max_users`] on `pool`, for a writer that holds the pool but not the store.
pub async fn record_max_users(pool: &PgPool, count: u32, at: i64) -> Result<bool> {
    let count = i32::try_from(count)
        .map_err(|_| StoreError::Invalid(format!("user count {count} is too large")))?;
    let done = sqlx::query(concat!(
        "INSERT INTO ccontrol.max_users (id, count, at) VALUES (1, $1, ",
        ts!(2),
        ") ON CONFLICT (id) DO UPDATE SET count = EXCLUDED.count, at = EXCLUDED.at ",
        "WHERE ccontrol.max_users.count < EXCLUDED.count"
    ))
    .bind(count)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}
