//! Flood control and ignores, as GNUWorld's (cservice.cc 504-760).
//!
//! Every client has GNUWorld's `networkData` flood fields ([`ClientData`]): its input flood points, when its flood
//! window began (`messageTime`), the bytes sent to it (`outputCount`) and whether it is ignored. Points are also
//! summed per IP address (`ipFloodMap`; an IPv6 address by its /64, `GetNumericIP(true)`).
//!
//! - [`Flood::has_flooded`] (`hasFlooded`, 582-676): once `flood_duration` has passed since the window began, the
//!   window starts again with no points, no output and the IP's points cleared; inside it, a client above
//!   `input_flood` points, or whose IP is above five times that, is ignored ([`Trip`]).
//! - [`Flood::has_output_flooded`] (`hasOutputFlooded`, 705-759): the same window for the bytes sent; above
//!   `output_flood` the client is ignored.
//! - [`Flood::charge`] adds a command's points to the client and its IP (cservice.cc 825-826, 840-843).
//!
//! A client is known by the `nick!ident@host` ircu shows ([`rustworld_core::query::displayed_host`]: the hidden host
//! for a `+x` client with an account), as GNUWorld's `getNickUserHost()`. A client the state lacks has no IP: its
//! points count for no IP and the IP rule is skipped for it. The IP points of an address no client has been charged
//! for in `flood_duration` are dropped on the expiry timer (GNUWorld's `ipFloodMap` never shrinks). Almost always
//! invisible, since a client of that IP would start a new window first; the edge is a client whose window restarted
//! after a trip without charging the IP, whose friends' IP check then sees fewer points (deviation P15).
//!
//! An ignore lasts one hour (`currentTime() + 3600`, 620, 652, 744) and is lifted by the expiry timer
//! ([`Flood::expire`], `expireSilence` 2236-2263), so it ends up to `expire_interval` later. As GNUWorld, X also
//! SILENCEs the client's ban mask ([`Trip::mask`]) from its pseudo-user, which keeps any client matching it from
//! reaching X, and removes it with the ignore; X's SILENCE list on the network is reconciled with the ignores after a
//! `Resync` ([`Flood::silence_changes`]). X still drops the messages of a client that matches an ignore mask itself
//! ([`Flood::is_ignored`]; an IPv6 mask's /64 matched as a block, as ircu does), so a SILENCE the network refused (its
//! 25-entry cap) leaves X protected. An admin is never ignored: the admin level is phase 4's (until then every
//! client is level 0).
//!
//! When an ignore expires, every client ignored by its mask is freed (its ignored flag cleared), unless another ignore
//! that is still live ignored it too; GNUWorld frees only the client the ignore was set for, and another client that
//! was ignored on the same mask (its own trip found the mask there) stays ignored until it leaves (deviation P13).

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use rustworld_mesh::{SessionId, SilenceChange, silence_list_after};
use rustworld_util::ip::Cidr;
use rustworld_util::mask::glob_match;

/// How long an ignore lasts before the expiry timer may lift it, in seconds (cservice.cc 620, 652, 744).
pub const IGNORE_SECS: i64 = 3600;

/// The notice to a client ignored for its points (cservice.cc 611-612).
pub const MSG_FLOOD_NOTICE: &str = "Flood me will you? I'm not going to listen to you anymore.";
/// The notice to a client ignored for its IP's points (649-650).
pub const IP_FLOOD_NOTICE: &str =
    "Flood me will you? I'm not going to listen to you or your friends anymore.";
/// The notice to a client ignored for the bytes sent to it (734-736).
pub const OUTPUT_FLOOD_NOTICE: &str =
    "I think I've sent you a little too much data, I'm going to ignore you for a while.";

/// A client's flood fields (GNUWorld's `networkData`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClientData {
    /// Input flood points (`flood_points`, read and written as `unsigned short`, cservice.cc 504-528).
    pub points: u16,
    /// When the flood window began, unix seconds (`messageTime`); 0 before the first message.
    pub window_start: i64,
    /// Bytes sent to the client in the window (`outputCount`, `unsigned int`).
    pub output: u32,
    /// Whether the client is ignored (`ignored`).
    pub ignored: bool,
}

/// A client's login fields (GNUWorld's `networkData`, networkData.h: `failed_logins`, `ipr_ts`), kept beside its flood
/// fields and dropped with them when the client leaves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionAuth {
    /// Failed logins of this client (`failed_logins`, cservice.cc 1801-1826, 7038-7043, 7397-7400).
    pub failed_logins: u32,
    /// When the client passed its IP restriction check (`ipr_ts`, cservice.cc 1640-1651, 1680-1690): the `added` of
    /// the last row read, 0 when it has not passed one (GNUWorld leaves it uninitialised, cservice.cc 7026, 7217: R8).
    pub ipr_ts: u32,
    /// The user `ipr_ts` was earned for: a pass counts only while the client is logged in as that user.
    pub ipr_user: i32,
}

