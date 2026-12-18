//! User pools through the core actor on the fake mesh: `Ctx::spawn_users` introduces users, they land, are refused,
//! killed, split off and quit with their module, and the pool metrics follow.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use ircu3_core::event::{Event, Payload};
use ircu3_core::hlc::Stamp;
use ircu3_core::netconfig::NetConfig;
use rustworld_core::actor::{Core, CoreHandle, Services};
use rustworld_core::config::{self, LoadedConfig};
use rustworld_core::metrics::Metrics;
use rustworld_core::pool::{POOL_LAND_TIMEOUT, SpawnError, UserSpec};
use rustworld_core::{
    BoxFuture, Ctx, Delivery, GoneReason, Manifest, Module, ModuleError, NetEvent, PoolEvent,
    Presence, Registry, Scope, ScopeError, SubmitError, Subscription,
};
use rustworld_mesh::fake::{FakeControl, FakeMesh};
use rustworld_mesh::testkit::{DEFAULT_OWNER, StateBuilder};
use rustworld_mesh::{Action, ServerId, SessionId, State};
use rustworld_metrics::ScrapeView;
use tokio::time::Instant;

// Probe module: keeps its `Ctx` and records every event under its `tag`. With `goodbye`, it quits its pool users
// itself on `Shutdown`: the first with a `Quit` submit, the others with `quit_user`. With `spawn = n`, it spawns
// users `0..n` in `init`. It panics once its user tagged `PANIC_TAG` has landed.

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

/// The sessions of the `Landed` events, by tag.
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

/// The tag of the pool user whose landing makes the probe panic.
const PANIC_TAG: u64 = 666;

struct Probe {
    tag: String,
    goodbye: bool,
    spawn: u64,
}

