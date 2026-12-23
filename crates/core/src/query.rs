//! Network queries: read-only lookups over the latest live network state, for modules.
//!
//! A module gets a [`NetQuery`] from [`crate::Ctx::net`]. It pairs the state [`crate::Ctx::snapshot`] returns with a
//! [`NetIndex`] built from that same state, so lookups by IP address and CIDR block do not scan every user.
//!
//! The index is built at most once per state and shared by every module ([`NetCache`]): the first `Ctx::net()` call
//! after the state changed builds it, later calls (from any module) reuse it until the next live update or snapshot
//! replaces the state. Modules that never query pay nothing.
//!
//! Address lookups (`users_by_ip`, `users_in_cidr`, `clone_count`, `ident_clone_count`) use the index; everything else
//! (masks, realnames, channels, G-lines, jupes, servers) scans the state, which is linear in what it scans.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, Weak};

use ircu3_core::hlc::Stamp;
use ircu3_core::netconfig::NetRole;
use ircu3_core::rules;
use ircu3_core::state::{Channel, Gline, Jupe, User};
use rustworld_mesh::{ServerId, SessionId, State};
use rustworld_util::ip::Cidr;
use rustworld_util::mask::{UserHostMask, glob_match};

/// Users by IP address, built once from a [`State`].
///
/// Every user whose `ip` parses as an IPv4 or IPv6 address is indexed under its canonical form
/// ([`IpAddr::to_canonical`]), so an IPv4-mapped IPv6 address (`::ffff:a.b.c.d`) is indexed as the IPv4 address it
/// carries. Users whose `ip` does not parse are left out.
///
/// Complexity: building is O(u log u) for u users. A lookup by address is O(log a) for a distinct addresses; a CIDR
/// lookup is one ordered range scan, O(log a + m) for m addresses in the block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetIndex {
    /// Canonical address → users at it, in session order.
    by_ip: BTreeMap<IpAddr, Vec<SessionId>>,
}

impl NetIndex {
    /// Indexes the users of `state`.
    pub fn build(state: &State) -> NetIndex {
        let mut by_ip: BTreeMap<IpAddr, Vec<SessionId>> = BTreeMap::new();
        // `state.users` iterates in session order, so every list comes out sorted.
        for (session, user) in &state.users {
            if let Some(ip) = parse_ip(&user.ip) {
                by_ip.entry(ip).or_default().push(*session);
            }
        }
        NetIndex { by_ip }
    }

    /// Users at `ip` (canonicalised first), in session order.
    pub fn users_by_ip(&self, ip: IpAddr) -> &[SessionId] {
        self.by_ip
            .get(&ip.to_canonical())
            .map_or(&[], Vec::as_slice)
    }

    /// Every indexed (address, users) pair inside `cidr`, in address order.
    fn in_cidr<'a>(&'a self, cidr: &Cidr) -> impl Iterator<Item = &'a [SessionId]> + 'a {
        let (main, mapped) = cidr_ranges(cidr);
        let mapped = mapped.into_iter().flat_map(|r| self.by_ip.range(r));
        self.by_ip
            .range(main)
            .chain(mapped)
            .map(|(_, sessions)| sessions.as_slice())
    }
}

/// The user's `ip` text as a canonical address, if it parses.
fn parse_ip(text: &str) -> Option<IpAddr> {
    text.parse::<IpAddr>().ok().map(|ip| ip.to_canonical())
}

/// The key ranges of the index that lie inside `cidr`: its own block, and, for an IPv6 block that covers the
/// IPv4-mapped range `::ffff:0:0/96`, every IPv4 address (the index holds those as IPv4).
fn cidr_ranges(cidr: &Cidr) -> (RangeInclusive<IpAddr>, Option<RangeInclusive<IpAddr>>) {
    match cidr.addr() {
        IpAddr::V4(net) => {
            let last = u32::from(net) | u32::MAX.checked_shr(u32::from(cidr.bits())).unwrap_or(0);
            (IpAddr::V4(net)..=IpAddr::V4(Ipv4Addr::from(last)), None)
        }
        IpAddr::V6(net) => {
            let last = u128::from(net) | u128::MAX.checked_shr(u32::from(cidr.bits())).unwrap_or(0);
            let main = IpAddr::V6(net)..=IpAddr::V6(Ipv6Addr::from(last));
            // A block covering one mapped address covers them all: `Cidr` turns longer mapped prefixes into IPv4.
            let mapped = cidr
                .contains(IpAddr::V6(Ipv4Addr::UNSPECIFIED.to_ipv6_mapped()))
                .then_some(IpAddr::V4(Ipv4Addr::UNSPECIFIED)..=IpAddr::V4(Ipv4Addr::BROADCAST));
            (main, mapped)
        }
    }
}

