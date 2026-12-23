//! The shared audit log: a durable record of operator actions (who ran which command, with what result), in the
//! spirit of GNUWorld's command log.
//!
//! A module records an action with [`Ctx::audit`](crate::Ctx::audit) and reads its own recent records back with
//! [`Ctx::audit_recent`](crate::Ctx::audit_recent) (the newest) or [`Ctx::audit_since`](crate::Ctx::audit_since) (the
//! oldest from a point in time on). Every record
//!
//! 1. is sanitised: every control character (CR, LF, NUL, ESC, DEL, the C1 controls, ...) becomes a space, and each
//!    field is cut (on a character boundary) to its cap
//!    ([`MAX_COMMAND`], [`MAX_ARGS`], [`MAX_ACTOR`], [`MAX_ACCOUNT`], [`MAX_OUTCOME`]);
//! 2. is always emitted as a tracing event at INFO under the target `audit::<instance>`, so it reaches the configured
//!    log sinks even without a database;
//! 3. with `[audit] database = "<pool>"` configured, is also queued for the table `rustworld_audit.audit`.
//!
//! Recording never blocks and never fails visibly. The queue holds at most [`QUEUE_CAP`] records; one writer task
//! inserts them in batches of up to [`BATCH_ROWS`] rows. When the database is unavailable the writer keeps the records
//! and retries with a growing backoff (up to [`MAX_BACKOFF`]); a full queue drops its oldest record to make room, counts
//! the drop and warns at most once a minute with the count. A batch the database rejects [`MAX_WRITE_ATTEMPTS`] times
//! in a row for a reason other than the connection (a row it will never accept) is dropped, counted and logged at
//! WARN, so it cannot hold up the records behind it.
//!
//! The migration that creates the table is compiled into the binary and runs when the writer starts. While the
//! database cannot be reached the migration is retried with the same backoff, records stay queued (within the cap) and
//! [`AuditLog::recent`] answers [`AuditError::NotReady`]. Only a permanent migration error (an applied migration that
//! was changed, is missing or is partly applied, or a migration that the database rejects) disables database writes
//! for the rest of the run: it is logged at ERROR, records are still traced, and reads answer
//! [`AuditError::Disabled`].
//!
//! Each record's time is taken when it is recorded, not when the writer manages to store it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustworld_db::DbError;
use serde::Serialize;
use sqlx::migrate::Migrator;
use sqlx::{PgPool, Postgres, QueryBuilder};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::Level;
use tracing::field::Value;

/// The schema the audit table lives in (with its own migration history).
pub const SCHEMA: &str = "rustworld_audit";

/// The most records waiting for the database; past it the oldest is dropped.
pub const QUEUE_CAP: usize = 10_000;

/// The most rows one `INSERT` writes.
pub const BATCH_ROWS: usize = 100;

/// The most records [`AuditLog::recent`] returns.
pub const MAX_RECENT: usize = 100;

/// The cap of a record's `command`, in bytes.
pub const MAX_COMMAND: usize = 64;
/// The cap of a record's `args`, in bytes.
pub const MAX_ARGS: usize = 1024;
/// The cap of a record's `actor`, in bytes.
pub const MAX_ACTOR: usize = 256;
/// The cap of a record's `outcome`, in bytes.
pub const MAX_OUTCOME: usize = 256;
/// The cap of a record's `actor_account`, in bytes (the same as the actor's).
pub const MAX_ACCOUNT: usize = 256;

/// The first retry delay after a failed write or a migration that could not reach the database; it doubles up to
/// [`MAX_BACKOFF`].
pub const MIN_BACKOFF: Duration = Duration::from_millis(500);
/// The longest retry delay after failed writes or migrations.
pub const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// How many times in a row a batch may fail for a reason other than the connection before it is dropped.
pub const MAX_WRITE_ATTEMPTS: u32 = 5;

/// The shortest interval between two WARNs about dropped records.
const DROP_WARN_INTERVAL: Duration = Duration::from_secs(60);

const TARGET: &str = "rustworld::audit";

