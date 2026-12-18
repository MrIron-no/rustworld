//! The NOMODE channels (`ccontrol.nomode_channels`), stored casefolded.

use std::sync::Arc;

use rustworld_util::irc::casefold;

use super::{NomodeChannel, Result, Store, StoreError};

impl Store {
    /// Every NOMODE channel, ordered by casefolded name.
    pub fn nomode_channels(&self) -> impl Iterator<Item = &NomodeChannel> {
        self.cache.nomode.values()
    }

    /// The NOMODE entry for the channel `name`, in any case.
    pub fn nomode(&self, name: &str) -> Option<&NomodeChannel> {
        self.cache.nomode.get(&casefold(name))
    }

    /// Adds a NOMODE channel, stored casefolded; a listed channel is `Exists`.
    pub async fn add_nomode(
        &mut self,
        name: &str,
        reason: &str,
        added_by: &str,
        at: i64,
    ) -> Result<NomodeChannel> {
        let c: NomodeChannel = sqlx::query_as(concat!(
            "INSERT INTO ccontrol.nomode_channels (name, reason, added_by, added_at) VALUES ($1, $2, $3, ",
            ts!(4),
            ") RETURNING ",
            nomode_cols!()
        ))
        .bind(casefold(name))
        .bind(reason)
        .bind(added_by)
        .bind(at)
        .fetch_one(&self.pool)
        .await?;
        Arc::make_mut(&mut self.cache)
            .nomode
            .insert(c.name.clone(), c.clone());
        Ok(c)
    }

    /// Removes a NOMODE channel; `NotFound` when it is not listed.
    pub async fn remove_nomode(&mut self, name: &str) -> Result<()> {
        let key = casefold(name);
        let done = sqlx::query("DELETE FROM ccontrol.nomode_channels WHERE name = $1")
            .bind(&key)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Arc::make_mut(&mut self.cache).nomode.remove(&key);
        Ok(())
    }
}
