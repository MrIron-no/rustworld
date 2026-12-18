//! The typed records of the tables in schema `ccontrol`, and the patch types that describe changes to them.

use rustworld_util::ip::Cidr;

use super::{Result, StoreError};

/// An IRC operator known to the service (`ccontrol.opers`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Oper {
    /// The row id, which [`OperRight`] rows refer to.
    pub id: i32,
    /// The services account, lowercase.
    pub account: String,
    /// The account's ID (ircu2's `acc_id`) the oper is bound to; `None` until their first command binds it. Only a
    /// client whose account has this ID is this oper ([`Snapshot::identify`](super::Snapshot::identify)).
    pub account_id: Option<i64>,
    /// 1 UHS, 2 OPER, 3 ADMIN, 4 SMT, 5 CODER.
    pub level: i16,
    /// The server the oper belongs to, if any.
    pub server: Option<String>,
    /// Whether the commands that need an IRC operator need one for this oper; without it they work from any client.
    pub need_op: bool,
    /// Whether the oper is made an IRC operator when one of its clients is recognised (see `auto_op`).
    pub auto_op: bool,
    /// GNUWorld's getLogs flag: kept and shown, but logs go to the log channels whatever its value.
    pub get_logs: bool,
    /// Whether replies go by NOTICE (`true`) or PRIVMSG.
    pub use_notice: bool,
    /// A contact address, shown only.
    pub email: Option<String>,
    /// End of the suspension (unix ms); `None` when not suspended. A past value no longer counts as suspended.
    pub suspended_until: Option<i64>,
    /// The level an oper needs to lift the suspension, when it was set with one.
    pub suspend_level: Option<i16>,
    /// The account that set the suspension.
    pub suspended_by: Option<String>,
    /// Why the oper was suspended.
    pub suspend_reason: Option<String>,
    /// When the oper was added (unix ms).
    pub created_at: i64,
    /// When the row last changed (unix ms).
    pub updated_at: i64,
    /// The account that last changed the row.
    pub updated_by: Option<String>,
}

/// A new oper for [`Store::add_oper`](super::Store::add_oper); the flags take their column defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOper {
    /// The services account; stored lowercase.
    pub account: String,
    /// The account's ID to bind the oper to (ADDUSER takes it from a client logged in to the account); `None`: the
    /// oper's first command binds it.
    pub account_id: Option<i64>,
    /// 1 UHS to 5 CODER, as in [`Oper::level`].
    pub level: i16,
    /// The server the oper belongs to, if any.
    pub server: Option<String>,
    /// A contact address, shown only.
    pub email: Option<String>,
    /// Who added the oper, recorded as `updated_by`.
    pub created_by: Option<String>,
    /// When (unix ms), recorded as `created_at` and `updated_at`.
    pub at: i64,
}

/// A suspension, as SUSPEND sets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suspension {
    /// End of the suspension (unix ms).
    pub until: i64,
    /// The level an oper needs to lift the suspension, if any.
    pub level: Option<i16>,
    /// The account that set the suspension.
    pub by: String,
    /// Why the oper was suspended.
    pub reason: String,
}

/// Changes to an oper for [`Store::update_oper`](super::Store::update_oper): `None` leaves a field as it is. For the
/// optional columns `Some(None)` clears the value; `suspension: Some(None)` lifts a suspension.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OperPatch {
    /// See [`Oper::level`].
    pub level: Option<i16>,
    /// See [`Oper::server`].
    pub server: Option<Option<String>>,
    /// See [`Oper::need_op`].
    pub need_op: Option<bool>,
    /// See [`Oper::auto_op`].
    pub auto_op: Option<bool>,
    /// See [`Oper::get_logs`].
    pub get_logs: Option<bool>,
    /// See [`Oper::use_notice`].
    pub use_notice: Option<bool>,
    /// See [`Oper::email`].
    pub email: Option<Option<String>>,
    /// Sets or lifts the four suspension columns together.
    pub suspension: Option<Option<Suspension>>,
}

/// A per-oper override of one command right (`ccontrol.oper_rights`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct OperRight {
    /// The [`Oper::id`] the override belongs to.
    pub oper_id: i32,
    /// The canonical command name, uppercase.
    pub command: String,
    /// Whether the right is granted or withheld, whatever the oper's level.
    pub granted: bool,
}

