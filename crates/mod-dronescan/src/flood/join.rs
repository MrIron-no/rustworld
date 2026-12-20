//! A channel's join window (GNUWorld's `jfChannel` and `jfClientData`): the joins and parts of one `jc_interval`,
//! grouped by IP once the channel is join flooded.
//!
//! Every join counts towards the window. The join that brings the count to `jc_cutoff` marks the channel join flooded,
//! and the joins so far are replayed into the per-IP table ([`JoinWindow::by_ip`]); each later join goes there at
//! once. A part counts only while the channel is join flooded. Each IP records its joins and parts, the sessions seen
//! from it, and whether any join from it was an IRC operator's or a logged-in client's. As in GNUWorld
//! (`jfChannel.cc` 30-50), the IP and the flags are read when the join is added to the table: for the joins before
//! the cutoff, at the replay, from the users still on the network. Logged in is GNUWorld's `MODE_REGISTERED`, which
//! `iClient` sets when the client has an account: here, an account in the state.
//!
//! The table is keyed by the IP as GNUWorld's `xIP::GetNumericIP` prints it ([`numeric_ip`], ircu's `ircd_ntoa`), so
//! it lists in GNUWorld's order.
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

/// GNUWorld's `xIP::GetNumericIP` (ircu's `ircd_ntoa_r`, GNUWorld's `include/Numeric.h` 600-668): an IPv4 address
/// (also as `::ffff:a.b.c.d` or `::a.b.c.d`) in dotted quads, any other in lower-case hex groups with one run of zero
/// groups folded to `::`. The run is found as ircu finds it: never at the first group, and a shorter run before a
/// non-zero group is not reset, so a few addresses print oddly (`1:0:2:0:3:0:0:4` as `1:0:2:0::4`); the text is kept
/// as GNUWorld shows it.
pub fn numeric_ip(ip: IpAddr) -> String {
    let w = match ip {
        IpAddr::V4(a) => a.to_ipv6_mapped().segments(),
        IpAddr::V6(a) => a.segments(),
    };
    let v4 = w[..5].iter().all(|g| *g == 0) && ((w[5] == 0 && w[6] != 0) || w[5] == 0xffff);
    if v4 {
        let [a, b] = w[6].to_be_bytes();
        let [c, d] = w[7].to_be_bytes();
        return format!("{a}.{b}.{c}.{d}");
    }
    let (mut max_start, mut max_zeros, mut zeros) = (1usize, 0usize, 0usize);
    for (i, g) in w.iter().enumerate().skip(1) {
        if *g == 0 {
            zeros += 1;
        } else if zeros > max_zeros {
            max_start = i - zeros;
            max_zeros = zeros;
            zeros = 0;
        }
    }
    if zeros > max_zeros {
        max_start = 8 - zeros;
        max_zeros = zeros;
    }
    let mut out = String::new();
    let mut i = 0;
    while i < 8 {
        if max_zeros > 0 && i == max_start {
            out.push(':');
            i += max_zeros;
            continue;
        }
        out.push_str(&format!("{:x}", w[i]));
        if i < 7 {
            out.push(':');
        }
        i += 1;
    }
    out
}

/// A join window's key: the name lower-cased in ASCII, as GNUWorld's `noCaseCompare` (`strcasecmp`) orders and
/// matches `jcChanMap` and `ncChanMap`.
pub fn window_key(channel: &str) -> String {
    channel.to_ascii_lowercase()
}

/// One join as it is added to the per-IP table.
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
    /// The join of `session` as `net` shows it now; `None` when the user is not in it.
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
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IpJoins {
    /// The IP, for its G-line.
    pub ip: IpAddr,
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
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct JoinWindow {
    /// The channel's name as the network showed it.
    pub name: String,
    /// Joins this window.
    pub joins: u32,
    /// Parts this window while join flooded.
    pub parts: u32,
    /// Whether the joins reached `jc_cutoff` this window.
    pub flooded: bool,
    /// Who joined, in order, a session as often as it joined (GNUWorld's `jClients`).
    pub joiners: Vec<SessionId>,
    /// By IP as [`numeric_ip`] prints it, ordered as GNUWorld's `std::map<string>`.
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

    /// Counts a join of `session` (GNUWorld's `advanceChannelJoin`); the joins this window.
    pub fn advance(&mut self, session: SessionId) -> u32 {
        self.joiners.push(session);
        self.joins = self.joins.saturating_add(1);
        self.joins
    }

    /// Adds `join` to its IP's record (GNUWorld's `jfChannel::addJoin`); a join without an IP is left out.
    pub fn add_join(&mut self, join: &JoinRecord) {
        let Some(ip) = join.ip else {
            return;
        };
        let entry = self.ip_entry(ip);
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
            let entry = self.ip_entry(ip);
            entry.parts = entry.parts.saturating_add(1);
        }
    }

    /// The record of `ip`, new and empty if none.
    fn ip_entry(&mut self, ip: IpAddr) -> &mut IpJoins {
        self.by_ip.entry(numeric_ip(ip)).or_insert_with(|| IpJoins {
            ip,
            joins: 0,
            parts: 0,
            seen_oper: false,
            seen_logged_in: false,
            sessions: Vec::new(),
        })
    }
}
