//! Core actor: live delivery and silent correction, presence, outcome routing, queries, control, isolation and shutdown.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use ircu3_core::event::Payload;
use ircu3_core::ids::Incarnation;
use rustworld_core::actor::{Core, CoreError, CoreHandle, RouteRegistrar, Services};
use rustworld_core::config::{self, LoadedConfig};
use rustworld_core::derive::derive;
use rustworld_core::module::ModuleState;
use rustworld_core::{
    BoxFuture, CheckAnswer, Ctx, Delivery, Manifest, Module, ModuleError, NetEvent, Presence,
    RegCheck, Registry, Scope, ServiceView, StateSeq, Subscription,
};
use rustworld_log::config::LogConfig;
use rustworld_mesh::fake::{FakeControl, FakeMesh, OutcomePolicy, SESSION_BASE};
use rustworld_mesh::testkit::{DEFAULT_OWNER, StateBuilder, sid};
use rustworld_mesh::{
    Action, ActionId, Event, InboundMessage, InboundQuery, InboundTarget, MeshCommand, MeshHandle,
    MeshUpdate, MessageId, MsgKind, MsgTarget, Outcome, PseudoSpec, QueryId, QueryKind, ServerId,
    SessionId, Source, Stamp, State,
};
use tokio::sync::mpsc;
use tokio::time::Instant;

// Probe module: records what it sees under its `tag`; `mode` selects a behaviour.

// Test bookkeeping only: the size of a recorded event does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
enum Seen {
    Event {
        event: NetEvent,
        snapshot: Arc<State>,
        seq: Option<StateSeq>,
        pseudo: Option<SessionId>,
    },
    Submitted(ActionId),
    Waited(Outcome),
    Reloaded(i64),
    /// What `ctx.snapshot()` returned when a `snap` probe handled a message.
    Snap(Arc<State>),
}

/// Number of submissions of a `flood_on_ready` probe.
const FLOOD: usize = 50;

static SEEN: LazyLock<Mutex<BTreeMap<String, Vec<Seen>>>> = LazyLock::new(Default::default);

/// Tags of `hold` probes allowed to go on past `Ready`.
static RELEASED: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Default::default);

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

fn events(tag: &str) -> Vec<NetEvent> {
    seen(tag)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Event { event, .. } => Some(event),
            _ => None,
        })
        .collect()
}

fn has_event(tag: &str, f: impl Fn(&NetEvent) -> bool) -> bool {
    SEEN.lock().unwrap().get(tag).is_some_and(|v| {
        v.iter()
            .any(|s| matches!(s, Seen::Event { event, .. } if f(event)))
    })
}

/// The snapshot of the last delivery `tag` received.
fn last_snapshot(tag: &str) -> Option<Arc<State>> {
    SEEN.lock().unwrap().get(tag).and_then(|v| {
        v.iter().rev().find_map(|s| match s {
            Seen::Event { snapshot, .. } => Some(snapshot.clone()),
            _ => None,
        })
    })
}

struct Probe {
    tag: String,
    mode: String,
    presence: Presence,
    routes: bool,
    scopes: BTreeSet<Scope>,
}

fn str_of(raw: &toml::Table, key: &str, default: &str) -> String {
    raw.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or(default)
        .to_owned()
}

