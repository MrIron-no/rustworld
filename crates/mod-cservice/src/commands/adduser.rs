//! ADDUSER (ADDUSERCommand.cc 55-216): a user given access on a registered channel.
//!
//! `ADDUSER <#channel> <username> <access>`, in GNUWorld's order: logged in (`isAuthed(theClient, true)`); the channel
//! registered (7); the sender's effective access at least 400, and 800 on `*` (3); an access not below the sender's
//! (35, before the range check); an access outside 1-999 (36); the target known (73); no level of the target on the
//! channel with a non-zero access (37); the target not NOADDUSER (173). The level is inserted with the channel's
//! USERFLAGS (1: AUTOOP, 2: AUTOVOICE), `added` and `last_modif` the database's time and by `(<user>)
//! <nick!ident@host>` ([`Cservice::add_level`]). Then: `Added user …` (38), the target noted in its language (187)
//! unless it is the sender, on `*` the target's INVIS set and its row written, and the managers noted when the sender's
//! access is below 500. A failed insert is `dbErrorMessage`. Each refusal returns false; the usage and every insert
//! attempt return true.

use rustworld_core::Ctx;
use rustworld_mesh::State;
use tracing::Level as LogLevel;

use crate::Cservice;
use crate::access::ADMIN_CHANNEL;
use crate::cache::records::{Level, level_flags, user_flags};
use crate::commands::chaninfo::NOT_REGISTERED;
use crate::commands::common::modif_by;
use crate::commands::force::{CHAN_NOT_REG, INSUF_ACCESS};
use crate::dispatch::Request;
use crate::store::texts::{Arg, atoi, fill};
use crate::store::users;

/// `level::adduser` (levels.h 74).
pub const LEVEL_ADDUSER: i32 = 400;
/// `adminlevel::adduser` (levels.h 33): ADDUSER on `*`.
pub const ADMIN_LEVEL_ADDUSER: i32 = 800;
/// `language::access_higher` (responses.h 67).
pub const ACCESS_HIGHER: i32 = 35;
/// `language::inval_access` (responses.h 68).
pub const INVAL_ACCESS: i32 = 36;
/// `language::already_in_list` (responses.h 69).
pub const ALREADY_IN_LIST: i32 = 37;
/// `language::add_success` (responses.h 70).
pub const ADD_SUCCESS: i32 = 38;
/// `language::no_adduser` (responses.h 209).
pub const NO_ADDUSER: i32 = 173;
/// `language::acc_new` (responses.h 223).
pub const ACC_NEW: i32 = 187;
/// The access from which a change is not told to the managers (`level < 500`, ADDUSERCommand.cc 205 and the others).
pub const MANAGER_NOTE_BELOW: i32 = 500;
/// The highest access a level may have (ADDUSERCommand.cc 103).
pub const MAX_ACCESS: i32 = 999;

/// C's `atoi` as an `int`: glibc's `strtol` narrowed to 32 bits.
pub fn c_atoi(s: &str) -> i32 {
    atoi(s) as i32
}

