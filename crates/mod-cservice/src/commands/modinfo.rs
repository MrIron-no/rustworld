//! MODINFO (MODINFOCommand.cc 44-393): a level's access, its automode or the sender's own auto-invite changed; or an
//! admin's TOTP OFF of another user.
//!
//! `MODINFO <#channel> <ACCESS|AUTOMODE|INVITE|TOTP> …`: fewer than four words, an unknown subcommand, or ACCESS and
//! AUTOMODE without a fifth word are the usage (true); then logged in. TOTP (`MODINFO <username> TOTP OFF`) is an
//! admin's, at 800 (`totp`). The others need the channel registered (7) and an effective access of 400 (800 on `*`;
//! 1 for INVITE). INVITE (`invite`) changes the sender's own level. ACCESS and AUTOMODE look up the target (73) and
//! its level (75), then `access` and `automode`.
//!
//! The level is changed as GNUWorld changes its cached `sqlLevel` and committed with every column
//! ([`Cservice::commit_level`]); GNUWorld does not check these commits, and neither does MODINFO here (a failed one is
//! logged and leaves the cache as it was, U3). Every form that succeeds returns true, so an admin's gets its adminlog row
//! and it is counted (U4d, the user's decision of 2026-12-28: GNUWorld's INVITE and AUTOMODE return false). TOTP OFF
//! is refused when `enable_totp` is off (U4e). GNUWorld's hard-coded English texts are responses of RustWorld's own
//! ([`crate::commands::responses`], U4h).

use rustworld_core::Ctx;
use rustworld_mesh::State;
use tracing::Level as LogLevel;

use crate::Cservice;
use crate::access::ADMIN_CHANNEL;
use crate::cache::records::{Channel, User, level_flags, user_flags};
use crate::channel::LEVEL_OP;
use crate::commands::adduser::{INVAL_ACCESS, MANAGER_NOTE_BELOW, MAX_ACCESS, c_atoi};
use crate::commands::chaninfo::NOT_REGISTERED;
use crate::commands::common::modif_by;
use crate::commands::force::{CHAN_NOT_REG, INSUF_ACCESS};
use crate::commands::op::LEVEL_VOICE;
use crate::commands::remuser::DOESNT_HAVE_ACCESS;
use crate::commands::responses::{self, Response};
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};
use crate::store::users;

/// `level::modinfo` (levels.h 76).
pub const LEVEL_MODINFO: i32 = 400;
/// `adminlevel::modinfo` (levels.h 35): MODINFO on `*`, and TOTP's admin level.
pub const ADMIN_LEVEL_MODINFO: i32 = 800;
/// `level::modinfo_autoinvite` (levels.h 53).
pub const LEVEL_MODINFO_AUTOINVITE: i32 = 1;
/// `language::mod_access_higher` (responses.h 112).
pub const MOD_ACCESS_HIGHER: i32 = 76;
/// `language::cant_give_higher` (responses.h 113).
pub const CANT_GIVE_HIGHER: i32 = 77;
/// `language::mod_access_to` (responses.h 114).
pub const MOD_ACCESS_TO: i32 = 78;
/// `language::automode_op` (responses.h 115).
pub const AUTOMODE_OP: i32 = 79;
/// `language::automode_voice` (responses.h 116).
pub const AUTOMODE_VOICE: i32 = 80;
/// `language::automode_none` (responses.h 117).
pub const AUTOMODE_NONE: i32 = 81;
/// `language::automode_invite` (responses.h 214).
pub const AUTOMODE_INVITE: i32 = 178;
/// `language::acc_modif` (responses.h 224).
pub const ACC_MODIF: i32 = 188;
/// The `insuf_access` default of MODINFO (MODINFOCommand.cc 78 and the others).
const INSUF_DEFAULT: &str = "Sorry, you have insufficient access to perform that command.";

