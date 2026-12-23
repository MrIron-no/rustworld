//! CHANINFO and INFO (CHANINFOCommand.cc 66-776): one handler for both, which shows a user when the argument has no
//! `#` anywhere (89), else a channel. A login is needed (75-78).
//!
//! The user view (89-461), in GNUWorld's order: `Information about` (42) or, for an invisible user seen by someone
//! who is neither an admin nor the user, the short view; the lines of users 1 and 42; the sessions (masks shown
//! with the hidden host when the user is an admin or an IRC operator and the viewer is below admin level 800); the
//! flags (134) and the last seen time (30); for admins the comments (`userlog` event 5, the last 3), the fraud line,
//! the suspension or unsuspension reason (the `[Web]: ` rewrite below 800) and the e-mail; for admins and the user
//! the last mask and IP and the channels ([`Cservice::output_channel_accesses`]); the owned channels to an IRC
//! operator; the suspected other usernames (`get_linked_users`) from admin level 800, skipped when the function
//! fails.
//!
//! The channel view (462-775): an unregistered channel gets 7 and, for an admin, the last purge (S8: the
//! application view lands with the judge, phase 12); a registered one its owners, then (not for a SPECIAL channel
//! unless the viewer is an admin) the description, the suspension (admins), the comment (admins), keywords, URL,
//! welcome (S9) and TEMP.

use rustworld_core::Ctx;
use rustworld_mesh::State;

use crate::Cservice;
use crate::cache::records::{User, channel_flags, user_flags};
use crate::commands::common::nick_user_host;
use crate::commands::force::CHAN_NOT_REG;
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};
use crate::store::{logs, reads};
use crate::text::{ctime, pretty_duration};

/// `language::no_peeking` (responses.h 75).
pub const NO_PEEKING: i32 = 41;
/// `language::info_about` (responses.h 76).
pub const INFO_ABOUT: i32 = 42;
/// `language::url` (responses.h 78).
pub const URL: i32 = 44;
/// `language::reg_by` (responses.h 83).
pub const REG_BY: i32 = 49;
/// `language::last_seen_info` (responses.h 84).
pub const LAST_SEEN_INFO: i32 = 50;
/// `language::desc` (responses.h 85).
pub const DESC: i32 = 51;
/// `language::not_registered` (responses.h 109).
pub const NOT_REGISTERED: i32 = 73;
/// `language::status_flags` (responses.h 170).
pub const STATUS_FLAGS: i32 = 134;
/// `language::keywords` (responses.h 208).
pub const KEYWORDS: i32 = 172;
/// `language::welcome_status` (responses.h 239).
pub const WELCOME_STATUS: i32 = 207;
/// `sqlUser::EV_SUSPEND`, `EV_UNSUSPEND` and `EV_COMMENT` (sqlUser.cc 45-49).
pub const USER_EVENTS: (i32, i32, i32) = (1, 2, 5);
/// `sqlChannel::EV_PURGE` and `EV_SUSPEND` (sqlChannel.cc 86, 101).
pub const CHANNEL_EVENTS: (i32, i32) = (8, 19);
/// `adminlevel::linkedusers` (levels.h).
pub const LINKED_USERS_LEVEL: i32 = 800;
/// The admin level from which the real hosts and the reasons of web suspensions are shown (CHANINFOCommand.cc 272,
/// 328, 377).
pub const SEE_ALL_LEVEL: i32 = 800;

/// The `[Web]: ` rewrite of a suspension reason (CHANINFOCommand.cc 328-337,
/// 350-359): its second word dropped.
pub fn web_reason(reason: &str) -> String {
    if reason.len() > 7 && reason.starts_with("[Web]: ") {
        let words: Vec<&str> = reason.split(' ').filter(|w| !w.is_empty()).collect();
        let rest = words.get(2..).map(|w| w.join(" ")).unwrap_or_default();
        return format!("{} {rest}", words.first().copied().unwrap_or_default());
    }
    reason.to_owned()
}

/// The lines of `get_linked_users`' result (CHANINFOCommand.cc 422-455): the braces of the array dropped, the names
/// split on `,`, a header and lines wrapped before 400 bytes (continued with four spaces).
pub fn linked_lines(total: i64, names: &str) -> Vec<String> {
    if total <= 0 {
        return Vec::new();
    }
    let names = names
        .strip_prefix('{')
        .and_then(|n| n.strip_suffix('}'))
        .unwrap_or(names);
    let names: Vec<&str> = names.split(',').filter(|n| !n.is_empty()).collect();
    let mut out = Vec::new();
    let mut line = format!("Suspected other usernames ({total}): ");
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            line.push_str(", ");
        }
        let after = if i + 1 < names.len() { 2 } else { 0 };
        if line.len() + name.len() + after > 400 {
            out.push(std::mem::replace(&mut line, "    ".to_owned()));
        }
        line.push_str(name);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// CHANINFO and INFO.
