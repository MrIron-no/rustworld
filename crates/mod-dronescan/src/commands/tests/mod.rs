//! The command tests: a module on a fresh database (`RUSTWORLD_TEST_PG`) and a test network, driven by private
//! messages. Dispatch and access here; the commands in the submodules.

mod drone;
mod flood;
mod info;
mod pending;
mod spam;
mod spam_action;
mod spam_chan;
mod spam_event;
mod spam_exclusion;
mod spam_limits;
mod spam_rule;
mod spam_spy;
mod users;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use rustworld_core::ctx::HostLog;
use rustworld_core::{Delivery, Module, NetEvent};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, MessageId, Outcome, SessionId};
use tracing::Event;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{Layer, Registry};

use super::*;
use crate::store::NewUser;
use crate::tests::TestDb;

/// Every event's target and fields.
type Seen = Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>>;

struct Capture(Seen);

struct Fields(BTreeMap<String, String>);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.to_owned());
    }
}

impl<S: tracing::Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        crate::testlog::record(event);
        let mut fields = Fields(BTreeMap::new());
        event.record(&mut fields);
        self.0
            .lock()
            .unwrap()
            .push((event.metadata().target().to_owned(), fields.0));
    }
}

/// The pseudo-user's session.
pub(crate) const ME: SessionId = SessionId(99);

/// The test network. IRC operators: 1 `alice` (account `alice`, ID 1), 2 `bob` (`bob`, 2), 3 `carol` (`carol`, 3),
/// 5 `erin` (account `alice` without an ID), 6 `frank` (account `alice` with ID 9), 7 `gina` (no account), 8 `hank`
/// (`hank`, 8, no user). Not IRC operators: 4 `dave` (`dave`, 4, a user), 9 `ivan` (`ivan`, 10, no user).
pub(crate) fn net() -> State {
    StateBuilder::new()
        .user(1, "alice", "a", "a.example", "10.0.0.1")
        .account(1, "alice", 1, 0)
        .oper(1, "opers")
        .user(2, "bob", "b", "b.example", "10.0.0.2")
        .account(2, "bob", 2, 0)
        .oper(2, "opers")
        .user(3, "carol", "c", "c.example", "10.0.0.3")
        .account(3, "carol", 3, 0)
        .oper(3, "opers")
        .user(4, "dave", "d", "d.example", "10.0.0.4")
        .account(4, "dave", 4, 0)
        .user(5, "erin", "e", "e.example", "10.0.0.5")
        .account(5, "alice", 0, 0)
        .oper(5, "opers")
        .user(6, "frank", "f", "f.example", "10.0.0.6")
        .account(6, "alice", 9, 0)
        .oper(6, "opers")
        .user(7, "gina", "g", "g.example", "10.0.0.7")
        .oper(7, "opers")
        .user(8, "hank", "h", "h.example", "10.0.0.8")
        .account(8, "Hank", 8, 0)
        .oper(8, "opers")
        .user(9, "ivan", "i", "i.example", "10.0.0.9")
        .account(9, "ivan", 10, 0)
        .build()
}

fn msg(from: u128, text: &str) -> InboundMessage {
    InboundMessage {
        id: MessageId(1),
        from: SessionId(from),
        from_nick: "x".to_owned(),
        from_account: None,
        secure: false,
        target: InboundTarget::Pseudo(ME),
        kind: MsgKind::Privmsg,
        text: text.to_owned(),
        seen_by: Vec::new(),
    }
}

/// A module on a fresh database with the users alice (1000), bob (750), carol (300) and dave (300), bound to their
/// IDs on [`net`], unless [`Fixture::empty`].
pub(crate) struct Fixture {
    module: Dronescan,
    ctx: Ctx,
    log: HostLog,
    net: Arc<State>,
    seen: Seen,
    /// What the host was sent that was no reply to the sender, since the last [`Fixture::sent`].
    others: Vec<Action>,
    pub(crate) pool: sqlx::PgPool,
    /// The test database, dropped last.
    _db: TestDb,
}

impl Fixture {
    /// The fixture with its four users; `None` without `RUSTWORLD_TEST_PG`.
    pub(crate) async fn new(test: &str) -> Option<Fixture> {
        Fixture::new_on(test, "", net()).await
    }

