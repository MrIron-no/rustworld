//! The SELECTs of the cache: every cached table in full ([`load_all`]), one row by its key ([`load_row`]) and the
//! levels and bans of one channel ([`load_channel_rows`]), each reading GNUWorld's columns ([`super::records`]).
//!
//! Every column is read as its text as PostgreSQL writes it (`format('%s', …)`, the type's output function, as libpq
//! hands GNUWorld its values; NULL gives the empty string, as `GetValue`) and then as the database's own bytes
//! (`convert_to(…, server_encoding)`), so a Latin-1 text in a `SQL_ASCII` database loads (phase 1's rule,
//! [`crate::store::texts`]). The records then read numbers with `atoi`, as GNUWorld does.
//!
//! The full load runs in one read-only `REPEATABLE READ` transaction, so its tables agree with each other.
//!
//! A soft-deleted level (`levels.deleted` 1, cservice-api's removal of a channel member) is never read: every SELECT
//! of `levels` has [`LIVE_LEVEL`], so such a row is absent, as a deleted one (Q2 and S1, the user's decision of
//! 2026-12-23; GNUWorld does not read the column). A web change of `deleted` reloads the row as any change does: to 1
//! it is gone from the cache, back to 0 it comes back.

use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row as _};

use super::records::{
    Ban, Channel, Fingerprint, Gline, IpRestrict, Level, NoReg, User, Values, Whitelist,
};

/// [`LIVE_LEVEL`] as a literal, for `concat!`.
macro_rules! live_level {
    () => {
        "deleted IS DISTINCT FROM 1"
    };
}

/// The condition every SELECT of `levels` has: the row is not soft-deleted (Q2, S1). A NULL `deleted` (the column
/// has a default, not a `NOT NULL`) is not 1.
pub const LIVE_LEVEL: &str = live_level!();

/// A cached table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Table {
    /// `users`.
    Users,
    /// `channels`.
    Channels,
    /// `levels`.
    Levels,
    /// `bans`.
    Bans,
    /// `users_fingerprints`.
    Fingerprints,
    /// `ip_restrict`.
    IpRestrict,
    /// `noreg`.
    NoReg,
    /// `whitelist`.
    Whitelist,
    /// `glines`.
    Glines,
}

impl Table {
    /// Every cached table.
    pub const ALL: [Table; 9] = [
        Table::Users,
        Table::Channels,
        Table::Levels,
        Table::Bans,
        Table::Fingerprints,
        Table::IpRestrict,
        Table::NoReg,
        Table::Whitelist,
        Table::Glines,
    ];