/// The audit table migrations, compiled into the binary.
static MIGRATOR: Migrator = sqlx::migrate!("migrations/audit");

/// Creates or updates the audit table in [`SCHEMA`]. Running it again is a no-op.
///
/// When every migration is already applied (by version and checksum, as the migration history records it) nothing
/// runs at all, so a role with only `SELECT` and `INSERT` (and `SELECT` on the history table) can start the audit log
/// once the schema owner has migrated it. Otherwise the migrations run, which needs a role allowed to create the schema
/// and its tables.
pub async fn migrate(pool: &PgPool) -> Result<(), DbError> {
    if up_to_date(pool).await {
        return Ok(());
    }
    rustworld_db::migrate::run_embedded(pool, &MIGRATOR, SCHEMA).await
}

/// Whether the migration history in [`SCHEMA`] lists exactly the compiled-in migrations, each applied successfully
/// with the same checksum. Any error (no schema, no history table, no access) is `false`: the migrator then runs and
/// reports what is wrong.
async fn up_to_date(pool: &PgPool) -> bool {
    // A fixed, valid schema name: quoting it as an identifier is safe (identifiers cannot be bound).
    let sql = format!(
        "SELECT version, checksum, success FROM \"{SCHEMA}\"._sqlx_migrations ORDER BY version"
    );
    let applied: Vec<(i64, Vec<u8>, bool)> = match sqlx::query_as(&sql).fetch_all(pool).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::debug!(target: TARGET, error = %e, "audit migration history not readable; running the migrations");
            return false;
        }
    };
    let wanted: Vec<(i64, &[u8])> = MIGRATOR
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
        .map(|m| (m.version, m.checksum.as_ref()))
        .collect();
    applied.len() == wanted.len()
        && applied.iter().zip(&wanted).all(
            |((version, checksum, success), (want_version, want_checksum))| {
                *success && version == want_version && checksum.as_slice() == *want_checksum
            },
        )
}

/// One operator action, as a module records it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditRecord {
    /// The actor's account, if logged in.
    pub actor_account: Option<String>,
    /// Who acted: `nick!user@host`, or `api:<token name>` for the HTTP API.
    pub actor: String,
    /// The command name.
    pub command: String,
    /// The command's arguments (leave secrets such as passwords out).
    pub args: String,
    /// The result, if known (for example `ok` or an error text).
    pub outcome: Option<String>,
}

impl AuditRecord {
    /// The record as stored: every control character replaced with a space and every field cut to its cap on a
    /// character boundary.
    pub fn sanitised(self) -> AuditRecord {
        AuditRecord {
            actor_account: self.actor_account.map(|a| clean(&a, MAX_ACCOUNT)),
            actor: clean(&self.actor, MAX_ACTOR),
            command: clean(&self.command, MAX_COMMAND),
            args: clean(&self.args, MAX_ARGS),
            outcome: self.outcome.map(|o| clean(&o, MAX_OUTCOME)),
        }
    }
}

/// `s` with every control character (`char::is_control`) replaced by a space, cut to at most `max` bytes on a
/// character boundary.
fn clean(s: &str, max: usize) -> String {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end]
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// One stored record, as [`AuditLog::recent`] returns it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct AuditEntry {
    /// The row's id, increasing in insertion order.
    pub id: i64,
    /// When it was recorded, in milliseconds since the unix epoch.
    pub ts_unix_ms: i64,
    /// The actor's account, if logged in (see [`AuditRecord::actor_account`]).
    pub actor_account: Option<String>,
    /// Who acted (see [`AuditRecord::actor`]).
    pub actor: String,
    /// The command name.
    pub command: String,
    /// The command's arguments.
    pub args: String,
    /// The result, if one was recorded.
    pub outcome: Option<String>,
}

/// Errors reading the audit log.
#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    /// No `[audit]` database is configured.
    #[error("audit log not configured")]
    NotConfigured,
    /// The audit table migration has not succeeded yet (the database has not been reachable so far).
    #[error("audit log not ready")]
    NotReady,
    /// The audit table migration failed permanently; records are only traced.
    #[error("audit log disabled")]
    Disabled,
    /// The query failed.
    #[error("audit query failed: {0}")]
    Db(#[from] sqlx::Error),
}

