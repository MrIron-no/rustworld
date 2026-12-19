//! The safety checks a G-line has to pass before it is sent, and the refusals GLINE, FORCEGLINE and SGLINE give.
//!
//! The rules are GNUWorld's. A host with a `:` is checked as an IPv6 mask, any other as an IPv4 mask or a host
//! name. GLINE and FORCEGLINE refuse an IPv4 mask wider than [`GLINE_MIN_V4`] bits (octet globs such as `10.1.*`
//! included) and an IPv6 mask wider than [`GLINE_MIN_V6`] bits; SGLINE goes down to [`SGLINE_MIN_V4`] and
//! [`SGLINE_MIN_V6`]. An IPv6 block that holds IPv4-mapped (or IPv4-compatible) addresses counts as the IPv4 block it
//! covers (see [`Cidr::ipv4_coverage`]): `::/64` covers every IPv4 user and is refused like `0.0.0.0/0`.

use rustworld_util::ip::Cidr;
use rustworld_util::mask::UserHostMask;

use super::{
    BAD_CIDR_LEN, BAD_HOST, FIX_ALL, MAX_FORCE_SECS, MAX_FU_SECS, MAX_GLINE_SECS, MAX_USERS,
    MAX_WILD_NOID_SECS, MAX_WILD_SECS, TOO_WIDE,
};

/// The widest IPv4 block GLINE and FORCEGLINE set, in bits.
pub const GLINE_MIN_V4: u8 = 24;
/// The widest IPv6 block GLINE and FORCEGLINE set, in bits.
pub const GLINE_MIN_V6: u8 = 48;
/// The widest IPv4 block SGLINE sets, in bits.
pub const SGLINE_MIN_V4: u8 = 8;
/// The widest IPv6 block SGLINE sets, in bits.
pub const SGLINE_MIN_V6: u8 = 16;

/// IPv6 blocks shorter than this need FORCEGLINE.
const FORCE_MIN_V6: u8 = 64;
/// IPv6 blocks shorter than this are refused with [`BAD_CIDR_LEN`] when written without `*`.
const CIDR_MIN_V6: u8 = 32;

/// What [`check_gline`] found about a G-line. Every flag set is a reason GLINE (and some a reason FORCEGLINE)
/// refuses it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct GlineCheck {
    /// The host covers too much: only wildcards and dots, an address block wider than [`GLINE_MIN_V4`] or
    /// [`GLINE_MIN_V6`] bits, or a wildcard host with a user part that is not all wildcards.
    pub too_wide: bool,
    /// The host starts with a dot, has a `/` without being an address block, or has a `:` without being an IPv6
    /// mask.
    pub bad_host: bool,
    /// An IPv6 block shorter than /32 written without `*`.
    pub bad_cidr_len: bool,
    /// Longer than [`MAX_FU_SECS`].
    pub bad_time: bool,
    /// An IPv4 block written with `/` that is shorter than a whole address, or an IPv6 mask shorter than /64.
    pub force_host: bool,
    /// Longer than [`MAX_GLINE_SECS`].
    pub force_time: bool,
    /// Hits more than [`MAX_USERS`] users.
    pub fu_users: bool,
    /// Longer than [`MAX_FORCE_SECS`].
    pub fu_time: bool,
    /// An IPv4 or host-name wildcard host (one with `*`, or a block) for longer than [`MAX_WILD_SECS`]
    /// ([`MAX_WILD_NOID_SECS`] when the user part is all wildcards).
    pub force_wild_time: bool,
    /// The host covers an address an IRC operator opered from: the G-line is sent only when it is sent again (see
    /// [`OperIpStep`]). Set by the caller.
    pub oper_ip: bool,
    /// An address block not written canonically, with its canonical form: (as written, suggestion).
    pub unwanted_cidr: Option<(String, String)>,
}

impl GlineCheck {
    /// Whether any flag that FORCEGLINE overrides is set; without one the G-line is a plain GLINE.
    pub fn needs_force(&self) -> bool {
        self.force_host
            || self.force_time
            || self.fu_users
            || self.fu_time
            || self.force_wild_time
            || self.oper_ip
    }
}