pub async fn chaninfo(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    let Some(arg) = req.words.get(1).copied() else {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    };
    let Some(viewer) = m.authed_or_tell(ctx, req) else {
        return false;
    };
    let admin = m.admin_access_level(Some(ctx), &viewer, false, req.now_db);
    if arg.contains('#') {
        m.channel_info(ctx, net, req, arg, &viewer, admin).await
    } else {
        m.user_info(ctx, net, req, arg, &viewer, admin).await
    }
}

impl Cservice {
    /// The flags line of INFO (CHANINFOCommand.cc 135-210); `None` when the auto-invite query fails.
    async fn info_flags(&self, user: &User, own: bool, admin: i32) -> Option<String> {
        let mut f = String::new();
        let has = |flag| user.has(flag);
        for (flag, name) in [
            (user_flags::F_GLOBAL_SUSPEND, "SUSPEND "),
            (user_flags::F_INVIS, "INVISIBLE "),
            (user_flags::F_NOADDUSER, "NOADDUSER "),
        ] {
            if has(flag) {
                f.push_str(name);
            }
        }
        if admin != 0 {
            for (flag, name) in [
                (user_flags::F_FRAUD, "FRAUD "),
                (user_flags::F_NOPURGE, "NOPURGE "),
                (user_flags::F_ALUMNI, "ALUMNI "),
                (user_flags::F_NOADMIN, "DISABLEAUTH "),
            ] {
                if has(flag) {
                    f.push_str(name);
                }
            }
        } else if own {
            for (flag, name) in [
                (user_flags::F_NOPURGE, "NOPURGE "),
                (user_flags::F_ALUMNI, "ALUMNI "),
            ] {
                if has(flag) {
                    f.push_str(name);
                }
            }
        }
        let privy = admin != 0 || own;
        if privy && (has(user_flags::F_TOTP_REQ_IPR) || has(user_flags::F_TOTP_ENABLED)) {
            f.push_str(if has(user_flags::F_TOTP_REQ_IPR) {
                "TOTP_REQ_IPR "
            } else {
                "TOTP "
            });
            let mut disabled = Vec::new();
            if has(user_flags::F_WEB_DISABLE_TOTP) {
                disabled.push("WEB");
            }
            if has(user_flags::F_CERT_DISABLE_TOTP) {
                disabled.push("CERT");
            }
            if !disabled.is_empty() {
                f.push_str(&format!("(DISABLE={}) ", disabled.join(",")));
            }
        }
        // GNUWorld writes an unknown language's id with `std::ends`, so its NUL ends the line there (S13).
        let lang = self
            .texts()
            .language_code(user.language_id)
            .map_or_else(|| user.language_id.to_string(), str::to_owned);
        f.push_str(&format!("LANG={lang} "));
        if privy {
            if has(user_flags::F_AUTOHIDE) {
                f.push_str("AUTOHIDE ");
            }
            if user.maxlogins > 1 {
                f.push_str(&format!("MAXLOGINS={} ", user.maxlogins));
            }
            let store = self.store.as_ref()?;
            let invite: Option<i32> = sqlx::query_scalar(
                "SELECT channel_id FROM levels WHERE user_id = $1 AND flags & 32 > 0 AND deleted = 0 LIMIT 1",
            )
            .bind(user.id)
            .fetch_optional(store.pool())
            .await
            .ok()?;
            if invite.is_some() {
                f.push_str("INVITE ");
            }
        }
        if f.is_empty() {
            f.push_str("NONE ");
        }
        Some(f)
    }

