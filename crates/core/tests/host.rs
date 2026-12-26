//! Module host: load, delivery, isolation, overflow, unload/reload, timers, pub/sub, call and control.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

use rustworld_core::config::{ModuleEntry, ModuleSettings};
use rustworld_core::ctx::MAX_TIMER;
use rustworld_core::handover::SystemWallClock;
use rustworld_core::host::{HostDeps, HostEffect, HostError, ModuleHost};
use rustworld_core::module::ModuleState;
use rustworld_core::{
    BoxFuture, CallEnvelope, ControlRequest, CoreStatus, Ctx, Delivery, EventKind, HostRequest,
    Manifest, Module, ModuleError, NetEvent, Presence, Registry, Scope, ServiceView, StateSeq,
    Subscription, TestWallClock, TimerBlob,
};
use rustworld_db::{DbConfig, DbRegistry, NotifyHub};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, ActionId, MsgKind, MsgTarget, Outcome, SessionId, Source, State};
use tokio::sync::{Semaphore, mpsc, oneshot};

// Probe module: reports what it sees to a per-test sink, looked up by the `tag` of its config table.

#[derive(Debug)]
enum Seen {
    Init {
        value: i64,
        ctx: Ctx,
    },
    Event(NetEvent),
    /// In modes `snapshots` and `step`: every event with the snapshot it was delivered with.
    Delivered(NetEvent, Arc<State>),
    ReloadConfig {
        value: i64,
    },
}

type Sinks = Mutex<BTreeMap<String, mpsc::UnboundedSender<Seen>>>;
static SINKS: LazyLock<Sinks> = LazyLock::new(Sinks::default);

fn sink(tag: &str) -> mpsc::UnboundedReceiver<Seen> {
    let (tx, rx) = mpsc::unbounded_channel();
    SINKS.lock().unwrap().insert(tag.to_owned(), tx);
    rx
}

type Gates = Mutex<BTreeMap<String, Arc<Semaphore>>>;
static GATES: LazyLock<Gates> = LazyLock::new(Gates::default);

/// The gate of a `step` probe: it handles one delivery per permit.
fn gate(tag: &str) -> Arc<Semaphore> {
    Arc::clone(
        GATES
            .lock()
            .unwrap()
            .entry(tag.to_owned())
            .or_insert_with(|| Arc::new(Semaphore::new(0))),
    )
}

fn report(tag: &str, seen: Seen) {
    if let Some(tx) = SINKS.lock().unwrap().get(tag) {
        let _ = tx.send(seen);
    }
}

struct Probe {
    tag: String,
    mode: String,
    sub: Subscription,
    value: i64,
    routes: bool,
    presence: Presence,
}

fn str_of(raw: &toml::Table, key: &str, default: &str) -> String {
    raw.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or(default)
        .to_owned()
}

fn probe(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    let sub = match str_of(raw, "sub", "all").as_str() {
        "all" => Subscription::all(),
        "custom" => Subscription::kinds([EventKind::Custom]),
        "join" => Subscription::kinds([EventKind::Join]),
        "none" => Subscription::kinds([]),
        other => return Err(ModuleError::Config(format!("sub {other}"))),
    };
    Ok(Box::new(Probe {
        tag: str_of(raw, "tag", ""),
        mode: str_of(raw, "mode", "normal"),
        sub,
        value: raw.get("value").and_then(|v| v.as_integer()).unwrap_or(0),
        routes: raw.get("routes").and_then(|v| v.as_bool()).unwrap_or(false),
        presence: match raw.get("pseudo").and_then(|v| v.as_str()) {
            Some(nick) => Presence::Pseudo {
                nick: nick.into(),
                ident: "svc".into(),
                host: "services.test".into(),
                realname: "Probe".into(),
                umodes: "+ik".into(),
                channels: Vec::new(),
                join: Default::default(),
            },
            None => Presence::None,
        },
    }))
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: self.presence.clone(),
            subscription: self.sub.clone(),
            scopes: Scope::ALL.into_iter().collect(),
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            report(
                &self.tag,
                Seen::Init {
                    value: self.value,
                    ctx: ctx.clone(),
                },
            );
            if self.mode == "initfail" {
                return Err(ModuleError::Other("boom".into()));
            }
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            if self.mode == "goodbye" && matches!(d.event, NetEvent::Shutdown { .. }) {
                // Goodbye notices (allowed while stopping) and a kill (refused), queued before reporting.
                let _ = ctx.notice(Source::Server, MsgTarget::User(SessionId(1)), "bye");
                if let Some(own) = ctx.my_pseudo() {
                    let _ = ctx.notice(Source::Pseudo(own), MsgTarget::User(SessionId(1)), "bye");
                }
                let _ = ctx.submit(Action::Kill {
                    source: Source::Server,
                    target: SessionId(2),
                    reason: "bye".into(),
                });
            }
            if self.mode == "step" {
                gate(&self.tag).acquire().await.unwrap().forget();
            }
            if self.mode == "snapshots" || self.mode == "step" {
                report(
                    &self.tag,
                    Seen::Delivered(d.event.clone(), d.snapshot.clone()),
                );
            } else {
                report(&self.tag, Seen::Event(d.event.clone()));
            }
            match self.mode.as_str() {
                "panic" if matches!(d.event, NetEvent::UserConnected { .. }) => {
                    panic!("probe exploded")
                }
                "block" => std::future::pending::<()>().await,
                "reply" => {
                    if let NetEvent::Custom { payload, .. } = &d.event
                        && let Some(env) = payload.downcast_ref::<CallEnvelope>()
                    {
                        env.reply(Arc::new(self.value));
                    }
                }
                "error" => return Err(ModuleError::Other("probe error".into())),
                "fatal" if matches!(d.event, NetEvent::UserConnected { .. }) => {
                    return Err(ModuleError::Fatal("probe gave up".into()));
                }
                _ => {}
            }
            Ok(())
        })
    }

    fn routes(&self, _ctx: Ctx) -> Option<axum::Router> {
        self.routes.then(axum::Router::new)
    }

    fn reload_config(&mut self, _ctx: &Ctx, raw: &toml::Table) -> Result<(), ModuleError> {
        self.value = raw.get("value").and_then(|v| v.as_integer()).unwrap_or(0);
        report(&self.tag, Seen::ReloadConfig { value: self.value });
        Ok(())
    }
}

fn host() -> ModuleHost {
    host_with(None, None)
}

fn host_with(db: Option<DbRegistry>, notify: Option<NotifyHub>) -> ModuleHost {
    host_deps(
        db,
        notify,
        Arc::new(RwLock::new(Arc::new(State::new()))),
        Arc::new(RwLock::new(None)),
    )
}

fn host_deps(
    db: Option<DbRegistry>,
    notify: Option<NotifyHub>,
    snapshot: Arc<RwLock<Arc<State>>>,
    seq: Arc<RwLock<Option<StateSeq>>>,
) -> ModuleHost {
    let mut registry = Registry::new();
    registry.register("probe", probe);
    ModuleHost::new(HostDeps {
        registry,
        member_name: "rw.test".into(),
        log: None,
        db,
        notify,
        audit: None,
        snapshot,
        seq,
        action_seq: Arc::new(AtomicU64::new(1)),
        clock: Arc::new(SystemWallClock),
    })
}

fn entry(instance: &str) -> ModuleEntry {
    ModuleEntry {
        instance: instance.into(),
        kind: "probe".into(),
        config: PathBuf::from(format!("{instance}.toml")),
        enabled: true,
        scopes: None,
        inbox: None,
        settings: ModuleSettings {
            inbox: Some(64),
            ..ModuleSettings::default()
        },
        databases: None,
        control: None,
        temp_nicks: None,
    }
}

fn table(tag: &str, mode: &str, sub: &str, value: i64) -> toml::Table {
    let mut t = toml::Table::new();
    t.insert("tag".into(), tag.into());
    t.insert("mode".into(), mode.into());
    t.insert("sub".into(), sub.into());
    t.insert("value".into(), value.into());
    t
}

fn delivery(event: NetEvent) -> Delivery {
    Delivery {
        event,
        snapshot: Arc::new(State::new()),
        seq: None,
    }
}

fn connected(n: u128) -> NetEvent {
    NetEvent::UserConnected {
        session: SessionId(n),
        nick: format!("u{n}"),
        kind: rustworld_core::ConnectKind::Live,
    }
}

async fn next(rx: &mut mpsc::UnboundedReceiver<Seen>) -> Seen {
    // Longer than any timer in these tests, which may auto-advance a paused clock.
    tokio::time::timeout(Duration::from_secs(30), rx.recv())
        .await
        .expect("timed out waiting for the probe")
        .expect("sink closed")
}

async fn next_event(rx: &mut mpsc::UnboundedReceiver<Seen>) -> NetEvent {
    match next(rx).await {
        Seen::Event(e) => e,
        other => panic!("expected an event, got {other:?}"),
    }
}

async fn init(rx: &mut mpsc::UnboundedReceiver<Seen>) -> (i64, Ctx) {
    match next(rx).await {
        Seen::Init { value, ctx } => (value, ctx),
        other => panic!("expected init, got {other:?}"),
    }
}

/// Loads `instance` with a probe table and waits for its `init`.
async fn load(
    host: &mut ModuleHost,
    e: ModuleEntry,
    t: toml::Table,
) -> (mpsc::UnboundedReceiver<Seen>, Ctx) {
    let tag = t["tag"].as_str().unwrap().to_owned();
    let mut rx = sink(&tag);
    host.load(&e, &t).unwrap();
    let (_, ctx) = init(&mut rx).await;
    (rx, ctx)
}

