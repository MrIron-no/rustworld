//! `doCommonAuth` (cservice.cc 8379-8817): what a successful login does, in GNUWorld's order.
//!
//! 1. Every session already bound to the user gets the multi-login warning (8396-8409, `noticeAllAuthedClients`
//!    6555-6580: cut at 511 bytes, counted towards its output flood).
//! 2. `users_lastseen`: a row made when there is none, then the last seen time, real `nick!ident@host` and numeric IP
//!    (8411-8433).
//! 3. The session is bound (8435-8449); `F_LOGGEDIN` is not kept (R7).
//! 4. `user_sec_history` gets a `LOGIN` row (8452).
//! 5. "AUTHENTICATION SUCCESSFUL as %s" (response 2) in the user's language (8454-8455).
//! 6. With `ALERT_FAILED_LOGINS` 1, the failed attempts since the last login (176); the user's count, its alert's
//!    time and its IPR relay line's time (R38) reset (8458-8470), and the client's own count (R27; GNUWorld keeps
//!    it).
//! 7. For a second session, the list of the others (180-182, 8472-8501).
//! 8. An admin's relay line (`logAdminMessage` below 900, `logPrivAdminMessage` from 900, without GNUWorld's stray
//!    `)`: R28), or the greeting (9998) for anyone else (8501-8523).
//! 9. The network account (`AccountSet`: the user's name, `users.id` and `makeAccountFlags`, R6), unless the client
//!    came with an account (`LoC`, 8532-8534). A refused account unbinds the session, tells it the AUTH_ERROR text
//!    and stops here (R5).
//! 10. AUTOHIDE's `+x` (8537-8539): a user with `F_AUTOHIDE` whose client is not `+x` gets a user `OPMODE +x`
//!     from the server (`UserOpMode::HideHost`, scope `user.opmode`; R21). The network refuses it for a P10 client
//!     (GNUWorld's protocol 11 condition) and for a client without an account: a refusal is not waited for.
//! 11. A globally suspended user is told and nothing more is done (8545-8549; reachable only by a live `+r` connect).
//! 12. Each of the client's channels is looked up and, with X in it, its bans checked (8554-8561; the check is
//!     inert until phase 8, T3). Then auto-op, auto-voice and auto-invite
//!     (`auto_modes_at_login`, 8563-8685). The supporter notices (8691-8765) are phase 12's hook.
//! 13. The saved notices, oldest first, each as a notice, then deleted (8791-8815).

use rustworld_core::Ctx;
use rustworld_mesh::{Action, Outcome, SessionId, State, UserOpMode};
use tracing::Level;

use crate::Cservice;
use crate::accounts::account_flags;
use crate::cache::records::{User, channel_flags, level_flags, user_flags};
use crate::channel::responses::CANT_INVITE_BANNED;
use crate::channel::{AutoMode, auto_mode, net_channel};
use crate::commands::invite::{BAN_NO_INVITE_LEVEL, LEVEL_INVITE, invite_to};
use crate::store::texts::{Arg, fill};
use crate::store::users::{self, SecHistory};

/// How long the login's `AccountSet` is awaited (M2). The wait holds the module's event loop, but for at most this
/// long when the network does not answer.
pub const ACCOUNT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// `language::auth_success` (responses.h 34).
pub const AUTH_SUCCESS: i32 = 2;
/// `language::auth_failed_logins` (responses.h 212).
pub const AUTH_FAILED_LOGINS: i32 = 176;
/// `language::following_clients_auth` (responses.h 216).
pub const FOLLOWING_CLIENTS_AUTH: i32 = 180;
/// `language::suspend_if_not_you` (responses.h 217).
pub const SUSPEND_IF_NOT_YOU: i32 = 181;
/// `language::account_unusable_suspendme` (responses.h 218).
pub const ACCOUNT_UNUSABLE_SUSPENDME: i32 = 182;
/// `language::greeting` (responses.h 271).
pub const GREETING: i32 = 9998;