    /// The table's name in GNUWorld's schema.
    pub fn name(self) -> &'static str {
        match self {
            Table::Users => "users",
            Table::Channels => "channels",
            Table::Levels => "levels",
            Table::Bans => "bans",
            Table::Fingerprints => "users_fingerprints",
            Table::IpRestrict => "ip_restrict",
            Table::NoReg => "noreg",
            Table::Whitelist => "whitelist",
            Table::Glines => "glines",
        }
    }

    /// The columns read, in the records' order.
    pub fn columns(self) -> &'static [&'static str] {
        match self {
            Table::Users => User::COLUMNS,
            Table::Channels => Channel::COLUMNS,
            Table::Levels => Level::COLUMNS,
            Table::Bans => Ban::COLUMNS,
            Table::Fingerprints => Fingerprint::COLUMNS,
            Table::IpRestrict => IpRestrict::COLUMNS,
            Table::NoReg => NoReg::COLUMNS,
            Table::Whitelist => Whitelist::COLUMNS,
            Table::Glines => Gline::COLUMNS,
        }
    }

    /// The full load's condition and order: only registered channels (`preloadChannelCache`, cservice.cc 6380) and
    /// levels not soft-deleted ([`LIVE_LEVEL`]), all rows of the other tables, in key order ([`Table::order`]).
    fn full_tail(self) -> String {
        match self {
            Table::Channels => format!(" WHERE registered_ts <> 0{}", self.order()),
            Table::Levels => format!(" WHERE {LIVE_LEVEL}{}", self.order()),
            _ => self.order().to_owned(),
        }
    }

    /// The full load's order: by key.
    fn order(self) -> &'static str {
        match self {
            Table::Users | Table::Channels | Table::NoReg | Table::Whitelist | Table::Glines => {
                " ORDER BY id"
            }
            Table::Levels => " ORDER BY channel_id, user_id",
            Table::Bans => " ORDER BY channel_id, id, banmask",
            Table::Fingerprints => " ORDER BY fingerprint",
            Table::IpRestrict => " ORDER BY user_id, id",
        }
    }

    /// The condition of a load by key, its parameters numbered from `$1` in [`Key`]'s field order.
    fn key_tail(self) -> &'static str {
        match self {
            Table::Users | Table::Channels | Table::NoReg | Table::Whitelist | Table::Glines => {
                " WHERE id = $1"
            }
            Table::Levels => concat!(
                " WHERE channel_id = $1 AND user_id = $2 AND ",
                live_level!()
            ),
            // `bans.id` is not unique (the key is banmask and channel_id): the first by mask is kept.
            Table::Bans => " WHERE id = $1 AND channel_id = $2 ORDER BY banmask LIMIT 1",
            // The fingerprint is unique (doc/cservice.sql 261): its row, whoever owns it now.
            Table::Fingerprints => " WHERE fingerprint = $1",
            Table::IpRestrict => " WHERE id = $1 AND user_id = $2 ORDER BY id LIMIT 1",
        }
    }

    /// `SELECT <columns as bytes> FROM <table>` with `tail`.
    fn select(self, tail: &str) -> String {
        let columns: Vec<String> = self
            .columns()
            .iter()
            .map(|c| format!("convert_to(format('%s', {c}), current_setting('server_encoding'))"))
            .collect();
        format!("SELECT {} FROM {}{tail}", columns.join(", "), self.name())
    }

    /// The SELECT of the full load.
    pub fn select_all(self) -> String {
        self.select(&self.full_tail())
    }

    /// The SELECT of a load by key.
    pub fn select_key(self) -> String {
        self.select(self.key_tail())
    }
}

/// The key of a cached row, as the notify payload carries it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    /// `users.id`.
    User(i32),
    /// `channels.id`.
    Channel(i32),
    /// A level: GNUWorld's cache key is (user_id, channel_id) (cservice.h 229); the load's is the table's.
    Level {
        /// `levels.channel_id`.
        channel_id: i32,
        /// `levels.user_id`.
        user_id: i32,
    },
    /// A ban.
    Ban {
        /// `bans.id`.
        id: i32,
        /// `bans.channel_id`.
        channel_id: i32,
    },
    /// A fingerprint.
    Fingerprint {
        /// `users_fingerprints.fingerprint`.
        fingerprint: String,
        /// `users_fingerprints.user_id`.
        user_id: i32,
    },
    /// An IP restriction.
    IpRestrict {
        /// `ip_restrict.id`.
        id: i32,
        /// `ip_restrict.user_id`.
        user_id: i32,
    },
    /// `noreg.id`.
    NoReg(i32),
    /// `whitelist.id`.
    Whitelist(i32),
    /// `glines.id`.
    Gline(i32),
}

impl Key {
    /// The key's table.
    pub fn table(&self) -> Table {
        match self {
            Key::User(_) => Table::Users,
            Key::Channel(_) => Table::Channels,
            Key::Level { .. } => Table::Levels,
            Key::Ban { .. } => Table::Bans,
            Key::Fingerprint { .. } => Table::Fingerprints,
            Key::IpRestrict { .. } => Table::IpRestrict,
            Key::NoReg(_) => Table::NoReg,
            Key::Whitelist(_) => Table::Whitelist,
            Key::Gline(_) => Table::Glines,
        }
    }
}

