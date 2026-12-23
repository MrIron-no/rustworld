//! Network events, delivery envelope and subscription filter.
//!
//! [`NetEvent`] is everything a module can be told. Most variants describe a change to the network and are derived from
//! the network's live state (see [`crate::derive`]); the rest are directed at one module (a message to its pseudo-user,
//! a timer, a database notification, an action outcome) or signal the link (`Ready`, `LinkLost`, `Resync`). Each event
//! reaches a module wrapped in a [`Delivery`] with the state snapshot it was derived from. A module's [`Subscription`]
//! selects which [`EventKind`]s it receives.

use std::any::Any;
use std::sync::Arc;

use rustworld_mesh::{ActionId, InboundMessage, Outcome, QueryId, SessionId, State};
use serde::{Deserialize, Serialize};

use crate::check::RegCheck;
use crate::ctx::PacedId;
use crate::query::{GlineInfo, JupeInfo};
use crate::temp_pseudo::TempId;

mod classify;
mod impls;
mod subscription;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

pub use subscription::Subscription;

/// An event delivered to modules. State events are notifications derived from the live state as it changes; when the
/// mesh corrects that state (a reorder), the corrected state is swapped in silently, so the snapshot, not the event
/// history, is the truth (see [`crate::derive`]).
///
/// `Custom` carries an opaque `Arc<dyn Any>` payload, so `PartialEq` and `Debug` are implemented by hand: `Custom`
/// compares by `from`, `topic` and `Arc::ptr_eq` of the payload, and prints the payload as `..`.
#[derive(Clone)]
pub enum NetEvent {
    /// First state after link. A mesh snapshot is always delivered as `Resync`, then `Ready`.
    ///
    /// After a recovery `Resync` (the module fell behind; see [`crate::host`]), the module is re-sent the latest link
    /// signal (`Ready` or `LinkLost`) it missed, right after that `Resync`.
    Ready,
    /// Snapshot start or fallback; rebuild caches from the snapshot. Also: a module that falls behind receives
    /// `Resync` with the current snapshot (after its inbox overflowed and a delta, signal or `Resync` was lost; see
    /// [`crate::host`]), followed by the latest `Ready` or `LinkLost` it missed; the deltas delivered after it apply
    /// on top of that snapshot.
    Resync,
    /// The mesh link was lost.
    LinkLost {
        /// Why.
        reason: String,
    },
    /// A user connected.
    UserConnected {
        /// The user.
        session: SessionId,
        /// Its nick.
        nick: String,
        /// A new connection or a user brought by a burst, a heal or a correction (see [`ConnectKind`]).
        kind: ConnectKind,
    },
    /// A user quit.
    UserQuit {
        /// The user.
        session: SessionId,
        /// Its last nick.
        nick: String,
        /// Reason from hints, else `"Quit"`.
        reason: String,
        /// Whether the user really quit: `true` when a quit hint (a `QUIT`, or a held session's deadline passing)
        /// named the removal and `reason` is its reason; `false` for a removal no quit accounts for (a netsplit or
        /// merge, a kill the guard rejected), where `reason` is the default `"Quit"`. GNUWorld posts `EVT_QUIT` only
        /// for a real `QUIT` (`msg_Q`), never for the users of a split server.
        hinted: bool,
    },
    /// A user was killed.
    UserKilled {
        /// The user.
        session: SessionId,
        /// Its last nick.
        nick: String,
        /// Who killed it, when known.
        by: Option<String>,
        /// Kill reason.
        reason: String,
    },
    /// A user changed nick.
    NickChange {
        /// The user.
        session: SessionId,
        /// Old nick.
        old: String,
        /// New nick.
        new: String,
    },
    /// A user's account changed.
    AccountChange {
        /// The user.
        session: SessionId,
        /// New account.
        account: Option<String>,
    },
    /// A user's modes changed.
    UserModeChange {
        /// The user.
        session: SessionId,
        /// Letters set (no sign).
        added: String,
        /// Letters cleared (no sign).
        removed: String,
    },
    /// A user became or stopped being an operator.
    OperChange {
        /// The user.
        session: SessionId,
        /// Whether it is an operator now.
        oper: bool,
    },
    /// A user's Hydra session appeared or disappeared.
    ///
    /// This event **toggles** the user's Hydra flag ([`crate::view::ViewUser::hydra`]): it carries no new value and is
    /// emitted exactly once per presence flip (once for a newly connected user that has a Hydra session), never for a
    /// change of standbys only. Modules should read the current value from the delivery's snapshot
    /// (`snapshot.users[&session].hydra.is_some()`) rather than fold these toggles into a cache of their own.
    HydraChange {
        /// The user.
        session: SessionId,
    },
    /// A channel was created.
    ChannelCreated {
        /// Channel name.
        channel: String,
    },
    /// A channel was destroyed.
    ChannelDestroyed {
        /// Channel name.
        channel: String,
    },
    /// A user joined a channel.
    Join {
        /// Channel name.
        channel: String,
        /// The user.
        session: SessionId,
        /// How the membership arrived: a live join, a channel creation or a net burst (see [`JoinKind`]).
        kind: JoinKind,
    },
    /// A user left a channel.
    Part {
        /// Channel name.
        channel: String,
        /// The user.
        session: SessionId,
        /// Part reason.
        reason: String,
    },
    /// A user was kicked from a channel.
    Kick {
        /// Channel name.
        channel: String,
        /// The user kicked.
        target: SessionId,
        /// The kicker, when known.
        by: Option<SessionId>,
        /// Kick reason.
        reason: String,
    },
    /// A member's op/voice status changed.
    MemberStatus {
        /// Channel name.
        channel: String,
        /// The member.
        session: SessionId,
        /// Op now.
        op: bool,
        /// Voice now.
        voice: bool,
        /// The user whose mode change made it, when known: GNUWorld's `theChanUser` of `OnChannelModeO`. `None` for
        /// a server, a burst, a `CLEARMODE`, a TS takeover or an actor that fails the guard (see
        /// [`crate::derive`], "Member status actors").
        by: Option<SessionId>,
        /// Op before the change (`false` for a new member).
        was_op: bool,
        /// Voice before the change (`false` for a new member).
        was_voice: bool,
    },
    /// Channel modes changed; encoding in [`crate::view`] ("Channel mode encoding").
    ChannelModeChange {
        /// Channel name.
        channel: String,
        /// Letters set (no sign).
        added: String,
        /// Letters cleared (no sign).
        removed: String,
        /// Arguments of the parameterised letters in `added`, in their order.
        args: Vec<String>,
    },
    /// A ban was added.
    BanAdded {
        /// Channel name.
        channel: String,
        /// Ban mask.
        mask: String,
    },
    /// A ban was removed.
    BanRemoved {
        /// Channel name.
        channel: String,
        /// Ban mask.
        mask: String,
    },
    /// A channel topic changed.
    TopicChange {
        /// Channel name.
        channel: String,
        /// New topic text.
        topic: Option<String>,
        /// Setter, when known: the state's `Topic::set_by`; an empty setter (unknown) becomes `None`.
        by: Option<String>,
    },
    /// A G-line record was added (it may already be inactive).
    GlineAdded {
        /// G-line key (`Gline::key()`, the casefolded mask), as `GlineRemoved` carries it.
        mask: String,
        /// The record.
        info: GlineInfo,
    },
    /// A G-line record still in the state changed: it was deactivated or reactivated, or its reason, setter, expiry
    /// or lifetime changed (or the case of its mask). A removed G-line stays in the state, inactive, until its
    /// lifetime ends, so a removal shows up here as `active: false`; `GlineRemoved` follows when the record goes.
    GlineChanged {
        /// The record now. Its key is `casefold_rfc1459(&info.mask)`.
        info: GlineInfo,
    },
    /// A G-line record left the state (its lifetime ended, or it was dropped).
    GlineRemoved {
        /// G-line key.
        mask: String,
    },
    /// A jupe record was added (it may already be inactive).
    JupeAdded {
        /// Jupe key (`Jupe::key()`, the lowercased server name), as `JupeRemoved` carries it.
        mask: String,
        /// The record.
        info: JupeInfo,
    },
    /// A jupe record still in the state changed: it was deactivated or reactivated, or its reason, setter or expiry
    /// changed (or the case of its server name). An unjuped server's record stays in the state, inactive, until it
    /// expires, so an unjupe shows up here as `active: false`; `JupeRemoved` follows when the record goes.
    JupeChanged {
        /// The record now. Its key is `info.server.to_ascii_lowercase()`.
        info: JupeInfo,
    },
    /// A jupe record left the state.
    JupeRemoved {
        /// Jupe key.
        mask: String,
    },
    /// The network config changed.
    NetConfigChanged {
        /// New config version.
        version: u64,
    },
    /// A network member that was split from us is linked again: the state's side holds it once more.
    ///
    /// Link events are derived for the members of the new config. A member the old config did not have counts as
    /// linked there, so adding a member never yields `ServerLinked` (only a `ServerSplit` if it is outside the side).
    /// RustWorld's own member is always on the side it sees, so these never name it.
    ServerLinked {
        /// Member name.
        name: String,
    },
    /// A network member split from us: the state's side (after a partition) leaves it out.
    ServerSplit {
        /// Member name.
        name: String,
        /// Since when (wall milliseconds) it has been away, as the state records it.
        since_ms: Option<u64>,
    },
    /// An inbound message.
    Message(InboundMessage),
    /// A registration check to answer with [`crate::Ctx::answer_check`], parsed by the core. Delivered only to the
    /// first running module granted `query.answer`.
    RegCheck {
        /// The query to answer.
        query: QueryId,
        /// The client to vet.
        check: RegCheck,
    },
    /// The registration check of client `key` ended; needs no answer. Delivered like [`NetEvent::RegCheck`].
    RegCheckDone {
        /// The client's key, as in [`RegCheck::key`].
        key: u64,
        /// Whether the client was disconnected.
        disconnect: bool,
    },
    /// The outcome of an action a module submitted.
    ActionOutcome {
        /// The action.
        id: ActionId,
        /// Its outcome.
        outcome: Outcome,
    },
    /// A paced batch (`Ctx::submit_paced`) of this module ended: every action was sent, or it was cancelled. Goes
    /// only to the load that submitted the batch.
    PacedDone {
        /// The batch.
        id: PacedId,
        /// How many of its actions were sent (refused ones included: they were sent and got a `Refused` outcome).
        sent: usize,
        /// Whether `Ctx::cancel_paced` dropped the rest.
        cancelled: bool,
    },
    /// A temporary pseudo-user (`Ctx::send_as_temp`) of this module is done. Goes only to the load that asked, and
    /// not at all if that load was unloaded or reloaded meanwhile.
    TempDone {
        /// The call.
        id: TempId,
        /// `true` once its lines and quit were sent.
        ok: bool,
        /// Why not, when not `ok`: the introduce refusal reason (e.g. the nick is not allowed by the grant), a time-out,
        /// link loss or a hot upgrade.
        reason: Option<String>,
    },
    /// A user of this module's user pool (`Ctx::spawn_users`) landed, was refused or is gone, or the module's pool
    /// as a whole after it missed some of these ([`PoolEvent::Resync`]). Goes only to the module that owns the pool;
    /// `Landed`, `Refused` and `Gone` only when its subscription holds the matching kind ([`EventKind::PoolLanded`],
    /// [`EventKind::PoolRefused`], [`EventKind::PoolGone`]), `Resync` always.
    ///
    /// Pool events are never lost silently. One that does not fit the module's inbox, like a delta, makes the module
    /// stale: it gets no pool event while stale, and its recovery `NetEvent::Resync` (and pending signal) is followed
    /// by one [`PoolEvent::Resync`] that sums up what it missed, in a single inbox slot however large the pool.
    PoolUser(PoolEvent),
    /// A database LISTEN/NOTIFY notification.
    DbNotify {
        /// Pool name.
        pool: String,
        /// Notification channel.
        channel: String,
        /// Payload.
        payload: String,
    },
    /// A module timer fired.
    Timer {
        /// Timer id.
        id: u64,
    },
    /// One of the module's own log records, after [`crate::Ctx::subscribe_log`]. Lossy: see
    /// [`crate::Ctx::subscribe_log`].
    LogRecord {
        /// The record's target: `module::<instance>` or a target below it.
        target: String,
        /// The record's level.
        level: tracing::Level,
        /// The message followed by the other fields as ` key=value`, control characters replaced by spaces (IRC
        /// formatting codes kept).
        text: String,
    },
    /// A module-to-module event.
    Custom {
        /// Sending module instance.
        from: String,
        /// Topic.
        topic: String,
        /// Opaque payload.
        payload: Arc<dyn Any + Send + Sync>,
    },
    /// The module is being unloaded: `unload`, a reload (unload then load), or the process shutting down. A stopping
    /// module may still quit its pool users and send goodbye messages; whatever is left when its task ends (or after the
    /// shutdown grace) the core quits with `reason`.
    Shutdown {
        /// Why.
        reason: String,
    },
}