/// Handles every queued host request.
fn pump(host: &mut ModuleHost) -> Vec<HostEffect> {
    let mut effects = Vec::new();
    while let Ok(req) = host.requests().try_recv() {
        effects.extend(host.handle_request(req));
    }
    effects
}

/// Calls `reap` until it returns effects (or about five seconds pass).
async fn reap_until_effects(host: &mut ModuleHost) -> Vec<HostEffect> {
    for _ in 0..500 {
        let effects = host.reap();
        if !effects.is_empty() {
            return effects;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("reap produced no effect");
}

/// Calls `reap` until `instance` is in `state`; returns every effect reaped meanwhile.
async fn reap_until_state(
    host: &mut ModuleHost,
    instance: &str,
    state: ModuleState,
) -> Vec<HostEffect> {
    let mut effects = Vec::new();
    for _ in 0..500 {
        effects.extend(host.reap());
        if state_of(host, instance) == state {
            return effects;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{instance} never reached {state:?}");
}

/// Pumps host requests (asserting none has an effect) until `task` ends; returns its result.
async fn pump_until_done<T>(host: &mut ModuleHost, task: tokio::task::JoinHandle<T>) -> T {
    while !task.is_finished() {
        let effects = pump(host);
        assert!(effects.is_empty(), "unexpected effects {effects:?}");
        tokio::task::yield_now().await;
    }
    task.await.unwrap()
}

fn server_notice() -> Action {
    Action::Message {
        source: Source::Server,
        target: MsgTarget::User(SessionId(1)),
        kind: MsgKind::Notice,
        text: "hi".into(),
    }
}

fn notice_entry(instance: &str) -> ModuleEntry {
    let mut e = entry(instance);
    e.scopes = Some(vec!["server.notice".into()]);
    e
}

fn state_of(host: &ModuleHost, instance: &str) -> ModuleState {
    host.status()
        .into_iter()
        .find(|s| s.instance == instance)
        .unwrap()
        .state
}

/// A loaded module is initialised, receives deliveries and handles them.
#[tokio::test]
async fn load_deliver_and_handle() {
    let mut h = host();
    let mut t = table("load/a", "normal", "all", 1);
    t.insert("routes".into(), true.into());
    let mut rx = sink("load/a");
    let effects = h.load(&entry("a"), &t).unwrap();
    assert!(matches!(&effects[..], [HostEffect::MountRoutes(i, _)] if i == "a"));
    assert_eq!(init(&mut rx).await.0, 1);

    h.deliver(delivery(connected(1)));
    assert_eq!(next_event(&mut rx).await, connected(1));

    let status = h.status();
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].instance, "a");
    assert_eq!(status[0].kind, "probe");
    assert_eq!(status[0].state, ModuleState::Running);
    assert_eq!(status[0].inbox_cap, 64);
    assert_eq!(status[0].dropped, 0);
    assert_eq!(status[0].pseudo, None);
}

/// Loading fails for an unknown kind, a bad config and a rejected manifest.
#[tokio::test]
async fn load_errors() {
    let mut h = host();
    let (_rx, _ctx) = load(&mut h, entry("a"), table("errors/a", "normal", "all", 0)).await;
    assert!(matches!(
        h.load(&entry("a"), &table("errors/a", "normal", "all", 0)),
        Err(HostError::AlreadyLoaded(i)) if i == "a"
    ));
    let mut unknown = entry("b");
    unknown.kind = "nope".into();
    assert!(matches!(
        h.load(&unknown, &toml::Table::new()),
        Err(HostError::UnknownKind(k)) if k == "nope"
    ));
    assert!(matches!(
        h.load(&entry("c"), &table("errors/c", "normal", "bogus", 0)),
        Err(HostError::Factory { .. })
    ));
    let mut zero = entry("d");
    zero.settings.inbox = Some(0);
    assert!(matches!(
        h.load(&zero, &table("errors/d", "normal", "all", 0)),
        Err(HostError::InvalidInbox(_))
    ));
}

fn panicking_factory(_raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    panic!("factory exploded")
}

/// A panic in a module factory is reported as a factory error.
#[tokio::test]
async fn factory_panic_is_a_factory_error() {
    let mut registry = Registry::new();
    registry.register("boom", panicking_factory);
    let mut h = ModuleHost::new(HostDeps {
        registry,
        member_name: "rw.test".into(),
        log: None,
        db: None,
        notify: None,
        audit: None,
        snapshot: Arc::new(RwLock::new(Arc::new(State::new()))),
        seq: Arc::new(RwLock::new(None)),
        action_seq: Arc::new(AtomicU64::new(1)),
        clock: Arc::new(SystemWallClock),
    });
    let mut e = entry("a");
    e.kind = "boom".into();
    let err = h.load(&e, &toml::Table::new()).unwrap_err();
    assert!(
        matches!(&err, HostError::Factory { instance, .. } if instance == "a"),
        "{err:?}"
    );
    assert!(err.to_string().contains("factory exploded"), "{err}");
    assert!(h.status().is_empty());
}

/// The scopes a module gets are those in both its config and its manifest.
#[tokio::test]
async fn granted_scopes_are_config_intersect_manifest() {
    let mut h = host();
    let mut e = entry("a");
    e.scopes = Some(vec!["server.notice".into(), "no.such".into()]);
    let (_rx, ctx) = load(&mut h, e, table("scopes/a", "normal", "all", 0)).await;
    assert_eq!(ctx.granted(), &BTreeSet::from([Scope::ServerNotice]));
    assert_eq!(ctx.member_name(), "rw.test");
    assert!(ctx.control().is_none());
}

/// A module only receives event kinds it subscribed to.
#[tokio::test]
async fn subscription_filter_is_respected() {
    let mut h = host();
    let (mut rx, _ctx) = load(&mut h, entry("a"), table("filter/a", "normal", "join", 0)).await;
    h.deliver(delivery(connected(1)));
    let join = NetEvent::Join {
        channel: "#c".into(),
        session: SessionId(1),
        kind: rustworld_core::JoinKind::Live,
    };
    h.deliver(delivery(join.clone()));
    assert_eq!(next_event(&mut rx).await, join);
}

/// An event directed at one module is not delivered to others.
#[tokio::test]
async fn directed_events_are_not_broadcast() {
    let mut h = host();
    let (mut rx, _ctx) = load(&mut h, entry("a"), table("directed/a", "normal", "all", 0)).await;
    // An outcome for an action nobody submitted reaches no module.
    h.deliver(delivery(NetEvent::ActionOutcome {
        id: ActionId(999_999),
        outcome: Outcome::Confirmed,
    }));
    h.deliver(delivery(NetEvent::Ready));
    assert_eq!(next_event(&mut rx).await, NetEvent::Ready);
    // deliver_to reaches only the named instance.
    assert!(h.deliver_to("a", delivery(connected(3))));
    assert!(!h.deliver_to("zzz", delivery(connected(3))));
    assert_eq!(next_event(&mut rx).await, connected(3));
}

/// An error returned by a module is logged and the module keeps running.
#[tokio::test]
async fn module_error_is_logged_and_loop_continues() {
    let mut h = host();
    let (mut rx, _ctx) = load(&mut h, entry("a"), table("error/a", "error", "all", 0)).await;
    h.deliver(delivery(connected(1)));
    h.deliver(delivery(connected(2)));
    assert_eq!(next_event(&mut rx).await, connected(1));
    assert_eq!(next_event(&mut rx).await, connected(2));
    assert!(h.reap().is_empty());
    assert_eq!(state_of(&h, "a"), ModuleState::Running);
}

/// A panicking module fails on its own and its pseudo-user quits.
#[tokio::test]
async fn panicking_module_fails_alone_and_quits_its_pseudo() {
    let mut h = host();
    let (mut rx_a, _) = load(&mut h, entry("a"), table("panic/a", "panic", "all", 0)).await;
    let (mut rx_b, _) = load(&mut h, entry("b"), table("panic/b", "normal", "all", 0)).await;
    assert!(h.set_pseudo("a", Some(SessionId(7))));

    h.deliver(delivery(connected(1)));
    assert_eq!(next_event(&mut rx_a).await, connected(1));
    assert_eq!(next_event(&mut rx_b).await, connected(1));

    let mut effects = Vec::new();
    for _ in 0..500 {
        effects = h.reap();
        if !effects.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(effects.iter().any(|e| matches!(
        e,
        HostEffect::QuitPseudo { session, reason } if *session == SessionId(7) && reason == "module failed"
    )));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::Unloaded(i) if i == "a"))
    );
    let status = h.status();
    assert_eq!(status[0].state, ModuleState::Failed);
    assert_eq!(status[0].pseudo, None);
    assert_eq!(status[1].state, ModuleState::Running);
    // Not restarted, and reaped only once.
    assert!(h.reap().is_empty());

    h.deliver(delivery(connected(2)));
    assert_eq!(next_event(&mut rx_b).await, connected(2));
}

