//! The notify triggers on GNUWorld's tables (spec decision 3): each insert, update and delete of a cached table, and
//! each insert into `webnotices`, sends a notification on [`CHANNEL`] with the table, the operation and the row's key,
//! never its data: `{"t":"<table>","op":"I|U|D","k":{...}}` ([`TABLES`] names each table's key columns; a text key
//! is cut to 200 characters). An update that changes a row's key also sends the old key (as `U`), so the old row is
//! seen gone.
//!
//! The function wraps `pg_notify` in an exception block: a failing notification (a payload over PostgreSQL's 8000
//! bytes, say) never aborts the writer's transaction, whoever the writer is (GNUWorld, cservice-api, psql).
//!
//! # Installation
//!
//! The module installs them at load ([`install`]), not by a migration: the core runs a module's migrations with
//! `search_path` set to its own schema only (crates/db/src/migrate.rs:99), and they have no down path. The objects of
//! RustWorld's own are in the schema [`SCHEMA`] (the function and the version table `meta`); the triggers, named
//! [`TRIGGER`], are on GNUWorld's tables, found in the schema of the search path that holds them. GNUWorld's own
//! triggers (`t_update_*`, `t_new_user`, `t_delete_*`) and their channels are left as they are. The `pending` and
//! `supporters` triggers are installed now, as the spec lists them, and read from phase 12 (the judge).
//!
//! The install takes as few locks as it can: it runs with `lock_timeout` 5 s, creates a trigger only on a table that
//! has none, and touches an existing one only on a version bump (or when it is disabled), with
//! `CREATE OR REPLACE TRIGGER` (PostgreSQL 14 and later; `DROP` and `CREATE` before 14). Creating a trigger needs the
//! `TRIGGER` privilege on the table; replacing one on a version bump needs the table's ownership. When the version
//! in `rustworld_cservice.meta` is current and every trigger is there and enabled, nothing is done.
//!
//! The same install, as SQL for a DBA, is `docs/mod/cservice-triggers.sql` ([`install_script`]); the uninstall
//! is `docs/mod/cservice-uninstall.sql` ([`uninstall_script`]). A database user without the privilege to install
//! gets [`Install::NoPrivilege`], naming the missing privilege, and an install that waits too long for a lock (or
//! deadlocks) gets [`Install::Locked`]: in both cases the module loads and syncs by its reconcile alone.
//!
//! # The `channel_mode` widening
//!
//! A step of its own after the install, [`widen_channel_mode`], widens GNUWorld's `channels.channel_mode` from
//! `VARCHAR(26)` to [`CHANNEL_MODE_WIDTH`] (specs/cservice-deviations.md V10, GNUWorld bug CS-72): SET MODE stores the
//! network channel's whole mode string, up to 52 characters from ircu2 (`+`, the 14 letters `tnspmirRDcCuMZ`, `k` and
//! `l`, a space, a 23-character key and its space, a 10-digit limit). It is the one change RustWorld makes to a
//! GNUWorld column. The column's width is read at every load (`information_schema.columns`, no version needed); below
//! 52 it is altered, in a transaction of its own, which in PostgreSQL changes only the catalogue (no table rewrite)
//! under a brief ACCESS EXCLUSIVE lock that [`LOCK_TIMEOUT_MS`] bounds. A column at 52 or wider, or `text`, is never
//! touched: the column is never narrowed. The alteration needs the ownership of `channels`; without it the widening
//! is [`Widen::NoPrivilege`], and a lock not had in time [`Widen::Locked`]. Neither touches the triggers, which a user
//! with TRIGGER rights but no ownership still installs: the module logs a warning and a SET MODE string longer than
//! the column fails to be stored. The install script widens the column too; the uninstall leaves it wide (narrowing
//! it could fail on stored rows; GNUWorld reads and writes it whole as a string).

use sqlx::PgPool;

/// The notification channel.
pub const CHANNEL: &str = "rustworld_cservice";

/// RustWorld's own schema.
pub const SCHEMA: &str = "rustworld_cservice";

/// The triggers' name, on every table.
pub const TRIGGER: &str = "rw_cs_notify";

