//! SHOWCOMMANDS and HELP.

use super::Net;

/// SHOWCOMMANDS: the command list.
pub(super) fn showcommands(net: &mut dyn Net) {
    net.reply("_-=[Cloner Commands]=-_");
    net.reply(
        "LOADCLONES CYCLE JOIN PART QUIT KILLALL/QUITALL SAYALL/MSGALL ACTALL/DOALL/DESCRIBEALL NOTICEALL",
    );
    net.reply("_-=[End of Cloner Commands]=-_");
}

/// HELP `topic` (upper-cased): the topic's lines; nothing for no topic or an unknown one, as in GNUWorld.
pub(super) fn help(net: &mut dyn Net, topic: &str) {
    match topic {
        "SHOWCOMMANDS" => net.reply(&format!("{topic} - Shows a list of all commands")),
        "HELP" => net.reply(&format!("{topic} <topic> - Gives help on a topic")),
        "LOADCLONES" => {
            net.reply(&format!(
                "{topic} <# of clones> [-iorkx] - Queue creation   of clone(s)"
            ));
            net.reply("-i: the clones will be unidented (~)");
            net.reply("-o: the clones will be IRC operators");
            net.reply("-k: the clones will be network services");
            net.reply("-r: the clones will be logged into an account");
            net.reply("-x: the clones will be +x (hidden host)");
        }
        "CYCLE" => {
            net.reply(&format!(
                "{topic} <OFF | time:pst> - Cycling (quitting and reconnecting)   of clone(s)"
            ));
            net.reply("time: the number of seconds to run a cycle");
            net.reply("pst : the percentage of clones to be cycled");
        }
        "JOIN" => net.reply(&format!(
            "{topic} <#channel> [# of clones] [-d # of clones per second]- Make clones /join a #channel. If # is \
             not specified, all loaded clones will /join."
        )),
        "PART" => net.reply(&format!(
            "{topic} <#channel> [# of clones] [reason] - Make clones /part a #channel with an optional reason. If # \
             is not specified, all loaded clones will /part."
        )),
        "KILLALL" | "QUITALL" => net.reply(&format!(
            "{topic} [reason] - Make all clones /quit with an optional reason"
        )),
        "SAYALL" | "MSGALL" => net.reply(&format!(
            "{topic} <#channel/nickname> <message> - Make all clones /msg a #channel or nickname"
        )),
        "ACTALL" | "DOALL" | "DESCRIBEALL" => net.reply(&format!(
            "{topic} <#channel/nickname> <action> - Make all clones /me a channel or nickname"
        )),
        "NOTICEALL" => net.reply(&format!(
            "{topic} <#channel/nickname> <notice> - Make all clones /notice a #channel or nickname"
        )),
        _ => {}
    }
}
