//! The help texts of the commands, compiled into the module.
//!
//! They come from GNUWorld's mod.ccontrol help table, kept for the commands this module answers to and adapted to it:
//! opers are identified by their services account, so the password and LOGIN wording is gone, and options that were
//! not ported are left out. `$BOT$` stands for the pseudo-user's nick and is replaced when the text is shown.

/// The help of one command, or of one subcommand of it (`LIST CHANNELS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelpTopic {
    /// The command name, upper case.
    pub command: &'static str,
    /// The subcommand, upper case, if the topic is about one.
    pub sub: Option<&'static str>,
    /// The lines, `$BOT$` not yet replaced.
    pub lines: &'static [&'static str],
}

/// The placeholder for the pseudo-user's nick.
const BOT: &str = "$BOT$";

const fn topic(command: &'static str, lines: &'static [&'static str]) -> HelpTopic {
    HelpTopic {
        command,
        sub: None,
        lines,
    }
}

/// Every help topic.
pub static TOPICS: &[HelpTopic] = &[
    topic(
        "ADDCOMMAND",
        &[
            "****** ADDCOMMAND COMMAND ******",
            "Gives permission to an oper to use a specified command",
            "Syntax: /msg $BOT$ addcommand [-fr] <account|-allopers|-alladmins|-allsmts|-allcoders> <command>",
            "[-fr] - add the command even below its minimum level (SMT+ only)",
            "<account> - the services account of the oper you want to give the command to",
            "-allopers|-alladmins|-allsmts|-allcoders - CODERS only: give the command to every oper of that level \
             and up instead",
            "<command> - the command you want to add",
        ],
    ),
    topic(
        "ADDSERVER",
        &[
            "****** ADDSERVER COMMAND ******",
            "Adds a new server to the bot database",
            "Syntax: /msg $BOT$ addserver <server> [-nr]",
            "[-nr] - do not report the server when it is missing",
            "*note* The server has to be a member of the network's config, linked or not",
        ],
    ),
    topic(
        "ADDUSER",
        &[
            "****** ADDUSER COMMAND ******",
            "Adds new oper to the bot access list",
            "Syntax: /msg $BOT$ adduser <account> <uhs|oper|admin|smt|coder> [server]",
            "<account> - The services account the bot will recognize the oper by",
            "<uhs|oper|admin|smt|coder> - the oper level, which sets the initial oper commands",
            "[server] - add the oper to the specified server (SMT+ only)",
        ],
    ),
    topic(
        "CHANINFO",
        &[
            "****** CHANINFO COMMAND ******",
            "Gives you all sort of information about a channel",
            "Syntax: /msg $BOT$ chaninfo <#channel>",
            "<#channel> - the channel you would like information about",
        ],
    ),
    topic(
        "CHECKNET",
        &[
            "****** CHECKNET COMMAND ******",
            "Lists all current missing servers",
            "Syntax: /msg $BOT$ checknet",
        ],
    ),
    topic(
        "CLEARCHAN",
        &[
            "****** CLEARCHAN COMMAND ******",
            "Clears a channel's modes",
            "Syntax: /msg $BOT$ clearchan <#channel> [modes|ALL|-d]",
            "<#channel> -  the channel to clear modes in",
            "[modes] - any combination of ovpsmtinkblrDcCuMZ (R too when the bot may unregister channels)",
            "ALL - clear the modes obklimnsptrDCcuMZ",
            "o = remove all channel ops",
            "b = remove all bans",
            "-d - set +i and kick everyone (but network services) from the channel; no mode is cleared",
            "*NOTE* - if you dont specify a mode string the bot will remove modes obklimrDZ",
        ],
    ),
    topic(
        "COMMANDS",
        &[
            "****** COMMANDS COMMAND ******",
            "Changes a command's options",
            "Syntax: /msg $BOT$ commands <-ds|-en|-no|-nl|-na|-ml> <command> [value]",
            "-ds - disable the command",
            "-en - enable the command",
            "-no on|off - toggles the need to be oper'd up to use the command",
            "-nl on|off - toggles if the command should not be logged in the lastcom report",
            "-na <name> - renames the command; the old name stops working",
            "-ml <level> - set the minimum level a oper must have for this command to be added to",
        ],
    ),
    topic(
        "CONFIG",
        &[
            "****** CONFIG COMMAND ******",
            "Sets internal configuration options within the bot",
            "Syntax: /msg $BOT$ config <-CClonesTime|-CClonesGTime|-IClones|-GBCount|-GBInterval|-GTime|-SGline> <value> ...",
            "<option> may be:",
            "-GTime <duration> - default gline time (accepts friendly times e.g. 900s, 30m, 3h, 1d)",
            "-CClonesGTime <duration> - gline duration for CIDR clones (accepts friendly times)",
            "-IClones <amount> - threshold for CIDR ident clones",
            "-CClonesTime <duration> - time between clone warnings to msglog (accepts friendly times)",
            "-GBCount <count> - number of glines to set at once",
            "-GBInterval <duration> - time between setting gline bursts (accepts friendly times)",
            "-SGline <Yes|No> - Save glines flag",
        ],
    ),
    topic(
        "DEOP",
        &[
            "****** DEOP COMMAND ******",
            "Deops one or more users on a specific channel",
            "Syntax: /msg $BOT$ deop <#channel> <nick> [nick] ...",
            "<#channel> - the channel to deop the users on",
            "<nick> [nick] ... - nicks to deop",
        ],
    ),
    topic(
        "FORCECHANGLINE",
        &[
            "****** FORCECHANGLINE COMMAND ******",
            "Glines all users on the given channel",
            "Syntax: /msg $BOT$ forcechangline [-u] <#channel> [duration] <reason>",
            "<#channel> - the channel name to gline",
            "[duration] - Duration of the gline, may have s,m,h,d for secs,mins,hours,days",
            "<reason> - reason for the gline",
            "[-u] - only glines the unidented clients found on the channel with ~*@IP glines",
            "This type of chan gline is limited for 24 hours and cannot be issued on channels with opers or channels \
             which are marked as nomode channels",
        ],
    ),
    topic(
        "FORCEGLINE",
        &[
            "****** FORCEGLINE COMMAND ******",
            "Glines a host for a certain amount of time",
            "Syntax: /msg $BOT$ forcegline [-fu] <user@host> [duration] <reason>",
            "-fu flag can only be specified by SMT+ (used to force)",
            "<user@host> - the user@host to gline (supports CIDR)",
            "[duration] - duration of the gline (supports s,m,h,d for secs,mins,hours,days)",
            "<reason> - the reason for the gline",
            "This type of gline is used to gline for more than 14 days and/or for a gline which affects more than \
             255 users.",
        ],
    ),
    topic(
        "GCHAN",
        &[
            "****** GCHAN COMMAND ******",
            "Sets a bad channel gline on a channel",
            "Syntax: /msg $BOT$ gchan <#channel> <duration|-per> <reason>",
            "<#channel> - the channel to badchannel gline",
            "<duration> - duration of the gline (-per for permanent)",
            "<reason> - reason for the badchannel gline",
        ],
    ),
    topic(
        "GLINE",
        &[
            "****** GLINE COMMAND ******",
            "glines a certain host from the network",
            "Syntax: /msg $BOT$ gline <user@host|nick> [duration] <reason>",
            "<user@host|nick> - the host to gline (CIDR not supported), or the nick of a user whose host to gline",
            "[duration] - the duration of the gline (supports s,m,h,d for secs,mins,hours,days)",
            "<reason> - the reason for the gline",
        ],
    ),
    topic(
        "HELP",
        &[
            "****** HELP COMMAND ******",
            "Shows help on commands (like this one!)",
            "Syntax: /msg $BOT$ help [command]",
            "If command is empty, this command shows the commands you have access to.",
        ],
    ),
    topic(
        "INVITE",
        &[
            "****** INVITE COMMAND ******",
            "Makes the bot invite you, or another user, to an invite only channel",
            "Syntax: /msg $BOT$ invite <#channel> [nick]",
            "<#channel> - the channel to invite to",
            "[nick] - the user to invite (yourself if left out)",
        ],
    ),
    topic(
        "JUPE",
        &[
            "****** JUPE COMMAND ******",
            "Jupe a server (prevent it connecting to the network)",
            "Syntax: /msg $BOT$ jupe <server> <reason>",
            "<server> - the name of the server to jupe",
            "<reason> - reason for the jupe",
        ],
    ),
    topic(
        "KICK",
        &[
            "****** KICK COMMAND ******",
            "Makes the bot kick a user from a channel",
            "Syntax: /msg $BOT$ kick <#channel> <nick> <reason>",
            "<#channel> - the channel to kick the user from",
            "<nick> - the nick of the user you want to kick",
            "<reason> - reason for the kick",
        ],
    ),
    topic(
        "LASTCOM",
        &[
            "****** LASTCOM COMMAND ******",
            "This command will paste all the last commands which where issued to the bot",
            "Syntax: /msg $BOT$ lastcom [lines] [days]",
            "[lines] - The number of commands to show (default: 20)",
            "[days] - Start the list this many days back (at most 365) instead of showing the latest commands",
        ],
    ),
    topic(
        "LASTCOMM",
        &[
            "****** LASTCOMM COMMAND ******",
            "This command will paste all the last commands which where issued to the bot",
            "Syntax: /msg $BOT$ lastcomm [lines] [days]",
            "[lines] - The number of commands to show (default: 20)",
            "[days] - Start the list this many days back (at most 365) instead of showing the latest commands",
        ],
    ),
    topic(
        "LEARNNET",
        &[
            "****** LEARNNET COMMAND ******",
            "Adds all the unknown servers which are currently connected to the network to the bot database",
            "Syntax: /msg $BOT$ learnnet",
        ],
    ),
    topic(
        "LIMITS",
        &[
            "****** LIMITS COMMAND ******",
            "Manage IPv4/v6 clone limits",
            "Syntax: /msg $BOT$ limits <list|list-old|info|addisp|addnetblock|delisp|clearall|delnetblock|chlimit|\
             chilimit|chname|chemail|forcecount|glunidented|active|nogline|group|chccidr|userinfo|ipinfo> [arguments]",
            "Syntax for the two main commands:",
            "1. ADDISP <name> <max connections> <clones cidr> [abuse email]",
            "2. ADDNETBLOCK <isp> <netblock>",
            "<clones cidr>: the Cidr you want to check clones on. Up to 32 it is the IPv4 Cidr (from 16, IPv6 \
             clones are then checked per /64); above 32 it is the IPv6 Cidr (up to 128, IPv4 clones are then checked \
             per /32). i.e.: ADDISP isp 10 64 adds an IPv6 isp.",
            "CHCCIDR <isp> <IPv4 cidr> [IPv6 cidr] sets both explicitly.",
            "LIST-OLD [-e] lists every isp as INFO shows one (-e adds the abuse emails); CLEARALL -f deletes every isp \
             and its netblocks.",
            "LIST and INFO count the users on the network only (a pending registration check is not a user yet); \
             USERINFO and IPINFO count connections, pending checks included.",
            "The ident limit starts equal to <max connections>; CHILIMIT <isp> <ident limit> changes it.",
            "Since videotron gives /60s to its users instead of /64s, lets see this example:",
            "Example 1:",
            "        ADDISP videotron 5 32 abuse@videotron.com",
            "        CHCCIDR videotron 32 60",
            "        ADDNETBLOCK videotron 2607:FA48::/29",
            "In this example, every client that would match 2607:FA48::/29 would be limited to 5 connections per /60 \
             or would get G-lined.",
            "Multiple netblocks can be assigned to an isp. For the following examples, let's consider that we do not \
             previously added isps.",
            "Example 2:",
            "        ADDISP default64 5 32",
            "        ADDNETBLOCK default64 0::/0",
            "After those two commands are sent, all clients would have a limit of 5 connections per /64.",
            "However the clients matching a smaller netblock (videotron's /29 above as an example) wouldn't be counted \
             in default64's clone matching.",
            "Example 3:",
            "        ADDISP enforce45 250 32",
            "        CHCCIDR enforce45 32 45",
            "        ADDNETBLOCK enforce45 0::/0",
            "        FORCECOUNT enforce45 yes",
            "With the 3 commands above, clones will be counted per /45 even if there are other isps matching it, like \
             videotron's /29 above.",
            "... However, if the videotron ISP in Example 1 had a limit of 5 connections per /45 instead of per /60, \
             then the forcecount in Example 3 would be ignored.",
            "The ACTIVE command will enable/disable glines on an isp. This means that it will count clones, report, \
             but will not issue glines.",
            "Example 4:",
            "ADDISP NewShell 5 32 abuse@NewShell.org",
            "ADDNETBLOCK NewShell 2607:3f00:12:7::/64",
            "ADDNETBLOCK NewShell 2607:3f00:12:8::/64",
            "ADDNETBLOCK NewShell 2607:3f00:12:9::/64",
            "GROUP NewShell yes",
            "In this example, we add multiple netblocks to the same ISP, each netblock is limited to 5 connections \
             per /64.",
            "GROUP ISP yes|no  command, will disable the 5 connections per /64 limit from the above example and will \
             instead count the sum of all clients that",
            "match the three netblocks associated with ISP NewShell. In other words, the limit will be 5 total for \
             all three netblocks.",
        ],
    ),
    topic(
        "LIST",
        &[
            "****** LIST COMMAND ******",
            "This command lists various internal lists",
            "Syntax: /msg $BOT$ list <glines|servers|nomodechannels|limits|channels|key|modes|topic|topicby> \
             [arguments]",
            "glines, servers, nomodechannels, limits - list that table",
            "channels, key, modes, topic, topicby - list channels",
            " (see /msg $BOT$ help list channels for more info on channels)",
        ],
    ),
    HelpTopic {
        command: "LIST",
        sub: Some("CHANNELS"),
        lines: &[
            "****** LIST CHANNELS COMMAND ******",
            "This command lists channels based on various criteria",
            "Syntax: /msg $BOT$ list channels <type>",
            "<type> may be:",
            "key <key> - list all channels with the specified key (supports wildcards)",
            "modes <modes> - list all channels with the modes, you may explicitly specify + or - modes",
            "topic <topic> - list all channels with a topic matching the specified topic (supports wildcards)",
            "topicby <nick!user@host> - list all channels with topics set by nick!user@host (supports wildcards)",
        ],
    },
    topic(
        "LISTIGNORES",
        &[
            "****** LISTIGNORES COMMAND ******",
            "Shows the current ignore list of the bot",
            "Syntax: /msg $BOT$ listignores",
        ],
    ),
    topic(
        "MAXUSERS",
        &[
            "****** MAXUSERS COMMANDS ******",
            "Shows the peak user level as seen by the bot",
            "Syntax: /msg $BOT$ maxusers",
        ],
    ),
    topic(
        "MODE",
        &[
            "****** MODE COMMAND ******",
            "Makes the bot change a channel's modes",
            "Syntax: /msg $BOT$ mode <#channel> <modes> [arguments]",
            "<#channel> -  the channel to change the mode in",
            "<modes> [arguments] - the modes to change and their arguments",
        ],
    ),
    topic(
        "MODERATE",
        &[
            "****** MODERATE COMMAND ******",
            "Moderates a channel",
            "Syntax: /msg $BOT$ moderate <#channel>",
            "<#channel> - the channel to moderate",
        ],
    ),
    topic(
        "MODUSER",
        &[
            "****** MODUSER COMMAND ******",
            "Modify an existing bot user",
            "Syntax: /msg $BOT$ moduser <account> <option> [value] [<option> [value]] ...",
            "<account> - services account of the oper to modify",
            "<option> [value] may be:",
            "[-s server] - associate the user with a server",
            "[-gl on|off] - toggles whether the logs will be messaged to the user",
            "[-op on|off] - toggles if a user must be oper'd up to use the needop commands",
            "[-ua] - resets the user access acording to his flags",
            "[-uf flags] - updates the oper flags to new one (OPER|ADMIN|SMT|CODER)",
            "[-e email] - updates the user's email",
            "[-mt m|n] - change the way the bot communicates to the user (m=message,n=notice)",
            "[-autoop on|off] - toggles if the user is made an IRC operator automatically when recognized",
        ],
    ),
    topic(
        "NOMODE",
        &[
            "****** NOMODE COMMAND ******",
            "Managed the nomode list",
            "Syntax: /msg $BOT$ nomode <ADD|REM> <#channel> [reason]",
            "<#channel> - channel to ban modes from",
            "<reason> - reason to give when someone tries (needed with ADD)",
        ],
    ),
    topic(
        "OP",
        &[
            "****** OP COMMAND ******",
            "Op users on a specific channel",
            "Syntax: /msg $BOT$ op <#channel> <nick> [nick] ...",
            "<#channel> - channel to op the user(s) on",
            "<nick> [nick] ... - users to op",
        ],
    ),
    topic(
        "REMCOMMAND",
        &[
            "****** REMCOMMAND COMMAND ******",
            "Removes an oper's access to a certain command",
            "Syntax: /msg $BOT$ remcommand <account|-allopers|-alladmins|-allsmts|-allcoders> <command>",
            "<account> - the services account of the oper you want to remove the command from",
            "-allopers|-alladmins|-allsmts|-allcoders - CODERS only: remove the command from every oper of that \
             level and below instead",
            "<command> - the command to remove access to",
        ],
    ),
    topic(
        "REMGCHAN",
        &[
            "****** REMGCHAN COMMAND ******",
            "Removes a gchan badchannel gline",
            "Syntax: /msg $BOT$ remgchan <#channel>",
            "<#channel> - channel to remove from badchannel gline list",
        ],
    ),
    topic(
        "REMGLINE",
        &[
            "****** REMGLINE COMMAND ******",
            "Removes a gline on a user@host",
            "Syntax: /msg $BOT$ remgline <user@host>",
            "<user@host> - the host to remove the gline for",
        ],
    ),
    topic(
        "REMIGNORE",
        &[
            "****** REMIGNORE COMMAND ******",
            "Removes a host from the bot's ignore list",
            "Syntax: /msg $BOT$ remignore <nick|host>",
            "<nick|host> - the nick or host to remove from the ignore list",
        ],
    ),
    topic(
        "REMSERVER",
        &[
            "****** REMSERVER COMMAND ******",
            "Removes a server from the bot's database",
            "Syntax: /msg $BOT$ remserver <server>",
            "NOTE: use with caution!",
        ],
    ),
    topic(
        "REMSGLINE",
        &[
            "****** REMSGLINE COMMAND ******",
            "Removes an SGLINE from the network",
            "Syntax: /msg $BOT$ remsgline [-fr] <user@host>",
            "-fr - Removes all the matching and the specified gline, otherwise just the specified gline.",
            "<user@host> - the user@host to remove from the sgline list",
        ],
    ),
    topic(
        "REMUSER",
        &[
            "****** REMUSER COMMAND ******",
            "Removes an oper from the bot's access list",
            "Syntax: /msg $BOT$ remuser <account>",
            "<account> - services account of the oper you want to remove",
        ],
    ),
    topic(
        "REOP",
        &[
            "****** REOP COMMAND ******",
            "Removes all channel ops from a channel and ops the specified nick",
            "Syntax: /msg $BOT$ reop <#channel> <nick>",
            "<#channel> - channel to perform reop in",
            "<nick> - nick to be opped once channel is deopped",
        ],
    ),
    topic(
        "SAY",
        &[
            "****** SAY COMMAND ******",
            "Force the bot (or server) to talk in a channel or to a nick",
            "Syntax: /msg $BOT$ say <-s|-b> <#channel|nick> <text>",
            "<-s> - Message will originate from the server",
            "<-b> - Message will originate from the bot ($BOT$)",
            "<#channel|nick> - the channel or nick to receive the message",
            "<text> - the message to send",
        ],
    ),
    topic(
        "SCAN",
        &[
            "****** SCAN COMMAND ******",
            "Scans the network for users matching the required criteria",
            "Syntax: /msg $BOT$ scan [-v] [-i] -h|-fh <host> | [-v] [-i] -n <realname>",
            "<-h user@host> - match user@host/host/IP mask (supports CIDR and wildcards)",
            "<-fh user@host> - match user@host (masked host only) (supports wildcards)",
            "<-n realname> - match the specified realname (supports wildcards)",
            "[-v] - display the first 15 matching users (rather than just a count)",
            "[-i] - perform an ident report (listing number of unique idents found within the match)",
        ],
    ),
    topic(
        "SCANGLINE",
        &[
            "****** SCANGLINE COMMAND ******",
            "Scans the gline list for a gline matching a certain host, or by tracking ID",
            "Syntax: /msg $BOT$ scangline <mask>|ID <trackingid>",
            "<mask> - the host mask to lookup",
            "<trackingid> - the tracking ID of a gline set through the bot",
        ],
    ),
    topic(
        "SCHANGLINE",
        &[
            "****** SCHANGLINE COMMAND ******",
            "Glines all users on the given channel",
            "Syntax: /msg $BOT$ schangline [-u] <#channel> [duration] <reason>",
            "<#channel> - the channel name to gline",
            "[duration] - Duration of the gline, may have s,m,h,d for secs,mins,hours,days",
            "<reason> - reason for the gline",
            "[-u] - only glines the unidented clients found on the channel with ~*@IP glines",
        ],
    ),
    topic(
        "SGLINE",
        &[
            "****** SGLINE COMMAND ******",
            "gline a user@host with relaxed restrictions",
            "Syntax: /msg $BOT$ sgline [-rn] <user@host> [duration] <reason>",
            "<user@host> - the user@host to gline from the network",
            "[duration] - duration of the gline, supports s,m,h,d for secs,mins,hours,days",
            "<reason> - reason for the gline",
        ],
    ),
    topic(
        "SHUTDOWN",
        &[
            "****** SHUTDOWN COMMAND ******",
            "Shutdown the service and exit",
            "Syntax: /msg $BOT$ shutdown <reason>",
            "<reason> - the reason for the shutdown",
        ],
    ),
    topic(
        "STATUS",
        &[
            "****** STATUS COMMAND ******",
            "Show all sorts of debug and status information about the bot and server",
            "Syntax: /msg $BOT$ status",
        ],
    ),
    topic(
        "SUSPEND",
        &[
            "****** SUSPEND COMMAND ******",
            "Suspends an oper from the bot for a certain amount of time",
            "Syntax: /msg $BOT$ suspend <account> <duration> [-l level] <reason>",
            "<account> - services account of the oper to suspend",
            "<duration> - the duration of the suspend (supports s,m,h,d for secs,mins,hours,days)",
            "[-l level] - level at which the user is suspended (required minimum to unsuspend)",
            "<reason> - reason for suspension",
        ],
    ),
    topic(
        "TOPIC",
        &[
            "****** TOPIC COMMAND ******",
            "Change a channel topic",
            "Syntax: /msg $BOT$ topic <#channel> [topic]",
            "Note: topic is cleared if [topic] parameter is missing",
        ],
    ),
    // GNUWorld's TRANSLATE help, word for word (doc/ccontrol.help.sql:345-348).
    topic(
        "TRANSLATE",
        &[
            "****** TRANSLATE COMMAND ******",
            "Translates a numeric into a nick",
            "Syntax: /msg $BOT$ translate <numeric>",
            "<numeric> - the numeric you want to translate",
        ],
    ),
    topic(
        "UNJUPE",
        &[
            "****** UNJUPE COMMAND ******",
            "Removes a server jupe previously set by the jupe command",
            "Syntax: /msg $BOT$ unjupe <server>",
            "<server> - server name to unjupe",
        ],
    ),
    topic(
        "UNMODERATE",
        &[
            "****** UNMODERATE COMMAND ******",
            "UnModerates a channel previously moderated with 'moderate'",
            "Syntax: /msg $BOT$ unmoderate <#channel>",
            "<#channel> - the channel to stop moderating",
        ],
    ),
    topic(
        "UNSUSPEND",
        &[
            "****** UNSUSPEND COMMAND ******",
            "UNSuspend an oper previously suspended",
            "Syntax: /msg $BOT$ unsuspend <account>",
            "<account> - services account of the oper to unsuspend",
        ],
    ),
    topic(
        "USERINFO",
        &[
            "****** USERINFO COMMAND ******",
            "Shows information about all the opers that their server/account match the supplied mask",
            "Syntax: /msg $BOT$ userinfo <account|server mask> [-cl]",
            "<account|server mask> - the account or server to lookup (supports wildcards)",
            "[-cl] - If this is specified, the command will also list all commands available to each user matched",
        ],
    ),
    topic(
        "WHOIS",
        &[
            "****** WHOIS COMMAND ******",
            "Gives information about a user on the network",
            "Syntax: /msg $BOT$ whois <nick>",
            "<nick> - the person you want to get info about",
        ],
    ),
];

/// The help topic of `command`, or of its subcommand `sub` (both any case).
pub fn topic_of(command: &str, sub: Option<&str>) -> Option<&'static HelpTopic> {
    TOPICS.iter().find(|t| {
        t.command.eq_ignore_ascii_case(command)
            && match (t.sub, sub) {
                (None, None) => true,
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => false,
            }
    })
}

