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
use crate::store::testdb::{TestDb, gnuworld_database, seeded_database};
use crate::{Config, Cservice};

/// The pseudo-user's session.
pub(crate) const ME: SessionId = SessionId(1000);
/// `alice!~al@host.example` (192.0.2.1), a plain client.
pub(crate) const ALICE: SessionId = SessionId(1);
/// `bob!bob@oper.example` (192.0.2.1, the same IP as alice), an IRC operator.
pub(crate) const BOB: SessionId = SessionId(2);

/// `carol!ca@real.example` (192.0.2.9), `+x` and logged in as `carolacct`: ircu shows her as
/// `carol!ca@carolacct.users.undernet.org` (the default hidden-host suffix: the test state has no network config).
pub(crate) const CAROL: SessionId = SessionId(3);
/// Carol's hidden host.
pub(crate) const CAROL_HIDDEN: &str = "carolacct.users.undernet.org";

/// The network: X, alice, bob, carol, and the relay channel `#coder-com`.
pub(crate) fn network() -> Arc<State> {
    Arc::new(
        StateBuilder::new()
            .user(1000, "X", "cservice", "undernet.org", "10.0.0.1")
            .user(1, "alice", "~al", "host.example", "192.0.2.1")
            .user(2, "bob", "bob", "oper.example", "192.0.2.1")
            .oper(2, "admin")
            .user(3, "carol", "ca", "real.example", "192.0.2.9")
            .account(3, "carolacct", 33, 0)
            .umodes(3, "+x")
            .member("#coder-com", 2, false, false)
            .build(),
    )
}

/// The module with `config`, on a test host whose network is [`network`].
pub(crate) fn module(config: &str) -> (Cservice, Ctx, HostLog, Arc<State>) {
    module_on(config, network(), |_: &Action| Outcome::Confirmed)
}

