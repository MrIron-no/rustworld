//! Who may run which command: oper levels, the built-in command table, effective rights, the gate every private
//! message to the pseudo-user passes, and the rules for managing other opers.
//!
//! Everything here is pure logic over the store's cached tables ([`Snapshot`]) and the network state ([`State`]);
//! nothing is sent and nothing is written.
//!
//! # Rights
//!
//! A right is a command name. An oper holds the rights of its level (every command whose [`CommandInfo::level`] is at
//! or below the oper's level), then its per-oper overrides (`oper_rights`) grant or deny single commands on top.
//! Some commands check another command's right, as in GNUWorld (see [`right_name`]).
//!
//! # Identification
//!
//! A client is the oper whose account equals the client's services account (compared ASCII-lowercase); there is no
//! LOGIN. A client whose account matches no oper is ignored and charged flood points, unless it is an IRC operator,
//! which is told that its account is no oper here.

use std::fmt;

use rustworld_mesh::{InboundMessage, InboundTarget, MsgKind, State};

use crate::store::{Oper, Snapshot};

/// An oper's level, lowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// UHS, the lowest level.
    Uhs = 1,
    /// OPER.
    Oper = 2,
    /// ADMIN.
    Admin = 3,
    /// SMT, the lowest level that manages opers of other servers.
    Smt = 4,
    /// CODER, the highest level.
    Coder = 5,
}

impl Level {
    /// Every level, lowest first.
    pub const ALL: [Level; 5] = [
        Level::Uhs,
        Level::Oper,
        Level::Admin,
        Level::Smt,
        Level::Coder,
    ];

    /// The level named `s` (`uhs`, `oper`, `admin`, `smt` or `coder`, any case).
    pub fn parse(s: &str) -> Option<Level> {
        Level::ALL
            .into_iter()
            .find(|l| l.name().eq_ignore_ascii_case(s))
    }

    /// The level stored as `n` (1 to 5).
    pub fn from_i16(n: i16) -> Option<Level> {
        Level::ALL.into_iter().find(|l| l.as_i16() == n)
    }

    /// The stored form, 1 to 5.
    pub fn as_i16(self) -> i16 {
        self as i16
    }

    /// The upper-case name, as GNUWorld prints it.
    pub fn name(self) -> &'static str {
        match self {
            Level::Uhs => "UHS",
            Level::Oper => "OPER",
            Level::Admin => "ADMIN",
            Level::Smt => "SMT",
            Level::Coder => "CODER",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The built-in defaults of one command; the `commands` table may override `need_op`, `no_log` and `min_level`,
/// disable the command or give it an alias.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandInfo {
    /// The canonical name, upper case.
    pub name: &'static str,
    /// The lowest level that holds the right by default.
    pub level: Level,
    /// Whether the sender must be an IRC operator to run the command. Independently of it, an oper whose own
    /// `need_op` flag is set must be an IRC operator to run any command.
    pub need_op: bool,
    /// Whether the command is left out of the audit log and the msgchan log.
    pub no_log: bool,
    /// The lowest level the right may be granted to with ADDCOMMAND.
    pub min_level: Level,
    /// The fewest arguments the command takes.
    pub min_args: usize,
    /// The usage line, starting with the canonical name; sent as `Usage:  <syntax>` (see [`usage`]).
    pub syntax: &'static str,
}

/// A table row; `need_op` and `no_log` take the common values (`true`, `false`) unless written out.
const fn cmd(
    name: &'static str,
    level: Level,
    min_level: Level,
    min_args: usize,
    syntax: &'static str,
) -> CommandInfo {
    CommandInfo {
        name,
        level,
        need_op: true,
        no_log: false,
        min_level,
        min_args,
        syntax,
    }
}

use Level::{Admin, Coder, Oper as Op, Smt, Uhs};

/// Every command the module answers to.
///
/// The default levels come from GNUWorld's per-level default command masks, `access` and `saccess` taken together:
/// the commands in the UHS masks are HELP and ANNOUNCE; OPER adds MODE, OP, DEOP, MODERATE, UNMODERATE, INVITE,
/// GLINE, SCANGLINE, REMGLINE, CHANINFO, WHOIS, KICK, CLEARCHAN, MODUSER, CHECKNET, LISTIGNORES, LIST, LISTUSERS,
/// USERINFO, SCAN, MAXUSERS, LASTCOM, LASTCOMM, REOP, UNJUPE and TOPIC; ADMIN adds JUPE, ADDUSER,
/// REMUSER, ADDCOMMAND, REMCOMMAND, SUSPEND, UNSUSPEND, FORCEGLINE, REMIGNORE and FORCECHANGLINE; SMT adds ADDSERVER,
/// REMSERVER, LEARNNET and NOMODE; CODER adds COMMANDS, GCHAN, REMGCHAN, STATUS, SHUTDOWN, CONFIG, SAY, DO, SGLINE,
/// REMSGLINE, SCHANGLINE and LIMITS. TRANSLATE is an OPER command (`flg_TRANS` in the OPER mask). Six commands check
/// another command's right ([`right_name`]).
///
/// `need_op`, `no_log` and `min_level` are GNUWorld's registration defaults: every command needs an IRC operator
/// except HELP and ANNOUNCE, only HELP is left out of the logs, and the grant floor is OPER except for SGLINE,
/// REMSGLINE, GCHAN, REMGCHAN, SCHANGLINE, STATUS, SHUTDOWN, CONFIG, SAY and DO (CODER) and NOMODE (SMT).
pub static COMMANDS: &[CommandInfo] = &[
    CommandInfo {
        need_op: false,
        no_log: true,
        ..cmd("HELP", Uhs, Op, 0, "HELP [command]")
    },
    cmd(
        "COMMANDS",
        Coder,
        Op,
        2,
        "COMMANDS <-ds|-en|-no|-nl|-na|-ml> <command> [value]",
    ),
    cmd(
        "ADDUSER",
        Admin,
        Op,
        2,
        "ADDUSER <account> <uhs|oper|admin|smt|coder> [server]",
    ),
    cmd("REMUSER", Admin, Op, 1, "REMUSER <account>"),
    cmd(
        "MODUSER",
        Op,
        Op,
        1,
        "MODUSER <account> <option> [value] [<option> [value]] ...",
    ),
    cmd(
        "ADDCOMMAND",
        Admin,
        Op,
        2,
        "ADDCOMMAND [-fr] <account|-allopers|-alladmins|-allsmts|-allcoders> <command>",
    ),
    cmd(
        "REMCOMMAND",
        Admin,
        Op,
        2,
        "REMCOMMAND <account|-allopers|-alladmins|-allsmts|-allcoders> <command>",
    ),
    cmd(
        "SUSPEND",
        Admin,
        Op,
        3,
        "SUSPEND <account> <duration> [-l level] <reason>",
    ),
    cmd("UNSUSPEND", Admin, Op, 1, "UNSUSPEND <account>"),
    cmd(
        "LISTUSERS",
        Op,
        Op,
        0,
        "LISTUSERS [-l CODER|SMT|ADMIN|OPER|UHS]",
    ),
    cmd(
        "GLINE",
        Op,
        Op,
        3,
        "GLINE <user@host|nick> [duration] <reason>",
    ),
    cmd(
        "FORCEGLINE",
        Admin,
        Op,
        2,
        "FORCEGLINE [-fu] <user@host> [duration] <reason>",
    ),
    cmd(
        "SGLINE",
        Coder,
        Coder,
        3,
        "SGLINE [-rn] <user@host> [duration] <reason>",
    ),
    cmd("REMGLINE", Op, Op, 1, "REMGLINE <user@host>"),
    cmd("REMSGLINE", Coder, Coder, 1, "REMSGLINE [-fr] <user@host>"),
    cmd("SCANGLINE", Op, Op, 1, "SCANGLINE <mask>|ID <trackingid>"),
    cmd(
        "GCHAN",
        Coder,
        Coder,
        3,
        "GCHAN <#channel> <duration|-per> <reason>",
    ),
    cmd("REMGCHAN", Coder, Coder, 1, "REMGCHAN <#channel>"),
    cmd(
        "SCHANGLINE",
        Coder,
        Coder,
        3,
        "SCHANGLINE [-u] <#channel> [duration] <reason>",
    ),
    cmd(
        "FORCECHANGLINE",
        Admin,
        Op,
        3,
        "FORCECHANGLINE [-u] <#channel> [duration] <reason>",
    ),
    cmd(
        "LIMITS",
        Coder,
        Op,
        1,
        "LIMITS <list|list-old|info|addisp|addnetblock|delisp|clearall|delnetblock|chlimit|chilimit|chname|chemail|\
         forcecount|glunidented|active|nogline|group|chccidr|userinfo|ipinfo> [arguments]",
    ),
    cmd(
        "CONFIG",
        Coder,
        Coder,
        2,
        "CONFIG <-CClonesTime|-CClonesGTime|-IClones|-GBCount|-GBInterval|-GTime|-SGline> <value> ...",
    ),
    cmd("ADDSERVER", Smt, Op, 1, "ADDSERVER <server> [-nr]"),
    cmd("REMSERVER", Smt, Op, 1, "REMSERVER <server>"),
    cmd("LEARNNET", Smt, Op, 0, "LEARNNET"),
    cmd("CHECKNET", Op, Op, 0, "CHECKNET"),
    cmd("MODE", Op, Op, 2, "MODE <#channel> <modes> [arguments]"),
    cmd("OP", Op, Op, 2, "OP <#channel> <nick> [nick] ..."),
    cmd("DEOP", Op, Op, 2, "DEOP <#channel> <nick> [nick] ..."),
    cmd("MODERATE", Op, Op, 1, "MODERATE <#channel>"),
    cmd("UNMODERATE", Op, Op, 1, "UNMODERATE <#channel>"),
    cmd("INVITE", Op, Op, 1, "INVITE <#channel> [nick]"),
    cmd("KICK", Op, Op, 3, "KICK <#channel> <nick> <reason>"),
    cmd("TOPIC", Op, Op, 1, "TOPIC <#channel> [topic]"),
    cmd("REOP", Op, Op, 2, "REOP <#channel> <nick>"),
    cmd("TRANSLATE", Op, Op, 1, "TRANSLATE <numeric>"),
    cmd(
        "CLEARCHAN",
        Op,
        Op,
        1,
        "CLEARCHAN <#channel> [modes|ALL|-d]",
    ),
    cmd(
        "NOMODE",
        Smt,
        Smt,
        2,
        "NOMODE <ADD|REM> <#channel> [reason]",
    ),
    cmd("WHOIS", Op, Op, 1, "WHOIS <nick>"),
    cmd(
        "USERINFO",
        Op,
        Op,
        1,
        "USERINFO <account|server mask> [-cl]",
    ),
    cmd(
        "SCAN",
        Op,
        Op,
        2,
        "SCAN [-v] [-i] -h|-fh <host> | [-v] [-i] -n <realname>",
    ),
    cmd("CHANINFO", Op, Op, 1, "CHANINFO <#channel>"),
    cmd(
        "LIST",
        Op,
        Op,
        1,
        "LIST <glines|servers|nomodechannels|limits|channels|key|modes|topic|topicby> [arguments]",
    ),
    cmd("MAXUSERS", Op, Op, 0, "MAXUSERS"),
    cmd("STATUS", Coder, Coder, 0, "STATUS"),
    cmd("LASTCOM", Op, Op, 0, "LASTCOM [lines] [days]"),
    cmd("LASTCOMM", Op, Op, 0, "LASTCOMM [lines] [days]"),
    cmd("SAY", Coder, Coder, 3, "SAY <-s|-b> <#channel|nick> <text>"),
    cmd("DO", Coder, Coder, 3, "DO <-s|-b> <#channel|nick> <text>"),
    CommandInfo {
        need_op: false,
        ..cmd("ANNOUNCE", Uhs, Op, 1, "ANNOUNCE <message>")
    },
    cmd("SHUTDOWN", Coder, Coder, 1, "SHUTDOWN <reason>"),
    cmd("LISTIGNORES", Op, Op, 0, "LISTIGNORES"),
    cmd("REMIGNORE", Admin, Op, 1, "REMIGNORE <nick|host>"),
    cmd("JUPE", Admin, Op, 2, "JUPE <server> <reason>"),
    cmd("UNJUPE", Op, Op, 1, "UNJUPE <server>"),
];

/// Commands that hold another command's right, as GNUWorld registers them (ccontrol.cc:224-547 with commLevels.h): each
/// is a command of its own, with its own settings, but checks the bit of the other in the same mask, so granting or
/// removing either changes both. LISTUSERS registers `flg_LIST`, DO `flg_SAY`, REMGCHAN `flg_GCHAN` and LASTCOMM
/// `flg_LASTCOM`; TOPIC's `flg_TOPIC` (0x10000000) is checked against the access mask, where it is `flg_CLEARCHAN`,
/// and REOP's `flg_REOP` (0x400000) likewise is `flg_TRANS`.
const SHARED_RIGHTS: [(&str, &str); 6] = [
    ("LASTCOMM", "LASTCOM"),
    ("LISTUSERS", "LIST"),
    ("DO", "SAY"),
    ("REMGCHAN", "GCHAN"),
    ("TOPIC", "CLEARCHAN"),
    ("REOP", "TRANSLATE"),
];

/// The right `command` checks: its own name, or, for a command sharing another command's bit in GNUWorld, that command's.
pub fn right_name(command: &'static CommandInfo) -> &'static str {
    SHARED_RIGHTS
        .iter()
        .find(|(name, _)| *name == command.name)
        .map_or(command.name, |(_, right)| right)
}

/// The command with canonical name `name` (any case).
pub fn command_info(name: &str) -> Option<&'static CommandInfo> {
    COMMANDS.iter().find(|c| c.name.eq_ignore_ascii_case(name))
}

/// The command `word` names (any case) by its current name, as GNUWorld's `findCommandInMem` (ccontrol.cc:4353-4358):
/// the command renamed to `word` in the `commands` table (COMMANDS `-na`), else the command whose canonical name is
/// `word` unless it has been renamed. Disabled commands are returned too; the caller decides.
pub fn resolve(word: &str, store: &Snapshot) -> Option<&'static CommandInfo> {
    store
        .commands
        .values()
        .find(|s| {
            s.alias
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(word))
        })
        .and_then(|s| command_info(&s.name))
        .or_else(|| command_info(word).filter(|c| renamed(c, store).is_none()))
}

