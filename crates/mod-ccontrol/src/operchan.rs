//! The oper channels, as GNUWorld has them.
//!
//! The oper channels are the pseudo-user's `channels`, with `limitschan` and `msgchan` added (ccontrol.cc:196-211):
//! the pseudo-user burst-joins them opped with `oper_channel_modes`, and IRC operators joining them are opped (see
//! `cmd_channel`). GNUWorld kicks nobody from them and sets no modes beyond those it joins with: its only
//! path that kicks non-opers, `addOperChan` (ccontrol.cc:1496-1528), is reached by no command (ADDOPERCHAN is
//! commented out, ccontrol.cc:290-320). So neither does this module.

use std::collections::BTreeSet;

use rustworld_util::irc::casefold;

use crate::config::Config;

/// The casefolded names of the oper channels of `config`: `channels` (which hold `msgchan` and `limitschan`).
pub fn oper_channels(config: &Config) -> BTreeSet<String> {
    config
        .channels
        .iter()
        .chain([&config.msgchan, &config.limitschan])
        .filter(|c| !c.is_empty())
        .map(|c| casefold(c))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn config(text: &str) -> Config {
        Config::parse(&toml::from_str(text).unwrap()).unwrap()
    }

    /// ccontrol.cc:196-211: `limitschan`, then `msgchan`, are appended to the oper channels when they are not in them.
    #[test]
    fn the_log_and_limits_channels_are_appended_to_the_oper_channels() {
        let c = config(
            r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#Opers"]
msgchan = "#log"
limitschan = "#limits"
"##,
        );
        assert_eq!(c.channels, ["#Opers", "#limits", "#log"]);
        assert_eq!(
            oper_channels(&c),
            BTreeSet::from(["#opers".to_owned(), "#log".to_owned(), "#limits".to_owned()])
        );
        // Already listed (in any case): not added twice.
        let c = config(
            r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#Opers", "#LOG"]
msgchan = "#log"
"##,
        );
        assert_eq!(c.channels, ["#Opers", "#LOG"]);
        // ccontrol.cc:150: operchanreason, GNUWorld's text by default.
        assert_eq!(c.operchanreason, "This is now an IRC Operator only channel");
    }
}
