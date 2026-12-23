//! KICK (KICKCommand.cc 41-219): members of a registered channel kicked by X for a user.
//!
//! `KICK <#channel> <nicks | *!*@*.host> [reason]` runs the channel preamble (50), then reads the third word's
//! comma-separated targets in turn ([`kick`]). The members found are kicked by X, each once, with
//! `(<user>) <reason>`, or `(<user>) No reason supplied`, as one paced batch ([`KICK_BURST`] per [`KICK_INTERVAL`]) of
//! at most [`KICK_MAX_TARGETS`] (the first found; GNUWorld has no cap); a batch the host refuses is logged once.
//!
//! A member's real host is matched as well as the one shown, as GNUWorld's KICK does (KICKCommand.cc 116-117): an
//! op can kick a `+x` member by a mask of its real host, and learn from who left whether it matched (parity).
//!
//! GNUWorld's take-over protection (KICKCommand.cc 146-170) lands with NOTAKE in phase 9 and is inert until then: the
//! kick goes ahead where GNUWorld would stop. GNUWorld stops, after each target, when all of these hold: the sender's
//! access is below 500; the channel has `F_NOTAKE`; the target is a mask (`validUserMask`, whether or not it was read
//! as one); and every member of the channel, less the sender and the channel services each mask matched (counted
//! again for each mask that matches them), is to be kicked, there being more than one.

use std::collections::BTreeSet;
use std::time::Duration;

use rustworld_core::{Ctx, MIN_PACED_INTERVAL};
use rustworld_mesh::{Action, SessionId, Source, State};
use rustworld_util::irc::casefold;
use tracing::Level;

use crate::Cservice;
use crate::channel::net_channel;
use crate::commands::common::{nick_user_host, real_nick_user_host};
use crate::commands::op::{CANT_FIND_ON_CHAN, EmptyName, WOULDNT_APPRECIATE, channel_preamble};
use crate::commands::verify::DONT_SEE_THEM;
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};
use crate::text::{gnuworld_match, valid_cidr_length, valid_user_mask};

/// `level::kick` (levels.h 58).
pub const LEVEL_KICK: i32 = 50;
/// `level::masskick` (levels.h 71): a target is read as a mask from this access.
pub const LEVEL_MASSKICK: i32 = 200;
/// `language::no_match` (responses.h 66).
pub const NO_MATCH: i32 = 34;
/// KICK's reason when none is given (KICKCommand.cc 207).
pub const NO_REASON: &str = "No reason supplied";
/// How many kicks the host sends per [`KICK_INTERVAL`]: a mask over a large channel is paced, where GNUWorld sends
/// every kick at once.
pub const KICK_BURST: u32 = 50;
/// The pause between two bursts of kicks.
pub const KICK_INTERVAL: Duration = MIN_PACED_INTERVAL;
/// The most members one KICK kicks: the first found, the rest left (GNUWorld has no cap).
pub const KICK_MAX_TARGETS: usize = 500;

/// KICK `<#channel> <nicks | *!*@*.host> [reason]`. Each target of the third word (split on commas, empty pieces
/// dropped), in order:
/// - a `nick!user@host` mask, when the sender's access is 200 or more: a block of 1 to 31 bits is refused ("CIDR
///   range for %s is too wide, maximum allowed is /32"); else every member whose `nick!user@host` matches, as shown
///   or with the real host (GNUWorld's `match`, so not the IP), is taken, but the sender and the channel services;
/// - else a nick: not on the network (5, as typed), not on the channel (6), a channel service (66).
///
/// Each refusal ends the command (false) with nothing kicked. Nobody taken is no match (34, false). The members are
/// taken in the channel's order (by session, where GNUWorld goes by numeric) and kicked once each, paced; at most
/// [`KICK_MAX_TARGETS`], the first taken.
pub async fn kick(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 3 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let Some(p) = channel_preamble(
        m,
        ctx,
        net,
        req,
        req.words[1],
        LEVEL_KICK,
        EmptyName::Record,
    ) else {
        return false;
    };
    let lang = Some(p.user.language_id);
    let Some(chan) = net_channel(net, &p.net_name) else {
        return false;
    };
    // Each member once, in the order found (T24); the set keeps a mask over a large channel linear.
    let mut to_boot: Vec<SessionId> = Vec::new();
    let mut seen: BTreeSet<SessionId> = BTreeSet::new();
    for target in req.words[2].split(',').filter(|s| !s.is_empty()) {
        if valid_user_mask(target) && p.level >= LEVEL_MASSKICK {
            if !valid_cidr_length(target) {
                let text = format!("CIDR range for {target} is too wide, maximum allowed is /32");
                m.notice(ctx, req.from, &text);
                return false;
            }
            for session in chan.members.keys() {
                let (Some(user), Some(shown), Some(real)) = (
                    net.users.get(session),
                    nick_user_host(net, *session),
                    real_nick_user_host(net, *session),
                ) else {
                    continue;
                };
                if (gnuworld_match(target, &shown) || gnuworld_match(target, &real))
                    && !user.umodes.chserv
                    && *session != req.from
                    && seen.insert(*session)
                {
                    to_boot.push(*session);
                }
            }
            continue;
        }
        let found = net
            .nicks
            .get(&casefold(target))
            .and_then(|s| net.users.get(s).map(|u| (*s, u)));
        let Some((session, user)) = found else {
            let text = m.texts().response(lang, DONT_SEE_THEM, "");
            m.notice(ctx, req.from, &fill(&text, &[Arg::Str(target)]));
            return false;
        };
        if !chan.members.contains_key(&session) {
            let text = m.texts().response(lang, CANT_FIND_ON_CHAN, "");
            let args = [Arg::Str(&user.nick), Arg::Str(&p.chan.name)];
            m.notice(ctx, req.from, &fill(&text, &args));
            return false;
        }
        if user.umodes.chserv {
            let text = m.texts().response(
                lang,
                WOULDNT_APPRECIATE,
                "I don't think %s would appreciate that.",
            );
            m.notice(ctx, req.from, &fill(&text, &[Arg::Str(&user.nick)]));
            return false;
        }
        if seen.insert(session) {
            to_boot.push(session);
        }
    }
    if to_boot.is_empty() {
        let text = m.texts().response(lang, NO_MATCH, "No Match!");
        m.notice(ctx, req.from, &text);
        return false;
    }
    let why = if req.words.len() >= 4 {
        req.words[3..].join(" ")
    } else {
        NO_REASON.to_owned()
    };
    to_boot.truncate(KICK_MAX_TARGETS);
    let reason = format!("({}) {why}", p.user.user_name);
    let Some(me) = ctx.my_pseudo() else {
        return true;
    };
    let kicks: Vec<Action> = to_boot
        .into_iter()
        .map(|target| Action::Kick {
            source: Source::PseudoAct(me),
            channel: p.net_name.clone(),
            target,
            reason: reason.clone(),
        })
        .collect();
    let count = kicks.len();
    if let Err(e) = ctx.submit_paced(kicks, KICK_BURST, KICK_INTERVAL) {
        ctx.log_event(
            Level::WARN,
            None,
            &format!("KICK of {count} member(s) on {} refused: {e}", p.net_name),
        );
    }
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
