//! Tests of the module.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::sync::{Arc, Mutex};

use rustworld_core::{CtxParts, HostRequest};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{MessageId, SessionId};
use tokio::sync::mpsc;
use tracing::field::{Field, Visit};
use tracing::{Event, Level};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{Layer, Registry};

use super::*;

/// The pseudo-user's session.
pub(super) const ME: u128 = 0x10;
/// The sender's session.
pub(super) const USER: u128 = 0x20;

const LISTS: &str =
    "fakehost = [\"clone.example\"]\nfakeuser = [\"bill\"]\nfakeaccount = [\"rwclone1\"]\n";

pub(super) fn table(extra: &str) -> toml::Table {
    toml::from_str(&format!("{LISTS}{extra}")).unwrap()
}

fn access(extra: &str) -> Access {
    Access::new(&Config::parse(&table(extra)).unwrap())
}

pub(super) fn state(oper: bool) -> State {
    let b = StateBuilder::new().user(USER, "someone", "some", "host.example", "10.0.0.1");
    if oper { b.oper(USER, "oper") } else { b }.build()
}

fn message(
    account: Option<&str>,
    target: InboundTarget,
    kind: MsgKind,
    text: &str,
) -> InboundMessage {
    InboundMessage {
        id: MessageId(1),
        from: SessionId(USER),
        from_nick: "someone".to_owned(),
        from_account: account.map(str::to_owned),
        secure: false,
        target,
        kind,
        text: text.to_owned(),
        seen_by: Vec::new(),
    }
}

fn privmsg(account: Option<&str>) -> InboundMessage {
    message(
        account,
        InboundTarget::Pseudo(SessionId(ME)),
        MsgKind::Privmsg,
        "LOADCLONES 5",
    )
}

#[test]
fn permit_user_is_case_insensitive() {
    let a = access("permit_user = [\"MrIron\"]\nallow_opers = false");
    for account in ["MrIron", "mriron", "MRIRON"] {
        assert!(a.allows(Some(account), false), "{account}");
    }
    assert!(!a.allows(Some("other"), false));
    assert!(!a.allows(None, false));
}

#[test]
fn operators_need_allow_opers() {
    assert!(access("").allows(None, true));
    assert!(access("allow_opers = true").allows(Some("other"), true));
    assert!(!access("allow_opers = false").allows(None, true));
    assert!(!access("allow_opers = false").allows(Some("other"), true));
    assert!(access("permit_user = [\"mriron\"]\nallow_opers = false").allows(Some("MrIron"), true));
}

#[test]
fn everyone_else_is_ignored() {
    assert!(!access("").allows(None, false));
    assert!(!access("").allows(Some("someone"), false));
    assert!(!access("permit_user = [\"mriron\"]").allows(Some("mrironx"), false));
}

#[test]
fn accepts_reads_operator_status_from_the_state() {
    let a = access("permit_user = [\"mriron\"]");
    assert!(a.accepts(&state(true), &privmsg(None)));
    assert!(!a.accepts(&state(false), &privmsg(None)));
    assert!(!a.accepts(&State::new(), &privmsg(None)));
    assert!(a.accepts(&state(false), &privmsg(Some("MrIron"))));
    let no_opers = access("allow_opers = false");
    assert!(!no_opers.accepts(&state(true), &privmsg(None)));
}

#[test]
fn only_privmsgs_to_the_pseudo_user_are_accepted() {
    let a = access("permit_user = [\"mriron\"]");
    let notice = message(
        Some("mriron"),
        InboundTarget::Pseudo(SessionId(ME)),
        MsgKind::Notice,
        "x",
    );
    let chan = message(
        Some("mriron"),
        InboundTarget::Channel("#rw".to_owned()),
        MsgKind::Privmsg,
        "x",
    );
    let stealth = message(
        Some("mriron"),
        InboundTarget::Stealth("cloner".to_owned()),
        MsgKind::Privmsg,
        "x",
    );
    for msg in [notice, chan, stealth] {
        assert!(!a.accepts(&state(true), &msg), "{msg:?}");
    }
}

