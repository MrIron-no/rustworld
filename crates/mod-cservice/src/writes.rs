//! SET's writes of `users` and `channels` rows, each followed by the cache (specs/cservice-deviations.md V1), as the
//! level writes are ([`crate::levels`]): the columns the option changes are written first ([`crate::store::users`],
//! [`crate::store::channels`]: the flags as bit operations in SQL, `F_LOGGEDIN` never written, R7; `last_updated` the
//! database's time; for `users` also `last_updated_by`), and only when the write succeeds is the row read back into
//! the cache, with [`Origin::Own`]: its changes are acted on as a notified batch's (the account flags pushed for a user
//! change, U8; `last_used`), but the web's auto-topic is not run (T4), so SET's own is the only one. The NOTIFY echo of
//! the same write then finds the cache unchanged and reports nothing.
//!
//! GNUWorld changes its cached record first and commits the whole row after (`sqlUser::commit`, sqlUser.cc 150-175;
//! `sqlChannel::commit`, sqlChannel.cc 252-292), ignoring the result. Here a failed write (or no database) is logged at
//! ERROR and the cache keeps the row it held (U3); a write that finds no row (deleted since the cache read it) is
//! logged too and the cache is not reloaded, so the deletion's own notification removes it.

use std::collections::BTreeSet;

use rustworld_core::Ctx;
use rustworld_mesh::State;
use tracing::Level as LogLevel;

use crate::Cservice;
use crate::cache::{Key, Origin};
use crate::store::channels::{self, ChannelColumn};
use crate::store::users;

pub use crate::levels::Written;

impl Cservice {
    /// The row of `key` read back into the cache after X's own write ([`Origin::Own`]).
    async fn reload_own(&mut self, ctx: &Ctx, net: &State, key: Key) {
        let keys: BTreeSet<Key> = std::iter::once(key).collect();
        self.reload_with(ctx, net, keys, Origin::Own).await;
    }

    /// The pool, or `None` (logged at ERROR) when there is no database.
    fn write_pool(&self, ctx: &Ctx, what: &str) -> Option<sqlx::PgPool> {
        let pool = self.store.as_ref().map(|s| s.pool().clone());
        if pool.is_none() {
            ctx.log_event(LogLevel::ERROR, None, &format!("{what}: no database"));
        }
        pool
    }

    /// The end of a write of `what` to the row of `key`: `Ok(true)` reloads the row; `Ok(false)` (no row) and an error
    /// are logged at ERROR and leave the cache.
    async fn written(
        &mut self,
        ctx: &Ctx,
        net: &State,
        key: Key,
        what: &str,
        result: Result<bool, sqlx::Error>,
    ) -> Written {
        match result {
            Ok(true) => {
                self.reload_own(ctx, net, key).await;
                Written::Done(true)
            }
            Ok(false) => {
                ctx.log_event(LogLevel::ERROR, None, &format!("{what}: no such row"));
                Written::Done(false)
            }
            Err(e) => {
                ctx.log_event(LogLevel::ERROR, None, &format!("{what}: {e}"));
                Written::Failed
            }
        }
    }

    /// User `user_id`'s flags `(flags | set) & ~clear` ([`users::update_flags`]) by `by` (the sender's
    /// `nick!ident@host`), then the cache.
    pub async fn write_user_flags(
        &mut self,
        ctx: &Ctx,
        net: &State,
        user_id: i32,
        set: u32,
        clear: u32,
        by: &str,
    ) -> Written {
        let what = format!("writing the flags of user {user_id}");
        let Some(pool) = self.write_pool(ctx, &what) else {
            return Written::Failed;
        };
        let result = users::update_flags(&pool, user_id, set, clear, by)
            .await
            .map(|f| f.is_some());
        self.written(ctx, net, Key::User(user_id), &what, result)
            .await
    }

    /// User `user_id`'s `language_id` ([`users::set_language`]), then the cache.
    pub async fn write_user_language(
        &mut self,
        ctx: &Ctx,
        net: &State,
        user_id: i32,
        language_id: i32,
        by: &str,
    ) -> Written {
        let what = format!("writing the language_id of user {user_id}");
        let Some(pool) = self.write_pool(ctx, &what) else {
            return Written::Failed;
        };
        let result = users::set_language(&pool, user_id, language_id, by).await;
        self.written(ctx, net, Key::User(user_id), &what, result)
            .await
    }

    /// User `user_id`'s `maxlogins` ([`users::set_maxlogins`]), then the cache.
    pub async fn write_user_maxlogins(
        &mut self,
        ctx: &Ctx,
        net: &State,
        user_id: i32,
        n: i32,
        by: &str,
    ) -> Written {
        let what = format!("writing the maxlogins of user {user_id}");
        let Some(pool) = self.write_pool(ctx, &what) else {
            return Written::Failed;
        };
        let result = users::set_maxlogins(&pool, user_id, n, by).await;
        self.written(ctx, net, Key::User(user_id), &what, result)
            .await
    }

    /// User `user_id`'s `totp_key` ([`users::set_totp_key`]), then the cache. The key is never logged.
    pub async fn write_user_totp_key(
        &mut self,
        ctx: &Ctx,
        net: &State,
        user_id: i32,
        key: &str,
        by: &str,
    ) -> Written {
        let what = format!("writing the totp_key of user {user_id}");
        let Some(pool) = self.write_pool(ctx, &what) else {
            return Written::Failed;
        };
        let result = users::set_totp_key(&pool, user_id, key, by).await;
        self.written(ctx, net, Key::User(user_id), &what, result)
            .await
    }

    /// Channel `channel_id`'s flags `(flags | set) & ~clear` ([`channels::update_flags`]), then the cache.
    pub async fn write_channel_flags(
        &mut self,
        ctx: &Ctx,
        net: &State,
        channel_id: i32,
        set: u32,
        clear: u32,
    ) -> Written {
        let what = format!("writing the flags of channel {channel_id}");
        let Some(pool) = self.write_pool(ctx, &what) else {
            return Written::Failed;
        };
        let result = channels::update_flags(&pool, channel_id, set, clear)
            .await
            .map(|f| f.is_some());
        self.written(ctx, net, Key::Channel(channel_id), &what, result)
            .await
    }

    /// Channel `channel_id`'s `column` ([`channels::set_column`]), then the cache.
    pub async fn write_channel_column(
        &mut self,
        ctx: &Ctx,
        net: &State,
        channel_id: i32,
        column: ChannelColumn<'_>,
    ) -> Written {
        let what = format!("writing the {} of channel {channel_id}", column.name());
        let Some(pool) = self.write_pool(ctx, &what) else {
            return Written::Failed;
        };
        let result = channels::set_column(&pool, channel_id, column).await;
        self.written(ctx, net, Key::Channel(channel_id), &what, result)
            .await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
