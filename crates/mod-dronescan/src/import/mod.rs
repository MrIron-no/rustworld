//! Import of a GNUWorld mod.dronescan database into the module's schema (the `dronescan-import` tool), modelled on
//! mod.ccontrol's `ccontrol-import`.
//!
//! [`run`] applies the module's migrations to the target, reads GNUWorld's tables from the source (one read-only,
//! repeatable-read transaction, so a consistent snapshot even while GNUWorld runs) and writes them into schema
//! `dronescan` in one transaction, which a dry run rolls back. It refuses a target that already has rows in any of
//! the tables it writes unless forced; forced, it inserts or updates by each table's natural key (an account, a
//! channel name, a name without case, a nick without case, an exclusion's type and value, a rule's event or action),
//! so running it again changes nothing: a timestamp GNUWorld never set (0) keeps the target's on an update, and
//! `last_seen` is kept when GNUWorld's is 0. It deletes nothing. The tables' sequences are moved past the ids it wrote
//! only just before the commit, so a dry run leaves no trace but the migrations.
//!
//! What is carried over, and how:
//!
//! - **users**: by account (`user_name`, lowercased) with its level. GNUWorld's dronescan stores no account ID, and
//!   RustWorld's users are identified by account and account ID only, so a user is imported only with an ID given for
//!   its account ([`Options::account_ids`], the tool's `--account-id <account>=<id>`); every other user is skipped
//!   and listed (add it with ADDUSER while it is logged in), as is an ID given for an account no GNUWorld user has,
//!   and an account given with different IDs (its user is not imported). `last_seen`, `created` and `last_updated(_by)` are kept;
//!   `flags` is not used by GNUWorld and is left out.
//! - **exceptionalChannels**: by casefolded name.
//! - **spyclients**, **spam_events**, **spam_rules**, **spam_actions**, **spam_exclusions**, **monitored_channels**:
//!   GNUWorld's ids are kept where the target does not use them, so the SPAM commands' ids stay the same on a fresh
//!   target. `created_by` and `modified_by` name the GNUWorld user's account. Values GNUWorld reads as "none" are
//!   written as RustWorld's SPAM commands write them ([`none_if_negative`]): a negative `max_occurrence`, `duration`,
//!   `rand_min`, `rand_max`, override or `second_spy_join_interval_min` is NULL. `points_per` other than `IP` is
//!   `CLIENT` and `report_source` other than `SPYCLIENT` is `BOT`, which is how GNUWorld reads them. Rows RustWorld's
//!   schema cannot hold are skipped and listed: an event type, action type or exclusion type GNUWorld's HEAD does not
//!   have, a target outside 0 to 255, a monitored channel whose name is no channel's; a name, nick or monitored
//!   channel imported already under another case.
//! - **spam_rule_events**, **spam_rule_actions** (in binding order), **spam_rule_channels**,
//!   **monitored_channel_spyclients**: by the imported rows' ids; a link to a row that was not imported is skipped and
//!   listed. `requires_event_id` and `wait_on_rule_id` are set once every event and rule is in; one pointing at a row
//!   that was not imported is written as none and listed. A rule's channel is written in lower case, as GNUWorld's
//!   ADDCHAN stores it (`SPAMCommand.cc` 1309).
//!
//! Not imported: `fakeclients` (GNUWorld's legacy table, gone), `comlog` (LASTCOM reads the audit log), users' `flags`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use rustworld_db::migrate;
use rustworld_util::irc::{casefold, valid_account};
use sqlx::{PgConnection, PgPool};

mod source;
mod spam;

use source::{SrcChannel, SrcUser, read_source};

/// Unix seconds bound as `$n` (`int4`) as a `timestamptz`, GNUWorld's 0 (never set) as now.
macro_rules! secs_or_now {
    ($n:literal) => {
        concat!("coalesce(to_timestamp(NULLIF($", $n, "::int8, 0)), now())")
    };
}
pub(crate) use secs_or_now;

