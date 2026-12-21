//! `auth`: GNUWorld's single sign-on (`handleAC` and `OkAuthUser`, ccontrol.cc:1538-1636), the "Authentication
//! successful" notice.
//!
//! GNUWorld authenticates a client against an oper record when it sees the client logged in to the oper's account: a
//! new client with `+r`, the burst's included (`handleNewClient`, ccontrol.cc:1659-1661), a login (`OnAccount`,
//! ccontrol.cc:1242) and a client that becomes an IRC operator while logged in (`OnOper`, ccontrol.cc:1236-1240).
//! RustWorld's triggers are the same:
//!
//! - `UserConnected` of a client logged in already, `AccountChange` to an account, and `OperChange` to an operator;
//! - `Ready` and `Resync`: every client present then, as GNUWorld's burst sees them (a client already authenticated is
//!   skipped, so a `Resync` only catches up on what it missed).
//!
//! # Conditions (`handleAC`)
//!
//! The account names an oper whose stored account ID equals the client's ([`Snapshot::oper_of`], RustWorld's rule;
//! nothing binds an ID). GNUWorld's SSO flag is not ported and counts as on. A client that is not an IRC operator
//! would need SSOOO off and a matching host mask; the host masks are not ported yet, so, as in GNUWorld with no
//! mask, only an IRC operator is authenticated. A client `auto_op` opers is authenticated at its `OperChange`.
//!
//! A client already authenticated is skipped (GNUWorld's `IsAuth`). The set of authenticated sessions loses a client
//! that quits or is killed, logs out or changes account, and the whole set goes at `LinkLost` (GNUWorld loses the
//! clients of a split), so the next `Ready` authenticates everyone again. A hot upgrade carries the set ([`save`] and
//! [`restore`]), so a login is announced once.
//!
//! # What is sent (`OkAuthUser`)
//!
//! To the client `Authentication successful as <account>! ` (or, for a suspended oper, `..., however you are
//! currently suspended `); when other clients are authenticated as the same oper, the client is told `The following
//! clients are already authenticated as <account>:` and `    <nick!user@host> (<label>.*)` for each, and each of
//! them `New authentification as you (<account>) by <nick!user@host>`. The msgchan gets
//! `(<account>) - <nick!user@host> - AUTHENTICATED (<server>)`. The notices come from the pseudo-user, as PRIVMSGs
//! for an oper whose `use_notice` is off (GNUWorld's `ccontrol::Notice`, ccontrol.cc:984-1005). The `REMOTE OPER`
//! line is `auto_op`'s alone.
//!
//! Not ported: storing a missing account ID with its two notices (ccontrol.cc:1561-1569; RustWorld stores IDs when an
//! oper is made and never binds one later) and `Error in authentication as %s` (ccontrol.cc:1591-1592; there is no
//! custom data to miss).
//!
//! The notices need the pseudo-user: a trigger before it is on the network (just after `Ready`) is caught up by a
//! sweep of every client at the first event once it is.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustworld_core::{Ctx, ModuleError, NetEvent};
use rustworld_mesh::{SessionId, State, User};
use serde::{Deserialize, Serialize};

use crate::access::suspended;
use crate::commands::tell;
use crate::store::{Oper, Snapshot};

/// The format version of [`save`].
pub(crate) const STATE_VERSION: u32 = 1;

/// The authenticated sessions, with the oper account each is authenticated as (as stored).
pub(crate) type Sessions = BTreeMap<SessionId, String>;

/// [`Sessions`] shared with the runner, which saves and restores them across a hot upgrade.
pub(crate) type SharedSessions = Arc<Mutex<Sessions>>;

/// Locks `sessions`, a poisoned lock included.
fn lock(sessions: &SharedSessions) -> MutexGuard<'_, Sessions> {
    sessions.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One session in the saved state.
#[derive(Debug, Serialize, Deserialize)]
struct Saved {
    session: SessionId,
    account: String,
}

/// The authenticated sessions as `save_state` hands them over.
pub(crate) fn save(sessions: &SharedSessions) -> Result<Vec<u8>, serde_json::Error> {
    let saved: Vec<Saved> = lock(sessions)
        .iter()
        .map(|(s, a)| Saved {
            session: *s,
            account: a.clone(),
        })
        .collect();
    serde_json::to_vec(&saved)
}

/// Takes the sessions a hot upgrade handed over.
pub(crate) fn restore(
    sessions: &SharedSessions,
    version: u32,
    bytes: &[u8],
) -> Result<(), ModuleError> {
    if version != STATE_VERSION {
        return Err(ModuleError::Other(format!(
            "unknown ccontrol state version {version}"
        )));
    }
    let saved: Vec<Saved> = serde_json::from_slice(bytes)
        .map_err(|e| ModuleError::Other(format!("ccontrol state not read: {e}")))?;
    let mut map = lock(sessions);
    for s in saved {
        map.insert(s.session, s.account);
    }
    Ok(())
}

/// `nick!user@host` of `user` (GNUWorld's `getRealNickUserHost`).
fn mask(user: &User) -> String {
    format!("{}!{}@{}", user.nick, user.ident, user.host)
}

/// The single sign-on state of one module load.
#[derive(Debug, Default)]
pub(crate) struct Auth {
    /// The authenticated sessions (GNUWorld's `ccUser::getClients`).
    sessions: SharedSessions,
    /// Every client is to be looked at once the pseudo-user is on the network.
    sweep_due: bool,
}

