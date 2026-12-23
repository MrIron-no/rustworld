//! Tests of `auto_op` against a test host: the acts it submits for each event, and what it logs.

use std::sync::{Arc, Mutex};

use ircu3_core::netconfig::{NetConfig, NetMember, NetRole};
use rustworld_core::HostRequest;
use rustworld_mesh::testkit::{StateBuilder, sid};
use tokio::sync::mpsc;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{Layer, Registry};

use super::*;
use crate::store::Oper;

/// This member's id in [`netconfig`]; the test host's member name is `test.member`.
const OWN: ServerId = ServerId(7);
/// Another service member.
const OTHER: ServerId = ServerId(8);

const CONFIG: &str = r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"

[oper_classes]
oper = "oper"
admin = "admin"
smt = "admin"
coder = "admin"
"##;

fn config() -> Config {
    Config::parse(&toml::from_str(CONFIG).unwrap()).unwrap()
}

fn member(id: ServerId, name: &str, role: NetRole) -> NetMember {
    NetMember {
        id,
        name: name.into(),
        role,
        votes: u16::from(role != NetRole::Service),
        address: None,
        cert_sha256: vec!["0".repeat(64)],
        key_sha256: Vec::new(),
        client_address: None,
    }
}

/// A network config naming this member (`test.member`, 7) with a grant of `scopes` and `classes`.
fn netconfig(scopes: &[GrantScope], classes: &[&str]) -> NetConfig {
    NetConfig {
        version: 1,
        name: "testnet".into(),
        admin_key: [0; 32],
        members: vec![
            member(ServerId(1), "hub.example.net", NetRole::Hub),
            member(OWN, "test.member", NetRole::Service),
            member(OTHER, "other.member", NetRole::Service),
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
            oper_classes: classes.iter().map(|c| (*c).to_owned()).collect(),
            ..ServiceGrant::new("test.member", scopes)
        }],
    }
}

fn granting() -> NetConfig {
    netconfig(&[GrantScope::UserOpmode], &["oper", "admin", "helper"])
}

fn oper(account: &str, level: Level, auto_op: bool) -> Oper {
    Oper {
        id: 1,
        account: account.to_owned(),
        // Bound to the account's ID on the test network: alice 1, bob 2, uma 3, dave 4, eve 5.
        account_id: Some(match account {
            "alice" => 1,
            "bob" => 2,
            "uma" => 3,
            "dave" => 4,
            _ => 5,
        }),
        level: level.as_i16(),
        server: None,
        need_op: true,
        auto_op,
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

/// `alice` a CODER, `bob` an OPER and `uma` a UHS, all with `auto_op`; `dave` an ADMIN without.
fn tables() -> Snapshot {
    let mut t = Snapshot::default();
    for o in [
        oper("alice", Level::Coder, true),
        oper("bob", Level::Oper, true),
        oper("uma", Level::Uhs, true),
        oper("dave", Level::Admin, false),
    ] {
        t.opers.insert(o.account.clone(), o);
    }
    t
}

/// What a module load sees and submits.
struct Harness {
    auto: AutoOp,
    ctx: Ctx,
    rx: mpsc::Receiver<HostRequest>,
    config: Config,
    tables: Snapshot,
    state: State,
    logs: Arc<Mutex<Vec<(tracing::Level, String)>>>,
}

struct Capture(Arc<Mutex<Vec<(tracing::Level, String)>>>);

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

impl<S: tracing::Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        if event.metadata().target() == "module::ccontrol" {
            let mut m = Message(String::new());
            event.record(&mut m);
            self.0
                .lock()
                .unwrap()
                .push((*event.metadata().level(), m.0));
        }
    }
}

impl Harness {
    fn new(state: State) -> Harness {
        Harness::granted(state, BTreeSet::from([Scope::Pseudo, Scope::UserOpmode]))
    }

