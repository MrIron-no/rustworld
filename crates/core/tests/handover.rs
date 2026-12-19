//! Module state handover: freeze, encode, decode and restore.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use rustworld_core::actor::{Core, CoreError, CoreHandle, Services};
use rustworld_core::config::{self, LoadedConfig};
use rustworld_core::handover::{
    self, CoreHandoverBlob, HANDOVER_FORMAT, HandoverError, TestWallClock,
};
use rustworld_core::{
    BoxFuture, Ctx, Delivery, Manifest, Module, ModuleError, NetEvent, Presence, PseudoConfig,
    PseudoState, Registry, Scope, StateSeq, Subscription,
};
use rustworld_mesh::fake::{FakeControl, FakeMesh, SESSION_BASE};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{
    Action, ActionId, MeshHandle, MsgKind, MsgTarget, ServerId, SessionId, Source, State,
};
use tokio::time::Instant;
use tracing_subscriber::layer::SubscriberExt;

// Counter module: counts `UserConnected` events and saves the count.

#[derive(Debug, Clone, PartialEq)]
enum Seen {
    Count(u64),
    Ready(Option<SessionId>),
    Submitted(ActionId),
    Timer { id: u64, at: Instant },
    TimerSet(u64),
    Event(NetEvent),
}

static SEEN: LazyLock<Mutex<BTreeMap<String, Vec<Seen>>>> = LazyLock::new(Default::default);

fn record(tag: &str, s: Seen) {
    SEEN.lock()
        .unwrap()
        .entry(tag.to_owned())
        .or_default()
        .push(s);
}

fn seen(tag: &str) -> Vec<Seen> {
    SEEN.lock().unwrap().get(tag).cloned().unwrap_or_default()
}

fn counts(tag: &str) -> Vec<u64> {
    seen(tag)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Count(n) => Some(n),
            _ => None,
        })
        .collect()
}

fn submitted(tag: &str) -> Vec<ActionId> {
    seen(tag)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Submitted(id) => Some(id),
            _ => None,
        })
        .collect()
}

fn readies(tag: &str) -> Vec<Option<SessionId>> {
    seen(tag)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Ready(p) => Some(p),
            _ => None,
        })
        .collect()
}

struct Counter {
    tag: String,
    count: u64,
    presence: Presence,
    /// Sets a 10 s timer in `init` unless restored.
    timer: bool,
    /// Sets a 10 s timer in `init`, restored or not.
    timer_always: bool,
    /// Sleeps 200 ms after counting a `UserConnected`, so later deliveries queue in its inbox.
    slow: bool,
    /// Submits a notice on every `Ready`.
    submit_on_ready: bool,
    restored: bool,
}

/// The counter's state format.
const COUNTER_VERSION: u32 = 1;

fn counter(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    let flag = |k: &str| raw.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
    let presence = match raw.get("nick").and_then(|v| v.as_str()) {
        Some(nick) => Presence::Pseudo {
            nick: nick.to_owned(),
            ident: "svc".into(),
            host: "services.test".into(),
            realname: "Counter".into(),
            umodes: "+i".into(),
            channels: vec![],
            join: Default::default(),
        },
        None => Presence::None,
    };
    Ok(Box::new(Counter {
        tag: raw
            .get("tag")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned(),
        count: 0,
        presence,
        timer: flag("timer"),
        timer_always: flag("timer_always"),
        slow: flag("slow"),
        submit_on_ready: flag("submit_on_ready"),
        restored: false,
    }))
}

