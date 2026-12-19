//! Events shared by the `event` unit tests.

use rustworld_mesh::testkit::sid;
use rustworld_mesh::{
    ActionId, InboundMessage, InboundTarget, MessageId, MsgKind, Outcome, QueryId,
};

use crate::check::RegCheck;
use crate::ctx::PacedId;
use crate::event::NetEvent;
use crate::temp_pseudo::TempId;

pub(super) fn message() -> NetEvent {
    NetEvent::Message(InboundMessage {
        id: MessageId(1),
        from: sid(1),
        from_nick: "n".into(),
        from_account: None,
        secure: false,
        target: InboundTarget::Pseudo(sid(2)),
        kind: MsgKind::Privmsg,
        text: "hi".into(),
        seen_by: Vec::new(),
    })
}

pub(super) fn always() -> Vec<NetEvent> {
    vec![
        NetEvent::Ready,
        NetEvent::Resync,
        NetEvent::LinkLost { reason: "r".into() },
        NetEvent::Shutdown { reason: "r".into() },
        message(),
        NetEvent::RegCheck {
            query: QueryId(1),
            check: RegCheck::parse(1, "CHECK n u 10.0.0.1 h * :r").unwrap(),
        },
        NetEvent::RegCheckDone {
            key: 1,
            disconnect: false,
        },
        NetEvent::ActionOutcome {
            id: ActionId(1),
            outcome: Outcome::Confirmed,
        },
        NetEvent::PacedDone {
            id: PacedId(1),
            sent: 0,
            cancelled: false,
        },
        NetEvent::TempDone {
            id: TempId(1),
            ok: true,
            reason: None,
        },
    ]
}

pub(super) fn join(channel: &str) -> NetEvent {
    NetEvent::Join {
        channel: channel.into(),
        session: sid(1),
        kind: crate::event::JoinKind::Live,
    }
}
