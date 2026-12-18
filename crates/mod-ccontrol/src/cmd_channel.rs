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
//! Channels and nicks are looked up, casefolded, in the network state the command arrived with. Every command takes
//! a channel name with or without its leading `#`: `chan` means `#chan`. GNUWorld does this for INVITE, KICK and
//! TOPIC only; here every channel command (NOMODE included) follows the one rule.
//!
//! The replies and checks are GNUWorld's. A channel on the NOMODE list refuses MODE, OP, DEOP, MODERATE, UNMODERATE,
//! KICK, REOP and CLEARCHAN; INVITE and TOPIC still work there. Users with user mode `+k` (network services) are left
//! alone: MODE refuses a `-o` of one, DEOP skips them, KICK refuses them and CLEARCHAN `-d` does not kick them. MODE
//! checks its mode string before sending it (see [`rustworld_mesh::modes`]) and answers a malformed one with its
//! usage line.
//!
//! # CLEARCHAN
//!
//! Without a mode argument CLEARCHAN clears `obklimrDZ`; `ALL` clears `obklimnsptrDCcuMZ`; any other word is the
//! letters to clear, each of which must be one ircu3's CLEARMODE clears ([`CLEAR_LETTERS`]); `R` (registered) is
//! accepted too, but only when the module holds `channel.register`. `-d` ("desynch clearing") clears no mode, as in
//! GNUWorld: it sets `+i` so nobody can come back in and kicks every member that is not `+k`, paced at
//! `gline_burst_count` kicks per `gline_burst_interval`; the reply comes once the kicks are queued.
//!
//! # Oper channels
//!
//! As in GNUWorld, an IRC operator joining one of the oper channels (`channels`) is opped there, whatever its
//! services account: this branch ignores ccontrol's oper records, suspensions included. A member who already has ops
//! (such as the user who created the channel) gets no second `+o`. An oper's `auto_op` flag plays no part here: in
//! GNUWorld it makes the oper an IRC operator on recognition, which needs a network service act not available yet.

use std::time::Duration;

use rustworld_core::{BoxFuture, Ctx, Scope};
use rustworld_mesh::modes::{self, ModeItem};
use rustworld_mesh::{Action, Channel, Outcome, SessionId, Source, State};
use rustworld_util::irc::{casefold, casefold_eq, valid_channel};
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

async fn mode(env: &Env<'_>, args: &[String]) -> Reply {
    let (Some(name), Some(modes)) = (args.first(), args.get(1)) else {
        return env.syntax();
    };
    if name_too_long(name) {
        return vec![format!(
            "Channel can't be more than {CHANNEL_MAX} characters"
        )];
    }
    let name = with_prefix(name);
    let Some(chan) = env.net.channels.get(&casefold(&name)) else {
        return vec![format!("Unable to find channel '{name}'")];
    };
    if let Some(refusal) = env.nomode(&name, CANT_CHANGE) {
        return refusal;
    }
    let Ok(items) = modes::parse_channel_modes(modes, &args[2..]) else {
        return env.syntax();
    };
    // As DEOP, never take ops from a service; GNUWorld's reply is KICK's.
    for item in &items {
        if let ModeItem {
            on: false,
            letter: 'o',
            arg: Some(nick),
        } = item
            && find_nick(env.net, nick).is_some_and(|t| t.service)
        {
            return vec![format!("Are you trying to get me in trouble with {nick}?")];
        }
    }
    let action = mode_action(&chan.name, modes, args[2..].to_vec());
    if let Some(failed) = env.submit(&chan.name, action).await {
        return vec![failed];
    }
    vec![format!("Set mode {} on {}", args[1..].join(" "), chan.name)]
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

/// OP (`plus`) or DEOP: one mode change for every named nick on the channel; unknown nicks and non-members are
/// skipped, as are `+k` users when deopping.
async fn set_ops(env: &Env<'_>, args: &[String], plus: bool) -> Reply {
    let Some(name) = args.first() else {
        return env.syntax();
    };
    if name_too_long(name) {
        return vec![too_long()];
    }
    let name = &with_prefix(name);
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
    let mut sessions = Vec::new();
    let mut nicks = Vec::new();
    for nick in &args[1..] {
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

/// MODERATE <#channel>: sets `+m`.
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
    let name = &with_prefix(name);
    let Some(chan) = env.net.channels.get(&casefold(name)) else {
        return vec![format!("Unable to find channel {name}")];
    };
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

/// UNMODERATE <#channel>: removes `+m`.
pub(crate) fn unmoderate_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { unmoderate(&Env::of(cx), cx.args).await })
}

async fn unmoderate(env: &Env<'_>, args: &[String]) -> Reply {
    let Some(name) = args.first() else {
        return env.syntax();
    };
    if name_too_long(name) {
        return vec![too_long()];
    }
    let name = &with_prefix(name);
    if let Some(refusal) = env.nomode(name, CANT_CHANGE) {
        return refusal;
    }
    let Some(chan) = env.net.channels.get(&casefold(name)) else {
        return vec![format!("Unable to find channel {name}")];
    };
    if !chan.modes.moderated {
        return vec![format!("Channel {name} is not moderated")];
    }
    if let Some(failed) = env
        .submit(&chan.name, mode_action(&chan.name, "-m", vec![]))
        .await
    {
        return vec![failed];
    }
    vec![format!("Channel {} is no longer moderated", chan.name)]
}

/// INVITE <#channel> [nick]: invites the sender, or `nick`, to the channel.
pub(crate) fn invite_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { invite(&Env::of(cx), cx.args).await })
}