/// Unix seconds bound as `$n` as a `timestamptz` for an update of the existing row `t`: its own `col` kept when
/// GNUWorld's is 0 (never set), so a forced second run changes nothing.
macro_rules! secs_or_keep {
    ($n:literal, $col:literal) => {
        concat!(
            "coalesce(to_timestamp(NULLIF($",
            $n,
            "::int8, 0)), t.",
            $col,
            ")"
        )
    };
}
pub(crate) use secs_or_keep;

/// What the import may do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// Roll the transaction back instead of committing it.
    pub dry_run: bool,
    /// Import into a target that already has rows, updating those with the same natural key.
    pub force: bool,
    /// Account IDs given for accounts (lower case), in the order given: GNUWorld's users table has none, and a user is
    /// imported only with one. An account given twice with different IDs, or one no GNUWorld user has, is listed.
    pub account_ids: Vec<(String, i64)>,
}

/// Why the import did not run.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// The target already has rows and the import was not forced.
    #[error(
        "the target's {0} already has rows; refusing to import over them (--force updates the rows with the same key)"
    )]
    TargetNotEmpty(&'static str),
    /// Applying the module's migrations to the target failed.
    #[error("migrating the target: {0}")]
    Migrate(#[from] rustworld_db::DbError),
    /// A query failed; nothing was committed. `context` names the table and row, never a URL or a secret.
    #[error("{context}: {source}")]
    Db {
        /// What the import was doing.
        context: String,
        /// The database's error.
        source: sqlx::Error,
    },
}

/// Adds what the import was doing to a database error.
trait Context<T> {
    fn context(self, what: impl FnOnce() -> String) -> Result<T, ImportError>;
}

impl<T> Context<T> for Result<T, sqlx::Error> {
    fn context(self, what: impl FnOnce() -> String) -> Result<T, ImportError> {
        self.map_err(|source| ImportError::Db {
            context: what(),
            source,
        })
    }
}

/// A source row that was not imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// The GNUWorld table.
    pub table: &'static str,
    /// What identifies the row.
    pub row: String,
    /// Why it was left out.
    pub reason: String,
}

/// The rows written to each table and the rows left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Whether the transaction was rolled back.
    pub dry_run: bool,
    /// Rows written per target table, in import order.
    pub counts: Vec<(&'static str, usize)>,
    /// Every source row left out, with the reason.
    pub skipped: Vec<Skipped>,
}

impl Report {
    /// The rows written to `table`.
    pub fn count(&self, table: &str) -> usize {
        self.counts
            .iter()
            .find(|(t, _)| *t == table)
            .map_or(0, |(_, n)| *n)
    }

    fn add(&mut self, table: &'static str) {
        match self.counts.iter_mut().find(|(t, _)| *t == table) {
            Some((_, n)) => *n += 1,
            None => self.counts.push((table, 1)),
        }
    }

    /// Lists `table` with no rows yet, so the summary shows every table.
    fn table(&mut self, table: &'static str) {
        if !self.counts.iter().any(|(t, _)| *t == table) {
            self.counts.push((table, 0));
        }
    }

    fn skip(&mut self, table: &'static str, row: impl Into<String>, reason: impl Into<String>) {
        self.skipped.push(Skipped {
            table,
            row: row.into(),
            reason: reason.into(),
        });
    }
}

/// What the import leaves behind on purpose, printed with every summary.
pub const NOT_IMPORTED: &str = "Not imported: fakeclients (gone in RustWorld), comlog (LASTCOM reads the audit log), \
the users' flags, and users without an account ID (GNUWorld's dronescan stores none: give it with --account-id \
<account>=<id>, or add the user with ADDUSER while it is logged in).";

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.dry_run {
            writeln!(
                f,
                "Dry run: the import was rolled back, nothing was written."
            )?;
        } else {
            writeln!(f, "Import committed.")?;
        }
        writeln!(f, "Rows imported:")?;
        for (table, n) in &self.counts {
            writeln!(f, "  {table:<30} {n}")?;
        }
        if self.skipped.is_empty() {
            writeln!(f, "Skipped rows: none")?;
        } else {
            writeln!(f, "Skipped rows ({}):", self.skipped.len())?;
            for s in &self.skipped {
                writeln!(f, "  {} {}: {}", s.table, s.row, s.reason)?;
            }
        }
        writeln!(f, "{NOT_IMPORTED}")
    }
}