/// The room of `noticeAllAuthedClients`' buffer (cservice.cc 6562: `char buffer[512]`, one byte for the NUL).
pub const NOTICE_ALL_ROOM: usize = 511;

/// The notice to a globally suspended user at login (cservice.cc 8546-8547).
pub const SUSPENDED_NOTICE: &str = "..however your account has been suspended by a CService administrator. You will \
                                    be unable to use any channel access you may have.";

/// `text` cut to at most `room` bytes, at a character boundary (`vsnprintf`'s cut; the mesh carries UTF-8).
pub fn cut(text: &str, room: usize) -> &str {
    if text.len() <= room {
        return text;
    }
    let mut end = room;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl Cservice {
    /// `noticeAllAuthedClients` (cservice.cc 6555-6580): `text`, cut at 511 bytes, to every session bound to user
    /// `user_id`, counted towards each one's output flood.
    pub(crate) fn notice_all_authed(&mut self, ctx: &Ctx, user_id: i32, text: &str) {
        self.notice_sessions(ctx, user_id, None, text);
    }

    /// [`Cservice::notice_all_authed`] to every session bound to user `user_id` but `except` (NEWPASS' warning, R35).
    pub(crate) fn notice_all_authed_except(
        &mut self,
        ctx: &Ctx,
        user_id: i32,
        except: SessionId,
        text: &str,
    ) {
        self.notice_sessions(ctx, user_id, Some(except), text);
    }

    /// `text`, cut at 511 bytes, to the sessions of user `user_id` but `except`, counted towards their output flood.
    fn notice_sessions(&mut self, ctx: &Ctx, user_id: i32, except: Option<SessionId>, text: &str) {
        let text = cut(text, NOTICE_ALL_ROOM).to_owned();
        let sessions = self
            .cache
            .user(user_id)
            .map(|u| u.rt.sessions.clone())
            .unwrap_or_default();
        for s in sessions.into_iter().filter(|s| Some(*s) != except) {
            self.notice(ctx, s, &text);
        }
    }

    /// `doCommonAuth(theClient, username)` (see the module documentation) for `session`, the user being the one its
    /// network account names or else `user_id`, at local time `now` and database time `now_db`. `false` where
    /// GNUWorld returns false (no user, a refused account, a failed query of saved notices).
    pub(crate) async fn do_common_auth(
        &mut self,
        ctx: &Ctx,
        net: &State,
        session: SessionId,
        user_id: i32,
        now: i64,
        now_db: i64,
    ) -> bool {
        // 8380-8391: the client's own account first (`LoC`).
        let by_account = net
            .users
            .get(&session)
            .and_then(|u| u.account.as_deref())
            .and_then(|a| self.cache.user_by_name(a))
            .map(|u| u.record.id);
        let loc = by_account.is_some();
        let Some(user) = self
            .cache
            .user(by_account.unwrap_or(user_id))
            .map(|u| u.record.clone())
        else {
            ctx.log_event(Level::ERROR, None, &format!("Unknown user: {user_id}"));
            return false;
        };
        let Some(client) = net.users.get(&session) else {
            return false;
        };
        let shown = Self::mask_of(net, session, false).unwrap_or_default();
        let real = Self::mask_of(net, session, true).unwrap_or_default();
        let (nick, ident, ip) = (client.nick.clone(), client.ident.clone(), client.ip.clone());
        let hidden = client.umodes.hidden_host;
        let me = self.config.nick.clone();
        let uplink = ctx.member_name().to_owned();
        // 1.
        let multi = self
            .cache
            .user(user.id)
            .is_some_and(|u| !u.rt.sessions.is_empty());
        if multi {
            let warning = format!(
                "{shown} has just authenticated as you ({}). If this is not you, your account may have been \
                 compromised. If you wish to suspend all your access as a precautionary measure, type \
                 '\u{2}/msg {me}@{uplink} suspendme <password>'\u{2} and contact a CService representative to \
                 resolve the problem. \u{2}** Note: You will NOT be able to use your account after you issue this \
                 command **\u{2}",
                user.user_name
            );
            self.notice_all_authed(ctx, user.id, &warning);
        }
        let pool = self.store.as_ref().map(|s| s.pool().clone());
        // 2.
        if let Some(pool) = &pool
            && let Err(e) = users::login_lastseen(pool, user.id, now_db, &real, &ip).await
        {
            ctx.log_event(
                Level::WARN,
                None,
                &format!("users_lastseen of {}: {e}", user.user_name),
            );
        }
        // 3.
        self.cache.bind(session, user.id, now);
        // 4.
        if let Some(pool) = &pool {
            let row = SecHistory {
                user_id: user.id,
                user_name: &user.user_name,
                command: "LOGIN",
                ip: &ip,
                hostmask: &real,
                ident: &ident,
            };
            if let Err(e) = users::insert_sec_history(pool, &row).await {
                ctx.log_event(
                    Level::WARN,
                    None,
                    &format!("user_sec_history of {}: {e}", user.user_name),
                );
            }
        }
        // 5.
        let lang = Some(user.language_id);
        let text = self.texts().response(lang, AUTH_SUCCESS, "");
        self.notice(ctx, session, &fill(&text, &[Arg::Str(&user.user_name)]));
        // 6.
        let failed = self.cache.user(user.id).map_or(0, |u| u.rt.failed_logins);
        if self.texts().variable_int("ALERT_FAILED_LOGINS") == 1 && failed > 0 {
            let text = self.texts().response(
                lang,
                AUTH_FAILED_LOGINS,
                "There were %d failed login attempts since your last successful login.",
            );
            self.notice(ctx, session, &fill(&text, &[Arg::Int(i64::from(failed))]));
        }
        if let Some(u) = self.cache.user_mut(user.id) {
            u.rt.failed_logins = 0;
            u.rt.failed_login_ts = 0;
            u.rt.ipr_relay_ts = 0;
        }
        // R27 (the user's decision of 2026-12-23): the client's own count too, which GNUWorld never resets.
        self.flood.auth_mut(session).failed_logins = 0;
        // 7.
        if multi {
            self.list_other_sessions(ctx, net, session, &user, &me, &uplink);
        }
        // 8.
        let level = self.admin_access_level(Some(ctx), &user, false, now_db);
        let totp = if user.has(user_flags::F_TOTP_ENABLED) {
            "with TOTP "
        } else {
            ""
        };
        if level > 0 && level < 900 {
            let line = format!(
                "{nick} ({}) has authenticated {totp}at level {level}",
                user.user_name
            );
            self.log_admin_message(ctx, net, &line);
        } else if level >= 900 {
            let line = format!(
                "{nick} ({}) has authenticated {totp}at level {level}",
                user.user_name
            );
            self.log_priv_admin_message(ctx, net, &line);
        } else {
            let greeting = self.texts().response(lang, GREETING, "");
            if !greeting.is_empty() {
                self.notice(ctx, session, &greeting);
            }
        }
        // 9.
        if !loc && !self.set_account(ctx, session, &user).await {
            return false;
        }
        // 10.
        if user.has(user_flags::F_AUTOHIDE) && !hidden {
            Self::autohide(ctx, session, &user);
        }
        // 11.
        if user.has(user_flags::F_GLOBAL_SUSPEND) {
            self.notice(ctx, session, SUSPENDED_NOTICE);
            return true;
        }
        // 12: the bans, the auto-modes, then the supporter notices (phase 12).
        // By the network channel's own name: the client's set holds rfc1459-folded keys.
        let channels: Vec<String> = client
            .channels
            .iter()
            .filter_map(|key| net_channel(net, key).map(|c| c.name.clone()))
            .collect();
        for name in &channels {
            if let Some(id) = self.touch_channel(name, now_db)
                && self.cache.channel(id).is_some_and(|c| c.rt.in_chan)
            {
                self.check_bans_on_join(ctx, net, id, session);
            }
        }
        self.auto_modes_at_login(ctx, net, session, user.id, now_db);
        // 13.
        let Some(pool) = pool else {
            return true;
        };
        let saved = match users::notices(&pool, user.id).await {
            Ok(saved) => saved,
            Err(e) => {
                ctx.log_event(
                    Level::WARN,
                    None,
                    &format!("saved notices of {}: {e}", user.user_name),
                );
                return false;
            }
        };
        for text in &saved {
            self.notice(ctx, session, text);
        }
        if let Err(e) = users::delete_notices(&pool, user.id).await {
            ctx.log_event(
                Level::WARN,
                None,
                &format!("deleting the saved notices of {}: {e}", user.user_name),
            );
            return false;
        }
        true
    }

    /// Step 12's auto-modes (cservice.cc 8563-8685) for `session`, logged in as user `user_id`, at database time
    /// `now_db`. For each of the user's levels with AUTOOP, AUTOVOICE or AUTOINVITE, by channel id, the channel is
    /// skipped when it is not held, is suspended, is not on the network, X is not on it or not opped there (or not
    /// `in_chan`), or the level is suspended (`suspend_expires > now`). Each channel looked up is marked used
    /// (`getChannelRecord(id)`, T5). Then:
    ///
    /// - a user not in the channel with AUTOINVITE and an access (`notify`) of 100 or more is invited, unless a ban
    ///   at 75 or more matches, which is told instead;
    /// - a user in the channel gets the auto-mode of a join ([`auto_mode`], T12): AUTOOP ops one not opped, unless
    ///   NOOP, or STRICTOP below 100; else AUTOVOICE voices one not voiced. NOVOICE is not read (T2).
    pub(crate) fn auto_modes_at_login(
        &mut self,
        ctx: &Ctx,
        net: &State,
        session: SessionId,
        user_id: i32,
        now_db: i64,
    ) {
        const WANTED: u32 =
            level_flags::F_AUTOOP | level_flags::F_AUTOVOICE | level_flags::F_AUTOINVITE;
        let levels: Vec<(i32, u32, i64)> = self
            .cache
            .user_levels(user_id)
            .map(|l| {
                (
                    l.record.channel_id,
                    l.record.flags,
                    l.record.suspend_expires,
                )
            })
            .collect();
        let me = ctx.my_pseudo();
        for (channel_id, flags, suspend_expires) in levels {
            if flags & WANTED == 0 {
                continue;
            }
            let Some(c) = self.cache.channel_mut(channel_id) else {
                continue;
            };
            c.rt.last_used = now_db;
            if c.record.has(channel_flags::F_SUSPEND) {
                continue;
            }
            let (name, in_chan, chan_flags) = (c.record.name.clone(), c.rt.in_chan, c.record.flags);
            let Some(chan) = net_channel(net, &name) else {
                continue;
            };
            let Some(bot) = me.and_then(|me| chan.members.get(&me)) else {
                continue;
            };
            if !in_chan || !bot.op || suspend_expires > now_db {
                continue;
            }
            let Some(member) = chan.members.get(&session) else {
                if flags & level_flags::F_AUTOINVITE != 0
                    && self.effective_access_level(ctx, user_id, channel_id, true, now_db)
                        >= LEVEL_INVITE
                {
                    if self
                        .is_banned_on_chan(net, channel_id, session)
                        .is_some_and(|b| b.level >= BAN_NO_INVITE_LEVEL)
                    {
                        let args = [Arg::Str(&name)];
                        self.notice_response(ctx, session, CANT_INVITE_BANNED, &args);
                        continue;
                    }
                    invite_to(self, ctx, net, &name, session);
                }
                continue;
            };
            let access = self.effective_access_level(ctx, user_id, channel_id, false, now_db);
            match auto_mode(flags, chan_flags, access) {
                Some(AutoMode::Op) if !member.op => {
                    self.change_members(ctx, net, &name, 'o', true, &[session]);
                }
                Some(AutoMode::Voice) if !member.voice => {
                    self.change_members(ctx, net, &name, 'v', true, &[session]);
                }
                _ => {}
            }
        }
    }

    /// Step 7 (cservice.cc 8472-8499): the other sessions of `user`, to `session`.
    fn list_other_sessions(
        &mut self,
        ctx: &Ctx,
        net: &State,
        session: SessionId,
        user: &User,
        me: &str,
        uplink: &str,
    ) {
        let lang = Some(user.language_id);
        let head = self.texts().response(
            lang,
            FOLLOWING_CLIENTS_AUTH,
            "The following clients are also authenticated as %s:",
        );
        self.notice(ctx, session, &fill(&head, &[Arg::Str(&user.user_name)]));
        let others: Vec<String> = self
            .cache
            .user(user.id)
            .map(|u| u.rt.sessions.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|s| *s != session)
            .filter_map(|s| Self::mask_of(net, s, false))
            .collect();
        for other in others {
            self.notice(ctx, session, &format!("    {other}"));
        }
        let advice = self.texts().response(
            lang,
            SUSPEND_IF_NOT_YOU,
            "if any of these clients are not you, your account may have been compromised. If you wish to suspend \
             all your access as a precautionary measure, type '\u{2}/msg %s@%s suspendme <password>'\u{2} and \
             contact a CService representative to resolve the problem.",
        );
        self.notice(
            ctx,
            session,
            &fill(&advice, &[Arg::Str(me), Arg::Str(uplink)]),
        );
        let note = self.texts().response(
            lang,
            ACCOUNT_UNUSABLE_SUSPENDME,
            "\u{2}** Note: You will NOT be able to use your account after you issue this command **\u{2}",
        );
        self.notice(ctx, session, &note);
    }

    /// Step 10 (cservice.cc 8536-8539; R21, the user's decision of 2026-12-23): `OpMode(theClient, "+x")` as a user
    /// `OPMODE` from the server ([`UserOpMode::HideHost`], as mod-ccontrol's `auto_op`). A local refusal is logged; the
    /// network's (a P10 client, a client without an account) is not waited for, as GNUWorld's `OpMode` cannot fail.
    fn autohide(ctx: &Ctx, session: SessionId, user: &User) {
        let action = Action::UserOpMode {
            target: session,
            mode: UserOpMode::HideHost,
        };
        if let Err(e) = ctx.submit(action) {
            ctx.log_event(
                Level::WARN,
                None,
                &format!("AUTOHIDE +x for {} not sent: {e}", user.user_name),
            );
        }
    }

    /// Step 9 (cservice.cc 8532-8534; `UserLogin`, src/server.cc 2583-2604): the network account of `session`, the
    /// user's name, `users.id` and `makeAccountFlags` (R6), sent and its outcome awaited for [`ACCOUNT_TIMEOUT`]. A
    /// refusal unbinds the session with a warning, tells the client the AUTH_ERROR text and returns `false` (R5); no
    /// answer in time is logged and the binding kept.
    async fn set_account(&mut self, ctx: &Ctx, session: SessionId, user: &User) -> bool {
        let action = Action::AccountSet {
            target: session,
            account: user.user_name.clone(),
            id: u64::try_from(user.id).unwrap_or_default(),
            flags: account_flags(user.flags),
        };
        match ctx.submit_with_outcome(action, Some(ACCOUNT_TIMEOUT)).await {
            Outcome::Confirmed => true,
            Outcome::Refused(why) => {
                self.cache.unbind(session);
                // R5: the client was told it logged in; it is told it did not.
                self.notice(
                    ctx,
                    session,
                    &crate::commands::login::auth_error(&user.user_name),
                );
                ctx.log_event(
                    Level::WARN,
                    None,
                    &format!(
                        "the network refused account {} for the login: {why}; the session is not logged in",
                        user.user_name
                    ),
                );
                false
            }
            Outcome::TimedOut => {
                ctx.log_event(
                    Level::WARN,
                    None,
                    &format!(
                        "no answer from the network to account {} in time",
                        user.user_name
                    ),
                );
                true
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
