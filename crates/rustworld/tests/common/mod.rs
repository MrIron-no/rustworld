//! Shared helpers of the integration tests: a recording probe module, config writing and core start-up on the fake
//! mesh. Included with `mod common;` by each integration test file (not a test target itself).
#![allow(dead_code, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use rustworld_core::actor::{Core, CoreHandle, Services};
use rustworld_core::config::{self, LoadedConfig};
use rustworld_core::{
    BoxFuture, Ctx, Delivery, Manifest, Module, ModuleError, NetEvent, Presence, Registry, Scope,
    Subscription,
};
use rustworld_mesh::fake::{FakeControl, FakeMesh};
use rustworld_mesh::{
    Action, InboundMessage, InboundTarget, MessageId, MsgKind, MsgTarget, ServerId, SessionId,
    State,
};
use tokio::time::Instant;

pub const MEMBER: &str = "rw.test";

// ---------------------------------------------------------------------------------------------------------------------
// Recording probe module.
// ---------------------------------------------------------------------------------------------------------------------

#[derive(Default)]
struct Rec {
    events: Vec<(NetEvent, Arc<State>)>,
    ctx: Option<Ctx>,
}

static REC: LazyLock<Mutex<BTreeMap<String, Rec>>> = LazyLock::new(Default::default);

/// The events (with the snapshot of their delivery) the probe `tag` received, in order.
pub fn deliveries(tag: &str) -> Vec<(NetEvent, Arc<State>)> {
    REC.lock()
        .unwrap()
        .get(tag)
        .map(|r| r.events.clone())
        .unwrap_or_default()
}

pub fn event_count(tag: &str) -> usize {
    REC.lock().unwrap().get(tag).map_or(0, |r| r.events.len())
}

pub fn events(tag: &str) -> Vec<NetEvent> {
    deliveries(tag).into_iter().map(|(e, _)| e).collect()
}

pub fn has_event(tag: &str, f: impl Fn(&NetEvent) -> bool) -> bool {
    REC.lock()
        .unwrap()
        .get(tag)
        .is_some_and(|r| r.events.iter().any(|(e, _)| f(e)))
}

pub fn ready(tag: &str) -> bool {
    has_event(tag, |e| matches!(e, NetEvent::Ready))
}

/// The `Ctx` the probe `tag` was initialised with (the latest load).
pub fn ctx_of(tag: &str) -> Option<Ctx> {
    REC.lock().unwrap().get(tag).and_then(|r| r.ctx.clone())
}

/// A probe declares the `scopes` and `control` of its file in its manifest.
struct Probe {
    tag: String,
    mode: String,
    presence: Presence,
    scopes: std::collections::BTreeSet<Scope>,
    control: bool,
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
        scopes: strings(raw, "scopes")
            .iter()
            .map(|s| s.parse().unwrap())
            .collect(),
        control: raw
            .get("control")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
    }))
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: self.presence.clone(),
            subscription: Subscription::all(),
            scopes: self.scopes.clone(),
            control: self.control,
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            REC.lock().unwrap().entry(self.tag.clone()).or_default().ctx = Some(ctx.clone());
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            REC.lock()
                .unwrap()
                .entry(self.tag.clone())
                .or_default()
                .events
                .push((d.event.clone(), d.snapshot.clone()));
            match (self.mode.as_str(), &d.event) {
                ("block", _) => std::future::pending::<()>().await,
                ("slow", _) => tokio::time::sleep(Duration::from_millis(20)).await,
                ("panic", NetEvent::UserConnected { .. }) => panic!("probe exploded"),
                _ => {}
            }
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Config and start-up.
// ---------------------------------------------------------------------------------------------------------------------

static UNIQUE: AtomicU64 = AtomicU64::new(0);