    fn granted(state: State, granted: BTreeSet<Scope>) -> Harness {
        let (ctx, rx) = Ctx::new_for_test("ccontrol", granted, Some(sid(99)));
        Harness {
            auto: AutoOp::default(),
            ctx,
            rx,
            config: config(),
            tables: tables(),
            state,
            logs: Arc::default(),
        }
    }

    /// Delivers `event` over the current state and tables.
    fn deliver(&mut self, event: NetEvent) {
        let subscriber = Registry::default().with(Capture(Arc::clone(&self.logs)));
        let _guard = tracing::subscriber::set_default(subscriber);
        self.auto.handle(
            &self.ctx,
            &self.config,
            &self.tables,
            &self.state,
            &event,
            0,
        );
    }

    /// The acts submitted since the last call, with their ids.
    fn acts(&mut self) -> Vec<(ActionId, SessionId, UserOpMode)> {
        let mut out = Vec::new();
        while let Ok(req) = self.rx.try_recv() {
            if let HostRequest::Submit {
                id,
                action: Action::UserOpMode { target, mode },
                ..
            } = req
            {
                out.push((id, target, mode));
            }
        }
        out
    }

    /// The acts submitted since the last call, without their ids.
    fn modes(&mut self) -> Vec<(SessionId, UserOpMode)> {
        self.acts().into_iter().map(|(_, s, m)| (s, m)).collect()
    }

    /// The acts submitted since the last call for `sessions`, without their ids.
    fn modes_of(&mut self, sessions: &[u128]) -> Vec<(SessionId, UserOpMode)> {
        let sessions: Vec<SessionId> = sessions.iter().map(|n| sid(*n)).collect();
        self.modes()
            .into_iter()
            .filter(|(s, _)| sessions.contains(s))
            .collect()
    }

    /// The log lines since the last call.
    fn logs(&self) -> Vec<(tracing::Level, String)> {
        std::mem::take(&mut *self.logs.lock().unwrap())
    }

    /// Answers `id` with `outcome`; on a confirmed act, applies it to the state as ircu3 does (this member's grant).
    fn answer(&mut self, id: ActionId, target: SessionId, mode: &UserOpMode, outcome: Outcome) {
        if outcome == Outcome::Confirmed {
            let user = self.state.users.get_mut(&target).unwrap();
            match mode {
                UserOpMode::Oper { class } => {
                    let class = class.clone().unwrap_or_else(|| "oper".to_owned());
                    let ours =
                        matches!(user.oper, Some(OperGrant::ServiceMember { by, .. }) if by == OWN);
                    if user.oper.is_none() || ours {
                        user.oper = Some(OperGrant::ServiceMember { class, by: OWN });
                    }
                }
                UserOpMode::Deoper => user.oper = None,
                UserOpMode::HideHost => {}
            }
        }
        self.deliver(NetEvent::ActionOutcome { id, outcome });
    }

    /// Confirms every act submitted since the last call (applying them); returns them.
    fn confirm_all(&mut self) -> Vec<(SessionId, UserOpMode)> {
        let acts = self.acts();
        for (id, target, mode) in &acts {
            self.answer(*id, *target, mode, Outcome::Confirmed);
        }
        acts.into_iter().map(|(_, s, m)| (s, m)).collect()
    }

    /// Logs `session` in to `account` (its ID as the test network has it, through the oper's binding) or out.
    fn set_account(&mut self, session: u128, account: Option<&str>) {
        let id = account
            .and_then(|a| self.tables.opers.get(a))
            .and_then(|o| o.account_id)
            .map_or(0, |id| u64::try_from(id).unwrap());
        let user = self.state.users.get_mut(&sid(session)).unwrap();
        user.account = account.map(str::to_owned);
        user.account_meta.id = id;
        self.deliver(NetEvent::AccountChange {
            session: sid(session),
            account: account.map(str::to_owned),
        });
    }

    /// Changes the oper `account` in the tables, then delivers an unrelated event (as the end of a command would).
    fn change_oper(&mut self, account: &str, f: impl FnOnce(&mut Oper)) {
        f(self.tables.opers.get_mut(account).unwrap());
        self.deliver(NetEvent::Timer { id: 1 });
    }
}

