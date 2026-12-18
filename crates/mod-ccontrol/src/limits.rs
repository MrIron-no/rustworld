//! Connection limits: how many clients a netblock, an ISP or a single address may have on the network.
//!
//! Limits are kept per *limit group* (an ISP or a customer, `ccontrol.limit_groups`), each owning netblocks
//! (`ccontrol.limit_netblocks`). A client is held to the groups whose netblocks contain its address, chosen the way
//! GNUWorld's mod.ccontrol chooses them (see [`matching`]). Each chosen group counts clients in a *counting block*:
//! the client's address masked to the group's `clone_cidr_v4` / `clone_cidr_v6` prefix, or, for a group with
//! `is_group`, all of the group's netblocks together. When the prefix is wider than the matched netblock (a /16
//! counting prefix on a /24 netblock), only the clients inside the netblock are counted: clients elsewhere in the
//! prefix are not this group's clients, and an automatic G-line covers the netblock rather than the prefix. A client
//! is over the limit when the clients in that area, itself included,
//! number more than `max_clones`, or more than `max_ident` with its ident (compared ignoring ASCII case).
//!
//! A group's `gline_unidented` flag only reports: unidented clients (an ident starting with `~`) of such a group are
//! reported, never refused and never G-lined. GNUWorld meant to G-line `~*@<ip>` for them, but its decision is
//! overwritten by the connection-count comparison, which an unidented entry (count 0, limit 0) never fails; the flag is
//! kept, with that observed behaviour, for compatibility with existing tables.
//!
//! The network state is the truth: counts come from [`NetQuery`] each time, never from counters kept across events.
//! The only state the engine keeps is short-lived, timed on the monotonic clock:
//!
//! - *pending* clients: registration checks that were allowed but whose user is not in the network state yet. They
//!   count like connected clients, so a burst of connections from one block is refused even before the first of them
//!   finishes registering. An entry goes when its check ends ([`Limits::on_check_done`]), after [`PENDING_TTL`], or
//!   when a user connects with its address and ident (ignoring ASCII case): each new user takes the place of the
//!   oldest such entry, one entry per user (the nick is not compared: a client may register under another nick than
//!   the one it was checked with). Users already connected never clear entries, so clients sharing an address and
//!   ident with them still count while they register;
//! - the masks recently G-lined, so the same mask is not G-lined again within [`REGLINE_GUARD`];
//! - when each report was last made, to throttle the reports.
//!
//! Two paths act on the limits:
//!
//! - **Registration checks** ([`Limits::on_check`]): as in GNUWorld, only the connection count refuses. A client over
//!   the `max_clones` limit of any active group it is held to is refused with `Connection limit exceeded from <ip>`
//!   followed by `url_excessive_conn`, and every limit it exceeds is reported. `no_gline` does not stop the refusal
//!   (it only stops the automatic G-line after connect), and ident excess does not refuse.
//! - **New users** ([`Limits::on_connect`]): checks fail open (no checker, a full inbox, a timeout), and ident excess
//!   is only acted on here, so a user can connect over a limit. As GNUWorld does, such a user's block is then G-lined
//!   automatically for `cclones_gline_time`: `*@<block>` for too many connections, `<ident>@<block>` for too many with
//!   one ident; a group with `is_group` is G-lined on each of its netblocks, any other group on the block it counts for
//!   each limit exceeded. Only a user that connected within [`NEW_CONNECTION_MS`] is G-lined: users the network shows
//!   again after a split heals (an older or unknown connect time) are reported instead. A `no_gline` group is only
//!   reported. Each automatic G-line gets a tracking id, appended to its reason as ` - ID: <id>`, and is stored in
//!   the G-line table under the pseudo-user's nick: the check path, which never waits for the database, hands the row
//!   to the module task ([`Limits::take_auto_glines`]). It is recorded in the audit log as `AUTOGLINE`, where
//!   GNUWorld writes it to its command log.
//!
//! The connect time comes from the user's server and the wall clock from this member's, so the two are compared across
//! clocks: a user counts as new when it connected at most [`NEW_CONNECTION_MS`] before this member's clock, give or
//! take [`CLOCK_SKEW_MS`] either way. A server running a few seconds behind or ahead still has its new users G-lined;
//! one that claims a connect time further in the future than that says nothing about when the user connected, and
//! its user is only reported.
//!
//! Refusals are reported as one line each (`R(<kind>): ...`) under the log sub-target `limits` (which a `limitschan`
//! sink shows). The excesses found after connect that are not G-lined go to the module's main log target (the
//! `msgchan`), as GNUWorld sends them to its message channel. Unidented clients of a `no_gline` group are not reported,
//! as in GNUWorld. Reports made after connect are throttled to one per group and mask per `excess_report_interval`,
//! unless the count grew by [`REPORT_STEP`] since the last one.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};