/// Per-command overrides (`ccontrol.commands`); `None` keeps the built-in default.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct CommandSetting {
    /// The canonical command name, uppercase.
    pub name: String,
    /// Another name the command answers to, uppercase.
    pub alias: Option<String>,
    /// Whether the command is disabled; it then answers as unknown.
    pub disabled: bool,
    /// Whether the sender must be an IRC operator (unless the oper's own `need_op` flag is off).
    pub need_op: Option<bool>,
    /// Whether uses of the command are left out of the msgchan log and the audit log.
    pub no_log: Option<bool>,
    /// The lowest level an oper may be granted the command at (1 UHS to 5 CODER).
    pub min_level: Option<i16>,
}

impl CommandSetting {
    /// A command with no overrides.
    pub(super) fn new(name: String) -> Self {
        CommandSetting {
            name,
            alias: None,
            disabled: false,
            need_op: None,
            no_log: None,
            min_level: None,
        }
    }
}

/// Changes to a command for [`Store::set_command_setting`](super::Store::set_command_setting): `None` leaves a field as
/// it is, `Some(None)` returns an optional field to the built-in default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandPatch {
    /// See [`CommandSetting::alias`].
    pub alias: Option<Option<String>>,
    /// See [`CommandSetting::disabled`].
    pub disabled: Option<bool>,
    /// See [`CommandSetting::need_op`].
    pub need_op: Option<Option<bool>>,
    /// See [`CommandSetting::no_log`].
    pub no_log: Option<Option<bool>>,
    /// See [`CommandSetting::min_level`].
    pub min_level: Option<Option<i16>>,
}

/// A G-line set through the service (`ccontrol.glines`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct GlineRecord {
    /// The row id.
    pub id: i64,
    /// The G-line mask (`user@host`, `$R<realname>` or `#channel`), unique.
    pub mask: String,
    /// The reason as sent (with its `[<users>] ` prefix), or as the network reported it.
    pub reason: String,
    /// Who set it: the setter's `nick!ident@host`, or the setter the network reported.
    pub set_by: String,
    /// When it was set (unix ms).
    pub set_at: i64,
    /// When it lapses (unix ms); `None` for a permanent channel G-line.
    pub expires_at: Option<i64>,
    /// The id opers refer to the G-line by (`U<secs>-<seq>`); empty for a G-line copied from the network.
    pub tracking_id: String,
    /// When the row last changed (unix ms).
    pub updated_at: i64,
}

/// A G-line to store with [`Store::upsert_gline`](super::Store::upsert_gline): [`GlineRecord`] without the generated id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewGline {
    /// See [`GlineRecord::mask`].
    pub mask: String,
    /// See [`GlineRecord::reason`].
    pub reason: String,
    /// See [`GlineRecord::set_by`].
    pub set_by: String,
    /// See [`GlineRecord::set_at`].
    pub set_at: i64,
    /// See [`GlineRecord::expires_at`].
    pub expires_at: Option<i64>,
    /// See [`GlineRecord::tracking_id`].
    pub tracking_id: String,
    /// See [`GlineRecord::updated_at`].
    pub updated_at: i64,
}

/// A server expected on the network (`ccontrol.servers`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TrackedServer {
    /// The server name, ASCII-lowercase.
    pub name: String,
    /// Whether a split of the server is reported to the msgchan.
    pub report_missing: bool,
    /// When the server was last seen linking (unix ms).
    pub last_linked: Option<i64>,
    /// When the server was last seen splitting (unix ms).
    pub last_split: Option<i64>,
    /// When the server was added (unix ms).
    pub added_at: i64,
}

