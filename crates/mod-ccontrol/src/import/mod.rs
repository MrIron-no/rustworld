//! Import of a GNUWorld mod.ccontrol database into the module's schema (the `ccontrol-import` tool).
//!
//! [`run`] applies the module's migrations to the target, reads GNUWorld's tables from the source and writes them
//! into schema `ccontrol` in one transaction, which a dry run rolls back. It refuses a target that already has opers
//! unless forced. Forced, it inserts or updates rows, and reconciles the rights of every oper it imports: that oper's
//! overrides that the masks do not call for are deleted, so the rights are exactly what GNUWorld's masks granted.
//! That is the only deletion it does. GNUWorld's tables are read in one read-only, repeatable-read transaction, so
//! they are a consistent snapshot even while GNUWorld keeps running.
//!
//! What is carried over, and how:
//!
//! - **opers**: by services account (`opers.account`, lowercased) and its account ID (`accountts`); an oper without a
//!   usable account, or without an account ID (0), is skipped and listed, since RustWorld identifies opers by account
//!   and ID only. The level is the highest of the `isUHS` to `isCODER` flags.
//!   `server`, `needOP`, `autoop`, `getLOGS`, `notice` (as `use_notice`), `email` and a suspension still running
//!   are kept. Passwords and host masks are not imported: there is no LOGIN.
//! - **rights**: the `access` and `saccess` masks become per-oper overrides where they differ from the defaults of
//!   the oper's level (see [`right_overrides`]). On a forced run, the oper's other overrides are removed.
//! - **glines**: those still in force (a channel G-line with expiry 0 is permanent); the tracking id is kept, or a
//!   new one is made.
//! - **servers**, **ipLISPs** (limit groups), **ipLNetblocks** (their netblocks), **BadChannels** (NOMODE
//!   channels), the **Misc** settings and the user record, and the **commands** table where it differs from the
//!   built-in defaults.
//!
//! Every row left out is listed in the [`Report`] with the reason.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use rustworld_db::migrate;
use rustworld_util::ip::Cidr;
use rustworld_util::irc::{casefold, valid_account, valid_channel};
use sqlx::{PgConnection, PgPool};

use crate::access::{Level, command_info};
use crate::store::Settings;

mod rights;
mod source;

pub use rights::right_overrides;
use source::{
    SrcBadChannel, SrcCommand, SrcGline, SrcIsp, SrcMisc, SrcNetblock, SrcOper, SrcServer,
    read_source,
};

/// A unix-seconds bind (`$n`, `int8`, may be NULL) as a `timestamptz`.
macro_rules! secs {
    ($n:literal) => {
        concat!("to_timestamp($", $n, "::int8)")
    };
}

/// What the import may do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    /// Roll the transaction back instead of committing it.
    pub dry_run: bool,
    /// Import into a target that already has opers, updating the rows that are already there and replacing the
    /// rights overrides of the opers imported.
    pub force: bool,
}

/// Why the import did not run.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// The target already has opers and the import was not forced.
    #[error(
        "the target already has {0} oper(s); refusing to import over them (--force updates existing rows and replaces the imported opers' rights overrides)"
    )]
    TargetHasOpers(i64),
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
    /// Rights overrides of imported opers that a forced run deleted because the masks do not call for them.
    pub rights_removed: usize,
}

