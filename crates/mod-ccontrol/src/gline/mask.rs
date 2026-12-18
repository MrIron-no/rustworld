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
    let parsed = UserHostMask::parse(&mask).map_err(|_| MaskRefusal::BadHost)?;
    Ok((mask, parsed))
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
            RemovalRefusal::TooWide => "Please use REMSGLINE to remove this gline",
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