fn ctx() -> (Ctx, mpsc::Receiver<HostRequest>) {
    let (parts, rx) = CtxParts::for_test("cloner");
    (Ctx::new(parts), rx)
}

pub(super) async fn run(m: &mut Cloner, ctx: &Ctx, state: State, msg: InboundMessage) {
    let d = Delivery {
        event: NetEvent::Message(msg),
        snapshot: Arc::new(state),
        seq: None,
    };
    m.handle(ctx, d).await.unwrap();
}

#[tokio::test]
async fn ignored_messages_get_no_reply() {
    let mut m = Cloner::new(
        Config::parse(&table("permit_user = [\"mriron\"]\nallow_opers = false")).unwrap(),
    );
    let (ctx, mut rx) = ctx();
    run(&mut m, &ctx, state(true), privmsg(None)).await;
    run(&mut m, &ctx, state(false), privmsg(Some("other"))).await;
    let chan = message(
        Some("mriron"),
        InboundTarget::Channel("#rw".to_owned()),
        MsgKind::Privmsg,
        "x",
    );
    run(&mut m, &ctx, state(false), chan).await;
    assert!(rx.try_recv().is_err());
}

/// The texts of the replies the host was sent.
pub(super) fn replies(rx: &mut mpsc::Receiver<HostRequest>) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(req) = rx.try_recv() {
        if let HostRequest::Submit {
            action:
                rustworld_mesh::Action::Message {
                    source: rustworld_mesh::Source::Pseudo(SessionId(ME)),
                    target: rustworld_mesh::MsgTarget::User(SessionId(USER)),
                    text,
                    ..
                },
            ..
        } = req
        {
            out.push(text);
        }
    }
    out
}

/// A command from `MrIron` to the pseudo-user.
pub(super) fn cmd(text: &str) -> InboundMessage {
    message(
        Some("MrIron"),
        InboundTarget::Pseudo(SessionId(ME)),
        MsgKind::Privmsg,
        text,
    )
}

/// A permitted user's message to one of the clones (which now reach the module, as pool users) is no command.
#[tokio::test]
async fn a_message_to_a_clone_is_not_a_command() {
    let mut m = Cloner::new(
        Config::parse(&table("permit_user = [\"mriron\"]\nallow_opers = false")).unwrap(),
    );
    let (ctx, mut rx) = Ctx::new_for_test(
        "cloner",
        BTreeSet::from([Scope::Pseudo]),
        Some(SessionId(ME)),
    );
    let to_clone = message(
        Some("mriron"),
        InboundTarget::Pseudo(SessionId(ME + 1)),
        MsgKind::Privmsg,
        "STATUS",
    );
    run(&mut m, &ctx, state(false), to_clone).await;
    assert!(replies(&mut rx).is_empty());
    // The same line to the pseudo-user is one.
    run(&mut m, &ctx, state(false), cmd("showcommands")).await;
    assert!(!replies(&mut rx).is_empty());
}

#[tokio::test]
async fn accepted_commands_are_answered() {
    let mut m = Cloner::new(Config::parse(&table("permit_user = [\"mriron\"]")).unwrap());
    let (ctx, mut rx) = Ctx::new_for_test(
        "cloner",
        BTreeSet::from([Scope::Pseudo]),
        Some(SessionId(ME)),
    );
    run(&mut m, &ctx, state(false), cmd("showcommands")).await;
    assert_eq!(replies(&mut rx).len(), 3);
    run(&mut m, &ctx, state(false), cmd("LOADCLONES 3 -r")).await;
    assert_eq!(
        replies(&mut rx),
        ["LOADCLONES: -r needs the account.set scope"]
    );
    // Not permitted: no reply, nothing queued.
    let mut denied = cmd("LOADCLONES 3");
    denied.from_account = Some("other".to_owned());
    run(&mut m, &ctx, state(false), denied).await;
    assert!(replies(&mut rx).is_empty());
    assert_eq!(m.clones().total(), 0);
}

