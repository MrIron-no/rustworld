//! Command dispatch, as GNUWorld's `dronescan::OnPrivateMessage`.
//!
//! A PRIVMSG to the pseudo-user that starts with `\1` is a CTCP, answered for any client ([`ctcp`]). Any other is a
//! command when:
//!
//! - the sender is an IRC operator (anyone else is ignored silently, as in GNUWorld);
//! - the sender is a user: its services account names a row of the users table, and the account's ID is non-zero and
//!   the one stored with the row ([`Snapshot::user_of`](crate::store::Snapshot::user_of)). An IRC operator who is no
//!   user is logged ("not authenticated", under [`COMMAND_TARGET`]) and ignored. There is no other way in: no HELLO, no fake oper record;
//! - the first word names a command of [`COMMANDS`] (case-insensitive); an unknown word is ignored, as in GNUWorld.
//!
//! The first user comes from `bootstrap_user` (an account and its ID), added at load while the users table is empty
//! (see the crate docs).
//!
//! A command that is dispatched marks the user seen, is audited (`ctx.audit`) and logged under [`COMMAND_TARGET`],
//! then checks the user's level: below the command's, it is refused silently as in GNUWorld (REHASH answers "Access
//! denied."). Replies are PRIVMSGs from the pseudo-user (GNUWorld's `Reply` sends `Message`), split to fit.

mod channels;
pub mod ctcp;
mod drone;
mod help;
mod info;
mod list;
pub mod spam;
mod users;

use rustworld_core::{AuditRecord, BoxFuture, Ctx};
use rustworld_mesh::{InboundMessage, InboundTarget, MsgKind, MsgTarget, Source, State};
use rustworld_util::command::Tokens;
use rustworld_util::irc::nick_user_host;
use rustworld_util::text::split_lines;
use rustworld_util::time::{format_time, now_unix_ms};
use tracing::Level;

use crate::config::Config;
use crate::drone::Detector;
use crate::flood::Floods;
use crate::spam::Spam;
use crate::spam::wire::Clock;
use crate::spy::Spies;
use crate::store::{Store, UserRecord};
use crate::{Dronescan, RunState};

pub(crate) use crate::cnum::atoi;

pub use list::LIST_SUBCOMMANDS;

/// The log sub-target of the commands given and of the operators refused for want of a user, kept out of the console
/// channel ([`crate::console::EXCLUDED`]).
pub const COMMAND_TARGET: &str = "command";

/// Reply lines, sent in order.
pub type Reply = Vec<String>;

/// A command handler: runs the command and returns its reply lines.
pub type Handler = for<'a, 'c> fn(&'a mut CommandCtx<'c>) -> BoxFuture<'a, Reply>;

/// GNUWorld's access levels (`levels.h`).
pub mod level {
    /// Any user: GNUWorld checks no level for CHECK and LIST, nor for its unlisted INVITE, INFO, RESET, SET and STATS
    /// (only that the sender is an IRC operator who is a user). SPAM checks each verb's level itself.
    pub const ANY: i32 = 0;
    /// ACCESS, STATUS, LASTCOM (the SPAM reads check theirs in the command).
    pub const READ: i32 = 300;
    /// ADDUSER, MODUSER, REMUSER, ADD/REMEXCEPTIONALCHANNEL, REHASH (GNUWorld's `reload`).
    pub const WRITE: i32 = 750;
    /// The level `bootstrap_user` is added at.
    pub const ADMIN: i32 = 1000;
}

/// A command: its name, the level it needs, its syntax and its handler.
pub struct CommandInfo {
    /// The name, upper case.
    pub name: &'static str,
    /// The lowest level that runs it.
    pub level: i32,
    /// The reply to a user below `level`; `None` (GNUWorld's usual) refuses silently.
    pub denied: Option<&'static str>,
    /// The syntax after the name (GNUWorld's `help` string).
    pub syntax: fn() -> String,
    /// What it does, for HELP (GNUWorld's `getCommandDescription`); empty for none.
    pub description: &'static str,
    /// What runs it.
    pub handler: Handler,
}