impl Report {
    /// The rows written to the target table `table`.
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
pub const NOT_IMPORTED: &str = "Not imported: oper passwords and host masks (opers are identified by their services \
account), notes, news, comlog, exceptions, help texts, the GetLAG and SSO oper flags, server uplink, numeric, \
version and split reason, the Misc values RustWorld has no setting for, and edits to the commands table's Flags and \
SAccess columns (which mask bit a command checks; RustWorld's rights are per command).";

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
            writeln!(f, "  {table:<16} {n}")?;
        }
        if self.rights_removed > 0 {
            writeln!(
                f,
                "Rights overrides the masks do not call for, removed: {}",
                self.rights_removed
            )?;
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

/// The (IPv4, IPv6) counting prefixes for GNUWorld's single `clonecidr`, by the rule LIMITS ADDISP uses: up to 32
/// it is the IPv4 prefix (IPv6 keeps /64), above 32 the IPv6 prefix (IPv4 keeps /32). `None` outside 0 to 128.
pub fn clone_cidrs(clonecidr: i32) -> Option<(i16, i16)> {
    match clonecidr {
        0..=32 => Some((i16::try_from(clonecidr).ok()?, 64)),
        33..=128 => Some((32, i16::try_from(clonecidr).ok()?)),
        _ => None,
    }
}

/// The level of GNUWorld's level flags: the highest one set.
fn level_of(o: &SrcOper) -> Option<Level> {
    [
        (o.iscoder, Level::Coder),
        (o.issmt, Level::Smt),
        (o.isadmin, Level::Admin),
        (o.isoper, Level::Oper),
        (o.isuhs, Level::Uhs),
    ]
    .into_iter()
    .find_map(|(set, level)| set.then_some(level))
}

/// GNUWorld's integer booleans.
fn flag(n: i32) -> bool {
    n != 0
}

/// `None` for an empty or blank text.
fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.trim().is_empty())
}

/// GNUWorld's unix seconds, where 0 means never.
fn when(secs: i32) -> Option<i64> {
    (secs > 0).then_some(i64::from(secs))
}

/// Imports the GNUWorld database `source` into `target` at `now` (unix ms); see the module docs.
pub async fn run(
    source: &PgPool,
    target: &PgPool,
    opts: Options,
    now: i64,
) -> Result<Report, ImportError> {
    migrate::run_embedded(target, &crate::MIGRATOR, crate::SCHEMA).await?;
    let opers: i64 = sqlx::query_scalar("SELECT count(*) FROM ccontrol.opers")
        .fetch_one(target)
        .await
        .context(|| "counting the target's opers".to_owned())?;
    if opers > 0 && !opts.force {
        return Err(ImportError::TargetHasOpers(opers));
    }
    let src = read_source(source).await?;
    let mut report = Report {
        dry_run: opts.dry_run,
        ..Report::default()
    };
    let now_secs = now / 1000;
    let mut tx = target
        .begin()
        .await
        .context(|| "starting the target transaction".to_owned())?;
    import_opers(&mut tx, src.opers, now_secs, &mut report).await?;
    import_commands(&mut tx, src.commands, &mut report).await?;
    import_glines(&mut tx, src.glines, now_secs, &mut report).await?;
    import_servers(&mut tx, src.servers, &mut report).await?;
    import_limits(&mut tx, src.isps, src.netblocks, &mut report).await?;
    import_nomode(&mut tx, src.bad_channels, &mut report).await?;
    import_misc(&mut tx, src.misc, &mut report).await?;
    if opts.dry_run {
        tx.rollback()
            .await
            .context(|| "rolling back the target transaction".to_owned())?;
    } else {
        tx.commit()
            .await
            .context(|| "committing the target transaction".to_owned())?;
    }
    Ok(report)
}

