//! Test support: the module on a test host with a small network, messages to it and the notices it sends.

use std::sync::Arc;

use rustworld_core::ctx::HostLog;
use rustworld_core::{Ctx, Module};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{
    Action, InboundMessage, InboundTarget, MessageId, MsgKind, MsgTarget, Outcome, SessionId,
    Source, State,
};

use crate::store::Store;
use crate::store::testdb::{TestDb, gnuworld_database};
use crate::{Config, Cservice};

/// The pseudo-user's session.
pub(crate) const ME: SessionId = SessionId(1000);
/// `alice!~al@host.example` (192.0.2.1), a plain client.
pub(crate) const ALICE: SessionId = SessionId(1);
/// `bob!bob@oper.example` (192.0.2.1, the same IP as alice), an IRC operator.
pub(crate) const BOB: SessionId = SessionId(2);

/// The network: X, alice, bob, and the relay channel `#coder-com`.
pub(crate) fn network() -> Arc<State> {
    Arc::new(
        StateBuilder::new()
            .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
            .user(1, "alice", "~al", "host.example", "192.0.2.1")
            .user(2, "bob", "bob", "oper.example", "192.0.2.1")
            .oper(2, "admin")
            .member("#coder-com", 2, false, false)
            .build(),
    )
}

/// The module with `config`, on a test host whose network is [`network`].
pub(crate) fn module(config: &str) -> (Cservice, Ctx, HostLog, Arc<State>) {
    let net = network();
    let m = Cservice::new(Config::parse(&toml::from_str(config).unwrap()).unwrap());
    let (ctx, log) = Ctx::new_for_test_answering(
        "cservice",
        m.manifest().scopes,
        Some(ME),
        Arc::clone(&net),
        |_: &Action| Outcome::Confirmed,
    );
    (m, ctx, log, net)
}

/// [`module`] with GNUWorld's database loaded ([`gnuworld_database`]), or `None` when it cannot be.
pub(crate) async fn module_with_db(
    test: &str,
    config: &str,
) -> Option<(Cservice, Ctx, HostLog, Arc<State>, TestDb)> {
    let db = gnuworld_database(test).await?;
    let (mut m, ctx, log, net) = module(config);
    m.store = Some(Store::open(db.pool.clone()).await.unwrap());
    Some((m, ctx, log, net, db))
}

/// A PRIVMSG from `from` to X (`secure`: as `X@<server>`).
pub(crate) fn privmsg(from: SessionId, text: &str, secure: bool) -> InboundMessage {
    let nick = if from == BOB { "bob" } else { "alice" };
    InboundMessage {
        id: MessageId(1),
        from,
        from_nick: nick.to_owned(),
        from_account: None,
        secure,
        target: InboundTarget::Pseudo(ME),
        kind: MsgKind::Privmsg,
        text: text.to_owned(),
        seen_by: vec![ME],
    }
}

/// Sends `text` from `from` at local and database time `now`.
pub(crate) fn send(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    from: SessionId,
    text: &str,
    now: i64,
) {
    m.on_message(ctx, net, &privmsg(from, text, false), now, now);
}

/// A notice sent: from the pseudo-user to a client, or from the server to a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Sent {
    /// From X to the client.
    ToUser(SessionId, String),
    /// From the server to the channel.
    ToChannel(String, String),
}

/// The notices sent since the last call.
pub(crate) async fn sent(log: &HostLog) -> Vec<Sent> {
    log.take()
        .await
        .0
        .into_iter()
        .map(|a| match a {
            Action::Message {
                source: Source::Pseudo(ME),
                target: MsgTarget::User(to),
                kind: MsgKind::Notice,
                text,
            } => Sent::ToUser(to, text),
            Action::Message {
                source: Source::Server,
                target: MsgTarget::Channel(c),
                kind: MsgKind::Notice,
                text,
            } => Sent::ToChannel(c, text),
            other => panic!("unexpected action {other:?}"),
        })
        .collect()
}

/// The texts of the notices to `to` since the last call (any other notice fails the test).
pub(crate) async fn notices_to(log: &HostLog, to: SessionId) -> Vec<String> {
    sent(log)
        .await
        .into_iter()
        .map(|s| match s {
            Sent::ToUser(t, text) if t == to => text,
            other => panic!("unexpected notice {other:?}"),
        })
        .collect()
}
