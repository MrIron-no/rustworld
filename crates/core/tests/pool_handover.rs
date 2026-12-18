//! User pools across a hot upgrade: freeze → bytes → restore keeps the landed users, re-announces them on the first
//! `Ready` and refuses the pending ones; a thaw leaves the pool as it was.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use ircu3_core::netconfig::NetConfig;
use rustworld_core::actor::{Core, CoreHandle, Services};
use rustworld_core::config::{self, LoadedConfig};
use rustworld_core::handover::{self, CoreHandoverBlob, HANDOVER_FORMAT};
use rustworld_core::metrics::Metrics;
use rustworld_core::pool::{SpawnError, UserSpec};
use rustworld_core::{
    BoxFuture, Ctx, Delivery, GoneReason, Manifest, Module, ModuleError, NetEvent, PoolEvent,
    Presence, Registry, Scope, Subscription,
};
use rustworld_mesh::fake::{FakeControl, FakeMesh};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, MeshHandle, MeshUpdate, ServerId, SessionId, State};
use rustworld_metrics::ScrapeView;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tracing_subscriber::layer::SubscriberExt;

// Probe module: keeps its `Ctx` and records every event under its `tag`.

#[derive(Default)]
struct Sink {
    ctx: Option<Ctx>,
    events: Vec<NetEvent>,
}

static SINKS: LazyLock<Mutex<BTreeMap<String, Sink>>> = LazyLock::new(Default::default);

fn ctx_of(tag: &str) -> Option<Ctx> {
    SINKS.lock().unwrap().get(tag).and_then(|s| s.ctx.clone())
}

fn events(tag: &str) -> Vec<NetEvent> {
    SINKS
        .lock()
        .unwrap()
        .get(tag)
        .map(|s| s.events.clone())
        .unwrap_or_default()
}

fn pool_events(tag: &str) -> Vec<PoolEvent> {
    events(tag)
        .into_iter()
        .filter_map(|e| match e {
            NetEvent::PoolUser(p) => Some(p),
            _ => None,
        })
        .collect()
}

fn landed(tag: &str) -> BTreeMap<u64, SessionId> {
    pool_events(tag)
        .into_iter()
        .filter_map(|e| match e {
            PoolEvent::Landed { tag, session } => Some((tag, session)),
            _ => None,
        })
        .collect()
}

fn refused(tag: &str) -> Vec<(u64, String)> {
    pool_events(tag)
        .into_iter()
        .filter_map(|e| match e {
            PoolEvent::Refused { tag, reason } => Some((tag, reason)),
            _ => None,
        })
        .collect()
}

fn gone(tag: &str) -> Vec<(SessionId, u64, GoneReason)> {
    pool_events(tag)
        .into_iter()
        .filter_map(|e| match e {
            PoolEvent::Gone {
                session,
                tag,
                reason,
            } => Some((session, tag, reason)),
            _ => None,
        })
        .collect()
}

struct Probe {
    tag: String,
}

fn probe(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(Probe {
        tag: raw["tag"].as_str().unwrap_or_default().to_owned(),
    }))
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: Presence::None,
            subscription: Subscription::all(),
            scopes: Scope::ALL.into_iter().collect(),
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            SINKS
                .lock()
                .unwrap()
                .entry(self.tag.clone())
                .or_default()
                .ctx = Some(ctx.clone());
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            SINKS
                .lock()
                .unwrap()
                .entry(self.tag.clone())
                .or_default()
                .events
                .push(d.event);
            Ok(())
        })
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

const MEMBER: &str = "rw.test";
const MEMBER_ID: u32 = 7;
const KIND: &str = "probe";

