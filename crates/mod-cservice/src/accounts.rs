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
//! A session that connects with an account after the module's load, within [`LIVE_WINDOW_MS`] of now and, for a P10
//! user, not while its server is bursting (a live `+r` connect) is logged in as GNUWorld's `OnNick` does (`doCommonAuth`, 4471: the notices, `users_lastseen`,
//! `user_sec_history`, no account sent); one of a burst or a netsplit heal, or present at load or in a `Resync`, is
//! bound silently (R3, [`Cservice::is_live_connect`]).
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

use rustworld_core::Ctx;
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

/// How close to now a connect must be to count as live (R3), milliseconds, either side. A P10 user's own server
/// says whether it is bursting (`p10.servers[..].bursting`, ircu2's `IsBurst`, cleared by `END_OF_BURST`), which is
/// checked first; a mesh member's users have no such marker (`ServerLinked` names the member, not its users), so a
/// heal of the mesh is told by the connect time alone: a heal re-introduces anyone who connected before the split
/// with its original connect time. A client that just connected reaches the module within about a second (a P10
/// `NICK` timestamp is in whole seconds, delivery normally sub-second); 10 s leaves room for a busy host and modest
/// clock skew between members. A connect time further in the future than that (a P10 server's clock far ahead) is
/// not live either. A skewed or late live connect is only bound silently (no notices), never refused.
pub const LIVE_WINDOW_MS: u64 = 10_000;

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

    /// Whether `session`'s account is a live `+r` connect rather than one of a burst (R3; GNUWorld: neither the uplink
    /// nor the client's server `isBursting()`, cservice.cc 4467-4473), at local time `now_ms` (unix milliseconds): not
    /// a P10 user of a server still bursting (ircu3 p10.rs 262-263), connected after the module's load, and within
    /// [`LIVE_WINDOW_MS`] of now either side. A session of unknown connect time (0) counts as a burst.
    pub fn is_live_connect(&self, net: &State, session: SessionId, now_ms: u64) -> bool {
        let bursting = net
            .p10
            .users
            .get(&session)
            .and_then(|f| net.p10.servers.get(&f.server))
            .is_some_and(|s| s.bursting);
        !bursting
            && net.users.get(&session).is_some_and(|u| {
                u.connected_ms != 0
                    && u.connected_ms > self.loaded_ms
                    && now_ms.saturating_sub(u.connected_ms) <= LIVE_WINDOW_MS
                    && u.connected_ms <= now_ms.saturating_add(LIVE_WINDOW_MS)
            })
    }

    /// A session connected (`OnNick`, cservice.cc 4446-4473) at local time `now_ms` (unix milliseconds) and database
    /// time `now_db`: with an
    /// account, its flags checked (4457-4463), then bound silently if it is part of a burst, or by `doCommonAuth` (as
    /// a login with the account it has, `LoC`: no account sent) if it is a live connect (R3).
    pub(crate) async fn on_user_connected(
        &mut self,
        ctx: &Ctx,
        net: &State,
        session: SessionId,
        now_ms: u64,
        now_db: i64,
    ) {
        let now = i64::try_from(now_ms / 1000).unwrap_or(i64::MAX);
        let user = net
            .users
            .get(&session)
            .and_then(|u| u.account.as_deref())
            .and_then(|a| self.cache.user_by_name(a))
            .map(|u| (u.record.id, u.record.flags));
        match user {
            Some((id, flags))
                if self.is_live_connect(net, session, now_ms)
                    && self.cache.bound_user(session).is_none() =>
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
            // No account, or no user of that name: the session is bound to no one.
            self.cache.unbind(session);
        }
    }

    /// Binds every session of `net` whose account has one of the name keys `names` to the user that now holds that
    /// name, or unbinds it when no user does: after a user appears, is renamed or goes.
    fn rebind_names(&mut self, ctx: &Ctx, net: &State, names: &[String], now: i64) {
        let sessions: Vec<(SessionId, String)> = net
            .users
            .iter()
            .filter_map(|(s, u)| u.account.as_deref().map(|a| (*s, a.to_owned())))
            .filter(|(_, a)| names.contains(&name_key(a)))
            .collect();
        for (session, account) in sessions {
            match self.cache.user_by_name(&account).map(|u| u.record.id) {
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
    /// cservice.cc 2884-2887); a user that appears, is renamed or goes has the sessions of its names bound again.
    pub(crate) fn account_changes(&mut self, ctx: &Ctx, net: &State, changes: &[CacheChange]) {
        // The names whose sessions are bound again, once for the whole batch.
        let mut names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for change in changes {
            match change {
                CacheChange::UserAdded { id } => {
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
                    user_name,
                    sessions,
                    ..
                } => {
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
                    // Another user of the same name may hold it now.
                    names.insert(name_key(user_name));
                }
                _ => {}
            }
        }
        if !names.is_empty() {
            let names: Vec<String> = names.into_iter().collect();
            self.rebind_names(ctx, net, &names, Cservice::now());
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
