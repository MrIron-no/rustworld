//! Admin access: GNUWorld's `getAdminAccessLevel` (cservice.cc 1868-1902), a user's level on the channel `*`.
//!
//! `getEffectiveAccessLevel`, the coder tiers and FORCE are phase 4's.
//!
//! GNUWorld stops (`::exit(0)`, cservice.cc 1838-1842, 1886-1890) when the channel `*` is not registered; the port
//! logs one error and treats every user as no admin until `*` is there again (specs/cservice-deviations.md R10).

use std::sync::atomic::{AtomicBool, Ordering};

use rustworld_core::Ctx;
use rustworld_mesh::SessionId;
use tracing::Level;

use crate::Cservice;
use crate::cache::records::{User, user_flags};
use crate::cache::{Cache, LevelEntry};

/// The admin channel's name (cservice.cc 1838, 1886).
pub const ADMIN_CHANNEL: &str = "*";

/// Whether the missing `*` has been logged since it was last seen (R10).
#[derive(Debug, Default)]
pub struct StarWarning(AtomicBool);

impl StarWarning {
    /// Logs, once while `*` stays missing, that it is.
    fn missing(&self, ctx: Option<&Ctx>) {
        if !self.0.swap(true, Ordering::Relaxed) {
            let text = "Unable to locate channel '*'! Every user is treated as no admin until it is registered";
            match ctx {
                Some(ctx) => ctx.log_event(Level::ERROR, None, text),
                None => tracing::error!("{text}"),
            }
        }
    }

    /// `*` is there: a later loss is logged again.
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

impl Cservice {
    /// The level of `user` on `*` (see [`Cache::admin_channel_level`]), a missing `*` logged once (R10).
    pub(crate) fn star_level(&self, ctx: Option<&Ctx>, user: &User) -> Option<&LevelEntry> {
        match self.cache.admin_channel_level(user) {
            Ok(level) => {
                self.star_warning.found();
                level
            }
            Err(NoAdminChannel) => {
                self.star_warning.missing(ctx);
                None
            }
        }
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests;
