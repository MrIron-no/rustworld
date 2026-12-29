//! X's in-memory copy of GNUWorld's cservice data (spec decision 2: everything cached; specs/2026-12-24-mod-cservice-
//! phase-2.md, "Cache").
//!
//! # What is held
//!
//! Every `users` row; every `channels` row with `registered_ts <> 0` (cservice.cc 6369-6397: a row with 0 is a purged
//! or unregistered channel and is not held, as in GNUWorld); every `levels` and `bans` row of a held channel
//! (6402-6479); every `users_fingerprints`, `ip_restrict`, `noreg`, `whitelist` and `glines` row. `users_lastseen`
//! is read where GNUWorld reads it, never held.
//!
//! # Indexes
//!
//! User and channel by id and by name, the name compared as GNUWorld's `noCaseCompare` (`strcasecmp`, ASCII only,
//! libgnuworld misc.cc 221; cservice.h 222, 225): not rfc1459's casemapping, so `#a[` and `#a{` are two channels.
//! Levels by (user_id, channel_id) (GNUWorld's key, cservice.h 229), by channel and by user. Bans of a channel by id
//! (`banList`, sqlChannel.h 459). Fingerprint to user id (cservice.h 232). The IP restrictions of a user. Noreg rows
//! by id. Whitelist entries by IP. G-lines by host, case-sensitive (`glineList`, cservice.h 211).
//!
//! Two rows whose names fold to the same key (possible for users: `users.user_name` is not unique, doc/cservice.sql
//! 213-215) leave the lower id under the name, as `map::insert` keeps the first of a load in id order; the other stays
//! reachable by id, and a [`CacheChange::NameClash`] names both.
//!
//! # Changes
//!
//! [`Cache::apply`] is the one way rows change, used by the initial load, the notify reload and the reconcile
//! ([`Cache::reconcile`]): the row of a key, or `None` when it is gone. It returns what changed as [`CacheChange`]s,
//! for the phases that act on them (logins, presence, topics). A row that is the same as the one held changes
//! nothing. Removing a user removes its levels and drops its bindings; purging a channel removes its levels and bans;
//! these cascades are reported by the parent's change only.
//!
//! Runtime fields ([`UserRuntime`], [`ChannelRuntime`], [`LevelRuntime`]) are kept when a row is reloaded.

mod change;
pub mod load;
mod names;
mod plain;
pub mod records;

use std::collections::{BTreeMap, BTreeSet};

use rustworld_mesh::{SessionId, State};
use rustworld_util::irc::casefold;

pub use self::change::{CacheChange, Origin, RowChange};
pub use self::load::{Key, Row, Table};
use self::names::{claim, plain_change, release, same_names};
use self::records::{
    Ban, Channel, ChannelRuntime, Gline, IpRestrict, Level, LevelRuntime, NoReg, User, UserRuntime,
    Whitelist,
};

/// A user and its runtime fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserEntry {
    /// The row.
    pub record: User,
    /// The runtime fields.
    pub rt: UserRuntime,
}

/// A channel and its runtime fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelEntry {
    /// The row.
    pub record: Channel,
    /// The runtime fields.
    pub rt: ChannelRuntime,
}

/// A level and its runtime fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LevelEntry {
    /// The row.
    pub record: Level,
    /// The runtime fields.
    pub rt: LevelRuntime,
}

