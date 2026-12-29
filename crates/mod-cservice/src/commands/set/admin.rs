//! SET's admin channel flags (SETCommand.cc 477-883, 1632-1659): LOCKED, CAUTION, NOREG, SPECIAL, NEVERREG, NOPURGE,
//! SUSPEND, TEMPMAN, VACATION, NOFORCE, MIA and COMMENT. Each checks the sender's admin level (`getAdminAccessLevel`,
//! verify false) against its level (levels.h 133-144); below it the usage line, true ("No need to tell users about
//! admin commands", V13f). Then ON or OFF; another value (none included) is the syntax line, true. Then the flag
//! written on the channel row (V1, [`crate::writes`]) and `set_cmd_status` with the flag as GNUWorld's in-memory record
//! would show it, whether or not the write succeeded (U3), true.

use rustworld_core::Ctx;
use rustworld_mesh::State;

use super::{ChannelSet, LEVEL_LOCKED, on_off, set_status, status_text, syntax_on_off};
use crate::Cservice;
use crate::cache::records::channel_flags;
use crate::commands::chaninfo::EV_CHANNEL_SUSPEND;
use crate::commands::force::{IMMUNE_NOFORCE, INSUF_ACCESS, REM_TEMP_ACCESS};
use crate::commands::responses;
use crate::dispatch::Request;
use crate::store::channels::ChannelColumn;
use crate::store::texts::{Arg, fill};

/// `level::set::caution` (levels.h 141).
pub const LEVEL_CAUTION: i32 = 501;
/// `level::set::noreg` (levels.h 137).
pub const LEVEL_NOREG: i32 = 750;
/// `level::set::special` (levels.h 136).
pub const LEVEL_SPECIAL: i32 = 750;
/// `level::set::neverreg` (levels.h 138).
pub const LEVEL_NEVERREG: i32 = 750;
/// `level::set::nopurge` (levels.h 133).
pub const LEVEL_NOPURGE: i32 = 501;
/// `level::set::suspend` (levels.h 139).
pub const LEVEL_SUSPEND: i32 = 600;
/// `level::set::tempman` (levels.h 140).
pub const LEVEL_TEMPMAN: i32 = 501;
/// `level::set::vacation` (levels.h 142).
pub const LEVEL_VACATION: i32 = 501;
/// `level::set::mia` (levels.h 143).
pub const LEVEL_MIA: i32 = 800;
/// `level::set::noforce` (levels.h 144).
pub const LEVEL_NOFORCE: i32 = 1000;
/// `level::set::comment` (levels.h 134).
pub const LEVEL_COMMENT: i32 = 600;
/// `sqlChannel::EV_UNSUSPEND` (sqlChannel.cc 102).
pub const EV_CHANNEL_UNSUSPEND: i32 = 20;
/// The longest COMMENT, in bytes (SETCommand.cc 1643).
pub const COMMENT_MAX: usize = 200;
/// NOFORCE's `insuf_access` default (SETCommand.cc 795-799).
const INSUF_ACCESS_TEXT: &str = "Sorry, you have insufficient access to perform that command.";

/// The flag and the admin level of an ON/OFF admin option other than LOCKED, SUSPEND and NOFORCE.
fn plain_flag(option: &str) -> Option<(u32, i32)> {
    Some(match option {
        "CAUTION" => (channel_flags::F_CAUTION, LEVEL_CAUTION),
        "NOREG" => (channel_flags::F_NOREG, LEVEL_NOREG),
        "SPECIAL" => (channel_flags::F_SPECIAL, LEVEL_SPECIAL),
        "NEVERREG" => (channel_flags::F_NEVREG, LEVEL_NEVERREG),
        "NOPURGE" => (channel_flags::F_NOPURGE, LEVEL_NOPURGE),
        "TEMPMAN" => (channel_flags::F_TEMP, LEVEL_TEMPMAN),
        "VACATION" => (channel_flags::F_VACATION, LEVEL_VACATION),
        "MIA" => (channel_flags::F_MIA, LEVEL_MIA),
        _ => return None,
    })
}

/// SET LOCKED (477-505), before the locked-channel check, so an admin can always turn it off: it always answers
/// (`Some` with the command's result).
pub async fn locked(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
) -> Option<bool> {
    if !super::admin_gate(m, ctx, req, &set.user, LEVEL_LOCKED) {
        return Some(true);
    }
    flag(m, ctx, net, req, set, channel_flags::F_LOCKED).await;
    Some(true)
}

/// Admin channel option `set.option` (one of [`super::ADMIN_OPTIONS`]).
pub async fn run(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
) -> bool {
    if let Some((f, needed)) = plain_flag(&set.option) {
        if super::admin_gate(m, ctx, req, &set.user, needed) {
            flag(m, ctx, net, req, set, f).await;
        }
        return true;
    }
    match set.option.as_str() {
        "SUSPEND" => suspend(m, ctx, net, req, set).await,
        "NOFORCE" => noforce(m, ctx, net, req, set).await,
        "COMMENT" => comment(m, ctx, net, req, set).await,
        _ => super::mode_invalid(m, ctx, req),
    }
}

/// The ON/OFF part every flag option shares: the syntax line for another value (`None`); else `f` set or cleared in
/// the row, the cache following, and the value (`Some`). The status reply is the caller's.
async fn write_flag(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
    f: u32,
) -> Option<bool> {
    let Some(on) = on_off(&set.value) else {
        syntax_on_off(m, ctx, req, &set.option);
        return None;
    };
    let (s, c) = if on { (f, 0) } else { (0, f) };
    m.write_channel_flags(ctx, net, set.chan.id, s, c).await;
    Some(on)
}

