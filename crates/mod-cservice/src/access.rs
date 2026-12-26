//! Access levels: GNUWorld's `getAdminAccessLevel` (cservice.cc 1868-1902, a user's level on the channel `*`),
//! `getCoderAccessLevel` (1907-1927, on `coder_channel`), `isForced` (1401-1411) and `getEffectiveAccessLevel`
//! (1936-2008), the one level every command reads.
//!
//! GNUWorld stops (`::exit(0)`, cservice.cc 1838-1842, 1886-1890, 1913-1916) when the channel `*` or the coder channel
//! is not registered. The port refuses to load without `*` and stops the module (not the process) when `*` goes
//! while it runs (`Cservice::check_admin_channel`, R10); without the coder channel it logs one error and gives
//! level 0 until the channel is there again (S5). See specs/cservice-deviations.md.

use std::sync::atomic::{AtomicBool, Ordering};

use rustworld_core::{Ctx, ModuleError};
use rustworld_mesh::SessionId;
use tracing::Level;

use crate::Cservice;
use crate::cache::records::{User, channel_flags, user_flags};
use crate::cache::{Cache, LevelEntry};

/// The admin channel's name (cservice.cc 1838, 1886).
pub const ADMIN_CHANNEL: &str = "*";

/// Whether a missing coder channel (S5) has been logged since it was last seen.
#[derive(Debug, Default)]
pub struct StarWarning(AtomicBool);

impl StarWarning {
    /// Logs `text`, once while the channel stays missing.
    fn missing(&self, ctx: Option<&Ctx>, text: &str) {
        if !self.0.swap(true, Ordering::Relaxed) {
            match ctx {
                Some(ctx) => ctx.log_event(Level::ERROR, None, text),
                None => tracing::error!("{text}"),
            }
        }
    }

