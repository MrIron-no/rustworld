//! The addresses IRC operators opered from, which a G-line reaches only when it is sent twice.

use std::collections::BTreeMap;
use std::net::IpAddr;

use rustworld_mesh::{SessionId, State};

/// When an address was last recorded (unix ms), and the `nick!ident@host` of the IRC operator seen there then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Seen {
    pub(super) at: i64,
    pub(super) nuh: String,
}

/// The addresses IRC operators have opered from, each with the last time it was seen (unix ms) and who was seen
/// there, kept by each module instance for its lifetime, as GNUWorld's `opersIPMap` (ccontrol.cc:4956-4990): an
/// address is recorded when its user becomes an IRC operator, and for every IRC operator in the network state at
/// `init` and at each resync.
#[derive(Debug, Default)]
pub struct OperIps {
    pub(super) seen: BTreeMap<IpAddr, Seen>,
}

/// What names the operator of an address recorded without one.
const UNKNOWN_NUH: &str = "unknown";

impl OperIps {
    /// No addresses.
    pub const fn new() -> OperIps {
        OperIps {
            seen: BTreeMap::new(),
        }
    }

    /// Records that an IRC operator, whose `nick!ident@host` is not known, opered from `ip` at `now` (unix ms); see
    /// [`OperIps::record_as`].
    pub fn record(&mut self, ip: IpAddr, now: i64) {
        self.record_as(ip, UNKNOWN_NUH, now);
    }

    /// Records that the IRC operator `nuh` (`nick!ident@host`) opered from `ip` at `now` (unix ms).
    pub fn record_as(&mut self, ip: IpAddr, nuh: &str, now: i64) {
        let seen = Seen {
            at: now,
            nuh: nuh.to_owned(),
        };
        self.seen.insert(ip.to_canonical(), seen);
    }

    /// Records the address of the user `session` of `state` at `now` (unix ms), if it is an IRC operator with a
    /// known address.
    pub fn record_user(&mut self, state: &State, session: SessionId, now: i64) {
        if let Some(user) = state.users.get(&session)
            && user.oper.is_some()
            && let Ok(ip) = user.ip.parse::<IpAddr>()
        {
            let nuh = format!("{}!{}@{}", user.nick, user.ident, user.host);
            self.record_as(ip, &nuh, now);
        }
    }

    /// Records the address of every IRC operator of `state` at `now` (unix ms).
    pub fn record_opers(&mut self, state: &State, now: i64) {
        for session in state.users.keys() {
            self.record_user(state, *session, now);
        }
    }

    /// Whether an IRC operator opered from `ip` (GNUWorld's `isIpOfOper`, ccontrol.cc:4966-4971). `_now` is kept for
    /// the callers: an address is never forgotten.
    pub fn contains(&self, ip: IpAddr, _now: i64) -> bool {
        self.seen.contains_key(&ip.to_canonical())
    }

    /// Whether the G-line host `host` is an address kept (see [`OperIps::nuh_for_host`]).
    pub fn matches_host(&self, host: &str, now: i64) -> bool {
        self.nuh_for_host(host, now).is_some()
    }

    /// The `nick!ident@host` last seen opering from the address `host` is, as GNUWorld compares a G-line's host with
    /// its map (ccontrol.cc:3103, 3213): the host must be that address exactly; a glob or a block names none.
    pub fn nuh_for_host(&self, host: &str, _now: i64) -> Option<&str> {
        let ip = host.parse::<IpAddr>().ok()?;
        self.seen.get(&ip.to_canonical()).map(|s| s.nuh.as_str())
    }
}
