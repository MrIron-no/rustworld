//! Database migrations, applied with sqlx's migrator inside a per-owner PostgreSQL schema.
//!
//! sqlx records applied versions in a `_sqlx_migrations` table found through the
//! `search_path`. If two owners (the core and a module, or two modules) shared one such
//! table, their version numbers would collide. So each owner migrates into its own schema:
//! [`run`] creates the schema, points the `search_path` of one connection at it, and runs
//! the migrator there. Each schema then holds its own tables and its own `_sqlx_migrations`.
//! [`run`] reads the migrations from a directory at runtime; [`run_embedded`] takes migrations compiled into the
//! binary with `sqlx::migrate!`.
//!
//! Migration files must therefore not hard-code a schema: an unqualified `CREATE TABLE t`
//! lands in the owner's schema. Runtime queries, which run on connections with the default
//! `search_path`, must schema-qualify their tables (for example `ccontrol.opers`).

use std::path::Path;

use sqlx::migrate::Migrator;
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, PgPool, Postgres};

use crate::DbError;

/// The longest identifier PostgreSQL keeps without truncation (`NAMEDATALEN - 1`).
const MAX_SCHEMA_LEN: usize = 63;

/// Applies the migrations found in `dir` to `pool`, inside the schema `schema`, which is
/// created if missing. Already-applied migrations are skipped, so running twice is a no-op.
///
/// `schema` must match `^[a-z_][a-z0-9_]{0,62}$` and must not be `public`,
/// `information_schema` or start with `pg_`; anything else is rejected with
/// [`DbError::InvalidSchema`] before the database is touched.
///
/// The connection used is returned to the pool only after a successful run, with its
/// default `search_path` and no advisory locks. After an error, or if the returned future
/// is dropped before it completes, the connection is closed instead: sqlx's migrator holds
/// a session-level advisory lock while it works and does not release it on error, so
/// pooling that session would block every later migration run on the database.
pub async fn run(pool: &PgPool, dir: &Path, schema: &str) -> Result<(), DbError> {
    if !is_valid_schema(schema) {
        return Err(DbError::InvalidSchema(schema.to_string()));
    }
    // An owned `PathBuf` keeps the returned future `Send` (a borrowed `&Path` source does not,
    // because of how rustc infers lifetimes in async code), so callers can run this on a spawned task.
    let migrator = Migrator::new(dir.to_path_buf()).await?;
    tracing::info!(
        target: "rustworld::db",
        dir = %dir.display(),
        schema,
        migrations = migrator.iter().count(),
        "running migrations"
    );

    migrate_with(pool, &migrator, schema).await
}

/// Applies the migrations of `migrator` to `pool`, inside the schema `schema`, exactly like [`run`] (same schema rules,
/// `search_path` and lock handling). For migrations compiled into the binary with `sqlx::migrate!`, which a release
/// build finds without any source directory on disk.
pub async fn run_embedded(
    pool: &PgPool,
    migrator: &'static Migrator,
    schema: &str,
) -> Result<(), DbError> {
    if !is_valid_schema(schema) {
        return Err(DbError::InvalidSchema(schema.to_string()));
    }
    tracing::info!(
        target: "rustworld::db",
        schema,
        migrations = migrator.iter().count(),
        "running embedded migrations"
    );
    migrate_with(pool, migrator, schema).await
}

/// The shared part of [`run`] and [`run_embedded`]: one pooled session, cleaned or closed afterwards.
async fn migrate_with(pool: &PgPool, migrator: &Migrator, schema: &str) -> Result<(), DbError> {
    let mut session = MigrationSession::new(pool.acquire().await?);
    migrate_in_schema(session.conn(), migrator, schema).await?;
    session.release().await;
    Ok(())
}

async fn migrate_in_schema(
    conn: &mut PgConnection,
    migrator: &Migrator,
    schema: &str,
) -> Result<(), DbError> {
    // `schema` is validated above, so quoting it as an identifier is safe. Identifiers
    // cannot be bound as statement parameters.
    let created = sqlx::query(&format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\""))
        .execute(&mut *conn)
        .await;
    if let Err(err) = created
        && !is_concurrent_creation(&err)
    {
        return Err(err.into());
    }
    sqlx::query(&format!("SET search_path TO \"{schema}\""))
        .execute(&mut *conn)
        .await?;
    // `run_direct` takes the connection itself. sqlx provides it because `run(&mut PgConnection)`
    // makes the future non-`Send` ("implementation of `Acquire` is not general enough"). It is
    // `#[doc(hidden)]` in sqlx; the spawn test in `tests/db.rs` fails loudly if it ever changes.
    migrator.run_direct(&mut *conn).await?;
    Ok(())
}

