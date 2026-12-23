//! The records X holds of GNUWorld's cached tables: one struct per GNUWorld class with exactly the columns GNUWorld
//! reads (`constants.h` 38-51, and the queries named on each struct), plus the runtime fields GNUWorld keeps on the
//! same objects, held apart so that a reload of a row never resets them.
//!
//! Every record is built from its row as GNUWorld's `setAllMembers` builds it: each column's text (libpq's
//! `GetValue`, where NULL is the empty string) read as a number with `atoi` or kept as text. The loads
//! ([`super::load`]) read every column as the database's bytes, so [`Values`] is a row of byte strings; text is decoded
//! as in phase 1 ([`crate::store::texts::decode`]: UTF-8 where valid, else Latin-1).
//!
//! GNUWorld narrows some columns into `unsigned short` or `unsigned int` members; the records keep the database's
//! widths (`i32` for `INT4`, `i64` for times and `BIGINT`), which give the same values for every value the columns
//! hold in practice. Flags are `u32`, as GNUWorld's `flagType` (`unsigned int`), converted from the `atoi` value as C
//! does.

use std::collections::BTreeMap;

use rustworld_mesh::SessionId;

use crate::store::texts::{atoi, decode};

/// One row as read by the loads: every column's bytes, NULL as empty.
pub type Values = [Vec<u8>];

/// A row's column `i` as text (`GetValue`): absent or NULL is empty.
fn text(v: &Values, i: usize) -> String {
    v.get(i).map(|b| decode(b)).unwrap_or_default()
}

/// A row's column `i` through `atoi`, as C's `int`.
fn int(v: &Values, i: usize) -> i32 {
    let n = atoi(&text(v, i));
    // C's atoi of an out-of-range value is undefined; the columns read are INT4 or narrower.
    i32::try_from(n).unwrap_or(if n < 0 { i32::MIN } else { i32::MAX })
}

/// A row's column `i` through `atoi`, as a `time_t`.
fn time(v: &Values, i: usize) -> i64 {
    i64::from(int(v, i))
}

/// A row's column `i` as a GNUWorld `flagType` (`unsigned int`): the `atoi` value converted as C converts an `int`
/// to `unsigned int`.
fn flags(v: &Values, i: usize) -> u32 {
    int(v, i) as u32
}

/// `sqlUser` flags (sqlUser.h 44-59).
pub mod user_flags {
    /// sqlUser.h 44.
    pub const F_GLOBAL_SUSPEND: u32 = 0x01;
    /// sqlUser.h 45 (deprecated).
    pub const F_LOGGEDIN: u32 = 0x02;
    /// sqlUser.h 46.
    pub const F_INVIS: u32 = 0x04;
    /// sqlUser.h 47.
    pub const F_FRAUD: u32 = 0x08;
    /// sqlUser.h 48.
    pub const F_NONOTES: u32 = 0x10;
    /// sqlUser.h 49.
    pub const F_NOPURGE: u32 = 0x20;
    /// sqlUser.h 50.
    pub const F_NOADMIN: u32 = 0x40;
    /// sqlUser.h 51.
    pub const F_ALUMNI: u32 = 0x80;
    /// sqlUser.h 52.
    pub const F_OPER: u32 = 0x100;
    /// sqlUser.h 53.
    pub const F_NOADDUSER: u32 = 0x200;
    /// sqlUser.h 54.
    pub const F_TOTP_ENABLED: u32 = 0x400;
    /// sqlUser.h 55.
    pub const F_TOTP_REQ_IPR: u32 = 0x800;
    /// sqlUser.h 56.
    pub const F_CERTONLY: u32 = 0x1000;
    /// sqlUser.h 57.
    pub const F_CERT_DISABLE_TOTP: u32 = 0x2000;
    /// sqlUser.h 58.
    pub const F_WEB_DISABLE_TOTP: u32 = 0x4000;
    /// sqlUser.h 59.
    pub const F_AUTOHIDE: u32 = 0x8000;
}

