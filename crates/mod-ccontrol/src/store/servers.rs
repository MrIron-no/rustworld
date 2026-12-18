//! The expected servers (`ccontrol.servers`) and when they last linked or split.

use super::{Result, Store, StoreError, TrackedServer, server_key};

impl Store {
    /// Every expected server, ordered bytewise by name.
    pub async fn servers(&self) -> Result<Vec<TrackedServer>> {
        Ok(sqlx::query_as(concat!(
            "SELECT ",
            server_cols!(),
            " FROM ccontrol.servers ORDER BY name COLLATE \"C\""
        ))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Adds an expected server, added at `at`; a known name is `Exists`.
    pub async fn add_server(
        &self,
        name: &str,
        report_missing: bool,
        at: i64,
    ) -> Result<TrackedServer> {
        Ok(sqlx::query_as(concat!(
            "INSERT INTO ccontrol.servers (name, report_missing, added_at) VALUES ($1, $2, ",
            ts!(3),
            ") RETURNING ",
            server_cols!()
        ))
        .bind(server_key(name))
        .bind(report_missing)
        .bind(at)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Removes an expected server; `NotFound` when it is not known.
    pub async fn remove_server(&self, name: &str) -> Result<()> {
        let done = sqlx::query("DELETE FROM ccontrol.servers WHERE name = $1")
            .bind(server_key(name))
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Records that the server `name` linked at `at`; false when it is not an expected server.
    pub async fn mark_linked(&self, name: &str, at: i64) -> Result<bool> {
        let done = sqlx::query(concat!(
            "UPDATE ccontrol.servers SET last_linked = ",
            ts!(2),
            " WHERE name = $1"
        ))
        .bind(server_key(name))
        .bind(at)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Records that the server `name` split at `at` and returns its updated row; `None` when it is not an expected
    /// server.
    pub async fn mark_split(&self, name: &str, at: i64) -> Result<Option<TrackedServer>> {
        Ok(sqlx::query_as(concat!(
            "UPDATE ccontrol.servers SET last_split = ",
            ts!(2),
            " WHERE name = $1 RETURNING ",
            server_cols!()
        ))
        .bind(server_key(name))
        .bind(at)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Sets whether a missing `name` is reported; `NotFound` when it is not an expected server.
    pub async fn set_report_missing(&self, name: &str, report_missing: bool) -> Result<()> {
        let done = sqlx::query("UPDATE ccontrol.servers SET report_missing = $2 WHERE name = $1")
            .bind(server_key(name))
            .bind(report_missing)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }
}
