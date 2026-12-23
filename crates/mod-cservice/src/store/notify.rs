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
//! triggers (`t_update_*`, `t_new_user`, `t_delete_*`) and their channels are left as they are. A version in
//! `rustworld_cservice.meta` skips the work when it is current and every trigger is there.
//!
//! The same install, as SQL for a DBA, is `docs/mod/cservice-triggers.sql` ([`install_script`]); the uninstall
//! is `docs/mod/cservice-uninstall.sql` ([`uninstall_script`]). A database user without the privilege to install
//! gets [`Install::NoPrivilege`], naming the missing privilege: the module then loads and syncs by its reconcile
//! alone.

use sqlx::PgPool;

/// The notification channel.
pub const CHANNEL: &str = "rustworld_cservice";

/// RustWorld's own schema.
pub const SCHEMA: &str = "rustworld_cservice";

/// The triggers' name, on every table.
pub const TRIGGER: &str = "rw_cs_notify";

/// The version of the install; a higher one is installed over a lower.
pub const VERSION: i32 = 1;

/// The tables with a trigger, their key columns, and whether the trigger fires on inserts only.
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
const FUNCTION: &str = r#"CREATE OR REPLACE FUNCTION rustworld_cservice.notify() RETURNS trigger
LANGUAGE plpgsql AS $fn$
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

/// The install's statements for GNUWorld's tables in `schema` (`None`: on the search path), with the privilege each
/// needs, named for the database `database`.
fn steps(schema: Option<&str>, database: &str) -> Vec<Step> {
    let mut steps = vec![
        Step {
            sql: format!("CREATE SCHEMA IF NOT EXISTS {SCHEMA}"),
            privilege: format!("CREATE on database {database}"),
        },
        Step {
            sql: format!(
                "CREATE TABLE IF NOT EXISTS {SCHEMA}.meta (name text PRIMARY KEY, value integer NOT NULL)"
            ),
            privilege: format!("CREATE on schema {SCHEMA}"),
        },
        Step {
            sql: FUNCTION.to_owned(),
            privilege: format!("CREATE on schema {SCHEMA}"),
        },
    ];
    for (table, keys, insert_only) in TABLES {
        let on = qualified(schema, table);
        let privilege = format!("TRIGGER on table {on} (or its ownership)");
        steps.push(Step {
            sql: format!("DROP TRIGGER IF EXISTS {TRIGGER} ON {on}"),
            privilege: privilege.clone(),
        });
        let args: Vec<String> = keys.iter().map(|k| format!("'{k}'")).collect();
        let events = if *insert_only {
            "INSERT"
        } else {
            "INSERT OR UPDATE OR DELETE"
        };
        steps.push(Step {
            sql: format!(
                "CREATE TRIGGER {TRIGGER} AFTER {events} ON {on} FOR EACH ROW EXECUTE FUNCTION {SCHEMA}.notify({})",
                args.join(", ")
            ),
            privilege,
        });
    }
    steps.push(Step {
        sql: format!(
            "INSERT INTO {SCHEMA}.meta (name, value) VALUES ('triggers', {VERSION}) \
             ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value"
        ),
        privilege: format!("INSERT and UPDATE on table {SCHEMA}.meta"),
    });
    steps
}

/// The install as one SQL script (`docs/mod/cservice-triggers.sql`), for GNUWorld's tables on the search path.
pub fn install_script() -> String {
    let mut out = String::from(
        "-- mod.cservice: the notify triggers RustWorld's X listens to (docs/mod/cservice.md, \"The notify triggers\").\n\
         -- Generated from crates/mod-cservice/src/store/notify.rs; a test checks that they agree.\n\
         -- Run as the owner of GNUWorld's tables, with GNUWorld's schema on the search path:\n\
         --   psql -v ON_ERROR_STOP=1 -f cservice-triggers.sql <database>\n\
         -- Then grant the module's database user USAGE on schema rustworld_cservice and SELECT on\n\
         -- rustworld_cservice.meta. Undo with cservice-uninstall.sql.\n\
         BEGIN;\n",
    );
    for step in steps(None, "") {
        out.push_str(&step.sql);
        out.push_str(";\n");
    }
    out.push_str("COMMIT;\n");
    out
}