/// A config with probe `svc` recording under `tag`.
fn write_config(tag: &str) -> (LoadedConfig, PathBuf) {
    let dir = std::env::temp_dir().join(unique("rw-pool-handover"));
    std::fs::create_dir_all(&dir).unwrap();
    let mut table = toml::Table::new();
    table.insert("tag".into(), tag.into());
    std::fs::write(dir.join("svc.toml"), toml::to_string(&table).unwrap()).unwrap();
    let core = format!(
        "[member]\nname = \"{MEMBER}\"\nid = {MEMBER_ID}\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n\
         [upgrade]\nmax_freeze_ms = 500\n\
         [[module]]\ninstance = \"svc\"\nkind = \"{KIND}\"\nconfig = \"svc.toml\"\nscopes = [\"pseudo\"]\ninbox = 1024\n"
    );
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, core).unwrap();
    (config::load(&path).unwrap(), path)
}

/// A network config granting RustWorld's member `max` pseudo-users, with a hub (id 1).
fn netconfig(max: u16) -> NetConfig {
    let member = |id: u32, name: &str, role: &str| {
        serde_json::json!({
            "id": id, "name": name, "role": role, "votes": 1, "cert_sha256": "ab".repeat(32),
        })
    };
    let mut config: NetConfig = serde_json::from_value(serde_json::json!({
        "version": 1,
        "name": "testnet",
        "admin_key": "0123456789abcdef".repeat(4),
        "members": [member(1, "hub.test", "hub"), member(MEMBER_ID, MEMBER, "service")],
        "links": [],
        "services": [{"member": MEMBER, "scopes": ["pseudo"], "nicks": ["*"], "max_pseudo_users": max}],
    }))
    .unwrap();
    config.oper_classes = ircu3_core::oper::default_oper_classes();
    config
}

fn network(max: u16) -> State {
    StateBuilder::new()
        .netconfig(netconfig(max))
        .user(1, "Oper", "o", "oper.test", "10.0.0.1")
        .build()
}

/// One process: its core, fake mesh, metrics and the probe's tag and `Ctx`.
struct Process {
    core: CoreHandle,
    fake: FakeControl,
    metrics: Metrics,
    tag: String,
    ctx: Ctx,
}

fn registry() -> Registry {
    let mut registry = Registry::new();
    registry.register(KIND, probe);
    registry
}

fn services(path: PathBuf, metrics: &Metrics) -> Services {
    Services {
        config_path: Some(path),
        metrics: metrics.clone(),
        ..Services::default()
    }
}

/// A started core, linked, ready, with the network of [`network`]`(max)`.
async fn start(max: u16) -> Process {
    let tag = unique("svc");
    let (cfg, path) = write_config(&tag);
    let (mesh, fake) = FakeMesh::new(MEMBER, ServerId(MEMBER_ID));
    let metrics = Metrics::default();
    let core = Core::start(cfg, mesh, registry(), services(path, &metrics));
    fake.link();
    until("ready", || {
        events(&tag).iter().any(|e| matches!(e, NetEvent::Ready))
    })
    .await;
    fake.push_live(network(max), vec![]);
    let ctx = ctx_of(&tag).unwrap();
    until("network config", || ctx.snapshot().network.is_some()).await;
    Process {
        core,
        fake,
        metrics,
        tag,
        ctx,
    }
}

/// A core restored from `blob` (round-tripped through bytes) on a new mesh whose network is `state`, not linked yet;
/// its probe records under a fresh tag. Returns once the probe is initialised.
async fn restore_unlinked(blob: &CoreHandoverBlob, state: State) -> Process {
    let blob = handover::decode(&handover::encode(blob).unwrap()).unwrap();
    let tag = unique("svc2");
    let (cfg, path) = write_config(&tag);
    let (mesh, fake) = FakeMesh::new(MEMBER, ServerId(MEMBER_ID));
    fake.push_live(state, vec![]);
    let metrics = Metrics::default();
    let core = Core::start_restored(cfg, mesh, registry(), services(path, &metrics), blob);
    until("restored probe", || ctx_of(&tag).is_some()).await;
    let ctx = ctx_of(&tag).unwrap();
    Process {
        core,
        fake,
        metrics,
        tag,
        ctx,
    }
}