/// `sqlChannel` flags (sqlChannel.cc 52-78).
pub mod channel_flags {
    /// sqlChannel.cc 52.
    pub const F_NOPURGE: u32 = 0x0000_0001;
    /// sqlChannel.cc 53.
    pub const F_SPECIAL: u32 = 0x0000_0002;
    /// sqlChannel.cc 54.
    pub const F_NOREG: u32 = 0x0000_0004;
    /// sqlChannel.cc 55.
    pub const F_NEVREG: u32 = 0x0000_0008;
    /// sqlChannel.cc 56.
    pub const F_SUSPEND: u32 = 0x0000_0010;
    /// sqlChannel.cc 57.
    pub const F_TEMP: u32 = 0x0000_0020;
    /// sqlChannel.cc 58.
    pub const F_CAUTION: u32 = 0x0000_0040;
    /// sqlChannel.cc 59.
    pub const F_VACATION: u32 = 0x0000_0080;
    /// sqlChannel.cc 60.
    pub const F_LOCKED: u32 = 0x0000_0100;
    /// sqlChannel.cc 61.
    pub const F_FLOATLIM: u32 = 0x0000_0200;
    /// sqlChannel.cc 62.
    pub const F_MIA: u32 = 0x0000_0400;
    /// sqlChannel.cc 63.
    pub const F_JOINLIM: u32 = 0x0000_0800;
    /// sqlChannel.cc 65.
    pub const F_ALWAYSOP: u32 = 0x0001_0000;
    /// sqlChannel.cc 66.
    pub const F_STRICTOP: u32 = 0x0002_0000;
    /// sqlChannel.cc 67.
    pub const F_NOOP: u32 = 0x0004_0000;
    /// sqlChannel.cc 68.
    pub const F_AUTOTOPIC: u32 = 0x0008_0000;
    /// sqlChannel.cc 69 (deprecated).
    pub const F_OPONLY: u32 = 0x0010_0000;
    /// sqlChannel.cc 70.
    pub const F_AUTOJOIN: u32 = 0x0020_0000;
    /// sqlChannel.cc 71 (reserved for Planetarion).
    pub const F_NOFORCE: u32 = 0x0040_0000;
    /// sqlChannel.cc 72.
    pub const F_NOVOICE: u32 = 0x0080_0000;
    /// sqlChannel.cc 73.
    pub const F_NOTAKE: u32 = 0x0100_0000;
    /// sqlChannel.cc 74.
    pub const F_FLOODPRO: u32 = 0x0200_0000;
    /// sqlChannel.cc 75.
    pub const F_FLOODPROGLINE: u32 = 0x0400_0000;
    /// sqlChannel.cc 76.
    pub const F_OPLOG: u32 = 0x0800_0000;
}

/// `sqlLevel` flags (sqlLevel.cc 41-46).
pub mod level_flags {
    /// sqlLevel.cc 41.
    pub const F_AUTOOP: u32 = 0x01;
    /// sqlLevel.cc 42.
    pub const F_PROTECT: u32 = 0x02;
    /// sqlLevel.cc 43.
    pub const F_FORCED: u32 = 0x04;
    /// sqlLevel.cc 44.
    pub const F_AUTOVOICE: u32 = 0x08;
    /// sqlLevel.cc 45.
    pub const F_ONDB: u32 = 0x10;
    /// sqlLevel.cc 46.
    pub const F_AUTOINVITE: u32 = 0x20;
}

/// A `users` row as `sqlUser::setAllMembers` reads it (sqlUser.cc 118-141; the columns of `sql::user_fields`,
/// constants.h 42-45).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct User {
    /// `users.id`.
    pub id: i32,
    /// `users.user_name`.
    pub user_name: String,
    /// `users.password`.
    pub password: String,
    /// `users.url`.
    pub url: String,
    /// `users.language_id`.
    pub language_id: i32,
    /// `users.flags` ([`user_flags`]).
    pub flags: u32,
    /// `users.last_updated_by`.
    pub last_updated_by: String,
    /// `users.last_updated`.
    pub last_updated: i64,
    /// `users.signup_ts`.
    pub signup_ts: i64,
    /// `users.email`.
    pub email: String,
    /// `users.maxlogins`.
    pub maxlogins: i32,
    /// `users.verificationdata`.
    pub verificationdata: String,
    /// `users.totp_key`.
    pub totp_key: String,
    /// `users.scram_record`.
    pub scram_record: String,
}

