//! Tests of `auth` against a test host: the notices it sends and the msgchan lines it logs, by GNUWorld's lines.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use ircu3_core::ids::ServerId;
use ircu3_core::netconfig::{NetConfig, NetMember, NetRole};
use ircu3_core::oper::OperGrant;
use ircu3_core::service::{Scope as GrantScope, ServiceGrant};
use rustworld_core::{HostRequest, Module, Scope};
use rustworld_mesh::testkit::{StateBuilder, sid};
use rustworld_mesh::{Action, MsgKind, MsgTarget, Outcome};
use tokio::sync::mpsc;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{Layer, Registry};

use super::*;
use crate::access::Level;
use crate::auto_op::AutoOp;
use crate::config::Config;

const CONFIG: &str = r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"

[oper_classes]
coder = "admin"
"##;

fn config() -> Config {
    Config::parse(&toml::from_str(CONFIG).unwrap()).unwrap()
}

fn member(id: u32, name: &str, role: NetRole) -> NetMember {
    NetMember {
        id: ServerId(id),
        name: name.into(),
        role,
        votes: u16::from(role != NetRole::Service),
        address: None,
        cert_sha256: vec!["0".repeat(64)],
        key_sha256: Vec::new(),
        client_address: None,
    }
}

/// The test network: the users' server `hub.example.net` (1), `leaf.example.net` (2) and this member (7), granted
/// `user.opmode` with the classes `oper` and `admin`.
fn netconfig() -> NetConfig {
    NetConfig {
        version: 1,
        name: "testnet".into(),
        admin_key: [0; 32],
        members: vec![
            member(1, "hub.example.net", NetRole::Hub),
            member(2, "leaf.example.net", NetRole::Leaf),
            member(7, "test.member", NetRole::Service),
        ],
        links: vec![],
        features: Default::default(),
        limits: Default::default(),
        quorum: Default::default(),
        settings: Default::default(),
        nick_jupes: Vec::new(),
        oper_classes: ircu3_core::oper::default_oper_classes(),
        p10: None,
        registration_checks: Vec::new(),
        sline: None,
        services: vec![ServiceGrant {
            oper_classes: vec!["oper".to_owned(), "admin".to_owned()],
            ..ServiceGrant::new("test.member", &[GrantScope::UserOpmode])
        }],
    }
}

fn oper(account: &str, account_id: i64, level: Level) -> Oper {
    Oper {
        id: i32::try_from(account_id).unwrap(),
        account: account.to_owned(),
        account_id: Some(account_id),
        level: level.as_i16(),
        server: None,
        need_op: true,
        auto_op: false,
        get_logs: false,
        use_notice: true,
        email: None,
        suspended_until: None,
        suspend_level: None,
        suspended_by: None,
        suspend_reason: None,
        created_at: 0,
        updated_at: 0,
        updated_by: None,
    }
}

/// `alice` (ID 1) a CODER, `bob` (ID 2) an OPER.
fn tables() -> Snapshot {
    let mut t = Snapshot::default();
    for o in [oper("alice", 1, Level::Coder), oper("bob", 2, Level::Oper)] {
        t.opers.insert(o.account.clone(), o);
    }
    t
}

/// User 1 `alice` logged in as alice and an IRC operator; 2 `alice2` logged in as alice on the leaf, not an operator;
/// 3 `carol` with no account; 4 `bob` logged in as bob with another ID (a re-registered account), an operator.
fn users() -> StateBuilder {
    StateBuilder::new()
        .user(1, "alice", "a", "a.example", "10.0.0.1")
        .account(1, "alice", 1, 0)
        .oper(1, "oper")
        .user(2, "alice2", "a2", "b.example", "10.0.0.2")
        .account(2, "alice", 1, 0)
        .user(3, "carol", "c", "c.example", "10.0.0.3")
        .user(4, "bob", "b", "d.example", "10.0.0.4")
        .account(4, "bob", 9, 0)
        .oper(4, "oper")
        .netconfig(netconfig())
}

struct Capture(Arc<Mutex<Vec<String>>>);

struct Text(String);

impl Visit for Text {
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

impl<S: tracing::Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        if event.metadata().target() == "module::ccontrol" {
            let mut m = Text(String::new());
            event.record(&mut m);
            self.0.lock().unwrap().push(m.0);
        }
    }
}

/// A notice or PRIVMSG sent: the client, whether a NOTICE, the text.
type Sent = (u128, bool, String);