/// A sanitised record waiting for the writer.
struct Queued {
    /// Assigned in recording order; the writer removes what it stored by sequence, so records dropped meanwhile do
    /// not confuse it.
    seq: u64,
    ts_unix_ms: i64,
    instance: String,
    rec: AuditRecord,
}

#[derive(Default)]
struct Queue {
    rows: VecDeque<Queued>,
    next_seq: u64,
    /// Records dropped since the start.
    dropped: u64,
    /// Records dropped since the last WARN.
    unreported: u64,
    last_warn: Option<Instant>,
}

impl Queue {
    /// WARNs about unreported drops, at most once per [`DROP_WARN_INTERVAL`].
    fn maybe_warn(&mut self) {
        if self.unreported == 0 {
            return;
        }
        let now = Instant::now();
        if self
            .last_warn
            .is_some_and(|t| now.duration_since(t) < DROP_WARN_INTERVAL)
        {
            return;
        }
        tracing::warn!(
            target: TARGET,
            dropped = self.unreported,
            total = self.dropped,
            "audit queue full: dropped the oldest records"
        );
        self.unreported = 0;
        self.last_warn = Some(now);
    }
}

struct Shared {
    pool: PgPool,
    queue: Mutex<Queue>,
    /// Wakes the writer when a record is queued.
    wake: Notify,
    /// Set when the startup migration failed permanently: records are traced only.
    disabled: AtomicBool,
    /// Set once the table is known to exist (the migration succeeded, or the caller vouched for it).
    ready: AtomicBool,
    /// Batches dropped after [`MAX_WRITE_ATTEMPTS`] failures, since the start.
    discarded: AtomicU64,
    /// Records discarded with those batches, since the start.
    discarded_records: AtomicU64,
    /// Records stored, since the start.
    written: AtomicU64,
    /// Failed `INSERT`s (each retried, or its batch discarded), since the start.
    write_failures: AtomicU64,
}

/// The audit log's database side: the bounded queue, its writer and the reader. Cheap to clone.
#[derive(Clone)]
pub struct AuditLog {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for AuditLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditLog")
            .field("queued", &self.queued())
            .field("dropped", &self.dropped())
            .field("disabled", &self.is_disabled())
            .field("ready", &self.is_ready())
            .finish_non_exhaustive()
    }
}

impl AuditLog {
    /// An audit log on `pool` whose table already exists, with an empty queue and no writer yet (see
    /// [`Self::spawn_writer`]; [`Self::start`] runs the migration first).
    pub fn new(pool: PgPool) -> AuditLog {
        AuditLog::with_ready(pool, true)
    }

    fn with_ready(pool: PgPool, ready: bool) -> AuditLog {
        AuditLog {
            shared: Arc::new(Shared {
                pool,
                queue: Mutex::new(Queue::default()),
                wake: Notify::new(),
                disabled: AtomicBool::new(false),
                ready: AtomicBool::new(ready),
                discarded: AtomicU64::new(0),
                discarded_records: AtomicU64::new(0),
                written: AtomicU64::new(0),
                write_failures: AtomicU64::new(0),
            }),
        }
    }

    /// An audit log on `pool` and its writer task, which first runs the migration. A migration that fails for want of
    /// a connection is retried with a backoff from [`MIN_BACKOFF`] to [`MAX_BACKOFF`] while records stay queued; a
    /// permanent migration error is logged, database writes are disabled and the task ends. The daemon carries on
    /// either way.
    pub fn start(pool: PgPool) -> (AuditLog, AuditWriter) {
        let log = AuditLog::with_ready(pool, false);
        let this = log.clone();
        let writer = AuditWriter::spawn(move |stop| async move {
            if this.migrate_until_ready(stop.clone()).await {
                this.write_loop(stop).await;
            }
        });
        (log, writer)
    }

