//! Command dispatch: every private message to the pseudo-user passes the [`Gate`](crate::access::Gate), and a command
//! that passes is audited (GNUWorld's command log) and run by its [`Handler`], which logs GNUWorld's own msgchan lines
//! for the command ([`CommandCtx::chan_log`]).
//!
//! Replies go to the sender one line at a time, as NOTICEs when the oper's `use_notice` flag is set and as PRIVMSGs
//! otherwise; over-long lines are split. Every command of [`COMMANDS`] has a handler in the [`registry`].

use std::collections::BTreeMap;

use rustworld_core::{AuditRecord, BoxFuture, Ctx};
use rustworld_mesh::{Action, InboundMessage, InboundTarget, MsgTarget, Source, State, User};
use rustworld_util::command::Tokens;
use rustworld_util::text::split_lines;
use rustworld_util::time::now_unix_ms;
use tracing::Level;

use crate::CControl;
use crate::access::{
    COMMANDS, CommandInfo, GateResult, command_info, current_name, has_right, resolve_for_message,
    usage,
};
use crate::checks::SharedChecks;
use crate::cmd_changline::{self, ChannelGlineExceptions, PendingGlines};
use crate::cmd_channel;
use crate::cmd_commands;
use crate::cmd_gline;
use crate::cmd_info::{self, InfoState};
use crate::cmd_jupe;
use crate::cmd_limits;
use crate::cmd_misc;
use crate::cmd_opers;
use crate::config::Config;
use crate::flood::Flood;
use crate::gline::OperIps;
use crate::gline_ops::{GlineOp, GlineOps, OpResult};
use crate::help;
use crate::servers;
use crate::store::{Identity, Oper, Store};

/// Reply lines, sent in order.
pub type Reply = Vec<String>;

/// A command handler: runs the command and returns its reply lines.
pub type Handler = for<'a, 'c> fn(&'a mut CommandCtx<'c>) -> BoxFuture<'a, Reply>;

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
    /// The registration-check path, which holds the connection-limit engine.
    pub limits: &'c SharedChecks,
    /// The oper running the command.
    pub oper: &'c Oper,
    /// The addresses IRC operators opered from.
    pub oper_ips: &'c OperIps,
    /// The command being run.
    pub command: &'static CommandInfo,
    /// What the information commands keep between messages.
    pub(crate) info: &'c InfoState,
    /// The flood points and ignores.
    pub(crate) flood: &'c mut Flood,
    /// The channel G-lines stopped by an operator's address, which a second try may force.
    pub(crate) changline_exceptions: &'c mut ChannelGlineExceptions,
    /// G-lines sent and waiting for the network's answer before they are stored.
    pub(crate) pending_glines: &'c mut PendingGlines,
    /// G-lines set and removed by commands, waiting for the network's answer.
    pub(crate) gline_ops: &'c mut GlineOps,
    /// The words after the command word.
    pub args: &'c [String],
    /// The whole command line, for free-text arguments.
    line: Tokens<'c>,
}

impl CommandCtx<'_> {
    /// The rest of the command line from argument `i` on (0 is the first word after the command), with its inner
    /// spacing kept; `None` past the last argument. Suits a free-text last argument such as a reason.
    pub fn rest(&self, i: usize) -> Option<&str> {
        self.line.rest(i + 1)
    }

    /// Logs `text` to the msgchan (and so to the opers with `get_logs`), as GNUWorld's `MsgChanLog`
    /// (ccontrol.cc:2639-2666).
    pub fn chan_log(&self, text: &str) {
        chan_log(self.ctx, text);
    }

    /// Logs GNUWorld's usual first msgchan line of a command, `<NAME> <arguments>` (`"NAME %s",
    /// st.assemble(1)`): the canonical name and the arguments joined by single spaces.
    pub fn chan_log_command(&self) {
        self.chan_log(&format!("{} {}", self.command.name, self.args.join(" ")));
    }

    /// The usage reply of the running command, under the name it answers to (see [`usage`]).
    pub fn usage(&self) -> String {
        usage(self.command, self.store.snapshot())
    }

    /// Sends the G-line actions `ops` without waiting and, once the network has answered them all, replies to the oper
    /// with what `reply` makes of the results (in the order of `ops`). Returns the lines to send now: none.
    pub(crate) fn defer(
        &mut self,
        ops: Vec<(Action, GlineOp)>,
        reply: impl FnOnce(&Ctx, Vec<OpResult>) -> Reply + Send + 'static,
    ) -> Reply {
        let msg = self.msg.clone();
        let notice = self.oper.use_notice;
        let kind = crate::metrics::gline_kind(self.command.name);
        let finish = move |ctx: &Ctx, results: Vec<OpResult>| {
            if kind.is_some() {
                crate::metrics::op_results(ctx, kind, &results);
            }
            send_lines(ctx, &msg, notice, reply(ctx, results));
        };
        let sender = self.msg.from;
        self.gline_ops
            .start(self.ctx, ops, Box::new(finish), Some(sender));
        Vec::new()
    }
}