/// What GLINE and FORCEGLINE do about a G-line covering an address an IRC operator opered from, once nothing else
/// stops it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperIpStep {
    /// Stop, with this line.
    Stop(String),
    /// Send it anyway, with this line.
    Forced(String),
}

/// The first answer to a G-line on a host an IRC operator opered from, `nuh` naming the last one seen there.
pub fn oper_ip_stop(nuh: &str) -> String {
    format!(
        "There is someone who previously opered from that host ({nuh}). Send the gline again to force."
    )
}

/// The answer to a G-line on such a host sent again in time.
pub const OPER_IP_FORCED: &str =
    "There is someone who previously opered from that host. G-line sent (forced)";

/// Whether `s` is only `*` and `?` (and `.` when `dots`); an empty `s` counts as all wildcards.
fn all_wildcards(s: &str, dots: bool) -> bool {
    s.chars()
        .all(|c| c == '*' || c == '?' || (dots && c == '.'))
}

/// The canonical form of the address block `host`, when it is written with `/` and otherwise: `10.1.2.3/24` is
/// `10.1.2.0/24`. `None` for a canonical block, a host without `/` and anything that is no block.
pub fn unwanted_cidr(host: &str) -> Option<(String, String)> {
    // GLINECommand.cc:233-239 runs after `checkGline4` has rewritten an IPv4 block (see `fix_ipv4_mask`), so only an
    // IPv6 block can be refused.
    if !host.contains('/') || !host.contains(':') {
        return None;
    }
    let canonical = Cidr::parse(host).ok()?.to_string();
    (canonical != host).then(|| (host.to_owned(), canonical))
}

/// The line refusing a non-canonical address block.
fn unwanted_cidr_line((host, suggestion): &(String, String)) -> String {
    format!("Unwanted cidr format: {host}  -  Suggestion: {suggestion}")
}

/// Checks a G-line on `mask` for `secs` seconds that would hit `affected` users. The caller sets
/// [`GlineCheck::oper_ip`].
pub fn check_gline(mask: &UserHostMask, secs: u64, affected: usize) -> GlineCheck {
    let host = mask.host.as_str();
    let base = GlineCheck {
        bad_time: secs > MAX_FU_SECS,
        force_time: secs > MAX_GLINE_SECS,
        fu_users: affected > MAX_USERS,
        fu_time: secs > MAX_FORCE_SECS,
        unwanted_cidr: unwanted_cidr(host),
        ..GlineCheck::default()
    };
    if host.contains(':') {
        check_v6(host, base)
    } else {
        check_v4(mask, secs, base)
    }
}

/// [`check_gline`] for an IPv4 mask or a host name.
fn check_v4(mask: &UserHostMask, secs: u64, mut c: GlineCheck) -> GlineCheck {
    let host = mask.host.as_str();
    let block = Cidr::parse_ip_mask(host).ok();
    let bits = block.map_or(32, |b| b.bits());
    let slash = host.contains('/');
    let wildcard = host.contains('*') || bits < 32;
    let ident = !all_wildcards(&mask.user, false);
    c.too_wide = bits < GLINE_MIN_V4 || all_wildcards(host, true) || (wildcard && ident);
    c.bad_host = host.starts_with('.') || (slash && block.is_none());
    c.force_host = slash && wildcard;
    let wild_max = if ident {
        MAX_WILD_SECS
    } else {
        MAX_WILD_NOID_SECS
    };
    c.force_wild_time = wildcard && secs > wild_max;
    c
}

/// [`check_gline`] for an IPv6 mask. One that does not parse is only an illegal host.
fn check_v6(host: &str, mut c: GlineCheck) -> GlineCheck {
    let Ok(block) = Cidr::parse_ip_mask(host) else {
        return GlineCheck {
            bad_host: true,
            ..GlineCheck::default()
        };
    };
    let bits = v6_bits(&block);
    c.force_host = bits < FORCE_MIN_V6;
    c.too_wide = bits < GLINE_MIN_V6;
    c.bad_cidr_len = bits < CIDR_MIN_V6 && !host.contains('*');
    if let Some(v4) = block.ipv4_coverage() {
        c.too_wide |= v4 < GLINE_MIN_V4;
        c.force_host |= v4 < 32;
    }
    c
}

