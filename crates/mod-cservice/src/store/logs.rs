//! The log tables and the on-demand reads of phase 4: `adminlog` (cservice.cc 866-880), `channellog`
//! (`writeChannelLog` 5888-5906, `getLastChannelEvent` 5911-5935), `userlog` (`sqlUser::getLastEvent`, sqlUser.cc
//! 302-322, and INFO's admin comments, CHANINFOCommand.cc 304-317), `users_lastseen` (`getLastSeen`,
//! `getLastHostMask`, `getLastIP`, sqlUser.cc 220-285), a channel row by name whether registered or not
//! (`sqlChannel::loadData`, sqlChannel.cc 118-153) and `get_linked_users` (CHANINFOCommand.cc 412-455).
//!
//! Every value is a bind parameter; texts are read as the database's bytes and decoded as the texts are
//! ([`crate::store::texts::decode`]).

use sqlx::PgPool;

use crate::store::texts::decode;

/// `adminlog.args` and `adminlog.issue_by` are `VARCHAR(255)` (doc/cservice.sql 788-790).
pub const ADMINLOG_ROOM: usize = 255;

/// `text` cut to at most `room` bytes at a character boundary (S6: GNUWorld's INSERT of a longer value fails and the
/// row is lost).
pub fn cut_to(text: &str, room: usize) -> &str {
    crate::auth::common::cut(text, room)
}

/// A `users_lastseen` row as read: `last_seen`, and the bytes of `last_hostmask` and `last_ip`.
type LastSeenRow = (Option<i32>, Option<Vec<u8>>, Option<Vec<u8>>);

/// A bytes column decoded, NULL as empty.
fn text(v: Option<Vec<u8>>) -> String {
    v.map(|b| decode(&b)).unwrap_or_default()
}

/// The `adminlog` row of a command (cservice.cc 866-880): the user, the command, its arguments, the database time
/// and the real `nick!ident@host`; the arguments and the mask cut to 255 bytes (S6).
pub async fn insert_adminlog(
    pool: &PgPool,
    user_id: i32,
    cmd: &str,
    args: &str,
    ts: i64,
    issue_by: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO adminlog (user_id, cmd, args, timestamp, issue_by) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(user_id)
    .bind(cmd)
    .bind(cut_to(args, ADMINLOG_ROOM))
    .bind(i32::try_from(ts).unwrap_or(i32::MAX))
    .bind(cut_to(issue_by, ADMINLOG_ROOM))
    .execute(pool)
    .await?;
    Ok(())
}

/// A `channellog` row (`writeChannelLog`, cservice.cc 5888-5906): `ts` and `last_updated` the database time.
pub async fn insert_channellog(
    pool: &PgPool,
    ts: i64,
    channel_id: i32,
    event: i32,
    message: &str,
) -> Result<(), sqlx::Error> {
    let ts = i32::try_from(ts).unwrap_or(i32::MAX);
    sqlx::query(
        "INSERT INTO channellog (ts, channelid, event, message, last_updated) VALUES ($1, $2, $3, $4, $1)",
    )
    .bind(ts)
    .bind(channel_id)
    .bind(i16::try_from(event).unwrap_or(i16::MAX))
    .bind(message)
    .execute(pool)
    .await?;
    Ok(())
}

/// The latest `channellog` event `event` of channel `channel_id` at or before `ts`: its time and message
/// (`getLastChannelEvent`'s query, cservice.cc 5922-5924; CHANINFO's suspension query, CHANINFOCommand.cc 694-697).
pub async fn last_channel_event(
    pool: &PgPool,
    channel_id: i32,
    event: i32,
    ts: i64,
) -> Result<Option<(i64, String)>, sqlx::Error> {
    let row: Option<(Option<i32>, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT ts, convert_to(message, current_setting('server_encoding')) FROM channellog \
         WHERE channelid = $1 AND event = $2 AND ts <= $3 ORDER BY ts DESC LIMIT 1",
    )
    .bind(channel_id)
    .bind(i16::try_from(event).unwrap_or(i16::MAX))
    .bind(i32::try_from(ts).unwrap_or(i32::MAX))
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(ts, m)| (i64::from(ts.unwrap_or(0)), text(m))))
}

/// `sqlUser::getLastEvent(eventType, eventTime)` (sqlUser.cc 302-322): the message and time of user `user_id`'s
/// latest `userlog` event `event`.
pub async fn user_last_event(
    pool: &PgPool,
    user_id: i32,
    event: i32,
) -> Result<Option<(String, i64)>, sqlx::Error> {
    Ok(user_events(pool, user_id, event, 1)
        .await?
        .into_iter()
        .next())
}

/// The latest `limit` `userlog` events `event` of user `user_id`, newest first: message and time.
pub async fn user_events(
    pool: &PgPool,
    user_id: i32,
    event: i32,
    limit: i64,
) -> Result<Vec<(String, i64)>, sqlx::Error> {
    let rows: Vec<(Option<Vec<u8>>, Option<i32>)> = sqlx::query_as(
        "SELECT convert_to(message, current_setting('server_encoding')), ts FROM userlog \
         WHERE user_id = $1 AND event = $2 ORDER BY ts DESC LIMIT $3",
    )
    .bind(user_id)
    .bind(event)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(m, ts)| (text(m), i64::from(ts.unwrap_or(0))))
        .collect())
}

/// User `user_id`'s `users_lastseen` row: `last_seen` (0 without a row, as `getLastSeen` returns `false`),
/// `last_hostmask` and `last_ip` (empty without one).
pub async fn last_seen(pool: &PgPool, user_id: i32) -> Result<(i64, String, String), sqlx::Error> {
    let row: Option<LastSeenRow> = sqlx::query_as(
        "SELECT last_seen, convert_to(last_hostmask, current_setting('server_encoding')), \
         convert_to(last_ip, current_setting('server_encoding')) FROM users_lastseen WHERE user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map_or((0, String::new(), String::new()), |(s, h, i)| {
        (i64::from(s.unwrap_or(0)), text(h), text(i))
    }))
}

/// The channel row named `name` (`lower(name) = lower($1)`, sqlChannel.cc 135-136), registered or not: its id and
/// name; of several, the lowest id (GNUWorld takes the first the database returns).
pub async fn channel_by_name(
    pool: &PgPool,
    name: &str,
) -> Result<Option<(i32, String)>, sqlx::Error> {
    let row: Option<(i32, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT id, convert_to(name, current_setting('server_encoding')) FROM channels \
         WHERE lower(name) = lower($1) ORDER BY id LIMIT 1",
    )
    .bind(name)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id, n)| (id, text(n))))
}

/// Whether the function `get_linked_users` exists on the search path (INFO calls it at admin level 800 and over).
pub async fn has_linked_users(pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
         WHERE p.proname = 'get_linked_users' AND n.nspname = ANY (current_schemas(false)))",
    )
    .fetch_one(pool)
    .await
}

/// `SELECT * FROM get_linked_users(<id>)` (CHANINFOCommand.cc 412-420): the first row's count and user names, the
/// array as PostgreSQL writes it (`{a,b}`).
pub async fn linked_users(
    pool: &PgPool,
    user_id: i32,
) -> Result<Option<(i64, String)>, sqlx::Error> {
    let row: Option<(Option<i32>, Option<String>)> = sqlx::query_as(
        "SELECT total_usernames, all_usernames::text FROM get_linked_users($1) LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(n, names)| (i64::from(n.unwrap_or(0)), names.unwrap_or_default())))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