/// A cached row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// A user.
    User(User),
    /// A channel.
    Channel(Channel),
    /// A level.
    Level(Level),
    /// A ban.
    Ban(Ban),
    /// A fingerprint.
    Fingerprint(Fingerprint),
    /// An IP restriction.
    IpRestrict(IpRestrict),
    /// A noreg entry.
    NoReg(NoReg),
    /// A whitelist entry.
    Whitelist(Whitelist),
    /// A G-line.
    Gline(Gline),
}

impl Row {
    /// The row of `table` from its values.
    pub fn from_values(table: Table, v: &Values) -> Row {
        match table {
            Table::Users => Row::User(User::from_values(v)),
            Table::Channels => Row::Channel(Channel::from_values(v)),
            Table::Levels => Row::Level(Level::from_values(v)),
            Table::Bans => Row::Ban(Ban::from_values(v)),
            Table::Fingerprints => Row::Fingerprint(Fingerprint::from_values(v)),
            Table::IpRestrict => Row::IpRestrict(IpRestrict::from_values(v)),
            Table::NoReg => Row::NoReg(NoReg::from_values(v)),
            Table::Whitelist => Row::Whitelist(Whitelist::from_values(v)),
            Table::Glines => Row::Gline(Gline::from_values(v)),
        }
    }

    /// The row's key.
    pub fn key(&self) -> Key {
        match self {
            Row::User(u) => Key::User(u.id),
            Row::Channel(c) => Key::Channel(c.id),
            Row::Level(l) => Key::Level {
                channel_id: l.channel_id,
                user_id: l.user_id,
            },
            Row::Ban(b) => Key::Ban {
                id: b.id,
                channel_id: b.channel_id,
            },
            Row::Fingerprint(f) => Key::Fingerprint {
                fingerprint: f.fingerprint.clone(),
                user_id: f.user_id,
            },
            Row::IpRestrict(r) => Key::IpRestrict {
                id: r.id,
                user_id: r.user_id,
            },
            Row::NoReg(n) => Key::NoReg(n.id),
            Row::Whitelist(w) => Key::Whitelist(w.id),
            Row::Gline(g) => Key::Gline(g.id),
        }
    }
}

/// A result row's columns as bytes.
fn values(row: &PgRow) -> Result<Vec<Vec<u8>>, sqlx::Error> {
    (0..row.len())
        .map(|i| Ok(row.try_get::<Option<Vec<u8>>, _>(i)?.unwrap_or_default()))
        .collect()
}

/// The records of `table` from its result rows.
fn records(table: Table, rows: &[PgRow]) -> Result<Vec<Row>, sqlx::Error> {
    rows.iter()
        .map(|r| Ok(Row::from_values(table, &values(r)?)))
        .collect()
}

/// Every row of the cached tables, by table in [`Table::ALL`]'s order.
pub async fn load_all(pool: &PgPool) -> Result<Vec<(Table, Vec<Row>)>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let mut out = Vec::with_capacity(Table::ALL.len());
    for table in Table::ALL {
        let sql = table.select_all();
        let rows = sqlx::query(&sql).fetch_all(&mut *tx).await?;
        out.push((table, records(table, &rows)?));
    }
    tx.commit().await?;
    Ok(out)
}

/// The row of `key`, or `None` when it is gone.
pub async fn load_row(pool: &PgPool, key: &Key) -> Result<Option<Row>, sqlx::Error> {
    let table = key.table();
    let sql = table.select_key();
    let query = sqlx::query(&sql);
    let query = match key {
        Key::User(id) | Key::Channel(id) | Key::NoReg(id) | Key::Whitelist(id) | Key::Gline(id) => {
            query.bind(id)
        }
        Key::Level {
            channel_id,
            user_id,
        } => query.bind(channel_id).bind(user_id),
        Key::Ban { id, channel_id } => query.bind(id).bind(channel_id),
        Key::Fingerprint { fingerprint, .. } => query.bind(fingerprint),
        Key::IpRestrict { id, user_id } => query.bind(id).bind(user_id),
    };
    Ok(records(table, &query.fetch_all(pool).await?)?
        .into_iter()
        .next())
}