/// The command a message's first word runs, as GNUWorld's command map finds it (ccontrol.cc:778, 4343): by its current
/// name ([`resolve`]) or, as the map keeps the key a command was registered under, by its canonical name.
pub fn resolve_for_message(word: &str, store: &Snapshot) -> Option<&'static CommandInfo> {
    resolve(word, store).or_else(|| command_info(word))
}

/// The name `command` was renamed to in the `commands` table, if any.
fn renamed<'s>(command: &CommandInfo, store: &'s Snapshot) -> Option<&'s str> {
    store
        .commands
        .get(command.name)
        .and_then(|s| s.alias.as_deref())
}

/// The name `command` answers to: its new name if it was renamed, else its canonical name.
pub fn current_name<'s>(command: &'static CommandInfo, store: &'s Snapshot) -> &'s str {
    renamed(command, store).unwrap_or(command.name)
}

/// The usage reply of `command`, in GNUWorld's form (`Usage:  <name> <arguments>`), under the name it answers to.
pub fn usage(command: &'static CommandInfo, store: &Snapshot) -> String {
    let arguments = command
        .syntax
        .strip_prefix(command.name)
        .unwrap_or(command.syntax);
    format!("Usage:  {}{arguments}", current_name(command, store))
}

/// Whether `oper` holds the right `command`: its per-oper override if it has one, else whether its level reaches the
/// command's default level. Unknown commands are never held.
pub fn has_right(oper: &Oper, command: &str, store: &Snapshot) -> bool {
    let Some(info) = command_info(command) else {
        return false;
    };
    if let Some(r) = store
        .rights
        .get(&oper.id)
        .and_then(|rights| rights.get(right_name(info)))
    {
        return r.granted;
    }
    oper.level >= info.level.as_i16()
}

/// Whether `oper` is suspended at `now` (unix ms). A suspension whose end has passed no longer counts, though the row
/// keeps it until the maintenance timer clears it.
pub fn suspended(oper: &Oper, now: i64) -> bool {
    oper.suspended_until.is_some_and(|until| until > now)
}

/// Whether two optional server names are the same (ASCII case-insensitive; two missing servers are the same).
fn same_server(a: Option<&str>, b: Option<&str>) -> bool {
    a.unwrap_or("").eq_ignore_ascii_case(b.unwrap_or(""))
}

/// The refusals of one oper management command, in GNUWorld's words for that command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusals {
    /// Below SMT: the target's level is not lower than the actor's.
    pub not_lower: &'static str,
    /// From SMT up: the target's level is higher than the actor's.
    pub higher: &'static str,
    /// Below SMT: the target belongs to another server; `None` where the command does not check the server.
    pub other_server: Option<&'static str>,
}

/// MODUSER's refusals.
pub const MODUSER: Refusals = Refusals {
    not_lower: "You can't modify a user who has a higher or equal level to your own.",
    higher: "You can't modify a user who has a higher level than your own.",
    other_server: Some("You can only modify a user who is associated to the same server as you."),
};

/// SUSPEND's refusals; GNUWorld does not check the server here.
pub const SUSPEND: Refusals = Refusals {
    not_lower: "You can't suspend a user who has a higher or equal level to your own",
    higher: "You can't suspend a user who has a higher level than your own",
    other_server: None,
};

