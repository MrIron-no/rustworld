//! The read commands' queries that GNUWorld runs on the database rather than its cache: ACCESS's access list
//! (ACCESSCommand.cc 51-59, 214-227), CHANINFO's owners (CHANINFOCommand.cc 52-56, 677-695), STATUS' list of levels
//! (STATUSCommand.cc 269-275) and `STATUS *`'s counts (cservice.cc 6712-6766).
//!
//! Equal access levels come back ordered by user name (S11; GNUWorld's queries leave them unordered). A soft-deleted
//! level (`levels.deleted` 1) is left out of each, as the cache leaves it out (S1, the user's decision of 2026-12-23;
//! GNUWorld reads the column only in INFO's auto-invite query).

use sqlx::PgPool;

use crate::cache::records::level_flags;
use crate::store::texts::decode;

/// A bytes column decoded, NULL as empty.
fn text(v: Option<Vec<u8>>) -> String {
    v.map(|b| decode(&b)).unwrap_or_default()
}

/// A text column `c` of the query, as the database's bytes.
macro_rules! raw {
    ($c:literal) => {
        concat!("convert_to(", $c, ", current_setting('server_encoding'))")
    };
}

/// A row of ACCESS's query (ACCESSCommand.cc 51-55).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessRow {
    /// `channels.name`.
    pub channel: String,
    /// `users.user_name`.
    pub user_name: String,
    /// `levels.access`.
    pub access: i32,
    /// `levels.flags`.
    pub flags: u32,
    /// `users_lastseen.last_seen`.
    pub last_seen: i64,
    /// `levels.suspend_expires`.
    pub suspend_expires: i64,
    /// `levels.last_modif`.
    pub last_modif: i64,
    /// `levels.last_modif_by`.
    pub last_modif_by: String,
    /// `levels.suspend_level`.
    pub suspend_level: i32,
    /// `levels.suspend_reason`.
    pub suspend_reason: String,
}

/// The raw columns of an [`AccessRow`].
type AccessColumns = (
    Option<Vec<u8>>,
    Option<Vec<u8>>,
    Option<i32>,
    Option<i32>,
    Option<i32>,
    Option<i32>,
    Option<i32>,
    Option<Vec<u8>>,
    Option<i32>,
    Option<Vec<u8>>,
);

/// ACCESS's query (ACCESSCommand.cc 51-59, 214-227): the levels of channel `channel_id` whose user has a
/// `users_lastseen` row (an inner join: a user without one is left out, S10(c)) and that is not soft-deleted (S1),
/// `min` and `max` applied when not 0, highest first.
pub async fn access_rows(
    pool: &PgPool,
    channel_id: i32,
    min: u32,
    max: u32,
) -> Result<Vec<AccessRow>, sqlx::Error> {
    let mut sql = format!(
        "SELECT {}, {}, levels.access, levels.flags::int4, users_lastseen.last_seen, levels.suspend_expires, \
         levels.last_modif, {}, levels.suspend_level, {} \
         FROM levels, channels, users, users_lastseen \
         WHERE levels.channel_id = channels.id AND levels.user_id = users.id AND users.id = users_lastseen.user_id \
         AND levels.deleted IS DISTINCT FROM 1 ",
        raw!("channels.name"),
        raw!("users.user_name"),
        raw!("levels.last_modif_by"),
        raw!("levels.suspend_reason"),
    );
    if min > 0 {
        sql.push_str(&format!("AND levels.access >= {min} "));
    }
    if max > 0 {
        sql.push_str(&format!("AND levels.access <= {max} "));
    }
    sql.push_str("AND levels.channel_id = $1 ORDER BY levels.access DESC, users.user_name");
    let rows: Vec<AccessColumns> = sqlx::query_as(&sql)
        .bind(channel_id)
        .fetch_all(pool)
        .await?;
    let n = |v: Option<i32>| v.unwrap_or(0);
    Ok(rows
        .into_iter()
        .map(|r| AccessRow {
            channel: text(r.0),
            user_name: text(r.1),
            access: n(r.2),
            flags: n(r.3) as u32,
            last_seen: i64::from(n(r.4)),
            suspend_expires: i64::from(n(r.5)),
            last_modif: i64::from(n(r.6)),
            last_modif_by: text(r.7),
            suspend_level: n(r.8),
            suspend_reason: text(r.9),
        })
        .collect())
}