    /// Runs the migration until it succeeds (`true`), fails permanently (writes disabled, `false`), or the writer is
    /// asked to stop with nothing queued (`false`).
    async fn migrate_until_ready(&self, mut stop: watch::Receiver<bool>) -> bool {
        let mut backoff = MIN_BACKOFF;
        let mut stopping = false;
        loop {
            match migrate(&self.shared.pool).await {
                Ok(()) => {
                    self.shared.ready.store(true, Ordering::SeqCst);
                    tracing::info!(target: TARGET, "audit log ready");
                    return true;
                }
                Err(e) if !is_transient_migration_error(&e) => {
                    tracing::error!(target: TARGET, error = %e, "audit log migration failed; audit records will not be stored");
                    self.disable();
                    return false;
                }
                Err(e) => {
                    tracing::warn!(
                        target: TARGET,
                        error = %e,
                        retry_in_ms = u64::try_from(backoff.as_millis()).unwrap_or(u64::MAX),
                        queued = self.queued(),
                        "cannot run the audit log migration yet; retrying"
                    );
                }
            }
            if stopping && self.queued() == 0 {
                return false;
            }
            if stopping {
                tokio::time::sleep(backoff).await;
            } else {
                tokio::select! {
                    () = tokio::time::sleep(backoff) => {}
                    changed = stop.changed() => stopping = changed.is_err() || *stop.borrow(),
                }
                if stopping && self.queued() == 0 {
                    return false;
                }
            }
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }
    }

    /// Starts the writer task without running the migration (the table must exist).
    pub fn spawn_writer(&self) -> AuditWriter {
        let this = self.clone();
        AuditWriter::spawn(move |stop| async move { this.write_loop(stop).await })
    }

    /// Stops queueing records and empties the queue; records are traced only from now on.
    pub fn disable(&self) {
        self.shared.disabled.store(true, Ordering::SeqCst);
        self.lock().rows.clear();
    }

    /// Whether database writes are off (the startup migration failed permanently).
    pub fn is_disabled(&self) -> bool {
        self.shared.disabled.load(Ordering::SeqCst)
    }

    /// Whether the audit table is known to exist (the startup migration succeeded).
    pub fn is_ready(&self) -> bool {
        self.shared.ready.load(Ordering::SeqCst)
    }

    /// Batches dropped because the database rejected them [`MAX_WRITE_ATTEMPTS`] times in a row, since the start.
    pub fn discarded(&self) -> u64 {
        self.shared.discarded.load(Ordering::SeqCst)
    }

    /// Records discarded with the batches counted by [`Self::discarded`], since the start.
    pub fn discarded_records(&self) -> u64 {
        self.shared.discarded_records.load(Ordering::Relaxed)
    }

    /// Records stored in the database, since the start.
    pub fn written(&self) -> u64 {
        self.shared.written.load(Ordering::Relaxed)
    }

    /// Failed writes (each retried, or its batch discarded after [`MAX_WRITE_ATTEMPTS`]), since the start.
    pub fn write_failures(&self) -> u64 {
        self.shared.write_failures.load(Ordering::Relaxed)
    }

    /// Records waiting for the database.
    pub fn queued(&self) -> usize {
        self.lock().rows.len()
    }

    /// Records dropped because the queue was full, since the start.
    pub fn dropped(&self) -> u64 {
        self.lock().dropped
    }