/// The uninstall as one SQL script (`docs/mod/cservice-uninstall.sql`): every trigger, then the schema; GNUWorld's
/// tables are left as they were.
pub fn uninstall_script() -> String {
    let mut out = String::from(
        "-- mod.cservice: removes the notify triggers and RustWorld's schema rustworld_cservice, leaving GNUWorld's\n\
         -- tables as they were. Generated from crates/mod-cservice/src/store/notify.rs; a test checks that they agree.\n\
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
}

/// The schema of the search path that holds GNUWorld's `users` table.
async fn gnuworld_schema(pool: &PgPool) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT table_schema::text FROM information_schema.tables \
         WHERE table_name = 'users' AND table_schema = ANY (current_schemas(false)) \
         ORDER BY array_position(current_schemas(false), table_schema::name) LIMIT 1",
    )
    .fetch_one(pool)
    .await
}

/// Whether the install is current in the database of `conn`: the version is [`VERSION`] or higher, and every table
/// of [`TABLES`] in `schema` has its trigger.
async fn is_current(conn: &mut sqlx::PgConnection, schema: &str) -> Result<bool, sqlx::Error> {
    let meta: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('rustworld_cservice.meta')::text")
            .fetch_one(&mut *conn)
            .await?;
    if meta.is_none() {
        return Ok(false);
    }
    let version: Option<i32> =
        sqlx::query_scalar("SELECT value FROM rustworld_cservice.meta WHERE name = 'triggers'")
            .fetch_optional(&mut *conn)
            .await?;
    if version.is_none_or(|v| v < VERSION) {
        return Ok(false);
    }
    let tables: Vec<&str> = TABLES.iter().map(|(t, _, _)| *t).collect();
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE t.tgname = $1 AND n.nspname = $2 AND c.relname = ANY ($3)",
    )
    .bind(TRIGGER)
    .bind(schema)
    .bind(&tables)
    .fetch_one(&mut *conn)
    .await?;
    Ok(usize::try_from(count).is_ok_and(|n| n == TABLES.len()))
}

/// Whether `e` is PostgreSQL's `insufficient_privilege` (42501).
fn denied(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|c| c == "42501")
}

/// Installs the triggers, in one transaction, unless they are current. A refusal for want of a privilege is
/// [`Install::NoPrivilege`]; any other failure is the error.
pub async fn install(pool: &PgPool) -> Result<Install, sqlx::Error> {
    let schema = gnuworld_schema(pool).await?;
    let database: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(pool)
        .await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    // A schema installed by a DBA without a grant of its use to this user reads as not current; the install then
    // names the privilege it lacks. The savepoint keeps the transaction usable after such a refusal.
    sqlx::query("SAVEPOINT rw_cs_check")
        .execute(&mut *tx)
        .await?;
    match is_current(&mut tx, &schema).await {
        Ok(true) => {
            tx.commit().await?;
            return Ok(Install::Current);
        }
        Ok(false) => {}
        Err(e) if denied(&e) => {
            sqlx::query("ROLLBACK TO SAVEPOINT rw_cs_check")
                .execute(&mut *tx)
                .await?;
        }
        Err(e) => return Err(e),
    }
    for step in steps(Some(&schema), &database) {
        if let Err(e) = sqlx::raw_sql(&step.sql).execute(&mut *tx).await {
            if denied(&e) {
                let message = e
                    .as_database_error()
                    .map(|d| d.message().to_owned())
                    .unwrap_or_default();
                tx.rollback().await?;
                return Ok(Install::NoPrivilege {
                    privilege: step.privilege,
                    message,
                });
            }
            return Err(e);
        }
    }
    tx.commit().await?;
    Ok(Install::Installed)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