/// A module whose `handle` returns `ModuleError::Fatal` stops itself: failed, its pseudo-user quit with the error as
/// the reason, not restarted; the other modules keep running.
#[tokio::test]
async fn a_fatal_error_stops_the_module_alone() {
    let mut h = host();
    let (mut rx_a, _) = load(&mut h, entry("a"), table("fatal/a", "fatal", "all", 0)).await;
    let (mut rx_b, _) = load(&mut h, entry("b"), table("fatal/b", "normal", "all", 0)).await;
    assert!(h.set_pseudo("a", Some(SessionId(7))));
    h.deliver(delivery(connected(1)));
    assert_eq!(next_event(&mut rx_a).await, connected(1));
    assert_eq!(next_event(&mut rx_b).await, connected(1));
    let effects = reap_until_effects(&mut h).await;
    assert!(effects.iter().any(|e| matches!(
        e,
        HostEffect::QuitPseudo { session, reason } if *session == SessionId(7) && reason == "probe gave up"
    )));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::Unloaded(i) if i == "a"))
    );
    assert_eq!(state_of(&h, "a"), ModuleState::Failed);
    assert_eq!(state_of(&h, "b"), ModuleState::Running);
    assert!(h.reap().is_empty());
    h.deliver(delivery(connected(2)));
    assert_eq!(next_event(&mut rx_b).await, connected(2));
}

/// A module whose inbox stays full for five seconds is unloaded.
#[tokio::test(start_paused = true)]
async fn module_that_never_reads_is_unloaded_after_five_seconds_full() {
    let mut h = host();
    let mut e = entry("a");
    e.settings.inbox = Some(4);
    e.scopes = Some(vec!["server.notice".into()]);
    let mut rx = sink("overflow/a");
    h.load(&e, &table("overflow/a", "block", "all", 0)).unwrap();
    // No timeouts here: a pending timer would let the paused clock auto-advance.
    let Seen::Init { ctx, .. } = rx.recv().await.unwrap() else {
        panic!("expected init");
    };
    h.deliver(delivery(NetEvent::Ready));
    assert!(matches!(
        rx.recv().await.unwrap(),
        Seen::Event(NetEvent::Ready)
    ));

    for n in 0..10 {
        h.deliver(delivery(connected(n)));
    }
    // The first drop makes the module stale; the state events after it are skipped, not counted.
    let s = &h.status()[0];
    assert_eq!((s.inbox_len, s.inbox_cap, s.dropped), (4, 4, 1));

    assert!(h.reap().is_empty());
    tokio::time::advance(Duration::from_secs(4)).await;
    assert!(h.reap().is_empty());
    assert_eq!(state_of(&h, "a"), ModuleState::Running);

    tokio::time::advance(Duration::from_secs(1)).await;
    let effects = h.reap();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::Unloaded(i) if i == "a"))
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::UnmountRoutes(i) if i == "a"))
    );
    assert_eq!(state_of(&h, "a"), ModuleState::Unloaded);
    assert_eq!(h.status().len(), 1);

    // Forced teardown: submits from the overflowed instance are refused.
    ctx.notice(Source::Server, MsgTarget::User(SessionId(1)), "late")
        .unwrap();
    assert!(pump(&mut h).is_empty());
    let waiting = tokio::spawn({
        let ctx = ctx.clone();
        async move { ctx.submit_wait(server_notice(), None).await }
    });
    assert_eq!(
        pump_until_done(&mut h, waiting).await,
        Outcome::Refused("host: gone".into())
    );
}

/// Overflow is noticed when a delivery finds the inbox full, without waiting for a periodic reap.
#[tokio::test(start_paused = true)]
async fn overflow_is_detected_on_delivery_without_reap() {
    let mut h = host();
    let mut e = entry("a");
    e.settings.inbox = Some(2);
    let mut rx = sink("overflow-sync/a");
    h.load(&e, &table("overflow-sync/a", "block", "all", 0))
        .unwrap();
    assert!(matches!(rx.recv().await.unwrap(), Seen::Init { .. }));
    h.deliver(delivery(NetEvent::Ready));
    assert!(matches!(
        rx.recv().await.unwrap(),
        Seen::Event(NetEvent::Ready)
    ));
    for n in 0..3 {
        h.deliver(delivery(connected(n)));
    }
    assert!(h.take_effects().is_empty());
    tokio::time::advance(Duration::from_millis(4_999)).await;
    h.deliver(delivery(connected(10)));
    assert!(h.take_effects().is_empty());
    assert_eq!(state_of(&h, "a"), ModuleState::Running);

    tokio::time::advance(Duration::from_millis(1)).await;
    h.deliver(delivery(connected(11)));
    let effects = h.take_effects();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::Unloaded(i) if i == "a"))
    );
    assert_eq!(state_of(&h, "a"), ModuleState::Unloaded);
    assert!(h.take_effects().is_empty());
    assert!(h.reap().is_empty());
}

/// A successful send to a full inbox resets the overflow timer.
#[tokio::test(start_paused = true)]
async fn a_successful_send_clears_the_overflow_clock() {
    let mut h = host();
    let mut e = entry("a");
    e.settings.inbox = Some(2);
    let mut rx = sink("overflow-clear/a");
    h.load(&e, &table("overflow-clear/a", "normal", "all", 0))
        .unwrap();
    assert!(matches!(rx.recv().await.unwrap(), Seen::Init { .. }));
    // Fill the inbox before the module task gets to run, then let it drain.
    for n in 0..5 {
        h.deliver(delivery(connected(n)));
    }
    assert!(h.status()[0].dropped >= 1);
    for _ in 0..2 {
        assert!(matches!(rx.recv().await.unwrap(), Seen::Event(_)));
    }
    tokio::time::advance(Duration::from_secs(10)).await;
    assert!(h.reap().is_empty());
    assert_eq!(state_of(&h, "a"), ModuleState::Running);
}

/// Reload builds a new instance with the newly read config.
#[tokio::test]
async fn reload_recreates_the_instance_with_new_config() {
    let mut h = host();
    let (mut rx, _ctx) = load(&mut h, entry("a"), table("reload/a", "normal", "all", 1)).await;
    h.set_pseudo("a", Some(SessionId(9)));
    let (effects, result) = h.reload("a", &entry("a"), &table("reload/a", "normal", "all", 2));
    result.unwrap();
    assert!(effects.iter().any(|e| matches!(
        e,
        HostEffect::QuitPseudo { session, .. } if *session == SessionId(9)
    )));
    // The old instance sees Shutdown and the new one inits with the new config, in either order.
    let mut saw_shutdown = false;
    let mut new_value = None;
    while !(saw_shutdown && new_value.is_some()) {
        match next(&mut rx).await {
            Seen::Event(NetEvent::Shutdown { .. }) => saw_shutdown = true,
            Seen::Init { value, .. } => new_value = Some(value),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(new_value, Some(2));
    let status = h.status();
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].state, ModuleState::Running);
    assert_eq!(status[0].pseudo, None);

    h.deliver(delivery(NetEvent::Ready));
    assert_eq!(next_event(&mut rx).await, NetEvent::Ready);
    h.deliver(delivery(connected(1)));
    assert_eq!(next_event(&mut rx).await, connected(1));
}

/// If the load half of a reload fails, the unload still took effect.
#[tokio::test]
async fn reload_keeps_the_unload_effects_when_the_load_fails() {
    let mut h = host();
    let (mut rx, _ctx) = load(&mut h, entry("a"), table("lossless/a", "normal", "all", 1)).await;
    h.set_pseudo("a", Some(SessionId(9)));
    let mut broken = entry("a");
    broken.kind = "nope".into();
    let (effects, result) = h.reload("a", &broken, &toml::Table::new());
    assert!(matches!(result, Err(HostError::UnknownKind(k)) if k == "nope"));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::UnmountRoutes(i) if i == "a"))
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::Unloaded(i) if i == "a"))
    );
    assert_eq!(
        next_event(&mut rx).await,
        NetEvent::Shutdown {
            reason: "reload".into()
        }
    );
    // The old instance still stops, and its pseudo-user is quit once it has.
    let effects = reap_until_effects(&mut h).await;
    assert!(effects.iter().any(|e| matches!(
        e,
        HostEffect::QuitPseudo { session, .. } if *session == SessionId(9)
    )));
    assert_eq!(state_of(&h, "a"), ModuleState::Unloaded);

    // Reloading an instance that was never loaded just loads it.
    let (effects, result) = h.reload("b", &entry("b"), &table("lossless/b", "normal", "all", 1));
    result.unwrap();
    assert!(effects.is_empty());
    assert_eq!(state_of(&h, "b"), ModuleState::Running);
}

/// Reload-config re-reads the config in the running instance without recreating it.
#[tokio::test]
async fn reload_config_runs_in_place() {
    let mut h = host();
    let (mut rx, _ctx) = load(&mut h, entry("a"), table("rcfg/a", "normal", "all", 1)).await;
    let reply = h
        .reload_config("a", &table("rcfg/a", "normal", "all", 9))
        .unwrap();
    assert!(matches!(
        next(&mut rx).await,
        Seen::ReloadConfig { value: 9 }
    ));
    assert_eq!(reply.await.unwrap(), Ok(()));
    h.deliver(delivery(NetEvent::Ready));
    assert_eq!(next_event(&mut rx).await, NetEvent::Ready);
    assert!(matches!(
        h.reload_config("zzz", &toml::Table::new()),
        Err(HostError::NotLoaded(_))
    ));
}

