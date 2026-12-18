//! Temporary pseudo-users: `Ctx::send_as_temp` introduces a short-lived user, sends lines from it and quits it.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use rustworld_core::actor::{Core, CoreHandle, Services};
use rustworld_core::config::{self, LoadedConfig};
use rustworld_core::temp_pseudo::{TEMP_COOLDOWN, TempError, TempId, TempPseudo};
use rustworld_core::{
    BoxFuture, Ctx, Delivery, Manifest, Module, ModuleError, NetEvent, Presence, Registry, Scope,
    ScopeError, SubmitError, Subscription,
};
use rustworld_mesh::fake::{FakeControl, FakeMesh, OutcomePolicy, SESSION_BASE};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, MsgKind, MsgTarget, PseudoSpec, ServerId, SessionId, Source};
use tokio::time::Instant;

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

fn temp_done(tag: &str, id: TempId) -> Option<(bool, Option<String>)> {
    events(tag).into_iter().find_map(|e| match e {
        NetEvent::TempDone {
            id: got,
            ok,
            reason,
        } if got == id => Some((ok, reason)),
        _ => None,
    })
}

struct Probe {
    tag: String,
    presence: Presence,
}

fn probe(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    let tag = raw["tag"].as_str().unwrap_or_default().to_owned();
    let presence = match (
        raw.get("nick").and_then(|v| v.as_str()),
        raw.get("stealth").and_then(|v| v.as_str()),
    ) {
        (Some(nick), _) => Presence::Pseudo {
            nick: nick.into(),
            ident: "svc".into(),
            host: "services.test".into(),
            realname: "Probe".into(),
            umodes: "+ik".into(),
            channels: vec![],
            join: Default::default(),
        },
        (None, Some(name)) => Presence::Stealth {
            names: vec![name.into()],
        },
        (None, None) => Presence::None,
    };
    Ok(Box::new(Probe { tag, presence }))
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: self.presence.clone(),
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

/// How to start a core: the probe `svc`'s grant, its own pseudo-user (if any), its `temp_nicks`, other probes and the
/// fake's outcome policy.
struct Setup {
    scopes: &'static [&'static str],
    own_nick: Option<&'static str>,
    temp_nicks: &'static [&'static str],
    /// Other probes: (instance, `nick` or `stealth`, the name). Each gets every scope.
    others: &'static [(&'static str, &'static str, &'static str)],
    policy: Option<OutcomePolicy>,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            scopes: &["pseudo", "broadcast"],
            own_nick: None,
            temp_nicks: &["A", "B"],
            others: &[],
            policy: None,
        }
    }
}

fn quoted(items: &[&str]) -> String {
    items
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Writes a config with probe `svc` (and `setup.others`) and loads it.
fn write_config(tag: &str, setup: &Setup) -> (LoadedConfig, PathBuf) {
    let dir = std::env::temp_dir().join(unique("rw-temp"));
    std::fs::create_dir_all(&dir).unwrap();
    let mut table = toml::Table::new();
    table.insert("tag".into(), tag.into());
    if let Some(nick) = setup.own_nick {
        table.insert("nick".into(), nick.into());
    }
    std::fs::write(dir.join("svc.toml"), toml::to_string(&table).unwrap()).unwrap();
    let mut core = format!(
        "[member]\nname = \"rw.test\"\nid = 7\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n\
         [upgrade]\nmax_freeze_ms = 500\n\
         [[module]]\ninstance = \"svc\"\nkind = \"probe\"\nconfig = \"svc.toml\"\nscopes = [{}]\ninbox = 256\n\
         temp_nicks = [{}]\n",
        quoted(setup.scopes),
        quoted(setup.temp_nicks)
    );
    for (instance, key, name) in setup.others {
        let mut table = toml::Table::new();
        table.insert("tag".into(), unique(instance).into());
        table.insert((*key).into(), (*name).into());
        let file = format!("{instance}.toml");
        std::fs::write(dir.join(&file), toml::to_string(&table).unwrap()).unwrap();
        core.push_str(&format!(
            "[[module]]\ninstance = \"{instance}\"\nkind = \"probe\"\nconfig = \"{file}\"\n\
             scopes = [\"pseudo\", \"broadcast\"]\n"
        ));
    }
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, core).unwrap();
    (config::load(&path).unwrap(), path)
}

