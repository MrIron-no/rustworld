//! Command dispatch, as GNUWorld's `cservice::OnPrivateMessage` (cservice.cc 761-909) and `cservice::OnCTCP`
//! (1248-1302).
//!
//! A PRIVMSG to the pseudo-user is read in GNUWorld's order:
//!
//! 1. a client that is ignored gets nothing ([`crate::flood`]);
//! 2. a line with no word is answered `Incomplete command` (772-775). Words are split on spaces only, as GNUWorld's
//!    `StringTokenizer`: a line of a tab is a word, an unknown command;
//! 3. LOGIN, NEWPASS and SUSPENDME on a plain path (not `X@<server>`) are refused with GNUWorld's text, before the
//!    command is looked up and without flood points;
//! 4. the command word, in any case, is looked up in [`COMMANDS`] (GNUWorld's registration, cservice.cc 181-264, less
//!    what is not ported). An unknown word gets no answer and costs 3 points (811-826); so does a kept command whose
//!    phase has not landed yet. Each check of the flood ([`Flood::has_flooded`](crate::flood::Flood::has_flooded),
//!    with `PRIVMSG` for an unknown word and the whole line for a registered command, as 815 and 832; then the output
//!    flood) may ignore the client first;
//! 5. a known command is charged its points; a logged-in client whose user's logins are IP-restricted and that has
//!    not passed a check is checked now, and refused on failure (845-860, not for LOGIN);
//! 6. the command is run; when it succeeds, an admin's command gets its `adminlog` row (866-880) and, when
//!    `log_commands` is on, it is logged (`HELP by nick!ident@host`, under the sub-target `commands`).
//!
//! A CTCP (a PRIVMSG starting with `\1`) is GNUWorld's `OnCTCP`: 5 points, then GNUWorld's answers.
//!
//! The client is named as ircu shows it, `nick!ident@host` with the hidden host of a `+x` client with an account
//! ([`rustworld_core::query::displayed_host`], GNUWorld's `getNickUserHost()`): in its ignore mask, in the relay
//! lines and in the command log.
//!
//! Replies are notices from the pseudo-user; each counts towards the client's output flood (`cservice::Notice`,
//! 5942-5952) and is sent a line at a time as GNUWorld's `sendText` (src/server.cc 2280-2318) does: a line break
//! starts a new notice, and a line too long for one is continued at a space.

use rustworld_core::{BoxFuture, Ctx};
use rustworld_mesh::{
    Action, InboundMessage, InboundTarget, MsgKind, MsgTarget, Outcome, SessionId, SilenceChange,
    Source, State,
};
use tracing::Level;

use crate::Cservice;
use crate::commands::{
    access, account, chaninfo, force, info, invite, joinpart, kick, login, mode, op, status, topic,
    verify,
};
use crate::flood::{Limits, Sender, Trip};

/// The log sub-target of the commands run (GNUWorld's `commands` logger, cservice.cc 175).
pub const COMMAND_TARGET: &str = "commands";

/// The text room of one notice: GNUWorld's `IRC_MAX_LINE - 2` less its prefix to a client (`AAAAA O BBBBB :`).
pub const NOTICE_ROOM: usize = 512 - 2 - 15;

/// The commands that must be sent to `X@<server>` (cservice.cc 786-790).
pub const SECURE_ONLY: [&str; 3] = ["LOGIN", "NEWPASS", "SUSPENDME"];

/// The answer to a logged-in client that fails the IP restriction check before a command (cservice.cc 855).
pub const IPR_REFUSED: &str = "Insufficient access for this command. (IPR)";

/// The points of an unknown command (cservice.cc 825).
pub const UNKNOWN_POINTS: u16 = 3;

/// The points of a CTCP (cservice.cc 1264).
pub const CTCP_POINTS: u16 = 5;

/// A command handler: runs the command and returns GNUWorld's `Exec` result. Asynchronous, so that a command's
/// database writes are awaited before the notices that follow them, as GNUWorld's blocking writes are.
pub type Handler =
    for<'a> fn(&'a mut Cservice, &'a Ctx, &'a State, &'a Request<'a>) -> BoxFuture<'a, bool>;