/// The handler of every command in [`COMMANDS`], by canonical name.
pub fn registry() -> BTreeMap<&'static str, Handler> {
    let mut handlers: BTreeMap<&'static str, Handler> = BTreeMap::new();
    handlers.insert("HELP", help_command);
    handlers.insert("COMMANDS", cmd_commands::commands_command);
    handlers.insert("ADDUSER", cmd_opers::adduser_command);
    handlers.insert("REMUSER", cmd_opers::remuser_command);
    handlers.insert("MODUSER", cmd_opers::moduser_command);
    handlers.insert("ADDCOMMAND", cmd_opers::addcommand_command);
    handlers.insert("REMCOMMAND", cmd_opers::remcommand_command);
    handlers.insert("SUSPEND", cmd_opers::suspend_command);
    handlers.insert("UNSUSPEND", cmd_opers::unsuspend_command);
    handlers.insert("LISTUSERS", cmd_opers::listusers_command);
    handlers.insert("GLINE", cmd_gline::gline_command);
    handlers.insert("FORCEGLINE", cmd_gline::forcegline_command);
    handlers.insert("SGLINE", cmd_gline::sgline_command);
    handlers.insert("REMGLINE", cmd_gline::remgline_command);
    handlers.insert("REMSGLINE", cmd_gline::remsgline_command);
    handlers.insert("SCANGLINE", cmd_gline::scangline_command);
    handlers.insert("GCHAN", cmd_gline::gchan_command);
    handlers.insert("REMGCHAN", cmd_gline::remgchan_command);
    handlers.insert("SCHANGLINE", cmd_changline::schangline_command);
    handlers.insert("FORCECHANGLINE", cmd_changline::forcechangline_command);
    handlers.insert("MODE", cmd_channel::mode_command);
    handlers.insert("OP", cmd_channel::op_command);
    handlers.insert("DEOP", cmd_channel::deop_command);
    handlers.insert("MODERATE", cmd_channel::moderate_command);
    handlers.insert("UNMODERATE", cmd_channel::unmoderate_command);
    handlers.insert("INVITE", cmd_channel::invite_command);
    handlers.insert("KICK", cmd_channel::kick_command);
    handlers.insert("TOPIC", cmd_channel::topic_command);
    handlers.insert("REOP", cmd_channel::reop_command);
    handlers.insert("CLEARCHAN", cmd_channel::clearchan_command);
    handlers.insert("NOMODE", cmd_channel::nomode_command);
    handlers.insert("WHOIS", cmd_info::whois_command);
    handlers.insert("USERINFO", cmd_info::userinfo_command);
    handlers.insert("SCAN", cmd_info::scan_command);
    handlers.insert("CHANINFO", cmd_info::chaninfo_command);
    handlers.insert("LIST", cmd_info::list_command);
    handlers.insert("TRANSLATE", cmd_info::translate_command);
    handlers.insert("MAXUSERS", cmd_info::maxusers_command);
    handlers.insert("STATUS", cmd_info::status_command);
    handlers.insert("LASTCOM", cmd_info::lastcom_command);
    handlers.insert("LASTCOMM", cmd_info::lastcom_command);
    handlers.insert("ADDSERVER", servers::addserver_command);
    handlers.insert("REMSERVER", servers::remserver_command);
    handlers.insert("LEARNNET", servers::learnnet_command);
    handlers.insert("CHECKNET", servers::checknet_command);
    handlers.insert("SAY", cmd_misc::say_command);
    handlers.insert("DO", cmd_misc::do_command);
    handlers.insert("ANNOUNCE", cmd_misc::announce_command);
    handlers.insert("SHUTDOWN", cmd_misc::shutdown_command);
    handlers.insert("LISTIGNORES", cmd_misc::listignores_command);
    handlers.insert("REMIGNORE", cmd_misc::remignore_command);
    handlers.insert("LIMITS", cmd_limits::limits_command);
    handlers.insert("CONFIG", cmd_limits::config_command);
    handlers.insert("JUPE", cmd_jupe::jupe_command);
    handlers.insert("UNJUPE", cmd_jupe::unjupe_command);
    handlers
}

/// The handler of `command` in `handlers`, a [`registry`]. The registry has a handler for every command of
/// [`COMMANDS`] and the gate only runs commands of [`COMMANDS`], so this is `None` only if the two fell out of step.
fn handler_of(
    handlers: &BTreeMap<&'static str, Handler>,
    command: &CommandInfo,
) -> Option<Handler> {
    handlers.get(command.name).copied()
}

/// The current time in unix ms.
fn now_ms() -> i64 {
    i64::try_from(now_unix_ms()).unwrap_or(i64::MAX)
}

/// Handles a message to the module: drops it if its sender is ignored for flooding (opers of the service are exempt),
/// else runs it through the gate and acts on the result. Returns whether the sender was charged flood points (it is
/// not a known oper and no IRC operator, or it sent a command that needs an IRC operator without being one).
pub async fn dispatch(module: &mut CControl, ctx: &Ctx, msg: &InboundMessage, net: &State) -> bool {
    let CControl {
        config,
        store,
        gate,
        handlers,
        info,
        oper_ips,
        flood,
        checks,
        changline_exceptions,
        pending_glines,
        gline_ops,
        ..
    } = module;
    let Some(store) = store.as_mut() else {
        return false;
    };
    let now = now_ms();
    // An ignore is by ident@host, which a flooder may share with an oper: opers are never dropped by one.
    if sender_oper(store, net, msg).is_none() && flood.ignores(msg, net, now) {
        crate::metrics::ignored_message(ctx);
        return false;
    }
    warn_unidentified(ctx, store, net, msg);
    match gate.check(msg, net, store.snapshot(), now) {
        GateResult::Ignore { flood: charge } => {
            if charge {
                flood.charge_message(ctx, msg, net, now, |u| {
                    user_oper(store, u).map(|o| o.account.as_str())
                });
            }
            charge
        }
        GateResult::Ctcp(text) => {
            let sender = msg.from;
            let msg = msg.clone();
            let reply = move |ctx: &Ctx| {
                if let Err(e) = ctx.reply(&msg, &text) {
                    let text = format!("CTCP reply to {} failed: {e}", msg.from_nick);
                    ctx.log_event(Level::WARN, None, &text);
                }
            };
            gline_ops.send_or_queue(ctx, sender, Box::new(reply));
            false
        }
        GateResult::Reply(text) => {
            // Counted under the command's canonical name, never under the word the sender typed.
            let name = msg
                .text
                .split_whitespace()
                .next()
                .and_then(|w| crate::access::resolve_for_message(w, store.snapshot()))
                .map_or("unknown", |c| c.name);
            crate::metrics::command(ctx, name, "refused");
            let notice = sender_oper(store, net, msg).is_none_or(|o| o.use_notice);
            send_ordered(gline_ops, ctx, msg, notice, vec![text]);
            false
        }
        GateResult::Usage {
            oper,
            command,
            args,
            no_log,
        } => {
            // Logged like a command that runs, before the usage is answered, as GNUWorld does.
            if !no_log {
                record(ctx, msg, net, &oper, command, &args);
            }
            // ANNOUNCE logs its msgchan line before it checks its arguments (ANNOUNCECommand.cc:42-46).
            if command.name == "ANNOUNCE" {
                chan_log(ctx, &format!("ANNOUNCE {}", args.join(" ")));
            }
            let text = usage(command, store.snapshot());
            crate::metrics::command(ctx, command.name, "refused");
            send_ordered(gline_ops, ctx, msg, oper.use_notice, vec![text]);
            false
        }
        GateResult::Run {
            oper,
            command,
            args,
            no_log,
        } => {
            let Some(handler) = handler_of(handlers, command) else {
                let text = format!("no handler is registered for {}", command.name);
                ctx.log_event(Level::ERROR, None, &text);
                crate::metrics::command(ctx, command.name, "error");
                return false;
            };
            if !no_log {
                record(ctx, msg, net, &oper, command, &args);
            }
            let mut cx = CommandCtx {
                ctx,
                msg,
                net,
                config,
                store,
                limits: checks,
                oper: &oper,
                oper_ips,
                command,
                info,
                flood,
                changline_exceptions,
                pending_glines,
                gline_ops,
                args: &args,
                line: Tokens::new(&msg.text),
            };
            let lines = handler(&mut cx).await;
            crate::metrics::command(ctx, command.name, "ok");
            crate::metrics::opers(ctx, store);
            // The registration checks see a changed table before the oper hears of the change.
            crate::checks::lock(checks).set_tables(store.shared_snapshot());
            send_ordered(gline_ops, ctx, msg, oper.use_notice, lines);
            false
        }
    }
}