/// Starts a core on a fake mesh with probe `svc`, links it and waits for `Ready`; returns the core, the fake, the
/// probe's tag and its `Ctx`.
async fn start(
    scopes: &'static [&'static str],
    own_nick: Option<&'static str>,
    policy: Option<OutcomePolicy>,
) -> (CoreHandle, FakeControl, String, Ctx) {
    start_with(Setup {
        scopes,
        own_nick,
        policy,
        ..Setup::default()
    })
    .await
}

async fn start_with(setup: Setup) -> (CoreHandle, FakeControl, String, Ctx) {
    let tag = unique("svc");
    let (cfg, path) = write_config(&tag, &setup);
    let (mesh, fake) = FakeMesh::new("rw.test", ServerId(7));
    // These tests play the network: they decide when (and whether) a temporary user lands in the state.
    fake.set_land_pseudo_users(false);
    if let Some(p) = setup.policy {
        fake.set_policy(p);
    }
    let mut registry = Registry::new();
    registry.register("probe", probe);
    let services = Services {
        config_path: Some(path),
        ..Services::default()
    };
    let core = Core::start(cfg, mesh, registry, services);
    fake.link();
    until("ready", || {
        events(&tag).iter().any(|e| matches!(e, NetEvent::Ready))
    })
    .await;
    let ctx = ctx_of(&tag).unwrap();
    (core, fake, tag, ctx)
}

/// Polls `f` every 5 ms until it holds; panics after 30 s.
async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn actions(fake: &FakeControl) -> Vec<Action> {
    fake.submitted().into_iter().map(|(_, a)| a).collect()
}

fn spec(nick: &str) -> TempPseudo {
    TempPseudo {
        nick: nick.into(),
        ident: "announce".into(),
        host: "services.test".into(),
        realname: "Announcement".into(),
    }
}

fn broadcast(text: &str) -> (MsgTarget, MsgKind, String) {
    (MsgTarget::Broadcast, MsgKind::Notice, text.into())
}

fn introduced(fake: &FakeControl, session: SessionId) -> bool {
    actions(fake)
        .iter()
        .any(|a| matches!(a, Action::Introduce(s) if s.session == session))
}

fn quit_of(fake: &FakeControl, session: SessionId) -> Option<String> {
    actions(fake).into_iter().find_map(|a| match a {
        Action::Quit { session: s, reason } if s == session => Some(reason),
        _ => None,
    })
}

/// The state with the temporary user `session` as `nick`.
fn landed(session: SessionId, nick: &str) -> rustworld_mesh::State {
    StateBuilder::new()
        .user(session.0, nick, "announce", "services.test", "127.0.0.1")
        .build()
}

const TEMP: SessionId = SessionId(SESSION_BASE);

/// A free nick: new session, introduce (`+ik`), the lines in order from that user and right behind them its quit, then
/// `TempDone` ok. Then it is no longer busy: once the cooldown has passed, a second call starts.
#[tokio::test(start_paused = true)]
async fn free_nick_introduces_sends_in_order_quits_and_reports_ok() {
    let (_core, fake, tag, ctx) = start(&["pseudo", "broadcast"], None, None).await;
    let id = ctx
        .send_as_temp(
            spec("A"),
            vec![broadcast("hello"), broadcast("wor\r\nld\0")],
            "done".into(),
        )
        .unwrap();
    until("introduce", || introduced(&fake, TEMP)).await;
    assert_eq!(
        actions(&fake),
        [Action::Introduce(PseudoSpec {
            tls: true,
            session: TEMP,
            nick: "A".into(),
            ident: "announce".into(),
            host: "services.test".into(),
            realname: "Announcement".into(),
            umodes: "+ik".into(),
            ip: None,
            account: None,
        })]
    );
    // Nothing is sent before the user is in the state.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(actions(&fake).len(), 1);

    fake.push_live(landed(TEMP, "A"), vec![]);
    let landed_at = Instant::now();
    until("done", || temp_done(&tag, id).is_some()).await;
    assert!(
        landed_at.elapsed() < Duration::from_millis(100),
        "the quit does not wait"
    );
    assert_eq!(temp_done(&tag, id), Some((true, None)));
    let message = |text: &str| Action::Message {
        source: Source::Pseudo(TEMP),
        target: MsgTarget::Broadcast,
        kind: MsgKind::Notice,
        text: text.into(),
    };
    assert_eq!(
        actions(&fake)[1..],
        [
            message("hello"),
            message("wor  ld "),
            Action::Quit {
                session: TEMP,
                reason: "done".into()
            }
        ]
    );
    // Not busy any more, only within the cooldown (once the user has left the state; the fake does not apply
    // quits).
    fake.push_live(rustworld_mesh::State::new(), vec![]);
    until("gone", || ctx.snapshot().users.is_empty()).await;
    assert!(matches!(
        ctx.send_as_temp(spec("A"), vec![broadcast("again")], "q".into()),
        Err(TempError::RateLimited { .. })
    ));
    tokio::time::sleep(TEMP_COOLDOWN).await;
    ctx.send_as_temp(spec("A"), vec![broadcast("again")], "q".into())
        .unwrap();
}