    /// [`Fixture::new`] with the config `config` on the network `net` (which should hold [`net`]'s users).
    pub(crate) async fn new_on(test: &str, config: &str, net: State) -> Option<Fixture> {
        let mut f = Fixture::empty_on(test, config, net).await?;
        let store = f.module.store.as_mut().unwrap();
        for (account, id, access) in [
            ("alice", 1, 1000),
            ("bob", 2, 750),
            ("carol", 3, 300),
            ("dave", 4, 300),
        ] {
            store
                .add_user(&NewUser {
                    account: account.to_owned(),
                    account_id: id,
                    access,
                    by: "test".to_owned(),
                    at: 1_700_000_000_000,
                })
                .await
                .unwrap();
        }
        Some(f)
    }

    /// The fixture with no users and the config `config`; `None` without `RUSTWORLD_TEST_PG`.
    pub(crate) async fn empty(test: &str, config: &str) -> Option<Fixture> {
        Fixture::empty_on(test, config, net()).await
    }

    /// [`Fixture::empty`] on the network `net`.
    async fn empty_on(test: &str, config: &str, net: State) -> Option<Fixture> {
        crate::testlog::install();
        let db = crate::tests::test_database(test).await?;
        let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
        rustworld_db::migrate::run_embedded(&pool, &crate::MIGRATOR, crate::SCHEMA)
            .await
            .unwrap();
        let config = Config::parse(&toml::from_str(config).unwrap()).unwrap();
        let mut module = Dronescan::new(config);
        module.store = Some(Store::open(pool.clone()).await.unwrap());
        // Sessions from 1000 on are the module's pool users (its spies), landed, with the pool linked; the network has
        // no service grant, so an introduce is refused (`NotAllowed`).
        let spies: Vec<SessionId> = net.users.keys().copied().filter(|s| s.0 >= 1000).collect();
        let net = Arc::new(net);
        let (ctx, log) = Ctx::new_for_test_answering_with(
            "dronescan",
            module.manifest().scopes,
            Some(ME),
            Arc::clone(&net),
            |_: &Action| Outcome::Confirmed,
            |parts| {
                parts.pool.set_linked(true);
                for s in spies {
                    parts.pool.land_for_test("dronescan", s);
                }
            },
        );
        Some(Fixture {
            module,
            ctx,
            log,
            net,
            seen: Seen::default(),
            others: Vec::new(),
            pool,
            _db: db,
        })
    }

    /// The module's context.
    pub(crate) fn ctx(&self) -> &Ctx {
        &self.ctx
    }

    /// The module's store.
    pub(crate) fn store(&self) -> &Store {
        self.module.store.as_ref().unwrap()
    }

    /// The module itself.
    pub(crate) fn module_mut(&mut self) -> &mut Dronescan {
        &mut self.module
    }

    /// Delivers `event` through `handle`, its log lines kept for [`Fixture::take_logs`].
    pub(crate) async fn deliver(&mut self, event: NetEvent) {
        let d = Delivery {
            event,
            snapshot: Arc::clone(&self.net),
            seq: None,
        };
        let subscriber = Registry::default().with(Capture(Arc::clone(&self.seen)));
        let _guard = tracing::subscriber::set_default(subscriber);
        self.module.handle(&self.ctx, d).await.unwrap();
    }

    /// Delivers the directed `event` with the state `snapshot`.
    pub(crate) async fn deliver_on(&mut self, event: NetEvent, snapshot: &Arc<State>) {
        let d = Delivery {
            event,
            snapshot: Arc::clone(snapshot),
            seq: None,
        };
        self.module.handle(&self.ctx, d).await.unwrap();
    }

    /// Delivers `event` with the state `snapshot` numbered `seq`, as a network event.
    pub(crate) async fn deliver_at(&mut self, event: NetEvent, snapshot: &Arc<State>, seq: u64) {
        let d = Delivery {
            event,
            snapshot: Arc::clone(snapshot),
            seq: Some(rustworld_core::StateSeq(seq)),
        };
        self.module.handle(&self.ctx, d).await.unwrap();
    }

    /// Delivers `text` from session `from`; returns the PRIVMSGs the pseudo-user sent back to it. Everything else the
    /// host was sent is kept for [`Fixture::sent`].
    pub(crate) async fn send(&mut self, from: u128, text: &str) -> Vec<String> {
        self.send_message(msg(from, text)).await
    }