/// The module with `config` on a test host with network `net` answering each action with `answer`.
pub(crate) fn module_on(
    config: &str,
    net: Arc<State>,
    answer: impl Fn(&Action) -> Outcome + Send + Sync + 'static,
) -> (Cservice, Ctx, HostLog, Arc<State>) {
    let m = Cservice::new(Config::parse(&toml::from_str(config).unwrap()).unwrap());
    let (ctx, log) = Ctx::new_for_test_answering(
        "cservice",
        m.manifest().scopes,
        Some(ME),
        Arc::clone(&net),
        answer,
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

/// [`module`] started on the seeded database ([`seeded_database`]: GNUWorld's data, `cservice.addme.sql` and the
/// differential seed) with its cache loaded, after `setup` has run on the database; `None` when it cannot be.
pub(crate) async fn module_started(
    test: &str,
    config: &str,
    setup: &str,
) -> Option<(Cservice, Ctx, HostLog, Arc<State>, TestDb)> {
    module_started_on(test, config, setup, network(), |_: &Action| {
        Outcome::Confirmed
    })
    .await
}

/// [`module_started`] with network `net` and the host answering each action with `answer`.
pub(crate) async fn module_started_on(
    test: &str,
    config: &str,
    setup: &str,
    net: Arc<State>,
    answer: impl Fn(&Action) -> Outcome + Send + Sync + 'static,
) -> Option<(Cservice, Ctx, HostLog, Arc<State>, TestDb)> {
    let db = seeded_database(test).await?;
    if !setup.is_empty() {
        sqlx::raw_sql(setup).execute(&db.pool).await.unwrap();
    }
    let (mut m, ctx, log, net) = module_on(config, net, answer);
    m.start(&ctx, db.pool.clone(), None).await.unwrap();
    let _ = log.take().await;
    Some((m, ctx, log, net, db))
}

/// A setup that lets Admin (id 1, `*` 1000) pass the IP restriction check from any IPv4 address (an admin without
/// a row is refused, `IPR_DEFAULT_REJECT`).
pub(crate) const ADMIN_IPR: &str = "INSERT INTO ip_restrict (user_id, added, added_by, type, value, last_updated, \
                                    last_used, expiry, description) VALUES (1, 1, 1, 1, '0.0.0.0/0', 1, 0, 0, 'test');";

/// The id of user `name`.
pub(crate) fn user_id(m: &Cservice, name: &str) -> i32 {
    m.cache().user_by_name(name).unwrap().record.id
}

/// A PRIVMSG from `from` to X (`secure`: as `X@<server>`).
pub(crate) fn privmsg(from: SessionId, text: &str, secure: bool) -> InboundMessage {
    let nick = match from {
        BOB => "bob",
        CAROL => "carol",
        _ => "alice",
    };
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
pub(crate) async fn send(
    m: &mut Cservice,
    ctx: &Ctx,
    net: &State,
    from: SessionId,
    text: &str,
    now: i64,
) {
    m.on_message(ctx, net, &privmsg(from, text, false), now, now)
        .await;
}

/// The local and database time of [`ask`].
pub(crate) const ASK_NOW: i64 = 1_700_000_000;

/// Sends `text` from `from` to `X@<server>` at local and database time [`ASK_NOW`], with the sender's flood points
/// cleared first so that a test may ask any number of commands at the same time.
pub(crate) async fn ask(m: &mut Cservice, ctx: &Ctx, net: &State, from: SessionId, text: &str) {
    m.flood.forget(from);
    m.on_message(ctx, net, &privmsg(from, text, true), ASK_NOW, ASK_NOW)
        .await;
}

/// The texts of the notices to `to` from [`ask`]ing `text`.
pub(crate) async fn answer(
    m: &mut Cservice,
    ctx: &Ctx,
    log: &HostLog,
    net: &State,
    from: SessionId,
    text: &str,
) -> Vec<String> {
    let _ = log.take().await;
    ask(m, ctx, net, from, text).await;
    notices_to(log, from).await
}

/// A notice sent: from the pseudo-user to a client, or from the server to a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Sent {
    /// From X to the client.
    ToUser(SessionId, String),
    /// From the server to the channel.
    ToChannel(String, String),
    /// An account set: the session, the account, its id and flags.
    Account(SessionId, String, u64, u64),
}

/// The changes of each SILENCE X sent since the last call (anything else sent is dropped).
pub(crate) async fn silences(log: &HostLog) -> Vec<Vec<rustworld_mesh::SilenceChange>> {
    log.take()
        .await
        .0
        .into_iter()
        .filter_map(|a| match a {
            Action::Silence {
                source: Source::Pseudo(ME),
                changes,
            } => Some(changes),
            _ => None,
        })
        .collect()
}

/// The notices sent since the last call; X's SILENCEs, which a flood brings, are left out ([`silences`]).
pub(crate) async fn sent(log: &HostLog) -> Vec<Sent> {
    log.take()
        .await
        .0
        .into_iter()
        .filter(|a| !matches!(a, Action::Silence { .. }))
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
            Action::AccountSet {
                target,
                account,
                id,
                flags,
            } => Sent::Account(target, account, id, flags),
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

/// The module's log records this thread logged since the last call: (target, text), for the targets of the test
/// instance `cservice`.
pub(crate) fn logged() -> Vec<(String, String)> {
    capture::install();
    capture::SEEN.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

/// A process-wide subscriber keeping each record of `module::cservice` on the thread that logged it.
mod capture {
    use std::cell::RefCell;
    use std::sync::Once;

    use tracing::field::{Field, Visit};
    use tracing::{Event, Subscriber};
    use tracing_subscriber::Registry;
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

    thread_local! {
        pub(super) static SEEN: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    }

    struct Message(String);

    impl Visit for Message {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0 = format!("{value:?}");
            }
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            if field.name() == "message" {
                value.clone_into(&mut self.0);
            }
        }
    }

    struct Capture;

    impl<S: Subscriber> Layer<S> for Capture {
        fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
            let target = event.metadata().target();
            if target == "module::cservice" || target.starts_with("module::cservice::") {
                let mut message = Message(String::new());
                event.record(&mut message);
                SEEN.with(|s| s.borrow_mut().push((target.to_owned(), message.0)));
            }
        }
    }

    /// Installs the subscriber, once.
    pub(super) fn install() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let _ = tracing::subscriber::set_global_default(Registry::default().with(Capture));
        });
    }
}