impl CommandInfo {
    /// GNUWorld's `Usage` (`dronescan.cc` 4513-4515, `getInfo`): `SYNTAX: <name> <syntax>`, the space kept when the
    /// syntax is empty (`SYNTAX: STATUS `).
    pub fn usage(&self) -> String {
        format!("SYNTAX: {} {}", self.name, (self.syntax)())
    }
}

/// Every command, by name.
pub static COMMANDS: &[CommandInfo] = &[
    CommandInfo {
        name: "ACCESS",
        level: level::READ,
        denied: None,
        syntax: || "() (<user>)".to_owned(),
        description: "View access level of yourself or another user",
        handler: users::access_command,
    },
    CommandInfo {
        name: "ADDEXCEPTIONALCHANNEL",
        level: level::WRITE,
        denied: None,
        syntax: || "<channel name>".to_owned(),
        description: "Exempt a channel from drone detection",
        handler: channels::addexceptionalchannel_command,
    },
    CommandInfo {
        name: "ADDUSER",
        level: level::WRITE,
        denied: None,
        syntax: || "<user> <access>".to_owned(),
        description: "Add a new user with a given access level",
        handler: users::adduser_command,
    },
    CommandInfo {
        name: "CHECK",
        level: level::ANY,
        denied: None,
        syntax: || "(<#channel>) (<user>)".to_owned(),
        description: "Check a channel or user against active tests",
        handler: drone::check_command,
    },
    CommandInfo {
        name: "HELP",
        level: 0,
        denied: None,
        syntax: || "(<command>)".to_owned(),
        description: "Show help for all or a specific command",
        handler: help::help_command,
    },
    CommandInfo {
        name: "INFO",
        level: level::ANY,
        denied: None,
        syntax: || "<user>".to_owned(),
        description: "Show whether a user is normal or abnormal",
        handler: drone::info_command,
    },
    CommandInfo {
        name: "INVITE",
        level: level::ANY,
        denied: None,
        syntax: String::new,
        description: "Invite yourself to the console channel",
        handler: info::invite_command,
    },
    CommandInfo {
        name: "LASTCOM",
        level: level::READ,
        denied: None,
        syntax: || "(<count>) (<days>)".to_owned(),
        description: "",
        handler: info::lastcom_command,
    },
    CommandInfo {
        name: "LIST",
        level: level::ANY,
        denied: None,
        syntax: || list::SYNTAX.to_owned(),
        description: list::DESCRIPTION,
        handler: list::list_command,
    },
    CommandInfo {
        name: "MODUSER",
        level: level::WRITE,
        denied: None,
        syntax: || "(ACCESS) <user> <level>".to_owned(),
        description: "Modify a user attribute (e.g. access level)",
        handler: users::moduser_command,
    },
    CommandInfo {
        name: "REHASH",
        level: level::WRITE,
        denied: Some("Access denied."),
        syntax: String::new,
        description: "",
        handler: info::rehash_command,
    },
    CommandInfo {
        name: "REMEXCEPTIONALCHANNEL",
        level: level::WRITE,
        denied: None,
        syntax: || "<channel name>".to_owned(),
        description: "Remove a channel from the exemption list",
        handler: channels::remexceptionalchannel_command,
    },
    CommandInfo {
        name: "REMUSER",
        level: level::WRITE,
        denied: None,
        syntax: || "<user>".to_owned(),
        description: "Remove a user from the system",
        handler: users::remuser_command,
    },
    CommandInfo {
        name: "RESET",
        level: level::ANY,
        denied: None,
        syntax: String::new,
        description: "Score every user again and check every channel",
        handler: drone::reset_command,
    },
    CommandInfo {
        name: "SET",
        level: level::ANY,
        denied: None,
        syntax: || "<CC|CM|NM|GL|REALCUTOFF|MAXCHANS|CHANNELRANGE> <value>".to_owned(),
        description: "Change a drone detection setting, or turn join-flood G-lines on or off",
        handler: drone::set_command,
    },
    CommandInfo {
        name: "SPAM",
        level: level::ANY,
        denied: None,
        syntax: || spam::SYNTAX.to_owned(),
        description: spam::DESCRIPTION,
        handler: spam::spam_command,
    },
    CommandInfo {
        name: "STATS",
        level: level::ANY,
        denied: None,
        syntax: String::new,
        description: "Show the drone detection settings and counters",
        handler: drone::stats_command,
    },
    CommandInfo {
        name: "STATUS",
        level: level::READ,
        denied: None,
        syntax: String::new,
        description: "Show dronescan uptime, test states, and queue sizes",
        handler: info::status_command,
    },
];