pub(super) fn deliver(event: NetEvent, state: State) -> Delivery {
    Delivery {
        event,
        snapshot: Arc::new(state),
        seq: None,
    }
}

/// Delivers `event` with an empty state.
pub(super) async fn event(m: &mut Cloner, ctx: &Ctx, event: NetEvent) {
    m.handle(ctx, deliver(event, State::new())).await.unwrap();
}

#[tokio::test]
async fn pool_events_update_the_clones_and_are_counted() {
    let mut m = Cloner::new(Config::parse(&table("")).unwrap());
    let (ctx, _rx) = ctx();
    m.init(&ctx).await.unwrap();
    assert_eq!(metrics::clones_value(&ctx), 0);
    // Tag 0 was asked for; tag 1 is a clone the core announces again after a hot upgrade: not spawned here.
    m.clones.enqueue(&commands::CloneSettings::default(), 1);
    m.clones.drain(1);
    for tag in 0..2 {
        let session = SessionId(0x100 + u128::from(tag));
        event(
            &mut m,
            &ctx,
            NetEvent::PoolUser(PoolEvent::Landed { tag, session }),
        )
        .await;
    }
    assert_eq!(m.clones().clones, [SessionId(0x100), SessionId(0x101)]);
    assert_eq!(metrics::count(&ctx, "spawned", &[]), 1);
    assert_eq!(metrics::clones_value(&ctx), 2);
    let gone = PoolEvent::Gone {
        session: SessionId(0x100),
        tag: 0,
        reason: rustworld_core::GoneReason::Quit,
    };
    event(&mut m, &ctx, NetEvent::PoolUser(gone)).await;
    assert_eq!(m.clones().clones, [SessionId(0x101)]);
    assert_eq!(metrics::count(&ctx, "quit", &[]), 1);
    assert_eq!(metrics::clones_value(&ctx), 1);
}

fn sid(n: u128) -> SessionId {
    SessionId(n)
}

/// Delivers a `Landed` for each of `tags` as session `0x100 + tag`.
async fn landed_clones(m: &mut Cloner, ctx: &Ctx, tags: std::ops::Range<u64>) {
    for tag in tags {
        let session = sid(0x100 + u128::from(tag));
        event(
            m,
            ctx,
            NetEvent::PoolUser(PoolEvent::Landed { tag, session }),
        )
        .await;
    }
}

/// A `PoolEvent::Resync` reconciles the clones with the core's pool: a clone it no longer holds is dropped, a
/// pending one it holds lands (counted as spawned), an unknown one is adopted, and the missed refusals are followed.
#[tokio::test]
async fn a_pool_resync_reconciles_the_clones() {
    let mut m = Cloner::new(Config::parse(&table("")).unwrap());
    let (ctx, _rx) = ctx();
    m.init(&ctx).await.unwrap();
    landed_clones(&mut m, &ctx, 0..2).await;
    m.clones.enqueue(&commands::CloneSettings::default(), 2);
    let tags: Vec<u64> = m.clones.drain(2).into_iter().map(|(t, _)| t).collect();
    assert_eq!(tags, [2, 3]);
    let resync = PoolEvent::Resync {
        landed: vec![(1, sid(0x101)), (2, sid(0x102)), (30, sid(0x200))],
        refused: vec![(3, "nick in use".into())],
    };
    event(&mut m, &ctx, NetEvent::PoolUser(resync)).await;
    assert_eq!(m.clones().clones, [sid(0x101), sid(0x102), sid(0x200)]);
    assert_eq!((m.clones().pending(), m.clones().queued()), (0, 1));
    assert_eq!(metrics::count(&ctx, "spawned", &[]), 1);
    assert_eq!(metrics::clones_value(&ctx), 3);
}

