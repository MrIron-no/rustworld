//! `PartialEq` and `Debug` for [`NetEvent`], by hand because `Custom` carries an opaque payload.

use std::fmt;
use std::sync::Arc;

use super::NetEvent;

impl PartialEq for NetEvent {
    fn eq(&self, other: &Self) -> bool {
        use NetEvent as E;
        match (self, other) {
            (E::Ready, E::Ready) | (E::Resync, E::Resync) => true,
            (E::LinkLost { reason: a }, E::LinkLost { reason: b }) => a == b,
            (
                E::UserConnected {
                    session: s1,
                    nick: n1,
                    kind: k1,
                },
                E::UserConnected {
                    session: s2,
                    nick: n2,
                    kind: k2,
                },
            ) => s1 == s2 && n1 == n2 && k1 == k2,
            (
                E::UserQuit {
                    session: s1,
                    nick: n1,
                    reason: r1,
                    hinted: h1,
                },
                E::UserQuit {
                    session: s2,
                    nick: n2,
                    reason: r2,
                    hinted: h2,
                },
            ) => s1 == s2 && n1 == n2 && r1 == r2 && h1 == h2,
            (
                E::UserKilled {
                    session: s1,
                    nick: n1,
                    by: b1,
                    reason: r1,
                },
                E::UserKilled {
                    session: s2,
                    nick: n2,
                    by: b2,
                    reason: r2,
                },
            ) => s1 == s2 && n1 == n2 && b1 == b2 && r1 == r2,
            (
                E::NickChange {
                    session: s1,
                    old: o1,
                    new: n1,
                },
                E::NickChange {
                    session: s2,
                    old: o2,
                    new: n2,
                },
            ) => s1 == s2 && o1 == o2 && n1 == n2,
            (
                E::AccountChange {
                    session: s1,
                    account: a1,
                },
                E::AccountChange {
                    session: s2,
                    account: a2,
                },
            ) => s1 == s2 && a1 == a2,
            (
                E::UserModeChange {
                    session: s1,
                    added: a1,
                    removed: r1,
                },
                E::UserModeChange {
                    session: s2,
                    added: a2,
                    removed: r2,
                },
            ) => s1 == s2 && a1 == a2 && r1 == r2,
            (
                E::OperChange {
                    session: s1,
                    oper: o1,
                },
                E::OperChange {
                    session: s2,
                    oper: o2,
                },
            ) => s1 == s2 && o1 == o2,
            (E::HydraChange { session: s1 }, E::HydraChange { session: s2 }) => s1 == s2,
            (E::ChannelCreated { channel: c1 }, E::ChannelCreated { channel: c2 })
            | (E::ChannelDestroyed { channel: c1 }, E::ChannelDestroyed { channel: c2 }) => {
                c1 == c2
            }
            (
                E::Join {
                    channel: c1,
                    session: s1,
                    kind: k1,
                },
                E::Join {
                    channel: c2,
                    session: s2,
                    kind: k2,
                },
            ) => c1 == c2 && s1 == s2 && k1 == k2,
            (
                E::Part {
                    channel: c1,
                    session: s1,
                    reason: r1,
                },
                E::Part {
                    channel: c2,
                    session: s2,
                    reason: r2,
                },
            ) => c1 == c2 && s1 == s2 && r1 == r2,
            (
                E::Kick {
                    channel: c1,
                    target: t1,
                    by: b1,
                    reason: r1,
                },
                E::Kick {
                    channel: c2,
                    target: t2,
                    by: b2,
                    reason: r2,
                },
            ) => c1 == c2 && t1 == t2 && b1 == b2 && r1 == r2,
            (
                E::MemberStatus {
                    channel: c1,
                    session: s1,
                    op: o1,
                    voice: v1,
                    by: b1,
                    was_op: wo1,
                    was_voice: wv1,
                },
                E::MemberStatus {
                    channel: c2,
                    session: s2,
                    op: o2,
                    voice: v2,
                    by: b2,
                    was_op: wo2,
                    was_voice: wv2,
                },
            ) => {
                c1 == c2 && s1 == s2 && o1 == o2 && v1 == v2 && b1 == b2 && wo1 == wo2 && wv1 == wv2
            }
            (
                E::ChannelModeChange {
                    channel: c1,
                    added: a1,
                    removed: r1,
                    args: g1,
                },
                E::ChannelModeChange {
                    channel: c2,
                    added: a2,
                    removed: r2,
                    args: g2,
                },
            ) => c1 == c2 && a1 == a2 && r1 == r2 && g1 == g2,
            (
                E::BanAdded {
                    channel: c1,
                    mask: m1,
                },
                E::BanAdded {
                    channel: c2,
                    mask: m2,
                },
            )
            | (
                E::BanRemoved {
                    channel: c1,
                    mask: m1,
                },
                E::BanRemoved {
                    channel: c2,
                    mask: m2,
                },
            ) => c1 == c2 && m1 == m2,
            (
                E::TopicChange {
                    channel: c1,
                    topic: t1,
                    by: b1,
                },
                E::TopicChange {
                    channel: c2,
                    topic: t2,
                    by: b2,
                },
            ) => c1 == c2 && t1 == t2 && b1 == b2,
            (E::GlineAdded { mask: m1, info: i1 }, E::GlineAdded { mask: m2, info: i2 }) => {
                m1 == m2 && i1 == i2
            }
            (E::GlineChanged { info: a }, E::GlineChanged { info: b }) => a == b,
            (E::JupeAdded { mask: m1, info: i1 }, E::JupeAdded { mask: m2, info: i2 }) => {
                m1 == m2 && i1 == i2
            }
            (E::JupeChanged { info: a }, E::JupeChanged { info: b }) => a == b,
            (E::GlineRemoved { mask: a }, E::GlineRemoved { mask: b })
            | (E::JupeRemoved { mask: a }, E::JupeRemoved { mask: b }) => a == b,
            (E::NetConfigChanged { version: a }, E::NetConfigChanged { version: b }) => a == b,
            (E::ServerLinked { name: a }, E::ServerLinked { name: b }) => a == b,
            (
                E::ServerSplit {
                    name: n1,
                    since_ms: s1,
                },
                E::ServerSplit {
                    name: n2,
                    since_ms: s2,
                },
            ) => n1 == n2 && s1 == s2,
            (E::Message(a), E::Message(b)) => a == b,
            (
                E::RegCheck {
                    query: q1,
                    check: c1,
                },
                E::RegCheck {
                    query: q2,
                    check: c2,
                },
            ) => q1 == q2 && c1 == c2,
            (
                E::RegCheckDone {
                    key: k1,
                    disconnect: d1,
                },
                E::RegCheckDone {
                    key: k2,
                    disconnect: d2,
                },
            ) => k1 == k2 && d1 == d2,
            (
                E::ActionOutcome {
                    id: i1,
                    outcome: o1,
                },
                E::ActionOutcome {
                    id: i2,
                    outcome: o2,
                },
            ) => i1 == i2 && o1 == o2,
            (
                E::PacedDone {
                    id: i1,
                    sent: s1,
                    cancelled: c1,
                },
                E::PacedDone {
                    id: i2,
                    sent: s2,
                    cancelled: c2,
                },
            ) => i1 == i2 && s1 == s2 && c1 == c2,
            (
                E::TempDone {
                    id: i1,
                    ok: o1,
                    reason: r1,
                },
                E::TempDone {
                    id: i2,
                    ok: o2,
                    reason: r2,
                },
            ) => i1 == i2 && o1 == o2 && r1 == r2,
            (
                E::DbNotify {
                    pool: p1,
                    channel: c1,
                    payload: d1,
                },
                E::DbNotify {
                    pool: p2,
                    channel: c2,
                    payload: d2,
                },
            ) => p1 == p2 && c1 == c2 && d1 == d2,
            (E::PoolUser(a), E::PoolUser(b)) => a == b,
            (E::Timer { id: a }, E::Timer { id: b }) => a == b,
            (
                E::LogRecord {
                    target: t1,
                    level: l1,
                    text: x1,
                },
                E::LogRecord {
                    target: t2,
                    level: l2,
                    text: x2,
                },
            ) => t1 == t2 && l1 == l2 && x1 == x2,
            (
                E::Custom {
                    from: f1,
                    topic: t1,
                    payload: p1,
                },
                E::Custom {
                    from: f2,
                    topic: t2,
                    payload: p2,
                },
            ) => f1 == f2 && t1 == t2 && Arc::ptr_eq(p1, p2),
            (E::Shutdown { reason: a }, E::Shutdown { reason: b }) => a == b,
            _ => false,
        }
    }
}