/// Waits until the probe of `p` has seen `n` `Ready`s.
async fn until_ready(p: &Process, n: usize) {
    until("ready", || {
        events(&p.tag)
            .iter()
            .filter(|e| matches!(e, NetEvent::Ready))
            .count()
            >= n
    })
    .await;
}

/// [`restore_unlinked`], then linked; returns once the probe saw `Ready`.
async fn restore(blob: &CoreHandoverBlob, state: State) -> Process {
    let p = restore_unlinked(blob, state).await;
    p.fake.link();
    until_ready(&p, 1).await;
    p
}

/// Polls `f` every 5 ms until it holds; panics after 30 s.
async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn user(tag: u64) -> UserSpec {
    UserSpec {
        tls: true,
        tag,
        nick: format!("c{tag}"),
        ident: "clone".into(),
        host: "clone.test".into(),
        ip: None,
        realname: "Clone".into(),
        umodes: "+i".into(),
        account: None,
    }
}

fn users(from: u64, to: u64) -> Vec<UserSpec> {
    (from..to).map(user).collect()
}

/// Spawns users `from..to` and waits for them to land; returns their sessions by tag.
async fn spawn_landed(p: &Process, from: u64, to: u64) -> BTreeMap<u64, SessionId> {
    p.ctx.spawn_users(users(from, to)).unwrap();
    until("landed", || {
        (from..to).all(|t| landed(&p.tag).contains_key(&t))
    })
    .await;
    let all = landed(&p.tag);
    (from..to).map(|t| (t, all[&t])).collect()
}

/// The quit reasons the fake received, by session.
fn quits(fake: &FakeControl) -> BTreeMap<SessionId, String> {
    fake.submitted()
        .into_iter()
        .filter_map(|(_, a)| match a {
            Action::Quit { session, reason } => Some((session, reason)),
            _ => None,
        })
        .collect()
}

fn introduced(fake: &FakeControl) -> BTreeSet<SessionId> {
    fake.submitted()
        .into_iter()
        .filter_map(|(_, a)| match a {
            Action::Introduce(p) => Some(p.session),
            _ => None,
        })
        .collect()
}

fn metric(metrics: &Metrics, line: &str) -> Option<String> {
    let text = metrics.render(ScrapeView::default());
    text.lines()
        .find_map(|l| l.strip_prefix(line))
        .and_then(|rest| rest.strip_prefix(' '))
        .map(str::to_owned)
}

fn users_gauge() -> String {
    format!("rustworld_pool_users{{instance=\"svc\",kind=\"{KIND}\"}}")
}

/// The state without `session`.
fn without(state: &State, session: SessionId) -> State {
    let mut s = state.clone();
    if let Some(u) = s.users.remove(&session) {
        s.nicks
            .remove(&ircu3_core::rules::casefold_rfc1459(&u.nick));
    }
    s
}

