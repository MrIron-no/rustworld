//! The registration-check path: what the connection limits need to answer a check, kept apart from the rest of the
//! module so the checks never wait behind a command.
//!
//! A registration check must be answered within ircu3's timeout, and the checks fail open: a check that waits too long
//! lets the client in unchecked. The commands, the HTTP API and the maintenance wait for the database, so they cannot
//! share a queue with the checks. [`Checks`] holds everything the checks use: the connection-limit engine and a shared
//! copy of the cached tables, which the module task republishes after every event it handles. The instance's runner
//! ([`crate::runner`]) answers `RegCheck`, `RegCheckDone` and the post-connect limits of `UserConnected` and `Resync`
//! from it at once, and hands every other event to the module task.
//!
//! # Users whose connect was missed
//!
//! A module that falls behind loses network events and gets a `Resync` with the current state instead. Clones whose
//! `UserConnected` was lost would then never be held to the limits, so the path keeps the set of users it evaluated
//! (forgetting those that quit or were killed, and on each `Resync` those no longer in the state), and on `Resync` it
//! evaluates every user of the state not in it, oldest connect first.
//!
//! Users who connected before the instance was loaded (by their connect time against the load time,
//! [`Checks::loaded`]) are taken as evaluated without being evaluated, at load and at every `Resync`; the first
//! `Resync` after the load brings the whole network when the link comes up after it. So a load or a relink does not
//! report every block of the network that is over its limit. A user with an unknown connect time (0) counts as
//! connected before the load. The set holds sessions, not a time, so a user whose server clock runs ahead cannot hide
//! later users.
//!
//! Connect times come from the users' servers and the load time from this member's clock, so they are compared across
//! clocks: a server whose clock runs behind this member's by `d` makes a user who connected within `d` after the load
//! look older than it, and a `Resync` takes that user as evaluated without evaluating it. Only users whose connect was
//! lost within that window of the load are concerned.
//!
//! A user is only taken as evaluated once the tables are loaded: a connect seen before has its limits evaluated at the
//! next `Resync`.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustworld_core::{Ctx, NetEvent};
use rustworld_mesh::{SessionId, State};
use rustworld_util::time::now_unix_ms;
use tracing::Level;

use crate::config::Config;
use crate::limits::{self, Limits};
use crate::own::UnknownMember;
use crate::store::{Snapshot, Store};

/// The state of the registration-check path (see the module documentation).
#[derive(Debug, Default)]
pub struct Checks {
    /// The connection-limit engine.
    pub limits: Limits,
    /// The module's cached tables as last published by the module task; `None` until the tables are loaded.
    tables: Option<Arc<Snapshot>>,
    /// The users evaluated (or taken as evaluated), until they leave.
    evaluated: BTreeSet<SessionId>,
    /// When the instance was loaded (unix ms): users connected before it are not evaluated at a `Resync`.
    loaded_ms: u64,
    /// The warning that this member is not in the network config, so its own users cannot be told apart.
    unknown_member: UnknownMember,
}

/// [`Checks`] shared between the runner and the module task. The lock is only held for synchronous work, never across
/// an `await`.
pub type SharedChecks = Arc<Mutex<Checks>>;

/// Locks `checks`. A panic while the lock was held leaves state that is still usable (at worst a check counted twice),
/// so a poisoned lock is taken over rather than failing every later check.
pub fn lock(checks: &Mutex<Checks>) -> MutexGuard<'_, Checks> {
    checks.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stores the rows of the automatic G-lines the check path sent (see [`Limits::take_auto_glines`]) in the G-line
/// table, and returns the masks stored. The module task runs it after each event, so the check path never waits for
/// the database. A row that cannot be stored is logged.
pub async fn store_auto_glines(checks: &Mutex<Checks>, ctx: &Ctx, store: &Store) -> Vec<String> {
    let rows = lock(checks).limits.take_auto_glines();
    let mut stored = Vec::new();
    for row in rows {
        match store.upsert_gline(&row).await {
            Ok(_) => stored.push(row.mask),
            Err(e) => {
                let text = format!("storing the automatic G-line {} failed: {e}", row.mask);
                ctx.log_event(Level::WARN, None, &text);
            }
        }
    }
    crate::metrics::glines_set(ctx, "auto", stored.len());
    stored
}

impl Checks {
    /// The tables the checks use, once published.
    pub fn tables(&self) -> Option<&Arc<Snapshot>> {
        self.tables.as_ref()
    }

    /// Uses `tables` for the checks from now on.
    pub fn set_tables(&mut self, tables: Arc<Snapshot>) {
        if !self
            .tables
            .as_ref()
            .is_some_and(|t| Arc::ptr_eq(t, &tables))
        {
            self.tables = Some(tables);
        }
    }

