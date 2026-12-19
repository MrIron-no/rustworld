//! Channel commands: MODE, OP, DEOP, MODERATE, UNMODERATE, INVITE, KICK, TOPIC, REOP, CLEARCHAN and NOMODE, and the
//! op given to opers joining an oper channel.
//!
//! Each change comes from where GNUWorld's comes from. From the pseudo-user on the grant's authority
//! (`Source::PseudoAct`, see [`bot_source`]): INVITE, a KICK on an oper channel, CLEARCHAN `-d`'s kicks and the op
//! given to an oper joining an oper channel. From the module's server (`Source::Server`): everything else (MODE, OP,
//! DEOP, MODERATE, UNMODERATE, a KICK elsewhere, TOPIC, REOP, CLEARCHAN's modes and `-d`'s `+i`). Either way the
//! pseudo-user needs neither ops nor a seat on the channel, and the scope is the act's own: `channel.mode` (MODE,
//! OP, DEOP, MODERATE, UNMODERATE, CLEARCHAN `-d`'s `+i`, the op on joining an oper channel), `channel.opmode`
//! (REOP), `channel.clearmode`, `channel.kick`, `channel.topic` and `channel.invite`. Each action is submitted and its outcome awaited (3 seconds
//! at most): the reply says what was done once the network confirms it, and what went wrong when it refuses the
//! action or does not answer in time.
//!
//! Channels and nicks are looked up, casefolded, in the network state the command arrived with, under the name as
//! typed. As in GNUWorld, only KICK adds a missing leading `#` (INVITE and TOPIC add it too, but look the channel up
//! as typed, KICKCommand.cc:47, INVITECommand.cc:57-77, TOPICCommand.cc:54-68).
//!
//! The replies, checks, their order and the msgchan lines (`<NAME> <arguments>`) are GNUWorld's. A channel on the
//! NOMODE list refuses MODE, OP, DEOP, MODERATE, UNMODERATE, KICK, REOP and CLEARCHAN; INVITE and TOPIC still work
//! there. Users with user mode `+k` (network services) are left alone: DEOP skips them, KICK refuses them and
//! CLEARCHAN `-d` does not kick them but tells them `OPERPART <channel>`. MODE passes its mode string to the network as
//! given (MODECommand.cc:68-75). Unlike GNUWorld, each command but KICK says what it did once the network confirms it
//! (a decision of the user).
//!
//! # CLEARCHAN
//!
//! Without a mode argument CLEARCHAN clears `obklimrDZ`; `ALL` clears `obklimnsptrDCcuMZ`; any other word is the
//! letters to clear, each of which must be one ircu3's CLEARMODE clears ([`CLEAR_LETTERS`]); `R` (registered) is
//! accepted too, but only when the module holds `channel.register`. `-d` ("desynch clearing") clears no mode, as in
//! GNUWorld: it sets `+i` so nobody can come back in and kicks every member that is not `+k`, paced at
//! `gline_burst_count` kicks per `gline_burst_interval`, and sends every other `+k` member a PRIVMSG `OPERPART
//! <channel>` from the pseudo-user (CLEARCHANCommand.cc:93-107); the reply comes once the kicks are queued.
//!
//! # Oper channels
//!
//! As in GNUWorld, an IRC operator joining one of the oper channels (`channels`) is opped there, whatever its
//! services account: this branch ignores ccontrol's oper records, suspensions included. A member who already has ops
//! (such as the user who created the channel) gets no second `+o`. An oper's `auto_op` flag plays no part here: in
//! GNUWorld it makes the oper an IRC operator on recognition, which needs a network service act not available yet.

use std::time::Duration;

use rustworld_core::{BoxFuture, Ctx, Scope};
use rustworld_mesh::{Action, Channel, MsgTarget, Outcome, SessionId, Source, State};
use rustworld_util::irc::{casefold, casefold_eq};
use rustworld_util::time::now_unix_ms;
use tracing::Level;

