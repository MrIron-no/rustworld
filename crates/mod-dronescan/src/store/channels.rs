//! Exceptional channels (`dronescan.exceptional_channels`): channels the join-flood G-lines leave alone.

use rustworld_util::irc::casefold;

use super::{ExceptionalChannel, Result, Store, StoreError};

impl Store {
    /// Every exceptional channel, ordered by casefolded name.
    pub fn exceptional_channels(&self) -> impl Iterator<Item = &ExceptionalChannel> {
        self.cache.exceptional.values()
    }

    /// Whether `name` (any case) is an exceptional channel.
    pub fn is_exceptional(&self, name: &str) -> bool {
        self.cache.exceptional.contains_key(&casefold(name))
    }

    /// Adds `name` as an exceptional channel, added by `by` at `at`. A channel already there is `Exists`.
    pub async fn add_exceptional(
        &mut self,
        name: &str,
        by: &str,
        at: i64,
    ) -> Result<ExceptionalChannel> {
        let channel: ExceptionalChannel = sqlx::query_as(concat!(
            "INSERT INTO dronescan.exceptional_channels (name, name_key, added_by, added_at) VALUES ($1, $2, $3, ",
            ts!(4),
            ") RETURNING ",
            channel_cols!()
        ))
        .bind(name)
        .bind(casefold(name))
        .bind(by)
        .bind(at)
        .fetch_one(&self.pool)
        .await?;
        self.cache
            .exceptional
            .insert(channel.name_key.clone(), channel.clone());
        Ok(channel)
    }

    /// Removes the exceptional channel `name` (any case); `NotFound` when it is none.
    pub async fn remove_exceptional(&mut self, name: &str) -> Result<()> {
        let key = casefold(name);
        let done = sqlx::query("DELETE FROM dronescan.exceptional_channels WHERE name_key = $1")
            .bind(&key)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        self.cache.exceptional.remove(&key);
        Ok(())
    }
}
