//! Classifying events: every kind, the kinds delivered whatever the subscription, an event's kind and its channel.

use super::{EventKind, NetEvent, PoolEvent};

impl EventKind {
    /// Every kind, in declaration (= `Ord`) order.
    pub const ALL: [EventKind; 45] = [
        EventKind::Ready,
        EventKind::Resync,
        EventKind::LinkLost,
        EventKind::UserConnected,
        EventKind::UserQuit,
        EventKind::UserKilled,
        EventKind::NickChange,
        EventKind::AccountChange,
        EventKind::UserModeChange,
        EventKind::OperChange,
        EventKind::HydraChange,
        EventKind::ChannelCreated,
        EventKind::ChannelDestroyed,
        EventKind::Join,
        EventKind::Part,
        EventKind::Kick,
        EventKind::MemberStatus,
        EventKind::ChannelModeChange,
        EventKind::BanAdded,
        EventKind::BanRemoved,
        EventKind::TopicChange,
        EventKind::GlineAdded,
        EventKind::GlineChanged,
        EventKind::GlineRemoved,
        EventKind::JupeAdded,
        EventKind::JupeChanged,
        EventKind::JupeRemoved,
        EventKind::NetConfigChanged,
        EventKind::ServerLinked,
        EventKind::ServerSplit,
        EventKind::Message,
        EventKind::RegCheck,
        EventKind::RegCheckDone,
        EventKind::ActionOutcome,
        EventKind::PacedDone,
        EventKind::TempDone,
        EventKind::PoolLanded,
        EventKind::PoolRefused,
        EventKind::PoolGone,
        EventKind::PoolResync,
        EventKind::DbNotify,
        EventKind::Timer,
        EventKind::LogRecord,
        EventKind::Custom,
        EventKind::Shutdown,
    ];

    /// Whether events of this kind are delivered regardless of any [`Subscription`]: `Ready`, `Resync`, `LinkLost`,
    /// `Shutdown`, and the module-addressed `Message`, `RegCheck`, `RegCheckDone`, `ActionOutcome`, `PacedDone`,
    /// `TempDone` and the pool resync (routing those to the right module is the host's job).
    ///
    /// [`Subscription`]: crate::event::Subscription
    pub fn always_delivered(self) -> bool {
        matches!(
            self,
            EventKind::Ready
                | EventKind::Resync
                | EventKind::LinkLost
                | EventKind::Shutdown
                | EventKind::Message
                | EventKind::RegCheck
                | EventKind::RegCheckDone
                | EventKind::ActionOutcome
                | EventKind::PacedDone
                | EventKind::TempDone
                | EventKind::PoolResync
        )
    }
}

impl NetEvent {
    /// The event's kind.
    pub fn kind(&self) -> EventKind {
        match self {
            NetEvent::Ready => EventKind::Ready,
            NetEvent::Resync => EventKind::Resync,
            NetEvent::LinkLost { .. } => EventKind::LinkLost,
            NetEvent::UserConnected { .. } => EventKind::UserConnected,
            NetEvent::UserQuit { .. } => EventKind::UserQuit,
            NetEvent::UserKilled { .. } => EventKind::UserKilled,
            NetEvent::NickChange { .. } => EventKind::NickChange,
            NetEvent::AccountChange { .. } => EventKind::AccountChange,
            NetEvent::UserModeChange { .. } => EventKind::UserModeChange,
            NetEvent::OperChange { .. } => EventKind::OperChange,
            NetEvent::HydraChange { .. } => EventKind::HydraChange,
            NetEvent::ChannelCreated { .. } => EventKind::ChannelCreated,
            NetEvent::ChannelDestroyed { .. } => EventKind::ChannelDestroyed,
            NetEvent::Join { .. } => EventKind::Join,
            NetEvent::Part { .. } => EventKind::Part,
            NetEvent::Kick { .. } => EventKind::Kick,
            NetEvent::MemberStatus { .. } => EventKind::MemberStatus,
            NetEvent::ChannelModeChange { .. } => EventKind::ChannelModeChange,
            NetEvent::BanAdded { .. } => EventKind::BanAdded,
            NetEvent::BanRemoved { .. } => EventKind::BanRemoved,
            NetEvent::TopicChange { .. } => EventKind::TopicChange,
            NetEvent::GlineAdded { .. } => EventKind::GlineAdded,
            NetEvent::GlineChanged { .. } => EventKind::GlineChanged,
            NetEvent::GlineRemoved { .. } => EventKind::GlineRemoved,
            NetEvent::JupeAdded { .. } => EventKind::JupeAdded,
            NetEvent::JupeChanged { .. } => EventKind::JupeChanged,
            NetEvent::JupeRemoved { .. } => EventKind::JupeRemoved,
            NetEvent::NetConfigChanged { .. } => EventKind::NetConfigChanged,
            NetEvent::ServerLinked { .. } => EventKind::ServerLinked,
            NetEvent::ServerSplit { .. } => EventKind::ServerSplit,
            NetEvent::Message(_) => EventKind::Message,
            NetEvent::RegCheck { .. } => EventKind::RegCheck,
            NetEvent::RegCheckDone { .. } => EventKind::RegCheckDone,
            NetEvent::ActionOutcome { .. } => EventKind::ActionOutcome,
            NetEvent::PacedDone { .. } => EventKind::PacedDone,
            NetEvent::TempDone { .. } => EventKind::TempDone,
            NetEvent::PoolUser(PoolEvent::Landed { .. }) => EventKind::PoolLanded,
            NetEvent::PoolUser(PoolEvent::Refused { .. }) => EventKind::PoolRefused,
            NetEvent::PoolUser(PoolEvent::Gone { .. }) => EventKind::PoolGone,
            NetEvent::PoolUser(PoolEvent::Resync { .. }) => EventKind::PoolResync,
            NetEvent::DbNotify { .. } => EventKind::DbNotify,
            NetEvent::Timer { .. } => EventKind::Timer,
            NetEvent::LogRecord { .. } => EventKind::LogRecord,
            NetEvent::Custom { .. } => EventKind::Custom,
            NetEvent::Shutdown { .. } => EventKind::Shutdown,
        }
    }

    /// The channel of a channel-scoped event (`Join`, `Part`, `Kick`, `MemberStatus`, `ChannelModeChange`,
    /// `BanAdded`, `BanRemoved`, `TopicChange`, `ChannelCreated`, `ChannelDestroyed`), as carried (not casefolded);
    /// `None` for every other event.
    pub fn channel(&self) -> Option<&str> {
        match self {
            NetEvent::Join { channel, .. }
            | NetEvent::Part { channel, .. }
            | NetEvent::Kick { channel, .. }
            | NetEvent::MemberStatus { channel, .. }
            | NetEvent::ChannelModeChange { channel, .. }
            | NetEvent::BanAdded { channel, .. }
            | NetEvent::BanRemoved { channel, .. }
            | NetEvent::TopicChange { channel, .. }
            | NetEvent::ChannelCreated { channel }
            | NetEvent::ChannelDestroyed { channel } => Some(channel),
            _ => None,
        }
    }
}