/// An `async fn(&mut Cservice, &Ctx, &State, &Request) -> bool` command as a [`Handler`].
macro_rules! async_handler {
    ($f:path) => {{
        fn run<'a>(
            m: &'a mut Cservice,
            ctx: &'a Ctx,
            net: &'a State,
            req: &'a Request<'a>,
        ) -> BoxFuture<'a, bool> {
            Box::pin($f(m, ctx, net, req))
        }
        run as Handler
    }};
}

/// A command as GNUWorld registers it: its name, its syntax (`getInfo`, for `Usage`), its flood points, the port
/// phase that brings it and, once that phase has landed, its handler.
#[derive(Debug, Clone, Copy)]
pub struct CommandInfo {
    /// The name, upper case.
    pub name: &'static str,
    /// The syntax GNUWorld registers.
    pub syntax: &'static str,
    /// The flood points it costs.
    pub points: u16,
    /// The port phase that implements it.
    pub phase: u8,
    /// What runs it; `None` until its phase lands.
    pub handler: Option<Handler>,
}

/// A command whose phase has not landed.
const fn c(name: &'static str, syntax: &'static str, points: u16, phase: u8) -> CommandInfo {
    CommandInfo {
        name,
        syntax,
        points,
        phase,
        handler: None,
    }
}

/// A command that has landed, run by `handler`.
const fn landed(
    name: &'static str,
    syntax: &'static str,
    points: u16,
    phase: u8,
    handler: Handler,
) -> CommandInfo {
    CommandInfo {
        name,
        syntax,
        points,
        phase,
        handler: Some(handler),
    }
}

