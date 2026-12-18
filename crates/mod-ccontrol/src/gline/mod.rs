//! The G-line engine: the safety rules a G-line has to pass before it is sent, the helpers the G-line commands share,
//! and the copy of other people's G-lines into `ccontrol.glines`.
//!
//! # Limits
//!
//! The limits are GNUWorld's: a GLINE lasts at most 3 days; a G-line on a wildcard host (a host with `*`, or an IPv4
//! address block) at most 24 hours, or 2 hours when the user part is all wildcards too; a G-line that would hit more
//! than 255 users needs FORCEGLINE, which lasts at most 14 days (100 days with `-fu`, SMT and above). GLINE and
//! FORCEGLINE refuse a host of only wildcards and dots, a wildcard host with a user part that is not all wildcards,
//! and an address mask wider than an IPv4 /24 or an IPv6 /48 (an IPv6 block holding IPv4-mapped addresses counts as
//! wide as the IPv4 block it covers); SGLINE goes down to an IPv4 /8 or an IPv6 /16. An address block must be written
//! canonically (`10.1.2.0/24`, not `10.1.2.3/24`). A G-line whose mask matches a network service (`+k`) is refused by
//! every command, and one that matches a current IRC operator needs FORCEGLINE. One whose host covers an address an
//! IRC operator has opered from (see [`OperIps`]) is stopped once, naming that operator, and sent when the same oper
//! sends it again within five minutes.
//!
//! # Records
//!
//! The reason of a GLINE, FORCEGLINE or SGLINE carries the number of users the G-line hit when it was set, as
//! `[<n>] <reason>`; a channel G-line's reason is sent as given. Each G-line the module sets gets a tracking id
//! `U<unix seconds>-<sequence>`, kept in the table (and shown by SCANGLINE) and appended to the reason as
//! ` - ID: <tracking id>`, as GNUWorld does. A permanent channel G-line goes to the network with a 730-day expiry and
//! is stored without one.

mod check;
mod mask;
mod oper_ips;
mod send;
mod table;

use std::net::IpAddr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rustworld_core::NetQuery;
use rustworld_mesh::{SessionId, State};
use rustworld_util::ip::Cidr;
use rustworld_util::irc::casefold;
use rustworld_util::mask::UserHostMask;
use rustworld_util::time::now_unix_ms;

use crate::config::Config;

pub use check::{
    GLINE_MIN_V4, GLINE_MIN_V6, GlineCheck, OPER_IP_FORCED, OperIpStep, SGLINE_MIN_V4,
    SGLINE_MIN_V6, check_gline, forcegline_refusal, gline_refusal, oper_ip_stop, realname_mask,
    sgline_refusal, too_long, unwanted_cidr,
};
pub(crate) use mask::{MaskRefusal, canonical_block, plan_mask, removal_refusal};
pub use oper_ips::OperIps;
pub(crate) use send::{
    GlineOrder, RemoveOutcome, SetOutcome, build_gline, prepare_remove, prepare_set,
};
// For the G-lines set outside the shared send path (the automatic clone G-lines), which carry the same suffix.
pub(crate) use send::reason_with_id;
pub use table::{Reconciled, on_gline_event, on_gline_gone, reconcile, sync_event};

/// The longest GLINE, in seconds (3 days).
pub const MAX_GLINE_SECS: u64 = 3 * 86_400;
/// The longest GLINE on a wildcard host with an ident, in seconds (24 hours).
pub const MAX_WILD_SECS: u64 = 86_400;
/// The longest GLINE on a wildcard host whose user part is all wildcards, in seconds (2 hours).
pub const MAX_WILD_NOID_SECS: u64 = 7_200;
/// The most users a GLINE, or a FORCEGLINE without `-fu`, may hit.
pub const MAX_USERS: usize = 255;
/// The longest FORCEGLINE without `-fu`, in seconds (14 days).
pub const MAX_FORCE_SECS: u64 = 14 * 86_400;
/// The longest FORCEGLINE with `-fu`, in seconds (100 days); nothing may last longer.
pub const MAX_FU_SECS: u64 = 100 * 86_400;
/// The expiry a permanent channel G-line is sent with, in seconds (730 days).
pub const PERM_SECS: u64 = 730 * 86_400;
/// The longest reason sent, `[<n>] ` prefix and ` - ID: <tracking id>` suffix included.
pub const MAX_REASON_LEN: usize = 255;
/// The longest channel name GCHAN and REMGCHAN take: the longest the network accepts (ircu's `CHANNELLEN`).
pub const CHANNEL_MAX: usize = 200;
/// How long an address an IRC operator opered from is remembered.
pub const OPER_IP_KEEP: Duration = Duration::from_secs(7 * 86_400);