/// ADDUSER `<#channel> <username> <access>` (see the module documentation).
pub async fn adduser(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 4 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let Some(user) = m.authed_or_tell(ctx, req) else {
        return false;
    };
    let lang = Some(user.language_id);
    let Some(chan_id) = m.touch_channel(req.words[1], req.now_db) else {
        let text = m.texts().response(lang, CHAN_NOT_REG, "");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(req.words[1])]));
        return false;
    };
    let Some(chan) = m.cache.channel(chan_id).map(|c| c.record.clone()) else {
        return false;
    };
    let level = m.effective_access_level(ctx, user.id, chan_id, true, req.now_db);
    if level < LEVEL_ADDUSER || (req.words[1] == ADMIN_CHANNEL && level < ADMIN_LEVEL_ADDUSER) {
        let text = m.texts().response(lang, INSUF_ACCESS, "");
        m.notice(ctx, req.from, &text);
        return false;
    }
    let target_access = c_atoi(req.words[3]);
    if level <= target_access {
        let text = m.texts().response(lang, ACCESS_HIGHER, "");
        m.notice(ctx, req.from, &text);
        return false;
    }
    if target_access <= 0 || target_access > MAX_ACCESS {
        let text = m.texts().response(lang, INVAL_ACCESS, "");
        m.notice(ctx, req.from, &text);
        return false;
    }
    let Some(target) = m
        .cache
        .user_record(req.words[2], net)
        .map(|u| u.record.clone())
    else {
        let text = m.texts().response(lang, NOT_REGISTERED, "");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(req.words[2])]));
        return false;
    };
    let level_test = m
        .cache
        .level(target.id, chan_id)
        .map_or(0, |l| l.record.access);
    if level_test != 0 {
        let text = m.texts().response(lang, ALREADY_IN_LIST, "");
        let args = [
            Arg::Str(&target.user_name),
            Arg::Str(&chan.name),
            Arg::Int(i64::from(level_test)),
        ];
        m.notice(ctx, req.from, &fill(&text, &args));
        return false;
    }
    if target.has(user_flags::F_NOADDUSER) {
        let text = m.texts().response(
            lang,
            NO_ADDUSER,
            "%s does not wish to be added to channels at this time.",
        );
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(&target.user_name)]));
        return false;
    }
    let flags = match chan.userflags {
        1 => level_flags::F_AUTOOP,
        2 => level_flags::F_AUTOVOICE,
        _ => 0,
    };
    let by = modif_by(&user, &req.nick_user_host);
    let new = Level {
        channel_id: chan_id,
        user_id: target.id,
        access: target_access,
        flags,
        added: req.now_db,
        added_by: by.clone(),
        last_modif: req.now_db,
        last_modif_by: by,
        last_updated: req.now_db,
        ..Level::default()
    };
    if !m.add_level(ctx, net, &new).await.ok() {
        m.db_error_message(ctx, req.from);
        return true;
    }
    let text = m.texts().response(lang, ADD_SUCCESS, "");
    let args = [
        Arg::Str(&target.user_name),
        Arg::Str(&chan.name),
        Arg::Int(i64::from(target_access)),
    ];
    m.notice(ctx, req.from, &fill(&text, &args));
    if target.id != user.id {
        let text = m.texts().response(
            Some(target.language_id),
            ACC_NEW,
            "You have been added to channel %s with access level %i",
        );
        let args = [Arg::Str(&chan.name), Arg::Int(i64::from(target_access))];
        m.note_all_authed_clients(ctx, target.id, &fill(&text, &args))
            .await;
    }
    if chan.name == ADMIN_CHANNEL {
        set_invisible(m, ctx, net, target.id, &req.nick_user_host).await;
    }
    if level < MANAGER_NOTE_BELOW {
        let text = format!(
            "{} added {} to channel {} with access level {target_access}",
            user.user_name, target.user_name, chan.name
        );
        m.note_channel_manager(ctx, chan_id, &text).await;
    }
    true
}

/// ADDUSERCommand.cc 200-203 (U4): a user added to `*` gets INVIS, its row written (`sqlUser::commit(theClient)`,
/// `last_updated_by` the client's `nick!ident@host`; only `flags` and the update columns, R7) and read back. A failed
/// write is logged (GNUWorld ignores it).
async fn set_invisible(m: &mut Cservice, ctx: &Ctx, net: &State, user_id: i32, by: &str) {
    let (Some(pool), Some(flags)) = (
        m.store.as_ref().map(|s| s.pool().clone()),
        m.cache.user(user_id).map(|u| u.record.flags),
    ) else {
        return;
    };
    match users::set_flags(&pool, user_id, flags | user_flags::F_INVIS, by).await {
        Ok(()) => m.reload_user(ctx, net, user_id).await,
        Err(e) => ctx.log_event(
            LogLevel::ERROR,
            None,
            &format!("setting INVIS on user {user_id}: {e}"),
        ),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