fn strings(raw: &toml::Table, key: &str) -> Vec<String> {
    raw.get(key)
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn probe(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    let presence = match str_of(raw, "presence", "none").as_str() {
        "none" => Presence::None,
        "stealth" => Presence::Stealth {
            names: strings(raw, "names"),
        },
        "pseudo" => Presence::Pseudo {
            nick: str_of(raw, "nick", "X"),
            ident: "svc".into(),
            host: "services.test".into(),
            realname: "Probe".into(),
            umodes: "+ik".into(),
            channels: strings(raw, "channels"),
            join: Default::default(),
        },
        other => return Err(ModuleError::Config(format!("presence {other}"))),
    };
    Ok(Box::new(Probe {
        tag: str_of(raw, "tag", ""),
        mode: str_of(raw, "mode", "normal"),
        presence,
        routes: raw.get("routes").and_then(|v| v.as_bool()).unwrap_or(false),
        scopes: strings(raw, "scopes")
            .iter()
            .map(|s| s.parse().unwrap())
            .collect(),
    }))
}

fn notice(text: &str) -> Action {
    Action::Message {
        source: Source::Server,
        target: MsgTarget::User(sid(1)),
        kind: MsgKind::Notice,
        text: text.into(),
    }
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: self.presence.clone(),
            subscription: Subscription::all(),
            scopes: self.scopes.clone(),
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            record(
                &self.tag,
                Seen::Event {
                    event: d.event.clone(),
                    snapshot: d.snapshot.clone(),
                    seq: d.seq,
                    pseudo: ctx.my_pseudo(),
                },
            );
            let ready = matches!(d.event, NetEvent::Ready);
            match (self.mode.as_str(), &d.event) {
                ("block", _) => std::future::pending::<()>().await,
                ("hold", _) if ready => {
                    while !RELEASED.lock().unwrap().contains(&self.tag) {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
                ("snap", NetEvent::Message(_)) => {
                    record(&self.tag, Seen::Snap(ctx.snapshot()));
                }
                ("reply", NetEvent::Message(m)) => {
                    ctx.reply(m, "pong")?;
                }
                ("notice_on_ready", _) if ready => {
                    ctx.submit(notice("ready"))?;
                }
                ("gline_on_ready", _) if ready => {
                    let id = ctx.submit(Action::Gline {
                        source: Source::Server,
                        mask: "*@bad".into(),
                        reason: "r".into(),
                        expire_ms: 1000,
                        lifetime_ms: None,
                        active: Some(true),
                    })?;
                    record(&self.tag, Seen::Submitted(id));
                }
                ("flood_on_ready", _) if ready => {
                    for i in 0..FLOOD {
                        let id = ctx.submit(notice(&format!("flood {i}")))?;
                        record(&self.tag, Seen::Submitted(id));
                    }
                }
                ("reload_own_on_ready", _) if ready => {
                    ctx.reload_own_config().unwrap();
                }
                ("goodbye", NetEvent::Shutdown { .. }) => {
                    ctx.submit(notice("goodbye"))?;
                }
                ("panic", NetEvent::UserConnected { .. }) => panic!("probe exploded"),
                ("wait_on_ready", _) if ready => {
                    let outcome = ctx
                        .submit_wait(notice("wait"), Some(Duration::from_secs(5)))
                        .await;
                    record(&self.tag, Seen::Waited(outcome));
                }
                ("query", NetEvent::RegCheck { query, check }) => {
                    ctx.answer_check(*query, CheckAnswer::Deny(format!("no {}", check.nick)))?;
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
        let value = raw.get("value").and_then(|v| v.as_integer()).unwrap_or(0);
        record(&self.tag, Seen::Reloaded(value));
        if value < 0 {
            return Err(ModuleError::Config("negative".into()));
        }
        Ok(())
    }
}

static UNIQUE: AtomicU64 = AtomicU64::new(0);

/// A unique tag (and temp dir name) per test module.
fn unique(name: &str) -> String {
    format!(
        "{name}-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    )
}

struct Mod {
    instance: &'static str,
    inbox: usize,
    table: toml::Table,
}

/// A probe module `instance` with a fresh tag; returns it and the tag.
fn module(instance: &'static str, scopes: &'static [&'static str], mode: &str) -> (Mod, String) {
    let tag = unique(instance);
    let mut table = toml::Table::new();
    table.insert("tag".into(), tag.clone().into());
    table.insert("mode".into(), mode.into());
    table.insert(
        "scopes".into(),
        toml::Value::Array(scopes.iter().map(|s| (*s).into()).collect()),
    );
    (
        Mod {
            instance,
            inbox: 256,
            table,
        },
        tag,
    )
}

fn stealth(mut m: Mod, names: &[&str]) -> Mod {
    m.table.insert("presence".into(), "stealth".into());
    m.table.insert(
        "names".into(),
        toml::Value::Array(names.iter().map(|n| (*n).into()).collect()),
    );
    m
}

fn pseudo(mut m: Mod, nick: &str, channels: &[&str]) -> Mod {
    m.table.insert("presence".into(), "pseudo".into());
    m.table.insert("nick".into(), nick.into());
    m.table.insert(
        "channels".into(),
        toml::Value::Array(channels.iter().map(|c| (*c).into()).collect()),
    );
    m
}

/// The core config text for `mods` (without the module files).
fn core_text(mods: &[Mod]) -> String {
    let mut core = String::from(
        "[member]\nname = \"rw.test\"\nid = 7\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n\
         [upgrade]\nmax_freeze_ms = 500\n",
    );
    for m in mods {
        core.push_str(&format!(
            "[[module]]\ninstance = \"{}\"\nkind = \"probe\"\nconfig = \"{}.toml\"\n",
            m.instance, m.instance,
        ));
    }
    core
}

/// Writes `m`'s file: its table, and its inbox in the reserved `[core]` table.
fn write_module_file(dir: &std::path::Path, m: &Mod) {
    let mut table = m.table.clone();
    let mut core = toml::Table::new();
    core.insert("inbox".into(), i64::try_from(m.inbox).unwrap().into());
    table.insert("core".into(), core.into());
    std::fs::write(
        dir.join(format!("{}.toml", m.instance)),
        toml::to_string(&table).unwrap(),
    )
    .unwrap();
}

/// Writes the core config and module files to a fresh temp dir and loads them.
fn write_config(mods: &[Mod]) -> (LoadedConfig, PathBuf) {
    let dir = std::env::temp_dir().join(unique("rw-actor"));
    std::fs::create_dir_all(&dir).unwrap();
    for m in mods {
        write_module_file(&dir, m);
    }
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, core_text(mods)).unwrap();
    (config::load(&path).unwrap(), path)
}

fn registry() -> Registry {
    let mut r = Registry::new();
    r.register("probe", probe);
    r
}

fn services(path: PathBuf) -> Services {
    Services {
        log: None,
        db: None,
        notify: None,
        routes: None,
        config_path: Some(path),
        ..Services::default()
    }
}

/// Starts a core on a fake mesh with `mods`.
fn start(mods: &[Mod]) -> (CoreHandle, FakeControl, PathBuf) {
    start_with(mods, None)
}

fn start_with(mods: &[Mod], policy: Option<OutcomePolicy>) -> (CoreHandle, FakeControl, PathBuf) {
    let (cfg, path) = write_config(mods);
    let (mesh, fake) = FakeMesh::new("rw.test", ServerId(7));
    if let Some(p) = policy {
        fake.set_policy(p);
    }
    let core = Core::start(cfg, mesh, registry(), services(path.clone()));
    (core, fake, path)
}

/// Polls `f` every 5 ms until it holds; panics after 3 s.
async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn ready(tag: &str) -> bool {
    has_event(tag, |e| matches!(e, NetEvent::Ready))
}

fn actions(fake: &FakeControl) -> Vec<Action> {
    fake.submitted().into_iter().map(|(_, a)| a).collect()
}

fn position_of(fake: &FakeControl, f: impl Fn(&Action) -> bool) -> Option<usize> {
    actions(fake).iter().position(f)
}

fn alice() -> State {
    StateBuilder::new()
        .user(1, "alice", "a", "h", "10.0.0.1")
        .build()
}

/// A subscribed module receives live events, and the snapshot it is given matches the state just pushed.
#[tokio::test]
async fn live_events_reach_subscribed_module_with_matching_snapshot() {
    let (m, tag) = module("obs", &[], "normal");
    let (_core, fake, _) = start(&[m]);
    fake.link();
    until("ready", || ready(&tag)).await;

    fake.push_live(alice(), vec![]);
    until("user connected", || {
        has_event(&tag, |e| matches!(e, NetEvent::UserConnected { .. }))
    })
    .await;
    let pushed = fake.state();
    let delivered: Vec<_> = seen(&tag)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Event {
                event: event @ NetEvent::UserConnected { .. },
                snapshot,
                seq,
                ..
            } => Some((event, snapshot, seq)),
            _ => None,
        })
        .collect();
    assert_eq!(delivered.len(), 1);
    let (event, snapshot, seq) = &delivered[0];
    assert_eq!(
        *event,
        NetEvent::UserConnected {
            session: sid(1),
            nick: "alice".into(),
            kind: rustworld_core::ConnectKind::Burst
        }
    );
    assert!(
        Arc::ptr_eq(snapshot, &pushed),
        "snapshot is the state just pushed"
    );
    assert!(seq.is_some());
}

/// Modules see exactly the events derived from one live state to the next (ordinary, not full, updates).
#[tokio::test]
async fn events_equal_derive_of_successive_live_states() {
    let (m, tag) = module("obs", &[], "normal");
    let (_core, fake, _) = start(&[m]);
    fake.link();
    until("ready", || ready(&tag)).await;

    let a = alice();
    fake.push_live(a.clone(), vec![]);
    until("alice", || {
        has_event(&tag, |e| matches!(e, NetEvent::UserConnected { .. }))
    })
    .await;
    let before = events(&tag).len();

    let d = StateBuilder::new()
        .user(1, "alice", "a", "h", "10.0.0.1")
        .user(3, "carol", "c", "h", "10.0.0.3")
        .member("#rw", 3, true, false)
        .build();
    fake.push_live(d.clone(), vec![]);
    until("carol", || {
        has_event(
            &tag,
            |e| matches!(e, NetEvent::UserConnected { session, .. } if *session == sid(3)),
        )
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let got: Vec<NetEvent> = events(&tag).split_off(before);
    assert_eq!(got, derive(&a, &d, &[]));
}

/// An ircu3 event as a hint of a live update.
fn hint(seq: u64, payload: Payload) -> Event {
    Event {
        origin: DEFAULT_OWNER,
        seq,
        stamp: Stamp::ZERO,
        session: None,
        payload,
    }
}

/// A stealth message to the name `snap`, as a barrier behind the updates before it.
fn snap_message(id: u64) -> InboundMessage {
    InboundMessage {
        id: MessageId(id),
        from: sid(100),
        from_nick: "alice".into(),
        from_account: None,
        secure: true,
        target: InboundTarget::Stealth("snap".into()),
        kind: MsgKind::Privmsg,
        text: "snap".into(),
        seen_by: Vec::new(),
    }
}

/// The `ctx.snapshot()`s a `snap` probe recorded, in order.
fn snaps(tag: &str) -> Vec<Arc<State>> {
    seen(tag)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Snap(state) => Some(state),
            _ => None,
        })
        .collect()
}

/// alice and bob, alice alone on #rw (op).
fn alice_bob() -> StateBuilder {
    StateBuilder::new()
        .user(1, "alice", "a", "h", "10.0.0.1")
        .user(2, "bob", "b", "h", "10.0.0.2")
        .member("#rw", 1, true, false)
}

/// A rewind without hints swaps the corrected state in silently: `ctx.snapshot()` is the new state, and no event (no
/// correction, no `Resync`) reaches the module.
#[tokio::test]
async fn rewind_without_hints_changes_the_snapshot_and_emits_nothing() {
    let (m, tag) = module("obs", &[], "snap");
    let (_core, fake, _) = start(&[stealth(m, &["snap"])]);
    fake.link();
    until("ready", || ready(&tag)).await;
    fake.push_live(alice_bob().build(), vec![]);
    until("bob", || {
        has_event(
            &tag,
            |e| matches!(e, NetEvent::UserConnected { session, .. } if *session == sid(2)),
        )
    })
    .await;
    let before = events(&tag).len();

    // The corrected history: bob never connected and alice is on #rw only as a plain member.
    let corrected = StateBuilder::new()
        .user(1, "alice", "a", "h", "10.0.0.1")
        .member("#rw", 1, false, false)
        .build();
    fake.push_rewind(corrected.clone(), vec![]);
    fake.deliver(snap_message(1));
    until("snap", || !snaps(&tag).is_empty()).await;

    let after: Vec<NetEvent> = events(&tag).split_off(before);
    assert_eq!(after.len(), 1, "only the barrier message: {after:?}");
    assert!(matches!(after[0], NetEvent::Message(_)));
    assert_eq!(*snaps(&tag)[0], corrected);
    assert!(Arc::ptr_eq(&snaps(&tag)[0], &fake.state()));
}

/// A rewind that also inserted a join: only the join (in the hints' footprint) is emitted; the silent corrections
/// around it (bob's rename, alice's lost op) are not.
#[tokio::test]
async fn rewind_with_a_join_hint_emits_only_the_join() {
    let (m, tag) = module("obs", &[], "snap");
    let (_core, fake, _) = start(&[stealth(m, &["snap"])]);
    fake.link();
    until("ready", || ready(&tag)).await;
    fake.push_live(alice_bob().build(), vec![]);
    until("bob", || {
        has_event(
            &tag,
            |e| matches!(e, NetEvent::UserConnected { session, .. } if *session == sid(2)),
        )
    })
    .await;
    let before = events(&tag).len();

    let corrected = StateBuilder::new()
        .user(1, "alice", "a", "h", "10.0.0.1")
        .user(2, "robert", "b", "h", "10.0.0.2")
        .member("#rw", 1, false, false)
        .member("#rw", 2, false, false)
        .build();
    let join = Payload::ChannelJoin {
        session: sid(2),
        channel: "#rw".into(),
        key: None,
    };
    fake.push_rewind(corrected.clone(), vec![hint(1, join)]);
    fake.deliver(snap_message(1));
    until("snap", || !snaps(&tag).is_empty()).await;

    let after: Vec<NetEvent> = events(&tag).split_off(before);
    assert_eq!(
        after.len(),
        2,
        "the join and the barrier message: {after:?}"
    );
    assert_eq!(
        after[0],
        NetEvent::Join {
            channel: "#rw".into(),
            session: sid(2),
            kind: rustworld_core::JoinKind::Live,
        }
    );
    assert_eq!(*snaps(&tag)[0], corrected);
}

/// A new pseudo-user's channels are joined on the first live state that holds it, even one that arrives as a rewind
/// with no hints about it, and not on the states before.
#[tokio::test]
async fn presence_joins_go_out_on_the_first_live_state_with_the_pseudo_user() {
    let (m, tag) = module("svc", &["pseudo"], "normal");
    let (_core, fake, _) = start(&[pseudo(m, "Svc", &["#rw"])]);
    // The test plays the network: the pseudo-user lands only when it pushes a state holding it.
    fake.set_land_pseudo_users(false);
    fake.link();
    until("ready", || ready(&tag)).await;
    let session = SessionId(SESSION_BASE);
    until("introduced", || fake.pseudo_users() == vec![session]).await;
    let joins = || {
        actions(&fake)
            .into_iter()
            .filter(|a| matches!(a, Action::BurstJoin { .. }))
            .count()
    };

    // A live state without the pseudo-user: no join.
    fake.push_live(alice(), vec![]);
    until("alice", || {
        has_event(&tag, |e| matches!(e, NetEvent::UserConnected { .. }))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(joins(), 0);

    // The first one with it.
    fake.push_rewind(
        StateBuilder::new()
            .user(1, "alice", "a", "h", "10.0.0.1")
            .user(SESSION_BASE, "Svc", "svc", "services.test", "127.0.0.1")
            .build(),
        vec![],
    );
    until("join", || joins() == 1).await;
    assert_eq!(
        actions(&fake).last(),
        Some(&Action::BurstJoin {
            session,
            channel: "#rw".into(),
            ts: None,
            modes: String::new(),
            args: Vec::new(),
            op: true,
            voice: false,
        })
    );
}

/// Every stored state, live or snapshot, silent or not, gets the next sequence number.
#[tokio::test]
async fn seq_increases_with_every_update() {
    let (m, tag) = module("obs", &[], "snap");
    let (core, fake, _) = start(&[stealth(m, &["snap"])]);
    assert_eq!(core.status().await.unwrap().seq, None);
    fake.link();
    until("ready", || ready(&tag)).await;
    assert_eq!(core.status().await.unwrap().seq, Some(StateSeq(1)));

    fake.push_live(alice(), vec![]);
    fake.push_rewind(alice_bob().build(), vec![]);
    fake.push_rewind(alice_bob().build(), vec![]);
    fake.snapshot(alice());
    fake.push_live(alice_bob().build(), vec![]);
    fake.deliver(snap_message(1));
    until("snap", || !snaps(&tag).is_empty()).await;
    assert_eq!(core.status().await.unwrap().seq, Some(StateSeq(6)));

    let seqs: Vec<StateSeq> = seen(&tag)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Event { seq, .. } => seq,
            _ => None,
        })
        .collect();
    assert!(
        seqs.windows(2).all(|w| w[0] <= w[1]),
        "deliveries in seq order: {seqs:?}"
    );
    // Resync + Ready of the link (1), alice (2), nothing for the silent rewinds (3, 4), the snapshot's Resync + Ready
    // (5), then bob, #rw's creation, alice's join and op, and the barrier message (6).
    assert_eq!(
        seqs,
        [1, 1, 2, 5, 5, 6, 6, 6, 6, 6].map(StateSeq).to_vec(),
        "events: {:?}",
        events(&tag)
    );
}

/// A module that fell behind is resynced with the current snapshot and its sequence number; the deltas of states at
/// or before that number are skipped, the later ones apply on top, and its view converges on the last state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_module_resync_skips_deltas_up_to_its_seq() {
    let (mut m, tag) = module("slow", &[], "hold");
    m.inbox = 8;
    let (core, fake, _) = start(&[m]);
    fake.link();
    until("holding at ready", || ready(&tag)).await;

    let state = |n: u128| {
        let mut b = StateBuilder::new();
        for u in 1..=n {
            b = b.user(u, &format!("u{u}"), "a", "h", "10.0.0.1");
        }
        b.build()
    };
    for n in 1..=40 {
        fake.push_live(state(n), vec![]);
    }
    // The inbox (8) overflowed while the module held: it is stale. Let it go on.
    tokio::time::sleep(Duration::from_millis(100)).await;
    RELEASED.lock().unwrap().insert(tag.clone());
    // Recovered with the current state (on the next delivery or tick), then one more state on top.
    until("recovered", || {
        last_snapshot(&tag).is_some_and(|s| Arc::ptr_eq(&s, &fake.state()))
    })
    .await;
    fake.push_live(state(41), vec![]);
    until("last state", || {
        last_snapshot(&tag).is_some_and(|s| Arc::ptr_eq(&s, &fake.state()))
    })
    .await;

    let seen = seen(&tag);
    let resync_at = seen
        .iter()
        .rposition(|s| {
            matches!(
                s,
                Seen::Event {
                    event: NetEvent::Resync,
                    ..
                }
            )
        })
        .unwrap();
    let Seen::Event {
        snapshot: base,
        seq: Some(upto),
        ..
    } = &seen[resync_at]
    else {
        panic!("recovery resync without a seq");
    };
    assert!(*upto > StateSeq(1), "a recovery, not the link's Resync");
    let mut view = ServiceView::from_state(base);
    for s in &seen[resync_at + 1..] {
        if let Seen::Event {
            event,
            seq: Some(seq),
            ..
        } = s
            && !matches!(event, NetEvent::Ready | NetEvent::LinkLost { .. })
        {
            assert!(
                seq > upto,
                "{event:?} at {seq:?} is already in the resync at {upto:?}"
            );
            view.apply(event);
        }
    }
    assert_eq!(view, ServiceView::from_state(&fake.state()));
    let status = core.status().await.unwrap();
    assert!(status.modules[0].resyncs >= 1);
    assert!(status.modules[0].skipped >= 1);
}

/// A new module gets `Resync` with the snapshot, then `Ready` once its presence has been introduced.
#[tokio::test]
async fn snapshot_gives_resync_then_ready_after_presence_introduce() {
    let (m, tag) = module("svc", &["pseudo", "server.notice"], "notice_on_ready");
    let (_core, fake, _) = start(&[pseudo(m, "Svc", &["#rw"])]);
    fake.link();
    until("ready notice", || {
        position_of(&fake, |a| *a == notice("ready")).is_some()
    })
    .await;

    let evs = events(&tag);
    assert_eq!(evs[..2], [NetEvent::Resync, NetEvent::Ready]);
    let introduce = position_of(&fake, |a| matches!(a, Action::Introduce(_))).unwrap();
    let notice_at = position_of(&fake, |a| *a == notice("ready")).unwrap();
    assert!(
        introduce < notice_at,
        "introduce submitted before Ready was delivered"
    );
    let pseudo_at_ready = seen(&tag).into_iter().find_map(|s| match s {
        Seen::Event {
            event: NetEvent::Ready,
            pseudo,
            ..
        } => Some(pseudo),
        _ => None,
    });
    assert_eq!(pseudo_at_ready, Some(Some(SessionId(SESSION_BASE))));
}

/// A pseudo module is told its session, introduced, handed its `MyPseudo` state, and joined to its channels once the
/// pseudo-user is in the state (not before: the mesh would refuse a join for a user it has not applied yet).
#[tokio::test]
async fn pseudo_module_gets_new_session_introduce_my_pseudo_then_join_once_in_the_state() {
    let (m, tag) = module("svc", &["pseudo"], "normal");
    let (core, fake, _) = start(&[pseudo(m, "Svc", &["#rw"])]);
    // The test plays the network: the pseudo-user lands only when it pushes a state holding it.
    fake.set_land_pseudo_users(false);
    fake.link();
    until("ready", || ready(&tag)).await;
    let session = SessionId(SESSION_BASE); // the fake's first NewSession
    until("introduced", || fake.pseudo_users() == vec![session]).await;
    assert_eq!(
        actions(&fake),
        [Action::Introduce(PseudoSpec {
            tls: true,
            session,
            nick: "Svc".into(),
            ident: "svc".into(),
            host: "services.test".into(),
            realname: "Probe".into(),
            umodes: "+ik".into(),
            ip: None,
            account: None,
        })]
    );
    let modules = core.modules().await.unwrap();
    assert_eq!(modules[0].pseudo, Some(session));

    fake.push_live(
        StateBuilder::new()
            .user(SESSION_BASE, "Svc", "svc", "services.test", "127.0.0.1")
            .build(),
        vec![],
    );
    until("join", || actions(&fake).len() >= 2).await;
    assert_eq!(
        actions(&fake)[1],
        Action::BurstJoin {
            session,
            channel: "#rw".into(),
            ts: None,
            modes: String::new(),
            args: Vec::new(),
            op: true,
            voice: false,
        }
    );

    // Later states do not join again, even while the pseudo-user is still not shown on the channel.
    let svc = || {
        StateBuilder::new()
            .user(SESSION_BASE, "Svc", "svc", "services.test", "127.0.0.1")
            .user(1, "alice", "a", "h", "10.0.0.1")
    };
    fake.push_live(svc().build(), vec![]);
    // A third state is a barrier: its events are delivered only after the second was fully handled.
    fake.push_live(svc().user(2, "bob", "b", "h", "10.0.0.2").build(), vec![]);
    until("bob connected", || {
        has_event(
            &tag,
            |e| matches!(e, NetEvent::UserConnected { nick, .. } if nick == "bob"),
        )
    })
    .await;
    let joins = actions(&fake)
        .into_iter()
        .filter(|a| matches!(a, Action::BurstJoin { .. }))
        .count();
    assert_eq!(joins, 1, "the pseudo-user's channels are joined once");
}

/// A stealth query is answered first, then delivered to the module, whose reply goes out as a server notice.
#[tokio::test]
async fn stealth_message_is_answered_then_delivered_then_replied_as_server_notice() {
    let (m, tag) = module("dbg", &["server.notice"], "reply");
    let (_core, fake, _) = start(&[stealth(m, &["debug"])]);
    fake.link();
    until("ready", || ready(&tag)).await;

    let msg = InboundMessage {
        id: MessageId(5),
        from: sid(100),
        from_nick: "alice".into(),
        from_account: None,
        secure: true,
        target: InboundTarget::Stealth("DeBug".into()),
        kind: MsgKind::Privmsg,
        text: "hi".into(),
        seen_by: Vec::new(),
    };
    fake.deliver(msg.clone());
    until("reply", || actions(&fake).len() >= 2).await;
    assert_eq!(
        actions(&fake),
        vec![
            Action::DirectedReply {
                message: MessageId(5),
                known: true
            },
            Action::Message {
                source: Source::Server,
                target: MsgTarget::User(sid(100)),
                kind: MsgKind::Notice,
                text: "pong".into(),
            },
        ]
    );
    assert!(has_event(&tag, |e| *e == NetEvent::Message(msg.clone())));
}

/// A message to an unclaimed stealth name is answered as unknown and never reaches a module.
#[tokio::test]
async fn unknown_stealth_name_is_answered_unknown_and_not_delivered() {
    let (m, tag) = module("dbg", &["server.notice"], "reply");
    let (_core, fake, _) = start(&[stealth(m, &["debug"])]);
    fake.link();
    until("ready", || ready(&tag)).await;

    fake.deliver(InboundMessage {
        id: MessageId(6),
        from: sid(100),
        from_nick: "alice".into(),
        from_account: None,
        secure: true,
        target: InboundTarget::Stealth("nobody".into()),
        kind: MsgKind::Privmsg,
        text: "hi".into(),
        seen_by: Vec::new(),
    });
    until("directed reply", || !actions(&fake).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        actions(&fake),
        vec![Action::DirectedReply {
            message: MessageId(6),
            known: false
        }]
    );
    assert!(!has_event(&tag, |e| matches!(e, NetEvent::Message(_))));
}

/// A refused action's outcome is delivered to the module that submitted it and to no other.
#[tokio::test]
async fn refused_action_outcome_reaches_the_submitting_module_only() {
    let (a, tag_a) = module("a", &["gline"], "gline_on_ready");
    let (b, tag_b) = module("b", &["gline"], "normal");
    let policy = OutcomePolicy::RefuseScope {
        scope: "gline".into(),
        reason: "no glines here".into(),
    };
    let (_core, fake, _) = start_with(&[a, b], Some(policy));
    fake.link();
    until("outcome", || {
        has_event(&tag_a, |e| matches!(e, NetEvent::ActionOutcome { .. }))
    })
    .await;

    let submitted = seen(&tag_a)
        .into_iter()
        .find_map(|s| match s {
            Seen::Submitted(id) => Some(id),
            _ => None,
        })
        .unwrap();
    assert!(has_event(&tag_a, |e| *e
        == NetEvent::ActionOutcome {
            id: submitted,
            outcome: Outcome::Refused("no glines here".into())
        }));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(ready(&tag_b));
    assert!(!has_event(&tag_b, |e| matches!(
        e,
        NetEvent::ActionOutcome { .. }
    )));
}

/// `submit_wait` returns the outcome to its caller without also emitting an `ActionOutcome` event.
#[tokio::test]
async fn submit_wait_gets_its_outcome_and_no_action_outcome_event() {
    let (m, tag) = module("w", &["server.notice"], "wait_on_ready");
    let (_core, fake, _) = start(&[m]);
    fake.link();
    until("waited", || {
        seen(&tag).iter().any(|s| matches!(s, Seen::Waited(_)))
    })
    .await;
    assert!(
        seen(&tag)
            .iter()
            .any(|s| matches!(s, Seen::Waited(Outcome::Confirmed)))
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!has_event(&tag, |e| matches!(
        e,
        NetEvent::ActionOutcome { .. }
    )));
}

/// Unloading a module quits its pseudo-user from the network.
#[tokio::test]
async fn unloading_a_module_quits_its_pseudo_user() {
    let (m, tag) = module("svc", &["pseudo"], "normal");
    let (core, fake, _) = start(&[pseudo(m, "Svc", &[])]);
    fake.link();
    until("ready", || ready(&tag)).await;
    let session = SessionId(SESSION_BASE);
    until("introduced", || fake.pseudo_users() == vec![session]).await;

    core.unload("svc").await.unwrap();
    until("quit", || {
        actions(&fake)
            .iter()
            .any(|a| matches!(a, Action::Quit { session: s, .. } if *s == session))
    })
    .await;
    until("gone", || fake.pseudo_users().is_empty()).await;
    assert!(has_event(&tag, |e| matches!(e, NetEvent::Shutdown { .. })));
    let status = core.modules().await.unwrap();
    assert_eq!(status[0].state, ModuleState::Unloaded);
}

/// `status` reports the member, link state, state sequence number and module states.
#[tokio::test]
async fn status_reports_member_link_seq_and_modules() {
    let (a, tag) = module("a", &[], "normal");
    let (b, _) = module("b", &[], "normal");
    let (core, fake, _) = start(&[a, b]);
    let status = core.status().await.unwrap();
    assert_eq!(status.member, "rw.test");
    assert!(!status.linked && !status.ready);

    fake.link();
    fake.push_live(alice(), vec![]);
    until("user", || {
        has_event(&tag, |e| matches!(e, NetEvent::UserConnected { .. }))
    })
    .await;
    let seq = seen(&tag).into_iter().rev().find_map(|s| match s {
        Seen::Event { seq, .. } => seq,
        _ => None,
    });
    let status = core.status().await.unwrap();
    assert!(status.linked && status.ready);
    assert_eq!(status.seq, seq);
    assert!(status.seq.is_some());
    // The fake reports no final frontier.
    assert_eq!(status.final_frontier, None);
    let names: Vec<_> = status.modules.iter().map(|m| m.instance.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert!(
        status
            .modules
            .iter()
            .all(|m| m.state == ModuleState::Running)
    );
    assert!(status.uptime_secs < 60);
}

/// A module that never reads its inbox does not stall other modules or the mesh update stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocked_module_stalls_neither_other_modules_nor_the_mesh() {
    let (mut blk, blk_tag) = module("blk", &[], "block");
    blk.inbox = 8;
    let (mut rcv, rcv_tag) = module("rcv", &[], "normal");
    rcv.inbox = 20_000;
    let (core, fake, _) = start(&[blk, rcv]);
    fake.link();
    until("ready", || ready(&rcv_tag)).await;
    until("blocked", || !events(&blk_tag).is_empty()).await;

    let started = Instant::now();
    for i in 0..10_000 {
        fake.push_live(
            StateBuilder::new()
                .user(1, &format!("n{i}"), "a", "h", "10.0.0.1")
                .build(),
            vec![],
        );
    }
    let last = fake.state();
    until("last state at the receiver", || {
        last_snapshot(&rcv_tag).is_some_and(|s| Arc::ptr_eq(&s, &last))
    })
    .await;
    assert!(started.elapsed() < Duration::from_secs(3));
    // The actor is still responsive.
    let status = core.status().await.unwrap();
    assert!(
        status
            .modules
            .iter()
            .any(|m| m.instance == "blk" && m.dropped > 0)
    );
}

fn check_query(id: u64, key: u64, line: &str) -> InboundQuery {
    InboundQuery {
        id: QueryId(id),
        from: DEFAULT_OWNER,
        kind: QueryKind::Check {
            key,
            query: line.into(),
        },
    }
}

/// A registration check reaches the first module that answers queries as a parsed `RegCheck`; its answer goes out as
/// reply text, and `RegCheckDone` follows. With no such module the core fails open.
#[tokio::test]
async fn query_goes_to_first_query_answer_module_else_fails_open() {
    let (n, tag_n0) = module("n", &[], "normal");
    let (q, tag_q) = module("q", &["query.answer"], "query");
    let (_core, fake, _) = start(&[n, q]);
    fake.link();
    until("ready", || ready(&tag_q)).await;
    fake.query(check_query(
        3,
        1,
        "CHECK alice al 2001:db8::5 h.example acc :Alice A",
    ));
    until("check reply", || !actions(&fake).is_empty()).await;
    assert_eq!(
        actions(&fake),
        vec![Action::CheckReply {
            query: QueryId(3),
            reply: "NO no alice".into()
        }]
    );
    let want = RegCheck {
        key: 1,
        nick: "alice".into(),
        ident: "al".into(),
        ip: "2001:db8::5".parse().unwrap(),
        host: "h.example".into(),
        account: Some("acc".into()),
        realname: "Alice A".into(),
        server: Some(DEFAULT_OWNER.server),
    };
    assert!(has_event(&tag_q, |e| *e
        == NetEvent::RegCheck {
            query: QueryId(3),
            check: want.clone(),
        }));
    fake.query(InboundQuery {
        id: QueryId(4),
        from: DEFAULT_OWNER,
        kind: QueryKind::CheckDone {
            key: 1,
            disconnect: true,
        },
    });
    until("check done", || {
        has_event(&tag_q, |e| {
            *e == NetEvent::RegCheckDone {
                key: 1,
                disconnect: true,
            }
        })
    })
    .await;
    assert!(!has_event(&tag_n0, |e| matches!(
        e,
        NetEvent::RegCheck { .. } | NetEvent::RegCheckDone { .. }
    )));

    // No claimant: the core answers OK itself (fail-open).
    let (n, tag_n) = module("n", &[], "normal");
    let (_core, fake, _) = start(&[n]);
    fake.link();
    until("ready", || ready(&tag_n)).await;
    fake.query(InboundQuery {
        id: QueryId(4),
        from: DEFAULT_OWNER,
        kind: QueryKind::CheckDone {
            key: 1,
            disconnect: false,
        },
    });
    fake.query(check_query(5, 2, "CHECK n u 10.0.0.1 h * :r"));
    until("fail-open reply", || !actions(&fake).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        actions(&fake),
        vec![Action::CheckReply {
            query: QueryId(5),
            reply: "OK".into()
        }]
    );
    assert!(!has_event(&tag_n, |e| matches!(
        e,
        NetEvent::RegCheck { .. } | NetEvent::RegCheckDone { .. }
    )));
}

/// WARN and higher events as `target: message fields`, captured by a thread-local subscriber (tokio tests run on one
/// thread).
#[derive(Clone, Default)]
struct Warnings(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Warnings {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if *event.metadata().level() > tracing::Level::WARN {
            return;
        }
        struct Fields(String);
        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0.push_str(&format!(" {}={value:?}", field.name()));
            }
        }
        let mut f = Fields(format!("{}:", event.metadata().target()));
        event.record(&mut f);
        self.0.lock().unwrap().push(f.0);
    }
}

