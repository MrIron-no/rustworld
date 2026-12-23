//! The writes of channel rows, column by column, as the user writes are ([`super::users`]): GNUWorld's
//! `sqlChannel::commit` (sqlChannel.cc 252-292) writes the whole row back; these change only the columns the act
//! changes, with `last_updated` the database's time as `commit` sets it.

use sqlx::PgPool;

/// Clears the bits `mask` of channel `id`'s flags in the row (the idle part's AUTOJOIN, cservice.cc 2470-2472) and
/// sets `last_updated`: `flags & ~mask` in the database, so a change the web made since the cache read the row is
/// kept. The flags written, or `None` when the row is gone.
pub async fn clear_flags(pool: &PgPool, id: i32, mask: u32) -> Result<Option<u32>, sqlx::Error> {
    let flags: Option<i32> = sqlx::query_scalar(
        "UPDATE channels SET flags = flags & ~$1, last_updated = date_part('epoch', CURRENT_TIMESTAMP)::int \
         WHERE id = $2 RETURNING flags",
    )
    // The column is an INT4: the `unsigned int` flags converted as C converts them, and back.
    .bind(mask as i32)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(flags.map(|f| f as u32))
}
