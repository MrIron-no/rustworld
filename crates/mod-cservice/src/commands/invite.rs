//! INVITE (INVITECommand.cc 42-128): X invites the sender to its registered channels.
//!
//! `INVITE <#channel> [#channel] ..`: after the login check, each channel named is tried in turn, a refusal told and
//! the next one tried: not registered (7), X not in it (18), an access below 100 (3), a ban on the sender at level 75
//! or more (told in the sender's language, T12). A channel that passes gets X's invite of the sender, when it exists on
//! the network. There is no empty-channel notice. The command succeeds once the sender is logged in.

use rustworld_core::Ctx;
use rustworld_mesh::{Action, SessionId, Source, State};

use crate::Cservice;
use crate::channel::net_channel;
use crate::channel::responses::{CANT_INVITE_BANNED, default_of};
use crate::commands::force::{CHAN_NOT_REG, INSUF_ACCESS};
use crate::commands::op::I_AM_NOT_ON_CHAN;
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};

/// `level::invite` (levels.h 66).
pub const LEVEL_INVITE: i32 = 100;
/// A ban at this level or more keeps the sender out (INVITECommand.cc 96).
pub const BAN_NO_INVITE_LEVEL: i32 = 75;
/// How many channels INVITE reads, in either form (T12, user decision 2026-12-23). GNUWorld reads pieces 0 to 9 of
/// the line in both (INVITECommand.cc 75), where the command word is piece 0 of the space form: 9 channels there, 10
/// in the comma form.
pub const INVITE_CHANNELS: usize = 10;

/// The channel names of `INVITE <words>` (INVITECommand.cc 58-75): with a comma in the second word, the rest of the
/// line (its words joined by a space) split on commas; else the line's words from the second. The first
/// [`INVITE_CHANNELS`] in either form. Empty pieces are dropped, as `StringTokenizer` drops them.
pub fn invite_channels(words: &[&str]) -> Vec<String> {
    let pieces: Vec<String> = match words.get(1) {
        Some(w) if w.contains(',') => words[1..]
            .join(" ")
            .split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => words.iter().skip(1).map(|w| (*w).to_owned()).collect(),
    };
    pieces.into_iter().take(INVITE_CHANNELS).collect()
}

/// INVITE `<#channel> [#channel] ..`.
pub async fn invite(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    if req.words.len() < 2 {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    }
    let Some(user) = m.authed_or_tell(ctx, req) else {
        return false;
    };
    let lang = Some(user.language_id);
    for name in invite_channels(&req.words) {
        let Some(id) = m.touch_channel(&name, req.now_db) else {
            let text = m.texts().response(lang, CHAN_NOT_REG, "");
            m.notice(ctx, req.from, &fill(&text, &[Arg::Str(&name)]));
            continue;
        };
        let Some((chan_name, in_chan)) = m
            .cache
            .channel(id)
            .map(|c| (c.record.name.clone(), c.rt.in_chan))
        else {
            continue;
        };
        if !in_chan {
            let text = m
                .texts()
                .response(lang, I_AM_NOT_ON_CHAN, "I'm not in that channel!");
            m.notice(ctx, req.from, &text);
            continue;
        }
        if m.effective_access_level(ctx, user.id, id, true, req.now_db) < LEVEL_INVITE {
            let text = m.texts().response(lang, INSUF_ACCESS, "");
            m.notice(ctx, req.from, &text);
            continue;
        }
        if m.is_banned_on_chan(net, id, req.from)
            .is_some_and(|b| b.level >= BAN_NO_INVITE_LEVEL)
        {
            let text = m
                .texts()
                .response(lang, CANT_INVITE_BANNED, default_of(CANT_INVITE_BANNED));
            m.notice(ctx, req.from, &fill(&text, &[Arg::Str(&chan_name)]));
            continue;
        }
        invite_to(m, ctx, net, &chan_name, req.from);
    }
    true
}

/// `Invite(theClient, name)` (src/client.cc 784-807): X's invite of `target` to network channel `name`, if it exists.
pub(crate) fn invite_to(m: &Cservice, ctx: &Ctx, net: &State, name: &str, target: SessionId) {
    let (Some(me), Some(chan)) = (ctx.my_pseudo(), net_channel(net, name)) else {
        return;
    };
    m.act(
        ctx,
        Action::Invite {
            source: Source::PseudoAct(me),
            channel: chan.name.clone(),
            target,
        },
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
