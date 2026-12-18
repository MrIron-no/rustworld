//! The G-line table (`ccontrol.glines`), read from the database on demand.

use super::{GlineRecord, NewGline, Result, Store, StoreError};

impl Store {
    /// Every stored G-line, ordered bytewise by mask.
    pub async fn glines(&self) -> Result<Vec<GlineRecord>> {
        Ok(sqlx::query_as(concat!(
            "SELECT ",
            gline_cols!(),
            " FROM ccontrol.glines ORDER BY mask COLLATE \"C\""
        ))
        .fetch_all(&self.pool)
        .await?)
    }

    /// The stored G-line on exactly `mask`.
    pub async fn gline(&self, mask: &str) -> Result<Option<GlineRecord>> {
        Ok(sqlx::query_as(concat!(
            "SELECT ",
            gline_cols!(),
            " FROM ccontrol.glines WHERE mask = $1"
        ))
        .bind(mask)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Stores a G-line, replacing the row with the same mask if there is one (the id is kept).
    pub async fn upsert_gline(&self, g: &NewGline) -> Result<GlineRecord> {
        Ok(sqlx::query_as(concat!(
            "INSERT INTO ccontrol.glines (mask, reason, set_by, set_at, expires_at, tracking_id, updated_at) ",
            "VALUES ($1, $2, $3, ",
            ts!(4),
            ", ",
            ts!(5),
            ", $6, ",
            ts!(7),
            ") ON CONFLICT (mask) DO UPDATE SET reason = EXCLUDED.reason, set_by = EXCLUDED.set_by, ",
            "set_at = EXCLUDED.set_at, expires_at = EXCLUDED.expires_at, tracking_id = EXCLUDED.tracking_id, ",
            "updated_at = EXCLUDED.updated_at RETURNING ",
            gline_cols!()
        ))
        .bind(&g.mask)
        .bind(&g.reason)
        .bind(&g.set_by)
        .bind(g.set_at)
        .bind(g.expires_at)
        .bind(&g.tracking_id)
        .bind(g.updated_at)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Removes the G-line on exactly `mask`; `NotFound` when there is none.
    pub async fn remove_gline(&self, mask: &str) -> Result<()> {
        let done = sqlx::query("DELETE FROM ccontrol.glines WHERE mask = $1")
            .bind(mask)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Deletes the G-lines that expired before `now` (unix ms) and returns how many. Permanent channel G-lines
    /// (no expiry) are kept. The module's periodic maintenance is meant to call this directly; [`crate::gline`] has no
    /// wrapper for it.
    pub async fn expire_glines(&self, now: i64) -> Result<u64> {
        let done = sqlx::query(concat!(
            "DELETE FROM ccontrol.glines WHERE expires_at < ",
            ts!(1)
        ))
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected())
    }
}