/// The oper the sender of `msg` is identified as, if any.
fn sender_oper<'s>(store: &'s Store, net: &State, msg: &InboundMessage) -> Option<&'s Oper> {
    user_oper(store, net.users.get(&msg.from)?)
}

/// Logs, as GNUWorld's ccontrol does, a sender whose account names an oper but who is not that oper: the account
/// carries no ID, or another one than the oper is bound to (a re-registered account).
fn warn_unidentified(ctx: &Ctx, store: &Store, net: &State, msg: &InboundMessage) {
    let Some(user) = net.users.get(&msg.from) else {
        return;
    };
    let text = match store.snapshot().identify(user) {
        Identity::NoAccountId(oper) => format!(
            "{} is logged in to oper account {} without an account ID; not treated as the oper",
            msg.from_nick, oper.account
        ),
        Identity::OtherAccountId(oper) => format!(
            "account ID mismatch for {}: {} has {}, the oper is bound to {}; not treated as the oper",
            oper.account,
            msg.from_nick,
            user.account_meta.id,
            oper.account_id.unwrap_or_default()
        ),
        Identity::NotBound(oper) => format!(
            "{} is logged in to oper account {}, which has no account ID stored; not treated as the oper (re-add \
             it with ADDUSER)",
            msg.from_nick, oper.account
        ),
        Identity::Oper(_) | Identity::NoOper => return,
    };
    ctx.log_event(Level::WARN, None, &text);
}

/// The oper `user` is identified as by their services account, if any.
fn user_oper<'s>(store: &'s Store, user: &User) -> Option<&'s Oper> {
    store.snapshot().oper_of(user)
}

/// Logs `text` to the module's main log target, which feeds the msgchan and the opers with `get_logs` (GNUWorld's
/// `MsgChanLog`).
pub fn chan_log(ctx: &Ctx, text: &str) {
    ctx.log_event(Level::INFO, None, text);
}

/// Writes the audit record of a command about to run (GNUWorld's `DailyLog`, ccontrol.cc:851-869). The msgchan line is
/// the command's own (GNUWorld's per-command `MsgChanLog`), logged by its handler.
fn record(
    ctx: &Ctx,
    msg: &InboundMessage,
    net: &State,
    oper: &Oper,
    command: &CommandInfo,
    args: &[String],
) {
    let actor = match net.users.get(&msg.from) {
        Some(u) => format!("{}!{}@{}", u.nick, u.ident, u.host),
        None => msg.from_nick.clone(),
    };
    let args = args.join(" ");
    crate::metrics::audit_record(ctx);
    ctx.audit(AuditRecord {
        actor_account: Some(oper.account.clone()),
        actor,
        command: command.name.to_owned(),
        args,
        outcome: None,
    });
}

/// Copies `text`, a line the module logged to its main log target (which feeds the msgchan), to every user on `net`
/// whose services account belongs to an oper with `get_logs`, suspended or not, from the pseudo-user, as
/// GNUWorld copies its msgchan lines to such opers (the oper who caused the line included). Each copy is a NOTICE or a
/// PRIVMSG by the oper's `use_notice`. The number of copies is bounded by the number of opers' clients.
///
/// A copy that cannot be sent is not logged: that log line would be copied in turn.
pub(crate) fn copy_log(ctx: &Ctx, store: &Store, net: &State, text: &str) {
    let Some(me) = ctx.my_pseudo() else {
        return;
    };
    for (&session, user) in &net.users {
        let Some(oper) = user_oper(store, user) else {
            continue;
        };
        // ccontrol.cc:2654-2664: every oper with GetLogs, suspended or not.
        if !oper.get_logs {
            continue;
        }
        let target = MsgTarget::User(session);
        let _ = if oper.use_notice {
            ctx.notice(Source::Pseudo(me), target, text)
        } else {
            ctx.privmsg(Source::Pseudo(me), target, text)
        };
    }
}

/// Sends `text` to the client `session` from the pseudo-user, as a NOTICE or, for an oper who takes PRIVMSGs, a
/// PRIVMSG (GNUWorld's `ccontrol::Notice` to another client). A failure is logged.
pub(crate) fn tell(ctx: &Ctx, session: rustworld_mesh::SessionId, notice: bool, text: &str) {
    let Some(me) = ctx.my_pseudo() else {
        return;
    };
    let target = MsgTarget::User(session);
    let sent = if notice {
        ctx.notice(Source::Pseudo(me), target, text)
    } else {
        ctx.privmsg(Source::Pseudo(me), target, text)
    };
    if let Err(e) = sent {
        ctx.log_event(
            Level::WARN,
            None,
            &format!("notice to a client failed: {e}"),
        );
    }
}

/// Sends `lines` to the sender of `msg` like [`send_lines`], after the replies of the operations the sender started
/// before that still wait for the network (see [`GlineOps::send_or_queue`]).
fn send_ordered(ops: &mut GlineOps, ctx: &Ctx, msg: &InboundMessage, notice: bool, lines: Reply) {
    if lines.is_empty() {
        return;
    }
    let sender = msg.from;
    let msg = msg.clone();
    let send = move |ctx: &Ctx| send_lines(ctx, &msg, notice, lines);
    ops.send_or_queue(ctx, sender, Box::new(send));
}

/// Sends `lines` to the sender of `msg`, split to fit, as NOTICEs or PRIVMSGs.
pub fn send_lines(ctx: &Ctx, msg: &InboundMessage, notice: bool, lines: Reply) {
    for line in split_lines(lines) {
        let sent = if notice {
            ctx.reply(msg, &line)
        } else {
            // From where a NOTICE reply would come from (see `Ctx::reply`), to the sender.
            let source = match &msg.target {
                _ if msg.secure => Source::Server,
                InboundTarget::Stealth(_) => Source::Server,
                InboundTarget::Pseudo(s) => Source::Pseudo(*s),
                InboundTarget::Channel(_) => ctx.my_pseudo().map_or(Source::Server, Source::Pseudo),
            };
            ctx.privmsg(source, MsgTarget::User(msg.from), &line)
        };
        if let Err(e) = sent {
            let text = format!("reply to {} failed: {e}", msg.from_nick);
            ctx.log_event(Level::WARN, None, &text);
            return;
        }
    }
}