impl Module for Counter {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: self.presence.clone(),
            subscription: Subscription::all(),
            scopes: [Scope::Pseudo, Scope::ServerNotice, Scope::Broadcast]
                .into_iter()
                .collect(),
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            if self.timer_always || (self.timer && !self.restored) {
                let id = ctx.set_timer(Duration::from_secs(10))?;
                record(&self.tag, Seen::TimerSet(id));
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
            match &d.event {
                NetEvent::UserConnected { .. } => {
                    self.count += 1;
                    record(&self.tag, Seen::Count(self.count));
                    if self.slow {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
                NetEvent::Ready => {
                    record(&self.tag, Seen::Ready(ctx.my_pseudo()));
                    if self.submit_on_ready {
                        let id = ctx.submit(Action::Message {
                            source: Source::Server,
                            target: MsgTarget::Broadcast,
                            kind: MsgKind::Notice,
                            text: "hello".into(),
                        })?;
                        record(&self.tag, Seen::Submitted(id));
                    }
                }
                NetEvent::Timer { id } => record(
                    &self.tag,
                    Seen::Timer {
                        id: *id,
                        at: Instant::now(),
                    },
                ),
                _ => {}
            }
            record(&self.tag, Seen::Event(d.event.clone()));
            Ok(())
        })
    }

    fn save_state(&self) -> Option<(u32, Vec<u8>)> {
        Some((COUNTER_VERSION, self.count.to_le_bytes().to_vec()))
    }

    /// Takes the count first, then checks the version: a rejected restore leaves the module half-restored, so the
    /// host must rebuild it.
    fn restore_state(&mut self, version: u32, bytes: &[u8]) -> Result<(), ModuleError> {
        let raw: [u8; 8] = bytes
            .try_into()
            .map_err(|_| ModuleError::State("bad length".into()))?;
        self.count = u64::from_le_bytes(raw);
        if version != COUNTER_VERSION {
            return Err(ModuleError::State(format!("unknown version {version}")));
        }
        self.restored = true;
        Ok(())
    }
}

static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn unique(name: &str) -> String {
    format!(
        "{name}-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    )
}

struct Mod {
    instance: &'static str,
    table: toml::Table,
}

/// A counter `instance` with a fresh tag and `flags` set to true.
fn module(instance: &'static str, flags: &[&str]) -> (Mod, String) {
    let tag = unique(instance);
    let mut table = toml::Table::new();
    table.insert("tag".into(), tag.clone().into());
    for f in flags {
        table.insert((*f).into(), true.into());
    }
    (Mod { instance, table }, tag)
}

/// The same module config again (same tag), for the restored core.
fn again(m: &Mod) -> Mod {
    Mod {
        instance: m.instance,
        table: m.table.clone(),
    }
}

fn with_nick(mut m: Mod, nick: &str) -> Mod {
    m.table.insert("nick".into(), nick.into());
    m
}

fn write_config(mods: &[Mod]) -> (LoadedConfig, PathBuf) {
    let dir = std::env::temp_dir().join(unique("rw-handover"));
    std::fs::create_dir_all(&dir).unwrap();
    let mut core = String::from(
        "[member]\nname = \"rw.test\"\nid = 7\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n\
         [upgrade]\nmax_freeze_ms = 500\n",
    );
    for m in mods {
        std::fs::write(
            dir.join(format!("{}.toml", m.instance)),
            format!(
                "{}\n[core]\ninbox = 256\n",
                toml::to_string(&m.table).unwrap()
            ),
        )
        .unwrap();
        core.push_str(&format!(
            "[[module]]\ninstance = \"{0}\"\nkind = \"counter\"\nconfig = \"{0}.toml\"\n",
            m.instance
        ));
    }
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, core).unwrap();
    (config::load(&path).unwrap(), path)
}

fn registry() -> Registry {
    let mut r = Registry::new();
    r.register("counter", counter);
    r
}

fn services(path: PathBuf, clock: &TestWallClock) -> Services {
    Services {
        config_path: Some(path),
        clock: Arc::new(clock.clone()),
        ..Services::default()
    }
}

fn mesh() -> (MeshHandle, FakeControl) {
    FakeMesh::new("rw.test", ServerId(7))
}

fn start(mods: &[Mod], clock: &TestWallClock) -> (CoreHandle, FakeControl) {
    let (cfg, path) = write_config(mods);
    let (mesh, fake) = mesh();
    (
        Core::start(cfg, mesh, registry(), services(path, clock)),
        fake,
    )
}