struct Harness {
    auth: Auth,
    auto: AutoOp,
    ctx: Ctx,
    rx: mpsc::Receiver<HostRequest>,
    config: Config,
    tables: Snapshot,
    state: State,
    logs: Arc<Mutex<Vec<String>>>,
    /// `UserOpMode` acts submitted (by `auto_op`), awaiting an answer.
    acts: Vec<(rustworld_mesh::ActionId, SessionId)>,
}

impl Harness {
    fn new(state: State) -> Harness {
        let granted = BTreeSet::from([Scope::Pseudo, Scope::UserOpmode]);
        let (ctx, rx) = Ctx::new_for_test("ccontrol", granted, Some(sid(99)));
        Harness {
            auth: Auth::default(),
            auto: AutoOp::default(),
            ctx,
            rx,
            config: config(),
            tables: tables(),
            state,
            logs: Arc::default(),
            acts: Vec::new(),
        }
    }

    /// Delivers `event` to `auth`, then to `auto_op`, as the module does.
    fn deliver(&mut self, event: NetEvent) {
        let subscriber = Registry::default().with(Capture(Arc::clone(&self.logs)));
        let _guard = tracing::subscriber::set_default(subscriber);
        self.auth
            .handle(&self.ctx, &self.tables, &self.state, &event, 0);
        self.auto.handle(
            &self.ctx,
            &self.config,
            &self.tables,
            &self.state,
            &event,
            0,
        );
    }

    /// The messages sent since the last call (the `UserOpMode` acts are kept for [`Self::confirm_opers`]).
    fn sent(&mut self) -> Vec<Sent> {
        let mut out = Vec::new();
        while let Ok(req) = self.rx.try_recv() {
            let HostRequest::Submit { id, action, .. } = req else {
                continue;
            };
            match action {
                Action::Message {
                    target: MsgTarget::User(s),
                    kind,
                    text,
                    ..
                } => out.push((s.0, kind == MsgKind::Notice, text)),
                Action::UserOpMode { target, .. } => self.acts.push((id, target)),
                _ => {}
            }
        }
        out
    }

    /// The msgchan lines logged since the last call.
    fn logs(&self) -> Vec<String> {
        std::mem::take(&mut *self.logs.lock().unwrap())
    }

    fn connect(&mut self, session: u128) {
        let nick = self.state.users[&sid(session)].nick.clone();
        self.deliver(NetEvent::UserConnected {
            session: sid(session),
            nick,
            kind: rustworld_core::ConnectKind::Live,
        });
    }

    /// Logs `session` in to `account` with `id`, or out.
    fn login(&mut self, session: u128, account: Option<(&str, u64)>) {
        let user = self.state.users.get_mut(&sid(session)).unwrap();
        user.account = account.map(|(a, _)| a.to_owned());
        user.account_meta.id = account.map_or(0, |(_, id)| id);
        self.deliver(NetEvent::AccountChange {
            session: sid(session),
            account: account.map(|(a, _)| a.to_owned()),
        });
    }

    /// Makes `session` an IRC operator (by `OPER`) and delivers the `OperChange`.
    fn oper_up(&mut self, session: u128) {
        self.state.users.get_mut(&sid(session)).unwrap().oper = Some(OperGrant::Service {
            class: "oper".into(),
            scope: None,
        });
        self.deliver(NetEvent::OperChange {
            session: sid(session),
            oper: true,
        });
    }

    fn quit(&mut self, session: u128) {
        let user = self.state.users.remove(&sid(session)).unwrap();
        self.deliver(NetEvent::UserQuit {
            session: sid(session),
            nick: user.nick,
            reason: "Quit".into(),
            hinted: true,
        });
    }

    /// Confirms `auto_op`'s `+o` acts as ircu3 applies them (this member's grant), each followed by its outcome and
    /// the `OperChange` the network shows.
    fn confirm_opers(&mut self) {
        self.sent();
        for (id, target) in std::mem::take(&mut self.acts) {
            self.state.users.get_mut(&target).unwrap().oper = Some(OperGrant::ServiceMember {
                class: "admin".into(),
                by: ServerId(7),
            });
            self.deliver(NetEvent::ActionOutcome {
                id,
                outcome: Outcome::Confirmed,
            });
            self.deliver(NetEvent::OperChange {
                session: target,
                oper: true,
            });
        }
    }
}

fn notice(session: u128, text: &str) -> Sent {
    (session, true, text.to_owned())
}

const ALICE_OK: &str = "Authentication successful as alice! ";
const ALICE_LOG: &str = "(alice) - alice!a@a.example - AUTHENTICATED (hub.example.net)";