/// What happened to a user of a module's user pool. The `tag` is the module's own id for the user, as given in its
/// `UserSpec`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PoolEvent {
    /// The user is in the state: the module may act as `session`.
    Landed {
        /// The module's id for the user.
        tag: u64,
        /// The user's session.
        session: SessionId,
    },
    /// The user never landed: its introduce was refused or timed out. A nick refusal's reason contains "nick".
    Refused {
        /// The module's id for the user.
        tag: u64,
        /// Why.
        reason: String,
    },
    /// A landed user left the network.
    Gone {
        /// The user's session.
        session: SessionId,
        /// The module's id for the user.
        tag: u64,
        /// How it left.
        reason: GoneReason,
    },
    /// The module missed pool events (its inbox was full): its pool as the core holds it now. Follows the recovery
    /// `NetEvent::Resync` (and the pending `Ready` or `LinkLost`) of a module that fell behind.
    ///
    /// `landed` is complete: every landed user the module owns, and no other. A user the module believed landed and
    /// not in it is gone; one in it the module did not know of landed. `refused` lists the users refused in the
    /// events it missed, oldest first, with their reasons; a user still on its way is in neither and is reported as
    /// usual. A `Landed` or `Gone` already summed up here may follow it: apply both idempotently.
    Resync {
        /// Every landed user of the module: tag and session.
        landed: Vec<(u64, SessionId)>,
        /// The users refused in the missed events: tag and reason.
        refused: Vec<(u64, String)>,
    },
}

