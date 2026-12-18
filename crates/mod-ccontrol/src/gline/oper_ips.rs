//! The addresses IRC operators opered from, which a G-line reaches only when it is sent twice.

use std::collections::BTreeMap;
use std::net::IpAddr;

use rustworld_mesh::{SessionId, State};
use rustworld_util::ip::Cidr;
use rustworld_util::mask::glob_match;

use super::OPER_IP_KEEP;

/// When an address was last recorded (unix ms), and the `nick!ident@host` of the IRC operator seen there then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Seen {
    pub(super) at: i64,
    pub(super) nuh: String,
}

/// The addresses IRC operators have opered from, each with the last time it was seen (unix ms) and who was seen
/// there, kept by each module instance: an address is recorded when its user becomes an IRC operator, and for every
/// IRC operator in the network state at `init` and at each resync. An address is forgotten [`OPER_IP_KEEP`] after it
/// was last recorded.
#[derive(Debug, Default)]
pub struct OperIps {
    pub(super) seen: BTreeMap<IpAddr, Seen>,
}

/// What names the operator of an address recorded without one.
const UNKNOWN_NUH: &str = "unknown";

/// Whether a record made at `at` is still kept at `now` (both unix ms).
fn kept(at: i64, now: i64) -> bool {
    let keep = i64::try_from(OPER_IP_KEEP.as_millis()).unwrap_or(i64::MAX);
    now.saturating_sub(at) < keep
}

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

    /// Records that the IRC operator `nuh` (`nick!ident@host`) opered from `ip` at `now` (unix ms), and forgets the
    /// addresses gone stale.
    pub fn record_as(&mut self, ip: IpAddr, nuh: &str, now: i64) {
        self.seen.retain(|_, s| kept(s.at, now));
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

    /// Whether an IRC operator opered from `ip` within [`OPER_IP_KEEP`] before `now` (unix ms).
    pub fn contains(&self, ip: IpAddr, now: i64) -> bool {
        self.seen
            .get(&ip.to_canonical())
            .is_some_and(|s| kept(s.at, now))
    }

    /// Whether the G-line host `host` covers an address kept at `now` (see [`OperIps::nuh_for_host`]).
    pub fn matches_host(&self, host: &str, now: i64) -> bool {
        self.nuh_for_host(host, now).is_some()
    }

    /// The `nick!ident@host` last seen opering from an address kept at `now` that the G-line host `host` covers: an
    /// address block (`a.b.c.d/n`) holding it, or a host glob matching its text. Of several, the one recorded last.
    pub fn nuh_for_host(&self, host: &str, now: i64) -> Option<&str> {
        let block = host.contains('/').then(|| Cidr::parse(host).ok()).flatten();
        self.seen
            .iter()
            .filter(|(_, s)| kept(s.at, now))
            .filter(|(ip, _)| match &block {
                Some(block) => block.contains(**ip),
                None => glob_match(host, &ip.to_string()),
            })
            .max_by_key(|(_, s)| s.at)
            .map(|(_, s)| s.nuh.as_str())
    }
}