/// GNUWorld's registration (cservice.cc 181-264) less SEARCH (commented out), RANDOM, NOTE, NOTES, W, OPERJOIN,
/// OPERPART and QUOTE (not ported, specs/cservice-deviations.md D5-D10) and MOTD (D19). The second CHANINFO
/// registration (219) replaces the first (`RegisterCommand` unregisters a name first, 85-87), with the same points. HELLO is GNUWorld's under `ALLOW_HELLO` and here under
/// `allow_hello`.
pub static COMMANDS: &[CommandInfo] = &[
    landed(
        "SHOWCOMMANDS",
        "[#channel]",
        3,
        1,
        async_handler!(info::showcommands),
    ),
    landed(
        "LOGIN",
        "<username> <password>",
        30,
        3,
        async_handler!(login::login),
    ),
    landed(
        "ACCESS",
        "[channel] [username] [-min n] [-max n] [-op] [-voice] [-none] [-modif]",
        5,
        4,
        async_handler!(access::access),
    ),
    landed(
        "CHANINFO",
        "<#channel>",
        3,
        4,
        async_handler!(chaninfo::chaninfo),
    ),
    landed("ISREG", "<#channel>", 4, 4, async_handler!(verify::isreg)),
    landed("VERIFY", "<nick>", 3, 4, async_handler!(verify::verify)),
    landed("HELP", "[command]", 4, 1, async_handler!(info::help)),
    landed("SHOWIGNORE", "", 3, 1, async_handler!(info::showignore)),
    c("SUPPORT", "#channel <YES|NO>", 15, 12),
    c("CERT", "<ADD|REM|LIST> [fingerprint] [note]", 10, 10),
    landed(
        "OP",
        "<#channel> [nick] [nick] ..",
        3,
        5,
        async_handler!(op::op),
    ),
    landed(
        "DEOP",
        "<#channel> [nick] [nick] ..",
        3,
        5,
        async_handler!(op::deop),
    ),
    landed(
        "VOICE",
        "<#channel> [nick] [nick] ..",
        3,
        5,
        async_handler!(op::voice),
    ),
    landed(
        "DEVOICE",
        "<#channel> [nick] [nick] ..",
        3,
        5,
        async_handler!(op::devoice),
    ),
    c("ADDUSER", "<#channel> <username> <access>", 8, 6),
    c("REMUSER", "<#channel> <username>", 4, 6),
    c(
        "MODINFO",
        "<#channel> [ACCESS <username> <level>] [AUTOMODE <username> <NONE|OP|VOICE>] [INVITE <ON|OFF>]",
        6,
        6,
    ),
    c(
        "SET",
        "[#channel] <variable> <value> or, SET <invisible> <ON|OFF> or, SET LANG <language> or, SET MAXLOGINS \
         <max-logins>.",
        6,
        7,
    ),
    landed(
        "INVITE",
        "<#channel> <#channel> <#channel> ... ",
        2,
        5,
        async_handler!(invite::invite),
    ),
    landed(
        "TOPIC",
        "<#channel> <topic>",
        4,
        5,
        async_handler!(topic::topic),
    ),
    landed(
        "INFO",
        "<username>",
        3,
        4,
        async_handler!(chaninfo::chaninfo),
    ),
    c("BANLIST", "<#channel>", 3, 8),
    landed(
        "KICK",
        "<#channel> <nicks | *!*@*.host> [reason]",
        4,
        5,
        async_handler!(kick::kick),
    ),
    landed("STATUS", "<#channel>", 4, 4, async_handler!(status::status)),
    c(
        "SUSPEND",
        "<#channel> <username> <duration> [level] [reason]",
        5,
        6,
    ),
    c("UNSUSPEND", "<#channel> <username>", 5, 6),
    c(
        "BAN",
        "<#channel> <nicks | *!*user@*.host> [duration] [level] [reason]",
        5,
        8,
    ),
    c("UNBAN", "<#channel> <nicks | *!*user@*.host>", 5, 8),
    c("LBANLIST", "<#channel> <banmask>", 5, 8),
    landed(
        "NEWPASS",
        "<new passphrase>",
        8,
        3,
        async_handler!(account::newpass),
    ),
    landed("JOIN", "<#channel>", 8, 5, async_handler!(joinpart::join)),
    landed("PART", "<#channel>", 8, 5, async_handler!(joinpart::part)),
    landed(
        "CLEARMODE",
        "<#channel>",
        4,
        5,
        async_handler!(mode::clearmode),
    ),
    landed(
        "SUSPENDME",
        "<password>",
        15,
        3,
        async_handler!(account::suspendme),
    ),
    landed(
        "MODE",
        "<#channel> <modes> [arguments]",
        4,
        5,
        async_handler!(mode::mode),
    ),
    c(
        "WHITELIST",
        "<ADD|REM|VIEW> <IP> [duration] [reason]",
        10,
        8,
    ),
    c(
        "SCANHOST",
        "<mask> [-sort <user|cmd|host|ip|time>] [-max n] [-order <asc|desc>]",
        10,
        10,
    ),
    c("SCANUNAME", "<mask> [-all]", 10, 10),
    c("SCANEMAIL", "<mask> [-all]", 10, 10),
    c("REMIGNORE", "<mask>", 5, 10),
    c("REGISTER", "<#channel>", 8, 10),
    c("REMOVEALL", "<#channel>", 15, 10),
    c("PURGE", "<#channel> [-noop] <reason>", 8, 10),
    landed("FORCE", "<#channel>", 8, 4, async_handler!(force::force)),
    landed(
        "UNFORCE",
        "<#channel>",
        8,
        4,
        async_handler!(force::unforce),
    ),
    c("SERVNOTICE", "<#channel> <text>", 5, 10),
    c("SAY", "<#channel> <text>", 5, 10),
    c("DO", "<#channel> <text>", 5, 10),
    c("REHASH", "[translations|help|variables|config|motd]", 5, 10),
    c("STATS", "", 8, 10),
    c("ADDCOMMENT", "<username> <comment>", 10, 10),
    c("SHUTDOWN", "[reason]", 10, 10),
    landed(
        "HELLO",
        "<username> <email> <email>",
        10,
        3,
        async_handler!(account::hello),
    ),
];

