//! Databases and LISTEN/NOTIFY.

use rustworld_db::DbStatus;

use super::{Ctx, HostRequest};

impl Ctx {
    /// The module's database: its own pool (`[core.database]` of its file) or the shared pool its file names
    /// (`[core] database`). `None` without one, or when its URL is invalid.
    pub fn database(&self) -> Option<sqlx::PgPool> {
        let parts = &self.inner.parts;
        parts.db.as_ref()?.get(parts.database.as_deref()?)
    }

    /// The pool name of the module's database ([`Self::database`]), for [`Self::listen`]: the instance name for a
    /// pool of its own, the shared pool's name otherwise.
    pub fn database_name(&self) -> Option<&str> {
        self.inner.parts.database.as_deref()
    }

    /// A pool for database `name`, only if the module may use it: its own database ([`Self::database_name`]) or one
    /// listed in an old `databases` key of its entry.
    pub fn db(&self, name: &str) -> Option<sqlx::PgPool> {
        let parts = &self.inner.parts;
        if !parts.databases.contains(name) {
            return None;
        }
        parts.db.as_ref()?.get(name)
    }

    /// Health and usage of every configured pool, ordered by name, for display (DBSTATUS). Unlike [`Ctx::db`] this
    /// covers all pools, not only the module's own, so it is gated like core control: empty unless the module has
    /// core control, and empty when no database is configured. [`DbStatus`] carries no connection
    /// string or password.
    pub fn db_status(&self) -> Vec<DbStatus> {
        let parts = &self.inner.parts;
        match (&parts.db, parts.control) {
            (Some(db), true) => db.status(),
            _ => Vec::new(),
        }
    }

    /// LISTENs on `channel` of database `pool`; notifications arrive as `NetEvent::DbNotify`. `false` if the database
    /// is not one the module may use (see [`Self::db`]) or the host queue is full.
    pub fn listen(&self, pool: &str, channel: &str) -> bool {
        let parts = &self.inner.parts;
        if !parts.databases.contains(pool) {
            return false;
        }
        self.send(HostRequest::Listen {
            instance: parts.instance.clone(),
            generation: parts.generation,
            pool: pool.to_owned(),
            channel: channel.to_owned(),
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use rustworld_db::{DbConfig, DbRegistry};

    use crate::ctx::{Ctx, CtxParts};

    #[tokio::test]
    async fn db_returns_only_listed_databases() {
        let configs = BTreeMap::from(["main", "other"].map(|name| {
            (
                name.to_owned(),
                DbConfig {
                    url: "postgres://rw:rw@127.0.0.1:1/rw".into(),
                    max_connections: 1,
                    min_connections: 0,
                    connect_timeout_secs: 1,
                },
            )
        }));
        let registry = DbRegistry::connect(&configs);
        let (mut parts, _rx) = CtxParts::for_test("dbg");
        parts.db = Some(registry);
        parts.databases = BTreeSet::from(["main".to_owned()]);
        let ctx = Ctx::new(parts);
        assert!(ctx.db("main").is_some());
        assert!(ctx.db("other").is_none());
        assert!(ctx.db("missing").is_none());
        assert!(!ctx.listen("other", "chan"));
        assert!(ctx.listen("main", "chan"));
    }

    #[tokio::test]
    async fn db_status_needs_control_and_lists_every_pool() {
        let configs = BTreeMap::from(["main", "other"].map(|name| {
            (
                name.to_owned(),
                DbConfig {
                    url: "postgres://rw:secret@127.0.0.1:1/rw".into(),
                    max_connections: 1,
                    min_connections: 0,
                    connect_timeout_secs: 1,
                },
            )
        }));
        let registry = DbRegistry::connect(&configs);
        // Without the control grant: empty, even with pools configured.
        let (mut parts, _rx) = CtxParts::for_test("dbg");
        parts.db = Some(registry.clone());
        let ctx = Ctx::new(parts);
        assert!(ctx.db_status().is_empty());
        // With control: every pool, not only the module's own.
        let (mut parts, _rx) = CtxParts::for_test("dbg");
        parts.db = Some(registry);
        parts.databases = BTreeSet::from(["main".to_owned()]);
        parts.control = true;
        let ctx = Ctx::new(parts);
        let names: Vec<String> = ctx.db_status().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["main", "other"]);
        // No registry: empty.
        let (mut parts, _rx) = CtxParts::for_test("dbg");
        parts.control = true;
        assert!(Ctx::new(parts).db_status().is_empty());
    }
}
