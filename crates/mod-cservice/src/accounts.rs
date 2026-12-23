//! Network sessions bound to their users, account flags, and the `users_lastseen` refresh (specs/2026-12-24-mod-
//! cservice-phase-2.md, "Accounts").
//!
//! # Binding
//!
//! A session is bound to the user whose name is the session's account, compared as GNUWorld's `noCaseCompare`
//! (ASCII): for every session in the snapshot with an account at load and on `Resync` (GNUWorld meets the network's
//! users at its burst, `OnNick`, cservice.cc 4446-4473); on `UserConnected` with an account (`OnNick`); on
//! `AccountChange` to an account (`OnAccount`, 4393-4408). A session is unbound when it quits or is killed
//! (`handleClientExit`, 4419-4439), and when its user's row is removed (the cache drops the binding; telling the
//! session is phase 3's). An account name the mesh does not allow (`valid_account`; GNUWorld's names may be longer
//! than 12) is never a session's account, so such a user is never bound.
//!
//! Binding only: GNUWorld's login side of a live `+r` connect (`doCommonAuth`, 4471) is phase 3's.
//!
//! # Account flags
//!
//! GNUWorld's `sendAccountFlags` (cservice.cc 9082-9125): the user's flags mapped by `flagMap` (cservice.h 391-398;
//! iClient.h 104-110) and, when they differ from the session's flags in the snapshot, an `AccountSet` with the
//! session's account, the user's id and the new flags. Sent when a session is bound (`OnNick`, 4466) and for every
//! bound session when its user's row changes (`updateUsers`, 2886).
//!
//! # `users_lastseen`
//!
//! The 24-hour refresh of `cacheExpireUsers` (cservice.cc 2373-2438), every `cache_interval`: a user bound for more
//! than a day gets its `users_lastseen` row made if missing and its `last_seen` set to now, and its day starts
//! again. GNUWorld's idle eviction is gone (D1: everything is cached).

use rustworld_core::Ctx;
use rustworld_mesh::{Action, SessionId, State};
use tracing::Level;

use crate::Cservice;
use crate::cache::CacheChange;
use crate::cache::records::user_flags;

/// The log sub-target of the accounts.
pub const LOG_TARGET: &str = "accounts";

/// GNUWorld's `flagMap` (cservice.h 391-398): each `sqlUser` flag and its account flag (iClient.h 104-110).
pub const FLAG_MAP: [(u32, u64); 7] = [
    (user_flags::F_TOTP_ENABLED, 0x001),
    (user_flags::F_TOTP_REQ_IPR, 0x002),
    (user_flags::F_GLOBAL_SUSPEND, 0x004),
    (user_flags::F_FRAUD, 0x008),
    (user_flags::F_CERTONLY, 0x010),
    (user_flags::F_CERT_DISABLE_TOTP, 0x020),
    (user_flags::F_WEB_DISABLE_TOTP, 0x040),
];

/// How long a user is bound before its `users_lastseen` is refreshed (cservice.cc 2389: 86400).
pub const LASTSEEN_AFTER: i64 = 86_400;

/// `makeAccountFlags` (cservice.cc 9104-9112): the account flags of user flags `flags`.
pub fn account_flags(flags: u32) -> u64 {
    FLAG_MAP
        .iter()
        .filter(|(user, _)| flags & user != 0)
        .fold(0, |acc, (_, account)| acc | account)
}

impl Cservice {
    fn accounts_log(ctx: &Ctx, level: Level, text: &str) {
        ctx.log_event(level, Some(LOG_TARGET), text);
    }

    /// Binds `session` to the user named by its account in `net` at local time `now`, and sends its flags when the
    /// binding is new: `Some(true)` for a new binding, `Some(false)` for one already there, `None` when not bound.
    fn bind_session(
        &mut self,
        ctx: &Ctx,
        net: &State,
        session: SessionId,
        now: i64,
    ) -> Option<bool> {
        let account = net.users.get(&session)?.account.as_deref()?;
        let user_id = self.cache.user_by_name(account)?.record.id;
        let new = self.cache.bind(session, user_id, now);
        if new {
            self.send_account_flags(ctx, net, session);
        }
        Some(new)
    }

    /// `sendAccountFlags(theUser, theClient)` (cservice.cc 9095-9102) for bound session `session`.
    pub(crate) fn send_account_flags(&self, ctx: &Ctx, net: &State, session: SessionId) {
        let Some(user) = self
            .cache
            .bound_user(session)
            .and_then(|id| self.cache.user(id))
        else {
            return;
        };
        let Some(client) = net.users.get(&session) else {
            return;
        };
        let Some(account) = client.account.clone() else {
            return;
        };
        let flags = account_flags(user.record.flags);
        if client.account_meta.flags == flags {
            return;
        }
        let action = Action::AccountSet {
            target: session,
            account,
            id: u64::try_from(user.record.id).unwrap_or_default(),
            flags,
        };
        if let Err(e) = ctx.submit(action) {
            Self::accounts_log(
                ctx,
                Level::WARN,
                &format!("account flags for {} not sent: {e}", client.nick),
            );
        }
    }

