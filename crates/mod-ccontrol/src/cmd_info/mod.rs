//! The information commands: WHOIS, USERINFO, SCAN, CHANINFO, LIST, MAXUSERS, STATUS and LASTCOM.
//!
//! They read the live network state ([`rustworld_core::Ctx::net`]), the store and the audit log, and change nothing.
//! Each reply is built by a plain function of what it shows (`*_lines`), so the texts can be checked against fixed
//! states; the handlers only gather the inputs. Besides the commands, [`user_connected`] records a new highest user
//! count for MAXUSERS as users connect.
//!
//! The commands are grouped by what they read: [`lookup`] (WHOIS, USERINFO, SCAN, CHANINFO: one user, oper or
//! channel), [`list`] (LIST) and [`status`] (MAXUSERS, STATUS, LASTCOM). This file holds what they share.
//!
//! Every user-controlled text a reply echoes (realnames, topics, idents, hosts, keys, accounts, reasons) is passed
//! through [`clean`]: control characters become spaces and IRC formatting codes are removed, so a crafted field can
//! neither break a reply line nor restyle the text around it.

mod list;
mod lookup;
mod status;

use std::collections::BTreeSet;

use rustworld_mesh::{ServerId, SessionId, State, User};
use rustworld_util::irc::{member_prefix, nick_user_host, user_mode_string};
use rustworld_util::text::{sanitize, strip_format};
use rustworld_util::time::now_unix_ms;

use crate::access::Level;
use crate::store::Oper;

pub(crate) use list::list_command;
pub(crate) use lookup::{chaninfo_command, scan_command, userinfo_command, whois_command};
pub(crate) use status::{
    InfoState, lastcom_command, maxusers_command, prime_max_users, status_command, user_connected,
};

/// The most entries a list reply shows before it ends with a "more not shown" line: the users of SCAN `-v`, the opers
/// of a USERINFO pattern, and the entries of LIST glines, channels, limits and nomodechannels (GNUWorld's limit of 15).
const MAX_SHOWN: usize = 15;

/// The most members CHANINFO lists. Larger than [`MAX_SHOWN`] because a channel's members are what a CODER asks
/// CHANINFO for, and 50 lines is still a reply a client shows without trouble.
const MAX_MEMBERS: usize = 50;

/// The current time in unix ms, signed as the store has it.
fn now_ms() -> i64 {
    i64::try_from(now_unix_ms()).unwrap_or(i64::MAX)
}

/// A store timestamp (unix ms) as the unsigned ms the time formatters take.
fn unsigned_ms(ms: i64) -> u64 {
    u64::try_from(ms).unwrap_or(0)
}

/// The level of `oper` (UHS for a value out of range, which the table's check forbids).
fn level_of(oper: &Oper) -> Level {
    Level::from_i16(oper.level).unwrap_or(Level::Uhs)
}

/// `s`, an untrusted text, ready to echo: control characters replaced and formatting codes removed.
fn clean(s: &str) -> String {
    strip_format(&sanitize(s))
}

/// The line that ends a list cut at its limit: `<n> more <what> not shown`.
fn more_not_shown(n: usize, what: &str) -> String {
    format!("{n} more {what} not shown")
}

/// The name of network member `id`, or its number when the network config does not list it.
fn server_name(state: &State, id: ServerId) -> String {
    state
        .network
        .as_ref()
        .and_then(|n| n.members.iter().find(|m| m.id == id))
        .map_or_else(|| id.0.to_string(), |m| sanitize(&m.name))
}

/// `nick!ident@host` of user `u`, the ident and host cleaned.
fn user_mask(u: &User) -> String {
    nick_user_host(&u.nick, &clean(&u.ident), &clean(&u.host))
}

/// The user modes of `u` as `+<letters>`, `o` included for an IRC operator and for a pseudo-user introduced with `+o`.
fn user_modes(u: &User) -> String {
    user_mode_string(&u.umodes, u.invisible, u.shows_oper())
}