impl Auth {
    /// The sessions, to share with the runner.
    pub(crate) fn shared(&self) -> SharedSessions {
        Arc::clone(&self.sessions)
    }

    /// Acts on `event` (delivered with the network `state`) with the oper table `tables`; `now` is unix ms.
    pub(crate) fn handle(
        &mut self,
        ctx: &Ctx,
        tables: &Snapshot,
        state: &State,
        event: &NetEvent,
        now: i64,
    ) {
        match event {
            NetEvent::LinkLost { .. } => {
                lock(&self.sessions).clear();
                self.sweep_due = false;
            }
            NetEvent::Ready | NetEvent::Resync => {
                // What the new state no longer shows authenticated goes.
                lock(&self.sessions).retain(|s, account| {
                    state
                        .users
                        .get(s)
                        .and_then(|u| tables.oper_of(u))
                        .is_some_and(|o| o.account.eq_ignore_ascii_case(account))
                });
                self.sweep_due = true;
            }
            NetEvent::UserQuit { session, .. } | NetEvent::UserKilled { session, .. } => {
                lock(&self.sessions).remove(session);
            }
            NetEvent::AccountChange { session, account } => {
                // A logout or another account: no longer authenticated (the same account again changes nothing).
                let mut sessions = lock(&self.sessions);
                let same = sessions.get(session).is_some_and(|a| {
                    account
                        .as_deref()
                        .is_some_and(|new| new.eq_ignore_ascii_case(a))
                });
                if !same {
                    sessions.remove(session);
                }
                drop(sessions);
                if account.is_some() {
                    self.trigger(ctx, tables, state, *session, now);
                }
            }
            NetEvent::UserConnected { session, .. } => {
                self.trigger(ctx, tables, state, *session, now);
            }
            NetEvent::OperChange {
                session,
                oper: true,
            } => self.trigger(ctx, tables, state, *session, now),
            _ => {}
        }
        if self.sweep_due && ctx.my_pseudo().is_some() {
            self.sweep_due = false;
            let sessions: Vec<SessionId> = state.users.keys().copied().collect();
            for session in sessions {
                self.authenticate(ctx, tables, state, session, now);
            }
        }
    }

    /// A trigger for `session`: looked at now, or by the sweep once the pseudo-user is on the network.
    fn trigger(
        &mut self,
        ctx: &Ctx,
        tables: &Snapshot,
        state: &State,
        session: SessionId,
        now: i64,
    ) {
        if ctx.my_pseudo().is_some() {
            self.authenticate(ctx, tables, state, session, now);
        } else {
            self.sweep_due = true;
        }
    }

    /// GNUWorld's `handleAC` (ccontrol.cc:1538-1573) for `session`, then `OkAuthUser` when it passes.
    fn authenticate(
        &mut self,
        ctx: &Ctx,
        tables: &Snapshot,
        state: &State,
        session: SessionId,
        now: i64,
    ) {
        let Some(user) = state.users.get(&session) else {
            return;
        };
        // ccontrol.cc:1539-1550: the account's oper, by account and account ID.
        let Some(oper) = tables.oper_of(user) else {
            return;
        };
        // ccontrol.cc:1553-1559: the host masks are not ported yet, so only an IRC operator.
        if !user.shows_oper() {
            return;
        }
        // ccontrol.cc:1560: IsAuth.
        if lock(&self.sessions).contains_key(&session) {
            return;
        }
        self.ok_auth_user(ctx, state, session, user, oper, now);
    }

    /// GNUWorld's `OkAuthUser` (ccontrol.cc:1576-1636) without its auto-op part, which is `auto_op`'s.
    fn ok_auth_user(
        &mut self,
        ctx: &Ctx,
        state: &State,
        session: SessionId,
        user: &User,
        oper: &Oper,
        now: i64,
    ) {
        let name = &oper.account;
        let notice = oper.use_notice;
        let others: Vec<SessionId> = {
            let mut sessions = lock(&self.sessions);
            sessions.insert(session, name.clone());
            sessions
                .iter()
                .filter(|(s, a)| **s != session && a.eq_ignore_ascii_case(name))
                .map(|(s, _)| *s)
                .collect()
        };
        // ccontrol.cc:1583-1590.
        let text = if suspended(oper, now) {
            format!("Authentication successful as {name}, however you are currently suspended ")
        } else {
            format!("Authentication successful as {name}! ")
        };
        tell(ctx, session, notice, &text);
        // ccontrol.cc:1593-1612: the other clients authenticated as the oper.
        let new_mask = mask(user);
        let mut count = 0;
        for other in others {
            let Some(o) = state.users.get(&other) else {
                continue;
            };
            count += 1;
            if count == 1 {
                let text = format!("The following clients are already authenticated as {name}:");
                tell(ctx, session, notice, &text);
            }
            let text = format!("New authentification as you ({name}) by {new_mask}");
            tell(ctx, other, notice, &text);
            let server = crate::cmd_info::server_name(state, o.owner.server);
            let label = server.split('.').next().unwrap_or_default();
            tell(
                ctx,
                session,
                notice,
                &format!("    {} ({label}.*)", mask(o)),
            );
        }
        // ccontrol.cc:1613-1614.
        let server = crate::cmd_info::server_name(state, user.owner.server);
        let line = format!("({name}) - {new_mask} - AUTHENTICATED ({server})");
        ctx.log_event(tracing::Level::INFO, None, &line);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
