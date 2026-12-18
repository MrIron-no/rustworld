//! Unit tests of the drone detector: the scores, each channel test, the report line, the detector's triggers and a
//! golden network whose verdicts were worked out by hand from GNUWorld's algorithm.

mod channel_tests;
mod detector;
mod golden;
mod report;
mod score;

use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{SessionId, State};

use crate::config::Config;

/// A member of a test network: session, nick, real name, `+k`, and channels with whether it is opped there.
pub(super) struct Spec<'a> {
    pub(super) session: u128,
    pub(super) nick: &'a str,
    pub(super) realname: &'a str,
    pub(super) chserv: bool,
    pub(super) channels: &'a [(&'a str, bool)],
}

/// A network of `users`.
pub(super) fn network(users: &[Spec<'_>]) -> State {
    let mut b = StateBuilder::new();
    for u in users {
        b = b.user(u.session, u.nick, "u", "h.example", "10.0.0.1");
        if u.chserv {
            b = b.umodes(u.session, "+k");
        }
        for (channel, op) in u.channels {
            b = b.member(channel, u.session, *op, false);
        }
    }
    let mut net = b.build();
    for u in users {
        if let Some(user) = net.users.get_mut(&SessionId(u.session)) {
            user.realname = u.realname.to_owned();
        }
    }
    net
}

/// Channels with whether the member is opped there.
pub(super) type Channels<'a> = &'a [(&'a str, bool)];

/// An owned member: session, nick, real name and channels.
pub(super) type Owned<'a> = (u128, String, String, Channels<'a>);

/// `n` plain users `u<i>` (sessions from `first`), real name `real <i>`, in `channels` unopped.
pub(super) fn plain<'a>(first: u128, n: u128, channels: Channels<'a>) -> Vec<Owned<'a>> {
    (first..first + n)
        .map(|i| (i, format!("u{i}"), format!("real {i}"), channels))
        .collect()
}

/// [`network`] of owned specs as [`plain`] makes them.
pub(super) fn network_of(users: &[Owned<'_>]) -> State {
    let specs: Vec<Spec<'_>> = users
        .iter()
        .map(|(session, nick, realname, channels)| Spec {
            session: *session,
            nick,
            realname,
            chserv: false,
            channels,
        })
        .collect();
    network(&specs)
}

/// The default config.
pub(super) fn config() -> Config {
    Config::parse(&toml::Table::new()).unwrap()
}

/// `f64`s equal to within rounding.
pub(super) fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-12
}