/// The channels (casefolded names) of user `session` as WHOIS and SCAN `-v` list them: `!` for a secret or private
/// channel, then the member's `@`/`+` prefix, then the name; in casefolded order.
fn channel_entries(state: &State, session: SessionId, channels: &BTreeSet<String>) -> Vec<String> {
    channels
        .iter()
        .filter_map(|key| state.channels.get(key))
        .map(|c| {
            let hidden = if c.modes.secret || c.modes.private {
                "!"
            } else {
                ""
            };
            let prefix = c
                .members
                .get(&session)
                .map_or("", |m| member_prefix(m.op, m.voice));
            format!("{hidden}{prefix}{}", sanitize(&c.name))
        })
        .collect()
}

/// States and helpers the tests of the command files share.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(super) mod test_support {
    use std::sync::Arc;

    use rustworld_core::NetQuery;
    use rustworld_mesh::testkit::StateBuilder;
    use rustworld_mesh::{SessionId, Stamp};

    /// 2026-12-15 12:34:56 UTC.
    pub(crate) const NOW: u64 = 1_797_338_096_000;

    pub(crate) fn strs(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|l| (*l).to_owned()).collect()
    }

    pub(crate) fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    /// A network config with the hub (id 1, owner of every testkit user) and a leaf (id 2).
    pub(crate) fn netconfig() -> rustworld_mesh::State {
        let toml = format!(
            r#"
version = 1
name = "testnet"
admin_key = "{key}"
links = []
[[members]]
id = 1
name = "hub.example.net"
role = "hub"
votes = 1
cert_sha256 = "{cert}"
[[members]]
id = 2
name = "leaf.example.net"
role = "leaf"
votes = 1
cert_sha256 = "{cert}"
"#,
            key = "0123456789abcdef".repeat(4),
            cert = "ab".repeat(32)
        );
        StateBuilder::new()
            .netconfig(toml::from_str(&toml).unwrap())
            .build()
    }

    /// alice (account `alice`, flags, oper, TLS, Hydra-less) on #pub (op+voice), #Secret (+s, voice) and #plain;
    /// bob unidented on #pub; svc a +k service on #pub.
    pub(crate) fn state() -> rustworld_mesh::State {
        let mut s = StateBuilder::new()
            .user(1, "alice", "al", "a.example", "10.0.0.1")
            .account(1, "alice", 7, 0x1f)
            .oper(1, "opers")
            .umodes(1, "+wz")
            .user(2, "bob", "~bob", "b.example", "10.0.0.2")
            .user(3, "svc", "svc", "services.example", "10.0.9.9")
            .umodes(3, "+k")
            .member("#pub", 1, true, true)
            .member("#pub", 2, false, false)
            .member("#pub", 3, true, false)
            .member("#Secret", 1, false, true)
            .member("#plain", 1, false, false)
            .topic("#pub", "Welcome all", "carol!c@c.example")
            .build();
        s.network = netconfig().network;
        let a = s.users.get_mut(&SessionId(1)).unwrap();
        a.realname = "Alice Liddell".to_owned();
        a.connected_ms = NOW - 93_661_000;
        s.users.get_mut(&SessionId(2)).unwrap().realname = "Bob B".to_owned();
        s.channels.get_mut("#secret").unwrap().modes.secret = true;
        let p = s.channels.get_mut("#pub").unwrap();
        p.modes.no_external = true;
        p.modes.topic_ops = true;
        p.modes.key = Some("sesame".to_owned());
        p.modes.limit = Some(50);
        p.created = Stamp {
            wall_ms: NOW - 86_400_000,
            ..Stamp::ZERO
        };
        if let Some(t) = &mut p.topic {
            t.set_at = Stamp {
                wall_ms: NOW - 3_600_000,
                ..Stamp::ZERO
            };
        }
        s
    }

    pub(crate) fn net() -> NetQuery {
        NetQuery::new(Arc::new(state()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_removes_controls_and_formatting() {
        assert_eq!(clean("\x02bold\x02 \x034red\x0f\r\nx"), "bold red  x");
    }

    #[test]
    fn more_not_shown_line() {
        assert_eq!(more_not_shown(3, "members"), "3 more members not shown");
    }
}