use crate::access::{CommandInfo, usage};
use crate::commands::{CommandCtx, Reply};
use crate::config::Config;
use crate::gline::CHANNEL_MAX;
use crate::store::Snapshot;

/// The modes CLEARCHAN clears when none are named (also those `-d` clears).
const DEFAULT_CLEAR: &str = "obklimrDZ";

/// The modes `CLEARCHAN <#channel> ALL` clears.
const ALL_CLEAR: &str = "obklimnsptrDCcuMZ";

/// Every letter ircu3's CLEARMODE clears; CLEARCHAN refuses others (but see [`REGISTERED`]).
const CLEAR_LETTERS: &str = "ovpsmtinkblrDcCuMZ";

/// The registered-channel mode, which CLEARCHAN clears only when the module holds `channel.register`.
const REGISTERED: char = 'R';

/// How long a channel command waits for the network to confirm an action.
const SUBMIT_TIMEOUT: Duration = Duration::from_secs(3);

/// The kick reason of CLEARCHAN `-d`.
const DESYNCH_REASON: &str = "Desynch clearing";

/// The longest topic TOPIC sets, in bytes, the `(<nick>) ` prefix included; a longer one is refused.
const MAX_TOPIC_LENGTH: usize = 145;

/// The refusal of a mode change on a NOMODE channel.
const CANT_CHANGE: &str = "Sorry, but you can't change modes in this channel";

/// What the channel commands work with, taken from the [`CommandCtx`].
pub(crate) struct Env<'a> {
    /// The module context, to submit actions.
    pub ctx: &'a Ctx,
    /// The network state the command came with.
    pub net: &'a State,
    /// The module's cached tables (the NOMODE list, the settings).
    pub store: &'a Snapshot,
    /// The oper channels (`channels`).
    pub oper_channels: &'a [String],
    /// The client running the command.
    pub sender: SessionId,
    /// Its nick.
    pub sender_nick: &'a str,
    /// The command being run.
    pub command: &'static CommandInfo,
}

impl<'a> Env<'a> {
    fn of(cx: &'a CommandCtx<'_>) -> Env<'a> {
        let sender_nick = cx
            .net
            .users
            .get(&cx.msg.from)
            .map_or(cx.msg.from_nick.as_str(), |u| u.nick.as_str());
        Env {
            ctx: cx.ctx,
            net: cx.net,
            store: cx.store.snapshot(),
            oper_channels: &cx.config.channels,
            sender: cx.msg.from,
            sender_nick,
            command: cx.command,
        }
    }

    /// Logs GNUWorld's msgchan line `<NAME> <arguments>` of a channel command.
    fn chan_log(&self, name: &str, args: &[String]) {
        crate::commands::chan_log(self.ctx, &format!("{name} {}", args.join(" ")));
    }

    /// The usage line of the running command.
    fn syntax(&self) -> Reply {
        vec![usage(self.command, self.store)]
    }

    /// The refusal `text` with the NOMODE reason of channel `name`, if it is on the NOMODE list.
    fn nomode(&self, name: &str, text: &str) -> Option<Reply> {
        let entry = self.store.nomode.get(&casefold(name))?;
        Some(vec![format!("{text} because: {}", entry.reason)])
    }

    /// Whether `name` is one of the oper channels.
    fn is_oper_channel(&self, name: &str) -> bool {
        is_oper_channel(self.oper_channels, name)
    }

    /// Submits `action` on `channel` and awaits its outcome: `None` once confirmed, else the line saying why it failed.
    async fn submit(&self, channel: &str, action: Action) -> Option<String> {
        let why = match self.ctx.submit_wait(action, Some(SUBMIT_TIMEOUT)).await {
            Outcome::Confirmed => return None,
            Outcome::Refused(reason) => format!("the network refused it ({reason})"),
            Outcome::TimedOut => "the network did not answer in time".to_owned(),
        };
        Some(format!("{} on {channel} failed: {why}", self.command.name))
    }
}