/// MODINFO (see the module documentation).
pub async fn modinfo(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 4 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let command = req.words[2].to_ascii_uppercase();
    if !matches!(command.as_str(), "ACCESS" | "AUTOMODE" | "INVITE" | "TOTP") {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    if command != "INVITE" && command != "TOTP" && req.words.len() < 5 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let Some(user) = m.authed_or_tell(ctx, req) else {
        return false;
    };
    if command == "TOTP" {
        return totp(m, ctx, net, req, &user).await;
    }
    let lang = Some(user.language_id);
    let Some(chan_id) = m.touch_channel(req.words[1], req.now_db) else {
        let text = m
            .texts()
            .response(lang, CHAN_NOT_REG, "Sorry, %s isn't registered with me.");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(req.words[1])]));
        return false;
    };
    let Some(chan) = m.cache.channel(chan_id).map(|c| c.record.clone()) else {
        return false;
    };
    let required = match command.as_str() {
        "INVITE" => LEVEL_MODINFO_AUTOINVITE,
        _ if req.words[1] == ADMIN_CHANNEL => ADMIN_LEVEL_MODINFO,
        _ => LEVEL_MODINFO,
    };
    let level = m.effective_access_level(ctx, user.id, chan_id, true, req.now_db);
    if level < required {
        let text = m.texts().response(lang, INSUF_ACCESS, INSUF_DEFAULT);
        m.notice(ctx, req.from, &text);
        return false;
    }
    if command == "INVITE" {
        return invite(m, ctx, net, req, &user, &chan).await;
    }
    let Some(target) = m
        .cache
        .user_record(req.words[3], net)
        .map(|u| u.record.clone())
    else {
        let text = m
            .texts()
            .response(lang, NOT_REGISTERED, "Sorry, I don't know who %s is.");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(req.words[3])]));
        return false;
    };
    let target_level = m.access_level(target.id, chan_id);
    if target_level == 0 {
        let text = m.texts().response(
            lang,
            DOESNT_HAVE_ACCESS,
            "%s doesn't appear to have access in %s.",
        );
        let args = [Arg::Str(&target.user_name), Arg::Str(&chan.name)];
        m.notice(ctx, req.from, &fill(&text, &args));
        return false;
    }
    let found = Found {
        user: &user,
        chan: &chan,
        level,
        target: &target,
        target_level,
    };
    if command == "ACCESS" {
        return access(m, ctx, net, req, &found).await;
    }
    automode(m, ctx, net, req, &found).await
}

/// What ACCESS and AUTOMODE work on.
struct Found<'a> {
    /// The sender's user.
    user: &'a User,
    /// The channel.
    chan: &'a Channel,
    /// The sender's effective access on it.
    level: i32,
    /// The target user.
    target: &'a User,
    /// The target's access on the channel (`getAccessLevel`).
    target_level: i32,
}

impl Cservice {
    /// `getAccessLevel(theUser, theChan)` (cservice.cc 2007-2015): the access of user `user_id`'s level on channel
    /// `channel_id`, 0 without one.
    pub fn access_level(&self, user_id: i32, channel_id: i32) -> i32 {
        self.cache
            .level(user_id, channel_id)
            .map_or(0, |l| l.record.access)
    }
}

/// Response `r` to the request's sender in `lang`, its `%s` (if any) filled with `arg`.
fn tell(m: &mut Cservice, ctx: &Ctx, req: &Request<'_>, lang: Option<i32>, r: Response, arg: &str) {
    let text = fill(&m.own_response(lang, r), &[Arg::Str(arg)]);
    m.notice(ctx, req.from, &text);
}

/// MODINFO TOTP (MODINFOCommand.cc 72-110), whose word 1 is the user: an admin level below 800 (3); the user unknown
/// (1016); the sender itself (1017); then OFF is refused when `enable_totp` is off (1029, U4e); OFF with TOTP on
/// clears `F_TOTP_ENABLED`, writes the row (`flags` and the update columns, R7; failure: 1019) and reads it back,
/// which pushes the account flags to its sessions (`sendAccountFlags`): 1020 (true). OFF with TOTP off (1018), ON
/// (1021) and anything else (1022) are told so (false). `%s` is word 1 as typed (word 3 for an unknown option).
async fn totp(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>, user: &User) -> bool {
    let lang = Some(user.language_id);
    if m.admin_access_level(Some(ctx), user, false, req.now_db) < ADMIN_LEVEL_MODINFO {
        let text = m.texts().response(lang, INSUF_ACCESS, INSUF_DEFAULT);
        m.notice(ctx, req.from, &text);
        return false;
    }
    let typed = req.words[1];
    let Some(mod_user) = m.cache.user_record(typed, net).map(|u| u.record.clone()) else {
        tell(m, ctx, req, lang, responses::TOTP_CANT_FIND, typed);
        return false;
    };
    if mod_user.id == user.id {
        tell(m, ctx, req, lang, responses::TOTP_NOT_OWN, "");
        return false;
    }
    let option = req.words[3].to_ascii_uppercase();
    if option == "OFF" {
        if !m.config.enable_totp {
            tell(m, ctx, req, lang, responses::TOTP_NOT_ENABLED, "");
            return false;
        }
        if !mod_user.has(user_flags::F_TOTP_ENABLED) {
            tell(m, ctx, req, lang, responses::TOTP_ALREADY_DISABLED, typed);
            return false;
        }
        let flags = mod_user.flags & !user_flags::F_TOTP_ENABLED;
        let written = match m.store.as_ref().map(|s| s.pool().clone()) {
            Some(pool) => users::set_flags(&pool, mod_user.id, flags, &req.nick_user_host)
                .await
                .map_err(|e| e.to_string()),
            None => Err("no database".to_owned()),
        };
        if let Err(e) = written {
            ctx.log_event(
                LogLevel::ERROR,
                None,
                &format!("disabling the TOTP of {}: {e}", mod_user.user_name),
            );
            tell(m, ctx, req, lang, responses::TOTP_DISABLE_FAILED, typed);
            return false;
        }
        m.reload_user(ctx, net, mod_user.id).await;
        tell(m, ctx, req, lang, responses::TOTP_DISABLED, typed);
        return true;
    }
    if option == "ON" {
        tell(m, ctx, req, lang, responses::TOTP_CANT_ENABLE, "");
        return false;
    }
    tell(
        m,
        ctx,
        req,
        lang,
        responses::TOTP_UNKNOWN_OPTION,
        req.words[3],
    );
    false
}

