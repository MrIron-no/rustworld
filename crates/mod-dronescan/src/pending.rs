//! The users `dronescan-import` left pending (`dronescan.import_pending`): GNUWorld users brought without an account
//! ID, which GNUWorld's dronescan never stored. A RustWorld user is its account and the account's ID, never bound on
//! first use, so the module finds the ID before it adds one: at its first `Ready` after it loads, and after a REHASH
//! reloads the tables (at once while the network is up, else at the next `Ready`).
//!
//! For each pending user, in account order:
//!
//! - an account that is a user already is left as it is (no second row, no other ID);
//! - a client logged in to the account with a non-zero ID gives that ID (from the delivery's state), at once;
//! - else [`Ctx::account_id`] asks the policy backend, then the channel service when one is linked (`account.lookup`,
//!   `query.xquery`).
//!
//! The lookups never hold up the module's event handling: each runs in a spawned task (they run side by side, each
//! bounded by the core's 30 seconds) and sends its result down a channel the [`Resolver`] owns. While any is
//! outstanding a timer fires every [`POLL`]; at each the module takes the results that have come in and applies them.
//! The tasks and the channel belong to this instance: an unload or reload drops them, and with them any result still
//! on its way. A resolution asked for while one runs (a REHASH) starts once it has ended, so two never overlap.
//!
//! Found, the user is added with that ID, its level and GNUWorld's fields, and the addition is audited (`IMPORTUSER
//! <account> <level> <id>`). Not found, or nothing could answer, it is not added. Either way the pending row is
//! dropped and the outcome said as one console line (and in the log), naming the account. Only a database failure
//! leaves the row for the next try. Each store write is one small transaction.

use std::collections::BTreeMap;
use std::time::Duration;

use rustworld_core::{AuditRecord, Ctx, LookupError};
use rustworld_mesh::State;
use rustworld_util::irc::nick_user_host;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::config::Config;
use crate::console::{self, ConsoleLevel};
use crate::store::{PendingRecord, Store};

/// How often the results of the outstanding lookups are taken.
pub(crate) const POLL: Duration = Duration::from_secs(1);

/// The account ID of a client on `net` logged in to `account` (ASCII case-insensitively) with a non-zero ID, if any.
pub(crate) fn online_account_id(net: &State, account: &str) -> Option<i64> {
    net.users
        .values()
        .filter(|u| {
            u.account
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(account))
        })
        .find_map(|u| i64::try_from(u.account_meta.id).ok().filter(|id| *id > 0))
}

/// What a lookup task found.
struct Looked {
    /// The resolution it belongs to.
    batch: u64,
    account: String,
    result: Result<u64, LookupError>,
}

/// The resolution of the pending users: its lookups in flight and their results (see the module documentation).
pub(crate) struct Resolver {
    tx: mpsc::UnboundedSender<Looked>,
    rx: mpsc::UnboundedReceiver<Looked>,
    /// The number of the current (or last) resolution; a result of another is dropped.
    batch: u64,
    /// The pending users whose lookup has not answered yet, by account.
    waiting: BTreeMap<String, PendingRecord>,
    /// The lookup tasks; dropping the resolver aborts them.
    tasks: JoinSet<()>,
    /// Whether a resolution was asked for while this one ran.
    again: bool,
    /// The poll timer, while armed.
    pub(crate) timer: Option<u64>,
}

impl Default for Resolver {
    fn default() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Resolver {
            tx,
            rx,
            batch: 0,
            waiting: BTreeMap::new(),
            tasks: JoinSet::new(),
            again: false,
            timer: None,
        }
    }
}

impl Resolver {
    /// Whether lookups are outstanding.
    pub(crate) fn running(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// The accounts whose lookup is outstanding.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> Vec<String> {
        self.waiting.keys().cloned().collect()
    }

    /// Sends a lookup's result as a task would: of the current resolution, or of the one before when `stale`.
    #[cfg(test)]
    pub(crate) fn send_result(&self, stale: bool, account: &str, result: Result<u64, LookupError>) {
        let batch = if stale { self.batch - 1 } else { self.batch };
        let looked = Looked {
            batch,
            account: account.to_owned(),
            result,
        };
        assert!(self.tx.send(looked).is_ok());
    }