fn oper_as(class: Option<&str>) -> UserOpMode {
    UserOpMode::Oper {
        class: class.map(str::to_owned),
    }
}

/// Users 1 `alice` (CODER), 2 `bob` (OPER), 3 `uma` (UHS), 4 `dave` (ADMIN, no auto_op), 5 `eve` (no oper account),
/// 6 `carol` (no account); none an IRC operator. The network config grants this member `user.opmode`.
fn users() -> StateBuilder {
    StateBuilder::new()
        .user(1, "alice", "a", "a.example", "10.0.0.1")
        .account(1, "alice", 1, 0)
        .user(2, "bob", "b", "b.example", "10.0.0.2")
        .account(2, "bob", 2, 0)
        .user(3, "uma", "u", "u.example", "10.0.0.3")
        .account(3, "uma", 3, 0)
        .user(4, "dave", "d", "d.example", "10.0.0.4")
        .account(4, "dave", 4, 0)
        .user(5, "eve", "e", "e.example", "10.0.0.5")
        .account(5, "eve", 5, 0)
        .user(6, "carol", "c", "c.example", "10.0.0.6")
        .netconfig(granting())
}

#[tokio::test]
async fn ready_opers_the_auto_op_opers_present_with_the_class_of_their_level() {
    let mut h = Harness::new(users().build());
    h.deliver(NetEvent::Ready);
    assert_eq!(
        h.modes(),
        [
            (sid(1), oper_as(Some("admin"))),
            (sid(2), oper_as(Some("oper"))),
            // UHS has no entry: the fallback class.
            (sid(3), oper_as(Some("oper"))),
        ]
    );
    // A resync before the outcomes asks nothing twice.
    h.deliver(NetEvent::Resync);
    assert!(h.modes().is_empty());
}

#[tokio::test]
async fn a_user_connecting_or_logging_in_with_an_oper_account_is_opered() {
    let mut h = Harness::new(users().build());
    h.deliver(NetEvent::UserConnected {
        session: sid(1),
        nick: "alice".into(),
        kind: rustworld_core::ConnectKind::Live,
    });
    assert_eq!(h.modes(), [(sid(1), oper_as(Some("admin")))]);
    // carol logs in as bob.
    h.set_account(6, Some("bob"));
    assert_eq!(h.modes(), [(sid(6), oper_as(Some("oper")))]);
    // eve has no oper account, dave no auto_op: nothing.
    h.deliver(NetEvent::UserConnected {
        session: sid(5),
        nick: "eve".into(),
        kind: rustworld_core::ConnectKind::Live,
    });
    h.set_account(4, Some("dave"));
    assert!(h.modes().is_empty());
}

#[tokio::test]
async fn a_confirmed_oper_is_logged_like_gnuworlds_remote_oper() {
    let mut h = Harness::new(users().build());
    h.deliver(NetEvent::UserConnected {
        session: sid(1),
        nick: "alice".into(),
        kind: rustworld_core::ConnectKind::Live,
    });
    // The runner is told to pass its outcome on, until it came.
    let acts = h.acts();
    assert_eq!(*lock_wanted(&h.auto.wanted), BTreeSet::from([acts[0].0]));
    for (id, target, mode) in &acts {
        h.answer(*id, *target, mode, Outcome::Confirmed);
    }
    assert!(lock_wanted(&h.auto.wanted).is_empty());
    assert_eq!(
        h.logs(),
        [(
            tracing::Level::INFO,
            "(alice) - alice!a@a.example - REMOTE OPER (+o admin)".to_owned()
        )]
    );
}