/// The version of the install; a higher one is installed over a lower. **Bump it whenever [`FUNCTION`] or the trigger
/// definitions change**, or databases that have the old install keep it. 2: the function's fixed `search_path`.
pub const VERSION: i32 = 2;

/// The width `channels.channel_mode` is widened to (V10): the longest mode string SET MODE stores from ircu2.
pub const CHANNEL_MODE_WIDTH: i32 = 52;

/// How long the install waits for a lock before giving up ([`Install::Locked`]).
pub const LOCK_TIMEOUT_MS: u32 = 5000;

/// The tables with a trigger, their key columns, and whether the trigger fires on inserts only. `pending` and
/// `supporters` are unread until phase 12.
pub const TABLES: &[(&str, &[&str], bool)] = &[
    ("users", &["id"], false),
    ("channels", &["id"], false),
    ("levels", &["channel_id", "user_id"], false),
    ("bans", &["id", "channel_id"], false),
    ("users_fingerprints", &["fingerprint", "user_id"], false),
    ("ip_restrict", &["id", "user_id"], false),
    ("noreg", &["id"], false),
    ("whitelist", &["id"], false),
    ("glines", &["id"], false),
    ("pending", &["channel_id"], false),
    ("supporters", &["channel_id", "user_id"], false),
    ("webnotices", &["id"], true),
];

/// The advisory lock key that serialises two installs (two instances starting at once).
const LOCK_KEY: i64 = 0x7277_6373_6e74_6679;

/// The notify function: its arguments are the key columns.
pub const FUNCTION: &str = r#"CREATE OR REPLACE FUNCTION rustworld_cservice.notify() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $fn$
DECLARE
    row_new jsonb;
    row_old jsonb;
    key_new jsonb := '{}';
    key_old jsonb := '{}';
    col text;
    v jsonb;
