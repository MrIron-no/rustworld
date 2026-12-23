//! IP restriction: GNUWorld's `needIPRcheck` (cservice.cc 1833-1863), `hasIPR` (1667-1686) and `checkIPR`
//! (1715-1799), over the cached `ip_restrict` rows, with `IPR_DEFAULT_REJECT` on (cservice_config.h 83).
//!
//! A row applies when its `type` is 1; an `expiry` of 0 (GNUWorld also reads NULL so) is permanent. The rows that
//! expire are tried first, then the permanent ones; a row matches as ircu's `ipmask_parse`/`ipmask_check`
//! (libgnuworld/match.cc 96-117, include/Numeric.h 437-592): a bare address is the one address, a CIDR value its
//! block, an IPv4 address compared as IPv4-mapped IPv6. The client's address is its full numeric IP (no /64 fold).
//! A match sets `last_used` on every row of the user with that value (`updateIPRlast_used`, 1653-1663).
//!
//! Only the rows in force count for the default-reject rule (R22, the user's decision 2026-12-24): an admin whose
//! rows have all expired is refused as one with none, where GNUWorld (and cservice-api) let it pass; anyone else with
//! only expired rows passes, as one with none.
//!
//! The rows are the cache's, fed by NOTIFY and the reconcile: a row the web adds or removes takes effect within about
//! a second, or at the latest at the 10-minute reconcile when the triggers are missing.

use std::net::{IpAddr, Ipv6Addr};

use rustworld_core::Ctx;
use tracing::Level;

use crate::Cservice;
use crate::cache::records::{IpRestrict, User, user_flags};

/// `ip_restrict.type` of an allow row (cservice.cc 1672, 1739).
pub const IPR_ALLOW: i32 = 1;

/// The result of an IP restriction check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IprCheck {
    /// Whether the client passed.
    pub passed: bool,
    /// GNUWorld's `ipr_ts`: the `added` of the last row read (0 when none was).
    pub ipr_ts: u32,
}

/// `ipmask_parse` (include/Numeric.h 437-592) of an address or CIDR block: the address as IPv6 (an IPv4 one
/// IPv4-mapped) and the bits to compare (an IPv4 block's bits plus 96).
fn ipmask_parse(text: &str) -> Option<(Ipv6Addr, u32)> {
    let (addr, bits) = match text.split_once('/') {
        Some((a, b)) if !b.is_empty() && b.bytes().all(|c| c.is_ascii_digit()) => {
            (a, Some(b.parse::<u32>().ok()?))
        }
        Some(_) => return None,
        None => (text, None),
    };
    match addr.parse::<IpAddr>().ok()? {
        IpAddr::V4(v4) => {
            let bits = bits.unwrap_or(32);
            (bits <= 32).then(|| (v4.to_ipv6_mapped(), bits + 96))
        }
        IpAddr::V6(v6) => {
            let bits = bits.unwrap_or(128);
            (bits <= 128).then_some((v6, bits))
        }
    }
}

/// GNUWorld's `match(ipr_value, ip) == 0` for an `ip_restrict` value and a client's numeric IP (libgnuworld/match.cc
/// 32-57, 96-117): both addresses, the client's in the value's block (`ipmask_check`, 499-512); otherwise the value
/// as a wildcard mask over the IP's text.
pub fn ip_mask_matches(value: &str, ip: &str) -> bool {
    block_match(value, ip).unwrap_or_else(|| rustworld_util::mask::glob_match(value, ip))
}

/// `match`'s address case (libgnuworld/match.cc 110-117): when both `mask` and `text` parse as addresses
/// (`ipmask_parse`), whether `text` lies in `mask`'s block (`ipmask_check`); `None` when either does not parse.
pub(crate) fn block_match(mask: &str, text: &str) -> Option<bool> {
    let ((block, bits), (addr, _)) = (ipmask_parse(mask)?, ipmask_parse(text)?);
    let (block, addr) = (u128::from(block), u128::from(addr));
    Some(bits == 0 || (block ^ addr) >> (128 - bits.min(128)) == 0)
}

impl Cservice {
    /// The type-1 rows of user `user_id`.
    fn allow_rows(&self, user_id: i32) -> Vec<IpRestrict> {
        self.cache
            .user_ip_restricts(user_id)
            .filter(|r| r.kind == IPR_ALLOW)
            .cloned()
            .collect()
    }