#[tokio::test]
async fn operators_suspended_opers_and_users_without_accounts_are_left_alone() {
    let mut h = Harness::new(
        users()
            .oper(1, "admin")
            .user(7, "ann", "n", "n.example", "10.0.0.7")
            .account(7, "alice", 1, 0)
            .build(),
    );
    h.state.users.get_mut(&sid(7)).unwrap().oper = Some(OperGrant::ServiceMember {
        class: "helper".into(),
        by: OTHER,
    });
    h.tables.opers.get_mut("bob").unwrap().suspended_until = Some(i64::MAX);
    h.deliver(NetEvent::Ready);
    // alice and ann are operators already (OPER, another service), bob is suspended, carol has no account.
    assert_eq!(h.modes(), [(sid(3), oper_as(Some("oper")))]);
}

#[tokio::test]
async fn a_level_change_re_classes_a_user_it_opered() {
    let mut h = Harness::new(users().build());
    h.deliver(NetEvent::UserConnected {
        session: sid(2),
        nick: "bob".into(),
        kind: rustworld_core::ConnectKind::Live,
    });
    h.confirm_all();
    h.logs();
    h.change_oper("bob", |o| o.level = Level::Admin.as_i16());
    assert_eq!(h.confirm_all(), [(sid(2), oper_as(Some("admin")))]);
    assert_eq!(
        h.logs(),
        [(
            tracing::Level::INFO,
            "(bob) - bob!b@b.example - REMOTE OPER class changed to admin".to_owned()
        )]
    );
    // Another change to a level of the same class changes nothing.
    h.change_oper("bob", |o| o.level = Level::Smt.as_i16());
    assert!(h.modes().is_empty());
    // To a level without an entry: the fallback class, `oper`.
    h.change_oper("bob", |o| o.level = Level::Uhs.as_i16());
    assert_eq!(h.modes(), [(sid(2), oper_as(Some("oper")))]);
}

/// Opers `alice` (session 1) and confirms it.
fn alice_opered() -> Harness {
    let mut h = Harness::new(users().build());
    h.deliver(NetEvent::UserConnected {
        session: sid(1),
        nick: "alice".into(),
        kind: rustworld_core::ConnectKind::Live,
    });
    h.confirm_all();
    h.logs();
    h
}

#[tokio::test]
async fn logging_out_or_changing_the_account_deopers() {
    let mut h = alice_opered();
    h.set_account(1, None);
    assert_eq!(h.confirm_all(), [(sid(1), UserOpMode::Deoper)]);
    assert_eq!(
        h.logs(),
        [(
            tracing::Level::INFO,
            "(alice) - alice!a@a.example - REMOTE DEOPER (-o): logged out".to_owned()
        )]
    );

    let mut h = alice_opered();
    h.set_account(1, Some("eve"));
    assert_eq!(h.confirm_all(), [(sid(1), UserOpMode::Deoper)]);
    assert_eq!(
        h.logs(),
        [(
            tracing::Level::INFO,
            "(alice) - alice!a@a.example - REMOTE DEOPER (-o): account changed".to_owned()
        )]
    );

    // To another auto_op oper's account: re-classed for that oper instead.
    let mut h = alice_opered();
    h.set_account(1, Some("bob"));
    assert_eq!(h.modes(), [(sid(1), oper_as(Some("oper")))]);
}

#[tokio::test]
async fn removal_suspension_and_auto_op_off_deoper() {
    for (change, why) in [
        (
            Box::new(|h: &mut Harness| {
                h.tables.opers.remove("alice");
                h.deliver(NetEvent::Timer { id: 1 });
            }) as Box<dyn Fn(&mut Harness)>,
            "no longer an oper",
        ),
        (
            Box::new(|h: &mut Harness| {
                h.change_oper("alice", |o| o.suspended_until = Some(i64::MAX));
            }),
            "suspended",
        ),
        (
            Box::new(|h: &mut Harness| h.change_oper("alice", |o| o.auto_op = false)),
            "auto_op off",
        ),
    ] {
        let mut h = alice_opered();
        change(&mut h);
        assert_eq!(h.confirm_all(), [(sid(1), UserOpMode::Deoper)], "{why}");
        assert_eq!(
            h.logs(),
            [(
                tracing::Level::INFO,
                format!("(alice) - alice!a@a.example - REMOTE DEOPER (-o): {why}")
            )]
        );
    }
}