/// The commands registered with `config`: [`COMMANDS`], HELLO only with `allow_hello`.
pub fn registered(allow_hello: bool) -> impl Iterator<Item = &'static CommandInfo> {
    COMMANDS
        .iter()
        .filter(move |c| c.name != "HELLO" || allow_hello)
}

/// The command `word` names (any case), if registered.
pub fn lookup(word: &str, allow_hello: bool) -> Option<&'static CommandInfo> {
    let upper = word.to_ascii_uppercase();
    registered(allow_hello).find(|c| c.name == upper)
}

impl CommandInfo {
    /// GNUWorld's `Command::Usage` (cservice.cc 8886): `SYNTAX: <getInfo>`; `getInfo` is the name, a space and the
    /// syntax.
    pub fn usage(&self) -> String {
        format!("SYNTAX: {} {}", self.name, self.syntax)
    }
}

/// A command being run: who sent it and what.
#[derive(Debug, Clone)]
pub struct Request<'a> {
    /// The sender.
    pub from: SessionId,
    /// Its `nick!ident@host`.
    pub nick_user_host: String,
    /// Whether it is an IRC operator.
    pub is_oper: bool,
    /// Its language: the `language_id` of the user it is logged in as (`getResponse(theUser, …)`, cservice.cc
    /// 2064-2101), `None` while it is not logged in.
    pub language: Option<i32>,
    /// The line's words, split on spaces as GNUWorld's `StringTokenizer` (the command word first).
    pub words: Vec<&'a str>,
    /// The command run.
    pub command: &'static CommandInfo,
    /// The local time (GNUWorld's `time(NULL)`), unix seconds.
    pub now: i64,
    /// The database time (GNUWorld's `currentTime()`).
    pub now_db: i64,
}

/// GNUWorld's `sendText` cut of `text` (src/server.cc 2296-2318): one piece per line, a line longer than `room` bytes
/// broken at its last space in the second half of what fits, else at `room`, the spaces after a break dropped; empty
/// lines are not sent.
pub fn notice_lines(text: &str, room: usize) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.split(['\r', '\n']) {
        let mut line = line;
        while !line.is_empty() {
            let mut take = line.len().min(room);
            while !line.is_char_boundary(take) {
                take -= 1;
            }
            if take < line.len()
                && let Some(space) = line[..take].rfind(' ')
                && space > take / 2
            {
                take = space;
            }
            if take == 0 {
                take = line.chars().next().map_or(line.len(), char::len_utf8);
            }
            out.push(line[..take].to_owned());
            line = line[take..].trim_start_matches(' ');
        }
    }
    out
}

/// The words of `line` as GNUWorld's `StringTokenizer` gives them (libgnuworld/StringTokenizer.cc 71-170): split on
/// spaces, empty words dropped.
pub fn words(line: &str) -> Vec<&str> {
    line.split(' ').filter(|w| !w.is_empty()).collect()
}

/// The command log record's text (cservice.cc 883-904) of command `name` run with the line's `words` by the client
/// shown as `nick_user_host`, whose network account is `account` (its name and id), if any:
/// `<COMMAND> [<arguments>] by <nick!ident@host>[ (user <account>, ID <id>)]`. The arguments are the words after the
/// command joined by one space (`assemble(1)`), left out for LOGIN, NEWPASS and SUSPENDME ([`SECURE_ONLY`]), whose
/// lines hold a password. GNUWorld's record carries them as fields (`command_line`, `user_id`, `user_name`, `client`);
/// the core's module log takes a text (P7).
pub fn command_log_text(
    name: &str,
    words: &[&str],
    nick_user_host: &str,
    account: Option<(&str, u64)>,
) -> String {
    let mut text = name.to_owned();
    if !SECURE_ONLY.contains(&name) {
        for word in words.iter().skip(1) {
            text.push(' ');
            text.push_str(word);
        }
    }
    text.push_str(" by ");
    text.push_str(nick_user_host);
    if let Some((account, id)) = account {
        text.push_str(&format!(" (user {account}, ID {id})"));
    }
    text
}

