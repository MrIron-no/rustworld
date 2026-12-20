//! The module's data layer: typed records for the tables in schema `dronescan`, and [`Store`], which reads and writes
//! them.
//!
//! # Cache
//!
//! The module handles its events one at a time on its own task, so the [`Store`] it owns keeps a plain in-memory
//! [`Snapshot`] of the tables read on hot paths (users and exceptional channels); no lock is needed. [`Store::open`]
//! loads it, [`Store::refresh`] reloads it (REHASH), and every write method changes the database first and the
//! snapshot only once the database accepted the change. The spam tables are cached too ([`spam`]): the spam engine
//! is built from them, and REHASH reloads them with the rest.
//!
//! # Conventions
//!
//! Timestamps are milliseconds since the unix epoch (`i64`), converted to and from `timestamptz` in SQL. Accounts are
//! stored ASCII-lowercase and channel names keyed by their RFC 1459 casefolded form, so lookups with any case find the
//! row.

// Column lists with every timestamp read as unix ms.
macro_rules! user_cols {
    () => {
        "id, account, account_id, access, (extract(epoch FROM last_seen) * 1000)::int8 AS last_seen, \
         (extract(epoch FROM created_at) * 1000)::int8 AS created_at, \
         (extract(epoch FROM updated_at) * 1000)::int8 AS updated_at, updated_by"
    };
}
macro_rules! channel_cols {
    () => {
        "id, name, name_key, added_by, (extract(epoch FROM added_at) * 1000)::int8 AS added_at"
    };
}
// The timestamptz for the unix ms bound as parameter `$n`.
macro_rules! ts {
    ($n:literal) => {
        concat!(
            "('epoch'::timestamptz + $",
            $n,
            "::int8 * interval '1 millisecond')"
        )
    };
}

mod channels;
pub mod limits;
mod pending;
pub mod spam;
mod spam_links;
mod spam_write;
pub mod spies;
mod users;

use std::collections::BTreeMap;

use rustworld_mesh::User;
use sqlx::PgPool;

pub use self::spam::SpamTables;
pub use self::spam_links::NewBinding;

/// Why a [`Store`] operation failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// A row with the same key already exists (a unique constraint refused the write).
    #[error("already exists: {0}")]
    Exists(String),
    /// A value is out of range or malformed (a CHECK constraint, or the store's own validation, refused it).
    #[error("invalid value: {0}")]
    Invalid(String),
    /// The row to change does not exist.
    #[error("not found")]
    NotFound,
    /// Any other database failure.
    #[error("database error: {0}")]
    Db(sqlx::Error),
}

impl From<sqlx::Error> for StoreError {
    /// Maps constraint violations by SQLSTATE: 23505 (unique) to `Exists`, 23514 (check) to `Invalid`, a missing row
    /// to `NotFound`.
    fn from(e: sqlx::Error) -> Self {
        if matches!(e, sqlx::Error::RowNotFound) {
            return StoreError::NotFound;
        }
        if let Some(db) = e.as_database_error() {
            match db.code().as_deref() {
                Some("23505") => return StoreError::Exists(db.message().to_owned()),
                Some("23514") => return StoreError::Invalid(db.message().to_owned()),
                _ => {}
            }
        }
        StoreError::Db(e)
    }
}

/// Shorthand for store results.
pub type Result<T, E = StoreError> = std::result::Result<T, E>;

/// A row of `dronescan.users`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct UserRecord {
    /// Row id.
    pub id: i32,
    /// Services account, lowercase.
    pub account: String,
    /// The account's ID the user is bound to.
    pub account_id: i64,
    /// Access level (300 reads, 750 writes, 1000 admin).
    pub access: i32,
    /// When the user last ran a command (unix ms).
    pub last_seen: Option<i64>,
    /// When the row was made (unix ms).
    pub created_at: i64,
    /// When the row last changed (unix ms).
    pub updated_at: i64,
    /// Who last changed it (`nick!ident@host`, or `bootstrap`).
    pub updated_by: Option<String>,
}

