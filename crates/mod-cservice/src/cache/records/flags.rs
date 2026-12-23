//! The flag constants of GNUWorld's records, with GNUWorld's names and values.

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
