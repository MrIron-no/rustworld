//! The `levels` writes of the access-list commands (phase 6), each followed by the cache: the row is written first
//! ([`crate::store::levels`]), and only when the write succeeds is it read back into the cache, so the next command
//! sees it at once (spec decision 2: the database is the truth). The notify echo of the same write reloads the same
//! row, which changes nothing ([`crate::cache::Cache::apply`] of an unchanged row reports no change).
//!
//! GNUWorld changes its cached `sqlLevel` first and commits it after (`sqlLevel::commit`, sqlLevel.cc 109-132), and
//! keeps the change when the commit fails; X's cache keeps the row it held (specs/cservice-deviations.md U3).

use std::collections::BTreeSet;

use rustworld_core::Ctx;
use rustworld_mesh::State;
use tracing::Level as LogLevel;

use crate::Cservice;
use crate::cache::Key;
use crate::cache::records::Level;
use crate::store::levels;

/// What a level write did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    /// The statement ran (GNUWorld's `Exec` succeeded); `true` when it touched a row.
    Done(bool),
    /// It failed (or there is no database): GNUWorld's failure branch.
    Failed,
}

impl Written {
    /// Whether GNUWorld's `Exec` would have succeeded.
    pub fn ok(self) -> bool {
        matches!(self, Written::Done(_))
    }
}

impl Cservice {
    /// The level row of `(channel_id, user_id)` read back into the cache after a write.
    pub(crate) async fn reload_level(
        &mut self,
        ctx: &Ctx,
        net: &State,
        channel_id: i32,
        user_id: i32,
    ) {
        let keys: BTreeSet<Key> = std::iter::once(Key::Level {
            channel_id,
            user_id,
        })
        .collect();
        self.reload(ctx, net, keys).await;
    }

    /// Logs a failed level write at ERROR, as GNUWorld's `Exec` logs its SQL error.
    fn level_write_failed(ctx: &Ctx, what: &str, level: (i32, i32), e: &str) {
        ctx.log_event(
            LogLevel::ERROR,
            None,
            &format!(
                "{what} the level of user {} on channel {}: {e}",
                level.1, level.0
            ),
        );
    }

    /// ADDUSER's INSERT of `level` ([`levels::insert_level`]), then the row read into the cache
    /// (`insertLevelCache`, ADDUSERCommand.cc 184-195).
    pub async fn add_level(&mut self, ctx: &Ctx, net: &State, level: &Level) -> Written {
        let key = (level.channel_id, level.user_id);
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return Written::Failed;
        };
        match levels::insert_level(&pool, level).await {
            Ok(touched) => {
                self.reload_level(ctx, net, key.0, key.1).await;
                Written::Done(touched)
            }
            Err(e) => {
                Self::level_write_failed(ctx, "inserting", key, &e.to_string());
                Written::Failed
            }
        }
    }

    /// REMUSER's DELETE of the level of user `user_id` on channel `channel_id` ([`levels::delete_level`]), then the
    /// cache (`removeLevelCache`, REMUSERCommand.cc 181): the row gone from it only when the DELETE succeeded (U3).
    pub async fn remove_level(
        &mut self,
        ctx: &Ctx,
        net: &State,
        channel_id: i32,
        user_id: i32,
    ) -> Written {
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return Written::Failed;
        };
        match levels::delete_level(&pool, channel_id, user_id).await {
            Ok(touched) => {
                self.reload_level(ctx, net, channel_id, user_id).await;
                Written::Done(touched)
            }
            Err(e) => {
                Self::level_write_failed(ctx, "deleting", (channel_id, user_id), &e.to_string());
                Written::Failed
            }
        }
    }

    /// `sqlLevel::commit` of `level`, the cached record with the command's changes ([`levels::commit_level`]), then
    /// the row read into the cache.
    pub async fn commit_level(&mut self, ctx: &Ctx, net: &State, level: &Level) -> Written {
        let key = (level.channel_id, level.user_id);
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return Written::Failed;
        };
        match levels::commit_level(&pool, level).await {
            Ok(touched) => {
                self.reload_level(ctx, net, key.0, key.1).await;
                Written::Done(touched)
            }
            Err(e) => {
                Self::level_write_failed(ctx, "committing", key, &e.to_string());
                Written::Failed
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