/// UNSUSPEND's refusals; GNUWorld does not check the server here.
pub const UNSUSPEND: Refusals = Refusals {
    not_lower: "You can't unsuspend a user who has a higher or equal access level than you.",
    higher: "You can't unsuspend a user who has a higher level than you.",
    other_server: None,
};

/// ADDCOMMAND's refusals.
pub const ADDCOMMAND: Refusals = Refusals {
    not_lower: "You can't modify a user who has an equal or higher access level than you",
    higher: "You can't modify a user who has a higher access level than you",
    other_server: Some("You can only modify a user who is associated with the same server as you"),
};

/// REMCOMMAND's refusals.
pub const REMCOMMAND: Refusals = Refusals {
    not_lower: "You can't modify a user who has an equal or higher access level to your own.",
    higher: "You can't modify a user who has a higher access level than you.",
    other_server: Some("You can only modify a user who is associated with the same server as you"),
};

/// Whether `actor` may manage an oper of `target_level` on `target_server`, by GNUWorld's rule: below SMT the target
/// must be of a lower level (and, where the command checks it, of the actor's server); from SMT up only a higher
/// level is refused, so an SMT manages SMTs and a CODER every oper. `refusals` words the answer.
pub fn may_manage(
    actor: &Oper,
    target_level: Level,
    target_server: Option<&str>,
    refusals: &Refusals,
) -> Result<(), &'static str> {
    let below_smt = actor.level < Level::Smt.as_i16();
    if below_smt && actor.level <= target_level.as_i16() {
        return Err(refusals.not_lower);
    }
    if actor.level < target_level.as_i16() {
        return Err(refusals.higher);
    }
    if below_smt
        && let Some(refusal) = refusals.other_server
        && !same_server(actor.server.as_deref(), target_server)
    {
        return Err(refusal);
    }
    Ok(())
}

/// Whether `actor` may MODUSER `target`: [`may_manage`] with [`MODUSER`]'s words, except that an oper below SMT may
/// change its own options (its own level and rights stay guarded by [`may_update_access`] and
/// [`may_update_level`]).
pub fn may_moduser(actor: &Oper, target: &Oper) -> Result<(), &'static str> {
    let level = Level::from_i16(target.level).unwrap_or(Level::Uhs);
    if actor.id == target.id {
        return Ok(());
    }
    may_manage(actor, level, target.server.as_deref(), &MODUSER)
}

/// Whether `actor` may reset the rights of an oper of `target_level` to its level's (MODUSER `-ua`): below CODER the
/// target must be of a lower level.
pub fn may_update_access(actor: &Oper, target_level: Level) -> Result<(), &'static str> {
    if actor.level < Level::Coder.as_i16() && actor.level <= target_level.as_i16() {
        return Err(
            "You can't update an access for a user who has a higher or equal level to your own.",
        );
    }
    Ok(())
}

/// Whether `actor` may set an oper's level to `new` (MODUSER `-uf`): below CODER `new` must be lower than the actor's
/// own level.
pub fn may_update_level(actor: &Oper, new: Level) -> Result<(), &'static str> {
    if actor.level < Level::Coder.as_i16() && actor.level <= new.as_i16() {
        return Err("You can't update the flags to a higher or equal level than your own.");
    }
    Ok(())
}

/// Whether `actor` may add an oper of `level` (ADDUSER): ADMIN and above; below SMT only a lower level, from SMT up
/// up to its own level.
pub fn may_adduser(actor: &Oper, level: Level) -> Result<(), &'static str> {
    if actor.level < Level::Admin.as_i16() {
        return Err("Sorry, but only admins+ can add new opers");
    }
    if actor.level < Level::Smt.as_i16() && actor.level <= level.as_i16() {
        return Err("Sorry, but you can't add an oper with a higher or equal access to your own");
    }
    if actor.level < level.as_i16() {
        return Err("Sorry, but you can't add an oper with a higher access than your own");
    }
    Ok(())
}

/// Whether `actor` may remove an oper of `target_level` on `target_server` (REMUSER): below CODER only a lower level,
/// and below SMT only of the actor's server. A CODER may remove anyone.
pub fn may_remuser(
    actor: &Oper,
    target_level: Level,
    target_server: Option<&str>,
) -> Result<(), &'static str> {
    if actor.level < Level::Coder.as_i16() && actor.level <= target_level.as_i16() {
        // REMUSERCommand.cc:61-62: the two pieces join with two spaces.
        return Err("You can't remove an oper who has a higher or equal  access level to you.");
    }
    if actor.level < Level::Smt.as_i16() && !same_server(actor.server.as_deref(), target_server) {
        return Err("You can't remove opers from other servers");
    }
    Ok(())
}

/// Whether `actor` may grant `command` to an oper of `target_level`: the actor must hold the right itself (a CODER
/// may grant any command, even one it was denied), and the target's level must reach the command's grant floor
/// (`min_level`, overridable in the `commands` table).
pub fn may_grant(
    actor: &Oper,
    command: &CommandInfo,
    target_level: Level,
    store: &Snapshot,
) -> Result<(), &'static str> {
    if actor.level < Level::Coder.as_i16() && !has_right(actor, command.name, store) {
        return Err("You must have access to a command in order to add it.");
    }
    let min_level = store
        .commands
        .get(command.name)
        .and_then(|s| s.min_level)
        .unwrap_or(command.min_level.as_i16());
    if min_level > target_level.as_i16() {
        return Err(
            "The minimum level required to use this command is higher than the one the oper has",
        );
    }
    Ok(())
}

/// Whether `actor` may set an oper's server (ADDUSER with a server, MODUSER `-s`): SMT and above.
pub fn may_set_server(actor: &Oper) -> Result<(), &'static str> {
    if actor.level < Level::Smt.as_i16() {
        return Err("Sorry, only SMT+ can specify a server name");
    }
    Ok(())
}

/// Whether `actor` may use the bulk forms (`-allopers`, `-alladmins`, `-allsmts`, `-allcoders`): CODER only. The
/// refusal is meant to follow the flag, as in `-allopers: This is coder level`.
pub fn may_bulk(actor: &Oper) -> Result<(), &'static str> {
    if actor.level < Level::Coder.as_i16() {
        return Err("This is coder level");
    }
    Ok(())
}

/// What to do with a message to the pseudo-user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateResult {
    /// Drop it.
    Ignore {
        /// Charge the sender flood points.
        flood: bool,
    },
    /// Answer a CTCP request with this NOTICE text (CTCP-quoted).
    Ctcp(String),
    /// Refuse with this text, sent the way the oper takes replies (NOTICE for a sender that is no oper).
    Reply(String),
    /// Run `command` for `oper` with the words after the command name.
    Run {
        /// The sender's oper record.
        oper: Box<Oper>,
        /// The command, resolved from its name.
        command: &'static CommandInfo,
        /// The words after the command name.
        args: Vec<String>,
        /// The effective `no_log` (override or default): skip the audit and msgchan log.
        no_log: bool,
    },
    /// `command` passed every check but has too few arguments: as in GNUWorld, the line is logged like a command that
    /// runs (unless `no_log`) and answered with the command's [`usage`].
    Usage {
        /// The sender's oper record.
        oper: Box<Oper>,
        /// The command, resolved from its name.
        command: &'static CommandInfo,
        /// The words after the command name.
        args: Vec<String>,
        /// The effective `no_log` (override or default): skip the audit and msgchan log.
        no_log: bool,
    },
}

/// The refusal of an IRC operator whose services account is no oper of the service (GNUWorld's "you must be
/// authenticated", for account-only identification).
pub const NOT_AN_OPER: &str = "Sorry, you must be logged in to an oper account to run this command";

/// The CTCP quoting character.
const CTCP: char = '\u{1}';

/// The gate every message to the pseudo-user passes before a command runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gate;