/// ccontrol.cc:1659-1661 (handleNewClient: `+r`) and 1584-1585, 1613-1614: a client connecting logged in as an oper,
/// an IRC operator, is told and the msgchan gets the line.
#[tokio::test]
async fn connecting_logged_in_as_an_irc_operator_authenticates() {
    let mut h = Harness::new(users().build());
    h.connect(1);
    assert_eq!(h.sent(), [notice(1, ALICE_OK)]);
    assert_eq!(h.logs(), [ALICE_LOG]);
}

/// ccontrol.cc:1242 (OnAccount): a login after connecting.
#[tokio::test]
async fn a_login_after_connecting_authenticates() {
    let mut h = Harness::new(users().build());
    h.login(3, None);
    h.oper_up(3);
    assert!(h.sent().is_empty());
    h.login(3, Some(("bob", 2)));
    assert_eq!(h.sent(), [notice(3, "Authentication successful as bob! ")]);
    assert_eq!(
        h.logs(),
        ["(bob) - carol!c@c.example - AUTHENTICATED (hub.example.net)"]
    );
}

/// ccontrol.cc:1553-1559: a client that is not an IRC operator needs a host mask, which RustWorld does not port;
/// ccontrol.cc:1236-1240 (OnOper): once opered it is authenticated.
#[tokio::test]
async fn a_non_operator_is_authenticated_once_opered() {
    let mut h = Harness::new(users().build());
    h.connect(2);
    assert!(h.sent().is_empty());
    assert!(h.logs().is_empty());
    h.oper_up(2);
    assert_eq!(h.sent(), [notice(2, ALICE_OK)]);
    assert_eq!(
        h.logs(),
        ["(alice) - alice2!a2@b.example - AUTHENTICATED (hub.example.net)"]
    );
}

/// An oper with auto_op: auto_op opers the client (its REMOTE OPER line), then the OperChange authenticates it
/// (ccontrol.cc:1236-1240). The REMOTE OPER line is logged once, by auto_op.
#[tokio::test]
async fn a_client_auto_op_opers_is_then_authenticated() {
    let mut h = Harness::new(users().build());
    h.tables.opers.get_mut("alice").unwrap().auto_op = true;
    h.connect(2);
    assert!(h.sent().is_empty());
    h.confirm_opers();
    assert_eq!(h.sent(), [notice(2, ALICE_OK)]);
    let logs = h.logs();
    assert_eq!(
        logs,
        [
            "(alice) - alice2!a2@b.example - REMOTE OPER (+o admin)",
            "(alice) - alice2!a2@b.example - AUTHENTICATED (hub.example.net)",
        ]
    );
}

/// ccontrol.cc:1593-1612: a second client of the same oper is told the clients already authenticated, each of them is
/// told of the new one.
#[tokio::test]
async fn a_second_client_is_told_of_the_first_and_the_first_of_it() {
    let mut h = Harness::new(
        users()
            .user(5, "alice3", "a3", "e.example", "10.0.0.5")
            .account(5, "alice", 1, 0)
            .oper(5, "oper")
            .build(),
    );
    h.state.users.get_mut(&sid(5)).unwrap().owner.server = ServerId(2);
    h.connect(5);
    h.connect(1);
    h.sent();
    h.logs();
    h.oper_up(2);
    assert_eq!(
        h.sent(),
        [
            notice(2, ALICE_OK),
            notice(
                2,
                "The following clients are already authenticated as alice:"
            ),
            notice(
                1,
                "New authentification as you (alice) by alice2!a2@b.example"
            ),
            notice(2, "    alice!a@a.example (hub.*)"),
            notice(
                5,
                "New authentification as you (alice) by alice2!a2@b.example"
            ),
            notice(2, "    alice3!a3@e.example (leaf.*)"),
        ]
    );
    assert_eq!(
        h.logs(),
        ["(alice) - alice2!a2@b.example - AUTHENTICATED (hub.example.net)"]
    );
}

/// ccontrol.cc:1586-1590: a suspended oper is authenticated and told so.
#[tokio::test]
async fn a_suspended_oper_is_told_it_is_suspended() {
    let mut h = Harness::new(users().build());
    h.tables.opers.get_mut("alice").unwrap().suspended_until = Some(i64::MAX);
    h.connect(1);
    assert_eq!(
        h.sent(),
        [notice(
            1,
            "Authentication successful as alice, however you are currently suspended "
        )]
    );
    assert_eq!(h.logs(), [ALICE_LOG]);
}

