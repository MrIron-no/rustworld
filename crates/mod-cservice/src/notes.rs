//! GNUWorld's notes to users: `NoteAllAuthedClients` (cservice.cc 6582-6628), `NoteChannelManager` (6642-6647) and
//! `getChannelManager` (2840-2855), which the access-list commands (phase 6) use to tell a user, and a channel's
//! managers, what was done to an access.
//!
//! A note goes as a notice from X to every session bound to the user; a user with none gets it saved in `notices`
//! (shown at its next login, [`crate::auth`]), after its oldest saved notice is deleted when it has `max_notes` or
//! more. Nothing is sent or saved while X is not on the network (GNUWorld's `Connected && MyUplink`) or for an empty
//! text. The text is cut as GNUWorld's 1024-byte buffer cuts it.

use rustworld_core::Ctx;
use tracing::Level;

use crate::Cservice;
use crate::auth::common::cut;
use crate::store::users;

/// `NoteAllAuthedClients`' buffer less its terminating NUL (cservice.cc 6584-6588: `vsnprintf(buffer, 1024, …)`).
pub const NOTE_ROOM: usize = 1023;

/// The access of a channel's manager (`getChannelManager`, cservice.cc 2849).
pub const MANAGER_ACCESS: i32 = 500;

impl Cservice {
    /// `NoteAllAuthedClients(theUser, text)` (cservice.cc 6582-6628) for user `user_id`: `text` (cut at
    /// [`NOTE_ROOM`] bytes) to every session bound to it, each counted towards the session's output flood
    /// (`setOutputTotal`, 6600); with none bound, saved in `notices` ([`users::save_notice`], trimmed to
    /// `max_notes`). A failed save is logged (GNUWorld returns quietly).
    pub async fn note_all_authed_clients(&mut self, ctx: &Ctx, user_id: i32, text: &str) {
        if ctx.my_pseudo().is_none() || text.is_empty() {
            return;
        }
        let text = cut(text, NOTE_ROOM).to_owned();
        let sessions = self
            .cache
            .user(user_id)
            .map(|u| u.rt.sessions.clone())
            .unwrap_or_default();
        if !sessions.is_empty() {
            for s in sessions {
                self.notice(ctx, s, &text);
            }
            return;
        }
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return;
        };
        if let Err(e) = users::save_notice(&pool, user_id, &text, self.config.max_notes).await {
            ctx.log_event(
                Level::WARN,
                None,
                &format!("saving a notice for user {user_id}: {e}"),
            );
        }
    }

    /// `getChannelManager(channelId)` (cservice.cc 2840-2855): the users with a cached level of exactly 500 on channel
    /// `channel_id`, by user id (GNUWorld walks its level hash; U6).
    pub fn channel_managers(&self, channel_id: i32) -> Vec<i32> {
        self.cache
            .channel_levels(channel_id)
            .filter(|l| l.record.access == MANAGER_ACCESS)
            .map(|l| l.record.user_id)
            .filter(|id| self.cache.user(*id).is_some())
            .collect()
    }

    /// `NoteChannelManager(theChan, text)` (cservice.cc 6642-6647): `text` noted to each manager of channel
    /// `channel_id` ([`Cservice::channel_managers`]). The text goes as it is: GNUWorld passes it on as a printf format,
    /// so a `%` in a name is read as a conversion (U1).
    pub async fn note_channel_manager(&mut self, ctx: &Ctx, channel_id: i32, text: &str) {
        for manager in self.channel_managers(channel_id) {
            self.note_all_authed_clients(ctx, manager, text).await;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
