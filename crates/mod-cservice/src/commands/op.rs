//! OP (OPCommand.cc 56-301), DEOP (DEOPCommand.cc 42-242), VOICE (VOICECommand.cc 58-235) and DEVOICE
//! (DEVOICECommand.cc 45-210): a channel member opped, deopped, voiced or devoiced by X at a user's request.
//!
//! Each command `<#channel> [nick] [nick] ..` runs the channel preamble ([`channel_preamble`]), then, for OP and DEOP
//! only, needs X opped on the channel. OP is refused under NOOP; VOICE never reads NOVOICE (T2). The targets
//! ([`targets`]) are read in turn; each is refused with its notice or kept once, and a kept target other than the
//! sender is told in its own language (8, 13, 9, 14; English when it is not logged in). The targets kept go as one
//! mode act from X (`changeMembers`), and under OPLOG a `WALLCHOPS` from X to the channel names them.
//! The command succeeds once the preamble and X's op have passed, whatever the targets.

use rustworld_core::Ctx;
use rustworld_mesh::{Action, MsgKind, MsgTarget, SessionId, Source, State};
use rustworld_util::irc::casefold;

use crate::Cservice;
use crate::cache::records::{Channel, User, channel_flags, user_flags};
use crate::channel::presence::BAN_NO_OP_LEVEL;
use crate::channel::responses::{ISNT_ALLOWED_OPPED, USER_SUSPENDED, default_of};
use crate::channel::{LEVEL_OP, net_channel};
use crate::commands::force::{CHAN_NOT_REG, INSUF_ACCESS};
use crate::commands::verify::DONT_SEE_THEM;
use crate::dispatch::Request;
use crate::store::texts::{Arg, fill};

/// `language::chan_is_empty` (responses.h 36).
pub const CHAN_IS_EMPTY: i32 = 4;
/// `language::cant_find_on_chan` (responses.h 38).
pub const CANT_FIND_ON_CHAN: i32 = 6;
/// `language::youre_opped_by` (responses.h 40).
pub const YOURE_OPPED_BY: i32 = 8;
/// `language::youre_voiced_by` (responses.h 41).
pub const YOURE_VOICED_BY: i32 = 9;
/// `language::already_opped` (responses.h 43).
pub const ALREADY_OPPED: i32 = 11;
/// `language::already_voiced` (responses.h 44).
pub const ALREADY_VOICED: i32 = 12;
/// `language::youre_deopped_by` (responses.h 45).
pub const YOURE_DEOPPED_BY: i32 = 13;
/// `language::youre_devoiced_by` (responses.h 46).
pub const YOURE_DEVOICED_BY: i32 = 14;
/// `language::not_opped` (responses.h 47).
pub const NOT_OPPED: i32 = 15;
/// `language::not_voiced` (responses.h 48).
pub const NOT_VOICED: i32 = 16;
/// `language::i_am_not_on_chan` (responses.h 50).
pub const I_AM_NOT_ON_CHAN: i32 = 18;
/// `language::wouldnt_appreciate` (responses.h 100).
pub const WOULDNT_APPRECIATE: i32 = 66;
/// `language::noop_set` (responses.h 120).
pub const NOOP_SET: i32 = 84;
/// `language::strictop_not_authed` (responses.h 121).
pub const STRICTOP_NOT_AUTHED: i32 = 85;
/// `language::strictop_insuf_access` (responses.h 122).
pub const STRICTOP_INSUF_ACCESS: i32 = 86;
/// `language::im_not_opped` (responses.h 207): OP's, and DEOP's too (T12); English has no row, so its default shows.
pub const IM_NOT_OPPED: i32 = 171;
/// `level::voice` and `level::devoice` (levels.h 55-56).
pub const LEVEL_VOICE: i32 = 25;
/// `level::deop` (levels.h 64).
pub const LEVEL_DEOP: i32 = 100;

/// What the command does to its targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// OP.
    Op,
    /// DEOP.
    Deop,
    /// VOICE.
    Voice,
    /// DEVOICE.
    Devoice,
}

impl Kind {
    /// The access the command needs.
    fn level(self) -> i32 {
        match self {
            Kind::Op => LEVEL_OP,
            Kind::Deop => LEVEL_DEOP,
            Kind::Voice | Kind::Devoice => LEVEL_VOICE,
        }
    }

    /// The member mode letter and whether it is set.
    fn change(self) -> (char, bool) {
        match self {
            Kind::Op => ('o', true),
            Kind::Deop => ('o', false),
            Kind::Voice => ('v', true),
            Kind::Devoice => ('v', false),
        }
    }