    /// INFO's user view (see the module documentation).
    async fn user_info(
        &mut self,
        ctx: &Ctx,
        net: &State,
        req: &Request<'_>,
        name: &str,
        viewer: &User,
        admin: i32,
    ) -> bool {
        let lang = Some(viewer.language_id);
        let Some((user, sessions)) = self
            .cache
            .user_record(name, net)
            .map(|u| (u.record.clone(), u.rt.sessions.clone()))
        else {
            let t = self.texts().response(
                lang,
                NOT_REGISTERED,
                "The user %s doesn't appear to be registered.",
            );
            self.notice(ctx, req.from, &fill(&t, &[Arg::Str(name)]));
            return true;
        };
        let own = user.id == viewer.id;
        // The raw level on `*`, for hiding hosts only (102-117).
        let staff = self
            .cache
            .channel_by_name(crate::access::ADMIN_CHANNEL)
            .and_then(|c| self.cache.level(user.id, c.record.id))
            .map_or(0, |l| l.record.access);
        let Some(flags) = self.info_flags(&user, own, admin).await else {
            return false;
        };
        let texts = self.texts();
        let flags_line = fill(
            &texts.response(lang, STATUS_FLAGS, "Flags set: %s"),
            &[Arg::Str(&flags)],
        );
        let about = texts.response(lang, INFO_ABOUT, "Information about: %s (%i)");
        if user.has(user_flags::F_INVIS) && admin == 0 && !own {
            let head = fill(&about, &[Arg::Str(&user.user_name), Arg::Int(0)]);
            let peek = texts.response(lang, NO_PEEKING, "Unable to view user details (Invisible)");
            self.notice(ctx, req.from, &format!("{head} - {peek}"));
            self.notice(ctx, req.from, &flags_line);
            if req.is_oper {
                self.output_channel_accesses(ctx, req.from, user.id, lang, 500);
            }
            return false;
        }
        let mut lines = vec![fill(
            &about,
            &[Arg::Str(&user.user_name), Arg::Int(i64::from(user.id))],
        )];
        if user.id == 1 {
            lines.push(" - The one that was, the one that is, the one that will be.".into());
        }
        if user.id == 42 {
            lines.push(
                " - What do you mean you want to demolish the Undernet to make way for a new hyperspace \
                 expressway?"
                    .into(),
            );
        }
        lines.push("Currently logged on via:".into());
        let hide = (staff > 0 || user.has(user_flags::F_OPER)) && admin < SEE_ALL_LEVEL;
        for s in &sessions {
            let Some(u) = net.users.get(s) else {
                continue;
            };
            let mask = if hide {
                format!(
                    "{}!{}@{}",
                    u.nick,
                    u.ident,
                    rustworld_core::query::hidden_host(net, u)
                )
            } else {
                nick_user_host(net, *s).unwrap_or_default()
            };
            lines.push(format!("  {mask}"));
        }
        if lines
            .last()
            .is_some_and(|l| l == "Currently logged on via:")
        {
            lines.push("  OFFLINE".into());
        }
        lines.push(flags_line);
        let pool = self.store.as_ref().map(|s| s.pool().clone());
        let (last_seen, last_mask, last_ip) = match &pool {
            Some(p) => logs::last_seen(p, user.id).await.unwrap_or_default(),
            None => Default::default(),
        };
        let seen = self
            .texts()
            .response(lang, crate::commands::access::LAST_SEEN, "Last Seen: %s");
        lines.push(fill(
            &seen,
            &[Arg::Str(&pretty_duration(last_seen, req.now))],
        ));
        for line in lines.drain(..) {
            self.notice(ctx, req.from, &line);
        }
        let (ev_suspend, ev_unsuspend, ev_comment) = USER_EVENTS;
        if admin != 0
            && let Some(p) = &pool
        {
            for (text, ts) in logs::user_events(p, user.id, ev_comment, 3)
                .await
                .unwrap_or_default()
            {
                lines.push(format!(
                    "\u{2}Admin Comment\u{2}: {} ago ({text})",
                    pretty_duration(ts, req.now)
                ));
            }
            if user.has(user_flags::F_FRAUD) {
                lines.push(
                    "\u{2}** This account has been tagged as being used in a fraudulent channel application **\u{2}"
                        .into(),
                );
            }
            let rewrite = |r: String| {
                if admin < SEE_ALL_LEVEL {
                    web_reason(&r)
                } else {
                    r
                }
            };
            if user.has(user_flags::F_GLOBAL_SUSPEND) {
                // S10(d): with no event the time is 0, `Never` (GNUWorld prints an uninitialised value).
                let (reason, ts) = logs::user_last_event(p, user.id, ev_suspend)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                lines.push(format!(
                    "Account suspended {} ago, Reason: {}",
                    pretty_duration(ts, req.now),
                    rewrite(reason)
                ));
            } else if let Some((reason, ts)) = logs::user_last_event(p, user.id, ev_unsuspend)
                .await
                .ok()
                .flatten()
                .filter(|(r, _)| !r.is_empty())
            {
                lines.push(format!(
                    "Account was unsuspended {} ago {}",
                    pretty_duration(ts, req.now),
                    rewrite(reason)
                ));
            }
            lines.push(format!("EMail: {}", user.email));
        }
        for line in lines.drain(..) {
            self.notice(ctx, req.from, &line);
        }
        if admin != 0 || own {
            if !own && hide {
                self.notice(ctx, req.from, "Last Hostmask: Not Available");
            } else {
                self.notice(ctx, req.from, &format!("Last Hostmask: {last_mask}"));
                if admin > 0 {
                    self.notice(ctx, req.from, &format!("Last IP: {last_ip}"));
                }
            }
            self.output_channel_accesses(ctx, req.from, user.id, lang, 0);
        }
        if req.is_oper && admin == 0 && !own {
            self.output_channel_accesses(ctx, req.from, user.id, lang, 500);
        }
        if admin >= LINKED_USERS_LEVEL
            && let Some(p) = &pool
            && let Ok(Some((total, names))) = logs::linked_users(p, user.id).await
        {
            for line in linked_lines(total, &names) {
                self.notice(ctx, req.from, &line);
            }
        }
        true
    }