#[tokio::test]
async fn operators_it_did_not_oper_are_never_deopered() {
    let mut h = Harness::new(
        users()
            .oper(1, "admin")
            .user(7, "ann", "n", "n.example", "10.0.0.7")
            .account(7, "bob", 2, 0)
            .build(),
    );
    h.state.users.get_mut(&sid(7)).unwrap().oper = Some(OperGrant::ServiceMember {
        class: "helper".into(),
        by: OTHER,
    });
    h.deliver(NetEvent::Ready);
    h.modes();
    h.change_oper("alice", |o| o.auto_op = false);
    h.change_oper("bob", |o| o.suspended_until = Some(i64::MAX));
    h.set_account(1, None);
    h.set_account(7, None);
    assert!(h.modes().is_empty());
}

#[tokio::test]
async fn a_reload_recognises_its_own_grants_from_the_network() {
    // A fresh load: alice holds an operator grant of this member, given by an earlier load.
    let mut h = Harness::new(users().build());
    h.state.users.get_mut(&sid(1)).unwrap().oper = Some(OperGrant::ServiceMember {
        class: "admin".into(),
        by: OWN,
    });
    h.deliver(NetEvent::Ready);
    // Not opered again; bob and uma are.
    assert_eq!(
        h.modes(),
        [
            (sid(2), oper_as(Some("oper"))),
            (sid(3), oper_as(Some("oper")))
        ]
    );
    h.change_oper("alice", |o| o.auto_op = false);
    assert_eq!(h.modes(), [(sid(1), UserOpMode::Deoper)]);
}

#[tokio::test]
async fn a_user_who_drops_the_status_is_not_opered_again_until_recognised_again() {
    let mut h = alice_opered();
    h.state.users.get_mut(&sid(1)).unwrap().oper = None;
    h.deliver(NetEvent::OperChange {
        session: sid(1),
        oper: false,
    });
    h.change_oper("alice", |o| o.level = Level::Oper.as_i16());
    h.change_oper("alice", |o| o.auto_op = false);
    assert!(h.modes().is_empty());
    h.change_oper("alice", |o| o.auto_op = true);
    assert!(h.modes().is_empty());
    // Recognised again (a resync).
    h.deliver(NetEvent::Resync);
    assert_eq!(h.modes_of(&[1]), [(sid(1), oper_as(Some("oper")))]);
}

#[tokio::test]
async fn a_quit_forgets_the_session() {
    let mut h = alice_opered();
    h.state.users.remove(&sid(1));
    h.deliver(NetEvent::UserQuit {
        session: sid(1),
        nick: "alice".into(),
        reason: "bye".into(),
        hinted: true,
    });
    h.change_oper("alice", |o| o.auto_op = false);
    assert!(h.modes().is_empty());
    assert!(h.auto.opered.is_empty());
}

#[tokio::test]
async fn a_refused_class_is_logged_once_and_not_asked_again() {
    let mut h = Harness::new(users().user(7, "al2", "a", "a.example", "10.0.0.1").build());
    h.deliver(NetEvent::UserConnected {
        session: sid(1),
        nick: "alice".into(),
        kind: rustworld_core::ConnectKind::Live,
    });
    h.set_account(7, Some("alice"));
    let refused = Outcome::Refused("refused: service: operator class not granted".into());
    for (id, target, mode) in h.acts() {
        h.answer(id, target, &mode, refused.clone());
    }
    assert_eq!(
        h.logs(),
        [(
            tracing::Level::WARN,
            "auto_op: +o admin refused: refused: service: operator class not granted".to_owned()
        )]
    );
    // Not asked again for that class...
    h.deliver(NetEvent::Resync);
    assert!(h.modes_of(&[1, 7]).is_empty());
    // ...until the oper's class changes.
    h.change_oper("alice", |o| o.level = Level::Oper.as_i16());
    h.deliver(NetEvent::Resync);
    assert_eq!(
        h.modes_of(&[1, 7]),
        [
            (sid(1), oper_as(Some("oper"))),
            (sid(7), oper_as(Some("oper")))
        ]
    );
}

