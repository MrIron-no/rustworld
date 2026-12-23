//! mod.cservice: GNUWorld's channel service X (`mod.cservice`) ported to RustWorld.
//!
//! Phase 1 of the port (specs/2026-12-23-mod-cservice-port.md): the crate, its config ([`config`]), the load-time
//! check of GNUWorld's schema and the texts store ([`store`]), command dispatch with GNUWorld's flood points and
//! ignores ([`dispatch`], [`flood`]) and the information commands HELP, SHOWCOMMANDS and SHOWIGNORE ([`commands`]).
//!
//! # Database
//!
//! The database is GNUWorld's own cservice database, through the `[core.database]` pool of the module's file; the
//! module refuses to load without it. GNUWorld's schema is used unchanged: the module never creates or alters its
//! tables, and refuses to load when one it reads, or a column of it, is missing.
//!
//! # Config reload
//!
//! No setting is applied live yet: `reload_config` accepts an unchanged file and refuses any change with an error
//! asking for a reload (unload and load) of the instance.

#![warn(missing_docs)]

pub mod config;
pub mod store;

use rustworld_core::{BoxFuture, Ctx, Delivery, Manifest, Module, ModuleError, Scope};

pub use crate::config::Config;
use crate::store::Store;

/// Factory kind of this module.
pub const KIND: &str = "cservice";

/// The cservice module.
pub struct Cservice {
    config: Config,
    /// GNUWorld's database and what is held of it; set by `init`.
    store: Option<Store>,
}

impl Cservice {
    /// The module from its parsed config.
    pub fn new(config: Config) -> Cservice {
        Cservice {
            config,
            store: None,
        }
    }
}

/// Factory, registered under [`KIND`].
pub fn factory(table: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(Cservice::new(Config::parse(table)?)))
}

/// The error of a load without the `[core.database]` pool.
fn no_database() -> ModuleError {
    ModuleError::Other(
        "no database: set core.database (a [core.database] table with `url`, or `database` in the [core] table) \
         in the module's file, the pool to GNUWorld's cservice database"
            .to_owned(),
    )
}

/// Accepts `raw` only when it parses to `current` (see the crate documentation).
fn reload_config(current: &Config, raw: &toml::Table) -> Result<(), ModuleError> {
    if Config::parse(raw)? == *current {
        return Ok(());
    }
    Err(ModuleError::Config(
        "cservice applies no setting live; reload the instance to use the changed file".to_owned(),
    ))
}

impl Module for Cservice {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: self.config.presence(),
            scopes: [Scope::Pseudo].into_iter().collect(),
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            let pool = ctx.database().ok_or_else(no_database)?;
            let store = Store::open(pool).await.map_err(|e| {
                ModuleError::Other(format!("opening GNUWorld's cservice database: {e}"))
            })?;
            let (variables, languages, translations, help) = store.texts().counts();
            tracing::info!(
                instance = %ctx.instance(),
                database = %ctx.database_name().unwrap_or_default(),
                variables,
                languages,
                translations,
                help,
                "cservice database ready"
            );
            self.store = Some(store);
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        _d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move { Ok(()) })
    }

    /// Validates the new file; nothing is applied live (see the crate documentation).
    fn reload_config(&mut self, _ctx: &Ctx, raw: &toml::Table) -> Result<(), ModuleError> {
        reload_config(&self.config, raw)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