async fn import_opers(
    conn: &mut PgConnection,
    opers: Vec<SrcOper>,
    now_secs: i64,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("opers");
    report.table("oper_rights");
    let mut seen = BTreeSet::new();
    for o in opers {
        let row = format!("{} (user_id {})", o.user_name, o.user_id);
        if o.is_deleted {
            report.skip("opers", row, "marked deleted");
            continue;
        }
        let Some(account) = non_empty(o.account.clone()).map(|a| a.trim().to_ascii_lowercase())
        else {
            report.skip("opers", row, "no services account");
            continue;
        };
        if !valid_account(&account) {
            report.skip(
                "opers",
                row,
                format!("not a services account name: {account:?}"),
            );
            continue;
        }
        let Some(account_id) = Some(i64::from(o.accountts)).filter(|id| *id > 0) else {
            report.skip(
                "opers",
                row,
                format!(
                    "account {account} has no account ID (accountts 0); add the oper with ADDUSER"
                ),
            );
            continue;
        };
        if !seen.insert(account.clone()) {
            report.skip(
                "opers",
                row,
                format!("account {account} already imported for another oper"),
            );
            continue;
        }
        let Some(level) = level_of(&o) else {
            report.skip("opers", row, "no level flag set");
            continue;
        };
        // A suspension that has run out is dropped; GNUWorld's suspend level 0 means none.
        let suspended_until = o
            .suspend_expires
            .map(i64::from)
            .filter(|until| o.issuspended && *until > now_secs);
        let (suspend_level, suspended_by, suspend_reason) = match suspended_until {
            Some(_) => (
                o.suspend_level
                    .and_then(|l| i16::try_from(l).ok())
                    .and_then(Level::from_i16)
                    .map(Level::as_i16),
                non_empty(o.suspended_by.clone()),
                non_empty(o.suspend_reason.clone()),
            ),
            None => (None, None, None),
        };
        let id: i32 = sqlx::query_scalar(concat!(
            "INSERT INTO ccontrol.opers (account, level, server, need_op, auto_op, get_logs, use_notice, email, ",
            "suspended_until, suspend_level, suspended_by, suspend_reason, updated_at, updated_by, account_id) VALUES ",
            "($1, $2, $3, $4, $5, $6, $7, $8, ",
            secs!(9),
            ", $10, $11, $12, coalesce(",
            secs!(13),
            ", now()), $14, $15) ON CONFLICT (account) DO UPDATE SET level = EXCLUDED.level, server = EXCLUDED.server, ",
            "account_id = EXCLUDED.account_id, ",
            "need_op = EXCLUDED.need_op, auto_op = EXCLUDED.auto_op, get_logs = EXCLUDED.get_logs, ",
            "use_notice = EXCLUDED.use_notice, email = EXCLUDED.email, suspended_until = EXCLUDED.suspended_until, ",
            "suspend_level = EXCLUDED.suspend_level, suspended_by = EXCLUDED.suspended_by, ",
            "suspend_reason = EXCLUDED.suspend_reason, updated_at = EXCLUDED.updated_at, ",
            "updated_by = EXCLUDED.updated_by RETURNING id"
        ))
        .bind(&account)
        .bind(level.as_i16())
        .bind(non_empty(Some(o.server.clone())))
        .bind(o.needop)
        .bind(o.autoop)
        .bind(o.getlogs)
        .bind(o.notice)
        .bind(non_empty(o.email.clone()))
        .bind(suspended_until)
        .bind(suspend_level)
        .bind(suspended_by)
        .bind(suspend_reason)
        .bind(when(o.last_updated))
        .bind(non_empty(o.last_updated_by.clone()))
        .bind(account_id)
        .fetch_one(&mut *conn)
        .await.context(|| format!("writing ccontrol.opers for {row}"))?;
        report.add("opers");
        // The masks are unsigned bit sets that GNUWorld stores in signed columns.
        let (access, saccess) = (o.access.cast_unsigned(), o.saccess.cast_unsigned());
        let overrides = right_overrides(level, access, saccess);
        // On a forced run the oper may already have overrides; any the masks do not call for would grant or deny
        // more than GNUWorld did, so they go.
        let keep: Vec<&str> = overrides.iter().map(|(command, _)| *command).collect();
        let removed = sqlx::query(
            "DELETE FROM ccontrol.oper_rights WHERE oper_id = $1 AND NOT (command = ANY($2))",
        )
        .bind(id)
        .bind(&keep)
        .execute(&mut *conn)
        .await
        .context(|| format!("removing stale ccontrol.oper_rights for {row}"))?
        .rows_affected();
        report.rights_removed += usize::try_from(removed).unwrap_or(usize::MAX);
        for (command, granted) in overrides {
            sqlx::query(
                "INSERT INTO ccontrol.oper_rights (oper_id, command, granted) VALUES ($1, $2, $3) \
                 ON CONFLICT (oper_id, command) DO UPDATE SET granted = EXCLUDED.granted",
            )
            .bind(id)
            .bind(command)
            .bind(granted)
            .execute(&mut *conn)
            .await
            .context(|| format!("writing ccontrol.oper_rights {command} for {row}"))?;
            report.add("oper_rights");
        }
    }
    Ok(())
}