    /// The target's notice (`You're opped by %s (%s) on %s` and the like).
    fn told(self) -> i32 {
        match self {
            Kind::Op => YOURE_OPPED_BY,
            Kind::Deop => YOURE_DEOPPED_BY,
            Kind::Voice => YOURE_VOICED_BY,
            Kind::Devoice => YOURE_DEVOICED_BY,
        }
    }

    /// The OPLOG line's verb.
    fn verb(self) -> &'static str {
        match self {
            Kind::Op => "opped",
            Kind::Deop => "deopped",
            Kind::Voice => "voiced",
            Kind::Devoice => "devoiced",
        }
    }
}

/// The target words of `<#channel> [nick] [nick] ..` (the command word first in `words`), as the four commands read
/// them: none is the sender, `own_nick`; a third word with a comma makes the rest of the line, its words joined by a
/// space, a comma-separated list (`a, b` names `a` and ` b`); else each word from the third. Empty pieces are dropped,
/// as `StringTokenizer` drops them.
pub fn targets(words: &[&str], own_nick: &str) -> Vec<String> {
    match words.get(2) {
        None => vec![own_nick.to_owned()],
        Some(w) if w.contains(',') => words[2..]
            .join(" ")
            .split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        Some(_) => words[2..].iter().map(|w| (*w).to_owned()).collect(),
    }
}

/// What the channel preamble found: the sender's user and the registered channel.
pub struct Preamble {
    /// The user the sender is logged in as.
    pub user: User,
    /// The registered channel.
    pub chan: Channel,
    /// The network channel's name.
    pub net_name: String,
    /// The sender's effective access on the channel.
    pub level: i32,
}

/// The name the channel preamble's `chan_is_empty` (4) notice shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyName {
    /// The registered channel's name (`theChan->getName()`: OP, DEOP, VOICE, DEVOICE, KICK).
    Record,
    /// The name as typed (`st[1]`: TOPIC, MODE, CLEARMODE).
    Typed,
}

/// The channel commands' preamble on `name` (OPCommand.cc 57-108 and the same in the other commands): a usage-free
/// login check (`isAuthed(theClient, true)`), then, each refused with its notice in the sender's language, a channel
/// not registered (7, the name as given; looked up as `getChannelRecord`, so it is marked used), X not in it (18), an
/// effective access below `min` (3, the access notices on: `notify`), a channel not on the network (4, the name
/// `empty` says). `None` when refused: the command returns false.
pub fn channel_preamble(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    name: &str,
    min: i32,
    empty: EmptyName,
) -> Option<Preamble> {
    let user = m.authed_or_tell(ctx, req)?;
    let lang = Some(user.language_id);
    let Some(id) = m.touch_channel(name, req.now_db) else {
        let text = m.texts().response(lang, CHAN_NOT_REG, "");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(name)]));
        return None;
    };
    let (chan, in_chan) = m
        .cache
        .channel(id)
        .map(|c| (c.record.clone(), c.rt.in_chan))?;
    if !in_chan {
        let text = m
            .texts()
            .response(lang, I_AM_NOT_ON_CHAN, "I'm not in that channel!");
        m.notice(ctx, req.from, &text);
        return None;
    }
    let level = m.effective_access_level(ctx, user.id, id, true, req.now_db);
    if level < min {
        let text = m.texts().response(lang, INSUF_ACCESS, "");
        m.notice(ctx, req.from, &text);
        return None;
    }
    let Some(netchan) = net_channel(net, &chan.name) else {
        let text = m.texts().response(lang, CHAN_IS_EMPTY, "");
        let shown = match empty {
            EmptyName::Record => chan.name.as_str(),
            EmptyName::Typed => name,
        };
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(shown)]));
        return None;
    };
    let net_name = netchan.name.clone();
    Some(Preamble {
        user,
        chan,
        net_name,
        level,
    })
}

/// OP `<#channel> [nick] [nick] ..`.
pub async fn op(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    members(m, ctx, net, req, Kind::Op)
}

/// DEOP `<#channel> [nick] [nick] ..`.
pub async fn deop(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    members(m, ctx, net, req, Kind::Deop)
}

/// VOICE `<#channel> [nick] [nick] ..`.
pub async fn voice(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    members(m, ctx, net, req, Kind::Voice)
}

/// DEVOICE `<#channel> [nick] [nick] ..`.
pub async fn devoice(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>) -> bool {
    members(m, ctx, net, req, Kind::Devoice)
}

