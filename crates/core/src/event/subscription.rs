//! A module's subscription filter.

use std::collections::BTreeSet;

use ircu3_core::rules::casefold_rfc1459;

use super::{EventKind, NetEvent};

/// A module's subscription filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    /// The kinds wanted.
    pub kinds: BTreeSet<EventKind>,
    /// Casefolded channel names (`casefold_rfc1459`) the channel-scoped events are limited to; `None` = all channels.
    pub channels: Option<BTreeSet<String>>,
}

impl Subscription {
    /// Every kind, every channel.
    pub fn all() -> Self {
        Self {
            kinds: EventKind::ALL.into_iter().collect(),
            channels: None,
        }
    }

    /// The given kinds, every channel.
    pub fn kinds(kinds: impl IntoIterator<Item = EventKind>) -> Self {
        Self {
            kinds: kinds.into_iter().collect(),
            channels: None,
        }
    }

    /// Limits channel-scoped events to `channels` (casefolded here).
    pub fn with_channels<S: AsRef<str>>(mut self, channels: impl IntoIterator<Item = S>) -> Self {
        self.channels = Some(
            channels
                .into_iter()
                .map(|c| casefold_rfc1459(c.as_ref()))
                .collect(),
        );
        self
    }

    /// Whether `event` passes this filter.
    ///
    /// Always-delivered kinds ([`EventKind::always_delivered`]) pass whatever the filter. Any other event's kind must
    /// be in `kinds`, and a channel-scoped event ([`NetEvent::channel`]) must, when `channels` is `Some`, be on one
    /// of those channels (compared casefolded).
    pub fn matches(&self, event: &NetEvent) -> bool {
        let kind = event.kind();
        if kind.always_delivered() {
            return true;
        }
        if !self.kinds.contains(&kind) {
            return false;
        }
        match (&self.channels, event.channel()) {
            (Some(set), Some(channel)) => set.contains(&casefold_rfc1459(channel)),
            _ => true,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;

    use ircu3_core::rules::casefold_rfc1459;
    use rustworld_mesh::testkit::sid;

    use crate::event::tests::{always, join};
    use crate::event::{EventKind, GoneReason, NetEvent, PoolEvent, Subscription};

    #[test]
    fn always_delivered_pass_empty_filter() {
        let empty = Subscription::kinds([]).with_channels(Vec::<String>::new());
        for e in always() {
            assert!(empty.matches(&e), "{e:?}");
        }
        assert!(!empty.matches(&join("#a")));
        assert!(!empty.matches(&NetEvent::Timer { id: 1 }));
    }

    #[test]
    fn kinds_filter() {
        let sub = Subscription::kinds([EventKind::Join, EventKind::Timer]);
        assert!(sub.matches(&join("#a")));
        assert!(sub.matches(&NetEvent::Timer { id: 3 }));
        assert!(!sub.matches(&NetEvent::Part {
            channel: "#a".into(),
            session: sid(1),
            reason: String::new(),
        }));
        assert!(!sub.matches(&NetEvent::GlineRemoved { mask: "*@h".into() }));
        assert!(!sub.matches(&NetEvent::ServerLinked { name: "s".into() }));
    }

    #[test]
    fn channel_filter_is_case_insensitive() {
        let sub = Subscription::all().with_channels(["#Foo[]"]);
        assert_eq!(
            sub.channels,
            Some(BTreeSet::from([casefold_rfc1459("#foo{}")]))
        );
        assert!(sub.matches(&join("#FOO{}")));
        assert!(sub.matches(&join("#foo[]")));
        assert!(!sub.matches(&join("#bar")));
        assert!(!sub.matches(&NetEvent::TopicChange {
            channel: "#bar".into(),
            topic: None,
            by: None,
        }));
        // Non-channel events are unaffected by the channel filter.
        assert!(sub.matches(&NetEvent::UserConnected {
            session: sid(1),
            nick: "n".into(),
            kind: crate::event::ConnectKind::Live,
        }));
    }

    #[test]
    fn channel_scoped_events_report_channel() {
        let s = sid(1);
        let c = || "#c".to_string();
        let scoped = [
            join("#c"),
            NetEvent::Part {
                channel: c(),
                session: s,
                reason: String::new(),
            },
            NetEvent::Kick {
                channel: c(),
                target: s,
                by: None,
                reason: String::new(),
            },
            NetEvent::MemberStatus {
                channel: c(),
                session: s,
                op: true,
                voice: false,
                by: None,
                was_op: false,
                was_voice: false,
            },
            NetEvent::ChannelModeChange {
                channel: c(),
                added: "n".into(),
                removed: String::new(),
                args: vec![],
            },
            NetEvent::BanAdded {
                channel: c(),
                mask: "m".into(),
            },
            NetEvent::BanRemoved {
                channel: c(),
                mask: "m".into(),
            },
            NetEvent::TopicChange {
                channel: c(),
                topic: None,
                by: None,
            },
            NetEvent::ChannelCreated { channel: c() },
            NetEvent::ChannelDestroyed { channel: c() },
        ];
        let other = Subscription::all().with_channels(["#other"]);
        for e in &scoped {
            assert_eq!(e.channel(), Some("#c"), "{e:?}");
            assert!(!other.matches(e), "{e:?}");
        }
    }

    #[test]
    fn pool_events_are_subscribed_by_kind() {
        let landed = NetEvent::PoolUser(PoolEvent::Landed {
            tag: 7,
            session: sid(3),
        });
        let refused = NetEvent::PoolUser(PoolEvent::Refused {
            tag: 7,
            reason: "nick in use".into(),
        });
        let gone = NetEvent::PoolUser(PoolEvent::Gone {
            session: sid(3),
            tag: 7,
            reason: GoneReason::Split,
        });
        assert_eq!(landed.kind(), EventKind::PoolLanded);
        assert_eq!(refused.kind(), EventKind::PoolRefused);
        assert_eq!(gone.kind(), EventKind::PoolGone);
        assert_eq!(EventKind::PoolGone.name(), "pool_gone");
        assert!(!Subscription::kinds([]).matches(&landed));
        let sub = Subscription::kinds([EventKind::PoolLanded, EventKind::PoolGone]);
        assert!(sub.matches(&landed));
        assert!(!sub.matches(&refused));
        assert!(sub.matches(&gone));
        // Not channel-scoped: a channel filter does not hold them back.
        assert!(sub.with_channels(["#c"]).matches(&gone));
    }

    #[test]
    fn all_contains_every_kind_in_order() {
        let sub = Subscription::all();
        assert_eq!(sub.kinds.len(), EventKind::ALL.len());
        assert!(EventKind::ALL.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(join("#a").kind(), EventKind::Join);
    }
}