impl User {
    /// The columns read, in order (`sql::user_fields`).
    pub const COLUMNS: &'static [&'static str] = &[
        "id",
        "user_name",
        "password",
        "url",
        "language_id",
        "flags",
        "last_updated_by",
        "last_updated",
        "signup_ts",
        "email",
        "maxlogins",
        "verificationdata",
        "totp_key",
        "scram_record",
    ];

    /// The record of a row of [`Self::COLUMNS`].
    pub fn from_values(v: &Values) -> User {
        User {
            id: int(v, 0),
            user_name: text(v, 1),
            password: text(v, 2),
            url: text(v, 3),
            language_id: int(v, 4),
            flags: flags(v, 5),
            last_updated_by: text(v, 6),
            last_updated: time(v, 7),
            signup_ts: time(v, 8),
            email: text(v, 9),
            maxlogins: int(v, 10),
            verificationdata: text(v, 11),
            totp_key: text(v, 12),
            scram_record: text(v, 13),
        }
    }

    /// Whether flag `f` is set.
    pub fn has(&self, f: u32) -> bool {
        self.flags & f != 0
    }
}

/// What GNUWorld keeps on an `sqlUser` besides its row; a reload leaves it as it is (where `setAllMembers` zeroes the
/// failed-login count, sqlUser.cc 136-137).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserRuntime {
    /// Failed logins counted (`failed_logins`).
    pub failed_logins: u32,
    /// When the count started (`failed_login_ts`).
    pub failed_login_ts: i64,
    /// When the record was last used (`last_used`).
    pub last_used: i64,
    /// The network sessions bound to the user (`networkClientList`).
    pub sessions: std::collections::BTreeSet<SessionId>,
    /// Local time since which the user has been bound, reset by the `users_lastseen` refresh (GNUWorld's
    /// `instantiated_ts`, as `cacheExpireUsers` uses it, cservice.cc 2389, 2421); 0 while no session is bound.
    pub bound_since: i64,
}

/// `flood_pro` unpacked as `sqlChannel::setAllFlood` does (sqlChannel.cc 312-329).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FloodPeriods {
    /// The low byte (`msg_period`).
    pub msg_period: u16,
    /// The next nibble (`notice_period`).
    pub notice_period: u16,
    /// The next nibble (`ctcp_period`).
    pub ctcp_period: u16,
    /// The next nibble (`flood_period`).
    pub flood_period: u16,
    /// The next nibble (`repeat_count`).
    pub repeat_count: u16,
}

impl FloodPeriods {
    /// `setAllFlood` (sqlChannel.cc 312-329) on `flood_pro`: C's `div` (truncating) on the `int` value, each remainder
    /// stored in an `unsigned short`. A zero `flood_pro` gives zeros: GNUWorld returns without touching the periods
    /// (314-315), which on a fresh `sqlChannel` are zero and on a reloaded one keep their old values (the port's fix,
    /// see the ledger).
    pub fn unpack(flood_pro: i32) -> FloodPeriods {
        if flood_pro == 0 {
            return FloodPeriods::default();
        }
        // C's conversion of an `int` remainder to `unsigned short`: the low 16 bits.
        let short = |n: i32| n as u16;
        let mut tmp = flood_pro;
        let msg_period = short(tmp % 0x100);
        tmp /= 0x100;
        let notice_period = short(tmp % 0x10);
        tmp /= 0x10;
        let ctcp_period = short(tmp % 0x10);
        tmp /= 0x10;
        let flood_period = short(tmp % 0x10);
        tmp /= 0x10;
        let repeat_count = short(tmp % 0x10);
        FloodPeriods {
            msg_period,
            notice_period,
            ctcp_period,
            flood_period,
            repeat_count,
        }
    }
}

