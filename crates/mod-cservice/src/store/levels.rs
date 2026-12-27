//! The writes of `levels` rows, as GNUWorld makes them: ADDUSER's INSERT (ADDUSERCommand.cc 52-53, 163-169),
//! REMUSER's DELETE (REMUSERCommand.cc 56, 159-162) and `sqlLevel::commit` (sqlLevel.cc 109-132), which writes every
//! column of the record back. Every value is a bind parameter, so nothing needs GNUWorld's `escapeSQLChars`.
//!
//! Each returns whether a row was written. GNUWorld's `Exec` succeeds on an UPDATE or DELETE that matches no row; the
//! commands read only the error, as GNUWorld does. The cache follows each write ([`crate::levels`]).

use sqlx::PgPool;

use crate::cache::records::Level;

/// The flags as the `INT2` column takes them: GNUWorld writes its `unsigned short` (`unsigned int` for a level) as a
/// decimal, which PostgreSQL narrows.
fn flags(level: &Level) -> i32 {
    level.flags as i32
}

/// ADDUSER's INSERT (ADDUSERCommand.cc 163-169): `channel_id`, `user_id`, `access`, `flags`, `added`, `added_by`,
/// `last_modif`, `last_modif_by` and `last_updated` of `level` (ADDUSER gives `added`, `last_modif` and `last_updated`
/// the same `currentTime()`).
pub async fn insert_level(pool: &PgPool, level: &Level) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "INSERT INTO levels (channel_id, user_id, access, flags, added, added_by, last_modif, last_modif_by, \
         last_updated) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(level.channel_id)
    .bind(level.user_id)
    .bind(level.access)
    .bind(flags(level))
    .bind(time(level.added))
    .bind(&level.added_by)
    .bind(time(level.last_modif))
    .bind(&level.last_modif_by)
    .bind(time(level.last_updated))
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// REMUSER's DELETE (REMUSERCommand.cc 159-160) of the level of user `user_id` on channel `channel_id`.
pub async fn delete_level(
    pool: &PgPool,
    channel_id: i32,
    user_id: i32,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query("DELETE FROM levels WHERE channel_id = $1 AND user_id = $2")
        .bind(channel_id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// `sqlLevel::commit` (sqlLevel.cc 109-132): `flags`, `access`, `suspend_expires`, `suspend_level`, `suspend_by`,
/// `suspend_reason`, `added`, `added_by`, `last_modif` and `last_modif_by` of `level`, and `last_updated` the
/// database's time, on the row of its `(channel_id, user_id)`.
pub async fn commit_level(pool: &PgPool, level: &Level) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE levels SET flags = $1, access = $2, suspend_expires = $3, suspend_level = $4, suspend_by = $5, \
         suspend_reason = $6, added = $7, added_by = $8, last_modif = $9, last_modif_by = $10, \
         last_updated = date_part('epoch', CURRENT_TIMESTAMP)::int WHERE channel_id = $11 AND user_id = $12",
    )
    .bind(flags(level))
    .bind(level.access)
    .bind(time(level.suspend_expires))
    .bind(level.suspend_level)
    .bind(&level.suspend_by)
    .bind(&level.suspend_reason)
    .bind(time(level.added))
    .bind(&level.added_by)
    .bind(time(level.last_modif))
    .bind(&level.last_modif_by)
    .bind(level.channel_id)
    .bind(level.user_id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// A time as the `INT4` columns hold it (GNUWorld writes its `time_t` as a decimal).
fn time(t: i64) -> i32 {
    i32::try_from(t).unwrap_or(if t < 0 { i32::MIN } else { i32::MAX })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