use rustworld_core::{AuditRecord, CheckAnswer, Ctx, NetQuery, RegCheck};
use rustworld_mesh::{Action, QueryId, SessionId, Source};
use rustworld_util::ip::{Cidr, min_bits, wider_than_min_bits};
use tokio::time::{Duration, Instant};
use tracing::Level;

use crate::config::Config;
use crate::gline::tracking_id;
use crate::store::{LimitGroup, Netblock, NewGline, Settings, Snapshot};

/// How long an allowed check counts as a pending client at most.
pub const PENDING_TTL: Duration = Duration::from_secs(30);

/// How long after an automatic G-line the same mask is not G-lined again.
pub const REGLINE_GUARD: Duration = Duration::from_secs(30);

/// How recently a user must have connected (by its server's wall clock, ms) to be G-lined automatically.
pub const NEW_CONNECTION_MS: u64 = 60_000;

/// How far a server's clock may run behind or ahead of this member's (ms) for its new users to still count as new.
pub const CLOCK_SKEW_MS: u64 = 5_000;

/// An excess reported after connect is reported again before the report interval is over once its count grew by
/// this much.
pub const REPORT_STEP: usize = 100;

/// The clocks an event is handled at.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    /// The wall clock (unix ms), compared with users' connect times and used for G-line expiry.
    pub wall_ms: u64,
    /// The monotonic clock, timing the engine's short-lived state.
    pub now: Instant,
}

/// The log sub-target of the limit reports.
pub const LOG_TARGET: &str = "limits";

/// A client whose check was allowed and whose user is not in the network state yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingClient {
    /// The client's address, canonical (IPv4-mapped IPv6 as IPv4).
    pub ip: IpAddr,
    /// The client's ident as given in the check.
    pub ident: String,
    /// When the check was allowed.
    pub since: Instant,
}

/// A netblock that applies to a client, with its group.
#[derive(Debug, Clone, Copy)]
pub struct Matched<'a> {
    /// The group the client is held to.
    pub group: &'a LimitGroup,
    /// The group's netblock that contains the client.
    pub block: &'a Netblock,
}