/// ccontrol.cc:984-1005: the notices honour the oper's use_notice flag.
#[tokio::test]
async fn an_oper_without_use_notice_gets_privmsgs() {
    let mut h = Harness::new(users().build());
    h.tables.opers.get_mut("alice").unwrap().use_notice = false;
    h.connect(1);
    assert_eq!(h.sent(), [(1, false, ALICE_OK.to_owned())]);
}

/// ccontrol.cc:1541-1550: an account ID other than the stored one is nobody; an oper with no ID stored is nobody's
/// either (RustWorld never binds one).
#[tokio::test]
async fn an_account_id_mismatch_authenticates_nobody() {
    let mut h = Harness::new(users().build());
    h.connect(4);
    h.tables.opers.get_mut("alice").unwrap().account_id = None;
    h.connect(1);
    h.deliver(NetEvent::Ready);
    assert!(h.sent().is_empty());
    assert!(h.logs().is_empty());
}

/// ccontrol.cc:1560 (IsAuth): an authenticated client is not authenticated again by a later trigger.
#[tokio::test]
async fn a_session_is_told_once() {
    let mut h = Harness::new(users().build());
    h.connect(1);
    h.login(1, Some(("alice", 1)));
    h.oper_up(1);
    h.deliver(NetEvent::Resync);
    h.deliver(NetEvent::Ready);
    assert_eq!(h.sent(), [notice(1, ALICE_OK)]);
    assert_eq!(h.logs(), [ALICE_LOG]);
}

/// handleNewClient during the burst: every client present at Ready; after LinkLost the set is gone (GNUWorld loses
/// the split clients), so the next Ready authenticates again.
#[tokio::test]
async fn ready_authenticates_everyone_and_again_after_link_lost() {
    let mut h = Harness::new(users().oper(2, "oper").build());
    h.deliver(NetEvent::Ready);
    assert_eq!(
        h.sent(),
        [
            notice(1, ALICE_OK),
            notice(2, ALICE_OK),
            notice(
                2,
                "The following clients are already authenticated as alice:"
            ),
            notice(
                1,
                "New authentification as you (alice) by alice2!a2@b.example"
            ),
            notice(2, "    alice!a@a.example (hub.*)"),
        ]
    );
    h.logs();
    h.deliver(NetEvent::LinkLost {
        reason: "test".into(),
    });
    h.deliver(NetEvent::Resync);
    h.deliver(NetEvent::Ready);
    assert_eq!(h.sent().len(), 5);
    assert_eq!(h.logs().len(), 2);
}

/// A hot upgrade carries the set: the next process's Ready tells nobody again.
#[tokio::test]
async fn a_hot_upgrade_does_not_tell_again() {
    let mut h = Harness::new(users().build());
    h.deliver(NetEvent::Ready);
    assert_eq!(h.sent(), [notice(1, ALICE_OK)]);
    let bytes = save(&h.auth.shared()).unwrap();
    let mut next = Harness::new(users().build());
    restore(&next.auth.shared(), STATE_VERSION, &bytes).unwrap();
    next.deliver(NetEvent::Resync);
    next.deliver(NetEvent::Ready);
    next.connect(1);
    assert!(next.sent().is_empty());
    assert!(next.logs().is_empty());
    assert!(restore(&next.auth.shared(), STATE_VERSION + 1, &bytes).is_err());
}

/// The runner (the instance the core runs) saves and restores the set.
#[tokio::test]
async fn the_runner_hands_the_set_over() {
    let mut h = Harness::new(users().build());
    h.connect(1);
    let bytes = save(&h.auth.shared()).unwrap();
    let mut runner = crate::runner::Runner::new(config());
    runner.restore_state(STATE_VERSION, &bytes).unwrap();
    assert_eq!(runner.save_state(), Some((STATE_VERSION, bytes)));
}

/// deAuthUser on quit and logout: the session leaves the set, so it is no longer listed, and a new login is told again.
#[tokio::test]
async fn quit_and_logout_leave_the_set() {
    let mut h = Harness::new(users().oper(2, "oper").build());
    h.connect(1);
    h.connect(2);
    h.sent();
    h.login(2, None);
    h.login(2, Some(("alice", 1)));
    assert_eq!(
        h.sent(),
        [
            notice(2, ALICE_OK),
            notice(
                2,
                "The following clients are already authenticated as alice:"
            ),
            notice(
                1,
                "New authentification as you (alice) by alice2!a2@b.example"
            ),
            notice(2, "    alice!a@a.example (hub.*)"),
        ]
    );
    h.quit(1);
    h.login(2, None);
    h.login(2, Some(("alice", 1)));
    assert_eq!(h.sent(), [notice(2, ALICE_OK)]);
}