/// One G-line, as [`NetQuery::glines`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlineInfo {
    /// The mask in the text form `Action::Gline` accepts: `user@host` (the host may be an IP mask such as
    /// `1.2.3.0/24`), `$R<realname>` or `#channel`.
    pub mask: String,
    /// The reason.
    pub reason: String,
    /// Nick of the operator that set it last.
    pub set_by: String,
    /// Active until then (wall milliseconds).
    pub expire_ms: u64,
    /// The record is forgotten after then (wall milliseconds).
    pub lifetime_ms: u64,
    /// Whether it is active (a deactivated G-line is kept until its lifetime ends).
    pub active: bool,
}

impl GlineInfo {
    /// The record of `g`, as modules see it (also carried by the G-line events, see [`crate::derive`]).
    pub(crate) fn from_gline(g: &Gline) -> GlineInfo {
        GlineInfo {
            mask: gline_mask(g),
            reason: g.reason.clone(),
            set_by: g.set_by.clone(),
            expire_ms: g.expire_ms,
            lifetime_ms: g.lifetime_ms,
            active: g.active,
        }
    }

    /// Whether `a` and `b` give the same [`GlineInfo`], without building either.
    pub(crate) fn same_record(a: &Gline, b: &Gline) -> bool {
        a.user == b.user
            && a.host == b.host
            && a.reason == b.reason
            && a.set_by == b.set_by
            && a.expire_ms == b.expire_ms
            && a.lifetime_ms == b.lifetime_ms
            && a.active == b.active
    }
}

/// The text mask of `g`: `user@host` when it has a host, else the user field alone, which holds the whole mask of a
/// realname (`$R…`) or BADCHAN (`#…`) G-line. This is the inverse of ircu3's `rules::make_gline`.
fn gline_mask(g: &Gline) -> String {
    match &g.host {
        Some(host) => format!("{}@{host}", g.user),
        None => g.user.clone(),
    }
}

/// One jupe, as [`NetQuery::jupes`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JupeInfo {
    /// The juped server name.
    pub server: String,
    /// The reason.
    pub reason: String,
    /// Active until then (wall milliseconds).
    pub expire_ms: u64,
    /// Whether it is active.
    pub active: bool,
    /// Nick of the operator that set it last (empty when unknown).
    pub set_by: String,
}

impl JupeInfo {
    /// The record of `j`, as modules see it (also carried by the jupe events, see [`crate::derive`]).
    pub(crate) fn from_jupe(j: &Jupe) -> JupeInfo {
        JupeInfo {
            server: j.server.clone(),
            reason: j.reason.clone(),
            expire_ms: j.expire_ms,
            active: j.active,
            set_by: j.set_by.clone(),
        }
    }

    /// Whether `a` and `b` give the same [`JupeInfo`], without building either.
    pub(crate) fn same_record(a: &Jupe, b: &Jupe) -> bool {
        a.server == b.server
            && a.reason == b.reason
            && a.expire_ms == b.expire_ms
            && a.active == b.active
            && a.set_by == b.set_by
    }
}

/// One member of the network config, as [`NetQuery::servers`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    /// Server name.
    pub name: String,
    /// Server id.
    pub id: ServerId,
    /// `hub`, `leaf` or `service`.
    pub role: String,
    /// False when the state has a side (after a partition) that leaves this server out.
    pub linked: bool,
    /// Since when (wall milliseconds) the server has been continuously away, when it is.
    pub absent_since_ms: Option<u64>,
    /// Number of users it owns.
    pub users: usize,
}

/// Read-only queries over one state and its [`NetIndex`]. Cheap to clone (two `Arc`s).
///
/// Every list of sessions comes back in session order.
#[derive(Debug, Clone)]
pub struct NetQuery {
    state: Arc<State>,
    index: Arc<NetIndex>,
}

impl NetQuery {
    /// Queries over `state`, building its index now. Modules get theirs from [`crate::Ctx::net`], which shares one
    /// index per state; this is for a state at hand, such as a `Delivery` snapshot, or tests.
    pub fn new(state: Arc<State>) -> NetQuery {
        let index = Arc::new(NetIndex::build(&state));
        NetQuery { state, index }
    }

