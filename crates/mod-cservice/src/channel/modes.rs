//! `xServer::changeModes`' filter (src/server.cc 2037-2096), which every `xServer::Mode` (2524-2569) goes through:
//! MODE's change and `doTheRightThing`'s stored modes.
//!
//! Each change is checked against the channel as the network state has it (not as the earlier changes of the same
//! line leave it), by its letter's group (include/Channel.h 157-229):
//! - a flag (`imnpst…`, group D) and the limit (`l`, group C) always go;
//! - the key (`k`, group B): `+k` on a channel with a key refuses the whole change; `-k` on one without a key is
//!   dropped. `A` and `U`, the other group B modes, go as they are: the network state does not keep them;
//! - a ban (`b`, group A): `+b` of a mask the channel has (ASCII case-insensitive in GNUWorld's `findBan`; here as the
//!   network keys its bans, rfc1459-folded) and `-b` of one it has not are dropped;
//! - op and voice (`o`, `v`), named by nick: a nick not on the network, or not on the channel, refuses the whole
//!   change; a member who has the status already, or has it not, is dropped.
//!
//! The letters left are written with a sign at the start and at each turn, as `formatModeLines` (src/Channel_modes.cc
//! 177-230) writes them. `xServer::Mode`'s parse is not this filter's (T23): a letter missing its argument and the
//! arguments left over go as they are.

use rustworld_mesh::{Channel as NetChannel, State};
use rustworld_util::irc::casefold;

/// What [`change_modes`] leaves of a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filtered {
    /// The whole change refused (`changeModes` returns false): nothing is sent.
    Refused,
    /// Every change dropped: nothing is sent.
    Nothing,
    /// The change to send.
    Send {
        /// The letters and signs.
        modes: String,
        /// Their arguments in order, then those left over.
        args: Vec<String>,
    },
}

/// The change `modes` with arguments `args` on network channel `chan` of `net`, filtered as `changeModes` filters it
/// (see the module documentation).
pub fn change_modes(net: &State, chan: &NetChannel, modes: &str, args: &[String]) -> Filtered {
    let mut args = args.iter();
    let mut set = true;
    let mut kept: Vec<(bool, char, Option<String>)> = Vec::new();
    for letter in modes.chars() {
        match letter {
            '+' | '-' => {
                set = letter == '+';
                continue;
            }
            _ => {}
        }
        let takes_arg =
            matches!(letter, 'b' | 'k' | 'A' | 'U' | 'o' | 'v') || (letter == 'l' && set);
        let arg = if takes_arg {
            args.next().cloned()
        } else {
            None
        };
        match (letter, arg.as_deref()) {
            ('k', _) => {
                let keyed = chan.modes.key.is_some();
                if set && keyed {
                    return Filtered::Refused;
                }
                if !set && !keyed {
                    continue;
                }
            }
            ('b', Some(mask)) => {
                if chan.bans.contains_key(&casefold(mask)) == set {
                    continue;
                }
            }
            ('o' | 'v', Some(nick)) => {
                let Some(member) = net
                    .nicks
                    .get(&casefold(nick))
                    .and_then(|s| chan.members.get(s))
                else {
                    return Filtered::Refused;
                };
                let has = if letter == 'o' {
                    member.op
                } else {
                    member.voice
                };
                if has == set {
                    continue;
                }
            }
            _ => {}
        }
        kept.push((set, letter, arg));
    }
    if kept.is_empty() {
        return Filtered::Nothing;
    }
    let mut out_modes = String::new();
    let mut out_args = Vec::new();
    let mut polarity = None;
    for (set, letter, arg) in kept {
        if polarity != Some(set) {
            out_modes.push(if set { '+' } else { '-' });
            polarity = Some(set);
        }
        out_modes.push(letter);
        out_args.extend(arg);
    }
    out_args.extend(args.cloned());
    Filtered::Send {
        modes: out_modes,
        args: out_args,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