/// A `channels` row as `sqlChannel::setAllMembers` reads it (sqlChannel.cc 213-247; `sql::channel_fields`,
/// constants.h 38-41).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Channel {
    /// `channels.id`.
    pub id: i32,
    /// `channels.name`.
    pub name: String,
    /// `channels.flags` ([`channel_flags`]).
    pub flags: u32,
    /// `channels.mass_deop_pro`.
    pub mass_deop_pro: i32,
    /// `channels.flood_pro`.
    pub flood_pro: i32,
    /// `channels.url`.
    pub url: String,
    /// `channels.description`.
    pub description: String,
    /// `channels.comment`.
    pub comment: String,
    /// `channels.keywords`.
    pub keywords: String,
    /// `channels.registered_ts`: 0 (or NULL) for a purged or unregistered channel.
    pub registered_ts: i64,
    /// `channels.channel_ts`.
    pub channel_ts: i64,
    /// `channels.channel_mode`.
    pub channel_mode: String,
    /// `channels.userflags`.
    pub userflags: i32,
    /// `channels.last_updated`.
    pub last_updated: i64,
    /// `channels.limit_offset`.
    pub limit_offset: i32,
    /// `channels.limit_period`.
    pub limit_period: i64,
    /// `channels.limit_grace`.
    pub limit_grace: i32,
    /// `channels.limit_max`.
    pub limit_max: i32,
    /// `channels.max_bans`.
    pub max_bans: i32,
    /// `channels.no_take`.
    pub no_take: i32,
    /// `channels.welcome`.
    pub welcome: String,
    /// `channels.limit_joinmax`.
    pub limit_joinmax: i32,
    /// `channels.limit_joinsecs`.
    pub limit_joinsecs: i32,
    /// `channels.limit_joinperiod`.
    pub limit_joinperiod: i32,
    /// `channels.limit_joinmode`.
    pub limit_joinmode: String,
    /// `flood_pro` unpacked (`setAllFlood`, called at the end of `setAllMembers`, sqlChannel.cc 246).
    pub flood: FloodPeriods,
}

impl Channel {
    /// The columns read, in order (`sql::channel_fields`).
    pub const COLUMNS: &'static [&'static str] = &[
        "id",
        "name",
        "flags",
        "mass_deop_pro",
        "flood_pro",
        "url",
        "description",
        "comment",
        "keywords",
        "registered_ts",
        "channel_ts",
        "channel_mode",
        "userflags",
        "last_updated",
        "limit_offset",
        "limit_period",
        "limit_grace",
        "limit_max",
        "max_bans",
        "no_take",
        "welcome",
        "limit_joinmax",
        "limit_joinsecs",
        "limit_joinperiod",
        "limit_joinmode",
    ];

    /// The record of a row of [`Self::COLUMNS`].
    pub fn from_values(v: &Values) -> Channel {
        let flood_pro = int(v, 4);
        Channel {
            id: int(v, 0),
            name: text(v, 1),
            flags: flags(v, 2),
            mass_deop_pro: int(v, 3),
            flood_pro,
            url: text(v, 5),
            description: text(v, 6),
            comment: text(v, 7),
            keywords: text(v, 8),
            registered_ts: time(v, 9),
            channel_ts: time(v, 10),
            channel_mode: text(v, 11),
            userflags: int(v, 12),
            last_updated: time(v, 13),
            limit_offset: int(v, 14),
            limit_period: time(v, 15),
            limit_grace: int(v, 16),
            limit_max: int(v, 17),
            max_bans: int(v, 18),
            no_take: int(v, 19),
            welcome: text(v, 20),
            limit_joinmax: int(v, 21),
            limit_joinsecs: int(v, 22),
            limit_joinperiod: int(v, 23),
            limit_joinmode: text(v, 24),
            flood: FloodPeriods::unpack(flood_pro),
        }
    }

    /// Whether flag `f` is set.
    pub fn has(&self, f: u32) -> bool {
        self.flags & f != 0
    }

    /// Whether the channel is registered (`registered_ts <> 0`, cservice.cc 6380): only these are held.
    pub fn registered(&self) -> bool {
        self.registered_ts != 0
    }
}