    /// Queries over `state` with an index already built from it.
    pub fn with_index(state: Arc<State>, index: Arc<NetIndex>) -> NetQuery {
        NetQuery { state, index }
    }

    /// The state queried.
    pub fn state(&self) -> &State {
        &self.state
    }

    /// The index in use.
    pub fn index(&self) -> &Arc<NetIndex> {
        &self.index
    }

    /// The user with this session, if any.
    pub fn user(&self, session: SessionId) -> Option<&User> {
        self.state.users.get(&session)
    }

    /// The host others see for the user with this session ([`displayed_host`]), if there is one.
    pub fn displayed_host(&self, session: SessionId) -> Option<String> {
        self.user(session).map(|u| displayed_host(&self.state, u))
    }

    /// Users at `ip`; an IPv4-mapped IPv6 address finds the users at the IPv4 address it carries. O(log a).
    pub fn users_by_ip(&self, ip: IpAddr) -> Vec<SessionId> {
        self.index.users_by_ip(ip).to_vec()
    }

    /// Users whose address lies in `cidr`. O(log a + m) for m addresses in the block, plus sorting the result.
    pub fn users_in_cidr(&self, cidr: &Cidr) -> Vec<SessionId> {
        let mut out: Vec<SessionId> = self.index.in_cidr(cidr).flatten().copied().collect();
        out.sort_unstable();
        out
    }

    /// Users matching `mask`: the ident glob-matches `mask.user`, and `mask.host` glob-matches the user's host or its
    /// IP text (as stored, or canonical), or `mask.host` parses as a [`Cidr`] that holds the user's address (a bare
    /// IPv6 address parses as its /64, see [`Cidr::parse`]). Globs follow [`glob_match`]. Scans every user: O(u).
    ///
    /// The host is the user's real host: ircu3 keeps it in the state whatever the user's modes, and derives the hidden
    /// host others see (`<account>.<hidden_host>`, with `+x` and an account) from it only for display. A mask on a
    /// hidden host therefore matches no one, as a G-line on one does not in ircu.
    pub fn users_matching(&self, mask: &UserHostMask) -> Vec<SessionId> {
        let cidr = Cidr::parse(&mask.host).ok();
        self.state
            .users
            .iter()
            .filter(|(_, u)| glob_match(&mask.user, &u.ident) && host_matches(&mask.host, cidr, u))
            .map(|(s, _)| *s)
            .collect()
    }

    /// Users whose realname glob-matches `glob` ([`glob_match`]). Scans every user: O(u).
    pub fn users_by_realname(&self, glob: &str) -> Vec<SessionId> {
        self.state
            .users
            .iter()
            .filter(|(_, u)| glob_match(glob, &u.realname))
            .map(|(s, _)| *s)
            .collect()
    }

    /// Number of users whose address lies in `cidr`. O(log a + m), no allocation.
    pub fn clone_count(&self, cidr: &Cidr) -> usize {
        self.index.in_cidr(cidr).map(<[SessionId]>::len).sum()
    }

    /// Number of users whose address lies in `cidr` and whose ident equals `ident`, ignoring ASCII case.
    /// O(log a + m + n) for n users in the block.
    pub fn ident_clone_count(&self, ident: &str, cidr: &Cidr) -> usize {
        self.index
            .in_cidr(cidr)
            .flatten()
            .filter_map(|s| self.state.users.get(s))
            .filter(|u| u.ident.eq_ignore_ascii_case(ident))
            .count()
    }

    /// Every G-line (active or not), in key order.
    pub fn glines(&self) -> Vec<GlineInfo> {
        self.state
            .glines
            .values()
            .map(GlineInfo::from_gline)
            .collect()
    }

    /// The G-line set on `mask`, looked up the way the network keys G-lines (casefolded; a mask without `@` is
    /// `*@mask`, as ircu3 reads it).
    pub fn gline(&self, mask: &str) -> Option<GlineInfo> {
        let key = rules::make_gline(mask, "", 0, 0, false, "", Stamp::ZERO)?.key();
        self.state.glines.get(&key).map(GlineInfo::from_gline)
    }

    /// Every jupe, in key order.
    pub fn jupes(&self) -> Vec<JupeInfo> {
        self.state.jupes.values().map(JupeInfo::from_jupe).collect()
    }