/// A connection-limit group (`ccontrol.limit_groups`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct LimitGroup {
    /// The row id, which [`Netblock::group_id`] refers to.
    pub id: i32,
    /// The group name, unique.
    pub name: String,
    /// A contact address, shown only.
    pub email: Option<String>,
    /// The prefix length IPv4 clients are counted by.
    pub clone_cidr_v4: i16,
    /// The prefix length IPv6 clients are counted by.
    pub clone_cidr_v6: i16,
    /// The most connections allowed per counting block; more than 0.
    pub max_clones: i32,
    /// The most connections with one ident allowed per counting block; more than 0.
    pub max_ident: i32,
    /// Whether the group's limit applies even when a narrower netblock of another group matches.
    pub force_count: bool,
    /// Whether unidented clients of the group are reported (never refused or G-lined).
    pub gline_unidented: bool,
    /// Whether the group's limits apply at all.
    pub active: bool,
    /// Whether excesses are only reported: no refusal and no automatic G-line.
    pub no_gline: bool,
    /// Whether all the group's netblocks are counted together instead of per counting prefix.
    pub is_group: bool,
    /// The account that added the group.
    pub added_by: Option<String>,
    /// When the group was added (unix ms).
    pub added_at: Option<i64>,
    /// The account that last changed the group.
    pub modified_by: Option<String>,
    /// When the group last changed (unix ms).
    pub modified_at: Option<i64>,
}

/// A limit group to create with [`Store::add_limit_group`](super::Store::add_limit_group).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewLimitGroup {
    /// See [`LimitGroup::name`].
    pub name: String,
    /// See [`LimitGroup::email`].
    pub email: Option<String>,
    /// See [`LimitGroup::clone_cidr_v4`].
    pub clone_cidr_v4: i16,
    /// See [`LimitGroup::clone_cidr_v6`].
    pub clone_cidr_v6: i16,
    /// See [`LimitGroup::max_clones`].
    pub max_clones: i32,
    /// See [`LimitGroup::max_ident`].
    pub max_ident: i32,
    /// See [`LimitGroup::force_count`].
    pub force_count: bool,
    /// See [`LimitGroup::gline_unidented`].
    pub gline_unidented: bool,
    /// See [`LimitGroup::active`].
    pub active: bool,
    /// See [`LimitGroup::no_gline`].
    pub no_gline: bool,
    /// See [`LimitGroup::is_group`].
    pub is_group: bool,
    /// See [`LimitGroup::added_by`].
    pub added_by: Option<String>,
    /// See [`LimitGroup::added_at`].
    pub added_at: Option<i64>,
}

impl NewLimitGroup {
    /// A group with the column defaults: counted per IPv4 /32 and IPv6 /64, active, no flags.
    pub fn new(name: &str, max_clones: i32, max_ident: i32) -> Self {
        NewLimitGroup {
            name: name.to_owned(),
            email: None,
            clone_cidr_v4: 32,
            clone_cidr_v6: 64,
            max_clones,
            max_ident,
            force_count: false,
            gline_unidented: false,
            active: true,
            no_gline: false,
            is_group: false,
            added_by: None,
            added_at: None,
        }
    }
}

/// A netblock of a limit group (`ccontrol.limit_netblocks`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Netblock {
    /// The block, unique across all groups.
    pub cidr: Cidr,
    /// The [`LimitGroup::id`] the block belongs to.
    pub group_id: i32,
    /// The account that added the block.
    pub added_by: Option<String>,
    /// When the block was added (unix ms).
    pub added_at: Option<i64>,
}

/// A netblock as read from the database, the block as text.
#[derive(sqlx::FromRow)]
pub(super) struct NetblockRow {
    cidr: String,
    group_id: i32,
    added_by: Option<String>,
    added_at: Option<i64>,
}

impl TryFrom<NetblockRow> for Netblock {
    type Error = StoreError;

    fn try_from(r: NetblockRow) -> Result<Self> {
        let cidr = Cidr::parse(&r.cidr)
            .map_err(|e| StoreError::Invalid(format!("netblock {}: {e}", r.cidr)))?;
        Ok(Netblock {
            cidr,
            group_id: r.group_id,
            added_by: r.added_by,
            added_at: r.added_at,
        })
    }
}

/// A channel where the mode commands are refused (`ccontrol.nomode_channels`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct NomodeChannel {
    /// The channel name, casefolded.
    pub name: String,
    /// Why the channel was added, shown when a mode command is refused.
    pub reason: String,
    /// The account that added the channel.
    pub added_by: String,
    /// When the channel was added (unix ms).
    pub added_at: Option<i64>,
}

/// The highest user count seen (`ccontrol.max_users`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct MaxUsers {
    /// The user count.
    pub count: i32,
    /// When it was seen (unix ms).
    pub at: i64,
}