async fn import_commands(
    conn: &mut PgConnection,
    commands: Vec<SrcCommand>,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("commands");
    // Aliases already taken in the target by other commands, so an imported one cannot collide with them.
    let existing: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT name, alias FROM ccontrol.commands")
            .fetch_all(&mut *conn)
            .await
            .context(|| "reading ccontrol.commands".to_owned())?;
    let mut aliases: BTreeMap<String, String> = existing
        .into_iter()
        .filter_map(|(name, alias)| Some((alias?, name)))
        .collect();
    for c in commands {
        let Some(info) = command_info(c.realname.trim()) else {
            report.skip("commands", &c.realname, "no such command in RustWorld");
            continue;
        };
        let mut alias = Some(c.name.trim().to_ascii_uppercase())
            .filter(|a| !a.is_empty() && a.as_str() != info.name);
        if let Some(a) = &alias {
            let taken = command_info(a).is_some()
                || aliases.get(a).is_some_and(|owner| owner != info.name)
                || a.contains(char::is_whitespace);
            if taken {
                report.skip(
                    "commands",
                    format!("{} alias {a}", info.name),
                    "the name is another command or alias, or not a single word; the alias is left out",
                );
                alias = None;
            }
        }
        let need_op = (c.needop != info.need_op).then_some(c.needop);
        let no_log = (c.nolog != info.no_log).then_some(c.nolog);
        let min_level = match i16::try_from(c.minlevel).ok().and_then(Level::from_i16) {
            Some(l) => (l != info.min_level).then_some(l.as_i16()),
            None => {
                report.skip(
                    "commands",
                    format!("{} minlevel {}", info.name, c.minlevel),
                    "not a level from 1 to 5; the default is kept",
                );
                None
            }
        };
        if alias.is_none()
            && !c.isdisabled
            && need_op.is_none()
            && no_log.is_none()
            && min_level.is_none()
        {
            // Nothing differs from the built-in defaults.
            continue;
        }
        if let Some(a) = &alias {
            aliases.insert(a.clone(), info.name.to_owned());
        }
        sqlx::query(
            "INSERT INTO ccontrol.commands (name, alias, disabled, need_op, no_log, min_level) \
             VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (name) DO UPDATE SET alias = EXCLUDED.alias, \
             disabled = EXCLUDED.disabled, need_op = EXCLUDED.need_op, no_log = EXCLUDED.no_log, \
             min_level = EXCLUDED.min_level",
        )
        .bind(info.name)
        .bind(alias)
        .bind(c.isdisabled)
        .bind(need_op)
        .bind(no_log)
        .bind(min_level)
        .execute(&mut *conn)
        .await.context(|| format!("writing ccontrol.commands {}", info.name))?;
        report.add("commands");
    }
    Ok(())
}