BEGIN
    BEGIN
        IF TG_OP <> 'DELETE' THEN
            row_new := to_jsonb(NEW);
        END IF;
        IF TG_OP <> 'INSERT' THEN
            row_old := to_jsonb(OLD);
        END IF;
        FOREACH col IN ARRAY TG_ARGV LOOP
            IF row_new IS NOT NULL THEN
                v := row_new -> col;
                IF jsonb_typeof(v) = 'string' THEN
                    v := to_jsonb(left(v #>> '{}', 200));
                END IF;
                key_new := key_new || jsonb_build_object(col, v);
            END IF;
            IF row_old IS NOT NULL THEN
                v := row_old -> col;
                IF jsonb_typeof(v) = 'string' THEN
                    v := to_jsonb(left(v #>> '{}', 200));
                END IF;
                key_old := key_old || jsonb_build_object(col, v);
            END IF;
        END LOOP;
        IF TG_OP <> 'DELETE' THEN
            PERFORM pg_notify('rustworld_cservice',
                jsonb_build_object('t', TG_TABLE_NAME, 'op', left(TG_OP, 1), 'k', key_new)::text);
        END IF;
        IF TG_OP = 'DELETE' OR (TG_OP = 'UPDATE' AND key_old <> key_new) THEN
            PERFORM pg_notify('rustworld_cservice',
                jsonb_build_object('t', TG_TABLE_NAME, 'op', CASE WHEN TG_OP = 'DELETE' THEN 'D' ELSE 'U' END,
                    'k', key_old)::text);
        END IF;
    EXCEPTION WHEN OTHERS THEN
        -- A notification that cannot be sent must never fail the writer; the reconcile finds the change.
        NULL;
    END;
    RETURN NULL;
END;
$fn$"#;

/// `name` quoted as an SQL identifier.
fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// `table` in `schema` (unqualified, found by the search path, for `None`).
fn qualified(schema: Option<&str>, table: &str) -> String {
    match schema {
        Some(s) => format!("{}.{}", ident(s), ident(table)),
        None => table.to_owned(),
    }
}

/// A statement of the install and the privilege it needs.
struct Step {
    sql: String,
    privilege: String,
}

/// What an install finds in the database.
#[derive(Debug, Default)]
struct Found {
    /// The installed version, if any (or none readable).
    version: Option<i32>,
    /// The tables of [`TABLES`] that have the trigger, and whether it is enabled.
    triggers: std::collections::BTreeMap<String, bool>,
    /// Whether the server has `CREATE OR REPLACE TRIGGER` (PostgreSQL 14).
    replace: bool,
}

impl Found {
    /// Whether the function and the existing triggers are to be (re)installed.
    fn upgrade(&self) -> bool {
        self.version.is_none_or(|v| v < VERSION)
    }
}

/// `CREATE [OR REPLACE] TRIGGER` on `on` for `table`'s keys.
fn create_trigger(on: &str, keys: &[&str], insert_only: bool, replace: bool) -> String {
    let args: Vec<String> = keys.iter().map(|k| format!("'{k}'")).collect();
    let events = if insert_only {
        "INSERT"
    } else {
        "INSERT OR UPDATE OR DELETE"
    };
    let verb = if replace {
        "CREATE OR REPLACE TRIGGER"
    } else {
        "CREATE TRIGGER"
    };
    format!(
        "{verb} {TRIGGER} AFTER {events} ON {on} FOR EACH ROW EXECUTE FUNCTION {SCHEMA}.notify({})",
        args.join(", ")
    )
}

/// The install's statements for GNUWorld's tables in `schema` (`None`: on the search path) given what is `found`,
/// with the privilege each needs, named for the database `database`. Empty when the install is current.
fn steps(schema: Option<&str>, database: &str, found: &Found) -> Vec<Step> {
    let upgrade = found.upgrade();
    let mut steps = Vec::new();
    if upgrade {
        steps.push(Step {
            sql: format!("CREATE SCHEMA IF NOT EXISTS {SCHEMA}"),
            privilege: format!("CREATE on database {database}"),
        });
        steps.push(Step {
            sql: format!(
                "CREATE TABLE IF NOT EXISTS {SCHEMA}.meta (name text PRIMARY KEY, value integer NOT NULL)"
            ),
            privilege: format!("CREATE on schema {SCHEMA}"),
        });
        steps.push(Step {
            sql: FUNCTION.to_owned(),
            privilege: format!("CREATE on schema {SCHEMA} (and ownership of {SCHEMA}.notify)"),
        });
    }
    for (table, keys, insert_only) in TABLES {
        let on = qualified(schema, table);
        match found.triggers.get(*table) {
            None => steps.push(Step {
                sql: create_trigger(&on, keys, *insert_only, false),
                privilege: format!("TRIGGER on table {on} (or its ownership)"),
            }),
            Some(enabled) if upgrade || !enabled => {
                let privilege = format!("ownership of table {on} (to replace its trigger)");
                if found.replace {
                    steps.push(Step {
                        sql: create_trigger(&on, keys, *insert_only, true),
                        privilege,
                    });
                } else {
                    steps.push(Step {
                        sql: format!("DROP TRIGGER IF EXISTS {TRIGGER} ON {on}"),
                        privilege: privilege.clone(),
                    });
                    steps.push(Step {
                        sql: create_trigger(&on, keys, *insert_only, false),
                        privilege,
                    });
                }
            }
            Some(_) => {}
        }
    }
    if upgrade {
        steps.push(Step {
            sql: format!(
                "INSERT INTO {SCHEMA}.meta (name, value) VALUES ('triggers', {VERSION}) \
                 ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value"
            ),
            privilege: format!("INSERT and UPDATE on table {SCHEMA}.meta"),
        });
    }
    steps
}

/// The `channel_mode` widening of table `on` (V10).
fn widen_mode(on: &str) -> String {
    format!("ALTER TABLE {on} ALTER COLUMN channel_mode TYPE VARCHAR({CHANNEL_MODE_WIDTH})")
}

/// The install as one SQL script (`docs/mod/cservice-triggers.sql`), for GNUWorld's tables on the search path.
pub fn install_script() -> String {
    let mut out = String::from(
        "-- mod.cservice: the notify triggers RustWorld's X listens to and the channels.channel_mode widening\n\
         -- (docs/mod/cservice.md, \"The notify triggers\" and \"Database\").\n\
         -- Generated from crates/mod-cservice/src/store/notify.rs; a test checks that they agree.\n\
         -- Run as the owner of GNUWorld's tables (PostgreSQL 14 or later), with GNUWorld's schema on the search\n\
         -- path; it installs over an older version too:\n\
         --   psql -v ON_ERROR_STOP=1 -f cservice-triggers.sql <database>\n\
         -- Then grant the module's database user USAGE on schema rustworld_cservice and SELECT on\n\
         -- rustworld_cservice.meta. Undo with cservice-uninstall.sql (which leaves channel_mode wide).\n\
         BEGIN;\n",
    );
    // Every trigger as if present at an older version: `CREATE OR REPLACE` serves a fresh install and an upgrade.
    let found = Found {
        version: None,
        triggers: TABLES
            .iter()
            .map(|(t, _, _)| ((*t).to_owned(), true))
            .collect(),
        replace: true,
    };
    for step in steps(None, "", &found) {
        out.push_str(&step.sql);
        out.push_str(";\n");
    }
    // The widening only when the column is narrower (never narrowing a wider one or `text`), as
    // [`widen_channel_mode`] does.
    out.push_str(&format!(
        "DO $widen$ BEGIN\n\
         IF (SELECT character_maximum_length FROM information_schema.columns WHERE table_name = 'channels' \
         AND column_name = 'channel_mode' AND table_schema = ANY (current_schemas(false)) \
         ORDER BY array_position(current_schemas(false), table_schema::name) LIMIT 1) < {CHANNEL_MODE_WIDTH} THEN\n\
         {};\n\
         END IF;\n\
         END $widen$;\n",
        widen_mode("channels")
    ));
    out.push_str("COMMIT;\n");
    out
}

/// The uninstall as one SQL script (`docs/mod/cservice-uninstall.sql`): every trigger, then the schema; GNUWorld's
/// tables are left as they were, but `channels.channel_mode` stays wide (V10).
pub fn uninstall_script() -> String {
    let mut out = String::from(
        "-- mod.cservice: removes the notify triggers and RustWorld's schema rustworld_cservice, leaving GNUWorld's\n\
         -- tables as they were, except that channels.channel_mode stays as wide as the install made it (VARCHAR(52)):\n\
         -- narrowing it again could fail on stored rows, and GNUWorld runs on the wider column unchanged.\n\
         -- Generated from crates/mod-cservice/src/store/notify.rs; a test checks that they agree.\n\
         -- Run as the owner of GNUWorld's tables, with GNUWorld's schema on the search path:\n\
         --   psql -v ON_ERROR_STOP=1 -f cservice-uninstall.sql <database>\n\
         BEGIN;\n",
    );
    for (table, _, _) in TABLES {
        out.push_str(&format!("DROP TRIGGER IF EXISTS {TRIGGER} ON {table};\n"));
    }
    out.push_str(&format!(
        "DROP SCHEMA IF EXISTS {SCHEMA} CASCADE;\nCOMMIT;\n"
    ));
    out
}

/// What [`install`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// The triggers were installed (or brought to [`VERSION`]).
    Installed,
    /// They were already there at [`VERSION`].
    Current,
    /// The database user may not install them: the privilege missing and the database's message.
    NoPrivilege {
        /// The privilege, as `GRANT` names it, and its object.
        privilege: String,
        /// PostgreSQL's message.
        message: String,
    },
    /// The install waited longer than [`LOCK_TIMEOUT_MS`] for a lock, or deadlocked: PostgreSQL's message.
    Locked {
        /// PostgreSQL's message.
        message: String,
    },
}

/// The schema of the search path that holds GNUWorld's `users` table.
async fn gnuworld_schema(pool: &PgPool) -> Result<String, sqlx::Error> {
    schema_of(pool, "users").await
}

/// The first schema of the search path that holds a table named `table`.
async fn schema_of(pool: &PgPool, table: &str) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT table_schema::text FROM information_schema.tables \
         WHERE table_name = $1 AND table_schema = ANY (current_schemas(false)) \
         ORDER BY array_position(current_schemas(false), table_schema::name) LIMIT 1",
    )
    .bind(table)
    .fetch_one(pool)
    .await
}

/// What is installed in the database of `conn` for GNUWorld's tables in `schema`. An unreadable `meta` (a schema
/// installed by a DBA without a grant to this user) is the error.
async fn survey(conn: &mut sqlx::PgConnection, schema: &str) -> Result<Found, sqlx::Error> {
    let mut found = survey_triggers_only(conn, schema).await?;
    let meta: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('rustworld_cservice.meta')::text")
            .fetch_one(&mut *conn)
            .await?;
    if meta.is_some() {
        found.version =
            sqlx::query_scalar("SELECT value FROM rustworld_cservice.meta WHERE name = 'triggers'")
                .fetch_optional(&mut *conn)
                .await?;
    }
    Ok(found)
}

/// Whether `e` is PostgreSQL's `insufficient_privilege` (42501).
fn denied(e: &sqlx::Error) -> bool {
    code(e).is_some_and(|c| c == "42501")
}

/// Whether `e` is a lock wait that timed out (`lock_not_available`, 55P03) or a deadlock (40P01).
fn locked(e: &sqlx::Error) -> bool {
    code(e).is_some_and(|c| c == "55P03" || c == "40P01")
}

/// The SQLSTATE of `e`, if PostgreSQL's.
fn code(e: &sqlx::Error) -> Option<String> {
    e.as_database_error()
        .and_then(|d| d.code())
        .map(|c| c.into_owned())
}

/// PostgreSQL's message of `e`.
fn message(e: &sqlx::Error) -> String {
    e.as_database_error()
        .map(|d| d.message().to_owned())
        .unwrap_or_else(|| e.to_string())
}

/// Installs the triggers, in one transaction, unless they are current (see the module documentation). A refusal for
/// want of a privilege is [`Install::NoPrivilege`], a lock not had within [`LOCK_TIMEOUT_MS`] (or a deadlock)
/// [`Install::Locked`]; any other failure is the error.
pub async fn install(pool: &PgPool) -> Result<Install, sqlx::Error> {
    install_waiting(pool, LOCK_TIMEOUT_MS).await
}

/// [`install`] waiting at most `lock_timeout_ms` for each lock.
pub(crate) async fn install_waiting(
    pool: &PgPool,
    lock_timeout_ms: u32,
) -> Result<Install, sqlx::Error> {
    let schema = gnuworld_schema(pool).await?;
    let database: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(pool)
        .await?;
    let mut tx = pool.begin().await?;
    sqlx::query(&format!("SET LOCAL lock_timeout = '{lock_timeout_ms}ms'"))
        .execute(&mut *tx)
        .await?;
    if let Err(e) = sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *tx)
        .await
    {
        if locked(&e) {
            return Ok(Install::Locked {
                message: message(&e),
            });
        }
        return Err(e);
    }
    // A schema installed by a DBA without a grant of its use to this user reads as not installed; the install then
    // names the privilege it lacks. The savepoint keeps the transaction usable after such a refusal.
    sqlx::query("SAVEPOINT rw_cs_check")
        .execute(&mut *tx)
        .await?;
    let found = match survey(&mut tx, &schema).await {
        Ok(found) => found,
        Err(e) if denied(&e) => {
            sqlx::query("ROLLBACK TO SAVEPOINT rw_cs_check")
                .execute(&mut *tx)
                .await?;
            survey_triggers_only(&mut tx, &schema).await?
        }
        Err(e) => return Err(e),
    };
    let steps = steps(Some(&schema), &database, &found);
    if steps.is_empty() {
        tx.commit().await?;
        return Ok(Install::Current);
    }
    for step in steps {
        if let Err(e) = sqlx::query(&step.sql).execute(&mut *tx).await {
            let outcome = if denied(&e) {
                Install::NoPrivilege {
                    privilege: step.privilege,
                    message: message(&e),
                }
            } else if locked(&e) {
                Install::Locked {
                    message: message(&e),
                }
            } else {
                return Err(e);
            };
            tx.rollback().await?;
            return Ok(outcome);
        }
    }
    tx.commit().await?;
    Ok(Install::Installed)
}