/// A nick in use in the current state (casefolded) is refused at once.
#[tokio::test]
async fn nick_in_use_is_refused_synchronously() {
    let (_core, fake, _tag, ctx) = start(&["pseudo", "broadcast"], None, None).await;
    fake.push_live(
        StateBuilder::new()
            .user(1, "a", "u", "h", "10.0.0.1")
            .build(),
        vec![],
    );
    until("state", || !ctx.snapshot().users.is_empty()).await;
    assert_eq!(
        ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into()),
        Err(TempError::NickInUse)
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(actions(&fake).is_empty());
}

/// RFC 1459 casefolding: `A[` is in use when `a{` is.
#[tokio::test]
async fn nick_in_use_follows_rfc1459_casefolding() {
    let (_core, fake, _tag, ctx) = start_with(Setup {
        temp_nicks: &["*"],
        ..Setup::default()
    })
    .await;
    fake.push_live(
        StateBuilder::new()
            .user(1, "a{", "u", "h", "10.0.0.1")
            .build(),
        vec![],
    );
    until("state", || !ctx.snapshot().users.is_empty()).await;
    assert_eq!(
        ctx.send_as_temp(spec("A["), vec![broadcast("x")], "q".into()),
        Err(TempError::NickInUse)
    );
}

/// Only nicks matching the instance's `temp_nicks` globs (casefolded) are allowed.
#[tokio::test]
async fn nick_outside_temp_nicks_is_not_allowed() {
    let (_core, fake, _tag, ctx) = start_with(Setup {
        temp_nicks: &["Ann*"],
        ..Setup::default()
    })
    .await;
    assert_eq!(
        ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into()),
        Err(TempError::NotAllowed("nick not in temp_nicks".into()))
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(actions(&fake).is_empty());
    ctx.send_as_temp(spec("announce"), vec![broadcast("x")], "q".into())
        .unwrap();
}

/// No `temp_nicks`: no temporary user at all.
#[tokio::test]
async fn empty_temp_nicks_allows_no_nick() {
    let (_core, _fake, _tag, ctx) = start_with(Setup {
        temp_nicks: &[],
        ..Setup::default()
    })
    .await;
    assert_eq!(
        ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into()),
        Err(TempError::NotAllowed("nick not in temp_nicks".into()))
    );
}

/// Another module's pseudo-user nick or stealth name is refused even if `temp_nicks` matches and the nick is not in
/// the state.
#[tokio::test]
async fn other_modules_names_are_not_allowed() {
    let (_core, _fake, _tag, ctx) = start_with(Setup {
        temp_nicks: &["*"],
        others: &[("other", "nick", "Other"), ("hidden", "stealth", "Hid[den")],
        ..Setup::default()
    })
    .await;
    assert!(ctx.snapshot().users.is_empty());
    for nick in ["oTHER", "hid{DEN"] {
        let err = ctx
            .send_as_temp(spec(nick), vec![broadcast("x")], "q".into())
            .unwrap_err();
        assert!(matches!(err, TempError::NotAllowed(_)), "{nick}: {err:?}");
    }
    ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap();
}

/// At most one start per `TEMP_COOLDOWN`, counted from the last accepted start.
#[tokio::test(start_paused = true)]
async fn starts_are_rate_limited() {
    let policy = OutcomePolicy::RefuseScope {
        scope: "pseudo".into(),
        reason: "no".into(),
    };
    let (_core, _fake, tag, ctx) = start(&["pseudo", "broadcast"], None, Some(policy)).await;
    let started = Instant::now();
    let id = ctx
        .send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap();
    until("done", || temp_done(&tag, id).is_some()).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let Err(TempError::RateLimited { retry_after }) =
        ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
    else {
        panic!("not rate-limited")
    };
    assert_eq!(retry_after, TEMP_COOLDOWN - started.elapsed());
    tokio::time::sleep(retry_after - Duration::from_millis(1)).await;
    assert!(matches!(
        ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into()),
        Err(TempError::RateLimited { .. })
    ));
    tokio::time::sleep(Duration::from_millis(1)).await;
    ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap();
}

