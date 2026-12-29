//! FORCE (FORCECommand.cc 34-108) and UNFORCE (UNFORCECommand.cc 31-97): an admin's temporary access on a channel,
//! its admin level, read by [`Cservice::effective_access_level`] before anything else but a global suspension.
//!
//! The forced levels are kept in memory only, on the channel (`forceMap`), across reloads of its row, and cleared
//! for every channel by the cache timer (`cacheExpireLevels`, cservice.cc 2440-2457; S3).

use rustworld_core::Ctx;
use rustworld_mesh::State;

use crate::Cservice;
use crate::cache::records::channel_flags;
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};

/// `language::insuf_access` (responses.h 35).
pub const INSUF_ACCESS: i32 = 3;
/// `language::chan_not_reg` (responses.h 39).
pub const CHAN_NOT_REG: i32 = 7;
/// `language::temp_inc_access` (responses.h 97).
pub const TEMP_INC_ACCESS: i32 = 63;
/// `language::inval_chan_name` (responses.h 125).
pub const INVAL_CHAN_NAME: i32 = 89;
/// `language::rem_temp_access` (responses.h 180).
pub const REM_TEMP_ACCESS: i32 = 144;
/// `language::no_forced_access` (responses.h 181).
pub const NO_FORCED_ACCESS: i32 = 145;
/// `language::chan_noforce` (responses.h 241).
pub const CHAN_NOFORCE: i32 = 208;
/// `level::force` (levels.h): FORCE and UNFORCE need this admin level.
pub const LEVEL_FORCE: i32 = 1;
/// `level::immune::noforce` (levels.h): the admin level that forces a NOFORCE channel.
pub const IMMUNE_NOFORCE: i32 = 1000;
/// `sqlChannel::EV_FORCE` (sqlChannel.cc 84).
pub const EV_FORCE: i32 = 6;

/// The `insuf_access` default of FORCE and UNFORCE (FORCECommand.cc 53-55, UNFORCECommand.cc 52-53), the same in
/// MODINFO, SUSPEND, UNSUSPEND and SET NOFORCE (SETCommand.cc 795-799).
pub(crate) const INSUF_ACCESS_TEXT: &str =
    "Sorry, you have insufficient access to perform that command.";

/// FORCE `<#channel>`.
pub async fn force(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    let Some(name) = req.words.get(1).copied() else {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    };
    let Some(user) = m.authed_or_tell(ctx, req) else {
        return false;
    };
    let lang = Some(user.language_id);
    let adm = m.admin_access_level(Some(ctx), &user, false, req.now_db);
    if adm < LEVEL_FORCE {
        let text = m.texts().response(lang, INSUF_ACCESS, INSUF_ACCESS_TEXT);
        m.notice(ctx, req.from, &text);
        return false;
    }
    if !name.starts_with('#') {
        let text = m
            .texts()
            .response(lang, INVAL_CHAN_NAME, "Invalid channel name.");
        m.notice(ctx, req.from, &text);
        return false;
    }
    m.touch_channel(name, req.now_db);
    let Some(chan) = m.cache.channel_by_name(name).map(|c| c.record.clone()) else {
        let text = m
            .texts()
            .response(lang, CHAN_NOT_REG, "Sorry, %s isn't registered with me.");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(name)]));
        return false;
    };
    if chan.has(channel_flags::F_NOFORCE) && adm < IMMUNE_NOFORCE {
        let text = m
            .texts()
            .response(lang, CHAN_NOFORCE, "The NOFORCE flag is set on %s");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(name)]));
        return false;
    }
    // `std::map::insert` keeps an entry already there: a second FORCE keeps the first level, and tells it (S12 fixed,
    // the user's decision of 2026-12-26: GNUWorld tells the new one, FORCECommand.cc 95-106).
    let kept = m.cache.channel_mut(chan.id).map_or(adm, |c| {
        let entry =
            c.rt.force
                .entry(user.id)
                .or_insert((u16::try_from(adm).unwrap_or(0), user.user_name.clone()));
        i32::from(entry.0)
    });
    let nick = net
        .users
        .get(&req.from)
        .map(|u| u.nick.clone())
        .unwrap_or_default();
    let relay = format!(
        "{nick} ({}) is getting access on {}",
        user.user_name, chan.name
    );
    m.log_admin_message(ctx, net, &relay);
    let text = m.texts().response(
        lang,
        TEMP_INC_ACCESS,
        "Temporarily increased your access on channel %s to %i",
    );
    let text = fill(&text, &[Arg::Str(&chan.name), Arg::Int(i64::from(kept))]);
    m.notice(ctx, req.from, &text);
    m.write_channel_log(ctx, net, chan.id, req.from, EV_FORCE, "", req.now_db)
        .await;
    true
}

/// UNFORCE `<channel>`: no `#` check; the level told is the one forced (S12 fixed, the user's decision of 2026-12-26:
/// GNUWorld tells the current admin level, UNFORCECommand.cc 80-85).
pub async fn unforce(m: &mut Cservice, ctx: &Ctx, _net: &State, req: &Request<'_>) -> bool {
    let Some(name) = req.words.get(1).copied() else {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    };
    let Some(user) = m.authed_or_tell(ctx, req) else {
        return false;
    };
    let lang = Some(user.language_id);
    let adm = m.admin_access_level(Some(ctx), &user, false, req.now_db);
    if adm < LEVEL_FORCE {
        let text = m.texts().response(lang, INSUF_ACCESS, INSUF_ACCESS_TEXT);
        m.notice(ctx, req.from, &text);
        return false;
    }
    m.touch_channel(name, req.now_db);
    let Some(chan) = m.cache.channel_by_name(name).map(|c| c.record.clone()) else {
        let text = m
            .texts()
            .response(lang, CHAN_NOT_REG, "Sorry, %s isn't registered with me.");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(name)]));
        return false;
    };
    let removed = m
        .cache
        .channel_mut(chan.id)
        .and_then(|c| c.rt.force.remove(&user.id));
    let text = if let Some((forced, _)) = removed {
        let t = m.texts().response(
            lang,
            REM_TEMP_ACCESS,
            "Removed your temporary access of %i from channel %s",
        );
        fill(&t, &[Arg::Int(i64::from(forced)), Arg::Str(&chan.name)])
    } else {
        let t = m.texts().response(
            lang,
            NO_FORCED_ACCESS,
            "You don't appear to have a forced access in %s, perhaps it expired?",
        );
        fill(&t, &[Arg::Str(&chan.name)])
    };
    m.notice(ctx, req.from, &text);
    true
}

impl Cservice {
    /// `cacheExpireLevels`' FORCE part (cservice.cc 2440-2457): every channel's forced levels cleared, each channel
    /// that had some named at DEBUG. Its idle parting (2459-2477) lands with presence (phase 5).
    pub(crate) fn clear_forces(&mut self, ctx: &Ctx) {
        ctx.log_event(
            tracing::Level::DEBUG,
            None,
            "Beginning Channel Level-cache cleanup:",
        );
        let ids: Vec<i32> = self
            .cache
            .channels()
            .filter(|c| !c.rt.force.is_empty())
            .map(|c| c.record.id)
            .collect();
        for id in ids {
            if let Some(c) = self.cache.channel_mut(id) {
                let text = format!(
                    "Clearing out {} FORCE(s) from channel {}",
                    c.rt.force.len(),
                    c.record.name
                );
                c.rt.force.clear();
                ctx.log_event(tracing::Level::DEBUG, None, &text);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