    /// Sanitises `rec`, emits it as a tracing event and queues it for the database. Never blocks.
    pub fn record(&self, instance: &str, rec: AuditRecord) {
        emit(Some(self), instance, rec);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.shared
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues an already sanitised record, dropping the oldest if the queue is full.
    fn enqueue(&self, instance: &str, rec: AuditRecord) {
        if self.is_disabled() {
            return;
        }
        let ts_unix_ms = i64::try_from(rustworld_util::time::now_unix_ms()).unwrap_or(i64::MAX);
        {
            let mut q = self.lock();
            if q.rows.len() >= QUEUE_CAP {
                q.rows.pop_front();
                q.dropped += 1;
                q.unreported += 1;
                q.maybe_warn();
            }
            let seq = q.next_seq;
            q.next_seq += 1;
            q.rows.push_back(Queued {
                seq,
                ts_unix_ms,
                instance: instance.to_owned(),
                rec,
            });
        }
        self.shared.wake.notify_one();
    }

    /// The newest records of `instance`, newest first; at most `limit`, and never more than [`MAX_RECENT`].
    pub async fn recent(
        &self,
        instance: &str,
        limit: usize,
    ) -> Result<Vec<AuditEntry>, AuditError> {
        if self.is_disabled() {
            return Err(AuditError::Disabled);
        }
        if !self.is_ready() {
            return Err(AuditError::NotReady);
        }
        let limit = i64::try_from(limit.min(MAX_RECENT)).unwrap_or(0);
        let rows = sqlx::query_as::<_, AuditEntry>(
            "SELECT id, (extract(epoch FROM ts) * 1000)::int8 AS ts_unix_ms, actor_account, actor, command, args, \
             outcome FROM rustworld_audit.audit WHERE instance = $1 ORDER BY ts DESC, id DESC LIMIT $2",
        )
        .bind(instance)
        .bind(limit)
        .fetch_all(&self.shared.pool)
        .await?;
        Ok(rows)
    }

    /// The records of `instance` made at or after `since_unix_ms`, oldest first; at most `limit`, and never more than
    /// [`MAX_RECENT`].
    pub async fn since(
        &self,
        instance: &str,
        since_unix_ms: i64,
        limit: usize,
    ) -> Result<Vec<AuditEntry>, AuditError> {
        if self.is_disabled() {
            return Err(AuditError::Disabled);
        }
        if !self.is_ready() {
            return Err(AuditError::NotReady);
        }
        let limit = i64::try_from(limit.min(MAX_RECENT)).unwrap_or(0);
        let rows = sqlx::query_as::<_, AuditEntry>(
            "SELECT id, (extract(epoch FROM ts) * 1000)::int8 AS ts_unix_ms, actor_account, actor, command, args, \
             outcome FROM rustworld_audit.audit WHERE instance = $1 AND ts >= to_timestamp($2::float8 / 1000) \
             ORDER BY ts ASC, id ASC LIMIT $3",
        )
        .bind(instance)
        .bind(since_unix_ms)
        .bind(limit)
        .fetch_all(&self.shared.pool)
        .await?;
        Ok(rows)
    }

    /// Writes queued records until `stop` is set and the queue is empty. Failed writes are retried after a backoff
    /// that doubles from [`MIN_BACKOFF`] to [`MAX_BACKOFF`]; the records stay queued meanwhile. A batch that fails
    /// [`MAX_WRITE_ATTEMPTS`] times in a row for a reason other than the connection is dropped.
    async fn write_loop(&self, mut stop: watch::Receiver<bool>) {
        let mut backoff = MIN_BACKOFF;
        // Consecutive failures of the current batch that were not about the connection.
        let mut rejected: u32 = 0;
        // Set once asked to stop, or once the `AuditWriter` is gone: the queue is then flushed and the task ends.
        let mut stopping = false;
        loop {
            let batch = self.next_batch();
            if batch.is_empty() {
                if stopping || *stop.borrow() {
                    return;
                }
                // A record queued since `next_batch` left a permit in `wake`, so this returns at once.
                tokio::select! {
                    _ = self.shared.wake.notified() => {}
                    changed = stop.changed() => stopping = changed.is_err() || *stop.borrow(),
                }
                continue;
            }
            let last = batch.iter().map(|r| r.seq).max().unwrap_or(0);
            match insert(&self.shared.pool, &batch).await {
                Ok(()) => {
                    backoff = MIN_BACKOFF;
                    rejected = 0;
                    self.lock().rows.retain(|r| r.seq > last);
                    let n = u64::try_from(batch.len()).unwrap_or(u64::MAX);
                    self.shared.written.fetch_add(n, Ordering::Relaxed);
                }
                Err(e) if !is_connection_error(&e) && rejected + 1 >= MAX_WRITE_ATTEMPTS => {
                    self.shared.write_failures.fetch_add(1, Ordering::Relaxed);
                    let n = u64::try_from(batch.len()).unwrap_or(u64::MAX);
                    self.shared
                        .discarded_records
                        .fetch_add(n, Ordering::Relaxed);
                    backoff = MIN_BACKOFF;
                    rejected = 0;
                    self.lock().rows.retain(|r| r.seq > last);
                    let total = self.shared.discarded.fetch_add(1, Ordering::SeqCst) + 1;
                    tracing::warn!(
                        target: TARGET,
                        error = %e,
                        records = batch.len(),
                        attempts = MAX_WRITE_ATTEMPTS,
                        discarded_batches = total,
                        "the database keeps rejecting a batch of audit records; dropped it"
                    );
                }
                Err(e) => {
                    self.shared.write_failures.fetch_add(1, Ordering::Relaxed);
                    if is_connection_error(&e) {
                        rejected = 0;
                    } else {
                        rejected += 1;
                    }
                    tracing::warn!(
                        target: TARGET,
                        error = %e,
                        retry_in_ms = u64::try_from(backoff.as_millis()).unwrap_or(u64::MAX),
                        queued = self.queued(),
                        "cannot store audit records; retrying"
                    );
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                }
            }
            self.lock().maybe_warn();
        }
    }

    /// A copy of the oldest [`BATCH_ROWS`] queued records.
    fn next_batch(&self) -> Vec<Queued> {
        self.lock()
            .rows
            .iter()
            .take(BATCH_ROWS)
            .map(|r| Queued {
                seq: r.seq,
                ts_unix_ms: r.ts_unix_ms,
                instance: r.instance.clone(),
                rec: r.rec.clone(),
            })
            .collect()
    }
}

/// Whether `e` is about reaching the database (a connection, I/O or pool problem, or a server that is not accepting
/// work right now) rather than about the statement: such errors go away when the database comes back.
fn is_connection_error(e: &sqlx::Error) -> bool {
    match e {
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::Protocol(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        // SQLSTATE classes 08 (connection exception), 53 (insufficient resources, such as too many connections),
        // 57P (the server is shutting down or starting up) and 3D000 (the database does not exist yet).
        sqlx::Error::Database(db) => db.code().is_some_and(|c| {
            c.starts_with("08") || c.starts_with("53") || c.starts_with("57P") || c == "3D000"
        }),
        _ => false,
    }
}

/// Whether a failed migration is worth retrying: only failures to reach the database. Everything else is permanent:
/// an applied migration that was changed (checksum mismatch), is missing from the binary or was partly applied, a
/// migration the database rejects, or an unusable schema or pool.
fn is_transient_migration_error(e: &DbError) -> bool {
    use sqlx::migrate::MigrateError;
    match e {
        DbError::Sqlx(e)
        | DbError::Migrate(MigrateError::Execute(e) | MigrateError::ExecuteMigration(e, _)) => {
            is_connection_error(e)
        }
        _ => false,
    }
}

/// One multi-row `INSERT` of `rows`, every value bound.
async fn insert(pool: &PgPool, rows: &[Queued]) -> Result<(), sqlx::Error> {
    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
        "INSERT INTO rustworld_audit.audit (ts, instance, actor_account, actor, command, args, outcome) ",
    );
    qb.push_values(rows, |mut b, r| {
        // Milliseconds as fractional seconds; `to_timestamp` takes double precision.
        #[allow(clippy::cast_precision_loss)]
        let secs = r.ts_unix_ms as f64 / 1000.0;
        b.push("to_timestamp(")
            .push_bind_unseparated(secs)
            .push_unseparated(")")
            .push_bind(r.instance.clone())
            .push_bind(r.rec.actor_account.clone())
            .push_bind(r.rec.actor.clone())
            .push_bind(r.rec.command.clone())
            .push_bind(r.rec.args.clone())
            .push_bind(r.rec.outcome.clone());
    });
    qb.build().execute(pool).await?;
    Ok(())
}

/// The audit log's writer task. [`AuditWriter::shutdown`] flushes what is queued and ends it.
pub struct AuditWriter {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl AuditWriter {
    fn spawn<F, Fut>(f: F) -> AuditWriter
    where
        F: FnOnce(watch::Receiver<bool>) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let (stop, rx) = watch::channel(false);
        AuditWriter {
            stop,
            task: tokio::spawn(f(rx)),
        }
    }