/// The four commands, in GNUWorld's order.
fn members(m: &mut Cservice, ctx: &Ctx, net: &State, req: &Request<'_>, kind: Kind) -> bool {
    let Some(name) = req.words.get(1).copied() else {
        m.notice(ctx, req.from, &req.command.usage());
        return true;
    };
    let Some(p) = channel_preamble(m, ctx, net, req, name, kind.level(), EmptyName::Record) else {
        return false;
    };
    let lang = Some(p.user.language_id);
    if matches!(kind, Kind::Op | Kind::Deop) {
        // OPCommand.cc 113-123, DEOPCommand.cc 100-108: X not a member ends it without a word.
        let Some(me) = ctx.my_pseudo() else {
            return false;
        };
        let Some(x) = net_channel(net, &p.net_name).and_then(|c| c.members.get(&me)) else {
            return false;
        };
        if !x.op {
            // OPCommand.cc 125; DEOP's text is hard-coded in GNUWorld (DEOPCommand.cc 106): one response (T12).
            let text = m
                .texts()
                .response(lang, IM_NOT_OPPED, "I'm not opped in %s");
            m.notice(ctx, req.from, &fill(&text, &[Arg::Str(&p.chan.name)]));
            return false;
        }
    }
    if kind == Kind::Op && p.chan.has(channel_flags::F_NOOP) {
        let text = m
            .texts()
            .response(lang, NOOP_SET, "The NOOP flag is set on %s");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(&p.chan.name)]));
        return false;
    }
    let own_nick = net
        .users
        .get(&req.from)
        .map(|u| u.nick.clone())
        .unwrap_or_default();
    let mut kept: Vec<SessionId> = Vec::new();
    for word in targets(&req.words, &own_nick) {
        let Some(target) = check_target(m, ctx, net, req, &p, kind, &word) else {
            continue;
        };
        if kept.contains(&target) {
            continue;
        }
        kept.push(target);
        if target != req.from {
            let target_lang = m.authed_user(target).map(|u| u.language_id);
            let text = m.texts().response(target_lang, kind.told(), "");
            let text = fill(
                &text,
                &[
                    Arg::Str(&own_nick),
                    Arg::Str(&p.user.user_name),
                    Arg::Str(&p.chan.name),
                ],
            );
            m.notice(ctx, target, &text);
        }
    }
    if kept.is_empty() {
        return true;
    }
    let (letter, set) = kind.change();
    m.change_members(ctx, net, &p.net_name, letter, set, &kept);
    if p.chan.has(channel_flags::F_OPLOG) {
        oplog(m, ctx, net, &p, &own_nick, kind, &kept);
    }
    true
}

/// One target word of the four commands checked in GNUWorld's order, each refusal told to the sender: not on the
/// network (5, the word as given); for DEOP a channel service (66); not on the channel (6); for OP already opped (11),
/// suspended globally, under STRICTOP not logged in (85) or below 100 (86), banned at 75 or less; for DEOP not opped
/// (15); for VOICE already voiced (12); for DEVOICE not voiced (16). The target's session when it passes.
fn check_target(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    p: &Preamble,
    kind: Kind,
    word: &str,
) -> Option<SessionId> {
    let lang = Some(p.user.language_id);
    let chan_name = p.chan.name.as_str();
    let found = net
        .nicks
        .get(&casefold(word))
        .and_then(|s| net.users.get(s).map(|u| (*s, u)));
    let Some((target, user)) = found else {
        let text = m.texts().response(lang, DONT_SEE_THEM, "");
        m.notice(ctx, req.from, &fill(&text, &[Arg::Str(word)]));
        return None;
    };
    let nick = user.nick.clone();
    let refuse = |m: &mut Cservice, id: i32, default: &str, args: &[Arg<'_>]| {
        let text = m.texts().response(lang, id, default);
        m.notice(ctx, req.from, &fill(&text, args));
        None
    };
    if kind == Kind::Deop && user.umodes.chserv {
        return refuse(
            m,
            WOULDNT_APPRECIATE,
            "I don't think %s would appreciate that.",
            &[Arg::Str(&nick)],
        );
    }
    let Some(member) = net_channel(net, &p.net_name).and_then(|c| c.members.get(&target)) else {
        return refuse(
            m,
            CANT_FIND_ON_CHAN,
            "",
            &[Arg::Str(&nick), Arg::Str(chan_name)],
        );
    };
    let both = [Arg::Str(&nick), Arg::Str(chan_name)];
    match kind {
        Kind::Op if member.op => return refuse(m, ALREADY_OPPED, "", &both),
        Kind::Op => return op_target(m, ctx, net, req, p, target, &nick),
        Kind::Deop if !member.op => return refuse(m, NOT_OPPED, "", &both),
        Kind::Voice if member.voice => return refuse(m, ALREADY_VOICED, "", &both),
        Kind::Devoice if !member.voice => return refuse(m, NOT_VOICED, "", &both),
        _ => {}
    }
    Some(target)
}