/// A check line the core cannot parse is answered `OK` by the core with a WARN that does not carry the line, and is
/// never delivered.
#[tokio::test]
async fn unparsable_check_fails_open_with_a_warning() {
    use tracing_subscriber::layer::SubscriberExt;
    let warnings = Warnings::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(warnings.clone()));
    let (q, tag_q) = module("q", &["query.answer"], "query");
    let (_core, fake, _) = start(&[q]);
    fake.link();
    until("ready", || ready(&tag_q)).await;
    fake.query(check_query(
        6,
        3,
        "CHECK secretnick u not-an-ip h * :Secret Name",
    ));
    until("fail-open reply", || !actions(&fake).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        actions(&fake),
        vec![Action::CheckReply {
            query: QueryId(6),
            reply: "OK".into()
        }]
    );
    assert!(!has_event(&tag_q, |e| matches!(
        e,
        NetEvent::RegCheck { .. }
    )));
    let logged = warnings.0.lock().unwrap().clone();
    let warn: Vec<_> = logged
        .iter()
        .filter(|w| w.starts_with("rustworld::core:") && w.contains("check"))
        .collect();
    assert_eq!(warn.len(), 1, "{logged:?}");
    assert!(warn[0].contains("CHECK"), "{warn:?}");
    assert!(
        !warn[0].contains("secretnick") && !warn[0].contains("Secret"),
        "{warn:?}"
    );
}

