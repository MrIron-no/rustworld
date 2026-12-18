//! The module's data layer: typed records for the tables in schema `ccontrol`, and [`Store`], which reads and writes
//! them.
//!
//! # Cache
//!
//! The module handles its events one at a time on its own task, so the [`Store`] it owns keeps a plain in-memory
//! [`Snapshot`] of the tables read on hot paths (opers and their rights, command settings, settings, limit groups and
//! netblocks, NOMODE channels); no lock is needed. [`Store::open`] loads it, [`Store::refresh`] reloads it, and every
//! write method changes the database first and the snapshot only once the database accepted the change, so the two
//! never disagree. The other tables (G-lines, servers, the user record) are read from the database on demand.
//!
//! A write method updates the snapshot after its `await` on the database returns. If its future is dropped after
//! the database committed the change but before that point (for example because a caller wrapped it in a timeout),
//! the change is stored but the snapshot does not show it; [`Store::refresh`] brings the two back in line.
//!
//! # Conventions
//!
//! Timestamps are milliseconds since the unix epoch (`i64`), converted to and from `timestamptz` in SQL. Oper
//! accounts are stored ASCII-lowercase, server names ASCII-lowercase, command names ASCII-uppercase, and NOMODE channel
//! names casefolded under RFC 1459 rules, so lookups with any case find the row.

#[macro_use]
mod cols;
mod commands;
mod glines;
mod limits;
mod max_users;
mod nomode;
mod opers;
mod records;
mod servers;
mod settings;

use std::collections::BTreeMap;
use std::sync::Arc;

use rustworld_mesh::User;
use sqlx::PgPool;

pub use max_users::record_max_users;
pub use records::{
    CommandPatch, CommandSetting, GlineRecord, LimitGroup, MaxUsers, Netblock, NewGline,
    NewLimitGroup, NewOper, NomodeChannel, Oper, OperPatch, OperRight, Suspension, TrackedServer,
};
pub use settings::Settings;

use records::NetblockRow;
use settings::is_setting_key;

/// Why a [`Store`] operation failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// A row with the same key already exists (a unique constraint refused the write).
    #[error("already exists: {0}")]
    Exists(String),
    /// A value is out of range or malformed (a CHECK constraint, or the store's own validation, refused it).
    #[error("invalid value: {0}")]
    Invalid(String),
    /// The row to change, or a row it refers to, does not exist.
    #[error("not found")]
    NotFound,
    /// Any other database failure.
    #[error("database error: {0}")]
    Db(sqlx::Error),
}

impl From<sqlx::Error> for StoreError {
    /// Maps constraint violations to the variants above by SQLSTATE: 23505 (unique) to `Exists`, 23514 (check) to
    /// `Invalid`, 23503 (foreign key) and a missing row to `NotFound`.
    fn from(e: sqlx::Error) -> Self {
        if matches!(e, sqlx::Error::RowNotFound) {
            return StoreError::NotFound;
        }
        if let Some(db) = e.as_database_error() {
            match db.code().as_deref() {
                Some("23505") => return StoreError::Exists(db.message().to_owned()),
                Some("23514") => return StoreError::Invalid(db.message().to_owned()),
                Some("23503") => return StoreError::NotFound,
                _ => {}
            }
        }
        StoreError::Db(e)
    }
}

/// Shorthand for store results.
pub type Result<T, E = StoreError> = std::result::Result<T, E>;

/// The cached tables. Opers are keyed by account, rights by oper id and command, commands by name, limit groups by
/// id, NOMODE channels by casefolded name; netblocks are ordered longest prefix first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// `ccontrol.opers`, by lowercase account.
    pub opers: BTreeMap<String, Oper>,
    /// `ccontrol.oper_rights`, by oper id, then uppercase command name.
    pub rights: BTreeMap<i32, BTreeMap<String, OperRight>>,
    /// `ccontrol.commands`, by uppercase command name.
    pub commands: BTreeMap<String, CommandSetting>,
    /// `ccontrol.settings`, parsed.
    pub settings: Settings,
    /// `ccontrol.limit_groups`, by id.
    pub limit_groups: BTreeMap<i32, LimitGroup>,
    /// `ccontrol.limit_netblocks`, longest prefix first, then by address.
    pub netblocks: Vec<Netblock>,
    /// `ccontrol.nomode_channels`, by casefolded name.
    pub nomode: BTreeMap<String, NomodeChannel>,
}

