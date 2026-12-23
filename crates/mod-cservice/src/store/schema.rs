//! The load-time check of GNUWorld's schema: every table and column the module reads must exist in the pool's
//! database (in a schema on its search path). The module never creates or alters GNUWorld's tables: a missing one,
//! or a missing column, refuses the load, naming the first missing item. Later phases add their tables to [`NEEDED`]; phase 2 added the cached tables, `users_lastseen` and `webnotices`.

use std::collections::{BTreeMap, BTreeSet};

use sqlx::PgPool;

/// The tables the module reads and the columns of each it uses, in the order they are checked.
pub const NEEDED: &[(&str, &[&str])] = &[
    // loadConfigData (cservice.cc 6914-6931).
    ("variables", &["var_name", "contents"]),
    // loadTranslationTable (cservice.cc 2106-2135).
    ("languages", &["id", "code", "name"]),
    ("translations", &["language_id", "response_id", "text"]),
    // loadHelpTable (cservice.cc 2049-2058).
    ("help", &["language_id", "topic", "contents"]),
    // The cache (phase 2): the columns of `crate::cache::records`, GNUWorld's `sql::*_fields` (constants.h 38-51).
    ("users", crate::cache::records::User::COLUMNS),
    ("channels", crate::cache::records::Channel::COLUMNS),
    ("levels", crate::cache::records::Level::COLUMNS),
    ("bans", crate::cache::records::Ban::COLUMNS),
    (
        "users_fingerprints",
        crate::cache::records::Fingerprint::COLUMNS,
    ),
    ("ip_restrict", crate::cache::records::IpRestrict::COLUMNS),
    ("noreg", crate::cache::records::NoReg::COLUMNS),
    ("whitelist", crate::cache::records::Whitelist::COLUMNS),
    ("glines", crate::cache::records::Gline::COLUMNS),
    // The 24-hour refresh of `cacheExpireUsers` (cservice.cc 2389-2422), read on demand from phase 4.
    (
        "users_lastseen",
        &[
            "user_id",
            "last_seen",
            "last_hostmask",
            "last_ip",
            "last_updated",
        ],
    ),
    // The web relay (cservice.cc 3039-3074).
    ("webnotices", &["id", "created_ts", "contents"]),
];

/// Why the schema check failed.
#[derive(Debug, PartialEq, Eq)]
pub enum SchemaError {
    /// A table is missing.
    MissingTable(String),
    /// A column of a table is missing.
    MissingColumn {
        /// The table.
        table: String,
        /// The column.
        column: String,
    },
}

impl std::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SchemaError::MissingTable(t) => {
                write!(f, "GNUWorld's cservice table {t} is missing")
            }
            SchemaError::MissingColumn { table, column } => {
                write!(f, "GNUWorld's cservice column {table}.{column} is missing")
            }
        }
    }
}

/// The first item of `needed` that `present` (table to its columns) lacks.
pub fn first_missing(
    needed: &[(&str, &[&str])],
    present: &BTreeMap<String, BTreeSet<String>>,
) -> Option<SchemaError> {
    for (table, columns) in needed {
        let Some(have) = present.get(*table) else {
            return Some(SchemaError::MissingTable((*table).to_owned()));
        };
        if let Some(column) = columns.iter().find(|c| !have.contains(**c)) {
            return Some(SchemaError::MissingColumn {
                table: (*table).to_owned(),
                column: (*column).to_owned(),
            });
        }
    }
    None
}

/// Checks [`NEEDED`] against the database of `pool`: `Ok(Err(_))` names the first missing item.
pub async fn check(pool: &PgPool) -> Result<Result<(), SchemaError>, sqlx::Error> {
    let tables: Vec<&str> = NEEDED.iter().map(|(t, _)| *t).collect();
    // Only reads the catalogue; the tables are looked for in the schemas of the search path, as GNUWorld's
    // unqualified queries find them.
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text FROM information_schema.columns \
         WHERE table_schema = ANY (current_schemas(false)) AND table_name = ANY ($1)",
    )
    .bind(&tables)
    .fetch_all(pool)
    .await?;
    let mut present: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (table, column) in rows {
        present.entry(table).or_default().insert(column);
    }
    Ok(match first_missing(NEEDED, &present) {
        Some(e) => Err(e),
        None => Ok(()),
    })
}
