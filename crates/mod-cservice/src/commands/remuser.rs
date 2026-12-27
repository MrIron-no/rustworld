//! REMUSER (REMUSERCommand.cc 49-198): a user's access on a registered channel removed.
//!
//! `REMUSER <#channel> <username>`, in GNUWorld's order: logged in; the channel registered (7); the target looked up
//! before the access check, which refuses (3) an effective access below 400, or below 800 on `*`, only when the target
//! is known and is not the sender (so anyone may remove themselves, U4); the target known (73); its level on the
//! channel (75); on `*` the sender itself (93, whose English text is the table's, not GNUWorld's built-in "CSC has your
//! soul!"); its own level of 500 (94); another user at or above the sender's access (93). The level is deleted
//! ([`Cservice::remove_level`]): `Removed user …` (95), the target noted in its language (189) unless it is the sender;
//! a failed delete is `dbErrorMessage` and keeps the level (U3). Then, whether or not the delete succeeded, the target's
//! sessions are deopped on the channel under STRICTOP (`deopSuspendedOnChan`) and the managers are noted when the
//! sender's access is below 500. Each refusal returns false, the rest true.

use rustworld_core::Ctx;
use rustworld_mesh::State;

use crate::Cservice;
use crate::access::ADMIN_CHANNEL;
use crate::cache::records::channel_flags;
use crate::channel::net_channel;
use crate::commands::adduser::MANAGER_NOTE_BELOW;
use crate::commands::chaninfo::NOT_REGISTERED;
use crate::commands::force::{CHAN_NOT_REG, INSUF_ACCESS};
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};

/// `level::remuser` (levels.h 77).
pub const LEVEL_REMUSER: i32 = 400;
/// `adminlevel::remuser` (levels.h 34): REMUSER on `*`.
pub const ADMIN_LEVEL_REMUSER: i32 = 800;
/// `language::doesnt_have_access` (responses.h 111).
pub const DOESNT_HAVE_ACCESS: i32 = 75;
/// `language::cant_rem_higher` (responses.h 129).
pub const CANT_REM_HIGHER: i32 = 93;
/// `language::cant_rem_owner_self` (responses.h 130).
pub const CANT_REM_OWNER_SELF: i32 = 94;
/// `language::removed_user` (responses.h 131).
pub const REMOVED_USER: i32 = 95;
/// `language::acc_rem` (responses.h 225).
pub const ACC_REM: i32 = 189;
/// REMUSER's own level of 500 the sender may not remove (REMUSERCommand.cc 140).
pub const OWNER_ACCESS: i32 = 500;
/// The line after removing oneself from `*` (REMUSERCommand.cc 173); not reached, the removal being refused first.
pub const CSC_IS_YOU: &str = "CSC is You!! YOU CAN NEVER ESCAPE!";

/// REMUSER `<#channel> <username>` (see the module documentation).
pub async fn remuser(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 3 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let Some(user) = m.authed_or_tell(ctx, req) else {
        return false;
    };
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
    let target = m
        .cache
        .user_record(req.words[2], net)
        .map(|u| u.record.clone());
    let level = m.effective_access_level(ctx, user.id, chan_id, true, req.now_db);
    if (level < LEVEL_REMUSER || (req.words[1] == ADMIN_CHANNEL && level < ADMIN_LEVEL_REMUSER))
        && target.as_ref().is_some_and(|t| t.id != user.id)
    {
        let text = m.texts().response(
            lang,
            INSUF_ACCESS,
            "You have insufficient access to perform that command.",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    let Some(target) = target else {
        let text = m
            .texts()
            .response(lang, NOT_REGISTERED, "Sorry, I don't know who %s is.");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(req.words[2])]));
        return false;
    };
    let Some(target_level) = m.cache.level(target.id, chan_id).map(|l| l.record.access) else {
        let text = m.texts().response(
            lang,
            DOESNT_HAVE_ACCESS,
            "%s doesn't appear to have access in %s.",
        );
        let args = [Arg::Str(&target.user_name), Arg::Str(&chan.name)];
        m.notice(ctx, req.from, &fill(&text, &args));
        return false;
    };
    let myself = target.id == user.id;
    if chan.name == ADMIN_CHANNEL && myself {
        let text = m.texts().response(
            lang,
            CANT_REM_HIGHER,
            "CSC has your soul! YOU CAN NEVER ESCAPE!",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    if target_level == OWNER_ACCESS && myself {
        let text = m.texts().response(
            lang,
            CANT_REM_OWNER_SELF,
            "You can't remove yourself from a channel you own",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    if level <= target_level && !myself {
        let text = m.texts().response(
            lang,
            CANT_REM_HIGHER,
            "Cannot remove a user with equal or higher access than your own",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    if m.remove_level(ctx, net, chan_id, target.id).await.ok() {
        let text = m
            .texts()
            .response(lang, REMOVED_USER, "Removed user %s from %s");
        let args = [Arg::Str(&target.user_name), Arg::Str(&chan.name)];
        m.notice(ctx, req.from, &fill(&text, &args));
        if !myself {
            let text = m.texts().response(Some(target.language_id), ACC_REM, "");
            m.note_all_authed_clients(ctx, target.id, &fill(&text, &[Arg::Str(&chan.name)]))
                .await;
        }
        if chan.name == ADMIN_CHANNEL && myself {
            m.notice(ctx, req.from, CSC_IS_YOU);
        }
    } else {
        m.db_error_message(ctx, req.from);
    }
    if net_channel(net, &chan.name).is_some() && chan.has(channel_flags::F_STRICTOP) {
        m.deop_suspended_on_chan(ctx, net, &chan.name, target.id, req.now_db);
    }
    if level < MANAGER_NOTE_BELOW {
        let text = format!(
            "{} removed {} from channel {}",
            user.user_name, target.user_name, chan.name
        );
        m.note_channel_manager(ctx, chan_id, &text).await;
    }
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