/// `Ready` and every tick reconcile the clones with the core's pool (empty here: every clone is dropped); `LinkLost`
/// clears them.
#[tokio::test]
async fn ready_ticks_and_link_loss_follow_the_core() {
    let mut m = Cloner::with_seed(Config::parse(&table("")).unwrap(), 1);
    let (ctx, mut rx) = Ctx::new_for_test("cloner", BTreeSet::from([Scope::Pseudo]), None);
    landed_clones(&mut m, &ctx, 0..2).await;
    event(&mut m, &ctx, NetEvent::Ready).await;
    assert!(m.clones().clones.is_empty());

    landed_clones(&mut m, &ctx, 2..4).await;
    m.clones.enqueue(&commands::CloneSettings::default(), 1);
    event(&mut m, &ctx, NetEvent::Resync).await;
    let id = one_timer(&mut rx);
    event(&mut m, &ctx, NetEvent::Timer { id }).await;
    assert!(m.clones().clones.is_empty());

    landed_clones(&mut m, &ctx, 4..6).await;
    let reason = "split".to_owned();
    event(&mut m, &ctx, NetEvent::LinkLost { reason }).await;
    assert!(m.clones().clones.is_empty());
}

/// The ids of the timers set and cancelled.
fn timer_requests(rx: &mut mpsc::Receiver<HostRequest>) -> (Vec<u64>, Vec<u64>) {
    let (mut set, mut cancelled) = (Vec::new(), Vec::new());
    while let Ok(req) = rx.try_recv() {
        match req {
            HostRequest::SetTimer { id, .. } => set.push(id),
            HostRequest::CancelTimer { id, .. } => cancelled.push(id),
            _ => {}
        }
    }
    (set, cancelled)
}