/// The lines of the help of `command` (and `sub`) with `$BOT$` replaced by `nick`; `None` if there is no such help.
pub fn help_lines(command: &str, sub: Option<&str>, nick: &str) -> Option<Vec<String>> {
    topic_of(command, sub).map(|t| t.lines.iter().map(|l| l.replace(BOT, nick)).collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::access::command_info;

    #[test]
    fn every_topic_is_a_ported_command_once() {
        for (i, t) in TOPICS.iter().enumerate() {
            assert!(command_info(t.command).is_some(), "{}", t.command);
            assert!(!t.lines.is_empty(), "{}", t.command);
            assert!(
                TOPICS[..i]
                    .iter()
                    .all(|o| (o.command, o.sub) != (t.command, t.sub)),
                "{} {:?} twice",
                t.command,
                t.sub
            );
        }
    }

    /// The help of a command shows the usage line the gate answers with: one `Syntax:` line, the command's syntax
    /// from the command table with the command word in lower case. A subcommand's topic starts its own syntax with
    /// the command word.
    #[test]
    fn syntax_lines_match_the_command_table() {
        for t in TOPICS {
            let syntax: Vec<&str> = t
                .lines
                .iter()
                .filter_map(|l| l.strip_prefix("Syntax: /msg $BOT$ "))
                .collect();
            assert_eq!(
                t.lines.iter().filter(|l| l.contains("Syntax:")).count(),
                1,
                "{} {:?}: {syntax:?}",
                t.command,
                t.sub
            );
            let word = t.command.to_ascii_lowercase();
            if t.sub.is_some() {
                assert!(syntax[0].starts_with(&format!("{word} ")), "{}", syntax[0]);
                continue;
            }
            let table = command_info(t.command).unwrap().syntax;
            let rest = table.strip_prefix(t.command).unwrap();
            assert_eq!(syntax[0], format!("{word}{rest}"), "{}", t.command);
        }
    }

    #[test]
    fn no_password_or_login_wording() {
        for t in TOPICS {
            for l in t.lines {
                let lower = l.to_ascii_lowercase();
                for word in [
                    "password", "login", "deauth", "-ah ", "-dh ", "-sso", "-glag", "[-x]",
                ] {
                    assert!(!lower.contains(word), "{}: {l}", t.command);
                }
            }
        }
    }

    #[test]
    fn limits_help_explains_the_clone_cidr_families() {
        let lines = help_lines("limits", None, "uw").unwrap();
        assert!(
            lines
                .iter()
                .any(|l| l.contains("ADDISP isp 10 64 adds an IPv6 isp"))
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("CHCCIDR <isp> <IPv4 cidr> [IPv6 cidr] sets both"))
        );
        assert!(lines.iter().any(|l| l.contains("pending checks included")));
        assert!(lines.iter().any(|l| l.starts_with("LIST-OLD [-e]")));
    }

    /// The texts of CLEARCHAN `-d`, CONFIG `-GTime` and LASTCOM's `[days]` say what the commands do.
    #[test]
    fn help_describes_clearchan_d_gtime_and_lastcom_days() {
        let has = |command: &str, text: &str| {
            let lines = help_lines(command, None, "uw").unwrap();
            assert!(
                lines.iter().any(|l| l.contains(text)),
                "{command}: {lines:?}"
            );
        };
        has(
            "clearchan",
            "-d - set +i and kick everyone (but network services) from the channel; no mode is cleared",
        );
        has(
            "config",
            "-GTime <duration> - default gline time (accepts friendly times e.g. 900s, 30m, 3h, 1d)",
        );
        has("lastcom", "[days] - Start the list this many days back");
    }

    #[test]
    fn lookup_is_case_insensitive_and_replaces_bot() {
        let lines = help_lines("help", None, "uworld").unwrap();
        assert_eq!(lines[0], "****** HELP COMMAND ******");
        assert_eq!(lines[2], "Syntax: /msg uworld help [command]");
        assert!(lines.iter().all(|l| !l.contains("$BOT$")));
        let say = help_lines("SAY", None, "uw").unwrap();
        assert_eq!(say[4], "<-b> - Message will originate from the bot (uw)");
    }

    #[test]
    fn subtopics() {
        let ch = help_lines("list", Some("Channels"), "uw").unwrap();
        assert_eq!(ch[0], "****** LIST CHANNELS COMMAND ******");
        assert_eq!(
            help_lines("LIST", None, "uw").unwrap()[0],
            "****** LIST COMMAND ******"
        );
        assert!(help_lines("LIST", Some("bogus"), "uw").is_none());
        assert!(help_lines("GLINE", Some("x"), "uw").is_none());
        assert!(help_lines("NOSUCH", None, "uw").is_none());
        // Commands without a help text in the original table have none here either.
        assert!(help_lines("ANNOUNCE", None, "uw").is_none());
    }
}