/// The name key of `name`: GNUWorld's `noCaseCompare`, ASCII case folded.
pub fn name_key(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// The cache.
#[derive(Debug, Clone, Default)]
pub struct Cache {
    users: BTreeMap<i32, UserEntry>,
    user_names: BTreeMap<String, i32>,
    channels: BTreeMap<i32, ChannelEntry>,
    channel_names: BTreeMap<String, i32>,
    /// By (user_id, channel_id).
    levels: BTreeMap<(i32, i32), LevelEntry>,
    /// Channel id to its users with a level.
    channel_levels: BTreeMap<i32, BTreeSet<i32>>,
    /// User id to its channels with a level.
    user_levels: BTreeMap<i32, BTreeSet<i32>>,
    /// By (channel_id, ban id).
    bans: BTreeMap<(i32, i32), Ban>,
    fingerprints: BTreeMap<String, i32>,
    /// By (user_id, id).
    ip_restrict: BTreeMap<(i32, i32), IpRestrict>,
    noreg: BTreeMap<i32, NoReg>,
    whitelist: BTreeMap<i32, Whitelist>,
    whitelist_ips: BTreeMap<String, i32>,
    glines: BTreeMap<i32, Gline>,
    gline_hosts: BTreeMap<String, i32>,
    /// Bound session to user id.
    sessions: BTreeMap<SessionId, i32>,
}

impl Cache {
    /// An empty cache.
    pub fn new() -> Cache {
        Cache::default()
    }

    /// Row counts: users, channels, levels, bans, fingerprints, IP restrictions, noreg, whitelist, G-lines.
    pub fn counts(&self) -> [usize; 9] {
        [
            self.users.len(),
            self.channels.len(),
            self.levels.len(),
            self.bans.len(),
            self.fingerprints.len(),
            self.ip_restrict.len(),
            self.noreg.len(),
            self.whitelist.len(),
            self.glines.len(),
        ]
    }

    /// The user `id`.
    pub fn user(&self, id: i32) -> Option<&UserEntry> {
        self.users.get(&id)
    }

    /// The user `id`, for its runtime fields.
    pub fn user_mut(&mut self, id: i32) -> Option<&mut UserEntry> {
        self.users.get_mut(&id)
    }

    /// The user named `name` (ASCII case-insensitive).
    pub fn user_by_name(&self, name: &str) -> Option<&UserEntry> {
        self.users.get(self.user_names.get(&name_key(name))?)
    }

    /// The user a network account `account` with account id `id` belongs to: the user whose `users.id` is `id`; for
    /// an id of 0 (an account set without one, as an ircu2 server's) the user named `account` (ASCII
    /// case-insensitive). An id with no user, or one past `users.id`'s range, has none.
    pub fn account_user(&self, account: &str, id: u64) -> Option<&UserEntry> {
        if id == 0 {
            return self.user_by_name(account);
        }
        self.users.get(&i32::try_from(id).ok()?)
    }

    /// Every user, by id.
    pub fn users(&self) -> impl Iterator<Item = &UserEntry> {
        self.users.values()
    }

    /// GNUWorld's `getUserRecord(const string&)` (cservice.cc 1443-1498): `=nick` is the user the session of that nick
    /// in `net` is bound to (none when it is not logged in); any other text is a user name.
    pub fn user_record(&self, name: &str, net: &State) -> Option<&UserEntry> {
        match name.strip_prefix('=') {
            Some(nick) => {
                let session = net.nicks.get(&casefold(nick))?;
                self.users.get(self.sessions.get(session)?)
            }
            None => self.user_by_name(name),
        }
    }

    /// The channel `id`.
    pub fn channel(&self, id: i32) -> Option<&ChannelEntry> {
        self.channels.get(&id)
    }

    /// The channel `id`, for its runtime fields.
    pub fn channel_mut(&mut self, id: i32) -> Option<&mut ChannelEntry> {
        self.channels.get_mut(&id)
    }

    /// The channel named `name` (ASCII case-insensitive).
    pub fn channel_by_name(&self, name: &str) -> Option<&ChannelEntry> {
        self.channels.get(self.channel_names.get(&name_key(name))?)
    }

    /// Every held channel, by id.
    pub fn channels(&self) -> impl Iterator<Item = &ChannelEntry> {
        self.channels.values()
    }

    /// The level of user `user_id` on channel `channel_id`.
    pub fn level(&self, user_id: i32, channel_id: i32) -> Option<&LevelEntry> {
        self.levels.get(&(user_id, channel_id))
    }

    /// The level of user `user_id` on channel `channel_id`, for its runtime fields.
    pub fn level_mut(&mut self, user_id: i32, channel_id: i32) -> Option<&mut LevelEntry> {
        self.levels.get_mut(&(user_id, channel_id))
    }

    /// The levels of channel `channel_id`, by user id.
    pub fn channel_levels(&self, channel_id: i32) -> impl Iterator<Item = &LevelEntry> {
        self.channel_levels
            .get(&channel_id)
            .into_iter()
            .flatten()
            .filter_map(move |u| self.levels.get(&(*u, channel_id)))
    }

    /// The levels of user `user_id`, by channel id.
    pub fn user_levels(&self, user_id: i32) -> impl Iterator<Item = &LevelEntry> {
        self.user_levels
            .get(&user_id)
            .into_iter()
            .flatten()
            .filter_map(move |c| self.levels.get(&(user_id, *c)))
    }

    /// The bans of channel `channel_id`, by ban id.
    pub fn channel_bans(&self, channel_id: i32) -> impl Iterator<Item = &Ban> {
        self.bans
            .range((channel_id, i32::MIN)..=(channel_id, i32::MAX))
            .map(|(_, b)| b)
    }

    /// The ban `id` of channel `channel_id`.
    pub fn ban(&self, channel_id: i32, id: i32) -> Option<&Ban> {
        self.bans.get(&(channel_id, id))
    }

    /// The user id of TLS fingerprint `fingerprint` (case-sensitive, as `fpMapType`).
    pub fn fingerprint_user(&self, fingerprint: &str) -> Option<i32> {
        self.fingerprints.get(fingerprint).copied()
    }

    /// How many TLS fingerprints user `user_id` has (SET CERTONLY ON's check, specs/cservice-deviations.md V5:
    /// GNUWorld's `hasFP`, cservice.cc 1702-1712, counts the one row of its `SELECT COUNT(*)`).
    pub fn fingerprint_count(&self, user_id: i32) -> usize {
        self.fingerprints
            .values()
            .filter(|u| **u == user_id)
            .count()
    }

    /// The IP restrictions of user `user_id`, by id.
    pub fn user_ip_restricts(&self, user_id: i32) -> impl Iterator<Item = &IpRestrict> {
        self.ip_restrict
            .range((user_id, i32::MIN)..=(user_id, i32::MAX))
            .map(|(_, r)| r)
    }

    /// The noreg row `id`.
    pub fn noreg(&self, id: i32) -> Option<&NoReg> {
        self.noreg.get(&id)
    }

    /// Every noreg row, by id.
    pub fn noregs(&self) -> impl Iterator<Item = &NoReg> {
        self.noreg.values()
    }

    /// The whitelist entry of IP `ip` (as PostgreSQL writes the `inet`).
    pub fn whitelist_by_ip(&self, ip: &str) -> Option<&Whitelist> {
        self.whitelist.get(self.whitelist_ips.get(ip)?)
    }

    /// The G-line on `host` (case-sensitive).
    pub fn gline_by_host(&self, host: &str) -> Option<&Gline> {
        self.glines.get(self.gline_hosts.get(host)?)
    }

    /// The user session `session` is bound to.
    pub fn bound_user(&self, session: SessionId) -> Option<i32> {
        self.sessions.get(&session).copied()
    }

    /// Every bound session and its user.
    pub fn bindings(&self) -> impl Iterator<Item = (SessionId, i32)> + '_ {
        self.sessions.iter().map(|(s, u)| (*s, *u))
    }

    /// Binds `session` to user `user_id` at local time `now`; `false` if there is no such user or it already is.
    pub fn bind(&mut self, session: SessionId, user_id: i32, now: i64) -> bool {
        if self.sessions.get(&session) == Some(&user_id) || !self.users.contains_key(&user_id) {
            return false;
        }
        self.unbind(session);
        if let Some(u) = self.users.get_mut(&user_id) {
            if u.rt.sessions.is_empty() {
                u.rt.bound_since = now;
            }
            u.rt.sessions.push(session);
        }
        self.sessions.insert(session, user_id);
        true
    }

    /// Unbinds `session`: the user it was bound to.
    pub fn unbind(&mut self, session: SessionId) -> Option<i32> {
        let user_id = self.sessions.remove(&session)?;
        if let Some(u) = self.users.get_mut(&user_id) {
            u.rt.sessions.retain(|s| *s != session);
            if u.rt.sessions.is_empty() {
                u.rt.bound_since = 0;
            }
        }
        Some(user_id)
    }

    /// The keys held of `table`.
    pub fn keys(&self, table: Table) -> Vec<Key> {
        match table {
            Table::Users => self.users.keys().map(|id| Key::User(*id)).collect(),
            Table::Channels => self.channels.keys().map(|id| Key::Channel(*id)).collect(),
            Table::Levels => self
                .levels
                .keys()
                .map(|(user_id, channel_id)| Key::Level {
                    channel_id: *channel_id,
                    user_id: *user_id,
                })
                .collect(),
            Table::Bans => self
                .bans
                .keys()
                .map(|(channel_id, id)| Key::Ban {
                    id: *id,
                    channel_id: *channel_id,
                })
                .collect(),
            Table::Fingerprints => self
                .fingerprints
                .iter()
                .map(|(f, u)| Key::Fingerprint {
                    fingerprint: f.clone(),
                    user_id: *u,
                })
                .collect(),
            Table::IpRestrict => self
                .ip_restrict
                .keys()
                .map(|(user_id, id)| Key::IpRestrict {
                    id: *id,
                    user_id: *user_id,
                })
                .collect(),
            Table::NoReg => self.noreg.keys().map(|id| Key::NoReg(*id)).collect(),
            Table::Whitelist => self
                .whitelist
                .keys()
                .map(|id| Key::Whitelist(*id))
                .collect(),
            Table::Glines => self.glines.keys().map(|id| Key::Gline(*id)).collect(),
        }
    }

    /// Brings the cache to `tables` (every row of some tables, as [`load::load_all`] gives them): each row applied,
    /// each held key the load lacks removed. Of rows with the same key, the first is kept.
    pub fn reconcile(&mut self, tables: Vec<(Table, Vec<Row>)>) -> Vec<CacheChange> {
        let mut changes = Vec::new();
        for (table, rows) in tables {
            let mut by_key: BTreeMap<Key, Row> = BTreeMap::new();
            for row in rows {
                by_key.entry(row.key()).or_insert(row);
            }
            for key in self.keys(table) {
                if !by_key.contains_key(&key) {
                    changes.extend(self.apply(&key, None));
                }
            }
            for (key, row) in by_key {
                changes.extend(self.apply(&key, Some(row)));
            }
        }
        changes
    }

    /// Sets the row of `key` to `row` (`None`: gone), returning what changed. A row of another key than `key`
    /// (a row's key is its table's columns) is applied under its own key, and `key` removed.
    pub fn apply(&mut self, key: &Key, row: Option<Row>) -> Vec<CacheChange> {
        let mut out = Vec::new();
        if let Some(r) = &row
            && r.key().table() == key.table()
            && &r.key() != key
            && !matches!(key, Key::Fingerprint { .. })
        {
            out.extend(self.apply(key, None));
        }
        match (key, row) {
            (Key::User(id), None) => out.extend(self.remove_user(*id)),
            (_, Some(Row::User(u))) => out.extend(self.put_user(u)),
            (Key::Channel(id), None) => out.extend(self.purge_channel(*id)),
            (_, Some(Row::Channel(c))) if !c.registered() => out.extend(self.purge_channel(c.id)),
            (_, Some(Row::Channel(c))) => out.extend(self.put_channel(c)),
            (
                Key::Level {
                    channel_id,
                    user_id,
                },
                None,
            ) => out.extend(self.remove_level(*user_id, *channel_id)),
            (_, Some(Row::Level(l))) if !self.channels.contains_key(&l.channel_id) => {
                // A level of a channel not held is not kept (cservice.cc 6461-6462, 2803-2804).
                out.extend(self.remove_level(l.user_id, l.channel_id));
            }
            (_, Some(Row::Level(l))) => out.extend(self.put_level(l)),
            (Key::Ban { id, channel_id }, None) => out.extend(self.remove_ban(*channel_id, *id)),
            (_, Some(Row::Ban(b))) if !self.channels.contains_key(&b.channel_id) => {
                // cservice.cc 6425-6426.
                out.extend(self.remove_ban(b.channel_id, b.id));
            }
            (_, Some(Row::Ban(b))) => out.extend(self.put_ban(b)),
            (Key::Fingerprint { fingerprint, .. }, row) => {
                let new = match row {
                    Some(Row::Fingerprint(f)) => Some(f.user_id),
                    _ => None,
                };
                let old = match new {
                    Some(u) => self.fingerprints.insert(fingerprint.clone(), u),
                    None => self.fingerprints.remove(fingerprint),
                };
                if old != new
                    && let Some(change) = plain_change(old.is_some(), new.is_some())
                {
                    out.push(CacheChange::Fingerprint {
                        fingerprint: fingerprint.clone(),
                        user_id: new.or(old).unwrap_or_default(),
                        change,
                    });
                }
            }
            (_, Some(r @ Row::Fingerprint(_))) => out.extend(self.apply(&r.key(), Some(r))),
            (Key::IpRestrict { id, user_id }, None) => {
                out.extend(self.remove_ip_restrict(*user_id, *id));
            }
            (_, Some(Row::IpRestrict(r))) => out.extend(self.put_ip_restrict(r)),
            (Key::NoReg(id), None) => out.extend(self.remove_noreg(*id)),
            (_, Some(Row::NoReg(n))) => out.extend(self.put_noreg(n)),
            (Key::Whitelist(id), None) => out.extend(self.remove_whitelist(*id)),
            (_, Some(Row::Whitelist(w))) => out.extend(self.put_whitelist(w)),
            (Key::Gline(id), None) => out.extend(self.remove_gline(*id)),
            (_, Some(Row::Gline(g))) => out.extend(self.put_gline(g)),
        }
        out
    }

    fn put_user(&mut self, u: User) -> Vec<CacheChange> {
        let mut out = Vec::new();
        let id = u.id;
        let key = name_key(&u.user_name);
        match self.users.get_mut(&id) {
            Some(e) if e.record == u => return out,
            Some(e) => {
                let before = std::mem::replace(&mut e.record, u);
                let old_key = name_key(&before.user_name);
                out.push(CacheChange::UserChanged {
                    id,
                    old_name: before.user_name.clone(),
                    flags_before: before.flags,
                    flags_after: e.record.flags,
                });
                if old_key != key {
                    let others = same_names(&self.users, &old_key, |e| &e.record.user_name);
                    release(&mut self.user_names, &old_key, id, others.into_iter());
                }
            }
            None => {
                self.users.insert(
                    id,
                    UserEntry {
                        record: u,
                        rt: UserRuntime::default(),
                    },
                );
                out.push(CacheChange::UserAdded { id });
            }
        }
        out.extend(claim(&mut self.user_names, Table::Users, key, id));
        out
    }

    fn remove_user(&mut self, id: i32) -> Vec<CacheChange> {
        let Some(e) = self.users.remove(&id) else {
            return Vec::new();
        };
        let key = name_key(&e.record.user_name);
        let others = same_names(&self.users, &key, |e| &e.record.user_name);
        release(&mut self.user_names, &key, id, others.into_iter());
        for channel_id in self.user_levels.remove(&id).unwrap_or_default() {
            self.levels.remove(&(id, channel_id));
            if let Some(users) = self.channel_levels.get_mut(&channel_id) {
                users.remove(&id);
                if users.is_empty() {
                    self.channel_levels.remove(&channel_id);
                }
            }
        }
        let sessions: Vec<SessionId> = e.rt.sessions.clone();
        for s in &sessions {
            self.sessions.remove(s);
        }
        vec![CacheChange::UserRemoved {
            id,
            user_name: e.record.user_name,
            sessions,
        }]
    }

    fn put_channel(&mut self, c: Channel) -> Vec<CacheChange> {
        let mut out = Vec::new();
        let id = c.id;
        let key = name_key(&c.name);
        match self.channels.get_mut(&id) {
            Some(e) if e.record == c => return out,
            Some(e) => {
                let before = std::mem::replace(&mut e.record, c);
                let old_key = name_key(&before.name);
                out.push(CacheChange::ChannelChanged {
                    id,
                    description_before: before.description.clone(),
                    url_before: before.url.clone(),
                    flags_before: before.flags,
                });
                if old_key != key {
                    let others = same_names(&self.channels, &old_key, |e| &e.record.name);
                    release(&mut self.channel_names, &old_key, id, others.into_iter());
                }
            }
            None => {
                self.channels.insert(
                    id,
                    ChannelEntry {
                        record: c,
                        rt: ChannelRuntime::default(),
                    },
                );
                out.push(CacheChange::ChannelRegistered { id });
            }
        }
        out.extend(claim(&mut self.channel_names, Table::Channels, key, id));
        out
    }

    fn purge_channel(&mut self, id: i32) -> Vec<CacheChange> {
        let Some(e) = self.channels.remove(&id) else {
            return Vec::new();
        };
        let key = name_key(&e.record.name);
        let others = same_names(&self.channels, &key, |e| &e.record.name);
        release(&mut self.channel_names, &key, id, others.into_iter());
        for user_id in self.channel_levels.remove(&id).unwrap_or_default() {
            self.levels.remove(&(user_id, id));
            if let Some(chans) = self.user_levels.get_mut(&user_id) {
                chans.remove(&id);
                if chans.is_empty() {
                    self.user_levels.remove(&user_id);
                }
            }
        }
        self.bans.retain(|(c, _), _| *c != id);
        vec![CacheChange::ChannelPurged {
            id,
            name: e.record.name,
            in_chan: e.rt.in_chan,
        }]
    }

    fn put_level(&mut self, l: Level) -> Vec<CacheChange> {
        let (user_id, channel_id) = (l.user_id, l.channel_id);
        match self.levels.get_mut(&(user_id, channel_id)) {
            Some(e) if e.record == l => Vec::new(),
            Some(e) => {
                e.record = l;
                vec![CacheChange::LevelChanged {
                    channel_id,
                    user_id,
                }]
            }
            None => {
                self.levels.insert(
                    (user_id, channel_id),
                    LevelEntry {
                        record: l,
                        rt: LevelRuntime::default(),
                    },
                );
                self.channel_levels
                    .entry(channel_id)
                    .or_default()
                    .insert(user_id);
                self.user_levels
                    .entry(user_id)
                    .or_default()
                    .insert(channel_id);
                vec![CacheChange::LevelAdded {
                    channel_id,
                    user_id,
                }]
            }
        }
    }

    fn remove_level(&mut self, user_id: i32, channel_id: i32) -> Vec<CacheChange> {
        if self.levels.remove(&(user_id, channel_id)).is_none() {
            return Vec::new();
        }
        for (index, outer, inner) in [
            (&mut self.channel_levels, channel_id, user_id),
            (&mut self.user_levels, user_id, channel_id),
        ] {
            if let Some(set) = index.get_mut(&outer) {
                set.remove(&inner);
                if set.is_empty() {
                    index.remove(&outer);
                }
            }
        }
        vec![CacheChange::LevelRemoved {
            channel_id,
            user_id,
        }]
    }

    fn put_ban(&mut self, b: Ban) -> Vec<CacheChange> {
        let (channel_id, id) = (b.channel_id, b.id);
        match self.bans.insert((channel_id, id), b.clone()) {
            Some(old) if old == b => Vec::new(),
            Some(_) => vec![CacheChange::BanChanged { channel_id, id }],
            None => vec![CacheChange::BanAdded { channel_id, id }],
        }
    }

    fn remove_ban(&mut self, channel_id: i32, id: i32) -> Vec<CacheChange> {
        match self.bans.remove(&(channel_id, id)) {
            Some(b) => vec![CacheChange::BanRemoved {
                channel_id,
                id,
                banmask: b.banmask,
            }],
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