/// The source of an act GNUWorld's ccontrol makes as its bot: the pseudo-user on the grant's authority, shown under
/// its nick, or the server while the pseudo-user is not on the network (before it is introduced, or after a nick
/// collision took it off).
pub(crate) fn bot_source(ctx: &Ctx) -> Source {
    ctx.my_pseudo().map_or(Source::Server, Source::PseudoAct)
}

/// INVITE's answer while the pseudo-user is not on the network: an invite cannot come from the server.
pub(crate) const NO_PSEUDO_INVITE: &str =
    "I am not on the network right now, so I cannot invite; try again shortly";

/// Whether `name` is one of `oper_channels`.
fn is_oper_channel(oper_channels: &[String], name: &str) -> bool {
    oper_channels.iter().any(|c| casefold_eq(c, name))
}

/// A user found by nick.
struct Target {
    session: SessionId,
    /// The nick as the network has it.
    nick: String,
    /// Whether the user has user mode `+k` (a network service).
    service: bool,
}

/// The user with nick `nick`, in any case.
fn find_nick(net: &State, nick: &str) -> Option<Target> {
    let session = *net.nicks.get(&casefold(nick))?;
    let user = net.users.get(&session)?;
    Some(Target {
        session,
        nick: user.nick.clone(),
        service: user.umodes.chserv,
    })
}

/// Whether `session` is a member of the channel `name`.
fn is_member(net: &State, name: &str, session: SessionId) -> bool {
    net.channels
        .get(&casefold(name))
        .is_some_and(|c| c.members.contains_key(&session))
}

/// `name` with a leading `#` added when it has none: the one channel-name rule of every channel command.
fn with_prefix(name: &str) -> String {
    if name.starts_with('#') {
        name.to_owned()
    } else {
        format!("#{name}")
    }
}

/// A server-sourced MODE on `channel`.
fn mode_action(channel: &str, modes: &str, args: Vec<String>) -> Action {
    Action::Mode {
        source: Source::Server,
        channel: channel.to_owned(),
        modes: modes.to_owned(),
        args,
    }
}

/// The current time in unix ms.
fn now_ms() -> i64 {
    i64::try_from(now_unix_ms()).unwrap_or(i64::MAX)
}

/// MODE <#channel> <modes> [arguments]: sets channel modes.
pub(crate) fn mode_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { mode(&Env::of(cx), cx.args).await })
}

/// MODE as MODECommand.cc:42-75: the mode string is passed through as given; GNUWorld's length notice does not stop
/// the command.
async fn mode(env: &Env<'_>, args: &[String]) -> Reply {
    let (Some(name), Some(modes)) = (args.first(), args.get(1)) else {
        return env.syntax();
    };
    let mut lines = Vec::new();
    if name_too_long(name) {
        lines.push(format!(
            "Channel can't be more than {CHANNEL_MAX} characters"
        ));
    }
    let Some(chan) = env.net.channels.get(&casefold(name)) else {
        lines.push(format!("Unable to find channel '{name}'"));
        return lines;
    };
    env.chan_log("MODE", args);
    if let Some(refusal) = env.nomode(name, CANT_CHANGE) {
        lines.extend(refusal);
        return lines;
    }
    // A NUL, CR or LF cannot come in an IRC line; one that reaches the module here is not passed on.
    if args[1..].iter().any(|a| a.contains(['\0', '\r', '\n'])) {
        lines.extend(env.syntax());
        return lines;
    }
    let action = mode_action(&chan.name, modes, args[2..].to_vec());
    if let Some(failed) = env.submit(&chan.name, action).await {
        lines.push(failed);
        return lines;
    }
    lines.push(format!("Set mode {} on {}", args[1..].join(" "), chan.name));
    lines
}

/// OP <#channel> <nick> [nick] ...: ops the named members.
pub(crate) fn op_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { op(&Env::of(cx), cx.args).await })
}

async fn op(env: &Env<'_>, args: &[String]) -> Reply {
    set_ops(env, args, true).await
}

/// DEOP <#channel> <nick> [nick] ...: deops the named members, never a `+k` one.
pub(crate) fn deop_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { deop(&Env::of(cx), cx.args).await })
}