/// Reflexive: `Arc::ptr_eq` is reflexive and every other field is `Eq`.
impl Eq for NetEvent {}

impl fmt::Debug for NetEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use NetEvent as E;
        match self {
            E::Ready => f.write_str("Ready"),
            E::Resync => f.write_str("Resync"),
            E::LinkLost { reason } => f.debug_struct("LinkLost").field("reason", reason).finish(),
            E::UserConnected {
                session,
                nick,
                kind,
            } => f
                .debug_struct("UserConnected")
                .field("session", session)
                .field("nick", nick)
                .field("kind", kind)
                .finish(),
            E::UserQuit {
                session,
                nick,
                reason,
                hinted,
            } => f
                .debug_struct("UserQuit")
                .field("session", session)
                .field("nick", nick)
                .field("reason", reason)
                .field("hinted", hinted)
                .finish(),
            E::UserKilled {
                session,
                nick,
                by,
                reason,
            } => f
                .debug_struct("UserKilled")
                .field("session", session)
                .field("nick", nick)
                .field("by", by)
                .field("reason", reason)
                .finish(),
            E::NickChange { session, old, new } => f
                .debug_struct("NickChange")
                .field("session", session)
                .field("old", old)
                .field("new", new)
                .finish(),
            E::AccountChange { session, account } => f
                .debug_struct("AccountChange")
                .field("session", session)
                .field("account", account)
                .finish(),
            E::UserModeChange {
                session,
                added,
                removed,
            } => f
                .debug_struct("UserModeChange")
                .field("session", session)
                .field("added", added)
                .field("removed", removed)
                .finish(),
            E::OperChange { session, oper } => f
                .debug_struct("OperChange")
                .field("session", session)
                .field("oper", oper)
                .finish(),
            E::HydraChange { session } => f
                .debug_struct("HydraChange")
                .field("session", session)
                .finish(),
            E::ChannelCreated { channel } => f
                .debug_struct("ChannelCreated")
                .field("channel", channel)
                .finish(),
            E::ChannelDestroyed { channel } => f
                .debug_struct("ChannelDestroyed")
                .field("channel", channel)
                .finish(),
            E::Join {
                channel,
                session,
                kind,
            } => f
                .debug_struct("Join")
                .field("channel", channel)
                .field("session", session)
                .field("kind", kind)
                .finish(),
            E::Part {
                channel,
                session,
                reason,
            } => f
                .debug_struct("Part")
                .field("channel", channel)
                .field("session", session)
                .field("reason", reason)
                .finish(),
            E::Kick {
                channel,
                target,
                by,
                reason,
            } => f
                .debug_struct("Kick")
                .field("channel", channel)
                .field("target", target)
                .field("by", by)
                .field("reason", reason)
                .finish(),
            E::MemberStatus {
                channel,
                session,
                op,
                voice,
                by,
                was_op,
                was_voice,
            } => f
                .debug_struct("MemberStatus")
                .field("channel", channel)
                .field("session", session)
                .field("op", op)
                .field("voice", voice)
                .field("by", by)
                .field("was_op", was_op)
                .field("was_voice", was_voice)
                .finish(),
            E::ChannelModeChange {
                channel,
                added,
                removed,
                args,
            } => f
                .debug_struct("ChannelModeChange")
                .field("channel", channel)
                .field("added", added)
                .field("removed", removed)
                .field("args", args)
                .finish(),
            E::BanAdded { channel, mask } => f
                .debug_struct("BanAdded")
                .field("channel", channel)
                .field("mask", mask)
                .finish(),
            E::BanRemoved { channel, mask } => f
                .debug_struct("BanRemoved")
                .field("channel", channel)
                .field("mask", mask)
                .finish(),
            E::TopicChange { channel, topic, by } => f
                .debug_struct("TopicChange")
                .field("channel", channel)
                .field("topic", topic)
                .field("by", by)
                .finish(),
            E::GlineAdded { mask, info } => f
                .debug_struct("GlineAdded")
                .field("mask", mask)
                .field("info", info)
                .finish(),
            E::GlineChanged { info } => f.debug_struct("GlineChanged").field("info", info).finish(),
            E::GlineRemoved { mask } => f.debug_struct("GlineRemoved").field("mask", mask).finish(),
            E::JupeAdded { mask, info } => f
                .debug_struct("JupeAdded")
                .field("mask", mask)
                .field("info", info)
                .finish(),
            E::JupeChanged { info } => f.debug_struct("JupeChanged").field("info", info).finish(),
            E::JupeRemoved { mask } => f.debug_struct("JupeRemoved").field("mask", mask).finish(),
            E::NetConfigChanged { version } => f
                .debug_struct("NetConfigChanged")
                .field("version", version)
                .finish(),
            E::ServerLinked { name } => f.debug_struct("ServerLinked").field("name", name).finish(),
            E::ServerSplit { name, since_ms } => f
                .debug_struct("ServerSplit")
                .field("name", name)
                .field("since_ms", since_ms)
                .finish(),
            E::Message(m) => f.debug_tuple("Message").field(m).finish(),
            E::RegCheck { query, check } => f
                .debug_struct("RegCheck")
                .field("query", query)
                .field("check", check)
                .finish(),
            E::RegCheckDone { key, disconnect } => f
                .debug_struct("RegCheckDone")
                .field("key", key)
                .field("disconnect", disconnect)
                .finish(),
            E::ActionOutcome { id, outcome } => f
                .debug_struct("ActionOutcome")
                .field("id", id)
                .field("outcome", outcome)
                .finish(),
            E::PacedDone {
                id,
                sent,
                cancelled,
            } => f
                .debug_struct("PacedDone")
                .field("id", id)
                .field("sent", sent)
                .field("cancelled", cancelled)
                .finish(),
            E::TempDone { id, ok, reason } => f
                .debug_struct("TempDone")
                .field("id", id)
                .field("ok", ok)
                .field("reason", reason)
                .finish(),
            E::DbNotify {
                pool,
                channel,
                payload,
            } => f
                .debug_struct("DbNotify")
                .field("pool", pool)
                .field("channel", channel)
                .field("payload", payload)
                .finish(),
            E::PoolUser(e) => f.debug_tuple("PoolUser").field(e).finish(),
            E::Timer { id } => f.debug_struct("Timer").field("id", id).finish(),
            E::LogRecord {
                target,
                level,
                text,
            } => f
                .debug_struct("LogRecord")
                .field("target", target)
                .field("level", level)
                .field("text", text)
                .finish(),
            E::Custom { from, topic, .. } => f
                .debug_struct("Custom")
                .field("from", from)
                .field("topic", topic)
                .finish_non_exhaustive(),
            E::Shutdown { reason } => f.debug_struct("Shutdown").field("reason", reason).finish(),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::any::Any;
    use std::sync::Arc;

    use crate::event::NetEvent;
    use crate::event::tests::{join, message};

    #[test]
    fn custom_eq_uses_ptr_eq() {
        let p: Arc<dyn Any + Send + Sync> = Arc::new(5u32);
        let a = NetEvent::Custom {
            from: "m".into(),
            topic: "t".into(),
            payload: p.clone(),
        };
        let same = NetEvent::Custom {
            from: "m".into(),
            topic: "t".into(),
            payload: p,
        };
        let other_ptr = NetEvent::Custom {
            from: "m".into(),
            topic: "t".into(),
            payload: Arc::new(5u32),
        };
        assert_eq!(a, same);
        assert_eq!(a, a.clone());
        assert_ne!(a, other_ptr);
        assert_eq!(format!("{a:?}"), r#"Custom { from: "m", topic: "t", .. }"#);
    }

    #[test]
    fn eq_across_variants() {
        assert_eq!(join("#a"), join("#a"));
        assert_ne!(join("#a"), join("#b"));
        assert_ne!(NetEvent::Ready, NetEvent::Resync);
        assert_eq!(message(), message());
    }
}