    /// Binds every session of `net` with an account and unbinds those no longer there or no longer matching (at load
    /// and on `Resync`); the flags of every bound session are checked.
    pub(crate) fn bind_all(&mut self, ctx: &Ctx, net: &State, now: i64) {
        let bound: Vec<(SessionId, i32)> = self.cache.bindings().collect();
        for (session, user_id) in bound {
            let still = net
                .users
                .get(&session)
                .and_then(|u| u.account.as_deref())
                .and_then(|a| self.cache.user_by_name(a))
                .is_some_and(|u| u.record.id == user_id);
            if !still {
                self.cache.unbind(session);
            }
        }
        let sessions: Vec<SessionId> = net.users.keys().copied().collect();
        for session in sessions {
            if self.bind_session(ctx, net, session, now) == Some(false) {
                self.send_account_flags(ctx, net, session);
            }
        }
    }

    /// A session connected (`OnNick`, cservice.cc 4446-4473): bound if it has an account.
    pub(crate) fn on_user_connected(
        &mut self,
        ctx: &Ctx,
        net: &State,
        session: SessionId,
        now: i64,
    ) {
        self.bind_session(ctx, net, session, now);
    }

    /// A session's account changed (`OnAccount`, cservice.cc 4393-4408).
    pub(crate) fn on_account_change(
        &mut self,
        ctx: &Ctx,
        net: &State,
        session: SessionId,
        account: Option<&str>,
        now: i64,
    ) {
        if account.is_none() {
            self.cache.unbind(session);
            return;
        }
        self.bind_session(ctx, net, session, now);
    }

    /// A session left the network (`handleClientExit`, cservice.cc 4419-4439).
    pub(crate) fn on_session_gone(&mut self, session: SessionId) {
        self.cache.unbind(session);
    }

    /// The account side of cache changes: a changed user's flags go to each of its bound sessions (`updateUsers`,
    /// cservice.cc 2884-2887).
    pub(crate) fn account_changes(&mut self, ctx: &Ctx, net: &State, changes: &[CacheChange]) {
        for change in changes {
            match change {
                CacheChange::UserChanged { id, .. } => {
                    let sessions: Vec<SessionId> = self
                        .cache
                        .user(*id)
                        .map(|u| u.rt.sessions.iter().copied().collect())
                        .unwrap_or_default();
                    for session in sessions {
                        self.send_account_flags(ctx, net, session);
                    }
                }
                CacheChange::UserRemoved {
                    user_name,
                    sessions,
                    ..
                } if !sessions.is_empty() => Self::accounts_log(
                    ctx,
                    Level::INFO,
                    &format!(
                        "user {user_name} removed from the database; {} session(s) no longer bound to it",
                        sessions.len()
                    ),
                ),
                _ => {}
            }
        }
    }

    /// The 24-hour `users_lastseen` refresh of `cacheExpireUsers` (cservice.cc 2387-2422) at local time `now` (the
    /// database's time is [`Cservice::current_time`]). Returns how many users were refreshed.
    pub(crate) async fn refresh_lastseen(&mut self, ctx: &Ctx, now: i64) -> usize {
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return 0;
        };
        let due: Vec<i32> = self
            .cache
            .users()
            .filter(|u| !u.rt.sessions.is_empty() && u.rt.bound_since + LASTSEEN_AFTER < now)
            .map(|u| u.record.id)
            .collect();
        let last_seen = self.current_time(now);
        let mut done = 0;
        for id in due {
            // cservice.cc 2392-2408: a missing row is made first; then setLastSeen (sqlUser.cc 200-218).
            let made = sqlx::query(
                "INSERT INTO users_lastseen (user_id, last_seen, last_updated) VALUES ($1, \
                 date_part('epoch', CURRENT_TIMESTAMP)::int, date_part('epoch', CURRENT_TIMESTAMP)::int) \
                 ON CONFLICT (user_id) DO NOTHING",
            )
            .bind(id)
            .execute(&pool)
            .await;
            let updated = match made {
                Ok(_) => {
                    sqlx::query(
                        "UPDATE users_lastseen SET last_seen = $1, \
                         last_updated = date_part('epoch', CURRENT_TIMESTAMP)::int WHERE user_id = $2",
                    )
                    .bind(i32::try_from(last_seen).unwrap_or(i32::MAX))
                    .bind(id)
                    .execute(&pool)
                    .await
                }
                Err(e) => Err(e),
            };
            match updated {
                Ok(_) => {
                    if let Some(u) = self.cache.user_mut(id) {
                        u.rt.bound_since = now;
                    }
                    done += 1;
                }
                Err(e) => Self::accounts_log(
                    ctx,
                    Level::WARN,
                    &format!("refreshing users_lastseen of user {id}: {e}"),
                ),
            }
        }
        done
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