/// A check the answering module cannot take (its inbox is full) is answered `OK` by the core, counted in the module's
/// `checks_failed_open`, and warned about at most once per 10 s per instance.
#[tokio::test]
async fn check_to_a_full_inbox_fails_open_counted_with_a_rate_limited_warning() {
    use tracing_subscriber::layer::SubscriberExt;
    let warnings = Warnings::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(warnings.clone()));
    let (mut q, tag_q) = module("q", &["query.answer"], "block");
    q.inbox = 2;
    let (core, fake, _) = start(&[q]);
    fake.link();
    until("blocked", || !events(&tag_q).is_empty()).await;
    for i in 0..6 {
        fake.query(check_query(10 + i, i, "CHECK n u 10.0.0.1 h * :r"));
    }
    until("fail-open replies", || actions(&fake).len() >= 4).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let replies = actions(&fake);
    assert!(
        replies
            .iter()
            .all(|a| matches!(a, Action::CheckReply { reply, .. } if reply == "OK")),
        "{replies:?}"
    );
    let status = core.status().await.unwrap();
    let q = status.modules.iter().find(|m| m.instance == "q").unwrap();
    assert_eq!(q.checks_failed_open, replies.len() as u64);
    let logged = warnings.0.lock().unwrap().clone();
    let warn: Vec<_> = logged
        .iter()
        .filter(|w| w.starts_with("rustworld::core:") && w.contains("fail-open"))
        .collect();
    assert_eq!(warn.len(), 1, "{logged:?}");
    assert!(warn[0].contains("instance=q"), "{warn:?}");
    assert!(warn[0].contains("count=1"), "{warn:?}");
}

