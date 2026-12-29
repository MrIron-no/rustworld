//! The writes of channel rows, column by column, as the user writes are ([`super::users`]): GNUWorld's
//! `sqlChannel::commit` (sqlChannel.cc 252-292) writes the whole row back; these change only the columns the act
//! changes, with `last_updated` the database's time as `commit` sets it.

use sqlx::PgPool;

/// The database's time, as `commit` sets `last_updated`.
const NOW: &str = "date_part('epoch', CURRENT_TIMESTAMP)::int";

/// Sets the bits `set` and clears the bits `clear` of channel `id`'s flags in the row (SET's flag options, V1) and
/// sets `last_updated`: `(flags | set) & ~clear` in the database, so a change the web made since the cache read the
/// row is kept. The flags written, or `None` when the row is gone.
pub async fn update_flags(
    pool: &PgPool,
    id: i32,
    set: u32,
    clear: u32,
) -> Result<Option<u32>, sqlx::Error> {
    let flags: Option<i32> = sqlx::query_scalar(&format!(
        "UPDATE channels SET flags = (flags | $1) & ~$2, last_updated = {NOW} WHERE id = $3 RETURNING flags"
    ))
    // The column is an INT4: the `unsigned int` flags converted as C converts them, and back.
    .bind(set as i32)
    .bind(clear as i32)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(flags.map(|f| f as u32))
}

/// Clears the bits `mask` of channel `id`'s flags in the row (the idle part's AUTOJOIN, cservice.cc 2470-2472), as
/// [`update_flags`] does.
pub async fn clear_flags(pool: &PgPool, id: i32, mask: u32) -> Result<Option<u32>, sqlx::Error> {
    update_flags(pool, id, 0, mask).await
}

/// A column SET writes on its own, with its value (V1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelColumn<'a> {
    /// `description` (SET DESCRIPTION, SETCommand.cc 1459-1496).
    Description(&'a str),
    /// `url` (SET URL, 1498-1535).
    Url(&'a str),
    /// `comment` (SET COMMENT, 1632-1659).
    Comment(&'a str),
    /// `channel_mode` (SET MODE, 1602-1630).
    ChannelMode(&'a str),
    /// `userflags`, an INT2 (SET USERFLAGS, 1373-1429).
    Userflags(i16),
}

impl ChannelColumn<'_> {
    /// The column's name.
    pub fn name(&self) -> &'static str {
        match self {
            ChannelColumn::Description(_) => "description",
            ChannelColumn::Url(_) => "url",
            ChannelColumn::Comment(_) => "comment",
            ChannelColumn::ChannelMode(_) => "channel_mode",
            ChannelColumn::Userflags(_) => "userflags",
        }
    }
}

/// Writes `column` of channel `id` with `last_updated`; whether the row was there.
pub async fn set_column(
    pool: &PgPool,
    id: i32,
    column: ChannelColumn<'_>,
) -> Result<bool, sqlx::Error> {
    let sql = format!(
        "UPDATE channels SET {} = $1, last_updated = {NOW} WHERE id = $2",
        column.name()
    );
    let query = sqlx::query(&sql);
    let query = match column {
        ChannelColumn::Description(v)
        | ChannelColumn::Url(v)
        | ChannelColumn::Comment(v)
        | ChannelColumn::ChannelMode(v) => query.bind(v),
        ChannelColumn::Userflags(v) => query.bind(v),
    };
    Ok(query.bind(id).execute(pool).await?.rows_affected() > 0)
}