fn restore(
    mods: &[Mod],
    clock: &TestWallClock,
    blob: CoreHandoverBlob,
) -> (CoreHandle, FakeControl) {
    let (mesh, fake) = mesh();
    (restore_on(mods, clock, blob, mesh), fake)
}

fn restore_on(
    mods: &[Mod],
    clock: &TestWallClock,
    blob: CoreHandoverBlob,
    mesh: MeshHandle,
) -> CoreHandle {
    let (cfg, path) = write_config(mods);
    Core::start_restored(cfg, mesh, registry(), services(path, clock), blob)
}

/// Polls `f` every 5 ms until it holds; panics after 30 s (of tokio time, which may be paused).
async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn user(n: u128, nick: &str) -> State {
    StateBuilder::new()
        .user(n, nick, "u", "h", "10.0.0.1")
        .build()
}

/// Freezes `core` and round-trips the blob through `encode`/`decode`.
async fn freeze(core: &CoreHandle) -> CoreHandoverBlob {
    let blob = core.freeze().await.unwrap();
    handover::decode(&handover::encode(&blob).unwrap()).unwrap()
}

/// WARN and higher messages, captured by a thread-local subscriber (tokio tests run on one thread).
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<String>>>);

impl Captured {
    fn messages(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }

    fn has(&self, text: &str) -> bool {
        self.messages().iter().any(|m| m.contains(text))
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Captured {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if *event.metadata().level() > tracing::Level::WARN {
            return;
        }
        struct Message(String);
        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }
        let mut m = Message(String::new());
        event.record(&mut m);
        self.0.lock().unwrap().push(m.0);
    }
}

fn capture() -> (Captured, tracing::subscriber::DefaultGuard) {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::registry().with(captured.clone());
    (captured, tracing::subscriber::set_default(subscriber))
}

/// A module's own state counter carries on from its frozen value after a restore.
#[tokio::test]
async fn counter_continues_after_freeze_and_restore() {
    let clock = TestWallClock::new(1_000_000);
    let (m, tag) = module("count", &[]);
    let (core, fake) = start(&[again(&m)], &clock);
    fake.link();
    fake.push_live(user(1, "alice"), vec![]);
    until("first count", || counts(&tag) == vec![1]).await;

    let blob = freeze(&core).await;
    assert_eq!(blob.format, HANDOVER_FORMAT);
    assert_eq!(blob.member, "rw.test");
    // The link's snapshot is state 1, alice's state 2.
    assert_eq!(blob.seq, Some(StateSeq(2)));
    assert_eq!(blob.modules.len(), 1);
    assert_eq!(blob.modules[0].instance, "count");
    assert_eq!(blob.modules[0].kind, "counter");
    core.shutdown_frozen().await.unwrap();
    assert!(*core.subscribe_shutdown().borrow());

    let (core2, fake2) = restore(&[m], &clock, blob);
    fake2.link();
    fake2.push_live(user(2, "bob"), vec![]);
    until("count continues", || counts(&tag) == vec![1, 2]).await;
    // The new process loads the module with the settings of its file.
    assert_eq!(core2.modules().await.unwrap()[0].inbox_cap, 256);
}

/// A module that rejects the saved state version starts fresh and a warning is logged.
#[tokio::test]
async fn rejected_version_starts_fresh_with_warn() {
    let (captured, _guard) = capture();
    let clock = TestWallClock::new(1_000_000);
    let (m, tag) = module("count", &[]);
    let (core, fake) = start(&[again(&m)], &clock);
    fake.link();
    fake.push_live(user(1, "alice"), vec![]);
    until("first count", || counts(&tag) == vec![1]).await;

    let mut blob = freeze(&core).await;
    core.shutdown_frozen().await.unwrap();
    blob.modules[0].version = 99;

    let (_core2, fake2) = restore(&[m], &clock, blob);
    fake2.link();
    fake2.push_live(user(2, "bob"), vec![]);
    // Fresh: the half-restored module (count 1) was rebuilt, so the count starts over.
    until("fresh count", || counts(&tag) == vec![1, 1]).await;
    assert!(
        captured.has("module count state not restored: state: unknown version 99"),
        "{:?}",
        captured.messages()
    );
}