/// An ignore: GNUWorld's `silenceList` entry, by its mask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ignore {
    /// When it may be lifted (database time, unix seconds).
    pub expires: i64,
    /// The client it was set for (GNUWorld keeps its numeric).
    pub session: SessionId,
}

/// Why a client was just ignored: the notice it gets and the relay channel line (sent when the `variables` row
/// `FLOOD_MESSAGES` is 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trip {
    /// The notice to the client.
    pub notice: &'static str,
    /// The relay line, without GNUWorld's `[X] ` prefix.
    pub log: String,
    /// The client's ban mask, which X SILENCEs (cservice.cc 616-618, 645-647, 740-742).
    pub mask: String,
}

/// A client as the flood control sees it.
#[derive(Debug, Clone, Copy)]
pub struct Sender<'a> {
    /// Its session.
    pub session: SessionId,
    /// Its `nick!ident@host`.
    pub nick_user_host: &'a str,
    /// Its IP address as the network gives it; `None` when the state lacks the client.
    pub ip: Option<&'a str>,
    /// Its admin level (`getAdminAccessLevel`; 0 until phase 4).
    pub admin_level: i32,
}

/// The limits (`input_flood`, `output_flood`, `flood_duration`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// `input_flood`.
    pub input_flood: u32,
    /// `output_flood`.
    pub output_flood: u32,
    /// `flood_duration`, in seconds.
    pub flood_duration: i64,
}

/// The flood state of every client, the IP points and the ignores.
#[derive(Debug, Default)]
pub struct Flood {
    clients: BTreeMap<SessionId, ClientData>,
    /// The login fields of each client.
    auth: BTreeMap<SessionId, SessionAuth>,
    /// `ipFloodMap`, with when each was last charged (local unix seconds); an IP with no points has no entry.
    ip_points: BTreeMap<String, (u32, i64)>,
    /// `silenceList`, by mask.
    ignores: BTreeMap<String, Ignore>,
    /// The masks each ignored client was ignored by (P13); a client is here while its ignored flag is set by one.
    ignored_by: BTreeMap<SessionId, BTreeSet<String>>,
}

/// The key of `ip` in the IP points: the address, an IPv6 address as its /64 (`GetNumericIP(true)`); the text as
/// given when it is no address.
pub fn ip_key(ip: &str) -> String {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) if v6.to_ipv4_mapped().is_none() => Cidr::mask(IpAddr::V6(v6), 64)
            .map_or_else(|_| ip.to_owned(), |c| format!("{}/64", c.addr())),
        Ok(addr) => addr.to_canonical().to_string(),
        Err(_) => ip.to_owned(),
    }
}

/// GNUWorld's `createBanMask` (libgnuworld/misc.cc 451-469) of `nick!ident@host`: `*!` for the nick, `~*` for an
/// unverified ident, and an IPv6 host as its /64 (`createClass`).
pub fn ban_mask(nick_user_host: &str) -> String {
    let Some((nick_user, host)) = nick_user_host.rsplit_once('@') else {
        return nick_user_host.to_owned();
    };
    let (nick, ident) = nick_user.split_once('!').unwrap_or(("", nick_user));
    let nick = if nick.is_empty() { "" } else { "*!" };
    let ident = if ident.starts_with('~') { "~*" } else { ident };
    let host = if host.contains(':') {
        ip_key(host)
    } else {
        host.to_owned()
    };
    format!("{nick}{ident}@{host}")
}

/// Whether `nick_user_host` matches the ignore `mask`, as ircu matches a SILENCE: the `nick!ident` part by glob,
/// the host by glob or, for a mask host that is an address block (an IPv6 /64), as a block holding the host's
/// address.
pub fn mask_matches(mask: &str, nick_user_host: &str) -> bool {
    let (Some((mask_nu, mask_host)), Some((nu, host))) =
        (mask.rsplit_once('@'), nick_user_host.rsplit_once('@'))
    else {
        return glob_match(mask, nick_user_host);
    };
    if !glob_match(mask_nu, nu) {
        return false;
    }
    if glob_match(mask_host, host) {
        return true;
    }
    match (Cidr::parse(mask_host), host.parse::<IpAddr>()) {
        (Ok(block), Ok(addr)) if mask_host.contains('/') => block.contains(addr),
        _ => false,
    }
}

/// The commands whose words after the first carry a secret (a password or a TOTP token): their flood comment is the
/// command word alone (specs/cservice-deviations.md R9).
pub const SECRET_COMMANDS: [&str; 3] = ["LOGIN", "NEWPASS", "SUSPENDME"];