/// A module without the `control` grant may ask for its own config file to be read again; the host passes it on to
/// the actor as an effect naming the instance.
#[tokio::test]
async fn a_module_reloads_its_own_config_without_control() {
    let mut h = host();
    let (_rx, ctx) = load(&mut h, entry("a"), table("own/a", "normal", "all", 0)).await;
    assert!(ctx.control().is_none());
    ctx.reload_own_config().unwrap();
    let effects = pump(&mut h);
    assert!(
        matches!(&effects[..], [HostEffect::ReloadConfig(i)] if i == "a"),
        "{effects:?}"
    );
}

/// Unload sends the module a shutdown and leaves its final status visible.
#[tokio::test]
async fn unload_sends_shutdown_and_keeps_status() {
    let mut h = host();
    let (mut rx, _ctx) = load(&mut h, entry("a"), table("unload/a", "normal", "all", 0)).await;
    let effects = h.unload("a", "bye").unwrap();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::UnmountRoutes(i) if i == "a"))
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::Unloaded(i) if i == "a"))
    );
    assert_eq!(
        next_event(&mut rx).await,
        NetEvent::Shutdown {
            reason: "bye".into()
        }
    );
    // Stopping until the task is seen to exit; the teardown effects were all returned by `unload`.
    assert!(matches!(
        state_of(&h, "a"),
        ModuleState::Stopping | ModuleState::Unloaded
    ));
    assert!(!h.deliver_to("a", delivery(NetEvent::Ready)));
    assert!(h.unload("a", "again").unwrap().is_empty());
    let reaped = reap_until_state(&mut h, "a", ModuleState::Unloaded).await;
    assert!(reaped.is_empty(), "unexpected {reaped:?}");
    assert!(h.unload("a", "again").unwrap().is_empty());
    assert!(matches!(h.unload("zzz", "x"), Err(HostError::NotLoaded(_))));
    // An unloaded instance can be loaded again.
    h.load(&entry("a"), &table("unload/a", "normal", "all", 5))
        .unwrap();
    assert_eq!(init(&mut rx).await.0, 5);
}

/// Unloading a module cancels its timers.
#[tokio::test(start_paused = true)]
async fn unload_cancels_timers() {
    let mut h = host();
    let (mut rx_a, ctx_a) = load(&mut h, entry("a"), table("timer/a", "normal", "all", 0)).await;
    let (mut rx_b, ctx_b) = load(&mut h, entry("b"), table("timer/b", "normal", "all", 0)).await;
    let ta = ctx_a.set_timer(Duration::from_secs(10)).unwrap();
    let tb = ctx_b.set_timer(Duration::from_secs(10)).unwrap();
    assert!(pump(&mut h).is_empty());
    assert_eq!(h.timers("a"), 1);

    h.unload("a", "bye").unwrap();
    assert_eq!(h.timers("a"), 0);
    assert_eq!(
        next_event(&mut rx_a).await,
        NetEvent::Shutdown {
            reason: "bye".into()
        }
    );

    // b's timer fires (to b only); a's never does.
    assert_eq!(next_event(&mut rx_b).await, NetEvent::Timer { id: tb });
    tokio::time::advance(Duration::from_secs(60)).await;
    tokio::task::yield_now().await;
    while let Ok(seen) = rx_a.try_recv() {
        assert!(
            !matches!(seen, Seen::Event(NetEvent::Timer { id }) if id == ta),
            "timer fired after unload"
        );
    }
}

/// Cancelling a timer prevents it from firing.
#[tokio::test(start_paused = true)]
async fn cancel_timer_stops_it() {
    let mut h = host();
    let (mut rx, ctx) = load(&mut h, entry("a"), table("cancel/a", "normal", "all", 0)).await;
    let t1 = ctx.set_timer(Duration::from_secs(5)).unwrap();
    let t2 = ctx.set_timer(Duration::from_secs(6)).unwrap();
    assert!(ctx.cancel_timer(t1));
    pump(&mut h);
    assert_eq!(h.timers("a"), 1);
    assert_eq!(next_event(&mut rx).await, NetEvent::Timer { id: t2 });
}

/// A probe host whose wall clock reads `now_ms`.
fn host_at(now_ms: u64) -> ModuleHost {
    let mut registry = Registry::new();
    registry.register("probe", probe);
    ModuleHost::new(HostDeps {
        registry,
        member_name: "rw.test".into(),
        log: None,
        db: None,
        notify: None,
        audit: None,
        snapshot: Arc::new(RwLock::new(Arc::new(State::new()))),
        seq: Arc::new(RwLock::new(None)),
        action_seq: Arc::new(AtomicU64::new(1)),
        clock: Arc::new(TestWallClock::new(now_ms)),
    })
}

const CAP_MS: u64 = 365 * 24 * 3600 * 1000;

/// A very long timer requested through `Ctx` is clamped rather than panicking.
#[tokio::test(start_paused = true)]
async fn huge_timer_from_ctx_is_clamped_not_a_panic() {
    assert_eq!(MAX_TIMER, Duration::from_secs(365 * 24 * 3600));
    let mut h = host_at(1_000);
    let (_rx, ctx) = load(&mut h, entry("a"), table("bigtimer/a", "normal", "all", 0)).await;
    let id = ctx.set_timer(Duration::MAX).unwrap();
    assert!(pump(&mut h).is_empty());
    assert_eq!(h.timers("a"), 1);
    let timers = h.take_timers();
    assert_eq!(timers.len(), 1);
    assert_eq!(timers[0].id, id);
    assert_eq!(timers[0].due_unix_ms, 1_000 + CAP_MS);
}

/// The host clamps a very long timer even when the request bypasses `Ctx`.
#[tokio::test(start_paused = true)]
async fn huge_timer_request_is_clamped_by_the_host() {
    let mut h = host_at(1_000);
    let (_rx, ctx) = load(&mut h, entry("a"), table("bigtimer/b", "normal", "all", 0)).await;
    // Straight to the host, past the `Ctx` clamp.
    let effect = h.handle_request(HostRequest::SetTimer {
        instance: "a".into(),
        generation: ctx.generation(),
        id: 99,
        after: Duration::MAX,
    });
    assert!(effect.is_none());
    let timers = h.take_timers();
    assert_eq!(timers.len(), 1, "{timers:?}");
    assert_eq!(timers[0].due_unix_ms, 1_000 + CAP_MS);
}

/// A restored timer with a far deadline is clamped.
#[tokio::test(start_paused = true)]
async fn restored_timer_with_a_far_deadline_is_clamped() {
    let mut h = host_at(1_000);
    let (_rx, _ctx) = load(&mut h, entry("a"), table("bigtimer/c", "normal", "all", 0)).await;
    h.import_timers(vec![TimerBlob {
        instance: "a".into(),
        id: 7,
        due_unix_ms: u64::MAX,
    }]);
    assert_eq!(h.timers("a"), 1);
}

/// A published custom event reaches its subscribers other than the sender.
#[tokio::test]
async fn publish_reaches_custom_subscribers_except_sender() {
    let mut h = host();
    let (mut rx_a, ctx_a) = load(&mut h, entry("a"), table("pub/a", "normal", "custom", 0)).await;
    let (mut rx_b, _) = load(&mut h, entry("b"), table("pub/b", "normal", "custom", 0)).await;
    let (mut rx_c, _) = load(&mut h, entry("c"), table("pub/c", "normal", "none", 0)).await;

    ctx_a.publish("topic", Arc::new(5u32));
    assert!(pump(&mut h).is_empty());
    match next_event(&mut rx_b).await {
        NetEvent::Custom {
            from,
            topic,
            payload,
        } => {
            assert_eq!((from.as_str(), topic.as_str()), ("a", "topic"));
            assert_eq!(payload.downcast_ref::<u32>(), Some(&5));
        }
        other => panic!("unexpected {other:?}"),
    }
    // Sentinel: the next thing a and c see is Ready, so they never saw the Custom event.
    h.deliver(delivery(NetEvent::Ready));
    assert_eq!(next_event(&mut rx_a).await, NetEvent::Ready);
    assert_eq!(next_event(&mut rx_c).await, NetEvent::Ready);
    assert_eq!(next_event(&mut rx_b).await, NetEvent::Ready);
}

/// A call gets its reply, and a call to a missing instance errors.
#[tokio::test]
async fn call_request_reply_and_missing_instance_errors() {
    let mut h = host();
    let (_rx_a, ctx_a) = load(&mut h, entry("a"), table("call/a", "normal", "none", 0)).await;
    let (_rx_b, _) = load(&mut h, entry("b"), table("call/b", "reply", "none", 42)).await;

    let answer = ctx_a.call("b", "ping", Arc::new(1u8));
    pump(&mut h);
    let got = tokio::time::timeout(Duration::from_secs(5), answer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.downcast_ref::<i64>(), Some(&42));

    let missing = ctx_a.call("zzz", "ping", Arc::new(1u8));
    pump(&mut h);
    assert!(missing.await.is_err());

    h.unload("b", "bye").unwrap();
    let unloaded = ctx_a.call("b", "ping", Arc::new(1u8));
    pump(&mut h);
    assert!(unloaded.await.is_err());
}