    /// Delivers `m`; returns the PRIVMSGs the pseudo-user sent back to its sender, as [`Fixture::send`].
    pub(crate) async fn send_message(&mut self, m: InboundMessage) -> Vec<String> {
        let from = m.from.0;
        self.deliver(NetEvent::Message(m)).await;
        let (actions, _) = self.log.take().await;
        let mut out = Vec::new();
        for action in actions {
            match action {
                Action::Message {
                    source: Source::Pseudo(ME),
                    target: MsgTarget::User(target),
                    kind: MsgKind::Privmsg,
                    text,
                } if target == SessionId(from) => out.push(text),
                other => self.others.push(other),
            }
        }
        out
    }

    /// The records since the last call that the console channel's log sink forwards at the default cap
    /// (`[core.log] level = "info"`), as [`crate::testlog::console`] shows them; what the host was sent stays for
    /// [`Fixture::sent`]. The pseudo-user sends the console channel nothing itself.
    pub(crate) async fn console(&mut self) -> Vec<String> {
        let (actions, _) = self.log.take().await;
        let sent = actions
            .iter()
            .any(|a| matches!(a, Action::Message { source: Source::Pseudo(ME), target: MsgTarget::Channel(c), .. } if c == "#ds.console"));
        assert!(!sent, "{actions:?}");
        self.others.extend(actions);
        crate::testlog::console_at(tracing::Level::INFO)
    }

    /// Every action the host was sent since the last call, apart from the replies
    /// [`Fixture::send`] returned.
    pub(crate) async fn actions(&mut self) -> Vec<Action> {
        let (actions, _) = self.log.take().await;
        self.others.extend(actions);
        std::mem::take(&mut self.others)
    }

    /// The actions the host was sent other than replies, since the last call.
    pub(crate) fn sent(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.others)
    }

    /// The audit records and module log lines captured so far (the `command` and `log` sub-targets included), then
    /// cleared.
    pub(crate) fn take_logs(&self) -> (Vec<BTreeMap<String, String>>, Vec<String>) {
        let mut seen = self.seen.lock().unwrap();
        let mut audit = Vec::new();
        let mut log = Vec::new();
        for (target, fields) in seen.drain(..) {
            if target == "audit::dronescan" {
                audit.push(fields);
            } else if target == "module::dronescan"
                || target == "module::dronescan::command"
                || target == "module::dronescan::log"
            {
                log.push(fields["message"].clone());
            }
        }
        (audit, log)
    }
}

#[test]
fn pretty_time_is_gnuworlds() {
    assert_eq!(pretty_time(1_700_000_000_000), "2023-11-14 22:13:20");
    assert_eq!(pretty_time(-1), "1970-01-01 00:00:00");
}

/// GNUWorld's levels, and none where GNUWorld checks none (CHECK, LIST and its unlisted INFO, INVITE, RESET, SET,
/// STATS).
#[test]
fn commands_are_found_in_any_case_and_have_gnuworlds_levels() {
    assert_eq!(lookup("access").map(|c| c.name), Some("ACCESS"));
    assert!(lookup("HELLO").is_none() && lookup("QUOTE").is_none());
    let levels: BTreeMap<&str, i32> = COMMANDS.iter().map(|c| (c.name, c.level)).collect();
    assert_eq!(
        levels,
        BTreeMap::from([
            ("ACCESS", 300),
            ("ADDEXCEPTIONALCHANNEL", 750),
            ("ADDUSER", 750),
            ("CHECK", 0),
            ("HELP", 0),
            ("INFO", 0),
            ("INVITE", 0),
            ("LASTCOM", 300),
            ("LIST", 0),
            ("MODUSER", 750),
            ("REHASH", 750),
            ("REMEXCEPTIONALCHANNEL", 750),
            ("REMUSER", 750),
            ("RESET", 0),
            ("SET", 0),
            // SPAMCommand.cc: no level for SPAM, each verb checks 300 (read) or 750 (write).
            ("SPAM", 0),
            ("STATS", 0),
            ("STATUS", 300),
        ])
    );
    let names: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted, "HELP lists them in order");
}