/// A HELP list line is sent once it is longer than this (HELPCommand.cc:63).
const HELP_LINE_MIN: usize = 80;

/// HELP [command [subcommand]]: the commands the oper may use, or the help of one command.
fn help_command<'a>(cx: &'a mut CommandCtx<'_>) -> BoxFuture<'a, Reply> {
    let lines = help_reply(cx.oper, cx.store, &cx.config.nick, cx.args);
    Box::pin(async move { lines })
}

/// The reply to HELP with `args` from `oper`, the pseudo-user being `nick`, as HELPCommand.cc:41-87 gives it: the
/// banner, then either the commands the oper holds the right to (disabled ones too), in the order of GNUWorld's
/// command map (by canonical name) under the names they answer to, each followed by a space, a line sent once it is
/// longer than 80 characters; or the help of one command.
fn help_reply(oper: &Oper, store: &Store, nick: &str, args: &[String]) -> Reply {
    let snapshot = store.snapshot();
    let mut lines = vec![format!(
        "--- Help Menu for {nick} --- (Showing commands which are available for you)"
    )];
    let Some(word) = args.first() else {
        let mut by_key: Vec<&CommandInfo> = COMMANDS.iter().collect();
        by_key.sort_by_key(|c| c.name);
        let mut show = String::new();
        for c in by_key
            .into_iter()
            .filter(|c| has_right(oper, c.name, snapshot))
        {
            show.push_str(current_name(c, snapshot));
            show.push(' ');
            if show.len() > HELP_LINE_MIN {
                lines.push(std::mem::take(&mut show));
            }
        }
        if !show.is_empty() {
            lines.push(show);
        }
        lines.push("End of command list".to_owned());
        return lines;
    };
    // HELPCommand.cc:74-84: the command map is searched for the word in upper case; the help table for the word as
    // typed, which holds the help of the canonical names.
    let Some(command) = resolve_for_message(word, snapshot) else {
        lines.push("Command not found".to_owned());
        return lines;
    };
    let sub = args.get(1).map(String::as_str);
    let help = command_info(word)
        .filter(|c| c.name == command.name)
        .and_then(|c| help::help_lines(c.name, sub, nick));
    match help {
        Some(help) => lines.extend(help),
        None => lines.push(format!("Couldn't find help for {word}")),
    }
    lines
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{Arc, Mutex};

    use rustworld_core::ctx::{HostLog, RecordedPaced};
    use rustworld_core::{CtxParts, Delivery, Module, NetEvent, Scope};
    use rustworld_mesh::testkit::StateBuilder;
    use rustworld_mesh::{Action, MessageId, MsgKind, Outcome, SessionId};
    use tracing::Event;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use tracing_subscriber::{Layer, Registry};

    use super::*;
    use crate::access::Level as OperLevel;
    use crate::store::{NewOper, OperPatch};

    /// Every event's target and fields.
    type Seen = Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>>;

    struct Capture(Seen);

    struct Fields(BTreeMap<String, String>);

    impl Visit for Fields {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.insert(field.name().to_owned(), format!("{value:?}"));
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.insert(field.name().to_owned(), value.to_owned());
        }
    }

    impl<S: tracing::Subscriber> Layer<S> for Capture {
        fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
            let mut fields = Fields(BTreeMap::new());
            event.record(&mut fields);
            self.0
                .lock()
                .unwrap()
                .push((event.metadata().target().to_owned(), fields.0));
        }
    }

    /// The pseudo-user's session.
    const ME: SessionId = SessionId(99);

    const CONFIG: &str = r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"