/// A module whose pseudo-user introduction is refused is marked failed.
#[tokio::test]
async fn refused_introduce_fails_the_module() {
    let (m, _) = module("svc", &["pseudo"], "normal");
    let policy = OutcomePolicy::RefuseScope {
        scope: "pseudo".into(),
        reason: "not allowed".into(),
    };
    // A second module keeps the core up: with none left running it would stop.
    let (idle, _) = module("idle", &[], "normal");
    let (core, fake, _) = start_with(&[pseudo(m, "Svc", &[]), idle], Some(policy));
    fake.link();
    let mut failed = false;
    for _ in 0..300 {
        if core.modules().await.unwrap()[0].state == ModuleState::Failed {
            failed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(failed);
    assert_eq!(core.modules().await.unwrap()[0].pseudo, None);
}

/// `LinkLost` reaches modules, and a relink delivers `Ready` again.
#[tokio::test]
async fn link_lost_is_delivered_and_relink_gives_ready_again() {
    let (m, tag) = module("obs", &[], "normal");
    let (core, fake, _) = start(&[m]);
    fake.link();
    until("ready", || ready(&tag)).await;
    fake.lose("gone");
    until("lost", || {
        has_event(
            &tag,
            |e| matches!(e, NetEvent::LinkLost { reason } if reason == "gone"),
        )
    })
    .await;
    let status = core.status().await.unwrap();
    assert!(!status.linked && !status.ready);
    fake.link();
    until("ready twice", || {
        events(&tag)
            .iter()
            .filter(|e| matches!(e, NetEvent::Ready))
            .count()
            == 2
    })
    .await;
}

/// A module asks for its own config file to be read again (no `control` grant): the core re-reads it and the module's
/// `reload_config` gets the new table, in the module's own task, after the handler that asked has returned.
#[tokio::test]
async fn a_module_reloads_its_own_config() {
    let (m, tag) = module("a", &[], "reload_own_on_ready");
    let (_core, fake, path) = start(&[m]);
    let file = path.parent().unwrap().join("a.toml");
    let mut table: toml::Table = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    table.insert("value".into(), 7.into());
    std::fs::write(&file, toml::to_string(&table).unwrap()).unwrap();
    fake.link();
    until("reloaded", || {
        seen(&tag).iter().any(|s| matches!(s, Seen::Reloaded(7)))
    })
    .await;
}

/// The core handle's load, unload, reload and reload-config controls act on module instances.
#[tokio::test]
async fn control_load_unload_reload_and_reload_config() {
    let (m, tag) = module("a", &[], "normal");
    let (core, fake, path) = start(&[m]);
    fake.link();
    until("ready", || ready(&tag)).await;

    assert!(matches!(
        core.load("nope").await,
        Err(CoreError::NotConfigured(_))
    ));
    assert!(matches!(
        core.reload("nope").await,
        Err(CoreError::NotConfigured(_))
    ));
    assert!(matches!(core.load("a").await, Err(CoreError::Host(_))));

    // reload-config re-reads the module's file.
    let file = path.parent().unwrap().join("a.toml");
    let mut table: toml::Table = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    table.insert("value".into(), 5.into());
    std::fs::write(&file, toml::to_string(&table).unwrap()).unwrap();
    core.reload_config("a").await.unwrap();
    assert!(seen(&tag).iter().any(|s| matches!(s, Seen::Reloaded(5))));
    table.insert("value".into(), (-1).into());
    std::fs::write(&file, toml::to_string(&table).unwrap()).unwrap();
    assert!(matches!(
        core.reload_config("a").await,
        Err(CoreError::Module(_))
    ));

    core.unload("a").await.unwrap();
    until("unloaded", || {
        has_event(&tag, |e| matches!(e, NetEvent::Shutdown { .. }))
    })
    .await;
    core.load("a").await.unwrap();
    core.reload("a").await.unwrap();
    let modules = core.modules().await.unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].state, ModuleState::Running);
}

