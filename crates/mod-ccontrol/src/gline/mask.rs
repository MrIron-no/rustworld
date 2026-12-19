//! The mask forms GLINE sets and REMGLINE removes, shared with the HTTP API.

use rustworld_util::ip::Cidr;
use rustworld_util::mask::UserHostMask;

use super::{BAD_HOST, check_gline};

/// Why a target is no mask GLINE sets. [`MaskRefusal::reason`] is GLINE's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MaskRefusal {
    /// A `#channel`: channels are G-lined with GCHAN.
    Channel,
    /// A `#` elsewhere in the mask.
    HashInHost,
    /// A `$` mask: realnames are G-lined with SGLINE.
    Realname,
    /// No `@`. GLINE takes such a target as a nick and G-lines its user's mask instead.
    NotUserHost,
    /// A `user@host` that does not parse.
    BadHost,
}

impl MaskRefusal {
    /// The answer to the refused target.
    pub(crate) fn reason(self) -> &'static str {
        match self {
            MaskRefusal::Channel => "Please use the CHANGLINE command to gline channels",
            MaskRefusal::HashInHost => {
                "Nice try, but i dont think glining that host is such a good idea"
            }
            MaskRefusal::Realname => "Please use SGLINE to set this gline",
            MaskRefusal::NotUserHost => "the mask must be user@host",
            MaskRefusal::BadHost => BAD_HOST,
        }
    }
}

/// The mask GLINE sets for `target` and its parsed form: `target` itself, or `*@host` for a bare `@host`.
pub(crate) fn plan_mask(target: &str) -> Result<(String, UserHostMask), MaskRefusal> {
    if target.starts_with('#') {
        return Err(MaskRefusal::Channel);
    }
    if target.contains('#') {
        return Err(MaskRefusal::HashInHost);
    }
    if target.starts_with('$') {
        return Err(MaskRefusal::Realname);
    }
    if !target.contains('@') {
        return Err(MaskRefusal::NotUserHost);
    }
    let mask = if target.starts_with('@') {
        format!("*{target}")
    } else {
        target.to_owned()
    };
    let mask = fix_ipv4_mask(&mask);
    let parsed = UserHostMask::parse(&mask).map_err(|_| MaskRefusal::BadHost)?;
    Ok((mask, parsed))
}

/// `mask` (`user@host`) with an IPv4 host written as GNUWorld's `checkGline4` rewrites it with `fixToCIDR64`
/// (ccontrol.cc:3058-3064, misc.cc:413-443): an address block to its lowest address and length (`10.1.2.3/24` is
/// `10.1.2.0/24`), a whole address without `/32`, and leading octets followed by `*` to the block they cover
/// (`10.1.*` is `10.1.0.0/16`). Other hosts, IPv6 ones included, are left as written.
pub(crate) fn fix_ipv4_mask(mask: &str) -> String {
    let Some((user, host)) = mask.split_once('@') else {
        return mask.to_owned();
    };
    match fix_ipv4_host(host) {
        Some(host) => format!("{user}@{host}"),
        None => mask.to_owned(),
    }
}

/// The host part of [`fix_ipv4_mask`]; `None` when it is no IPv4 form `fixToCIDR64` rewrites.
fn fix_ipv4_host(host: &str) -> Option<String> {
    if host.contains(':') {
        return None;
    }
    let cidr = if host.contains('/') {
        Cidr::parse(host).ok()?
    } else {
        let prefix = host.strip_suffix(".*")?;
        let octets: Vec<u8> = prefix
            .split('.')
            .map(|o| o.parse::<u8>().ok())
            .collect::<Option<_>>()?;
        if !(1..=3).contains(&octets.len()) {
            return None;
        }
        let mut addr = [0u8; 4];
        addr[..octets.len()].copy_from_slice(&octets);
        let bits = u8::try_from(octets.len() * 8).ok()?;
        Cidr::mask(std::net::IpAddr::from(addr), bits).ok()?
    };
    if !cidr.addr().is_ipv4() {
        return None;
    }
    Some(if cidr.bits() == 32 {
        cidr.addr().to_string()
    } else {
        cidr.to_string()
    })
}

/// Why REMGLINE does not remove a mask. [`RemovalRefusal::reason`] is REMGLINE's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemovalRefusal {
    /// A `#channel`: REMGCHAN removes those.
    Channel,
    /// A `$` mask: REMSGLINE removes those.
    Realname,
    /// No `@` after the first character.
    NotUserHost,
    /// A host GLINE would refuse as too wide (see [`GlineCheck::too_wide`](super::GlineCheck::too_wide)): REMSGLINE
    /// removes those.
    TooWide,
}

impl RemovalRefusal {
    /// The answer to the refused mask.
    pub(crate) fn reason(self) -> &'static str {
        match self {
            RemovalRefusal::Channel => "Please use REMGCHAN to remove a BADCHAN gline",
            RemovalRefusal::Realname => "Please use REMSGLINE to remove a realname gline",
            RemovalRefusal::NotUserHost => {
                "Invalid G-line. Please specify a user@. i.e: REMGLINE *@ip"
            }
            RemovalRefusal::TooWide => "Please use REMSGLINE to remove a this gline",
        }
    }
}

/// Whether REMGLINE refuses to remove the G-line on `mask`, and why. Give it the mask as REMGLINE removes it, after
/// [`canonical_block`].
pub(crate) fn removal_refusal(mask: &str) -> Option<RemovalRefusal> {
    if mask.starts_with('#') {
        return Some(RemovalRefusal::Channel);
    }
    if mask.starts_with('$') {
        return Some(RemovalRefusal::Realname);
    }
    if !mask.get(1..).is_some_and(|m| m.contains('@')) {
        return Some(RemovalRefusal::NotUserHost);
    }
    if let Ok(parsed) = UserHostMask::parse(mask)
        && check_gline(&parsed, 0, 0).too_wide
    {
        return Some(RemovalRefusal::TooWide);
    }
    None
}

/// `mask` with an address block in its host written canonically (`1.2.3.4/24` is `1.2.3.0/24`), as the G-line
/// commands only set blocks written so.
pub(crate) fn canonical_block(mask: &str) -> String {
    let (user, host) = match mask.split_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, mask),
    };
    let host = if host.contains('/') {
        Cidr::parse(host).map_or_else(|_| host.to_owned(), |c| c.to_string())
    } else {
        host.to_owned()
    };
    match user {
        Some(user) => format!("{user}@{host}"),
        None => host,
    }
}