"##;

    /// Session 1 `alice` (account `alice`, IRC operator), 2 `bob` (account `bob`, not an IRC operator), 3 `carol`
    /// (no account), 4 `dave` (account `dave`, IRC operator, not an oper of the service).
    fn net() -> State {
        StateBuilder::new()
            .user(1, "alice", "a", "a.example", "10.0.0.1")
            .account(1, "alice", 1, 0)
            .oper(1, "opers")
            .user(2, "bob", "b", "b.example", "10.0.0.2")
            .account(2, "bob", 2, 0)
            .user(3, "carol", "c", "c.example", "10.0.0.3")
            .user(4, "dave", "d", "d.example", "10.0.0.4")
            .account(4, "dave", 4, 0)
            .oper(4, "opers")
            // Accounts the tests add with ADDUSER, each logged in (ADDUSER takes the account's ID from its client).
            .user(100, "erin_", "u", "u.example", "10.9.0.1")
            .account(100, "erin", 100, 0)
            .user(101, "frank_", "u", "u.example", "10.9.0.2")
            .account(101, "frank", 101, 0)
            .user(102, "gina_", "u", "u.example", "10.9.0.3")
            .account(102, "gina", 102, 0)
            .user(103, "sam_", "u", "u.example", "10.9.0.4")
            .account(103, "sam", 103, 0)
            .user(104, "x_", "u", "u.example", "10.9.0.5")
            .account(104, "x", 104, 0)
            .user(105, "mal_", "u", "u.example", "10.9.0.6")
            .account(105, "mal", 105, 0)
            .user(106, "evil_", "u", "u.example", "10.9.0.7")
            .account(106, "evil", 106, 0)
            .user(107, "evila_", "u", "u.example", "10.9.0.8")
            .account(107, "evila", 107, 0)
            .user(108, "lawful_", "u", "u.example", "10.9.0.9")
            .account(108, "lawful", 108, 0)
            .user(109, "lowly_", "u", "u.example", "10.9.0.10")
            .account(109, "lowly", 109, 0)
            .user(110, "zed_", "u", "u.example", "10.9.0.11")
            .account(110, "zed", 110, 0)
            .user(111, "srv_", "u", "u.example", "10.9.0.12")
            .account(111, "srv", 111, 0)
            .build()
    }

    fn msg(from: u128, text: &str) -> InboundMessage {
        InboundMessage {
            id: MessageId(1),
            from: SessionId(from),
            from_nick: "x".to_owned(),
            from_account: None,
            secure: false,
            target: InboundTarget::Pseudo(ME),
            kind: MsgKind::Privmsg,
            text: text.to_owned(),
            seen_by: Vec::new(),
        }
    }

    /// A context named `ccontrol` owning pseudo-user [`ME`], whose host answers by `policy` over `net`, its parts
    /// changed by `configure`.
    fn answering(
        granted: &BTreeSet<Scope>,
        net: &Arc<State>,
        policy: &Policy,
        configure: &Configure,
    ) -> (Ctx, HostLog) {
        let policy = Arc::clone(policy);
        Ctx::new_for_test_answering_with(
            "ccontrol",
            granted.clone(),
            Some(ME),
            Arc::clone(net),
            move |a| policy(a),
            |parts| configure(parts),
        )
    }

    /// Changes the parts of the fixture's context (see [`Fixture::with_parts`]).
    pub(crate) type Configure = Arc<dyn Fn(&mut CtxParts) + Send + Sync>;

    /// Decides the outcome of an action the fixture's host is sent.
    pub(crate) type Policy = Arc<dyn Fn(&Action) -> Outcome + Send + Sync>;

    /// A module with a fresh database: `alice` a CODER, `bob` an OPER who wants PRIVMSGs. `None` without
    /// `RUSTWORLD_TEST_PG`.
    ///
    /// Its host ([`Ctx::new_for_test_answering`]) answers every action by the policy (every one confirmed unless
    /// [`Fixture::with_policy`] says otherwise), with the module's manifest scopes granted unless
    /// [`Fixture::with_scopes`] says otherwise, the network of [`net`] unless [`Fixture::with_net`] says otherwise and
    /// the module config [`CONFIG`] unless [`Fixture::with_config`] says otherwise.
    pub(crate) struct Fixture {
        module: CControl,
        ctx: Ctx,
        log: HostLog,
        net: Arc<State>,
        granted: BTreeSet<Scope>,
        policy: Policy,
        configure: Configure,
        pub(crate) pool: sqlx::PgPool,
        seen: Seen,
        /// What the host was sent that was no reply to the sender, since the last [`Fixture::sent`].
        others: (Vec<Action>, Vec<RecordedPaced>),
        /// The test database, dropped after everything above.
        _db: crate::tests::TestDb,
    }

    impl Fixture {
        pub(crate) async fn new(test: &str) -> Option<Fixture> {
            let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
                eprintln!("skipping {test}: RUSTWORLD_TEST_PG is not set");
                return None;
            };
            let db = crate::tests::create_test_database(&url).await;
            let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
            rustworld_db::migrate::run_embedded(&pool, &crate::MIGRATOR, crate::SCHEMA)
                .await
                .unwrap();
            let mut store = Store::open(pool.clone()).await.unwrap();
            for (account, level) in [("alice", 5), ("bob", 2)] {
                store
                    .add_oper(&NewOper {
                        account: account.to_owned(),
                        // As the test network has them (`net()`): alice 1, bob 2.
                        account_id: Some(if account == "alice" { 1 } else { 2 }),
                        level,
                        server: None,
                        email: None,
                        created_by: None,
                        at: 0,
                    })
                    .await
                    .unwrap();
            }
            let patch = OperPatch {
                use_notice: Some(false),
                ..OperPatch::default()
            };
            store.update_oper("bob", &patch, "test", 0).await.unwrap();
            let config = Config::parse(&toml::from_str(CONFIG).unwrap()).unwrap();
            let mut module = CControl::new(config);
            module.store = Some(store);
            let granted = module.manifest().scopes;
            let policy: Policy = Arc::new(|_: &Action| Outcome::Confirmed);
            let net = Arc::new(net());
            let configure: Configure = Arc::new(|_: &mut CtxParts| {});
            let (ctx, log) = answering(&granted, &net, &policy, &configure);
            Some(Fixture {
                module,
                ctx,
                log,
                net,
                granted,
                policy,
                configure,
                pool,
                seen: Seen::default(),
                others: Default::default(),
                _db: db,
            })
        }

        /// The fixture with its host answering by `policy`.
        pub(crate) fn with_policy(
            mut self,
            policy: impl Fn(&Action) -> Outcome + Send + Sync + 'static,
        ) -> Fixture {
            self.policy = Arc::new(policy);
            self.rebuild()
        }

        /// The fixture with `net` as the network.
        pub(crate) fn with_net(mut self, net: State) -> Fixture {
            self.net = Arc::new(net);
            self.rebuild()
        }

        /// The fixture with `config` as the module's config.
        pub(crate) fn with_config(mut self, config: Config) -> Fixture {
            self.module.config = config;
            self
        }

        /// The fixture with `granted` as the module's scopes.
        pub(crate) fn with_scopes(mut self, granted: BTreeSet<Scope>) -> Fixture {
            self.granted = granted;
            self.rebuild()
        }

        /// The fixture with its context's parts changed by `configure` (such as `temp_nicks` or `control`).
        pub(crate) fn with_parts(
            mut self,
            configure: impl Fn(&mut CtxParts) + Send + Sync + 'static,
        ) -> Fixture {
            self.configure = Arc::new(configure);
            self.rebuild()
        }

        /// The fixture with a host that answers nothing: every request it is sent goes to the returned receiver, where
        /// the test answers it (or not) itself. Use [`Fixture::start`] then, since [`Fixture::send`] waits for answers.
        pub(crate) fn with_held_host(
            mut self,
        ) -> (
            Fixture,
            tokio::sync::mpsc::Receiver<rustworld_core::HostRequest>,
        ) {
            let (mut parts, rx) = CtxParts::for_test("ccontrol");
            parts.granted = self.granted.clone();
            parts.own_pseudo = Arc::new(std::sync::RwLock::new(Some(ME)));
            parts.snapshot = Arc::new(std::sync::RwLock::new(Arc::clone(&self.net)));
            (self.configure)(&mut parts);
            self.ctx = Ctx::new(parts);
            (self, rx)
        }

        /// Delivers `text` from session `from` through `handle`, without waiting for the network's answers to what
        /// it starts (see [`Fixture::with_held_host`]).
        pub(crate) async fn start(&mut self, from: u128, text: &str) {
            let d = Delivery {
                event: NetEvent::Message(msg(from, text)),
                snapshot: Arc::clone(&self.net),
                seq: None,
            };
            self.module.handle(&self.ctx, d).await.unwrap();
        }

        /// A new context and host for the current scopes, network, policy and parts.
        fn rebuild(mut self) -> Fixture {
            (self.ctx, self.log) =
                answering(&self.granted, &self.net, &self.policy, &self.configure);
            self
        }

        /// The module's context.
        pub(crate) fn ctx(&self) -> &Ctx {
            &self.ctx
        }

        /// What the host recorded.
        pub(crate) fn host(&self) -> &HostLog {
            &self.log
        }

        /// The module itself.
        pub(crate) fn module_mut(&mut self) -> &mut CControl {
            &mut self.module
        }

        /// Delivers `text` from session `from` through `handle`; returns the lines sent back to it as (kind, text).
        /// Everything else the host was sent is kept for [`Fixture::sent`].
        pub(crate) async fn send(&mut self, from: u128, text: &str) -> Vec<(MsgKind, String)> {
            let d = Delivery {
                event: NetEvent::Message(msg(from, text)),
                snapshot: Arc::clone(&self.net),
                seq: None,
            };
            let subscriber = Registry::default().with(Capture(Arc::clone(&self.seen)));
            {
                let _guard = tracing::subscriber::set_default(subscriber);
                self.module.handle(&self.ctx, d).await.unwrap();
                self.module.settle(&self.ctx).await;
            }
            self.replies(from).await
        }

        /// Delivers `event` (over the fixture's network) through `handle`; its log lines are kept for
        /// [`Fixture::take_logs`].
        pub(crate) async fn deliver(&mut self, event: NetEvent) {
            let d = Delivery {
                event,
                snapshot: Arc::clone(&self.net),
                seq: None,
            };
            let subscriber = Registry::default().with(Capture(Arc::clone(&self.seen)));
            let _guard = tracing::subscriber::set_default(subscriber);
            self.module.handle(&self.ctx, d).await.unwrap();
            self.module.settle(&self.ctx).await;
        }

        /// The module's store.
        pub(crate) fn store(&self) -> &Store {
            self.module.store.as_ref().unwrap()
        }

        /// The module's store, to change what the module sees.
        pub(crate) fn store_mut(&mut self) -> &mut Store {
            self.module.store.as_mut().unwrap()
        }

        /// The lines the pseudo-user sent to session `to` since the last call; everything else the host was sent is
        /// kept for [`Fixture::sent`].
        pub(crate) async fn replies(&mut self, to: u128) -> Vec<(MsgKind, String)> {
            let (actions, paced) = self.log.take().await;
            let mut out = Vec::new();
            for action in actions {
                match action {
                    Action::Message {
                        source: Source::Pseudo(ME),
                        target: MsgTarget::User(target),
                        kind,
                        text,
                    } if target == SessionId(to) => out.push((kind, text)),
                    other => self.others.0.push(other),
                }
            }
            self.others.1.extend(paced);
            out
        }

        /// The actions (in order) and paced batches the host was sent, other than replies to the sender, since the
        /// last call.
        pub(crate) fn sent(&mut self) -> (Vec<Action>, Vec<RecordedPaced>) {
            std::mem::take(&mut self.others)
        }

        /// The texts of the lines a command sent back, all NOTICEs.
        pub(crate) async fn notices(&mut self, from: u128, text: &str) -> Vec<String> {
            self.send(from, text)
                .await
                .into_iter()
                .map(|(kind, text)| {
                    assert_eq!(kind, MsgKind::Notice, "{text}");
                    text
                })
                .collect()
        }

        /// The audit records and module log lines captured so far, then cleared.
        pub(crate) fn take_logs(&self) -> (Vec<BTreeMap<String, String>>, Vec<String>) {
            let mut seen = self.seen.lock().unwrap();
            let mut audit = Vec::new();
            let mut log = Vec::new();
            for (target, fields) in seen.drain(..) {
                if target == "audit::ccontrol" {
                    audit.push(fields);
                } else if target == "module::ccontrol" {
                    log.push(fields["message"].clone());
                }
            }
            (audit, log)
        }

        pub(crate) async fn command_row(
            &self,
            name: &str,
        ) -> (
            Option<String>,
            bool,
            Option<bool>,
            Option<bool>,
            Option<i16>,
        ) {
            sqlx::query_as(
                "SELECT alias, disabled, need_op, no_log, min_level FROM ccontrol.commands WHERE name = $1",
            )
            .bind(name)
            .fetch_one(&self.pool)
            .await
            .unwrap()
        }
    }

    /// A command missing from the registry is logged as an error and not run, audited or answered.
    #[tokio::test]
    async fn a_command_without_a_handler_is_logged_and_dropped() {
        let Some(mut f) = Fixture::new("a_command_without_a_handler_is_logged_and_dropped").await
        else {
            return;
        };
        f.module_mut().handlers.remove("HELP");
        f.take_logs();
        assert!(f.send(1, "HELP").await.is_empty());
        let (audit, logged) = f.take_logs();
        assert!(audit.is_empty(), "{audit:?}");
        assert_eq!(logged, ["no handler is registered for HELP"]);
        assert!(f.sent().0.is_empty());
    }

    #[test]
    fn registry_covers_every_command() {
        let r = registry();
        assert_eq!(r.len(), COMMANDS.len());
        for c in COMMANDS {
            assert!(r.contains_key(c.name), "{}", c.name);
        }
    }

    /// A limits change reaches the registration checks before its reply is sent: a check answered between the two
    /// (on the runner, while the module task is still in `handle`) already sees the new table.
    #[tokio::test]
    async fn a_limits_change_reaches_the_checks_before_its_reply() {
        let Some(mut f) = Fixture::new("a_limits_change_reaches_the_checks_before_its_reply").await
        else {
            return;
        };
        f.notices(1, "LIMITS addisp tiny 1 24").await;
        // Run the command through `dispatch` only: the end of `handle`, which also publishes, never runs.
        let (ctx, net) = (f.ctx().clone(), Arc::clone(&f.net));
        let m = msg(1, "LIMITS addnetblock tiny 10.0.0.0/24");
        dispatch(f.module_mut(), &ctx, &m, &net).await;
        let check = rustworld_core::RegCheck {
            key: 1,
            nick: "new".to_owned(),
            ident: "n".to_owned(),
            ip: "10.0.0.9".parse().unwrap(),
            host: "n.example".to_owned(),
            account: None,
            realname: String::new(),
            server: None,
        };
        let event = NetEvent::RegCheck {
            query: rustworld_mesh::QueryId(1),
            check,
        };
        let config = f.module_mut().config.clone();
        crate::checks::lock(&f.module_mut().checks).handle(&ctx, &event, &net, &config);
        let (actions, _) = f.host().take().await;
        let answer = actions.iter().find_map(|a| match a {
            Action::CheckReply { reply, .. } => Some(reply.clone()),
            _ => None,
        });
        assert!(
            answer.as_deref().is_some_and(|a| a.starts_with("NO ")),
            "{answer:?} {actions:?}"
        );
    }

    #[tokio::test]
    async fn unknown_senders_get_nothing() {
        let Some(mut f) = Fixture::new("unknown_senders_get_nothing").await else {
            return;
        };
        // carol has no account and is no IRC operator: ignored and charged.
        assert!(f.send(3, "HELP").await.is_empty());
        assert!(dispatch(&mut f.module, &f.ctx, &msg(3, "HELP"), &f.net).await);
        assert!(!dispatch(&mut f.module, &f.ctx, &msg(1, "\u{1}FOO\u{1}"), &f.net).await);
        assert_eq!(f.take_logs(), (vec![], vec![]));
    }

    /// dave is an IRC operator with an account that is no oper of the service: told so, never charged flood points.
    #[tokio::test]
    async fn irc_operators_without_an_oper_record_are_told() {
        let Some(mut f) = Fixture::new("irc_operators_without_an_oper_record_are_told").await
        else {
            return;
        };
        for _ in 0..8 {
            assert_eq!(
                f.notices(4, "GLINE *@x 1h spam").await,
                ["Sorry, you must be logged in to an oper account to run this command"]
            );
        }
        assert_eq!(f.notices(4, "NOSUCH").await, ["Unknown command"]);
        assert!(!dispatch(&mut f.module, &f.ctx, &msg(4, "HELP"), &f.net).await);
        assert!(!dispatch(&mut f.module, &f.ctx, &msg(4, "\u{1}PING 1\u{1}"), &f.net).await);
        // No ignore followed, and nothing was audited.
        assert_eq!(f.take_logs(), (vec![], vec![]));
    }

    /// A sender charged over the limit is ignored, logged with GNUWorld's two lines.
    #[tokio::test]
    async fn a_flooder_is_ignored_and_logged() {
        let Some(mut f) = Fixture::new("a_flooder_is_ignored_and_logged").await else {
            return;
        };
        for _ in 0..6 {
            assert!(f.send(3, "HELP").await.is_empty());
        }
        assert_eq!(
            f.take_logs().1,
            [
                "Added carol!c@c.example to my ignore list",
                "[FLOOD MESSAGE: carol has been ignored"
            ]
        );
    }

    /// A command that needs an IRC operator, from an oper who is not one, is refused silently with flood points.
    #[tokio::test]
    async fn need_op_commands_from_non_irc_operators_are_charged() {
        let Some(mut f) = Fixture::new("need_op_commands_from_non_irc_operators_are_charged").await
        else {
            return;
        };
        bob_without_need_op(&mut f).await;
        assert!(dispatch(&mut f.module, &f.ctx, &msg(2, "GLINE *@x 1h spam"), &f.net).await);
        assert!(f.send(2, "GLINE *@x 1h spam").await.is_empty());
        assert!(!dispatch(&mut f.module, &f.ctx, &msg(2, "ANNOUNCE hi"), &f.net).await);
    }

    /// Lets bob (not an IRC operator) run the commands that need no IRC operator.
    async fn bob_without_need_op(f: &mut Fixture) {
        let patch = OperPatch {
            need_op: Some(false),
            ..OperPatch::default()
        };
        f.store_mut()
            .update_oper("bob", &patch, "test", 0)
            .await
            .unwrap();
    }

    /// A line logged to the module's main target is copied to the opers with get_logs (both of the fixture's, once
    /// it is on), as NOTICE or PRIVMSG by their use_notice flag; not to a suspended oper, nor for other targets or
    /// levels.
    #[tokio::test]
    async fn logged_lines_are_copied_to_opers_with_get_logs() {
        let Some(mut f) = Fixture::new("logged_lines_are_copied_to_opers_with_get_logs").await
        else {
            return;
        };
        let on = OperPatch {
            get_logs: Some(true),
            ..OperPatch::default()
        };
        for account in ["alice", "bob"] {
            f.store_mut()
                .update_oper(account, &on, "test", 0)
                .await
                .unwrap();
        }
        let record = |target: &str, level, text: &str| NetEvent::LogRecord {
            target: target.to_owned(),
            level,
            text: text.to_owned(),
        };
        f.deliver(record("module::ccontrol", tracing::Level::INFO, "line one"))
            .await;
        assert_eq!(
            f.replies(1).await,
            [(MsgKind::Notice, "line one".to_owned())]
        );
        // bob takes PRIVMSGs; dave, an IRC operator who is no oper, gets nothing.
        assert_eq!(
            f.sent().0,
            [Action::Message {
                source: Source::Pseudo(ME),
                target: MsgTarget::User(SessionId(2)),
                kind: MsgKind::Privmsg,
                text: "line one".to_owned(),
            }]
        );
        f.deliver(record("module::ccontrol", tracing::Level::WARN, "w"))
            .await;
        assert_eq!(f.replies(1).await.len(), 1);
        f.sent();
        for event in [
            record("module::ccontrol::limits", tracing::Level::INFO, "x"),
            record("module::ccontrol", tracing::Level::DEBUG, "x"),
            record("module::other", tracing::Level::INFO, "x"),
        ] {
            f.deliver(event).await;
            assert!(f.replies(1).await.is_empty());
            assert!(f.sent().0.is_empty());
        }
        let off = OperPatch {
            get_logs: Some(false),
            ..OperPatch::default()
        };
        f.store_mut()
            .update_oper("alice", &off, "test", 0)
            .await
            .unwrap();
        let suspend = OperPatch {
            suspension: Some(Some(crate::store::Suspension {
                until: now_ms() + 3_600_000,
                level: None,
                by: "test".to_owned(),
                reason: "r".to_owned(),
            })),
            ..OperPatch::default()
        };
        f.store_mut()
            .update_oper("bob", &suspend, "test", 0)
            .await
            .unwrap();
        // ccontrol.cc:2654-2664: a suspended oper with GetLogs still gets the copy.
        f.deliver(record("module::ccontrol", tracing::Level::INFO, "line two"))
            .await;
        assert!(f.replies(1).await.is_empty());
        assert_eq!(f.sent().0.len(), 1);
    }

    #[tokio::test]
    async fn ctcp_ping_is_answered() {
        let Some(mut f) = Fixture::new("ctcp_ping_is_answered").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "\u{1}PING 123\u{1}").await,
            ["\u{1}PING 123\u{1}"]
        );
    }

    #[tokio::test]
    async fn a_command_is_audited_logged_and_run() {
        let Some(mut f) = Fixture::new("a_command_is_audited_logged_and_run").await else {
            return;
        };
        assert_eq!(
            f.notices(1, "lastcom  5").await,
            ["The audit log is not configured"]
        );
        // The msgchan line is LASTCOM's own (LASTCOMCommand.cc:49), not the command line.
        let (audit, log) = f.take_logs();
        assert_eq!(log, ["LASTCOM"]);
        assert_eq!(audit.len(), 1, "{audit:?}");
        assert_eq!(audit[0]["actor_account"], "alice");
        assert_eq!(audit[0]["actor"], "alice!a@a.example");
        assert_eq!(audit[0]["command"], "LASTCOM");
        assert_eq!(audit[0]["args"], "5");
        assert!(!audit[0].contains_key("outcome"));

        // MAXUSERS logs nothing to the msgchan, as GNUWorld's MAXUSERSCommand.cc; it is audited.
        f.notices(1, "MAXUSERS").await;
        let (audit, log) = f.take_logs();
        assert!(log.is_empty(), "{log:?}");
        assert_eq!(audit[0]["args"], "");
    }

    #[tokio::test]
    async fn refusals_are_not_audited_but_usage_errors_are() {
        let Some(mut f) = Fixture::new("refusals_are_not_audited_but_usage_errors_are").await
        else {
            return;
        };
        assert_eq!(f.notices(1, "NOSUCH").await, ["Unknown command"]);
        assert_eq!(f.take_logs(), (vec![], vec![]));
        // Too few arguments: logged and audited like a command that runs, then answered with the usage.
        assert_eq!(
            f.notices(1, "GLINE x").await,
            ["Usage:  GLINE <user@host|nick> [duration] <reason>"]
        );
        // GLINECommand.cc logs only once the G-line is set: nothing on the msgchan.
        let (audit, log) = f.take_logs();
        assert!(log.is_empty(), "{log:?}");
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0]["command"], "GLINE");
        assert_eq!(audit[0]["args"], "x");
        // Unless the command is not logged.
        f.notices(1, "COMMANDS -nl GLINE on").await;
        f.take_logs();
        f.notices(1, "GLINE x").await;
        assert_eq!(f.take_logs(), (vec![], vec![]));
    }

    #[tokio::test]
    async fn use_notice_picks_notice_or_privmsg() {
        let Some(mut f) = Fixture::new("use_notice_picks_notice_or_privmsg").await else {
            return;
        };
        // bob wants PRIVMSGs: for a gate refusal and for a command's reply.
        assert_eq!(
            f.send(2, "HELP").await,
            [(
                MsgKind::Privmsg,
                "You must be oper'd to use this command".to_owned()
            )]
        );
        bob_without_need_op(&mut f).await;
        let help = f.send(2, "HELP HELP").await;
        assert!(!help.is_empty());
        assert!(help.iter().all(|(k, _)| *k == MsgKind::Privmsg));
        // alice gets NOTICEs.
        let help = f.send(1, "HELP HELP").await;
        assert!(help.iter().all(|(k, _)| *k == MsgKind::Notice));
    }

    #[tokio::test]
    async fn help_lists_only_allowed_commands() {
        let Some(mut f) = Fixture::new("help_lists_only_allowed_commands").await else {
            return;
        };
        bob_without_need_op(&mut f).await;
        let words = |lines: &[String]| -> BTreeSet<String> {
            lines[1..lines.len() - 1]
                .iter()
                .flat_map(|l| l.split_whitespace().map(str::to_owned))
                .collect()
        };
        let bob: Vec<String> = f
            .send(2, "HELP")
            .await
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert_eq!(
            bob[0],
            "--- Help Menu for uworld --- (Showing commands which are available for you)"
        );
        assert_eq!(bob.last().unwrap(), "End of command list");
        let bob_words = words(&bob);
        assert!(bob_words.contains("GLINE") && bob_words.contains("HELP"));
        assert!(!bob_words.contains("COMMANDS") && !bob_words.contains("ADDUSER"));
        let expected: BTreeSet<String> = COMMANDS
            .iter()
            .filter(|c| c.level <= OperLevel::Oper)
            .map(|c| c.name.to_owned())
            .collect();
        assert_eq!(bob_words, expected);

        let alice = f.notices(1, "HELP").await;
        assert_eq!(words(&alice).len(), COMMANDS.len());
        // HELPCommand.cc:58-69: in the command map's order, each name followed by a space, a line sent once it is
        // longer than 80 characters; disabled commands are listed too.
        assert!(alice[1].len() > 80 && alice[1].ends_with(' '), "{alice:?}");
        assert!(
            alice[1].starts_with("ADDCOMMAND ADDSERVER ADDUSER "),
            "{alice:?}"
        );
        f.notices(1, "COMMANDS -ds GLINE").await;
        assert!(words(&f.notices(1, "HELP").await).contains("GLINE"));
        // HELP is not logged.
        let (audit, log) = f.take_logs();
        assert_eq!(audit.len(), 1);
        assert_eq!(log, ["COMMANDS -ds GLINE"]);
        // A renamed command is listed under its new name.
        f.notices(1, "COMMANDS -na KICK BOOT").await;
        let alice = words(&f.notices(1, "HELP").await);
        assert!(alice.contains("BOOT") && !alice.contains("KICK"));
    }

    #[tokio::test]
    async fn help_for_a_command() {
        let Some(mut f) = Fixture::new("help_for_a_command").await else {
            return;
        };
        // HELPCommand.cc:47-84: the banner first, always.
        let banner = "--- Help Menu for uworld --- (Showing commands which are available for you)";
        let lines = f.notices(1, "help gline").await;
        assert_eq!(lines[0], banner);
        assert_eq!(lines[1], "****** GLINE COMMAND ******");
        assert_eq!(
            lines[3],
            "Syntax: /msg uworld gline <user@host|nick> [duration] <reason>"
        );
        assert_eq!(
            f.notices(1, "HELP list channels").await[1],
            "****** LIST CHANNELS COMMAND ******"
        );
        assert_eq!(
            f.notices(1, "HELP nosuch").await,
            [banner, "Command not found"]
        );
        // ccontrol.cc:2368-2392: the word as typed.
        assert_eq!(
            f.notices(1, "HELP list bogus").await,
            [banner, "Couldn't find help for list"]
        );
        // An alias runs the command, but the help table knows the canonical name only.
        f.notices(1, "COMMANDS -na GLINE GL").await;
        assert_eq!(
            f.notices(1, "HELP gl").await,
            [banner, "Couldn't find help for gl"]
        );
    }
}