/// A rehash re-reads the config of running modules, and a broken config is rejected without changing anything.
#[tokio::test]
async fn rehash_reloads_running_modules_and_rejects_a_broken_config() {
    let (m, tag) = module("a", &[], "normal");
    let (core, _fake, path) = start(&[m]);
    let file = path.parent().unwrap().join("a.toml");
    let mut table: toml::Table = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    table.insert("value".into(), 9.into());
    std::fs::write(&file, toml::to_string(&table).unwrap()).unwrap();
    core.rehash().await.unwrap();
    assert!(seen(&tag).iter().any(|s| matches!(s, Seen::Reloaded(9))));

    let core_text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, "[member\n").unwrap();
    assert!(matches!(core.rehash().await, Err(CoreError::Config(_))));
    std::fs::write(&path, core_text).unwrap();
}

/// A command the scripted backend received.
#[derive(Debug, Clone, PartialEq)]
enum Cmd {
    NewSession,
    Submit(Action),
    Shutdown(String),
}

/// A hand-scripted backend: answers `NewSession` with sessions 77, 78, …, confirms every submit and records every
/// command in order.
struct Scripted {
    up: mpsc::Sender<MeshUpdate>,
    log: Arc<Mutex<Vec<Cmd>>>,
}

impl Scripted {
    fn new() -> (MeshHandle, Scripted) {
        let (up_tx, up_rx) = mpsc::channel(64);
        let (cmd_tx, mut cmd_rx) = mpsc::channel(64);
        let log = Arc::new(Mutex::new(Vec::new()));
        let backend_log = Arc::clone(&log);
        let backend_up = up_tx.clone();
        tokio::spawn(async move {
            let mut next = 77;
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    MeshCommand::NewSession { reply } => {
                        backend_log.lock().unwrap().push(Cmd::NewSession);
                        let _ = reply.send(SessionId(next));
                        next += 1;
                    }
                    MeshCommand::Submit { id, action } => {
                        backend_log.lock().unwrap().push(Cmd::Submit(action));
                        let _ = backend_up.try_send(MeshUpdate::Outcome {
                            id,
                            outcome: Outcome::Confirmed,
                        });
                    }
                    MeshCommand::Shutdown { reason } => {
                        backend_log.lock().unwrap().push(Cmd::Shutdown(reason));
                        break;
                    }
                    MeshCommand::XQueryDone { .. } => {}
                }
            }
        });
        (mesh_handle(up_rx, cmd_tx), Scripted { up: up_tx, log })
    }

    fn log(&self) -> Vec<Cmd> {
        self.log.lock().unwrap().clone()
    }

    fn position(&self, f: impl Fn(&Cmd) -> bool) -> Option<usize> {
        self.log().iter().position(f)
    }
}

fn mesh_handle(
    updates: mpsc::Receiver<MeshUpdate>,
    commands: mpsc::Sender<MeshCommand>,
) -> MeshHandle {
    MeshHandle {
        updates,
        commands,
        member_name: "rw.test".into(),
        member_id: ServerId(7),
    }
}

fn stamp(wall_ms: u64) -> Stamp {
    Stamp {
        wall_ms,
        counter: 0,
        server: ServerId(7),
        incarnation: Incarnation(1),
    }
}

/// `Linked`, then an empty `Snapshot`.
async fn link(up: &mpsc::Sender<MeshUpdate>) {
    up.send(MeshUpdate::Linked).await.unwrap();
    up.send(MeshUpdate::Snapshot {
        state: Arc::new(State::new()),
    })
    .await
    .unwrap();
}

fn is_introduce(session: u128) -> impl Fn(&Cmd) -> bool {
    move |c| matches!(c, Cmd::Submit(Action::Introduce(spec)) if spec.session == SessionId(session))
}

fn is_quit(session: u128) -> impl Fn(&Cmd) -> bool {
    move |c| matches!(c, Cmd::Submit(Action::Quit { session: s, .. }) if *s == SessionId(session))
}

/// Shutdown quits every pseudo-user first, then shuts the mesh down.
#[tokio::test]
async fn shutdown_quits_pseudos_then_shuts_the_mesh_down() {
    let (m, tag) = module("svc", &["pseudo"], "normal");
    let (cfg, path) = write_config(&[pseudo(m, "Svc", &[])]);
    let (mesh, backend) = Scripted::new();
    let core = Core::start(cfg, mesh, registry(), services(path));
    let mut done = core.subscribe_shutdown();
    assert!(!*done.borrow());

    link(&backend.up).await;
    until("ready", || ready(&tag)).await;
    until("introduce", || backend.log().len() >= 2).await;

    core.shutdown("bye").await.unwrap();
    let log = backend.log();
    assert_eq!(log[0], Cmd::NewSession);
    assert!(is_introduce(77)(&log[1]));
    let quit = log
        .iter()
        .position(|c| {
            *c == Cmd::Submit(Action::Quit {
                session: SessionId(77),
                reason: "bye".into(),
            })
        })
        .expect("pseudo quit");
    assert_eq!(log.last(), Some(&Cmd::Shutdown("bye".into())));
    assert!(quit < log.len() - 1);
    assert!(has_event(
        &tag,
        |e| matches!(e, NetEvent::Shutdown { reason } if reason == "bye")
    ));
    done.wait_for(|d| *d).await.unwrap();
    assert!(matches!(core.status().await, Err(CoreError::Stopped)));
}

/// Shutdown lets a module send its goodbye notice before its pseudo-user quits and the mesh shuts down.
#[tokio::test]
async fn shutdown_sends_goodbye_notice_then_quit_then_mesh_shutdown() {
    let (m, tag) = module("svc", &["pseudo", "server.notice"], "goodbye");
    let (cfg, path) = write_config(&[pseudo(m, "Svc", &[])]);
    let (mesh, backend) = Scripted::new();
    let core = Core::start(cfg, mesh, registry(), services(path));
    link(&backend.up).await;
    until("ready", || ready(&tag)).await;
    until("introduce", || backend.position(is_introduce(77)).is_some()).await;

    core.shutdown("bye").await.unwrap();
    let goodbye = backend
        .position(|c| *c == Cmd::Submit(notice("goodbye")))
        .expect("goodbye notice");
    let quit = backend.position(is_quit(77)).expect("pseudo quit");
    let shutdown = backend
        .position(|c| *c == Cmd::Shutdown("bye".into()))
        .expect("mesh shutdown");
    assert!(goodbye < quit, "goodbye before quit: {:?}", backend.log());
    assert!(
        quit < shutdown,
        "quit before mesh shutdown: {:?}",
        backend.log()
    );
}

/// Reloading a pseudo module quits the old session before the new one is introduced.
#[tokio::test]
async fn reloading_a_pseudo_module_quits_the_old_session_before_introducing_the_new() {
    let (m, tag) = module("svc", &["pseudo"], "normal");
    let (cfg, path) = write_config(&[pseudo(m, "Svc", &[])]);
    let (mesh, backend) = Scripted::new();
    let core = Core::start(cfg, mesh, registry(), services(path));
    link(&backend.up).await;
    until("ready", || ready(&tag)).await;
    until("introduce", || backend.position(is_introduce(77)).is_some()).await;

    core.reload("svc").await.unwrap();
    until("new introduce", || {
        backend.position(is_introduce(78)).is_some()
    })
    .await;
    let log = backend.log();
    let quit = backend.position(is_quit(77)).expect("old pseudo quit");
    let new_session = log
        .iter()
        .enumerate()
        .filter(|(_, c)| **c == Cmd::NewSession)
        .map(|(i, _)| i)
        .nth(1)
        .expect("second NewSession");
    let introduce = backend.position(is_introduce(78)).unwrap();
    assert!(quit < new_session, "quit before NewSession: {log:?}");
    assert!(new_session < introduce);
    assert_eq!(core.modules().await.unwrap()[0].pseudo, Some(SessionId(78)));
}