/// What [`survey`] finds but the version: the server's version and the triggers.
async fn survey_triggers_only(
    conn: &mut sqlx::PgConnection,
    schema: &str,
) -> Result<Found, sqlx::Error> {
    let version_num: String = sqlx::query_scalar("SHOW server_version_num")
        .fetch_one(&mut *conn)
        .await?;
    let tables: Vec<&str> = TABLES.iter().map(|(t, _, _)| *t).collect();
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT c.relname::text, t.tgenabled <> 'D' FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE t.tgname = $1 AND n.nspname = $2 AND c.relname = ANY ($3)",
    )
    .bind(TRIGGER)
    .bind(schema)
    .bind(&tables)
    .fetch_all(&mut *conn)
    .await?;
    Ok(Found {
        version: None,
        triggers: rows.into_iter().collect(),
        replace: version_num.parse::<u32>().is_ok_and(|v| v >= 140_000),
    })
}

/// What [`widen_channel_mode`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Widen {
    /// `channels.channel_mode` was widened to [`CHANNEL_MODE_WIDTH`].
    Widened,
    /// It was already that wide or wider, or `text`, or there is no such column: nothing done.
    Current,
    /// The database user may not alter the column (it does not own `channels`): PostgreSQL's message.
    NoPrivilege {
        /// PostgreSQL's message.
        message: String,
    },
    /// The alteration waited longer than [`LOCK_TIMEOUT_MS`] for its lock on `channels`, or deadlocked: PostgreSQL's
    /// message.
    Locked {
        /// PostgreSQL's message.
        message: String,
    },
}

