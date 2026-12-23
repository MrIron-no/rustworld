//! The records of `ip_restrict`, `noreg`, `whitelist` and `glines`.

use super::{Values, int, text, time};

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