/// Restored timers fire after their remaining delay, not their full one.
#[tokio::test(start_paused = true)]
async fn timers_are_rearmed_with_the_remaining_delay() {
    let clock = TestWallClock::new(1_000_000);
    let (m, tag) = module("tick", &["timer"]);
    let (core, _fake) = start(&[again(&m)], &clock);
    until("timer set", || {
        seen(&tag).iter().any(|s| matches!(s, Seen::TimerSet(_)))
    })
    .await;
    let set_at = clock_now(&clock);

    clock.advance(Duration::from_secs(4));
    let blob = freeze(&core).await;
    core.shutdown_frozen().await.unwrap();
    assert_eq!(blob.timers.len(), 1);
    assert_eq!(blob.timers[0].instance, "tick");
    assert_eq!(blob.timers[0].due_unix_ms, set_at + 10_000);
    let id = blob.timers[0].id;

    let restored_at = Instant::now();
    let (_core2, _fake2) = restore(&[m], &clock, blob);
    until("timer fired", || {
        seen(&tag).iter().any(|s| matches!(s, Seen::Timer { .. }))
    })
    .await;
    let fired = seen(&tag)
        .into_iter()
        .find_map(|s| match s {
            Seen::Timer { id, at } => Some((id, at)),
            _ => None,
        })
        .unwrap();
    assert_eq!(fired.0, id);
    let after = fired.1 - restored_at;
    assert!(
        after >= Duration::from_secs(6) && after < Duration::from_millis(6_100),
        "fired {after:?} after restore"
    );
}

fn clock_now(clock: &TestWallClock) -> u64 {
    use rustworld_core::handover::WallClock;
    clock.now_unix_ms()
}

/// A timer whose deadline passed during the handover fires immediately.
#[tokio::test(start_paused = true)]
async fn overdue_timer_fires_at_once() {
    let clock = TestWallClock::new(1_000_000);
    let (m, tag) = module("tick", &["timer"]);
    let (core, _fake) = start(&[again(&m)], &clock);
    until("timer set", || {
        seen(&tag).iter().any(|s| matches!(s, Seen::TimerSet(_)))
    })
    .await;
    let blob = freeze(&core).await;
    core.shutdown_frozen().await.unwrap();

    clock.advance(Duration::from_secs(60));
    let restored_at = Instant::now();
    let (_core2, _fake2) = restore(&[m], &clock, blob);
    until("timer fired", || {
        seen(&tag).iter().any(|s| matches!(s, Seen::Timer { .. }))
    })
    .await;
    let at = seen(&tag)
        .into_iter()
        .find_map(|s| match s {
            Seen::Timer { at, .. } => Some(at),
            _ => None,
        })
        .unwrap();
    assert!(at - restored_at < Duration::from_millis(100));
}

/// Action ids issued after a restore continue past the saved sequence.
#[tokio::test]
async fn action_ids_keep_increasing_after_restore() {
    let clock = TestWallClock::new(1_000_000);
    let (m, tag) = module("sub", &["submit_on_ready"]);
    let (core, fake) = start(&[again(&m)], &clock);
    fake.link();
    until("first submit", || submitted(&tag).len() == 1).await;
    let before = submitted(&tag)[0];

    let blob = freeze(&core).await;
    assert!(blob.action_seq > before.0);
    core.shutdown_frozen().await.unwrap();

    let (_core2, fake2) = restore(&[m], &clock, blob.clone());
    fake2.link();
    until("second submit", || submitted(&tag).len() == 2).await;
    let after = submitted(&tag)[1];
    assert!(after > before, "{after:?} > {before:?}");
    assert!(after.0 >= blob.action_seq);
    until("submitted to the new mesh", || {
        fake2.submitted().iter().any(|(id, _)| *id == after)
    })
    .await;
}

/// The state holding only the restored pseudo-user `Svc` (session `SESSION_BASE`).
fn own_pseudo_state() -> State {
    StateBuilder::new()
        .user(SESSION_BASE, "Svc", "svc", "services.test", "0")
        .build()
}