async fn deop(env: &Env<'_>, args: &[String]) -> Reply {
    set_ops(env, args, false).await
}

/// The longest nick DEOP takes (DEOPCommand.cc:78).
const DEOP_NICK_MAX: usize = 64;

/// OP (`plus`, OPCommand.cc:42-98) or DEOP (DEOPCommand.cc:42-101): one mode change for every named nick on the
/// channel; unknown nicks and non-members are skipped, as are `+k` users when deopping.
async fn set_ops(env: &Env<'_>, args: &[String], plus: bool) -> Reply {
    let Some(name) = args.first() else {
        return env.syntax();
    };
    if name_too_long(name) {
        return vec![too_long()];
    }
    let Some(chan) = env.net.channels.get(&casefold(name)) else {
        return vec![format!("Unable to find channel {name}")];
    };
    let nomode = if plus {
        CANT_CHANGE
    } else {
        "Sorry, but you can not change modes in this channel"
    };
    if let Some(refusal) = env.nomode(name, nomode) {
        return refusal;
    }
    env.chan_log(if plus { "OP" } else { "DEOP" }, args);
    let mut sessions = Vec::new();
    let mut nicks = Vec::new();
    for nick in &args[1..] {
        if !plus && nick.len() > DEOP_NICK_MAX {
            return vec!["Nick can't be more than 64 characters".to_owned()];
        }
        let Some(t) = find_nick(env.net, nick) else {
            continue;
        };
        if !chan.members.contains_key(&t.session)
            || (!plus && t.service)
            || sessions.contains(&t.session)
        {
            continue;
        }
        sessions.push(t.session);
        nicks.push(t.nick);
    }
    if nicks.is_empty() {
        return vec![if plus {
            format!("I'm sorry, I couldn't find anyone to op in {name}!")
        } else {
            format!("I couldn't find anyone to deop in {name}!")
        }];
    }
    let sign = if plus { '+' } else { '-' };
    let modes = format!("{sign}{}", "o".repeat(nicks.len()));
    let listed = nicks.join(" ");
    if let Some(failed) = env
        .submit(&chan.name, mode_action(&chan.name, &modes, nicks))
        .await
    {
        return vec![failed];
    }
    let done = if plus { "Opped" } else { "Deopped" };
    vec![format!("{done} {listed} in {}", chan.name)]
}

/// MODERATE <#channel>: sets `+m` (MODERATECommand.cc:40-73).
pub(crate) fn moderate_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { moderate(&Env::of(cx), cx.args).await })
}

async fn moderate(env: &Env<'_>, args: &[String]) -> Reply {
    let Some(name) = args.first() else {
        return env.syntax();
    };
    if name_too_long(name) {
        return vec![too_long()];
    }
    let Some(chan) = env.net.channels.get(&casefold(name)) else {
        return vec![format!("Unable to find channel {name}")];
    };
    env.chan_log("MODERATE", args);
    if let Some(refusal) = env.nomode(name, CANT_CHANGE) {
        return refusal;
    }
    if chan.modes.moderated {
        return vec![format!("Channel {name} is already moderated")];
    }
    if let Some(failed) = env
        .submit(&chan.name, mode_action(&chan.name, "+m", vec![]))
        .await
    {
        return vec![failed];
    }
    vec![format!("Channel {} is now moderated", chan.name)]
}

/// UNMODERATE <#channel>: removes `+m` (UNMODERATECommand.cc:38-70; its length notice does not stop the command).
pub(crate) fn unmoderate_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { unmoderate(&Env::of(cx), cx.args).await })
}