    /// `hasIPR(theUser)` (cservice.cc 1667-1686): whether user `user_id` has an allow (type 1) row.
    pub(crate) fn has_ipr(&self, user_id: i32) -> bool {
        !self.allow_rows(user_id).is_empty()
    }

    /// `needIPRcheck` (cservice.cc 1833-1863): whether `user`'s logins and commands are checked against its IP
    /// restrictions. Not for an alumnus (1835-1836); not for a TOTP user without TOTP_REQ_IPR (1849-1850); for one with
    /// a level above 0 on `*` (1844-1848, 1851-1852; suspension and NOADMIN not looked at), with TOTP_REQ_IPR
    /// (1853-1854), or with a type-1 row (`hasIPR`, 1855-1859).
    pub fn need_ipr_check(&self, ctx: Option<&Ctx>, user: &User) -> bool {
        if user.has(user_flags::F_ALUMNI) {
            return false;
        }
        let is_admin = self
            .star_level(ctx, user)
            .is_some_and(|l| l.record.access > 0);
        // R31: the TOTP exemption only while TOTP is checked (`enable_totp`); GNUWorld's build always checks it.
        if self.config.enable_totp
            && user.has(user_flags::F_TOTP_ENABLED)
            && !user.has(user_flags::F_TOTP_REQ_IPR)
        {
            return false;
        }
        is_admin || user.has(user_flags::F_TOTP_REQ_IPR) || !self.allow_rows(user.id).is_empty()
    }

    /// `checkIPR(ip, theUser, ipr_ts)` (cservice.cc 1715-1799) for `user` from the numeric IP `ip` at database time
    /// `now_db`; a matching row's `last_used` is written.
    pub async fn check_ipr(&self, ctx: &Ctx, ip: &str, user: &User, now_db: i64) -> IprCheck {
        let rows = self.allow_rows(user.id);
        let (expiring, permanent): (Vec<&IpRestrict>, Vec<&IpRestrict>) =
            rows.iter().partition(|r| r.expiry != 0);
        let mut ipr_ts = 0u32;
        let mut refuse = false;
        // R22 (user decision 2026-12-24): only the rows in force count as rows for IPR_DEFAULT_REJECT, so an admin
        // whose rows have all expired is refused as one with none; GNUWorld counts the expired rows too (1745-1785).
        let mut in_force = !permanent.is_empty();
        // 1735-1764: the rows that expire. GNUWorld reads `expiry` and `added` as unsigned (atoi into `unsigned int`).
        for row in &expiring {
            ipr_ts = row.added as u32;
            if (row.expiry as u32) < (now_db as u32) {
                continue;
            }
            in_force = true;
            refuse = true;
            if ip_mask_matches(&row.value, ip) {
                self.ipr_used(ctx, user.id, &row.value).await;
                return IprCheck {
                    passed: true,
                    ipr_ts,
                };
            }
        }
        // 1775-1785: no row in force (R22); an admin (`verify`) is refused (IPR_DEFAULT_REJECT), anyone else passes.
        if !in_force && self.admin_access_level(Some(ctx), user, true, now_db) > 0 {
            return IprCheck {
                passed: false,
                ipr_ts,
            };
        }
        // 1786-1798: the permanent rows.
        if !permanent.is_empty() {
            refuse = true;
        }
        for row in &permanent {
            ipr_ts = row.added as u32;
            if ip_mask_matches(&row.value, ip) {
                self.ipr_used(ctx, user.id, &row.value).await;
                return IprCheck {
                    passed: true,
                    ipr_ts,
                };
            }
        }
        IprCheck {
            passed: !refuse,
            ipr_ts,
        }
    }

    /// `updateIPRlast_used` (cservice.cc 1653-1663): `last_used` of every row of `user_id` with `value` set to the
    /// database's time. A failure is logged, as GNUWorld's `Exec`.
    async fn ipr_used(&self, ctx: &Ctx, user_id: i32, value: &str) {
        let Some(pool) = self.store.as_ref().map(|s| s.pool().clone()) else {
            return;
        };
        let done = sqlx::query(
            "UPDATE ip_restrict SET last_used = date_part('epoch', CURRENT_TIMESTAMP)::int \
             WHERE user_id = $1 AND value = $2::inet",
        )
        .bind(user_id)
        .bind(value)
        .execute(&pool)
        .await;
        if let Err(e) = done {
            ctx.log_event(
                Level::WARN,
                None,
                &format!("updating ip_restrict.last_used of user {user_id}: {e}"),
            );
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
