//! Helpers shared by the `ctx` unit tests, and the tests that span the whole context.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use rustworld_mesh::{
    Action, ActionId, InboundMessage, InboundTarget, MessageId, MsgKind, MsgTarget, SessionId,
    Source,
};
use tokio::sync::mpsc;

use crate::ctx::{Ctx, CtxParts, HostRequest};
use crate::scope::Scope;

pub(super) const OWN: SessionId = SessionId(0x10);
pub(super) const USER: SessionId = SessionId(0x20);

pub(super) fn inbound(target: InboundTarget, secure: bool) -> InboundMessage {
    InboundMessage {
        id: MessageId(1),
        from: USER,
        from_nick: "nick".into(),
        from_account: None,
        secure,
        target,
        kind: MsgKind::Privmsg,
        text: "help".into(),
        seen_by: Vec::new(),
    }
}

pub(super) fn submitted(rx: &mut mpsc::Receiver<HostRequest>) -> (ActionId, Action) {
    match rx.try_recv().unwrap() {
        HostRequest::Submit { id, action, .. } => (id, action),
        other => panic!("unexpected request {other:?}"),
    }
}

pub(super) fn notice(source: Source, target: MsgTarget) -> Action {
    Action::Message {
        source,
        target,
        kind: MsgKind::Notice,
        text: "ok".into(),
    }
}

/// A context whose host channel has capacity 1, granted `server.notice`.
pub(super) fn tiny_host() -> (Ctx, mpsc::Receiver<HostRequest>) {
    let (mut parts, _) = CtxParts::for_test("dbg");
    let (host, rx) = mpsc::channel(1);
    parts.host = host;
    parts.granted = BTreeSet::from([Scope::ServerNotice]);
    (Ctx::new(parts), rx)
}

#[test]
fn every_request_carries_the_generation() {
    let (mut parts, mut rx) = CtxParts::for_test("g");
    parts.generation = 42;
    parts.granted = BTreeSet::from([Scope::ServerNotice]);
    parts.databases = BTreeSet::from(["main".to_owned()]);
    parts.control = true;
    let ctx = Ctx::new(parts);
    assert_eq!(ctx.generation(), 42);
    ctx.notice(Source::Server, MsgTarget::User(USER), "x")
        .unwrap();
    let t = ctx.set_timer(Duration::from_secs(1)).unwrap();
    assert!(ctx.cancel_timer(t));
    ctx.publish("t", Arc::new(1u8));
    let _answer = ctx.call("b", "t", Arc::new(1u8));
    assert!(ctx.listen("main", "chan"));
    ctx.control().unwrap().shutdown("x").unwrap();
    let mut n = 0;
    while let Ok(req) = rx.try_recv() {
        assert_eq!(req.origin(), ("g", 42), "{req:?}");
        n += 1;
    }
    assert_eq!(n, 7);
}

#[test]
fn accessors() {
    let (ctx, _rx) = Ctx::new_for_test("dbg", BTreeSet::new(), Some(OWN));
    assert_eq!(ctx.instance(), "dbg");
    assert_eq!(ctx.member_name(), "test.member");
    assert_eq!(ctx.my_pseudo(), Some(OWN));
    assert!(ctx.logging().is_none());
    assert!(ctx.snapshot().users.is_empty());
}