    /// Every member of the network config, in id order; empty before the first config.
    ///
    /// Counts each member's users, so it walks every user: O(users). Do not call it per event on a hot path; cache what
    /// you need (such as this member's id) and refresh it on `ServerLinked`, `Ready` or `Resync`.
    pub fn servers(&self) -> Vec<ServerInfo> {
        let Some(net) = &self.state.network else {
            return Vec::new();
        };
        let mut users: BTreeMap<ServerId, usize> = BTreeMap::new();
        for u in self.state.users.values() {
            *users.entry(u.owner.server).or_insert(0) += 1;
        }
        let mut out: Vec<ServerInfo> = net
            .members
            .iter()
            .map(|m| ServerInfo {
                name: m.name.clone(),
                id: m.id,
                role: role_name(m.role).to_owned(),
                linked: member_linked(&self.state, m.id),
                absent_since_ms: member_absent_since_ms(&self.state, m.id),
                users: users.get(&m.id).copied().unwrap_or(0),
            })
            .collect();
        out.sort_by_key(|s| s.id);
        out
    }

    /// The channels for which `pred` holds, given each channel's casefolded name (its key in `State::channels`; the
    /// display name is `Channel::name`) and the channel. Returns the casefolded names, in order. Scans every channel.
    pub fn channels_where(&self, pred: impl Fn(&str, &Channel) -> bool) -> Vec<String> {
        self.state
            .channels
            .iter()
            .filter(|(name, c)| pred(name, c))
            .map(|(name, _)| name.clone())
            .collect()
    }
}

/// Whether network member `id` is linked in `state`: true unless the state has a side (after a partition) that leaves
/// it out. Shared with [`crate::derive`], which turns changes of it into `ServerSplit` / `ServerLinked`.
pub(crate) fn member_linked(state: &State, id: ServerId) -> bool {
    state.side.as_ref().is_none_or(|side| side.contains(&id))
}

/// The network's size in `state`: users, channels, configured members and those linked on our side (for the metrics).
pub(crate) fn network_size(state: &State) -> rustworld_metrics::NetworkSize {
    let (servers, linked) = state.network.as_ref().map_or((0, 0), |net| {
        let linked = net
            .members
            .iter()
            .filter(|m| member_linked(state, m.id))
            .count();
        (net.members.len(), linked)
    });
    let n = |v: usize| u64::try_from(v).unwrap_or(u64::MAX);
    rustworld_metrics::NetworkSize {
        users: n(state.users.len()),
        channels: n(state.channels.len()),
        servers: n(servers),
        servers_linked: n(linked),
    }
}

/// Since when (wall milliseconds) network member `id` has been continuously away in `state`, when it is.
pub(crate) fn member_absent_since_ms(state: &State, id: ServerId) -> Option<u64> {
    state.absent_since.get(&id).map(|s| s.wall_ms)
}

/// The host others see for `user` in `state`, as ircu shows it: `<account>.<hidden_host>` (the network config's
/// `hidden_host` suffix, ircu's `FEAT_HIDDEN_HOST`) once the user has `+x` and an account, else the real host
/// (ircu3's `rules::displayed_host`). Modules use it where a GNUWorld module reads `iClient::getNickUserHost()`.
pub fn displayed_host(state: &State, user: &User) -> String {
    rules::displayed_host(user, &rules::settings(state)).into_owned()
}

/// The hidden host of `user` in `state`, whatever its modes: `<account>.<hidden_host>` (the network config's
/// `hidden_host` suffix), with the account empty when the user has none, as GNUWorld's `getAccount() +
/// getHiddenHostSuffix()` gives it. A module that must show the hidden form of a host that is not hidden (GNUWorld's
/// INFO, CHANINFOCommand.cc 277-281) uses it; [`displayed_host`] is the host others see.
pub fn hidden_host(state: &State, user: &User) -> String {
    format!(
        "{}.{}",
        user.account.as_deref().unwrap_or_default(),
        rules::settings(state).hidden_host
    )
}

/// The host part of [`NetQuery::users_matching`].
fn host_matches(pattern: &str, cidr: Option<Cidr>, u: &User) -> bool {
    if glob_match(pattern, &u.host) || glob_match(pattern, &u.ip) {
        return true;
    }
    let Some(ip) = parse_ip(&u.ip) else {
        return false;
    };
    // An IPv4 user is also inside an IPv6 block that covers the mapped range (`::/0`, `::ffff:0:0/96`), as in
    // `users_in_cidr`.
    let in_cidr = |c: Cidr| match ip {
        IpAddr::V4(v4) => c.contains(ip) || c.contains(IpAddr::V6(v4.to_ipv6_mapped())),
        IpAddr::V6(_) => c.contains(ip),
    };
    cidr.is_some_and(in_cidr) || glob_match(pattern, &ip.to_string())
}

