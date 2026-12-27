//! The module's data layer over GNUWorld's cservice database, used with GNUWorld's schema unchanged.
//!
//! [`Store::open`] checks the schema ([`schema`]) and loads what the module keeps in memory: in phase 1 the texts
//! ([`texts`]); the cache of phase 2 is [`crate::cache`]. GNUWorld's tables and columns are never created or altered;
//! the only objects RustWorld adds are the notify triggers on them and its own schema ([`notify`]).

pub mod channels;
pub mod levels;
pub mod logs;
pub mod notify;
pub mod reads;
pub mod schema;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod testdb;
pub mod texts;
pub mod users;

use sqlx::PgPool;

pub use self::schema::SchemaError;
pub use self::texts::Texts;

/// Why the store could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// A table or column the module reads is missing.
    #[error("{0}")]
    Schema(SchemaError),
    /// A database failure.
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
}

/// GNUWorld's database and what the module holds of it in memory.
#[derive(Debug)]
pub struct Store {
    pool: PgPool,
    texts: Texts,
    /// The database server's clock less the local one, in seconds (GNUWorld's `dbTimeOffset`, cservice.cc
    /// 296-311).
    db_offset: i64,
}

impl Store {
    /// Checks the schema and loads the texts.
    pub async fn open(pool: PgPool) -> Result<Store, StoreError> {
        schema::check(&pool).await?.map_err(StoreError::Schema)?;
        let texts = Texts::load(&pool).await?;
        let db_offset = measure_offset(&pool).await?;
        Ok(Store {
            pool,
            texts,
            db_offset,
        })
    }

    /// The pool on GNUWorld's database.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Measures the database server's offset again, as GNUWorld does at every poll (cservice.cc 2665, 2796, 2877).
    pub async fn remeasure_offset(&mut self) -> Result<i64, sqlx::Error> {
        self.db_offset = measure_offset(&self.pool).await?;
        Ok(self.db_offset)
    }

    /// Sets the offset (tests).
    #[cfg(test)]
    pub(crate) fn set_db_offset(&mut self, offset: i64) {
        self.db_offset = offset;
    }

    /// The database server's offset from the local clock, in seconds.
    pub fn db_offset(&self) -> i64 {
        self.db_offset
    }

    /// The texts.
    pub fn texts(&self) -> &Texts {
        &self.texts
    }

    /// Reads the texts again (REHASH), keeping the old ones when that fails.
    pub async fn reload_texts(&mut self) -> Result<(), StoreError> {
        self.texts = Texts::load(&self.pool).await?;
        Ok(())
    }
}

/// The database server's clock less the local one, in seconds (cservice.cc 297: GNUWorld's query of the server's
/// time).
async fn measure_offset(pool: &PgPool) -> Result<i64, sqlx::Error> {
    let server: i32 = sqlx::query_scalar("SELECT date_part('epoch', CURRENT_TIMESTAMP)::int")
        .fetch_one(pool)
        .await?;
    let local = i64::try_from(rustworld_util::time::now_unix_ms() / 1000).unwrap_or(i64::MAX);
    Ok(i64::from(server).saturating_sub(local))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