/// Control requests are refused for a module without the control grant.
#[tokio::test]
async fn control_requires_the_grant() {
    let mut h = host();
    let (_rx_a, ctx_a) = load(&mut h, entry("a"), table("ctl/a", "normal", "none", 0)).await;
    let gen_a = ctx_a.generation();
    let mut e = entry("b");
    e.control = Some(true);
    let (_rx_b, ctx_b) = load(&mut h, e, table("ctl/b", "normal", "none", 0)).await;

    // a has no `control = true`: refused, whatever it sends.
    let effect = h.handle_request(HostRequest::Control {
        instance: "a".into(),
        generation: gen_a,
        request: ControlRequest::Shutdown {
            reason: "nope".into(),
        },
    });
    assert!(effect.is_none());
    let (reply, rx) = oneshot::channel();
    let effect = h.handle_request(HostRequest::Control {
        instance: "a".into(),
        generation: gen_a,
        request: ControlRequest::Modules { reply },
    });
    assert!(effect.is_none());
    assert!(rx.await.is_err());
    // Unknown instance: refused too.
    let effect = h.handle_request(HostRequest::Control {
        instance: "zzz".into(),
        generation: gen_a,
        request: ControlRequest::Shutdown { reason: "x".into() },
    });
    assert!(effect.is_none());

    let control = ctx_b.control().unwrap();
    control.shutdown("bye").unwrap();
    let effects = pump(&mut h);
    assert!(matches!(&effects[..], [HostEffect::Shutdown(r)] if r == "bye"));

    let modules = tokio::spawn({
        let control = control.clone();
        async move { control.modules().await }
    });
    let rehash = tokio::spawn(async move { control.rehash().await });
    // Modules is answered by the host itself; Rehash comes back as an effect.
    let reply = loop {
        tokio::task::yield_now().await;
        if let Some(HostEffect::Rehash(reply)) = pump(&mut h).into_iter().next() {
            break reply;
        }
    };
    let list = modules.await.unwrap().unwrap();
    assert_eq!(
        list.iter().map(|s| s.instance.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    reply.send(Ok(())).unwrap();
    assert_eq!(rehash.await.unwrap(), Ok(()));

    // Status is answered by the actor: the host hands it back as an effect.
    let status = tokio::spawn({
        let control = ctx_b.control().unwrap();
        async move { control.status().await }
    });
    let reply = loop {
        tokio::task::yield_now().await;
        if let Some(HostEffect::Status(reply)) = pump(&mut h).into_iter().next() {
            break reply;
        }
    };
    let sent = CoreStatus {
        member: "m".into(),
        linked: true,
        ready: true,
        seq: None,
        final_frontier: None,
        uptime_secs: 1,
        modules: h.status(),
    };
    reply.send(sent.clone()).unwrap();
    assert_eq!(status.await.unwrap(), Ok(sent));
    // Refused without the grant.
    let (reply, rx) = oneshot::channel();
    let effect = h.handle_request(HostRequest::Control {
        instance: "a".into(),
        generation: gen_a,
        request: ControlRequest::Status { reply },
    });
    assert!(effect.is_none());
    assert!(rx.await.is_err());
}

/// An action's outcome goes only to the module that submitted it.
#[tokio::test]
async fn action_outcome_reaches_only_the_submitter() {
    let mut h = host();
    let mut e = entry("a");
    e.scopes = Some(vec!["server.notice".into()]);
    let (mut rx_a, ctx_a) = load(&mut h, e, table("outcome/a", "normal", "all", 0)).await;
    let (mut rx_b, _) = load(&mut h, entry("b"), table("outcome/b", "normal", "all", 0)).await;

    let id = ctx_a
        .notice(Source::Server, MsgTarget::User(SessionId(1)), "hi")
        .unwrap();
    let effects = pump(&mut h);
    assert!(matches!(
        &effects[..],
        [HostEffect::Submit { instance, id: got, .. }] if instance == "a" && *got == id
    ));

    let outcome = NetEvent::ActionOutcome {
        id,
        outcome: Outcome::Confirmed,
    };
    h.deliver(delivery(outcome.clone()));
    h.deliver(delivery(NetEvent::Ready));
    assert_eq!(next_event(&mut rx_a).await, outcome);
    assert_eq!(next_event(&mut rx_a).await, NetEvent::Ready);
    assert_eq!(next_event(&mut rx_b).await, NetEvent::Ready);

    // Delivered once: a second outcome for the same id goes nowhere.
    h.deliver(delivery(outcome));
    h.deliver(delivery(NetEvent::Resync));
    assert_eq!(next_event(&mut rx_a).await, NetEvent::Resync);
}

/// Delivering a burst to a blocked module returns promptly.
#[tokio::test]
async fn burst_to_a_blocked_module_returns_promptly() {
    let mut h = host();
    let mut e = entry("a");
    e.settings.inbox = Some(16);
    let (mut rx, _) = load(&mut h, e, table("burst/a", "block", "all", 0)).await;
    h.deliver(delivery(NetEvent::Ready));
    assert_eq!(next_event(&mut rx).await, NetEvent::Ready);

    let start = tokio::time::Instant::now();
    for n in 0..10_000 {
        h.deliver(delivery(connected(n)));
    }
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(1), "burst took {elapsed:?}");
    let s = &h.status()[0];
    assert_eq!(s.inbox_len, 16);
    // One drop makes the module stale; the rest are skipped until it can be resynced.
    assert_eq!(s.dropped, 1);
}

/// A database LISTEN request is ignored when there is no notify hub.
#[tokio::test]
async fn listen_without_notify_hub_is_ignored() {
    let mut h = host();
    let (_rx, ctx) = load(&mut h, entry("a"), table("listen/a", "normal", "all", 0)).await;
    let effect = h.handle_request(HostRequest::Listen {
        instance: "a".into(),
        generation: ctx.generation(),
        pool: "main".into(),
        channel: "chan".into(),
    });
    assert!(effect.is_none());
    assert_eq!(state_of(&h, "a"), ModuleState::Running);
}

/// A module's LISTEN subscriptions are released when it unloads.
#[tokio::test]
async fn listen_subscriptions_are_released_on_unload() {
    // An unreachable database: the pool is lazy and the listener only retries in the background.
    let configs = BTreeMap::from([(
        "main".to_owned(),
        DbConfig {
            url: "postgres://rw:rw@127.0.0.1:1/rw".into(),
            max_connections: 1,
            min_connections: 0,
            connect_timeout_secs: 1,
        },
    )]);
    let registry = DbRegistry::connect(&configs);
    let notify = NotifyHub::new(registry.clone());
    let mut h = host_with(Some(registry), Some(notify));
    let mut e = entry("a");
    e.databases = Some(vec!["main".into()]);
    let (_rx, ctx) = load(&mut h, e, table("listen-release/a", "normal", "all", 0)).await;
    assert!(ctx.listen("main", "chan"));
    assert!(pump(&mut h).is_empty());
    // The bridge's sender is held by the host and by the hub's subscription.
    let bridge = h.notify_bridge("a").expect("bridge");
    assert_eq!(bridge.strong_count(), 2);

    h.unload("a", "bye").unwrap();
    assert!(h.notify_bridge("a").is_none());
    assert_eq!(bridge.strong_count(), 0, "the hub kept the subscription");
}

/// Requests from a `Ctx` of a previous instance are ignored after a reload.
#[tokio::test(start_paused = true)]
async fn requests_from_a_stale_ctx_are_ignored_after_reload() {
    let mut h = host();
    let mut e = notice_entry("a");
    e.control = Some(true);
    let (_rx_old, old) = load(&mut h, e.clone(), table("stale/old", "normal", "all", 0)).await;
    let mut rx_new = sink("stale/new");
    h.reload("a", &e, &table("stale/new", "normal", "all", 0))
        .1
        .unwrap();
    let (_, new) = init(&mut rx_new).await;
    assert!(new.generation() > old.generation());

    old.set_timer(Duration::from_secs(1)).unwrap();
    old.control().unwrap().shutdown("stale").unwrap();
    let id = old
        .notice(Source::Server, MsgTarget::User(SessionId(1)), "x")
        .unwrap();
    assert!(pump(&mut h).is_empty());
    assert_eq!(h.timers("a"), 0);
    let waiting = tokio::spawn({
        let old = old.clone();
        async move { old.submit_wait(server_notice(), None).await }
    });
    assert_eq!(
        pump_until_done(&mut h, waiting).await,
        Outcome::Refused("host: gone".into())
    );

    // Neither the stale timer nor the outcome of the stale submit reaches the new instance.
    tokio::time::advance(Duration::from_secs(2)).await;
    h.deliver(delivery(NetEvent::ActionOutcome {
        id,
        outcome: Outcome::Confirmed,
    }));
    h.deliver(delivery(NetEvent::Ready));
    assert_eq!(next_event(&mut rx_new).await, NetEvent::Ready);

    // The new Ctx is served.
    new.notice(Source::Server, MsgTarget::User(SessionId(1)), "y")
        .unwrap();
    assert!(matches!(
        &pump(&mut h)[..],
        [HostEffect::Submit { instance, .. }] if instance == "a"
    ));
}

/// An action outcome for an unloaded instance is not delivered to its reloaded successor.
#[tokio::test]
async fn outcome_of_a_dead_instance_never_reaches_its_reloaded_successor() {
    let mut h = host();
    let e = notice_entry("a");
    let (_rx_old, old) = load(&mut h, e.clone(), table("dead/old", "normal", "all", 0)).await;
    let id = old
        .notice(Source::Server, MsgTarget::User(SessionId(1)), "x")
        .unwrap();
    assert!(matches!(&pump(&mut h)[..], [HostEffect::Submit { .. }]));

    let mut rx_new = sink("dead/new");
    h.reload("a", &e, &table("dead/new", "normal", "all", 0))
        .1
        .unwrap();
    init(&mut rx_new).await;
    h.deliver(delivery(NetEvent::ActionOutcome {
        id,
        outcome: Outcome::Confirmed,
    }));
    h.deliver(delivery(NetEvent::Ready));
    assert_eq!(next_event(&mut rx_new).await, NetEvent::Ready);
}

/// During graceful shutdown a module may send goodbye notices and nothing else.
#[tokio::test]
async fn graceful_shutdown_allows_goodbye_notices_only() {
    let mut h = host();
    let mut e = entry("a");
    e.scopes = Some(vec![
        "server.notice".into(),
        "user.kill".into(),
        "pseudo".into(),
    ]);
    let (mut rx, _ctx) = load(&mut h, e, table("goodbye/a", "goodbye", "all", 0)).await;
    assert!(h.set_pseudo("a", Some(SessionId(7))));

    let effects = h.unload("a", "bye").unwrap();
    // The pseudo-user stays until the module has said goodbye.
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, HostEffect::QuitPseudo { .. }))
    );
    assert_eq!(state_of(&h, "a"), ModuleState::Stopping);
    assert!(matches!(
        next_event(&mut rx).await,
        NetEvent::Shutdown { .. }
    ));

    // Both notices are forwarded; the kill is refused.
    let effects = pump(&mut h);
    let sources: Vec<Source> = effects
        .iter()
        .map(|e| match e {
            HostEffect::Submit {
                instance,
                action: Action::Message { source, .. },
                reply: None,
                ..
            } if instance == "a" => source.clone(),
            other => panic!("unexpected effect {other:?}"),
        })
        .collect();
    assert_eq!(sources, [Source::Server, Source::Pseudo(SessionId(7))]);

    let effects = reap_until_state(&mut h, "a", ModuleState::Unloaded).await;
    assert!(matches!(
        &effects[..],
        [HostEffect::QuitPseudo { session, reason }] if *session == SessionId(7) && reason == "bye"
    ));
    assert_eq!(h.status()[0].pseudo, None);
}