    /// Starts resolving every pending user; while a resolution runs, only notes that another is wanted after it.
    pub(crate) async fn start(
        &mut self,
        ctx: &Ctx,
        config: &Config,
        store: &mut Store,
        net: &State,
    ) {
        if self.running() {
            self.again = true;
            return;
        }
        let rows = match store.pending_users().await {
            Ok(rows) => rows,
            Err(e) => {
                let text = format!("[Import] Reading the pending imported users failed: {e}");
                console::log(ctx, config, ConsoleLevel::Error, &text);
                return;
            }
        };
        self.batch += 1;
        for row in rows {
            if store.snapshot().user(&row.account).is_some() {
                let why = format!("{} is a user already", row.account);
                not_added(ctx, config, store, &row, &why).await;
                continue;
            }
            if let Some(id) = online_account_id(net, &row.account) {
                added(ctx, config, store, &row, id, "logged in now").await;
                continue;
            }
            let lookup = ctx.account_id(&row.account);
            let tx = self.tx.clone();
            let (batch, account) = (self.batch, row.account.clone());
            self.tasks.spawn(async move {
                let result = lookup.await;
                // The resolver is gone (unloaded): nobody wants the result.
                let _ = tx.send(Looked {
                    batch,
                    account,
                    result,
                });
            });
            self.waiting.insert(row.account.clone(), row);
        }
        if self.running() {
            self.arm(ctx, config);
        }
    }

    /// Arms the poll timer; one the host refuses is armed again at the next event ([`Self::wants_timer`]).
    pub(crate) fn arm(&mut self, ctx: &Ctx, config: &Config) {
        match ctx.set_timer(POLL) {
            Ok(id) => self.timer = Some(id),
            Err(e) => {
                self.timer = None;
                let text = format!("[Import] The pending users' timer could not be set: {e}");
                console::log(ctx, config, ConsoleLevel::Warn, &text);
            }
        }
    }

    /// Whether lookups are outstanding with no timer to take their results.
    pub(crate) fn wants_timer(&self) -> bool {
        self.running() && self.timer.is_none()
    }

    /// The poll timer: applies the results that have come in, then polls again while lookups are outstanding, or
    /// starts the resolution asked for meanwhile.
    pub(crate) async fn on_timer(
        &mut self,
        ctx: &Ctx,
        config: &Config,
        store: &mut Store,
        net: &State,
    ) {
        self.timer = None;
        // Forget the finished tasks.
        while self.tasks.try_join_next().is_some() {}
        while let Ok(looked) = self.rx.try_recv() {
            if looked.batch != self.batch {
                continue;
            }
            let Some(row) = self.waiting.remove(&looked.account) else {
                continue;
            };
            let id = match looked.result {
                Ok(id) => i64::try_from(id).map_err(|_| format!("account ID {id} out of range")),
                Err(LookupError::NotFound) => Err("no such account".to_owned()),
                Err(e) => Err(format!("no account ID found ({e})")),
            };
            match id {
                Ok(id) => added(ctx, config, store, &row, id, "account lookup").await,
                Err(why) => not_added(ctx, config, store, &row, &why).await,
            }
        }
        if self.running() {
            self.arm(ctx, config);
        } else if std::mem::take(&mut self.again) {
            self.start(ctx, config, store, net).await;
        }
    }
}

/// Adds `row` with `id` (found from `from`), says so and audits it.
async fn added(
    ctx: &Ctx,
    config: &Config,
    store: &mut Store,
    row: &PendingRecord,
    id: i64,
    from: &str,
) {
    match store.adopt_pending(&row.account, id).await {
        Ok(Some(user)) => {
            let text = format!(
                "[Import] Added {} at level {} with account ID {id} ({from}).",
                user.account, user.access
            );
            console::log(ctx, config, ConsoleLevel::Info, &text);
            ctx.audit(AuditRecord {
                actor_account: None,
                actor: nick_user_host(&config.nick, &config.ident, &config.host),
                command: "IMPORTUSER".to_owned(),
                args: format!("{} {} {id}", user.account, user.access),
                outcome: Some("ok".to_owned()),
            });
        }
        // A user since the check: left as it is.
        Ok(None) => {
            let text = format!(
                "[Import] Did not add {} (level {}): {} is a user already.",
                row.account, row.access, row.account
            );
            console::log(ctx, config, ConsoleLevel::Warn, &text);
        }
        Err(e) => {
            let text = format!(
                "[Import] Could not add {}: {e}; it stays pending.",
                row.account
            );
            console::log(ctx, config, ConsoleLevel::Error, &text);
        }
    }
}

/// Drops `row` without adding it, and says why.
async fn not_added(ctx: &Ctx, config: &Config, store: &mut Store, row: &PendingRecord, why: &str) {
    if let Err(e) = store.drop_pending(&row.account).await {
        let text = format!(
            "[Import] Could not drop the pending user {}: {e}",
            row.account
        );
        console::log(ctx, config, ConsoleLevel::Error, &text);
        return;
    }
    let text = format!(
        "[Import] Did not add {} (level {}): {why}.",
        row.account, row.access
    );
    console::log(ctx, config, ConsoleLevel::Warn, &text);
}
