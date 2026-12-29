//! The writes of the login chain and the account commands, column by column.
//!
//! GNUWorld's `sqlUser::commit` (sqlUser.cc 149-174) writes the whole row back, `F_LOGGEDIN` (0x02) in `flags`
//! included, which cservice-api reads as a channel limit tier (db/queries/user.sql `GetUserChannelLimit`). These
//! writes change only the columns the command changes, and never write 0x02 (specs/cservice-deviations.md R7). Times
//! are the database's (`date_part('epoch', CURRENT_TIMESTAMP)::int`, as GNUWorld's queries). Every value is a bind
//! parameter, so nothing needs GNUWorld's `escapeSQLChars`.

use sqlx::PgPool;

use crate::cache::records::user_flags;

/// The database's time, as GNUWorld writes it.
const NOW: &str = "date_part('epoch', CURRENT_TIMESTAMP)::int";

/// The SCRAM record written at a login (cservice.cc 7141-7158): `scram_record`, `last_updated` and
/// `last_updated_by` of user `id`.
pub async fn set_scram_record(
    pool: &PgPool,
    id: i32,
    record: &str,
    by: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "UPDATE users SET scram_record = $1, last_updated = {NOW}, last_updated_by = $2 WHERE id = $3"
    ))
    .bind(record)
    .bind(by)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// NEWPASS's write (NEWPASSCommand.cc 128-150): `password`, the SCRAM record when there is a new one,
/// `last_updated` and `last_updated_by`.
pub async fn set_password(
    pool: &PgPool,
    id: i32,
    password: &str,
    scram_record: Option<&str>,
    by: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "UPDATE users SET password = $1, scram_record = COALESCE($2, scram_record), last_updated = {NOW}, \
         last_updated_by = $3 WHERE id = $4"
    ))
    .bind(password)
    .bind(scram_record)
    .bind(by)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// SUSPENDME's write (SUSPENDMECommand.cc 69-70): `flags` (without `F_LOGGEDIN`), `last_updated` and
