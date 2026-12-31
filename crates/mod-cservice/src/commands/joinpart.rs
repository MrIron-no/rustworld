//! JOIN (JOINCommand.cc 40-92) and PART (PARTCommand.cc 40-103): X into or out of a registered channel at a user's
//! request.
//!
//! - `JOIN <#channel>`: after the login check, not registered (7), an access below 450 (3) and X already in the
//!   channel (167), in that order (access before presence); then the `EV_JOIN` channellog row and X's join with
//!   `+R`, the channel's TS and op ([`Cservice::join_registered_channel`]; not sent when X is a member of the network
//!   channel already, as GNUWorld's `JoinChannel`).
//! - `PART <#channel>`: after the login check, not registered (7), X not in the channel (18) and an access below 500
//!   (3), in that order (presence before access); then X's part ([`Cservice::part_registered_channel`]) with the
//!   reason "At the request of `<user>`" and an `EV_PART` row, or for an admin with forced access "At the request of a
//!   CService Administrator" and the row `[CS-ADMIN]`.
//!
//! Neither touches AUTOJOIN (T7): a channel left with PART is joined again at the next burst. Each succeeds once it
//! has joined or parted; a refusal fails.

use rustworld_core::Ctx;
use rustworld_mesh::State;

use crate::Cservice;
use crate::cache::records::User;
use crate::commands::force::{CHAN_NOT_REG, INSUF_ACCESS};
use crate::commands::op::I_AM_NOT_ON_CHAN;
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};

/// `level::join` (levels.h 79).
pub const LEVEL_JOIN: i32 = 450;
/// `level::part` (levels.h 80).
pub const LEVEL_PART: i32 = 500;
/// `language::already_on_chan` (responses.h 203).
pub const ALREADY_ON_CHAN: i32 = 167;
/// `sqlChannel::EV_JOIN` (sqlChannel.cc 80).
pub const EV_JOIN: i32 = 2;
/// `sqlChannel::EV_PART` (sqlChannel.cc 81).
pub const EV_PART: i32 = 3;
/// PART's reason for an admin with forced access (PARTCommand.cc 88).
pub const FORCED_PART_REASON: &str = "At the request of a CService Administrator";
/// PART's channellog message for an admin with forced access (PARTCommand.cc 89).
pub const FORCED_PART_LOG: &str = "[CS-ADMIN]";

/// The usage, the login check and the channel record shared by JOIN and PART (their lines 41-67): the user and the
/// channel's id, or `Err` with the command's result.
fn user_and_channel(m: &mut Cservice, ctx: &Ctx, req: &Request<'_>) -> Result<(User, i32), bool> {
    if req.words.len() < 2 {
        m.notice(ctx, req.from, &req.command.usage());
        return Err(true);
    }
    let Some(user) = m.authed_or_tell(ctx, req) else {
        return Err(false);
    };
    let name = req.words[1];
    let Some(id) = m.touch_channel(name, req.now_db) else {
        let text = m.texts().response(Some(user.language_id), CHAN_NOT_REG, "");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(name)]));
        return Err(false);
    };
    Ok((user, id))
}

/// The insufficient-access notice (3) to the sender.
fn insufficient(m: &mut Cservice, ctx: &Ctx, req: &Request<'_>, user: &User) {
    let text = m.texts().response(Some(user.language_id), INSUF_ACCESS, "");
    m.notice(ctx, req.from, &text);
}

/// JOIN `<#channel>`.
pub async fn join(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    let (user, id) = match user_and_channel(m, ctx, req) {
        Ok(found) => found,
        Err(result) => return result,
    };
    if m.effective_access_level(ctx, user.id, id, true, req.now_db) < LEVEL_JOIN {
        insufficient(m, ctx, req, &user);
        return false;
    }
    if m.cache.channel(id).is_some_and(|c| c.rt.in_chan) {
        let text = m.texts().response(
            Some(user.language_id),
            ALREADY_ON_CHAN,
            "I'm already in that channel!",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    m.write_channel_log(ctx, net, id, req.from, EV_JOIN, "", req.now_db)
        .await;
    m.join_registered_channel(ctx, net, id);
    true
}

/// PART `<#channel>`.
pub async fn part(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    let (user, id) = match user_and_channel(m, ctx, req) {
        Ok(found) => found,
        Err(result) => return result,
    };
    if !m.cache.channel(id).is_some_and(|c| c.rt.in_chan) {
        let text = m.texts().response(
            Some(user.language_id),
            I_AM_NOT_ON_CHAN,
            "I'm not in that channel!",
        );
        m.notice(ctx, req.from, &text);
        return false;
    }
    if m.effective_access_level(ctx, user.id, id, true, req.now_db) < LEVEL_PART {
        insufficient(m, ctx, req, &user);
        return false;
    }
    if m.is_forced(id, user.id) > 0 {
        m.part_registered_channel(ctx, id, FORCED_PART_REASON);
        m.write_channel_log(ctx, net, id, req.from, EV_PART, FORCED_PART_LOG, req.now_db)
            .await;
        return true;
    }
    // GNUWorld clears `in_chan` before the row and parts after it; the row does not read `in_chan`.
    m.write_channel_log(ctx, net, id, req.from, EV_PART, "", req.now_db)
        .await;
    let reason = format!("At the request of {}", user.user_name);
    m.part_registered_channel(ctx, id, &reason);
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