/// The sender of `msg`: its `nick!ident@host` as ircu shows it (GNUWorld's `getNickUserHost()`, iClient.h 186-188,
/// 221), its IP and whether it is an IRC operator; the message's nick and no IP when the state lacks it.
fn sender_of(net: &State, msg: &InboundMessage) -> (String, Option<String>, bool) {
    match (
        net.users.get(&msg.from),
        crate::commands::common::nick_user_host(net, msg.from),
    ) {
        (Some(u), Some(mask)) => (
            mask,
            Some(u.ip.clone()),
            crate::commands::common::is_oper(u),
        ),
        _ => (msg.from_nick.clone(), None, false),
    }
}

impl Cservice {
    /// The flood limits of the config.
    fn limits(&self) -> Limits {
        Limits {
            input_flood: self.config.input_flood,
            output_flood: self.config.output_flood,
            flood_duration: i64::try_from(self.config.flood_duration.as_secs()).unwrap_or(i64::MAX),
        }
    }

    /// GNUWorld's `Notice` to a client (cservice.cc 5942-5950): counted towards its output flood, then sent.
    pub fn notice(&mut self, ctx: &Ctx, to: SessionId, text: &str) {
        self.flood.sent(to, text.len());
        self.send_raw(ctx, to, text);
    }

    /// A notice not counted (`xClient::DoCTCP`, src/client.cc 280-286).
    fn send_raw(&self, ctx: &Ctx, to: SessionId, text: &str) {
        let Some(me) = ctx.my_pseudo() else {
            return;
        };
        for line in notice_lines(text, NOTICE_ROOM) {
            if let Err(e) = ctx.notice(Source::Pseudo(me), MsgTarget::User(to), &line) {
                tracing::warn!(error = %e, "cservice notice not sent");
                return;
            }
        }
    }

    /// GNUWorld's `logAdminMessage` (cservice.cc 3164-3184): `[<nick>] <text>` as a server notice to
    /// `relay_channel`, when it exists.
    pub fn log_admin_message(&self, ctx: &Ctx, net: &State, text: &str) {
        let channel = &self.config.relay_channel;
        if !net
            .channels
            .contains_key(&rustworld_util::irc::casefold(channel))
        {
            let warning = format!("Unable to locate relay channel {channel} on network!");
            ctx.log_event(Level::WARN, None, &warning);
            return;
        }
        let line = format!("[{}] {text}", self.config.nick);
        if let Err(e) = ctx.notice(Source::Server, MsgTarget::Channel(channel.clone()), &line) {
            tracing::warn!(error = %e, "cservice relay notice not sent");
        }
    }

    /// GNUWorld's `logPrivAdminMessage` (cservice.cc 3189-3208): `[<nick>] <text>` as a server notice to
    /// `priv_relay_channel`, when it exists (GNUWorld's warning when not, its "prileved" spelt "privileged": R28, the
    /// user's decision of 2026-12-23).
    pub fn log_priv_admin_message(&self, ctx: &Ctx, net: &State, text: &str) {
        let channel = &self.config.priv_relay_channel;
        if !net
            .channels
            .contains_key(&rustworld_util::irc::casefold(channel))
        {
            let warning =
                format!("Unable to locate privileged relay channel {channel} on network!");
            ctx.log_event(Level::WARN, None, &warning);
            return;
        }
        let line = format!("[{}] {text}", self.config.nick);
        if let Err(e) = ctx.notice(Source::Server, MsgTarget::Channel(channel.clone()), &line) {
            tracing::warn!(error = %e, "cservice privileged relay notice not sent");
        }
    }

    /// Tells an ignored client why, SILENCEs its ban mask from X, and relays it when `FLOOD_MESSAGES` is 1
    /// (cservice.cc 611-638, 645-670, 734-753).
    fn tripped(&mut self, ctx: &Ctx, net: &State, to: SessionId, trip: &Trip) {
        self.notice(ctx, to, trip.notice);
        self.silence(ctx, vec![SilenceChange::add(&trip.mask)]);
        if self.texts().variable_int("FLOOD_MESSAGES") == 1 {
            self.log_admin_message(ctx, net, &trip.log);
        }
    }