/// The length of `block` as an IPv6 prefix: an IPv4 block (an IPv4-mapped address read as IPv4) counts its bits past
/// the 96 of the mapped range.
fn v6_bits(block: &Cidr) -> u8 {
    if block.addr().is_ipv4() {
        block.bits().saturating_add(96)
    } else {
        block.bits()
    }
}

/// The problems every G-line command refuses, in GNUWorld's order; `bad_time` is GLINE's or FORCEGLINE's text.
fn hard_refusals(c: &GlineCheck, bad_time: &str) -> Vec<String> {
    [
        (c.too_wide, TOO_WIDE),
        (c.bad_host, BAD_HOST),
        (c.bad_cidr_len, BAD_CIDR_LEN),
        (c.bad_time, bad_time),
    ]
    .into_iter()
    .filter(|(set, _)| *set)
    .map(|(_, text)| text.to_owned())
    .collect()
}

/// The rest of a refusal after the problems in `lines`: the oper address step when nothing stopped the G-line yet,
/// the non-canonical block, and [`FIX_ALL`] when anything is wrong. `Ok` holds the lines to send with the G-line.
fn conclude(
    c: &GlineCheck,
    mut lines: Vec<String>,
    oper_ip: impl FnOnce() -> OperIpStep,
) -> Result<Vec<String>, Vec<String>> {
    let mut notes = Vec::new();
    if lines.is_empty() && c.oper_ip {
        match oper_ip() {
            OperIpStep::Stop(line) => lines.push(line),
            OperIpStep::Forced(line) => notes.push(line),
        }
    }
    lines.extend(c.unwanted_cidr.as_ref().map(unwanted_cidr_line));
    if lines.is_empty() {
        Ok(notes)
    } else {
        lines.push(FIX_ALL.to_owned());
        Err(lines)
    }
}

/// Whether GLINE sets the G-line `c` describes: `Ok` with the lines to send along (the oper address forced), or the
/// refusal, one line per problem and [`FIX_ALL`] last. Of the problems FORCEGLINE would override, only the first is
/// named. `oper_ip` is asked only for a G-line on an address an IRC operator opered from that nothing else stops.
pub fn gline_refusal(
    c: &GlineCheck,
    oper_ip: impl FnOnce() -> OperIpStep,
) -> Result<Vec<String>, Vec<String>> {
    // GLINECommand.cc:174-176: the text names MFGLINE_TIME, though the check is MFU_TIME's.
    let bad_time = format!("Glining for more than {MAX_FORCE_SECS} seconds is not allowed.");
    let mut lines = hard_refusals(c, &bad_time);
    if lines.is_empty() {
        let first = [
            (c.force_host, "Please use FORCEGLINE to gline that host".to_owned()),
            (
                c.force_time,
                "Please use FORCEGLINE to gline for that amount of time".to_owned(),
            ),
            (
                c.fu_users,
                format!("This gline would affect more than {MAX_USERS} users, please use FORCEGLINE"),
            ),
            (
                c.fu_time,
                format!("Please use FORCEGLINE to gline for more than {MAX_FORCE_SECS} seconds"),
            ),
            (
                c.force_wild_time,
                format!(
                    "Wildcard gline for more than {MAX_WILD_SECS} seconds (or more than {MAX_WILD_NOID_SECS} without \
                     ident), please use FORCEGLINE instead"
                ),
            ),
        ]
        .into_iter()
        .find(|(set, _)| *set);
        lines.extend(first.map(|(_, text)| text));
    }
    conclude(c, lines, oper_ip)
}