/// The id of the one timer set, none cancelled.
fn one_timer(rx: &mut mpsc::Receiver<HostRequest>) -> u64 {
    match timer_requests(rx) {
        (set, cancelled) if set.len() == 1 && cancelled.is_empty() => set[0],
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_timer_runs_while_there_is_work_and_stops_on_shutdown() {
    let cfg = Config::parse(&table("permit_user = [\"mriron\"]")).unwrap();
    let mut m = Cloner::with_seed(cfg, 1);
    let (ctx, mut rx) = Ctx::new_for_test(
        "cloner",
        BTreeSet::from([Scope::Pseudo]),
        Some(SessionId(ME)),
    );
    // Idle: no timer.
    run(&mut m, &ctx, state(false), cmd("showcommands")).await;
    assert_eq!(timer_requests(&mut rx), (vec![], vec![]));
    run(&mut m, &ctx, state(false), cmd("CYCLE 5:10")).await;
    let id = one_timer(&mut rx);
    // Another timer's id is ignored; the armed one ticks and is armed again while the CYCLE runs.
    event(&mut m, &ctx, NetEvent::Timer { id: id + 50 }).await;
    assert_eq!(timer_requests(&mut rx), (vec![], vec![]));
    event(&mut m, &ctx, NetEvent::Timer { id }).await;
    let next = one_timer(&mut rx);
    assert_ne!(next, id);

    let reason = "unload".to_owned();
    event(&mut m, &ctx, NetEvent::Shutdown { reason }).await;
    assert_eq!(timer_requests(&mut rx), (vec![], vec![next]));
    assert!(m.timers().stopped());
    event(&mut m, &ctx, NetEvent::Timer { id: next }).await;
    run(&mut m, &ctx, state(false), cmd("CYCLE 1:50")).await;
    assert_eq!(timer_requests(&mut rx), (vec![], vec![]));
    assert_eq!(m.timers().armed(), None);
}

#[tokio::test]
async fn the_timer_stops_when_the_work_is_done() {
    let mut m = Cloner::with_seed(Config::parse(&table("")).unwrap(), 1);
    let (ctx, mut rx) = Ctx::new_for_test("cloner", BTreeSet::from([Scope::Pseudo]), None);
    m.clones.enqueue(&commands::CloneSettings::default(), 1);
    event(&mut m, &ctx, NetEvent::Ready).await;
    let id = one_timer(&mut rx);
    // Not linked: the clone stays queued and the timer runs on.
    event(&mut m, &ctx, NetEvent::Timer { id }).await;
    assert_eq!(m.clones().queued(), 1);
    let id = one_timer(&mut rx);
    m.clones.drain(1);
    event(&mut m, &ctx, NetEvent::Timer { id }).await;
    assert_eq!(timer_requests(&mut rx), (vec![], vec![]));
    assert_eq!(m.timers().armed(), None);
}

#[tokio::test]
async fn a_cycled_clone_tries_its_channels_once_landed() {
    let mut m = Cloner::new(Config::parse(&table("")).unwrap());
    let (ctx, _rx) = ctx();
    let settings = commands::CloneSettings {
        channels: vec!["#invite".into()],
        ..commands::CloneSettings::default()
    };
    m.clones.enqueue(&settings, 1);
    let [(tag, _)] = m.clones.drain(1)[..] else {
        panic!("not drained");
    };
    let mut state = StateBuilder::new()
        .user(0x100, "clone", "bill", "clone.example", "10.1.0.1")
        .user(USER, "someone", "some", "host.example", "10.0.0.1")
        .member("#invite", USER, true, false)
        .build();
    if let Some(c) = state
        .channels
        .get_mut(&rustworld_util::irc::casefold("#invite"))
    {
        c.modes.invite_only = true;
    }
    let landed = PoolEvent::Landed {
        tag,
        session: SessionId(0x100),
    };
    m.handle(&ctx, deliver(NetEvent::PoolUser(landed), state))
        .await
        .unwrap();
    assert_eq!(metrics::count(&ctx, "join_skipped", &["InviteOnly"]), 1);
}

#[test]
fn reload_config_applies_access_and_rejects_invalid() {
    let mut m = Cloner::new(Config::parse(&table("permit_user = [\"mriron\"]")).unwrap());
    let (ctx, _rx) = ctx();
    assert!(m.reload_config(&ctx, &table("max_clones = 0")).is_err());
    assert!(m.access.allows(Some("MrIron"), false));
    m.reload_config(
        &ctx,
        &table("permit_user = [\"Admin2\"]\nallow_opers = false"),
    )
    .unwrap();
    assert!(!m.access.allows(Some("mriron"), false));
    assert!(m.access.allows(Some("admin2"), false));
    assert!(!m.access.allows(None, true));
}

#[test]
fn manifest_and_network_needs_follow_the_config() {
    let man = factory(&table("max_clones = 250\nclonemode = \"+iw\""))
        .unwrap()
        .manifest();
    assert_eq!(
        man.presence,
        Presence::Pseudo {
            nick: "Cloner".to_owned(),
            ident: "Cloner".to_owned(),
            host: "undernet.org".to_owned(),
            realname: "I am the clone man!".to_owned(),
            umodes: "+idk".to_owned(),
            channels: Vec::new(),
            join: Default::default(),
        }
    );
    assert_eq!(
        man.subscription.kinds,
        BTreeSet::from([
            EventKind::Message,
            EventKind::PoolLanded,
            EventKind::PoolRefused,
            EventKind::PoolGone,
            EventKind::Timer,
        ])
    );
    assert_eq!(
        man.scopes,
        BTreeSet::from([Scope::Pseudo, Scope::AccountSet])
    );
    let noted: BTreeSet<Scope> = man.network.scope_notes.keys().copied().collect();
    assert_eq!(noted, man.scopes);
    assert_eq!(man.network.extra_pseudo_users, 250);
    assert_eq!(man.network.extra_nicks, vec!["*".to_owned()]);
    assert_eq!(man.network.extra_umodes, "+iwkxo");
    assert_eq!(man.network.extra_note, "clones");
    assert!(man.temp_nicks.is_empty());
    assert!(!man.control);

    let defaults = factory(&table("")).unwrap().manifest();
    assert_eq!(defaults.network.extra_pseudo_users, 100);
    assert_eq!(defaults.network.extra_umodes, "+dkxo");
}

#[test]
fn max_clones_is_exposed() {
    let m = Cloner::new(Config::parse(&table("max_clones = 7")).unwrap());
    assert_eq!(m.max_clones(), 7);
    assert_eq!(m.config().max_clones, 7);
    assert_eq!(KIND, "cloner");
}

#[test]
fn factory_refuses_an_invalid_config() {
    assert!(factory(&toml::Table::new()).is_err());
    assert!(factory(&table("fakeservername = \"spawn.undernet.org\"")).is_err());
}

/// WARN messages seen.
struct Warnings(Arc<Mutex<Vec<String>>>);

struct MessageField(Option<String>);

impl Visit for MessageField {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = Some(format!("{value:?}"));
        }
    }
}

