//! What [`super::Cache::apply`] reports.

use rustworld_mesh::SessionId;

use super::Table;

/// What happened to a row of a table without changes of its own kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowChange {
    /// New.
    Added,
    /// Replaced by a different row.
    Changed,
    /// Gone.
    Removed,
}

/// Where a batch of changes comes from. The initial load reports every row as new (`UserAdded`,
/// `ChannelRegistered`, `LevelAdded` and so on), as does a reconcile for each row it finds that the cache lacked; later
/// phases that act on the network tell the load's apart by this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The full load at the start: the cache was empty.
    InitialLoad,
    /// The reload of notified rows.
    Notify,
    /// A reconcile.
    Reconcile,
    /// X's own write read back ([`crate::writes`], specs/cservice-deviations.md V1): acted on as a notified batch,
    /// less the web's auto-topic (T4), since the command that wrote sets its own.
    Own,
}

/// A change to the cache. The changes come in batches with their [`Origin`]: the initial load and the reconciles
/// produce `…Added` and `ChannelRegistered` changes too, for every row that was not held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheChange {
    /// A user is new.
    UserAdded {
        /// `users.id`.
        id: i32,
    },
    /// A user's row changed.
    UserChanged {
        /// `users.id`.
        id: i32,
        /// `users.user_name` before (the same as now unless the user was renamed).
        old_name: String,
        /// `users.flags` before.
        flags_before: u32,
        /// `users.flags` now.
        flags_after: u32,
    },
    /// A user is gone, with its levels; its sessions are no longer bound to it.
    UserRemoved {
        /// `users.id`.
        id: i32,
        /// Its name.
        user_name: String,
        /// The sessions that were bound to it.
        sessions: Vec<SessionId>,
    },
    /// A channel is newly held: registered, or in the cache for the first time.
    ChannelRegistered {
        /// `channels.id`.
        id: i32,
    },
    /// A held channel's row changed, with what the auto-topic reads of the row before (T4).
    ChannelChanged {
        /// `channels.id`.
        id: i32,
        /// `channels.description` before.
        description_before: String,
        /// `channels.url` before.
        url_before: String,
        /// `channels.flags` before.
        flags_before: u32,
    },
    /// A held channel is gone, or its `registered_ts` is 0: purged, with its levels and bans.
    ChannelPurged {
        /// `channels.id`.
        id: i32,
        /// Its name.
        name: String,
        /// Whether X was in it (`in_chan`), so must leave it.
        in_chan: bool,
    },
    /// A level is new.
    LevelAdded {
        /// `levels.channel_id`.
        channel_id: i32,
        /// `levels.user_id`.
        user_id: i32,
    },
    /// A level's row changed.
    LevelChanged {
        /// `levels.channel_id`.
        channel_id: i32,
        /// `levels.user_id`.
        user_id: i32,
    },
    /// A level is gone.
    LevelRemoved {
        /// `levels.channel_id`.
        channel_id: i32,
        /// `levels.user_id`.
        user_id: i32,
    },
    /// A ban is new.
    BanAdded {
        /// `bans.channel_id`.
        channel_id: i32,
        /// `bans.id`.
        id: i32,
    },
    /// A ban's row changed.
    BanChanged {
        /// `bans.channel_id`.
        channel_id: i32,
        /// `bans.id`.
        id: i32,
    },
    /// A ban is gone.
    BanRemoved {
        /// `bans.channel_id`.
        channel_id: i32,
        /// `bans.id`.
        id: i32,
        /// Its mask.
        banmask: String,
    },
    /// A fingerprint row.
    Fingerprint {
        /// The fingerprint.
        fingerprint: String,
        /// Its user (the old one for a removal).
        user_id: i32,
        /// What happened.
        change: RowChange,
    },
    /// An IP restriction row.
    IpRestrict {
        /// `ip_restrict.user_id`.
        user_id: i32,
        /// `ip_restrict.id`.
        id: i32,
        /// What happened.
        change: RowChange,
    },
    /// A noreg row.
    NoReg {
        /// `noreg.id`.
        id: i32,
        /// What happened.
        change: RowChange,
    },
    /// A whitelist row.
    Whitelist {
        /// `whitelist.id`.
        id: i32,
        /// What happened.
        change: RowChange,
    },
    /// A G-line row.
    Gline {
        /// `glines.id`.
        id: i32,
        /// What happened.
        change: RowChange,
    },
    /// Two rows of `table` have the same name key: `kept` (the lower id) holds it, `other` is reachable by id only. A
    /// warning, not a change of rows.
    NameClash {
        /// The table.
        table: Table,
        /// The name.
        name: String,
        /// The id under the name.
        kept: i32,
        /// The other id.
        other: i32,
    },
}