    /// The channel is there: a later loss is logged again.
    fn found(&self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// The channel `*` is not held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoAdminChannel;

impl Cache {
    /// The level of `user` on `*`, or [`NoAdminChannel`] when `*` is not held.
    pub fn admin_channel_level(&self, user: &User) -> Result<Option<&LevelEntry>, NoAdminChannel> {
        let star = self.channel_by_name(ADMIN_CHANNEL).ok_or(NoAdminChannel)?;
        Ok(self.level(user.id, star.record.id))
    }
}

/// The text of a missing `*` (GNUWorld's `LOG(FATAL)`, cservice.cc 1887), also the quit reason of a module stopped
/// by it.
pub const NO_ADMIN_CHANNEL: &str = "Unable to locate channel '*'! Sorry, I can't continue..";

impl Cservice {
    /// The level of `user` on `*` (see [`Cache::admin_channel_level`]); none while `*` is missing, which stops the
    /// module at the end of the delivery ([`Cservice::check_admin_channel`]).
    pub(crate) fn star_level(&self, _ctx: Option<&Ctx>, user: &User) -> Option<&LevelEntry> {
        self.cache.admin_channel_level(user).ok().flatten()
    }

    /// R10 (the user's decision of 2026-12-26), at the load: the cache must hold the channel `*`, or the module
    /// refuses to load (GNUWorld exits at the first admin lookup, cservice.cc 1886-1890). From then on its loss stops
    /// the module.
    pub(crate) fn require_admin_channel(&mut self) -> Result<(), ModuleError> {
        if self.cache.channel_by_name(ADMIN_CHANNEL).is_none() {
            return Err(ModuleError::Other(format!(
                "Unable to locate channel '{ADMIN_CHANNEL}' (the admin channel: its levels are the admin levels); \
                 register it before loading cservice"
            )));
        }
        self.star_required = true;
        Ok(())
    }

    /// R10 (the user's decision of 2026-12-26), after each delivery: once loaded with `*`, a cache without it (its row
    /// deleted or purged) is logged at ERROR (the logger has no FATAL level; GNUWorld's `LOG(FATAL)`) and
    /// [`ModuleError::Fatal`] returned, so the host stops the module and X quits; the other modules keep running
    /// (GNUWorld: `::exit(0)`, the whole process).
    pub(crate) fn check_admin_channel(&self, ctx: &Ctx) -> Result<(), ModuleError> {
        if !self.star_required || self.cache.channel_by_name(ADMIN_CHANNEL).is_some() {
            return Ok(());
        }
        ctx.log_event(
            Level::ERROR,
            None,
            &format!("{NO_ADMIN_CHANNEL} (its row was deleted or purged: the module stops)"),
        );
        Err(ModuleError::Fatal(NO_ADMIN_CHANNEL.to_owned()))
    }

    /// `getAdminAccessLevel(theUser, verify)` (cservice.cc 1868-1902) at database time `now_db`: 0 for a user
    /// suspended globally (1874-1876) or with NOADMIN (1878-1880), for an alumnus unless `verify` (1883-1884), for one
    /// with no level on `*` or whose level there is suspended (`suspend_expires > currentTime()`, 1895-1896); else
    /// its access on `*`.
    pub fn admin_access_level(
        &self,
        ctx: Option<&Ctx>,
        user: &User,
        verify: bool,
        now_db: i64,
    ) -> i32 {
        if user.has(user_flags::F_GLOBAL_SUSPEND) || user.has(user_flags::F_NOADMIN) {
            return 0;
        }
        if !verify && user.has(user_flags::F_ALUMNI) {
            return 0;
        }
        match self.star_level(ctx, user) {
            Some(level) if level.record.suspend_expires > now_db => 0,
            Some(level) => level.record.access,
            None => 0,
        }
    }

    /// The admin level of the user `session` is logged in as (0 when it is not), at database time `now_db`: what
    /// dispatch and the flood exemption read (cservice.cc 597-600, 726-730).
    pub fn admin_level(&self, ctx: Option<&Ctx>, session: SessionId, now_db: i64) -> i32 {
        self.cache
            .bound_user(session)
            .and_then(|id| self.cache.user(id))
            .map_or(0, |u| {
                self.admin_access_level(ctx, &u.record, false, now_db)
            })
    }
}

/// `getEffectiveAccessLevel`'s notice to a user suspended globally (cservice.cc 1945).
pub const ACCOUNT_SUSPENDED: &str = "Your account has been suspended.";

impl Cservice {
    /// `getCoderAccessLevel(theUser)` (cservice.cc 1907-1927): 0 for a user suspended globally, else its access on
    /// `coder_channel` (its suspension not looked at), 0 without a level. A missing coder channel is logged once and
    /// gives 0 (S5; GNUWorld exits).
    pub fn coder_access_level(&self, ctx: Option<&Ctx>, user: &User) -> i32 {
        if user.has(user_flags::F_GLOBAL_SUSPEND) {
            return 0;
        }
        let Some(chan) = self.cache.channel_by_name(&self.config.coder_channel) else {
            let text = format!(
                "Unable to locate channel '{}'! Every user has coder level 0 until it is registered",
                self.config.coder_channel
            );
            self.coder_warning.missing(ctx, &text);
            return 0;
        };
        self.coder_warning.found();
        self.cache
            .level(user.id, chan.record.id)
            .map_or(0, |l| l.record.access)
    }

    /// `isForced(theChan, theUser)` (cservice.cc 1401-1411): the level user `user_id` has forced on channel
    /// `channel_id`, 0 when none.
    pub fn is_forced(&self, channel_id: i32, user_id: i32) -> u16 {
        self.cache
            .channel(channel_id)
            .and_then(|c| c.rt.force.get(&user_id))
            .map_or(0, |(level, _)| *level)
    }

    /// `getEffectiveAccessLevel(theUser, theChan, notify)` (cservice.cc 1936-2008) of user `user_id` on channel
    /// `channel_id` at database time `now_db`, in GNUWorld's order:
    ///
    /// 1. a user suspended globally has 0, and with `notify` every session bound to it is told
    ///    [`ACCOUNT_SUSPENDED`] (1943-1948);
    /// 2. a forced level is the level (1954-1957);
    /// 3. no level on the channel is 0 (1959-1962);
    /// 4. a suspended channel is 0, told "The channel %s has been suspended by a cservice administrator."
    ///    (1966-1974);
    /// 5. a suspended level (`suspend_expires > currentTime()`) is 0, told "Your access on %s has been suspended."
    ///    (1981-1988);
    /// 6. on `*`, the admin level ([`Cservice::admin_access_level`], so ALUMNI and NOADMIN count, 1994-1997);
    /// 7. else the level's access.
    ///
    /// The notices are GNUWorld's hard-coded English, sent at every call with `notify` to every bound session
    /// (`noticeAllAuthedClients`), and only when the user has one (`isAuthed()`).
    pub fn effective_access_level(
        &mut self,
        ctx: &Ctx,
        user_id: i32,
        channel_id: i32,
        notify: bool,
        now_db: i64,
    ) -> i32 {
        let Some((user, authed)) = self
            .cache
            .user(user_id)
            .map(|u| (u.record.clone(), !u.rt.sessions.is_empty()))
        else {
            return 0;
        };
        let tell = authed && notify;
        if user.has(user_flags::F_GLOBAL_SUSPEND) {
            if tell {
                self.notice_all_authed(ctx, user_id, ACCOUNT_SUSPENDED);
            }
            return 0;
        }
        let forced = self.is_forced(channel_id, user_id);
        if forced > 0 {
            return i32::from(forced);
        }
        let Some(chan) = self.cache.channel(channel_id).map(|c| c.record.clone()) else {
            return 0;
        };
        let Some(level) = self
            .cache
            .level(user_id, channel_id)
            .map(|l| l.record.clone())
        else {
            return 0;
        };
        if chan.has(channel_flags::F_SUSPEND) {
            if tell {
                let text = format!(
                    "The channel {} has been suspended by a cservice administrator.",
                    chan.name
                );
                self.notice_all_authed(ctx, user_id, &text);
            }
            return 0;
        }
        if level.suspend_expires > now_db {
            if tell {
                let text = format!("Your access on {} has been suspended.", chan.name);
                self.notice_all_authed(ctx, user_id, &text);
            }
            return 0;
        }
        let star = self
            .cache
            .channel_by_name(ADMIN_CHANNEL)
            .map(|c| c.record.id);
        if star == Some(channel_id) {
            return self.admin_access_level(Some(ctx), &user, false, now_db);
        }
        level.access
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests;