/// The command named `word`, in any case.
pub fn lookup(word: &str) -> Option<&'static CommandInfo> {
    COMMANDS.iter().find(|c| c.name.eq_ignore_ascii_case(word))
}

/// Everything a handler sees.
pub struct CommandCtx<'c> {
    /// The module context.
    pub ctx: &'c Ctx,
    /// The message that carried the command.
    pub msg: &'c InboundMessage,
    /// The network state the message came with.
    pub net: &'c State,
    /// The module's config.
    pub config: &'c Config,
    /// The tables and their cache.
    pub store: &'c mut Store,
    /// The user running the command.
    pub user: &'c UserRecord,
    /// The command being run.
    pub command: &'static CommandInfo,
    /// The words after the command word.
    pub args: &'c [String],
    /// When the module started (unix ms).
    pub started_ms: u64,
    /// The network state the module is in.
    pub state: RunState,
    /// Drone detection.
    pub drone: &'c mut Detector,
    /// Join and nick floods and the G-line queue.
    pub floods: &'c mut Floods,
    /// The spam engine.
    pub spam: &'c mut Spam,
    /// The spy clients.
    pub spies: &'c mut Spies,
    /// The module's clock (the spam engine's).
    pub clock: Clock,
    /// Whether the next `Ready` resolves the pending imported users (REHASH sets it while the network is not up).
    pub pending_users_due: &'c mut bool,
    /// The resolution of the pending imported users.
    pub(crate) pending: &'c mut crate::pending::Resolver,
}

impl CommandCtx<'_> {
    /// The running command's usage reply.
    pub fn usage(&self) -> Reply {
        vec![self.command.usage()]
    }

    /// The sender as `nick!ident@host` (GNUWorld's `getRealNickUserHost`), or its nick when the state lacks it.
    pub fn sender(&self) -> String {
        sender_mask(self.net, self.msg)
    }
}

/// The sender of `msg` as `nick!ident@host`, or its nick.
fn sender_mask(net: &State, msg: &InboundMessage) -> String {
    net.users.get(&msg.from).map_or_else(
        || msg.from_nick.clone(),
        |u| nick_user_host(&u.nick, &u.ident, &u.host),
    )
}

/// The current time in unix ms.
pub(crate) fn now_ms() -> i64 {
    i64::try_from(now_unix_ms()).unwrap_or(i64::MAX)
}

/// GNUWorld's `prettyTime`: `YYYY-MM-DD HH:MM:SS` (UTC) for unix ms.
pub(crate) fn pretty_time(unix_ms: i64) -> String {
    let full = format_time(u64::try_from(unix_ms).unwrap_or(0));
    full.trim_end_matches(" UTC").to_owned()
}