#[tokio::test]
async fn a_refused_re_class_keeps_the_user_as_it_was() {
    let mut h = alice_opered();
    h.change_oper("alice", |o| o.level = Level::Oper.as_i16());
    for (id, target, mode) in h.acts() {
        h.answer(id, target, &mode, Outcome::Refused("no".into()));
    }
    assert_eq!(h.auto.opered[&sid(1)].class.as_deref(), Some("admin"));
    // Still this module's: switching auto_op off deopers it.
    h.change_oper("alice", |o| o.auto_op = false);
    assert_eq!(h.modes(), [(sid(1), UserOpMode::Deoper)]);
}

#[tokio::test]
async fn without_the_instance_scope_it_is_inert_and_warns_once() {
    let mut h = Harness::granted(users().build(), BTreeSet::from([Scope::Pseudo]));
    h.deliver(NetEvent::Ready);
    h.deliver(NetEvent::Resync);
    h.deliver(NetEvent::UserConnected {
        session: sid(1),
        nick: "alice".into(),
        kind: rustworld_core::ConnectKind::Live,
    });
    assert!(h.modes().is_empty());
    assert_eq!(
        h.logs(),
        [(
            tracing::Level::WARN,
            "auto_op is inert: the instance is not granted the user.opmode scope (its [[module]] entry's old `scopes` key leaves it out)"
                .to_owned()
        )]
    );
}

#[tokio::test]
async fn without_the_network_grant_it_is_inert_and_warns_once() {
    for (config, why) in [
        (
            netconfig(&[GrantScope::Pseudo], &["oper"]),
            "the member's grant lacks the user.opmode scope",
        ),
        (
            netconfig(&[GrantScope::UserOpmode], &[]),
            "the member's grant lists no oper_classes",
        ),
        (
            NetConfig {
                services: Vec::new(),
                ..granting()
            },
            "the network config has no service grant for test.member",
        ),
    ] {
        let mut h = Harness::new(users().netconfig(config).build());
        h.deliver(NetEvent::Ready);
        h.deliver(NetEvent::NetConfigChanged { version: 2 });
        assert!(h.modes().is_empty(), "{why}");
        assert_eq!(
            h.logs(),
            [(tracing::Level::WARN, format!("auto_op is inert: {why}"))]
        );
    }
}

#[tokio::test]
async fn no_warning_when_no_oper_has_auto_op() {
    let mut h = Harness::granted(users().build(), BTreeSet::from([Scope::Pseudo]));
    for o in h.tables.opers.values_mut() {
        o.auto_op = false;
    }
    h.deliver(NetEvent::Ready);
    assert!(h.logs().is_empty());
    // Switched on later: warned then.
    h.change_oper("bob", |o| o.auto_op = true);
    assert_eq!(h.logs().len(), 1);
}

#[tokio::test]
async fn without_a_network_config_it_goes_by_the_sessions_it_opered() {
    let mut h = Harness::new(users().oper(4, "admin").build());
    h.state.network = None;
    h.deliver(NetEvent::Ready);
    let acts = h.confirm_all();
    assert_eq!(acts.len(), 3);
    // dave's grant is a service grant (not this member's), and alice's is this member's by the record.
    h.change_oper("dave", |o| o.auto_op = true);
    h.change_oper("dave", |o| o.auto_op = false);
    h.change_oper("alice", |o| o.auto_op = false);
    assert_eq!(h.modes(), [(sid(1), UserOpMode::Deoper)]);
}

/// Connects `alice` (session 1), whose `+o` is left awaiting its outcome; returns the act.
fn alice_oper_pending() -> (Harness, (ActionId, SessionId, UserOpMode)) {
    let mut h = Harness::new(users().build());
    h.deliver(NetEvent::UserConnected {
        session: sid(1),
        nick: "alice".into(),
        kind: rustworld_core::ConnectKind::Live,
    });
    let mut acts = h.acts();
    assert_eq!(acts.len(), 1);
    (h, acts.remove(0))
}