/// A command given and an operator refused for want of a user are records under `command`, kept out of the console
/// channel (GNUWorld's `lastcom` table and error log, dronescan.cc 616-620, 638-641).
#[tokio::test]
async fn command_records_stay_out_of_the_console() {
    let Some(mut f) = Fixture::new("command_records_stay_out_of_the_console").await else {
        return;
    };
    crate::testlog::take();
    assert!(!f.send(1, "ACCESS").await.is_empty());
    assert!(f.send(7, "ACCESS").await.is_empty());
    let records: Vec<_> = crate::testlog::take()
        .into_iter()
        .filter(|r| r.target == "module::dronescan::command")
        .map(|r| (r.level, r.text))
        .collect();
    assert_eq!(
        records,
        [
            (tracing::Level::INFO, "alice (alice) ACCESS".to_owned()),
            (
                tracing::Level::INFO,
                "Oper gina is not authenticated for using command ACCESS".to_owned()
            ),
        ]
    );
    f.send(1, "ACCESS").await;
    f.send(7, "ACCESS").await;
    assert!(f.console().await.is_empty());
}

/// Only IRC operators who are users get anything: no account, an account without its ID or with another ID, no
/// users row, or no IRC operator: nothing, and nothing audited.
#[tokio::test]
async fn only_irc_operators_bound_to_a_user_are_answered() {
    let Some(mut f) = Fixture::new("only_irc_operators_bound_to_a_user_are_answered").await else {
        return;
    };
    for from in [4, 5, 6, 7, 8, 9] {
        assert!(f.send(from, "ACCESS").await.is_empty(), "session {from}");
    }
    let (audit, log) = f.take_logs();
    assert!(audit.is_empty(), "{audit:?}");
    assert_eq!(
        log,
        [
            "Oper erin is not authenticated for using command ACCESS",
            "Oper frank is not authenticated for using command ACCESS",
            "Oper gina is not authenticated for using command ACCESS",
            "Oper hank is not authenticated for using command ACCESS",
        ]
    );
    // No row was bound or added on the way.
    assert_eq!(f.store().snapshot().user("alice").unwrap().account_id, 1);
    assert_eq!(f.store().users().count(), 4);
    assert!(f.sent().is_empty());
}

#[tokio::test]
async fn notices_ctcps_channel_messages_and_unknown_words_are_ignored() {
    let Some(mut f) =
        Fixture::new("notices_ctcps_channel_messages_and_unknown_words_are_ignored").await
    else {
        return;
    };
    let mut notice = msg(1, "ACCESS");
    notice.kind = MsgKind::Notice;
    let mut channel = msg(1, "ACCESS");
    channel.target = InboundTarget::Channel("#ds.console".to_owned());
    let mut ctcp_notice = msg(1, "\u{1}VERSION\u{1}");
    ctcp_notice.kind = MsgKind::Notice;
    for m in [
        notice,
        channel,
        ctcp_notice,
        msg(1, "\u{1}TIME\u{1}"),
        msg(1, "   "),
    ] {
        f.deliver(NetEvent::Message(m)).await;
    }
    assert!(f.send(1, "NOSUCH x").await.is_empty());
    assert!(f.send(1, "HELLO alice").await.is_empty());
    assert!(f.log.take().await.0.is_empty());
    assert_eq!(f.take_logs(), (vec![], vec![]));
}

/// A CTCP to the pseudo-user is answered for any client by NOTICE (dronescan.cc 425-446, client.cc 280-286), and is
/// no command: nothing is audited or logged.
#[tokio::test]
async fn ctcps_are_answered_for_anyone_by_notice() {
    let Some(mut f) = Fixture::new("ctcps_are_answered_for_anyone_by_notice").await else {
        return;
    };
    // ivan (9) is no IRC operator and no user.
    for (from, text, reply) in [
        (9, "\u{1}PING 1700000000\u{1}", "\u{1}PING 1700000000\u{1}"),
        (
            9,
            "\u{1}DCC SEND x 1 2 3\u{1}",
            "\u{1}DCC SEND x 1 2 3 REJECT\u{1}",
        ),
        (
            1,
            "\u{1}VERSION\u{1}",
            &format!("\u{1}VERSION {}\u{1}", ctcp::version()),
        ),
    ] {
        f.deliver(NetEvent::Message(msg(from, text))).await;
        assert_eq!(
            f.log.take().await.0,
            [Action::Message {
                source: Source::Pseudo(ME),
                target: MsgTarget::User(SessionId(from)),
                kind: MsgKind::Notice,
                text: reply.to_owned(),
            }],
            "{text:?}"
        );
    }
    assert!(ctcp::version().starts_with("RustWorld DroneScan "));
    assert_eq!(f.take_logs(), (vec![], vec![]));
    assert_eq!(f.store().snapshot().user("alice").unwrap().last_seen, None);
}