/// Without `pseudo` in the grant the call is not allowed.
#[tokio::test]
async fn no_pseudo_grant_is_not_allowed() {
    let (_core, fake, _tag, ctx) = start(&["broadcast"], None, None).await;
    let err = ctx
        .send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap_err();
    assert!(
        matches!(err, TempError::NotAllowed(ref r) if r.contains("pseudo")),
        "{err:?}"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(actions(&fake).is_empty());
}

/// A broadcast line needs `broadcast`; a line to a user needs only `pseudo`.
#[tokio::test]
async fn broadcast_line_without_broadcast_grant_is_not_allowed() {
    let (_core, _fake, _tag, ctx) = start(&["pseudo"], None, None).await;
    let err = ctx
        .send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap_err();
    assert!(
        matches!(err, TempError::NotAllowed(ref r) if r.contains("broadcast")),
        "{err:?}"
    );
    ctx.send_as_temp(
        spec("A"),
        vec![(MsgTarget::User(SessionId(1)), MsgKind::Notice, "x".into())],
        "q".into(),
    )
    .unwrap();
}

/// The mesh refuses the introduce (e.g. the grant's `nicks` or `max_pseudo_users`): `TempDone` not ok, with the reason,
/// and nothing else is sent.
#[tokio::test]
async fn refused_introduce_reports_not_ok_with_the_reason() {
    let policy = OutcomePolicy::RefuseScope {
        scope: "pseudo".into(),
        reason: "nick A not allowed by the grant".into(),
    };
    let (_core, fake, tag, ctx) = start(&["pseudo", "broadcast"], None, Some(policy)).await;
    let id = ctx
        .send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap();
    until("done", || temp_done(&tag, id).is_some()).await;
    assert_eq!(
        temp_done(&tag, id),
        Some((false, Some("nick A not allowed by the grant".into())))
    );
    assert_eq!(
        actions(&fake).len(),
        1,
        "only the introduce: {:?}",
        actions(&fake)
    );
    // Not busy any more, only rate-limited.
    assert!(matches!(
        ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into()),
        Err(TempError::RateLimited { .. })
    ));
}

/// A user that never shows up in the state: after 10 s `TempDone` not ok, and it is quit anyway.
#[tokio::test(start_paused = true)]
async fn never_in_the_state_times_out_after_10s_and_quits() {
    let (_core, fake, tag, ctx) = start(&["pseudo", "broadcast"], None, None).await;
    let started = Instant::now();
    let id = ctx
        .send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap();
    until("done", || temp_done(&tag, id).is_some()).await;
    assert!(started.elapsed() >= Duration::from_secs(10));
    let (ok, reason) = temp_done(&tag, id).unwrap();
    assert!(!ok);
    assert!(reason.is_some());
    until("quit", || quit_of(&fake, TEMP).is_some()).await;
    assert!(
        !actions(&fake)
            .iter()
            .any(|a| matches!(a, Action::Message { .. })),
        "no line is sent"
    );
}

/// A second call while one is active is `Busy`.
#[tokio::test]
async fn second_call_while_active_is_busy() {
    let (_core, _fake, _tag, ctx) = start(&["pseudo", "broadcast"], None, None).await;
    ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap();
    assert_eq!(
        ctx.send_as_temp(spec("B"), vec![broadcast("y")], "q".into()),
        Err(TempError::Busy)
    );
}

/// The temporary user is never the module's own pseudo-user: a kick as it is refused locally.
#[tokio::test]
async fn module_cannot_act_as_the_temporary_user() {
    let (_core, fake, _tag, ctx) = start(&["pseudo", "broadcast"], None, None).await;
    ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap();
    until("introduce", || introduced(&fake, TEMP)).await;
    let kick = Action::Kick {
        source: Source::Pseudo(TEMP),
        channel: "#c".into(),
        target: SessionId(1),
        reason: "r".into(),
    };
    assert!(matches!(
        ctx.submit(kick),
        Err(SubmitError::Scope(ScopeError::NotOwned { .. }))
    ));
    assert_eq!(ctx.my_pseudo(), None);
}