/// Freeze → bytes → restore keeps the landed users with their tags and sessions: the blob holds them, the new
/// process announces each as `Landed` after its first `Ready`, owns them (a module may act as them), counts them
/// in the metrics gauge and against the grant.
#[tokio::test]
async fn landed_users_survive_and_are_announced_on_the_first_ready() {
    let old = start(5).await;
    let sessions = spawn_landed(&old, 0, 3).await;
    let blob = old.core.freeze().await.unwrap();
    assert_eq!(blob.pools.len(), 1);
    let pool = &blob.pools[0];
    assert_eq!((pool.instance.as_str(), pool.kind.as_str()), ("svc", KIND));
    assert!(pool.pending.is_empty());
    let handed: BTreeMap<u64, SessionId> = pool
        .landed
        .iter()
        .map(|u| (u.spec.tag, u.session))
        .collect();
    assert_eq!(handed, sessions);
    assert_eq!(pool.landed[0].spec, user(0));
    let state = (*old.fake.state()).clone();
    old.core.shutdown_frozen().await.unwrap();
    assert!(quits(&old.fake).is_empty(), "the old process quits nobody");

    let new = restore(&blob, state).await;
    until("re-announced", || landed(&new.tag).len() == 3).await;
    assert_eq!(landed(&new.tag), sessions);
    assert!(gone(&new.tag).is_empty() && refused(&new.tag).is_empty());
    // `Ready` comes first, then the announcement.
    let ready = events(&new.tag)
        .iter()
        .position(|e| matches!(e, NetEvent::Ready))
        .unwrap();
    let first_landed = events(&new.tag)
        .iter()
        .position(|e| matches!(e, NetEvent::PoolUser(PoolEvent::Landed { .. })))
        .unwrap();
    assert!(ready < first_landed);
    assert_eq!(
        new.ctx.pool_users().into_iter().collect::<BTreeSet<_>>(),
        sessions.values().copied().collect()
    );
    assert_eq!(metric(&new.metrics, &users_gauge()).as_deref(), Some("3"));
    // Owned again: the module may act as a restored user.
    let join = Action::Join {
        session: sessions[&1],
        channel: "#clones".into(),
    };
    new.ctx.submit(join.clone()).unwrap();
    until("joined", || {
        new.fake.submitted().iter().any(|(_, a)| *a == join)
    })
    .await;
    // Counted against the grant (5): 3 restored users leave room for 2.
    assert_eq!(
        new.ctx.spawn_users(users(10, 13)),
        Err(SpawnError::TooMany { fit: 2 })
    );
    // Nothing is introduced again, nor quit.
    assert!(introduced(&new.fake).is_empty());
    assert!(quits(&new.fake).is_empty());
}

/// A restored user no longer in the state at the first `Ready` is gone with `Split`, and is no longer owned.
#[tokio::test]
async fn a_restored_user_missing_from_the_state_is_gone_split() {
    let old = start(10).await;
    let sessions = spawn_landed(&old, 0, 2).await;
    let blob = old.core.freeze().await.unwrap();
    let state = without(&old.fake.state(), sessions[&1]);
    old.core.shutdown_frozen().await.unwrap();

    let new = restore(&blob, state).await;
    until("announced", || {
        landed(&new.tag).len() == 1 && gone(&new.tag).len() == 1
    })
    .await;
    assert_eq!(landed(&new.tag), BTreeMap::from([(0, sessions[&0])]));
    assert_eq!(gone(&new.tag), [(sessions[&1], 1, GoneReason::Split)]);
    assert_eq!(
        new.ctx.pool_users().into_iter().collect::<Vec<_>>(),
        [sessions[&0]]
    );
    assert_eq!(metric(&new.metrics, &users_gauge()).as_deref(), Some("1"));
}

/// Users still pending at freeze, whether given a session or still waiting for one, are refused with "hot upgrade"
/// in the new process after its first `Ready`; those given a session (they may have been introduced) are quit by the
/// new process.
#[tokio::test]
async fn pending_users_are_refused_with_hot_upgrade() {
    let old = start(10).await;
    let sessions = spawn_landed(&old, 0, 1).await;
    // Introduced, never in the state.
    old.fake.set_land_pseudo_users(false);
    old.ctx.spawn_users(users(1, 3)).unwrap();
    until("introduced", || introduced(&old.fake).len() == 3).await;
    // Queued for a session when the freeze comes.
    old.ctx.spawn_users(users(3, 4)).unwrap();
    let blob = old.core.freeze().await.unwrap();
    let pending: BTreeMap<u64, Option<SessionId>> = blob.pools[0]
        .pending
        .iter()
        .map(|p| (p.tag, p.session))
        .collect();
    assert_eq!(pending.keys().copied().collect::<Vec<_>>(), [1, 2, 3]);
    assert!(pending[&1].is_some() && pending[&2].is_some());
    assert_eq!(pending[&3], None);
    let state = (*old.fake.state()).clone();
    old.core.shutdown_frozen().await.unwrap();

    let new = restore(&blob, state).await;
    until("refused", || refused(&new.tag).len() == 3).await;
    assert_eq!(
        refused(&new.tag),
        [1, 2, 3].map(|t| (t, "hot upgrade".to_owned()))
    );
    assert_eq!(landed(&new.tag), sessions);
    let expected: BTreeMap<SessionId, String> = [pending[&1], pending[&2]]
        .into_iter()
        .map(|s| (s.unwrap(), "hot upgrade".to_owned()))
        .collect();
    until("quit", || quits(&new.fake) == expected).await;
    assert_eq!(
        new.ctx.pool_users().into_iter().collect::<Vec<_>>(),
        [sessions[&0]]
    );
}