/// How a member arrived in a channel ([`NetEvent::Join`]), as GNUWorld's `JoinKind` (`include/events.h`) tells a
/// `JOIN` from a `CREATE` and a `BURST` line. RustWorld reads it from the ircu3 events that made the membership (see
/// [`crate::derive`], "Join kinds").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum JoinKind {
    /// A live join to a channel that existed (GNUWorld's `JoinKind::Join`): a mesh `ChannelJoin` or a P10 `JOIN`.
    Live,
    /// The join that created the channel (GNUWorld's `JoinKind::Create`): a P10 `CREATE`, or a mesh `ChannelJoin` or
    /// P10 `JOIN` to a channel that did not exist.
    Create,
    /// A membership that came with a net burst (GNUWorld's `JoinKind::Burst`): a P10 `BURST`, a service's burst join,
    /// a merge of a linking server, or any membership no join event accounts for.
    Burst,
}

/// How a user arrived on the network ([`NetEvent::UserConnected`]), as GNUWorld tells a client's `NICK` from a net
/// burst (`OnNick` and `isBursting()`). RustWorld reads it from the ircu3 events that introduced the user (see
/// [`crate::derive`], "Connect kinds").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ConnectKind {
    /// A new connection: a mesh client connect or introduction in the update's events, or a P10 `NICK` introduction
    /// from a server that is not bursting.
    Live,
    /// Any other arrival: a `Merge` (a linking server or a netsplit heal), a P10 burst, a correction of a full
    /// update, or a user no introducing event accounts for.
    Burst,
}