/// Refusal of a G-line on a host that covers too much.
pub const TOO_WIDE: &str = "I don't think glining that host is such a good idea, do you?";
/// Refusal of a malformed host.
pub const BAD_HOST: &str = "illegal host";
/// Refusal of an IPv6 address block too wide, written without `*`.
pub const BAD_CIDR_LEN: &str = "Bad CIDR length - try something more specific.";
/// The last line of a refusal that lists problems.
pub const FIX_ALL: &str = "Please fix all of the above, and try again";
/// Refusal of a G-line whose mask matches a network service (a `+k` user), whatever the command.
pub const SERVICE: &str = "You can't gline a network service";
/// Refusal of a GLINE whose mask matches a current IRC operator, and of an API G-line on an address an IRC operator
/// has opered from (the API does not force).
pub const OPER_IP: &str = "There is someone who previously opered from that host. Please use FORCEGLINE to gline that host";

/// Who a G-line hits now.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hits {
    /// How many users.
    pub count: usize,
    /// Whether one of them is a network service (`+k`): no G-line may be set then ([`SERVICE`]).
    pub service: bool,
    /// Whether one of them is an IRC operator: only FORCEGLINE may set the G-line then.
    pub oper: bool,
}

impl Hits {
    /// Who the users `sessions` of `net` are.
    pub(crate) fn of(net: &NetQuery, sessions: &[SessionId]) -> Hits {
        let mut hits = Hits {
            count: sessions.len(),
            ..Hits::default()
        };
        for user in sessions.iter().filter_map(|s| net.user(*s)) {
            hits.service |= user.umodes.chserv;
            hits.oper |= user.oper.is_some();
        }
        hits
    }
}

/// Who a G-line on `mask` hits now: the users whose ident and host or address it matches.
pub(crate) fn mask_hits(net: &NetQuery, mask: &UserHostMask) -> Hits {
    Hits::of(net, &net.users_matching(mask))
}

/// The G-line mask for the user with nick `nick`: `<ident>@<address>`, the ident replaced by `~*` when it starts
/// with `~` (an ident the server could not verify) and an IPv6 address widened to its /64, as GNUWorld does. `None`
/// when no user has that nick.
pub fn nick_mask(state: &State, nick: &str) -> Option<String> {
    let session = state.nicks.get(&casefold(nick))?;
    let user = state.users.get(session)?;
    let ident = if user.ident.starts_with('~') {
        "~*"
    } else {
        user.ident.as_str()
    };
    let host = match user.ip.parse::<IpAddr>().map(|ip| ip.to_canonical()) {
        Ok(ip @ IpAddr::V4(_)) => ip.to_string(),
        Ok(ip @ IpAddr::V6(_)) => {
            Cidr::mask(ip, 64).map_or_else(|_| ip.to_string(), |c| c.to_string())
        }
        Err(_) => user.host.clone(),
    };
    Some(format!("{ident}@{host}"))
}

/// The length of a G-line set without one: the config's `default_gline`. No runtime setting changes it: CONFIG's
/// `-GTime` is, as in GNUWorld, the length of the automatic G-lines for excess connections.
pub fn default_duration(config: &Config) -> Duration {
    config.default_gline
}

/// The reason given on a command line: the text before any `|` (what follows it is a note for the opers, never
/// sent), trimmed.
pub fn reason_text(raw: &str) -> &str {
    raw.split('|').next().unwrap_or_default().trim()
}

/// The reason sent for a G-line that hit `affected` users.
pub fn sent_reason(affected: usize, reason: &str) -> String {
    format!("[{affected}] {reason}")
}

/// The sequence number of the next tracking id, seeded from the time of the first one (unix ms).
static TRACKING_SEQ: OnceLock<AtomicU64> = OnceLock::new();

/// A new tracking id, `U<now_secs>-<sequence>`. The sequence counts up for the life of the process from the time
/// (unix ms) of its first id, so a restart does not hand out a sequence number again.
pub fn tracking_id(now_secs: u64) -> String {
    let seq = TRACKING_SEQ
        .get_or_init(|| AtomicU64::new(now_unix_ms()))
        .fetch_add(1, Ordering::Relaxed);
    format!("U{now_secs}-{seq}")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