fn role_name(role: NetRole) -> &'static str {
    match role {
        NetRole::Hub => "hub",
        NetRole::Leaf => "leaf",
        NetRole::Service => "service",
        NetRole::Gateway => "gateway",
    }
}

/// The [`NetIndex`] of the latest live state, shared by every module's [`crate::Ctx`].
///
/// It remembers the state it was built from by identity (the `Arc` allocation, held weakly so an old state is not
/// kept alive). Each live update and each snapshot (`Resync`) arrives as a new `Arc<State>`, so the index is rebuilt
/// exactly when the state changes, and reused for every query in between. Keying by the state itself, rather than by
/// a sequence number, cannot pair a state with the index of another.
///
/// Building happens under the lock on the first query of a state, in the querying module's task; the core actor
/// never takes the lock.
#[derive(Debug, Default)]
pub struct NetCache {
    slot: Mutex<Option<(Weak<State>, Arc<NetIndex>)>>,
}

impl NetCache {
    /// An empty cache.
    pub fn new() -> NetCache {
        NetCache::default()
    }

    /// The index of `state`: the cached one if it was built from this very `Arc`, else a new one, cached.
    pub fn index_for(&self, state: &Arc<State>) -> Arc<NetIndex> {
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((built_from, index)) = slot.as_ref()
            && std::ptr::eq(built_from.as_ptr(), Arc::as_ptr(state))
        {
            return Arc::clone(index);
        }
        let index = Arc::new(NetIndex::build(state));
        *slot = Some((Arc::downgrade(state), Arc::clone(&index)));
        index
    }