#[tokio::test]
async fn a_logout_while_the_oper_is_in_flight_deopers_once_it_is_confirmed() {
    let (mut h, (id, target, mode)) = alice_oper_pending();
    h.set_account(1, None);
    assert!(h.modes().is_empty());
    h.answer(id, target, &mode, Outcome::Confirmed);
    assert_eq!(h.modes(), [(sid(1), UserOpMode::Deoper)]);
}

#[tokio::test]
async fn an_oper_removed_while_its_oper_is_in_flight_is_deopered_once_it_is_confirmed() {
    let (mut h, (id, target, mode)) = alice_oper_pending();
    h.tables.opers.remove("alice");
    h.deliver(NetEvent::Timer { id: 1 });
    assert!(h.modes().is_empty());
    h.answer(id, target, &mode, Outcome::Confirmed);
    assert_eq!(h.modes(), [(sid(1), UserOpMode::Deoper)]);
}

#[tokio::test]
async fn a_logout_while_a_re_class_is_in_flight_deopers_once_it_is_refused() {
    let mut h = alice_opered();
    h.change_oper("alice", |o| o.level = Level::Oper.as_i16());
    let acts = h.acts();
    assert_eq!(acts.len(), 1);
    h.set_account(1, None);
    assert!(h.modes().is_empty());
    for (id, target, mode) in acts {
        h.answer(id, target, &mode, Outcome::Refused("no".into()));
    }
    assert_eq!(h.modes(), [(sid(1), UserOpMode::Deoper)]);
}

#[tokio::test]
async fn a_refused_deoper_is_not_asked_again_at_once() {
    let mut h = alice_opered();
    h.set_account(1, None);
    for (id, target, mode) in h.acts() {
        h.answer(id, target, &mode, Outcome::Refused("no".into()));
    }
    assert!(h.modes().is_empty());
}

#[tokio::test]
async fn a_timed_out_oper_is_sent_again() {
    let (mut h, (id, target, mode)) = alice_oper_pending();
    h.answer(id, target, &mode, Outcome::TimedOut);
    assert_eq!(h.modes(), [(sid(1), oper_as(Some("admin")))]);
    assert_eq!(lock_wanted(&h.auto.wanted).len(), 1);
}

#[tokio::test]
async fn a_timed_out_oper_after_a_logout_is_not_sent_again() {
    let (mut h, (id, target, mode)) = alice_oper_pending();
    h.set_account(1, None);
    h.answer(id, target, &mode, Outcome::TimedOut);
    assert!(h.modes().is_empty());
    assert!(h.auto.opered.is_empty());
}

#[tokio::test]
async fn a_timed_out_deoper_is_sent_again() {
    let mut h = alice_opered();
    h.set_account(1, None);
    for (id, target, mode) in h.acts() {
        h.answer(id, target, &mode, Outcome::TimedOut);
    }
    assert_eq!(h.modes(), [(sid(1), UserOpMode::Deoper)]);
}

#[tokio::test]
async fn with_only_coder_classed_the_other_levels_get_the_fallback_class() {
    // The grant `rustworld grant` prints for this config: the fallback first, then the configured class.
    let state = users()
        .netconfig(netconfig(&[GrantScope::UserOpmode], &["oper", "net-admin"]))
        .build();
    let mut h = Harness::new(state);
    h.config = Config::parse(
        &toml::from_str(&CONFIG.replace(
            "[oper_classes]\noper = \"oper\"\nadmin = \"admin\"\nsmt = \"admin\"\ncoder = \"admin\"",
            "[oper_classes]\ncoder = \"net-admin\"",
        ))
        .unwrap(),
    )
    .unwrap();
    h.deliver(NetEvent::Ready);
    assert_eq!(
        h.modes(),
        [
            (sid(1), oper_as(Some("net-admin"))),
            (sid(2), oper_as(Some(crate::config::FALLBACK_OPER_CLASS))),
            (sid(3), oper_as(Some(crate::config::FALLBACK_OPER_CLASS))),
        ]
    );
}