/// `state` with every user owned by server `owner`.
fn owned_by(mut state: State, owner: ServerId) -> State {
    for user in state.users.values_mut() {
        user.owner.server = owner;
    }
    state
}

/// A pseudo-user's live session is kept across the restore without being introduced again.
#[tokio::test]
async fn pseudo_session_is_kept_without_introduce() {
    let clock = TestWallClock::new(1_000_000);
    let (m, tag) = module("svc", &[]);
    let m = with_nick(m, "Svc");
    let (core, fake) = start(&[again(&m)], &clock);
    fake.link();
    let session = SessionId(SESSION_BASE);
    until("introduced", || fake.pseudo_users() == vec![session]).await;
    until("ready with pseudo", || {
        readies(&tag).last() == Some(&Some(session))
    })
    .await;

    let blob = freeze(&core).await;
    assert_eq!(blob.presence.pseudos["svc"].session, Some(session));
    core.shutdown_frozen().await.unwrap();

    // The new process's mesh already has the pseudo-user in its state, owned by this member (id 7).
    let (mesh2, fake2) = mesh();
    fake2.push_live(owned_by(own_pseudo_state(), ServerId(7)), vec![]);
    let core2 = restore_on(&[m], &clock, blob, mesh2);
    fake2.link();
    until("ready after restore", || readies(&tag).len() == 2).await;
    assert_eq!(
        readies(&tag)[1],
        Some(session),
        "my_pseudo() is set at Ready"
    );
    let modules = core2.modules().await.unwrap();
    assert_eq!(modules[0].pseudo, Some(session));
    assert!(
        !fake2
            .submitted()
            .iter()
            .any(|(_, a)| matches!(a, Action::Introduce(_))),
        "no Introduce after restore: {:?}",
        fake2.submitted()
    );
}

/// A saved pseudo session that the network now attributes to another server is introduced again.
#[tokio::test]
async fn restored_pseudo_session_owned_by_another_server_is_reintroduced() {
    let clock = TestWallClock::new(1_000_000);
    let (m, tag) = module("svc2", &[]);
    let m = with_nick(m, "Svc");
    let (core, fake) = start(&[again(&m)], &clock);
    fake.link();
    let session = SessionId(SESSION_BASE);
    until("introduced", || fake.pseudo_users() == vec![session]).await;
    until("ready with pseudo", || {
        readies(&tag).last() == Some(&Some(session))
    })
    .await;
    let blob = freeze(&core).await;
    core.shutdown_frozen().await.unwrap();

    // The blob's session is a user in the new state, but owned by server 1, not by this member (7).
    let (mesh2, fake2) = mesh();
    fake2.push_live(owned_by(own_pseudo_state(), ServerId(1)), vec![]);
    let _core2 = restore_on(&[m], &clock, blob, mesh2);
    fake2.link();
    until("introduced afresh", || {
        fake2
            .submitted()
            .iter()
            .any(|(_, a)| matches!(a, Action::Introduce(_)))
    })
    .await;
    until("ready after restore", || readies(&tag).len() == 2).await;
}