/// MODINFO INVITE (MODINFOCommand.cc 146-190): the sender's own level. A sender without one (a forced admin) is
/// refused (3); on `*` the potato line (1023); ON or OFF sets or clears `F_AUTOINVITE` and commits, told by 178 with
/// `ON` or `OFF` (true, U4d); anything else is the usage. False but for ON and OFF.
async fn invite(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    user: &User,
    chan: &Channel,
) -> bool {
    let lang = Some(user.language_id);
    if m.access_level(user.id, chan.id) == 0 {
        let text = m.texts().response(lang, INSUF_ACCESS, INSUF_DEFAULT);
        m.notice(ctx, req.from, &text);
        return false;
    }
    if req.words[1] == ADMIN_CHANNEL {
        tell(m, ctx, req, lang, responses::POTATOES, "");
        return false;
    }
    let on = match req.words[3].to_ascii_uppercase().as_str() {
        "ON" => true,
        "OFF" => false,
        _ => {
            m.notice(ctx, req.from, &req.command.usage());
            return false;
        }
    };
    let Some(mut level) = m.cache.level(user.id, chan.id).map(|l| l.record.clone()) else {
        return false;
    };
    if on {
        level.flags |= level_flags::F_AUTOINVITE;
    } else {
        level.flags &= !level_flags::F_AUTOINVITE;
    }
    m.commit_level(ctx, net, &level).await;
    let text = m.texts().response(
        lang,
        AUTOMODE_INVITE,
        "Set INVITE on login %s for channel %s",
    );
    let shown = if on { "ON" } else { "OFF" };
    m.notice(
        ctx,
        req.from,
        &fill(&text, &[Arg::Str(shown), Arg::Str(&chan.name)]),
    );
    true
}