async fn import_glines(
    conn: &mut PgConnection,
    glines: Vec<SrcGline>,
    now_secs: i64,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("glines");
    let now_u = u64::try_from(now_secs).unwrap_or(0);
    for g in glines {
        let mask = g.host.trim().to_owned();
        // A channel G-line set without an expiry is permanent; every other G-line must still be in force.
        let expires_at = if mask.starts_with('#') && g.expiresat == 0 {
            None
        } else if i64::from(g.expiresat) > now_secs {
            Some(i64::from(g.expiresat))
        } else {
            report.skip("glines", &g.host, "expired");
            continue;
        };
        if mask.is_empty() {
            report.skip("glines", &g.host, "empty mask");
            continue;
        }
        let tracking_id = non_empty(g.trackingid)
            .map(|t| t.trim().to_owned())
            .unwrap_or_else(|| crate::gline::tracking_id(now_u));
        let set_at = i64::from(g.addedon);
        let updated_at = when(g.lastupdated).unwrap_or(set_at);
        sqlx::query(concat!(
            "INSERT INTO ccontrol.glines (mask, reason, set_by, set_at, expires_at, tracking_id, updated_at) ",
            "VALUES ($1, $2, $3, ",
            secs!(4),
            ", ",
            secs!(5),
            ", $6, ",
            secs!(7),
            ") ON CONFLICT (mask) DO UPDATE SET reason = EXCLUDED.reason, set_by = EXCLUDED.set_by, ",
            "set_at = EXCLUDED.set_at, expires_at = EXCLUDED.expires_at, tracking_id = EXCLUDED.tracking_id, ",
            "updated_at = EXCLUDED.updated_at"
        ))
        .bind(&mask)
        .bind(g.reason.unwrap_or_default())
        .bind(g.addedby)
        .bind(set_at)
        .bind(expires_at)
        .bind(tracking_id)
        .bind(updated_at)
        .execute(&mut *conn)
        .await.context(|| format!("writing ccontrol.glines {mask}"))?;
        report.add("glines");
    }
    Ok(())
}

async fn import_servers(
    conn: &mut PgConnection,
    servers: Vec<SrcServer>,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("servers");
    let mut seen = BTreeSet::new();
    for s in servers {
        let name = s.name.trim().to_ascii_lowercase();
        if name.is_empty() || name.contains(char::is_whitespace) {
            report.skip("servers", &s.name, "not a server name");
            continue;
        }
        if !seen.insert(name.clone()) {
            report.skip(
                "servers",
                &s.name,
                "the same name differing only in case was imported",
            );
            continue;
        }
        sqlx::query(concat!(
            "INSERT INTO ccontrol.servers (name, report_missing, last_linked, last_split, added_at) VALUES ($1, $2, ",
            secs!(3),
            ", ",
            secs!(4),
            ", coalesce(",
            secs!(5),
            ", now())) ON CONFLICT (name) DO UPDATE SET report_missing = EXCLUDED.report_missing, ",
            "last_linked = EXCLUDED.last_linked, last_split = EXCLUDED.last_split"
        ))
        .bind(&name)
        .bind(s.reportmissing)
        .bind(when(s.lastconnected))
        .bind(when(s.splitedon))
        .bind(when(s.addedon))
        .execute(&mut *conn)
        .await.context(|| format!("writing ccontrol.servers {name}"))?;
        report.add("servers");
    }
    Ok(())
}

