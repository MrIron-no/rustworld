//! Named PostgreSQL connection pools.
//!
//! Pools are created lazily and never fail startup: a database that is down or misconfigured
//! is reported as unhealthy and retried, it never exits the process. Pools can be added and replaced at runtime.

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard};
use std::time::Duration;

use rustworld_metrics::DbMetrics;
use serde::Deserialize;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, PgPool};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Interval between health checks of each pool.
pub const HEALTH_INTERVAL: Duration = Duration::from_secs(30);

/// Configuration of one named pool (`[database.<name>]`). Defaults match core's
/// `DatabaseConfig`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DbConfig {
    /// PostgreSQL connection URL. Never logged: it may carry a password.
    pub url: String,
    #[serde(default = "default_max_connections")]
    /// Upper bound on open connections (default 8).
    pub max_connections: u32,
    #[serde(default = "default_min_connections")]
    /// Connections kept open once established (default 1).
    pub min_connections: u32,
    #[serde(default = "default_connect_timeout_secs")]
    /// Bound on acquiring a connection, and on each health check (default 5).
    pub connect_timeout_secs: u64,
}

fn default_max_connections() -> u32 {
    8
}

fn default_min_connections() -> u32 {
    1
}

fn default_connect_timeout_secs() -> u64 {
    5
}

/// Connection options for `url`.
///
/// Query text is never logged above DEBUG: statements can embed user data, and operators
/// commonly run INFO or WARN in production with logs shipped elsewhere. sqlx logs slow
/// statements at WARN with the full SQL by default, so both statement levels are pinned to
/// DEBUG here.
fn connect_options(url: &str) -> Result<PgConnectOptions, sqlx::Error> {
    Ok(PgConnectOptions::from_str(url)?
        .log_statements(log::LevelFilter::Debug)
        .log_slow_statements(log::LevelFilter::Debug, Duration::from_secs(1)))
}

/// Health and usage of one named pool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbStatus {
    /// The pool's name, the `<name>` of its `[database.<name>]` section.
    pub name: String,
    /// Open connections, idle or in use.
    pub size: u32,
    /// Idle connections.
    pub idle: u32,
    /// Result of the last health check; `false` until the first check succeeds.
    pub healthy: bool,
    /// Error text of the last failed check, `None` while healthy.
    pub last_error: Option<String>,
    /// Round trip of the last successful `SELECT 1`, in milliseconds.
    pub latency_ms: Option<u64>,
}

#[derive(Debug, Default)]
struct Health {
    healthy: bool,
    last_error: Option<String>,
    latency_ms: Option<u64>,
}

struct Entry {
    name: String,
    /// What the pool was built from.
    config: DbConfig,
    /// `None` when the URL could not be parsed.
    pool: Option<PgPool>,
    timeout: Duration,
    health: Mutex<Health>,
    /// Where the health checks' acquire times and errors go.
    metrics: DbMetrics,
}

impl Entry {
    fn health(&self) -> MutexGuard<'_, Health> {
        // The lock is never held across an await or a panic point; recover if poisoned anyway.
        self.health.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn check(&self) {
        let Some(pool) = &self.pool else {
            // Invalid URL: the error was recorded at connect time and cannot change.
            return;
        };
        let start = Instant::now();
        // acquire_timeout bounds the connect; this bounds a hung query as well.
        let result = tokio::time::timeout(self.timeout + Duration::from_secs(1), async {
            let mut conn = pool.acquire().await?;
            self.metrics
                .acquired(&self.name, start.elapsed().as_secs_f64());
            sqlx::query("SELECT 1").execute(&mut *conn).await
        })
        .await;
        let error = match result {
            Ok(Ok(_)) => None,
            Ok(Err(e)) => Some(e.to_string()),
            Err(_) => Some("health check timed out".to_string()),
        };
        if error.is_some() {
            self.metrics.query_error(&self.name);
        }
        let was_healthy;
        {
            let mut h = self.health();
            was_healthy = h.healthy;
            match &error {
                None => {
                    let ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                    h.healthy = true;
                    h.last_error = None;
                    h.latency_ms = Some(ms);
                }
                Some(e) => {
                    h.healthy = false;
                    h.last_error = Some(e.clone());
                    h.latency_ms = None;
                }
            }
        }
        match error {
            Some(e) => tracing::error!(
                target: "rustworld::db",
                pool = %self.name,
                error = %e,
                "database health check failed; the pool keeps retrying"
            ),
            None if !was_healthy => tracing::info!(
                target: "rustworld::db",
                pool = %self.name,
                "database is healthy"
            ),
            None => {}
        }
    }

    fn status(&self) -> DbStatus {
        let (size, idle) = match &self.pool {
            Some(p) => (p.size(), u32::try_from(p.num_idle()).unwrap_or(u32::MAX)),
            None => (0, 0),
        };
        let h = self.health();
        DbStatus {
            name: self.name.clone(),
            size,
            idle,
            healthy: h.healthy,
            last_error: h.last_error.clone(),
            latency_ms: h.latency_ms,
        }
    }
}

struct Inner {
    entries: RwLock<BTreeMap<String, Arc<Entry>>>,
    /// The health-check task of each pool, by name.
    tasks: Mutex<BTreeMap<String, JoinHandle<()>>>,
    /// Where new pools' health checks record.
    metrics: DbMetrics,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let tasks = self.tasks.get_mut().unwrap_or_else(|e| e.into_inner());
        for task in tasks.values() {
            task.abort();
        }
    }
}