/// `shutdown_all` stops every module gracefully.
#[tokio::test]
async fn shutdown_all_stops_every_module_gracefully() {
    let mut h = host();
    let (mut rx_a, _) = load(&mut h, entry("a"), table("all/a", "normal", "all", 0)).await;
    let (mut rx_b, _) = load(&mut h, entry("b"), table("all/b", "normal", "all", 0)).await;
    let effects = h.shutdown_all("core shutdown");
    for i in ["a", "b"] {
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, HostEffect::Unloaded(x) if x == i))
        );
    }
    let shutdown = NetEvent::Shutdown {
        reason: "core shutdown".into(),
    };
    assert_eq!(next_event(&mut rx_a).await, shutdown);
    assert_eq!(next_event(&mut rx_b).await, shutdown);
    reap_until_state(&mut h, "a", ModuleState::Unloaded).await;
    reap_until_state(&mut h, "b", ModuleState::Unloaded).await;
}

/// The host checks scopes again on a raw submit that bypassed `Ctx`.
#[tokio::test]
async fn host_rechecks_scopes_of_a_raw_submit() {
    let mut h = host();
    let (_rx, ctx) = load(
        &mut h,
        notice_entry("a"),
        table("recheck/a", "normal", "all", 0),
    )
    .await;
    assert!(h.set_pseudo("a", Some(SessionId(5))));
    let raw = |id: u64, action: Action, reply| HostRequest::Submit {
        instance: "a".into(),
        generation: ctx.generation(),
        id: ActionId(id),
        action,
        reply,
    };
    let kill = Action::Kill {
        source: Source::Server,
        target: SessionId(9),
        reason: "x".into(),
    };
    // Not granted (`user.kill`): refused on the reply, never forwarded.
    let (tx, rx) = oneshot::channel();
    assert!(h.handle_request(raw(1, kill.clone(), Some(tx))).is_none());
    assert_eq!(
        rx.await.unwrap(),
        Outcome::Refused("scope: user.kill not granted to a".into())
    );
    // Without a reply it is just dropped.
    assert!(h.handle_request(raw(2, kill, None)).is_none());
    // A pseudo-user the module does not own.
    let (tx, rx) = oneshot::channel();
    let foreign = Action::Message {
        source: Source::Pseudo(SessionId(6)),
        target: MsgTarget::User(SessionId(1)),
        kind: MsgKind::Notice,
        text: "hi".into(),
    };
    assert!(h.handle_request(raw(3, foreign, Some(tx))).is_none());
    assert!(matches!(rx.await.unwrap(), Outcome::Refused(r) if r.contains("not owned")));
    // Core-only.
    let (tx, rx) = oneshot::channel();
    let reply = Action::DirectedReply {
        message: rustworld_mesh::MessageId(1),
        known: true,
    };
    assert!(h.handle_request(raw(4, reply, Some(tx))).is_none());
    assert!(matches!(rx.await.unwrap(), Outcome::Refused(r) if r.contains("core-only")));
    // A granted one goes through.
    assert!(matches!(
        h.handle_request(raw(5, server_notice(), None)),
        Some(HostEffect::Submit { .. })
    ));
}

/// A module whose `init` fails is marked failed.
#[tokio::test]
async fn init_failure_marks_the_module_failed() {
    let mut h = host();
    let mut rx = sink("initfail/a");
    h.load(&entry("a"), &table("initfail/a", "initfail", "all", 0))
        .unwrap();
    init(&mut rx).await;
    assert!(h.set_pseudo("a", Some(SessionId(3))));
    let effects = reap_until_effects(&mut h).await;
    assert!(effects.iter().any(|e| matches!(
        e,
        HostEffect::QuitPseudo { session, reason } if *session == SessionId(3) && reason == "init failed: boom"
    )));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::Unloaded(i) if i == "a"))
    );
    assert_eq!(state_of(&h, "a"), ModuleState::Failed);
}

/// A failed instance can still be unloaded.
#[tokio::test]
async fn unloading_a_failed_instance() {
    let mut h = host();
    let (mut rx, _) = load(
        &mut h,
        entry("a"),
        table("unload-failed/a", "panic", "all", 0),
    )
    .await;
    h.deliver(delivery(connected(1)));
    assert_eq!(next_event(&mut rx).await, connected(1));
    reap_until_effects(&mut h).await;
    assert_eq!(state_of(&h, "a"), ModuleState::Failed);

    // Already torn down: nothing more to do, but it is now unloaded and can be loaded again.
    assert!(h.unload("a", "bye").unwrap().is_empty());
    assert_eq!(state_of(&h, "a"), ModuleState::Unloaded);
    h.load(&entry("a"), &table("unload-failed/a", "normal", "all", 4))
        .unwrap();
    assert_eq!(init(&mut rx).await.0, 4);
    assert_eq!(state_of(&h, "a"), ModuleState::Running);
}

/// `submit_wait` receives its outcome on its own reply channel only.
#[tokio::test]
async fn submit_wait_gets_the_outcome_on_its_reply_only() {
    let mut h = host();
    let (mut rx, ctx) = load(
        &mut h,
        notice_entry("a"),
        table("wait/a", "normal", "all", 0),
    )
    .await;
    let waiting = tokio::spawn({
        let ctx = ctx.clone();
        async move {
            ctx.submit_wait(server_notice(), Some(Duration::from_secs(5)))
                .await
        }
    });
    let (id, reply) = loop {
        tokio::task::yield_now().await;
        if let Some(HostEffect::Submit {
            id,
            reply: Some(reply),
            ..
        }) = pump(&mut h).into_iter().next()
        {
            break (id, reply);
        }
    };
    reply.send(Outcome::Confirmed).unwrap();
    assert_eq!(waiting.await.unwrap(), Outcome::Confirmed);

    // A submit with a reply is not recorded for `ActionOutcome` delivery.
    h.deliver(delivery(NetEvent::ActionOutcome {
        id,
        outcome: Outcome::Confirmed,
    }));
    h.deliver(delivery(NetEvent::Ready));
    assert_eq!(next_event(&mut rx).await, NetEvent::Ready);
}

/// Next delivery of a `snapshots` (or `step`) probe.
async fn next_delivered(rx: &mut mpsc::UnboundedReceiver<Seen>) -> (NetEvent, Arc<State>) {
    match next(rx).await {
        Seen::Delivered(e, s) => (e, s),
        other => panic!("expected a delivery, got {other:?}"),
    }
}

/// The latest state and its sequence number, shared with the host the way the actor shares them.
#[derive(Clone)]
struct Latest {
    snapshot: Arc<RwLock<Arc<State>>>,
    seq: Arc<RwLock<Option<StateSeq>>>,
}

impl Latest {
    fn new() -> Self {
        Latest {
            snapshot: Arc::new(RwLock::new(Arc::new(State::new()))),
            seq: Arc::new(RwLock::new(None)),
        }
    }

    fn host(&self) -> ModuleHost {
        host_deps(
            None,
            None,
            Arc::clone(&self.snapshot),
            Arc::clone(&self.seq),
        )
    }

    /// Stores `state` as number `n`, as the actor does before delivering its batch.
    fn store(&self, state: State, n: u64) -> Arc<State> {
        let state = Arc::new(state);
        *self.snapshot.write().unwrap() = Arc::clone(&state);
        *self.seq.write().unwrap() = Some(StateSeq(n));
        state
    }