    /// The instance was loaded at `at_ms` (unix ms) with `snapshot` as the network: its users count as evaluated.
    pub fn loaded(&mut self, at_ms: u64, snapshot: &State) {
        self.loaded_ms = at_ms;
        self.evaluated.extend(snapshot.users.keys().copied());
    }

    /// Acts on the events of the check path: answers a `RegCheck`, forgets a finished check, runs the post-connect
    /// limits for a new user and, on `Resync`, for every user of the state not evaluated yet that connected after the
    /// load, oldest first (see the module documentation). Other events are ignored. `snapshot` is the state the event
    /// came with.
    pub fn handle(&mut self, ctx: &Ctx, event: &NetEvent, snapshot: &State, config: &Config) {
        let now = tokio::time::Instant::now();
        match event {
            NetEvent::RegCheck { query, check } => {
                let tables = self.tables.clone();
                self.limits
                    .handle_check(ctx, *query, check, tables.as_deref(), config, now);
            }
            NetEvent::RegCheckDone { key, .. } => self.limits.on_check_done(*key),
            NetEvent::UserConnected { session, .. } => self.connected(ctx, *session, config),
            NetEvent::UserQuit { session, .. } | NetEvent::UserKilled { session, .. } => {
                self.evaluated.remove(session);
            }
            NetEvent::Resync => {
                self.evaluated.retain(|s| snapshot.users.contains_key(s));
                let mut missed: Vec<(u64, SessionId)> = Vec::new();
                for (session, user) in &snapshot.users {
                    if self.evaluated.contains(session) {
                        continue;
                    }
                    if user.connected_ms < self.loaded_ms || user.connected_ms == 0 {
                        self.evaluated.insert(*session);
                    } else {
                        missed.push((user.connected_ms, *session));
                    }
                }
                missed.sort_unstable();
                for (_, session) in missed {
                    self.connected(ctx, session, config);
                }
            }
            _ => {}
        }
    }

    /// Runs the post-connect limits for `session`, once.
    fn connected(&mut self, ctx: &Ctx, session: SessionId, config: &Config) {
        let Some(tables) = self.tables.clone() else {
            return;
        };
        if !self.evaluated.insert(session) {
            return;
        }
        if self.own_user(ctx, session) {
            return;
        }
        self.limits.handle_connect(
            ctx,
            session,
            &tables,
            &tables.settings,
            config,
            limits::Clock {
                wall_ms: now_unix_ms(),
                now: tokio::time::Instant::now(),
            },
        );
    }

    /// Whether `session` is a user of this member's own server: a module's pseudo-user or a pool user (mod.cloner's
    /// clones). They are not clients and are never held to the connection limits: they share the member's address,
    /// so counting them would G-line that address, and with it the member's own services. GNUWorld's services stay
    /// out the same way, by their IP of 0.0.0.0. Unknown (`false`, with a warning once) while the network config does
    /// not name this member.
    fn own_user(&mut self, ctx: &Ctx, session: SessionId) -> bool {
        let Some(own) = self.unknown_member.own_server(
            ctx,
            "holding this member's own pseudo-users and clones to the connection limits",
        ) else {
            return false;
        };
        ctx.net()
            .user(session)
            .is_some_and(|u| u.owner.server == own)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::RwLock;

    use rustworld_core::CtxParts;
    use rustworld_mesh::testkit::StateBuilder;

    use super::*;

    /// While the network config does not name this member, its own users cannot be told apart: a connect says so
    /// once, and the user is evaluated like any other.
    #[test]
    fn a_connect_while_this_member_is_unknown_warns() {
        let net = StateBuilder::new()
            .user(1, "a", "a", "a.example", "10.0.0.1")
            .build();
        let (mut parts, _rx) = CtxParts::for_test("ccontrol");
        parts.snapshot = Arc::new(RwLock::new(Arc::new(net)));
        let ctx = Ctx::new(parts);
        let mut checks = Checks::default();
        checks.set_tables(Arc::new(Snapshot::default()));
        let connected = NetEvent::UserConnected {
            session: SessionId(1),
            nick: "a".to_owned(),
            kind: rustworld_core::ConnectKind::Live,
        };
        let config = Config::parse(
            &toml::from_str(
                r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"
limitschan = "#opers"
"##,
            )
            .unwrap(),
        )
        .unwrap();
        checks.handle(&ctx, &connected, &ctx.snapshot(), &config);
        assert!(checks.unknown_member.warned());
        assert!(checks.evaluated.contains(&SessionId(1)));
    }
}