/// A dispatched command is audited and logged, marks the user seen, and replies by PRIVMSG.
#[tokio::test]
async fn a_command_is_audited_logged_and_answered() {
    let Some(mut f) = Fixture::new("a_command_is_audited_logged_and_answered").await else {
        return;
    };
    assert_eq!(f.store().snapshot().user("alice").unwrap().last_seen, None);
    let lines = f.send(1, "access  bob").await;
    assert_eq!(lines[0], "Username : bob        Access:  750");
    let (audit, log) = f.take_logs();
    assert_eq!(log, ["alice (alice) ACCESS bob"]);
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0]["actor_account"], "alice");
    assert_eq!(audit[0]["actor"], "alice!a@a.example");
    assert_eq!(audit[0]["command"], "ACCESS");
    assert_eq!(audit[0]["args"], "bob");
    assert!(
        f.store()
            .snapshot()
            .user("alice")
            .unwrap()
            .last_seen
            .is_some()
    );
}

/// Below the command's level: audited, then refused silently (REHASH says so), as in GNUWorld.
#[tokio::test]
async fn a_level_too_low_is_refused_after_the_audit() {
    let Some(mut f) = Fixture::new("a_level_too_low_is_refused_after_the_audit").await else {
        return;
    };
    assert!(f.send(3, "ADDUSER hank 100").await.is_empty());
    assert_eq!(f.send(3, "REHASH").await, ["Access denied."]);
    let (audit, _) = f.take_logs();
    assert_eq!(audit.len(), 2);
    assert!(f.store().snapshot().user("hank").is_none());
}

/// `bootstrap_user` (an account and its ID) becomes the first user at load, level 1000, while the users table is
/// empty; then only a client of that account with that ID is answered. With users, it is ignored.
#[tokio::test]
async fn bootstrap_user_becomes_the_first_user() {
    let Some(mut f) = Fixture::empty(
        "bootstrap_user_becomes_the_first_user",
        "bootstrap_user = { account = \"Alice\", id = 1 }",
    )
    .await
    else {
        return;
    };
    let config = f.module.config.clone();
    crate::bootstrap(&f.ctx, &config, f.module.store.as_mut().unwrap())
        .await
        .unwrap();
    let alice = f.store().snapshot().user("alice").unwrap().clone();
    assert_eq!((alice.account_id, alice.access), (1, 1000));
    assert_eq!(alice.updated_by.as_deref(), Some("bootstrap"));
    let lines = f.send(1, "ACCESS").await;
    assert_eq!(lines[0], "Username : alice      Access: 1000");
    // erin is logged in to alice without an ID, frank under another ID: neither is the user.
    assert!(f.send(5, "ACCESS").await.is_empty());
    assert!(f.send(6, "ACCESS").await.is_empty());
    // Users exist now: another bootstrap account is ignored.
    let other =
        Config::parse(&toml::from_str("bootstrap_user = { account = \"bob\", id = 2 }").unwrap())
            .unwrap();
    crate::bootstrap(&f.ctx, &other, f.module.store.as_mut().unwrap())
        .await
        .unwrap();
    assert!(f.store().snapshot().user("bob").is_none());
}

#[tokio::test]
async fn without_bootstrap_user_an_empty_table_admits_nobody() {
    let Some(mut f) =
        Fixture::empty("without_bootstrap_user_an_empty_table_admits_nobody", "").await
    else {
        return;
    };
    assert!(f.send(1, "ACCESS").await.is_empty());
    assert_eq!(f.store().users().count(), 0);
}

#[tokio::test]
async fn an_irc_operator_joining_the_console_is_opped_through_handle() {
    let Some(mut f) =
        Fixture::new("an_irc_operator_joining_the_console_is_opped_through_handle").await
    else {
        return;
    };
    // The test network has no console channel: nothing to op.
    f.deliver(NetEvent::Join {
        channel: "#ds.console".to_owned(),
        session: SessionId(1),
        kind: rustworld_core::JoinKind::Live,
    })
    .await;
    assert!(f.log.take().await.0.is_empty());
    f.deliver(NetEvent::Join {
        channel: "#ds.console".to_owned(),
        session: ME,
        kind: rustworld_core::JoinKind::Live,
    })
    .await;
    let (actions, _) = f.log.take().await;
    assert!(
        matches!(
            &actions[..],
            [Action::Topic {
                source: Source::PseudoAct(ME),
                ..
            }]
        ),
        "{actions:?}"
    );
}