impl ConnectKind {
    /// Whether the user made a new connection ([`ConnectKind::Live`]).
    pub fn is_live(self) -> bool {
        self == ConnectKind::Live
    }
}

/// How a pool user left the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GoneReason {
    /// It quit (the module or the core quit it).
    Quit,
    /// It was killed.
    Killed,
    /// It lost a nick collision.
    Collided,
    /// It left with a network split.
    Split,
}

/// The fieldless kind of a [`NetEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EventKind {
    /// [`NetEvent::Ready`].
    Ready,
    /// [`NetEvent::Resync`].
    Resync,
    /// [`NetEvent::LinkLost`].
    LinkLost,
    /// [`NetEvent::UserConnected`].
    UserConnected,
    /// [`NetEvent::UserQuit`].
    UserQuit,
    /// [`NetEvent::UserKilled`].
    UserKilled,
    /// [`NetEvent::NickChange`].
    NickChange,
    /// [`NetEvent::AccountChange`].
    AccountChange,
    /// [`NetEvent::UserModeChange`].
    UserModeChange,
    /// [`NetEvent::OperChange`].
    OperChange,
    /// [`NetEvent::HydraChange`].
    HydraChange,
    /// [`NetEvent::ChannelCreated`].
    ChannelCreated,
    /// [`NetEvent::ChannelDestroyed`].
    ChannelDestroyed,
    /// [`NetEvent::Join`].
    Join,
    /// [`NetEvent::Part`].
    Part,
    /// [`NetEvent::Kick`].
    Kick,
    /// [`NetEvent::MemberStatus`].
    MemberStatus,
    /// [`NetEvent::ChannelModeChange`].
    ChannelModeChange,
    /// [`NetEvent::BanAdded`].
    BanAdded,
    /// [`NetEvent::BanRemoved`].
    BanRemoved,
    /// [`NetEvent::TopicChange`].
    TopicChange,
    /// [`NetEvent::GlineAdded`].
    GlineAdded,
    /// [`NetEvent::GlineChanged`].
    GlineChanged,
    /// [`NetEvent::GlineRemoved`].
    GlineRemoved,
    /// [`NetEvent::JupeAdded`].
    JupeAdded,
    /// [`NetEvent::JupeChanged`].
    JupeChanged,
    /// [`NetEvent::JupeRemoved`].
    JupeRemoved,
    /// [`NetEvent::NetConfigChanged`].
    NetConfigChanged,
    /// [`NetEvent::ServerLinked`].
    ServerLinked,
    /// [`NetEvent::ServerSplit`].
    ServerSplit,
    /// [`NetEvent::Message`].
    Message,
    /// [`NetEvent::RegCheck`].
    RegCheck,
    /// [`NetEvent::RegCheckDone`].
    RegCheckDone,
    /// [`NetEvent::ActionOutcome`].
    ActionOutcome,
    /// [`NetEvent::PacedDone`].
    PacedDone,
    /// [`NetEvent::TempDone`].
    TempDone,
    /// [`NetEvent::PoolUser`] with [`PoolEvent::Landed`].
    PoolLanded,
    /// [`NetEvent::PoolUser`] with [`PoolEvent::Refused`].
    PoolRefused,
    /// [`NetEvent::PoolUser`] with [`PoolEvent::Gone`].
    PoolGone,
    /// [`NetEvent::PoolUser`] with [`PoolEvent::Resync`]; always delivered.
    PoolResync,
    /// [`NetEvent::DbNotify`].
    DbNotify,
    /// [`NetEvent::Timer`].
    Timer,
    /// [`NetEvent::LogRecord`].
    LogRecord,
    /// [`NetEvent::Custom`].
    Custom,
    /// [`NetEvent::Shutdown`].
    Shutdown,
}