/// The blob of a build that did not hand pools over decodes with an empty pool.
#[test]
fn a_blob_without_pools_decodes_with_none() {
    #[derive(serde::Serialize)]
    struct OldPresence {
        pseudos: BTreeMap<String, ()>,
    }
    #[derive(serde::Serialize)]
    struct OldBlob {
        format: u32,
        member: String,
        seq: Option<u64>,
        modules: Vec<()>,
        timers: Vec<()>,
        action_seq: u64,
        presence: OldPresence,
    }
    let bytes = rmp_serde::to_vec_named(&OldBlob {
        format: HANDOVER_FORMAT,
        member: MEMBER.into(),
        seq: Some(3),
        modules: vec![],
        timers: vec![],
        action_seq: 9,
        presence: OldPresence {
            pseudos: BTreeMap::new(),
        },
    })
    .unwrap();
    let blob = handover::decode(&bytes).unwrap();
    assert!(blob.pools.is_empty());
    assert_eq!(blob.action_seq, 9);
}

/// A thaw (rolled back upgrade) keeps the pool as it was: no event, nothing quit, the users still owned and
/// counted.
#[tokio::test]
async fn a_thaw_keeps_the_pool() {
    let old = start(10).await;
    let sessions = spawn_landed(&old, 0, 2).await;
    let before = pool_events(&old.tag);
    let blob = old.core.freeze().await.unwrap();
    assert_eq!(blob.pools[0].landed.len(), 2);
    old.core.thaw().await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(pool_events(&old.tag), before);
    assert!(quits(&old.fake).is_empty());
    assert_eq!(
        old.ctx.pool_users().into_iter().collect::<BTreeSet<_>>(),
        sessions.values().copied().collect()
    );
    assert_eq!(metric(&old.metrics, &users_gauge()).as_deref(), Some("2"));
    let join = Action::Join {
        session: sessions[&0],
        channel: "#clones".into(),
    };
    old.ctx.submit(join.clone()).unwrap();
    until("joined", || {
        old.fake.submitted().iter().any(|(_, a)| *a == join)
    })
    .await;
    // And the pool carries on: a new user lands.
    let more = spawn_landed(&old, 2, 3).await;
    assert_eq!(more.len(), 1);
}

/// Unloading the restored module quits its restored users as usual.
#[tokio::test]
async fn unloading_after_a_restore_quits_the_restored_users() {
    let old = start(10).await;
    let sessions = spawn_landed(&old, 0, 2).await;
    let blob = old.core.freeze().await.unwrap();
    let state = (*old.fake.state()).clone();
    old.core.shutdown_frozen().await.unwrap();

    let new = restore(&blob, state).await;
    until("announced", || landed(&new.tag).len() == 2).await;
    new.core.unload("svc").await.unwrap();
    let expected: BTreeMap<SessionId, String> = sessions
        .values()
        .map(|s| (*s, "module unloaded".to_owned()))
        .collect();
    until("quit", || quits(&new.fake) == expected).await;
    assert_eq!(metric(&new.metrics, &users_gauge()).as_deref(), Some("0"));
}

/// WARN and higher messages, captured by a thread-local subscriber (tokio tests run on one thread).
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Captured {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if *event.metadata().level() <= tracing::Level::WARN {
            let mut m = String::new();
            struct Message<'a>(&'a mut String);
            impl tracing::field::Visit for Message<'_> {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if field.name() == "message" {
                        *self.0 = format!("{value:?}");
                    }
                }
            }
            event.record(&mut Message(&mut m));
            self.0.lock().unwrap().push(m);
        }
    }
}