impl<S: tracing::Subscriber> Layer<S> for Warnings {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        if *event.metadata().level() != Level::WARN {
            return;
        }
        let mut message = MessageField(None);
        event.record(&mut message);
        if let Some(text) = message.0 {
            self.0.lock().unwrap().push(text);
        }
    }
}

#[tokio::test]
async fn init_warns_that_it_is_for_testing_only() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let subscriber = Registry::default().with(Warnings(seen.clone()));
    let _guard = tracing::subscriber::set_default(subscriber);
    let mut m = Cloner::new(Config::parse(&table("")).unwrap());
    let (ctx, _rx) = ctx();
    m.init(&ctx).await.unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec!["mod.cloner is for testing only; do not run it on a production network".to_owned()]
    );
}

fn examples() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples"))
}

#[test]
fn example_core_config_lists_cloner_disabled() {
    let loaded = rustworld_core::config::load(&examples().join("rustworld.toml")).unwrap();
    let entry = loaded
        .core
        .module
        .iter()
        .find(|m| m.instance == "cloner")
        .unwrap();
    assert_eq!(entry.kind, KIND);
    assert!(!entry.enabled);
}

#[tokio::test]
async fn refused_clones_are_queued_again_and_logged_once_per_tick() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let subscriber = Registry::default().with(Warnings(seen.clone()));
    let _guard = tracing::subscriber::set_default(subscriber);
    let mut m = Cloner::with_seed(Config::parse(&table("")).unwrap(), 1);
    let (ctx, mut rx) = Ctx::new_for_test("cloner", BTreeSet::from([Scope::Pseudo]), None);
    m.clones.enqueue(&commands::CloneSettings::default(), 3);
    let tags: Vec<u64> = m.clones.drain(3).into_iter().map(|(t, _)| t).collect();
    for tag in tags {
        let reason = format!("nick n{tag} is in use");
        event(
            &mut m,
            &ctx,
            NetEvent::PoolUser(PoolEvent::Refused { tag, reason }),
        )
        .await;
    }
    assert_eq!((m.clones().queued(), m.clones().pending()), (3, 0));
    // The timer runs for the queued clones: nothing logged until it ticks.
    assert!(seen.lock().unwrap().is_empty());
    let id = one_timer(&mut rx);
    event(&mut m, &ctx, NetEvent::Timer { id }).await;
    assert_eq!(
        *seen.lock().unwrap(),
        vec!["3 clones refused by the core (3 queued again, 0 dropped after 2 retries): nick n2 is in use".to_owned()]
    );
}

#[tokio::test]
async fn a_refusal_with_no_timer_running_is_logged_at_once() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let subscriber = Registry::default().with(Warnings(seen.clone()));
    let _guard = tracing::subscriber::set_default(subscriber);
    let mut m = Cloner::with_seed(Config::parse(&table("")).unwrap(), 1);
    let (ctx, _rx) = ctx();
    let spent = commands::CloneSettings {
        retries: commands::MAX_RETRIES,
        ..commands::CloneSettings::default()
    };
    m.clones.enqueue(&spent, 1);
    let [(tag, _)] = m.clones.drain(1)[..] else {
        panic!("not drained");
    };
    let reason = "land timeout".to_owned();
    event(
        &mut m,
        &ctx,
        NetEvent::PoolUser(PoolEvent::Refused { tag, reason }),
    )
    .await;
    assert_eq!(m.clones().total(), 0);
    assert_eq!(
        *seen.lock().unwrap(),
        vec!["1 clones refused by the core (0 queued again, 1 dropped after 2 retries): land timeout".to_owned()]
    );
}

