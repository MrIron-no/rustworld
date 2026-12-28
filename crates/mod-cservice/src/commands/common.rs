//! What several commands share: `isAuthed` (cservice.cc 1419-1438), `writeChannelLog` (5888-5906),
//! `outputChannelAccesses` (8836-8883), `dbErrorMessage` (5958-5962) and the access-list commands' `last_modif_by`.

use rustworld_core::Ctx;
use rustworld_mesh::{SessionId, State};
use tracing::Level;

use crate::Cservice;
use crate::cache::records::{User, level_flags};
use crate::dispatch::Request;
use crate::store::logs;
use crate::store::texts::{Arg, fill};

/// `isAuthed(theClient, true)`'s notice (cservice.cc 1435-1437).
pub const NOT_LOGGED_IN: &str = "Sorry, You must be logged in to use this command.";

/// The `added_by` and `last_modif_by` of a level the client shown as `nick_user_host` (`getNickUserHost()`), logged in as
/// `user`, writes: `(<user>) <nick!ident@host>` (ADDUSERCommand.cc 161, MODINFOCommand.cc 273-274 and the like).
pub fn modif_by(user: &User, nick_user_host: &str) -> String {
    format!("({}) {nick_user_host}", user.user_name)
}

/// `language::channels` (responses.h 80).
pub const CHANNELS: i32 = 46;

/// `outputChannelAccesses`' flush: a line is sent before it would reach 450 bytes (cservice.cc 8868).
pub const CHANNELS_FLUSH: usize = 450;

/// GNUWorld's `isOper()` (include/iClient.h 495): the client is shown as an operator (`+o`), by an operator grant or as a
/// pseudo-user shown as an operator (`pseudo_oper`, S17). The one oper test of the module.
pub fn is_oper(user: &rustworld_mesh::User) -> bool {
    user.shows_oper()
}

/// `nick!ident@host` of `session` as ircu shows it (`getNickUserHost()`, iClient.h 186-188: the hidden host of a
/// `+x` client with an account), if it is on the network.
pub fn nick_user_host(net: &State, session: SessionId) -> Option<String> {
    net.users.get(&session).map(|u| {
        format!(
            "{}!{}@{}",
            u.nick,
            u.ident,
            rustworld_core::query::displayed_host(net, u)
        )
    })
}

/// `nick!ident@host` of `session` with its real host (`getRealNickUserHost()`), if it is on the network.
pub fn real_nick_user_host(net: &State, session: SessionId) -> Option<String> {
    net.users
        .get(&session)
        .map(|u| format!("{}!{}@{}", u.nick, u.ident, u.host))
}

impl Cservice {
    /// The user `session` is logged in as (`isAuthed(theClient, false)`, cservice.cc 1419-1438).
    pub fn authed_user(&self, session: SessionId) -> Option<User> {
        self.cache
            .bound_user(session)
            .and_then(|id| self.cache.user(id))
            .map(|u| u.record.clone())
    }

    /// `isAuthed(theClient, true)`: the user the request's client is logged in as, or [`NOT_LOGGED_IN`] told.
    pub fn authed_or_tell(&mut self, ctx: &Ctx, req: &Request<'_>) -> Option<User> {
        let user = self.authed_user(req.from);
        if user.is_none() {
            self.notice(ctx, req.from, NOT_LOGGED_IN);
        }
        user
    }

    /// `dbErrorMessage(theClient)` (cservice.cc 5958-5962): [`DB_ERROR`](crate::commands::responses::DB_ERROR) to
    /// `to` in its language (U4h; English when it is not logged in), and the database errors counted (`dbErrors`:
    /// GNUWorld only counts it and never shows it).
    pub fn db_error_message(&mut self, ctx: &Ctx, to: SessionId) {
        self.db_errors = self.db_errors.saturating_add(1);
        let lang = self.authed_user(to).map(|u| u.language_id);
        let text = self.own_response(lang, crate::commands::responses::DB_ERROR);
        self.notice(ctx, to, &text);
    }

    /// `writeChannelLog(theChannel, theClient, eventType, theMessage)` (cservice.cc 5888-5906): a `channellog` row for
    /// channel `channel_id`, `[<X's nick>]: <nick!ident@host> (<user or Not Logged In>) <message>` at database time
    /// `now_db`. The mask is the one ircu shows (`getNickUserHost()`). A failed write is logged (GNUWorld ignores it).
    #[allow(clippy::too_many_arguments)]
    pub async fn write_channel_log(
        &self,
        ctx: &Ctx,
        net: &State,
        channel_id: i32,
        session: SessionId,
        event: i32,
        message: &str,
        now_db: i64,
    ) {
        let Some(store) = &self.store else {
            return;
        };
        let who = self
            .authed_user(session)
            .map_or_else(|| "Not Logged In".to_owned(), |u| u.user_name);
        let mask = nick_user_host(net, session).unwrap_or_default();
        let text = format!("[{}]: {mask} ({who}) {message}", self.config.nick);
        if let Err(e) =
            logs::insert_channellog(store.pool(), now_db, channel_id, event, &text).await
        {
            ctx.log_event(Level::WARN, None, &format!("writing a channellog row: {e}"));
        }
    }

    /// `outputChannelAccesses(theClient, theUser, tmpUser, minlevel)` (cservice.cc 8836-8883): the registered channels
    /// user `user_id` has a level of at least `min` on, highest first (equal levels by channel name, S11), as
    /// `name (access)` joined by `, ` (an auto-invite one in bold) in lines of `Channels: %s` (46, in `language`), a
    /// line sent before one would reach [`CHANNELS_FLUSH`] bytes and always a last one.
    pub fn output_channel_accesses(
        &mut self,
        ctx: &Ctx,
        to: SessionId,
        user_id: i32,
        language: Option<i32>,
        min: i32,
    ) {
        let mut rows: Vec<(String, i32, u32)> = self
            .cache
            .user_levels(user_id)
            .filter(|l| l.record.access >= min)
            .filter_map(|l| {
                self.cache
                    .channel(l.record.channel_id)
                    .map(|c| (c.record.name.clone(), l.record.access, l.record.flags))
            })
            .collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let template = self.texts().response(language, CHANNELS, "Channels: %s");
        let mut list = String::new();
        for (name, access, flags) in rows {
            let name = if flags & level_flags::F_AUTOINVITE != 0 {
                format!("\u{2}{name}\u{2}")
            } else {
                name
            };
            let access = access.to_string();
            if list.len() + name.len() + access.len() + 5 >= CHANNELS_FLUSH {
                let line = fill(&template, &[Arg::Str(&list)]);
                self.notice(ctx, to, &line);
                list.clear();
            }
            if !list.is_empty() {
                list.push_str(", ");
            }
            list.push_str(&format!("{name} ({access})"));
        }
        let line = fill(&template, &[Arg::Str(&list)]);
        self.notice(ctx, to, &line);
    }
}
