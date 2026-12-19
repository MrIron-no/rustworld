//! ACCESS, ADDUSER, MODUSER and REMUSER, with GNUWorld's rules and replies: a user can add, set or remove only
//! levels below their own.

use rustworld_core::BoxFuture;
use rustworld_mesh::State;

use super::{CommandCtx, Reply, atoi, now_ms, pretty_time};
use crate::store::{NewUser, UserRecord};

/// `last_seen` as ACCESS shows it: GNUWorld's 0 for never, `1970-01-01 00:00:00` (`ACCESSCommand.cc` 62).
fn seen(user: &UserRecord) -> String {
    pretty_time(user.last_seen.unwrap_or(0))
}

/// The lines ACCESS shows for `user`.
fn access_lines(user: &UserRecord) -> Reply {
    vec![
        format!("Username : {:<10} Access: {:>4}", user.account, user.access),
        format!("Last Seen: {}", seen(user)),
        format!(
            "Last Updated: {} (by {})",
            pretty_time(user.updated_at),
            user.updated_by.as_deref().unwrap_or("")
        ),
    ]
}

/// ACCESS [user]: the caller's level, or another user's.
pub(super) fn access_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let lines = match cx.args {
        [name] => match cx.store.snapshot().user(name) {
            Some(user) => access_lines(user),
            None => vec![format!("No such user {name}")],
        },
        _ => access_lines(cx.user),
    };
    Box::pin(async move { lines })
}

/// The account ID of a client on `net` logged in to `account` with a non-zero ID, if any.
fn online_account_id(net: &State, account: &str) -> Option<i64> {
    net.users
        .values()
        .filter(|u| {
            u.account
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(account))
        })
        .find_map(|u| i64::try_from(u.account_meta.id).ok().filter(|id| *id > 0))
}

/// ADDUSER <account> <level>: a new user, below the caller's level, bound to the ID of a client logged in to the
/// account now.
pub(super) fn adduser_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        let [name, level] = cx.args else {
            return cx.usage();
        };
        if let Some(user) = cx.store.snapshot().user(name) {
            return vec![format!("The user {} has already been added.", user.account)];
        }
        let access = atoi(level);
        if access <= 0 || access >= i64::from(cx.user.access) {
            return vec!["Please choose a sensible access level.".to_owned()];
        }
        let Some(account_id) = online_account_id(cx.net, name) else {
            return vec![format!(
                "{name} must be logged in to an account with an ID to be added"
            )];
        };
        let new = NewUser {
            account: name.clone(),
            account_id,
            access: i32::try_from(access).unwrap_or(i32::MAX),
            by: cx.sender(),
            at: now_ms(),
        };
        match cx.store.add_user(&new).await {
            Ok(_) => vec![format!("User {name} successfully added.")],
            Err(e) => {
                let text = format!("ADDUSER {name}: {e}");
                cx.ctx.log_event(tracing::Level::WARN, None, &text);
                vec![format!("An error occured whilst adding {name}.")]
            }
        }
    })
}

/// MODUSER ACCESS <account> <level>: a new level, below the caller's, for a user below the caller. Another subcommand
/// is ignored, as in GNUWorld.
pub(super) fn moduser_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        let Some(sub) = cx.args.first() else {
            return cx.usage();
        };
        if !sub.eq_ignore_ascii_case("ACCESS") {
            return Vec::new();
        }
        let [_, name, level] = cx.args else {
            return cx.usage();
        };
        let Some(target) = cx.store.snapshot().user(name).cloned() else {
            return vec!["No such user.".to_owned()];
        };
        // Not in GNUWorld, which let a user lower anyone: only a user below the caller is changed, as REMUSER has it.
        if target.access >= cx.user.access {
            return vec!["You cannot change someone with higher or equal access.".to_owned()];
        }
        let access = atoi(level);
        if access < 1 || access >= i64::from(cx.user.access) {
            return vec![
                "You cannot grant a user equal or higher access than yourself.".to_owned(),
            ];
        }
        let access = i32::try_from(access).unwrap_or(i32::MAX);
        // MODUSERCommand.cc 80-81: the access alone; the last update and its author stay.
        match cx.store.set_access(&target.account, access).await {
            Ok(user) => vec![format!(
                "Successfully changed {}'s access to {access}.",
                user.account
            )],
            Err(e) => {
                let text = format!("MODUSER ACCESS {name}: {e}");
                cx.ctx.log_event(tracing::Level::WARN, None, &text);
                vec!["There was a problem changing the access level.".to_owned()]
            }
        }
    })
}

/// REMUSER <account>: removes a user whose level is below the caller's.
pub(super) fn remuser_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move {
        let [name] = cx.args else {
            return cx.usage();
        };
        let Some(target) = cx.store.snapshot().user(name).cloned() else {
            return vec![format!("The user {name} does not exist.")];
        };
        if target.access >= cx.user.access {
            return vec!["You cannot remove someone with higher or equal access.".to_owned()];
        }
        match cx.store.remove_user(&target.account).await {
            Ok(()) => vec![format!("User {} successfully removed.", target.account)],
            Err(e) => {
                let text = format!("REMUSER {name}: {e}");
                cx.ctx.log_event(tracing::Level::WARN, None, &text);
                vec!["There was a problem removing the user.".to_owned()]
            }
        }
    })
}