/// Handles a message to the module (see the module documentation).
pub async fn dispatch(module: &mut Dronescan, ctx: &Ctx, msg: &InboundMessage, net: &State) {
    // A CTCP goes to GNUWorld's OnCTCP, answered for anyone (msg_P.cc 229, dronescan.cc 425-446).
    if msg.kind == MsgKind::Privmsg
        && matches!(msg.target, InboundTarget::Pseudo(_))
        && msg.text.starts_with('\u{1}')
    {
        ctcp::answer(ctx, msg);
        return;
    }
    let Dronescan {
        config,
        store,
        started_ms,
        state,
        drone,
        floods,
        spam,
        spam_clock,
        spies,
        pending_users_due,
        pending,
        ..
    } = module;
    let Some(store) = store.as_mut() else {
        return;
    };
    if msg.kind != MsgKind::Privmsg
        || !matches!(msg.target, InboundTarget::Pseudo(_))
        || msg.text.starts_with('\u{1}')
    {
        return;
    }
    let Some(client) = net.users.get(&msg.from) else {
        return;
    };
    if client.oper.is_none() {
        return;
    }
    let tokens = Tokens::new(&msg.text);
    let Some(word) = tokens.upper(0) else {
        return;
    };
    let now = now_ms();
    let user = match store.snapshot().user_of(client).cloned() {
        Some(user) => user,
        None => {
            let text = format!(
                "Oper {} is not authenticated for using command {word}",
                client.nick
            );
            // GNUWorld's error log, not its console (dronescan.cc 616-620).
            ctx.log_event(Level::INFO, Some(COMMAND_TARGET), &text);
            return;
        }
    };
    if let Err(e) = store.touch_user(&user.account, now).await {
        let text = format!("recording that {} was seen failed: {e}", user.account);
        crate::console::log_only(ctx, Level::WARN, &text);
    }
    let user = store
        .snapshot()
        .user(&user.account)
        .cloned()
        .unwrap_or(user);
    let Some(command) = lookup(&word) else {
        crate::metrics::command(ctx, "unknown", "refused");
        return;
    };
    let args: Vec<String> = (1..tokens.len())
        .filter_map(|i| tokens.get(i).map(str::to_owned))
        .collect();
    record(ctx, msg, net, &user, command, &args);
    if user.access < command.level {
        crate::metrics::command(ctx, command.name, "refused");
        if let Some(text) = command.denied {
            send_lines(ctx, msg, vec![text.to_owned()]);
        }
        return;
    }
    let mut cx = CommandCtx {
        ctx,
        msg,
        net,
        config,
        store,
        user: &user,
        command,
        args: &args,
        started_ms: *started_ms,
        state: *state,
        drone,
        floods,
        spam,
        spies,
        clock: *spam_clock,
        pending_users_due,
        pending,
    };
    let lines = (command.handler)(&mut cx).await;
    crate::metrics::command(ctx, command.name, "ok");
    send_lines(ctx, msg, lines);
}

/// Writes the audit record of a dispatched command and logs it to the module's log target.
fn record(
    ctx: &Ctx,
    msg: &InboundMessage,
    net: &State,
    user: &UserRecord,
    command: &CommandInfo,
    args: &[String],
) {
    let nick = net
        .users
        .get(&msg.from)
        .map_or(msg.from_nick.as_str(), |u| u.nick.as_str());
    let args = args.join(" ");
    let line = format!("{} ({nick}) {} {args}", user.account, command.name);
    ctx.log_event(Level::INFO, Some(COMMAND_TARGET), line.trim_end());
    ctx.audit(AuditRecord {
        actor_account: Some(user.account.clone()),
        actor: sender_mask(net, msg),
        command: command.name.to_owned(),
        args,
        outcome: None,
    });
}

/// Sends `lines` to the sender of `msg` as PRIVMSGs from the pseudo-user it wrote to, split to fit.
pub fn send_lines(ctx: &Ctx, msg: &InboundMessage, lines: Reply) {
    let source = match &msg.target {
        InboundTarget::Pseudo(s) if !msg.secure => Source::Pseudo(*s),
        _ => Source::Server,
    };
    for line in split_lines(lines) {
        if let Err(e) = ctx.privmsg(source.clone(), MsgTarget::User(msg.from), &line) {
            let text = format!("reply to {} failed: {e}", msg.from_nick);
            crate::console::log_only(ctx, Level::WARN, &text);
            return;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests;