    /// GNUWorld's `Silence` and `UnSilence` (src/client.cc 519-528): `changes` to X's own SILENCE list, from X. Not
    /// sent while X is off the network (GNUWorld's need it connected). A refusal (the list's cap, 25 entries until
    /// ircu3's rules version 3 lifts it for services) or no outcome is logged once, at WARN, and nothing else changes:
    /// X still drops the messages of a client its ignores match ([`crate::flood::Flood::is_ignored`]).
    pub(crate) fn silence(&self, ctx: &Ctx, changes: Vec<SilenceChange>) {
        let Some(me) = ctx.my_pseudo() else {
            return;
        };
        let what = changes
            .iter()
            .map(|c| format!("{}{}", if c.on { '+' } else { '-' }, c.mask))
            .collect::<Vec<_>>()
            .join(" ");
        let outcome = ctx.submit_with_outcome(
            Action::Silence {
                source: Source::Pseudo(me),
                changes,
            },
            None,
        );
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let why = match outcome.await {
                Outcome::Confirmed => return,
                Outcome::Refused(why) => format!("refused: {why}"),
                Outcome::TimedOut => "got no outcome".to_owned(),
            };
            ctx.log_event(Level::WARN, None, &format!("SILENCE {what} {why}"));
        });
    }

    /// Makes X's SILENCE list on the network, as `net` has it, the ignores' masks: after a restart, a reload or a
    /// `Resync` it may hold masks X no longer ignores, or lack ones it does (X introduced again). The entries to remove
    /// go in one SILENCE, each mask to add in its own, so one the cap refuses does not hold back the rest.
    pub(crate) fn reconcile_silences(&self, ctx: &Ctx, net: &State) {
        let Some(list) = ctx
            .my_pseudo()
            .and_then(|me| net.users.get(&me))
            .map(|u| u.silence.as_slice())
        else {
            return;
        };
        let (removals, additions) = self.flood.silence_changes(list);
        if !removals.is_empty() {
            self.silence(
                ctx,
                removals.iter().map(|m| SilenceChange::remove(m)).collect(),
            );
        }
        for mask in additions {
            self.silence(ctx, vec![SilenceChange::add(&mask)]);
        }
    }

    /// The IP restriction check before a command (cservice.cc 845-860): a client logged in as a user whose logins are
    /// checked ([`Cservice::need_ipr_check`]) and that has not passed a check yet as that user (`ipr_ts` 0,
    /// `passedIPR`, 1640-1651; a pass is kept with the user it was for, so a client bound to another user since is
    /// checked again) is checked now from its numeric IP `ip`; `false` when it fails. A pass is kept (`setIPRts`).
    async fn passes_ipr(
        &mut self,
        ctx: &Ctx,
        session: SessionId,
        ip: Option<&str>,
        now_db: i64,
    ) -> bool {
        let Some(user) = self
            .cache
            .bound_user(session)
            .and_then(|id| self.cache.user(id))
            .map(|u| u.record.clone())
        else {
            return true;
        };
        let passed = self.flood.auth(session);
        if !self.need_ipr_check(Some(ctx), &user)
            || (passed.ipr_ts > 0 && passed.ipr_user == user.id)
        {
            return true;
        }
        let check = self
            .check_ipr(ctx, ip.unwrap_or_default(), &user, now_db)
            .await;
        if check.passed {
            let a = self.flood.auth_mut(session);
            a.ipr_ts = check.ipr_ts;
            a.ipr_user = user.id;
        }
        check.passed
    }

    /// A PRIVMSG to the module (see the module documentation), at local time `now` and database time `now_db`.
    pub async fn on_message(
        &mut self,
        ctx: &Ctx,
        net: &State,
        msg: &InboundMessage,
        now: i64,
        now_db: i64,
    ) {
        let to_me = matches!(msg.target, InboundTarget::Pseudo(s) if Some(s) == ctx.my_pseudo());
        if !to_me || msg.kind != MsgKind::Privmsg {
            return;
        }
        let (nick_user_host, ip, is_oper) = sender_of(net, msg);
        if self.flood.is_ignored(msg.from, &nick_user_host) {
            return;
        }
        let sender = Sender {
            session: msg.from,
            nick_user_host: &nick_user_host,
            ip: ip.as_deref(),
            admin_level: self.admin_level(Some(ctx), msg.from, now_db),
        };
        if msg.text.starts_with('\u{1}') {
            self.on_ctcp(ctx, net, msg, &sender, now, now_db);
            return;
        }
        let words = words(&msg.text);
        let Some(word) = words.first().map(|w| w.to_ascii_uppercase()) else {
            self.notice(ctx, msg.from, "Incomplete command");
            return;
        };
        if !msg.secure && SECURE_ONLY.contains(&word.as_str()) {
            let text = format!(
                "To use {word}, you must /msg {}@{}",
                self.config.nick,
                ctx.member_name()
            );
            self.notice(ctx, msg.from, &text);
            return;
        }
        let limits = self.limits();
        let registered = lookup(&word, self.config.allow_hello);
        let kind = if registered.is_some() {
            msg.text.as_str()
        } else {
            "PRIVMSG"
        };
        let known = registered.and_then(|info| info.handler.map(|h| (info, h)));
        if let Some(trip) = self.flood.has_flooded(&sender, kind, limits, now, now_db) {
            self.tripped(ctx, net, msg.from, &trip);
            return;
        }
        if let Some(trip) = self.flood.has_output_flooded(&sender, limits, now, now_db) {
            self.tripped(ctx, net, msg.from, &trip);
            return;
        }
        let Some((info, handler)) = known else {
            self.flood
                .charge(msg.from, ip.as_deref(), UNKNOWN_POINTS, now);
            return;
        };
        self.flood.charge(msg.from, ip.as_deref(), info.points, now);
        if info.name != "LOGIN" && !self.passes_ipr(ctx, msg.from, ip.as_deref(), now_db).await {
            self.notice(ctx, msg.from, IPR_REFUSED);
            return;
        }
        let request = Request {
            from: msg.from,
            nick_user_host: nick_user_host.clone(),
            is_oper,
            language: self
                .cache
                .bound_user(msg.from)
                .and_then(|id| self.cache.user(id))
                .map(|u| u.record.language_id),
            words,
            command: info,
            now,
            now_db,
        };
        let bound = self.cache.bound_user(msg.from);
        if !handler(self, ctx, net, &request).await {
            return;
        }
        self.total_commands = self.total_commands.saturating_add(1);
        if let Some(user_id) = bound {
            self.admin_log(ctx, net, user_id, &request).await;
        }
        if self.config.log_commands {
            // The client's account after the command ran (`isModeR`, cservice.cc 898-900): a LOGIN's own.
            let live = ctx.snapshot();
            let account = live
                .users
                .get(&msg.from)
                .and_then(|u| u.account.as_deref().map(|a| (a, u.account_meta.id)));
            let text = command_log_text(info.name, &request.words, &nick_user_host, account);
            ctx.log_event(Level::INFO, Some(COMMAND_TARGET), &text);
        }
    }

    /// Whether a command named `name` that succeeded gets an `adminlog` row (cservice.cc 866-868), for a client that
    /// was logged in as user `user_id` before it ran: not LOGIN, NEWPASS or SUSPENDME, and only when that user's admin
    /// level (not for VERIFY) is above 0 after it. The user, when it does.
    pub(crate) fn admin_log_user(
        &self,
        ctx: &Ctx,
        user_id: i32,
        name: &str,
        now_db: i64,
    ) -> Option<crate::cache::records::User> {
        if SECURE_ONLY.contains(&name) {
            return None;
        }
        let user = self.cache.user(user_id).map(|u| u.record.clone())?;
        (self.admin_access_level(Some(ctx), &user, false, now_db) > 0).then_some(user)
    }

    /// The `adminlog` row of a command that succeeded (cservice.cc 866-880), when [`Cservice::admin_log_user`] wants
    /// one: the user, the command, its arguments joined by one space, the database time and the client's real
    /// `nick!ident@host` (S6: both texts cut to 255 bytes). Independent of `log_commands`.
    async fn admin_log(&self, ctx: &Ctx, net: &State, user_id: i32, req: &Request<'_>) {
        let name = req.command.name;
        let Some(user) = self.admin_log_user(ctx, user_id, name, req.now_db) else {
            return;
        };
        let Some(store) = &self.store else {
            return;
        };
        let args = req.words.get(1..).map(|w| w.join(" ")).unwrap_or_default();
        let by = crate::commands::common::real_nick_user_host(net, req.from).unwrap_or_default();
        if let Err(e) =
            crate::store::logs::insert_adminlog(store.pool(), user.id, name, &args, req.now_db, &by)
                .await
        {
            ctx.log_event(Level::WARN, None, &format!("writing an adminlog row: {e}"));
        }
    }

    /// GNUWorld's `OnCTCP` (cservice.cc 1248-1302).
    fn on_ctcp(
        &mut self,
        ctx: &Ctx,
        net: &State,
        msg: &InboundMessage,
        sender: &Sender<'_>,
        now: i64,
        now_db: i64,
    ) {
        // msg_P.cc 246-250: a CTCP of nothing but `\1`s reaches no handler.
        if msg.text.split('\u{1}').all(str::is_empty) {
            return;
        }
        let limits = self.limits();
        if let Some(trip) = self.flood.has_flooded(sender, "CTCP", limits, now, now_db) {
            self.tripped(ctx, net, msg.from, &trip);
            return;
        }
        self.flood.charge(msg.from, sender.ip, CTCP_POINTS, now);
        if let Some(text) = ctcp_reply(&msg.text) {
            self.send_raw(ctx, msg.from, &text);
        }
    }
}