/// CHANINFO's owners (CHANINFOCommand.cc 52-56, 677-695): the users with access 500 on channel `channel_id` and a
/// `users_lastseen` row, not soft-deleted (S1), with their `last_seen`, by user name (S11).
pub async fn owners(pool: &PgPool, channel_id: i32) -> Result<Vec<(String, i64)>, sqlx::Error> {
    let rows: Vec<(Option<Vec<u8>>, Option<i32>)> = sqlx::query_as(concat!(
        "SELECT ",
        raw!("users.user_name"),
        ", users_lastseen.last_seen FROM levels, channels, users, users_lastseen \
         WHERE levels.channel_id = channels.id AND users.id = users_lastseen.user_id AND levels.access = 500 \
         AND levels.user_id = users.id AND levels.channel_id = $1 AND levels.deleted IS DISTINCT FROM 1 \
         ORDER BY users.user_name"
    ))
    .bind(channel_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(u, s)| (text(u), i64::from(s.unwrap_or(0))))
        .collect())
}

/// STATUS' list (STATUSCommand.cc 269-275): every user with a level on channel `channel_id`, not soft-deleted (S1),
/// and the access, highest first, equal ones by user name (S11).
pub async fn levels_by_access(
    pool: &PgPool,
    channel_id: i32,
) -> Result<Vec<(String, i32)>, sqlx::Error> {
    let rows: Vec<(Option<Vec<u8>>, Option<i32>)> = sqlx::query_as(concat!(
        "SELECT ",
        raw!("users.user_name"),
        ", levels.access FROM users, levels WHERE users.id = levels.user_id AND levels.channel_id = $1 \
         AND levels.deleted IS DISTINCT FROM 1 ORDER BY levels.access DESC, users.user_name"
    ))
    .bind(channel_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(u, a)| (text(u), a.unwrap_or(0)))
        .collect())
}

/// `STATUS *`'s counts (cservice.cc 6712-6766): users; users with TOTP; users with an IP restriction; rows of users
/// with TOTP joined to their restrictions (GNUWorld counts the joined rows, not the users); rows of users joined to
/// their fingerprints.
pub async fn coder_counts(pool: &PgPool) -> Result<[i64; 5], sqlx::Error> {
    let mut out = [0i64; 5];
    for (slot, sql) in out.iter_mut().zip([
        "SELECT COUNT(*) FROM users",
        "SELECT COUNT(*) FROM users WHERE flags & 1024 > 0",
        "SELECT COUNT(*) FROM (SELECT DISTINCT user_id FROM ip_restrict) AS temp",
        "SELECT COUNT(*) FROM users, ip_restrict WHERE flags & 1024 > 0 AND users.id = ip_restrict.user_id",
        "SELECT COUNT(*) FROM users, users_fingerprints WHERE users.id = users_fingerprints.user_id",
    ]) {
        *slot = sqlx::query_scalar(sql).fetch_one(pool).await?;
    }
    Ok(out)
}

/// INFO's auto-invite query (CHANINFOCommand.cc 191-199): whether user `user_id` has a level with AUTOINVITE that is
/// not soft-deleted (GNUWorld's one read of `levels.deleted`; its `deleted = 0`, so a NULL counts as deleted here).
pub async fn has_auto_invite(pool: &PgPool, user_id: i32) -> Result<bool, sqlx::Error> {
    let found: Option<i32> = sqlx::query_scalar(
        "SELECT channel_id FROM levels WHERE user_id = $1 AND flags & $2 > 0 AND deleted = 0 LIMIT 1",
    )
    .bind(user_id)
    .bind(i32::try_from(level_flags::F_AUTOINVITE).unwrap_or(0))
    .fetch_optional(pool)
    .await?;
    Ok(found.is_some())
}
