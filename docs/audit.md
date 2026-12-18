# Audit log

Where modules record operator actions, and how to store and protect the records. The endpoint that reads them is
in [api.md](api.md#core-endpoints).

Modules record operator actions (who ran which command, with which arguments and result) in a shared audit log. Every
record is logged at INFO under the target `audit::<instance>`, so the configured sinks and levels apply (for example
`targets = { "audit" = "info" }`, or a file sink). With `[audit] database = "<pool>"` (see
[config.md](config.md#audit-optional)) records are also stored in PostgreSQL, in the table `rustworld_audit.audit`:

| Column | Content |
|---|---|
| `id` | Increasing record id |
| `ts` | When the module recorded it |
| `instance` | The module instance that recorded it |
| `actor_account` | The actor's account, or `NULL` |
| `actor` | `nick!user@host`, or `api:<token name>` for the HTTP API (at most 256 bytes) |
| `command` | The command (at most 64 bytes) |
| `args` | Its arguments (at most 1024 bytes); modules leave secrets such as passwords out |
| `outcome` | The result, or `NULL` (at most 256 bytes) |

Control characters (CR, LF, NUL, tab, ESC and the rest) are replaced by spaces and over-long fields are cut before
storage. Records are written in batches by one background task. While the database is unavailable up to 10 000
records wait in memory and are retried; beyond that the oldest are dropped, with a WARN on `rustworld::audit` at most
once a minute giving the count. A batch the database rejects 5 times in a row for a reason other than the connection
(for example a trigger or constraint you added) is dropped with a WARN, so it cannot hold up the records behind it.
At shutdown the daemon waits at most 5 s for the queue to be written.

The table is created at start. If the database cannot be reached then, the daemon keeps retrying (every 0.5 s,
doubling up to 30 s) while records wait in memory, and audit reads answer 503 `audit log not ready` until it
succeeds. Only a permanent migration error (an applied audit migration was changed or is missing) turns database
storage off until the next restart: it is logged at ERROR and audit reads answer 503 `audit log disabled`.
`[audit]` is read at start only; changing it needs a restart.

Read an instance's records with `GET /api/core/audit?instance=<i>&limit=<n>`: `instance` is required, `limit`
defaults to 20 and is cut to 100. The token needs `core` read access and `<i>` (or `"*"`) in its `modules`.

```json
[
  { "id": 42, "ts_unix_ms": 1765900000000, "actor_account": "alice", "actor": "Alice!a@host.example",
    "command": "KICK", "args": "#help spammer", "outcome": "ok" }
]
```

## A dedicated audit role

Give the audit log a `[database.*]` pool of its own (for example `[database.audit]`) whose role may only add and read
records, and let **no** module use that pool (no `[core] database` naming it). A module whose pool shares the audit
log's role could otherwise rewrite or delete the records of what its own operators did. The daemon warns at start and on rehash
(`audit.database "<pool>" is also used by module(s) ...`) when the audit pool is also a module's pool; it is not an
error.

Creating the table needs the schema owner, so run the migration once with an owner role, then switch to the
restricted role. As a PostgreSQL superuser (adapt names and passwords):

```sql
CREATE ROLE rw_audit_owner LOGIN PASSWORD '...';
CREATE ROLE rw_audit LOGIN PASSWORD '...';
GRANT CREATE ON DATABASE rustworld TO rw_audit_owner;
```

Start RustWorld once with `[database.audit] url` connecting as `rw_audit_owner` (it creates the schema
`rustworld_audit`, the table and its migration history; `audit log ready` on `rustworld::audit` says it is done), or
run the binary's migration with any role that may create the schema. Then, as `rw_audit_owner`:

```sql
GRANT USAGE ON SCHEMA rustworld_audit TO rw_audit;
GRANT SELECT, INSERT ON rustworld_audit.audit TO rw_audit;
GRANT USAGE ON SEQUENCE rustworld_audit.audit_id_seq TO rw_audit;
GRANT SELECT ON rustworld_audit._sqlx_migrations TO rw_audit;
```

and point `[database.audit] url` at `rw_audit`. At every start the daemon checks the migration history; when it is
current nothing is run, so `rw_audit` needs no more than the grants above. A release that adds an audit migration
needs one start with the owner role again (until then the restricted role cannot migrate, and audit reads answer
`audit log not ready` while it retries). `rw_audit` cannot `UPDATE`, `DELETE` or `TRUNCATE` the table; pruning
(below) is done as `rw_audit_owner`.

```toml
[database.audit]
url = "postgres://rw_audit@localhost/rustworld"
max_connections = 2

[audit]
database = "audit"
```

**Retention is your job.** The daemon never deletes audit records. Prune old rows yourself, for example daily from
cron: `DELETE FROM rustworld_audit.audit WHERE ts < now() - interval '1 year';`.