/// `sqlChannel::FloodProLevel` (sqlChannel.h 167-172).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FloodProLevel {
    /// `FLOODPRO_NONE`.
    None,
    /// `FLOODPRO_KICK`, the constructor's default (sqlChannel.cc 106-107).
    #[default]
    Kick,
    /// `FLOODPRO_BAN`.
    Ban,
    /// `FLOODPRO_GLINE`.
    Gline,
}

/// What GNUWorld keeps on an `sqlChannel` besides its row (sqlChannel.h 440-530), kept across reloads. The flood
/// counters per mask (`chanFloodMap`) land with channel flood protection (phase 9).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelRuntime {
    /// Whether X is in the channel (`inChan`).
    pub in_chan: bool,
    /// When X last set the topic (`last_topic`).
    pub last_topic: i64,
    /// When the record was last used (`last_used`).
    pub last_used: i64,
    /// The floating limit's last check (`last_limit_check`).
    pub last_limit_check: i64,
    /// The last flood measure (`last_flood`).
    pub last_flood: i64,
    /// The flood protection level in force (`floodlevel`).
    pub floodpro_level: FloodProLevel,
    /// The level set by hand (`man_floodlevel`).
    pub manual_floodpro_level: FloodProLevel,
    /// The join limit's session start (`limit_joinlast`).
    pub limit_joinlast: i64,
    /// When the join limit's modes are lifted (`limit_jointimerexpire`).
    pub limit_jointimerexpire: i64,
    /// Unidented joins in the session (`limit_joincount`).
    pub limit_joincount: u32,
    /// The modes set when the join limit last fired (`limit_joinmodeset`).
    pub limit_joinmodeset: String,
    /// The lift timer (`limit_jointimerID`).
    pub limit_jointimer: Option<u64>,
    /// Whether the join limit is in force (`limit_joinactive`).
    pub limit_joinactive: bool,
    /// Admins' forced access: user id to (level, user name) (`forceMap`).
    pub force: BTreeMap<i32, (u16, String)>,
}

/// A `levels` row as `sqlLevel::setAllMembers` reads it (sqlLevel.cc 90-105; `sql::level_fields`, constants.h
/// 46-48).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Level {
    /// `levels.channel_id`.
    pub channel_id: i32,
    /// `levels.user_id`.
    pub user_id: i32,
    /// `levels.access`.
    pub access: i32,
    /// `levels.flags` ([`level_flags`]).
    pub flags: u32,
    /// `levels.suspend_expires`.
    pub suspend_expires: i64,
    /// `levels.suspend_level`.
    pub suspend_level: i32,
    /// `levels.suspend_by`.
    pub suspend_by: String,
    /// `levels.added`.
    pub added: i64,
    /// `levels.added_by`.
    pub added_by: String,
    /// `levels.last_modif`.
    pub last_modif: i64,
    /// `levels.last_modif_by`.
    pub last_modif_by: String,
    /// `levels.last_updated`.
    pub last_updated: i64,
    /// `levels.suspend_reason`.
    pub suspend_reason: String,
}

impl Level {
    /// The columns read, in order (`sql::level_fields`; PostgreSQL folds GNUWorld's `last_Modif` and the like).
    pub const COLUMNS: &'static [&'static str] = &[
        "channel_id",
        "user_id",
        "access",
        "flags",
        "suspend_expires",
        "suspend_level",
        "suspend_by",
        "added",
        "added_by",
        "last_modif",
        "last_modif_by",
        "last_updated",
        "suspend_reason",
    ];

    /// The record of a row of [`Self::COLUMNS`].
    pub fn from_values(v: &Values) -> Level {
        Level {
            channel_id: int(v, 0),
            user_id: int(v, 1),
            access: int(v, 2),
            flags: flags(v, 3),
            suspend_expires: time(v, 4),
            suspend_level: int(v, 5),
            suspend_by: text(v, 6),
            added: time(v, 7),
            added_by: text(v, 8),
            last_modif: time(v, 9),
            last_modif_by: text(v, 10),
            last_updated: time(v, 11),
            suspend_reason: text(v, 12),
        }
    }

    /// Whether flag `f` is set.
    pub fn has(&self, f: u32) -> bool {
        self.flags & f != 0
    }
}

