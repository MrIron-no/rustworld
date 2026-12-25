//! Network sessions bound to their users, account flags, and the `users_lastseen` refresh (specs/2026-12-24-mod-
//! cservice-phase-2.md, "Accounts").
//!
//! # Binding
//!
//! A session with an account is bound to the user of its account id (`account_meta.id`, which X's LOGIN sets to
//! `users.id`): the user whose `users.id` it is ([`Cservice::account_user_of`], the one lookup of a session's user
//! from its account). Only an account without an id (0: one an ircu2 server set) is bound by name, to the user whose
//! name is the account, compared as GNUWorld's `noCaseCompare` (ASCII). GNUWorld looks the user up by the account's
//! name everywhere (`getUserRecord(theClient->getAccount())`, cservice.cc 4400, 4423, 4459, 8382); binding by id is the
//! user's direction of 2026-12-25 (Q9, Q19, Q20): a web rename keeps the session bound (the record renamed), a user
//! deleted and added again (a new id) does not take the old session, and an account change to an id without a user
//! unbinds.
//!
//! Bound: every session in the snapshot with an account at load and on `Resync` (GNUWorld meets the network's users
//! at its burst, `OnNick`, cservice.cc 4446-4473); on `UserConnected` with an account (`OnNick`); on `AccountChange`
//! to an account (`OnAccount`, 4393-4408); when a user appears (the sessions of its id, and those without an id of
//! its name), or is renamed (the sessions without an id of the old and the new name). A session is unbound when it
//! quits or is killed (`handleClientExit`, 4419-4439), when its user's row is removed (the cache drops the binding;
//! telling the session is phase 3's), and when an account change or a `Resync` finds no user for it. An account name
//! the mesh does not allow (`valid_account`; GNUWorld's names may be longer than 12) is never a session's account, so
//! such a user is never bound by name.
//!
//! A session the core reports as a live connect ([`ConnectKind::Live`]: a mesh client's connect, or a P10 `NICK`
//! from a server that is not bursting) with an account is logged in as GNUWorld's `OnNick` does (`doCommonAuth`,
//! 4471: the notices, `users_lastseen`, `user_sec_history`, no account sent); one of a burst, a netsplit heal or a
//! correction, or present at load or in a `Resync`, is bound silently: a net heal is not a new login (R3).
//!
//! # Account flags
//!
//! GNUWorld's `sendAccountFlags` (cservice.cc 9082-9125): the user's flags mapped by `flagMap` (cservice.h 391-398;
//! iClient.h 104-110) and, when they differ from the session's flags in the snapshot, an `AccountSet` with the
//! session's account, its own account id (as GNUWorld's `AC`, src/server.cc 3077-3078) and the new flags. Sent when a session is bound (`OnNick`, 4466) and for every
//! bound session when its user's row changes (`updateUsers`, 2886).
//!
//! # `users_lastseen`
//!
//! The 24-hour refresh of `cacheExpireUsers` (cservice.cc 2373-2438), every `cache_interval`: a user bound for more
//! than a day gets its `users_lastseen` row made if missing and its `last_seen` set to now, and its day starts
//! again. GNUWorld's idle eviction is gone (D1: everything is cached).

use rustworld_core::{ConnectKind, Ctx};
use rustworld_mesh::{Action, SessionId, State};
use tracing::Level;