/// `None` for GNUWorld's negative "none" (and NULL), as the SPAM commands write it.
pub fn none_if_negative(v: Option<i32>) -> Option<i32> {
    v.filter(|v| *v >= 0)
}

/// `None` for an empty or blank text.
fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.trim().is_empty())
}

/// The tables the import writes; a target with rows in any of them is refused unless forced.
const TARGET_TABLES: [&str; 8] = [
    "users",
    "exceptional_channels",
    "spy_clients",
    "spam_events",
    "spam_rules",
    "spam_actions",
    "spam_exclusions",
    "monitored_channels",
];

/// The GNUWorld users' accounts by their ids, for `created_by` and `modified_by` (any user, imported or not).
pub(crate) type Accounts = BTreeMap<i32, String>;

/// The account of GNUWorld user `id`, if any.
fn account_of(accounts: &Accounts, id: Option<i32>) -> Option<String> {
    id.and_then(|id| accounts.get(&id).cloned())
}

/// Imports the GNUWorld database `source` into `target`; see the module docs.
pub async fn run(source: &PgPool, target: &PgPool, opts: &Options) -> Result<Report, ImportError> {
    migrate::run_embedded(target, &crate::MIGRATOR, crate::SCHEMA).await?;
    if !opts.force {
        for table in TARGET_TABLES {
            // The table name is one of the constants above, never input.
            let any: bool =
                sqlx::query_scalar(&format!("SELECT EXISTS (SELECT 1 FROM dronescan.{table})"))
                    .fetch_one(target)
                    .await
                    .context(|| format!("reading the target's {table}"))?;
            if any {
                return Err(ImportError::TargetNotEmpty(table));
            }
        }
    }
    let src = read_source(source).await?;
    let mut report = Report {
        dry_run: opts.dry_run,
        ..Report::default()
    };
    let accounts: Accounts = src
        .users
        .iter()
        .map(|u| (u.id, u.user_name.trim().to_ascii_lowercase()))
        .collect();
    let mut tx = target
        .begin()
        .await
        .context(|| "starting the target transaction".to_owned())?;
    let ids = account_ids(&opts.account_ids, &src.users, &mut report);
    import_users(&mut tx, src.users, &ids, &mut report).await?;
    import_channels(&mut tx, src.channels, &mut report).await?;
    let spies = spam::import_spies(&mut tx, src.spies, &accounts, &mut report).await?;
    let events = spam::import_events(&mut tx, src.events, &accounts, &mut report).await?;
    let rules = spam::import_rules(&mut tx, src.rules, &accounts, &mut report).await?;
    spam::import_rule_events(&mut tx, src.rule_events, &rules, &events, &mut report).await?;
    let actions = spam::import_actions(&mut tx, src.actions, &accounts, &mut report).await?;
    spam::import_rule_actions(&mut tx, src.rule_actions, &rules, &actions, &mut report).await?;
    spam::import_exclusions(&mut tx, src.exclusions, &accounts, &mut report).await?;
    let channels = spam::import_monitored(&mut tx, src.monitored, &accounts, &mut report).await?;
    spam::import_rule_channels(&mut tx, src.rule_channels, &rules, &mut report).await?;
    spam::import_channel_spies(&mut tx, src.channel_spies, &channels, &spies, &mut report).await?;
    if opts.dry_run {
        // No sequence was touched: a rollback undoes everything else.
        tx.rollback()
            .await
            .context(|| "rolling back the target transaction".to_owned())?;
    } else {
        spam::settle_sequences(&mut tx).await?;
        tx.commit()
            .await
            .context(|| "committing the target transaction".to_owned())?;
    }
    Ok(report)
}

