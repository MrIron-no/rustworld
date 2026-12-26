//! `xServer::Mode` (src/server.cc 2524-2569), which every change X makes goes through: MODE's and `doTheRightThing`'s
//! stored modes. It parses the change, then filters it.
//!
//! The parse (`Channel::parseModes`, src/Channel_modes.cc 112-171, its letter table include/Channel.h 157-229): the
//! letters and their arguments are one line of words split on spaces (empty words skipped), read as groups of
//! `<modes> [<args>...]`; a word left after a group's arguments starts the next group, whose sign is `+` until it has
//! one. The whole change is refused when any group holds:
//! - a letter not in the table (`d` and `z`, local to a server, among them), or one the uplink's protocol does not
//!   have: `u` and `M` at protocol 10 (T21). `Z`, also protocol 11 in GNUWorld's table, is accepted (T40, the user's
//!   decision of 2026-12-26): the mesh's channels know it;
//! - a letter missing its argument: `b`, `k`, `A`, `U`, `o` and `v` take one set or unset, `l` only set;
//! - an invalid argument: a key (`k`, `A`, `U`) that `isValidKey` refuses (empty, a leading `:`, a byte at or below a
//!   space, a comma, over 23 bytes); a limit that is not a decimal number from 1 to `INT_MAX`; a mask (`b`) or a
//!   target (`o`, `v`) that is empty, has a leading `:` or a byte at or below a space, a target with a comma.
//!
//! The filter (`xServer::changeModes`, 2037-2096) checks each change against the channel as the network state has it
//! (not as the earlier changes of the same line leave it), by its letter's group:
//! - a flag (`imnpst…`, group D) and the limit (`l`, group C) always go;
//! - the key (`k`, group B): `+k` on a channel with a key refuses the whole change; `-k` on one without a key is
//!   dropped. `A` and `U`, the other group B modes, go as they are: the network state does not keep them;
//! - a ban (`b`, group A): `+b` of a mask the channel has (ASCII case-insensitive in GNUWorld's `findBan`; here as the
//!   network keys its bans, rfc1459-folded) and `-b` of one it has not are dropped;
//! - op and voice (`o`, `v`), named by nick: a nick not on the network, or not on the channel, refuses the whole
//!   change; a member who has the status already, or has it not, is dropped.
//!
//! The letters left are written with a sign at the start and at each turn, as `formatModeLines` (src/Channel_modes.cc
//! 177-230) writes them.

use rustworld_mesh::{Channel as NetChannel, State};
use rustworld_util::irc::casefold;

use crate::commands::mode::{MAX_KEY_LENGTH, UPLINK_PROTOCOL};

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
        /// Their arguments in order.
        args: Vec<String>,
    },
}

/// One change the parse reads (`Channel::ModeChange`): its sign, its letter, its argument.
type Change = (bool, char, Option<String>);

/// The group of a letter in GNUWorld's table (`Channel::ModeType`), `None` for a letter not in it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    /// `b`: an argument set and unset.
    List,
    /// `k`, `A`, `U`: an argument set and unset.
    Setting,
    /// `l`: an argument when set.
    SetOnly,
    /// A flag: never an argument.
    Flag,
    /// `o`, `v`: an argument set and unset.
    Prefix,
}

/// The letter's group and the protocol that has it (`Channel::modeTable`), `Z` as protocol 10 (T40).
fn mode_info(letter: char) -> Option<(Group, u32)> {
    Some(match letter {
        's' | 'p' | 'm' | 't' | 'i' | 'n' | 'r' | 'D' | 'R' | 'c' | 'C' | 'Z' => (Group::Flag, 10),
        'u' | 'M' => (Group::Flag, 11),
        'l' => (Group::SetOnly, 10),
        'k' | 'A' | 'U' => (Group::Setting, 10),
        'o' | 'v' => (Group::Prefix, 10),
        'b' => (Group::List, 10),
        _ => return None,
    })
}

/// `isSingleToken`: not empty, no leading `:`, no byte at or below a space.
fn single_token(s: &str) -> bool {
    !s.is_empty() && !s.starts_with(':') && s.bytes().all(|b| b > b' ')
}

/// `Channel::isValidKey` (src/Channel_modes.cc 97-100).
fn valid_key(key: &str) -> bool {
    single_token(key) && key.len() <= MAX_KEY_LENGTH && !key.contains(',')
}

/// `Channel::isValidLimit` (src/Channel_modes.cc 102-105): `std::from_chars` into an `int`, at least 1. `from_chars`
/// takes no `+`, where Rust's `parse` does.
fn valid_limit(limit: &str) -> bool {
    !limit.starts_with('+') && limit.parse::<i32>().is_ok_and(|v| v >= 1)
}

/// `argumentProblem` (src/Channel_modes.cc 57-85): whether `arg` is valid for a letter of `group`.
fn valid_arg(group: Group, arg: &str) -> bool {
    match group {
        Group::Flag => true,
        Group::Setting => valid_key(arg),
        Group::SetOnly => valid_limit(arg),
        Group::Prefix => single_token(arg) && !arg.contains(','),
        Group::List => single_token(arg),
    }
}

/// `xServer::Mode`'s parse (see the module documentation) of `modes` and `args` at uplink `protocol`: the changes in
/// order, `None` when the whole change is refused.
fn parse(modes: &str, args: &[String], protocol: u32) -> Option<Vec<Change>> {
    // `xServer::Mode` refuses an empty mode string before it reads anything.
    if modes.is_empty() {
        return None;
    }
    let tokens: Vec<&str> = modes
        .split(' ')
        .chain(args.iter().flat_map(|a| a.split(' ')))
        .filter(|w| !w.is_empty())
        .collect();
    let mut changes = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let mut next = index + 1;
        let mut set = true;
        for letter in tokens[index].chars() {
            if letter == '+' || letter == '-' {
                set = letter == '+';
                continue;
            }
            let (group, needs) = mode_info(letter)?;
            if needs > protocol {
                return None;
            }
            let takes_arg = group != Group::Flag && (group != Group::SetOnly || set);
            if !takes_arg {
                changes.push((set, letter, None));
                continue;
            }
            let arg = tokens.get(next)?;
            next += 1;
            if !valid_arg(group, arg) {
                return None;
            }
            changes.push((set, letter, Some((*arg).to_owned())));
        }
        index = next;
    }
    Some(changes)
}

/// The change `modes` with arguments `args` on network channel `chan` of `net`, parsed and filtered as
/// `xServer::Mode` parses and filters it (see the module documentation).
pub fn change_modes(net: &State, chan: &NetChannel, modes: &str, args: &[String]) -> Filtered {
    let Some(requested) = parse(modes, args, UPLINK_PROTOCOL) else {
        return Filtered::Refused;
    };
    let mut kept: Vec<Change> = Vec::new();
    for (set, letter, arg) in requested {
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
    Filtered::Send {
        modes: out_modes,
        args: out_args,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