async fn import_limits(
    conn: &mut PgConnection,
    isps: Vec<SrcIsp>,
    netblocks: Vec<SrcNetblock>,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("limit_groups");
    report.table("limit_netblocks");
    // GNUWorld's id of each imported group -> (its id in the target, its name).
    let mut groups: BTreeMap<i32, (i32, String)> = BTreeMap::new();
    for i in isps {
        let row = format!("{} (id {})", i.name, i.id);
        let name = i.name.trim().to_owned();
        if !crate::valid_group_name(&name) {
            report.skip(
                "ipLISPs",
                row,
                format!(
                    "not a group name (1 to {} characters, no spaces or control characters)",
                    crate::MAX_GROUP_NAME
                ),
            );
            continue;
        }
        let Some((v4, v6)) = clone_cidrs(i.clonecidr) else {
            report.skip(
                "ipLISPs",
                row,
                format!("clone cidr {} is not between 0 and 128", i.clonecidr),
            );
            continue;
        };
        if i.maxlimit <= 0 {
            report.skip(
                "ipLISPs",
                row,
                format!(
                    "connection limit {} cannot be stored (must be at least 1)",
                    i.maxlimit
                ),
            );
            continue;
        }
        // GNUWorld's ident limit 0 means none. No ident count can exceed the connection count, so the connection limit
        // is the same as none.
        let max_ident = if i.maxidentlimit > 0 {
            i.maxidentlimit
        } else {
            i.maxlimit
        };
        let id: i32 = sqlx::query_scalar(concat!(
            "INSERT INTO ccontrol.limit_groups (name, email, clone_cidr_v4, clone_cidr_v6, max_clones, max_ident, ",
            "force_count, gline_unidented, active, no_gline, is_group, added_by, added_at, modified_by, modified_at) ",
            "VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, ",
            secs!(13),
            ", $14, ",
            secs!(15),
            ") ON CONFLICT (name) DO UPDATE SET email = EXCLUDED.email, clone_cidr_v4 = EXCLUDED.clone_cidr_v4, ",
            "clone_cidr_v6 = EXCLUDED.clone_cidr_v6, max_clones = EXCLUDED.max_clones, ",
            "max_ident = EXCLUDED.max_ident, force_count = EXCLUDED.force_count, ",
            "gline_unidented = EXCLUDED.gline_unidented, active = EXCLUDED.active, no_gline = EXCLUDED.no_gline, ",
            "is_group = EXCLUDED.is_group, added_by = EXCLUDED.added_by, added_at = EXCLUDED.added_at, ",
            "modified_by = EXCLUDED.modified_by, modified_at = EXCLUDED.modified_at RETURNING id"
        ))
        .bind(&name)
        .bind(non_empty(Some(i.email)))
        .bind(v4)
        .bind(v6)
        .bind(i.maxlimit)
        .bind(max_ident)
        .bind(flag(i.forcecount))
        .bind(flag(i.glunidented))
        .bind(flag(i.active))
        .bind(flag(i.nogline))
        .bind(flag(i.isgroup))
        .bind(non_empty(Some(i.addedby)))
        .bind(when(i.addedon))
        .bind(non_empty(Some(i.lastmodby)))
        .bind(when(i.lastmodon))
        .fetch_one(&mut *conn)
        .await.context(|| format!("writing ccontrol.limit_groups {row}"))?;
        groups.insert(i.id, (id, name));
        report.add("limit_groups");
    }
    for nb in netblocks {
        let row = format!("{} (ispid {})", nb.cidr, nb.ispid);
        let Some((group_id, group)) = groups.get(&nb.ispid) else {
            report.skip("ipLNetblocks", row, "its group was not imported");
            continue;
        };
        let cidr = match Cidr::parse(nb.cidr.trim()) {
            Ok(c) => c,
            Err(e) => {
                report.skip("ipLNetblocks", row, format!("not a netblock: {e}"));
                continue;
            }
        };
        // A block may be shared by groups, as GNUWorld's stock default32 and default24 share 0.0.0.0/0; one the group
        // holds already (a seeded block, or an earlier import) is left as it is.
        let added = sqlx::query(concat!(
            "INSERT INTO ccontrol.limit_netblocks (cidr, group_id, added_by, added_at) VALUES ($1::cidr, $2, $3, ",
            secs!(4),
            ") ON CONFLICT (cidr, group_id) DO NOTHING"
        ))
        .bind(cidr.to_string())
        .bind(group_id)
        .bind(non_empty(Some(nb.addedby)))
        .bind(when(nb.addedon))
        .execute(&mut *conn)
        .await.context(|| format!("writing ccontrol.limit_netblocks {row} of group {group}"))?
        .rows_affected();
        if added > 0 {
            report.add("limit_netblocks");
        }
    }
    Ok(())
}