/// The limit groups that apply to `ip`: GNUWorld's selection over the netblocks of `tables` that contain it.
///
/// The blocks are taken `force_count` groups first, then longest prefix first (store order breaks ties). Going down
/// that list, every block is taken until a block without `force_count` is wider than the narrowest *active* block
/// taken so far; so the narrowest active block wins, while a wider block of a `force_count` group is held to as
/// well. A netblock may belong to several groups (GNUWorld's stock `default32` and `default24` both hold
/// `0.0.0.0/0`): blocks as narrow as the narrowest taken are all taken, so the client is held to each of those groups. An inactive block does not stop the walk: the next wider block then applies. A `force_count` block is
/// dropped when a block taken without `force_count` already counts with the same prefix (its clients are counted
/// there). Inactive groups are left out of the result.
pub fn matching(ip: IpAddr, tables: &Snapshot) -> Vec<Matched<'_>> {
    let ip = ip.to_canonical();
    let mut candidates: Vec<Matched<'_>> = tables
        .netblocks
        .iter()
        .filter(|b| b.cidr.contains(ip))
        .filter_map(|block| {
            let group = tables.limit_groups.get(&block.group_id)?;
            Some(Matched { group, block })
        })
        .collect();
    // Stable: within each part the store order (longest prefix first) is kept.
    candidates.sort_by_key(|m| !m.group.force_count);

    let mut taken = Vec::new();
    let mut plain_clone_bits = Vec::new();
    let mut narrowest = 0u8;
    for m in candidates {
        let bits = m.block.cidr.bits();
        if !m.group.force_count && bits < narrowest {
            break;
        }
        if !m.group.force_count {
            plain_clone_bits.push(clone_bits(m.group, ip));
        }
        if bits > narrowest && m.group.active {
            narrowest = bits;
        }
        taken.push(m);
    }
    taken.retain(|m| {
        m.group.active
            && !(m.group.force_count && plain_clone_bits.contains(&clone_bits(m.group, ip)))
    });
    taken
}

/// The prefix `group` counts clients of `ip`'s family by; `None` when the stored value is out of range.
fn clone_bits(group: &LimitGroup, ip: IpAddr) -> Option<u8> {
    let bits = match ip.to_canonical() {
        IpAddr::V4(_) => group.clone_cidr_v4,
        IpAddr::V6(_) => group.clone_cidr_v6,
    };
    u8::try_from(bits).ok()
}

/// Where a group counts a client's connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Area {
    /// The client's address masked to the group's counting prefix.
    Block(Cidr),
    /// Every netblock of an `is_group` group.
    Group(Vec<Cidr>),
}

impl Area {
    /// Whether `ip` is counted in this area.
    fn contains(&self, ip: IpAddr) -> bool {
        match self {
            Area::Block(c) => c.contains(ip),
            Area::Group(cs) => cs.iter().any(|c| c.contains(ip)),
        }
    }
}

/// How a matched group counts a client: the area counted and the names reports give it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counting {
    /// The connections counted together.
    pub area: Area,
    /// The counting prefix as text (`10.0.0.1/32`), or the matched netblock for an `is_group` group.
    pub label: String,
    /// The block counted, as text: the counting prefix, or the matched netblock when the prefix is wider (and for an
    /// `is_group` group). Automatic G-lines cover it.
    pub counted: String,
}

/// How the group of `m` counts a client at `ip`; `None` when the group's stored counting prefix is out of range.
///
/// An `is_group` group counts all its netblocks together. Any other group counts the client's address masked to its
/// counting prefix; a prefix wider than the matched netblock would count clients outside it, so the netblock, the
/// narrower of the two blocks around the address, is counted (and G-lined) instead, while reports still name the
/// prefix.
pub fn counting(m: &Matched<'_>, ip: IpAddr, tables: &Snapshot) -> Option<Counting> {
    let Matched { group, block } = *m;
    if group.is_group {
        let blocks = tables
            .netblocks
            .iter()
            .filter(|b| b.group_id == group.id)
            .map(|b| b.cidr)
            .collect();
        return Some(Counting {
            area: Area::Group(blocks),
            label: block.cidr.to_string(),
            counted: block.cidr.to_string(),
        });
    }
    let bits = clone_bits(group, ip)?;
    let prefix = Cidr::mask(ip, bits).ok()?;
    let counted = if bits < block.cidr.bits() {
        block.cidr
    } else {
        prefix
    };
    Some(Counting {
        area: Area::Block(counted),
        label: prefix.to_string(),
        counted: counted.to_string(),
    })
}

/// Which limit a client exceeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExcessKind {
    /// More connections than `max_clones`.
    Clones,
    /// More connections with one ident than `max_ident`.
    Ident,
    /// An unidented client in a `gline_unidented` group (reported only).
    Unidented,
}