use crate::Cservice;
use crate::cache::records::user_flags;
use crate::cache::{CacheChange, name_key};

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

    /// The user of `session`'s network account in `net` (see the module documentation: by its account id, by its
    /// name when the id is 0), whether or not the session is bound to it.
    pub fn account_user_of(&self, net: &State, session: SessionId) -> Option<i32> {
        let client = net.users.get(&session)?;
        let account = client.account.as_deref()?;
        self.cache
            .account_user(account, client.account_meta.id)
            .map(|u| u.record.id)
    }

    /// Binds `session` to the user of its account in `net` ([`Cservice::account_user_of`]) at local time `now`, and
    /// sends its flags when the binding is new: `Some(true)` for a new binding, `Some(false)` for one already there,
    /// `None` when not bound.
    fn bind_session(
        &mut self,
        ctx: &Ctx,
        net: &State,
        session: SessionId,
        now: i64,
    ) -> Option<bool> {
        let user_id = self.account_user_of(net, session)?;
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
        self.send_flags_of(ctx, net, session, user.record.flags);
    }

    /// `sendAccountFlags` (cservice.cc 9092-9102) of user flags `user_flags` for `session`: sent when they map to other
    /// account flags than the session's.
    fn send_flags_of(&self, ctx: &Ctx, net: &State, session: SessionId, user_flags: u32) {
        let Some(client) = net.users.get(&session) else {
            return;
        };
        let Some(account) = client.account.clone() else {
            return;
        };
        let flags = account_flags(user_flags);
        if client.account_meta.flags == flags {
            return;
        }
        let action = Action::AccountSet {
            target: session,
            account,
            // The client's own account id, as `xServer::UpdateAccountFlags` (src/server.cc 3077-3078).
            id: client.account_meta.id,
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
            let still = self.account_user_of(net, session) == Some(user_id);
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

    /// A session connected (`OnNick`, cservice.cc 4446-4473) with connect kind `kind`, at local time `now_ms` (unix
    /// milliseconds) and database time `now_db`: with an
    /// account, its flags checked (4457-4463), then bound silently if it is part of a burst, or by `doCommonAuth` (as
    /// a login with the account it has, `LoC`: no account sent) if it is a live connect (R3).
    pub(crate) async fn on_user_connected(
        &mut self,
        ctx: &Ctx,
        net: &State,
        session: SessionId,
        kind: ConnectKind,
        now_ms: u64,
        now_db: i64,
    ) {
        let now = i64::try_from(now_ms / 1000).unwrap_or(i64::MAX);
        let user = self
            .account_user_of(net, session)
            .and_then(|id| self.cache.user(id))
            .map(|u| (u.record.id, u.record.flags));
        match user {
            Some((id, flags))
                // R3: the core's connect kind is GNUWorld's `isBursting()` test (cservice.cc 4467-4473): a netsplit
                // heal, a linking server, a P10 burst and a correction bring users back already logged in.
                if kind.is_live() && self.cache.bound_user(session).is_none() =>
            {
                self.send_flags_of(ctx, net, session, flags);
                self.do_common_auth(ctx, net, session, id, now, now_db)
                    .await;
            }
            _ => {
                self.bind_session(ctx, net, session, now);
            }
        }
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
        if account.is_none() || self.bind_session(ctx, net, session, now).is_none() {
            // No account, or no user of its id (of its name for an id of 0): the session is bound to no one.
            self.cache.unbind(session);
        }
    }

    /// Binds every session of `net` whose account has one of the ids `ids`, or no id and one of the name keys
    /// `names`, to the user of its account ([`Cservice::account_user_of`]), or unbinds it when there is none: after a
    /// user appears, is renamed or goes.
    fn rebind(&mut self, ctx: &Ctx, net: &State, ids: &[i32], names: &[String], now: i64) {
        let sessions: Vec<SessionId> = net
            .users
            .iter()
            .filter(|(_, u)| {
                u.account.as_deref().is_some_and(|a| {
                    if u.account_meta.id == 0 {
                        names.contains(&name_key(a))
                    } else {
                        i32::try_from(u.account_meta.id).is_ok_and(|id| ids.contains(&id))
                    }
                })
            })
            .map(|(s, _)| *s)
            .collect();
        for session in sessions {
            match self.account_user_of(net, session) {
                Some(user_id) => {
                    if self.cache.bind(session, user_id, now) {
                        self.send_account_flags(ctx, net, session);
                    }
                }
                None => {
                    self.cache.unbind(session);
                }
            }
        }
    }

    /// A session left the network (`handleClientExit`, cservice.cc 4419-4439).
    pub(crate) fn on_session_gone(&mut self, session: SessionId) {
        self.cache.unbind(session);
    }

    /// The account side of cache changes: a changed user's flags go to each of its bound sessions (`updateUsers`,
    /// cservice.cc 2884-2887); a user that appears or goes has the sessions of its id bound again, and a user that
    /// appears, is renamed or goes the sessions without an id of its names.
    pub(crate) fn account_changes(&mut self, ctx: &Ctx, net: &State, changes: &[CacheChange]) {
        // The ids and names whose sessions are bound again, once for the whole batch.
        let mut ids: std::collections::BTreeSet<i32> = std::collections::BTreeSet::new();
        let mut names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for change in changes {
            match change {
                CacheChange::UserAdded { id } => {
                    ids.insert(*id);
                    if let Some(u) = self.cache.user(*id) {
                        names.insert(name_key(&u.record.user_name));
                    }
                }
                CacheChange::UserChanged { id, old_name, .. } => {
                    if let Some(new_name) =
                        self.cache.user(*id).map(|u| name_key(&u.record.user_name))
                        && new_name != name_key(old_name)
                    {
                        names.insert(name_key(old_name));
                        names.insert(new_name);
                    }
                    let sessions: Vec<SessionId> = self
                        .cache
                        .user(*id)
                        .map(|u| u.rt.sessions.clone())
                        .unwrap_or_default();
                    for session in sessions {
                        self.send_account_flags(ctx, net, session);
                    }
                }
                CacheChange::UserRemoved {
                    id,
                    user_name,
                    sessions,
                } => {
                    ids.insert(*id);
                    if !sessions.is_empty() {
                        Self::accounts_log(
                            ctx,
                            Level::INFO,
                            &format!(
                                "user {user_name} removed from the database; {} session(s) no longer bound to it",
                                sessions.len()
                            ),
                        );
                    }
                    // Another user of the same name may hold it now (for a session without an id).
                    names.insert(name_key(user_name));
                }
                _ => {}
            }
        }
        if !ids.is_empty() || !names.is_empty() {
            let ids: Vec<i32> = ids.into_iter().collect();
            let names: Vec<String> = names.into_iter().collect();
            self.rebind(ctx, net, &ids, &names, Cservice::now());
        }
    }

    /// The 24-hour `users_lastseen` refresh of `cacheExpireUsers` (cservice.cc 2387-2422) at local time `now` (the
    /// database's time is [`Cservice::current_time`]). Returns how many `users_lastseen` rows were refreshed.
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
        if due.is_empty() {
            return 0;
        }
        let last_seen = i32::try_from(self.current_time(now)).unwrap_or(i32::MAX);
        // cservice.cc 2392-2408: a missing row is made first (users_lastseen's key is user_id, doc/cservice.sql 275);
        // then setLastSeen (sqlUser.cc 200-218). Both for all the users at once; a user deleted since the cache last
        // saw it is left out (its row would fail the foreign key, and with it the whole batch).
        let made = sqlx::query(
            "INSERT INTO users_lastseen (user_id, last_seen, last_updated) \
             SELECT u, date_part('epoch', CURRENT_TIMESTAMP)::int, date_part('epoch', CURRENT_TIMESTAMP)::int \
             FROM unnest($1::int[]) AS u WHERE EXISTS (SELECT 1 FROM users WHERE id = u) \
             ON CONFLICT (user_id) DO NOTHING",
        )
        .bind(&due)
        .execute(&pool)
        .await;
        let updated = match made {
            Ok(_) => {
                sqlx::query(
                    "UPDATE users_lastseen SET last_seen = $1, \
                     last_updated = date_part('epoch', CURRENT_TIMESTAMP)::int WHERE user_id = ANY ($2)",
                )
                .bind(last_seen)
                .bind(&due)
                .execute(&pool)
                .await
            }
            Err(e) => Err(e),
        };
        let refreshed = match updated {
            Ok(done) => usize::try_from(done.rows_affected()).unwrap_or(usize::MAX),
            Err(e) => {
                Self::accounts_log(
                    ctx,
                    Level::WARN,
                    &format!("refreshing users_lastseen of {} user(s): {e}", due.len()),
                );
                return 0;
            }
        };
        for id in &due {
            if let Some(u) = self.cache.user_mut(*id) {
                u.rt.bound_since = now;
            }
        }
        refreshed
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
