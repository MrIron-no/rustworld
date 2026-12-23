//! The module's data layer over GNUWorld's cservice database, used with GNUWorld's schema unchanged.
//!
//! [`Store::open`] checks the schema ([`schema`]) and loads what the module keeps in memory: in phase 1 the texts
//! ([`texts`]). Nothing here writes to or alters GNUWorld's tables.

pub mod notify;
pub mod schema;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod testdb;
pub mod texts;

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
        // cservice.cc 297: GNUWorld's query of the server's time.
        let server: i32 = sqlx::query_scalar("SELECT date_part('epoch', CURRENT_TIMESTAMP)::int")
            .fetch_one(&pool)
            .await?;
        let local = i64::try_from(rustworld_util::time::now_unix_ms() / 1000).unwrap_or(i64::MAX);
        Ok(Store {
            pool,
            texts,
            db_offset: i64::from(server).saturating_sub(local),
        })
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