impl ExcessKind {
    /// The letter GNUWorld reports the kind with.
    fn letter(self) -> char {
        match self {
            ExcessKind::Clones => 'i',
            ExcessKind::Ident => 'u',
            ExcessKind::Unidented => 'd',
        }
    }
}

/// One limit a client exceeds.
#[derive(Debug, Clone)]
pub struct Excess<'a> {
    /// Which limit is exceeded.
    pub kind: ExcessKind,
    /// The group whose limit it is.
    pub group: &'a LimitGroup,
    /// The group's netblock that contains the client.
    pub block: &'a Netblock,
    /// The counting prefix as text (`10.0.0.1/32`), or the matched netblock for an `is_group` group.
    pub label: String,
    /// The block counted, as text: the counting prefix, or the matched netblock when the prefix is wider (and for an
    /// `is_group` group). Automatic G-lines cover it.
    pub counted: String,
    /// The connections counted, the client's own included (0 for [`ExcessKind::Unidented`]).
    pub count: usize,
    /// The limit exceeded (0 for [`ExcessKind::Unidented`]).
    pub limit: usize,
}

impl Excess<'_> {
    /// The mask the excess is reported under: `*@<block>`, `<ident>@<block or group name>` or `~*@<block>`.
    fn report_mask(&self, ident: &str) -> String {
        match self.kind {
            ExcessKind::Clones => format!("*@{}", self.label),
            ExcessKind::Ident if self.group.is_group => format!("{ident}@{}", self.group.name),
            ExcessKind::Ident => format!("{ident}@{}", self.label),
            ExcessKind::Unidented => format!("~*@{}", self.label),
        }
    }

    /// The refusal report line: `R(<kind>): <ip> - <mask> (<count>/<limit>) - ref: <group>'s <netblock>`.
    fn deny_line(&self, ip: IpAddr, ident: &str) -> String {
        format!(
            "R({}): {ip} - {} ({}/{}) - ref: {}'s {}",
            self.kind.letter(),
            self.report_mask(ident),
            self.count,
            self.limit,
            self.group.name,
            self.block.cidr
        )
    }
}

/// An automatic G-line to set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoGline {
    /// `*@<block>` or `<ident>@<block>`.
    pub mask: String,
    /// The reason sent with the G-line, starting `AUTO [<count>]` and ending ` - ID: <tracking id>`.
    pub reason: String,
    /// When it is set (unix ms).
    pub set_ms: u64,
    /// When it lapses (unix ms).
    pub expire_ms: u64,
    /// Its tracking id.
    pub tracking_id: String,
    /// The line recorded when it is set.
    pub log: String,
}

impl AutoGline {
    /// The G-line table row for it, set by `set_by` (the pseudo-user's nick).
    pub fn row(&self, set_by: &str) -> NewGline {
        let ms = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
        NewGline {
            mask: self.mask.clone(),
            reason: self.reason.clone(),
            set_by: set_by.to_owned(),
            set_at: ms(self.set_ms),
            expires_at: Some(ms(self.expire_ms)),
            tracking_id: self.tracking_id.clone(),
            updated_at: ms(self.set_ms),
        }
    }

    /// The server-sourced G-line action.
    pub fn action(&self) -> Action {
        Action::Gline {
            source: Source::Server,
            mask: self.mask.clone(),
            reason: self.reason.clone(),
            expire_ms: self.expire_ms,
            lifetime_ms: None,
            active: Some(true),
        }
    }
}

/// Whether `ip` is an address no client connects from, never held to the limits: unspecified (`0.0.0.0`, `::`),
/// which GNUWorld's services carry and its ccontrol skips, or loopback (`127.0.0.0/8`, `::1`), the address every
/// RustWorld member gives a pseudo-user or clone without one of its own. Several RustWorld members can share it, so
/// counting it would G-line `*@127.0.0.1` and take every member's pseudo-users with it.
fn not_a_client_address(ip: IpAddr) -> bool {
    ip.is_unspecified() || ip.is_loopback()
}