/// A row of `dronescan.import_pending`: a GNUWorld user `dronescan-import` brought without an account ID.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PendingRecord {
    /// Services account, lowercase.
    pub account: String,
    /// Access level, above zero.
    pub access: i32,
    /// When the user last ran a command in GNUWorld (unix ms), if ever.
    pub last_seen: Option<i64>,
    /// When GNUWorld made the user (unix ms; the import's time when GNUWorld never set it).
    pub created_at: i64,
    /// When GNUWorld last changed the user (unix ms; likewise).
    pub updated_at: i64,
    /// Who last changed it in GNUWorld.
    pub updated_by: Option<String>,
}

/// A row of `dronescan.exceptional_channels`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ExceptionalChannel {
    /// Row id.
    pub id: i32,
    /// The name as added.
    pub name: String,
    /// The casefolded name.
    pub name_key: String,
    /// Who added it.
    pub added_by: Option<String>,
    /// When (unix ms).
    pub added_at: i64,
}

/// A user to add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewUser {
    /// Services account, any case.
    pub account: String,
    /// The account's ID; must be above zero.
    pub account_id: i64,
    /// Access level, above zero.
    pub access: i32,
    /// Who adds it.
    pub by: String,
    /// When (unix ms).
    pub at: i64,
}

/// The cached tables.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// `dronescan.users`, by lowercase account.
    pub users: BTreeMap<String, UserRecord>,
    /// `dronescan.exceptional_channels`, by casefolded name.
    pub exceptional: BTreeMap<String, ExceptionalChannel>,
    /// The spam tables.
    pub spam: SpamTables,
}

impl Snapshot {
    /// The user whose services account is `account`, in any case. Says nothing about who holds the account: a client
    /// is a user only by [`Snapshot::user_of`].
    pub fn user(&self, account: &str) -> Option<&UserRecord> {
        self.users.get(&account_key(account))
    }

    /// The user `client` is: its services account names the row, and the account's ID is non-zero and the one
    /// stored. Anything else (no account, ID 0, another ID) is no user.
    pub fn user_of(&self, client: &User) -> Option<&UserRecord> {
        let user = self.user(client.account.as_deref()?)?;
        let id = i64::try_from(client.account_meta.id).ok()?;
        (id > 0 && id == user.account_id).then_some(user)
    }
}

/// The ASCII-lowercase form of an account, matching the table's `account = lower(account)` check.
fn account_key(account: &str) -> String {
    account.to_ascii_lowercase()
}

/// The module's tables, with the hot ones cached (see the module documentation).
pub struct Store {
    pool: PgPool,
    cache: Snapshot,
}

impl Store {
    /// A store on `pool` (migrated to schema `dronescan`), its cache loaded.
    pub async fn open(pool: PgPool) -> Result<Store> {
        let mut store = Store {
            pool,
            cache: Snapshot::default(),
        };
        store.refresh().await?;
        Ok(store)
    }

    /// Reads every cached table, in one read-only transaction so they agree.
    pub async fn load_all(&self) -> Result<Snapshot> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
        let users: Vec<UserRecord> =
            sqlx::query_as(concat!("SELECT ", user_cols!(), " FROM dronescan.users"))
                .fetch_all(&mut *tx)
                .await?;
        let exceptional: Vec<ExceptionalChannel> = sqlx::query_as(concat!(
            "SELECT ",
            channel_cols!(),
            " FROM dronescan.exceptional_channels"
        ))
        .fetch_all(&mut *tx)
        .await?;
        let spam = SpamTables::load(&mut tx).await?;
        tx.commit().await?;
        Ok(Snapshot {
            users: users.into_iter().map(|u| (u.account.clone(), u)).collect(),
            exceptional: exceptional
                .into_iter()
                .map(|c| (c.name_key.clone(), c))
                .collect(),
            spam,
        })
    }

    /// Replaces the cache with a fresh [`Store::load_all`]; on error the old cache stays.
    pub async fn refresh(&mut self) -> Result<()> {
        self.cache = self.load_all().await?;
        Ok(())
    }

    /// The cached tables.
    pub fn snapshot(&self) -> &Snapshot {
        &self.cache
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
