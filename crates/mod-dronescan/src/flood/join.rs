//! A channel's join window (GNUWorld's `jfChannel` and `jfClientData`): the joins and parts of one `jc_interval`,
//! grouped by IP once the channel is join flooded.
//!
//! Every join counts towards the window. The join that brings the count to `jc_cutoff` marks the channel join flooded,
//! and the joins so far are replayed into the per-IP table ([`JoinWindow::by_ip`]); each later join goes there at
//! once. A part counts only while the channel is join flooded. Each IP records its joins and parts, the sessions seen
//! from it, and whether any join from it was an IRC operator's or a logged-in client's (one with an account). Those
//! flags are read from the snapshot when the join arrives; a replayed join keeps the flags of its arrival.
//!
//! Everything starts at zero and false: GNUWorld's `jfChannel` left `joinFlooded`, `partFlooded` and `lastJoinFlood`
//! uninitialised.

use std::collections::BTreeMap;
use std::net::IpAddr;

use rustworld_mesh::{SessionId, State, User};

/// A user's IP as GNUWorld's `xIP::GetNumericIP` keys it: canonical, an IPv4-mapped IPv6 address as its IPv4 address;
/// `None` when the state has none or it does not parse.
pub fn user_ip(user: &User) -> Option<IpAddr> {
    user.ip.parse::<IpAddr>().ok().map(|ip| ip.to_canonical())
}

/// One join as it arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JoinRecord {
    /// Who joined.
    pub session: SessionId,
    /// Its IP, when known.
    pub ip: Option<IpAddr>,
    /// Whether it was an IRC operator.
    pub oper: bool,
    /// Whether it had an account.
    pub logged_in: bool,
}

impl JoinRecord {
    /// The join of `session` as `net` shows it; `None` when the user is not in it.
    pub fn of(net: &State, session: SessionId) -> Option<JoinRecord> {
        let user = net.users.get(&session)?;
        Some(JoinRecord {
            session,
            ip: user_ip(user),
            oper: user.oper.is_some(),
            logged_in: user.account.is_some(),
        })
    }
}

/// What a join-flooded channel saw from one IP (GNUWorld's `jfClientData`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IpJoins {
    /// Joins from the IP.
    pub joins: u32,
    /// Parts from the IP.
    pub parts: u32,
    /// Whether an IRC operator joined from it.
    pub seen_oper: bool,
    /// Whether a logged-in client joined from it.
    pub seen_logged_in: bool,
    /// The sessions that joined from it, each once, in order.
    pub sessions: Vec<SessionId>,
}

/// A channel's join window (GNUWorld's `jfChannel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinWindow {
    /// The channel's name as the network showed it.
    pub name: String,
    /// Joins this window.
    pub joins: u32,
    /// Parts this window while join flooded.
    pub parts: u32,
    /// Whether the joins reached `jc_cutoff` this window.
    pub flooded: bool,
    /// The joins, in order (GNUWorld's `jClients`).
    pub joiners: Vec<JoinRecord>,
    /// By IP (canonical text, ordered as GNUWorld's `std::map<string>`).
    pub by_ip: BTreeMap<String, IpJoins>,
}

impl JoinWindow {
    /// An empty window for `name`.
    pub fn new(name: &str) -> JoinWindow {
        JoinWindow {
            name: name.to_owned(),
            joins: 0,
            parts: 0,
            flooded: false,
            joiners: Vec::new(),
            by_ip: BTreeMap::new(),
        }
    }

    /// Counts `join` (GNUWorld's `advanceChannelJoin`); the joins this window.
    pub fn advance(&mut self, join: JoinRecord) -> u32 {
        self.joiners.push(join);
        self.joins = self.joins.saturating_add(1);
        self.joins
    }

    /// Adds `join` to its IP's record (GNUWorld's `jfChannel::addJoin`); a join without an IP is left out.
    pub fn add_join(&mut self, join: &JoinRecord) {
        let Some(ip) = join.ip else {
            return;
        };
        let entry = self.by_ip.entry(ip.to_string()).or_default();
        entry.joins = entry.joins.saturating_add(1);
        entry.seen_oper |= join.oper;
        entry.seen_logged_in |= join.logged_in;
        if !entry.sessions.contains(&join.session) {
            entry.sessions.push(join.session);
        }
    }

    /// Counts a part from `ip` while join flooded (GNUWorld's `advanceChannelParts` and `addPart`). As in GNUWorld an
    /// IP that never joined gets a record with the part alone.
    pub fn add_part(&mut self, ip: Option<IpAddr>) {
        self.parts = self.parts.saturating_add(1);
        if let Some(ip) = ip {
            let entry = self.by_ip.entry(ip.to_string()).or_default();
            entry.parts = entry.parts.saturating_add(1);
        }
    }
}