impl Snapshot {
    /// The oper whose services account is `account`, compared with the same normalisation as every write. Says
    /// nothing about who holds the account: a user is an oper only by [`Snapshot::identify`].
    pub fn oper(&self, account: &str) -> Option<&Oper> {
        self.opers.get(&account_key(account))
    }

    /// Who `user` is to the oper table, by their services account and its ID (ircu2's `acc_id`): the oper only when
    /// the account's ID is non-zero and is the one stored with the oper, so a re-registered account of the same name
    /// is no oper. An oper with no ID stored (imported, or from before IDs were kept) is nobody's until re-added.
    pub fn identify(&self, user: &User) -> Identity<'_> {
        let Some(oper) = user.account.as_deref().and_then(|a| self.oper(a)) else {
            return Identity::NoOper;
        };
        let Ok(id) = i64::try_from(user.account_meta.id) else {
            return Identity::OtherAccountId(oper);
        };
        match oper.account_id {
            _ if id == 0 => Identity::NoAccountId(oper),
            None => Identity::NotBound(oper),
            Some(stored) if stored != id => Identity::OtherAccountId(oper),
            Some(_) => Identity::Oper(oper),
        }
    }

    /// The oper `user` is, if [`Snapshot::identify`] says so.
    pub fn oper_of(&self, user: &User) -> Option<&Oper> {
        match self.identify(user) {
            Identity::Oper(oper) => Some(oper),
            _ => None,
        }
    }
}