/// Widens GNUWorld's `channels.channel_mode` to [`CHANNEL_MODE_WIDTH`] when it is narrower (V10; see the module
/// documentation), in a transaction of its own, apart from the trigger install. A refusal for want of the table's
/// ownership is [`Widen::NoPrivilege`], a lock not had within [`LOCK_TIMEOUT_MS`] (or a deadlock) [`Widen::Locked`];
/// any other failure is the error.
pub async fn widen_channel_mode(pool: &PgPool) -> Result<Widen, sqlx::Error> {
    widen_channel_mode_waiting(pool, LOCK_TIMEOUT_MS).await
}

/// [`widen_channel_mode`] waiting at most `lock_timeout_ms` for its lock.
pub(crate) async fn widen_channel_mode_waiting(
    pool: &PgPool,
    lock_timeout_ms: u32,
) -> Result<Widen, sqlx::Error> {
    // `channels` found as the install script finds it (cservice-triggers.sql), not through `users`.
    let schema = schema_of(pool, "channels").await?;
    let mut tx = pool.begin().await?;
    sqlx::query(&format!("SET LOCAL lock_timeout = '{lock_timeout_ms}ms'"))
        .execute(&mut *tx)
        .await?;
    // No row: no such column (which the schema check refuses); a `NULL` width: `text`.
    let width: Option<Option<i32>> = sqlx::query_scalar(
        "SELECT character_maximum_length::int4 FROM information_schema.columns \
         WHERE table_schema = $1 AND table_name = 'channels' AND column_name = 'channel_mode'",
    )
    .bind(&schema)
    .fetch_optional(&mut *tx)
    .await?;
    if !width.flatten().is_some_and(|w| w < CHANNEL_MODE_WIDTH) {
        tx.commit().await?;
        return Ok(Widen::Current);
    }
    let sql = widen_mode(&qualified(Some(&schema), "channels"));
    if let Err(e) = sqlx::query(&sql).execute(&mut *tx).await {
        let outcome = if denied(&e) {
            Widen::NoPrivilege {
                message: message(&e),
            }
        } else if locked(&e) {
            Widen::Locked {
                message: message(&e),
            }
        } else {
            return Err(e);
        };
        tx.rollback().await?;
        return Ok(outcome);
    }
    tx.commit().await?;
    Ok(Widen::Widened)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