/// What GNUWorld keeps on an `sqlLevel` besides its row, kept across reloads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LevelRuntime {
    /// FORCE's access (`forced_access`).
    pub forced_access: u16,
    /// When the record was last used (`last_used`).
    pub last_used: i64,
}

/// A `bans` row as `sqlBan::setAllMembers` reads it (sqlBan.cc 51-63; `sql::ban_fields`, constants.h 49-50).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ban {
    /// `bans.id`.
    pub id: i32,
    /// `bans.channel_id`.
    pub channel_id: i32,
    /// `bans.banmask`.
    pub banmask: String,
    /// `bans.set_by`.
    pub set_by: String,
    /// `bans.set_ts`.
    pub set_ts: i64,
    /// `bans.level`.
    pub level: i32,
    /// `bans.expires`.
    pub expires: i64,
    /// `bans.reason`.
    pub reason: String,
    /// `bans.last_updated`.
    pub last_updated: i64,
}

impl Ban {
    /// The columns read, in order (`sql::ban_fields`).
    pub const COLUMNS: &'static [&'static str] = &[
        "id",
        "channel_id",
        "banmask",
        "set_by",
        "set_ts",
        "level",
        "expires",
        "reason",
        "last_updated",
    ];

    /// The record of a row of [`Self::COLUMNS`].
    pub fn from_values(v: &Values) -> Ban {
        Ban {
            id: int(v, 0),
            channel_id: int(v, 1),
            banmask: text(v, 2),
            set_by: text(v, 3),
            set_ts: time(v, 4),
            level: int(v, 5),
            expires: time(v, 6),
            reason: text(v, 7),
            last_updated: time(v, 8),
        }
    }
}

/// A `users_fingerprints` row as `preloadFingerprintCache` reads it (cservice.cc 6517-6527).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fingerprint {
    /// `users_fingerprints.fingerprint`.
    pub fingerprint: String,
    /// `users_fingerprints.user_id` (GNUWorld's `std::stoul`).
    pub user_id: i32,
}

impl Fingerprint {
    /// The columns read, in order.
    pub const COLUMNS: &'static [&'static str] = &["fingerprint", "user_id"];

    /// The record of a row of [`Self::COLUMNS`].
    pub fn from_values(v: &Values) -> Fingerprint {
        Fingerprint {
            fingerprint: text(v, 0),
            user_id: int(v, 1),
        }
    }
}

/// An `ip_restrict` row, every column (doc/cservice.sql 800-811; GNUWorld queries it per login, cservice.cc
/// 1737-1790).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IpRestrict {
    /// `ip_restrict.id`.
    pub id: i32,
    /// `ip_restrict.user_id`.
    pub user_id: i32,
    /// `ip_restrict.added`.
    pub added: i64,
    /// `ip_restrict.added_by` (a user id).
    pub added_by: i32,
    /// `ip_restrict.type`.
    pub kind: i32,
    /// `ip_restrict.value`, an `inet` as PostgreSQL writes it (`1.2.3.4`, `10.0.0.0/8`).
    pub value: String,
    /// `ip_restrict.last_updated`.
    pub last_updated: i64,
    /// `ip_restrict.last_used`.
    pub last_used: i64,
    /// `ip_restrict.expiry`.
    pub expiry: i64,
    /// `ip_restrict.description`.
    pub description: String,
}

impl IpRestrict {
    /// The columns read, in order.
    pub const COLUMNS: &'static [&'static str] = &[
        "id",
        "user_id",
        "added",
        "added_by",
        "type",
        "value",
        "last_updated",
        "last_used",
        "expiry",
        "description",
    ];

    /// The record of a row of [`Self::COLUMNS`].
    pub fn from_values(v: &Values) -> IpRestrict {
        IpRestrict {
            id: int(v, 0),
            user_id: int(v, 1),
            added: time(v, 2),
            added_by: int(v, 3),
            kind: int(v, 4),
            value: text(v, 5),
            last_updated: time(v, 6),
            last_used: time(v, 7),
            expiry: time(v, 8),
            description: text(v, 9),
        }
    }
}

