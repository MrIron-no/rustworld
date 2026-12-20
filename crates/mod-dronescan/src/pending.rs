//! The users `dronescan-import` left pending (`dronescan.import_pending`): GNUWorld users brought without an account
//! ID, which GNUWorld's dronescan never stored. A RustWorld user is its account and the account's ID, never bound on
//! first use, so the module finds the ID before it adds one: at its first `Ready` after it loads, and after a REHASH
//! reloads the tables (at once while the network is up, else at the next `Ready`).
//!
//! For each pending user, in account order:
//!
//! - an account that is a user already is left as it is (no second row, no other ID);
//! - a client logged in to the account with a non-zero ID gives that ID (from the delivery's state);
//! - else [`Ctx::account_id`] asks the policy backend, then the channel service when one is linked (`account.lookup`,
//!   `query.xquery`); these lookups run side by side.
//!
//! Found, the user is added with that ID, its level and GNUWorld's fields, and the addition is audited (`IMPORTUSER
//! <account> <level> <id>`). Not found, or nothing could answer, it is not added. Either way the pending row is
//! dropped and the outcome said as one console line (and in the log), naming the account. Only a database failure
//! leaves the row for the next try.

use rustworld_core::{AuditRecord, Ctx, LookupError};
use rustworld_mesh::State;
use rustworld_util::irc::nick_user_host;

use crate::config::Config;
use crate::console::{self, ConsoleLevel};
use crate::store::{PendingRecord, Store};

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

/// Where a pending user's ID comes from.
enum Source {
    /// A client logged in to the account now.
    Online(i64),
    /// The account lookup, running.
    Lookup(tokio::task::JoinHandle<Result<u64, LookupError>>),
}

/// Resolves every pending user (see the module documentation).
pub(crate) async fn resolve(ctx: &Ctx, config: &Config, store: &mut Store, net: &State) {
    let rows = match store.pending_users().await {
        Ok(rows) => rows,
        Err(e) => {
            let text = format!("[Import] Reading the pending imported users failed: {e}");
            console::log(ctx, config, ConsoleLevel::Error, &text);
            return;
        }
    };
    let mut work = Vec::new();
    for row in rows {
        if store.snapshot().user(&row.account).is_some() {
            let why = format!("{} is a user already", row.account);
            not_added(ctx, config, store, &row, &why).await;
            continue;
        }
        let source = match online_account_id(net, &row.account) {
            Some(id) => Source::Online(id),
            None => Source::Lookup(tokio::spawn(ctx.account_id(&row.account))),
        };
        work.push((row, source));
    }
    for (row, source) in work {
        let (id, from) = match source {
            Source::Online(id) => (Ok(id), "logged in now"),
            Source::Lookup(task) => {
                let id = match task.await {
                    Ok(Ok(id)) => {
                        i64::try_from(id).map_err(|_| format!("account ID {id} out of range"))
                    }
                    Ok(Err(LookupError::NotFound)) => Err("no such account".to_owned()),
                    Ok(Err(e)) => Err(format!("no account ID found ({e})")),
                    Err(e) => Err(format!("no account ID found (the lookup failed: {e})")),
                };
                (id, "account lookup")
            }
        };
        match id {
            Ok(id) => added(ctx, config, store, &row, id, from).await,
            Err(why) => not_added(ctx, config, store, &row, &why).await,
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