/// `last_updated_by`.
pub async fn set_flags(pool: &PgPool, id: i32, flags: u32, by: &str) -> Result<(), sqlx::Error> {
    let flags = i32::try_from(flags & !user_flags::F_LOGGEDIN).unwrap_or(i32::MAX);
    sqlx::query(&format!(
        "UPDATE users SET flags = $1, last_updated = {NOW}, last_updated_by = $2 WHERE id = $3"
    ))
    .bind(flags)
    .bind(by)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// SET's flag write (V1; `sqlUser::commit`, sqlUser.cc 150-175, of the record with its flags changed): `flags =
/// (flags | set) & ~clear` in the database, so a bit the web changed since the cache read the row is kept, with
/// `F_LOGGEDIN` taken out of both masks (never written, R7); `last_updated` and `last_updated_by`. The flags written,
/// or `None` when the row is gone.
pub async fn update_flags(
    pool: &PgPool,
    id: i32,
    set: u32,
    clear: u32,
    by: &str,
) -> Result<Option<u32>, sqlx::Error> {
    let set = set & !user_flags::F_LOGGEDIN;
    let clear = clear & !user_flags::F_LOGGEDIN;
    let flags: Option<i32> = sqlx::query_scalar(&format!(
        "UPDATE users SET flags = (flags | $1) & ~$2, last_updated = {NOW}, last_updated_by = $3 WHERE id = $4 \
         RETURNING flags"
    ))
    // The column is an INT4: the `unsigned int` flags converted as C converts them, and back.
    .bind(set as i32)
    .bind(clear as i32)
    .bind(by)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(flags.map(|f| f as u32))
}

/// The UPDATE of one column of a user (`$1`) with `last_updated` and `last_updated_by` (`$2`), for id `$3`.
fn column_update(column: &str) -> String {
    format!(
        "UPDATE users SET {column} = $1, last_updated = {NOW}, last_updated_by = $2 WHERE id = $3"
    )
}

/// SET LANG's write (SETCommand.cc 331-347): `language_id`; whether the row was there.
pub async fn set_language(
    pool: &PgPool,
    id: i32,
    language_id: i32,
    by: &str,
) -> Result<bool, sqlx::Error> {
    let sql = column_update("language_id");
    let done = sqlx::query(&sql)
        .bind(language_id)
        .bind(by)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// SET MAXLOGINS' write (SETCommand.cc 315-329): `maxlogins`; whether the row was there.
pub async fn set_maxlogins(pool: &PgPool, id: i32, n: i32, by: &str) -> Result<bool, sqlx::Error> {
    let sql = column_update("maxlogins");
    let done = sqlx::query(&sql)
        .bind(n)
        .bind(by)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// SET TOTP ON's write (SETCommand.cc 375-376): `totp_key`; whether the row was there.
pub async fn set_totp_key(
    pool: &PgPool,
    id: i32,
    key: &str,
    by: &str,
) -> Result<bool, sqlx::Error> {
    let sql = column_update("totp_key");
    let done = sqlx::query(&sql)
        .bind(key)
        .bind(by)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// A `user_sec_history` row (`InsertUserHistory`, cservice.cc 9053-9075).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecHistory<'a> {
    /// The user's id.
    pub user_id: i32,
    /// The user's name.
    pub user_name: &'a str,
    /// The command, upper case (`string_upper`, 9064).
    pub command: &'a str,
    /// The client's numeric IP (`GetNumericIP()`, 9065).
    pub ip: &'a str,
    /// The client's `nick!ident@host` with its real host (`getRealNickUserHost()`, 9066).
    pub hostmask: &'a str,
    /// The client's ident (`getUserName()`, 9067).
    pub ident: &'a str,
}

/// `InsertUserHistory` (cservice.cc 9053-9075).
pub async fn insert_sec_history(pool: &PgPool, row: &SecHistory<'_>) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "INSERT INTO user_sec_history (user_id, user_name, command, ip, hostmask, ident, timestamp) \
         VALUES ($1, $2, $3, $4, $5, $6, {NOW})"
    ))
    .bind(row.user_id)
    .bind(row.user_name)
    .bind(row.command.to_ascii_uppercase())
    .bind(row.ip)
    .bind(row.hostmask)
    .bind(row.ident)
    .execute(pool)
    .await?;
    Ok(())
}

/// `doCommonAuth`'s `users_lastseen` (cservice.cc 8411-8432; `setLastSeen`, sqlUser.h 144-150, and
/// `commitLastSeen`, sqlUser.cc 177-196): a row made when there is none, then `last_seen`, `last_hostmask`,
/// `last_ip` and `last_updated` set.
pub async fn login_lastseen(
    pool: &PgPool,
    user_id: i32,
    last_seen: i64,
    hostmask: &str,
    ip: &str,
) -> Result<(), sqlx::Error> {
    let exists = sqlx::query_scalar::<_, Option<i32>>(
        "SELECT last_seen FROM users_lastseen WHERE user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?
    .is_some();
    if !exists {
        sqlx::query(&format!(
            "INSERT INTO users_lastseen (user_id, last_seen, last_updated) VALUES ($1, {NOW}, {NOW})"
        ))
        .bind(user_id)
        .execute(pool)
        .await?;
    }
    sqlx::query(&format!(
        "UPDATE users_lastseen SET last_seen = $1, last_hostmask = $2, last_ip = $3, last_updated = {NOW} \
         WHERE user_id = $4"
    ))
    .bind(i32::try_from(last_seen).unwrap_or(i32::MAX))
    .bind(hostmask)
    .bind(ip)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// `sqlUser::writeEvent` (sqlUser.cc 286-301): a `userlog` row, its message `<message> (By <by>)`.
pub async fn insert_userlog(
    pool: &PgPool,
    user_id: i32,
    event: i32,
    message: &str,
    by: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "INSERT INTO userlog (ts, user_id, event, message, last_updated) VALUES ({NOW}, $1, $2, $3, {NOW})"
    ))
    .bind(user_id)
    .bind(event)
    .bind(format!("{message} (By {by})"))
    .execute(pool)
    .await?;
    Ok(())
}

/// The saved notices of user `user_id`, oldest first (cservice.cc 8796-8807), as bytes decoded as the texts are.
pub async fn notices(pool: &PgPool, user_id: i32) -> Result<Vec<String>, sqlx::Error> {
    let rows: Vec<(Option<Vec<u8>>,)> = sqlx::query_as(
        "SELECT convert_to(message, current_setting('server_encoding')) FROM notices WHERE user_id = $1 \
         ORDER BY last_updated ASC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(m,)| crate::store::texts::decode(&m.unwrap_or_default()))
        .collect())
}

/// Deletes the saved notices of user `user_id` (cservice.cc 8811-8815).
pub async fn delete_notices(pool: &PgPool, user_id: i32) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM notices WHERE user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// `NoteAllAuthedClients`' offline branch (cservice.cc 6603-6621) for user `user_id`: its oldest saved notices (every
/// one with the lowest `last_updated`) deleted when it has `max_notes` or more, then `message` saved with the database's
/// time. GNUWorld runs the two statements on their own, and its DELETE matches the oldest time of this user in every
/// user's notices (specs/cservice-deviations.md U7); here they run in one transaction and the DELETE is this user's.
pub async fn save_notice(
    pool: &PgPool,
    user_id: i32,
    message: &str,
    max_notes: u32,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "DELETE FROM notices WHERE user_id = $1 AND last_updated IN (SELECT MIN(last_updated) FROM notices \
         WHERE user_id = $1 HAVING count(last_updated) >= $2)",
    )
    .bind(user_id)
    .bind(i64::from(max_notes))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&format!(
        "INSERT INTO notices (user_id, message, last_updated) VALUES ($1, $2, {NOW})"
    ))
    .bind(user_id)
    .bind(message)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Whether an existing user has `email`, compared lower case on both sides (HELLOCommand.cc 137-145; GNUWorld
/// lowers only the column, R12).
pub async fn email_used(pool: &PgPool, email: &str) -> Result<bool, sqlx::Error> {
    Ok(
        sqlx::query_scalar::<_, i32>("SELECT id FROM users WHERE lower(email) = lower($1) LIMIT 1")
            .bind(email)
            .fetch_optional(pool)
            .await?
            .is_some(),
    )
}

/// The columns of a user HELLO makes (`sqlUser::Insert`, sqlUser.cc 328-350).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewUser<'a> {
    /// `user_name`.
    pub user_name: &'a str,
    /// `password`, the stored form.
    pub password: &'a str,
    /// `last_updated_by`.
    pub last_updated_by: &'a str,
    /// `email`.
    pub email: &'a str,
    /// `scram_record`.
    pub scram_record: &'a str,
}

/// `sqlUser::Insert` (sqlUser.cc 328-350): `language_id` 1, `flags` 0, `last_updated` and `signup_ts` now,
/// `post_forms` five days from now; the new row's id.
pub async fn insert_user(pool: &PgPool, user: &NewUser<'_>) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "INSERT INTO users (user_name, password, language_id, flags, last_updated_by, last_updated, post_forms, \
         signup_ts, email, scram_record) VALUES ($1, $2, 1, 0, $3, {NOW}, ({NOW} + {}), {NOW}, $4, $5) RETURNING id",
        crate::commands::account::POST_FORMS_AFTER
    ))
    .bind(user.user_name)
    .bind(user.password)
    .bind(user.last_updated_by)
    .bind(user.email)
    .bind(user.scram_record)
    .fetch_one(pool)
    .await
}