/// The final frontier a `Live` carries is kept for the status (diagnostic only); a `Live` without one keeps it.
#[tokio::test]
async fn status_reports_the_latest_final_frontier() {
    let (cfg, path) = write_config(&[]);
    let (up_tx, up_rx) = mpsc::channel(64);
    let (cmd_tx, _cmd_rx) = mpsc::channel(64);
    let core = Core::start(cfg, mesh_handle(up_rx, cmd_tx), registry(), services(path));
    link(&up_tx).await;
    let live = |frontier| MeshUpdate::Live {
        state: Arc::new(alice()),
        hints: vec![],
        full: false,
        frontier,
    };
    up_tx.send(live(Some(stamp(9)))).await.unwrap();
    up_tx.send(live(None)).await.unwrap();
    let status = core.status().await.unwrap();
    assert_eq!(status.final_frontier, Some(stamp(9)));
    assert_eq!(status.seq, Some(StateSeq(3)));
    up_tx.send(live(Some(stamp(12)))).await.unwrap();
    let status = core.status().await.unwrap();
    assert_eq!(status.final_frontier, Some(stamp(12)));
}

/// With the mesh command queue full, submits are refused quickly and mesh updates keep draining.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stuck_mesh_queue_refuses_submits_fast_and_keeps_draining_updates() {
    let (m, tag) = module("flood", &["server.notice"], "flood_on_ready");
    let (cfg, path) = write_config(&[m]);
    let (up_tx, up_rx) = mpsc::channel(64);
    // A command queue that is full and never drained.
    let (cmd_tx, _cmd_rx) = mpsc::channel(1);
    cmd_tx
        .try_send(MeshCommand::Shutdown {
            reason: "filler".into(),
        })
        .unwrap();
    let _core = Core::start(cfg, mesh_handle(up_rx, cmd_tx), registry(), services(path));

    let started = Instant::now();
    link(&up_tx).await;
    // Updates keep coming while the module floods the command queue.
    for n in 0..20u64 {
        let mut b = StateBuilder::new();
        for u in 0..=n {
            b = b.user(u128::from(u) + 1, &format!("u{u}"), "a", "h", "10.0.0.1");
        }
        up_tx
            .send(MeshUpdate::Live {
                state: Arc::new(b.build()),
                hints: vec![],
                full: false,
                frontier: Some(stamp(2 + n)),
            })
            .await
            .unwrap();
    }
    until("a live event", || {
        has_event(&tag, |e| matches!(e, NetEvent::UserConnected { .. }))
    })
    .await;
    assert!(started.elapsed() < Duration::from_secs(3));

    let refused = || {
        events(&tag)
            .iter()
            .filter(|e| {
                matches!(e, NetEvent::ActionOutcome { outcome: Outcome::Refused(r), .. }
                    if r == "mesh command queue full")
            })
            .count()
    };
    until("every submit refused", || refused() == FLOOD).await;
    assert!(
        started.elapsed() < Duration::from_millis(3500),
        "took {:?}",
        started.elapsed()
    );
    let submitted = seen(&tag)
        .iter()
        .filter(|s| matches!(s, Seen::Submitted(_)))
        .count();
    assert_eq!(submitted, FLOOD);
    // Every state reached the module, the last one included.
    until("last state", || {
        has_event(
            &tag,
            |e| matches!(e, NetEvent::UserConnected { session, .. } if *session == sid(20)),
        )
    })
    .await;
}

/// A pseudo-user is unset on `LinkLost` and introduced again after the relink.
#[tokio::test]
async fn pseudo_is_unset_on_lost_and_reintroduced_after_relink() {
    let (m, tag) = module("svc", &["pseudo"], "normal");
    let (core, fake, _) = start(&[pseudo(m, "Svc", &[])]);
    fake.link();
    until("ready", || ready(&tag)).await;
    let first = SessionId(SESSION_BASE);
    until("introduced", || fake.pseudo_users() == vec![first]).await;

    fake.lose("gone");
    until("lost", || {
        has_event(&tag, |e| matches!(e, NetEvent::LinkLost { .. }))
    })
    .await;
    let pseudo_at_lost = seen(&tag).into_iter().find_map(|s| match s {
        Seen::Event {
            event: NetEvent::LinkLost { .. },
            pseudo,
            ..
        } => Some(pseudo),
        _ => None,
    });
    assert_eq!(pseudo_at_lost, Some(None), "my_pseudo() is None after Lost");
    assert_eq!(core.modules().await.unwrap()[0].pseudo, None);

    // The relink Snapshot does not hold the old session: the module is re-introduced with a new one.
    fake.link();
    let second = SessionId(SESSION_BASE + 1);
    until("re-introduced", || fake.pseudo_users() == vec![second]).await;
    let introduces: Vec<SessionId> = actions(&fake)
        .into_iter()
        .filter_map(|a| match a {
            Action::Introduce(spec) => Some(spec.session),
            _ => None,
        })
        .collect();
    assert_eq!(introduces, vec![first, second]);
    let pseudo_at_ready: Vec<Option<SessionId>> = seen(&tag)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Event {
                event: NetEvent::Ready,
                pseudo,
                ..
            } => Some(pseudo),
            _ => None,
        })
        .collect();
    assert_eq!(pseudo_at_ready, vec![Some(first), Some(second)]);
    assert_eq!(core.modules().await.unwrap()[0].pseudo, Some(second));
}

/// A rehash applies a new `[logging]` section all at once, or not at all if it is invalid.
#[tokio::test]
async fn rehash_applies_logging_atomically() {
    let (a, tag) = module("a", &[], "normal");
    let (b, _) = module("b", &[], "normal");
    let (cfg, path) = write_config(std::slice::from_ref(&a));
    let dir = path.parent().unwrap().to_owned();
    write_module_file(&dir, &b);
    let (_subscriber, log) = rustworld_log::build(&LogConfig::default()).unwrap();
    let (mesh, _fake) = FakeMesh::new("rw.test", ServerId(7));
    let mut svc = services(path.clone());
    svc.log = Some(log.clone());
    let core = Core::start(cfg, mesh, registry(), svc);
    assert_eq!(log.levels()[""], "info");

    // A changed module file, a new module entry and a bad [logging]: nothing changes.
    let mut table = a.table.clone();
    table.insert("value".into(), 3.into());
    std::fs::write(dir.join("a.toml"), toml::to_string(&table).unwrap()).unwrap();
    let both = core_text(&[a, b]);
    std::fs::write(&path, format!("{both}[logging]\ndefault = \"loud\"\n")).unwrap();
    assert!(matches!(core.rehash().await, Err(CoreError::Log(_))));
    assert_eq!(log.levels()[""], "info");
    assert!(!seen(&tag).iter().any(|s| matches!(s, Seen::Reloaded(3))));
    assert!(matches!(
        core.load("b").await,
        Err(CoreError::NotConfigured(_))
    ));

    // A good one applies, with the rest of the rehash.
    std::fs::write(&path, format!("{both}[logging]\ndefault = \"debug\"\n")).unwrap();
    core.rehash().await.unwrap();
    assert_eq!(log.levels()[""], "debug");
    assert!(seen(&tag).iter().any(|s| matches!(s, Seen::Reloaded(3))));
    core.load("b").await.unwrap();
}

/// A rehash on a core started without a config path fails.
#[tokio::test]
async fn rehash_without_a_config_path_is_an_error() {
    let (m, _) = module("a", &[], "normal");
    let (cfg, _) = write_config(&[m]);
    let (mesh, _fake) = FakeMesh::new("rw.test", ServerId(7));
    let mut svc = services(PathBuf::new());
    svc.config_path = None;
    let core = Core::start(cfg, mesh, registry(), svc);
    assert_eq!(core.rehash().await, Err(CoreError::NoConfigPath));
}

/// Control calls made during shutdown are refused, and after it finishes the core reports stopped.
#[tokio::test]
async fn control_calls_while_shutting_down_are_refused_then_stopped() {
    let (blk, blk_tag) = module("blk", &[], "block");
    let (a, _) = module("a", &[], "normal");
    let (core, fake, _) = start(&[blk, a]);
    fake.link();
    until("blocked", || !events(&blk_tag).is_empty()).await;
    core.unload("a").await.unwrap();

    // The blocked module keeps the core stopping for a while.
    let stopping = tokio::spawn({
        let core = core.clone();
        async move { core.shutdown("bye").await }
    });
    let mut refused = None;
    for _ in 0..200 {
        match core.load("a").await {
            Err(CoreError::ShuttingDown) => {
                refused = Some(CoreError::ShuttingDown);
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(5)).await,
        }
    }
    assert_eq!(refused, Some(CoreError::ShuttingDown));
    assert_eq!(core.reload("a").await, Err(CoreError::ShuttingDown));
    stopping.await.unwrap().unwrap();
    assert_eq!(core.load("a").await, Err(CoreError::Stopped));
    assert_eq!(core.shutdown("again").await, Err(CoreError::Stopped));
}