    fn current(&self) -> Arc<State> {
        Arc::clone(&self.snapshot.read().unwrap())
    }
}

/// A delivery of `event` from state `snapshot`, number `n`.
fn delivery_at(event: NetEvent, snapshot: &Arc<State>, n: u64) -> Delivery {
    Delivery {
        event,
        snapshot: Arc::clone(snapshot),
        seq: Some(StateSeq(n)),
    }
}

/// The deltas from `old` to `new`, as the actor would deliver them.
fn deltas(old: &State, new: &State) -> Vec<NetEvent> {
    rustworld_core::derive::derive(old, new, &[])
}

/// Folds deliveries the way a module would: reset to the snapshot on `Resync`, apply every other event.
fn fold(deliveries: &[(NetEvent, Arc<State>)]) -> ServiceView {
    let mut view = ServiceView::default();
    for (event, snapshot) in deliveries {
        if matches!(event, NetEvent::Resync) {
            view = ServiceView::from_state(snapshot);
        } else {
            view.apply(event);
        }
    }
    view
}

/// Lets the module task run until it waits again.
async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

/// A module that lost a delivery to a full inbox is sent a `Resync` with the current snapshot.
#[tokio::test]
async fn a_module_that_dropped_a_delta_is_resynced_with_the_current_snapshot() {
    let latest = Latest::new();
    let mut h = latest.host();
    let mut e = entry("a");
    e.settings.inbox = Some(2);
    let (mut rx, _ctx) = load(&mut h, e, table("stale/a", "snapshots", "all", 0)).await;
    let s1 = latest.store(State::new(), 1);

    // Current-thread runtime: the module does not run until this test awaits, so the inbox fills.
    h.deliver(delivery_at(connected(1), &s1, 1));
    h.deliver(delivery_at(connected(2), &s1, 1));
    h.deliver(delivery_at(connected(3), &s1, 1)); // Dropped: the module is now stale.
    h.deliver(delivery_at(connected(4), &s1, 1)); // Skipped while stale (no capacity for the Resync yet).
    assert_eq!((h.status()[0].dropped, h.status()[0].skipped), (1, 1));
    // Directed events are still offered while stale (and here dropped and counted).
    h.deliver(delivery_at(NetEvent::Timer { id: 1 }, &s1, 1));
    assert_eq!(h.status()[0].dropped, 2);

    assert_eq!(next_delivered(&mut rx).await.0, connected(1));
    assert_eq!(next_delivered(&mut rx).await.0, connected(2));

    // The state moved on; the next delivery finds room and sends Resync with it first. The delta that came
    // with that number is already part of it and is not delivered on top.
    let s2 = latest.store(State::new(), 2);
    h.deliver(delivery_at(connected(5), &s2, 2));
    let (event, snapshot) = next_delivered(&mut rx).await;
    assert_eq!(event, NetEvent::Resync);
    assert!(
        Arc::ptr_eq(&snapshot, &s2),
        "Resync must carry the current snapshot"
    );

    // Later deltas apply on top of the snapshot.
    let s3 = latest.store(State::new(), 3);
    h.deliver(delivery_at(connected(6), &s3, 3));
    let (event, snapshot) = next_delivered(&mut rx).await;
    assert_eq!(event, connected(6));
    assert!(Arc::ptr_eq(&snapshot, &s3));
    let s = &h.status()[0];
    assert_eq!((s.dropped, s.resyncs, s.skipped), (2, 1, 2));
    assert!(rx.try_recv().is_err(), "no other delivery expected");
}

/// The reap sends the pending `Resync` to a stale module as soon as its inbox has room.
#[tokio::test]
async fn reap_resyncs_a_stale_module_once_its_inbox_has_room() {
    let latest = Latest::new();
    let mut h = latest.host();
    let mut e = entry("a");
    e.settings.inbox = Some(2);
    let (mut rx, _ctx) = load(&mut h, e, table("stale-reap/a", "snapshots", "all", 0)).await;
    let s1 = latest.store(State::new(), 1);
    h.deliver(delivery_at(NetEvent::Ready, &s1, 1));
    h.deliver(delivery_at(connected(1), &s1, 1));
    h.deliver(delivery_at(connected(2), &s1, 1)); // Dropped: stale.
    // While the inbox is full, reap cannot resync and the module stays stale.
    assert!(h.reap().is_empty());
    assert_eq!(h.status()[0].resyncs, 0);
    assert_eq!(next_delivered(&mut rx).await.0, NetEvent::Ready);
    assert_eq!(next_delivered(&mut rx).await.0, connected(1));
    assert!(h.reap().is_empty());
    let (event, snapshot) = next_delivered(&mut rx).await;
    assert_eq!(event, NetEvent::Resync);
    assert!(Arc::ptr_eq(&snapshot, &latest.current()));
    assert_eq!(h.status()[0].resyncs, 1);
    // Resynced: deltas of later states flow again.
    let s2 = latest.store(State::new(), 2);
    h.deliver(delivery_at(connected(3), &s2, 2));
    assert_eq!(next_delivered(&mut rx).await.0, connected(3));
    assert!(rx.try_recv().is_err(), "no other delivery expected");
}

/// Fills a 2-entry inbox with two deltas of state 1, then offers `signals` (the first of them is dropped: the module
/// becomes stale; the others are skipped), lets the module drain and recovers through `reap`. Returns what the module
/// saw after the two deltas.
async fn signals_while_stale(tag: &str, signals: &[NetEvent]) -> (Vec<NetEvent>, ModuleHost) {
    let latest = Latest::new();
    let mut h = latest.host();
    let mut e = entry("a");
    e.settings.inbox = Some(2);
    let (mut rx, _ctx) = load(&mut h, e, table(tag, "snapshots", "all", 0)).await;
    let s1 = latest.store(State::new(), 1);
    h.deliver(delivery_at(connected(1), &s1, 1));
    h.deliver(delivery_at(connected(2), &s1, 1));
    for signal in signals {
        h.deliver(delivery_at(signal.clone(), &s1, 1));
    }
    assert_eq!(h.status()[0].dropped, 1);
    assert_eq!(next_delivered(&mut rx).await.0, connected(1));
    assert_eq!(next_delivered(&mut rx).await.0, connected(2));
    assert!(h.reap().is_empty());
    let mut seen = Vec::new();
    let (event, snapshot) = next_delivered(&mut rx).await;
    assert!(Arc::ptr_eq(&snapshot, &s1));
    seen.push(event);
    settle().await;
    while let Ok(Seen::Delivered(event, _)) = rx.try_recv() {
        seen.push(event);
    }
    (seen, h)
}

/// A `Ready` dropped while the inbox was full is sent again after the recovery `Resync`.
#[tokio::test]
async fn a_ready_dropped_while_full_is_resent_after_the_recovery_resync() {
    let (seen, h) = signals_while_stale("stale-ready/a", &[NetEvent::Ready]).await;
    assert_eq!(seen, vec![NetEvent::Resync, NetEvent::Ready]);
    let s = &h.status()[0];
    assert_eq!((s.dropped, s.resyncs, s.skipped), (1, 1, 0));
}

/// A `LinkLost` dropped while the inbox was full is sent again after the recovery `Resync`.
#[tokio::test]
async fn a_link_lost_dropped_while_full_is_resent_after_the_recovery_resync() {
    let lost = NetEvent::LinkLost {
        reason: "gone".into(),
    };
    let (seen, h) = signals_while_stale("stale-lost/a", std::slice::from_ref(&lost)).await;
    assert_eq!(seen, vec![NetEvent::Resync, lost]);
    assert_eq!(h.status()[0].resyncs, 1);
}

/// Of several link signals missed while stale, only the latest is sent after recovery.
#[tokio::test]
async fn the_latest_link_signal_missed_while_stale_wins() {
    let lost = NetEvent::LinkLost {
        reason: "gone".into(),
    };
    // Ready is dropped (stale), LinkLost skipped: only LinkLost follows the Resync.
    let (seen, h) = signals_while_stale("stale-latest/a", &[NetEvent::Ready, lost.clone()]).await;
    assert_eq!(seen, vec![NetEvent::Resync, lost.clone()]);
    assert_eq!(h.status()[0].skipped, 1);

    // The same when both are skipped after a lost delta.
    let (seen, h) = signals_while_stale(
        "stale-latest2/a",
        &[connected(3), NetEvent::Ready, lost.clone()],
    )
    .await;
    assert_eq!(seen, vec![NetEvent::Resync, lost]);
    assert_eq!(h.status()[0].skipped, 2);
}