/// OP's own checks of `target` (OPCommand.cc 199-252), each refusal told to the sender in its language: a global
/// suspension ([`USER_SUSPENDED`]), STRICTOP's two (85 with the nick, 86 with the user), a ban at 75 or less
/// ([`ISNT_ALLOWED_OPPED`]).
fn op_target(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    req: &Request<'_>,
    p: &Preamble,
    target: SessionId,
    nick: &str,
) -> Option<SessionId> {
    let lang = Some(p.user.language_id);
    let chan_name = p.chan.name.as_str();
    let authed = m.authed_user(target);
    if let Some(u) = authed
        .as_ref()
        .filter(|u| u.has(user_flags::F_GLOBAL_SUSPEND))
    {
        let text = m
            .texts()
            .response(lang, USER_SUSPENDED, default_of(USER_SUSPENDED));
        let text = fill(&text, &[Arg::Str(&u.user_name), Arg::Str(nick)]);
        m.notice(ctx, req.from, &text);
        return None;
    }
    if p.chan.has(channel_flags::F_STRICTOP) {
        match &authed {
            None => {
                let text = m.texts().response(
                    lang,
                    STRICTOP_NOT_AUTHED,
                    "The STRICTOP flag is set on %s (and %s isn't authenticated)",
                );
                m.notice(
                    ctx,
                    req.from,
                    &fill(&text, &[Arg::Str(chan_name), Arg::Str(nick)]),
                );
                return None;
            }
            Some(u)
                if m.effective_access_level(ctx, u.id, p.chan.id, false, req.now_db) < LEVEL_OP =>
            {
                let text = m.texts().response(
                    lang,
                    STRICTOP_INSUF_ACCESS,
                    "The STRICTOP flag is set on %s (and %s has insufficient access)",
                );
                m.notice(
                    ctx,
                    req.from,
                    &fill(&text, &[Arg::Str(chan_name), Arg::Str(&u.user_name)]),
                );
                return None;
            }
            Some(_) => {}
        }
    }
    if m.is_banned_on_chan(net, p.chan.id, target)
        .is_some_and(|b| b.level <= BAN_NO_OP_LEVEL)
    {
        let text = m
            .texts()
            .response(lang, ISNT_ALLOWED_OPPED, default_of(ISNT_ALLOWED_OPPED));
        m.notice(
            ctx,
            req.from,
            &fill(&text, &[Arg::Str(nick), Arg::Str(chan_name)]),
        );
        return None;
    }
    Some(target)
}

/// The OPLOG line (`NoticeChannelOps`, src/client.cc 384-405): `<nick> (<user>) opped: <nick>, <nick>` (or deopped,
/// voiced, devoiced) as a `WALLCHOPS` from X to the channel; not counted in the output flood.
fn oplog(
    m: &Cservice,
    ctx: &Ctx,
    net: &State,
    p: &Preamble,
    own_nick: &str,
    kind: Kind,
    kept: &[SessionId],
) {
    let nicks: Vec<&str> = kept
        .iter()
        .filter_map(|s| net.users.get(s).map(|u| u.nick.as_str()))
        .collect();
    let text = format!(
        "{own_nick} ({}) {}: {}",
        p.user.user_name,
        kind.verb(),
        nicks.join(", ")
    );
    notice_channel_ops(m, ctx, &p.net_name, text);
}

/// `NoticeChannelOps(channel, text)` (src/client.cc 384-405), the channel commands' OPLOG line: `text` as a
/// `WALLCHOPS` from X to network channel `channel`; not counted in the output flood.
pub(crate) fn notice_channel_ops(m: &Cservice, ctx: &Ctx, channel: &str, text: String) {
    let Some(me) = ctx.my_pseudo() else {
        return;
    };
    m.act(
        ctx,
        Action::Message {
            source: Source::Pseudo(me),
            target: MsgTarget::Channel(channel.to_owned()),
            kind: MsgKind::Wallchops,
            text,
        },
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