/// What [`Snapshot::identify`] makes of a user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Identity<'a> {
    /// The user is this oper: the account's ID is the one stored.
    Oper(&'a Oper),
    /// No services account, or one that names no oper.
    NoOper,
    /// The account names this oper, but carries no ID to check: not the oper.
    NoAccountId(&'a Oper),
    /// The account names this oper, but its ID is not the one stored (a re-registered account): not the oper.
    OtherAccountId(&'a Oper),
    /// The account names this oper, which has no account ID stored: not the oper (re-add them with ADDUSER).
    NotBound(&'a Oper),
}

/// Orders netblocks longest prefix first, so the first block containing an address is its best match; blocks of the
/// same length order by address, and a block several groups share by group id.
fn sort_netblocks(blocks: &mut [Netblock]) {
    blocks.sort_by(|a, b| {
        b.cidr
            .bits()
            .cmp(&a.cidr.bits())
            .then_with(|| a.cidr.cmp(&b.cidr))
            .then_with(|| a.group_id.cmp(&b.group_id))
    });
}

/// The ASCII-lowercase form of an oper account, matching the table's `account = lower(account)` check for the ASCII
/// names services accounts use.
fn account_key(account: &str) -> String {
    account.to_ascii_lowercase()
}

/// The ASCII-lowercase form of a server name.
fn server_key(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// The ASCII-uppercase form of a command name.
fn command_key(name: &str) -> String {
    name.to_ascii_uppercase()
}

/// The module's tables, with the hot ones cached (see the module documentation).
pub struct Store {
    pub(crate) pool: PgPool,
    /// Shared with the registration checks (see [`Store::shared_snapshot`]); a change copies it only while a copy is
    /// held elsewhere.
    cache: Arc<Snapshot>,
}

impl Store {
    /// A store on `pool` (migrated to schema `ccontrol`), its cache loaded.
    pub async fn open(pool: PgPool) -> Result<Store> {
        let mut store = Store {
            pool,
            cache: Arc::default(),
        };
        store.refresh().await?;
        Ok(store)
    }

    /// A store on `pool` with empty tables, loading nothing: for tests that never reach the cached tables.
    #[cfg(test)]
    pub(crate) fn unloaded(pool: PgPool) -> Store {
        Store {
            pool,
            cache: Arc::default(),
        }
    }

    /// Reads every cached table from the database, in one read-only transaction so the tables agree with each other.
    pub async fn load_all(&self) -> Result<Snapshot> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
        let opers: Vec<Oper> =
            sqlx::query_as(concat!("SELECT ", oper_cols!(), " FROM ccontrol.opers"))
                .fetch_all(&mut *tx)
                .await?;
        let rights: Vec<OperRight> =
            sqlx::query_as("SELECT oper_id, command, granted FROM ccontrol.oper_rights")
                .fetch_all(&mut *tx)
                .await?;
        let commands: Vec<CommandSetting> = sqlx::query_as(concat!(
            "SELECT ",
            command_cols!(),
            " FROM ccontrol.commands"
        ))
        .fetch_all(&mut *tx)
        .await?;
        let settings_rows: Vec<(String, String)> =
            sqlx::query_as("SELECT key, value FROM ccontrol.settings ORDER BY key")
                .fetch_all(&mut *tx)
                .await?;
        let groups: Vec<LimitGroup> = sqlx::query_as(concat!(
            "SELECT ",
            group_cols!(),
            " FROM ccontrol.limit_groups"
        ))
        .fetch_all(&mut *tx)
        .await?;
        let netblock_rows: Vec<NetblockRow> = sqlx::query_as(concat!(
            "SELECT cidr::text AS cidr, group_id, added_by, ",
            "(extract(epoch FROM added_at) * 1000)::int8 AS added_at ",
            "FROM ccontrol.limit_netblocks"
        ))
        .fetch_all(&mut *tx)
        .await?;
        let nomode: Vec<NomodeChannel> = sqlx::query_as(concat!(
            "SELECT ",
            nomode_cols!(),
            " FROM ccontrol.nomode_channels"
        ))
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        let mut settings = Settings::default();
        for (key, value) in &settings_rows {
            // A key this version does not know (left by another version), or a value it cannot parse, is skipped
            // with a warning rather than failing the load: the setting keeps its default.
            if !is_setting_key(key) {
                tracing::warn!(key = %key, "ignoring unknown ccontrol setting");
                continue;
            }
            if let Err(e) = settings.set(key, value) {
                tracing::warn!(key = %key, value = %value, error = %e, "ignoring bad ccontrol setting, keeping the default");
            }
        }
        let mut snapshot = Snapshot {
            opers: opers.into_iter().map(|o| (o.account.clone(), o)).collect(),
            commands: commands.into_iter().map(|c| (c.name.clone(), c)).collect(),
            settings,
            limit_groups: groups.into_iter().map(|g| (g.id, g)).collect(),
            netblocks: netblock_rows
                .into_iter()
                .map(Netblock::try_from)
                .collect::<Result<_>>()?,
            nomode: nomode.into_iter().map(|c| (c.name.clone(), c)).collect(),
            rights: BTreeMap::new(),
        };
        for r in rights {
            snapshot
                .rights
                .entry(r.oper_id)
                .or_default()
                .insert(r.command.clone(), r);
        }
        // The rows come back in no particular order; this sort is what makes the first match the best one.
        sort_netblocks(&mut snapshot.netblocks);
        Ok(snapshot)
    }

    /// Replaces the cache with a fresh [`Store::load_all`]; on error the old cache stays.
    pub async fn refresh(&mut self) -> Result<()> {
        self.cache = Arc::new(self.load_all().await?);
        Ok(())
    }

    /// The cached tables.
    pub fn snapshot(&self) -> &Snapshot {
        &self.cache
    }

    /// The cached tables as a shared copy, for readers outside the module task (the registration checks). It is
    /// cheap: the copy is the cache itself until the next change.
    pub fn shared_snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&self.cache)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