/// An ON/OFF flag after its gate: [`write_flag`], then the status reply.
async fn flag(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
    f: u32,
) {
    if let Some(on) = write_flag(m, ctx, net, req, set, f).await {
        set_status(m, ctx, req, &set.option, &set.chan.name, on);
    }
}

/// The sender's nick (`theClient->getNickName()`).
fn nick(net: &State, req: &Request<'_>) -> String {
    net.users
        .get(&req.from)
        .map(|u| u.nick.clone())
        .unwrap_or_default()
}

/// SET SUSPEND (671-721, V13b): after the level, an empty reason is 1039 before the value is looked at; then the flag
/// written, the `channellog` row (19 "suspend reason: <reason>" on ON, 20 "unsuspend reason: <reason>" on OFF), the
/// relay line, on ON every op deopped (`deopAllOnChan`, which does nothing unless X is in the channel and opped), then
/// the status. X stays in the channel. True.
async fn suspend(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
) -> bool {
    if !super::admin_gate(m, ctx, req, &set.user, LEVEL_SUSPEND) {
        return true;
    }
    if set.reason.is_empty() {
        let text = m.own_response(req.language, responses::SUSPEND_NO_REASON);
        m.notice(ctx, req.from, &text);
        return true;
    }
    let Some(on) = write_flag(m, ctx, net, req, set, channel_flags::F_SUSPEND).await else {
        return true;
    };
    let (event, un, verb) = if on {
        (EV_CHANNEL_SUSPEND, "", "suspended")
    } else {
        (EV_CHANNEL_UNSUSPEND, "un", "unsuspended")
    };
    let message = format!("{un}suspend reason: {}", set.reason);
    m.write_channel_log(ctx, net, set.chan.id, req.from, event, &message, req.now_db)
        .await;
    let line = format!(
        "{} ({}) has {verb} {}",
        nick(net, req),
        set.user.user_name,
        set.chan.name
    );
    m.log_admin_message(ctx, net, &line);
    if on {
        m.deop_all_on_chan(ctx, net, &set.chan.name, req.now_db);
    }
    set_status(m, ctx, req, &set.option, &set.chan.name, on);
    true
}

/// SET NOFORCE (786-854, V13f): admin level 0 is the usage, true; below 1000 `insuf_access` (3), **false**; then the
/// flag and the status. On ON the channel's forced entries below `level::immune::noforce` are removed, in user-id
/// order (the `forceMap` order), each user told on every session bound to it, in its language, the status and
/// `rem_temp_access` (144) with its level; an entry whose user is gone is removed untold (V7: GNUWorld erases inside
/// its loop and dereferences the user unchecked, CS-69). No `channellog` row (GNUWorld's is a TODO, 821-822).
async fn noforce(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
) -> bool {
    let admin = m.admin_access_level(Some(ctx), &set.user, false, req.now_db);
    if admin == 0 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    if admin < LEVEL_NOFORCE {
        let text = m
            .texts()
            .response(req.language, INSUF_ACCESS, INSUF_ACCESS_TEXT);
        m.notice(ctx, req.from, &text);
        return false;
    }
    let Some(on) = write_flag(m, ctx, net, req, set, channel_flags::F_NOFORCE).await else {
        return true;
    };
    set_status(m, ctx, req, &set.option, &set.chan.name, on);
    if !on {
        return true;
    }
    let removed: Vec<(i32, u16)> = m.cache.channel(set.chan.id).map_or_else(Vec::new, |c| {
        c.rt.force
            .iter()
            .filter(|(_, (level, _))| i32::from(*level) < IMMUNE_NOFORCE)
            .map(|(id, (level, _))| (*id, *level))
            .collect()
    });
    for (user_id, level) in removed {
        let language = m.cache.user(user_id).map(|u| u.record.language_id);
        if language.is_some() {
            let text = status_text(m, language, "NOFORCE", &set.chan.name, "ON");
            m.notice_all_authed(ctx, user_id, &text);
        }
        if let Some(c) = m.cache.channel_mut(set.chan.id) {
            c.rt.force.remove(&user_id);
        }
        if language.is_some() {
            let text = m.texts().response(
                language,
                REM_TEMP_ACCESS,
                "Removed your temporary access of %i from channel %s",
            );
            let text = fill(
                &text,
                &[Arg::Int(i64::from(level)), Arg::Str(&set.chan.name)],
            );
            m.notice_all_authed(ctx, user_id, &text);
        }
    }
    true
}

/// SET COMMENT (1632-1659): below 600 the usage; the words from 3 on (`st.assemble(3)`, as typed); over 200 bytes is
/// 1040; else `comment` written, then 1041 when it is empty or 1042 with it. True.
async fn comment(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    set: &ChannelSet,
) -> bool {
    if !super::admin_gate(m, ctx, req, &set.user, LEVEL_COMMENT) {
        return true;
    }
    let comment = req.words.get(3..).map(|w| w.join(" ")).unwrap_or_default();
    if comment.len() > COMMENT_MAX {
        let text = m.own_response(req.language, responses::COMMENT_TOO_LONG);
        m.notice(ctx, req.from, &text);
        return true;
    }
    m.write_channel_column(ctx, net, set.chan.id, ChannelColumn::Comment(&comment))
        .await;
    let text = if comment.is_empty() {
        let t = m.own_response(req.language, responses::COMMENT_CLEARED);
        fill(&t, &[Arg::Str(&set.chan.name)])
    } else {
        let t = m.own_response(req.language, responses::COMMENT_STATUS);
        fill(&t, &[Arg::Str(&set.chan.name), Arg::Str(&comment)])
    };
    m.notice(ctx, req.from, &text);
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