/// Unloading the module while its temporary user is active quits the user; no report is delivered.
#[tokio::test]
async fn unload_while_active_quits_the_temporary_user() {
    let (core, fake, tag, ctx) = start(&["pseudo", "broadcast"], None, None).await;
    ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap();
    until("introduce", || introduced(&fake, TEMP)).await;
    core.unload("svc").await.unwrap();
    until("quit", || quit_of(&fake, TEMP).is_some()).await;
    fake.push_live(landed(TEMP, "A"), vec![]);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !actions(&fake)
            .iter()
            .any(|a| matches!(a, Action::Message { .. }))
    );
    assert!(!events(&tag).iter().any(|e| matches!(
        e,
        NetEvent::TempDone { .. } | NetEvent::ActionOutcome { .. }
    )));
}

/// Reloading the module while its temporary user is active quits the user; the new load gets no stray outcome and
/// may start its own once the cooldown has passed.
#[tokio::test(start_paused = true)]
async fn reload_while_active_quits_and_new_load_starts_after_cooldown() {
    let (core, fake, tag, ctx) = start(&["pseudo", "broadcast"], None, None).await;
    ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap();
    until("introduce", || introduced(&fake, TEMP)).await;
    core.reload("svc").await.unwrap();
    until("quit", || quit_of(&fake, TEMP).is_some()).await;
    until("new load", || {
        ctx_of(&tag).is_some_and(|c| c.generation() != ctx.generation())
    })
    .await;
    let new = ctx_of(&tag).unwrap();
    assert!(matches!(
        new.send_as_temp(spec("A"), vec![broadcast("x")], "q".into()),
        Err(TempError::RateLimited { .. })
    ));
    tokio::time::sleep(TEMP_COOLDOWN).await;
    new.send_as_temp(spec("B"), vec![broadcast("y")], "q".into())
        .unwrap();
    until("second introduce", || {
        introduced(&fake, SessionId(SESSION_BASE + 1))
    })
    .await;
    assert!(!events(&tag).iter().any(|e| matches!(
        e,
        NetEvent::TempDone { .. } | NetEvent::ActionOutcome { .. }
    )));
}

/// A shutdown while the temporary user is active quits it.
#[tokio::test]
async fn shutdown_while_active_quits_the_temporary_user() {
    let (core, fake, _tag, ctx) = start(&["pseudo", "broadcast"], None, None).await;
    ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap();
    until("introduce", || introduced(&fake, TEMP)).await;
    core.shutdown("bye").await.unwrap();
    assert!(quit_of(&fake, TEMP).is_some());
}

/// A hot-upgrade freeze quits an active temporary user first; the handover blob does not carry it.
#[tokio::test]
async fn freeze_quits_the_temporary_user_and_leaves_it_out_of_the_blob() {
    let (core, fake, _tag, ctx) = start(&["pseudo", "broadcast"], Some("Svc"), None).await;
    let own = SessionId(SESSION_BASE);
    let temp = SessionId(SESSION_BASE + 1);
    until("own pseudo", || ctx.my_pseudo() == Some(own)).await;
    ctx.send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap();
    until("introduce", || introduced(&fake, temp)).await;
    let blob = core.freeze().await.unwrap();
    assert!(quit_of(&fake, temp).is_some(), "quit before the blob");
    let sessions: Vec<Option<SessionId>> =
        blob.presence.pseudos.values().map(|p| p.session).collect();
    assert_eq!(sessions, [Some(own)]);
    core.thaw().await.unwrap();
}

/// Link loss while active: `TempDone` not ok.
#[tokio::test]
async fn link_loss_reports_not_ok() {
    let (_core, fake, tag, ctx) = start(&["pseudo", "broadcast"], None, None).await;
    let id = ctx
        .send_as_temp(spec("A"), vec![broadcast("x")], "q".into())
        .unwrap();
    until("introduce", || introduced(&fake, TEMP)).await;
    fake.lose("gone");
    until("done", || temp_done(&tag, id).is_some()).await;
    assert!(!temp_done(&tag, id).unwrap().0);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !events(&tag)
            .iter()
            .any(|e| matches!(e, NetEvent::ActionOutcome { .. })),
        "no stray outcome"
    );
}