/// Recovery waits until the inbox has room for both the `Resync` and the pending link signal.
#[tokio::test]
async fn recovery_waits_for_room_for_both_the_resync_and_the_pending_signal() {
    let latest = Latest::new();
    let mut h = latest.host();
    let mut e = entry("a");
    e.settings.inbox = Some(2);
    let tag = "stale-room/a";
    let gate = gate(tag);
    let (mut rx, _ctx) = load(&mut h, e, table(tag, "step", "all", 0)).await;
    let s1 = latest.store(State::new(), 1);
    h.deliver(delivery_at(connected(1), &s1, 1));
    h.deliver(delivery_at(connected(2), &s1, 1));
    h.deliver(delivery_at(NetEvent::Ready, &s1, 1)); // Dropped: stale, Ready pending.
    // The module takes connected(1) and waits at its gate: room for one delivery only.
    settle().await;
    assert_eq!(h.status()[0].inbox_len, 1);
    assert!(h.reap().is_empty());
    h.deliver(delivery_at(NetEvent::Timer { id: 1 }, &s1, 1)); // Directed: fits in the free entry.
    assert_eq!(
        h.status()[0].resyncs,
        0,
        "Resync and Ready must not be split"
    );
    // Let it handle connected(1), connected(2) and the timer: now there is room for both.
    gate.add_permits(3);
    assert_eq!(next_delivered(&mut rx).await.0, connected(1));
    assert_eq!(next_delivered(&mut rx).await.0, connected(2));
    assert_eq!(next_delivered(&mut rx).await.0, NetEvent::Timer { id: 1 });
    settle().await;
    assert!(h.reap().is_empty());
    assert_eq!(h.status()[0].resyncs, 1);
    gate.add_permits(2);
    assert_eq!(next_delivered(&mut rx).await.0, NetEvent::Resync);
    assert_eq!(next_delivered(&mut rx).await.0, NetEvent::Ready);
}

/// A batch of several deltas from one state: the module falls behind in the middle of one batch and recovers in the
/// middle of the next. What it was delivered folds to the latest view.
#[tokio::test]
async fn recovery_in_the_middle_of_a_batch_folds_to_the_latest_view() {
    let latest = Latest::new();
    let mut h = latest.host();
    let mut e = entry("a");
    e.settings.inbox = Some(3);
    let tag = "stale-batch/a";
    let gate = gate(tag);
    let (mut rx, _ctx) = load(&mut h, e, table(tag, "step", "all", 0)).await;
    gate.add_permits(1_000);

    let users = |n: u128| {
        (1..=n).fold(StateBuilder::new(), |b, i| {
            b.user(i, &format!("u{i}"), "id", "host", &format!("10.0.0.{i}"))
        })
    };
    let s0 = State::new();
    let s1 = users(5).build();
    let s2 = users(5)
        .member("#a", 1, true, false)
        .member("#a", 2, false, true)
        .member("#b", 3, false, false)
        .topic("#a", "hello", "u1")
        .build();
    let s3 = users(6)
        .member("#a", 1, true, false)
        .member("#b", 3, false, false)
        .member("#b", 6, false, false)
        .build();

    // State 1: five connects into an inbox of three; the module is stale from the fourth.
    let b1 = deltas(&s0, &s1);
    assert!(b1.len() >= 5, "{b1:?}");
    let s1 = latest.store(s1, 1);
    for event in &b1 {
        h.deliver(delivery_at(event.clone(), &s1, 1));
    }
    assert_eq!(h.status()[0].dropped, 1);

    // State 2: the first deltas are skipped (stale, no room); the module drains; the next delta of the batch finds
    // room and recovers with Resync of state 2, and the rest of the batch is already part of it.
    let b2 = deltas(&s1, &s2);
    assert!(b2.len() >= 4, "{b2:?}");
    let s2 = latest.store(s2, 2);
    let (head, tail) = b2.split_at(2);
    for event in head {
        h.deliver(delivery_at(event.clone(), &s2, 2));
    }
    assert_eq!(h.status()[0].resyncs, 0);
    let mut delivered = Vec::new();
    for _ in 0..3 {
        delivered.push(next_delivered(&mut rx).await);
    }
    settle().await;
    for event in tail {
        h.deliver(delivery_at(event.clone(), &s2, 2));
    }
    assert_eq!(h.status()[0].resyncs, 1);

    // State 3 applies on top (the module keeps up: nothing more is lost).
    let b3 = deltas(&s2, &s3);
    assert!(b3.len() >= 3, "{b3:?}");
    let s3 = latest.store(s3, 3);
    for event in &b3 {
        settle().await;
        h.deliver(delivery_at(event.clone(), &s3, 3));
    }
    settle().await;
    while let Ok(Seen::Delivered(event, snapshot)) = rx.try_recv() {
        delivered.push((event, snapshot));
    }
    let events: Vec<&NetEvent> = delivered.iter().map(|(e, _)| e).collect();
    let resyncs = events
        .iter()
        .filter(|e| matches!(e, NetEvent::Resync))
        .count();
    assert_eq!(resyncs, 1, "{events:?}");
    assert_eq!(delivered.len(), 3 + 1 + b3.len(), "{events:?}");
    assert_eq!(fold(&delivered), ServiceView::from_state(&s3));
    let s = &h.status()[0];
    assert_eq!(
        (s.dropped, s.resyncs, s.skipped),
        (1, 1, (b1.len() - 4 + b2.len()) as u64)
    );
}

/// A stale module whose inbox stays full for five seconds is unloaded.
#[tokio::test(start_paused = true)]
async fn a_stale_module_whose_inbox_stays_full_is_unloaded_after_five_seconds() {
    let latest = Latest::new();
    let mut h = latest.host();
    let mut e = entry("a");
    e.settings.inbox = Some(2);
    let mut rx = sink("stale-overflow/a");
    h.load(&e, &table("stale-overflow/a", "block", "all", 0))
        .unwrap();
    // No timeouts here: a pending timer would let the paused clock auto-advance.
    assert!(matches!(rx.recv().await.unwrap(), Seen::Init { .. }));
    let s1 = latest.store(State::new(), 1);
    h.deliver(delivery_at(NetEvent::Ready, &s1, 1));
    assert!(matches!(
        rx.recv().await.unwrap(),
        Seen::Event(NetEvent::Ready)
    ));
    // The module now blocks for good: two deltas fill its inbox, the third makes it stale.
    for n in 1..=3 {
        h.deliver(delivery_at(connected(n), &s1, 1));
    }
    assert!(h.take_effects().is_empty());

    tokio::time::advance(Duration::from_millis(4_999)).await;
    h.deliver(delivery_at(connected(4), &s1, 1)); // Skipped while stale.
    assert!(h.reap().is_empty());
    assert!(h.take_effects().is_empty());
    assert_eq!(state_of(&h, "a"), ModuleState::Running);

    // A skipped signal still checks the overflow clock: five seconds full, unloaded.
    tokio::time::advance(Duration::from_millis(1)).await;
    h.deliver(delivery_at(
        NetEvent::LinkLost {
            reason: "gone".into(),
        },
        &s1,
        1,
    ));
    let effects = h.take_effects();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::Unloaded(i) if i == "a")),
        "{effects:?}"
    );
    assert_eq!(state_of(&h, "a"), ModuleState::Unloaded);
    let s = &h.status()[0];
    assert_eq!((s.dropped, s.resyncs, s.skipped), (1, 0, 2));
    // Unloaded: nothing is resynced any more.
    assert!(h.reap().is_empty());
    assert_eq!(h.status()[0].resyncs, 0);
}

/// A module that wants pseudo presence without the `pseudo` grant is refused.
#[tokio::test]
async fn pseudo_presence_without_the_pseudo_grant_is_refused() {
    let mut h = host();
    let mut t = table("nopseudo/a", "normal", "all", 0);
    t.insert("pseudo".into(), "NoPseudo".into());
    let mut e = entry("a");
    e.scopes = Some(vec!["server.notice".into()]);
    let mut rx = sink("nopseudo/a");
    assert!(matches!(
        h.load(&e, &t),
        Err(HostError::Config(msg)) if msg == "presence = pseudo requires scope pseudo"
    ));
    assert!(h.status().is_empty());
    assert!(matches!(
        h.load_restored(&e, &t, None, Vec::new()),
        Err(HostError::Config(_))
    ));
    assert!(h.status().is_empty());
    tokio::task::yield_now().await;
    assert!(
        rx.try_recv().is_err(),
        "the module must not have been started"
    );

    // With the grant it loads.
    e.scopes.get_or_insert_with(Vec::new).push("pseudo".into());
    h.load(&e, &t).unwrap();
    assert!(matches!(next(&mut rx).await, Seen::Init { .. }));
    assert!(matches!(h.presence("a"), Some(Presence::Pseudo { .. })));
}

/// A timer that fires while the inbox is full is not dropped: it waits for room and comes after what was queued.
#[tokio::test]
async fn a_timer_firing_on_a_full_inbox_waits_for_room() {
    let latest = Latest::new();
    let mut h = latest.host();
    let mut e = entry("a");
    e.settings.inbox = Some(2);
    let tag = "timer-full/a";
    let gate = gate(tag);
    let (mut rx, ctx) = load(&mut h, e, table(tag, "step", "all", 0)).await;
    let s1 = latest.store(State::new(), 1);
    h.deliver(delivery_at(connected(1), &s1, 1));
    settle().await; // The module takes connected(1) and waits at its gate.
    h.deliver(delivery_at(connected(2), &s1, 1));
    h.deliver(delivery_at(connected(3), &s1, 1));
    assert_eq!(h.status()[0].inbox_len, 2, "the inbox is full");
    let id = ctx.set_timer(Duration::from_millis(1)).unwrap();
    pump(&mut h);
    tokio::time::sleep(Duration::from_millis(50)).await; // It fires on the full inbox.
    gate.add_permits(4);
    assert_eq!(next_delivered(&mut rx).await.0, connected(1));
    assert_eq!(next_delivered(&mut rx).await.0, connected(2));
    assert_eq!(next_delivered(&mut rx).await.0, connected(3));
    assert_eq!(next_delivered(&mut rx).await.0, NetEvent::Timer { id });
    assert_eq!(h.status()[0].dropped, 0);
}