/// Whether a failed `CREATE SCHEMA IF NOT EXISTS` lost a race with another session that
/// created the same schema. The `IF NOT EXISTS` check is not atomic with the insert into
/// the catalog, so the loser sees `duplicate_schema` (42P06) or a `unique_violation`
/// (23505) on the catalog index. Either way the schema now exists.
fn is_concurrent_creation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|db| db.code())
        .is_some_and(|code| code == "42P06" || code == "23505")
}

/// Holds the pooled connection used for a migration run for as long as its session may
/// differ from a fresh one (changed `search_path`, advisory locks, an aborted
/// transaction). [`release`] cleans the session and hands the connection back to the
/// pool; in every other case, including dropping the guard mid-await, the connection is
/// closed instead of being pooled and the pool opens a fresh one when needed.
///
/// [`release`]: MigrationSession::release
struct MigrationSession {
    conn: PoolConnection<Postgres>,
    clean: bool,
}

impl MigrationSession {
    fn new(conn: PoolConnection<Postgres>) -> Self {
        Self { conn, clean: false }
    }

    fn conn(&mut self) -> &mut PgConnection {
        &mut self.conn
    }

    /// Releases any advisory locks still held and restores the default `search_path`,
    /// then lets the connection return to the pool. If that fails, the pool closes the
    /// connection instead of reusing it.
    ///
    /// `DISCARD ALL` would reset more, but it also deallocates the server-side prepared
    /// statements that sqlx caches per connection, so later queries on the pooled
    /// connection would fail. These two statements undo exactly what a migration run
    /// leaves behind.
    async fn release(mut self) {
        match reset_session(&mut self.conn).await {
            Ok(_) => self.clean = true,
            Err(err) => tracing::warn!(
                target: "rustworld::db",
                error = %err,
                "could not reset the session after migrations; closing the connection"
            ),
        }
    }
}

/// Undoes what a migration run leaves on a connection. Two plain queries rather than one
/// multi-statement `raw_sql`, which makes the future non-`Send` for the same rustc reason as above.
async fn reset_session(conn: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_unlock_all()")
        .execute(&mut *conn)
        .await?;
    sqlx::query("RESET search_path").execute(&mut *conn).await?;
    Ok(())
}

impl Drop for MigrationSession {
    fn drop(&mut self) {
        if !self.clean {
            // The pool closes the connection in the background instead of reusing it.
            self.conn.close_on_drop();
        }
    }
}

/// Whether `name` matches `^[a-z_][a-z0-9_]{0,62}$` and is not reserved.
fn is_valid_schema(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    name.len() <= MAX_SCHEMA_LEN
        && (first.is_ascii_lowercase() || first == b'_')
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !is_reserved_schema(name)
}

/// Schemas a migration must never own: the default `public` schema, the SQL-standard
/// `information_schema`, and the `pg_` prefix PostgreSQL reserves for system schemas.
fn is_reserved_schema(name: &str) -> bool {
    name == "public" || name == "information_schema" || name.starts_with("pg_")
}

#[cfg(test)]
mod tests {
    use super::is_valid_schema;

    #[test]
    fn schema_names_follow_the_identifier_pattern() {
        let longest = "a".repeat(63);
        for ok in [
            "a",
            "_",
            "ccontrol",
            "rw_audit_2",
            "pg",
            "pgx",
            "_pg_x",
            "publics",
            &longest,
        ] {
            assert!(is_valid_schema(ok), "{ok:?}");
        }
        let too_long = "a".repeat(64);
        for bad in [
            "",
            "A",
            "1x",
            "a-b",
            "a;drop",
            "a b",
            "é",
            "a\"b",
            &too_long,
            "public",
            "information_schema",
            "pg_",
            "pg_catalog",
        ] {
            assert!(!is_valid_schema(bad), "{bad:?}");
        }
    }
}