/// A class the network grant does not list is not asked for: one WARN names it, and levels whose class the grant
/// lists are still opered.
#[tokio::test]
async fn a_class_the_grant_lacks_is_not_asked_for_and_warned_once() {
    let state = users()
        .netconfig(netconfig(&[GrantScope::UserOpmode], &["admin"]))
        .build();
    let mut h = Harness::new(state);
    h.deliver(NetEvent::Ready);
    // alice (CODER) maps to admin; bob (OPER) and uma (UHS, unmapped) ask for oper, which the grant lacks.
    assert_eq!(h.modes(), [(sid(1), oper_as(Some("admin")))]);
    h.deliver(NetEvent::Resync);
    assert!(h.modes().is_empty());
    let warnings: Vec<String> = h
        .logs
        .lock()
        .unwrap()
        .iter()
        .filter(|(l, m)| *l == tracing::Level::WARN && m.contains("do not list oper"))
        .map(|(_, m)| m.clone())
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
}

/// A user opered with one class whose level changes to a class the grant lacks is deopered, not left with the old
/// (higher) class; it is not opered again at that level.
#[tokio::test]
async fn a_demotion_to_a_class_the_grant_lacks_deopers() {
    let state = users()
        .netconfig(netconfig(&[GrantScope::UserOpmode], &["admin"]))
        .build();
    let mut h = Harness::new(state);
    h.deliver(NetEvent::UserConnected {
        session: sid(1),
        nick: "alice".into(),
        kind: rustworld_core::ConnectKind::Live,
    });
    assert_eq!(h.confirm_all(), [(sid(1), oper_as(Some("admin")))]);
    h.logs();
    // alice drops to UHS: no entry, so `oper`, which the grant lacks.
    h.change_oper("alice", |o| o.level = Level::Uhs.as_i16());
    assert_eq!(h.confirm_all(), [(sid(1), UserOpMode::Deoper)]);
    assert!(
        h.logs()
            .iter()
            .any(|(_, l)| l.contains("REMOTE DEOPER (-o): class oper not granted")),
        "no deoper line"
    );
    h.deliver(NetEvent::Resync);
    assert!(h.modes().is_empty());
}

/// An account names an oper only with the oper's account ID: another ID (a re-registered account), none, or an oper
/// with no ID stored is no oper, and auto_op leaves the user alone.
#[test]
fn the_account_id_must_be_the_opers() {
    let mut tables = tables();
    let state = StateBuilder::new()
        .user(1, "alice", "a", "a.example", "10.0.0.1")
        .account(1, "alice", 1, 0)
        .user(2, "imposter", "i", "i.example", "10.0.0.2")
        .account(2, "alice", 9, 0)
        .user(3, "noid", "n", "n.example", "10.0.0.3")
        .account(3, "alice", 0, 0)
        .build();
    let user = |s: u128| &state.users[&sid(s)];
    assert!(matches!(tables.identify(user(1)), Identity::Oper(o) if o.account == "alice"));
    assert!(matches!(
        tables.identify(user(2)),
        Identity::OtherAccountId(_)
    ));
    assert!(matches!(tables.identify(user(3)), Identity::NoAccountId(_)));
    let config = config();
    assert!(wanted(&config, &tables, user(1), 0).is_some());
    assert!(wanted(&config, &tables, user(2), 0).is_none());
    assert!(wanted(&config, &tables, user(3), 0).is_none());
    // An oper with no ID stored is nobody's.
    tables.opers.get_mut("alice").unwrap().account_id = None;
    assert!(matches!(tables.identify(user(1)), Identity::NotBound(_)));
    assert!(matches!(tables.identify(user(3)), Identity::NoAccountId(_)));
    assert!(wanted(&config, &tables, user(1), 0).is_none());
}

mod confirmed_first;