pub fn unique(name: &str) -> String {
    format!(
        "{name}-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    )
}

/// One `[[module]]` entry plus its module file.
#[derive(Clone)]
pub struct Mod {
    pub instance: String,
    pub kind: &'static str,
    pub scopes: Vec<String>,
    pub inbox: usize,
    pub control: bool,
    pub enabled: bool,
    pub table: toml::Table,
}

fn scope_list(scopes: &[&str]) -> Vec<String> {
    scopes.iter().map(|s| (*s).to_owned()).collect()
}

/// A probe instance with a fresh tag; returns it and the tag.
pub fn probe_mod(instance: &str, scopes: &[&str], mode: &str) -> (Mod, String) {
    let tag = unique(instance);
    let mut table = toml::Table::new();
    table.insert("tag".into(), tag.clone().into());
    table.insert("mode".into(), mode.into());
    (
        Mod {
            instance: instance.to_owned(),
            kind: "probe",
            scopes: scope_list(scopes),
            inbox: 256,
            control: false,
            enabled: true,
            table,
        },
        tag,
    )
}

/// A mod.debug instance with the given module file keys.
pub fn debug_mod(instance: &str, permit: &[&str], extra: &[(&str, toml::Value)]) -> Mod {
    let mut table = toml::Table::new();
    table.insert("stealth_names".into(), vec!["debug".to_owned()].into());
    table.insert(
        "permit_user".into(),
        permit
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
            .into(),
    );
    for (k, v) in extra {
        table.insert((*k).to_owned(), v.clone());
    }
    Mod {
        instance: instance.to_owned(),
        kind: "debug",
        scopes: scope_list(&["pseudo", "server.notice"]),
        inbox: 1024,
        control: false,
        enabled: true,
        table,
    }
}

pub fn stealth(mut m: Mod, names: &[&str]) -> Mod {
    m.table.insert("presence".into(), "stealth".into());
    m.table.insert(
        "names".into(),
        toml::Value::Array(names.iter().map(|n| (*n).into()).collect()),
    );
    m
}

pub fn pseudo(mut m: Mod, nick: &str, channels: &[&str]) -> Mod {
    m.table.insert("presence".into(), "pseudo".into());
    m.table.insert("nick".into(), nick.into());
    m.table.insert(
        "channels".into(),
        toml::Value::Array(channels.iter().map(|c| (*c).into()).collect()),
    );
    m
}

fn core_text(mods: &[Mod]) -> String {
    let mut core = format!(
        "[member]\nname = \"{MEMBER}\"\nid = 7\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n\
         [upgrade]\nmax_freeze_ms = 500\n"
    );
    for m in mods {
        core.push_str(&format!(
            "[[module]]\ninstance = \"{}\"\nkind = \"{}\"\nconfig = \"{}.toml\"\nenabled = {}\n",
            m.instance, m.kind, m.instance, m.enabled
        ));
    }
    core
}

/// `m`'s file: its table, with its inbox in the reserved `[core]` table and, for a probe, the scopes and control its
/// manifest declares (mod.debug declares its own).
fn module_file(m: &Mod) -> toml::Table {
    let mut table = m.table.clone();
    if m.kind == "probe" {
        table.insert(
            "scopes".into(),
            toml::Value::Array(m.scopes.iter().map(|s| s.as_str().into()).collect()),
        );
        table.insert("control".into(), m.control.into());
    }
    let mut core = toml::Table::new();
    core.insert("inbox".into(), i64::try_from(m.inbox).unwrap().into());
    table.insert("core".into(), core.into());
    table
}

pub fn write_config(mods: &[Mod]) -> (LoadedConfig, PathBuf) {
    let dir = std::env::temp_dir().join(unique("rw-integration"));
    std::fs::create_dir_all(&dir).unwrap();
    for m in mods {
        std::fs::write(
            dir.join(format!("{}.toml", m.instance)),
            toml::to_string(&module_file(m)).unwrap(),
        )
        .unwrap();
    }
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, core_text(mods)).unwrap();
    (config::load(&path).unwrap(), path)
}

pub fn registry() -> Registry {
    let mut r = Registry::new();
    r.register("probe", probe);
    r.register(rustworld_mod_debug::KIND, rustworld_mod_debug::factory);
    r
}

pub fn start(mods: &[Mod]) -> (CoreHandle, FakeControl, PathBuf) {
    let (cfg, path) = write_config(mods);
    let (mesh, fake) = FakeMesh::new(MEMBER, ServerId(7));
    let services = Services {
        config_path: Some(path.clone()),
        ..Services::default()
    };
    let core = Core::start(cfg, mesh, registry(), services);
    (core, fake, path)
}

/// Polls `f` every 2 ms until it holds; panics after `secs` seconds.
pub async fn until_secs(secs: u64, what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

pub async fn until(what: &str, f: impl Fn() -> bool) {
    until_secs(3, what, f).await;
}

pub fn actions(fake: &FakeControl) -> Vec<Action> {
    fake.submitted().into_iter().map(|(_, a)| a).collect()
}

// ---------------------------------------------------------------------------------------------------------------------
// Inbound messages.
// ---------------------------------------------------------------------------------------------------------------------

static MSG_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_id() -> MessageId {
    MessageId(MSG_ID.fetch_add(1, Ordering::Relaxed))
}

/// An inbound message with a fresh id.
pub fn inbound(
    from: u128,
    nick: &str,
    account: Option<&str>,
    secure: bool,
    target: InboundTarget,
    kind: MsgKind,
    text: &str,
) -> InboundMessage {
    InboundMessage {
        id: next_id(),
        from: SessionId(from),
        from_nick: nick.to_owned(),
        from_account: account.map(str::to_owned),
        secure,
        target,
        kind,
        text: text.to_owned(),
        seen_by: Vec::new(),
    }
}

/// A stealth PRIVMSG to `name` from user `from`.
pub fn stealth_msg(
    from: u128,
    nick: &str,
    account: Option<&str>,
    name: &str,
    text: &str,
) -> InboundMessage {
    inbound(
        from,
        nick,
        account,
        true,
        InboundTarget::Stealth(name.to_owned()),
        MsgKind::Privmsg,
        text,
    )
}

/// The `DirectedReply` submitted for message `id`, if any (`Some(known)`).
pub fn directed_reply(fake: &FakeControl, id: MessageId) -> Vec<bool> {
    actions(fake)
        .into_iter()
        .filter_map(|a| match a {
            Action::DirectedReply { message, known } if message == id => Some(known),
            _ => None,
        })
        .collect()
}

/// Every `Message` action submitted whose target is user `to`.
pub fn messages_to(fake: &FakeControl, to: u128) -> Vec<Action> {
    actions(fake)
        .into_iter()
        .filter(|a| matches!(a, Action::Message { target: MsgTarget::User(s), .. } if *s == SessionId(to)))
        .collect()
}

pub fn text_of(a: &Action) -> &str {
    match a {
        Action::Message { text, .. } => text,
        _ => "",
    }
}

/// Waits until the core reports `ready` (linked, `Ready` delivered).
pub async fn wait_core_ready(core: &CoreHandle) {
    for _ in 0..1500 {
        if core.status().await.is_ok_and(|s| s.ready) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    panic!("core not ready within 3 s");
}