/// A `noreg` row, every column (doc/cservice.sql 595-612; GNUWorld queries it, cservice.cc 3260, 3345).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoReg {
    /// `noreg.id`.
    pub id: i32,
    /// `noreg.user_name`.
    pub user_name: String,
    /// `noreg.email`.
    pub email: String,
    /// `noreg.channel_name`.
    pub channel_name: String,
    /// `noreg.type`.
    pub kind: i32,
    /// `noreg.never_reg`.
    pub never_reg: i32,
    /// `noreg.for_review`.
    pub for_review: i32,
    /// `noreg.expire_time`.
    pub expire_time: i64,
    /// `noreg.created_ts`.
    pub created_ts: i64,
    /// `noreg.set_by`.
    pub set_by: String,
    /// `noreg.reason`.
    pub reason: String,
}

impl NoReg {
    /// The columns read, in order.
    pub const COLUMNS: &'static [&'static str] = &[
        "id",
        "user_name",
        "email",
        "channel_name",
        "type",
        "never_reg",
        "for_review",
        "expire_time",
        "created_ts",
        "set_by",
        "reason",
    ];

    /// The record of a row of [`Self::COLUMNS`].
    pub fn from_values(v: &Values) -> NoReg {
        NoReg {
            id: int(v, 0),
            user_name: text(v, 1),
            email: text(v, 2),
            channel_name: text(v, 3),
            kind: int(v, 4),
            never_reg: int(v, 5),
            for_review: int(v, 6),
            expire_time: time(v, 7),
            created_ts: time(v, 8),
            set_by: text(v, 9),
            reason: text(v, 10),
        }
    }
}

/// A `whitelist` row, every column (doc/cservice.sql 834-840).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Whitelist {
    /// `whitelist.id`.
    pub id: i32,
    /// `whitelist.ip`, an `inet` as PostgreSQL writes it.
    pub ip: String,
    /// `whitelist.addedby`.
    pub added_by: String,
    /// `whitelist.addedon`.
    pub added_on: i64,
    /// `whitelist.expiresat`.
    pub expires_at: i64,
    /// `whitelist.reason`.
    pub reason: String,
}

impl Whitelist {
    /// The columns read, in order.
    pub const COLUMNS: &'static [&'static str] =
        &["id", "ip", "addedby", "addedon", "expiresat", "reason"];

    /// The record of a row of [`Self::COLUMNS`].
    pub fn from_values(v: &Values) -> Whitelist {
        Whitelist {
            id: int(v, 0),
            ip: text(v, 1),
            added_by: text(v, 2),
            added_on: time(v, 3),
            expires_at: time(v, 4),
            reason: text(v, 5),
        }
    }
}

/// A `glines` row as `loadGlines` reads it (cservice.cc 8963-8989; doc/cservice.sql 824-832).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gline {
    /// `glines.id` (GNUWorld keeps it as text, `setId`).
    pub id: i32,
    /// `glines.host`.
    pub host: String,
    /// `glines.addedby`.
    pub added_by: String,
    /// `glines.addedon`.
    pub added_on: i64,
    /// `glines.expiresat`.
    pub expires_at: i64,
    /// `glines.lastupdated`.
    pub last_updated: i64,
    /// `glines.reason`.
    pub reason: String,
}

impl Gline {
    /// The columns read, in order.
    pub const COLUMNS: &'static [&'static str] = &[
        "id",
        "host",
        "addedby",
        "addedon",
        "expiresat",
        "lastupdated",
        "reason",
    ];

    /// The record of a row of [`Self::COLUMNS`].
    pub fn from_values(v: &Values) -> Gline {
        Gline {
            id: int(v, 0),
            host: text(v, 1),
            added_by: text(v, 2),
            added_on: time(v, 3),
            expires_at: time(v, 4),
            last_updated: time(v, 5),
            reason: text(v, 6),
        }
    }
}