async fn invite(env: &Env<'_>, args: &[String]) -> Reply {
    let Some(name) = args.first() else {
        return env.syntax();
    };
    if name_too_long(name) {
        return vec![too_long()];
    }
    let (target, nick) = match args.get(1) {
        Some(nick) => match find_nick(env.net, nick) {
            Some(t) => (t.session, t.nick),
            None => return vec![format!("I cant find '{nick}' anywhere")],
        },
        None => (env.sender, env.sender_nick.to_owned()),
    };
    let name = with_prefix(name);
    let Some(chan) = env.net.channels.get(&casefold(&name)) else {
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

/// KICK, `reason` being the rest of the line from the third argument on.
async fn kick(env: &Env<'_>, args: &[String], reason: Option<&str>) -> Reply {
    let (Some(name), Some(nick), Some(reason)) = (args.first(), args.get(1), reason) else {
        return env.syntax();
    };
    // Counted with the `#` added, as GNUWorld does.
    let name = with_prefix(name);
    if name_too_long(&name) {
        return vec![too_long()];
    }
    if let Some(refusal) = env.nomode(&name, "Sorry, you can't kick from this channel") {
        return refusal;
    }
    let Some(chan) = env.net.channels.get(&casefold(&name)) else {
        return vec![format!("Unable to find channel: {name}")];
    };
    let Some(t) = find_nick(env.net, nick) else {
        return vec![format!("Unable to find nick: {nick}")];
    };
    if !chan.members.contains_key(&t.session) {
        return vec![format!(
            "User {nick} was not found on channel {}",
            chan.name
        )];
    }
    if t.service {
        return vec![format!("Are you trying to get me in trouble with {nick}?")];
    }
    // On an oper channel the bot kicks, elsewhere the server, as in GNUWorld.
    let source = if env.is_oper_channel(&chan.name) {
        bot_source(env.ctx)
    } else {
        Source::Server
    };
    let action = Action::Kick {
        source,
        channel: chan.name.clone(),
        target: t.session,
        reason: reason.to_owned(),
    };
    if let Some(failed) = env.submit(&chan.name, action).await {
        return vec![failed];
    }
    vec![format!(
        "Kicking {} from channel {name} because {reason}",
        t.nick
    )]
}

/// TOPIC <#channel> [topic]: sets the topic as `(<nick>) <topic>`, or clears it.
pub(crate) fn topic_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    Box::pin(async move { topic(&Env::of(cx), cx.args, cx.rest(1)).await })
}

/// Whether the channel name `name`, as given, is longer than the network takes (ircu's `CHANNELLEN`).
fn name_too_long(name: &str) -> bool {
    name.chars().count() > CHANNEL_MAX
}

/// GNUWorld's refusal of a channel name longer than [`CHANNEL_MAX`].
fn too_long() -> String {
    format!("Channel name can't be more than {CHANNEL_MAX} characters")
}

/// TOPIC, `text` being the rest of the line from the second argument on.
async fn topic(env: &Env<'_>, args: &[String], text: Option<&str>) -> Reply {
    let Some(name) = args.first() else {
        return env.syntax();
    };
    if name_too_long(name) {
        return vec![too_long()];
    }
    let topic = text.map_or_else(String::new, |t| format!("({}) {t}", env.sender_nick));
    if topic.len() > MAX_TOPIC_LENGTH {
        return vec![format!("Topic cannot exceed {MAX_TOPIC_LENGTH} characters")];
    }
    let name = with_prefix(name);
    let Some(chan) = env.net.channels.get(&casefold(&name)) else {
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

/// REOP <#channel> <nick>: deops everyone, then ops `nick`.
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
    let name = &with_prefix(name);
    let Some(chan) = env.net.channels.get(&casefold(name)) else {
        return vec![format!("Unable to find channel {name}")];
    };
    if env.is_oper_channel(name) {
        return vec!["You can't reop an oper channel.".to_owned()];
    }
    let Some(t) = find_nick(env.net, nick) else {
        return vec![format!("I can't find {nick} online")];
    };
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

async fn clearchan(env: &Env<'_>, args: &[String]) -> Reply {
    let Some(name) = args.first() else {
        return env.syntax();
    };
    if name_too_long(name) {
        return vec![format!(
            "Channel name can't be more than {CHANNEL_MAX} characters."
        )];
    }
    let name = &with_prefix(name);
    let Some(chan) = env.net.channels.get(&casefold(name)) else {
        return vec![format!("Unable to find channel {name}")];
    };
    if env.is_oper_channel(name) {
        return vec!["C'mon, you know you can't clear an oper channel.".to_owned()];
    }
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

/// CLEARCHAN `-d` on `chan`: sets `+i` and kicks every member that is not `+k`, paced; no mode is cleared.
async fn desynch(env: &Env<'_>, chan: &Channel) -> Reply {
    if let Some(failed) = env
        .submit(&chan.name, mode_action(&chan.name, "+i", vec![]))
        .await
    {
        return vec![failed];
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

async fn nomode(cx: &mut CommandCtx<'_>) -> String {
    let syntax = cx.usage();
    let (Some(op), Some(name)) = (cx.args.first(), cx.args.get(1)) else {
        return syntax;
    };
    if name_too_long(name) {
        return too_long();
    }
    let name = &with_prefix(name);
    if op.eq_ignore_ascii_case("ADD") {
        let Some(reason) = cx.rest(2) else {
            return syntax;
        };
        if !valid_channel(name) {
            return format!("Invalid channel name {name}");
        }
        if cx.store.nomode(name).is_some() {
            return format!("There is already a NOMODE entry for channel {name}");
        }
        let reason = reason.to_owned();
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