async fn unmoderate(env: &Env<'_>, args: &[String]) -> Reply {
    let Some(name) = args.first() else {
        return env.syntax();
    };
    let mut lines = Vec::new();
    if name_too_long(name) {
        lines.push(too_long());
    }
    env.chan_log("UNMODERATE", args);
    if let Some(refusal) = env.nomode(name, CANT_CHANGE) {
        lines.extend(refusal);
        return lines;
    }
    let Some(chan) = env.net.channels.get(&casefold(name)) else {
        lines.push(format!("Unable to find channel {name}"));
        return lines;
    };
    if !chan.modes.moderated {
        lines.push(format!("Channel {name} is not moderated"));
        return lines;
    }
    if let Some(failed) = env
        .submit(&chan.name, mode_action(&chan.name, "-m", vec![]))
        .await
    {
        lines.push(failed);
        return lines;
    }
    lines.push(format!("Channel {} is no longer moderated", chan.name));
    lines
}

/// INVITE <#channel> [nick]: invites the sender, or `nick`, to the channel.
pub(crate) fn invite_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { invite(&Env::of(cx), cx.args).await })
}

/// INVITE as INVITECommand.cc:41-80: the channel is looked up as typed; the invite is to the name with a `#` added
/// when it has none.
async fn invite(env: &Env<'_>, args: &[String]) -> Reply {
    let Some(name) = args.first() else {
        return env.syntax();
    };
    if name_too_long(name) {
        return vec![too_long()];
    }
    env.chan_log("INVITE", args);
    let (target, nick) = match args.get(1) {
        Some(nick) => match find_nick(env.net, nick) {
            Some(t) => (t.session, t.nick),
            None => return vec![format!("I cant find '{nick}' anywhere")],
        },
        None => (env.sender, env.sender_nick.to_owned()),
    };
    if !env.net.channels.contains_key(&casefold(name)) {
        return vec![format!("Channel '{name}' does not exist!")];
    }
    let Some(chan) = env.net.channels.get(&casefold(&with_prefix(name))) else {
        return vec![format!("Channel '{name}' does not exist!")];
    };
    // An invite comes from a user: with the pseudo-user off the network there is no one to send it.
    let Some(me) = env.ctx.my_pseudo() else {
        return vec![NO_PSEUDO_INVITE.to_owned()];
    };
    let action = Action::Invite {
        source: Source::PseudoAct(me),
        channel: chan.name.clone(),
        target,
    };
    if let Some(failed) = env.submit(&chan.name, action).await {
        return vec![failed];
    }
    vec![format!("Invited {nick} to {}", chan.name)]
}

/// KICK <#channel> <nick> <reason>: kicks a member who is not `+k`.
pub(crate) fn kick_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { kick(&Env::of(cx), cx.args, cx.rest(2)).await })
}

/// KICK as KICKCommand.cc:41-100, `reason` being the rest of the line from the third argument on: the channel is
/// the name with a `#` added when it has none (its length notice does not stop the command); the NOMODE list is
/// searched for the name as typed.
async fn kick(env: &Env<'_>, args: &[String], reason: Option<&str>) -> Reply {
    let (Some(typed), Some(nick), Some(reason)) = (args.first(), args.get(1), reason) else {
        return env.syntax();
    };
    let name = with_prefix(typed);
    let mut lines = Vec::new();
    if name_too_long(&name) {
        lines.push(too_long());
    }
    env.chan_log("KICK", args);
    if let Some(refusal) = env.nomode(typed, "Sorry, you can't kick from  this channel") {
        lines.extend(refusal);
        return lines;
    }
    let Some(chan) = env.net.channels.get(&casefold(&name)) else {
        lines.push(format!("Unable to find channel: {name}"));
        return lines;
    };
    let Some(t) = find_nick(env.net, nick) else {
        lines.push(format!("Unable to find nick: {nick}"));
        return lines;
    };
    if !chan.members.contains_key(&t.session) {
        // GNUWorld names the channel as typed where the nick belongs.
        lines.push(format!(
            "User {typed} was not found on channel {}",
            chan.name
        ));
        return lines;
    }
    if t.service {
        lines.push(format!("Are you trying to get me in trouble with {nick}?"));
        return lines;
    }
    // On an oper channel the bot kicks, elsewhere the server, as in GNUWorld.
    let source = if env.is_oper_channel(&chan.name) {
        bot_source(env.ctx)
    } else {
        Source::Server
    };
    // KICKCommand.cc:91-97: the words from the third on, joined by single spaces.
    let _ = reason;
    let reason = args[2..].join(" ");
    let action = Action::Kick {
        source,
        channel: chan.name.clone(),
        target: t.session,
        reason: reason.clone(),
    };
    if let Some(failed) = env.submit(&chan.name, action).await {
        lines.push(failed);
        return lines;
    }
    lines.push(format!(
        "Kicking {} from channel {name} because {reason}",
        t.nick
    ));
    lines
}

