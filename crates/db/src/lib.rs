//! RustWorld database engine: named PostgreSQL pools, LISTEN/NOTIFY and migrations.
//!
//! - [`pool`]: [`DbRegistry`] holds the `[database.<name>]` pools. Pools connect lazily and are
//!   health-checked every 30 seconds, so an unreachable database never prevents startup.
//! - [`notify`]: [`NotifyHub`] forwards PostgreSQL `LISTEN`/`NOTIFY` to module subscribers and
//!   tells them with a `__reconnected__` notification when they may have missed events.
//! - [`migrate`]: applies sqlx migrations (from a directory or compiled in) inside a per-owner schema.
//!
//! Statement text is logged at DEBUG only, because queries can contain user data and secrets.

#![warn(missing_docs)]

pub mod migrate;
pub mod notify;
pub mod pool;

pub use notify::{Notification, NotifyHub};
pub use pool::{DbConfig, DbRegistry, DbStatus};

/// Errors from the database engine.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// No pool with this name is configured, or its URL was invalid.
    #[error("unknown or unusable database pool `{0}`")]
    UnknownPool(String),
    /// A query or connection error from sqlx.
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    /// A migration could not be loaded or applied.
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// A migration schema name that is not a plain lower-case identifier
    /// (`[a-z_][a-z0-9_]*`, at most 63 bytes), or is reserved (`public`,
    /// `information_schema`, or starting with `pg_`).
    #[error("invalid migration schema name `{0}`")]
    InvalidSchema(String),
}