    /// Stops the writer once it has stored every queued record, waiting at most `deadline`; after that the task is
    /// aborted and what is still queued is lost (logged at WARN). `true` if the writer finished in time.
    pub async fn shutdown(self, deadline: Duration) -> bool {
        let AuditWriter { stop, mut task } = self;
        let _ = stop.send(true);
        match tokio::time::timeout(deadline, &mut task).await {
            Ok(_) => true,
            Err(_) => {
                task.abort();
                tracing::warn!(
                    target: TARGET,
                    "audit writer did not flush within {}ms; unwritten records are lost",
                    deadline.as_millis()
                );
                false
            }
        }
    }
}

/// The fields of an audit trace event. The audit target names the instance, so the event goes through the runtime
/// callsites of `crate::logevent` rather than `tracing::info!`.
static FIELDS: [&str; 6] = [
    "message",
    "actor_account",
    "actor",
    "command",
    "args",
    "outcome",
];

/// Emits `rec` at INFO under the target `audit::<instance>`. `rec` must already be sanitised.
fn trace(instance: &str, rec: &AuditRecord) {
    let message = format_args!("{} {}", rec.command, rec.args);
    let account = rec.actor_account.as_deref();
    let outcome = rec.outcome.as_deref();
    crate::logevent::emit(
        &format!("audit::{instance}"),
        Level::INFO,
        &FIELDS,
        [
            Some(&message as &dyn Value),
            account.as_ref().map(|a| a as &dyn Value),
            Some(&rec.actor.as_str() as &dyn Value),
            Some(&rec.command.as_str() as &dyn Value),
            Some(&rec.args.as_str() as &dyn Value),
            outcome.as_ref().map(|o| o as &dyn Value),
        ],
    );
}

/// What [`Ctx::audit`](crate::Ctx::audit) does: trace `rec` and, with an audit database, queue it.
pub(crate) fn emit(log: Option<&AuditLog>, instance: &str, rec: AuditRecord) {
    let rec = rec.sanitised();
    trace(instance, &rec);
    if let Some(log) = log {
        log.enqueue(instance, rec);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use tracing::Event;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use tracing_subscriber::{Layer, Registry};

    use super::*;
    use crate::{Ctx, CtxParts};

    /// Every event's target, level and fields.
    type Seen = Arc<Mutex<Vec<(String, Level, BTreeMap<String, String>)>>>;

    struct Capture(Seen);

    struct Fields(BTreeMap<String, String>);

    impl Visit for Fields {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.insert(field.name().to_owned(), format!("{value:?}"));
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.insert(field.name().to_owned(), value.to_owned());
        }
    }

    impl<S: tracing::Subscriber> Layer<S> for Capture {
        fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
            let mut fields = Fields(BTreeMap::new());
            event.record(&mut fields);
            let meta = event.metadata();
            self.0
                .lock()
                .unwrap()
                .push((meta.target().to_owned(), *meta.level(), fields.0));
        }
    }