/// With 4096 clones, a SAYALL, a JOIN and a KILLALL each put one request on the host's queue (here of
/// `TEST_HOST_CAPACITY` = 64), not one per clone: the host sends the messages and joins paced, and the core takes the
/// quits as one batch. Another module sharing the queue still gets its requests through.
#[tokio::test]
async fn bulk_commands_do_not_flood_the_host_queue() {
    const N: u64 = 4096;
    let mut m = Cloner::new(Config::parse(&table("permit_user = [\"mriron\"]")).unwrap());
    let (mut parts, mut rx) = CtxParts::for_test("cloner");
    parts.granted = BTreeSet::from([Scope::Pseudo]);
    parts.own_pseudo = Arc::new(std::sync::RwLock::new(Some(SessionId(ME))));
    parts.pool.set_linked(true);
    let (mut other, _) = CtxParts::for_test("other");
    other.host = parts.host.clone();
    let other = Ctx::new(other);
    let pool = Arc::clone(&parts.pool);
    let ctx = Ctx::new(parts);
    let mut b = StateBuilder::new()
        .user(USER, "someone", "some", "host.example", "10.0.0.1")
        .channel("#rw");
    for tag in 0..N {
        let session = 0x100 + u128::from(tag);
        pool.land_for_test("cloner", SessionId(session));
        b = b.user(
            session,
            &format!("c{tag}"),
            "bill",
            "clone.example",
            "10.1.0.1",
        );
    }
    let net = b.build();
    let snapshot = Arc::new(net.clone());
    for tag in 0..N {
        let session = SessionId(0x100 + u128::from(tag));
        let d = Delivery {
            event: NetEvent::PoolUser(PoolEvent::Landed { tag, session }),
            snapshot: Arc::clone(&snapshot),
            seq: None,
        };
        m.handle(&ctx, d).await.unwrap();
    }
    assert_eq!(m.clones().clones.len(), 4096);
    while rx.try_recv().is_ok() {}

    let requests = |rx: &mut mpsc::Receiver<HostRequest>| {
        let mut out = Vec::new();
        while let Ok(req) = rx.try_recv() {
            out.push(req);
        }
        out
    };
    for (text, kind) in [("SAYALL #rw hello", "message"), ("JOIN #rw", "join")] {
        run(&mut m, &ctx, net.clone(), cmd(text)).await;
        let reqs = requests(&mut rx);
        let paced: Vec<_> = reqs
            .iter()
            .filter_map(|r| match r {
                HostRequest::SubmitPaced {
                    id,
                    actions,
                    per_interval,
                    ..
                } => Some((*id, actions.len(), *per_interval)),
                _ => None,
            })
            .collect();
        let [(id, len, per_interval)] = paced[..] else {
            panic!("{kind}: {paced:?}");
        };
        assert_eq!((len, per_interval), (4096, commands::BULK_BURST), "{kind}");
        // The next bulk command waits for this batch to end.
        let done = NetEvent::PacedDone {
            id,
            sent: len,
            cancelled: false,
        };
        m.handle(&ctx, deliver(done, net.clone())).await.unwrap();
        assert!(reqs.len() <= 2, "{kind}: {} requests", reqs.len());
        // Another module's request still finds room.
        other.set_timer(std::time::Duration::from_secs(1)).unwrap();
        requests(&mut rx);
    }
    run(&mut m, &ctx, net.clone(), cmd("KILLALL bye")).await;
    let reqs = requests(&mut rx);
    let quits: Vec<usize> = reqs
        .iter()
        .filter_map(|r| match r {
            HostRequest::QuitPoolUser { sessions, .. } => Some(sessions.len()),
            _ => None,
        })
        .collect();
    assert_eq!(quits, [4096]);
    assert!(m.clones().clones.is_empty());
}