fn probe(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(Probe {
        tag: raw["tag"].as_str().unwrap_or_default().to_owned(),
        goodbye: raw.get("goodbye").and_then(toml::Value::as_bool) == Some(true),
        spawn: raw
            .get("spawn")
            .and_then(toml::Value::as_integer)
            .map_or(0, |n| u64::try_from(n).unwrap()),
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
            if self.spawn > 0 {
                ctx.spawn_users(users(0, self.spawn))
                    .map_err(|e| ModuleError::Other(e.to_string()))?;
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
            if self.goodbye && matches!(d.event, NetEvent::Shutdown { .. }) {
                // The first by an ordinary submit, the rest through the core.
                for (i, session) in ctx.pool_users().into_iter().enumerate() {
                    let sent = if i == 0 {
                        ctx.submit(Action::Quit {
                            session,
                            reason: "bye".into(),
                        })
                        .map(drop)
                        .map_err(|e| e.to_string())
                    } else {
                        ctx.quit_user(session, "bye").map_err(|e| e.to_string())
                    };
                    sent.map_err(ModuleError::Other)?;
                }
            }
            let panic = matches!(
                d.event,
                NetEvent::PoolUser(PoolEvent::Landed { tag: PANIC_TAG, .. })
            );
            SINKS
                .lock()
                .unwrap()
                .entry(self.tag.clone())
                .or_default()
                .events
                .push(d.event);
            assert!(!panic, "probe panics on purpose");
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

/// A started core with probes `svc` and `other` (both granted every scope), linked and ready.
struct Net {
    core: CoreHandle,
    fake: FakeControl,
    metrics: Metrics,
    /// `svc`'s tag and `Ctx`.
    tag: String,
    ctx: Ctx,
    /// `other`'s `Ctx`.
    other: Ctx,
    /// The directory of the config files.
    dir: PathBuf,
}

fn write_config(tag: &str, other: &str, goodbye: bool) -> (LoadedConfig, PathBuf) {
    let dir = std::env::temp_dir().join(unique("rw-pool"));
    std::fs::create_dir_all(&dir).unwrap();
    for (file, tag, goodbye) in [("svc.toml", tag, goodbye), ("other.toml", other, false)] {
        let mut table = toml::Table::new();
        table.insert("tag".into(), tag.into());
        table.insert("goodbye".into(), goodbye.into());
        std::fs::write(dir.join(file), toml::to_string(&table).unwrap()).unwrap();
    }
    let core = format!(
        "[member]\nname = \"{MEMBER}\"\nid = {MEMBER_ID}\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n\
         [[module]]\ninstance = \"svc\"\nkind = \"{KIND}\"\nconfig = \"svc.toml\"\nscopes = [\"pseudo\"]\ninbox = 1024\n\
         [[module]]\ninstance = \"other\"\nkind = \"{KIND}\"\nconfig = \"other.toml\"\nscopes = [\"pseudo\"]\n"
    );
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, core).unwrap();
    (config::load(&path).unwrap(), path)
}

/// A network config granting RustWorld's member `max` pseudo-users, with a hub (id 1) and the default oper classes.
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

/// The network: the config of [`netconfig`]`(max)`, an oper `Oper` (session 1) and a user `Taken` (session 2) on the
/// hub.
fn network(max: u16) -> State {
    StateBuilder::new()
        .netconfig(netconfig(max))
        .user(1, "Oper", "o", "oper.test", "10.0.0.1")
        .oper(1, "admin")
        .user(2, "Taken", "t", "user.test", "10.0.0.2")
        .build()
}

async fn start(max: u16, goodbye: bool) -> Net {
    let tag = unique("svc");
    let other_tag = unique("other");
    let (cfg, path) = write_config(&tag, &other_tag, goodbye);
    let dir = path.parent().unwrap().to_owned();
    let (mesh, fake) = FakeMesh::new(MEMBER, ServerId(MEMBER_ID));
    let mut registry = Registry::new();
    registry.register(KIND, probe);
    let metrics = Metrics::default();
    let services = Services {
        config_path: Some(path),
        metrics: metrics.clone(),
        ..Services::default()
    };
    let core = Core::start(cfg, mesh, registry, services);
    fake.link();
    until("ready", || {
        [&tag, &other_tag]
            .iter()
            .all(|t| events(t).iter().any(|e| matches!(e, NetEvent::Ready)))
    })
    .await;
    fake.push_live(network(max), vec![]);
    let ctx = ctx_of(&tag).unwrap();
    until("network config", || ctx.snapshot().network.is_some()).await;
    let other = ctx_of(&other_tag).unwrap();
    Net {
        core,
        fake,
        metrics,
        tag,
        ctx,
        other,
        dir,
    }
}

/// Polls `f` every 5 ms until it holds; panics after 30 s.
async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn user(tag: u64, nick: &str) -> UserSpec {
    UserSpec {
        tls: true,
        tag,
        nick: nick.into(),
        ident: "clone".into(),
        host: "clone.test".into(),
        ip: None,
        realname: "Clone".into(),
        umodes: "+i".into(),
        account: None,
    }
}

/// Users tagged `from..to`, nicked `c<tag>`.
fn users(from: u64, to: u64) -> Vec<UserSpec> {
    (from..to).map(|t| user(t, &format!("c{t}"))).collect()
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

/// Spawns users `from..to` and waits for them to land; returns their sessions.
async fn spawn_landed(net: &Net, from: u64, to: u64) -> BTreeSet<SessionId> {
    net.ctx.spawn_users(users(from, to)).unwrap();
    until("landed", || {
        (from..to).all(|t| landed(&net.tag).contains_key(&t))
    })
    .await;
    let all = landed(&net.tag);
    (from..to).map(|t| all[&t]).collect()
}

/// The value of the sample `line` (`name{labels}`) of the core's metrics, if it is there.
fn metric(metrics: &Metrics, line: &str) -> Option<String> {
    let text = metrics.render(ScrapeView::default());
    text.lines()
        .find_map(|l| l.strip_prefix(line))
        .and_then(|rest| rest.strip_prefix(' '))
        .map(str::to_owned)
}

fn labels(extra: &str) -> String {
    format!("{{instance=\"svc\",kind=\"{KIND}\"{extra}}}")
}

/// 50 users: 50 introduces as the core, 50 `Landed` events, 50 users of the member in the state, all listed by
/// `pool_users`, and counted.
#[tokio::test]
async fn fifty_users_land() {
    let net = start(100, false).await;
    let sessions = spawn_landed(&net, 0, 50).await;
    assert_eq!(sessions.len(), 50);
    let state = net.ctx.snapshot();
    for s in &sessions {
        assert_eq!(
            state.users[s].owner.server,
            ircu3_core::ids::ServerId(MEMBER_ID)
        );
    }
    let introduced = net
        .fake
        .submitted()
        .into_iter()
        .filter(|(_, a)| matches!(a, Action::Introduce(p) if sessions.contains(&p.session)))
        .count();
    assert_eq!(introduced, 50);
    assert_eq!(
        net.ctx.pool_users().into_iter().collect::<BTreeSet<_>>(),
        sessions
    );
    assert!(refused(&net.tag).is_empty());
    let m = &net.metrics;
    assert_eq!(
        metric(m, &format!("rustworld_pool_spawned_total{}", labels(""))).as_deref(),
        Some("50")
    );
    assert_eq!(
        metric(m, &format!("rustworld_pool_users{}", labels(""))).as_deref(),
        Some("50")
    );
}

/// Past the grant, a batch is refused whole with how many would fit; nothing is introduced for it.
#[tokio::test]
async fn too_many_past_the_grant() {
    let net = start(5, false).await;
    assert_eq!(
        net.ctx.spawn_users(users(0, 6)),
        Err(SpawnError::TooMany { fit: 5 })
    );
    spawn_landed(&net, 0, 4).await;
    assert_eq!(
        net.ctx.spawn_users(users(10, 12)),
        Err(SpawnError::TooMany { fit: 1 })
    );
    spawn_landed(&net, 20, 21).await;
    assert_eq!(
        net.ctx.spawn_users(users(30, 31)),
        Err(SpawnError::TooMany { fit: 0 })
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(landed(&net.tag).len(), 5);
}

/// A nick held by another user is refused at introduce: `Refused` with the reason, naming the nick, and counted.
#[tokio::test]
async fn a_taken_nick_is_refused() {
    let net = start(10, false).await;
    net.ctx
        .spawn_users(vec![user(1, "taken"), user(2, "free")])
        .unwrap();
    until("refused", || !refused(&net.tag).is_empty()).await;
    until("landed", || landed(&net.tag).contains_key(&2)).await;
    let r = refused(&net.tag);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].0, 1);
    assert!(r[0].1.contains("nick"), "{r:?}");
    assert!(!landed(&net.tag).contains_key(&1));
    assert_eq!(
        metric(
            &net.metrics,
            &format!("rustworld_pool_refused_total{}", labels(""))
        )
        .as_deref(),
        Some("1")
    );
    // Every user asked for is counted as spawned, the refused one too.
    assert_eq!(
        metric(
            &net.metrics,
            &format!("rustworld_pool_spawned_total{}", labels(""))
        )
        .as_deref(),
        Some("2")
    );
    assert_eq!(
        metric(&net.metrics, &format!("rustworld_pool_users{}", labels(""))).as_deref(),
        Some("1")
    );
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

fn hint(payload: Payload) -> Event {
    Event {
        origin: DEFAULT_OWNER,
        seq: 1,
        stamp: Stamp::ZERO,
        session: None,
        payload,
    }
}

/// A user an oper kills is gone as `Killed`; one that leaves without a kill as `Quit`. Both are counted by reason
/// and are no longer the module's.
#[tokio::test]
async fn a_killed_user_is_gone_killed() {
    let net = start(10, false).await;
    let sessions: Vec<SessionId> = spawn_landed(&net, 1, 3).await.into_iter().collect();
    let (victim, leaver) = (sessions[0], sessions[1]);
    let kill = hint(Payload::UserKill {
        session: ircu3_core::ids::SessionId(1),
        target: victim,
        reason: "spam".into(),
    });
    net.fake
        .push_live(without(&net.fake.state(), victim), vec![kill]);
    net.fake
        .push_live(without(&net.fake.state(), leaver), vec![]);
    until("gone", || gone(&net.tag).len() == 2).await;
    let tag_of = |s: SessionId| {
        landed(&net.tag)
            .into_iter()
            .find(|(_, v)| *v == s)
            .unwrap()
            .0
    };
    assert_eq!(
        gone(&net.tag),
        [
            (victim, tag_of(victim), GoneReason::Killed),
            (leaver, tag_of(leaver), GoneReason::Quit)
        ]
    );
    assert!(net.ctx.pool_users().is_empty());
    for (reason, n) in [("killed", "1"), ("quit", "1")] {
        let line = format!(
            "rustworld_pool_gone_total{}",
            labels(&format!(",reason=\"{reason}\""))
        );
        assert_eq!(metric(&net.metrics, &line).as_deref(), Some(n), "{line}");
    }
    assert_eq!(
        metric(&net.metrics, &format!("rustworld_pool_users{}", labels(""))).as_deref(),
        Some("0")
    );
}

/// Unloading the module quits every pool user as the core with "module unloaded"; no other user is quit.
#[tokio::test]
async fn unload_quits_every_pool_user() {
    let net = start(10, false).await;
    let sessions = spawn_landed(&net, 0, 5).await;
    net.core.unload("svc").await.unwrap();
    until("quits", || {
        let q = quits(&net.fake);
        sessions.iter().all(|s| q.contains_key(s))
    })
    .await;
    let q = quits(&net.fake);
    assert_eq!(q.len(), 5, "{q:?}");
    assert!(q.values().all(|r| r == "module unloaded"), "{q:?}");
    until("users gone", || {
        let state = net.fake.state();
        sessions.iter().all(|s| !state.users.contains_key(s))
    })
    .await;
    assert_eq!(
        metric(&net.metrics, &format!("rustworld_pool_users{}", labels(""))).as_deref(),
        Some("0")
    );
}

/// A module may quit its pool users itself while it stops (on `Shutdown`), with its own reason.
#[tokio::test]
async fn a_stopping_module_may_quit_its_pool_users() {
    let net = start(10, true).await;
    let sessions = spawn_landed(&net, 0, 3).await;
    net.core.unload("svc").await.unwrap();
    until("quits", || {
        let q = quits(&net.fake);
        sessions.iter().all(|s| q.contains_key(s))
    })
    .await;
    let byes: Vec<SessionId> = net
        .fake
        .submitted()
        .into_iter()
        .filter_map(|(_, a)| match a {
            Action::Quit { session, reason } if reason == "bye" => Some(session),
            _ => None,
        })
        .collect();
    assert_eq!(
        byes.into_iter().collect::<BTreeSet<_>>(),
        sessions,
        "{:?}",
        net.fake.submitted()
    );
}

/// Shutdown quits the pool users too.
#[tokio::test]
async fn shutdown_quits_every_pool_user() {
    let net = start(10, false).await;
    let sessions = spawn_landed(&net, 0, 3).await;
    net.core.shutdown("bye").await.unwrap();
    let q = quits(&net.fake);
    for s in &sessions {
        assert_eq!(
            q.get(s).map(String::as_str),
            Some("module unloaded"),
            "{q:?}"
        );
    }
}

/// Link loss: every landed pool user is gone as `Split` and forgotten; the pool is empty after the relink, until the
/// module spawns again.
#[tokio::test]
async fn link_loss_splits_the_pool() {
    let net = start(10, false).await;
    let sessions = spawn_landed(&net, 0, 3).await;
    net.fake.lose("netsplit");
    until("split", || gone(&net.tag).len() == 3).await;
    assert!(
        gone(&net.tag)
            .iter()
            .all(|(s, _, r)| sessions.contains(s) && *r == GoneReason::Split)
    );
    assert!(net.ctx.pool_users().is_empty());
    assert_eq!(
        net.ctx.spawn_users(users(10, 11)),
        Err(SpawnError::NotLinked)
    );
    let line = format!("rustworld_pool_gone_total{}", labels(",reason=\"split\""));
    assert_eq!(metric(&net.metrics, &line).as_deref(), Some("3"));
    net.fake.link();
    until("linked", || net.ctx.spawn_users(users(10, 11)).is_ok()).await;
    until("landed again", || landed(&net.tag).contains_key(&10)).await;
    // No pool user of before the loss was introduced again.
    let introduced: Vec<SessionId> = net
        .fake
        .submitted()
        .into_iter()
        .filter_map(|(_, a)| match a {
            Action::Introduce(p) => Some(p.session),
            _ => None,
        })
        .collect();
    assert_eq!(introduced.len(), 4);
}

/// A landed pool user is the module's own: it may act as it; another instance may not.
#[tokio::test]
async fn actions_as_a_pool_user_are_the_owners_only() {
    let net = start(10, false).await;
    let session = *spawn_landed(&net, 0, 1).await.first().unwrap();
    let join = Action::Join {
        session,
        channel: "#clones".into(),
    };
    net.ctx.submit(join.clone()).unwrap();
    assert!(matches!(
        net.other.submit(join.clone()),
        Err(SubmitError::Scope(ScopeError::NotOwned { .. }))
    ));
    until("joined", || {
        net.fake.submitted().iter().any(|(_, a)| *a == join)
    })
    .await;
    assert!(matches!(
        net.other.quit_user(session, "no"),
        Err(SpawnError::NotAllowed(_))
    ));
    net.ctx.quit_user(session, "later").unwrap();
    until("gone", || gone(&net.tag).len() == 1).await;
    assert_eq!(
        quits(&net.fake).get(&session).map(String::as_str),
        Some("later")
    );
    assert_eq!(gone(&net.tag)[0].2, GoneReason::Quit);
}

/// A user whose introduce never shows in the state is refused after the land timeout, and quit (it may still land).
#[tokio::test(start_paused = true)]
async fn a_user_not_in_the_state_in_time_is_refused() {
    let net = start(10, false).await;
    net.fake.set_land_pseudo_users(false);
    let began = Instant::now();
    net.ctx.spawn_users(vec![user(1, "slow")]).unwrap();
    until("refused", || !refused(&net.tag).is_empty()).await;
    assert!(began.elapsed() >= POOL_LAND_TIMEOUT);
    let r = refused(&net.tag);
    assert_eq!(r[0].0, 1);
    assert!(r[0].1.contains("10s"), "{r:?}");
    let session = net
        .fake
        .submitted()
        .into_iter()
        .find_map(|(_, a)| match a {
            Action::Introduce(p) => Some(p.session),
            _ => None,
        })
        .unwrap();
    until("quit", || quits(&net.fake).contains_key(&session)).await;
    assert_eq!(
        metric(
            &net.metrics,
            &format!("rustworld_pool_refused_total{}", labels(""))
        )
        .as_deref(),
        Some("1")
    );
}

/// A module that panics is torn down, and every pool user it had is quit as the core with "module unloaded".
#[tokio::test]
async fn a_failed_module_has_its_pool_users_quit() {
    let net = start(10, false).await;
    let mut sessions = spawn_landed(&net, 0, 3).await;
    net.ctx.spawn_users(vec![user(PANIC_TAG, "boom")]).unwrap();
    until("landed", || landed(&net.tag).contains_key(&PANIC_TAG)).await;
    sessions.insert(landed(&net.tag)[&PANIC_TAG]);
    until("quits", || {
        let q = quits(&net.fake);
        sessions.iter().all(|s| q.contains_key(s))
    })
    .await;
    let q = quits(&net.fake);
    assert_eq!(q.len(), 4, "{q:?}");
    assert!(q.values().all(|r| r == "module unloaded"), "{q:?}");
    let modules = net.core.modules().await.unwrap();
    let svc = modules.iter().find(|m| m.instance == "svc").unwrap();
    assert_eq!(svc.state, rustworld_core::ModuleState::Failed);
}

/// A reload whose new load spawns at once keeps its new users: the old load's are quit, the new ones land and stay.
#[tokio::test]
async fn a_reload_that_spawns_at_once_keeps_its_new_users() {
    let net = start(10, false).await;
    let old = spawn_landed(&net, 0, 3).await;
    let mut table = toml::Table::new();
    table.insert("tag".into(), net.tag.clone().into());
    table.insert("spawn".into(), 3.into());
    std::fs::write(net.dir.join("svc.toml"), toml::to_string(&table).unwrap()).unwrap();
    net.core.reload("svc").await.unwrap();
    let new_sessions = || -> BTreeSet<SessionId> {
        pool_events(&net.tag)
            .into_iter()
            .filter_map(|e| match e {
                PoolEvent::Landed { session, .. } if !old.contains(&session) => Some(session),
                _ => None,
            })
            .collect()
    };
    until("new users landed", || new_sessions().len() == 3).await;
    until("old users quit", || {
        let q = quits(&net.fake);
        old.iter().all(|s| q.contains_key(s))
    })
    .await;
    // Give a stray quit time to show.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let new = new_sessions();
    let q = quits(&net.fake);
    assert_eq!(q.len(), 3, "{q:?}");
    assert!(old.iter().all(|s| q[s] == "module unloaded"), "{q:?}");
    let ctx = ctx_of(&net.tag).unwrap();
    assert_eq!(ctx.pool_users().into_iter().collect::<BTreeSet<_>>(), new);
    let state = net.fake.state();
    assert!(new.iter().all(|s| state.users.contains_key(s)));
    assert!(refused(&net.tag).is_empty());
}

/// A channel message where a pool user sits, and a private message to one, reach the pool user's module (it subscribes
/// to messages), naming the pool user; the other module, with no user there, gets neither.
#[tokio::test]
async fn pool_users_receive_channel_and_private_messages() {
    use rustworld_mesh::{InboundMessage, InboundTarget, MessageId, MsgKind};
    let net = start(10, false).await;
    let session = *spawn_landed(&net, 0, 1).await.first().unwrap();
    let mut state = (*net.fake.state()).clone();
    let extra = StateBuilder::new()
        .user(9000, "alice", "a", "a.example", "10.0.0.1")
        .member("#watched", 9000, false, false)
        .build();
    state.users.extend(extra.users);
    state.nicks.extend(extra.nicks);
    state.channels.extend(extra.channels);
    state
        .channels
        .get_mut("#watched")
        .unwrap()
        .members
        .insert(session, Default::default());
    net.fake.push_live(state, vec![]);
    until("the pool user on #watched", || {
        net.ctx
            .snapshot()
            .channels
            .get("#watched")
            .is_some_and(|c| c.members.contains_key(&session))
    })
    .await;
    let message = |id: u64, target: InboundTarget, text: &str| InboundMessage {
        id: MessageId(id),
        from: SessionId(9000),
        from_nick: "alice".into(),
        from_account: None,
        secure: false,
        target,
        kind: MsgKind::Privmsg,
        text: text.into(),
        seen_by: Vec::new(),
    };
    net.fake.deliver(message(
        1,
        InboundTarget::Channel("#watched".into()),
        "buy now",
    ));
    net.fake
        .deliver(message(2, InboundTarget::Pseudo(session), "psst"));
    let received = |tag: &str| {
        events(tag)
            .into_iter()
            .filter_map(|e| match e {
                NetEvent::Message(m) => Some((m.text, m.seen_by)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    until("both messages", || received(&net.tag).len() == 2).await;
    assert_eq!(
        received(&net.tag),
        [
            ("buy now".to_owned(), vec![session]),
            ("psst".to_owned(), vec![session])
        ]
    );
    let other_tag = net.other.instance().to_owned();
    assert!(
        received(&other_tag).is_empty(),
        "{:?}",
        received(&other_tag)
    );
}