/// GNUWorld's flood comment (cservice.cc 626-633, 663-670): the first two words of `kind`, or the first. For LOGIN,
/// NEWPASS and SUSPENDME (any case) only the command word: GNUWorld's second word of `NEWPASS <passphrase>` and
/// `SUSPENDME <password>` is (part of) the password (R9).
pub fn comment(kind: &str) -> String {
    let words: Vec<&str> = kind.split(' ').filter(|w| !w.is_empty()).collect();
    if let Some(first) = words.first()
        && SECRET_COMMANDS.contains(&first.to_ascii_uppercase().as_str())
    {
        return (*first).to_owned();
    }
    match words.as_slice() {
        [a, b, ..] => format!("{a} {b}"),
        [a] => (*a).to_owned(),
        [] => String::new(),
    }
}

impl Flood {
    /// The flood fields of `session` (GNUWorld's for a client never seen: all zero).
    pub fn client(&self, session: SessionId) -> ClientData {
        self.clients.get(&session).copied().unwrap_or_default()
    }

    /// The points of the IP `ip`.
    pub fn ip_points(&self, ip: &str) -> u32 {
        self.ip_points.get(&ip_key(ip)).map_or(0, |(p, _)| *p)
    }

    /// The ignores, by mask, in GNUWorld's order (`std::map` of the mask).
    pub fn ignores(&self) -> &BTreeMap<String, Ignore> {
        &self.ignores
    }

    /// Whether messages from the client are dropped (cservice.cc 768-769): it is ignored (`isIgnored`, 560-569), or
    /// its `nick!ident@host` matches an ignore mask (what the SILENCE does on the network; kept as a backstop).
    pub fn is_ignored(&self, session: SessionId, nick_user_host: &str) -> bool {
        self.client(session).ignored
            || self
                .ignores
                .keys()
                .any(|mask| mask_matches(mask, nick_user_host))
    }

    /// Forgets a client that left the network (GNUWorld frees its `networkData`): its flood and login fields.
    pub fn forget(&mut self, session: SessionId) {
        self.clients.remove(&session);
        self.auth.remove(&session);
        self.ignored_by.remove(&session);
    }

    /// Keeps the flood and login fields of the sessions `keep` accepts only (after a `Resync`: the sessions the
    /// snapshot no longer has left without a quit being seen).
    pub fn retain_sessions(&mut self, keep: impl Fn(&SessionId) -> bool) {
        self.clients.retain(|s, _| keep(s));
        self.auth.retain(|s, _| keep(s));
        self.ignored_by.retain(|s, _| keep(s));
    }

    /// The login fields of `session` (all zero for a client never seen).
    pub fn auth(&self, session: SessionId) -> SessionAuth {
        self.auth.get(&session).copied().unwrap_or_default()
    }

    /// The login fields of `session`, to change.
    pub fn auth_mut(&mut self, session: SessionId) -> &mut SessionAuth {
        self.auth.entry(session).or_default()
    }

    fn data(&mut self, session: SessionId) -> &mut ClientData {
        self.clients.entry(session).or_default()
    }

    /// Ignores `sender` from database time `now_db` (cservice.cc 614-624): its ban mask in the ignores, unless the
    /// mask is there already (`std::map::insert`), and the client marked ignored by it.
    /// The mask, which X SILENCEs.
    fn ignore(&mut self, sender: &Sender<'_>, now_db: i64) -> String {
        let mask = ban_mask(sender.nick_user_host);
        self.ignores.entry(mask.clone()).or_insert(Ignore {
            expires: now_db.saturating_add(IGNORE_SECS),
            session: sender.session,
        });
        self.ignored_by
            .entry(sender.session)
            .or_default()
            .insert(mask.clone());
        self.data(sender.session).ignored = true;
        mask
    }

    /// GNUWorld's `hasFlooded(theClient, kind)` (cservice.cc 582-676) at `now` (local unix seconds) and `now_db`
    /// (database time); `Some` when the client is ignored by it.
    pub fn has_flooded(
        &mut self,
        sender: &Sender<'_>,
        kind: &str,
        limits: Limits,
        now: i64,
        now_db: i64,
    ) -> Option<Trip> {
        let key = sender.ip.map(ip_key);
        let data = self.clients.entry(sender.session).or_default();
        if data.window_start.saturating_add(limits.flood_duration) <= now {
            data.points = 0;
            data.output = 0;
            data.window_start = now;
            if let Some(key) = &key {
                self.ip_points.remove(key);
            }
            return None;
        }
        if u32::from(data.points) > limits.input_flood {
            if sender.admin_level > 0 {
                return None;
            }
            data.points = 0;
            data.window_start = now;
            let mask = self.ignore(sender, now_db);
            return Some(Trip {
                notice: MSG_FLOOD_NOTICE,
                log: format!(
                    "MSG-FLOOD from {} ({})",
                    sender.nick_user_host,
                    comment(kind)
                ),
                mask,
            });
        }
        let ip_points = key
            .as_ref()
            .and_then(|k| self.ip_points.get(k))
            .map_or(0, |(p, _)| *p);
        if key.is_some() && ip_points > limits.input_flood.saturating_mul(5) {
            data.window_start = now;
            let mask = self.ignore(sender, now_db);
            return Some(Trip {
                notice: IP_FLOOD_NOTICE,
                log: format!(
                    "IP-FLOOD from {} ({})",
                    sender.nick_user_host,
                    comment(kind)
                ),
                mask,
            });
        }
        None
    }