/// The account IDs to use, by account: those given once (or twice with the same ID) for an account a GNUWorld user has.
/// One given with different IDs is used for none, and one no user has is listed too.
fn account_ids(
    given: &[(String, i64)],
    users: &[SrcUser],
    report: &mut Report,
) -> BTreeMap<String, i64> {
    let mut ids: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for (account, id) in given {
        let seen = ids.entry(account.to_ascii_lowercase()).or_default();
        if !seen.contains(id) {
            seen.push(*id);
        }
    }
    let known: BTreeSet<String> = users
        .iter()
        .map(|u| u.user_name.trim().to_ascii_lowercase())
        .collect();
    let mut out = BTreeMap::new();
    for (account, seen) in ids {
        if !known.contains(&account) {
            report.skip(
                "--account-id",
                &account,
                "no GNUWorld user has this account: not used",
            );
            continue;
        }
        if let [id] = seen.as_slice() {
            out.insert(account, *id);
        } else {
            let list: Vec<String> = seen.iter().map(i64::to_string).collect();
            report.skip(
                "--account-id",
                &account,
                format!(
                    "given with different IDs ({}): the user is not imported",
                    list.join(", ")
                ),
            );
        }
    }
    out
}

async fn import_users(
    conn: &mut PgConnection,
    users: Vec<SrcUser>,
    ids: &BTreeMap<String, i64>,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("users");
    let mut seen = BTreeSet::new();
    for u in users {
        let row = format!("{} (id {})", u.user_name, u.id);
        let account = u.user_name.trim().to_ascii_lowercase();
        if !valid_account(&account) {
            report.skip(
                "users",
                row,
                format!("not a services account name: {account:?}"),
            );
            continue;
        }
        if u.access <= 0 {
            report.skip("users", row, format!("access level {} (none)", u.access));
            continue;
        }
        let Some(account_id) = ids.get(&account).copied().filter(|id| *id > 0) else {
            report.skip(
                "users",
                row,
                format!(
                    "GNUWorld stores no account ID for {account}; give it with --account-id {account}=<id>, or add \
                     the user with ADDUSER"
                ),
            );
            continue;
        };
        if !seen.insert(account.clone()) {
            report.skip(
                "users",
                row,
                format!("account {account} already imported for another row"),
            );
            continue;
        }
        sqlx::query(concat!(
            "INSERT INTO dronescan.users AS t (account, account_id, access, last_seen, created_at, updated_at, updated_by) ",
            "VALUES ($1, $2, $3, to_timestamp(NULLIF($4::int8, 0)), ",
            secs_or_now!(5),
            ", ",
            secs_or_now!(6),
            ", $7) ON CONFLICT (account) DO UPDATE SET account_id = EXCLUDED.account_id, access = EXCLUDED.access, ",
            "last_seen = coalesce(EXCLUDED.last_seen, t.last_seen), updated_at = ",
            secs_or_keep!(6, "updated_at"),
            ", updated_by = EXCLUDED.updated_by"
        ))
        .bind(&account)
        .bind(account_id)
        .bind(u.access)
        .bind(u.last_seen)
        .bind(u.created)
        .bind(u.last_updated)
        .bind(non_empty(Some(u.last_updated_by)))
        .execute(&mut *conn)
        .await
        .context(|| format!("writing dronescan.users for {row}"))?;
        report.add("users");
    }
    Ok(())
}

async fn import_channels(
    conn: &mut PgConnection,
    channels: Vec<SrcChannel>,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("exceptional_channels");
    let mut seen = BTreeSet::new();
    for c in channels {
        let name = c.name.trim().to_owned();
        if name.is_empty() || name.contains(' ') {
            report.skip("exceptionalChannels", &c.name, "not a channel name");
            continue;
        }
        let key = casefold(&name);
        if !seen.insert(key.clone()) {
            report.skip(
                "exceptionalChannels",
                &c.name,
                "the same channel was imported under another case",
            );
            continue;
        }
        sqlx::query(
            "INSERT INTO dronescan.exceptional_channels (name, name_key, added_by) VALUES ($1, $2, 'dronescan-import') \
             ON CONFLICT (name_key) DO UPDATE SET name = EXCLUDED.name",
        )
        .bind(&name)
        .bind(&key)
        .execute(&mut *conn)
        .await
        .context(|| format!("writing dronescan.exceptional_channels {name}"))?;
        report.add("exceptional_channels");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