/// Whether FORCEGLINE (`fu` when given `-fu`, by an oper of level SMT or above when `smt`) sets the G-line `c`
/// describes, as [`gline_refusal`]. A G-line GLINE would take is refused with a pointer to GLINE.
pub fn forcegline_refusal(
    c: &GlineCheck,
    fu: bool,
    smt: bool,
    oper_ip: impl FnOnce() -> OperIpStep,
) -> Result<Vec<String>, Vec<String>> {
    // FORCEGLINECommand.cc:147-149: the text names MFGLINE_TIME, though the check is MFU_TIME's.
    let bad_time = format!("Glining for more than {MAX_FORCE_SECS} seconds is not allowed");
    let mut lines = hard_refusals(c, &bad_time);
    if lines.is_empty() && c.fu_users && !fu {
        lines.push(if smt {
            format!("This gline affects more than {MAX_USERS} users, please use the -fu flag")
        } else {
            format!("Sorry, you can't set a gline which affects more than {MAX_USERS} users")
        });
    }
    if lines.is_empty() && c.fu_time && !fu {
        lines.push(if smt {
            format!("This gline is for more than {MAX_FORCE_SECS} seconds, please use the -fu flag")
        } else {
            format!("Sorry, you can't set a gline for more than {MAX_FORCE_SECS} seconds")
        });
    }
    let notes = conclude(c, lines, oper_ip)?;
    if !c.needs_force() {
        return Err(vec![
            "Please use the GLINE command to set that gline".to_owned(),
        ]);
    }
    Ok(notes)
}

/// Why SGLINE or a timed GCHAN refuses a G-line of `secs` seconds: longer than [`MAX_FU_SECS`]. `None` when the
/// length is fine.
pub fn too_long(secs: u64) -> Option<String> {
    (secs > MAX_FU_SECS)
        .then(|| format!("Glining for more than {MAX_FU_SECS} seconds is not allowed"))
}

/// Why SGLINE refuses a G-line on `mask`; empty when it may be set. A user part with anything besides wildcards
/// makes any host acceptable; otherwise the host must not cover (nearly) everyone: no IPv4 mask wider than
/// [`SGLINE_MIN_V4`] bits and no IPv6 mask wider than [`SGLINE_MIN_V6`]. An address block must be written
/// canonically either way.
pub fn sgline_refusal(mask: &UserHostMask) -> Vec<String> {
    let host = mask.host.as_str();
    let mut lines = Vec::new();
    if all_wildcards(&mask.user, false) {
        let wildcard = host.contains('*');
        let (mut too_wide, mut bad_cidr_len, mut bad_host) = (false, false, false);
        match Cidr::parse_ip_mask(host) {
            Ok(block) => {
                let v4 = block.ipv4_coverage();
                let narrow_v6 = !host.contains(':') || v6_bits(&block) >= SGLINE_MIN_V6;
                let narrow_v4 = v4.is_none_or(|bits| bits >= SGLINE_MIN_V4);
                too_wide = !narrow_v6 || (!narrow_v4 && wildcard);
                bad_cidr_len = (!narrow_v6 || !narrow_v4) && !wildcard;
            }
            Err(_) => bad_host = host.contains([':', '/']),
        }
        too_wide |= all_wildcards(host, true);
        bad_host |= host.starts_with('.');
        lines.extend(
            [
                (too_wide, TOO_WIDE),
                (bad_cidr_len, BAD_CIDR_LEN),
                (bad_host, BAD_HOST),
            ]
            .into_iter()
            .filter(|(set, _)| *set)
            .map(|(_, text)| text.to_owned()),
        );
    }
    lines.extend(unwanted_cidr(host).as_ref().map(unwanted_cidr_line));
    if !lines.is_empty() {
        lines.push(FIX_ALL.to_owned());
    }
    lines
}

/// The `$R` mask of a realname G-line on `pattern` (given with or without its `$R`), or why it is refused.
pub fn realname_mask(pattern: &str) -> Result<String, String> {
    let mask = if pattern.starts_with("$R") {
        pattern.to_owned()
    } else {
        format!("$R{pattern}")
    };
    let glob = mask.get(2..).unwrap_or_default();
    if all_wildcards(&glob.replace('$', ""), false) {
        return Err(
            "You must specify at least one character other than *?$ as the realname!".to_owned(),
        );
    }
    if glob.contains('/') {
        return Err(
            "You can't use a '/' in a realname gline, consider switching it to a '?'".to_owned(),
        );
    }
    Ok(mask)
}