/// When an excess was last reported, and at what count.
#[derive(Debug, Clone, Copy)]
struct Reported {
    at: Instant,
    count: usize,
}

/// The connection-limit engine (see the module documentation).
#[derive(Debug, Default)]
pub struct Limits {
    /// Allowed checks whose user is not in the network state yet, by check key.
    pending: BTreeMap<u64, PendingClient>,
    /// When each mask was last G-lined automatically.
    recent_glines: BTreeMap<String, Instant>,
    /// The last report made after connect, by group id and mask.
    reported: BTreeMap<(i32, String), Reported>,
    /// Refusal report lines not yet logged (to the `limits` sub-target).
    reports: Vec<String>,
    /// Report lines made after connect not yet logged (to the main log target).
    excess_reports: Vec<String>,
    /// Automatic G-lines sent whose rows the module task has not stored yet.
    auto_glines: Vec<NewGline>,
    /// Whether allowing checks for want of limit tables was logged since tables were last seen.
    no_tables_noted: bool,
}

impl Limits {
    /// The clients counted as pending.
    pub fn pending(&self) -> &BTreeMap<u64, PendingClient> {
        &self.pending
    }

    /// The refusal report lines produced since the last call.
    pub fn take_reports(&mut self) -> Vec<String> {
        std::mem::take(&mut self.reports)
    }

    /// The report lines made after connect since the last call.
    pub fn take_excess_reports(&mut self) -> Vec<String> {
        std::mem::take(&mut self.excess_reports)
    }

    /// The rows of the automatic G-lines sent since the last call, for the module task to store.
    pub fn take_auto_glines(&mut self) -> Vec<NewGline> {
        std::mem::take(&mut self.auto_glines)
    }

    /// Drops pending clients older than [`PENDING_TTL`] and G-line guards older than [`REGLINE_GUARD`].
    fn prune(&mut self, now: Instant) {
        self.pending
            .retain(|_, p| now.saturating_duration_since(p.since) < PENDING_TTL);
        self.recent_glines
            .retain(|_, at| now.saturating_duration_since(*at) < REGLINE_GUARD);
    }