/// Thawing a frozen core resumes event processing.
#[tokio::test]
async fn thaw_resumes_processing() {
    let clock = TestWallClock::new(1_000_000);
    let (m, tag) = module("count", &[]);
    let (core, fake) = start(&[m], &clock);
    fake.link();
    fake.push_live(user(1, "alice"), vec![]);
    until("first count", || counts(&tag) == vec![1]).await;

    let _blob = core.freeze().await.unwrap();
    assert_eq!(core.freeze().await.unwrap_err(), CoreError::Frozen);
    assert_eq!(core.load("count").await.unwrap_err(), CoreError::Frozen);
    fake.push_live(user(2, "bob"), vec![]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(counts(&tag), vec![1], "nothing is delivered while frozen");
    assert!(core.status().await.is_ok(), "status is served while frozen");

    core.thaw().await.unwrap();
    until("count resumes", || counts(&tag) == vec![1, 2]).await;
    assert_eq!(core.thaw().await.unwrap_err(), CoreError::NotFrozen);
    assert_eq!(
        core.shutdown_frozen().await.unwrap_err(),
        CoreError::NotFrozen
    );
}

/// State saved for an instance that is not configured is ignored.
#[tokio::test]
async fn unknown_instance_in_blob_is_ignored() {
    let (captured, _guard) = capture();
    let clock = TestWallClock::new(1_000_000);
    let (a, tag_a) = module("a", &["timer"]);
    let (core, fake) = start(&[a], &clock);
    fake.link();
    until("timer set", || {
        seen(&tag_a).iter().any(|s| matches!(s, Seen::TimerSet(_)))
    })
    .await;
    let blob = freeze(&core).await;
    core.shutdown_frozen().await.unwrap();
    assert_eq!(blob.modules[0].instance, "a");

    let (b, tag_b) = module("b", &[]);
    let (core2, fake2) = restore(&[b], &clock, blob);
    fake2.link();
    fake2.push_live(user(1, "alice"), vec![]);
    until("b runs", || counts(&tag_b) == vec![1]).await;
    let modules = core2.modules().await.unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].instance, "b");
    assert!(
        captured.has("handover: no module a in config"),
        "{:?}",
        captured.messages()
    );
}

/// Decoding a blob of an unknown format version fails.
#[tokio::test]
async fn decoding_an_unknown_format_fails() {
    // Format 1 (a final position instead of a state sequence number) is no longer read.
    for format in [1, 3] {
        let blob = CoreHandoverBlob {
            format,
            member: "rw.test".into(),
            seq: None,
            modules: vec![],
            timers: vec![],
            action_seq: 1,
            presence: Default::default(),
            pools: vec![],
        };
        let bytes = handover::encode(&blob).unwrap();
        assert!(matches!(
            handover::decode(&bytes),
            Err(HandoverError::UnsupportedFormat(f)) if f == format
        ));
    }
    assert_eq!(HANDOVER_FORMAT, 2);
    let ok = CoreHandoverBlob {
        format: HANDOVER_FORMAT,
        member: "rw.test".into(),
        seq: Some(StateSeq(7)),
        modules: vec![],
        timers: vec![],
        action_seq: 1,
        presence: Default::default(),
        pools: vec![],
    };
    assert_eq!(
        handover::decode(&handover::encode(&ok).unwrap()).unwrap(),
        ok
    );
    assert!(matches!(
        handover::decode(b"garbage"),
        Err(HandoverError::Decode(_))
    ));
}

fn empty_blob() -> CoreHandoverBlob {
    CoreHandoverBlob {
        format: HANDOVER_FORMAT,
        member: "rw.test".into(),
        seq: None,
        modules: vec![],
        timers: vec![],
        action_seq: 1,
        presence: Default::default(),
        pools: vec![],
    }
}

fn round_trip(blob: &CoreHandoverBlob) -> Result<CoreHandoverBlob, HandoverError> {
    handover::decode(&handover::encode(blob).unwrap())
}