impl Gate {
    /// Checks `msg` against the network state `snapshot` and the cached tables `store` at `now` (unix ms).
    ///
    /// Only PRIVMSGs to the pseudo-user (directly or as `name@member`) are considered. A sender whose services
    /// account matches no oper is ignored with flood points (an empty line without), unless it is an IRC operator:
    /// then an unknown command is answered `Unknown command` and any other [`NOT_AN_OPER`], without flood points. For
    /// an oper, a CTCP is answered as [`ctcp_reply`] says; then, in GNUWorld's order (ccontrol.cc:778-829): an
    /// unknown command; a command that needs an IRC operator from a sender that is not one (ignored with flood
    /// points); an oper whose own `need_op` flag is set and who is not an IRC operator; a missing right; a suspension;
    /// a disabled command, each refused with its notice to the senders GNUWorld tells and silently to the others;
    /// and too few arguments ([`GateResult::Usage`]). A service (+k) is never told anything.
    pub fn check(
        &self,
        msg: &InboundMessage,
        snapshot: &State,
        store: &Snapshot,
        now: i64,
    ) -> GateResult {
        if msg.kind != MsgKind::Privmsg || matches!(msg.target, InboundTarget::Channel(_)) {
            return GateResult::Ignore { flood: false };
        }
        let Some(user) = snapshot.users.get(&msg.from) else {
            // The sender is already gone; there is no one to answer or charge.
            return GateResult::Ignore { flood: false };
        };
        let irc_operator = user.oper.is_some();
        // A service (+k) is never answered (ccontrol.cc:779-829).
        let service = user.umodes.chserv;
        let silent = GateResult::Ignore { flood: false };
        // The account's ID must be the oper's (Snapshot::identify): a re-registered account is no oper.
        let oper = store.oper_of(user);
        let ctcp = msg.text.starts_with(CTCP);
        let mut words = msg.text.split_whitespace();
        let word = words.next();
        let Some(oper) = oper else {
            // IRC operators are never charged flood points; neither is an empty line (ccontrol.cc:755-758).
            return match word {
                Some(_) if service && !ctcp => silent,
                Some(word) if irc_operator && !ctcp => match resolve_for_message(word, store) {
                    Some(_) => GateResult::Reply(NOT_AN_OPER.to_owned()),
                    None => GateResult::Reply("Unknown command".to_owned()),
                },
                Some(_) => GateResult::Ignore {
                    flood: !irc_operator,
                },
                None => silent,
            };
        };
        if let Some(body) = msg.text.strip_prefix(CTCP) {
            return ctcp_reply(body).map_or(silent, GateResult::Ctcp);
        }
        let Some(word) = word else {
            return silent;
        };
        let reply = |text: &str| GateResult::Reply(text.to_owned());
        let Some(command) = resolve_for_message(word, store) else {
            // ccontrol.cc:781-786.
            return if service {
                silent
            } else {
                reply("Unknown command")
            };
        };
        let setting = store.commands.get(command.name);
        let need_op = setting.and_then(|s| s.need_op).unwrap_or(command.need_op);
        if need_op && !irc_operator {
            return GateResult::Ignore { flood: true };
        }
        // ccontrol.cc:810-829: each refusal goes only to the senders GNUWorld tells.
        if oper.need_op && !irc_operator {
            return if service {
                silent
            } else {
                reply("You must be oper'd to use this command")
            };
        }
        if !has_right(oper, command.name, store) {
            return if !service && irc_operator {
                reply("You don't have access to that command")
            } else {
                silent
            };
        }
        if suspended(oper, now) {
            // GNUWorld's condition is inverted (only a service that is an IRC operator is told), a bug: the port
            // tells the senders it tells of the other refusals, IRC operators that are no service.
            return if !service && irc_operator {
                reply("Sorry, you are suspended")
            } else {
                silent
            };
        }
        if setting.is_some_and(|s| s.disabled) {
            return if !service && irc_operator {
                reply("Sorry, this command is currently disabled")
            } else {
                silent
            };
        }
        let args: Vec<String> = words.map(str::to_owned).collect();
        let oper = Box::new(oper.clone());
        let no_log = setting.and_then(|s| s.no_log).unwrap_or(command.no_log);
        if args.len() < command.min_args {
            return GateResult::Usage {
                oper,
                command,
                args,
                no_log,
            };
        }
        GateResult::Run {
            oper,
            command,
            args,
            no_log,
        }
    }
}

/// The answer to a CTCP request from an oper or an IRC operator, as GNUWorld's `ccontrol::OnCTCP` (ccontrol.cc:1023-1046)
/// gives it: `body` is the text after the opening quote character. As in `msg_P` (msg_P.cc:243-264) the CTCP is the
/// text up to the next quote character and its message the text after the one following; the command is the CTCP's
/// first word, compared case-sensitively. The reply is a CTCP of the whole CTCP followed by the answer
/// (`xClient::ctcpText`, client.cc:268-276). `None`: no answer.
pub fn ctcp_reply(body: &str) -> Option<String> {
    let pieces: Vec<&str> = body.split(CTCP).filter(|p| !p.is_empty()).collect();
    // msg_P.cc:247-250: nothing between the quotes reaches no handler.
    let ctcp = *pieces.first()?;
    let message = pieces
        .get(2..)
        .map_or_else(String::new, |p| p.join("\u{1}"));
    let answer = match ctcp.split_whitespace().next() {
        None => "Error Aren't we missing something?".to_owned(),
        Some("PING") => message,
        Some("GENDER") => "Thats a question i am still trying to find the answer to".to_owned(),
        Some("SEX") => "Sorry i am booked till the end of the year".to_owned(),
        Some("POLICE") => "Oh crap! where would i hide the drugs now?".to_owned(),
        // GNUWorld's " CControl version 2.B1 release date: 11th December, 2013", naming RustWorld.
        Some("VERSION") => version(),
        Some(_) => return None,
    };
    Some(if answer.is_empty() {
        format!("{CTCP}{ctcp}{CTCP}")
    } else {
        format!("{CTCP}{ctcp} {answer}{CTCP}")
    })
}