/// TOPIC <#channel> [topic]: sets the topic as `(<nick>) <topic>`, or clears it.
pub(crate) fn topic_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { topic(&Env::of(cx), cx.args, cx.rest(1)).await })
}

/// Whether the channel name `name`, as given, is longer than GNUWorld takes (`channel::MaxName`).
fn name_too_long(name: &str) -> bool {
    name.len() > CHANNEL_MAX
}

/// GNUWorld's refusal of a channel name longer than [`CHANNEL_MAX`].
fn too_long() -> String {
    format!("Channel name can't be more than {CHANNEL_MAX} characters")
}

/// TOPIC as TOPICCommand.cc:40-75, `text` being the rest of the line from the second argument on; the channel is
/// looked up as typed.
async fn topic(env: &Env<'_>, args: &[String], text: Option<&str>) -> Reply {
    let Some(name) = args.first() else {
        return env.syntax();
    };
    if name_too_long(name) {
        return vec![too_long()];
    }
    env.chan_log("TOPIC", args);
    // TOPICCommand.cc:56-60: `(<nick>) ` and the words joined by single spaces.
    let topic = text.map_or_else(String::new, |_| {
        format!("({}) {}", env.sender_nick, args[1..].join(" "))
    });
    if topic.len() > MAX_TOPIC_LENGTH {
        return vec![format!("Topic cannot exceed {MAX_TOPIC_LENGTH} characters")];
    }
    let Some(chan) = env.net.channels.get(&casefold(name)) else {
        return vec![format!("Channel '{name}' does not exist!")];
    };
    let action = Action::Topic {
        source: Source::Server,
        channel: chan.name.clone(),
        text: topic,
    };
    if let Some(failed) = env.submit(&chan.name, action).await {
        return vec![failed];
    }
    vec![format!("Topic of {} changed", chan.name)]
}

/// REOP <#channel> <nick>: deops everyone, then ops `nick` (REOPCommand.cc:38-95).
pub(crate) fn reop_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { reop(&Env::of(cx), cx.args).await })
}

async fn reop(env: &Env<'_>, args: &[String]) -> Reply {
    let (Some(name), Some(nick)) = (args.first(), args.get(1)) else {
        return env.syntax();
    };
    if name_too_long(name) {
        return vec![too_long()];
    }
    let Some(chan) = env.net.channels.get(&casefold(name)) else {
        return vec![format!("Unable to find channel {name}")];
    };
    if env.is_oper_channel(name) {
        return vec!["You can't reop an oper channel.".to_owned()];
    }
    let Some(t) = find_nick(env.net, nick) else {
        return vec![format!("I can't find {nick} online")];
    };
    env.chan_log("REOP", args);
    if let Some(refusal) = env.nomode(name, CANT_CHANGE) {
        return refusal;
    }
    if !is_member(env.net, name, t.session) {
        return vec!["Sorry, but that user is not in the channel.".to_owned()];
    }
    let clear = Action::ClearMode {
        source: Source::Server,
        channel: chan.name.clone(),
        modes: "o".to_owned(),
    };
    if let Some(failed) = env.submit(&chan.name, clear).await {
        return vec![failed];
    }
    let op = Action::OpMode {
        source: Source::Server,
        channel: chan.name.clone(),
        modes: "+o".to_owned(),
        args: vec![t.nick.clone()],
    };
    if let Some(failed) = env.submit(&chan.name, op).await {
        return vec![failed];
    }
    vec![format!("Reopped {} in {}", t.nick, chan.name)]
}