impl Inner {
    fn entries(&self) -> RwLockReadGuard<'_, BTreeMap<String, Arc<Entry>>> {
        // Plain data, consistent even if a writer panicked.
        self.entries.read().unwrap_or_else(|e| e.into_inner())
    }

    fn tasks(&self) -> MutexGuard<'_, BTreeMap<String, JoinHandle<()>>> {
        self.tasks.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The set of named pools. Cheap to clone; every clone sees the same pools, and health tasks stop when the last clone
/// is dropped.
///
/// Pools can be added, replaced and removed at runtime ([`DbRegistry::set`], [`DbRegistry::remove`]): a module's own
/// pool is set when the module loads.
#[derive(Clone)]
pub struct DbRegistry {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for DbRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbRegistry")
            .field("pools", &self.inner.entries().keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Builds the pool `name` from `cfg` (lazily: nothing connects yet). An invalid URL gives an entry without a pool,
/// reported unhealthy.
fn make_entry(name: &str, cfg: &DbConfig, metrics: &DbMetrics) -> Arc<Entry> {
    let timeout = Duration::from_secs(cfg.connect_timeout_secs);
    let result = connect_options(&cfg.url).map(|opts| {
        PgPoolOptions::new()
            .max_connections(cfg.max_connections)
            .min_connections(cfg.min_connections)
            .acquire_timeout(timeout)
            .connect_lazy_with(opts)
    });
    let (pool, health) = match result {
        Ok(pool) => (Some(pool), Health::default()),
        Err(e) => {
            // The URL itself is never logged: it may carry a password.
            tracing::error!(
                target: "rustworld::db",
                pool = %name,
                error = %e,
                "invalid database url; pool disabled"
            );
            let health = Health {
                healthy: false,
                last_error: Some(format!("invalid database url: {e}")),
                latency_ms: None,
            };
            (None, health)
        }
    };
    Arc::new(Entry {
        name: name.to_owned(),
        config: cfg.clone(),
        pool,
        timeout,
        health: Mutex::new(health),
        metrics: metrics.clone(),
    })
}

/// The health-check task of `entry`, if it has a pool.
fn spawn_health(entry: &Arc<Entry>) -> Option<JoinHandle<()>> {
    entry.pool.as_ref()?;
    let task_entry = Arc::clone(entry);
    Some(tokio::spawn(async move {
        let mut interval = tokio::time::interval(HEALTH_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            task_entry.check().await;
        }
    }))
}

impl DbRegistry {
    /// Creates every pool lazily and starts one health-check task per pool.
    /// Never fails: bad pools are reported through [`DbRegistry::status`].
    /// Must be called inside a tokio runtime.
    pub fn connect(configs: &BTreeMap<String, DbConfig>) -> DbRegistry {
        DbRegistry::connect_with_metrics(configs, DbMetrics::default())
    }

    /// [`DbRegistry::connect`], recording the health checks' acquire times and errors into `metrics` (pools added
    /// later with [`DbRegistry::set`] too).
    pub fn connect_with_metrics(
        configs: &BTreeMap<String, DbConfig>,
        metrics: DbMetrics,
    ) -> DbRegistry {
        let registry = DbRegistry {
            inner: Arc::new(Inner {
                entries: RwLock::new(BTreeMap::new()),
                tasks: Mutex::new(BTreeMap::new()),
                metrics,
            }),
        };
        for (name, cfg) in configs {
            registry.set(name, cfg);
        }
        registry
    }

    /// Sets the pool `name` to `cfg`: adds it (lazily, with its health-check task) if there is none, replaces it if it
    /// was built from another config, and keeps it if it was built from the same one. Returns whether a new pool was
    /// made. A replaced pool's connections close once nobody uses it any more. Must be called inside a tokio runtime.
    pub fn set(&self, name: &str, cfg: &DbConfig) -> bool {
        if self
            .inner
            .entries()
            .get(name)
            .is_some_and(|e| e.config == *cfg)
        {
            return false;
        }
        let entry = make_entry(name, cfg, &self.inner.metrics);
        let task = spawn_health(&entry);
        let mut tasks = self.inner.tasks();
        self.inner
            .entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_owned(), entry);
        let old = match task {
            Some(task) => tasks.insert(name.to_owned(), task),
            None => tasks.remove(name),
        };
        if let Some(old) = old {
            old.abort();
        }
        true
    }

    /// Removes the pool `name`; returns whether there was one.
    pub fn remove(&self, name: &str) -> bool {
        let mut tasks = self.inner.tasks();
        if let Some(task) = tasks.remove(name) {
            task.abort();
        }
        self.inner
            .entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name)
            .is_some()
    }

    /// The pool named `name`, if configured with a valid URL.
    pub fn get(&self, name: &str) -> Option<PgPool> {
        self.inner.entries().get(name)?.pool.clone()
    }

    /// Status of every pool, ordered by name.
    pub fn status(&self) -> Vec<DbStatus> {
        self.inner.entries().values().map(|e| e.status()).collect()
    }

    /// Runs a health check on every pool now, concurrently.
    pub async fn check_now(&self) {
        let entries: Vec<Arc<Entry>> = self.inner.entries().values().cloned().collect();
        futures::future::join_all(entries.iter().map(|e| e.check())).await;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn connect_options_log_statements_at_debug_only() {
        let opts = connect_options("postgres://rw:secret@127.0.0.1:5432/rw").unwrap();
        // sqlx keeps the log settings private; its Debug output is the only window onto them.
        let dbg = format!("{opts:?}");
        assert!(dbg.contains("statements_level: Debug"), "{dbg}");
        assert!(dbg.contains("slow_statements_level: Debug"), "{dbg}");
        assert!(!dbg.contains("Warn"), "{dbg}");
    }

    #[test]
    fn connect_options_reject_invalid_url() {
        assert!(connect_options("this is not a url").is_err());
    }
}