    /// Queries over `state`, with its cached (or newly built) index.
    pub fn query(&self, state: Arc<State>) -> NetQuery {
        let index = self.index_for(&state);
        NetQuery { state, index }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::collections::BTreeSet;

    use ircu3_core::hlc::Stamp;
    use ircu3_core::ids::Incarnation;
    use ircu3_core::netconfig::NetConfig;
    use ircu3_core::state::Jupe;
    use rustworld_mesh::testkit::{StateBuilder, sid};

    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn cidr(s: &str) -> Cidr {
        Cidr::parse(s).unwrap()
    }

    fn mask(s: &str) -> UserHostMask {
        UserHostMask::parse(s).unwrap()
    }

    fn sids(ns: &[u128]) -> Vec<SessionId> {
        ns.iter().map(|n| sid(*n)).collect()
    }

    /// Users:
    /// 1 alice ~alice  host.example.com  10.0.0.1
    /// 2 bob   bob     other.example.net 10.0.0.1
    /// 3 carol ~Alice  cloak.users.net   10.0.1.7
    /// 4 dave  dave    v6.example.org    2001:db8::1
    /// 5 erin  ERIN    v6b.example.org   2001:db8::ff
    /// 6 frank frank   mapped.example    ::ffff:10.0.0.9
    /// 7 gina  gina    nowhere           (no ip)
    /// 8 hank  hank    far.example       2001:db9::1
    fn state() -> State {
        let mut s = StateBuilder::new()
            .user(1, "alice", "~alice", "host.example.com", "10.0.0.1")
            .user(2, "bob", "bob", "other.example.net", "10.0.0.1")
            .user(3, "carol", "~Alice", "cloak.users.net", "10.0.1.7")
            .user(4, "dave", "dave", "v6.example.org", "2001:db8::1")
            .user(5, "erin", "ERIN", "v6b.example.org", "2001:db8::ff")
            .user(6, "frank", "frank", "mapped.example", "::ffff:10.0.0.9")
            .user(7, "gina", "gina", "nowhere", "")
            .user(8, "hank", "hank", "far.example", "2001:db9::1")
            .channel("#Rust")
            .member("#Rust", 1, true, false)
            .channel("#empty")
            .build();
        for (n, real) in [
            (1, "Alice Liddell"),
            (2, "Bob the Builder"),
            (3, "alice again"),
        ] {
            s.users.get_mut(&sid(n)).unwrap().realname = real.to_owned();
        }
        s
    }

    fn q() -> NetQuery {
        NetQuery::new(Arc::new(state()))
    }

    #[test]
    fn the_displayed_host_is_the_hidden_one_with_x_and_an_account() {
        let s = StateBuilder::new()
            .user(1, "plain", "p", "real.example", "10.0.0.1")
            .user(2, "hidden", "h", "real.example", "10.0.0.2")
            .account(2, "acct", 7, 0)
            .umodes(2, "+x")
            .user(3, "xonly", "x", "real.example", "10.0.0.3")
            .umodes(3, "+x")
            .user(4, "acctonly", "a", "real.example", "10.0.0.4")
            .account(4, "other", 8, 0)
            .build();
        let q = NetQuery::new(Arc::new(s));
        let host = |n| q.displayed_host(sid(n)).unwrap();
        assert_eq!(host(1), "real.example");
        // No network config: ircu's default suffix.
        assert_eq!(host(2), "acct.users.undernet.org");
        assert_eq!(host(3), "real.example");
        assert_eq!(host(4), "real.example");
        assert_eq!(q.displayed_host(sid(99)), None);
    }

    #[test]
    fn the_hidden_host_is_shown_without_x_too() {
        let s = StateBuilder::new()
            .user(1, "plain", "p", "real.example", "10.0.0.1")
            .account(1, "acct", 7, 0)
            .user(2, "hidden", "h", "real.example", "10.0.0.2")
            .account(2, "other", 8, 0)
            .umodes(2, "+x")
            .user(3, "none", "n", "real.example", "10.0.0.3")
            .build();
        let host = |n| hidden_host(&s, s.users.get(&sid(n)).unwrap());
        assert_eq!(host(1), "acct.users.undernet.org");
        assert_eq!(host(2), "other.users.undernet.org");
        // GNUWorld's `getAccount()` is empty without an account.
        assert_eq!(host(3), ".users.undernet.org");
    }

    #[test]
    fn users_by_ip_finds_canonical_addresses() {
        let q = q();
        assert_eq!(q.users_by_ip(ip("10.0.0.1")), sids(&[1, 2]));
        assert_eq!(q.users_by_ip(ip("::ffff:10.0.0.1")), sids(&[1, 2]));
        assert_eq!(q.users_by_ip(ip("10.0.0.9")), sids(&[6]));
        assert_eq!(q.users_by_ip(ip("2001:db8::1")), sids(&[4]));
        assert!(q.users_by_ip(ip("192.0.2.1")).is_empty());
    }

    #[test]
    fn users_in_cidr_v4_v6_and_mapped() {
        let q = q();
        assert_eq!(q.users_in_cidr(&cidr("10.0.0.0/24")), sids(&[1, 2, 6]));
        assert_eq!(q.users_in_cidr(&cidr("10.0.0.0/16")), sids(&[1, 2, 3, 6]));
        assert_eq!(q.users_in_cidr(&cidr("10.0.0.1/32")), sids(&[1, 2]));
        assert_eq!(q.users_in_cidr(&cidr("2001:db8::/32")), sids(&[4, 5]));
        assert_eq!(q.users_in_cidr(&cidr("2001:db8::/120")), sids(&[4, 5]));
        assert_eq!(q.users_in_cidr(&cidr("2001:db8::1/128")), sids(&[4]));
        // A mapped block is the IPv4 block it carries.
        assert_eq!(
            q.users_in_cidr(&cidr("::ffff:10.0.0.0/120")),
            sids(&[1, 2, 6])
        );
        // An IPv6 block covering the mapped range holds every IPv4 user.
        assert_eq!(q.users_in_cidr(&cidr("::/0")), sids(&[1, 2, 3, 4, 5, 6, 8]));
        assert_eq!(q.users_in_cidr(&cidr("0.0.0.0/0")), sids(&[1, 2, 3, 6]));
    }

    #[test]
    fn clone_counts_v4_v6_and_mapped() {
        let q = q();
        assert_eq!(q.clone_count(&cidr("10.0.0.0/24")), 3);
        assert_eq!(q.clone_count(&cidr("10.0.0.1/32")), 2);
        // The mapped user counts as IPv4.
        assert_eq!(q.clone_count(&cidr("10.0.0.9/32")), 1);
        assert_eq!(q.clone_count(&cidr("2001:db8::/32")), 2);
        assert_eq!(q.clone_count(&cidr("2001:db8::/64")), 2);
        assert_eq!(q.clone_count(&cidr("2001::/16")), 3);
        assert_eq!(q.clone_count(&cidr("192.0.2.0/24")), 0);
    }

    #[test]
    fn ident_clone_count_ignores_ascii_case() {
        let q = q();
        assert_eq!(q.ident_clone_count("~alice", &cidr("10.0.0.0/16")), 2);
        assert_eq!(q.ident_clone_count("~ALICE", &cidr("10.0.0.0/24")), 1);
        assert_eq!(q.ident_clone_count("erin", &cidr("2001:db8::/32")), 1);
        assert_eq!(q.ident_clone_count("nobody", &cidr("10.0.0.0/8")), 0);
    }

    #[test]
    fn users_matching_host_ip_text_and_cidr() {
        let q = q();
        // Real host.
        assert_eq!(q.users_matching(&mask("*@*.example.com")), sids(&[1]));
        // IP text glob.
        assert_eq!(q.users_matching(&mask("*@10.0.0.*")), sids(&[1, 2, 6]));
        // CIDR host.
        assert_eq!(
            q.users_matching(&mask("*@10.0.0.0/16")),
            sids(&[1, 2, 3, 6])
        );
        assert_eq!(q.users_matching(&mask("*@2001:db8::/32")), sids(&[4, 5]));
        // Ident glob, case-insensitive.
        assert_eq!(q.users_matching(&mask("~ALICE@*")), sids(&[1, 3]));
        assert_eq!(q.users_matching(&mask("~alice@10.0.0.0/24")), sids(&[1]));
        assert!(q.users_matching(&mask("*@nomatch.example")).is_empty());
        // An IPv6 block covering the mapped range matches IPv4 users too, as users_in_cidr does.
        assert_eq!(
            q.users_matching(&mask("*@::/0")),
            q.users_in_cidr(&cidr("::/0"))
        );
    }

    #[test]
    fn users_by_realname_globs() {
        let q = q();
        assert_eq!(q.users_by_realname("alice*"), sids(&[1, 3]));
        assert_eq!(q.users_by_realname("*builder"), sids(&[2]));
        assert!(q.users_by_realname("nobody").is_empty());
    }

    #[test]
    fn user_and_state_passthrough() {
        let q = q();
        assert_eq!(q.user(sid(2)).unwrap().nick, "bob");
        assert!(q.user(sid(99)).is_none());
        assert_eq!(q.state().users.len(), 8);
    }

    #[test]
    fn channels_where_filters() {
        let q = q();
        assert_eq!(
            q.channels_where(|_, c| !c.members.is_empty()),
            vec!["#rust".to_owned()]
        );
        assert_eq!(
            q.channels_where(|name, _| name.starts_with("#e")),
            vec!["#empty".to_owned()]
        );
    }

    fn gline_state() -> State {
        StateBuilder::new()
            .gline("*@bad.example.com", "host")
            .gline("~evil@10.1.0.0/16", "ip")
            .gline("$Rspam*bot", "realname")
            .gline("#Warez", "badchan")
            .build()
    }

    #[test]
    fn glines_list_every_mask_form() {
        let q = NetQuery::new(Arc::new(gline_state()));
        let mut masks: Vec<String> = q.glines().into_iter().map(|g| g.mask).collect();
        masks.sort();
        assert_eq!(
            masks,
            vec![
                "#Warez",
                "$Rspam*bot",
                "*@bad.example.com",
                "~evil@10.1.0.0/16"
            ]
        );
        let g = q.gline("~evil@10.1.0.0/16").unwrap();
        assert_eq!(
            g,
            GlineInfo {
                mask: "~evil@10.1.0.0/16".to_owned(),
                reason: "ip".to_owned(),
                set_by: "testkit".to_owned(),
                expire_ms: u64::MAX,
                lifetime_ms: u64::MAX,
                active: true,
            }
        );
    }

    #[test]
    fn gline_lookup_by_each_mask_form() {
        let q = NetQuery::new(Arc::new(gline_state()));
        assert_eq!(q.gline("*@bad.example.com").unwrap().reason, "host");
        // Casefolded key; a bare host is `*@host`.
        assert_eq!(q.gline("*@BAD.example.COM").unwrap().reason, "host");
        assert_eq!(q.gline("bad.example.com").unwrap().reason, "host");
        assert_eq!(q.gline("~evil@10.1.0.0/16").unwrap().reason, "ip");
        assert_eq!(q.gline("$Rspam*bot").unwrap().reason, "realname");
        assert_eq!(q.gline("#warez").unwrap().mask, "#Warez");
        assert!(q.gline("*@other").is_none());
        assert!(q.gline("").is_none());
    }

    #[test]
    fn jupes_listed() {
        let mut s = State::new();
        s.jupes.insert(
            "bad.server".to_owned(),
            Jupe {
                server: "Bad.Server".to_owned(),
                reason: "go away".to_owned(),
                expire_ms: 1234,
                lastmod: Stamp::ZERO,
                active: true,
                set_by: "oper".to_owned(),
            },
        );
        let q = NetQuery::new(Arc::new(s));
        assert_eq!(
            q.jupes(),
            vec![JupeInfo {
                server: "Bad.Server".to_owned(),
                reason: "go away".to_owned(),
                expire_ms: 1234,
                active: true,
                set_by: "oper".to_owned(),
            }]
        );
    }

    fn netconfig() -> NetConfig {
        let member = |id: u32, name: &str, role: &str| {
            serde_json::json!({
                "id": id, "name": name, "role": role, "votes": 1, "cert_sha256": "ab".repeat(32),
            })
        };
        serde_json::from_value(serde_json::json!({
            "version": 1,
            "name": "testnet",
            "admin_key": "0123456789abcdef".repeat(4),
            "members": [
                member(2, "leaf.example.net", "leaf"),
                member(1, "hub.example.net", "hub"),
                member(3, "x.services.org", "service"),
            ],
            "links": [],
        }))
        .unwrap()
    }

    #[test]
    fn servers_without_config_is_empty() {
        assert!(q().servers().is_empty());
    }

    #[test]
    fn servers_whole_network_all_linked() {
        let mut s = state();
        s.network = Some(netconfig());
        let servers = NetQuery::new(Arc::new(s)).servers();
        let ids: Vec<u32> = servers.iter().map(|s| s.id.0).collect();
        assert_eq!(ids, vec![1, 2, 3]);
        assert!(
            servers
                .iter()
                .all(|s| s.linked && s.absent_since_ms.is_none())
        );
        assert_eq!(servers[0].name, "hub.example.net");
        assert_eq!(servers[0].role, "hub");
        assert_eq!(servers[1].role, "leaf");
        assert_eq!(servers[2].role, "service");
        // Every testkit user is owned by server 1.
        assert_eq!(servers[0].users, 8);
        assert_eq!(servers[1].users, 0);
    }

    #[test]
    fn servers_after_partition() {
        let mut s = state();
        s.network = Some(netconfig());
        s.side = Some(BTreeSet::from([ServerId(1), ServerId(3)]));
        s.absent_since.insert(
            ServerId(2),
            Stamp {
                wall_ms: 5000,
                counter: 0,
                server: ServerId(1),
                incarnation: Incarnation(1),
            },
        );
        let servers = NetQuery::new(Arc::new(s)).servers();
        assert!(servers[0].linked);
        assert!(!servers[1].linked);
        assert_eq!(servers[1].absent_since_ms, Some(5000));
        assert!(servers[2].linked);
        assert_eq!(servers[2].absent_since_ms, None);
    }

    #[test]
    fn cache_reuses_index_for_same_state_and_rebuilds_for_new() {
        let cache = NetCache::new();
        let first = Arc::new(state());
        let a = cache.index_for(&first);
        let b = cache.index_for(&first);
        assert!(Arc::ptr_eq(&a, &b));
        assert!(Arc::ptr_eq(cache.query(Arc::clone(&first)).index(), &a));

        // The next live update (or a snapshot) is a new state.
        let second = Arc::new(
            StateBuilder::new()
                .user(1, "x", "x", "h", "192.0.2.1")
                .build(),
        );
        let c = cache.index_for(&second);
        assert!(!Arc::ptr_eq(&a, &c));
        assert_eq!(c.users_by_ip(ip("192.0.2.1")), sids(&[1]).as_slice());
        assert!(Arc::ptr_eq(&c, &cache.index_for(&second)));
    }

    #[test]
    fn cache_rebuilds_for_equal_but_distinct_state() {
        // A resync to an identical state still arrives as a new `Arc`, and gets a fresh index.
        let cache = NetCache::new();
        let a = cache.index_for(&Arc::new(state()));
        let b = cache.index_for(&Arc::new(state()));
        assert!(!Arc::ptr_eq(&a, &b));
        assert_eq!(*a, *b);
    }
}