/// CLEARCHAN <#channel> [modes|ALL|-d]: clears channel modes, or empties the channel (see the module documentation).
pub(crate) fn clearchan_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { clearchan(&Env::of(cx), cx.args).await })
}

/// CLEARCHAN as CLEARCHANCommand.cc:40-116.
async fn clearchan(env: &Env<'_>, args: &[String]) -> Reply {
    let Some(name) = args.first() else {
        return env.syntax();
    };
    if name_too_long(name) {
        return vec![format!(
            "Channel name can't be more than {CHANNEL_MAX} characters."
        )];
    }
    let Some(chan) = env.net.channels.get(&casefold(name)) else {
        return vec![format!("Unable to find channel {name}")];
    };
    if env.is_oper_channel(name) {
        return vec!["C'mon, you know you can't clear an oper channel.".to_owned()];
    }
    env.chan_log("CLEARCHAN", args);
    if let Some(refusal) = env.nomode(name, "Sorry, you can't change modes in this channel") {
        return refusal;
    }
    let modes = match args.get(1) {
        None => DEFAULT_CLEAR,
        Some(w) if w.eq_ignore_ascii_case("ALL") => ALL_CLEAR,
        Some(w) if w.eq_ignore_ascii_case("-d") => return desynch(env, chan).await,
        Some(w) => w.as_str(),
    };
    if let Some(refusal) = clear_refusal(env.ctx, modes) {
        return vec![refusal];
    }
    let clear = Action::ClearMode {
        source: Source::Server,
        channel: chan.name.clone(),
        modes: modes.to_owned(),
    };
    if let Some(failed) = env.submit(&chan.name, clear).await {
        return vec![failed];
    }
    vec![format!("Cleared modes {modes} in {}", chan.name)]
}

/// CLEARCHAN `-d` on `chan` (CLEARCHANCommand.cc:90-113): sets `+i`, tells every other `+k` member to leave with a
/// PRIVMSG `OPERPART <channel>` from the pseudo-user (GNUWorld's `bot->Message`), and kicks every member that is not
/// `+k`, paced; no mode is cleared.
async fn desynch(env: &Env<'_>, chan: &Channel) -> Reply {
    if let Some(failed) = env
        .submit(&chan.name, mode_action(&chan.name, "+i", vec![]))
        .await
    {
        return vec![failed];
    }
    let me = env.ctx.my_pseudo();
    let operpart = format!("OPERPART {}", chan.name);
    for session in chan.members.keys() {
        let service = env.net.users.get(session).is_some_and(|u| u.umodes.chserv);
        if service
            && Some(*session) != me
            && let Some(me) = me
            && let Err(e) =
                env.ctx
                    .privmsg(Source::Pseudo(me), MsgTarget::User(*session), &operpart)
        {
            let text = format!("OPERPART to a service on {} failed: {e}", chan.name);
            env.ctx.log_event(Level::WARN, None, &text);
        }
    }
    let kicks: Vec<Action> = chan
        .members
        .keys()
        .filter(|s| env.net.users.get(s).is_some_and(|u| !u.umodes.chserv))
        .map(|&target| Action::Kick {
            source: bot_source(env.ctx),
            channel: chan.name.clone(),
            target,
            reason: DESYNCH_REASON.to_owned(),
        })
        .collect();
    let count = kicks.len();
    if count > 0 {
        let settings = &env.store.settings;
        let queued = env.ctx.submit_paced(
            kicks,
            settings.gline_burst_count,
            settings.gline_burst_interval,
        );
        if let Err(e) = queued {
            return vec![format!(
                "Clearing {}: +i set, but the kicks could not be queued: {e}",
                chan.name
            )];
        }
    }
    vec![format!(
        "Clearing {}: +i set, {count} kicks queued",
        chan.name
    )]
}