    /// The line to log when a check is allowed because no limit tables are loaded: once, until tables are seen.
    pub fn note_no_tables(&mut self) -> Option<&'static str> {
        if self.no_tables_noted {
            return None;
        }
        self.no_tables_noted = true;
        Some("Allowing connections unchecked: the connection-limit tables are not loaded yet")
    }

    /// The connections in `area` (with `ident`, ignoring ASCII case, when given): users in the network state plus
    /// pending clients.
    pub fn count(&self, net: &NetQuery, area: &Area, ident: Option<&str>) -> usize {
        let same_ident = |i: &str| ident.is_none_or(|want| i.eq_ignore_ascii_case(want));
        let connected = match (area, ident) {
            (Area::Block(c), None) => net.clone_count(c),
            (Area::Block(c), Some(i)) => net.ident_clone_count(i, c),
            (Area::Group(cs), _) => cs
                .iter()
                .flat_map(|c| net.users_in_cidr(c))
                .filter(|s| net.user(*s).is_some_and(|u| same_ident(&u.ident)))
                .collect::<BTreeSet<SessionId>>()
                .len(),
        };
        let pending = self
            .pending
            .values()
            .filter(|p| area.contains(p.ip) && same_ident(&p.ident))
            .count();
        connected + pending
    }

    /// The limits a client at `ip` with `ident` exceeds. `extra` is added to every count: 1 when the client is not
    /// counted yet (a check), 0 when it is (a connected user).
    fn evaluate<'t>(
        &self,
        ip: IpAddr,
        ident: &str,
        net: &NetQuery,
        tables: &'t Snapshot,
        extra: usize,
    ) -> Vec<Excess<'t>> {
        let mut out = Vec::new();
        for m in matching(ip, tables) {
            let Matched { group, block } = m;
            let Some(Counting {
                area,
                label,
                counted,
            }) = counting(&m, ip, tables)
            else {
                continue;
            };
            let excess = |kind, count, limit| Excess {
                kind,
                group,
                block,
                label: label.clone(),
                counted: counted.clone(),
                count,
                limit,
            };
            let max_clones = usize::try_from(group.max_clones).unwrap_or(0);
            let count = self.count(net, &area, None) + extra;
            if count > max_clones {
                out.push(excess(ExcessKind::Clones, count, max_clones));
            }
            let max_ident = usize::try_from(group.max_ident).unwrap_or(0);
            if max_ident > 0 {
                let count = self.count(net, &area, Some(ident)) + extra;
                if count > max_ident {
                    out.push(excess(ExcessKind::Ident, count, max_ident));
                }
            }
            if group.gline_unidented && ident.starts_with('~') {
                out.push(excess(ExcessKind::Unidented, 0, 0));
            }
        }
        out
    }

    /// Answers the registration check `check` at `now`: refuses a client over the connection limit of an active group
    /// (reporting every limit it exceeds), and otherwise allows it and counts it as pending.
    pub fn on_check(
        &mut self,
        check: &RegCheck,
        net: &NetQuery,
        tables: &Snapshot,
        config: &Config,
        now: Instant,
    ) -> CheckAnswer {
        self.no_tables_noted = false;
        self.prune(now);
        let ip = check.ip.to_canonical();
        if not_a_client_address(ip) {
            return CheckAnswer::Allow;
        }
        let excesses = self.evaluate(ip, &check.ident, net, tables, 1);
        let refused = excesses.iter().any(|e| e.kind == ExcessKind::Clones);
        if refused {
            for e in &excesses {
                self.reports.push(e.deny_line(check.ip, &check.ident));
            }
            return CheckAnswer::Deny(format!(
                "Connection limit exceeded from {}{}",
                check.ip, config.url_excessive_conn
            ));
        }
        self.pending.insert(
            check.key,
            PendingClient {
                ip,
                ident: check.ident.clone(),
                since: now,
            },
        );
        CheckAnswer::Allow
    }

    /// The check of client `key` ended: it no longer counts as pending.
    pub fn on_check_done(&mut self, key: u64) {
        self.pending.remove(&key);
    }

    /// The fallback for a user that connected over the limit (see the module documentation): the automatic G-lines
    /// to set for `session` at `clock`. Excesses not G-lined are reported instead, throttled.
    pub fn on_connect(
        &mut self,
        session: SessionId,
        net: &NetQuery,
        tables: &Snapshot,
        settings: &Settings,
        config: &Config,
        clock: Clock,
    ) -> Vec<AutoGline> {
        let Clock { wall_ms, now } = clock;
        self.prune(now);
        let interval = config.excess_report_interval;
        self.reported
            .retain(|_, r| now.saturating_duration_since(r.at) < interval);
        let Some(user) = net.user(session) else {
            return Vec::new();
        };
        let Ok(ip) = user.ip.parse::<IpAddr>().map(|ip| ip.to_canonical()) else {
            return Vec::new();
        };
        if not_a_client_address(ip) {
            return Vec::new();
        }
        let ident = user.ident.clone();
        // The user is in the network state now: it is counted once, as a connected user.
        self.take_pending(ip, &ident);
        // 0 is an unknown connect time.
        let new_connection = user.connected_ms != 0
            && user.connected_ms <= wall_ms.saturating_add(CLOCK_SKEW_MS)
            && wall_ms.saturating_sub(user.connected_ms) < NEW_CONNECTION_MS + CLOCK_SKEW_MS;
        let gline_ms = u64::try_from(settings.cclones_gline_time.as_millis()).unwrap_or(u64::MAX);
        let mut glines = Vec::new();
        for e in self.evaluate(ip, &ident, net, tables, 0) {
            let reference = format!("[ref: {}'s {}]", e.group.name, e.block.cidr);
            if e.kind == ExcessKind::Unidented {
                let mask = format!("~*@{ip}");
                // GNUWorld reports every excess of a NO-GLINE group except unidented clients ("do not report
                // unidented glines that have NO-GLINE set"); a no_gline group stays as quiet here.
                if !e.group.no_gline && self.should_report(e.group.id, &mask, 0, now, interval) {
                    self.excess_reports.push(format!(
                        "Unidented client {ident}@{ip} {reference} (will _NOT_ GLINE)"
                    ));
                }
                continue;
            }
            // An `is_group` group is G-lined on every one of its netblocks; any other group on its counted block once
            // per limit exceeded, as GNUWorld does.
            let blocks: Vec<&Netblock> = if e.group.is_group {
                tables
                    .netblocks
                    .iter()
                    .filter(|b| b.group_id == e.group.id)
                    .collect()
            } else {
                vec![e.block]
            };
            for block in blocks {
                let target = if e.group.is_group {
                    block.cidr.to_string()
                } else {
                    e.counted.clone()
                };
                let counts = format!(" ({}/{})", e.count, e.limit);
                let mask = match e.kind {
                    ExcessKind::Ident => format!("{ident}@{target}"),
                    _ => format!("*@{target}"),
                };
                let reference = format!("[ref: {}'s {}]", e.group.name, block.cidr);
                if e.group.no_gline || !new_connection {
                    let why = if e.group.no_gline {
                        ""
                    } else {
                        ": not a new connection"
                    };
                    if self.should_report(e.group.id, &mask, e.count, now, interval) {
                        self.excess_reports.push(format!(
                            "Excessive connections{counts} from subnet {mask} {reference} (will _NOT_ GLINE{why})"
                        ));
                    }
                    continue;
                }
                if self.recent_glines.contains_key(&mask) {
                    continue;
                }
                if let Some(bits) = too_wide(&target, ip) {
                    self.excess_reports.push(format!(
                        "Not glining {mask} for excessive connections{counts} {reference}: wider than /{bits}"
                    ));
                    continue;
                }
                let group_tag = if e.group.is_group {
                    format!("[{}] ", e.group.name)
                } else {
                    String::new()
                };
                let what = match e.kind {
                    ExcessKind::Ident => format!("excessive IDENT connections ({ident}@)"),
                    _ => "excessive connections".to_owned(),
                };
                self.recent_glines.insert(mask.clone(), now);
                let id = tracking_id(wall_ms / 1000);
                let reason = format!(
                    "AUTO [{}] {group_tag}Automatically banned for {what}{}",
                    e.count, config.url_excessive_conn
                );
                glines.push(AutoGline {
                    log: format!("Glining {mask} for excessive connections{counts} {reference}"),
                    reason: crate::gline::reason_with_id(&reason, &id),
                    mask,
                    set_ms: wall_ms,
                    expire_ms: wall_ms.saturating_add(gline_ms),
                    tracking_id: id,
                });
            }
        }
        glines
    }

    /// Drops the oldest pending client at `ip` with `ident` (ignoring ASCII case), the one a newly connected user
    /// most likely registered from.
    fn take_pending(&mut self, ip: IpAddr, ident: &str) {
        let oldest = self
            .pending
            .iter()
            .filter(|(_, p)| p.ip == ip && p.ident.eq_ignore_ascii_case(ident))
            .min_by_key(|(key, p)| (p.since, **key))
            .map(|(key, _)| *key);
        if let Some(key) = oldest {
            self.pending.remove(&key);
        }
    }

    /// Whether the excess `mask` of group `group` is due a report, recording it when it is: never reported, last
    /// reported `interval` ago or longer, or grown by [`REPORT_STEP`] since.
    fn should_report(
        &mut self,
        group: i32,
        mask: &str,
        count: usize,
        now: Instant,
        interval: Duration,
    ) -> bool {
        let key = (group, mask.to_owned());
        let due = self.reported.get(&key).is_none_or(|r| {
            now.saturating_duration_since(r.at) >= interval
                || count.saturating_sub(r.count) >= REPORT_STEP
        });
        if due {
            self.reported.insert(key, Reported { at: now, count });
        }
        due
    }

    /// Answers the registration check `query` through `ctx` (see [`Limits::on_check`]) and logs the reports. Without
    /// limit tables (`None`, not loaded yet) the check is allowed.
    pub fn handle_check(
        &mut self,
        ctx: &Ctx,
        query: QueryId,
        check: &RegCheck,
        tables: Option<&Snapshot>,
        config: &Config,
        now: Instant,
    ) {
        let answer = match tables {
            Some(tables) => self.on_check(check, &ctx.net(), tables, config, now),
            None => {
                if let Some(line) = self.note_no_tables() {
                    ctx.log_event(Level::INFO, Some(LOG_TARGET), line);
                }
                CheckAnswer::Allow
            }
        };
        crate::metrics::registration_check(ctx, matches!(answer, CheckAnswer::Deny(_)));
        if let Err(e) = ctx.answer_check(query, answer) {
            ctx.log_event(
                Level::WARN,
                Some(LOG_TARGET),
                &format!("answering the connection check of {}: {e}", check.nick),
            );
        }
        self.flush(ctx);
    }

    /// Runs the post-connect fallback for `session` through `ctx` (see [`Limits::on_connect`]): submits the automatic
    /// G-lines without waiting for their outcome, records each in the audit log (`AUTOGLINE`, by the pseudo-user),
    /// keeps the row of each one sent for [`Limits::take_auto_glines`] and logs the reports.
    pub fn handle_connect(
        &mut self,
        ctx: &Ctx,
        session: SessionId,
        tables: &Snapshot,
        settings: &Settings,
        config: &Config,
        clock: Clock,
    ) {
        let actor = format!("{}!{}@{}", config.nick, config.ident, config.host);
        for g in self.on_connect(session, &ctx.net(), tables, settings, config, clock) {
            let outcome = match ctx.submit(g.action()) {
                Ok(_) => {
                    self.auto_glines.push(g.row(&config.nick));
                    "ok".to_owned()
                }
                Err(e) => {
                    let text = format!("{}: not sent: {e}", g.log);
                    ctx.log_event(Level::WARN, None, &text);
                    format!("not sent: {e}")
                }
            };
            crate::metrics::audit_record(ctx);
            ctx.audit(AuditRecord {
                actor_account: None,
                actor: actor.clone(),
                command: "AUTOGLINE".to_owned(),
                args: g.log,
                outcome: Some(outcome),
            });
        }
        self.flush(ctx);
    }

    /// Logs the pending report lines: refusals under the `limits` sub-target, the reports made after connect to the
    /// main log target.
    fn flush(&mut self, ctx: &Ctx) {
        for line in self.take_reports() {
            ctx.log_event(Level::INFO, Some(LOG_TARGET), &line);
        }
        let excess = self.take_excess_reports();
        crate::metrics::excess_reports(ctx, excess.len());
        for line in excess {
            ctx.log_event(Level::INFO, None, &line);
        }
    }
}

/// For a block G-line (`*@` or `<ident>@`) on `target`, the shortest prefix allowed when the block is wider than it
/// ([`wider_than_min_bits`]); `None` when the G-line may be set. An IPv6 block that covers too much of IPv4 (see
/// [`Cidr::ipv4_coverage`]) is answered with the IPv4 minimum.
fn too_wide(target: &str, ip: IpAddr) -> Option<u8> {
    let min = min_bits(&ip);
    match Cidr::parse(target) {
        Ok(c) if !wider_than_min_bits(&c) => None,
        Ok(c) if c.bits() >= min => Some(min_bits(&IpAddr::V4(Ipv4Addr::UNSPECIFIED))),
        _ => Some(min),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