impl EventKind {
    /// The kind as a short snake-case name (`join`, `user_connected`, ...), for metrics and logs.
    pub fn name(self) -> &'static str {
        match self {
            EventKind::Ready => "ready",
            EventKind::Resync => "resync",
            EventKind::LinkLost => "link_lost",
            EventKind::UserConnected => "user_connected",
            EventKind::UserQuit => "user_quit",
            EventKind::UserKilled => "user_killed",
            EventKind::NickChange => "nick_change",
            EventKind::AccountChange => "account_change",
            EventKind::UserModeChange => "user_mode_change",
            EventKind::OperChange => "oper_change",
            EventKind::HydraChange => "hydra_change",
            EventKind::ChannelCreated => "channel_created",
            EventKind::ChannelDestroyed => "channel_destroyed",
            EventKind::Join => "join",
            EventKind::Part => "part",
            EventKind::Kick => "kick",
            EventKind::MemberStatus => "member_status",
            EventKind::ChannelModeChange => "channel_mode_change",
            EventKind::BanAdded => "ban_added",
            EventKind::BanRemoved => "ban_removed",
            EventKind::TopicChange => "topic_change",
            EventKind::GlineAdded => "gline_added",
            EventKind::GlineChanged => "gline_changed",
            EventKind::GlineRemoved => "gline_removed",
            EventKind::JupeAdded => "jupe_added",
            EventKind::JupeChanged => "jupe_changed",
            EventKind::JupeRemoved => "jupe_removed",
            EventKind::NetConfigChanged => "net_config_changed",
            EventKind::ServerLinked => "server_linked",
            EventKind::ServerSplit => "server_split",
            EventKind::Message => "message",
            EventKind::RegCheck => "reg_check",
            EventKind::RegCheckDone => "reg_check_done",
            EventKind::ActionOutcome => "action_outcome",
            EventKind::PacedDone => "paced_done",
            EventKind::TempDone => "temp_done",
            EventKind::PoolLanded => "pool_landed",
            EventKind::PoolRefused => "pool_refused",
            EventKind::PoolGone => "pool_gone",
            EventKind::PoolResync => "pool_resync",
            EventKind::DbNotify => "db_notify",
            EventKind::Timer => "timer",
            EventKind::LogRecord => "log_record",
            EventKind::Custom => "custom",
            EventKind::Shutdown => "shutdown",
        }
    }
}

/// Sequence number of a state the core stored: incremented for every stored state (each live update and each
/// snapshot), so it strictly increases for the life of the core. It orders deliveries, nothing more: it is not an
/// ircu3 position and does not survive a restart or a hot upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StateSeq(pub u64);

/// An event as delivered to a module: the event, the state it came from, and that state's sequence number (`None` for
/// events not tied to a stored state, e.g. before the first link).
#[derive(Debug, Clone)]
pub struct Delivery {
    /// The event.
    pub event: NetEvent,
    /// The state the event came from (the latest live state when it was delivered).
    pub snapshot: Arc<State>,
    /// Sequence number of `snapshot`.
    pub seq: Option<StateSeq>,
}