/// A module claiming a stealth name that is already taken is unloaded.
#[tokio::test]
async fn duplicate_stealth_name_unloads_the_second_module() {
    let (a, tag_a) = module("a", &[], "normal");
    let (b, tag_b) = module("b", &[], "normal");
    let (core, fake, _) = start(&[stealth(a, &["debug"]), stealth(b, &["DEBUG"])]);
    fake.link();
    until("ready", || ready(&tag_a)).await;
    let modules = core.modules().await.unwrap();
    assert_eq!(modules[0].state, ModuleState::Running);
    assert_ne!(modules[1].state, ModuleState::Running);

    // Loading it again fails the same way.
    assert!(matches!(
        core.load("b").await,
        Err(CoreError::Presence(e)) if e.contains("already claimed")
    ));
    assert_ne!(core.modules().await.unwrap()[1].state, ModuleState::Running);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!ready(&tag_b));
}

/// Records route mounts and unmounts.
#[derive(Default)]
struct Routes(Mutex<Vec<String>>);

impl RouteRegistrar for Routes {
    fn mount(&self, instance: &str, _router: axum::Router) {
        self.0.lock().unwrap().push(format!("mount {instance}"));
    }

    fn unmount(&self, instance: &str) {
        self.0.lock().unwrap().push(format!("unmount {instance}"));
    }
}

/// A module that panics has its pseudo-user quit and its API routes unmounted.
#[tokio::test]
async fn panicking_module_has_its_pseudo_quit_and_routes_unmounted() {
    let (mut m, tag) = module("svc", &["pseudo"], "panic");
    m.table.insert("routes".into(), true.into());
    // A second module keeps the core up: with none left running it would stop.
    let (idle, _) = module("idle", &[], "normal");
    let (cfg, path) = write_config(&[pseudo(m, "Svc", &[]), idle]);
    let (mesh, fake) = FakeMesh::new("rw.test", ServerId(7));
    let routes = Arc::new(Routes::default());
    let mut svc = services(path);
    svc.routes = Some(routes.clone());
    let core = Core::start(cfg, mesh, registry(), svc);
    // The test plays the network: the pseudo-user lands only when it pushes a state holding it.
    fake.set_land_pseudo_users(false);
    fake.link();
    until("ready", || ready(&tag)).await;
    let session = SessionId(SESSION_BASE);
    until("introduced", || fake.pseudo_users() == vec![session]).await;
    assert_eq!(*routes.0.lock().unwrap(), ["mount svc"]);

    fake.push_live(alice(), vec![]);
    until("pseudo quit", || {
        actions(&fake)
            .iter()
            .any(|a| matches!(a, Action::Quit { session: s, .. } if *s == session))
    })
    .await;
    until("unmounted", || {
        routes.0.lock().unwrap().as_slice() == ["mount svc", "unmount svc"]
    })
    .await;
    let status = core.modules().await.unwrap();
    assert_eq!(status[0].state, ModuleState::Failed);
    assert_eq!(status[0].pseudo, None);
}

/// `post_log_line` sends from the named pseudo-user, as a server notice for a module without one, and drops lines for
/// an unknown one.
#[tokio::test]
async fn post_log_line_posts_from_the_via_pseudo_or_the_server_and_drops_unknown_via() {
    let (m, tag) = module("svc", &["pseudo"], "normal");
    let (s, stag) = module("dbg", &["server.notice"], "normal");
    let (core, fake, _) = start(&[pseudo(m, "Svc", &["#rw-log"]), stealth(s, &["debug"])]);
    fake.link();
    until("ready", || ready(&tag) && ready(&stag)).await;
    let session = SessionId(SESSION_BASE);
    until("introduced", || fake.pseudo_users() == vec![session]).await;

    // An unknown instance: dropped. An instance without a pseudo-user: a notice from the server.
    core.post_log_line("nope", "#rw-log", "lost 1").unwrap();
    core.post_log_line("dbg", "#rw-log", "from the server")
        .unwrap();
    core.post_log_line("svc", "#rw-log", "hello log").unwrap();
    let notice = Action::Message {
        source: Source::Server,
        target: MsgTarget::Channel("#rw-log".into()),
        kind: MsgKind::Notice,
        text: "from the server".into(),
    };
    until("server notice posted", || actions(&fake).contains(&notice)).await;
    let expected = Action::Message {
        source: Source::Pseudo(session),
        target: MsgTarget::Channel("#rw-log".into()),
        kind: MsgKind::Privmsg,
        text: "hello log".into(),
    };
    until("log line posted", || actions(&fake).contains(&expected)).await;
    assert!(
        !actions(&fake)
            .iter()
            .any(|a| matches!(a, Action::Message { text, .. } if text.starts_with("lost")))
    );
}

/// Posting a log line never blocks on a full mesh command queue.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn log_lines_never_wait_for_a_full_mesh_queue() {
    let (m, tag) = module("svc", &["pseudo"], "normal");
    let (cfg, path) = write_config(&[pseudo(m, "Svc", &["#rw-log"])]);
    let (up_tx, up_rx) = mpsc::channel(64);
    // Capacity 1: the backend answers NewSession, takes the Introduce, then stops draining.
    let (cmd_tx, mut cmd_rx) = mpsc::channel(1);
    let introduced = Arc::new(Mutex::new(false));
    let flag = Arc::clone(&introduced);
    tokio::spawn(async move {
        while let Some(cmd) = cmd_rx.recv().await {
            match cmd {
                MeshCommand::NewSession { reply } => {
                    let _ = reply.send(SessionId(77));
                }
                MeshCommand::Submit {
                    action: Action::Introduce(_),
                    ..
                } => {
                    *flag.lock().unwrap() = true;
                    break;
                }
                _ => {}
            }
        }
        // Hold the queue open and never drain it again.
        std::future::pending::<()>().await;
        drop(cmd_rx);
    });
    let core = Core::start(cfg, mesh_handle(up_rx, cmd_tx), registry(), services(path));
    link(&up_tx).await;
    until("ready", || ready(&tag)).await;
    until("introduced", || *introduced.lock().unwrap()).await;

    // The first line fills the queue; the rest find it full and are dropped at once.
    for n in 0..5 {
        core.post_log_line("svc", "#rw-log", &format!("line {n}"))
            .unwrap();
    }
    let started = Instant::now();
    core.status().await.unwrap();
    core.status().await.unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "log lines waited for the mesh queue: {:?}",
        started.elapsed()
    );
}

/// A module whose pseudo-user nick is taken fails, with no fallback nick; with no module left running, the core stops
/// with an error, so the daemon exits non-zero.
#[tokio::test]
async fn a_taken_pseudo_nick_fails_the_module_and_the_last_failure_stops_the_core() {
    let (m, _tag) = module("svc", &["pseudo"], "normal");
    let (core, fake, _) = start(&[pseudo(m, "Svc", &[])]);
    fake.snapshot(
        StateBuilder::new()
            .user(1, "Svc", "x", "h", "10.0.0.1")
            .build(),
    );
    fake.link();
    let mut stopped = core.subscribe_shutdown();
    tokio::time::timeout(Duration::from_secs(3), stopped.wait_for(|s| *s))
        .await
        .expect("the core stops")
        .unwrap();
    let error = core.stop_error().expect("an error");
    assert!(error.contains("svc"), "{error}");
    let introduces: Vec<String> = actions(&fake)
        .into_iter()
        .filter_map(|a| match a {
            Action::Introduce(spec) => Some(spec.nick),
            _ => None,
        })
        .collect();
    assert!(
        !introduces.is_empty() && introduces.iter().all(|n| n == "Svc"),
        "no fallback nick: {introduces:?}"
    );
}

/// A module that fails while another still runs leaves the core running.
#[tokio::test]
async fn a_failed_module_with_another_running_leaves_the_core_up() {
    let (svc, _) = module("svc", &["pseudo"], "normal");
    let (other, other_tag) = module("other", &[], "normal");
    let (core, fake, _) = start(&[pseudo(svc, "Svc", &[]), other]);
    fake.snapshot(
        StateBuilder::new()
            .user(1, "Svc", "x", "h", "10.0.0.1")
            .build(),
    );
    fake.link();
    until("other ready", || ready(&other_tag)).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let modules = core.modules().await.unwrap();
        if modules
            .iter()
            .any(|m| m.instance == "svc" && m.state == ModuleState::Failed)
        {
            assert!(
                modules
                    .iter()
                    .any(|m| m.instance == "other" && m.state == ModuleState::Running)
            );
            break;
        }
        assert!(Instant::now() < deadline, "svc never failed");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!*core.subscribe_shutdown().borrow(), "the core runs on");
    assert_eq!(core.stop_error(), None);
}