async fn import_nomode(
    conn: &mut PgConnection,
    channels: Vec<SrcBadChannel>,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("nomode_channels");
    let mut seen = BTreeSet::new();
    for c in channels {
        let name = casefold(c.name.trim());
        if !valid_channel(&name) {
            report.skip("BadChannels", &c.name, "not a channel name");
            continue;
        }
        if !seen.insert(name.clone()) {
            report.skip(
                "BadChannels",
                &c.name,
                "the same channel was imported under another case",
            );
            continue;
        }
        sqlx::query(
            "INSERT INTO ccontrol.nomode_channels (name, reason, added_by) VALUES ($1, $2, $3) \
             ON CONFLICT (name) DO UPDATE SET reason = EXCLUDED.reason, added_by = EXCLUDED.added_by",
        )
        .bind(&name)
        .bind(c.reason)
        .bind(c.addedby)
        .execute(&mut *conn)
        .await.context(|| format!("writing ccontrol.nomode_channels {name}"))?;
        report.add("nomode_channels");
    }
    Ok(())
}

/// The setting a GNUWorld Misc variable maps to and its value in the setting's text form; `None` for a variable
/// RustWorld has no setting for. GNUWorld keeps durations in seconds and `SGline` as 1 or 0.
fn misc_setting(varname: &str, value: i32) -> Option<(&'static str, String)> {
    let key = match varname.to_ascii_lowercase().as_str() {
        "glineburstcount" => "gline_burst_count",
        "glineburstinterval" => "gline_burst_interval",
        // GNUWorld's GTime is the length of the automatic G-lines only while CClonesGTime is not set (see
        // `import_misc`).
        "cclonesgtime" | "gtime" => "cclones_gline_time",
        "sgline" => return Some(("sync_network_glines", (value == 1).to_string())),
        _ => return None,
    };
    Some((key, value.to_string()))
}

async fn import_misc(
    conn: &mut PgConnection,
    misc: Vec<SrcMisc>,
    report: &mut Report,
) -> Result<(), ImportError> {
    report.table("settings");
    report.table("max_users");
    // GNUWorld G-lines excess connections for CClonesGTime, and falls back to GTime only when CClonesGTime is missing.
    let cclones_set = misc
        .iter()
        .any(|m| m.varname.eq_ignore_ascii_case("CClonesGTime") && m.value1.is_some());
    for m in misc {
        let row = format!(
            "{} = {}",
            m.varname,
            m.value1.map_or("NULL".to_owned(), |v| v.to_string())
        );
        if m.varname.eq_ignore_ascii_case("MaxUsers") {
            match (m.value1, m.value2) {
                (Some(count), Some(at)) if count > 0 => {
                    // Kept only when it beats the record already in the target.
                    let written = sqlx::query(concat!(
                        "INSERT INTO ccontrol.max_users (id, count, at) VALUES (1, $1, ",
                        secs!(2),
                        ") ON CONFLICT (id) DO UPDATE SET count = EXCLUDED.count, at = EXCLUDED.at ",
                        "WHERE ccontrol.max_users.count < EXCLUDED.count"
                    ))
                    .bind(count)
                    .bind(i64::from(at))
                    .execute(&mut *conn)
                    .await.context(|| "writing ccontrol.max_users".to_owned())?
                    .rows_affected();
                    if written > 0 {
                        report.add("max_users");
                    }
                }
                _ => report.skip("Misc", row, "no user record"),
            }
            continue;
        }
        let Some(value) = m.value1 else {
            report.skip("Misc", row, "no value");
            continue;
        };
        if m.varname.eq_ignore_ascii_case("GTime") && cclones_set {
            report.skip(
                "Misc",
                row,
                "CClonesGTime sets the automatic G-line length; GTime stands in for it only when it is missing",
            );
            continue;
        }
        let Some((key, text)) = misc_setting(&m.varname, value) else {
            report.skip("Misc", row, "RustWorld has no such setting");
            continue;
        };
        // Checked and normalised as CONFIG would.
        let text = match Settings::default().set(key, &text) {
            Ok(t) => t,
            Err(e) => {
                report.skip("Misc", row, e.to_string());
                continue;
            }
        };
        sqlx::query(
            "INSERT INTO ccontrol.settings (key, value) VALUES ($1, $2) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        )
        .bind(key)
        .bind(text)
        .execute(&mut *conn)
        .await
        .context(|| format!("writing ccontrol.settings {key}"))?;
        report.add("settings");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