/// The levels and bans of channel `id` (as `updateLevels(channelId)` reads a newly registered channel's levels,
/// cservice.cc 2724-2731).
pub async fn load_channel_rows(pool: &PgPool, id: i32) -> Result<Vec<Row>, sqlx::Error> {
    let mut rows = Vec::new();
    for (table, tail) in [
        (
            Table::Levels,
            concat!(
                " WHERE channel_id = $1 AND ",
                live_level!(),
                " ORDER BY user_id"
            ),
        ),
        (Table::Bans, " WHERE channel_id = $1 ORDER BY id, banmask"),
    ] {
        let sql = table.select(tail);
        let found = sqlx::query(&sql).bind(id).fetch_all(pool).await?;
        rows.extend(records(table, &found)?);
    }
    Ok(rows)
}

/// The rows of `keys`, all of `table`, with one SELECT (`= ANY`, or `IN (SELECT * FROM unnest(…))` for a key of two
/// columns), in the full load's order; a key gone has no row. A fingerprint is looked up by its text alone, as
/// [`load_row`] does.
pub async fn load_keys(pool: &PgPool, table: Table, keys: &[Key]) -> Result<Vec<Row>, sqlx::Error> {
    let ids = |f: fn(&Key) -> Option<i32>| keys.iter().filter_map(f).collect::<Vec<i32>>();
    let pairs = |f: fn(&Key) -> Option<(i32, i32)>| -> (Vec<i32>, Vec<i32>) {
        keys.iter().filter_map(f).unzip()
    };
    // A channel is read whatever its `registered_ts` (a purge is seen as such); a soft-deleted level is not read.
    let order = table.order();
    let live = if table == Table::Levels {
        format!(" AND {LIVE_LEVEL}")
    } else {
        String::new()
    };
    let rows = match table {
        Table::Users | Table::Channels | Table::NoReg | Table::Whitelist | Table::Glines => {
            let list = ids(|k| match k {
                Key::User(id)
                | Key::Channel(id)
                | Key::NoReg(id)
                | Key::Whitelist(id)
                | Key::Gline(id) => Some(*id),
                _ => None,
            });
            let sql = table.select(&format!(" WHERE id = ANY ($1){order}"));
            sqlx::query(&sql).bind(list).fetch_all(pool).await?
        }
        Table::Fingerprints => {
            let list: Vec<String> = keys
                .iter()
                .filter_map(|k| match k {
                    Key::Fingerprint { fingerprint, .. } => Some(fingerprint.clone()),
                    _ => None,
                })
                .collect();
            let sql = table.select(&format!(" WHERE fingerprint = ANY ($1){order}"));
            sqlx::query(&sql).bind(list).fetch_all(pool).await?
        }
        Table::Levels | Table::Bans | Table::IpRestrict => {
            let (cols, (a, b)) = match table {
                Table::Levels => (
                    "(channel_id, user_id)",
                    pairs(|k| match k {
                        Key::Level {
                            channel_id,
                            user_id,
                        } => Some((*channel_id, *user_id)),
                        _ => None,
                    }),
                ),
                Table::Bans => (
                    "(id, channel_id)",
                    pairs(|k| match k {
                        Key::Ban { id, channel_id } => Some((*id, *channel_id)),
                        _ => None,
                    }),
                ),
                _ => (
                    "(id, user_id)",
                    pairs(|k| match k {
                        Key::IpRestrict { id, user_id } => Some((*id, *user_id)),
                        _ => None,
                    }),
                ),
            };
            let sql = table.select(&format!(
                " WHERE {cols} IN (SELECT * FROM unnest($1::int[], $2::int[])){live}{order}"
            ));
            sqlx::query(&sql).bind(a).bind(b).fetch_all(pool).await?
        }
    };
    records(table, &rows)
}