/// After a committed upgrade the old process lets its pool go quietly: its users are the new process's now.
#[tokio::test]
async fn the_old_process_drops_a_handed_over_pool_quietly() {
    let captured = Captured::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(captured.clone()));
    let old = start(10).await;
    spawn_landed(&old, 0, 2).await;
    old.core.freeze().await.unwrap();
    old.core.shutdown_frozen().await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let warnings = captured.0.lock().unwrap().clone();
    assert!(
        !warnings.iter().any(|w| w.contains("user pool dropped")),
        "{warnings:?}"
    );
    assert!(quits(&old.fake).is_empty());
}

/// Spawns users `from..to` that are introduced but never land, so they are still pending at a freeze.
async fn spawn_pending(p: &Process, from: u64, to: u64) {
    p.fake.set_land_pseudo_users(false);
    let before = introduced(&p.fake).len();
    let n = usize::try_from(to - from).unwrap();
    p.ctx.spawn_users(users(from, to)).unwrap();
    until("introduced", || introduced(&p.fake).len() == before + n).await;
}

/// The first `Ready` a restored module sees is followed at once by the restore's pool events (`Landed` for the users
/// in the state, `Gone { Split }` for those not, `Refused` for those pending at freeze), before any event derived
/// from the live update that made the link ready: the module learns its pool before it can act on anything else.
#[tokio::test]
async fn ready_is_followed_at_once_by_the_restored_pool() {
    let old = start(10).await;
    let sessions = spawn_landed(&old, 0, 2).await;
    spawn_pending(&old, 2, 3).await;
    let blob = old.core.freeze().await.unwrap();
    let state = without(&old.fake.state(), sessions[&1]);
    old.core.shutdown_frozen().await.unwrap();

    // A mesh driven by hand, so the link becomes ready on a live update rather than a snapshot.
    let blob = handover::decode(&handover::encode(&blob).unwrap()).unwrap();
    let tag = unique("svc3");
    let (cfg, path) = write_config(&tag);
    let (updates_tx, updates) = mpsc::channel(64);
    let (commands, _commands_rx) = mpsc::channel(1024);
    let mesh = MeshHandle {
        updates,
        commands,
        member_name: MEMBER.into(),
        member_id: ServerId(MEMBER_ID),
    };
    let metrics = Metrics::default();
    let _core = Core::start_restored(cfg, mesh, registry(), services(path, &metrics), blob);
    until("restored probe", || ctx_of(&tag).is_some()).await;
    let live = |state: State| MeshUpdate::Live {
        state: Arc::new(state),
        hints: vec![],
        full: false,
        frontier: None,
    };
    updates_tx.send(live(state.clone())).await.unwrap();
    updates_tx.send(MeshUpdate::Linked).await.unwrap();
    // The update that makes the link ready derives an event of its own: the oper quits.
    updates_tx
        .send(live(without(&state, SessionId(1))))
        .await
        .unwrap();
    until("oper quit", || {
        events(&tag)
            .iter()
            .any(|e| matches!(e, NetEvent::UserQuit { .. }))
    })
    .await;
    let seen = events(&tag);
    let ready = seen
        .iter()
        .position(|e| matches!(e, NetEvent::Ready))
        .unwrap();
    assert_eq!(
        seen[ready + 1..ready + 4],
        [
            NetEvent::PoolUser(PoolEvent::Landed {
                tag: 0,
                session: sessions[&0]
            }),
            NetEvent::PoolUser(PoolEvent::Gone {
                session: sessions[&1],
                tag: 1,
                reason: GoneReason::Split
            }),
            NetEvent::PoolUser(PoolEvent::Refused {
                tag: 2,
                reason: "hot upgrade".into()
            }),
        ],
        "{seen:?}"
    );
}