/// Why CLEARCHAN may not clear `modes`, if it may not: a letter outside [`CLEAR_LETTERS`], or [`REGISTERED`] while
/// the module lacks `channel.register`.
fn clear_refusal(ctx: &Ctx, modes: &str) -> Option<String> {
    for c in modes.chars() {
        if c == REGISTERED {
            if !ctx.granted().contains(&Scope::ChannelRegister) {
                return Some(format!(
                    "CLEARCHAN can't clear mode {c} without the channel.register scope"
                ));
            }
        } else if !CLEAR_LETTERS.contains(c) {
            return Some(format!(
                "CLEARCHAN can't clear mode {c} (it clears {CLEAR_LETTERS})"
            ));
        }
    }
    None
}

/// NOMODE <ADD|REM> <#channel> [reason]: adds a channel to the NOMODE list, or removes it.
pub(crate) fn nomode_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { vec![nomode(cx).await] })
}

/// NOMODE as NOMODECommand.cc:38-100: the channel as typed.
async fn nomode(cx: &mut CommandCtx<'_>) -> String {
    let syntax = cx.usage();
    let (Some(op), Some(name)) = (cx.args.first(), cx.args.get(1)) else {
        return syntax;
    };
    if name_too_long(name) {
        return too_long();
    }
    cx.chan_log_command();
    let name = name.as_str();
    if op.eq_ignore_ascii_case("ADD") {
        if cx.rest(2).is_none() {
            return syntax;
        }
        if cx.store.nomode(name).is_some() {
            return format!("There is already a NOMODE entry for channel {name}");
        }
        // NOMODECommand.cc:68: the words from the reason on, joined by single spaces.
        let reason = cx.args[2..].join(" ");
        let by = cx.oper.account.clone();
        match cx.store.add_nomode(name, &reason, &by, now_ms()).await {
            Ok(_) => format!("NOMODE for {name} added successfully."),
            Err(e) => {
                log_failure(cx.ctx, name, &e);
                "Error while inserting the NOMODE entry into the database".to_owned()
            }
        }
    } else if op.eq_ignore_ascii_case("REM") {
        if cx.store.nomode(name).is_none() {
            return format!("There is no NOMODE entry for channel {name}");
        }
        match cx.store.remove_nomode(name).await {
            Ok(()) => format!("NOMODE for {name} removed successfully."),
            Err(e) => {
                log_failure(cx.ctx, name, &e);
                "Error while removing the NOMODE entry from the database".to_owned()
            }
        }
    } else {
        "NOMODE must get ADD/REM as first parameter".to_owned()
    }
}

/// Logs a failed NOMODE write for `name` to the module's log target.
fn log_failure(ctx: &Ctx, name: &str, e: &impl std::fmt::Display) {
    ctx.log_event(Level::WARN, None, &format!("NOMODE {name}: {e}"));
}

/// The nick to op when `session` joins `channel`: an IRC operator joining one of `oper_channels` without ops yet.
fn op_on_join(
    net: &State,
    oper_channels: &[String],
    channel: &str,
    session: SessionId,
) -> Option<String> {
    if !is_oper_channel(oper_channels, channel) {
        return None;
    }
    let user = net.users.get(&session)?;
    let member = net
        .channels
        .get(&casefold(channel))?
        .members
        .get(&session)?;
    if member.op {
        return None;
    }
    user.oper.is_some().then(|| user.nick.clone())
}

/// Handles `session` joining `channel`: ops it there when [`op_on_join`] says so. The outcome is not awaited; a
/// failure to submit is logged.
pub(crate) fn on_join(ctx: &Ctx, net: &State, config: &Config, channel: &str, session: SessionId) {
    let Some(nick) = op_on_join(net, &config.channels, channel, session) else {
        return;
    };
    let action = Action::Mode {
        source: bot_source(ctx),
        channel: channel.to_owned(),
        modes: "+o".to_owned(),
        args: vec![nick.clone()],
    };
    if let Err(e) = ctx.submit(action) {
        let text = format!("opping {nick} in oper channel {channel} failed: {e}");
        ctx.log_event(Level::WARN, None, &text);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