/// The CTCP VERSION answer.
pub fn version() -> String {
    format!("RustWorld CControl {}", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_mesh::testkit::StateBuilder;
    use rustworld_mesh::{InboundMessage, InboundTarget, MessageId, MsgKind, SessionId, State};

    use super::*;
    use crate::store::{CommandSetting, OperRight};

    const NOW: i64 = 1_000_000;

    fn oper(id: i32, account: &str, level: Level, server: Option<&str>) -> Oper {
        Oper {
            id,
            account: account.to_owned(),
            account_id: Some(i64::from(id)),
            level: level.as_i16(),
            server: server.map(str::to_owned),
            need_op: true,
            auto_op: false,
            get_logs: false,
            use_notice: true,
            email: None,
            suspended_until: None,
            suspend_level: None,
            suspended_by: None,
            suspend_reason: None,
            created_at: 0,
            updated_at: 0,
            updated_by: None,
        }
    }

    fn store_with(opers: &[Oper]) -> Snapshot {
        Snapshot {
            opers: opers
                .iter()
                .map(|o| (o.account.clone(), o.clone()))
                .collect(),
            ..Snapshot::default()
        }
    }

    fn set_right(store: &mut Snapshot, oper_id: i32, command: &str, granted: bool) {
        store.rights.entry(oper_id).or_default().insert(
            command.to_owned(),
            OperRight {
                oper_id,
                command: command.to_owned(),
                granted,
            },
        );
    }

    fn setting(name: &str) -> CommandSetting {
        CommandSetting {
            name: name.to_owned(),
            alias: None,
            disabled: false,
            need_op: None,
            no_log: None,
            min_level: None,
        }
    }

    fn set_command(store: &mut Snapshot, s: CommandSetting) {
        store.commands.insert(s.name.clone(), s);
    }

    /// Session 1 `alice` (account `Alice`, IRC operator), 2 `bob` (account `bob`, not an IRC operator), 3 `carol`
    /// (no account), 4 `dave` (account `dave`, IRC operator, not an oper of the service).
    fn net() -> State {
        StateBuilder::new()
            .user(1, "alice", "a", "a.example", "10.0.0.1")
            .account(1, "Alice", 1, 0)
            .oper(1, "opers")
            .user(2, "bob", "b", "b.example", "10.0.0.2")
            .account(2, "bob", 2, 0)
            .user(3, "carol", "c", "c.example", "10.0.0.3")
            .user(4, "dave", "d", "d.example", "10.0.0.4")
            .account(4, "dave", 4, 0)
            .oper(4, "opers")
            .build()
    }

    fn msg(from: u128, text: &str) -> InboundMessage {
        InboundMessage {
            id: MessageId(1),
            from: SessionId(from),
            from_nick: "x".to_owned(),
            from_account: None,
            secure: false,
            target: InboundTarget::Pseudo(SessionId(99)),
            kind: MsgKind::Privmsg,
            text: text.to_owned(),
            seen_by: Vec::new(),
        }
    }

    /// `alice` is a CODER, `bob` an OPER.
    fn opers() -> Snapshot {
        store_with(&[
            oper(1, "alice", Level::Coder, None),
            oper(2, "bob", Level::Oper, Some("hub.example")),
        ])
    }

    fn check(store: &Snapshot, from: u128, text: &str) -> GateResult {
        Gate.check(&msg(from, text), &net(), store, NOW)
    }

    fn reply(text: &str) -> GateResult {
        GateResult::Reply(text.to_owned())
    }

    fn run_args(r: GateResult) -> (&'static str, Vec<String>, bool) {
        match r {
            GateResult::Run {
                command,
                args,
                no_log,
                ..
            } => (command.name, args, no_log),
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn level_parse_and_display() {
        for (s, l) in [
            ("uhs", Level::Uhs),
            ("OPER", Level::Oper),
            ("Admin", Level::Admin),
            ("smt", Level::Smt),
            ("CoDeR", Level::Coder),
        ] {
            assert_eq!(Level::parse(s), Some(l));
            assert_eq!(l.to_string(), s.to_ascii_uppercase());
            assert_eq!(Level::from_i16(l.as_i16()), Some(l));
        }
        assert_eq!(Level::parse("root"), None);
        assert_eq!(Level::from_i16(0), None);
        assert_eq!(Level::from_i16(6), None);
        assert_eq!(Level::Uhs.as_i16(), 1);
        assert_eq!(Level::Coder.as_i16(), 5);
        assert!(Level::Uhs < Level::Oper && Level::Smt < Level::Coder);
    }

    #[test]
    fn table_lists_every_ported_command_once() {
        let names = [
            "HELP",
            "COMMANDS",
            "ADDUSER",
            "REMUSER",
            "MODUSER",
            "ADDCOMMAND",
            "REMCOMMAND",
            "SUSPEND",
            "UNSUSPEND",
            "LISTUSERS",
            "GLINE",
            "FORCEGLINE",
            "SGLINE",
            "REMGLINE",
            "REMSGLINE",
            "SCANGLINE",
            "GCHAN",
            "REMGCHAN",
            "SCHANGLINE",
            "FORCECHANGLINE",
            "LIMITS",
            "CONFIG",
            "ADDSERVER",
            "REMSERVER",
            "LEARNNET",
            "CHECKNET",
            "MODE",
            "OP",
            "DEOP",
            "MODERATE",
            "UNMODERATE",
            "INVITE",
            "KICK",
            "TOPIC",
            "REOP",
            "TRANSLATE",
            "CLEARCHAN",
            "NOMODE",
            "WHOIS",
            "USERINFO",
            "SCAN",
            "CHANINFO",
            "LIST",
            "MAXUSERS",
            "STATUS",
            "LASTCOM",
            "LASTCOMM",
            "SAY",
            "DO",
            "ANNOUNCE",
            "SHUTDOWN",
            "LISTIGNORES",
            "REMIGNORE",
            "JUPE",
            "UNJUPE",
        ];
        assert_eq!(COMMANDS.len(), names.len());
        for n in names {
            let c = command_info(n).unwrap_or_else(|| panic!("{n} missing"));
            assert_eq!(c.name, n);
            assert!(c.syntax.starts_with(n), "{n}: {}", c.syntax);
        }
        assert_eq!(command_info("gline").unwrap().name, "GLINE");
        assert!(command_info("LOGIN").is_none());
        assert_eq!(command_info("translate").unwrap().level, Level::Oper);
    }

    /// Spot checks of the default levels against GNUWorld's default masks: HELP is in the UHS access mask and
    /// ANNOUNCE in the UHS saccess mask; GLINE, MODUSER and CLEARCHAN in the OPER access mask; SCAN in the OPER
    /// saccess mask; TOPIC and LISTUSERS are OPER; REOP is OPER; JUPE, SUSPEND and ADDUSER first appear in the
    /// ADMIN access mask, FORCEGLINE and REMIGNORE in the ADMIN saccess mask; ADDSERVER first appears in the SMT access
    /// mask, NOMODE, LEARNNET and REMSERVER in the SMT saccess mask; COMMANDS, CONFIG, SAY, LIMITS and SGLINE only in
    /// the CODER saccess mask.
    #[test]
    fn default_levels_match_gnuworld_masks() {
        for (name, level) in [
            ("HELP", Level::Uhs),
            ("ANNOUNCE", Level::Uhs),
            ("GLINE", Level::Oper),
            ("MODUSER", Level::Oper),
            ("CLEARCHAN", Level::Oper),
            ("TOPIC", Level::Oper),
            ("SCAN", Level::Oper),
            ("LISTUSERS", Level::Oper),
            ("REOP", Level::Oper),
            ("JUPE", Level::Admin),
            ("SUSPEND", Level::Admin),
            ("ADDUSER", Level::Admin),
            ("FORCEGLINE", Level::Admin),
            ("REMIGNORE", Level::Admin),
            ("ADDSERVER", Level::Smt),
            ("NOMODE", Level::Smt),
            ("LEARNNET", Level::Smt),
            ("REMSERVER", Level::Smt),
            ("COMMANDS", Level::Coder),
            ("CONFIG", Level::Coder),
            ("SAY", Level::Coder),
            ("LIMITS", Level::Coder),
            ("SGLINE", Level::Coder),
        ] {
            assert_eq!(command_info(name).unwrap().level, level, "{name}");
        }
    }

    #[test]
    fn registration_defaults() {
        for c in COMMANDS {
            let free = c.name == "HELP" || c.name == "ANNOUNCE";
            assert_eq!(c.need_op, !free, "{} need_op", c.name);
            assert_eq!(c.no_log, c.name == "HELP", "{} no_log", c.name);
        }
        assert_eq!(command_info("GLINE").unwrap().min_level, Level::Oper);
        assert_eq!(command_info("LIMITS").unwrap().min_level, Level::Oper);
        assert_eq!(command_info("NOMODE").unwrap().min_level, Level::Smt);
        for n in [
            "SGLINE",
            "REMSGLINE",
            "GCHAN",
            "REMGCHAN",
            "SCHANGLINE",
            "STATUS",
            "SHUTDOWN",
            "CONFIG",
            "SAY",
            "DO",
        ] {
            assert_eq!(command_info(n).unwrap().min_level, Level::Coder, "{n}");
        }
    }

    #[test]
    fn rights_follow_the_level() {
        let store = opers();
        let bob = store.opers["bob"].clone();
        assert!(has_right(&bob, "GLINE", &store));
        assert!(has_right(&bob, "gline", &store));
        assert!(has_right(&bob, "HELP", &store));
        assert!(!has_right(&bob, "ADDUSER", &store));
        assert!(!has_right(&bob, "NOSUCH", &store));
        let alice = store.opers["alice"].clone();
        assert!(COMMANDS.iter().all(|c| has_right(&alice, c.name, &store)));
    }

    #[test]
    fn overrides_grant_beyond_and_deny_below_the_level() {
        let mut store = opers();
        set_right(&mut store, 2, "ADDUSER", true);
        set_right(&mut store, 2, "GLINE", false);
        set_right(&mut store, 1, "SHUTDOWN", false);
        let bob = store.opers["bob"].clone();
        assert!(has_right(&bob, "ADDUSER", &store));
        assert!(!has_right(&bob, "GLINE", &store));
        assert!(has_right(&bob, "KICK", &store));
        let alice = store.opers["alice"].clone();
        assert!(!has_right(&alice, "SHUTDOWN", &store));
    }

    #[test]
    fn suspension_counts_until_it_ends() {
        let mut o = oper(1, "alice", Level::Oper, None);
        assert!(!suspended(&o, NOW));
        o.suspended_until = Some(NOW + 1);
        assert!(suspended(&o, NOW));
        o.suspended_until = Some(NOW);
        assert!(!suspended(&o, NOW));
        o.suspended_until = Some(NOW - 1);
        assert!(!suspended(&o, NOW));
    }

    #[test]
    fn gate_runs_a_command() {
        let r = check(&opers(), 1, "gline  *@bad.example 1h  spam here");
        match &r {
            GateResult::Run { oper, .. } => assert_eq!(oper.account, "alice"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            run_args(r),
            (
                "GLINE",
                vec![
                    "*@bad.example".to_owned(),
                    "1h".to_owned(),
                    "spam".to_owned(),
                    "here".to_owned()
                ],
                false
            )
        );
        // HELP is not logged by default.
        assert_eq!(run_args(check(&opers(), 1, "HELP")), ("HELP", vec![], true));
    }

    #[test]
    fn gate_ignores_non_opers_with_flood_points() {
        // No account; a session not in the state.
        assert_eq!(
            check(&opers(), 3, "HELP"),
            GateResult::Ignore { flood: true }
        );
        assert_eq!(
            check(&opers(), 3, "\u{1}VERSION\u{1}"),
            GateResult::Ignore { flood: true }
        );
        assert_eq!(
            check(&opers(), 77, "HELP"),
            GateResult::Ignore { flood: false }
        );
    }

    #[test]
    fn gate_tells_irc_operators_without_an_oper_record() {
        // dave is an IRC operator whose account is no oper: told so, never charged.
        assert_eq!(check(&opers(), 4, "HELP"), reply(NOT_AN_OPER));
        assert_eq!(check(&opers(), 4, "gline *@x 1h r"), reply(NOT_AN_OPER));
        assert_eq!(
            NOT_AN_OPER,
            "Sorry, you must be logged in to an oper account to run this command"
        );
        assert_eq!(check(&opers(), 4, "NOSUCH"), reply("Unknown command"));
        assert_eq!(
            check(&opers(), 4, "\u{1}VERSION\u{1}"),
            GateResult::Ignore { flood: false }
        );
        assert_eq!(
            check(&opers(), 4, "  "),
            GateResult::Ignore { flood: false }
        );
    }

    #[test]
    fn gate_ignores_notices_channel_messages_and_empty_text() {
        let store = opers();
        let mut m = msg(1, "HELP");
        m.kind = MsgKind::Notice;
        assert_eq!(
            Gate.check(&m, &net(), &store, NOW),
            GateResult::Ignore { flood: false }
        );
        let mut m = msg(1, "HELP");
        m.target = InboundTarget::Channel("#opers".to_owned());
        assert_eq!(
            Gate.check(&m, &net(), &store, NOW),
            GateResult::Ignore { flood: false }
        );
        let mut m = msg(1, "HELP");
        m.target = InboundTarget::Stealth("uworld".to_owned());
        assert!(matches!(
            Gate.check(&m, &net(), &store, NOW),
            GateResult::Run { .. }
        ));
        assert_eq!(check(&store, 1, "   "), GateResult::Ignore { flood: false });
    }

    /// ccontrol.cc:1023-1046 with msg_P.cc:243-264 and client.cc:268-276: PING echoed, GENDER, SEX, POLICE and
    /// VERSION answered after the CTCP, an empty CTCP answered with the error text; case-sensitive; anything else
    /// unanswered.
    #[test]
    fn gate_answers_ctcps_as_gnuworld() {
        let store = opers();
        let ctcp = |s: &str| GateResult::Ctcp(s.to_owned());
        assert_eq!(
            check(&store, 1, "\u{1}PING 12345\u{1}"),
            ctcp("\u{1}PING 12345\u{1}")
        );
        assert_eq!(
            check(&store, 1, "\u{1}GENDER\u{1}"),
            ctcp("\u{1}GENDER Thats a question i am still trying to find the answer to\u{1}")
        );
        assert_eq!(
            check(&store, 1, "\u{1}SEX\u{1}"),
            ctcp("\u{1}SEX Sorry i am booked till the end of the year\u{1}")
        );
        assert_eq!(
            check(&store, 1, "\u{1}POLICE\u{1}"),
            ctcp("\u{1}POLICE Oh crap! where would i hide the drugs now?\u{1}")
        );
        // GNUWorld's text form, naming RustWorld (" CControl version 2.B1 release date: ...").
        assert_eq!(
            check(&store, 1, "\u{1}VERSION\u{1}"),
            ctcp(&format!(
                "\u{1}VERSION RustWorld CControl {}\u{1}",
                env!("CARGO_PKG_VERSION")
            ))
        );
        assert_eq!(
            check(&store, 1, "\u{1} \u{1}"),
            ctcp("\u{1}  Error Aren't we missing something?\u{1}")
        );
        for other in [
            "\u{1}TIME\u{1}",
            "\u{1}ping\u{1}",
            "\u{1}version\u{1}",
            "\u{1}ACTION waves\u{1}",
            "\u{1}\u{1}",
            "\u{1}",
        ] {
            assert_eq!(
                check(&store, 1, other),
                GateResult::Ignore { flood: false },
                "{other:?}"
            );
        }
    }

    /// The store of [`opers`] with bob not needing to be an IRC operator.
    fn bob_without_need_op() -> Snapshot {
        let mut store = opers();
        store.opers.get_mut("bob").unwrap().need_op = false;
        store
    }

    /// ccontrol.cc:822-824: GNUWorld's condition is inverted, so only a service (+k) that is an IRC operator is told
    /// it is suspended. The port fixes the bug: an IRC operator that is no service is told, anyone else is refused in
    /// silence, and charged nothing.
    #[test]
    fn gate_refuses_suspended_opers_until_the_suspension_ends() {
        let mut store = bob_without_need_op();
        let silent = GateResult::Ignore { flood: false };
        store.opers.get_mut("bob").unwrap().suspended_until = Some(NOW + 60_000);
        // bob is no IRC operator.
        assert_eq!(check(&store, 2, "HELP"), silent);
        // GNUWorld's order: an unknown command and a missing right come first.
        assert_eq!(check(&store, 2, "NOSUCH"), reply("Unknown command"));
        assert_eq!(check(&store, 2, "ANNOUNCE x"), silent);
        // alice is an IRC operator: told.
        store.opers.get_mut("alice").unwrap().suspended_until = Some(NOW + 60_000);
        assert_eq!(
            check(&store, 1, "WHOIS bob"),
            reply("Sorry, you are suspended")
        );
        // A +k IRC operator is never answered.
        let mut net = net();
        net.users.get_mut(&SessionId(1)).unwrap().umodes.chserv = true;
        assert_eq!(Gate.check(&msg(1, "WHOIS bob"), &net, &store, NOW), silent);
        store.opers.get_mut("bob").unwrap().suspended_until = Some(NOW - 1);
        assert!(matches!(check(&store, 2, "HELP"), GateResult::Run { .. }));
    }

    /// ccontrol.cc:778-786, 812-829: a service (+k) is never answered; `You must be oper'd`, `You don't have access`
    /// and `currently disabled` go only to the senders GNUWorld tells: the last two to IRC operators only.
    #[test]
    fn gate_refusals_reach_only_whom_gnuworld_tells() {
        let mut store = bob_without_need_op();
        let silent = GateResult::Ignore { flood: false };
        // bob is no IRC operator: refused without a word.
        set_right(&mut store, 2, "ANNOUNCE", false);
        assert_eq!(check(&store, 2, "ANNOUNCE x"), silent);
        set_right(&mut store, 2, "ANNOUNCE", true);
        set_command(
            &mut store,
            CommandSetting {
                disabled: true,
                ..setting("ANNOUNCE")
            },
        );
        assert_eq!(check(&store, 2, "ANNOUNCE x"), silent);
        // A +k service: nothing at all.
        let mut net = net();
        net.users.get_mut(&SessionId(1)).unwrap().umodes.chserv = true;
        let gate =
            |text: &str, store: &Snapshot, net: &State| Gate.check(&msg(1, text), net, store, NOW);
        assert_eq!(gate("NOSUCH", &store, &net), silent);
        assert_eq!(gate("ANNOUNCE x", &store, &net), silent);
        set_right(&mut store, 1, "WHOIS", false);
        assert_eq!(gate("WHOIS bob", &store, &net), silent);
        store.opers.get_mut("alice").unwrap().need_op = true;
        net.users.get_mut(&SessionId(1)).unwrap().oper = None;
        assert_eq!(gate("HELP", &store, &net), silent);
        // An empty line from a non-oper is not charged (ccontrol.cc:755-758).
        assert_eq!(check(&store, 3, "   "), silent);
    }

    #[test]
    fn gate_refuses_unknown_and_disabled_commands() {
        let mut store = opers();
        assert_eq!(check(&store, 1, "NOSUCH"), reply("Unknown command"));
        assert_eq!(
            check(&store, 1, "LOGIN alice secret"),
            reply("Unknown command")
        );
        set_command(
            &mut store,
            CommandSetting {
                disabled: true,
                ..setting("WHOIS")
            },
        );
        let disabled = reply("Sorry, this command is currently disabled");
        assert_eq!(check(&store, 1, "WHOIS bob"), disabled);
        // The disabled check comes after the right check.
        set_right(&mut store, 1, "WHOIS", false);
        assert_eq!(
            check(&store, 1, "WHOIS bob"),
            reply("You don't have access to that command")
        );
    }

    #[test]
    fn gate_follows_renamed_commands() {
        let mut store = opers();
        set_command(
            &mut store,
            CommandSetting {
                alias: Some("GL".to_owned()),
                ..setting("GLINE")
            },
        );
        assert_eq!(run_args(check(&store, 1, "gl *@x 1h r")).0, "GLINE");
        // GNUWorld's command map keeps the old key (ccontrol.cc:671-681, 4343): the canonical name still runs it.
        assert_eq!(run_args(check(&store, 1, "GLINE *@x 1h r")).0, "GLINE");
        assert_eq!(resolve_for_message("gline", &store).unwrap().name, "GLINE");
        assert_eq!(resolve("gl", &store).unwrap().name, "GLINE");
        assert!(resolve("gline", &store).is_none());
        assert!(resolve("nope", &store).is_none());
        assert_eq!(current_name(command_info("GLINE").unwrap(), &store), "GL");
        assert_eq!(current_name(command_info("KICK").unwrap(), &store), "KICK");
        // A disabled command is disabled under its new name.
        set_command(
            &mut store,
            CommandSetting {
                alias: Some("GL".to_owned()),
                disabled: true,
                ..setting("GLINE")
            },
        );
        assert_eq!(
            check(&store, 1, "GL *@x 1h r"),
            reply("Sorry, this command is currently disabled")
        );
    }

    /// LASTCOMM is a command of its own, as GNUWorld registers it: its own settings, its own name to rename or
    /// disable, the same handler as LASTCOM, and LASTCOM's right.
    #[test]
    fn lastcomm_is_its_own_command_with_lastcom_right() {
        let mut store = opers();
        let lastcomm = command_info("LASTCOMM").unwrap();
        assert_eq!(resolve("lastcomm", &store).unwrap().name, "LASTCOMM");
        assert_eq!(run_args(check(&store, 1, "LASTCOMM 5")).0, "LASTCOMM");
        assert_eq!(right_name(lastcomm), "LASTCOM");
        assert_eq!(right_name(command_info("LASTCOM").unwrap()), "LASTCOM");
        assert_eq!(right_name(command_info("GLINE").unwrap()), "GLINE");
        // Renaming or disabling LASTCOM leaves LASTCOMM alone.
        set_command(
            &mut store,
            CommandSetting {
                alias: Some("LC".to_owned()),
                disabled: true,
                ..setting("LASTCOM")
            },
        );
        assert!(resolve("LASTCOM", &store).is_none());
        assert_eq!(run_args(check(&store, 1, "LASTCOMM 5")).0, "LASTCOMM");
        // Denying LASTCOM's right denies both; LASTCOMM has no right of its own.
        assert!(has_right(&store.opers["bob"], "LASTCOMM", &store));
        set_right(&mut store, 2, "LASTCOM", false);
        assert!(!has_right(&store.opers["bob"], "LASTCOMM", &store));
        assert!(!has_right(&store.opers["bob"], "LASTCOM", &store));
        set_right(&mut store, 2, "LASTCOM", true);
        set_right(&mut store, 2, "LASTCOMM", false);
        assert!(has_right(&store.opers["bob"], "LASTCOMM", &store));
    }

    /// ccontrol.cc:224-547 with commLevels.h: LISTUSERS registers `flg_LIST`, DO `flg_SAY`, REMGCHAN `flg_GCHAN`;
    /// TOPIC's flag is CLEARCHAN's bit and REOP's TRANSLATE's in the access mask. Each pair moves together.
    #[test]
    fn shared_rights_move_together() {
        for (command, right) in [
            ("LISTUSERS", "LIST"),
            ("DO", "SAY"),
            ("REMGCHAN", "GCHAN"),
            ("TOPIC", "CLEARCHAN"),
            ("REOP", "TRANSLATE"),
            ("LASTCOMM", "LASTCOM"),
        ] {
            assert_eq!(right_name(command_info(command).unwrap()), right);
            let mut store = opers();
            assert!(has_right(&store.opers["alice"], command, &store));
            set_right(&mut store, 1, right, false);
            assert!(
                !has_right(&store.opers["alice"], command, &store),
                "{command}"
            );
            assert!(!has_right(&store.opers["alice"], right, &store), "{right}");
            set_right(&mut store, 1, right, true);
            assert!(
                has_right(&store.opers["alice"], command, &store),
                "{command}"
            );
        }
    }

    #[test]
    fn gate_refuses_without_the_right() {
        let mut store = bob_without_need_op();
        assert_eq!(
            check(&store, 2, "ADDUSER x oper"),
            GateResult::Ignore { flood: true },
            "ADDUSER needs an IRC operator, checked first"
        );
        set_command(
            &mut store,
            CommandSetting {
                need_op: Some(false),
                ..setting("ADDUSER")
            },
        );
        let no_right = reply("You don't have access to that command");
        // bob is no IRC operator: GNUWorld tells only IRC operators (ccontrol.cc:816-818).
        assert_eq!(
            check(&store, 2, "ADDUSER x oper"),
            GateResult::Ignore { flood: false }
        );
        set_right(&mut store, 1, "WHOIS", false);
        assert_eq!(check(&store, 1, "WHOIS bob"), no_right);
    }

    #[test]
    fn gate_need_op_from_the_command_or_the_oper() {
        let mut store = opers();
        let oper_flag = reply("You must be oper'd to use this command");
        let silent = GateResult::Ignore { flood: true };
        // bob is not an IRC operator: a command that needs one is refused silently, with flood points.
        assert_eq!(check(&store, 2, "WHOIS alice"), silent);
        // ANNOUNCE does not need one, but bob's own need_op flag does.
        assert_eq!(check(&store, 2, "ANNOUNCE hi"), oper_flag);
        assert_eq!(check(&store, 2, "HELP"), oper_flag);
        // Either flag refuses: the command's setting alone ...
        store.opers.get_mut("bob").unwrap().need_op = false;
        assert!(matches!(
            check(&store, 2, "ANNOUNCE hi"),
            GateResult::Run { .. }
        ));
        assert_eq!(check(&store, 2, "GLINE *@x 1h r"), silent);
        set_command(
            &mut store,
            CommandSetting {
                need_op: Some(true),
                ..setting("ANNOUNCE")
            },
        );
        assert_eq!(check(&store, 2, "ANNOUNCE hi"), silent);
        set_command(
            &mut store,
            CommandSetting {
                need_op: Some(false),
                ..setting("WHOIS")
            },
        );
        assert!(matches!(
            check(&store, 2, "WHOIS alice"),
            GateResult::Run { .. }
        ));
        // ... or the oper's flag alone.
        store.opers.get_mut("bob").unwrap().need_op = true;
        assert_eq!(check(&store, 2, "WHOIS alice"), oper_flag);
        // An IRC operator passes regardless.
        assert!(matches!(
            check(&store, 1, "GLINE *@x 1h r"),
            GateResult::Run { .. }
        ));
    }

    #[test]
    fn gate_answers_too_few_arguments_with_the_usage() {
        let mut store = opers();
        match check(&store, 1, "GLINE *@x 1h") {
            GateResult::Usage {
                oper,
                command,
                args,
                no_log,
            } => {
                assert_eq!(oper.account, "alice");
                assert_eq!(command.name, "GLINE");
                assert_eq!(args, ["*@x", "1h"]);
                assert!(!no_log);
            }
            other => panic!("{other:?}"),
        }
        let kick = command_info("KICK").unwrap();
        assert_eq!(
            usage(kick, &store),
            "Usage:  KICK <#channel> <nick> <reason>"
        );
        assert!(matches!(
            check(&store, 1, "LEARNNET"),
            GateResult::Run { .. }
        ));
        // The channel G-lines take a channel and two more words, as in GNUWorld.
        for name in ["SCHANGLINE", "FORCECHANGLINE"] {
            assert_eq!(command_info(name).unwrap().min_args, 3, "{name}");
        }
        // A renamed command shows its new name.
        set_command(
            &mut store,
            CommandSetting {
                alias: Some("K".to_owned()),
                ..setting("KICK")
            },
        );
        assert_eq!(usage(kick, &store), "Usage:  K <#channel> <nick> <reason>");
        assert_eq!(
            usage(command_info("INVITE").unwrap(), &store),
            "Usage:  INVITE <#channel> [nick]"
        );
    }

    #[test]
    fn gate_no_log_from_setting() {
        let mut store = opers();
        set_command(
            &mut store,
            CommandSetting {
                no_log: Some(true),
                ..setting("WHOIS")
            },
        );
        set_command(
            &mut store,
            CommandSetting {
                no_log: Some(false),
                ..setting("HELP")
            },
        );
        assert!(run_args(check(&store, 1, "WHOIS bob")).2);
        assert!(!run_args(check(&store, 1, "HELP")).2);
    }

    #[test]
    fn gate_matches_the_account_in_any_case() {
        // alice's services account is `Alice`; the oper row is `alice`.
        assert!(matches!(check(&opers(), 1, "HELP"), GateResult::Run { .. }));
    }

    #[test]
    fn below_smt_only_lower_levels_on_the_same_server() {
        let admin = oper(1, "a", Level::Admin, Some("Hub.example"));
        let hub = Some("hub.example");
        assert_eq!(may_manage(&admin, Level::Oper, hub, &MODUSER), Ok(()));
        assert_eq!(
            may_manage(&admin, Level::Uhs, Some("HUB.EXAMPLE"), &MODUSER),
            Ok(())
        );
        for level in [Level::Admin, Level::Smt, Level::Coder] {
            assert_eq!(
                may_manage(&admin, level, hub, &MODUSER),
                Err(MODUSER.not_lower)
            );
            assert_eq!(
                may_manage(&admin, level, hub, &SUSPEND),
                Err(SUSPEND.not_lower)
            );
        }
        assert_eq!(
            may_manage(&admin, Level::Oper, Some("leaf.example"), &MODUSER),
            Err(MODUSER.other_server.unwrap())
        );
        assert_eq!(
            may_manage(&admin, Level::Oper, None, &ADDCOMMAND),
            Err(ADDCOMMAND.other_server.unwrap())
        );
        // SUSPEND and UNSUSPEND do not check the server.
        assert_eq!(
            may_manage(&admin, Level::Oper, Some("leaf.example"), &SUSPEND),
            Ok(())
        );
        assert_eq!(may_manage(&admin, Level::Oper, None, &UNSUSPEND), Ok(()));
        let serverless = oper(1, "a", Level::Admin, None);
        assert_eq!(may_manage(&serverless, Level::Oper, None, &MODUSER), Ok(()));
    }

    #[test]
    fn from_smt_up_only_higher_levels_are_refused() {
        let smt = oper(1, "s", Level::Smt, Some("hub.example"));
        assert_eq!(
            may_manage(&smt, Level::Admin, Some("leaf.example"), &MODUSER),
            Ok(())
        );
        assert_eq!(
            may_manage(&smt, Level::Smt, Some("leaf.example"), &REMCOMMAND),
            Ok(())
        );
        assert_eq!(
            may_manage(&smt, Level::Coder, None, &REMCOMMAND),
            Err(REMCOMMAND.higher)
        );
        assert_eq!(
            may_manage(&smt, Level::Coder, None, &UNSUSPEND),
            Err(UNSUSPEND.higher)
        );
        let coder = oper(1, "c", Level::Coder, None);
        for level in Level::ALL {
            assert_eq!(may_manage(&coder, level, Some("x"), &ADDCOMMAND), Ok(()));
        }
    }

    #[test]
    fn per_command_texts_are_gnuworlds() {
        assert_eq!(
            [MODUSER.not_lower, MODUSER.higher],
            [
                "You can't modify a user who has a higher or equal level to your own.",
                "You can't modify a user who has a higher level than your own."
            ]
        );
        assert_eq!(
            [SUSPEND.not_lower, SUSPEND.higher],
            [
                "You can't suspend a user who has a higher or equal level to your own",
                "You can't suspend a user who has a higher level than your own"
            ]
        );
        assert_eq!(
            [UNSUSPEND.not_lower, UNSUSPEND.higher],
            [
                "You can't unsuspend a user who has a higher or equal access level than you.",
                "You can't unsuspend a user who has a higher level than you."
            ]
        );
        assert_eq!(
            [ADDCOMMAND.not_lower, ADDCOMMAND.higher],
            [
                "You can't modify a user who has an equal or higher access level than you",
                "You can't modify a user who has a higher access level than you"
            ]
        );
        assert_eq!(
            [REMCOMMAND.not_lower, REMCOMMAND.higher],
            [
                "You can't modify a user who has an equal or higher access level to your own.",
                "You can't modify a user who has a higher access level than you."
            ]
        );
        assert_eq!(SUSPEND.other_server, None);
        assert_eq!(UNSUSPEND.other_server, None);
    }

    #[test]
    fn moduser_lets_an_oper_change_itself() {
        let admin = oper(1, "a", Level::Admin, Some("hub"));
        let other_admin = oper(2, "b", Level::Admin, Some("hub"));
        assert_eq!(may_moduser(&admin, &admin), Ok(()));
        assert_eq!(may_moduser(&admin, &other_admin), Err(MODUSER.not_lower));
        let smt = oper(3, "s", Level::Smt, None);
        assert_eq!(may_moduser(&smt, &other_admin), Ok(()));
    }

    #[test]
    fn access_and_level_updates_below_coder_need_a_lower_level() {
        let smt = oper(1, "s", Level::Smt, None);
        let access = Err(
            "You can't update an access for a user who has a higher or equal level to your own.",
        );
        let flags = Err("You can't update the flags to a higher or equal level than your own.");
        assert_eq!(may_update_access(&smt, Level::Admin), Ok(()));
        assert_eq!(may_update_access(&smt, Level::Smt), access);
        assert_eq!(may_update_level(&smt, Level::Admin), Ok(()));
        assert_eq!(may_update_level(&smt, Level::Smt), flags);
        let coder = oper(2, "c", Level::Coder, None);
        assert_eq!(may_update_access(&coder, Level::Coder), Ok(()));
        assert_eq!(may_update_level(&coder, Level::Coder), Ok(()));
    }

    #[test]
    fn adduser_levels() {
        let only_admins = Err("Sorry, but only admins+ can add new opers");
        let not_lower =
            Err("Sorry, but you can't add an oper with a higher or equal access to your own");
        let higher = Err("Sorry, but you can't add an oper with a higher access than your own");
        assert_eq!(
            may_adduser(&oper(1, "o", Level::Oper, None), Level::Uhs),
            only_admins
        );
        let admin = oper(1, "a", Level::Admin, None);
        assert_eq!(may_adduser(&admin, Level::Oper), Ok(()));
        assert_eq!(may_adduser(&admin, Level::Admin), not_lower);
        let smt = oper(1, "s", Level::Smt, None);
        assert_eq!(may_adduser(&smt, Level::Smt), Ok(()));
        assert_eq!(may_adduser(&smt, Level::Coder), higher);
        assert_eq!(
            may_adduser(&oper(1, "c", Level::Coder, None), Level::Coder),
            Ok(())
        );
    }

    #[test]
    fn remuser_coders_remove_anyone() {
        let not_lower =
            // REMUSERCommand.cc:61-62: the two pieces join with two spaces.
            Err("You can't remove an oper who has a higher or equal  access level to you.");
        let server = Err("You can't remove opers from other servers");
        let admin = oper(1, "a", Level::Admin, Some("hub"));
        assert_eq!(may_remuser(&admin, Level::Oper, Some("hub")), Ok(()));
        assert_eq!(may_remuser(&admin, Level::Oper, Some("leaf")), server);
        assert_eq!(may_remuser(&admin, Level::Admin, Some("hub")), not_lower);
        let smt = oper(1, "s", Level::Smt, Some("hub"));
        assert_eq!(may_remuser(&smt, Level::Admin, Some("leaf")), Ok(()));
        assert_eq!(may_remuser(&smt, Level::Smt, Some("hub")), not_lower);
        let coder = oper(1, "c", Level::Coder, None);
        assert_eq!(may_remuser(&coder, Level::Coder, Some("x")), Ok(()));
    }

    #[test]
    fn server_changes_need_smt() {
        let refused = Err("Sorry, only SMT+ can specify a server name");
        assert_eq!(may_set_server(&oper(1, "a", Level::Admin, None)), refused);
        assert_eq!(may_set_server(&oper(1, "a", Level::Oper, None)), refused);
        assert_eq!(may_set_server(&oper(1, "a", Level::Smt, None)), Ok(()));
        assert_eq!(may_set_server(&oper(1, "a", Level::Coder, None)), Ok(()));
    }

    #[test]
    fn bulk_forms_need_coder() {
        assert_eq!(
            may_bulk(&oper(1, "a", Level::Smt, None)),
            Err("This is coder level")
        );
        assert_eq!(may_bulk(&oper(1, "a", Level::Coder, None)), Ok(()));
    }

    #[test]
    fn granting_needs_the_right_and_the_floor() {
        let mut store = Snapshot::default();
        let admin = oper(1, "a", Level::Admin, None);
        let gline = command_info("GLINE").unwrap();
        let addserver = command_info("ADDSERVER").unwrap();
        let config = command_info("CONFIG").unwrap();
        let floor = Err(
            "The minimum level required to use this command is higher than the one the oper has",
        );
        let no_right = Err("You must have access to a command in order to add it.");
        assert_eq!(may_grant(&admin, gline, Level::Oper, &store), Ok(()));
        // GLINE's floor is OPER: a UHS cannot get it.
        assert_eq!(may_grant(&admin, gline, Level::Uhs, &store), floor);
        // The admin lacks ADDSERVER until an override grants it.
        assert_eq!(may_grant(&admin, addserver, Level::Oper, &store), no_right);
        set_right(&mut store, 1, "ADDSERVER", true);
        assert_eq!(may_grant(&admin, addserver, Level::Oper, &store), Ok(()));
        // A denied right cannot be passed on.
        set_right(&mut store, 1, "GLINE", false);
        assert_eq!(may_grant(&admin, gline, Level::Oper, &store), no_right);
        // CONFIG's floor is CODER; the commands table can lower it.
        let coder = oper(2, "c", Level::Coder, None);
        assert_eq!(may_grant(&coder, config, Level::Smt, &store), floor);
        assert_eq!(may_grant(&coder, config, Level::Coder, &store), Ok(()));
        set_command(
            &mut store,
            CommandSetting {
                min_level: Some(2),
                ..setting("CONFIG")
            },
        );
        assert_eq!(may_grant(&coder, config, Level::Oper, &store), Ok(()));
        assert_eq!(may_grant(&coder, config, Level::Uhs, &store), floor);
        // A CODER may grant a command it was denied.
        set_right(&mut store, 2, "CONFIG", false);
        assert_eq!(may_grant(&coder, config, Level::Oper, &store), Ok(()));
    }
}