/// MODINFO ACCESS (MODINFOCommand.cc 224-311): a target at or above the sender's access is refused (76) unless the
/// sender is forced on the channel; a new access outside 1-999 (36); one not below the sender's (77). The level gets
/// the access, `last_modif` (the database's time) and `last_modif_by`; an unsuspension reason (a reason with no
/// suspension) is cleared; AUTOVOICE goes below 25 and AUTOOP below 100; USERFLAGS 2 adds AUTOVOICE from 25, USERFLAGS
/// 1 AUTOOP from 100. Committed; told by 78; the target noted (188) unless it is the sender; the managers noted below
/// 500. True.
async fn access(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    f: &Found<'_>,
) -> bool {
    let lang = Some(f.user.language_id);
    if f.level <= f.target_level && m.is_forced(f.chan.id, f.user.id) == 0 {
        let text = m.texts().response(
            lang,
            MOD_ACCESS_HIGHER,
            "Cannot modify a user with equal or higher access than your own.",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    let new = c_atoi(req.words[4]);
    if new <= 0 || new > MAX_ACCESS {
        let text = m
            .texts()
            .response(lang, INVAL_ACCESS, "Invalid access level.");
        m.notice(ctx, req.from, &text);
        return false;
    }
    if f.level <= new {
        let text = m.texts().response(
            lang,
            CANT_GIVE_HIGHER,
            "Cannot give a user higher or equal access to your own.",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    let Some(mut level) = m
        .cache
        .level(f.target.id, f.chan.id)
        .map(|l| l.record.clone())
    else {
        return true;
    };
    level.access = new;
    level.last_modif = req.now_db;
    level.last_modif_by = modif_by(f.user, &req.nick_user_host);
    if level.suspend_expires == 0 && !level.suspend_reason.is_empty() {
        level.suspend_reason.clear();
    }
    if level.has(level_flags::F_AUTOVOICE) && new < LEVEL_VOICE {
        level.flags &= !level_flags::F_AUTOVOICE;
    }
    if level.has(level_flags::F_AUTOOP) && new < LEVEL_OP {
        level.flags &= !level_flags::F_AUTOOP;
    }
    if f.chan.userflags == 2 && new >= LEVEL_VOICE && !level.has(level_flags::F_AUTOVOICE) {
        level.flags |= level_flags::F_AUTOVOICE;
    }
    if f.chan.userflags == 1 && new >= LEVEL_OP && !level.has(level_flags::F_AUTOOP) {
        level.flags |= level_flags::F_AUTOOP;
    }
    m.commit_level(ctx, net, &level).await;
    let text = m.texts().response(
        lang,
        MOD_ACCESS_TO,
        "Modified %s's access level on channel %s to %i",
    );
    let args = [
        Arg::Str(&f.target.user_name),
        Arg::Str(&f.chan.name),
        Arg::Int(i64::from(new)),
    ];
    m.notice(ctx, req.from, &fill(&text, &args));
    if f.target.id != f.user.id {
        let text = m.texts().response(
            Some(f.target.language_id),
            ACC_MODIF,
            "Your access on %s has been modified from %i to %i",
        );
        let args = [
            Arg::Str(&f.chan.name),
            Arg::Int(i64::from(f.target_level)),
            Arg::Int(i64::from(new)),
        ];
        m.note_all_authed_clients(ctx, f.target.id, &fill(&text, &args))
            .await;
    }
    if f.level < MANAGER_NOTE_BELOW {
        let text = format!(
            "{} modified {}'s access on channel {} from {} to {new}",
            f.user.user_name, f.target.user_name, f.chan.name, f.target_level
        );
        m.note_channel_manager(ctx, f.chan.id, &text).await;
    }
    true
}

/// MODINFO AUTOMODE (MODINFOCommand.cc 313-390): on `*` the ego line (1024, false); a target above the sender's
/// access, or at it and not the sender, is refused (76, false); OP (AUTOOP, no AUTOVOICE), VOICE (AUTOVOICE, no AUTOOP)
/// or NONE (neither) is committed with `last_modif` (the database's time) and `last_modif_by` as ACCESS sets them, and
/// told by 79, 80 or 81 (true; U4d: GNUWorld's `last_modif` lines are commented out and it returns false); anything
/// else is the usage (true).
async fn automode(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    f: &Found<'_>,
) -> bool {
    let lang = Some(f.user.language_id);
    if req.words[1] == ADMIN_CHANNEL {
        tell(m, ctx, req, lang, responses::EGO, "");
        return false;
    }
    if f.level < f.target_level || (f.level == f.target_level && f.target.id != f.user.id) {
        let text = m.texts().response(
            lang,
            MOD_ACCESS_HIGHER,
            "Cannot modify a user with higher access than your own.",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    let (set, clear, id, default) = match req.words[4].to_ascii_uppercase().as_str() {
        "OP" => (
            level_flags::F_AUTOOP,
            level_flags::F_AUTOVOICE,
            AUTOMODE_OP,
            "Set AUTOMODE to OP for %s on channel %s",
        ),
        "VOICE" => (
            level_flags::F_AUTOVOICE,
            level_flags::F_AUTOOP,
            AUTOMODE_VOICE,
            "Set AUTOMODE to VOICE for %s on channel %s",
        ),
        "NONE" => (
            0,
            level_flags::F_AUTOOP | level_flags::F_AUTOVOICE,
            AUTOMODE_NONE,
            "Set AUTOMODE to NONE for %s on channel %s",
        ),
        _ => {
            m.notice(ctx, req.from, &req.command.usage());
            return true;
        }
    };
    if let Some(mut level) = m
        .cache
        .level(f.target.id, f.chan.id)
        .map(|l| l.record.clone())
    {
        level.flags = (level.flags & !clear) | set;
        level.last_modif = req.now_db;
        level.last_modif_by = modif_by(f.user, &req.nick_user_host);
        m.commit_level(ctx, net, &level).await;
    }
    let text = m.texts().response(lang, id, default);
    let args = [Arg::Str(&f.target.user_name), Arg::Str(&f.chan.name)];
    m.notice(ctx, req.from, &fill(&text, &args));
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