    fn ctx(instance: &str, audit: Option<AuditLog>) -> Ctx {
        let (mut parts, _rx) = CtxParts::for_test(instance);
        parts.audit = audit;
        Ctx::new(parts)
    }

    #[tokio::test]
    async fn without_audit_the_record_is_traced_and_reading_is_not_configured() {
        let seen = Seen::default();
        let subscriber = Registry::default().with(Capture(Arc::clone(&seen)));
        let ctx = ctx("ops", None);
        tracing::subscriber::with_default(subscriber, || {
            ctx.audit(AuditRecord {
                actor_account: None,
                actor: "Bob!b@h".to_owned(),
                command: "KICK\r\n".to_owned(),
                args: "#chan bob".to_owned(),
                outcome: Some("ok".to_owned()),
            });
        });
        let audit: Vec<_> = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, ..)| t.starts_with("audit"))
            .cloned()
            .collect();
        assert_eq!(audit.len(), 1, "{audit:?}");
        let (target, level, fields) = &audit[0];
        assert_eq!(target, "audit::ops");
        assert_eq!(*level, Level::INFO);
        assert_eq!(fields["actor"], "Bob!b@h");
        assert_eq!(fields["command"], "KICK  ");
        assert_eq!(fields["args"], "#chan bob");
        assert_eq!(fields["outcome"], "ok");
        assert!(!fields.contains_key("actor_account"));

        assert!(matches!(
            ctx.audit_recent(10).await,
            Err(AuditError::NotConfigured)
        ));
    }

    #[tokio::test]
    async fn each_instance_traces_under_its_own_target() {
        let seen = Seen::default();
        let subscriber = Registry::default().with(Capture(Arc::clone(&seen)));
        tracing::subscriber::with_default(subscriber, || {
            for instance in ["a", "b", "a"] {
                ctx(instance, None).audit(AuditRecord::default());
            }
        });
        let targets: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|(t, ..)| t.clone())
            .filter(|t| t.starts_with("audit"))
            .collect();
        assert_eq!(targets, ["audit::a", "audit::b", "audit::a"]);
    }

    /// Through the daemon's logger: the record reaches a file sink, and the per-target levels filter it like any
    /// other target.
    #[test]
    fn the_logger_writes_and_filters_audit_targets() {
        let dir = std::env::temp_dir().join(format!("rw-audit-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg: rustworld_log::config::LogConfig = toml::from_str(&format!(
            "default = \"info\"\ntargets = {{ \"audit::quiet\" = \"off\" }}\n\
             [[sink]]\nkind = \"file\"\npath = \"{}\"\nformat = \"json\"\nrotation = \"never\"\n",
            dir.join("rw.log").display()
        ))
        .unwrap();
        let (sub, handle) = rustworld_log::build(&cfg).unwrap();
        tracing::subscriber::with_default(sub, || {
            for instance in ["loud", "quiet"] {
                ctx(instance, None).audit(AuditRecord {
                    actor: "api:deploy".to_owned(),
                    command: "REHASH".to_owned(),
                    ..AuditRecord::default()
                });
            }
        });
        drop(handle);
        let text = std::fs::read_to_string(dir.join("rw.log")).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 1, "{text}");
        assert_eq!(lines[0]["target"], "audit::loud");
        assert_eq!(lines[0]["level"], "INFO");
        assert_eq!(lines[0]["fields"]["actor"], "api:deploy");
        assert_eq!(lines[0]["fields"]["command"], "REHASH");
    }

    /// `Ctx::audit_recent` reads only the context's own instance (needs `RUSTWORLD_TEST_PG`).
    #[tokio::test]
    async fn ctx_reads_only_its_own_instance() {
        let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
            eprintln!("skipping ctx_reads_only_its_own_instance: RUSTWORLD_TEST_PG is not set");
            return;
        };
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        let name = format!("rw_audit_ctx_{}", std::process::id());
        sqlx::query(&format!("DROP DATABASE IF EXISTS {name}"))
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
            .unwrap();
        let base = url.rsplit_once('/').unwrap().0;
        let pool = sqlx::PgPool::connect(&format!("{base}/{name}"))
            .await
            .unwrap();
        let (log, writer) = AuditLog::start(pool.clone());
        let ops = ctx("ops", Some(log.clone()));
        let other = ctx("other", Some(log.clone()));
        ops.audit(AuditRecord {
            command: "MINE".to_owned(),
            ..AuditRecord::default()
        });
        other.audit(AuditRecord {
            command: "THEIRS".to_owned(),
            ..AuditRecord::default()
        });
        assert!(writer.shutdown(Duration::from_secs(10)).await);
        let mine = ops.audit_recent(10).await.unwrap();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].command, "MINE");
        let theirs = other.audit_recent(10).await.unwrap();
        assert_eq!(theirs.len(), 1);
        assert_eq!(theirs[0].command, "THEIRS");
        drop((ops, other, log));
        pool.close().await;
        sqlx::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
            .execute(&admin)
            .await
            .unwrap();
    }
}