/// Decoding bounds element counts and the action sequence so a corrupt blob cannot exhaust memory or wrap ids.
#[test]
fn decode_caps_the_counts_and_the_action_seq() {
    let module = |i: usize| handover::ModuleBlob {
        instance: format!("m{i}"),
        kind: "k".into(),
        version: 1,
        bytes: vec![],
    };
    let timer = |i: usize| handover::TimerBlob {
        instance: "m".into(),
        id: i as u64,
        due_unix_ms: 0,
    };
    let pseudo = || PseudoState {
        session: None,
        spec: PseudoConfig {
            nick: "N".into(),
            ident: "i".into(),
            host: "h".into(),
            realname: "r".into(),
            umodes: String::new(),
            channels: vec![],
            join: Default::default(),
        },
        introduced: false,
        collisions: 0,
        joins_pending: false,
        seen: false,
    };

    let mut blob = empty_blob();
    blob.modules = (0..handover::MAX_MODULES).map(module).collect();
    round_trip(&blob).unwrap();
    blob.modules.push(module(handover::MAX_MODULES));
    let err = round_trip(&blob).unwrap_err();
    assert!(matches!(err, HandoverError::Decode(_)), "{err:?}");
    assert!(err.to_string().contains("modules"), "{err}");

    let mut blob = empty_blob();
    blob.timers = (0..handover::MAX_TIMERS).map(timer).collect();
    round_trip(&blob).unwrap();
    blob.timers.push(timer(handover::MAX_TIMERS));
    let err = round_trip(&blob).unwrap_err();
    assert!(matches!(err, HandoverError::Decode(_)), "{err:?}");
    assert!(err.to_string().contains("timers"), "{err}");

    let mut blob = empty_blob();
    for i in 0..handover::MAX_PSEUDOS {
        blob.presence.pseudos.insert(format!("p{i}"), pseudo());
    }
    round_trip(&blob).unwrap();
    blob.presence.pseudos.insert("one-more".into(), pseudo());
    let err = round_trip(&blob).unwrap_err();
    assert!(matches!(err, HandoverError::Decode(_)), "{err:?}");
    assert!(err.to_string().contains("pseudo"), "{err}");

    let mut blob = empty_blob();
    blob.action_seq = u64::MAX / 2;
    round_trip(&blob).unwrap();
    blob.action_seq = u64::MAX / 2 + 1;
    let err = round_trip(&blob).unwrap_err();
    assert!(matches!(err, HandoverError::Decode(_)), "{err:?}");
    assert!(err.to_string().contains("action_seq"), "{err}");
}

/// Thawing re-arms the timers that were stopped by the freeze.
#[tokio::test(start_paused = true)]
async fn thaw_rearms_stopped_timers() {
    let clock = TestWallClock::new(1_000_000);
    let (m, tag) = module("tick", &["timer"]);
    let (core, _fake) = start(&[m], &clock);
    until("timer set", || {
        seen(&tag).iter().any(|s| matches!(s, Seen::TimerSet(_)))
    })
    .await;
    let started = Instant::now();
    let blob = core.freeze().await.unwrap();
    assert_eq!(blob.timers.len(), 1);
    clock.advance(Duration::from_secs(3));
    core.thaw().await.unwrap();
    until("timer fired", || {
        seen(&tag).iter().any(|s| matches!(s, Seen::Timer { .. }))
    })
    .await;
    let at = seen(&tag)
        .into_iter()
        .find_map(|s| match s {
            Seen::Timer { at, .. } => Some(at),
            _ => None,
        })
        .unwrap();
    let after = at - started;
    assert!(
        after >= Duration::from_secs(7) && after < Duration::from_millis(7_100),
        "fired {after:?} after thaw"
    );
}

fn timer_ids(tag: &str) -> Vec<u64> {
    seen(tag)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Timer { id, .. } => Some(id),
            _ => None,
        })
        .collect()
}

/// A timer created after a restore never reuses the id of a restored one.
#[tokio::test(start_paused = true)]
async fn new_timer_after_restore_does_not_reuse_a_restored_id() {
    let clock = TestWallClock::new(1_000_000);
    let (m, tag) = module("tick", &["timer_always"]);
    let (core, _fake) = start(&[again(&m)], &clock);
    until("timer set", || seen(&tag).contains(&Seen::TimerSet(1))).await;
    let blob = freeze(&core).await;
    core.shutdown_frozen().await.unwrap();
    assert_eq!(blob.timers.len(), 1);
    assert_eq!(blob.timers[0].id, 1);

    clock.advance(Duration::from_secs(2));
    let (_core2, _fake2) = restore(&[m], &clock, blob);
    until("new timer set", || seen(&tag).contains(&Seen::TimerSet(2))).await;
    until("both timers fired", || timer_ids(&tag).len() == 2).await;
    assert_eq!(timer_ids(&tag), vec![1, 2]);
}