    /// GNUWorld's `hasOutputFlooded` (cservice.cc 705-759); `Some` when the client is ignored by it.
    pub fn has_output_flooded(
        &mut self,
        sender: &Sender<'_>,
        limits: Limits,
        now: i64,
        now_db: i64,
    ) -> Option<Trip> {
        let data = self.data(sender.session);
        if data.window_start.saturating_add(limits.flood_duration) <= now {
            data.output = 0;
            data.points = 0;
            data.window_start = now;
            return None;
        }
        if data.output > limits.output_flood {
            if sender.admin_level > 0 {
                return None;
            }
            data.output = 0;
            data.window_start = now;
            let mask = self.ignore(sender, now_db);
            return Some(Trip {
                notice: OUTPUT_FLOOD_NOTICE,
                log: format!("OUTPUT-FLOOD from {}", sender.nick_user_host),
                mask,
            });
        }
        None
    }

    /// Adds `points` to the client and to its IP, if it has one, at local time `now` (cservice.cc 825-826, 840-843).
    pub fn charge(&mut self, session: SessionId, ip: Option<&str>, points: u16, now: i64) {
        let data = self.data(session);
        data.points = data.points.wrapping_add(points);
        if let Some(ip) = ip {
            let entry = self.ip_points.entry(ip_key(ip)).or_insert((0, now));
            entry.0 = entry.0.wrapping_add(u32::from(points));
            entry.1 = now;
        }
    }

    /// Counts `bytes` sent to the client (`cservice::Notice`, cservice.cc 5946-5947).
    pub fn sent(&mut self, session: SessionId, bytes: usize) {
        let data = self.data(session);
        data.output = data
            .output
            .wrapping_add(u32::try_from(bytes).unwrap_or(u32::MAX));
    }

    /// Drops the IP points last charged `flood_duration` or more before local time `now` (see the module
    /// documentation).
    pub fn prune_ip_points(&mut self, now: i64, flood_duration: i64) {
        self.ip_points
            .retain(|_, (_, last)| last.saturating_add(flood_duration) > now);
    }

    /// GNUWorld's `expireSilence` (cservice.cc 2236-2263) at database time `now_db`: lifts every ignore that ended
    /// before it, clearing the ignored flag of every client it ignored that no live ignore still ignores (P13). The
    /// masks lifted, in order, which X UnSilences (2243-2244).
    pub fn expire(&mut self, now_db: i64) -> Vec<String> {
        let ended: BTreeSet<String> = self
            .ignores
            .iter()
            .filter(|(_, i)| i.expires < now_db)
            .map(|(mask, _)| mask.clone())
            .collect();
        if ended.is_empty() {
            return Vec::new();
        }
        self.ignores.retain(|mask, _| !ended.contains(mask));
        let clients = &mut self.clients;
        self.ignored_by.retain(|session, masks| {
            masks.retain(|m| !ended.contains(m));
            if !masks.is_empty() {
                return true;
            }
            if let Some(data) = clients.get_mut(session) {
                data.ignored = false;
            }
            false
        });
        ended.into_iter().collect()
    }

    /// What makes X's SILENCE list on the network, `list`, the ignores' masks (after a restart or a `Resync`, when
    /// they may differ): the entries to remove (no ignore has them), then the masks to add (an ignore's that the
    /// list, without those entries, neither holds nor covers: ircu's `apply_ban` keeps the wider of two masks).
    pub fn silence_changes(&self, list: &[String]) -> (Vec<String>, Vec<String>) {
        let removals: Vec<String> = list
            .iter()
            .filter(|e| !self.ignores.contains_key(*e))
            .cloned()
            .collect();
        let gone: Vec<SilenceChange> = removals.iter().map(|m| SilenceChange::remove(m)).collect();
        let kept = silence_list_after(list, &gone);
        let additions = self
            .ignores
            .keys()
            .filter(|mask| silence_list_after(&kept, &[SilenceChange::add(mask)]) != kept)
            .cloned()
            .collect();
        (removals, additions)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