    /// CHANINFO's channel view (see the module documentation).
    async fn channel_info(
        &mut self,
        ctx: &Ctx,
        _net: &State,
        req: &Request<'_>,
        name: &str,
        viewer: &User,
        admin: i32,
    ) -> bool {
        let lang = Some(viewer.language_id);
        let pool = self.store.as_ref().map(|s| s.pool().clone());
        let (ev_purge, ev_suspend) = CHANNEL_EVENTS;
        let Some(chan) = self.cache.channel_by_name(name).map(|c| c.record.clone()) else {
            let t = self
                .texts()
                .response(lang, CHAN_NOT_REG, "The channel %s is not registered");
            self.notice(ctx, req.from, &fill(&t, &[Arg::Str(name)]));
            if admin != 0
                && let Some(p) = &pool
                && let Ok(Some((id, _))) = logs::channel_by_name(p, name).await
                && let Ok(Some((ts, message))) =
                    logs::last_channel_event(p, id, ev_purge, req.now_db).await
            {
                self.notice(
                    ctx,
                    req.from,
                    "\u{2}   *** Last purge history result ***\u{2}",
                );
                // S9: sent as written, where GNUWorld passes it as a printf format.
                self.notice(ctx, req.from, &format!("[{}] {message}", ctime(ts)));
            }
            return true;
        };
        let texts = self.texts();
        let mut lines = vec![fill(
            &texts.response(lang, REG_BY, "%s is registered by:"),
            &[Arg::Str(name)],
        )];
        let owners = match &pool {
            Some(p) => reads::owners(p, chan.id).await.unwrap_or_default(),
            None => Vec::new(),
        };
        let seen = texts.response(lang, LAST_SEEN_INFO, "%s - last seen: %s ago");
        for (owner, ts) in owners {
            lines.push(fill(
                &seen,
                &[Arg::Str(&owner), Arg::Str(&pretty_duration(ts, req.now))],
            ));
        }
        for line in lines.drain(..) {
            self.notice(ctx, req.from, &line);
        }
        if chan.has(channel_flags::F_SPECIAL) && admin == 0 {
            return true;
        }
        let texts = self.texts();
        if !chan.description.is_empty() {
            lines.push(fill(
                &texts.response(lang, DESC, "Desc: %s"),
                &[Arg::Str(&chan.description)],
            ));
        }
        if admin > 0
            && chan.has(channel_flags::F_SUSPEND)
            && let Some(p) = &pool
            && let Ok(Some((ts, message))) =
                logs::last_channel_event(p, chan.id, ev_suspend, req.now_db).await
        {
            let words: Vec<&str> = message.split(' ').filter(|w| !w.is_empty()).collect();
            if words.len() > 5 {
                let by = words[2];
                let by = by
                    .strip_prefix('(')
                    .and_then(|b| b.strip_suffix(')'))
                    .unwrap_or(by);
                let reason = words[5..].join(" ");
                lines.push(format!(
                    "Channel suspended {} ago by {by}, Reason: {reason}",
                    pretty_duration(ts, req.now)
                ));
            }
        }
        if !chan.comment.is_empty() && admin != 0 {
            lines.push(format!("Comments: {}", chan.comment));
        }
        if !chan.keywords.is_empty() {
            lines.push(fill(
                &texts.response(lang, KEYWORDS, "Keywords: %s"),
                &[Arg::Str(&chan.keywords)],
            ));
        }
        if !chan.url.is_empty() {
            lines.push(fill(
                &texts.response(lang, URL, "URL: %s"),
                &[Arg::Str(&chan.url)],
            ));
        }
        if !chan.welcome.is_empty() {
            // S9: the channel and the text, which 207 (`WELCOME for %s is: %s`) means; GNUWorld passes the text alone.
            let t = texts.response(lang, WELCOME_STATUS, "Welcome: %s");
            let args = if t.matches("%s").count() >= 2 {
                vec![Arg::Str(&chan.name), Arg::Str(&chan.welcome)]
            } else {
                vec![Arg::Str(&chan.welcome)]
            };
            lines.push(fill(&t, &args));
        }
        if chan.has(channel_flags::F_TEMP) {
            lines.push("\u{2}This channel has a temporary manager.\u{2}".into());
        }
        for line in lines {
            self.notice(ctx, req.from, &line);
        }
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