/// When a module's restore fails, its restored timers are dropped.
#[tokio::test(start_paused = true)]
async fn failed_restore_drops_the_modules_timers() {
    // Hits the same WARN callsite as `rejected_version_starts_fresh_with_warn`. Registering a callsite concurrently
    // from a thread with no subscriber can cache its interest as "never" for the capturing thread too; a subscriber
    // here keeps both tests seeing it.
    let (_captured, _guard) = capture();
    let clock = TestWallClock::new(1_000_000);
    let (m, tag) = module("tick", &["timer"]);
    let (core, _fake) = start(&[again(&m)], &clock);
    until("timer set", || seen(&tag).contains(&Seen::TimerSet(1))).await;
    let mut blob = freeze(&core).await;
    core.shutdown_frozen().await.unwrap();
    assert_eq!(blob.timers.len(), 1);
    blob.modules[0].version = 99;

    // The stale timer would be due 5 s after the restore, the fresh module's own one 10 s after.
    clock.advance(Duration::from_secs(5));
    let (_core2, _fake2) = restore(&[m], &clock, blob);
    until("fresh timer set", || {
        seen(&tag)
            .iter()
            .filter(|s| matches!(s, Seen::TimerSet(_)))
            .count()
            == 2
    })
    .await;
    until("fresh timer fired", || !timer_ids(&tag).is_empty()).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        timer_ids(&tag),
        vec![2],
        "no stale timer 1 after a failed restore"
    );
}

/// A saved pseudo-user whose module is no longer configured is quit.
#[tokio::test]
async fn orphan_pseudo_of_a_removed_module_is_quit() {
    let clock = TestWallClock::new(1_000_000);
    let orphan = SessionId(SESSION_BASE + 40);
    let mut blob = CoreHandoverBlob {
        format: HANDOVER_FORMAT,
        member: "rw.test".into(),
        seq: None,
        modules: vec![],
        timers: vec![],
        action_seq: 100,
        presence: Default::default(),
        pools: vec![],
    };
    blob.presence.pseudos.insert(
        "gone".into(),
        PseudoState {
            session: Some(orphan),
            spec: PseudoConfig {
                nick: "Gone".into(),
                ident: "svc".into(),
                host: "services.test".into(),
                realname: "Gone".into(),
                umodes: "+i".into(),
                channels: vec![],
                join: Default::default(),
            },
            introduced: true,
            collisions: 0,
            joins_pending: false,
            seen: false,
        },
    );
    let (b, tag_b) = module("b", &[]);
    let (core, fake) = restore(&[b], &clock, blob);
    // Taken out of the presence table at once.
    assert!(core.status().await.is_ok());
    let snap = core.freeze().await.unwrap();
    assert!(
        !snap.presence.pseudos.contains_key("gone"),
        "{:?}",
        snap.presence
    );
    core.thaw().await.unwrap();

    fake.link();
    until("b ready", || readies(&tag_b).len() == 1).await;
    until("orphan quit", || {
        fake.submitted().iter().any(|(_, a)| {
            matches!(a, Action::Quit { session, reason } if *session == orphan && reason == "module removed")
        })
    })
    .await;
}

/// Deliveries still queued in a module inbox are not saved; the restored module gets a fresh resync instead.
#[tokio::test]
async fn queued_inbox_deliveries_are_not_in_the_blob() {
    let clock = TestWallClock::new(1_000_000);
    let (m, tag) = module("slow", &["slow"]);
    let (core, fake) = start(&[m], &clock);
    fake.link();
    fake.push_live(user(1, "alice"), vec![]);
    fake.push_live(user(2, "bob"), vec![]);
    fake.push_live(user(3, "carol"), vec![]);
    until("first count", || counts(&tag) == vec![1]).await;

    // The module is busy with the first delivery; the other two wait in its inbox.
    let blob = core.freeze().await.unwrap();
    assert_eq!(blob.modules.len(), 1);
    assert_eq!(blob.modules[0].bytes, 1u64.to_le_bytes().to_vec());
    assert_eq!(counts(&tag), vec![1]);

    core.thaw().await.unwrap();
    until("queued deliveries handled on thaw", || {
        counts(&tag) == vec![1, 2, 3]
    })
    .await;
}