/// GNUWorld's VERSION answer (cservice.cc 1280-1282), with RustWorld's version where GNUWorld has its build time.
pub fn version() -> String {
    format!(
        "Undernet P10 Channel Services II [RustWorld {}] Release 2.0.0B1",
        env!("CARGO_PKG_VERSION")
    )
}

/// `xClient::ctcpText` (src/client.cc 268-276): `\1<ctcp>[ <text>]\1`.
fn ctcp_text(ctcp: &str, text: &str) -> String {
    if text.is_empty() {
        format!("\u{1}{ctcp}\u{1}")
    } else {
        format!("\u{1}{ctcp} {text}\u{1}")
    }
}

/// The answer of GNUWorld's `OnCTCP` (cservice.cc 1266-1301) to the CTCP PRIVMSG `text`, or `None` for none. The CTCP
/// and its message are cut as `msg_P` cuts them (libircu/msg_P.cc 240-265): the first piece between `\1`s, the third
/// on.
pub fn ctcp_reply(text: &str) -> Option<String> {
    let pieces: Vec<&str> = text.split('\u{1}').filter(|p| !p.is_empty()).collect();
    let ctcp = *pieces.first()?;
    let message = pieces
        .get(2..)
        .map_or_else(String::new, |p| p.join("\u{1}"));
    let command = ctcp
        .split(' ')
        .find(|w| !w.is_empty())?
        .to_ascii_uppercase();
    let answer = |t: &str| Some(ctcp_text(ctcp, t));
    match command.as_str() {
        "PING" | "ECHO" => answer(&message),
        "GENDER" => answer("Tried to be a man again - there was a slip - now I'm an IT"),
        "VERSION" => answer(&version()),
        "PROBLEM?" => answer("Blame Bleep!"),
        "PUSHER" => answer("Pak, Chooie, Unf."),
        "SOUND" => answer("I'm deaf, remember?"),
        "DCC" => answer("REJECT"),
        "FLOOD" => None,
        "PAGE" => answer("I'm always here, no need to page"),
        "USERINFO" => answer("I'm a user, not an abuser"),
        "TIME" => answer("Time you got a watch?"),
        _ => Some(ctcp_text("ERRMSG", ctcp)),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