/// A link lost before the first `Ready` after a restore releases the restored users silently: the module was never
/// told of them and the network dropped them with the link, so it hears neither `Landed` nor `Gone` for them, now or
/// after the relink. The users pending at freeze are refused once, right after the first `Ready`.
#[tokio::test]
async fn a_link_lost_before_the_first_ready_releases_the_restored_users_silently() {
    let old = start(10).await;
    let sessions = spawn_landed(&old, 0, 2).await;
    spawn_pending(&old, 2, 3).await;
    let blob = old.core.freeze().await.unwrap();
    let pending = blob.pools[0].pending[0].session.unwrap();
    let state = (*old.fake.state()).clone();
    old.core.shutdown_frozen().await.unwrap();

    let new = restore_unlinked(&blob, state).await;
    assert_eq!(new.ctx.pool_users().len(), 2);
    new.fake.lose("gone");
    until("link lost", || {
        events(&new.tag)
            .iter()
            .any(|e| matches!(e, NetEvent::LinkLost { .. }))
    })
    .await;
    assert!(pool_events(&new.tag).is_empty(), "{:?}", events(&new.tag));
    assert!(new.ctx.pool_users().is_empty());
    assert_eq!(metric(&new.metrics, &users_gauge()).as_deref(), Some("0"));

    new.fake.link();
    until_ready(&new, 1).await;
    until("refused", || !refused(&new.tag).is_empty()).await;
    new.fake.lose("again");
    new.fake.link();
    until_ready(&new, 2).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        pool_events(&new.tag),
        [PoolEvent::Refused {
            tag: 2,
            reason: "hot upgrade".into()
        }]
    );
    assert!(new.ctx.pool_users().is_empty());
    // Only the pending user's session is quit; the restored ones are not the module's any more.
    assert_eq!(
        quits(&new.fake),
        BTreeMap::from([(pending, "hot upgrade".to_owned())])
    );
    assert!(!quits(&new.fake).contains_key(&sessions[&0]));
    // Their tags are free again.
    let again = spawn_landed(&new, 0, 1).await;
    assert_eq!(again.len(), 1);
}

/// A second freeze before the first `Ready` hands the restored pool over as it was received.
#[tokio::test]
async fn a_second_freeze_before_the_first_ready_hands_the_pool_over_again() {
    let old = start(10).await;
    spawn_landed(&old, 0, 2).await;
    spawn_pending(&old, 2, 4).await;
    let blob = old.core.freeze().await.unwrap();
    let state = (*old.fake.state()).clone();
    old.core.shutdown_frozen().await.unwrap();

    let new = restore_unlinked(&blob, state).await;
    let again = new.core.freeze().await.unwrap();
    assert_eq!(again.pools, blob.pools);
    new.core.shutdown_frozen().await.unwrap();
    assert!(quits(&new.fake).is_empty());
}

/// A module unloaded before the first `Ready` after a restore takes its users pending at freeze with it: their
/// sessions are quit with the unload, and a module loaded again under the same name hears nothing of them.
#[tokio::test]
async fn an_unloaded_module_drops_its_handed_over_pending_users() {
    let old = start(10).await;
    let sessions = spawn_landed(&old, 0, 1).await;
    spawn_pending(&old, 1, 2).await;
    let blob = old.core.freeze().await.unwrap();
    let pending = blob.pools[0].pending[0].session.unwrap();
    let state = (*old.fake.state()).clone();
    old.core.shutdown_frozen().await.unwrap();

    let new = restore_unlinked(&blob, state).await;
    new.core.unload("svc").await.unwrap();
    new.core.load("svc").await.unwrap();
    new.fake.link();
    until_ready(&new, 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(pool_events(&new.tag).is_empty(), "{:?}", events(&new.tag));
    let quit_count = new
        .fake
        .submitted()
        .iter()
        .filter(|(_, a)| matches!(a, Action::Quit { .. }))
        .count();
    assert_eq!(quit_count, 2);
    let unloaded = "module unloaded".to_owned();
    assert_eq!(
        quits(&new.fake),
        BTreeMap::from([(sessions[&0], unloaded.clone()), (pending, unloaded)])
    );
}
