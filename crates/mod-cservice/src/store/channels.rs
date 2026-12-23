//! The writes of channel rows, column by column, as the user writes are ([`super::users`]): GNUWorld's
//! `sqlChannel::commit` (sqlChannel.cc 252-292) writes the whole row back; these change only the columns the act
//! changes, with `last_updated` the database's time as `commit` sets it.

use sqlx::PgPool;

/// The flags of channel `id` (the idle part's AUTOJOIN, cservice.cc 2470-2472): `flags` and `last_updated`.
pub async fn set_flags(pool: &PgPool, id: i32, flags: u32) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE channels SET flags = $1, last_updated = date_part('epoch', CURRENT_TIMESTAMP)::int WHERE id = $2",
    )
    // The column is an INT4: the `unsigned int` flags converted as C converts them back to `int`.
    .bind(flags as i32)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}
